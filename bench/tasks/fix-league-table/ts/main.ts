import { renderTable, table } from "./league.ts";
import type { MatchResult } from "./league.ts";

// Run: node --experimental-strip-types --no-warnings main.ts
const teams = ["Ajax", "Brava", "Corinth", "Dynamo"];
const results: MatchResult[] = [
  { home: "Ajax", away: "Brava", homeGoals: 2, awayGoals: 0 },
  { home: "Brava", away: "Corinth", homeGoals: 1, awayGoals: 1 },
  { home: "Corinth", away: "Dynamo", homeGoals: 3, awayGoals: 2 },
  { home: "Dynamo", away: "Ajax", homeGoals: 1, awayGoals: 0 },
  { home: "Ajax", away: "Brava", homeGoals: 2, awayGoals: 1 },
];
for (const line of renderTable(table(teams, results))) {
  console.log(line);
}
