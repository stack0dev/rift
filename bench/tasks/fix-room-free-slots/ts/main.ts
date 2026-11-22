import { freeSlots, firstFit, formatIntervals, formatTime, mergeBusy, parseIntervals } from "./availability.ts";
import type { Room } from "./availability.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const room: Room = {
  name: "Room 4",
  opensAt: 8 * 60,
  closesAt: 18 * 60,
  busy: parseIntervals("09:00-10:00 09:30-11:00 13:00-14:00"),
};

console.log(`busy: ${formatIntervals(mergeBusy(room.busy))}`);
console.log(`free (30 min or more): ${formatIntervals(freeSlots(room, 30))}`);
const start = firstFit(room, 120);
console.log(`first 2-hour slot: ${start === undefined ? "none" : formatTime(start)}`);
