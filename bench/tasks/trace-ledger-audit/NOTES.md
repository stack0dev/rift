# trace-ledger-audit

Kind: find a fault from a failing run. Domain: account ledger with transfers, reversals and card holds. Difficulty: medium. 401 lines.

The fault: `Ledger.reverse` marks the transfer as reversed before it checks that the receiving account has the money. When the reversal is refused with `insufficient_funds`, the mark stays (rule 8 says a refused command changes nothing). Two things follow. The journal, which the audit replays, now counts the transfer as undone although no money moved, so the next `audit` finds a difference. And a later, legitimate second try of the reversal is refused with `already_reversed`.

In `failing-input.txt` (900 lines) the refused reversal is at line 142, the second try at line 161, and the first audit after that at line 647, where the program stops. Earlier audits do not exist in that stretch, so the crash is about 500 lines after the cause, and the message names an account, not the transfer.

The fix is to set the mark after the funds check (one line moves). A change that weakens the audit, or skips the failing account, fails the hidden check because the balances and the `already_reversed` lines differ.

Hidden input: 4,201 lines made by `_work/gen/ledger.mjs` with seed 77 (14 such refused reversals, 89 audits). The generator holds its own model of the rules, written separately from the program, and its predicted output is identical to the reference solution's output for both the failing input and the hidden input.

The program reads all of standard input at once. `node.d.ts` declares the one platform function it needs, because no type package is installed; a port does not need an equivalent.
