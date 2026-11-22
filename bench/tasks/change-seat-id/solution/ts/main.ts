import { BoxOffice } from "./boxoffice.ts";
import { manifest, revenue, rowListing, runRequests, seatList, seatMap } from "./report.ts";
import type { Venue } from "./venue.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const venue: Venue = { name: "Studio 2", rows: 4, seatsPerRow: 8, premiumRows: 1, aislesAfter: [4] };
const prices = { premiumCents: 4500, standardCents: 3000 };
const office = new BoxOffice(venue);

const lines = runRequests(office, `
ana: A1 A2
ben: 3 together
cho: B3 B2 B1
dee: A2 A3
eve: 5 together
fay: B5 B7
`);
console.log(lines.join("\n"));
console.log(seatMap(office));
console.log(manifest(office, prices));
console.log(`revenue ${revenue(office, prices)}`);
console.log(rowListing(office, "B"));
console.log(`stranded: ${seatList(venue, office.strandedSeats())}`);
console.log(`released: ${office.releaseSeat("K3", { row: "B", number: 2 })}`);
console.log(`taken: ${seatList(venue, office.takenSeats())}`);
