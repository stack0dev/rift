export interface Transfer {
  id: number;
  from: string;
  to: string;
  amount: number;
  delayMs: number;
}

interface Checked {
  tx: Transfer;
  fee: number;
  structOk: boolean;
}

export interface Summary {
  applied: number;
  rejected: number;
  skippedDup: number;
  balances: Map<string, number>;
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export async function settle(
  initial: Map<string, number>,
  transfers: Transfer[],
): Promise<Summary> {
  const balances = new Map<string, number>(initial);
  if (!balances.has("FEE_POOL")) balances.set("FEE_POOL", 0);

  const seen = new Set<number>();
  const unique: Transfer[] = [];
  let skippedDup = 0;
  for (const tx of transfers) {
    if (seen.has(tx.id)) {
      skippedDup += 1;
    } else {
      seen.add(tx.id);
      unique.push(tx);
    }
  }

  let cursor = 0;
  const collected: Checked[] = [];
  const workers = Array.from({ length: 4 }, async () => {
    while (true) {
      const idx = cursor;
      if (idx >= unique.length) return;
      cursor += 1;
      const tx = unique[idx];
      if (tx.delayMs > 0) await sleep(tx.delayMs);
      const structOk = tx.amount > 0 && tx.from !== tx.to;
      const fee = structOk ? Math.floor(tx.amount / 100) : 0;
      collected.push({ tx, fee, structOk });
    }
  });

  await Promise.all(workers);

  collected.sort((a, b) => a.tx.id - b.tx.id);
  let applied = 0;
  let rejected = 0;
  for (const c of collected) {
    const fromB = balances.get(c.tx.from) ?? 0;
    const need = c.tx.amount + c.fee;
    if (c.structOk && fromB >= need) {
      balances.set(c.tx.from, fromB - need);
      balances.set(c.tx.to, (balances.get(c.tx.to) ?? 0) + c.tx.amount);
      balances.set("FEE_POOL", (balances.get("FEE_POOL") ?? 0) + c.fee);
      applied += 1;
    } else {
      rejected += 1;
    }
  }

  return { applied, rejected, skippedDup, balances };
}
