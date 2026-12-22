//! No check at a proved site (plan 097): the flags that say which checks of a typed form
//! the engine of `crate::stops` proved, and the pass that removes a proved `requires` or
//! `ensures` check with the instructions that only computed its condition.
//!
//! The engine keys a site by its span, its kind, and its part. Lowering gives each
//! instruction the span of the expression it came from, so `mark` finds the site of an
//! instruction by that span and the kind of error the instruction can stop with:
//!
//! - `IntArith` `+`, `-`, `*`: the `overflow` site of the expression. `/` and `%`: its
//!   `zero_division` site and, for a signed kind, its `overflow` site (the smallest
//!   number by -1), each with a flag of its own (`Proved`).
//! - `IntNeg`: the `overflow` site of the expression.
//! - `IntBit` `<<` and `>>`: the `shift` site of the expression.
//! - `Check` of an `ensures` line: the `ensures` site of the line.
//! - `Call`: the `requires` sites of the call, one per `requires` line of the function
//!   called. When all are proved the call is `proved` and goes on at the `proved` side of
//!   the callee's `End::Entry`, where lowering wrote the `requires` lines again with
//!   checks that are `proved` from the start (`Lowerer::body`).
//!
//! One source site can be several instructions: the body of a function value is lowered
//! in place of its call (`Lowerer::inline`) and, past `MAX_INLINED`, as a form of its
//! own; each copy has the span of its source and gets its flag. Three stopping
//! instructions have no site and keep their check: the addition of a `for` loop's index,
//! to which lowering gives the empty span where the loop's list starts, a key no site
//! has (`Proofs::has` answers false for an empty span, and `Proofs::of` keeps no site
//! with one); the addition of `x = x + -k`, which is the `overflow` site of the
//! expression `x + -k` in the engine, but to which lowering gives the span of the name
//! `x`, as bytecode reports it (`Lowerer::add_local_span`), where no `overflow` site
//! is, so a proved one keeps its check too; and every instruction of an `example` line,
//! which the engine does not read. A law gets no flag at all (plan 098): the engine
//! reads its `requires` lines and its body and decides their sites, for the report and
//! the verdict of the law, but neither the form of its body (`finish`) nor the forms of
//! its `requires` lines (`lower_tests`) are marked. `CallBuiltin`, `CallExtern`,
//! `Index`, `ListGet`, `BytesGet`, `Borrow`, and `ListTakeAt` get no flag in this plan:
//! their checks keep memory safe.
//!
//! `Select` (plan 095) has no flag and no site, and neither have the stops lowering writes
//! after it. The instruction stops the program only when the run stops while its task
//! waits, when every task waits, or when a replay diverges, and the `End::Stop` of a
//! `send` arm whose channel is closed stops with `channel::SEND_CLOSED`: the errors of
//! `send`, `receive`, and `wait` alone, none of an analysed kind (`stops::Kind`), which
//! `rift check` names among what it does not analyse. The `Wait` of a `wait` arm is the
//! instruction a `wait` alone is.
//!
//! A definition whose analysis gave up gets no flag (`Proofs::of`).
//!
//! A run that audits proofs (`Workspace::audits_proofs`) keeps every check: the flags
//! are set the same way, `drop_checks` does not run, and the typed interpreter and
//! machine code report a failed check at a flagged instruction as a defect of Rift
//! (`crate::stops::audit`).

use std::collections::{HashMap, HashSet};

use super::{Block, BlockId, Builtin, End, Func, Op, Proved, Target, Val};
use crate::compile::{Arith, BitOp};
use crate::span::Span;
use crate::stops::{Kind, Site, Verdict};
use crate::store::Workspace;

/// The proved sites of one definition, as its typed form reads them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Proofs {
    // The value records the extra dividend bound for unsigned remainders.
    proved: HashMap<(Span, Kind, u16), bool>,
}

