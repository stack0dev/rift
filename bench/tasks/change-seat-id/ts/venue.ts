// A venue with numbered seats.
//
// The seats are numbered from 1, row by row from the front: in a venue with 12
// seats per row, seats 1 to 12 are the front row, 13 to 24 the second row, and
// so on. Rows are lettered from A at the front. The label of a seat is its row
// letter followed by its position in the row, counted from 1: seat 14 is "B2".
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

export interface Prices {
  premiumCents: number;
  standardCents: number;
}

export class VenueError extends Error {}

export function seatCount(venue: Venue): number {
  return venue.rows * venue.seatsPerRow;
}

export function isValidSeat(venue: Venue, seat: number): boolean {
  return Number.isInteger(seat) && seat >= 1 && seat <= seatCount(venue);
}

// 0 for the front row.
export function rowIndex(venue: Venue, seat: number): number {
  return Math.floor((seat - 1) / venue.seatsPerRow);
}

// 1 for the first seat of a row.
export function position(venue: Venue, seat: number): number {
  return ((seat - 1) % venue.seatsPerRow) + 1;
}

export function seatLabel(venue: Venue, seat: number): string {
  return `${String.fromCharCode(65 + rowIndex(venue, seat))}${position(venue, seat)}`;
}

export function parseSeatLabel(venue: Venue, label: string): number {
  const match = /^([A-Z])(\d+)$/.exec(label);
  if (match === null) {
    throw new VenueError(`cannot read seat "${label}"`);
  }
  const row = match[1].charCodeAt(0) - 65;
  const pos = Number(match[2]);
  if (row >= venue.rows || pos < 1 || pos > venue.seatsPerRow) {
    throw new VenueError(`no seat "${label}" in ${venue.name}`);
  }
  return row * venue.seatsPerRow + pos;
}

export function allSeats(venue: Venue): number[] {
  const seats: number[] = [];
  for (let seat = 1; seat <= seatCount(venue); seat++) {
    seats.push(seat);
  }
  return seats;
}

export function isPremium(venue: Venue, seat: number): boolean {
  return rowIndex(venue, seat) < venue.premiumRows;
}

export function priceOf(venue: Venue, seat: number, prices: Prices): number {
  return isPremium(venue, seat) ? prices.premiumCents : prices.standardCents;
}

export function areNextToEachOther(venue: Venue, a: number, b: number): boolean {
  if (rowIndex(venue, a) !== rowIndex(venue, b)) {
    return false;
  }
  const left = Math.min(a, b);
  const right = Math.max(a, b);
  return right - left === 1 && !venue.aislesAfter.includes(position(venue, left));
}

// The seat to the left or right (step -1 or +1) of a seat, or undefined at the
// end of a row or at an aisle.
export function neighbour(venue: Venue, seat: number, step: -1 | 1): number | undefined {
  const other = seat + step;
  if (!isValidSeat(venue, other) || !areNextToEachOther(venue, seat, other)) {
    return undefined;
  }
  return other;
}
