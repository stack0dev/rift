#!/bin/sh
set -eu
rift check . >/dev/null
rift run . --entry oracle_driver.run_oracle > actual.txt
diff -u expected.txt actual.txt
