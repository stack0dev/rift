#!/bin/sh
set -eu
tsc -p .
node --experimental-strip-types --no-warnings oracle_driver.ts > actual.txt
diff -u expected.txt actual.txt
