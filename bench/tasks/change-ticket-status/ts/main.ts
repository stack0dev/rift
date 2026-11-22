import { formatTicket, parseTickets } from "./ticket.ts";
import { applyAction, formatLogEntry } from "./workflow.ts";
import type { Action, LogEntry } from "./workflow.ts";
import { countByStatus, renderBoard, staleTickets } from "./queries.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const tickets = parseTickets(`
T1|Login page times out|ana|in_progress|1|3|9
T2|Export misses a column|-|open|3|5|5
T3|Invoice total is wrong|ben|waiting:customer|2|1|4
T4|Login is slow|-|closed:duplicate:T1|2|6|7
T5|Typo on the pricing page|ben|closed:fixed|4|2|8
`);

const log: LogEntry[] = [];
const steps: Array<[string, Action]> = [
  ["T2", { type: "start" }],
  ["T3", { type: "wait", on: "customer" }],
  ["T3", { type: "resume" }],
  ["T5", { type: "reopen" }],
  ["T1", { type: "close", resolution: "fixed" }],
];
for (const [id, action] of steps) {
  const ticket = tickets.find((t) => t.id === id);
  if (ticket !== undefined) {
    console.log(`${id} ${action.type}: ${applyAction(ticket, action, 12, log)}`);
  }
}

console.log(renderBoard(tickets));
for (const [status, count] of countByStatus(tickets)) {
  console.log(`${status}: ${count}`);
}
console.log(`stale: ${staleTickets(tickets, 14, 5).map((t) => t.id).join(" ")}`);
console.log(log.map(formatLogEntry).join("\n"));
console.log(tickets.map(formatTicket).join("\n"));
