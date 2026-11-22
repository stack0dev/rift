// Ranking of five-card hands in a card game.
//
// A card is written as a rank and a suit: ranks 2 3 4 5 6 7 8 9 T J Q K A
// (lowest to highest), suits C D H S. "TD" is the ten of diamonds.
//
// Rules
//
// 1. A hand is five different cards. Anything else is not a valid hand.
// 2. Categories, from the lowest to the highest:
//      high_card, pair, two_pair, three, straight, flush, full_house, four,
//      straight_flush
//    A straight is five ranks in a row. The ace may also count as the rank
//    below 2, so A 2 3 4 5 is a straight; it is the lowest straight, and its
//    highest card is the 5. The ace cannot be in the middle: Q K A 2 3 is not
//    a straight.
// 3. Two hands of the same category are compared by these ranks, one after the
//    other, until one is higher:
//      high_card, flush       the five ranks from the highest down
//      pair                   the pair, then the other three from the highest down
//      two_pair               the higher pair, the lower pair, the fifth card
//      three                  the three, then the other two from the highest down
//      straight, straight_flush   the highest card of the straight
//      full_house             the three, then the pair
//      four                   the four, then the fifth card
// 4. Suits never decide. Two hands equal by rule 3 are equal.
// 5. In a showdown the valid hands are placed from the best to the worst.
//    Equal hands share a place, and the players sharing a place are listed in
//    alphabetical order. Players whose hand is not valid are listed apart.

export interface Card {
  rank: number; // 2 to 14; 14 is the ace
  suit: string;
}

export type Category =
  | "high_card" | "pair" | "two_pair" | "three" | "straight" | "flush" | "full_house" | "four" | "straight_flush";

export interface HandValue {
  category: Category;
  // The ranks of rule 3, in the order they are compared.
  ranks: number[];
}

export type HandResult = { ok: true; value: HandValue } | { ok: false };

const RANK_LETTERS = "23456789TJQKA";
const SUIT_LETTERS = "CDHS";
const CATEGORY_ORDER: Category[] = [
  "high_card", "pair", "two_pair", "three", "straight", "flush", "full_house", "four", "straight_flush",
];

export type CardResult = { ok: true; card: Card } | { ok: false };

export function parseCard(text: string): CardResult {
  if (text.length !== 2) {
    return { ok: false };
  }
  const rankIndex = RANK_LETTERS.indexOf(text[0]);
  const suitIndex = SUIT_LETTERS.indexOf(text[1]);
  if (rankIndex < 0 || suitIndex < 0) {
    return { ok: false };
  }
  return { ok: true, card: { rank: rankIndex + 2, suit: text[1] } };
}

// The ranks from the highest down.
function sortedDown(ranks: number[]): number[] {
  const result = [...ranks];
  for (let i = 1; i < result.length; i++) {
    let j = i;
    while (j > 0 && result[j - 1] < result[j]) {
      const swap = result[j - 1];
      result[j - 1] = result[j];
      result[j] = swap;
      j -= 1;
    }
  }
  return result;
}

interface Group {
  rank: number;
  count: number;
}

// The different ranks of the hand with how often each occurs: the rank that
// occurs most often first.
function groupsOf(ranks: number[]): Group[] {
  const groups: Group[] = [];
  for (const rank of ranks) {
    let found = false;
    for (let i = 0; i < groups.length; i++) {
      if (groups[i].rank === rank) {
        groups[i] = { rank, count: groups[i].count + 1 };
        found = true;
      }
    }
    if (!found) {
      groups.push({ rank, count: 1 });
    }
  }
  for (let i = 1; i < groups.length; i++) {
    let j = i;
    while (j > 0 && (groups[j - 1].count < groups[j].count ||
        (groups[j - 1].count === groups[j].count && groups[j - 1].rank < groups[j].rank))) {
      const swap = groups[j - 1];
      groups[j - 1] = groups[j];
      groups[j] = swap;
      j -= 1;
    }
  }
  return groups;
}

