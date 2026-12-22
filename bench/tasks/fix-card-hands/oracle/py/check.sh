#!/bin/sh
set -eu
mypy --strict --no-incremental . >/dev/null
python3 oracle.py > actual.txt
diff -u expected.txt actual.txt