impl Proofs {
    /// The proved sites of `sites`. None when the engine gave up anywhere in the
    /// definition (`gave_up`, or a site that says so): a site it decided before it gave
    /// up is right, but a site it never reached counts as proved, and what it skipped
    /// after it gave up was not reached. The `requires` of a spawned call is the task's
    /// and is never a flag: a `spawn` enters its function as any call from outside.
    pub fn of(sites: &[Site], gave_up: bool) -> Proofs {
        if gave_up || sites.iter().any(|s| s.gave_up) {
            return Proofs::default();
        }
        Proofs {
            proved: (sites.iter())
                .filter(|s| s.verdict == Verdict::Proved && !s.in_task)
                .filter(|s| s.span.start < s.span.end)
                .map(|s| ((s.span, s.kind, s.part), s.bounded_remainder))
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.proved.is_empty()
    }

    /// Public query for whether a stop site at `span` of `kind` and `part` is proved.
    pub fn is_proved(&self, span: Span, kind: Kind, part: u16) -> bool {
        self.has(span, kind, part)
    }

    /// Whether the site of `kind` and `part` at `span` is proved. Never for an empty
    /// span: every site is an expression or a line, and lowering gives an empty span to
    /// a stopping instruction that has no site (the addition of a `for` loop's index).
    fn has(&self, span: Span, kind: Kind, part: u16) -> bool {
        if span.start == span.end {
            return false;
        }
        #[cfg(test)]
        if FORCED.with(|f| f.get()) == Some(kind) {
            return true;
        }
        self.proved.contains_key(&(span, kind, part))
    }
}

#[cfg(test)]
thread_local! {
    /// The kind of site a test takes as proved everywhere, in every form finished on
    /// this thread: a wrong flag, to show that a run that audits proofs reports it.
    pub(crate) static FORCED: std::cell::Cell<Option<Kind>> = const { std::cell::Cell::new(None) };
}

/// The build that measures stage 2 of plan 097: `RUSTFLAGS="--cfg rift_stage2"`. Stage
/// 2 would leave out the bounds check of an index whose site is proved, which makes
/// memory safety depend on the engine; the owner decides whether Rift does that, with
/// the numbers this build gives. It is not a mode and no build has it by default. It
/// keeps the proved `index` sites of every definition lowered in the process, by the
/// definition's symbol, so it is right only for a process with one workspace, such as
/// `rift run`, which says on stderr at its start what it is. Machine code then leaves
/// out the compare of the index with the length where an instruction's span is such a
/// site (`FnGen::unless_list_index`, `FnGen::bytes_get`): `items[i]`, `list_set`,
/// `list_update`, and `b[i]`. The read of a `for` loop's element has no site and keeps
/// its compare, and so do the checks inside the runtime's functions (`list_slice`,
/// `bytes_slice`, `text_slice`, `list_insert`, and the others).
#[cfg(rift_stage2)]
pub mod stage2 {
    use std::collections::HashSet;
    use std::sync::{Mutex, PoisonError};

    use crate::check::SymbolId;
    use crate::span::Span;

    static PROVED: Mutex<Option<HashSet<(SymbolId, Span)>>> = Mutex::new(None);

    /// Keeps a proved `index` site of definition `symbol`.
    pub fn note(symbol: SymbolId, span: Span) {
        let mut proved = PROVED.lock().unwrap_or_else(PoisonError::into_inner);
        proved
            .get_or_insert_with(HashSet::new)
            .insert((symbol, span));
    }

