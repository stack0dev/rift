// Bookings for one event in a venue.
//
// Rules
//
// 1. A booking is for one customer and one or more seats. It is refused as a
//    whole when a seat does not exist ("invalid_seat"), when the same seat is
//    listed twice ("duplicate_seat"), or when a seat already belongs to a
//    booking ("taken"), checked in that order. A refused booking changes nothing.
// 2. The seats of a booking are kept in seat order (front row first, and from
//    the first position in a row), whatever order they were asked for in.
// 3. Booking ids are "K1", "K2", and so on, in the order bookings are accepted.
// 4. findBlock looks for `size` free seats next to each other in one row, with
//    no aisle between them. It returns the block nearest the front, and in that
//    row the one that starts at the lowest position, or undefined.
// 5. A free seat is "stranded" when it has no free seat next to it and at least
//    one seat next to it. Stranded seats are hard to sell.

import { allSeats, compareSeats, formatSeat, isValidSeat, neighbour, sameSeat } from "./venue.ts";
import type { SeatId, Venue } from "./venue.ts";

export interface Booking {
  id: string;
  customer: string;
  seats: SeatId[];
}

export type RefusalReason = "invalid_seat" | "duplicate_seat" | "taken" | "empty";

export type BookResult = { ok: true; booking: Booking } | { ok: false; reason: RefusalReason; seat: SeatId | undefined };

export class BoxOffice {
  readonly venue: Venue;
  private readonly bookings = new Map<string, Booking>();
  // The booking that holds each taken seat. The key is the seat's label, because
  // two SeatId values for the same seat are different keys.
  private readonly takenBy = new Map<string, { seat: SeatId; bookingId: string }>();
  private nextId = 1;

  constructor(venue: Venue) {
    this.venue = venue;
  }

  isFree(seat: SeatId): boolean {
    return isValidSeat(this.venue, seat) && !this.takenBy.has(formatSeat(seat));
  }

  book(customer: string, seats: SeatId[]): BookResult {
    if (seats.length === 0) {
      return { ok: false, reason: "empty", seat: undefined };
    }
    for (const seat of seats) {
      if (!isValidSeat(this.venue, seat)) {
        return { ok: false, reason: "invalid_seat", seat };
      }
    }
    const seen = new Set<string>();
    for (const seat of seats) {
      if (seen.has(formatSeat(seat))) {
        return { ok: false, reason: "duplicate_seat", seat };
      }
      seen.add(formatSeat(seat));
    }
    for (const seat of seats) {
      if (this.takenBy.has(formatSeat(seat))) {
        return { ok: false, reason: "taken", seat };
      }
    }
    const ownSeats = seats.map((seat) => ({ row: seat.row, number: seat.number })).sort(compareSeats);
    const booking: Booking = { id: `K${this.nextId}`, customer, seats: ownSeats };
    this.nextId += 1;
    this.bookings.set(booking.id, booking);
    for (const seat of booking.seats) {
      this.takenBy.set(formatSeat(seat), { seat, bookingId: booking.id });
    }
    return { ok: true, booking };
  }

  cancel(bookingId: string): boolean {
    const booking = this.bookings.get(bookingId);
    if (booking === undefined) {
      return false;
    }
    for (const seat of booking.seats) {
      this.takenBy.delete(formatSeat(seat));
    }
    this.bookings.delete(bookingId);
    return true;
  }

  // Gives up one seat of a booking. A booking that loses its last seat is
  // cancelled. Returns false when the booking does not hold the seat.
  releaseSeat(bookingId: string, seat: SeatId): boolean {
    const booking = this.bookings.get(bookingId);
    if (booking === undefined || !booking.seats.some((held) => sameSeat(held, seat))) {
      return false;
    }
    booking.seats = booking.seats.filter((held) => !sameSeat(held, seat));
    this.takenBy.delete(formatSeat(seat));
    if (booking.seats.length === 0) {
      this.bookings.delete(bookingId);
    }
    return true;
  }

  bookingFor(seat: SeatId): Booking | undefined {
    const taken = this.takenBy.get(formatSeat(seat));
    return taken === undefined ? undefined : this.bookings.get(taken.bookingId);
  }

  // Every booking, in the order they were accepted.
  allBookings(): Booking[] {
    return [...this.bookings.values()];
  }

  takenSeats(): SeatId[] {
    return [...this.takenBy.values()].map((taken) => ({ ...taken.seat })).sort(compareSeats);
  }

  freeSeats(): SeatId[] {
    return allSeats(this.venue).filter((seat) => this.isFree(seat));
  }

  findBlock(size: number): SeatId[] | undefined {
    if (size < 1) {
      return undefined;
    }
    for (const start of allSeats(this.venue)) {
      const block: SeatId[] = [];
      let seat: SeatId | undefined = start;
      while (seat !== undefined && this.isFree(seat) && block.length < size) {
        block.push(seat);
        seat = neighbour(this.venue, seat, 1);
      }
      if (block.length === size) {
        return block;
      }
    }
    return undefined;
  }

  // Books the block that findBlock returns, or refuses with "taken" when there
  // is none.
  bookBlock(customer: string, size: number): BookResult {
    const block = this.findBlock(size);
    if (block === undefined) {
      return { ok: false, reason: size < 1 ? "empty" : "taken", seat: undefined };
    }
    return this.book(customer, block);
  }

  strandedSeats(): SeatId[] {
    return this.freeSeats().filter((seat) => {
      const left = neighbour(this.venue, seat, -1);
      const right = neighbour(this.venue, seat, 1);
      if (left === undefined && right === undefined) {
        return false;
      }
      return (left === undefined || !this.isFree(left)) && (right === undefined || !this.isFree(right));
    });
  }
}
