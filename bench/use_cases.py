"""Helps bench/use-cases.sh: finds the cores, asks the servers, checks the runs and makes the tables."""

import itertools
import json
import os
import random
import re
import shlex
import socket
import statistics
import sys
import time
from pathlib import Path

LIMIT = 90
NAMES = {
    "hotkeep": "hotkeep", "hotkeep-base": "hotkeep, base", "valkey": "Valkey", "redis": "Redis", "memcached": "Memcached",
}
HIT_NAMES = NAMES | {"hotkeep-lfu": "hotkeep, LFU", "valkey-lfu": "Valkey, LFU", "redis-lfu": "Redis, LFU"}
MEASURES = {
    "cpu_us": ("Processor time per command", "{:.2f} µs"),
    "memory_mb": ("Memory after loading", "{:,.1f} MB"),
    "speed": ("Requests per second", "{:,.0f}"),
    "p99_ms": ("p99", "{:.3f} ms"),
}
HIT_MEASURES = {
    "hits": ("Hit rate", "{:.2f} %"),
    "late": ("In the last quarter of the time", "{:.2f} %"),
    "memory_mb": ("Memory at the end", "{:,.1f} MB"),
    "held": ("Keys held", "{:,.0f}"),
    "best": ("Best hit rate with as many keys", "{:.2f} %"),
}
ZIPF = 0.99
TOGETHER = 50
SCAN_EVERY = 4


def print_cores():
    usable = sorted(os.sched_getaffinity(0))
    groups = {}
    for cpu in usable:
        path = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology/thread_siblings_list")
        groups.setdefault(path.read_text().strip() if path.exists() else str(cpu), []).append(cpu)
    firsts = [group[0] for group in groups.values()]
    print(*(firsts if len(firsts) >= 4 else sum(groups.values(), [])), sep="\n")


def read_reply(stream):
    line = stream.readline().rstrip(b"\r\n").decode()
    kind, rest = line[:1], line[1:]
    if not line:
        raise OSError("the server closed the connection")
    if kind == "$":
        return "nil" if rest == "-1" else stream.read(int(rest) + 2)[:-2].decode()
    if kind == "*":
        return " ".join(read_reply(stream) for _ in range(int(rest)))
    return rest if kind == "+" else line


def ask_redis(stream, command):
    words = [word.encode() for word in shlex.split(command)]
    stream.write(b"*%d\r\n" % len(words) + b"".join(b"$%d\r\n%s\r\n" % (len(w), w) for w in words))
    stream.flush()
    return read_reply(stream)


def ask_memcached(stream, command):
    if not command.startswith(("GET ", "count")):
        return None
    stream.write(b"stats\r\n" if command == "count" else f"get {command[4:]}\r\n".encode())
    stream.flush()
    lines = []
    while (line := stream.readline().strip().decode()) not in ("END", ""):
        lines.append(line)
    if command == "count":
        return next((line.split()[2] for line in lines if line.startswith("STAT curr_items ")), "unknown")
    return lines[1] if len(lines) > 1 else "nil"


def ask(protocol, port, *questions):
    """Prints ok, or what is wrong with the replies. For count it prints the number of keys."""
    try:
        with socket.create_connection(("127.0.0.1", int(port)), 5) as connection, connection.makefile("rwb") as stream:
            send = ask_redis if protocol == "redis" else ask_memcached
            if questions == ("count",):
                print(send(stream, "DBSIZE" if protocol == "redis" else "count").lstrip(":"))
                return
            for command, wanted in zip(questions[::2], questions[1::2]):
                reply = send(stream, command)
                if reply is not None and not re.fullmatch(wanted, reply):
                    print(f"{command[:60]!r} got {reply[:100]!r}")
                    return
            print("ok")
    except (OSError, ValueError) as error:
        print(f"no reply: {error}")


def shares(keys):
    """How often each key is asked for, the first one most."""
    weights = [number**-ZIPF for number in range(1, keys + 1)]
    total = sum(weights)
    return [weight / total for weight in weights]


