"""Writes the commands of cases.txt for the clients, and reports where the replies of hotkeep differ from Valkey."""

import json
import sys
from pathlib import Path

HERE = Path(__file__).parent

# The replies describe the server or are random, so only success or failure is compared.
DESCRIBES_SERVER = (
    "CLIENT ID", "CLIENT INFO", "CLIENT LIST", "TIME", "INFO", "COMMAND", "MEMORY", "LASTSAVE",
    "DBSIZE", "RANDOMKEY", "CONFIG", "OBJECT IDLETIME",
)
# These methods end in an error on Valkey too, by design or because the client reports a conflict as one.
MAY_FAIL = {"connect no password", "watch conflict"}
# Commands that a client sends on its own when these methods are called.
SENT_BY = {
    "transaction": {"MULTI", "EXEC"}, "connect db 1": {"SELECT"}, "connect password": {"AUTH"},
}
ANY_ORDER = {
    "HGETALL", "HKEYS", "HVALS", "SMEMBERS", "SINTER", "SUNION", "SDIFF", "KEYS", "SCAN", "SSCAN",
    "HSCAN", "SPOP",
}


# The first category that a command has decides where it is listed.
GROUPS = {
    "@scripting": "Scripts and functions", "@pubsub": "Pub/Sub", "@stream": "Streams", "@blocking": "Blocking",
    "@bitmap": "Bitmaps", "@hyperloglog": "HyperLogLog", "@geo": "Geo", "@string": "Strings", "@hash": "Hashes",
    "@list": "Lists", "@set": "Sets", "@sortedset": "Sorted sets", "@admin": "Administration",
    "@connection": "Connections", "@keyspace": "Keys",
}

# Valkey gives these no such category, only their subcommands have one.
CONTAINERS = {
    "SCRIPT": "Scripts and functions", "FUNCTION": "Scripts and functions", "PUBSUB": "Pub/Sub",
    "XGROUP": "Streams", "XINFO": "Streams",
}


def read_lines(name):
    lines = (HERE / name).read_text().splitlines()
    return [line for line in lines if line and not line.startswith("#")]


def read_cases():
    return read_lines("cases.txt")


def commands():
    for number, case in enumerate(read_cases()):
        names = {"K": f"k{number}:a", "K2": f"k{number}:b", "K3": f"k{number}:c", "P*": f"k{number}:*"}
        for step, command in enumerate(case.split(" | ")):
            words = [names.get(word, word) for word in command.split()]
            yield f"{number}.{step}", " ".join(words)


def read_results(path):
    lines = path.read_text(errors="replace").splitlines()
    return dict(line.split("\t", 1) for line in lines if "\t" in line)


def comparable(command, reply):
    if command.startswith(DESCRIBES_SERVER):
        return reply.startswith("ERR: ")
    if command.split()[0] in ANY_ORDER:
        return sorted(reply)
    return reply


def cell(text):
    short = text if len(text) <= 120 else text[:117] + "..."
    return short.replace("|", "\\|").replace("<", "&lt;")


def read_commands(path):
    return {command[0].upper(): command for command in json.loads(path.read_text())}


def report_missing_commands(results):
    valkey = read_commands(results / "commands.valkey")
    hotkeep = read_commands(results / "commands.hotkeep")
    missing = sorted(valkey.keys() - hotkeep.keys())
    groups = {}
    for name in missing:
        categories = valkey[name][6]
        group = next((group for category, group in GROUPS.items() if category in categories), "Other")
        group = CONTAINERS.get(name, group)
        groups.setdefault(group, []).append(name)
    print(f"hotkeep lacks {len(missing)} of the {len(valkey)} commands of Valkey, subcommands not counted.\n")
    print("| Group | Missing | Commands |\n|---|---|---|")
    for group in [*GROUPS.values(), "Other"]:
        if group in groups:
            print(f"| {group} | {len(groups[group])} | {', '.join(groups[group])} |")
    print()


