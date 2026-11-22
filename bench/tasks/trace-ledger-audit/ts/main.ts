// Runs ledger commands from standard input, one per line:
//
//   open <account>
//   close <account>
//   deposit <account> <cents>
//   withdraw <account> <cents>
//   transfer <ref> <from> <to> <cents>
//   reverse <ref>
//   hold <ref> <account> <cents>
//   release <ref>
//   capture <ref>
//   balance <account>
//   audit
//
// Output, with the number of the input line first:
//
//   <line>: refused <reason>              for a command the ledger refuses
//   <line>: refused bad_command           for a line that is not a command
//   <line>: balance <account> <balance> <available>
//   <line>: audit ok <accounts> <total>
//
// Accepted commands other than balance and audit print nothing. After the last
// line the program runs one more audit and prints every open account with its
// balance, in alphabetical order, and the total.
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { Ledger } from "./ledger.ts";
import type { Outcome } from "./ledger.ts";

function parseAmount(text: string | undefined): number {
  return text !== undefined && /^\d+$/.test(text) ? Number(text) : -1;
}

function run(input: string): string[] {
  const ledger = new Ledger();
  const out: string[] = [];
  const lines = input.split("\n");

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (line === "") {
      continue;
    }
    const lineNumber = i + 1;
    const words = line.split(/\s+/);
    const [command, a, b, c, d] = words;
    let outcome: Outcome | undefined;

    if (command === "open" && words.length === 2) {
      outcome = ledger.open(a);
    } else if (command === "close" && words.length === 2) {
      outcome = ledger.close(a);
    } else if (command === "deposit" && words.length === 3) {
      outcome = ledger.deposit(a, parseAmount(b));
    } else if (command === "withdraw" && words.length === 3) {
      outcome = ledger.withdraw(a, parseAmount(b));
    } else if (command === "transfer" && words.length === 5) {
      outcome = ledger.transfer(a, b, c, parseAmount(d));
    } else if (command === "reverse" && words.length === 2) {
      outcome = ledger.reverse(a);
    } else if (command === "hold" && words.length === 4) {
      outcome = ledger.hold(a, b, parseAmount(c));
    } else if (command === "release" && words.length === 2) {
      outcome = ledger.release(a);
    } else if (command === "capture" && words.length === 2) {
      outcome = ledger.capture(a);
    } else if (command === "balance" && words.length === 2) {
      const found = ledger.balanceOf(a);
      if (found === undefined) {
        out.push(`${lineNumber}: refused unknown_account`);
      } else {
        out.push(`${lineNumber}: balance ${a} ${found.balance} ${found.available}`);
      }
    } else if (command === "audit" && words.length === 1) {
      const result = ledger.audit();
      out.push(`${lineNumber}: audit ok ${result.accounts} ${result.total}`);
    } else {
      out.push(`${lineNumber}: refused bad_command`);
    }

    if (outcome !== undefined && !outcome.ok) {
      out.push(`${lineNumber}: refused ${outcome.reason}`);
    }
  }

  const final = ledger.audit();
  for (const account of ledger.openAccounts()) {
    out.push(`${account.name} ${account.balance}`);
  }
  out.push(`total ${final.total}`);
  return out;
}

console.log(run(readFileSync(0, "utf8")).join("\n"));
