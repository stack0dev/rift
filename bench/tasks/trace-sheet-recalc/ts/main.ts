// Replays commands on a sheet of cells, one per line:
//
//   set <cell> <whole number>            the number may start with "-"
//   calc <cell> <add|sub|mul|min|max> <cell> <cell>
//   sum <cell> <cell> [<cell> ...]
//   print <cell>
//   audit
//
// Output, with the number of the input line first:
//
//   <line>: <cell> = <value>          for print
//   <line>: audit ok <number of cells>
//   <line>: refused <reason>
//
// Reasons: bad_command (not one of the forms above), unknown_cell (also for
// print of a cell that does not exist), cycle.
//
// `audit` works every value out again from the definitions. When a carried
// value differs, the program prints
//   <line>: FAULT <cell> carries <n> but its definition gives <m>
// for the first such cell in the order the cells were first defined, and stops
// with exit code 1. The same check runs after the last line, with "end" in
// place of the line number, followed by
//   end: <number of cells> cells, total <sum of all values>
//
// The rules are at the top of sheet.ts.
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { define, has, recalculateAll, valueOf } from "./sheet.ts";
import type { Definition, Operation, Sheet } from "./sheet.ts";

type NumberResult = { ok: true; value: number } | { ok: false };

function wholeNumber(text: string): NumberResult {
  const negative = text.length > 0 && text[0] === "-";
  const digits = negative ? text.slice(1) : text;
  if (digits.length === 0 || digits.length > 9) {
    return { ok: false };
  }
  let value = 0;
  for (let i = 0; i < digits.length; i++) {
    const digit = "0123456789".indexOf(digits[i]);
    if (digit < 0) {
      return { ok: false };
    }
    value = value * 10 + digit;
  }
  return { ok: true, value: negative ? 0 - value : value };
}

function check(sheet: Sheet, label: string): void {
  const fresh = recalculateAll(sheet);
  for (let i = 0; i < sheet.length; i++) {
    if (sheet[i].value !== fresh[i].value) {
      console.log(`${label}: FAULT ${sheet[i].name} carries ${sheet[i].value} but its definition gives ${fresh[i].value}`);
      process.exit(1);
    }
  }
  if (label === "end") {
    let total = 0;
    for (const cell of sheet) {
      total += cell.value;
    }
    console.log(`end: ${sheet.length} cells, total ${total}`);
  } else {
    console.log(`${label}: audit ok ${sheet.length}`);
  }
}

const OPERATIONS: Operation[] = ["add", "sub", "mul", "min", "max"];

const lines = readFileSync(0, "utf8").split("\n");
let sheet: Sheet = [];

for (let i = 0; i < lines.length; i++) {
  const words = lines[i].split(" ").filter((word) => word.length > 0);
  if (words.length === 0) {
    continue;
  }
  const n = i + 1;
  const command = words[0];
  let definition: Definition = { kind: "number", value: 0 };
  let defines = false;

  if (command === "set" && words.length === 3) {
    const number = wholeNumber(words[2]);
    if (number.ok) {
      definition = { kind: "number", value: number.value };
      defines = true;
    }
  } else if (command === "calc" && words.length === 5) {
    for (const operation of OPERATIONS) {
      if (operation === words[2]) {
        definition = { kind: "operation", operation, left: words[3], right: words[4] };
        defines = true;
      }
    }
  } else if (command === "sum" && words.length >= 3) {
    definition = { kind: "sum", cells: words.slice(2) };
    defines = true;
  } else if (command === "print" && words.length === 2) {
    console.log(has(sheet, words[1]) ? `${n}: ${words[1]} = ${valueOf(sheet, words[1])}` : `${n}: refused unknown_cell`);
    continue;
  } else if (command === "audit" && words.length === 1) {
    check(sheet, `${n}`);
    continue;
  }

  if (!defines) {
    console.log(`${n}: refused bad_command`);
    continue;
  }
  const result = define(sheet, words[1], definition);
  if (result.ok) {
    sheet = result.sheet;
  } else {
    console.log(`${n}: refused ${result.reason}`);
  }
}

check(sheet, "end");
