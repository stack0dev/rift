import { calcFeeBps, allocateProRata, vwapPrice, netSettlement, type Fill, type Result } from "./settlement.ts";

function fmtRes(r: Result<number>): string {
  return r.ok ? "OK:" + String(r.value) : "ERR";
}

function fmtListRes(r: Result<number[]>): string {
  return r.ok ? "OK:" + r.value.join(",") : "ERR";
}

function refFeeBps(amt: number, bps: number): number {
  return Number((BigInt(amt) * BigInt(bps)) / 10000n);
}

function refAlloc3(amt: number, w1: number, w2: number, w3: number): number[] {
  const sumW = BigInt(w1 + w2 + w3);
  const total = BigInt(amt);
  let s1 = Number((total * BigInt(w1)) / sumW);
  let s2 = Number((total * BigInt(w2)) / sumW);
  let s3 = Number((total * BigInt(w3)) / sumW);
  let rem = amt - (s1 + s2 + s3);
  if (rem > 0) {
    s1 += 1;
    rem -= 1;
  }
  if (rem > 0) {
    s2 += 1;
    rem -= 1;
  }
  if (rem > 0 && w3 > 0) {
    s3 += 1;
  }
  return [s1, s2, s3];
}

console.log("fee1=" + fmtRes(calcFeeBps(1000000000000, 9999)));
console.log("fee2=" + fmtRes(calcFeeBps(999999999997, 9997)));
console.log("fee3=" + fmtRes(calcFeeBps(0, 10000)));
console.log("fee4=" + fmtRes(calcFeeBps(1000000000000, 0)));
console.log("fee5=" + fmtRes(calcFeeBps(1000000000001, 1)));
console.log("fee6=" + fmtRes(calcFeeBps(100, 10001)));
console.log("fee7=" + fmtRes(calcFeeBps(-5, 10)));
console.log("fee8=" + fmtRes(calcFeeBps(100, -1)));
console.log("fee9=" + fmtRes(calcFeeBps(999999990001, 9999)));

console.log("alloc1=" + fmtListRes(allocateProRata(100, [1, 1, 1])));
console.log("alloc2=" + fmtListRes(allocateProRata(1000000000000, [333333333, 333333333, 333333334])));
console.log("alloc3=" + fmtListRes(allocateProRata(999999999999, [0, 7, 0, 13, 19])));
console.log("alloc4=" + fmtListRes(allocateProRata(10, [0, 0, 0])));
console.log("alloc5=" + fmtListRes(allocateProRata(10, [])));
console.log("alloc6=" + fmtListRes(allocateProRata(-1, [1, 2])));
console.log("alloc7=" + fmtListRes(allocateProRata(10, [1, -2])));
console.log("alloc8=" + fmtListRes(allocateProRata(1000000000000, [1000000000, 999999999, 1])));
const a9 = allocateProRata(10000, Array(1000).fill(1));
console.log("alloc9=" + (a9.ok ? (a9.value.length === 1000 && a9.value.every((v) => v === 10) ? "OK:1000" : "BAD") : "ERR"));
console.log("alloc10=" + fmtListRes(allocateProRata(10000, Array(1001).fill(1))));

console.log("vwap1=" + fmtRes(vwapPrice([
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 999999999 },
  { qty: 500000, price: 999999991 },
  { qty: 250000, price: 1000000000 },
])));
console.log("vwap2=" + fmtRes(vwapPrice([])));
console.log("vwap3=" + fmtRes(vwapPrice([{ qty: 0, price: 100 }])));
console.log("vwap4=" + fmtRes(vwapPrice([{ qty: 10, price: -1 }])));
console.log("vwap5=" + fmtRes(vwapPrice([{ qty: 1000001, price: 10 }])));
console.log("vwap6=" + fmtRes(vwapPrice([{ qty: 1, price: 100 }, { qty: 9, price: 200 }])));
const fills1000: Fill[] = Array.from({ length: 1000 }, () => ({ qty: 100, price: 250 }));
const fills1001: Fill[] = Array.from({ length: 1001 }, () => ({ qty: 100, price: 250 }));
console.log("vwap7=" + fmtRes(vwapPrice(fills1000)));
console.log("vwap8=" + fmtRes(vwapPrice(fills1001)));

console.log("net1=" + fmtRes(netSettlement(1000000000000, 0, 1000000000000, 1000000000000)));
console.log("net2=" + fmtRes(netSettlement(1000000000000, 1000000000000, 42, 100)));
console.log("net3=" + fmtRes(netSettlement(500, 501, 10, 1000)));
console.log("net4=" + fmtRes(netSettlement(500, -1, 10, 1000)));
console.log("net5=" + fmtRes(netSettlement(500, 10, -1, 1000)));
console.log("net6=" + fmtRes(netSettlement(500, 10, 10, -1)));

let s = 1234567;
let okCount = 0;
for (let k = 0; k < 500; k++) {
  s = (s * 1103515 + 12345) % 2147483647;
  const amt = (s % 1000000) * 999983 + (s % 997);
  const bps = s % 10001;
  const wantFee = refFeeBps(amt, bps);
  const fr = calcFeeBps(amt, bps);
  if (fr.ok && fr.value === wantFee) okCount++;
  const w1 = (s % 997) + 1;
  const w2 = (Math.floor(s / 7) % 991) + 1;
  const w3 = Math.floor(s / 13) % 983;
  const wantAlloc = refAlloc3(amt, w1, w2, w3);
  const ar = allocateProRata(amt, [w1, w2, w3]);
  if (
    ar.ok &&
    ar.value.length === 3 &&
    ar.value[0] === wantAlloc[0] &&
    ar.value[1] === wantAlloc[1] &&
    ar.value[2] === wantAlloc[2]
  ) {
    okCount++;
  }
}
console.log("stress_ok=" + String(okCount));
