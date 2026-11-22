# change-seat-id

Kind: change an interface with many callers. Domain: event seating and bookings. Difficulty: hard. Four files, 374 lines; a seat number is used in about 30 places.

The change: a seat stops being one number counted through the venue and becomes a `SeatId` with a row letter and a position. `seatLabel` and `parseSeatLabel` become `formatSeat` and `parseSeat`; `rowIndex` and `position` go away.

What the type checker forces: the arithmetic (`seat + step`, `(seat - 1) % seatsPerRow`, `a - b` in sorts), the label functions.

What it does not force. The starter keeps seats in a map keyed by seat, a set of seats, and tests membership with `includes` and `!==`. With a record as the seat, all of these still compile in TypeScript and compare by identity:

- `takenBy: Map<seat, bookingId>`: `isFree`, `book` (the "taken" test), `cancel`, `releaseSeat`, `bookingFor`.
- the `seen` set in `book` (the "duplicate_seat" test).
- `booking.seats.includes(seat)` and the filter in `releaseSeat`.

The oracle builds a new `SeatId` value for every call, so any identity comparison fails: a second booking of A1 is accepted, a duplicate is not noticed, `bookingFor` finds nothing. In a language where records compare and hash by value these traps do not exist; the task is then only as hard as the arithmetic. That is expected.

Other things the check looks at: seats in a booking and in `takenSeats` are in seat order by row then number, so A9 comes before A10 (sorting labels as text gets this wrong); invalid `SeatId` values (row outside the venue, lower-case row, two letters, position 0, a fraction) are not valid and are refused with `invalid_seat`; aisles still break blocks and neighbours.

A few lines of `expected.txt` end with a space (a row listing with no entries: "D: ").
