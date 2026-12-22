#!/bin/sh
set -eu
mypy --strict --no-incremental . >/dev/null
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
"$PY" -s -E client.py "$PY" -s -E main.py --port 0 --secret whsec_bench_v2_9f3a1c > actual.txt
diff -u expected.txt actual.txt
