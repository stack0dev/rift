import {
  mergeBusy, freeSlots, firstFit, totalFreeMinutes, formatIntervals, formatTime, parseIntervals,
} from "./availability.ts";
import type { Room } from "./availability.ts";

console.log("merge");
const mergeCases = [
  "",
  "09:00-10:00",
  "09:00-10:00 10:00-11:00",
  "09:00-10:00 10:01-11:00",
  "09:00-12:00 09:30-10:00",
  "09:00-12:00 09:30-10:00 11:00-12:30",
  "13:00-14:00 09:00-10:00 09:30-11:00",
  "09:00-17:00 10:00-11:00 12:00-13:00 16:00-16:30",
  "09:00-10:00 09:00-10:00 09:00-10:00",
  "08:00-08:30 08:30-09:00 09:00-09:30 12:00-12:01",
  "10:00-11:00 09:00-12:00 08:00-09:30",
  "00:00-24:00 05:00-06:00",
];
for (const text of mergeCases) {
  const input = parseIntervals(text);
  const before = JSON.stringify(input);
  const merged = mergeBusy(input);
  const unchanged = JSON.stringify(input) === before ? "" : " (input changed)";
  console.log(`[${text}] -> ${formatIntervals(merged)}${unchanged}`);
}

console.log("free");
interface FreeCase { opens: string; closes: string; busy: string; min: number }
const freeCases: FreeCase[] = [
  { opens: "08:00", closes: "18:00", busy: "", min: 30 },
  { opens: "08:00", closes: "18:00", busy: "09:00-12:00 09:30-10:00", min: 30 },
  { opens: "08:00", closes: "18:00", busy: "09:00-10:00 10:30-11:00", min: 30 },
  { opens: "08:00", closes: "18:00", busy: "09:00-10:00 10:30-11:00", min: 31 },
  { opens: "08:00", closes: "18:00", busy: "09:00-10:00 10:29-11:00", min: 30 },
  { opens: "08:00", closes: "18:00", busy: "19:00-21:00", min: 60 },
  { opens: "08:00", closes: "18:00", busy: "06:00-07:00 19:00-21:00", min: 60 },
  { opens: "08:00", closes: "18:00", busy: "07:00-09:00 17:00-19:00", min: 60 },
  { opens: "08:00", closes: "18:00", busy: "07:00-09:00 17:00-19:00 20:00-21:00", min: 1 },
  { opens: "08:00", closes: "18:00", busy: "06:00-08:00 18:00-20:00", min: 600 },
  { opens: "08:00", closes: "18:00", busy: "06:00-08:00 18:00-20:00", min: 601 },
  { opens: "08:00", closes: "18:00", busy: "07:00-19:00", min: 1 },
  { opens: "08:00", closes: "18:00", busy: "08:00-18:00", min: 1 },
  { opens: "08:00", closes: "18:00", busy: "08:00-17:59", min: 1 },
  { opens: "08:00", closes: "18:00", busy: "08:01-18:00", min: 1 },
  { opens: "08:00", closes: "18:00", busy: "17:30-17:45 18:30-19:00 19:00-20:00", min: 15 },
  { opens: "08:00", closes: "18:00", busy: "05:00-06:00 06:30-07:00 08:30-09:00", min: 30 },
  { opens: "08:00", closes: "18:00", busy: "07:00-10:00 06:00-08:30 12:00-13:00 12:30-12:45", min: 120 },
  { opens: "00:00", closes: "24:00", busy: "00:00-00:01 23:59-24:00", min: 1 },
  { opens: "09:00", closes: "09:30", busy: "", min: 30 },
  { opens: "09:00", closes: "09:30", busy: "", min: 31 },
  { opens: "12:00", closes: "13:00", busy: "13:00-14:00 11:00-12:00 12:20-12:40", min: 20 },
];
function toMinutes(text: string): number {
  return Number(text.slice(0, 2)) * 60 + Number(text.slice(3, 5));
}
for (const c of freeCases) {
  const room: Room = { name: "r", opensAt: toMinutes(c.opens), closesAt: toMinutes(c.closes), busy: parseIntervals(c.busy) };
  const before = JSON.stringify(room);
  const slots = freeSlots(room, c.min);
  const fit = firstFit(room, c.min);
  const total = totalFreeMinutes(room);
  const unchanged = JSON.stringify(room) === before ? "" : " (input changed)";
  console.log(`${c.opens}-${c.closes} [${c.busy}] min ${c.min}: ${formatIntervals(slots)} | first ${fit === undefined ? "none" : formatTime(fit)} | total ${total}${unchanged}`);
}

console.log("invalid");
const invalid: Array<() => unknown> = [
  () => mergeBusy([{ start: 600, end: 600 }]),
  () => mergeBusy([{ start: 700, end: 600 }]),
  () => mergeBusy([{ start: -1, end: 600 }]),
  () => freeSlots({ name: "r", opensAt: 600, closesAt: 600, busy: [] }, 30),
  () => freeSlots({ name: "r", opensAt: 480, closesAt: 600, busy: [] }, 0),
];
invalid.forEach((run, index) => {
  try {
    run();
    console.log(`${index + 1}: accepted`);
  } catch {
    console.log(`${index + 1}: refused`);
  }
});
