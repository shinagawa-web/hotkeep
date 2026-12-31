"""Helps bench/use-cases.sh: finds the cores, asks the servers, checks the runs and makes the tables."""

import json
import os
import re
import shlex
import socket
import statistics
import sys
from pathlib import Path

LIMIT = 90
NAMES = {
    "hotkeep": "hotkeep", "hotkeep-base": "hotkeep, base", "valkey": "Valkey", "redis": "Redis", "memcached": "Memcached",
}
MEASURES = {
    "cpu_us": ("Processor time per command", "{:.2f} µs"),
    "memory_mb": ("Memory after loading", "{:,.1f} MB"),
    "speed": ("Requests per second", "{:,.0f}"),
    "p99_ms": ("p99", "{:.3f} ms"),
}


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
    if before != run["keys"]:
        found.append(f"keys after loading: {before or 'unknown'} instead of {run['keys']}")
    if not after.isdigit() or int(after) < int(run["keys"]) or (run["grows"] == "no" and after != run["keys"]):
        found.append(f"keys at the end: {after or 'unknown'} instead of {run['keys']}")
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


def read_run(base, environment):
    run = read_pairs(Path(f"{base}.info"))
    if run.get("unsupported"):
        return run | {"reasons": []}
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


def summarize(runs):
    good = [r for r in runs if not r["reasons"] and not r.get("unsupported")]
    if not good:
        return {"runs": 0}
    summary = {"runs": len(good), "load_at_limit": any(r["busiest"] >= LIMIT for r in good)}
    for name in MEASURES:
        values = [r[name] for r in good]
        summary[name] = {"median": statistics.median(values), "least": min(values), "most": max(values)}
    return summary


def print_case(case, title, summaries, rounds, notes):
    print(f"\n### {case}\n\n{title}\n")
    print("| Server | " + " | ".join(label for label, _ in MEASURES.values()) + " |")
    print("| :- |" + " -: |" * len(MEASURES))
    for server, name in NAMES.items():
        summary = summaries.get(server, {"runs": 0})
        if not summary["runs"]:
            print(f"| {name}{notes.get(server, '')} |" + " - |" * len(MEASURES))
            continue
        if summary["runs"] < rounds:
            name += f" ({summary['runs']} of {rounds} runs)"
        cells = []
        for key, (_, form) in MEASURES.items():
            value = summary[key]
            cell = form.format(value["median"])
            if rounds > 1:
                number = form.split("}")[0] + "}"
                cell += f" ({number.format(value['least'])} to {number.format(value['most'])})"
            cells.append(cell + (" \\*" if key == "speed" and summary["load_at_limit"] else ""))
        print(f"| {name} | " + " | ".join(cells) + " |")
    others = list(NAMES)[1:]
    print("\n| hotkeep divided by | " + " | ".join(NAMES[o] for o in others) + " |")
    print("| :- |" + " -: |" * len(others))
    for key, (label, _) in MEASURES.items():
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
        summaries[case] = {s: summarize([r for r in same if r["server"] == s]) for s in NAMES}
        notes = {r["server"]: " (does not know a command of this case)" for r in same if r.get("unsupported")}
        notes |= {r["server"]: " (no run counts)" for r in same if r["reasons"]}
        print_case(case, same[0]["title"], summaries[case], rounds, notes)
    print("\nWith more than one round: the median, then the least and the most.")
    print("Lower is better for all but the requests per second.")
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
    elif what == "run":
        for reason in read_run(rest[1], read_pairs(Path(rest[0]) / "environment"))["reasons"]:
            print(f"  does not count: {reason}")
    elif what == "tables":
        sys.exit(print_tables(Path(rest[0])))


main()
