# trace-points-expiry

Kind: find a fault from a failing run. Domain: loyalty points with expiry. Difficulty: hard. 274 lines in two files.

The fault: `refund` in `points.ts` gives the points of a redemption back as a new lot earned on the day of the refund. Rule 4 says the points go back to the lots they were taken from and keep the expiry they always had, and that points whose expiry has passed by the day of the refund are lost. The program does not record which lots a redemption took from, so it cannot follow the rule; the fix has to add that record to a redemption and use it in `refund` (the reference stores, per redemption, the position of each lot and the points taken; lots are never removed from the list, so positions stay valid).

Two rules interact: oldest-first use (rule 3) decides where points came from, and expiry (rule 1) decides what a refund is worth. The effect shows only when the original lot expires, up to a year after the refund.

In `failing-input.txt` (1,400 lines, 802 days) the program does not stop. The first wrong line is 875, `balance ellis`, 6310 where 6270 is right; ellis has refunds on lines 40 to 789. In all, 20 output lines are wrong, among them refund lines late in the file that should report lost points, and the closing totals.

Hidden input: 4,500 lines from `_work/gen/points.mjs`, seed 47, covering 2,703 days, with 254 refunds that lose points. The generator runs a correct model and a model with the starter's fault; the faulty one gets 1,412 lines wrong. The correct model's output equals the reference solution's for both inputs.

Language independence: the fault is a missing piece of state and a wrong rule, in a program made of records, lists and functions that return new values. Days and points are whole numbers.
