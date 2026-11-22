// Text for the box office staff.

import { formatSeat, isPremium, parseSeat, priceOf } from "./venue.ts";
import type { Prices, SeatId, Venue } from "./venue.ts";
import type { BookResult, BoxOffice } from "./boxoffice.ts";

// One line per row: the row letter, then one character per seat ("#" taken,
// "." free), with a space where an aisle is. Premium rows end with " *".
export function seatMap(office: BoxOffice): string {
  const venue = office.venue;
  const lines: string[] = [];
  for (let row = 0; row < venue.rows; row++) {
    const letter = String.fromCharCode(65 + row);
    let line = `${letter} `;
    for (let pos = 1; pos <= venue.seatsPerRow; pos++) {
      line += office.isFree({ row: letter, number: pos }) ? "." : "#";
      if (venue.aislesAfter.includes(pos) && pos < venue.seatsPerRow) {
        line += " ";
      }
    }
    if (isPremium(venue, { row: letter, number: 1 })) {
      line += " *";
    }
    lines.push(line);
  }
  return lines.join("\n");
}

export function seatList(venue: Venue, seats: SeatId[]): string {
  return seats.map(formatSeat).join(" ");
}

// One line per booking, in the order they were accepted.
export function manifest(office: BoxOffice, prices: Prices): string {
  const lines: string[] = [];
  for (const booking of office.allBookings()) {
    const total = booking.seats.reduce((sum, seat) => sum + priceOf(office.venue, seat, prices), 0);
    lines.push(`${booking.id} ${booking.customer}: ${seatList(office.venue, booking.seats)} (${total})`);
  }
  return lines.join("\n");
}

export function revenue(office: BoxOffice, prices: Prices): number {
  return office.takenSeats().reduce((sum, seat) => sum + priceOf(office.venue, seat, prices), 0);
}

// Who sits where in one row: "B: B1 ana, B2 ana, B5 ben".
export function rowListing(office: BoxOffice, rowLetter: string): string {
  const entries: string[] = [];
  for (const seat of office.takenSeats()) {
    if (seat.row === rowLetter) {
      entries.push(`${formatSeat(seat)} ${office.bookingFor(seat)?.customer ?? "?"}`);
    }
  }
  return `${rowLetter}: ${entries.join(", ")}`;
}

export function describeResult(venue: Venue, result: BookResult): string {
  if (result.ok) {
    return `${result.booking.id} ${seatList(venue, result.booking.seats)}`;
  }
  const seat = result.seat === undefined ? "" : ` ${formatSeat(result.seat)}`;
  return `refused: ${result.reason}${seat}`;
}

// Reads booking requests, one per line: "customer: B1 B2 B3" books those seats,
// and "customer: 3 together" books the best block of 3. Returns one line of
// text per request. A seat label that cannot be read refuses the request.
export function runRequests(office: BoxOffice, text: string): string[] {
  const out: string[] = [];
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "") {
      continue;
    }
    const colon = line.indexOf(":");
    const customer = line.slice(0, colon).trim();
    const words = line.slice(colon + 1).trim().split(/\s+/);
    if (words.length === 2 && words[1] === "together" && /^\d+$/.test(words[0])) {
      out.push(`${customer}: ${describeResult(office.venue, office.bookBlock(customer, Number(words[0])))}`);
      continue;
    }
    let seats: SeatId[];
    try {
      seats = words.map((word) => parseSeat(office.venue, word));
    } catch {
      out.push(`${customer}: refused: invalid_seat`);
      continue;
    }
    out.push(`${customer}: ${describeResult(office.venue, office.book(customer, seats))}`);
  }
  return out;
}
