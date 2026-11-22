// Parking fees for a car park.
//
// A time is a whole number of minutes counted from midnight at the start of
// some day 0, so minute 1440 is midnight at the start of day 1. All money is in
// whole cents.
//
// Rules
//
// 1. The stay is the exit time minus the entry time. An exit before the entry
//    is refused (bad_times).
// 2. A lost ticket costs a flat 3000, whatever the times are.
// 3. A stay of 15 minutes or less is free.
// 4. Charging starts at the entry time. For a ticket validated by a shop it
//    starts 120 minutes after the entry time instead; a validated stay of 120
//    minutes or less is free.
// 5. From the start of charging the time is cut into blocks of 30 minutes.
//    Every block that has started is charged in full.
// 6. A block is charged at the rate in force at the minute the block starts:
//    150 for the day rate, from 08:00 up to but not including 20:00, and 50 for
//    the night rate at all other times.
// 7. The stay is also cut into periods of 24 hours counted from the entry time
//    (not from the start of charging). The blocks that start in one period
//    cost at most 2000 together. Each period has its own limit; what one
//    period stays under its limit does not help another.

export interface Ticket {
  entry: number;
  exit: number;
  validated: boolean;
  lost: boolean;
}

export type FeeResult =
  | { ok: true; cents: number; blocks: number; cappedPeriods: number }
  | { ok: false; reason: "bad_times" };

export const GRACE_MINUTES = 15;
export const VALIDATION_MINUTES = 120;
export const BLOCK_MINUTES = 30;
export const DAY_RATE = 150;
export const NIGHT_RATE = 50;
export const DAY_STARTS = 8 * 60;
export const DAY_ENDS = 20 * 60;
export const PERIOD_MINUTES = 24 * 60;
export const PERIOD_CAP = 2000;
export const LOST_TICKET_FEE = 3000;

export function rateAt(minute: number): number {
  const timeOfDay = minute % PERIOD_MINUTES;
  return timeOfDay >= DAY_STARTS && timeOfDay < DAY_ENDS ? DAY_RATE : NIGHT_RATE;
}

// The start minutes of the charged blocks of a stay (rules 4 and 5).
export function blockStarts(ticket: Ticket): number[] {
  const chargeFrom = ticket.validated ? ticket.entry + VALIDATION_MINUTES : ticket.entry;
  const starts: number[] = [];
  let start = chargeFrom;
  while (start < ticket.exit) {
    starts.push(start);
    start += BLOCK_MINUTES;
  }
  return starts;
}

export function fee(ticket: Ticket): FeeResult {
  if (ticket.exit < ticket.entry) {
    return { ok: false, reason: "bad_times" };
  }
  if (ticket.lost) {
    return { ok: true, cents: LOST_TICKET_FEE, blocks: 0, cappedPeriods: 0 };
  }
  const stay = ticket.exit - ticket.entry;
  if (stay <= GRACE_MINUTES) {
    return { ok: true, cents: 0, blocks: 0, cappedPeriods: 0 };
  }
  const starts = blockStarts(ticket);
  // Add up the blocks period by period, and apply the limit to each period.
  let total = 0;
  let cappedPeriods = 0;
  let periodEnd = ticket.entry + PERIOD_MINUTES;
  let inPeriod = 0;
  for (const start of starts) {
    while (start >= periodEnd) {
      if (inPeriod > PERIOD_CAP) {
        cappedPeriods += 1;
      }
      total += inPeriod > PERIOD_CAP ? PERIOD_CAP : inPeriod;
      inPeriod = 0;
      periodEnd += PERIOD_MINUTES;
    }
    inPeriod += rateAt(start);
  }
  if (inPeriod > PERIOD_CAP) {
    cappedPeriods += 1;
  }
  total += inPeriod > PERIOD_CAP ? PERIOD_CAP : inPeriod;
  return { ok: true, cents: total, blocks: starts.length, cappedPeriods };
}

function two(n: number): string {
  return n < 10 ? `0${n}` : `${n}`;
}

// 1565 -> "day 1 02:05"
export function formatTime(minute: number): string {
  const day = (minute - (minute % PERIOD_MINUTES)) / PERIOD_MINUTES;
  const timeOfDay = minute % PERIOD_MINUTES;
  const hours = (timeOfDay - (timeOfDay % 60)) / 60;
  return `day ${day} ${two(hours)}:${two(timeOfDay % 60)}`;
}

export function formatCents(cents: number): string {
  return `${(cents - (cents % 100)) / 100}.${two(cents % 100)}`;
}

export function receipt(ticket: Ticket): string {
  const result = fee(ticket);
  if (!result.ok) {
    return `refused ${result.reason}`;
  }
  const notes = (ticket.lost ? " lost ticket" : "") + (ticket.validated ? " validated" : "") +
    (result.cappedPeriods > 0 ? ` daily limit reached ${result.cappedPeriods}x` : "");
  return `${formatTime(ticket.entry)} to ${formatTime(ticket.exit)}: ${result.blocks} blocks, ${formatCents(result.cents)}${notes}`;
}

export interface Summary {
  tickets: number;
  refused: number;
  free: number;
  paid: number;
  lostTickets: number;
  reachedLimit: number;
  blocks: number;
  revenueCents: number;
}

// The day's figures for the operator. A lost ticket counts as paid and as lost;
// a ticket that reached the daily limit in any period counts once.
export function summarize(tickets: Ticket[]): Summary {
  let summary: Summary = {
    tickets: tickets.length, refused: 0, free: 0, paid: 0, lostTickets: 0, reachedLimit: 0, blocks: 0, revenueCents: 0,
  };
  for (const ticket of tickets) {
    const result = fee(ticket);
    if (!result.ok) {
      summary = { ...summary, refused: summary.refused + 1 };
      continue;
    }
    summary = {
      ...summary,
      free: summary.free + (result.cents === 0 ? 1 : 0),
      paid: summary.paid + (result.cents > 0 ? 1 : 0),
      lostTickets: summary.lostTickets + (ticket.lost ? 1 : 0),
      reachedLimit: summary.reachedLimit + (result.cappedPeriods > 0 ? 1 : 0),
      blocks: summary.blocks + result.blocks,
      revenueCents: summary.revenueCents + result.cents,
    };
  }
  return summary;
}
