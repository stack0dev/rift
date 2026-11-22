import { receipt } from "./parking.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const at = (day: number, hour: number, minute: number): number => day * 1440 + hour * 60 + minute;
console.log(receipt({ entry: at(0, 9, 0), exit: at(0, 10, 10), validated: false, lost: false }));
console.log(receipt({ entry: at(0, 9, 0), exit: at(0, 12, 0), validated: true, lost: false }));
console.log(receipt({ entry: at(0, 22, 0), exit: at(1, 7, 0), validated: false, lost: false }));
