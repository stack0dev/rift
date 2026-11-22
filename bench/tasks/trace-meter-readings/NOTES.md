# trace-meter-readings

Kind: find a fault from a failing run. Domain: utility meter readings (counters that start again at 0). Difficulty: medium. 251 lines in two files.

The fault: a meter record holds both `digits` and `range` (10 to the power of digits). `MeterBook.swap` sets the new device's `digits` and counter but leaves `range` at the old device's value. The out-of-range test uses `digits` and is right; the usage calculation and the plausibility test use `range` and are wrong after a swap to a device with another number of digits.

- New device with fewer digits: when its counter passes the top and starts again, the usage is worked out with the old, larger range, comes out far above half that range, and the reading is refused as implausible. So is every reading after it, until the counter climbs past the last accepted value again. The usage in between is lost.
- New device with more digits: readings that are plausible for the new device but mean more than half the old range are refused, and a typing error that is implausible for the new device can be accepted.

In `failing-input.txt` (1,200 lines): line 160 is `swap 21 M004 4 9668`, replacing a seven-digit device with a four-digit one near the top of its range. The counter passes 9999 a few readings later; from then on the starter refuses M004's readings. Line 930 is the first audit of M004, where the program stops. The crash is 770 lines after the swap. The program prints its output only at the end, so the refused readings are not visible when it crashes.

The fix is one line in `swap`. Removing the plausibility test or loosening the audit fails the hidden check, which has real typing errors that must be refused and 176 audits.

Hidden input: 5,000 lines made by `_work/gen/meters.mjs` with seed 52: 30 meters, swaps to any number of digits (40 to fewer digits), implausible and out-of-range readings. The generator has its own model and its predicted output is identical to the reference solution's for both inputs.

Largest values: counters below 10^7 and totals below 10^6, so any integer type of 32 bits or more is enough.
