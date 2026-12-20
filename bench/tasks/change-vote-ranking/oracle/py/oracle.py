from __future__ import annotations

from election import (
    Ballot,
    Tally,
    describe_outcome,
    district_tallies,
    districts,
    districts_won_by,
    is_valid,
    margin,
    report,
    tally,
    would_win_with,
)

next_id = 0


# "3 north: a b c" -> three ballots in district north ranking a, b, c
def ballots(lines: list[str]) -> list[Ballot]:
    global next_id
    result: list[Ballot] = []
    for line in lines:
        colon = line.index(":")
        head = line[:colon].split(" ")
        ranking = [w for w in line[colon + 1 :].split(" ") if len(w) > 0]
        for _ in range(int(head[0])):
            next_id += 1
            result.append(Ballot(id=f"b{next_id}", district=head[1], ranking=ranking))
    return result


def show(result: Tally) -> list[str]:
    out: list[str] = []
    for index, round_data in enumerate(result.rounds):
        counts_text = " ".join(f"{c.candidate}={c.votes}" for c in round_data.counts)
        eliminated_text = " ".join(round_data.eliminated)
        out.append(
            f"  round {index + 1}: {counts_text} exhausted {round_data.exhausted} eliminated [{eliminated_text}]"
        )
    out.append(
        f"  spoiled {result.spoiled}; {describe_outcome(result)}; margin {margin(result)}"
    )
    return out


def scenario(name: str, candidates: list[str], lines: list[str]) -> list[Ballot]:
    print(f"== {name}")
    all_ballots = ballots(lines)
    for line in show(tally(candidates, all_ballots)):
        print(line)
    return all_ballots


def bool_text(value: bool) -> str:
    return "true" if value else "false"


def main() -> None:
    abc = ["a", "b", "c"]
    abcd = ["a", "b", "c", "d"]
    scenario("majority at once", abc, ["6 x: a b", "3 x: b a", "2 x: c b"])
    scenario("exactly half is not a majority", abc, ["5 x: a", "3 x: b a", "2 x: c b"])
    scenario("second round decides", abc, ["4 x: a", "3 x: b c", "2 x: c b"])
    scenario("the first-round leader loses", abc, ["5 x: a", "4 x: b c", "3 x: c b"])
    scenario("exhausted ballots lower the bar", abc, ["4 x: a", "3 x: b", "2 x: c"])
    scenario("all first choices equal", abc, ["2 x: a b", "2 x: b c", "2 x: c a"])
    scenario("two lowest go together", abcd, ["5 x: a", "4 x: b", "2 x: c b", "2 x: d b"])
    scenario(
        "two lowest go together and decide it",
        abcd,
        ["5 x: a c", "4 x: b", "2 x: c b", "2 x: d b a"],
    )
    scenario("candidates without votes go first", abcd, ["3 x: a", "3 x: b", "1 x: c a"])
    scenario(
        "tie after eliminations",
        abcd,
        ["3 x: a", "3 x: b", "1 x: c d", "1 x: d c"],
    )
    scenario("tie of two after a transfer", abc, ["3 x: a", "2 x: b", "1 x: c b"])
    scenario("three rounds", abcd, ["6 x: a", "5 x: b", "4 x: c b", "2 x: d c b"])
    scenario(
        "skips an eliminated second choice",
        abcd,
        ["6 x: a", "5 x: b", "4 x: c d b", "1 x: d a"],
    )
    scenario("everything exhausted but one", abc, ["1 x: c", "2 x: b", "2 x: a"])
    scenario("one candidate", ["solo"], ["3 x: solo", "1 x: other"])
    scenario("one candidate, no valid ballot", ["solo"], ["2 x: other"])
    scenario("no ballots", abc, [])
    scenario("no candidates", [], ["2 x: a"])
    scenario(
        "spoiled ballots",
        abc,
        [
            "2 x: a a",
            "1 x: a z",
            "1 x:",
            "1 x: z",
            "1 x: b c b",
            "1 x: c",
            "1 x: a b c",
            "1 x: c b a a",
        ],
    )
    scenario(
        "candidate order decides the listing",
        ["c", "a", "b"],
        ["2 x: a", "2 x: b", "2 x: c"],
    )
    scenario("winner with nobody else left", abc, ["2 x: a", "2 x: b", "3 x: c"])
    scenario(
        "large",
        ["p", "q", "r", "s", "t"],
        [
            "120 x: p q",
            "95 x: q r p",
            "80 x: r q",
            "40 x: s r q",
            "30 x: t s r",
            "12 x: t",
            "9 x: s p",
            "3 x: bad",
        ],
    )

    print("== districts")
    c = ["ann", "bob", "cat"]
    all_ballots = ballots(
        [
            "5 east: ann",
            "4 east: bob cat",
            "3 east: cat bob",
            "2 north: bob",
            "2 north: cat",
            "1 north: ann bob",
            "6 south: cat ann",
            "1 south: ann",
            "1 south: nobody",
            "3 west: ann bob",
            "3 west: bob ann",
            "1 isle: zed",
        ]
    )
    print(" ".join(districts(all_ballots)))
    for entry in district_tallies(c, all_ballots):
        print(f"district {entry.district}")
        for line in show(entry.result):
            print(line)
    for candidate in [*c, "zed"]:
        won = " ".join(districts_won_by(c, all_ballots, candidate))
        print(f"{candidate} wins: {won or '-'}")
    print("whole election")
    for line in show(tally(c, all_ballots)):
        print(line)
    for line in report(c, all_ballots):
        print(line)
    for line in report(c, []):
        print(line)

    print("== extra ballots")
    base = ballots(["4 x: a", "3 x: b c", "2 x: c b"])
    extras: list[tuple[str, list[str]]] = [
        ("a", []),
        ("b", []),
        ("a", ["1 x: a"]),
        ("a", ["2 x: a"]),
        ("c", ["2 x: c"]),
        ("b", ["2 x: c"]),
        ("a", ["1 x: c a"]),
        ("a", ["2 x: c a"]),
        ("b", ["5 x: nobody"]),
        ("a", ["1 x: b a"]),
        ("c", ["3 x: c a"]),
    ]
    for candidate, lines in extras:
        wins = bool_text(would_win_with(abc, base, ballots(lines), candidate))
        print(f"{candidate} with [{'; '.join(lines)}]: {wins}")
    rankings: list[list[str]] = [
        ["a"],
        ["a", "b", "c"],
        [],
        ["z"],
        ["a", "a"],
        ["c", "b", "a", "c"],
        ["b", ""],
    ]
    print(
        " ".join(
            bool_text(is_valid(abc, Ballot(id="t", district="x", ranking=ranking)))
            for ranking in rankings
        )
    )


if __name__ == "__main__":
    main()
