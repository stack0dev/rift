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

import { allSeats, isValidSeat, neighbour } from "./venue.ts";
import type { Venue } from "./venue.ts";

export interface Booking {
  id: string;
  customer: string;
  seats: number[];
}

export type RefusalReason = "invalid_seat" | "duplicate_seat" | "taken" | "empty";

export type BookResult = { ok: true; booking: Booking } | { ok: false; reason: RefusalReason; seat: number | undefined };

export class BoxOffice {
  readonly venue: Venue;
  private readonly bookings = new Map<string, Booking>();
  // The booking that holds each taken seat.
  private readonly takenBy = new Map<number, string>();
  private nextId = 1;

  constructor(venue: Venue) {
    this.venue = venue;
  }

  isFree(seat: number): boolean {
    return isValidSeat(this.venue, seat) && !this.takenBy.has(seat);
  }

  book(customer: string, seats: number[]): BookResult {
    if (seats.length === 0) {
      return { ok: false, reason: "empty", seat: undefined };
    }
    for (const seat of seats) {
      if (!isValidSeat(this.venue, seat)) {
        return { ok: false, reason: "invalid_seat", seat };
      }
    }
    const seen = new Set<number>();
    for (const seat of seats) {
      if (seen.has(seat)) {
        return { ok: false, reason: "duplicate_seat", seat };
      }
      seen.add(seat);
    }
    for (const seat of seats) {
      if (this.takenBy.has(seat)) {
        return { ok: false, reason: "taken", seat };
      }
    }
    const booking: Booking = { id: `K${this.nextId}`, customer, seats: [...seats].sort((a, b) => a - b) };
    this.nextId += 1;
    this.bookings.set(booking.id, booking);
    for (const seat of booking.seats) {
      this.takenBy.set(seat, booking.id);
    }
    return { ok: true, booking };
  }

  cancel(bookingId: string): boolean {
    const booking = this.bookings.get(bookingId);
    if (booking === undefined) {
      return false;
    }
    for (const seat of booking.seats) {
      this.takenBy.delete(seat);
    }
    this.bookings.delete(bookingId);
    return true;
  }

  // Gives up one seat of a booking. A booking that loses its last seat is
  // cancelled. Returns false when the booking does not hold the seat.
  releaseSeat(bookingId: string, seat: number): boolean {
    const booking = this.bookings.get(bookingId);
    if (booking === undefined || !booking.seats.includes(seat)) {
      return false;
    }
    booking.seats = booking.seats.filter((held) => held !== seat);
    this.takenBy.delete(seat);
    if (booking.seats.length === 0) {
      this.bookings.delete(bookingId);
    }
    return true;
  }

  bookingFor(seat: number): Booking | undefined {
    const id = this.takenBy.get(seat);
    return id === undefined ? undefined : this.bookings.get(id);
  }

  // Every booking, in the order they were accepted.
  allBookings(): Booking[] {
    return [...this.bookings.values()];
  }

  takenSeats(): number[] {
    return [...this.takenBy.keys()].sort((a, b) => a - b);
  }

  freeSeats(): number[] {
    return allSeats(this.venue).filter((seat) => this.isFree(seat));
  }

  findBlock(size: number): number[] | undefined {
    if (size < 1) {
      return undefined;
    }
    for (const start of allSeats(this.venue)) {
      const block: number[] = [];
      let seat: number | undefined = start;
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

  strandedSeats(): number[] {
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
