"""Moves from a running Valkey to hotkeep while clients write, and prints a line for each difference.

Both servers are empty, listen on 127.0.0.1 and have the same password: move.py <port of Valkey> <port of hotkeep> <password>
"""

import random
import socket
import sys
import threading
import time

DATABASES = (0, 1, 2, 9)
KEYS_OF_A_KIND = 560
WRITERS = 6
WRITE_SECONDS = 9
WAIT_SECONDS = 15
MOST_LINES = 50
# These say when a command ran on this server or how it keeps the stream.
OF_ONE_SERVER = {b"seen-time", b"active-time", b"radix-tree-keys", b"radix-tree-nodes"}
# COPY, MOVE and others may get the same key twice.
MAY_FAIL = ("ERR source and destination objects are the same",)
LIBRARY = """#!lua name=moves
server.register_function('add', function(keys, args)
  server.call('HINCRBY', keys[1], 'sum', args[1])
  return server.call('HSET', keys[1], args[2], args[1])
end)
server.register_function{function_name='read', callback=function(keys) return server.call('HLEN', keys[1]) end,
  flags={'no-writes'}}
"""
OTHER_LIBRARY = "#!lua name=other\nserver.register_function('number', function() return %d end)"
SCRIPT = """local popped = redis.call('SPOP', KEYS[1])
if popped then redis.call('RPUSH', KEYS[2], popped) end
redis.call('SET', KEYS[3], ARGV[1], 'PX', ARGV[2])
return redis.call('INCRBYFLOAT', KEYS[4], ARGV[3])"""


class Failed(Exception):
    pass


class Connection:
    def __init__(self, port, password):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=30)
        self.reader = self.socket.makefile("rb")
        self.run("AUTH", password)

    def run_all(self, commands):
        parts = []
        for words in commands:
            parts.append(b"*%d\r\n" % len(words))
            for word in words:
                word = word if isinstance(word, bytes) else str(word).encode()
                parts.append(b"$%d\r\n%s\r\n" % (len(word), word))
        self.socket.sendall(b"".join(parts))
        return [self.read() for _ in commands]

    def run(self, *words):
        reply = self.run_all([words])[0]
        if isinstance(reply, Failed):
            raise Failed(f"{' '.join(map(str, words[:2]))}: {reply}")
        return reply

    def read(self):
        line = self.reader.readline()
        if not line.endswith(b"\r\n"):
            raise ConnectionError("the server closed the connection")
        kind, rest = line[:1], line[1:-2]
        if kind == b"-":
            return Failed(rest.decode())
        if kind == b":":
            return int(rest)
        if kind == b"$":
            return None if rest == b"-1" else self.reader.read(int(rest) + 2)[:-2]
        if kind == b"*":
            return None if rest == b"-1" else [self.read() for _ in range(int(rest))]
        return rest

    def info(self, section):
        lines = self.run("INFO", section).decode().splitlines()
        return dict(line.split(":", 1) for line in lines if ":" in line)


def wait_until(what, is_true):
    end = time.monotonic() + WAIT_SECONDS
    while not is_true():
        if time.monotonic() > end:
            raise Failed(f"after {WAIT_SECONDS} seconds still not: {what}")
        time.sleep(0.02)


def fill(valkey):
    chance = random.Random(1)
    now = int(time.time() * 1000)
    valkey.run("FUNCTION", "LOAD", LIBRARY)
    valkey.run("FUNCTION", "LOAD", OTHER_LIBRARY % 0)
    for database in DATABASES:
        commands = [("SELECT", database)]
        for number in range(KEYS_OF_A_KIND):
            size = chance.choice((1, 3, 12)) if number % 50 else 700
            words = [f"{chance.randrange(10**6)}-{'x' * chance.choice((1, 9, 90))}" for _ in range(size)]
            pairs = [word for index, text in enumerate(words) for word in (f"f{index}", text)]
            commands += [
                ("SET", f"string:{number}", b"\x00\xff\r\n" + words[0].encode() * size),
                ("SET", f"number:{number}", chance.randrange(-(10**12), 10**12)),
                ("RPUSH", f"list:{number}", *words),
                ("SADD", f"set:{number}", *words),
                ("SADD", f"numbers:{number}", *range(size)),
                ("HSET", f"hash:{number}", *pairs),
                ("ZADD", f"sorted:{number}", *[w for i, text in enumerate(words) for w in (i / 7, text)]),
                ("PFADD", f"count:{number}", *words),
                ("XGROUP", "CREATE", f"stream:{number}", "first", "0", "MKSTREAM"),
                ("XGROUP", "CREATE", f"stream:{number}", "second", "$"),
            ]
            commands += [("XADD", f"stream:{number}", "*", "text", text) for text in words[:12]]
            commands += [
                ("XREADGROUP", "GROUP", "first", "one", "COUNT", 5, "STREAMS", f"stream:{number}", ">"),
                ("HPEXPIREAT", f"hash:{number}", now + 10**7 + number, "FIELDS", 1, "f0"),
            ]
            for kind in ("string", "list", "set", "hash", "sorted", "stream"):
                if chance.random() < 0.3:
                    commands.append(("PEXPIREAT", f"{kind}:{number}", now + 10**7 + chance.randrange(10**6)))
        for command, reply in zip(commands, valkey.run_all(commands)):
            if isinstance(reply, Failed):
                raise Failed(f"{command[0]} while filling: {reply}")
    return sum(count_keys(valkey, database) for database in DATABASES)


