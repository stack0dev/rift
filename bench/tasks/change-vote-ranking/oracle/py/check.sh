set -e
mypy --strict --no-incremental . > /dev/null
python3 oracle.py > actual.txt
diff -q actual.txt expected.txt > /dev/null
