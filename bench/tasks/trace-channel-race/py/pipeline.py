from __future__ import annotations

import asyncio
from collections import deque
from dataclasses import dataclass


@dataclass(frozen=True)
class Transfer:
    id: int
    from_account: str
    to_account: str
    amount: int
    delay_ms: int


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
    snapshot: dict[str, int] = dict(balances)

    queue: deque[Transfer] = deque()
    for tx in transfers:
        queue.append(tx)
        if tx.delay_ms >= 15:
            queue.append(
                Transfer(
                    id=tx.id,
                    from_account=tx.from_account,
                    to_account=tx.to_account,
                    amount=tx.amount,
                    delay_ms=0,
                )
            )

    applied = 0
    rejected = 0
    skipped_dup = 0
    timed_out = False

    async def worker() -> None:
        nonlocal applied, rejected
        while queue and not timed_out:
            tx = queue.popleft()
            if tx.delay_ms > 0:
                await asyncio.sleep(tx.delay_ms / 1000.0)
            if timed_out:
                return
            fee = tx.amount // 100
            bal = snapshot.get(tx.from_account, 0)
            ok = (
                tx.amount > 0
                and tx.from_account != tx.to_account
                and bal >= tx.amount + fee
            )
            if ok:
                balances[tx.from_account] = (
                    balances.get(tx.from_account, 0) - tx.amount - fee
                )
                balances[tx.to_account] = balances.get(tx.to_account, 0) + tx.amount
                balances["FEE_POOL"] = balances.get("FEE_POOL", 0) + fee
                applied += 1
            else:
                rejected += 1

    worker_tasks: list[asyncio.Task[None]] = [
        asyncio.create_task(worker()) for _ in range(4)
    ]
    _done, pending = await asyncio.wait(worker_tasks, timeout=0.005)
    if pending:
        timed_out = True
        for task in pending:
            task.cancel()
        await asyncio.gather(*pending, return_exceptions=True)

    return Summary(
        applied=applied,
        rejected=rejected,
        skipped_dup=skipped_dup,
        balances=balances,
    )