def count_keys(server, database):
    server.run("SELECT", database)
    return server.run("DBSIZE")


def choose_command(chance, writer):
    """Returns a write with different effects each time. The names tell the types, so that none fails."""

    def key(kind):
        return f"{kind}:{chance.randrange(KEYS_OF_A_KIND * 2)}"

    # A counter that is new on hotkeep does not fit to those of Valkey yet: tests/pending/tests/counters_from_valkey.rs.
    def counter():
        return f"count:{chance.randrange(KEYS_OF_A_KIND)}"

    text = f"{writer}-{chance.randrange(10**6)}"
    field = f"f{chance.randrange(6)}"
    number = chance.randrange(1, 100)
    short = chance.randrange(1, 900)
    later = int(time.time() * 1000) + 10**7
    return chance.choice((
        lambda: ("SET", key("string"), text),
        lambda: ("SET", key("string"), text, "PX", short),
        lambda: ("SET", key("string"), text, "EX", 9000, "GET"),
        lambda: ("SET", key("string"), text, "KEEPTTL"),
        lambda: ("SET", key("string"), text, "NX"),
        lambda: ("MSET", key("string"), text, key("string"), text),
        lambda: ("APPEND", key("string"), text),
        lambda: ("SETRANGE", key("string"), number, text),
        lambda: ("SETBIT", key("string"), number, 1),
        lambda: ("BITFIELD", key("string"), "INCRBY", "u8", number, 7),
        lambda: ("BITOP", "XOR", key("string"), key("string"), key("string")),
        lambda: ("GETEX", key("string"), "PXAT", later),
        lambda: ("GETEX", key("string"), "PERSIST"),
        lambda: ("GETDEL", key("string")),
        lambda: ("INCRBY", key("number"), number),
        lambda: ("INCRBYFLOAT", key("float"), number / 7),
        lambda: ("LPUSH", key("list"), text, text),
        lambda: ("LMOVE", key("list"), key("list"), "LEFT", "RIGHT"),
        lambda: ("LMPOP", 2, key("list"), key("list"), "RIGHT", "COUNT", 2),
        lambda: ("BLPOP", key("list"), key("list"), 0.01),
        lambda: ("BLMOVE", key("list"), key("list"), "RIGHT", "LEFT", 0.01),
        lambda: ("LTRIM", key("list"), 1, 30),
        lambda: ("SORT", key("numbers"), "DESC", "STORE", key("list")),
        lambda: ("SADD", key("set"), text, field),
        lambda: ("SPOP", key("set")),
        lambda: ("SPOP", key("set"), 3),
        lambda: ("SMOVE", key("set"), key("set"), field),
        lambda: ("SUNIONSTORE", key("set"), key("set"), key("numbers")),
        lambda: ("SDIFFSTORE", key("set"), key("set"), key("set")),
        lambda: ("HSET", key("hash"), field, text),
        lambda: ("HDEL", key("hash"), field),
        lambda: ("HINCRBYFLOAT", key("sums"), field, number / 7),
        lambda: ("HPEXPIRE", key("hash"), short, "FIELDS", 1, field),
        lambda: ("HEXPIRE", key("hash"), 9000, "FIELDS", 2, field, "f1"),
        lambda: ("HPERSIST", key("hash"), "FIELDS", 1, field),
        lambda: ("HSETEX", key("hash"), "PX", short, "FIELDS", 1, field, text),
        lambda: ("HGETEX", key("hash"), "EX", 9000, "FIELDS", 1, field),
        lambda: ("ZADD", key("sorted"), "GT", "CH", number / 3, text),
        lambda: ("ZINCRBY", key("sorted"), number / 7, field),
        lambda: ("ZPOPMIN", key("sorted"), 2),
        lambda: ("ZUNIONSTORE", key("sorted"), 2, key("sorted"), key("set"), "WEIGHTS", 2, 3),
        lambda: ("ZRANGESTORE", key("sorted"), key("sorted"), 0, 9),
        lambda: ("GEOADD", key("places"), number, number / 2, text),
        lambda: ("PFADD", counter(), text),
        lambda: ("PFMERGE", counter(), counter(), counter()),
        lambda: ("XADD", key("stream"), "*", field, text),
        lambda: ("XADD", key("stream"), "MAXLEN", "~", 20, "*", field, text),
        lambda: ("XTRIM", key("stream"), "MAXLEN", 8),
        lambda: ("XGROUP", "CREATE", key("stream"), text, "0", "MKSTREAM"),
        lambda: ("DEL", key("string"), key("list")),
        lambda: ("UNLINK", key("hash"), key("sorted")),
        lambda: ("PEXPIRE", key("set"), short),
        lambda: ("EXPIRE", key("list"), 9000, "GT"),
        lambda: ("PERSIST", key("sorted")),
        lambda: ("COPY", key("hash"), key("hash"), "REPLACE"),
        lambda: ("COPY", key("stream"), key("stream"), "DB", 9, "REPLACE"),
        lambda: ("MOVE", key("set"), 2),
        lambda: ("EVAL", SCRIPT, 4, key("set"), key("list"), key("string"), key("float"), text, short, number / 7),
        lambda: ("FCALL", "add", 1, key("sums"), number, text),
        lambda: ("FUNCTION", "LOAD", "REPLACE", OTHER_LIBRARY % number),
        lambda: ("SWAPDB", 1, 2),
    ))()


