//! Where each value of a function in the typed form lives in its machine code, and the
//! moves that pass several values at once, as a jump to a block with parameters does.

use super::arm64::{Asm, D, SP, X};
use crate::tir::{Func, Kind};

/// Where a value lives: a general register, a floating-point register, or a frame slot,
/// counted in 8-byte words from `sp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Loc {
    X(u8),
    D(u8),
    Slot(u32),
}

/// Where the values of one function live.
#[derive(Clone, Debug, PartialEq)]
pub struct Assignment {
    /// By `Val`. `None` for a `Unit` value, which needs no place: it is always 0.
    pub locs: Vec<Option<Loc>>,
    /// The frame slots the function uses.
    pub slots: u32,
}

/// Every value in its own frame slot.
pub fn plain(func: &Func) -> Assignment {
    let mut slots = 0;
    let locs = func
        .kinds
        .iter()
        .map(|&k| {
            (k != Kind::Unit).then(|| {
                slots += 1;
                Loc::Slot(slots - 1)
            })
        })
        .collect();
    Assignment { locs, slots }
}

/// Holds a value while a cycle of moves is broken.
pub const CYCLE: X = X(17);
/// Carries a word from one slot to another.
pub const CARRY: X = X(16);

/// Orders moves that happen at once, each `(from, to)` with a different `to`, so that
/// every move reads its source before another move writes it. A cycle, such as two
/// values that trade places, goes through `CYCLE`.
pub fn order(moves: &[(Loc, Loc)]) -> Vec<(Loc, Loc)> {
    let mut pending: Vec<(Loc, Loc)> = moves.iter().copied().filter(|(f, t)| f != t).collect();
    debug_assert!(
        pending
            .iter()
            .enumerate()
            .all(|(i, m)| pending[i + 1..].iter().all(|n| n.1 != m.1)),
        "two moves write the same place: {moves:?}"
    );
    let mut out = Vec::with_capacity(pending.len() + 1);
    while !pending.is_empty() {
        let free = pending
            .iter()
            .position(|m| !pending.iter().any(|n| n.0 == m.1));
        match free {
            Some(i) => out.push(pending.remove(i)),
            None => {
                // Every place still to be written is still to be read: the moves form
                // cycles. Save one such place, and read it from the copy instead.
                let saved = pending[0].1;
                let copy = Loc::X(CYCLE.0);
                out.push((saved, copy));
                for m in &mut pending {
                    if m.0 == saved {
                        m.0 = copy;
                    }
                }
            }
        }
    }
    out
}

/// Emits one move of a 64-bit word.
pub fn emit(a: &mut Asm, from: Loc, to: Loc) {
    match (from, to) {
        (Loc::X(f), Loc::X(t)) => a.mov(X(t), X(f)),
        (Loc::D(f), Loc::D(t)) => a.fmov(D(t), D(f)),
        (Loc::X(f), Loc::D(t)) => a.fmov_from_x(D(t), X(f)),
        (Loc::D(f), Loc::X(t)) => a.fmov_to_x(X(t), D(f)),
        (Loc::Slot(s), Loc::X(t)) => a.ldr_x(X(t), SP, s),
        (Loc::Slot(s), Loc::D(t)) => a.ldr_d(D(t), SP, s),
        (Loc::X(f), Loc::Slot(s)) => a.str_x(X(f), SP, s),
        (Loc::D(f), Loc::Slot(s)) => a.str_d(D(f), SP, s),
        (Loc::Slot(f), Loc::Slot(t)) => {
            a.ldr_x(CARRY, SP, f);
            a.str_x(CARRY, SP, t);
        }
    }
}

/// Emits moves that happen at once.
pub fn emit_all(a: &mut Asm, moves: &[(Loc, Loc)]) {
    for (from, to) in order(moves) {
        emit(a, from, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Runs `moves` one after another on places that start with their own names, and
    /// returns what each place holds after.
    fn simulate(moves: &[(Loc, Loc)], places: &[Loc]) -> HashMap<Loc, Loc> {
        let mut held: HashMap<Loc, Loc> = places.iter().map(|&p| (p, p)).collect();
        held.insert(Loc::X(CYCLE.0), Loc::X(CYCLE.0));
        for &(from, to) in moves {
            let v = held[&from];
            held.insert(to, v);
        }
        held
    }

    /// Checks that `order` gives every destination its source's first value.
    fn check(places: &[Loc], sources: &[usize]) {
        let moves: Vec<(Loc, Loc)> = sources
            .iter()
            .enumerate()
            .map(|(to, &from)| (places[from], places[to]))
            .collect();
        let ordered = order(&moves);
        let held = simulate(&ordered, places);
        for (to, &from) in sources.iter().enumerate() {
            assert_eq!(held[&places[to]], places[from], "{moves:?} as {ordered:?}");
        }
        // A cycle costs one move more than its length; a move to itself costs nothing.
        let real = moves.iter().filter(|(f, t)| f != t).count();
        assert!(ordered.len() <= real + real / 2, "{moves:?} as {ordered:?}");
    }

    #[test]
    fn every_arrangement_of_three_registers_moves_right() {
        let places = [Loc::X(0), Loc::X(1), Loc::X(2)];
        // Each of the three places takes its value from any of the three, so this
        // covers the swaps, the rotations, and the copies of one value to several.
        for a in 0..3 {
            for b in 0..3 {
                for c in 0..3 {
                    check(&places, &[a, b, c]);
                }
            }
        }
    }

    #[test]
    fn every_arrangement_of_registers_and_slots_moves_right() {
        let places = [Loc::D(3), Loc::Slot(0), Loc::Slot(5), Loc::D(9)];
        for code in 0..4u32.pow(4) {
            let sources: Vec<usize> = (0..4).map(|i| (code / 4u32.pow(i) % 4) as usize).collect();
            check(&places, &sources);
        }
    }

    #[test]
    fn two_cycles_each_go_through_the_cycle_register() {
        let places = [Loc::X(0), Loc::X(1), Loc::X(2), Loc::X(3)];
        check(&places, &[1, 0, 3, 2]);
        let moves = [
            (Loc::X(1), Loc::X(0)),
            (Loc::X(0), Loc::X(1)),
            (Loc::X(3), Loc::X(2)),
            (Loc::X(2), Loc::X(3)),
        ];
        let ordered = order(&moves);
        assert_eq!(ordered.len(), 6, "{ordered:?}");
    }
}
