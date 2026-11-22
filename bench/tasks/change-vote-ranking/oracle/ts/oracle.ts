import { describeOutcome, districtTallies, districts, districtsWonBy, isValid, margin, report, tally, wouldWinWith } from "./election.ts";
import type { Ballot, Tally } from "./election.ts";

let nextId = 0;
// "3 north: a b c" -> three ballots in district north ranking a, b, c
function ballots(lines: string[]): Ballot[] {
  const result: Ballot[] = [];
  for (const line of lines) {
    const colon = line.indexOf(":");
    const head = line.slice(0, colon).split(" ");
    const ranking = line.slice(colon + 1).split(" ").filter((w) => w.length > 0);
    for (let i = 0; i < Number(head[0]); i++) {
      nextId += 1;
      result.push({ id: `b${nextId}`, district: head[1], ranking });
    }
  }
  return result;
}

function show(result: Tally): string[] {
  const out = result.rounds.map((round, index) =>
    `  round ${index + 1}: ${round.counts.map((c) => `${c.candidate}=${c.votes}`).join(" ")} exhausted ${round.exhausted} eliminated [${round.eliminated.join(" ")}]`);
  out.push(`  spoiled ${result.spoiled}; ${describeOutcome(result)}; margin ${margin(result)}`);
  return out;
}

function scenario(name: string, candidates: string[], lines: string[]): Ballot[] {
  console.log(`== ${name}`);
  const all = ballots(lines);
  for (const line of show(tally(candidates, all))) {
    console.log(line);
  }
  return all;
}

const ABC = ["a", "b", "c"];
const ABCD = ["a", "b", "c", "d"];
scenario("majority at once", ABC, ["6 x: a b", "3 x: b a", "2 x: c b"]);
scenario("exactly half is not a majority", ABC, ["5 x: a", "3 x: b a", "2 x: c b"]);
scenario("second round decides", ABC, ["4 x: a", "3 x: b c", "2 x: c b"]);
scenario("the first-round leader loses", ABC, ["5 x: a", "4 x: b c", "3 x: c b"]);
scenario("exhausted ballots lower the bar", ABC, ["4 x: a", "3 x: b", "2 x: c"]);
scenario("all first choices equal", ABC, ["2 x: a b", "2 x: b c", "2 x: c a"]);
scenario("two lowest go together", ABCD, ["5 x: a", "4 x: b", "2 x: c b", "2 x: d b"]);
scenario("two lowest go together and decide it", ABCD, ["5 x: a c", "4 x: b", "2 x: c b", "2 x: d b a"]);
scenario("candidates without votes go first", ABCD, ["3 x: a", "3 x: b", "1 x: c a"]);
scenario("tie after eliminations", ABCD, ["3 x: a", "3 x: b", "1 x: c d", "1 x: d c"]);
scenario("tie of two after a transfer", ABC, ["3 x: a", "2 x: b", "1 x: c b"]);
scenario("three rounds", ABCD, ["6 x: a", "5 x: b", "4 x: c b", "2 x: d c b"]);
scenario("skips an eliminated second choice", ABCD, ["6 x: a", "5 x: b", "4 x: c d b", "1 x: d a"]);
scenario("everything exhausted but one", ABC, ["1 x: c", "2 x: b", "2 x: a"]);
scenario("one candidate", ["solo"], ["3 x: solo", "1 x: other"]);
scenario("one candidate, no valid ballot", ["solo"], ["2 x: other"]);
scenario("no ballots", ABC, []);
scenario("no candidates", [], ["2 x: a"]);
scenario("spoiled ballots", ABC, ["2 x: a a", "1 x: a z", "1 x:", "1 x: z", "1 x: b c b", "1 x: c", "1 x: a b c", "1 x: c b a a"]);
scenario("candidate order decides the listing", ["c", "a", "b"], ["2 x: a", "2 x: b", "2 x: c"]);
scenario("winner with nobody else left", ABC, ["2 x: a", "2 x: b", "3 x: c"]);
scenario("large", ["p", "q", "r", "s", "t"],
  ["120 x: p q", "95 x: q r p", "80 x: r q", "40 x: s r q", "30 x: t s r", "12 x: t", "9 x: s p", "3 x: bad"]);

console.log("== districts");
const C = ["ann", "bob", "cat"];
const all = ballots([
  "5 east: ann", "4 east: bob cat", "3 east: cat bob",
  "2 north: bob", "2 north: cat", "1 north: ann bob",
  "6 south: cat ann", "1 south: ann", "1 south: nobody",
  "3 west: ann bob", "3 west: bob ann",
  "1 isle: zed",
]);
console.log(districts(all).join(" "));
for (const entry of districtTallies(C, all)) {
  console.log(`district ${entry.district}`);
  for (const line of show(entry.result)) {
    console.log(line);
  }
}
for (const candidate of [...C, "zed"]) {
  console.log(`${candidate} wins: ${districtsWonBy(C, all, candidate).join(" ") || "-"}`);
}
console.log("whole election");
for (const line of show(tally(C, all))) {
  console.log(line);
}
for (const line of report(C, all)) {
  console.log(line);
}
for (const line of report(C, [])) {
  console.log(line);
}

console.log("== extra ballots");
const base = ballots(["4 x: a", "3 x: b c", "2 x: c b"]);
const extras: Array<[string, string[]]> = [
  ["a", []], ["b", []], ["a", ["1 x: a"]], ["a", ["2 x: a"]], ["c", ["2 x: c"]], ["b", ["2 x: c"]], ["a", ["1 x: c a"]],
  ["a", ["2 x: c a"]], ["b", ["5 x: nobody"]], ["a", ["1 x: b a"]], ["c", ["3 x: c a"]],
];
for (const [candidate, lines] of extras) {
  console.log(`${candidate} with [${lines.join("; ")}]: ${wouldWinWith(ABC, base, ballots(lines), candidate)}`);
}
console.log([["a"], ["a", "b", "c"], [], ["z"], ["a", "a"], ["c", "b", "a", "c"], ["b", ""]]
  .map((ranking) => isValid(ABC, { id: "t", district: "x", ranking })).join(" "));
