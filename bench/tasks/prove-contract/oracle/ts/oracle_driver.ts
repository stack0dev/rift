import { calcFeeBps, allocateProRata, vwapPrice, netSettlement, type Result } from "./settlement.ts";

function fmtRes(r: Result<number>): string {
  return r.ok ? "OK:" + String(r.value) : "ERR";
}

function fmtListRes(r: Result<number[]>): string {
  return r.ok ? "OK:" + r.value.join(",") : "ERR";
}

console.log("fee1=" + fmtRes(calcFeeBps(1000000000000, 9999)));
console.log("fee2=" + fmtRes(calcFeeBps(999999999997, 9997)));
console.log("fee3=" + fmtRes(calcFeeBps(0, 10000)));
console.log("fee4=" + fmtRes(calcFeeBps(1000000000000, 0)));
console.log("fee5=" + fmtRes(calcFeeBps(1000000000001, 1)));
console.log("fee6=" + fmtRes(calcFeeBps(100, 10001)));
console.log("fee7=" + fmtRes(calcFeeBps(-5, 10)));
console.log("fee8=" + fmtRes(calcFeeBps(100, -1)));

console.log("alloc1=" + fmtListRes(allocateProRata(100, [1, 1, 1])));
console.log("alloc2=" + fmtListRes(allocateProRata(1000000000000, [333333333, 333333333, 333333334])));
console.log("alloc3=" + fmtListRes(allocateProRata(999999999999, [0, 7, 0, 13, 19])));
console.log("alloc4=" + fmtListRes(allocateProRata(10, [0, 0, 0])));
console.log("alloc5=" + fmtListRes(allocateProRata(10, [])));
console.log("alloc6=" + fmtListRes(allocateProRata(-1, [1, 2])));
console.log("alloc7=" + fmtListRes(allocateProRata(10, [1, -2])));
console.log("alloc8=" + fmtListRes(allocateProRata(1000000000000, [1000000000, 999999999, 1])));

console.log("vwap1=" + fmtRes(vwapPrice([
  { qty: 1000000, price: 999999997 },
  { qty: 1000000, price: 999999999 },
  { qty: 1000000, price: 1000000000 },
])));
console.log("vwap2=" + fmtRes(vwapPrice([])));
console.log("vwap3=" + fmtRes(vwapPrice([{ qty: 0, price: 100 }])));
console.log("vwap4=" + fmtRes(vwapPrice([{ qty: 10, price: -1 }])));
console.log("vwap5=" + fmtRes(vwapPrice([{ qty: 1000001, price: 10 }])));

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
  const fr = calcFeeBps(amt, bps);
  if (fr.ok && fr.value >= 0 && fr.value <= amt) okCount++;
  const w1 = (s % 997) + 1;
  const w2 = (Math.floor(s / 7) % 991) + 1;
  const w3 = Math.floor(s / 13) % 983;
  const ar = allocateProRata(amt, [w1, w2, w3]);
  if (ar.ok && ar.value.length === 3 && ar.value[0] + ar.value[1] + ar.value[2] === amt && ar.value[0] >= 0 && ar.value[1] >= 0 && ar.value[2] >= 0) {
    okCount++;
  }
}
console.log("stress_ok=" + String(okCount));