// The highest card of the straight, or 0 when the ranks (highest first, all
// different) are not a straight.
function straightTop(down: number[]): number {
  if (down[0] === 14 && down[1] === 5 && down[2] === 4 && down[3] === 3 && down[4] === 2) {
    return 5;
  }
  for (let i = 1; i < down.length; i++) {
    if (down[i] !== down[i - 1] - 1) {
      return 0;
    }
  }
  return down[0];
}

export function evaluate(cards: Card[]): HandResult {
  if (cards.length !== 5) {
    return { ok: false };
  }
  for (let i = 0; i < cards.length; i++) {
    for (let j = i + 1; j < cards.length; j++) {
      if (cards[i].rank === cards[j].rank && cards[i].suit === cards[j].suit) {
        return { ok: false };
      }
    }
  }
  const down = sortedDown(cards.map((card) => card.rank));
  const groups = groupsOf(cards.map((card) => card.rank));
  const groupRanks = groups.map((group) => group.rank);
  const flush = cards.every((card) => card.suit === cards[0].suit);
  const top = groups.length === 5 ? straightTop(down) : 0;

  let value: HandValue;
  if (top > 0 && flush) {
    value = { category: "straight_flush", ranks: [top] };
  } else if (groups[0].count === 4) {
    value = { category: "four", ranks: groupRanks };
  } else if (groups[0].count === 3 && groups[1].count === 2) {
    value = { category: "full_house", ranks: groupRanks };
  } else if (flush) {
    value = { category: "flush", ranks: down };
  } else if (top > 0) {
    value = { category: "straight", ranks: [top] };
  } else if (groups[0].count === 3) {
    value = { category: "three", ranks: groupRanks };
  } else if (groups[0].count === 2 && groups[1].count === 2) {
    value = { category: "two_pair", ranks: groupRanks };
  } else if (groups[0].count === 2) {
    value = { category: "pair", ranks: groupRanks };
  } else {
    value = { category: "high_card", ranks: down };
  }
  return { ok: true, value };
}

// Reads a hand written as five cards separated by spaces.
export function evaluateText(text: string): HandResult {
  const cards: Card[] = [];
  for (const word of text.split(" ")) {
    if (word.length === 0) {
      continue;
    }
    const parsed = parseCard(word);
    if (!parsed.ok) {
      return { ok: false };
    }
    cards.push(parsed.card);
  }
  return evaluate(cards);
}

// Negative when a is the lower hand, positive when it is the higher, 0 when equal.
export function compareHands(a: HandValue, b: HandValue): number {
  const categoryA = CATEGORY_ORDER.indexOf(a.category);
  const categoryB = CATEGORY_ORDER.indexOf(b.category);
  if (categoryA !== categoryB) {
    return categoryA - categoryB;
  }
  for (let i = 0; i < a.ranks.length && i < b.ranks.length; i++) {
    if (a.ranks[i] !== b.ranks[i]) {
      return a.ranks[i] - b.ranks[i];
    }
  }
  return 0;
}

export interface Player {
  name: string;
  hand: string;
}

export interface Showdown {
  // Each place holds the names of the players who share it, best place first.
  places: string[][];
  invalid: string[];
}

export function showdown(players: Player[]): Showdown {
  const invalid: string[] = [];
  let valid: Array<{ name: string; value: HandValue }> = [];
  for (const player of players) {
    const result = evaluateText(player.hand);
    if (result.ok) {
      valid.push({ name: player.name, value: result.value });
    } else {
      invalid.push(player.name);
    }
  }
  const places: string[][] = [];
  while (valid.length > 0) {
    let best = valid[0];
    for (const entry of valid) {
      if (compareHands(entry.value, best.value) > 0) {
        best = entry;
      }
    }
    const bestValue = best.value;
    const names = valid.filter((entry) => compareHands(entry.value, bestValue) === 0).map((entry) => entry.name);
    for (let i = 1; i < names.length; i++) {
      let j = i;
      while (j > 0 && names[j - 1] > names[j]) {
        const swap = names[j - 1];
        names[j - 1] = names[j];
        names[j] = swap;
        j -= 1;
      }
    }
    places.push(names);
    valid = valid.filter((entry) => compareHands(entry.value, bestValue) !== 0);
  }
  return { places, invalid };
}
