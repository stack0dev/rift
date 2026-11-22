import { compareHands, evaluateText, parseCard, showdown } from "./hands.ts";
import type { Player } from "./hands.ts";

function describe(hand: string): string {
  const result = evaluateText(hand);
  return result.ok ? `${result.value.category} ${result.value.ranks.join(",")}` : "not a hand";
}

console.log("== hands");
const hands = [
  "AS KS QS JS TS", "5H 4H 3H 2H AH", "AH 5H 4H 3H 2H", "2H 3H AH 5H 4H", "6C 5C 4C 3C 2C", "9D 9C 9H 9S 2C", "2C 9D 9C 9H 9S",
  "3C 3D 3H KS KD", "KS 3C KD 3D 3H", "KS KC KD 3D 3H", "2D 7D 9D JD KD", "KD 2D JD 7D 9D", "AD 2C 3H 4S 5D", "5D 4S 3H 2C AD",
  "3H AD 5D 2C 4S", "TC JD QH KS AD", "AD KS QH JD TC", "QC KD AH 2S 3D", "KD AH 2S 3D 4C", "2C 3D 4H 5S 6D", "2C 3D 4H 5S 7D",
  "7C 7D 7H 2S KD", "2S 7C KD 7D 7H", "9C 9D 4H 4S KD", "4H 4S 9C 9D KD", "KD 4H 9C 4S 9D", "4C 4D 9H 9S KC", "JC JD 3H 3S AC",
  "3H 3S JC JD AC", "AC 3H JC 3S JD", "5C 5D AH 7S 2D", "2D 7S AH 5C 5D", "AH 5C 7S 5D 2D", "AC AD 2H 3S 4D", "2C 2D AH KS QD",
  "2C 7D 9H JS KD", "KD JS 9H 7D 2C", "9H 2C KD 7D JS", "AC 2D 3H 4S 6D", "AC KD QH JS 9D",
  "AS KS QS JS", "AS KS QS JS TS 9S", "AS AS QS JS TS", "AS KS QS JS 1S", "AS KS QS JS TX", "as ks qs js ts", "", "AS KS QS JS T",
  "AS  KS QS JS TS", "10S AS KS QS JS",
];
for (const hand of hands) {
  console.log(`[${hand}] ${describe(hand)}`);
}

console.log("== comparisons");
const pairs: Array<[string, string]> = [
  ["AD 2C 3H 4S 5D", "2C 2D AH KS QD"], ["AD 2C 3H 4S 5D", "2C 3D 4H 5S 6D"], ["AD 2C 3H 4S 5D", "KC KD KH AS QD"],
  ["5H 4H 3H 2H AH", "9D 9C 9H 9S 2C"], ["5H 4H 3H 2H AH", "6C 5C 4C 3C 2C"], ["3H AD 5D 2C 4S", "5C 4D 3S 2H AS"],
  ["4H 4S 9C 9D KD", "JC JD 3H 3S AC"], ["4H 4S 9C 9D KD", "3H 3S JC JD AC"], ["9C 9D 4H 4S KD", "9H 9S 4C 4D AD"],
  ["4H 4S 9C 9D KD", "9H 9S 5C 5D 2D"], ["KD 4H 9C 4S 9D", "4C 4D 9H 9S KC"], ["2C 2D 3H 3S 4D", "AC AD KH QS JD"],
  ["3C 3D 3H KS KD", "4C 4D 4H 2S 2D"], ["KS 3C KD 3D 3H", "2C 2D 4H 4S 4D"], ["KS KC KD 3D 3H", "KS KC KD 4D 4H"],
  ["2S 7C KD 7D 7H", "8C 8D 8H 2S 3D"], ["7C 7D 7H 2S KD", "7C 7D 7H 3S QD"], ["7C 7D 7H QS 2D", "7C 7D 7H QS 3D"],
  ["2C 9D 9C 9H 9S", "8D 8C 8H 8S AC"], ["9D 9C 9H 9S 2C", "9D 9C 9H 9S 3C"],
  ["2D 7S AH 5C 5D", "5H 5S KC QD JH"], ["AH 5C 7S 5D 2D", "5H 5S AC 7D 3H"], ["AH 5C 7S 5D 2D", "2H 7C AS 5S 5H"],
  ["2D 7D 9D JD KD", "AC KD QH JS TD"], ["2D 7D 9D JD KD", "2H 7H 9H JH AH"], ["KD 2D JD 7D 9D", "KH JH 9H 7H 3H"],
  ["2C 7D 9H JS KD", "9H 2C KD 7D JS"], ["2C 7D 9H JS KD", "2H 8D 9S JC KH"], ["AC KD QH JS 9D", "AC 2D 3H 4S 6D"],
  ["TC JD QH KS AD", "AD 2C 3H 4S 5D"], ["AS KS QS JS TS", "5H 4H 3H 2H AH"], ["QC KD AH 2S 3D", "2C 2D 4H 5S 6D"],
  ["3C 3D 3H KS KD", "2D 7D 9D JD KD"], ["2C 3D 4H 5S 6D", "7C 7D 7H 2S KD"],
];
for (const [a, b] of pairs) {
  const ra = evaluateText(a);
  const rb = evaluateText(b);
  if (ra.ok && rb.ok) {
    const c = compareHands(ra.value, rb.value);
    const back = compareHands(rb.value, ra.value);
    const sign = c < 0 ? "<" : c > 0 ? ">" : "=";
    const mirror = (c < 0 && back > 0) || (c > 0 && back < 0) || (c === 0 && back === 0) ? "" : " (not mirrored)";
    console.log(`[${a}] ${sign} [${b}]${mirror}`);
  }
}

console.log("== showdowns");
const tables: Player[][] = [
  [{ name: "ana", hand: "9C 9D 4H 4S KD" }, { name: "ben", hand: "AD 2C 3H 4S 5D" }, { name: "cho", hand: "KC KD 4C 4D 9S" }],
  [{ name: "zed", hand: "2C 7D 9H JS KD" }, { name: "amy", hand: "KH JC 9S 7H 2D" }, { name: "bob", hand: "2S 7C 9D JH KC" }, { name: "kim", hand: "2C 2D 3H 4S 5D" }],
  [{ name: "p1", hand: "AS KS QS JS TS" }, { name: "p2", hand: "AH KH QH JH TH" }, { name: "p3", hand: "AS KS QS JS" }, { name: "p4", hand: "5H 4H 3H 2H AH" }, { name: "p0", hand: "XX" }],
  [{ name: "d", hand: "4H 4S 9C 9D KD" }, { name: "c", hand: "3H 3S JC JD AC" }, { name: "b", hand: "9H 9S 4C 4D KH" }, { name: "a", hand: "JH JS 3C 3D AD" }, { name: "e", hand: "AC KD QH JS 9D" }],
  [{ name: "solo", hand: "2C 3D 4H 5S 7D" }],
  [],
  [{ name: "x", hand: "5C 5D AH 7S 2D" }, { name: "y", hand: "2H 7C AS 5S 5H" }, { name: "w", hand: "5C 5D AH 7S 3D" }, { name: "v", hand: "AH 5C 7S 5D 2D" }],
];
for (const players of tables) {
  const result = showdown(players);
  console.log(`${result.places.map((names) => names.join("=")).join(" > ") || "nobody"} | invalid: ${result.invalid.join(" ") || "none"}`);
}
console.log(["2C", "AS", "TD", "1C", "2X", "", "2CC", "c2"].map((t) => { const p = parseCard(t); return p.ok ? `${p.card.rank}${p.card.suit}` : "no"; }).join(" "));
