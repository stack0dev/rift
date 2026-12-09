export interface Transfer {
  id: number;
  from: string;
  to: string;
  amount: number;
  delayMs: number;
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
  const snapshot = new Map<string, number>(balances);

  // BUG 2: eagerly retries slow jobs without deduplicating by id
  const queue: Transfer[] = [];
  for (const tx of transfers) {
    queue.push(tx);
    if (tx.delayMs >= 15) {
      queue.push({ ...tx, delayMs: 0 });
    }
  }

  let applied = 0;
  let rejected = 0;
  const skippedDup = 0;
  let timedOut = false;

  const workers = Array.from({ length: 4 }, async () => {
    while (queue.length > 0 && !timedOut) {
      const tx = queue.shift()!;
      if (tx.delayMs > 0) await sleep(tx.delayMs);
      if (timedOut) return;
      const fee = Math.floor(tx.amount / 100);
      // BUG 1: checks stale initial snapshot instead of live serialized ledger
      const bal = snapshot.get(tx.from) ?? 0;
      const ok = tx.amount > 0 && tx.from !== tx.to && bal >= tx.amount + fee;
      if (ok) {
        balances.set(tx.from, (balances.get(tx.from) ?? 0) - tx.amount - fee);
        balances.set(tx.to, (balances.get(tx.to) ?? 0) + tx.amount);
        balances.set("FEE_POOL", (balances.get("FEE_POOL") ?? 0) + fee);
        applied += 1;
      } else {
        rejected += 1;
      }
    }
  });

  // BUG 3: short timeout drops slow in-flight jobs
  await Promise.race([
    Promise.all(workers),
    sleep(5).then(() => {
      timedOut = true;
    }),
  ]);

  return { applied, rejected, skippedDup, balances };
}
