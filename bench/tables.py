import json
import statistics
import sys
from pathlib import Path

LIMIT = 90
ENOUGH_CORES = 1.5
ONE_BUSY_THREAD = {"redis", "valkey"}
CASES = {
    "base": "Base: 64 B values, pipeline 1, uniform keys",
    "large": "Larger value: 1 KB values, pipeline 1, uniform keys",
    "pipeline": "Pipeline: 64 B values, pipeline 16, uniform keys",
    "skew": "Skew: 64 B values, pipeline 1, Zipf keys",
    "fixed": "Base case at a fixed rate",
}


def read_pairs(path):
    return dict(line.split("=", 1) for line in path.read_text().splitlines())


def expand(cores):
    found = set()
    for part in cores.split(","):
        first, _, last = part.partition("-")
        found.update(range(int(first), int(last or first) + 1))
    return found


def off_core(run, environment):
    wanted = {"server": expand(run["server_cores"]), "load": expand(environment["load_cores"])}
    seen = set()
    for line in run["cores"]:
        role, on, allowed = line.split()
        seen.add(role)
        if int(on) not in wanted[role] or not expand(allowed) <= wanted[role]:
            return f"{role} was on core {on}, allowed {allowed}"
    return None if seen == set(wanted) else "the cores were not seen"


def reasons(run, environment):
    if run.get("server_running") != "true":
        return ["the server was not running at the end"]
    found = []
    keys = environment["keys"]
    if run["server"] != "memcached":
        if run["settings"].split() != ["save", "appendonly", "no"]:
            found.append(f"snapshots are not off: {run['settings']}")
        if set(run["snapshots"].split()) != {
            "rdb_bgsave_in_progress:0", "rdb_last_bgsave_time_sec:-1", "rdb_saves:0", "aof_enabled:0",
        }:
            found.append(f"a snapshot was made: {run['snapshots']}")
    for when in ("keys_before", "keys_after"):
        if run[when] != keys:
            found.append(f"{when.replace('_', ' ')}: {run[when] or 'unknown'} instead of {keys}")
    if run["evicted"] != "0":
        found.append(f"evicted keys: {run['evicted'] or 'unknown'}")
    for part in ("load", "warmup", "measured"):
        if run[f"{part}_exit"] != "0":
            found.append(f"memtier ended with {run[f'{part}_exit']} in the part {part}")
        if "error" in run[f"{part}_text"].lower():
            found.append(f"memtier reports an error in the part {part}")
    if run["cpu_ms"] == "0":
        found.append("the CPU time of the server is unknown")
    result = run["result"]
    if result is None:
        return found + ["memtier wrote no result"]
    if result["Gets"]["Misses/sec"] > 0:
        found.append(f"GETs without a key: {result['Gets']['Misses/sec']} per second")
    if result["Runtime"]["Interrupted"] != "false" or result["Runtime"]["Unanswered requests"]:
        found.append("memtier was interrupted or got no answer")
    if result["Totals"]["Connection Errors"]:
        found.append(f"connection errors: {result['Totals']['Connection Errors']}")
    if run.get("load_threads_pinned") != "2":
        found.append("the threads of memtier were not kept on cores of their own")
    if run["core_count"] == "2" and run.get("server_threads_pinned") != "2":
        found.append("the threads of the server were not kept on cores of their own")
    moved = off_core(run, environment)
    if moved:
        found.append(moved)
    if run["case"] == "fixed" and run["speed"] < 0.98 * int(run["rate"]):
        found.append(f"the rate was {run['speed']:.0f} instead of {run['rate']}")
    return found


def read_run(base, results, environment):
    run = read_pairs(Path(f"{base}.info"))
    run["cores"] = []
    if Path(f"{base}.cores").exists():
        run["cores"] = Path(f"{base}.cores").read_text().splitlines()
    for part in ("load", "warmup", "measured"):
        text = Path(f"{base}.{part}.txt") if part != "load" else results / f"{run['stored']}.load.txt"
        run[f"{part}_text"] = text.read_text() if text.exists() else ""
    run["result"] = None
    try:
        result = json.loads(Path(f"{base}.measured.json").read_text())["ALL STATS"]
        total = result["Totals"]
        run["speed"] = total["Ops/sec"]
        run["cpu_us"] = int(run["cpu_ms"]) * 1000 / total["Count"]
        run["cores_used"] = int(run["cpu_ms"]) / 1000 / int(run["seconds"])
        run["memory"] = int(run["memory_kb"]) / 1024
        run["latency"] = [total["Percentile Latencies"][p] for p in ("p50.00", "p99.00", "p99.90")]
        workers = result["CPU"]["Per Thread"].values()
        run["busiest"] = max(100 * w["total_seconds"] / w["wall_seconds"] for w in workers)
        run["result"] = result
    except (OSError, ValueError, KeyError, ZeroDivisionError):
        pass
    run["reasons"] = reasons(run, environment)
    return run


