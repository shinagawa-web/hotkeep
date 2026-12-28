"""Writes the commands of cases.txt for the clients, and reports where the replies of hotkeep differ from Valkey."""

import sys
from pathlib import Path

HERE = Path(__file__).parent

# The replies describe the server or are random, so only success or failure is compared.
DESCRIBES_SERVER = (
    "CLIENT ID", "CLIENT INFO", "CLIENT LIST", "TIME", "INFO", "COMMAND", "MEMORY", "LASTSAVE",
    "DBSIZE", "RANDOMKEY", "CONFIG", "OBJECT IDLETIME",
)
ANY_ORDER = {
    "HGETALL", "HKEYS", "HVALS", "SMEMBERS", "SINTER", "SUNION", "SDIFF", "KEYS", "SCAN", "SSCAN",
    "HSCAN", "SPOP",
}


def read_cases():
    lines = (HERE / "cases.txt").read_text().splitlines()
    return [line for line in lines if line and not line.startswith("#")]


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


def report(results, clients):
    sent = dict(commands())
    cases = read_cases()
    differences = {}
    unknown_to_valkey = set()
    failed_on_valkey = {name: set() for name in sent}
    complete = True
    print("| Client | Cases | Different | Methods | Different |\n|---|---|---|---|---|")
    for client in clients:
        valkey = read_results(results / f"{client}.valkey")
        hotkeep = read_results(results / f"{client}.hotkeep")
        methods = [name for name in valkey if name not in sent]
        if valkey.keys() != hotkeep.keys() or not sent.keys() <= valkey.keys() or not methods:
            print(f"| {client} | did not finish | | | |")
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
        different_methods = [name for name in methods if valkey[name] != hotkeep[name]]
        for name in different_methods:
            differences.setdefault("method: " + name, []).append((client, valkey[name], hotkeep[name]))
        print(f"| {client} | {len(cases)} | {len(different_cases)} | {len(methods)} | {len(different_methods)} |")
    if differences:
        print("\n| Case | Clients | Valkey | hotkeep |\n|---|---|---|---|")
    for case, found in differences.items():
        names = "all" if len(found) == len(clients) else ", ".join(client for client, _, _ in found)
        print(f"| {cell(case)} | {names} | {cell(found[0][1])} | {cell(found[0][2])} |")
    if unknown_to_valkey:
        print("\nValkey does not know these commands, so they compare nothing: " + ", ".join(sorted(unknown_to_valkey)))
    # An error of the client itself is the same on both servers and would hide a difference.
    for name, failed in failed_on_valkey.items():
        if 0 < len(failed) < len(clients):
            print(f"\n{sent[name]} fails on Valkey only with some clients: " + ", ".join(sorted(failed)))
            complete = False
    return complete


if sys.argv[1] == "commands":
    print("\n".join(f"{name}\t{command}" for name, command in commands()))
elif not report(Path(sys.argv[2]), sys.argv[3:]):
    sys.exit("a client did not finish, or failed on Valkey where others did not")
