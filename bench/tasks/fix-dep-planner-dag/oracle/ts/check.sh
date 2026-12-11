#!/bin/sh
set -eu
tsc -p .
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
"$PY" -c 'import shutil, subprocess, sys
p = subprocess.run([shutil.which("node") or "node", "--experimental-strip-types", "--no-warnings", "oracle_driver.ts"], capture_output=True, text=True, timeout=10)
if p.returncode != 0:
    sys.stderr.write(p.stderr)
    sys.exit(p.returncode)
open("actual.txt", "w", encoding="utf-8", newline="\n").write(p.stdout.replace("\r\n", "\n"))
'
diff -u expected.txt actual.txt
