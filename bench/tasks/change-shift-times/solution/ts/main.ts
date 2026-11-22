import { eveningMinutes, findConflicts, parseShifts, parseTime } from "./shifts.ts";
import { exportShifts, onDutyAt, renderRoster, sharedStarts } from "./roster.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const shifts = parseShifts(`
S1 ana mon 09:00-17:30 cashier
S2 ben mon 12:00-20:00 stock
S3 cho mon 09:00-13:00 cashier
S4 ana tue 08:00-12:00 cashier
S5 ana tue 11:30-15:00 stock
S6 ben tue 16:00-21:00 cashier
`);

console.log(renderRoster(shifts, parseTime("08:00"), parseTime("21:00")));
console.log(`on duty mon 12:30: ${onDutyAt(shifts, "mon", parseTime("12:30")).join(" ")}`);
console.log(`conflicts: ${findConflicts(shifts).map((pair) => pair.join("/")).join(" ")}`);
console.log(`shared starts: ${sharedStarts(shifts).map(([key, ids]) => `${key} ${ids.join(",")}`).join("; ")}`);
console.log(`evening minutes S2: ${eveningMinutes(shifts[1], parseTime("18:00"))}`);
console.log(exportShifts(shifts));
