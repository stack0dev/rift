from __future__ import annotations

from league import MatchResult, render_table, table


# Run: python3 main.py
def main() -> None:
    teams = ["Ajax", "Brava", "Corinth", "Dynamo"]
    results: list[MatchResult] = [
        MatchResult(home="Ajax", away="Brava", home_goals=2, away_goals=0),
        MatchResult(home="Brava", away="Corinth", home_goals=1, away_goals=1),
        MatchResult(home="Corinth", away="Dynamo", home_goals=3, away_goals=2),
        MatchResult(home="Dynamo", away="Ajax", home_goals=1, away_goals=0),
        MatchResult(home="Ajax", away="Brava", home_goals=2, away_goals=1),
    ]
    for line in render_table(table(teams, results)):
        print(line)


if __name__ == "__main__":
    main()
