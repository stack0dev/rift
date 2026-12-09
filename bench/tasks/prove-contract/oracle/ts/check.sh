set -e
tsc -p . > /dev/null
node --experimental-strip-types --no-warnings oracle_driver.ts > actual.txt
diff -q actual.txt expected.txt > /dev/null
