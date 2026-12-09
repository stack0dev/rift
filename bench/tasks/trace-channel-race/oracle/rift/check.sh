set -e
rift check . > /dev/null
rift run . --tasks 1 < input.txt > out1.txt
rift run . --tasks 4 < input.txt > out4.txt
rift run . --tasks 8 < input.txt > out8.txt
diff -q out1.txt expected.txt > /dev/null
diff -q out4.txt expected.txt > /dev/null
diff -q out8.txt expected.txt > /dev/null
