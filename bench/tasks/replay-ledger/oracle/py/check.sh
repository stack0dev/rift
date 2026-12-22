#!/bin/sh
set -eu
mypy --strict --no-incremental . > /dev/null
python3 -s -E ledger.py < input.txt > actual.txt
diff -q actual.txt expected.txt > /dev/null
