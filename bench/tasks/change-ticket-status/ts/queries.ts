// Questions asked about a list of tickets, and the board shown to the team.

import { duplicateOf, isClosed, isWaiting } from "./ticket.ts";
import type { Ticket } from "./ticket.ts";

// Number of tickets per status text, with the status texts in alphabetical order.
export function countByStatus(tickets: Ticket[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const ticket of tickets) {
    counts.set(ticket.status, (counts.get(ticket.status) ?? 0) + 1);
  }
  return new Map([...counts.entries()].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)));
}

// How many different statuses are in use.
export function distinctStatusCount(tickets: Ticket[]): number {
  return new Set(tickets.map((ticket) => ticket.status)).size;
}

export function waitingOn(tickets: Ticket[], party: "customer" | "vendor"): Ticket[] {
  return tickets.filter((ticket) => ticket.status === `waiting:${party}`);
}

// Number of closed tickets per resolution: fixed, wontfix, duplicate.
export function closedBreakdown(tickets: Ticket[]): { fixed: number; wontfix: number; duplicate: number } {
  const breakdown = { fixed: 0, wontfix: 0, duplicate: 0 };
  for (const ticket of tickets) {
    if (!isClosed(ticket)) {
      continue;
    }
    const resolution = ticket.status.split(":")[1];
    if (resolution === "fixed") {
      breakdown.fixed += 1;
    } else if (resolution === "wontfix") {
      breakdown.wontfix += 1;
    } else {
      breakdown.duplicate += 1;
    }
  }
  return breakdown;
}

// The ids of the tickets closed as duplicates of the given ticket, directly or
// through a chain of duplicates, in input order.
export function duplicatesOf(tickets: Ticket[], id: string): string[] {
  const found = new Set<string>([id]);
  let grew = true;
  while (grew) {
    grew = false;
    for (const ticket of tickets) {
      const original = duplicateOf(ticket);
      if (original !== undefined && found.has(original) && !found.has(ticket.id)) {
        found.add(ticket.id);
        grew = true;
      }
    }
  }
  return tickets.filter((ticket) => ticket.id !== id && found.has(ticket.id)).map((ticket) => ticket.id);
}

// Tickets that are not closed and were last updated more than maxAge days before
// today. Tickets waiting on a customer get twice the time.
export function staleTickets(tickets: Ticket[], today: number, maxAge: number): Ticket[] {
  return tickets.filter((ticket) => {
    if (isClosed(ticket)) {
      return false;
    }
    const allowed = ticket.status === "waiting:customer" ? maxAge * 2 : maxAge;
    return today - ticket.updatedDay > allowed;
  });
}

// Two tickets are in the same column of the board when they have the same status.
export function sameColumn(a: Ticket, b: Ticket): boolean {
  return a.status === b.status;
}

// The board: tickets that are not closed, by status text (alphabetical), then
// priority (1 first), then id. After them one line with the number of closed tickets.
export function renderBoard(tickets: Ticket[]): string {
  const active = tickets.filter((ticket) => !isClosed(ticket)).sort((a, b) => {
    if (a.status !== b.status) {
      return a.status < b.status ? -1 : 1;
    }
    if (a.priority !== b.priority) {
      return a.priority - b.priority;
    }
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });
  const out: string[] = [];
  let column: string | undefined;
  for (const ticket of active) {
    if (ticket.status !== column) {
      column = ticket.status;
      out.push(`[${ticket.status}]`);
    }
    const marker = isWaiting(ticket) ? " (blocked)" : "";
    out.push(`  P${ticket.priority} ${ticket.id} ${ticket.title} @${ticket.assignee ?? "nobody"}${marker}`);
  }
  out.push(`closed: ${tickets.length - active.length}`);
  return out.join("\n");
}
