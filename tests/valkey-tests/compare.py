import re
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).parent
MAY_PASS = ("Passes only sometimes: ", "Passes without a check: ")


def read_left_out():
    left_out, reason = {}, None
    for line in (HERE / "left-out.txt").read_text().splitlines():
        if line.startswith("# "):
            reason = line[2:]
        elif line:
            if line in left_out:
                sys.exit(f"Twice in left-out.txt: {line}")
            left_out[line] = reason
    return left_out


def read_counts():
    lines = (HERE / "counts.txt").read_text().splitlines()
    return {file: int(count) for file, count in map(str.split, lines)}


# A name that a file uses again gets the number of its use.
# A test that waits can print dots before its result, on the same line.
def read_results(directory, file):
    path = Path(directory) / file
    output = path.read_text(errors="replace") if path.exists() else ""
    output = re.sub(r"\x1b\[[0-9;]*m", "", output)
    results, uses = {}, Counter()
    for status, text in re.findall(r"^\.*\[(ok|err|skip)\]: (.*)", output, re.M):
        if status == "ok":
            text = re.sub(r" \(\d+ ms\)$", "", text)
        elif status == "err":
            text = text.split(f" in tests/unit/{file}.tcl")[0]
        uses[text] += 1
        number = f" #{uses[text]}" if uses[text] > 1 else ""
        results[f"{file}: {text}{number}"] = status
    return results, f"done]: unit/{file} " in output


# The lines after the name of a failed test say what was wrong.
def read_reasons(directory, file):
    path = Path(directory) / file
    output = path.read_text(errors="replace") if path.exists() else ""
    output = re.sub(r"\x1b\[[0-9;]*m", "", output)
    found = re.findall(r"^\.*\[err\]: (.*(?:\n(?!\.*\[).+){0,6})", output, re.M)
    return [text.replace("\n", "\n    ") for text in found]


def report(directory):
    left_out, counts, results, problems = read_left_out(), read_counts(), {}, []
    for file, count in counts.items():
        found, ended = read_results(directory, file)
        results.update(found)
        if not ended:
            problems.append(f"{file}: the file did not run to its end")
        if len(found) != count:
            problems.append(f"{file}: {len(found)} tests ran, not {count}")
    for test, status in results.items():
        reason = left_out.get(test)
        if reason is None and status != "ok":
            problems.append(f"{test}: fails, but is not left out")
        elif reason and status == "ok" and not reason.startswith(MAY_PASS):
            problems.append(f"{test}: passes, so it must leave left-out.txt")
    problems += [f"{test}: left out, but did not run" for test in left_out if test not in results]

    print(f"{sum(status == 'ok' for status in results.values())} of {len(results)} tests of Valkey pass. Left out:\n")
    for reason, count in Counter(left_out.values()).items():
        print(f"- {count}: {reason}")
    if problems:
        print(f"\n{len(problems)} problems:\n")
        print("\n".join(f"- {problem}" for problem in problems))
        failed = {test.split(": ")[0] for test, status in results.items() if status == "err" and test not in left_out}
        for file in sorted(failed):
            print(f"\n{file}:\n")
            print("\n".join(f"- {reason}" for reason in read_reasons(directory, file)))
    sys.exit(bool(problems))


report(sys.argv[1])
