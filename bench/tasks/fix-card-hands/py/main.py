from __future__ import annotations

from hands import Player, evaluate_text, showdown


# Run: python3 main.py
def main() -> None:
    for hand in ["AS KS QS JS TS", "9C 9D 4H 4S KD", "AD 2C 3H 4S 5D", "2C 7D 9H JS KD"]:
        result = evaluate_text(hand)
        if result is not None:
            ranks_text = ",".join(str(r) for r in result.ranks)
            print(f"{hand}: {result.category} {ranks_text}")
        else:
            print(f"{hand}: not a hand")
    result_sd = showdown(
        [
            Player(name="ana", hand="9C 9D 4H 4S KD"),
            Player(name="ben", hand="AD 2C 3H 4S 5D"),
            Player(name="cho", hand="KC KD 4C 4D 9S"),
        ]
    )
    print(" > ".join("=".join(names) for names in result_sd.places))


if __name__ == "__main__":
    main()
