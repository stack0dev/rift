#!/bin/sh
set -eu
tsc -p .
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
node --experimental-strip-types --no-warnings oracle_ref_driver.ts > actual.txt
"$PY" mutation_check.py ts >> actual.txt
diff -u expected.txt actual.txt
