# League table for a football season.
#
# Rules
#
# 1. A result names the home team, the away team and the goals of each. A win
#    earns 3 points, a draw 1 point each, a defeat 0.
# 2. Two teams meet at most once at each ground. When a second result is
#    reported for the same home team and away team, it is a correction: it
#    replaces the earlier result, which no longer counts for anything.
# 3. A result between a team and itself, or one that names a team that is not
#    in the league, is ignored.
# 4. The table lists every team of the league, also teams that have not played.
# 5. Order of the table:
#      a. more points first;
#      b. then the better goal difference (goals scored minus goals conceded);
#      c. then more goals scored;
#      d. teams still level on a, b and c form a group. Inside the group, the
#         team with more points from the matches played among the teams of
#         that group comes first;
#      e. teams still level are in alphabetical order of name.
#    Rule d looks only at matches in which both teams belong to the group, and
#    it is applied once to the whole group, not again to a part of it.

from __future__ import annotations

from dataclasses import dataclass
from functools import cmp_to_key


@dataclass(frozen=True)
class MatchResult:
    home: str
    away: str
    home_goals: int
    away_goals: int


@dataclass(frozen=True)
class Row:
    team: str
    played: int
    won: int
    drawn: int
    lost: int
    goals_for: int
    goals_against: int
    points: int


def contains(items: list[str], item: str) -> bool:
    for entry in items:
        if entry == item:
            return True
    return False


# The results that count: rules 2 and 3.
def counted_results(teams: list[str], results: list[MatchResult]) -> list[MatchResult]:
    counted: list[MatchResult] = []
    for result in results:
        if result.home == result.away or not contains(teams, result.home) or not contains(teams, result.away):
            continue
        replaced = False
        for i in range(len(counted)):
            if counted[i].home == result.home and counted[i].away == result.away:
                counted[i] = result
                replaced = True
        if not replaced:
            counted.append(result)
    return counted


def empty_row(team: str) -> Row:
    return Row(
        team=team,
        played=0,
        won=0,
        drawn=0,
        lost=0,
        goals_for=0,
        goals_against=0,
        points=0,
    )


def add_match(row: Row, scored: int, conceded: int) -> Row:
    won = 1 if scored > conceded else 0
    drawn = 1 if scored == conceded else 0
    return Row(
        team=row.team,
        played=row.played + 1,
        won=row.won + won,
        drawn=row.drawn + drawn,
        lost=row.lost + (1 - won - drawn),
        goals_for=row.goals_for + scored,
        goals_against=row.goals_against + conceded,
        points=row.points + won * 3 + drawn,
    )


# One row per team, in the order of `teams`, from the given results.
def rows_for(teams: list[str], results: list[MatchResult]) -> list[Row]:
    rows: list[Row] = []
    for team in teams:
        row = empty_row(team)
        for result in results:
            if result.home == team:
                row = add_match(row, result.home_goals, result.away_goals)
            elif result.away == team:
                row = add_match(row, result.away_goals, result.home_goals)
        rows.append(row)
    return rows


def goal_difference(row: Row) -> int:
    return row.goals_for - row.goals_against


# Negative when a comes before b by rules 5a to 5c, 0 when they are level.
def compare_overall(a: Row, b: Row) -> int:
    if a.points != b.points:
        return b.points - a.points
    if goal_difference(a) != goal_difference(b):
        return goal_difference(b) - goal_difference(a)
    return b.goals_for - a.goals_for


def compare_names(a: str, b: str) -> int:
    if a < b:
        return -1
    if a > b:
        return 1
    return 0


# Orders one group of level teams by rules 5d and 5e.
def order_group(group: list[Row], results: list[MatchResult]) -> list[Row]:
    names = [row.team for row in group]
    among = [
        result
        for result in results
        if contains(names, result.home) and contains(names, result.away)
    ]
    mini = rows_for(names, among)

    def points_of(team: str) -> int:
        for row in mini:
            if row.team == team:
                return row.points
        return 0

    def compare_in_group(a: Row, b: Row) -> int:
        pa = points_of(a.team)
        pb = points_of(b.team)
        return pb - pa if pa != pb else compare_names(a.team, b.team)

    return sorted(group, key=cmp_to_key(compare_in_group))


def table(teams: list[str], results: list[MatchResult]) -> list[Row]:
    counted = counted_results(teams, results)

    def compare_rows(a: Row, b: Row) -> int:
        overall = compare_overall(a, b)
        return overall if overall != 0 else compare_names(a.team, b.team)

    rows = sorted(rows_for(teams, counted), key=cmp_to_key(compare_rows))
    ordered: list[Row] = []
    start = 0
    while start < len(rows):
        end = start + 1
        while end < len(rows) and compare_overall(rows[start], rows[end]) == 0:
            end += 1
        group = rows[start:end]
        for row in order_group(group, counted) if len(group) > 1 else group:
            ordered.append(row)
        start = end
    return ordered


def render_table(rows: list[Row]) -> list[str]:
    return [
        f"{index + 1}. {row.team} P{row.played} W{row.won} D{row.drawn} L{row.lost} "
        f"{row.goals_for}:{row.goals_against} {row.points}pts"
        for index, row in enumerate(rows)
    ]
