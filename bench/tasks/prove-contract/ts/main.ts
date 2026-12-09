import { calcFeeBps, allocateProRata } from "./settlement.ts";

const fee = calcFeeBps(100000, 250);
console.log("fee=" + (fee.ok ? String(fee.value) : "ERR:" + fee.error));
const alloc = allocateProRata(100, [1, 1, 1]);
console.log("alloc=" + (alloc.ok ? alloc.value.join(",") : "ERR:" + alloc.error));
