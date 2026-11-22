# fix-vending-change

Kind: fix a bug from a report. Domain: vending machine change. Difficulty: hard. 169 lines.

The fault: `makeChange` is greedy. It takes as many coins of the highest value as fit, then the next value, and gives up if something is left. With a limited stock, or with coin values where a larger coin is not a multiple of the smaller ones, that is wrong in two ways:

- it fails although the change can be made (0.60 from one 0.50 and three 0.20: after the 0.50 nothing makes 0.10), which rule 5 forbids;
- it succeeds with more coins than needed (30 from coins of 25, 10 and 1: 25 and five 1s, where three 10s do), which rule 4 forbids.

Greedy is right for every amount when the machine has plenty of every value of a usual currency, which is what the sample in `main.ts` and most quick tests look like. The fix needs a search over how many coins of each value to use (the reference tries the higher counts first and keeps a later way only when it uses strictly fewer coins, which also gives the tie-break of rule 4). A fix that only retries greedy without the highest coin passes the reported case and fails others (for example 60 from one 30, three 20s, four 15s).

The check runs `makeChange` on 45 stock-and-amount pairs over six coin systems and 19 sales through `sell`, including refusals in rule order and proof that a refused sale changes nothing.

Language independence: the fault is the choice of algorithm. Coins are a list of value and count records; amounts are whole cents.
