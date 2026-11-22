// A venue with numbered seats.
//
// A seat is identified by its row and its position in the row. Rows are
// lettered from A at the front, and positions are counted from 1. The label of
// a seat is its row letter followed by its position: "B2". Seat order is by
// row, front first, and then by position.
//
// An aisle runs through every row after the positions listed in `aislesAfter`.
// Two seats are next to each other when they are in the same row, their
// positions differ by one, and no aisle runs between them.

export interface Venue {
  name: string;
  rows: number; // 1 to 26
  seatsPerRow: number;
  // The first `premiumRows` rows from the front are premium.
  premiumRows: number;
  aislesAfter: number[];
}

export interface SeatId {
  row: string;
  number: number;
}

export interface Prices {
  premiumCents: number;
  standardCents: number;
}

export class VenueError extends Error {}

export function seatCount(venue: Venue): number {
  return venue.rows * venue.seatsPerRow;
}

// 0 for row "A". Only meaningful for a one-letter row.
function rowNumber(seat: SeatId): number {
  return seat.row.charCodeAt(0) - 65;
}

export function isValidSeat(venue: Venue, seat: SeatId): boolean {
  if (!/^[A-Z]$/.test(seat.row) || rowNumber(seat) >= venue.rows) {
    return false;
  }
  return Number.isInteger(seat.number) && seat.number >= 1 && seat.number <= venue.seatsPerRow;
}

export function formatSeat(seat: SeatId): string {
  return `${seat.row}${seat.number}`;
}

export function sameSeat(a: SeatId, b: SeatId): boolean {
  return a.row === b.row && a.number === b.number;
}

export function compareSeats(a: SeatId, b: SeatId): number {
  if (a.row !== b.row) {
    return a.row < b.row ? -1 : 1;
  }
  return a.number - b.number;
}

export function parseSeat(venue: Venue, label: string): SeatId {
  const match = /^([A-Z])(\d+)$/.exec(label);
  if (match === null) {
    throw new VenueError(`cannot read seat "${label}"`);
  }
  const seat: SeatId = { row: match[1], number: Number(match[2]) };
  if (!isValidSeat(venue, seat)) {
    throw new VenueError(`no seat "${label}" in ${venue.name}`);
  }
  return seat;
}

export function allSeats(venue: Venue): SeatId[] {
  const seats: SeatId[] = [];
  for (let row = 0; row < venue.rows; row++) {
    for (let number = 1; number <= venue.seatsPerRow; number++) {
      seats.push({ row: String.fromCharCode(65 + row), number });
    }
  }
  return seats;
}

export function isPremium(venue: Venue, seat: SeatId): boolean {
  return rowNumber(seat) < venue.premiumRows;
}

export function priceOf(venue: Venue, seat: SeatId, prices: Prices): number {
  return isPremium(venue, seat) ? prices.premiumCents : prices.standardCents;
}

export function areNextToEachOther(venue: Venue, a: SeatId, b: SeatId): boolean {
  if (a.row !== b.row) {
    return false;
  }
  const left = Math.min(a.number, b.number);
  const right = Math.max(a.number, b.number);
  return right - left === 1 && !venue.aislesAfter.includes(left);
}

// The seat to the left or right (step -1 or +1) of a seat, or undefined at the
// end of a row or at an aisle.
export function neighbour(venue: Venue, seat: SeatId, step: -1 | 1): SeatId | undefined {
  const other: SeatId = { row: seat.row, number: seat.number + step };
  if (!isValidSeat(venue, other) || !areNextToEachOther(venue, seat, other)) {
    return undefined;
  }
  return other;
}
