#!/bin/sh
set -eu
mypy --strict --no-incremental . > /dev/null
python3 -s -E main.py < input.txt > out1.txt
python3 -s -E main.py < input.txt > out2.txt
diff -q out1.txt expected.txt > /dev/null
diff -q out2.txt expected.txt > /dev/null
