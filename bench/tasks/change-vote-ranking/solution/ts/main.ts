import { report, wouldWinWith } from "./election.ts";
import type { Ballot } from "./election.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const candidates = ["ada", "bo", "cy"];
const ballots: Ballot[] = [
  { id: "1", district: "north", ranking: ["ada", "bo"] },
  { id: "2", district: "north", ranking: ["bo", "cy", "ada"] },
  { id: "3", district: "north", ranking: ["ada"] },
  { id: "4", district: "south", ranking: ["cy", "bo"] },
  { id: "5", district: "south", ranking: ["bo", "cy"] },
  { id: "6", district: "south", ranking: ["nobody"] },
  { id: "7", district: "south", ranking: ["cy", "ada", "bo"] },
];
for (const line of report(candidates, ballots)) {
  console.log(line);
}
console.log(`cy with one more vote: ${wouldWinWith(candidates, ballots, [{ id: "8", district: "south", ranking: ["cy"] }], "cy")}`);
