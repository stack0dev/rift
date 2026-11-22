// Replays share trades from standard input, one per line:
//
//   buy <day> <symbol> <shares> <price in cents>
//   sell <day> <symbol> <shares> <price in cents>
//   split <day> <symbol> <ratio>
//   statement <symbol> <shares>
//
// Shares and prices are whole numbers, 1 or more; a ratio is 2 or more.
// A statement line is the broker's own record of how many shares of the symbol
// are held at that point. It is taken as correct.
//
// Output, with the number of the input line first:
//
//   <line>: sold <symbol> <shares> proceeds <cents> cost <cents> gain <cents>
//   <line>: statement ok <symbol> <shares>
//   <line>: refused <reason>
//
// Reasons: bad_command (not one of the four forms), out_of_order (a day lower
// than the day of an earlier line), insufficient_shares.
//
// When a statement does not agree with the holdings, the program prints
//   <line>: FAULT statement for <symbol>: broker has <n>, holdings have <m>
// and stops with exit code 1. Otherwise, after the last line, it prints one
// line for every symbol that was ever bought, in alphabetical order:
//   <symbol> shares <n> cost <cents> lots <k> realized <cents>
//
// The rules are at the top of lots.ts.
//
// Run: node --experimental-strip-types --no-warnings main.ts < failing-input.txt

import { readFileSync } from "node:fs";
import { buy, emptyHoldings, positions, sell, sharesHeld, split } from "./lots.ts";

// A whole number written in digits only, or -1.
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

function insertSorted(names: string[], name: string): string[] {
  let position = 0;
  while (position < names.length && names[position] < name) {
    position += 1;
  }
  if (position < names.length && names[position] === name) {
    return names;
  }
  return [...names.slice(0, position), name, ...names.slice(position)];
}

const lines = readFileSync(0, "utf8").split("\n");
let holdings = emptyHoldings();
let symbols: string[] = [];
let lastDay = 0;

for (let i = 0; i < lines.length; i++) {
  const words = lines[i].split(" ").filter((word) => word.length > 0);
  if (words.length === 0) {
    continue;
  }
  const n = i + 1;
  const command = words[0];

  if (command === "statement" && words.length === 3 && wholeNumber(words[2]) >= 0) {
    const held = sharesHeld(holdings, words[1]);
    if (held !== wholeNumber(words[2])) {
      console.log(`${n}: FAULT statement for ${words[1]}: broker has ${words[2]}, holdings have ${held}`);
      process.exit(1);
    }
    console.log(`${n}: statement ok ${words[1]} ${held}`);
    continue;
  }

  const day = words.length > 1 ? wholeNumber(words[1]) : -1;
  const a = words.length > 3 ? wholeNumber(words[3]) : -1;
  const b = words.length > 4 ? wholeNumber(words[4]) : -1;
  const isTrade = (command === "buy" || command === "sell") && words.length === 5 && day >= 0 && a >= 1 && b >= 1;
  const isSplit = command === "split" && words.length === 4 && day >= 0 && a >= 2;
  if (!isTrade && !isSplit) {
    console.log(`${n}: refused bad_command`);
    continue;
  }
  if (day < lastDay) {
    console.log(`${n}: refused out_of_order`);
    continue;
  }
  lastDay = day;
  const symbol = words[2];

  if (command === "buy") {
    holdings = buy(holdings, day, symbol, a, b);
    symbols = insertSorted(symbols, symbol);
  } else if (command === "sell") {
    const result = sell(holdings, symbol, a, b);
    if (result.ok) {
      holdings = result.holdings;
      console.log(`${n}: sold ${symbol} ${result.sale.shares} proceeds ${result.sale.proceedsCents} cost ${result.sale.costCents} gain ${result.sale.gainCents}`);
    } else {
      console.log(`${n}: refused ${result.reason}`);
    }
  } else {
    holdings = split(holdings, day, symbol, a);
  }
}

for (const position of positions(holdings, symbols)) {
  console.log(`${position.symbol} shares ${position.shares} cost ${position.costCents} lots ${position.lots} realized ${position.realizedCents}`);
}