class Cache:
    """A client that asks for keys and stores those that are missing, as an application with a cache does."""

    def __init__(self, protocol, stream, size):
        self.redis, self.stream, self.size = protocol == "redis", stream, size
        self.wrong = self.refused = 0

    def store(self, keys):
        for key in keys:
            name, value = b"key:%d" % key, (b"%d:" % key).ljust(self.size, b"x")
            if self.redis:
                form = b"*5\r\n$3\r\nSET\r\n$%d\r\n%s\r\n$%d\r\n%s\r\n$2\r\nEX\r\n$4\r\n7200\r\n"
                self.stream.write(form % (len(name), name, self.size, value))
            else:
                self.stream.write(b"set %s 0 7200 %d\r\n%s\r\n" % (name, self.size, value))
        self.stream.flush()
        for _ in keys:
            self.refused += self.read_line() != (b"+OK\r\n" if self.redis else b"STORED\r\n")

    def read_line(self):
        line = self.stream.readline()
        if not line:
            raise OSError("the server closed the connection")
        return line

    def read_value(self, key):
        """True if the key was there."""
        line = self.read_line()
        if line == (b"$-1\r\n" if self.redis else b"END\r\n"):
            return False
        head = b"$%d\r\n" % self.size if self.redis else b"VALUE key:%d 0 %d\r\n" % (key, self.size)
        if line != head:
            raise OSError(f"the reply to a GET was {line[:100]!r}")
        value = self.stream.read(self.size + 2)
        self.wrong += not value.startswith(b"%d:" % key)
        if not self.redis and self.read_line() != b"END\r\n":
            raise OSError("the reply to a get did not end")
        return True

    def fetch(self, keys):
        """Returns the number of hits."""
        for key in keys:
            name = b"key:%d" % key
            self.stream.write(b"*2\r\n$3\r\nGET\r\n$%d\r\n%s\r\n" % (len(name), name) if self.redis else b"get %s\r\n" % name)
        self.stream.flush()
        missing = [key for key in keys if not self.read_value(key)]
        if missing:
            self.store(dict.fromkeys(missing))
        return len(keys) - len(missing)


def in_time(send, keys, seconds):
    """Sends the keys in small groups spread over the seconds. Returns the result of each group and the seconds taken."""
    start, results = time.monotonic(), []
    for first in range(0, len(keys), TOGETHER):
        wait = start + seconds * first / len(keys) - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        results.append(send(keys[first:first + TOGETHER]))
    return results, time.monotonic() - start


