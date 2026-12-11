#!/bin/sh
set -eu
rift check . >/dev/null
PY=python3
command -v python3 >/dev/null 2>&1 || PY=python
"$PY" server_check.py -- rift run . -- > actual.txt
diff -u expected.txt actual.txt
