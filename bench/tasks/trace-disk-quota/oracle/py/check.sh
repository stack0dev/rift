set -e
mypy --strict --no-incremental . >/dev/null
python3 main.py < input.txt > actual.txt
diff -q actual.txt expected.txt >/dev/null
