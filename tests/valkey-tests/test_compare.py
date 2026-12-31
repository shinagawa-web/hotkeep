import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

HERE = Path(__file__).parent


# A test of cluster/base prints a dot for each second that it waits, before its result.
def compare_with_dots():
    lines = [f"[ok]: test {number} (1 ms)" for number in range(12)]
    lines += ["..[ok]: test that waits (2239 ms)", "[1/1 done]: unit/cluster/base (9 seconds)"]
    with TemporaryDirectory() as directory:
        file = Path(directory) / "cluster/base"
        file.parent.mkdir()
        file.write_text("\n".join(lines))
        command = [sys.executable, HERE / "compare.py", directory]
        return subprocess.run(command, capture_output=True, text=True).stdout


problems = [line for line in compare_with_dots().splitlines() if "cluster/base: " in line and "tests ran" in line]
sys.exit("\n".join(problems) or 0)
