#!/bin/sh
set -eu
rift check . >/dev/null
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
rift run . --entry oracle_ref_driver.run_ref > actual.txt
"$PY" mutation_check.py rift >> actual.txt
diff -u expected.txt actual.txt