def report(results, clients):
    sent = dict(commands())
    cases = read_cases()
    supported = read_commands(results / "commands.hotkeep").keys()
    without_method = set(supported)
    failed_methods = []
    differences = {}
    unknown_to_valkey = set()
    failed_on_valkey = {name: set() for name in sent}
    complete = True
    print("| Client | Cases | Different | Methods | Different | Commands called by a method |\n|---|---|---|---|---|---|")
    for client in clients:
        valkey = read_results(results / f"{client}.valkey")
        hotkeep = read_results(results / f"{client}.hotkeep")
        methods = [name for name in valkey if name not in sent]
        if valkey.keys() != hotkeep.keys() or not sent.keys() <= valkey.keys() or not methods:
            print(f"| {client} | did not finish | | | | |")
            complete = False
            continue
        different_cases = set()
        for name, command in sent.items():
            case = cases[int(name.split(".")[0])]
            if valkey[name].startswith("ERR: "):
                failed_on_valkey[name].add(client)
            if "unknown command" in valkey[name] or "unknown subcommand" in valkey[name]:
                unknown_to_valkey.add(command)
            # Only the first difference of a case counts, the later ones can follow from it.
            if case in different_cases:
                continue
            if comparable(command, valkey[name]) != comparable(command, hotkeep[name]):
                different_cases.add(case)
                differences.setdefault(case, []).append((client, valkey[name], hotkeep[name]))
        # The name of a method call lists the commands it stands for.
        words = {word for name in methods for word in name.upper().split()}
        called = supported & words.union(*(SENT_BY.get(name, set()) for name in methods))
        without_method -= called
        failed_methods += [
            f"{client}: {name}: {valkey[name]}" for name in methods
            if "ERR: " in valkey[name] and name not in MAY_FAIL
        ]
        different_methods = [name for name in methods if valkey[name] != hotkeep[name]]
        for name in different_methods:
            differences.setdefault("method: " + name, []).append((client, valkey[name], hotkeep[name]))
        print(f"| {client} | {len(cases)} | {len(different_cases)} | {len(methods)} | {len(different_methods)} "
              f"| {len(called)} of {len(supported)} |")
    if differences:
        print("\n| Case | Clients | Valkey | hotkeep |\n|---|---|---|---|")
    for case, found in differences.items():
        names = "all" if len(found) == len(clients) else ", ".join(client for client, _, _ in found)
        print(f"| {cell(case)} | {names} | {cell(found[0][1])} | {cell(found[0][2])} |")
    known = set(read_lines("known-differences.txt"))
    for case in sorted(differences.keys() - known):
        print(f"\nThis difference is not in known-differences.txt: {case}")
        complete = False
    # Only a note, so that the change that removes a difference does not fail.
    for case in sorted(known - differences.keys()) if complete else []:
        print(f"\nNo difference any more, take it out of known-differences.txt: {case}")
    if unknown_to_valkey:
        print("\nValkey does not know these commands, so they compare nothing: " + ", ".join(sorted(unknown_to_valkey)))
    if without_method:
        print("\nNo client calls these commands by a method, they are at most sent as words: "
              + ", ".join(sorted(without_method)))
    # A wrong call of a method fails on both servers alike and would compare nothing.
    for failure in failed_methods:
        print(f"\nThis method fails on Valkey: {failure}")
        complete = False
    # An error of the client itself is the same on both servers and would hide a difference.
    for name, failed in failed_on_valkey.items():
        if 0 < len(failed) < len(clients):
            print(f"\n{sent[name]} fails on Valkey only with some clients: " + ", ".join(sorted(failed)))
            complete = False
    return complete


if sys.argv[1] == "commands":
    print("\n".join(f"{name}\t{command}" for name, command in commands()))
else:
    report_missing_commands(Path(sys.argv[2]))
    if not report(Path(sys.argv[2]), sys.argv[3:]):
        sys.exit("a reply differs, a client did not finish, or one failed on Valkey where others did not")
