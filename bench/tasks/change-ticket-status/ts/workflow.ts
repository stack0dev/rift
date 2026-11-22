// Actions that move a ticket from one status to another, and the audit log.
//
// Rules
//
// - start: open -> in_progress. The ticket must have an assignee.
// - wait (on customer or vendor): in_progress or waiting -> waiting on that party.
// - resume: waiting -> in_progress.
// - close (fixed or wontfix): any status -> closed with that resolution.
// - duplicate (of another ticket): any status -> closed as a duplicate of it.
//   A ticket cannot be a duplicate of itself.
// - reopen: closed -> open.
// - An action that would leave the status exactly as it is (for example wait on
//   customer when already waiting on customer, or duplicate of the same ticket
//   again) is "unchanged": the ticket and the log are not touched.
// - An action that the rules do not allow is "refused": nothing is touched.
// - A "changed" action sets the status and the updated day and adds one log entry.

import { isClosed, isWaiting } from "./ticket.ts";
import type { Ticket } from "./ticket.ts";

export type Action =
  | { type: "start" }
  | { type: "wait"; on: "customer" | "vendor" }
  | { type: "resume" }
  | { type: "close"; resolution: "fixed" | "wontfix" }
  | { type: "duplicate"; of: string }
  | { type: "reopen" };

export interface LogEntry {
  ticketId: string;
  day: number;
  from: string;
  to: string;
}

export type Outcome = "changed" | "unchanged" | "refused";

// The status the action leads to, or undefined when the action is not allowed.
function target(ticket: Ticket, action: Action): string | undefined {
  switch (action.type) {
    case "start":
      return ticket.status === "open" && ticket.assignee !== undefined ? "in_progress" : undefined;
    case "wait":
      return ticket.status === "in_progress" || isWaiting(ticket) ? `waiting:${action.on}` : undefined;
    case "resume":
      return isWaiting(ticket) ? "in_progress" : undefined;
    case "close":
      return `closed:${action.resolution}`;
    case "duplicate":
      return action.of === ticket.id ? undefined : `closed:duplicate:${action.of}`;
    case "reopen":
      return isClosed(ticket) ? "open" : undefined;
  }
}

export function applyAction(ticket: Ticket, action: Action, day: number, log: LogEntry[]): Outcome {
  const next = target(ticket, action);
  if (next === undefined) {
    return "refused";
  }
  if (next === ticket.status) {
    return "unchanged";
  }
  log.push({ ticketId: ticket.id, day, from: ticket.status, to: next });
  ticket.status = next;
  ticket.updatedDay = day;
  return "changed";
}

// How many times each ticket was reopened.
export function reopenCounts(log: LogEntry[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const entry of log) {
    if (entry.from.startsWith("closed:") && entry.to === "open") {
      counts.set(entry.ticketId, (counts.get(entry.ticketId) ?? 0) + 1);
    }
  }
  return counts;
}

// Log entries where a closed ticket was closed again with another resolution.
export function reclassifications(log: LogEntry[]): LogEntry[] {
  return log.filter((entry) =>
    entry.from.startsWith("closed:") && entry.to.startsWith("closed:") && entry.from !== entry.to);
}

export function formatLogEntry(entry: LogEntry): string {
  return `day ${entry.day} ${entry.ticketId}: ${entry.from} -> ${entry.to}`;
}
