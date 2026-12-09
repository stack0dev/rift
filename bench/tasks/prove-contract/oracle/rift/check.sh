set -e
rift check --deny-open settlement.rift > /dev/null
rift check . > /dev/null
rift run . --entry oracle_driver.run_oracle > actual.txt
diff -q actual.txt expected.txt > /dev/null
