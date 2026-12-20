# Counting an election with several districts.
#
# Rules
#
# 1. A ballot is spoiled when its ranking is empty, names somebody who is not a
#    candidate, or names a candidate twice. A spoiled ballot counts as spoiled
#    and for nothing else.
# 2. In round 1 every candidate is in the count. In every round, each valid
#    ballot is one vote for the highest candidate of its ranking who is still
#    in the count; a ballot with no such candidate is exhausted in that round
#    and is no vote.
# 3. After the votes of a round are counted, the first of these that applies
#    ends or continues the count: no ballot gave a vote (no_votes); one
#    candidate has more than half of the votes of the round (winner); all
#    candidates in the count have the same number of votes (tie); otherwise
#    every candidate with the fewest votes is eliminated and the next round is
#    counted without them.
# 4. The margin is, in the last round, the winner's votes minus the next most
#    votes in that round. It is 0 for a tie and for no_votes.
# 5. Each district is counted on its own by these rules from its own ballots.

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal


@dataclass(frozen=True)
class Ballot:
    id: str
    district: str
    ranking: list[str]


@dataclass(frozen=True)
class CandidateCount:
    candidate: str
    votes: int


@dataclass(frozen=True)
class Winner:
    candidate: str
    kind: Literal["winner"] = "winner"


@dataclass(frozen=True)
class Tie:
    candidates: list[str]
    kind: Literal["tie"] = "tie"


@dataclass(frozen=True)
class NoVotes:
    kind: Literal["no_votes"] = "no_votes"


Outcome = Winner | Tie | NoVotes


@dataclass(frozen=True)
class Round:
    counts: list[CandidateCount]
    exhausted: int
    eliminated: list[str]


@dataclass(frozen=True)
class Tally:
    rounds: list[Round]
    spoiled: int
    outcome: Outcome


@dataclass(frozen=True)
class DistrictTally:
    district: str
    result: Tally


def is_candidate(candidates: list[str], name: str) -> bool:
    for candidate in candidates:
        if candidate == name:
            return True
    return False


def is_valid(candidates: list[str], ballot: Ballot) -> bool:
    if len(ballot.ranking) == 0:
        return False
    for i in range(len(ballot.ranking)):
        if not is_candidate(candidates, ballot.ranking[i]):
            return False
        for j in range(i):
            if ballot.ranking[j] == ballot.ranking[i]:
                return False
    return True


def tally(candidates: list[str], ballots: list[Ballot]) -> Tally:
    valid = [ballot for ballot in ballots if is_valid(candidates, ballot)]
    spoiled = len(ballots) - len(valid)
    rounds: list[Round] = []
    remaining = candidates
    while True:
        in_count = remaining
        exhausted = 0
        counts: list[CandidateCount] = [
            CandidateCount(candidate=candidate, votes=0) for candidate in in_count
        ]
        for ballot in valid:
            counted = False
            for name in ballot.ranking:
                if counted or not is_candidate(in_count, name):
                    continue
                for i in range(len(counts)):
                    if counts[i].candidate == name:
                        counts[i] = CandidateCount(
                            candidate=name, votes=counts[i].votes + 1
                        )
                counted = True
            if not counted:
                exhausted += 1
        votes = 0
        most = 0
        fewest = -1
        for count in counts:
            votes += count.votes
            if count.votes > most:
                most = count.votes
            if fewest < 0 or count.votes < fewest:
                fewest = count.votes
        if votes == 0:
            rounds.append(Round(counts=counts, exhausted=exhausted, eliminated=[]))
            return Tally(rounds=rounds, spoiled=spoiled, outcome=NoVotes())
        if most * 2 > votes:
            rounds.append(Round(counts=counts, exhausted=exhausted, eliminated=[]))
            winner = [count.candidate for count in counts if count.votes == most][0]
            return Tally(
                rounds=rounds, spoiled=spoiled, outcome=Winner(candidate=winner)
            )
        if most == fewest:
            rounds.append(Round(counts=counts, exhausted=exhausted, eliminated=[]))
            return Tally(
                rounds=rounds,
                spoiled=spoiled,
                outcome=Tie(candidates=[count.candidate for count in counts]),
            )
        lowest = fewest
        eliminated = [count.candidate for count in counts if count.votes == lowest]
        rounds.append(Round(counts=counts, exhausted=exhausted, eliminated=eliminated))
        remaining = [
            candidate for candidate in in_count if not is_candidate(eliminated, candidate)
        ]


def margin(result: Tally) -> int:
    if result.outcome.kind != "winner":
        return 0
    most = 0
    next_most = 0
    for count in result.rounds[-1].counts:
        if count.votes > most:
            next_most = most
            most = count.votes
        elif count.votes > next_most:
            next_most = count.votes
    return most - next_most


# The districts that have at least one ballot, in alphabetical order.
def districts(ballots: list[Ballot]) -> list[str]:
    names: list[str] = []
    for ballot in ballots:
        position = 0
        while position < len(names) and names[position] < ballot.district:
            position += 1
        if position == len(names) or names[position] != ballot.district:
            names.insert(position, ballot.district)
    return names


def district_tallies(candidates: list[str], ballots: list[Ballot]) -> list[DistrictTally]:
    return [
        DistrictTally(
            district=district,
            result=tally(
                candidates, [ballot for ballot in ballots if ballot.district == district]
            ),
        )
        for district in districts(ballots)
    ]


# The districts in which the candidate is the winner (not a tie).
def districts_won_by(
    candidates: list[str], ballots: list[Ballot], candidate: str
) -> list[str]:
    return [
        entry.district
        for entry in district_tallies(candidates, ballots)
        if entry.result.outcome.kind == "winner"
        and entry.result.outcome.candidate == candidate
    ]


# Whether the candidate would be the winner of the whole election if the extra
# ballots were added.
def would_win_with(
    candidates: list[str],
    ballots: list[Ballot],
    extra: list[Ballot],
    candidate: str,
) -> bool:
    result = tally(candidates, [*ballots, *extra])
    return result.outcome.kind == "winner" and result.outcome.candidate == candidate


def describe_outcome(result: Tally) -> str:
    if result.outcome.kind == "winner":
        return f"winner {result.outcome.candidate} by {margin(result)}"
    if result.outcome.kind == "tie":
        return f"tie {' '.join(result.outcome.candidates)}"
    return "no votes"


def report(candidates: list[str], ballots: list[Ballot]) -> list[str]:
    out: list[str] = []
    whole = tally(candidates, ballots)
    for index, round_data in enumerate(whole.rounds):
        eliminated = (
            f" eliminated {' '.join(round_data.eliminated)}"
            if len(round_data.eliminated) > 0
            else ""
        )
        counts_text = " ".join(
            f"{count.candidate}={count.votes}" for count in round_data.counts
        )
        out.append(
            f"round {index + 1}: {counts_text} exhausted {round_data.exhausted}{eliminated}"
        )
    out.append(f"spoiled: {whole.spoiled}")
    out.append(f"outcome: {describe_outcome(whole)}")
    for entry in district_tallies(candidates, ballots):
        out.append(f"district {entry.district}: {describe_outcome(entry.result)}")
    return out
