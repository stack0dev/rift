#!/bin/sh
set -eu
tsc -p .
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
"$PY" crash_driver.py -- node --experimental-strip-types --no-warnings main.ts > actual.txt
diff -u expected.txt actual.txt
