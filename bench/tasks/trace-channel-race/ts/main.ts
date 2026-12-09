import { readFileSync } from "node:fs";
import { settle, type Transfer } from "./pipeline.ts";

async function main(): Promise<void> {
  const raw = readFileSync(0, "utf8");
  const init = new Map<string, number>();
  const txs: Transfer[] = [];
  for (const lineRaw of raw.split(/\r?\n/)) {
    const line = lineRaw.trim();
    if (!line) continue;
    const parts = line.split(" ");
    if (parts[0] === "INIT") {
      init.set(parts[1], Number.parseInt(parts[2], 10));
    } else if (parts[0] === "TX") {
      txs.push({
        id: Number.parseInt(parts[1], 10),
        from: parts[2],
        to: parts[3],
        amount: Number.parseInt(parts[4], 10),
        delayMs: Number.parseInt(parts[5], 10),
      });
    }
  }

  const s = await settle(init, txs);
  console.log("APPLIED " + String(s.applied));
  console.log("REJECTED " + String(s.rejected));
  console.log("SKIPPED_DUP " + String(s.skippedDup));
  const keys = Array.from(s.balances.keys()).sort();
  let total = 0;
  for (const k of keys) total += s.balances.get(k) ?? 0;
  console.log("TOTAL_BALANCE " + String(total));
  for (const k of keys) {
    console.log("BAL " + k + " " + String(s.balances.get(k) ?? 0));
  }
}

void main();
