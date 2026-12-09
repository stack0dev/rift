set -e
tsc -p . > /dev/null
node --experimental-strip-types --no-warnings main.ts < input.txt > out1.txt
node --experimental-strip-types --no-warnings main.ts < input.txt > out2.txt
diff -q out1.txt expected.txt > /dev/null
diff -q out2.txt expected.txt > /dev/null