def with_scan(keys, scanned):
    """Puts a group of scanned keys after every few groups of the others, which become fewer to keep the rate."""
    step = TOGETHER * (SCAN_EVERY - 1)
    mixed = []
    for first in range(0, len(keys) // SCAN_EVERY * (SCAN_EVERY - 1), step):
        mixed += keys[first:first + step] + list(itertools.islice(scanned, TOGETHER))
    return mixed


def measure_hits(protocol, port, result, pattern, *numbers):
    """Loads all keys, then sends GETs without and with counting the hits."""
    keys, size, rate, seed, load, warmup, measured = map(int, numbers)
    chosen = random.Random(seed)
    parts = shares(keys)
    # Loaded in an order that a cache in use for long would have: the time since the last use of a key is random,
    # and shorter for keys that are asked for more often.
    ages = [chosen.expovariate(part) for part in parts]
    order = sorted(range(1, keys + 1), key=lambda key: -ages[key - 1])
    sums = list(itertools.accumulate(parts))
    warm, counted = (chosen.choices(range(1, keys + 1), cum_weights=sums, k=rate * s) for s in (warmup, measured))
    others = list(range(1, keys + 1))
    if pattern != "plain":
        chosen.shuffle(others)
    if pattern == "change":
        counted = [others[key - 1] for key in counted]
    if pattern == "scan":
        scanned = itertools.cycle(others)
        warm, counted = with_scan(warm, scanned), with_scan(counted, scanned)
    with socket.create_connection(("127.0.0.1", int(port)), 10) as connection, connection.makefile("rwb", 1 << 17) as stream:
        cache = Cache(protocol, stream, size)
        times = [in_time(cache.store, order, load)[1], in_time(cache.fetch, warm, warmup)[1]]
        hits, seconds = in_time(cache.fetch, counted, measured)
    if pattern == "scan":
        hits = [found for number, found in enumerate(hits, 1) if number % SCAN_EVERY]
    late = hits[len(hits) * 3 // 4:]
    Path(result).write_text(json.dumps({
        "requests": len(hits) * TOGETHER, "hits": sum(hits),
        "late_requests": len(late) * TOGETHER, "late_hits": sum(late),
        "by_time": [sum(hits[len(hits) * n // 20:len(hits) * (n + 1) // 20]) for n in range(20)],
        "wrong": cache.wrong, "refused": cache.refused,
        "seconds": [*times, seconds], "wanted_seconds": [load, warmup, measured],
        "cores": ",".join(map(str, sorted(os.sched_getaffinity(0)))),
    }) + "\n")


def read_pairs(path):
    return dict(line.split("=", 1) for line in path.read_text().splitlines())


def expand(cores):
    found = set()
    for part in filter(None, cores.split(",")):
        first, _, last = part.partition("-")
        found.update(range(int(first), int(last or first) + 1))
    return found


def commands_sent(path):
    try:
        return json.loads(path.read_text())["ALL STATS"]["Totals"]["Count"]
    except (OSError, ValueError, KeyError):
        return None


def reasons(run, base, stats, environment):
    found = []
    if run.get("server_running") != "true":
        found.append("the server was not running at the end")
    for name in ("settings", "prepared", "checked"):
        if run.get(name, "ok" if name == "settings" else "") != "ok":
            found.append(f"wrong reply: {run.get(name)}")
    before, after = run.get("keys_before", ""), run.get("keys_after", "")
    stored = run["stored"]
    if before != stored:
        found.append(f"keys after loading: {before or 'unknown'} instead of {stored}")
    if not after.isdigit() or int(after) < int(stored) or (run["grows"] == "no" and after != stored):
        found.append(f"keys at the end: {after or 'unknown'} instead of {stored}")
    for part in ("load", "load_again", "warmup", "measured"):
        if part == "load_again" and f"{part}_exit" not in run:
            continue
        if run.get(f"{part}_exit") != "0":
            found.append(f"memtier ended with {run.get(f'{part}_exit')} in the part {part}")
        sent = commands_sent(Path(f"{base}.{part}.json"))
        if part.startswith("load") and sent != int(run["keys"]):
            found.append(f"{sent} commands in the part {part} instead of one for each of {run['keys']} keys")
        text = Path(f"{base}.{part}.txt")
        errors = [line for line in text.read_text().splitlines() if "error" in line.lower()] if text.exists() else []
        if errors:
            found.append(f"{len(errors)} errors in the part {part}, the first: {errors[0][:120]}")
    for role, cores in (("server", environment["server_core"]), ("load", environment["load_cores"])):
        if expand(run.get(f"{role}_allowed", "")) != expand(cores):
            found.append(f"the {role} was not kept on core {cores}")
    if run.get("cpu_ms", "0").startswith(("0", "-")):
        found.append("the processor time of the server is unknown")
    if stats is None:
        return found + ["memtier wrote no result"]
    if stats["Runtime"]["Interrupted"] != "false" or stats["Runtime"]["Unanswered requests"]:
        found.append("memtier was interrupted or got no answer")
    if stats["Totals"].get("Connection Errors"):
        found.append(f"connection errors: {stats['Totals']['Connection Errors']}")
    kinds = {k: v for k, v in stats.items() if isinstance(v, dict) and k != "Totals"}
    misses = sum(v.get("Misses/sec") or 0 for v in kinds.values())
    if misses:
        found.append(f"misses: {misses} per second")
    if run["reply"] and run["server"] != "memcached":
        kind, size = run["reply"].split()
        got = stats[kind]["KB/sec RX"] * 1024 / stats[kind]["Ops/sec"] if stats[kind]["Ops/sec"] else 0
        if abs(got - int(size)) > int(size) / 200:
            found.append(f"replies of {got:.1f} bytes on average instead of {size}")
    return found


def reasons_of_hits(run, result, environment):
    found = []
    if run.get("server_running") != "true":
        found.append("the server was not running at the end")
    for name in ("settings", "policy", "limited"):
        if run.get(name, "" if name == "limited" else "ok") != "ok":
            found.append(f"wrong reply: {run.get(name)}")
    if run.get("client_exit") != "0" or result is None:
        return found + [f"the client ended with {run.get('client_exit')}"]
    for name, text in (("wrong", "wrong values"), ("refused", "SETs that were refused")):
        if result[name]:
            found.append(f"{result[name]} {text}")
    for part, took, wanted in zip(("load", "warmup", "measured"), result["seconds"], result["wanted_seconds"]):
        if took > wanted * 1.1:
            found.append(f"the part {part} took {took:.1f} seconds instead of {wanted}")
    if not 0 < run["held"] < int(run["keys"]):
        found.append(f"keys at the end: {run['keys_after'] or 'unknown'}, so the limit removed none of {run['keys']}")
    for role, allowed, cores in (
        ("server", run.get("server_allowed", ""), environment["hit_cores"]),
        ("load", result["cores"], environment["hit_cores"]),
    ):
        if expand(allowed) != expand(cores):
            found.append(f"the {role} was not kept on core {cores}")
    if run["memory_mb"] <= 0:
        found.append("the memory of the server is unknown")
    return found


def read_run_of_hits(run, base, environment):
    path = Path(f"{base}.hits.json")
    result = json.loads(path.read_text()) if path.exists() else None
    held = run.get("keys_after", "")
    run["held"] = int(held) if held.isdigit() else 0
    run["memory_mb"] = int(run.get("memory_kb") or 0) / 1024
    run["best"] = 100 * sum(shares(int(run["keys"]))[:run["held"]])
    if result:
        run["hits"] = 100 * result["hits"] / result["requests"]
        run["late"] = 100 * result["late_hits"] / result["late_requests"]
        run["client"] = result
    run["reasons"] = reasons_of_hits(run, result, environment)
    return run


def read_run(base, environment):
    run = read_pairs(Path(f"{base}.info"))
    if run.get("unsupported"):
        return run | {"reasons": []}
    if "limit_mb" in run:
        return read_run_of_hits(run, base, environment)
    stats = None
    try:
        stats = json.loads(Path(f"{base}.measured.json").read_text())["ALL STATS"]
        run["speed"] = stats["Totals"]["Ops/sec"]
        run["commands"] = stats["Totals"]["Count"]
        run["p99_ms"] = stats["Totals"]["Percentile Latencies"]["p99.00"]
        run["cpu_us"] = int(run["cpu_ms"]) * 1000 / run["commands"]
        run["memory_mb"] = int(run["memory_kb"]) / 1024
        workers = stats["CPU"]["Per Thread"].values()
        run["busiest"] = max(100 * w["total_seconds"] / w["wall_seconds"] for w in workers)
    except (OSError, ValueError, KeyError, TypeError, ZeroDivisionError):
        stats = None
    run["reasons"] = reasons(run, base, stats, environment)
    return run


def summarize(runs, measures):
    good = [r for r in runs if not r["reasons"] and not r.get("unsupported")]
    if not good:
        return {"runs": 0}
    summary = {"runs": len(good), "load_at_limit": any(r.get("busiest", 0) >= LIMIT for r in good)}
    for name in measures:
        values = [r[name] for r in good]
        summary[name] = {"median": statistics.median(values), "least": min(values), "most": max(values)}
    return summary


def print_case(case, title, summaries, rounds, notes, measures):
    print(f"\n### {case}\n\n{title}\n")
    print("| Server | " + " | ".join(label for label, _ in measures.values()) + " |")
    print("| :- |" + " -: |" * len(measures))
    names = HIT_NAMES if measures is HIT_MEASURES else NAMES
    for server, name in names.items():
        summary = summaries.get(server, {"runs": 0})
        if not summary["runs"]:
            print(f"| {name}{notes.get(server, '')} |" + " - |" * len(measures))
            continue
        if summary["runs"] < rounds:
            name += f" ({summary['runs']} of {rounds} runs)"
        cells = []
        for key, (_, form) in measures.items():
            value = summary[key]
            cell = form.format(value["median"])
            if rounds > 1:
                number = form.split("}")[0] + "}"
                cell += f" ({number.format(value['least'])} to {number.format(value['most'])})"
            cells.append(cell + (" \\*" if key == "speed" and summary["load_at_limit"] else ""))
        print(f"| {name} | " + " | ".join(cells) + " |")
    others = list(names)[1:]
    if measures is HIT_MEASURES:
        print("\n| hotkeep minus | " + " | ".join(names[o] for o in others) + " |")
        print("| :- |" + " -: |" * len(others))
        pairs = [[summaries.get(s, {}).get("hits", {}).get("median") for s in ("hotkeep", o)] for o in others]
        cells = ["-" if None in pair else f"{pair[0] - pair[1]:+.2f}" for pair in pairs]
        print("| Hit rate, percentage points | " + " | ".join(cells) + " |")
        return
    print("\n| hotkeep divided by | " + " | ".join(names[o] for o in others) + " |")
    print("| :- |" + " -: |" * len(others))
    for key, (label, _) in measures.items():
        cells = []
        for other in others:
            values = [summaries.get(s, {}).get(key, {}).get("median") for s in ("hotkeep", other)]
            cells.append(f"{values[0] / values[1]:.2f}" if all(values) else "-")
        print(f"| {label} | " + " | ".join(cells) + " |")


def print_tables(results):
    environment = read_pairs(results / "environment")
    runs = [read_run(p.with_suffix(""), environment) for p in sorted(results.glob("*.info"))]
    rounds = int(environment["rounds"])
    if environment["mode"] == "short":
        print("**This is a short run to try the script out. Its numbers are not results.**\n")
    print("| Environment | |\n| :- | :- |")
    for key, value in environment.items():
        print(f"| {key.replace('_', ' ')} | {value.replace('|', chr(92) + '|')} |")
    summaries = {}
    for case in environment["cases"].split():
        same = [r for r in runs if r["case"] == case]
        if not same:
            continue
        measures = HIT_MEASURES if "limit_mb" in same[0] else MEASURES
        summaries[case] = {s: summarize([r for r in same if r["server"] == s], measures) for s in HIT_NAMES}
        missing = "has no memory limit" if measures is HIT_MEASURES else "does not know a command of this case"
        notes = {r["server"]: f" ({missing})" for r in same if r.get("unsupported")}
        notes |= {r["server"]: " (no run counts)" for r in same if r["reasons"]}
        print_case(case, same[0]["title"], summaries[case], rounds, notes, measures)
    print("\nWith more than one round: the median, then the least and the most.")
    print("Lower is better for all but the requests per second, the hit rates and the keys held.")
    print("\nHit rates: each server counts its memory in its own way, so the same limit gives different memory at the end.")
    print("The best hit rate is the one of a cache that always holds the keys that are asked for most.")
    print("LFU is allkeys-lfu with its default settings: its counts go down once a minute, so after a change of the")
    print("popular keys it needs longer than these runs to forget the old ones.")
    print("\nRequests per second and p99 vary more than processor time and memory on shared runners.")
    print(f"\n\\* The load generator was at its limit in at least one run: a thread of it used {LIMIT} % of a core or more.")
    print("The server may be faster than this.")
    print("\n### Runs that do not count\n")
    bad = [r for r in runs if r["reasons"]]
    for r in bad:
        print(f"- {r['case']}, round {r['round']}, {r['server']}: {'; '.join(r['reasons'])}")
    if not bad:
        print("None.")
    report = {"environment": environment, "summaries": summaries, "runs": runs}
    (results / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    return bool(bad) or not runs


def main():
    what, *rest = sys.argv[1:]
    if what == "cores":
        print_cores()
    elif what == "ask":
        ask(*rest)
    elif what == "hits":
        measure_hits(*rest)
    elif what == "run":
        for reason in read_run(rest[1], read_pairs(Path(rest[0]) / "environment"))["reasons"]:
            print(f"  does not count: {reason}")
    elif what == "tables":
        sys.exit(print_tables(Path(rest[0])))


main()
