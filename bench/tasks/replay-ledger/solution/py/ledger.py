"""Reads ledger events from standard input, one per line, and prints each account's
balance in cents, in the order accounts first appear:

  open ACCOUNT
  deposit ACCOUNT CENTS
  withdraw ACCOUNT CENTS
  transfer FROM TO CENTS

A withdrawal or transfer that would make a balance negative is refused and printed
as `refused: LINE`. Events for accounts that are not open are refused the same way.
"""

from __future__ import annotations

import sys

SIZES: dict[str, int] = {
    "open": 2,
    "deposit": 3,
    "withdraw": 3,
    "transfer": 4,
}


def main() -> None:
    balances: dict[str, int] = {}
    text = sys.stdin.read()
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    for line in lines:
        nxt = apply(balances, line)
        if nxt is None:
            print(f"refused: {line}")
        else:
            balances = nxt
    for account, cents in balances.items():
        print(f"{account} {cents}")


def amount(text: str) -> int | None:
    """A whole number of at least 1, written only with digits."""
    if not text or not all("0" <= ch <= "9" for ch in text):
        return None
    n = int(text)
    return n if n >= 1 else None


def apply(balances: dict[str, int], line: str) -> dict[str, int] | None:
    """The balances after one event, or None when the event is refused."""
    words = line.strip().split(" ")
    cmd = words[0]
    if SIZES.get(cmd) != len(words):
        return None
    nxt = dict(balances)
    if cmd == "open":
        nxt[words[1]] = 0
        return nxt
    if cmd == "deposit":
        cents = amount(words[2])
        before = balances.get(words[1])
        if cents is None or before is None:
            return None
        nxt[words[1]] = before + cents
        return nxt
    if cmd == "withdraw":
        cents = amount(words[2])
        before = balances.get(words[1])
        if cents is None or before is None or before < cents:
            return None
        nxt[words[1]] = before - cents
        return nxt
    if cmd == "transfer":
        cents = amount(words[3])
        from_bal = balances.get(words[1])
        to_bal = balances.get(words[2])
        if cents is None or from_bal is None or to_bal is None or from_bal < cents:
            return None
        nxt[words[1]] = from_bal - cents
        nxt[words[2]] = to_bal + cents
        return nxt
    return None


if __name__ == "__main__":
    main()
