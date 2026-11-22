set -e
rift check . > /dev/null
rift run . < input.txt > actual.txt
diff -q actual.txt expected.txt > /dev/null
