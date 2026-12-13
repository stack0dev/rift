"""Run the compiler repair, static analysis, and replay demo from the repository root."""

import json
from pathlib import Path
import subprocess
import tempfile

from toolchain import HERE, RACE, RIFT

SOURCE = """module report

function show(total: I64) -> Unit
{
  print(text_of_int(total))
}

function main() -> Unit
effects { io }
{
  show(42)
}
"""


def main():
    with tempfile.TemporaryDirectory(prefix="rift-demo-") as tmp:
        project = Path(tmp)
        file = project / "report.rift"
        file.write_text(SOURCE)
        result = subprocess.run([RIFT, "check", "--json", project], capture_output=True, timeout=10)
        check = json.loads(result.stdout)
        error = check["diagnostics"][0]
        if result.returncode == 0 or error["code"] != "EFF001":
            raise ValueError(check)
        print(error["message"], flush=True)
        print(json.dumps(error["repairs"][0], indent=2), flush=True)
        subprocess.run([RIFT, "fix", project], check=True, timeout=10)
        if file.read_text() != SOURCE.replace("show(total: I64) -> Unit", "show(total: I64) -> Unit\neffects { io }"):
            raise ValueError("Unexpected repair")
        binary = project / "report"
        subprocess.run([RIFT, "build", project, "--aot-c", "-o", binary], check=True, timeout=60)
        output = subprocess.check_output([binary], timeout=10)
        if output != b"42\n":
            raise ValueError(output)
        print("The compiled program printed 42.", flush=True)

    subprocess.run([RIFT, "check", "--deny-open", HERE / "rift/sieve.rift"], check=True, timeout=10)
    path = RACE / "rift"
    outputs = []
    for threads in (1, 8):
        result = subprocess.check_output(
            [RIFT, "run", path, "--tasks", str(threads), "--replay", path / "failing.trace"],
            stdin=subprocess.DEVNULL, timeout=30,
        )
        outputs.append(result)
        line = next(line for line in result.decode().splitlines() if line.startswith("BAL alice "))
        print(f"{threads} worker(s)   {line}")
    if outputs[0] != outputs[1] or b"BAL alice -165\n" not in outputs[0]:
        raise ValueError("The replay did not reproduce the recorded overdraft")


if __name__ == "__main__":
    main()
