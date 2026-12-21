from __future__ import annotations

import asyncio
import sys

from pipeline import Transfer, settle


async def main() -> None:
    raw = sys.stdin.read()
    init: dict[str, int] = {}
    txs: list[Transfer] = []
    for line_raw in raw.splitlines():
        line = line_raw.strip()
        if not line:
            continue
        parts = line.split(" ")
        if parts[0] == "INIT":
            init[parts[1]] = int(parts[2])
        elif parts[0] == "TX":
            txs.append(
                Transfer(
                    id=int(parts[1]),
                    from_account=parts[2],
                    to_account=parts[3],
                    amount=int(parts[4]),
                    delay_ms=int(parts[5]),
                )
            )

    s = await settle(init, txs)
    print(f"APPLIED {s.applied}")
    print(f"REJECTED {s.rejected}")
    print(f"SKIPPED_DUP {s.skipped_dup}")
    keys = sorted(s.balances.keys())
    total = sum(s.balances.get(k, 0) for k in keys)
    print(f"TOTAL_BALANCE {total}")
    for k in keys:
        print(f"BAL {k} {s.balances.get(k, 0)}")


if __name__ == "__main__":
    asyncio.run(main())
