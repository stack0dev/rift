#!/bin/sh
set -eu
mypy --strict --no-incremental . > /dev/null
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
"$PY" -c 'import subprocess, sys
p = subprocess.run([sys.executable, "oracle_driver.py"], capture_output=True, text=True, timeout=10)
if p.returncode != 0:
    sys.stderr.write(p.stderr)
    sys.exit(p.returncode)
open("actual.txt", "w", encoding="utf-8", newline="\n").write(p.stdout.replace("\r\n", "\n"))
'
diff -u expected.txt actual.txt
