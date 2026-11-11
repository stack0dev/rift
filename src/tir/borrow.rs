//! Marks the reads that follow the borrow rule (see `mod.rs`): an `Index`, `Field`, or
//! `Payload` whose result is only read, while its root holds it, becomes an
//! `Op::Borrow`, which adds no reference. Lowering runs this after it builds a function
//! and before `own` inserts `Dup` and `Drop`, so the read is decided on the form without
//! them.
//!
//! `own` counts each use of a borrowed value as a borrow of its root (`liveness_with_roots`),
//! so it gives the root up only after the borrowed value's last use: a drop of the root
//! moves later, and a take of the root where a borrowed value is still read would get a
//! `Dup`. A read `v` of root `h` (its holder, or the root of a holder that is borrowed
//! too) is borrowed only when that moves a drop and adds nothing else, with the live
//! values of the form as lowering made it:
//!
//! - every use of `v` is by an instruction of `Op::reads_borrowed`, which neither takes
//!   nor writes `h`, and none is by a block end;
//! - where an instruction takes or copies `h` (a `Dup`), `v` is not live after it, or `h`
//!   is: `own` copies `h` there in any case, and the copy has a second reference anyway;
//! - where a jump passes `h` on, `v` is not live into the block it goes to, or `h` is;
//! - where an instruction writes `h` in place (`Use::Write`), `v` is not live after it.
//!
//! Then nothing gives `h` up or writes it between `v`'s read and its last use, which is
//! the borrow rule; `verify` checks it on the result. A read that is stored, returned,
//! captured, passed to a call, or read after its root is taken or written keeps its copy,
//! as before.

use super::{Func, Kind, Liveness, Op, Part, Use, Val, Values, liveness};

/// An instruction: its block and its index there.
type At = (usize, usize);

/// What `mark` needs to know of each value.
#[derive(Clone, Default)]
struct Facts {
    /// For a read that may be borrowed: the value it reads from.
    holder: Option<Val>,
    /// The instructions that read the value, when it is a read.
    uses: Vec<At>,
    /// The instructions that take the value.
    takes: Vec<At>,
    /// The instructions that write the value in place.
    writes: Vec<At>,
    /// The blocks a jump passes the value on to.
    passes: Vec<usize>,
}

/// Turns the reads of `func` that follow the borrow rule into `Op::Borrow`.
pub fn mark(func: &mut Func) {
    if !func.holds_owned() {
        return;
    }
    let n = func.kinds.len();
    let mut facts = vec![Facts::default(); n];
    let mut candidates = Values::with_room(n);
    for b in &func.blocks {
        for inst in &b.insts {
            let read = match &inst.op {
                Op::Index { list, .. } => Some(*list),
                Op::Field { record, .. } => Some(*record),
                Op::Payload { a, .. } => Some(*a),
                _ => None,
            };
            if let (Some(h), Some(d)) = (read, inst.dst) {
                debug_assert_eq!(func.kind(d), Kind::Value);
                facts[d.0 as usize].holder = Some(h);
                candidates.insert(d);
            }
        }
    }
    if candidates.iter().next().is_none() {
        return;
    }
    for (bi, b) in func.blocks.iter().enumerate() {
        for (ii, inst) in b.insts.iter().enumerate() {
            let reads = inst.op.reads_borrowed();
            // A `Dup` that lowering wrote, for `list_update` and `map_update`, gives its
            // copy to a take that writes it in place when nothing else holds it, as a take
            // of the value itself does.
            let copies = matches!(inst.op, Op::Dup { .. });
            inst.op.each_operand(|v, how| {
                let f = &mut facts[v.0 as usize];
                match how {
                    _ if copies => f.takes.push((bi, ii)),
                    Use::Take => f.takes.push((bi, ii)),
                    Use::Write => f.writes.push((bi, ii)),
                    Use::Borrow => {}
                }
                if candidates.contains(v) {
                    if reads && how == Use::Borrow {
                        f.uses.push((bi, ii));
                    } else {
                        candidates.remove(v);
                    }
                }
            });
        }
        if let super::End::Return(v) = &b.end {
            candidates.remove(*v);
        }
        for t in b.end.each_target() {
            for &a in &t.args {
                candidates.remove(a);
                facts[a.0 as usize].passes.push(t.block.0 as usize);
            }
        }
    }
    let live = liveness(func);
    let mut after = After {
        func,
        live: &live,
        blocks: vec![None; func.blocks.len()],
    };
    // Each pass drops the reads that break a condition, with the roots of the reads still
    // marked; a read whose holder is dropped gets that holder as its root on the next
    // pass. The set only shrinks, so this ends.
    loop {
        let root = |v: Val| {
            let mut r = facts[v.0 as usize].holder.expect("a read has a holder");
            while candidates.contains(r) {
                r = facts[r.0 as usize].holder.expect("a read has a holder");
            }
            r
        };
        let mut dropped = Vec::new();
        for v in candidates.iter() {
            let h = root(v);
            let fh = &facts[h.0 as usize];
            let kept = facts[v.0 as usize].uses.iter().all(|&(b, i)| {
                let mut keeps = true;
                func.blocks[b].insts[i].op.each_operand(|u, how| {
                    keeps &= u != h || how == Use::Borrow;
                });
                keeps
            });
            let takes = fh.takes.iter().all(|&at| {
                let set = after.at(at);
                !set.contains(v) || set.contains(h)
            });
            let passes = (fh.passes.iter())
                .all(|&to| !live.live_in[to].contains(v) || live.live_in[to].contains(h));
            let writes = fh.writes.iter().all(|&at| !after.at(at).contains(v));
            if !(kept && takes && passes && writes) {
                dropped.push(v);
            }
        }
        if dropped.is_empty() {
            break;
        }
        for v in dropped {
            candidates.remove(v);
        }
    }
    for b in &mut func.blocks {
        for inst in &mut b.insts {
            if !inst.dst.is_some_and(|d| candidates.contains(d)) {
                continue;
            }
            inst.op = match inst.op {
                Op::Index { list, index } => Op::Borrow {
                    holder: list,
                    part: Part::Element(index),
                },
                Op::Field { record, index } => Op::Borrow {
                    holder: record,
                    part: Part::Field(index),
                },
                Op::Payload { a, index } => Op::Borrow {
                    holder: a,
                    part: Part::Payload(index),
                },
                ref other => unreachable!("{other:?} is not a read"),
            };
        }
    }
}

/// The live values after each instruction, found for a block the first time one of its
/// instructions is asked about.
struct After<'a> {
    func: &'a Func,
    live: &'a Liveness,
    blocks: Vec<Option<Vec<Values>>>,
}

impl After<'_> {
    /// The values live after instruction `i` of block `b`.
    fn at(&mut self, (b, i): At) -> &Values {
        let (func, live) = (self.func, self.live);
        let sets = self.blocks[b].get_or_insert_with(|| {
            let block = &func.blocks[b];
            let mut set = live.live_out[b].clone();
            block.end.each_operand(|v, _| set.insert(v));
            let mut out = vec![Values::default(); block.insts.len()];
            for (ii, inst) in block.insts.iter().enumerate().rev() {
                out[ii] = set.clone();
                if let Some(d) = inst.dst {
                    set.remove(d);
                }
                inst.op.each_operand(|v, _| set.insert(v));
            }
            out
        });
        &sets[i]
    }
}
