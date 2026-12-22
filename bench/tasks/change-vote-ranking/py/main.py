from __future__ import annotations

from election import Ballot, report, would_win_with


# Run: python3 main.py
def main() -> None:
    candidates = ["ada", "bo", "cy"]
    ballots: list[Ballot] = [
        Ballot(id="1", district="north", choice="ada"),
        Ballot(id="2", district="north", choice="bo"),
        Ballot(id="3", district="north", choice="ada"),
        Ballot(id="4", district="south", choice="cy"),
        Ballot(id="5", district="south", choice="bo"),
        Ballot(id="6", district="south", choice="nobody"),
        Ballot(id="7", district="south", choice="cy"),
    ]
    for line in report(candidates, ballots):
        print(line)
    extra = [Ballot(id="8", district="south", choice="cy")]
    wins = "true" if would_win_with(candidates, ballots, extra, "cy") else "false"
    print(f"cy with one more vote: {wins}")


if __name__ == "__main__":
    main()