def use_group(connection, chance, writer):
    """Reads as a consumer of a filled stream, and acknowledges or claims some of it."""
    name = f"stream:{chance.randrange(KEYS_OF_A_KIND)}"
    replies = connection.run_all([
        ("XGROUP", "CREATE", name, "first", "0", "MKSTREAM"),
        ("XREADGROUP", "GROUP", "first", f"reader-{writer}", "COUNT", 3, "STREAMS", name, ">"),
        ("XAUTOCLAIM", name, "first", f"claimer-{writer}", 0, "0", "COUNT", 2),
        ("XREADGROUP", "GROUP", "first", "no-ack", "COUNT", 1, "NOACK", "STREAMS", name, ">"),
    ])
    read = replies[1]
    if isinstance(read, list):
        ids = [entry[0] for entry in read[0][1]]
        replies += connection.run_all([("XACK", name, "first", ids[0]), ("XDEL", name, ids[-1])])
    return [reply for reply in replies[1:] if isinstance(reply, Failed) and not str(reply).startswith("NOGROUP")]


def write(port, password, writer, stop, counts, errors):
    try:
        chance = random.Random(100 + writer)
        connection = Connection(port, password)
        while not stop.is_set():
            connection.run("SELECT", chance.choice(DATABASES))
            commands = [choose_command(chance, writer) for _ in range(chance.randrange(1, 12))]
            if chance.random() < 0.4:
                commands = [("MULTI",), *commands, ("SELECT", chance.choice(DATABASES)),
                            choose_command(chance, writer), ("EXEC",)]
            replies = connection.run_all(commands)
            if commands[0] == ("MULTI",) and isinstance(replies[-1], list):
                replies += replies[-1]
                commands += commands[1:-1]
            errors.update(f"{command[0]}: {reply}" for command, reply in zip(commands, replies)
                          if isinstance(reply, Failed) and str(reply) not in MAY_FAIL)
            errors.update(map(str, use_group(connection, chance, writer)))
            counts[writer] += len(commands) + 4
    except (OSError, Failed) as error:
        errors.add(f"writer {writer} ended: {error}")


def pairs_of(items):
    return dict(zip(items[::2], items[1::2]))


