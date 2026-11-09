import { readFileSync } from "node:fs";

/**
 * Reads ledger events from standard input, one per line, and prints each account's
 * balance in cents, in the order accounts first appear:
 *
 *   open ACCOUNT
 *   deposit ACCOUNT CENTS
 *   withdraw ACCOUNT CENTS
 *   transfer FROM TO CENTS
 *
 * A withdrawal or transfer that would make a balance negative is refused and printed
 * as `refused: LINE`. Events for accounts that are not open are refused the same way.
 */
function main(): void {
  let balances = new Map<string, number>();
  const text = readFileSync(0, "utf8");
  const lines = text.split("\n");
  if (lines[lines.length - 1] === "") {
    lines.pop();
  }
  for (const line of lines) {
    const next = apply(balances, line);
    if (next === null) {
      console.log("refused: " + line);
    } else {
      balances = next;
    }
  }
  for (const [account, cents] of balances) {
    console.log(account + " " + cents);
  }
}

function amount(text: string): number | null {
  return /^[0-9]+$/.test(text) && Number(text) >= 1 ? Number(text) : null;
}

/** How many words each event has. */
const SIZES: Record<string, number> = { open: 2, deposit: 3, withdraw: 3, transfer: 4 };

/** The balances after one event, or null when the event is refused. */
function apply(balances: Map<string, number>, line: string): Map<string, number> | null {
  const words = line.trim().split(" ");
  if (SIZES[words[0]] !== words.length) {
    return null;
  }
  const next = new Map(balances);
  switch (words[0]) {
    case "open":
      next.set(words[1], 0);
      return next;
    case "deposit": {
      const cents = amount(words[2]);
      const before = balances.get(words[1]);
      if (cents === null || before === undefined) {
        return null;
      }
      next.set(words[1], before + cents);
      return next;
    }
    case "withdraw": {
      const cents = amount(words[2]);
      const before = balances.get(words[1]);
      if (cents === null || before === undefined || before < cents) {
        return null;
      }
      next.set(words[1], before - cents);
      return next;
    }
    case "transfer": {
      const cents = amount(words[3]);
      const from = balances.get(words[1]);
      const to = balances.get(words[2]);
      if (cents === null || from === undefined || to === undefined || from < cents) {
        return null;
      }
      next.set(words[1], from - cents);
      next.set(words[2], to + cents);
      return next;
    }
    default:
      return null;
  }
}

main();
