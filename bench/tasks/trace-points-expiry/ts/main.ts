// Replays loyalty-point events from standard input, one per line:
//
//   earn <day> <member> <points>
//   redeem <day> <member> <points> <reference>
//   refund <day> <reference>
//   balance <day> <member>
//
// Days are whole numbers, 0 or more; points are whole numbers, 1 or more.
//
// Output, with the number of the input line first:
//
//   <line>: balance <member> <points>
//   <line>: refunded <reference> <points given back> lost <points lost>
//   <line>: refused <reason>
//
// Reasons: bad_command (not one of the four forms), out_of_order (a day lower
// than the day of an earlier line), and the reasons given in points.ts.
//
// After the last line, for every member who ever earned points, in
// alphabetical order, with the balance on the day of the last line:
//
//   <member> earned <e> redeemed <r> returned <t> expired <x> balance <b>
//
// where expired is earned - redeemed + returned - balance.
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { balance, earn, emptyProgram, redeem, refund, sortedTotals } from "./points.ts";

function wholeNumber(text: string): number {
  if (text.length === 0 || text.length > 9) {
    return -1;
  }
  let value = 0;
  for (let i = 0; i < text.length; i++) {
    const digit = "0123456789".indexOf(text[i]);
    if (digit < 0) {
      return -1;
    }
    value = value * 10 + digit;
  }
  return value;
}

const lines = readFileSync(0, "utf8").split("\n");
let program = emptyProgram();
let lastDay = 0;

for (let i = 0; i < lines.length; i++) {
  const words = lines[i].split(" ").filter((word) => word.length > 0);
  if (words.length === 0) {
    continue;
  }
  const n = i + 1;
  const command = words[0];
  const day = words.length > 1 ? wholeNumber(words[1]) : -1;
  const points = words.length > 3 ? wholeNumber(words[3]) : -1;
  const wellFormed =
    (command === "earn" && words.length === 4 && points >= 1) ||
    (command === "redeem" && words.length === 5 && points >= 1) ||
    (command === "refund" && words.length === 3) ||
    (command === "balance" && words.length === 3);
  if (!wellFormed || day < 0) {
    console.log(`${n}: refused bad_command`);
    continue;
  }
  if (day < lastDay) {
    console.log(`${n}: refused out_of_order`);
    continue;
  }
  lastDay = day;

  if (command === "earn") {
    program = earn(program, day, words[2], points);
  } else if (command === "redeem") {
    const result = redeem(program, day, words[2], points, words[4]);
    if (result.ok) {
      program = result.program;
    } else {
      console.log(`${n}: refused ${result.reason}`);
    }
  } else if (command === "refund") {
    const result = refund(program, day, words[2]);
    if (result.ok) {
      program = result.program;
      console.log(`${n}: refunded ${words[2]} ${result.returned} lost ${result.lost}`);
    } else {
      console.log(`${n}: refused ${result.reason}`);
    }
  } else {
    console.log(`${n}: balance ${words[2]} ${balance(program, words[2], day)}`);
  }
}

for (const totals of sortedTotals(program)) {
  const now = balance(program, totals.member, lastDay);
  const expired = totals.earned - totals.redeemed + totals.returned - now;
  console.log(`${totals.member} earned ${totals.earned} redeemed ${totals.redeemed} returned ${totals.returned} expired ${expired} balance ${now}`);
}
