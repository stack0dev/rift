# Ranking of five-card hands in a card game.
#
# A card is written as a rank and a suit: ranks 2 3 4 5 6 7 8 9 T J Q K A
# (lowest to highest), suits C D H S. "TD" is the ten of diamonds.
#
# Rules
#
# 1. A hand is five different cards. Anything else is not a valid hand.
# 2. Categories, from the lowest to the highest:
#      high_card, pair, two_pair, three, straight, flush, full_house, four,
#      straight_flush
#    A straight is five ranks in a row. The ace may also count as the rank
#    below 2, so A 2 3 4 5 is a straight; it is the lowest straight, and its
#    highest card is the 5. The ace cannot be in the middle: Q K A 2 3 is not
#    a straight.
# 3. Two hands of the same category are compared by these ranks, one after the
#    other, until one is higher:
#      high_card, flush       the five ranks from the highest down
#      pair                   the pair, then the other three from the highest down
#      two_pair               the higher pair, the lower pair, the fifth card
#      three                  the three, then the other two from the highest down
#      straight, straight_flush   the highest card of the straight
#      full_house             the three, then the pair
#      four                   the four, then the fifth card
# 4. Suits never decide. Two hands equal by rule 3 are equal.
# 5. In a showdown the valid hands are placed from the best to the worst.
#    Equal hands share a place, and the players sharing a place are listed in
#    alphabetical order. Players whose hand is not valid are listed apart.

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal


@dataclass(frozen=True)
class Card:
    rank: int  # 2 to 14; 14 is the ace
    suit: str


Category = Literal[
    "high_card",
    "pair",
    "two_pair",
    "three",
    "straight",
    "flush",
    "full_house",
    "four",
    "straight_flush",
]


@dataclass(frozen=True)
class HandValue:
    category: Category
    # The ranks of rule 3, in the order they are compared.
    ranks: list[int]


RANK_LETTERS: str = "23456789TJQKA"
SUIT_LETTERS: str = "CDHS"
CATEGORY_ORDER: list[Category] = [
    "high_card",
    "pair",
    "two_pair",
    "three",
    "straight",
    "flush",
    "full_house",
    "four",
    "straight_flush",
]


def parse_card(text: str) -> Card | None:
    if len(text) != 2:
        return None
    rank_index = RANK_LETTERS.find(text[0])
    suit_index = SUIT_LETTERS.find(text[1])
    if rank_index < 0 or suit_index < 0:
        return None
    return Card(rank=rank_index + 2, suit=text[1])


# The ranks from the highest down.
def sorted_down(ranks: list[int]) -> list[int]:
    result = list(ranks)
    for i in range(1, len(result)):
        j = i
        while j > 0 and result[j - 1] < result[j]:
            swap = result[j - 1]
            result[j - 1] = result[j]
            result[j] = swap
            j -= 1
    return result


@dataclass(frozen=True)
class _Group:
    rank: int
    count: int


# The different ranks of the hand with how often each occurs: the rank that
# occurs most often first.
def groups_of(ranks: list[int]) -> list[_Group]:
    groups: list[_Group] = []
    for rank in ranks:
        found = False
        for i in range(len(groups)):
            if groups[i].rank == rank:
                groups[i] = _Group(rank=rank, count=groups[i].count + 1)
                found = True
        if not found:
            groups.append(_Group(rank=rank, count=1))
    for i in range(1, len(groups)):
        j = i
        while j > 0 and (
            groups[j - 1].count < groups[j].count
            or (groups[j - 1].count == groups[j].count and groups[j - 1].rank < groups[j].rank)
        ):
            swap = groups[j - 1]
            groups[j - 1] = groups[j]
            groups[j] = swap
            j -= 1
    return groups


# The highest card of the straight, or 0 when the ranks (highest first, all
# different) are not a straight.
def straight_top(down: list[int]) -> int:
    if down[0] == 14 and down[1] == 5 and down[2] == 4 and down[3] == 3 and down[4] == 2:
        return 5
    for i in range(1, len(down)):
        if down[i] != down[i - 1] - 1:
            return 0
    return down[0]


def evaluate(cards: list[Card]) -> HandValue | None:
    if len(cards) != 5:
        return None
    for i in range(len(cards)):
        for j in range(i + 1, len(cards)):
            if cards[i].rank == cards[j].rank and cards[i].suit == cards[j].suit:
                return None
    ranks = [card.rank for card in cards]
    down = sorted_down(ranks)
    groups = groups_of(ranks)
    group_ranks = [group.rank for group in groups]
    flush = all(card.suit == cards[0].suit for card in cards)
    top = straight_top(down) if len(groups) == 5 else 0

    if top > 0 and flush:
        return HandValue(category="straight_flush", ranks=[top])
    if groups[0].count == 4:
        return HandValue(category="four", ranks=group_ranks)
    if groups[0].count == 3 and groups[1].count == 2:
        return HandValue(category="full_house", ranks=group_ranks)
    if flush:
        return HandValue(category="flush", ranks=down)
    if top > 0:
        return HandValue(category="straight", ranks=[top])
    if groups[0].count == 3:
        return HandValue(category="three", ranks=group_ranks)
    if groups[0].count == 2 and groups[1].count == 2:
        return HandValue(category="two_pair", ranks=group_ranks)
    if groups[0].count == 2:
        return HandValue(category="pair", ranks=group_ranks)
    return HandValue(category="high_card", ranks=down)


# Reads a hand written as five cards separated by spaces.
def evaluate_text(text: str) -> HandValue | None:
    cards: list[Card] = []
    for word in text.split(" "):
        if len(word) == 0:
            continue
        parsed = parse_card(word)
        if parsed is None:
            return None
        cards.append(parsed)
    return evaluate(cards)


# Negative when a is the lower hand, positive when it is the higher, 0 when equal.
def compare_hands(a: HandValue, b: HandValue) -> int:
    category_a = CATEGORY_ORDER.index(a.category)
    category_b = CATEGORY_ORDER.index(b.category)
    if category_a != category_b:
        return category_a - category_b
    i = 0
    while i < len(a.ranks) and i < len(b.ranks):
        if a.ranks[i] != b.ranks[i]:
            return a.ranks[i] - b.ranks[i]
        i += 1
    return 0


@dataclass(frozen=True)
class Player:
    name: str
    hand: str


@dataclass(frozen=True)
class Showdown:
    # Each place holds the names of the players who share it, best place first.
    places: list[list[str]]
    invalid: list[str]


@dataclass(frozen=True)
class _Entry:
    name: str
    value: HandValue


def showdown(players: list[Player]) -> Showdown:
    invalid: list[str] = []
    valid: list[_Entry] = []
    for player in players:
        result = evaluate_text(player.hand)
        if result is not None:
            valid.append(_Entry(name=player.name, value=result))
        else:
            invalid.append(player.name)
    places: list[list[str]] = []
    while len(valid) > 0:
        best = valid[0]
        for entry in valid:
            if compare_hands(entry.value, best.value) > 0:
                best = entry
        best_value = best.value
        names = [entry.name for entry in valid if compare_hands(entry.value, best_value) == 0]
        for i in range(1, len(names)):
            j = i
            while j > 0 and names[j - 1] > names[j]:
                swap = names[j - 1]
                names[j - 1] = names[j]
                names[j] = swap
                j -= 1
        places.append(names)
        valid = [entry for entry in valid if compare_hands(entry.value, best_value) != 0]
    return Showdown(places=places, invalid=invalid)
