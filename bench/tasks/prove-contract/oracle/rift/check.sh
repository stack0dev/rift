set -e
rift check --deny-open . > /dev/null
rift run . --entry oracle_driver.run_oracle > actual.txt
diff -q actual.txt expected.txt > /dev/null
