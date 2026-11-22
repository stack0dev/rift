// Replays meter commands from standard input, one per line:
//
//   meter <id> <digits> <counter>          a new meter and what its device shows
//   read <day> <id> <counter>              a reading
//   swap <day> <id> <digits> <counter>     a new device for the meter
//   bill <day>                             bill every meter
//   audit <id> <total usage>               compare with the utility's records
//
// <digits> is 4, 5, 6 or 7. <day> and every counter are whole numbers.
//
// Output, with the number of the input line first:
//
//   <line>: refused <reason>            a command that is refused
//   <line>: refused bad_command         a line that is not a command
//   <line>: bill <day> <id> <usage>     one line per meter, in order of id
//   <line>: bill <day> total <usage>    after them
//   <line>: audit ok <id>
//
// and after the last line, for every meter in order of id:
//
//   <id> total <usage> readings <accepted> refused <refused>
//
// The rules are at the top of meters.ts.
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { MeterBook } from "./meters.ts";
import type { Outcome } from "./meters.ts";

function wholeNumber(text: string | undefined): number | undefined {
  return text !== undefined && /^\d+$/.test(text) ? Number(text) : undefined;
}

function digitCount(text: string | undefined): number | undefined {
  const digits = wholeNumber(text);
  return digits !== undefined && digits >= 4 && digits <= 7 ? digits : undefined;
}

function run(input: string): string[] {
  const book = new MeterBook();
  const out: string[] = [];
  const lines = input.split("\n");

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (line === "") {
      continue;
    }
    const n = i + 1;
    const words = line.split(/\s+/);
    const command = words[0];
    let outcome: Outcome | undefined;
    let known = false;

    if (command === "meter" && words.length === 4) {
      const digits = digitCount(words[2]);
      const counter = wholeNumber(words[3]);
      if (digits !== undefined && counter !== undefined) {
        outcome = book.register(words[1], digits, counter);
        known = true;
      }
    } else if (command === "read" && words.length === 4) {
      const counter = wholeNumber(words[3]);
      if (wholeNumber(words[1]) !== undefined && counter !== undefined) {
        outcome = book.read(words[2], counter);
        known = true;
      }
    } else if (command === "swap" && words.length === 5) {
      const digits = digitCount(words[3]);
      const counter = wholeNumber(words[4]);
      if (wholeNumber(words[1]) !== undefined && digits !== undefined && counter !== undefined) {
        outcome = book.swap(words[2], digits, counter);
        known = true;
      }
    } else if (command === "bill" && words.length === 2 && wholeNumber(words[1]) !== undefined) {
      let total = 0;
      for (const entry of book.bill()) {
        out.push(`${n}: bill ${words[1]} ${entry.id} ${entry.usage}`);
        total += entry.usage;
      }
      out.push(`${n}: bill ${words[1]} total ${total}`);
      known = true;
    } else if (command === "audit" && words.length === 3) {
      const recorded = wholeNumber(words[2]);
      if (recorded !== undefined) {
        outcome = book.audit(words[1], recorded);
        known = true;
        if (outcome.ok) {
          out.push(`${n}: audit ok ${words[1]}`);
        }
      }
    }

    if (!known) {
      out.push(`${n}: refused bad_command`);
    } else if (outcome !== undefined && !outcome.ok) {
      out.push(`${n}: refused ${outcome.reason}`);
    }
  }

  for (const summary of book.summaries()) {
    out.push(`${summary.id} total ${summary.total} readings ${summary.accepted} refused ${summary.refused}`);
  }
  return out;
}

console.log(run(readFileSync(0, "utf8")).join("\n"));
