# trace-statement-match

Kind: find a fault from a failing run. Domain: data reconciliation (payment records against a bank statement). Difficulty: medium. 353 lines in three files.

The fault: `Reconciler.onBank` remembers a bank line's key (date and sequence number) as delivered only after it has found the payment's book record. When the bank line arrives before the book line, the function returns early, with the line stored as waiting, and the key is never remembered. A replay of that line is then taken for a new bank line. When the book line arrives, both copies are attached to the payment, and the second becomes a `double_payment` (or a second `unknown_at_bank` when the book line never arrives). Rule 2 says a replay is ignored whether or not the payment is known yet.

The program does not crash, and its own count check passes, because the replay is counted as a bank line and gets a result. The wrong lines appear in the exceptions and the summary, far from the place where the replay was accepted, and replays that arrive after the book line are handled correctly, which hides the pattern. In `failing-input.txt` (1,334 lines) 18 false double payments are printed and the summary counts are wrong; 50 output lines differ from the correct report.

The fix moves one statement: record the key as soon as the line is known not to be a replay. Removing duplicates at report time by comparing amounts is not correct: a real second bank line with the same amount is a double payment (the inputs have those), and the hidden input has a replay that names another payment and amount than the line it repeats, which must still be ignored.

Hidden input: 5,384 lines made by `_work/gen/reconcile.mjs` with seed 66 (399 replays, 218 of them while the line they repeat is still waiting for its book record). The generator has its own one-pass model of the rules and its report is identical to the reference solution's for both inputs.
