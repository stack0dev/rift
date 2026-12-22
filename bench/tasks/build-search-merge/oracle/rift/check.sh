#!/bin/sh
set -eu
rift check . >/dev/null
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
"$PY" -c 'import shutil, subprocess, sys
p = subprocess.run([shutil.which("rift") or "rift", "run", ".", "--entry", "oracle_driver.run_oracle"], capture_output=True, text=True, timeout=10)
if p.returncode != 0:
    sys.stderr.write(p.stderr)
    sys.exit(p.returncode)
open("actual.txt", "w", encoding="utf-8", newline="\n").write(p.stdout.replace("\r\n", "\n"))
'
diff -u expected.txt actual.txt