def without_own(item):
    """Turns the lists of XINFO into dictionaries, without what belongs to one server."""
    if isinstance(item, list):
        if item and len(item) % 2 == 0 and item[0] in (b"length", b"name"):
            return {name: without_own(value) for name, value in pairs_of(item).items() if name not in OF_ONE_SERVER}
        parts = [without_own(part) for part in item]
        if parts and all(isinstance(part, dict) and b"name" in part for part in parts):
            return {part[b"name"]: part for part in parts}
        return parts
    return item


def read_keys(server, database):
    server.run("SELECT", database)
    names, cursor = set(), b"0"
    while True:
        cursor, found = server.run("SCAN", cursor, "COUNT", 1000)
        names.update(found)
        if cursor == b"0":
            break
    names = sorted(names)
    kinds = server.run_all([("TYPE", name) for name in names]) if names else []
    read = {
        b"string": lambda name: ("GET", name),
        b"list": lambda name: ("LRANGE", name, 0, -1),
        b"set": lambda name: ("SMEMBERS", name),
        b"zset": lambda name: ("ZRANGE", name, 0, -1, "WITHSCORES"),
        b"hash": lambda name: ("HGETALL", name),
        b"stream": lambda name: ("XINFO", "STREAM", name, "FULL", "COUNT", 0),
    }
    there = [(name, kind) for name, kind in zip(names, kinds) if kind != b"none"]
    keys = {}
    for start in range(0, len(there), 500):
        part = there[start:start + 500]
        values = server.run_all([read[kind](name) for name, kind in part])
        expiries = server.run_all([("PEXPIRETIME", name) for name, _ in part])
        for (name, kind), value, expiry in zip(part, values, expiries):
            # Valkey can still have a hash whose fields have all ended, and hotkeep not.
            if kind == b"hash" and not value:
                continue
            if kind == b"set":
                value = sorted(value)
            elif kind == b"hash":
                value = pairs_of(value)
            elif kind == b"stream":
                value = without_own(value)
            keys[name] = {"type": kind, "value": value, "expiry": expiry}
    hashes = [name for name, key in keys.items() if key["type"] == b"hash"]
    if hashes:
        fields = [sorted(keys[name]["value"]) for name in hashes]
        commands = [("HPEXPIRETIME", name, "FIELDS", len(all_of), *all_of) for name, all_of in zip(hashes, fields)]
        for name, all_of, expiries in zip(hashes, fields, server.run_all(commands)):
            keys[name]["expiries of fields"] = dict(zip(all_of, expiries))
    return keys


def show(value):
    text = repr(value)
    return text if len(text) <= 160 else f"{text[:160]}... ({len(text)} characters)"


def find_differences(where, one, other):
    """Goes down into dictionaries and lists of the same length, so that a line names the part that differs."""
    if type(one) is type(other) and isinstance(one, dict):
        for name in sorted({*one, *other}, key=str):
            # Valkey does not tell its own replicas either about a consumer that got no entry or has none left.
            if name not in other and isinstance(one[name], dict) and one[name].get(b"pel-count") == 0:
                continue
            shown = name.decode(errors="backslashreplace") if isinstance(name, bytes) else name
            yield from find_differences(f"{where}, {shown}", one.get(name, "missing"), other.get(name, "missing"))
    elif isinstance(one, list) and isinstance(other, list) and len(one) == len(other):
        for index, (left, right) in enumerate(zip(one, other)):
            yield from find_differences(f"{where}, item {index}", left, right)
    elif one != other:
        yield f"{where}: Valkey {show(one)}, hotkeep {show(other)}"


def read_functions(server):
    libraries = {}
    for library in map(pairs_of, server.run("FUNCTION", "LIST", "WITHCODE")):
        functions = {item[b"name"]: [item[b"description"], sorted(item[b"flags"])]
                     for item in map(pairs_of, library[b"functions"])}
        libraries[library[b"library_name"]] = {"code": library[b"library_code"], "functions": functions}
    return libraries


