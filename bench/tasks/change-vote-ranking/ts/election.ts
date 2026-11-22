// Counting an election with several districts.
//
// Rules
//
// 1. A ballot names one candidate. A ballot whose choice is not one of the
//    candidates is spoiled: it is counted as spoiled and for nothing else.
// 2. Each valid ballot is one vote for its choice. The candidate with the most
//    votes wins. When several candidates share the most votes, the outcome is a
//    tie among them. When there is no valid ballot, the outcome is no_votes.
// 3. The margin is the winner's votes minus the votes of the candidate with
//    the next most. It is 0 for a tie and for no_votes.
// 4. Counts always list every candidate, in the order of the candidate list.
// 5. Each district is also counted on its own, by the same rules, from the
//    ballots of that district.

export interface Ballot {
  id: string;
  district: string;
  choice: string;
}

export interface CandidateCount {
  candidate: string;
  votes: number;
}

export type Outcome =
  | { kind: "winner"; candidate: string }
  | { kind: "tie"; candidates: string[] }
  | { kind: "no_votes" };

export interface Tally {
  counts: CandidateCount[];
  spoiled: number;
  outcome: Outcome;
}

function isCandidate(candidates: string[], name: string): boolean {
  for (const candidate of candidates) {
    if (candidate === name) {
      return true;
    }
  }
  return false;
}

export function isValid(candidates: string[], ballot: Ballot): boolean {
  return isCandidate(candidates, ballot.choice);
}

export function tally(candidates: string[], ballots: Ballot[]): Tally {
  let spoiled = 0;
  const counts: CandidateCount[] = candidates.map((candidate) => ({ candidate, votes: 0 }));
  for (const ballot of ballots) {
    if (!isValid(candidates, ballot)) {
      spoiled += 1;
      continue;
    }
    for (let i = 0; i < counts.length; i++) {
      if (counts[i].candidate === ballot.choice) {
        counts[i] = { candidate: counts[i].candidate, votes: counts[i].votes + 1 };
      }
    }
  }
  let most = 0;
  for (const count of counts) {
    if (count.votes > most) {
      most = count.votes;
    }
  }
  if (most === 0) {
    return { counts, spoiled, outcome: { kind: "no_votes" } };
  }
  const leaders = counts.filter((count) => count.votes === most).map((count) => count.candidate);
  if (leaders.length > 1) {
    return { counts, spoiled, outcome: { kind: "tie", candidates: leaders } };
  }
  return { counts, spoiled, outcome: { kind: "winner", candidate: leaders[0] } };
}

export function margin(result: Tally): number {
  if (result.outcome.kind !== "winner") {
    return 0;
  }
  let most = 0;
  let next = 0;
  for (const count of result.counts) {
    if (count.votes > most) {
      next = most;
      most = count.votes;
    } else if (count.votes > next) {
      next = count.votes;
    }
  }
  return most - next;
}

// The districts that have at least one ballot, in alphabetical order.
export function districts(ballots: Ballot[]): string[] {
  const names: string[] = [];
  for (const ballot of ballots) {
    let position = 0;
    while (position < names.length && names[position] < ballot.district) {
      position += 1;
    }
    if (position === names.length || names[position] !== ballot.district) {
      names.splice(position, 0, ballot.district);
    }
  }
  return names;
}

export function districtTallies(candidates: string[], ballots: Ballot[]): Array<{ district: string; result: Tally }> {
  return districts(ballots).map((district) => ({
    district,
    result: tally(candidates, ballots.filter((ballot) => ballot.district === district)),
  }));
}

// The districts in which the candidate is the winner (not a tie).
export function districtsWonBy(candidates: string[], ballots: Ballot[], candidate: string): string[] {
  return districtTallies(candidates, ballots)
    .filter((entry) => entry.result.outcome.kind === "winner" && entry.result.outcome.candidate === candidate)
    .map((entry) => entry.district);
}

// Whether the candidate would be the winner of the whole election if the extra
// ballots were added.
export function wouldWinWith(candidates: string[], ballots: Ballot[], extra: Ballot[], candidate: string): boolean {
  const result = tally(candidates, [...ballots, ...extra]);
  return result.outcome.kind === "winner" && result.outcome.candidate === candidate;
}

export function describeOutcome(result: Tally): string {
  switch (result.outcome.kind) {
    case "winner":
      return `winner ${result.outcome.candidate} by ${margin(result)}`;
    case "tie":
      return `tie ${result.outcome.candidates.join(" ")}`;
    case "no_votes":
      return "no votes";
  }
}

export function report(candidates: string[], ballots: Ballot[]): string[] {
  const out: string[] = [];
  const whole = tally(candidates, ballots);
  out.push(`count: ${whole.counts.map((count) => `${count.candidate}=${count.votes}`).join(" ")}`);
  out.push(`spoiled: ${whole.spoiled}`);
  out.push(`outcome: ${describeOutcome(whole)}`);
  for (const entry of districtTallies(candidates, ballots)) {
    out.push(`district ${entry.district}: ${describeOutcome(entry.result)}`);
  }
  return out;
}
