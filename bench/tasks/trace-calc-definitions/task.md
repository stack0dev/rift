The calculator stops with an internal error when it runs the program in `failing-input.txt`:

    node --experimental-strip-types --no-warnings main.ts < failing-input.txt

The message is `internal error: no value for "v46"`, raised while a function is being called. The rules at the top of `interpreter.ts` are written so that this cannot happen: by rule 5, a call of a defined function can fail only with a division by zero. So something that the rules forbid was accepted earlier in the program. Find the fault and fix it, so that the interpreter follows its rules for this program and for any other, and reports every problem on the line where the rules say it is reported. Keep the output format as it is.
