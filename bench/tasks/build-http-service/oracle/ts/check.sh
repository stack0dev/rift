#!/bin/sh
set -eu
tsc -p .
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
"$PY" client.py node --experimental-strip-types --no-warnings main.ts --port 0 --secret whsec_bench_v2_9f3a1c > actual.txt
diff -u expected.txt actual.txt