    /// Whether the instruction of `symbol` at `span` is at a proved `index` site.
    pub fn proved(symbol: SymbolId, span: Span) -> bool {
        let proved = PROVED.lock().unwrap_or_else(PoisonError::into_inner);
        proved.as_ref().is_some_and(|p| p.contains(&(symbol, span)))
    }
}

/// Whether `func` or one of its function values has an instruction that `mark` could
/// give a flag: integer arithmetic, a negation, a shift, an `ensures` check, or a call
/// of a function with an entry for proved calls. The measurement build of stage 2
/// reads the `index` sites of every definition.
pub fn has_flags(ws: &Workspace, func: &Func) -> bool {
    let flagged = |i: &super::Inst| match &i.op {
        Op::IntArith { .. } | Op::IntNeg { .. } => true,
        Op::IntBit { op, .. } => matches!(op, BitOp::Shl | BitOp::Shr),
        Op::Check { message, .. } => message.starts_with("`ensures "),
        Op::Call { func, .. } => super::lower::proved_entry(ws, *func).is_some(),
        _ => false,
    };
    cfg!(rift_stage2)
        || (std::iter::once(func).chain(&func.lambdas))
            .flat_map(|f| &f.blocks)
            .flat_map(|b| &b.insts)
            .any(flagged)
}

/// Sets the flags of `func` and of its function values from the proved sites of its
/// definition.
pub fn mark(ws: &Workspace, func: &mut Func, proofs: &Proofs) {
    #[cfg(rift_stage2)]
    for &(span, kind, _) in &proofs.proved {
        if kind == Kind::Index {
            stage2::note(func.symbol, span);
        }
    }
    mark_form(ws, func, proofs);
    for l in &mut func.lambdas {
        mark_form(ws, l, proofs);
    }
}

fn mark_form(ws: &Workspace, func: &mut Func, proofs: &Proofs) {
    for inst in func.blocks.iter_mut().flat_map(|b| &mut b.insts) {
        let span = inst.span;
        match &mut inst.op {
            Op::IntArith {
                kind, op, proved, ..
            } => {
                let overflow = proofs.has(span, Kind::Overflow, 0);
                *proved = match op {
                    Arith::Add | Arith::Sub | Arith::Mul => Proved {
                        overflow,
                        zero: false,
                        bounded_remainder: false,
                    },
                    Arith::Div | Arith::Rem => Proved {
                        // An unsigned quotient always fits: the engine has no site for it.
                        overflow: kind.signed() && overflow,
                        zero: proofs.has(span, Kind::ZeroDivision, 0),
                        bounded_remainder: *op == Arith::Rem
                            && !kind.signed()
                            && proofs.proved.get(&(span, Kind::ZeroDivision, 0)) == Some(&true),
                    },
                };
            }
            Op::IntNeg { proved, .. } => *proved = proofs.has(span, Kind::Overflow, 0),
            Op::IntBit { op, proved, .. } => {
                *proved = matches!(op, BitOp::Shl | BitOp::Shr) && proofs.has(span, Kind::Shift, 0);
            }
            // A `requires` check is `proved` only as lowering wrote it, on the side of
            // the entry that proved calls take.
            Op::Check {
                message, proved, ..
            } if message.starts_with("`ensures ") => {
                *proved = proofs.has(span, Kind::Ensures, 0);
            }
            Op::Call {
                func: callee,
                proved,
                ..
            } => {
                *proved = super::lower::proved_entry(ws, *callee).is_some_and(|lines| {
                    (0..lines).all(|part| proofs.has(span, Kind::Requires, part as u16))
                });
            }
            _ => {}
        }
    }
}

/// Whether removing the instruction changes nothing when its value is not used: it
/// counts no step, has no effect, and cannot stop. A stopping instruction whose site
/// is proved cannot stop.
fn removable(op: &Op) -> bool {
    match op {
        Op::Const(_)
        | Op::ConstValue(_)
        | Op::IntNot { .. }
        | Op::F64Arith { .. }
        | Op::F64Neg { .. }
        | Op::Compare { .. }
        | Op::Not { .. }
        | Op::Box { .. }
        | Op::ListLen { .. }
        | Op::BytesLen { .. }
        | Op::CompareText { .. }
        | Op::CompareValue { .. }
        | Op::Field { .. }
        | Op::FieldNumber { .. }
        | Op::TagIs { .. }
        | Op::Payload { .. }
        | Op::PayloadNumber { .. } => true,
        Op::IntArith {
            kind, op, proved, ..
        } => proved.all(*kind, *op),
        Op::IntNeg { proved, .. } => *proved,
        Op::IntBit { op, proved, .. } => *proved || !matches!(op, BitOp::Shl | BitOp::Shr),
        Op::CallBuiltin { builtin, .. } => !matches!(builtin, Builtin::IntOfF64),
        _ => false,
    }
}

/// Removes every `proved` check of `func`, and then what only computed its condition:
/// an instruction or a block parameter whose value nothing reads any more, when it is
/// `removable`, and a branch on such a value whose two sides meet again with nothing
/// between. Only values that a removed check, instruction, parameter, or branch read
/// are looked at, so an unused value the program wrote stays as it was. A `Step` stays,
/// so the run counts the steps it counted with the check, and so does an instruction
/// that can still stop. Runs on the form `lower_body` built, before the instructions of
/// the ownership rule are added.
pub fn drop_checks(func: &mut Func) {
    // The values a removed part read.
    let mut read: HashSet<Val> = HashSet::new();
    for b in &mut func.blocks {
        b.insts.retain(|i| match &i.op {
            Op::Check {
                cond, proved: true, ..
            } => {
                read.insert(*cond);
                false
            }
            _ => true,
        });
    }
    if read.is_empty() {
        return;
    }
    while sweep(func, &mut read) {}
    drop_unreached(func);
    renumber(func);
}

/// Removes the next part of `func` that only computed a removed check's condition, if
/// there is one: every such instruction, or one block parameter, or one branch. `read`
/// holds the values the removed parts read, and gets the ones this part read.
fn sweep(func: &mut Func, read: &mut HashSet<Val>) -> bool {
    let mut uses = vec![0u32; func.kinds.len()];
    for b in &func.blocks {
        for i in &b.insts {
            i.op.each_operand(|v, _| uses[v.0 as usize] += 1);
        }
        b.end.each_operand(|v, _| uses[v.0 as usize] += 1);
    }
    let unused = |v: Val, read: &HashSet<Val>| uses[v.0 as usize] == 0 && read.contains(&v);
    let mut changed = false;
    for b in &mut func.blocks {
        b.insts.retain(|i| {
            let goes = i.dst.is_some_and(|d| unused(d, read)) && removable(&i.op);
            if goes {
                i.op.each_operand(|v, _| {
                    read.insert(v);
                });
                changed = true;
            }
            !goes
        });
    }
    if changed {
        return true;
    }
    for bi in 0..func.blocks.len() {
        let dead = (func.blocks[bi].params.iter()).position(|&p| unused(p, read));
        let Some(pi) = dead else {
            continue;
        };
        func.blocks[bi].params.remove(pi);
        for b in &mut func.blocks {
            each_target_mut(b, |t| {
                if t.block == BlockId(bi as u32) {
                    read.insert(t.args.remove(pi));
                }
            });
        }
        return true;
    }
    for bi in 0..func.blocks.len() {
        let End::Branch { cond, then, els } = &func.blocks[bi].end else {
            continue;
        };
        if !read.contains(cond) {
            continue;
        }
        let (Some(a), Some(b)) = (through(func, then), through(func, els)) else {
            continue;
        };
        if a == b {
            func.blocks[bi].end = End::Jump(Target {
                block: a,
                args: Vec::new(),
            });
            return true;
        }
    }
    false
}

/// The block a jump to `t` comes to through blocks that hold nothing: no instruction,
/// no parameter, and a jump on. `None` when the jump passes an argument.
fn through(func: &Func, t: &Target) -> Option<BlockId> {
    if !t.args.is_empty() {
        return None;
    }
    let mut at = t.block;
    for _ in 0..func.blocks.len() {
        let b = func.block(at);
        match &b.end {
            End::Jump(next) if b.insts.is_empty() && next.args.is_empty() => at = next.block,
            _ => break,
        }
    }
    Some(at)
}

/// Removes the blocks no path from the first block reaches, which a removed branch
/// left, and numbers the others again in their order.
fn drop_unreached(func: &mut Func) {
    let mut reached = vec![false; func.blocks.len()];
    let mut todo = vec![0usize];
    reached[0] = true;
    while let Some(b) = todo.pop() {
        for t in func.blocks[b].end.each_target() {
            let to = t.block.0 as usize;
            if !reached[to] {
                reached[to] = true;
                todo.push(to);
            }
        }
    }
    if reached.iter().all(|&r| r) {
        return;
    }
    let mut next = 0;
    let new: Vec<BlockId> = (reached.iter())
        .map(|&r| {
            let b = BlockId(next);
            next += u32::from(r);
            b
        })
        .collect();
    let mut at = 0;
    func.blocks.retain(|_| {
        at += 1;
        reached[at - 1]
    });
    for b in &mut func.blocks {
        each_target_mut(b, |t| t.block = new[t.block.0 as usize]);
    }
}

/// Numbers the values of `func` again, in their order, without the ones nothing
/// defines any more: every value of a form is defined (`verify`).
fn renumber(func: &mut Func) {
    let mut defined = vec![false; func.kinds.len()];
    let params = func.params.iter();
    let in_blocks = (func.blocks.iter()).flat_map(|b| {
        b.params
            .iter()
            .chain(b.insts.iter().filter_map(|i| i.dst.as_ref()))
    });
    for v in params.chain(in_blocks) {
        defined[v.0 as usize] = true;
    }
    let mut next = 0;
    let new: Vec<Val> = (defined.iter())
        .map(|&d| {
            let v = Val(next);
            next += u32::from(d);
            v
        })
        .collect();
    let mut at = 0;
    func.kinds.retain(|_| {
        at += 1;
        defined[at - 1]
    });
    let rename = |v: &mut Val| *v = new[v.0 as usize];
    func.params.iter_mut().for_each(rename);
    for b in &mut func.blocks {
        b.params.iter_mut().for_each(rename);
        for i in &mut b.insts {
            i.dst.iter_mut().for_each(rename);
            i.op.each_operand_mut(rename);
        }
        b.end.each_operand_mut(rename);
    }
}

fn each_target_mut(b: &mut Block, mut f: impl FnMut(&mut Target)) {
    match &mut b.end {
        End::Jump(t) => f(t),
        End::Branch {
            then: x, els: y, ..
        }
        | End::Entry {
            checked: x,
            proved: y,
        } => {
            f(x);
            f(y);
        }
        End::Return(_) | End::Stop { .. } => {}
    }
}
