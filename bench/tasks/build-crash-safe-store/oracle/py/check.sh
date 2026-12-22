#!/bin/sh
set -eu
mypy --strict --no-incremental . >/dev/null
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
"$PY" -s -E crash_driver.py -- "$PY" -s -E main.py > actual.txt
diff -u expected.txt actual.txt
