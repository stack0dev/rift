# Counting an election with several districts.
#
# Rules
#
# 1. A ballot names one candidate. A ballot whose choice is not one of the
#    candidates is spoiled: it is counted as spoiled and for nothing else.
# 2. Each valid ballot is one vote for its choice. The candidate with the most
#    votes wins. When several candidates share the most votes, the outcome is a
#    tie among them. When there is no valid ballot, the outcome is no_votes.
# 3. The margin is the winner's votes minus the votes of the candidate with
#    the next most. It is 0 for a tie and for no_votes.
# 4. Counts always list every candidate, in the order of the candidate list.
# 5. Each district is also counted on its own, by the same rules, from the
#    ballots of that district.

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal


@dataclass(frozen=True)
class Ballot:
    id: str
    district: str
    choice: str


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
class Tally:
    counts: list[CandidateCount]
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
    return is_candidate(candidates, ballot.choice)


def tally(candidates: list[str], ballots: list[Ballot]) -> Tally:
    spoiled = 0
    counts: list[CandidateCount] = [
        CandidateCount(candidate=candidate, votes=0) for candidate in candidates
    ]
    for ballot in ballots:
        if not is_valid(candidates, ballot):
            spoiled += 1
            continue
        for i in range(len(counts)):
            if counts[i].candidate == ballot.choice:
                counts[i] = CandidateCount(
                    candidate=counts[i].candidate, votes=counts[i].votes + 1
                )
    most = 0
    for count in counts:
        if count.votes > most:
            most = count.votes
    if most == 0:
        return Tally(counts=counts, spoiled=spoiled, outcome=NoVotes())
    leaders = [count.candidate for count in counts if count.votes == most]
    if len(leaders) > 1:
        return Tally(counts=counts, spoiled=spoiled, outcome=Tie(candidates=leaders))
    return Tally(counts=counts, spoiled=spoiled, outcome=Winner(candidate=leaders[0]))


def margin(result: Tally) -> int:
    if result.outcome.kind != "winner":
        return 0
    most = 0
    next_most = 0
    for count in result.counts:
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
    counts_text = " ".join(f"{count.candidate}={count.votes}" for count in whole.counts)
    out.append(f"count: {counts_text}")
    out.append(f"spoiled: {whole.spoiled}")
    out.append(f"outcome: {describe_outcome(whole)}")
    for entry in district_tallies(candidates, ballots):
        out.append(f"district {entry.district}: {describe_outcome(entry.result)}")
    return out
