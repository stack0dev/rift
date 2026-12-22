from __future__ import annotations

from league import MatchResult, counted_results, render_table, rows_for, table


# "A 2 B 1" -> a result
def r(text: str) -> MatchResult:
    w = text.split(" ")
    return MatchResult(home=w[0], home_goals=int(w[1]), away=w[2], away_goals=int(w[3]))


def show(name: str, teams: list[str], results: list[MatchResult]) -> None:
    print(f"== {name}")
    for line in render_table(table(teams, results)):
        print(line)


def main() -> None:
    show("no matches", ["Delta", "Alpha", "Charlie", "Bravo"], [])
    show("no teams", [], [r("A 1 B 0")])
    show("points first", ["A", "B", "C"], [r("A 1 B 0"), r("B 5 C 0"), r("C 1 A 0"), r("A 1 C 1")])
    show(
        "goal difference before goals scored",
        ["Harbour", "Riverside", "Third"],
        [r("Harbour 6 Third 5"), r("Riverside 3 Third 0"), r("Third 0 Harbour 1"), r("Third 0 Riverside 2")],
    )
    show(
        "goals scored when the difference is equal",
        ["A", "B", "C", "D"],
        [r("A 1 C 0"), r("B 3 D 2"), r("C 0 D 0")],
    )
    show(
        "correction replaces",
        ["Ajax", "Brava", "Corinth", "Dynamo"],
        [r("Ajax 2 Brava 0"), r("Brava 1 Corinth 1"), r("Corinth 3 Dynamo 2"), r("Dynamo 1 Ajax 0"), r("Ajax 2 Brava 1")],
    )
    show(
        "correction changes the winner, return match stays",
        ["A", "B"],
        [r("A 3 B 0"), r("B 1 A 1"), r("A 0 B 2"), r("A 0 B 0"), r("B 1 A 1")],
    )
    show(
        "three corrections of one match",
        ["A", "B", "C"],
        [r("A 1 B 0"), r("C 2 A 2"), r("A 0 B 1"), r("A 4 B 4"), r("B 0 C 0")],
    )
    show(
        "ignored results",
        ["A", "B"],
        [r("A 3 A 0"), r("A 1 X 0"), r("Y 9 B 0"), r("X 1 Y 1"), r("B 2 A 1")],
    )
    # Zeta beat Mira and Alba, Mira beat Alba; all three are level overall.
    show(
        "three level, one beat both",
        ["Alba", "Mira", "Zeta", "P", "Q"],
        [
            r("Zeta 1 Mira 0"), r("Zeta 1 Alba 0"), r("Mira 1 Alba 0"),
            r("P 1 Zeta 0"), r("Q 1 Zeta 0"), r("Mira 1 P 0"), r("Q 1 Mira 0"), r("Alba 1 P 0"), r("Alba 1 Q 0"),
        ],
    )
    # Nova beat Mars. Counting matches against the others too, they are level again.
    show(
        "two level, head to head",
        ["Mars", "Nova", "O1", "O2"],
        [r("Nova 1 Mars 0"), r("Mars 1 O1 0"), r("O2 1 Nova 0")],
    )
    # A cycle among three level teams: all get 3 points in the mini table, so names decide.
    show(
        "three level, a cycle",
        ["Tigers", "Lions", "Bears", "Owls"],
        [
            r("Tigers 1 Lions 0"), r("Lions 1 Bears 0"), r("Bears 1 Tigers 0"),
            r("Owls 0 Tigers 0"), r("Owls 0 Lions 0"), r("Owls 0 Bears 0"),
        ],
    )
    # Four level. Among them only two matches were played: Wren beat Ash, Yew beat Elm.
    show(
        "four level",
        ["Ash", "Elm", "Wren", "Yew", "Top"],
        [
            r("Wren 1 Ash 0"), r("Yew 1 Elm 0"), r("Ash 1 Top 0"),
            r("Elm 1 Top 0"), r("Top 1 Wren 0"), r("Top 1 Yew 0"),
        ],
    )
    show(
        "draw in head to head falls to names",
        ["Zed", "Abe", "Mid"],
        [r("Zed 2 Abe 2"), r("Zed 1 Mid 0"), r("Abe 1 Mid 0")],
    )
    show(
        "correction inside a head to head",
        ["K", "L", "M"],
        [r("K 1 L 0"), r("K 0 M 1"), r("L 1 M 0"), r("M 0 K 1"), r("L 0 K 1"), r("M 1 L 0"), r("K 0 L 1")],
    )

    print("== parts")
    counted = counted_results(
        ["A", "B", "C"],
        [r("A 1 B 0"), r("B 2 A 2"), r("A 3 B 3"), r("C 0 C 0"), r("A 0 D 0"), r("C 1 A 0"), r("A 0 B 0")],
    )
    print(" | ".join(sorted(f"{m.home} {m.home_goals} {m.away} {m.away_goals}" for m in counted)))
    print(" ".join(f"{row.team}:{row.points}:{row.goals_for}" for row in rows_for(["B", "A"], [r("A 1 B 0"), r("B 2 A 2")])))


if __name__ == "__main__":
    main()
