import { allSeats, areNextToEachOther, formatSeat, isPremium, isValidSeat, neighbour, parseSeat, priceOf, seatCount } from "./venue.ts";
import type { SeatId, Venue } from "./venue.ts";
import { BoxOffice } from "./boxoffice.ts";
import type { BookResult } from "./boxoffice.ts";
import { describeResult, manifest, revenue, rowListing, runRequests, seatList, seatMap } from "./report.ts";

// Always builds a new value, so nothing can rely on two seats being the same object.
function s(label: string): SeatId {
  return { row: label[0], number: Number(label.slice(1)) };
}
function ss(labels: string): SeatId[] {
  return labels.split(" ").filter((label) => label !== "").map(s);
}
function labels(seats: SeatId[] | undefined): string {
  return seats === undefined ? "none" : seats.map(formatSeat).join(" ") || "-";
}

const venue: Venue = { name: "Hall", rows: 5, seatsPerRow: 10, premiumRows: 2, aislesAfter: [3, 7] };
const prices = { premiumCents: 4500, standardCents: 3000 };

console.log("== venue");
console.log(seatCount(venue), allSeats(venue).length, labels(allSeats(venue).slice(0, 12)), labels(allSeats(venue).slice(-2)));
console.log(["A1", "E10", "C5"].map((label) => `${label}:${isValidSeat(venue, s(label))}`).join(" "));
const invalidSeats: SeatId[] = [{ row: "F", number: 1 }, { row: "A", number: 0 }, { row: "A", number: 11 }, { row: "a", number: 1 },
  { row: "AB", number: 1 }, { row: "", number: 1 }, { row: "B", number: 2.5 }, { row: "Z", number: 3 }, { row: "@", number: 1 }];
console.log(invalidSeats.map((seat) => isValidSeat(venue, seat)).join(" "));
for (const label of ["B2", "E10", "A01", "F1", "B0", "B11", "b2", "2B", "B", "", "B2 ", "BB2", "B-2"]) {
  try {
    const seat = parseSeat(venue, label);
    console.log(`parse "${label}": row ${seat.row} number ${seat.number} -> ${formatSeat(seat)}`);
  } catch {
    console.log(`parse "${label}": refused`);
  }
}
console.log(["A1", "B10", "C1", "E5"].map((label) => `${label}:${isPremium(venue, s(label))}:${priceOf(venue, s(label), prices)}`).join(" "));
const pairs: Array<[string, string]> = [["A1", "A2"], ["A2", "A1"], ["A3", "A4"], ["A4", "A5"], ["A7", "A8"], ["A10", "B1"],
  ["A5", "B5"], ["A5", "A5"], ["A5", "A7"], ["C9", "C10"], ["B1", "A10"]];
console.log(pairs.map(([a, b]) => `${a}/${b}:${areNextToEachOther(venue, s(a), s(b))}`).join(" "));
console.log(["A1", "A3", "A4", "A7", "A8", "A10", "E10", "C5"].map((label) =>
  `${label}:${labels([neighbour(venue, s(label), -1)].filter((x): x is SeatId => x !== undefined))}/${labels([neighbour(venue, s(label), 1)].filter((x): x is SeatId => x !== undefined))}`).join(" "));

console.log("== booking");
const office = new BoxOffice(venue);
function book(customer: string, seatLabels: string): BookResult {
  const result = office.book(customer, ss(seatLabels));
  console.log(`${customer} [${seatLabels}]: ${describeResult(venue, result)}`);
  return result;
}
book("ana", "A2 A1");
book("ben", "B10 A10 B9 A9");
book("cho", "A1");
book("cho", "A3 C1 A2");
book("dee", "C4 C4");
book("dee", "C4 F1 C4");
book("dee", "C4 A1 C11");
book("dee", "");
book("dee", "C5 C4 C6");
book("eve", "A5 B5 C5");
book("eve", "E10");
console.log(`taken: ${labels(office.takenSeats())}`);
console.log(`free count: ${office.freeSeats().length}, first free: ${labels(office.freeSeats().slice(0, 4))}`);
console.log(["A1", "A3", "E10", "E9", "F1"].map((label) => `${label}:${office.isFree(s(label))}`).join(" "));
console.log(["A1", "A2", "B9", "C5", "A3"].map((label) => `${label}:${office.bookingFor(s(label))?.id ?? "-"}`).join(" "));
const first = office.allBookings()[0];
console.log(`${first.id} ${first.customer} ${first.seats.map((seat) => `${seat.row}/${seat.number}`).join(" ")}`);

console.log("== blocks");
console.log(`1: ${labels(office.findBlock(1))}`);
console.log(`2: ${labels(office.findBlock(2))}`);
console.log(`3: ${labels(office.findBlock(3))}`);
console.log(`4: ${labels(office.findBlock(4))}`);
console.log(`5: ${labels(office.findBlock(5))}`);
console.log(`0: ${labels(office.findBlock(0))}`);
console.log(`fay 4 together: ${describeResult(venue, office.bookBlock("fay", 4))}`);
console.log(`gus 3 together: ${describeResult(venue, office.bookBlock("gus", 3))}`);
console.log(`gus 3 together: ${describeResult(venue, office.bookBlock("gus", 3))}`);
console.log(`hal 5 together: ${describeResult(venue, office.bookBlock("hal", 5))}`);
console.log(`hal 0 together: ${describeResult(venue, office.bookBlock("hal", 0))}`);
console.log(seatMap(office));
console.log(`stranded: ${labels(office.strandedSeats())}`);

console.log("== release and cancel");
console.log(`release K1 A3: ${office.releaseSeat("K1", s("A3"))}`);
console.log(`release K1 A1: ${office.releaseSeat("K1", s("A1"))}`);
console.log(`release K1 A1 again: ${office.releaseSeat("K1", s("A1"))}`);
console.log(`K1 now: ${labels(office.bookingFor(s("A2"))?.seats)}; A1 free ${office.isFree(s("A1"))}; A1 booking ${office.bookingFor(s("A1"))?.id ?? "-"}`);
console.log(`release K1 A2: ${office.releaseSeat("K1", s("A2"))}; bookings ${office.allBookings().map((b) => b.id).join(" ")}`);
console.log(`release K9 A2: ${office.releaseSeat("K9", s("A2"))}`);
console.log(`cancel K2: ${office.cancel("K2")}; again: ${office.cancel("K2")}`);
console.log(`taken: ${labels(office.takenSeats())}`);
book("ivy", "A1 A2 A9 A10");
console.log(seatMap(office));
console.log(manifest(office, prices));
console.log(`revenue ${revenue(office, prices)}`);
for (const row of ["A", "B", "C", "D", "E"]) {
  console.log(rowListing(office, row));
}
console.log(`stranded: ${labels(office.strandedSeats())}`);
console.log(`seat list: ${seatList(venue, ss("E10 A1 C3"))}`);

console.log("== requests");
const small: Venue = { name: "Studio 2", rows: 12, seatsPerRow: 12, premiumRows: 0, aislesAfter: [] };
const studio = new BoxOffice(small);
console.log(runRequests(studio, `
ana: A1 A2
ben: 11 together
cho: B3 B2 B1
dee: A2 A3
eve: 12 together
fay: B5 B7 L12 K10 A12
gus: M1
gus: A0
gus: L13
hal: 2 together
ivy: 13 together
jon: B10 B11 B12 B10
`).join("\n"));
console.log(seatMap(studio));
console.log(`taken: ${labels(studio.takenSeats())}`);
console.log(rowListing(studio, "B"));
console.log(rowListing(studio, "L"));
console.log(`stranded: ${labels(studio.strandedSeats())}`);
