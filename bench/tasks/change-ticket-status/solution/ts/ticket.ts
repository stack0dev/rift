// Support tickets and their stored text form.
//
// A status is stored as one of these texts:
//
//   open
//   in_progress
//   waiting:customer      waiting:vendor
//   closed:fixed          closed:wontfix
//   closed:duplicate:<id of the ticket this one duplicates>
//
// A stored ticket is one line:
//
//   id|title|assignee or -|status|priority|opened day|updated day

export interface Ticket {
  id: string;
  title: string;
  assignee: string | undefined;
  status: Status;
  priority: number; // 1 (highest) to 4
  openedDay: number;
  updatedDay: number;
}

export type Status =
  | { kind: "open" }
  | { kind: "in_progress" }
  | { kind: "waiting"; on: "customer" | "vendor" }
  | { kind: "closed"; resolution: "fixed" | "wontfix" }
  | { kind: "duplicate"; of: string };

export class TicketError extends Error {}

export function parseStatus(text: string): Status {
  switch (text) {
    case "open":
      return { kind: "open" };
    case "in_progress":
      return { kind: "in_progress" };
    case "waiting:customer":
      return { kind: "waiting", on: "customer" };
    case "waiting:vendor":
      return { kind: "waiting", on: "vendor" };
    case "closed:fixed":
      return { kind: "closed", resolution: "fixed" };
    case "closed:wontfix":
      return { kind: "closed", resolution: "wontfix" };
  }
  const match = /^closed:duplicate:([A-Za-z0-9-]+)$/.exec(text);
  if (match === null) {
    throw new TicketError(`unknown status "${text}"`);
  }
  return { kind: "duplicate", of: match[1] };
}

export function formatStatus(status: Status): string {
  switch (status.kind) {
    case "open":
    case "in_progress":
      return status.kind;
    case "waiting":
      return `waiting:${status.on}`;
    case "closed":
      return `closed:${status.resolution}`;
    case "duplicate":
      return `closed:duplicate:${status.of}`;
  }
}

// Two statuses are the same when they are written as the same text.
export function sameStatus(a: Status, b: Status): boolean {
  return formatStatus(a) === formatStatus(b);
}

export function isClosedStatus(status: Status): boolean {
  return status.kind === "closed" || status.kind === "duplicate";
}

export function isClosed(ticket: Ticket): boolean {
  return isClosedStatus(ticket.status);
}

export function isWaiting(ticket: Ticket): boolean {
  return ticket.status.kind === "waiting";
}

// The id of the ticket this one duplicates, or undefined.
export function duplicateOf(ticket: Ticket): string | undefined {
  return ticket.status.kind === "duplicate" ? ticket.status.of : undefined;
}

export function formatTicket(ticket: Ticket): string {
  return [
    ticket.id, ticket.title, ticket.assignee ?? "-", formatStatus(ticket.status),
    String(ticket.priority), String(ticket.openedDay), String(ticket.updatedDay),
  ].join("|");
}

export function parseTicket(line: string): Ticket {
  const fields = line.split("|");
  if (fields.length !== 7) {
    throw new TicketError(`expected 7 fields, found ${fields.length}`);
  }
  const [id, title, assignee, status, priority, opened, updated] = fields;
  if (!/^[1-4]$/.test(priority) || !/^\d+$/.test(opened) || !/^\d+$/.test(updated)) {
    throw new TicketError("bad number");
  }
  return {
    id,
    title,
    assignee: assignee === "-" ? undefined : assignee,
    status: parseStatus(status),
    priority: Number(priority),
    openedDay: Number(opened),
    updatedDay: Number(updated),
  };
}

export function parseTickets(text: string): Ticket[] {
  return text.split("\n").filter((line) => line.trim() !== "").map((line) => parseTicket(line.trim()));
}