def write_after_move(hotkeep):
    """Writes on hotkeep as its own primary, and returns a line for each reply that is not the expected one."""
    steps = [
        (("SELECT", 0), b"OK"), (("SET", "moved", "yes"), b"OK"), (("GET", "moved"), b"yes"),
        (("SET", "number:0", 41), b"OK"), (("INCR", "number:0"), 42), (("GET", "number:0"), b"42"),
        (("DEL", "moved:hash", "moved:stream"), 0), (("FCALL", "add", 1, "moved:hash", 5, "field"), 1),
        (("HGETALL", "moved:hash"), [b"sum", b"5", b"field", b"5"]),
        (("XADD", "moved:stream", "1-1", "a", "b"), b"1-1"),
        (("XGROUP", "CREATE", "moved:stream", "group", "0"), b"OK"),
        (("XREADGROUP", "GROUP", "group", "one", "STREAMS", "moved:stream", ">"),
         [[b"moved:stream", [[b"1-1", [b"a", b"b"]]]]]),
        (("MULTI",), b"OK"), (("RPUSH", "moved:list", "a", "b"), b"QUEUED"), (("EXEC",), [2]),
        (("LRANGE", "moved:list", 0, -1), [b"a", b"b"]),
    ]
    for command, expected in steps:
        reply = hotkeep.run_all([command])[0]
        if reply != expected:
            yield f"after REPLICAOF NO ONE, {' '.join(map(str, command))}: {reply!r} instead of {expected!r}"


def move(valkey_port, hotkeep_port, password):
    started = time.monotonic()

    def say(text):
        print(f"{time.monotonic() - started:5.1f} s  {text}", flush=True)

    valkey, hotkeep = Connection(valkey_port, password), Connection(hotkeep_port, password)
    say(f"Valkey has {fill(valkey)} keys")

    stop, counts, errors = threading.Event(), [0] * WRITERS, set()
    writers = [threading.Thread(target=write, args=(valkey_port, password, writer, stop, counts, errors), daemon=True)
               for writer in range(WRITERS)]
    for writer in writers:
        writer.start()
    try:
        write_end = time.monotonic() + WRITE_SECONDS
        hotkeep.run("CONFIG", "SET", "primaryauth", password)
        hotkeep.run("REPLICAOF", "127.0.0.1", valkey_port)
        wait_until("the first copy is complete",
                   lambda: hotkeep.info("replication")["master_link_status"] == "up")
        say("the first copy is complete")
        for cut in (1, 2):
            time.sleep(1.5)
            if valkey.run("CLIENT", "KILL", "TYPE", "replica") < 1:
                raise Failed("Valkey had no link to cut")
            wait_until(f"hotkeep is connected again after cut {cut}",
                       lambda: int(valkey.info("stats")["sync_partial_ok"]) >= cut
                       and hotkeep.info("replication")["master_link_status"] == "up")
            say(f"the copy went on after cut {cut}")
        time.sleep(max(0, write_end - time.monotonic()))
    finally:
        stop.set()
        for writer in writers:
            writer.join()
    say(f"the writers sent {sum(counts)} commands")

    # Keys and fields with a short expiry are gone on both servers after this.
    time.sleep(2)
    wait_until("the offsets are equal", lambda: valkey.info("replication")["master_repl_offset"]
               == hotkeep.info("replication")["slave_repl_offset"])
    say("the offsets are equal")

    lines = [f"error from Valkey: {error}" for error in sorted(errors)]
    full = valkey.info("stats")["sync_full"]
    if full != "1":
        lines.append(f"Valkey made {full} full copies instead of 1")
    failed = hotkeep.info("replication").get("hotkeep_failed_commands")
    if failed not in (None, "0"):
        lines.append(f"hotkeep could not run {failed} commands of Valkey")
    compared = 0
    for database in range(16):
        ours, theirs = read_keys(valkey, database), read_keys(hotkeep, database)
        compared += len(ours)
        for name in sorted({*ours, *theirs}):
            where = f"database {database}, {name.decode(errors='backslashreplace')}"
            lines += find_differences(where, ours.get(name, "missing"), theirs.get(name, "missing"))
    lines += find_differences("functions", read_functions(valkey), read_functions(hotkeep))
    say(f"compared {compared} keys")

    hotkeep.run("REPLICAOF", "NO", "ONE")
    role = hotkeep.info("replication")["role"]
    if role != "master":
        lines.append(f"after REPLICAOF NO ONE the role of hotkeep is {role}")
    lines += write_after_move(hotkeep)
    say("wrote on hotkeep alone")
    return lines


if __name__ == "__main__":
    try:
        found = move(int(sys.argv[1]), int(sys.argv[2]), sys.argv[3])
    except (OSError, Failed) as error:
        found = [f"the move stopped: {error}"]
    for line in found[:MOST_LINES]:
        print(f"DIFFERENCE  {line}")
    print(f"{len(found)} differences" if found else "No differences")
    sys.exit(1 if found else 0)
