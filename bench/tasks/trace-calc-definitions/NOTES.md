# trace-calc-definitions

Kind: find a fault from a failing run. Domain: a small interpreter (a calculator language with variables and functions). Difficulty: hard. 481 lines in three files.

The fault: `walk` in `interpreter.ts` visits every node of an expression but does not go below a `negate` node (a unary minus). Three checks are built on `walk`, so all three are blind to anything under a minus sign:

- `check` (rules 1 and 2): `fn f(a) = -(a * ghost)` is accepted although `ghost` does not exist; so is a call to an unknown function, or a call with the wrong number of arguments, under a minus.
- `variablesUsedBy` (rule 4): `unset v` is allowed while a function reads `v` under a minus.
- `functionsCalledBy` (rule 4): a function can be redefined, with another number of parameters, while another function calls it under a minus.

In `failing-input.txt` (1,000 lines), line 151 defines `f47(a) = -(v46 * a)`, line 152 unsets `v46` (must be refused with `in_use`, is accepted), and line 760 is the first call of `f47`, where the evaluator finds no value and throws. The crash is 608 lines after the cause and the stack trace is all evaluator. A second trap of the other kind is at line 560 (a definition that must be refused), called at line 960, after the crash.

The fix is one case added to `walk`. Changing the evaluator to report `unknown_name` at the call instead fails the hidden check: the error must be printed at the definition or the `unset`, and later calls of a refused definition must be `unknown_function`.

Hidden input: 3,600 lines made by `_work/gen/calc.mjs` with seed 58, with 13 traps of both kinds and with statements such as `print -ghost3`, which the starter crashes on at once. The generator builds expression trees, evaluates them itself and prints them as text with only the parentheses that are needed (plus some redundant ones), so it shares nothing with the interpreter; its predicted output is identical to the reference solution's for both inputs. The generator leaves out statements whose value goes beyond 10^10, so every value is far inside the range of a 64-bit integer.

Division drops the fraction toward zero and `%` takes the sign of the left operand; a port must do the same.
