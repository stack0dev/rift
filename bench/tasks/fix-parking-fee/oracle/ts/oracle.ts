import { blockStarts, fee, formatCents, formatTime, rateAt, receipt } from "./parking.ts";
import type { Ticket } from "./parking.ts";

const at = (day: number, hour: number, minute: number): number => day * 1440 + hour * 60 + minute;
function t(entry: number, exit: number, validated: boolean = false, lost: boolean = false): Ticket {
  return { entry, exit, validated, lost };
}

console.log("== rates");
console.log([at(0, 0, 0), at(0, 7, 59), at(0, 8, 0), at(0, 19, 59), at(0, 20, 0), at(3, 8, 0), at(3, 7, 59), at(9, 23, 59)]
  .map((m) => `${formatTime(m)}=${rateAt(m)}`).join(" "));

console.log("== stays");
const cases: Array<[string, Ticket]> = [
  ["zero", t(at(0, 9, 0), at(0, 9, 0))],
  ["14 min", t(at(0, 9, 0), at(0, 9, 14))],
  ["15 min", t(at(0, 9, 0), at(0, 9, 15))],
  ["16 min", t(at(0, 9, 0), at(0, 9, 16))],
  ["30 min", t(at(0, 9, 0), at(0, 9, 30))],
  ["31 min", t(at(0, 9, 0), at(0, 9, 31))],
  ["70 min", t(at(0, 9, 0), at(0, 10, 10))],
  ["block starts by day, ends at night", t(at(0, 19, 40), at(0, 20, 5))],
  ["block starts 19:59", t(at(0, 19, 59), at(0, 20, 20))],
  ["block starts 20:00", t(at(0, 20, 0), at(0, 20, 20))],
  ["block starts at night, ends by day", t(at(0, 7, 45), at(0, 8, 10))],
  ["blocks 07:31 and 08:01", t(at(0, 7, 31), at(0, 8, 20))],
  ["blocks 07:30 and 08:00", t(at(0, 7, 30), at(0, 8, 20))],
  ["evening into night", t(at(0, 18, 50), at(0, 21, 0))],
  ["night", t(at(0, 22, 0), at(1, 7, 0))],
  ["whole day rate", t(at(0, 8, 0), at(0, 20, 0))],
  ["just under the limit", t(at(0, 8, 0), at(0, 14, 30))],
  ["one block over the limit", t(at(0, 8, 0), at(0, 15, 0))],
  ["exactly the limit", t(at(0, 20, 0), at(1, 12, 0))],
  ["24 hours from 08:00", t(at(0, 8, 0), at(1, 8, 0))],
  ["24 hours and a minute", t(at(0, 8, 0), at(1, 8, 1))],
  ["28 hours from 08:00", t(at(0, 8, 0), at(1, 12, 0))],
  ["first day under the limit, second over", t(at(0, 18, 0), at(2, 17, 0))],
  ["first day over, second under", t(at(0, 8, 0), at(1, 9, 30))],
  ["three days", t(at(2, 6, 10), at(5, 6, 10))],
  ["three days and a night block", t(at(2, 6, 10), at(5, 6, 11))],
  ["a week", t(at(0, 12, 0), at(7, 12, 0))],
  ["periods count from entry, not midnight", t(at(0, 14, 0), at(1, 13, 50))],
  ["validated 100 min", t(at(0, 9, 0), at(0, 10, 40), true)],
  ["validated 120 min", t(at(0, 9, 0), at(0, 11, 0), true)],
  ["validated 121 min", t(at(0, 9, 0), at(0, 11, 1), true)],
  ["validated 10 min", t(at(0, 9, 0), at(0, 9, 10), true)],
  ["validated, charging starts at night rate", t(at(0, 18, 10), at(0, 21, 0), true)],
  ["validated, charging starts at 19:59", t(at(0, 17, 59), at(0, 20, 40), true)],
  ["validated two days", t(at(0, 7, 0), at(2, 7, 0), true)],
  ["validated, period boundary inside a block", t(at(0, 7, 50), at(1, 8, 30), true)],
  ["lost", t(at(0, 9, 0), at(0, 9, 5), false, true)],
  ["lost and validated, long", t(at(0, 9, 0), at(4, 9, 5), true, true)],
  ["exit before entry", t(at(1, 9, 0), at(0, 9, 0))],
  ["lost, exit before entry", t(at(1, 9, 0), at(0, 9, 0), false, true)],
];
for (const [name, ticket] of cases) {
  const result = fee(ticket);
  const numbers = result.ok ? `${result.cents} ${result.blocks} ${result.cappedPeriods}` : result.reason;
  console.log(`${name}: ${receipt(ticket)} [${numbers}]`);
}
console.log("== parts");
console.log(blockStarts(t(100, 100)).length, blockStarts(t(100, 101)).join(","), blockStarts(t(100, 160)).join(","),
  blockStarts(t(100, 161)).join(","), blockStarts(t(100, 250, true)).join(","), blockStarts(t(100, 220, true)).length);
console.log(formatCents(0), formatCents(5), formatCents(150), formatCents(2000), formatCents(123456));
import { summarize } from "./parking.ts";
const s = summarize(cases.map(([, ticket]) => ticket));
console.log(`summary: tickets ${s.tickets} refused ${s.refused} free ${s.free} paid ${s.paid} lost ${s.lostTickets} limit ${s.reachedLimit} blocks ${s.blocks} revenue ${s.revenueCents}`);
const none = summarize([]);
console.log(`summary of none: ${none.tickets} ${none.refused} ${none.free} ${none.paid} ${none.revenueCents}`);
