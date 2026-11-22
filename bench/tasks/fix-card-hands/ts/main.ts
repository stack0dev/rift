import { evaluateText, showdown } from "./hands.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
for (const hand of ["AS KS QS JS TS", "9C 9D 4H 4S KD", "AD 2C 3H 4S 5D", "2C 7D 9H JS KD"]) {
  const result = evaluateText(hand);
  console.log(`${hand}: ${result.ok ? `${result.value.category} ${result.value.ranks.join(",")}` : "not a hand"}`);
}
const result = showdown([
  { name: "ana", hand: "9C 9D 4H 4S KD" },
  { name: "ben", hand: "AD 2C 3H 4S 5D" },
  { name: "cho", hand: "KC KD 4C 4D 9S" },
]);
console.log(result.places.map((names) => names.join("=")).join(" > "));
