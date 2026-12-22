from __future__ import annotations

from dataclasses import dataclass
import threading
from typing import Literal


@dataclass(frozen=True)
class LedgerEvent:
    event_id: str
    kind: Literal["credit", "debit"]
    account: str
    amount: int


@dataclass(frozen=True)
class Accepted:
    balance: int
    tag: Literal["accepted"] = "accepted"


@dataclass(frozen=True)
class Duplicate:
    balance: int
    tag: Literal["duplicate"] = "duplicate"


@dataclass(frozen=True)
class Conflict:
    tag: Literal["conflict"] = "conflict"


@dataclass(frozen=True)
class InsufficientFunds:
    balance: int
    tag: Literal["insufficient_funds"] = "insufficient_funds"


ApplyOutcome = Accepted | Duplicate | Conflict | InsufficientFunds


class Ledger:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._balances: dict[str, int] = {}
        self._by_id: dict[str, LedgerEvent] = {}
        self._history: dict[str, list[LedgerEvent]] = {}
        self._accepted_count = 0
        self._total_balance = 0

    def accepted_count(self) -> int:
        with self._lock:
            return self._accepted_count

    def get_balance(self, account: str) -> int:
        with self._lock:
            return self._balances.get(account, 0)

    def apply_event(self, ev: LedgerEvent) -> ApplyOutcome:
        with self._lock:
            cur = self._balances.get(ev.account, 0)
            prev = self._by_id.get(ev.event_id)
            if prev is not None:
                if prev.kind == ev.kind and prev.account == ev.account and prev.amount == ev.amount:
                    return Duplicate(balance=cur)
                return Conflict()

            if ev.kind == "credit":
                next_bal = cur + ev.amount
                next_total = self._total_balance + ev.amount
            else:
                if cur < ev.amount:
                    return InsufficientFunds(balance=cur)
                next_bal = cur - ev.amount
                next_total = self._total_balance - ev.amount

            self._balances[ev.account] = next_bal
            self._total_balance = next_total
            self._by_id[ev.event_id] = ev
            hist = self._history.get(ev.account)
            if hist is None:
                hist = []
                self._history[ev.account] = hist
            hist.append(ev)
            self._accepted_count += 1
            return Accepted(balance=next_bal)

    def account_history(self, account: str, limit: int | None = None) -> list[LedgerEvent]:
        with self._lock:
            full = self._history.get(account, [])
            if limit is None or limit >= len(full):
                return list(full)
            return list(full[-limit:])

    def summary(self) -> tuple[int, int, int]:
        with self._lock:
            return (len(self._balances), self._accepted_count, self._total_balance)
