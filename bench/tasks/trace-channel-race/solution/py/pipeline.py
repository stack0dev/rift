from __future__ import annotations

import asyncio
from dataclasses import dataclass


@dataclass(frozen=True)
class Transfer:
    id: int
    from_account: str
    to_account: str
    amount: int
    delay_ms: int


@dataclass(frozen=True)
class _Checked:
    tx: Transfer
    fee: int
    struct_ok: bool


@dataclass(frozen=True)
class Summary:
    applied: int
    rejected: int
    skipped_dup: int
    balances: dict[str, int]


async def settle(
    initial: dict[str, int],
    transfers: list[Transfer],
) -> Summary:
    balances: dict[str, int] = dict(initial)
    if "FEE_POOL" not in balances:
        balances["FEE_POOL"] = 0

    seen: set[int] = set()
    unique: list[Transfer] = []
    skipped_dup = 0
    for tx in transfers:
        if tx.id in seen:
            skipped_dup += 1
        else:
            seen.add(tx.id)
            unique.append(tx)

    jobs: asyncio.Queue[Transfer | None] = asyncio.Queue()
    for tx in unique:
        jobs.put_nowait(tx)
    for _ in range(4):
        jobs.put_nowait(None)

    collected: list[_Checked] = []

    async def worker() -> None:
        while True:
            tx = await jobs.get()
            if tx is None:
                return
            if tx.delay_ms > 0:
                await asyncio.sleep(tx.delay_ms / 1000.0)
            struct_ok = tx.amount > 0 and tx.from_account != tx.to_account
            fee = tx.amount // 100 if struct_ok else 0
            collected.append(_Checked(tx=tx, fee=fee, struct_ok=struct_ok))

    await asyncio.gather(*(worker() for _ in range(4)))

    collected.sort(key=lambda c: c.tx.id)
    applied = 0
    rejected = 0
    for c in collected:
        from_b = balances.get(c.tx.from_account, 0)
        need = c.tx.amount + c.fee
        if c.struct_ok and from_b >= need:
            balances[c.tx.from_account] = from_b - need
            balances[c.tx.to_account] = balances.get(c.tx.to_account, 0) + c.tx.amount
            balances["FEE_POOL"] = balances.get("FEE_POOL", 0) + c.fee
            applied += 1
        else:
            rejected += 1

    return Summary(
        applied=applied,
        rejected=rejected,
        skipped_dup=skipped_dup,
        balances=balances,
    )
