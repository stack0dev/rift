The election moves from one choice per ballot to ranked ballots counted in rounds. Change `election.ts` as follows.

Types:

- `Ballot` is `{ id: string; district: string; ranking: string[] }`. The ranking lists candidates from the most preferred down. The field `choice` goes away.
- New `Round`: `{ counts: CandidateCount[]; exhausted: number; eliminated: string[] }`. `counts` has one entry for each candidate still in the count in that round, in the order of the candidate list. `eliminated` names the candidates taken out after that round, in the order of the candidate list; it is empty for the last round.
- `Tally` is `{ rounds: Round[]; spoiled: number; outcome: Outcome }`. The field `counts` goes away. `rounds` always has at least one round. `CandidateCount` and `Outcome` keep their shape.

Counting rules:

1. A ballot is spoiled when its ranking is empty, names somebody who is not a candidate, or names a candidate twice. A spoiled ballot counts as spoiled and for nothing else.
2. In round 1 every candidate is in the count. In every round, each valid ballot is one vote for the highest candidate of its ranking who is still in the count; a ballot with no such candidate is exhausted in that round and is no vote.
3. After the votes of a round are counted, the first of these that applies ends or continues the count: no ballot gave a vote: outcome `no_votes`. One candidate has more than half of the votes of the round: that candidate is the winner. All candidates in the count have the same number of votes: a tie among them, in the order of the candidate list. Otherwise every candidate who has the fewest votes of the round is eliminated (all of them, when several share the fewest), and the next round is counted without them.
4. The margin is, in the last round, the winner's votes minus the next most votes in that round (the winner's votes when nobody else is left). It is 0 for a tie and for no_votes.
5. Each district is counted on its own by these rules from its own ballots. The result for the whole election comes from counting all ballots together, never from the district results.

Functions: `isValid(candidates: string[], ballot: Ballot): boolean`, `tally(candidates: string[], ballots: Ballot[]): Tally`, `margin(result: Tally): number`, `districts`, `districtTallies`, `districtsWonBy`, `wouldWinWith` and `describeOutcome` keep their parameters and result types and follow the new rules. `report` keeps its parameters; in place of its `count:` line it prints one line per round, `round <n>: <candidate>=<votes> ... exhausted <e>`, followed by ` eliminated <names separated by spaces>` when the round eliminated somebody. Its other lines stay as they are. Update `main.ts` to ranked ballots so that it still runs.

In Rift: the file is `election.rift`, names are in lower_snake_case (`isValid` is `is_valid`), and `main.rift` runs with `rift run . --entry main.main`. `Ballot` is a record with `id: Text`, `district: Text` and `ranking: List<Text>`. `Round` is a record with `counts: List<CandidateCount>`, `exhausted: I64` and `eliminated: List<Text>`. `Tally` is a record with `rounds: List<Round>`, `spoiled: I64` and `outcome: Outcome`.