def spread(values, form):
    low, high = form.format(min(values)), form.format(max(values))
    return f"{form.format(statistics.median(values))} ({low} to {high})"


def print_table(case, count, runs, environment):
    rounds = 1 if case == "fixed" else int(environment["rounds"])
    print(f"\n### {CASES[case]}, server cores: {count}\n")
    if case == "fixed":
        print("| Server | p50 | p99 | p99.9 |\n| :- | -: | -: | -: |")
    else:
        print("| Server | Requests/s (lowest to highest) | Ratio to Redis | CPU time per request | Cores used | Memory |")
        print("| :- | -: | -: | -: | -: | -: |")
    names = environment[f"servers_on_{count}"].split()
    counted = {n: [r for r in runs if r["server"] == n and not r["reasons"]] for n in names}
    for name in names:
        good = counted[name]
        label = name if len(good) == rounds else f"{name} ({len(good)} of {rounds} runs)"
        if not good:
            print(f"| {label} |" + " - |" * (3 if case == "fixed" else 5))
            continue
        mark = " \\*" if any(r["busiest"] >= LIMIT for r in good) else ""
        if case == "fixed":
            cells = [spread([r["latency"][i] for r in good], "{:.3f}") + " ms" for i in range(3)]
            print(f"| {label}{mark} | " + " | ".join(cells) + " |")
            continue
        ratio = "-"
        if counted["redis"]:
            redis = statistics.median(r["speed"] for r in counted["redis"])
            ratio = f"{statistics.median(r['speed'] for r in good) / redis:.2f}"
        cpu = statistics.median(r["cpu_us"] for r in good)
        used = f"{statistics.median(r['cores_used'] for r in good):.2f}"
        if count == "2" and name not in ONE_BUSY_THREAD and any(r["cores_used"] < ENOUGH_CORES for r in good):
            used += " †"
        memory = statistics.median(r["memory"] for r in good)
        speeds = spread([r["speed"] for r in good], "{:,.0f}")
        print(f"| {label} | {speeds}{mark} | {ratio} | {cpu:.2f} µs | {used} | {memory:,.0f} MB |")
    busy = [f"{n} {spread([r['busiest'] for r in counted[n]], '{:.0f}')}" for n in names if counted[n]]
    print("\nCPU use of the busiest thread of the load generator, in percent: " + (", ".join(busy) or "-"))


def print_all(results, environment):
    runs = [read_run(p.with_suffix(""), results, environment) for p in sorted(results.glob("*.info"))]
    if environment["mode"] == "short":
        print("**This is a short run to try the script out. Its numbers are not results.**\n")
    print("| Environment | |\n| :- | :- |")
    for key, value in environment.items():
        print(f"| {key.replace('_', ' ')} | {value} |")
    for count, cases in {"1": list(CASES), "2": ["pipeline"]}.items():
        for case in cases:
            same = [r for r in runs if (r["case"], r["core_count"]) == (case, count)]
            if same:
                print_table(case, count, same, environment)
    print(f"\n\\* The load generator was at its limit in at least one run: a thread of it used {LIMIT} % of a core or more.")
    print("The server may be faster than this.")
    print(f"\n† The server used less than {ENOUGH_CORES} of its 2 cores in at least one run. This is not its speed on 2 cores.")
    print("\nredis-again is Redis a second time. Its difference from redis is the noise.")
    print("\n### Runs that do not count\n")
    bad = [r for r in runs if r["reasons"]]
    for r in bad:
        why = "; ".join(r["reasons"])
        print(f"- {r['case']}, server cores: {r['core_count']}, round {r['round']}, {r['server']}: {why}")
    if not bad:
        print("None.")


def main():
    results = Path(sys.argv[-1])
    environment = read_pairs(results / "environment")
    if len(sys.argv) == 2:
        print_all(results, environment)
        return
    if sys.argv[1] == "--run":
        for reason in read_run(sys.argv[2], results, environment)["reasons"]:
            print(f"  does not count: {reason}")
        return
    runs = [read_run(p.with_suffix(""), results, environment) for p in results.glob("base-1-redis-[0-9]*.info")]
    speeds = [r["speed"] for r in runs if not r["reasons"]]
    if not speeds:
        sys.exit(1)
    print(int(statistics.median(speeds) / 2))


main()
