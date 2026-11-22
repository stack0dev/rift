import { parseStatus, formatStatus, parseTicket, parseTickets, formatTicket, isClosed, isWaiting, duplicateOf } from "./ticket.ts";
import type { Status, Ticket } from "./ticket.ts";
import { applyAction, reopenCounts, reclassifications, formatLogEntry } from "./workflow.ts";
import type { Action, LogEntry } from "./workflow.ts";
import {
  countByStatus, distinctStatusCount, waitingOn, closedBreakdown, duplicatesOf, staleTickets, sameColumn, renderBoard,
} from "./queries.ts";

console.log("== status text");
const texts = ["open", "in_progress", "waiting:customer", "waiting:vendor", "closed:fixed", "closed:wontfix",
  "closed:duplicate:T-9", "closed:duplicate:abc"];
for (const text of texts) {
  const status = parseStatus(text);
  let parts: string = status.kind;
  if (status.kind === "waiting") {
    parts += ` on=${status.on}`;
  } else if (status.kind === "closed") {
    parts += ` resolution=${status.resolution}`;
  } else if (status.kind === "duplicate") {
    parts += ` of=${status.of}`;
  }
  console.log(`${text} -> ${parts} -> ${formatStatus(status)}`);
}
const badTexts = ["", "Open", "closed", "closed:", "closed:duplicate", "closed:duplicate:", "waiting", "waiting:boss",
  "closed:fixed:T1", "closed:duplicate:T 1", "in progress", "open ", "duplicate:T1"];
for (const text of badTexts) {
  try {
    parseStatus(text);
    console.log(`"${text}": accepted`);
  } catch {
    console.log(`"${text}": refused`);
  }
}
const built: Status[] = [
  { kind: "open" }, { kind: "in_progress" }, { kind: "waiting", on: "vendor" },
  { kind: "closed", resolution: "wontfix" }, { kind: "duplicate", of: "X1" },
];
console.log(built.map(formatStatus).join(" "));

console.log("== tickets");
const TEXT = `
T1|Login page times out|ana|in_progress|1|3|9
T2|Export misses a column|-|open|3|5|5
T3|Invoice total is wrong|ben|waiting:customer|2|1|4
T4|Login is slow|-|closed:duplicate:T1|2|6|7
T5|Typo on the pricing page|ben|closed:fixed|4|2|8
T6|Password reset mail is late|cho|waiting:vendor|1|2|6
T7|Cannot log in at all|-|closed:duplicate:T4|1|7|7
T8|Old browser support|cho|closed:wontfix|4|1|2
T9|Search is slow|ana|waiting:customer|3|4|10
T10|Report is empty|ana|open|1|8|8
T11|Login broken again|-|closed:duplicate:T7|2|9|9
T12|Dark mode|-|closed:duplicate:T8|4|9|9
T13|Crash on save|ben|in_progress|1|9|11
`;
const tickets = parseTickets(TEXT);
console.log(tickets.map(formatTicket).join("\n"));
console.log(`kinds: ${tickets.map((t) => t.status.kind).join(" ")}`);
console.log(`closed: ${tickets.filter(isClosed).map((t) => t.id).join(" ")}`);
console.log(`waiting: ${tickets.filter(isWaiting).map((t) => t.id).join(" ")}`);
console.log(`duplicateOf: ${tickets.map((t) => duplicateOf(t) ?? "-").join(" ")}`);
for (const line of ["T1|x|ana|done|1|1|1", "T1|x|ana|open|5|1|1", "T1|x|ana|open|1|1", "T1|x|ana|closed:duplicate:|1|1|1"]) {
  try {
    parseTicket(line);
    console.log(`${line}: accepted`);
  } catch {
    console.log(`${line}: refused`);
  }
}

