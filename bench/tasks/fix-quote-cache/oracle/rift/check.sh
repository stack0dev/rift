set -e
rift check . > /dev/null
rift run . --entry oracle.main > actual.txt
diff -q actual.txt expected.txt > /dev/null
