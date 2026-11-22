// Support tickets and their stored text form.
//
// A status is one of these texts:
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
  status: string;
  priority: number; // 1 (highest) to 4
  openedDay: number;
  updatedDay: number;
}

export class TicketError extends Error {}

export function isValidStatus(status: string): boolean {
  if (status === "open" || status === "in_progress") {
    return true;
  }
  if (status === "waiting:customer" || status === "waiting:vendor") {
    return true;
  }
  if (status === "closed:fixed" || status === "closed:wontfix") {
    return true;
  }
  return /^closed:duplicate:[A-Za-z0-9-]+$/.test(status);
}

export function isClosed(ticket: Ticket): boolean {
  return ticket.status.startsWith("closed:");
}

export function isWaiting(ticket: Ticket): boolean {
  return ticket.status.startsWith("waiting:");
}

// The id of the ticket this one duplicates, or undefined.
export function duplicateOf(ticket: Ticket): string | undefined {
  const prefix = "closed:duplicate:";
  return ticket.status.startsWith(prefix) ? ticket.status.slice(prefix.length) : undefined;
}

export function formatTicket(ticket: Ticket): string {
  return [
    ticket.id, ticket.title, ticket.assignee ?? "-", ticket.status,
    String(ticket.priority), String(ticket.openedDay), String(ticket.updatedDay),
  ].join("|");
}

export function parseTicket(line: string): Ticket {
  const fields = line.split("|");
  if (fields.length !== 7) {
    throw new TicketError(`expected 7 fields, found ${fields.length}`);
  }
  const [id, title, assignee, status, priority, opened, updated] = fields;
  if (!isValidStatus(status)) {
    throw new TicketError(`unknown status "${status}"`);
  }
  if (!/^[1-4]$/.test(priority) || !/^\d+$/.test(opened) || !/^\d+$/.test(updated)) {
    throw new TicketError("bad number");
  }
  return {
    id,
    title,
    assignee: assignee === "-" ? undefined : assignee,
    status,
    priority: Number(priority),
    openedDay: Number(opened),
    updatedDay: Number(updated),
  };
}

export function parseTickets(text: string): Ticket[] {
  return text.split("\n").filter((line) => line.trim() !== "").map((line) => parseTicket(line.trim()));
}
