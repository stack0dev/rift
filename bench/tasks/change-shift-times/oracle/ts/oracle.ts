import {
  durationMinutes, eveningMinutes, findConflicts, formatShift, formatTime, isValidTime, minutesByEmployee, needsBreak,
  overlaps, parseShift, parseShifts, parseTime,
} from "./shifts.ts";
import type { Shift } from "./shifts.ts";
import { coverGaps, daySpan, exportShifts, onDutyAt, renderRoster, sharedStarts, shiftsOn } from "./roster.ts";
import type { Gap } from "./roster.ts";

console.log("== times");
for (const text of ["00:00", "00:05", "09:00", "09:30", "12:00", "17:45", "23:59"]) {
  const minutes: number = parseTime(text);
  console.log(`${text} -> ${minutes} -> ${formatTime(minutes)}`);
}
console.log([0, 1, 59, 60, 61, 540, 605, 1439].map(formatTime).join(" "));
for (const text of ["24:00", "9:00", "09:60", "0900", "09:0", "", "ab:cd", "09:00 ", "-1:00", "12:30:00"]) {
  let outcome: string;
  try {
    outcome = `accepted ${parseTime(text)}`;
  } catch {
    outcome = "refused";
  }
  console.log(`"${text}": ${outcome} (valid ${isValidTime(text)})`);
}

console.log("== shifts");
const TEXT = `
S1 ana mon 09:00-17:30 cashier
S2 ben mon 12:00-20:00 stock
S3 cho mon 09:00-13:00 cashier
S4 ana tue 08:00-12:00 cashier
S5 ana tue 11:30-15:00 stock
S6 ben tue 16:00-21:00 cashier
S7 dee wed 00:00-06:05 night
S8 dee wed 06:05-12:10 night
S9 eve wed 05:00-07:00 clean
S10 cho wed 14:00-14:01 audit
S11 ana wed 20:00-23:59 close
S12 ben sun 09:05-10:00 stock
S13 ben sun 09:00-09:55 stock
S14 cho sun 10:00-18:01 cashier
S15 eve sun 09:05-10:00 clean
S16 fay sat 07:00-13:00 cashier
S17 fay sat 13:00-19:01 cashier
S18 fay sat 02:00-03:00 cashier
`;
const shifts: Shift[] = parseShifts(TEXT);
for (const shift of shifts) {
  console.log(`${formatShift(shift)} | start ${shift.start} end ${shift.end} minutes ${durationMinutes(shift)} break ${needsBreak(shift)}`);
}
console.log(`numbers: ${shifts.every((shift) => typeof shift.start === "number" && typeof shift.end === "number")}`);
for (const line of ["S1 ana mon 17:30-09:00 cashier", "S1 ana mon 09:00-09:00 cashier", "S1 ana mon 9:00-17:00 cashier",
  "S1 ana mon 09:00-24:00 cashier", "S1 ana mon 09:00 cashier", "S1 ana funday 09:00-10:00 cashier", "S1 ana mon 09:00-10:00",
  "S1 ana mon 09:00-10:00-11:00 cashier"]) {
  try {
    parseShift(line);
    console.log(`${line}: accepted`);
  } catch {
    console.log(`${line}: refused`);
  }
}
const byId = new Map(shifts.map((shift) => [shift.id, shift] as [string, Shift]));
const at = (id: string): Shift => byId.get(id)!;

console.log("== overlaps");
const pairs: Array<[string, string]> = [["S1", "S2"], ["S1", "S3"], ["S7", "S8"], ["S8", "S7"], ["S7", "S9"], ["S8", "S9"], ["S1", "S4"],
  ["S12", "S13"], ["S12", "S14"], ["S16", "S17"], ["S10", "S8"], ["S12", "S15"]];
console.log(pairs.map(([a, b]) => `${a}/${b}:${overlaps(at(a), at(b))}`).join(" "));
console.log(`conflicts: ${findConflicts(shifts).map((pair) => pair.join("/")).join(" ")}`);
console.log([...minutesByEmployee(shifts).entries()].map(([employee, minutes]) => `${employee}=${minutes}`).join(" "));
const evening: Array<[string, string]> = [["S1", "18:00"], ["S2", "18:00"], ["S2", "20:00"], ["S2", "19:59"], ["S2", "12:00"], ["S2", "06:00"],
  ["S11", "22:00"], ["S6", "16:30"], ["S7", "00:00"], ["S10", "14:00"]];
console.log(evening.map(([id, start]) => `${id}@${start}:${eveningMinutes(at(id), parseTime(start))}`).join(" "));

console.log("== roster");
const gapsText = (gaps: Gap[]): string => gaps.map((gap) => `${formatTime(gap.start)}-${formatTime(gap.end)}(${gap.end - gap.start})`).join(" ") || "none";
for (const day of ["mon", "tue", "wed", "thu", "sat", "sun"]) {
  const span = daySpan(shifts, day);
  console.log(`${day}: ${shiftsOn(shifts, day).map((shift) => shift.id).join(" ") || "-"} | span ${span === undefined ? "none" : `${span.start}..${span.end}`}`);
}
const duty: Array<[string, string]> = [["mon", "08:59"], ["mon", "09:00"], ["mon", "12:00"], ["mon", "13:00"], ["mon", "17:30"], ["mon", "19:59"],
  ["mon", "20:00"], ["wed", "06:05"], ["wed", "06:04"], ["wed", "00:00"], ["wed", "14:00"], ["wed", "14:01"], ["sun", "09:59"], ["thu", "12:00"]];
console.log(duty.map(([day, time]) => `${day}@${time}:${onDutyAt(shifts, day, parseTime(time)).join(",") || "-"}`).join(" "));
const covers: Array<[string, string, string]> = [["mon", "08:00", "21:00"], ["mon", "09:00", "20:00"], ["mon", "10:00", "11:00"],
  ["tue", "08:00", "21:00"], ["tue", "15:00", "16:00"], ["tue", "15:30", "15:45"], ["wed", "00:00", "23:59"], ["wed", "06:00", "14:00"],
  ["thu", "09:00", "17:00"], ["sat", "00:00", "20:00"], ["sat", "07:00", "19:01"], ["sun", "08:00", "19:00"], ["sun", "09:55", "10:00"],
  ["mon", "21:00", "23:00"], ["mon", "02:00", "08:00"]];
for (const [day, opens, closes] of covers) {
  console.log(`${day} ${opens}-${closes}: ${gapsText(coverGaps(shifts, day, parseTime(opens), parseTime(closes)))}`);
}
console.log(`shared: ${sharedStarts(shifts).map(([key, ids]) => `${key} ${ids.join(",")}`).join("; ")}`);
console.log(renderRoster(shifts, parseTime("08:00"), parseTime("21:00")));
console.log(renderRoster([], 0, 1439));
const exported = exportShifts(shifts);
console.log(exported);
console.log(`round trip: ${exportShifts(parseShifts(exported)) === exported}`);
const early: Shift = { id: "X1", employee: "gus", day: "fri", start: 5, end: 65, role: "bake" };
console.log(formatShift(early), "|", renderRoster([early], 0, 120).split("\n").join(" / "));
