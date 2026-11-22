// Loyalty points that expire.
//
// Rules
//
// 1. Points earned on day d can be used on day d and on the 364 days after it.
//    From day d + 365 on they have expired and count for nothing.
// 2. A member's balance on a day is the member's points that have not been
//    used and have not expired on that day.
// 3. A redemption uses the member's points that expire soonest first; points
//    earned on the same day are used in the order they were earned. It is
//    refused when the balance on that day is too small (insufficient_points),
//    and it needs a reference that no redemption has used before
//    (duplicate_ref).
// 4. A refund undoes a redemption, once (already_refunded; unknown_ref when no
//    redemption has that reference). The points go back to where they came
//    from: each lot of earned points gets back what the redemption took from
//    it, and those points keep the expiry they always had. Points whose expiry
//    has passed on the day of the refund are not given back; they are lost.
// 5. Days never go down from one line to the next.

export interface Lot {
  member: string;
  earnedDay: number;
  remaining: number;
}

export interface Redemption {
  ref: string;
  member: string;
  points: number;
  refunded: boolean;
  // What the redemption took: the position of each lot in `lots` and the
  // points taken from it. Lots are never removed, so positions stay valid.
  taken: Array<{ lotIndex: number; points: number }>;
}

export interface MemberTotals {
  member: string;
  earned: number;
  redeemed: number;
  returned: number;
}

export interface Program {
  // Lots of earned points, in the order they were earned.
  lots: Lot[];
  redemptions: Redemption[];
  totals: MemberTotals[];
}

export const LIFETIME_DAYS = 365;

export type RedeemResult =
  | { ok: true; program: Program }
  | { ok: false; reason: "insufficient_points" | "duplicate_ref" };

export type RefundResult =
  | { ok: true; program: Program; returned: number; lost: number }
  | { ok: false; reason: "unknown_ref" | "already_refunded" };

export function emptyProgram(): Program {
  return { lots: [], redemptions: [], totals: [] };
}

function usable(lot: Lot, day: number): boolean {
  return day < lot.earnedDay + LIFETIME_DAYS;
}

export function balance(program: Program, member: string, day: number): number {
  let total = 0;
  for (const lot of program.lots) {
    if (lot.member === member && usable(lot, day)) {
      total += lot.remaining;
    }
  }
  return total;
}

function addTotals(totals: MemberTotals[], member: string, earned: number, redeemed: number, returned: number): MemberTotals[] {
  let found = false;
  const result = totals.map((entry) => {
    if (entry.member !== member) {
      return entry;
    }
    found = true;
    return { member, earned: entry.earned + earned, redeemed: entry.redeemed + redeemed, returned: entry.returned + returned };
  });
  return found ? result : [...result, { member, earned, redeemed, returned }];
}

export function earn(program: Program, day: number, member: string, points: number): Program {
  return {
    lots: [...program.lots, { member, earnedDay: day, remaining: points }],
    redemptions: program.redemptions,
    totals: addTotals(program.totals, member, points, 0, 0),
  };
}

export function redeem(program: Program, day: number, member: string, points: number, ref: string): RedeemResult {
  for (const redemption of program.redemptions) {
    if (redemption.ref === ref) {
      return { ok: false, reason: "duplicate_ref" };
    }
  }
  if (balance(program, member, day) < points) {
    return { ok: false, reason: "insufficient_points" };
  }
  // Lots are kept in the order they were earned, and days never go down, so
  // the first usable lots are the ones that expire soonest.
  let needed = points;
  const takenFrom: Array<{ lotIndex: number; points: number }> = [];
  const lots = program.lots.map((lot, lotIndex) => {
    if (lot.member !== member || !usable(lot, day) || needed === 0 || lot.remaining === 0) {
      return lot;
    }
    const taken = lot.remaining < needed ? lot.remaining : needed;
    needed -= taken;
    takenFrom.push({ lotIndex, points: taken });
    return { member: lot.member, earnedDay: lot.earnedDay, remaining: lot.remaining - taken };
  });
  return {
    ok: true,
    program: {
      lots,
      redemptions: [...program.redemptions, { ref, member, points, refunded: false, taken: takenFrom }],
      totals: addTotals(program.totals, member, 0, points, 0),
    },
  };
}

export function refund(program: Program, day: number, ref: string): RefundResult {
  let found = false;
  let target: Redemption = { ref, member: "", points: 0, refunded: false, taken: [] };
  for (const redemption of program.redemptions) {
    if (redemption.ref === ref) {
      found = true;
      target = redemption;
    }
  }
  if (!found) {
    return { ok: false, reason: "unknown_ref" };
  }
  if (target.refunded) {
    return { ok: false, reason: "already_refunded" };
  }
  let returned = 0;
  const taken = target.taken;
  const lots = program.lots.map((lot, lotIndex) => {
    if (!usable(lot, day)) {
      return lot;
    }
    let back = 0;
    for (const entry of taken) {
      if (entry.lotIndex === lotIndex) {
        back += entry.points;
      }
    }
    returned += back;
    return back === 0 ? lot : { member: lot.member, earnedDay: lot.earnedDay, remaining: lot.remaining + back };
  });
  return {
    ok: true,
    program: {
      lots,
      redemptions: program.redemptions.map((redemption) =>
        redemption.ref === ref
          ? { ref, member: redemption.member, points: redemption.points, refunded: true, taken: redemption.taken }
          : redemption),
      totals: addTotals(program.totals, target.member, 0, 0, returned),
    },
    returned,
    lost: target.points - returned,
  };
}

// The members' totals in alphabetical order of member.
export function sortedTotals(program: Program): MemberTotals[] {
  const result = [...program.totals];
  for (let i = 1; i < result.length; i++) {
    let j = i;
    while (j > 0 && result[j - 1].member > result[j].member) {
      const swap = result[j - 1];
      result[j - 1] = result[j];
      result[j] = swap;
      j -= 1;
    }
  }
  return result;
}
