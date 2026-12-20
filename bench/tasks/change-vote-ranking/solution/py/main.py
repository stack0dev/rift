from __future__ import annotations

from election import Ballot, report, would_win_with


# Run: python3 main.py
def main() -> None:
    candidates = ["ada", "bo", "cy"]
    ballots: list[Ballot] = [
        Ballot(id="1", district="north", ranking=["ada", "bo"]),
        Ballot(id="2", district="north", ranking=["bo", "cy", "ada"]),
        Ballot(id="3", district="north", ranking=["ada"]),
        Ballot(id="4", district="south", ranking=["cy", "bo"]),
        Ballot(id="5", district="south", ranking=["bo", "cy"]),
        Ballot(id="6", district="south", ranking=["nobody"]),
        Ballot(id="7", district="south", ranking=["cy", "ada", "bo"]),
    ]
    for line in report(candidates, ballots):
        print(line)
    extra = [Ballot(id="8", district="south", ranking=["cy"])]
    wins = "true" if would_win_with(candidates, ballots, extra, "cy") else "false"
    print(f"cy with one more vote: {wins}")


if __name__ == "__main__":
    main()