console.log("== queries");
for (const [status, count] of countByStatus(tickets)) {
  console.log(`${status}: ${count}`);
}
console.log(`distinct: ${distinctStatusCount(tickets)}`);
console.log(`distinct of none: ${distinctStatusCount([])}`);
console.log(`waiting on customer: ${waitingOn(tickets, "customer").map((t) => t.id).join(" ")}`);
console.log(`waiting on vendor: ${waitingOn(tickets, "vendor").map((t) => t.id).join(" ")}`);
console.log(`breakdown: ${JSON.stringify(closedBreakdown(tickets))}`);
console.log(`duplicates of T1: ${duplicatesOf(tickets, "T1").join(" ")}`);
console.log(`duplicates of T8: ${duplicatesOf(tickets, "T8").join(" ")}`);
console.log(`duplicates of T2: ${duplicatesOf(tickets, "T2").join(" ")}`);
console.log(`stale at 14, 5: ${staleTickets(tickets, 14, 5).map((t) => t.id).join(" ")}`);
console.log(`stale at 20, 5: ${staleTickets(tickets, 20, 5).map((t) => t.id).join(" ")}`);
const byId = new Map(tickets.map((t) => [t.id, t] as [string, Ticket]));
const pairs: Array<[string, string]> = [["T3", "T9"], ["T3", "T6"], ["T1", "T13"], ["T2", "T10"], ["T4", "T7"],
  ["T5", "T8"], ["T11", "T11"], ["T2", "T1"]];
console.log(pairs.map(([a, b]) => `${a}/${b}:${sameColumn(byId.get(a)!, byId.get(b)!)}`).join(" "));
const twin: Ticket = { ...byId.get("T4")!, id: "T99", status: { kind: "duplicate", of: "T1" } };
console.log(`T4/T99: ${sameColumn(byId.get("T4")!, twin)}`);
console.log(renderBoard(tickets));
console.log(renderBoard([]));

console.log("== workflow");
const log: LogEntry[] = [];
const steps: Array<[string, Action]> = [
  ["T2", { type: "start" }],
  ["T10", { type: "start" }],
  ["T10", { type: "start" }],
  ["T3", { type: "wait", on: "customer" }],
  ["T3", { type: "wait", on: "vendor" }],
  ["T3", { type: "wait", on: "vendor" }],
  ["T3", { type: "resume" }],
  ["T3", { type: "resume" }],
  ["T2", { type: "wait", on: "customer" }],
  ["T1", { type: "wait", on: "customer" }],
  ["T5", { type: "close", resolution: "fixed" }],
  ["T5", { type: "close", resolution: "wontfix" }],
  ["T5", { type: "reopen" }],
  ["T5", { type: "reopen" }],
  ["T5", { type: "close", resolution: "fixed" }],
  ["T5", { type: "reopen" }],
  ["T4", { type: "duplicate", of: "T1" }],
  ["T4", { type: "duplicate", of: "T3" }],
  ["T4", { type: "duplicate", of: "T4" }],
  ["T4", { type: "close", resolution: "fixed" }],
  ["T4", { type: "duplicate", of: "T1" }],
  ["T4", { type: "reopen" }],
  ["T13", { type: "duplicate", of: "T1" }],
  ["T13", { type: "resume" }],
  ["T13", { type: "wait", on: "vendor" }],
  ["T13", { type: "reopen" }],
  ["T6", { type: "close", resolution: "wontfix" }],
  ["T2", { type: "close", resolution: "wontfix" }],
  ["T2", { type: "close", resolution: "wontfix" }],
  ["T9", { type: "wait", on: "customer" }],
  ["T8", { type: "close", resolution: "wontfix" }],
  ["T8", { type: "close", resolution: "fixed" }],
];
let day = 20;
for (const [id, action] of steps) {
  const ticket = byId.get(id)!;
  const before = formatTicket(ticket);
  const logLength = log.length;
  const outcome = applyAction(ticket, action, day, log);
  const touched = formatTicket(ticket) !== before || log.length !== logLength;
  console.log(`${id} ${JSON.stringify(action)}: ${outcome}${outcome !== "changed" && touched ? " (but something changed)" : ""}`);
  day += 1;
}
console.log(log.map(formatLogEntry).join("\n"));
console.log(`log kinds: ${log.map((entry) => `${entry.from.kind}>${entry.to.kind}`).join(" ")}`);
console.log(`reopened: ${[...reopenCounts(log).entries()].map(([id, n]) => `${id}=${n}`).join(" ")}`);
console.log(`reclassified: ${reclassifications(log).map(formatLogEntry).join("; ")}`);
console.log(tickets.map(formatTicket).join("\n"));
console.log(renderBoard(tickets));
for (const [status, count] of countByStatus(tickets)) {
  console.log(`${status}: ${count}`);
}
console.log(`distinct: ${distinctStatusCount(tickets)}`);
