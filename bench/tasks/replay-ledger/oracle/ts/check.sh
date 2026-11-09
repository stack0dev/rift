set -e
tsc -p . > /dev/null
node --experimental-strip-types --no-warnings ledger.ts < input.txt > actual.txt
diff -q actual.txt expected.txt > /dev/null
