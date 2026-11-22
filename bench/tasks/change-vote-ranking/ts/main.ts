import { report, wouldWinWith } from "./election.ts";
import type { Ballot } from "./election.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const candidates = ["ada", "bo", "cy"];
const ballots: Ballot[] = [
  { id: "1", district: "north", choice: "ada" },
  { id: "2", district: "north", choice: "bo" },
  { id: "3", district: "north", choice: "ada" },
  { id: "4", district: "south", choice: "cy" },
  { id: "5", district: "south", choice: "bo" },
  { id: "6", district: "south", choice: "nobody" },
  { id: "7", district: "south", choice: "cy" },
];
for (const line of report(candidates, ballots)) {
  console.log(line);
}
console.log(`cy with one more vote: ${wouldWinWith(candidates, ballots, [{ id: "8", district: "south", choice: "cy" }], "cy")}`);
