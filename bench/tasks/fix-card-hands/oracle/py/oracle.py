from __future__ import annotations

from hands import Player, compare_hands, evaluate_text, parse_card, showdown


def describe(hand: str) -> str:
    result = evaluate_text(hand)
    if result is None:
        return "not a hand"
    ranks_text = ",".join(str(r) for r in result.ranks)
    return f"{result.category} {ranks_text}"


def main() -> None:
    print("== hands")
    hands = [
        "AS KS QS JS TS", "5H 4H 3H 2H AH", "AH 5H 4H 3H 2H", "2H 3H AH 5H 4H", "6C 5C 4C 3C 2C", "9D 9C 9H 9S 2C", "2C 9D 9C 9H 9S",
        "3C 3D 3H KS KD", "KS 3C KD 3D 3H", "KS KC KD 3D 3H", "2D 7D 9D JD KD", "KD 2D JD 7D 9D", "AD 2C 3H 4S 5D", "5D 4S 3H 2C AD",
        "3H AD 5D 2C 4S", "TC JD QH KS AD", "AD KS QH JD TC", "QC KD AH 2S 3D", "KD AH 2S 3D 4C", "2C 3D 4H 5S 6D", "2C 3D 4H 5S 7D",
        "7C 7D 7H 2S KD", "2S 7C KD 7D 7H", "9C 9D 4H 4S KD", "4H 4S 9C 9D KD", "KD 4H 9C 4S 9D", "4C 4D 9H 9S KC", "JC JD 3H 3S AC",
        "3H 3S JC JD AC", "AC 3H JC 3S JD", "5C 5D AH 7S 2D", "2D 7S AH 5C 5D", "AH 5C 7S 5D 2D", "AC AD 2H 3S 4D", "2C 2D AH KS QD",
        "2C 7D 9H JS KD", "KD JS 9H 7D 2C", "9H 2C KD 7D JS", "AC 2D 3H 4S 6D", "AC KD QH JS 9D",
        "AS KS QS JS", "AS KS QS JS TS 9S", "AS AS QS JS TS", "AS KS QS JS 1S", "AS KS QS JS TX", "as ks qs js ts", "", "AS KS QS JS T",
        "AS  KS QS JS TS", "10S AS KS QS JS",
    ]
    for hand in hands:
        print(f"[{hand}] {describe(hand)}")

    print("== comparisons")
    pairs: list[tuple[str, str]] = [
        ("AD 2C 3H 4S 5D", "2C 2D AH KS QD"), ("AD 2C 3H 4S 5D", "2C 3D 4H 5S 6D"), ("AD 2C 3H 4S 5D", "KC KD KH AS QD"),
        ("5H 4H 3H 2H AH", "9D 9C 9H 9S 2C"), ("5H 4H 3H 2H AH", "6C 5C 4C 3C 2C"), ("3H AD 5D 2C 4S", "5C 4D 3S 2H AS"),
        ("4H 4S 9C 9D KD", "JC JD 3H 3S AC"), ("4H 4S 9C 9D KD", "3H 3S JC JD AC"), ("9C 9D 4H 4S KD", "9H 9S 4C 4D AD"),
        ("4H 4S 9C 9D KD", "9H 9S 5C 5D 2D"), ("KD 4H 9C 4S 9D", "4C 4D 9H 9S KC"), ("2C 2D 3H 3S 4D", "AC AD KH QS JD"),
        ("3C 3D 3H KS KD", "4C 4D 4H 2S 2D"), ("KS 3C KD 3D 3H", "2C 2D 4H 4S 4D"), ("KS KC KD 3D 3H", "KS KC KD 4D 4H"),
        ("2S 7C KD 7D 7H", "8C 8D 8H 2S 3D"), ("7C 7D 7H 2S KD", "7C 7D 7H 3S QD"), ("7C 7D 7H QS 2D", "7C 7D 7H QS 3D"),
        ("2C 9D 9C 9H 9S", "8D 8C 8H 8S AC"), ("9D 9C 9H 9S 2C", "9D 9C 9H 9S 3C"),
        ("2D 7S AH 5C 5D", "5H 5S KC QD JH"), ("AH 5C 7S 5D 2D", "5H 5S AC 7D 3H"), ("AH 5C 7S 5D 2D", "2H 7C AS 5S 5H"),
        ("2D 7D 9D JD KD", "AC KD QH JS TD"), ("2D 7D 9D JD KD", "2H 7H 9H JH AH"), ("KD 2D JD 7D 9D", "KH JH 9H 7H 3H"),
        ("2C 7D 9H JS KD", "9H 2C KD 7D JS"), ("2C 7D 9H JS KD", "2H 8D 9S JC KH"), ("AC KD QH JS 9D", "AC 2D 3H 4S 6D"),
        ("TC JD QH KS AD", "AD 2C 3H 4S 5D"), ("AS KS QS JS TS", "5H 4H 3H 2H AH"), ("QC KD AH 2S 3D", "2C 2D 4H 5S 6D"),
        ("3C 3D 3H KS KD", "2D 7D 9D JD KD"), ("2C 3D 4H 5S 6D", "7C 7D 7H 2S KD"),
    ]
    for a, b in pairs:
        ra = evaluate_text(a)
        rb = evaluate_text(b)
        if ra is not None and rb is not None:
            c = compare_hands(ra, rb)
            back = compare_hands(rb, ra)
            sign = "<" if c < 0 else ">" if c > 0 else "="
            mirrored = (c < 0 and back > 0) or (c > 0 and back < 0) or (c == 0 and back == 0)
            mirror = "" if mirrored else " (not mirrored)"
            print(f"[{a}] {sign} [{b}]{mirror}")

    print("== showdowns")
    tables: list[list[Player]] = [
        [Player(name="ana", hand="9C 9D 4H 4S KD"), Player(name="ben", hand="AD 2C 3H 4S 5D"), Player(name="cho", hand="KC KD 4C 4D 9S")],
        [Player(name="zed", hand="2C 7D 9H JS KD"), Player(name="amy", hand="KH JC 9S 7H 2D"), Player(name="bob", hand="2S 7C 9D JH KC"), Player(name="kim", hand="2C 2D 3H 4S 5D")],
        [Player(name="p1", hand="AS KS QS JS TS"), Player(name="p2", hand="AH KH QH JH TH"), Player(name="p3", hand="AS KS QS JS"), Player(name="p4", hand="5H 4H 3H 2H AH"), Player(name="p0", hand="XX")],
        [Player(name="d", hand="4H 4S 9C 9D KD"), Player(name="c", hand="3H 3S JC JD AC"), Player(name="b", hand="9H 9S 4C 4D KH"), Player(name="a", hand="JH JS 3C 3D AD"), Player(name="e", hand="AC KD QH JS 9D")],
        [Player(name="solo", hand="2C 3D 4H 5S 7D")],
        [],
        [Player(name="x", hand="5C 5D AH 7S 2D"), Player(name="y", hand="2H 7C AS 5S 5H"), Player(name="w", hand="5C 5D AH 7S 3D"), Player(name="v", hand="AH 5C 7S 5D 2D")],
    ]
    for players in tables:
        result = showdown(players)
        places_text = " > ".join("=".join(names) for names in result.places) or "nobody"
        invalid_text = " ".join(result.invalid) or "none"
        print(f"{places_text} | invalid: {invalid_text}")

    parsed_cards: list[str] = []
    for t in ["2C", "AS", "TD", "1C", "2X", "", "2CC", "c2"]:
        p = parse_card(t)
        parsed_cards.append(f"{p.rank}{p.suit}" if p is not None else "no")
    print(" ".join(parsed_cards))


if __name__ == "__main__":
    main()
