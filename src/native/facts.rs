//! What machine code knows about the list in an owned slot where an instruction starts
//! (plan 102), so that a check an earlier instruction made is not made again.
//!
//! An inline list instruction (`typed.rs`, before `FnGen::list_cold`) tests the list's
//! kind byte, its reference count for a write, and its index against the length, and
//! calls the runtime when a test fails. Two instructions on one list each made every
//! test. Here each test that passes makes a fact about the list in its slot, and a later
//! instruction that needs a fact that is known emits no test for it.
//!
//! The facts are about an owned slot, not a value: the owned values of a group share one
//! slot (`regs::owned_slots`), and a list that `list_set` changes in a loop is one list
//! in one slot under several values. The facts of one slot (`SlotFacts`):
//!
//! - `kind`: the kind byte of the list's allocation;
//! - `unique`: the allocation has one reference, the slot's;
//! - `inside`: integer values that are below the list's length;
//! - `taken`: an integer value whose element is `Unit`, because a `ListTakeAt` moved it
//!   out and nothing wrote the list since. That value is in `inside` for as long as it
//!   is taken.
//!
//! Why a fact stays true between two instructions that do not name the slot. The slot is
//! in the function's own frame, and its address is given only to a callee or a runtime
//! function as an operand of the instruction that calls it. So nothing else writes the
//! slot. The allocation is written in place only through a handle that is the only one
//! (`Items::is_unique`): while the slot's list is shared, no holder changes its kind, its
//! length, or an element in place (`Items::make_values` and every other write make a
//! new allocation first), and once the count is 1 the slot holds the only handle, and a
//! new handle is made only by cloning one, which reads the slot. A step that finds no
//! steps left calls `rt_steps`, which may switch to another task: the stack run is
//! suspended with this frame as it is, no other task holds an address into it, and the
//! list is as it was when the task goes on. So a `Step` ends no fact.
//!
//! What keeps the facts of the slot of its list operand is a closed list (`ListOp`);
//! every other use of a value as an operand ends all facts of its slot, and so does an
//! instruction that defines a value there. The reason for each:
//!
//! - `ListLen` reads the length word and writes nothing.
//! - `ListGet`, `Index`, and a `Borrow` of an element read the header and one element.
//!   Their fast path tested the kind and the index.
//! - `ListSet`, `ListTakeAt`, and `ListPutAt` write one element in place after testing
//!   the kind, the count, and the index. The kind, the count, and the length are as
//!   before. A write ends `taken`: the element is no longer known to be `Unit`, and two
//!   values may be one index. `ListTakeAt` then makes `taken` for its own index.
//! - `ListPush` stores one element and adds one to the length after testing the kind,
//!   the count, and the room. The kind and the count are as before. Every `inside` and
//!   `taken` ends: the rule is kept short, though the longer list still has every
//!   element that the list had.
//!
//! The result of `ListSet`, `ListPutAt`, and `ListPush` is the same list. When it has the
//! operand's slot, the facts stay; when it has another slot, the facts of both end.
//!
//! A fact that names an integer value ends where that value is defined: by its
//! instruction, or at the start of its block for a block parameter. A value is defined
//! once in the form, but a loop runs the definition again with another number.
//!
//! A jump that moves an owned value from one slot to another ends the facts of both.
//!
//! The facts at the start of a block are those known at the end of every block that
//! jumps to it. They are worked out before code is made, starting with every fact at
//! every block but the entry, until nothing changes. So a fact made in a loop is known
//! at its top only when it is also known where the loop is entered.
//!
//! The slow path. An instruction's runtime call does what the typed interpreter does
//! for every list, and the list it leaves in the slot can differ from the one the fast
//! path leaves: a shared list was copied, and a generic function's `Index`, `Borrow`,
//! or `ListTakeAt` of a flat list leaves a flat list or one rewritten as values. So a
//! fact is not true after a slow path because the instruction's fast path would have
//! made it. After the runtime call returns, the cold code tests each fact of the slot
//! that the code after the instruction may rely on (`Known::after`), from the slot and
//! the allocation as they are then. When all hold it goes back to the code after the
//! instruction. When one does not, it goes to the same place in a second copy of the
//! code, made with no facts (`FnGen::emit`). A function in which no instruction relies
//! on a fact has no second copy.
//!
//! The second copy is kept short, since it runs only after a list was found with a kind
//! other than the one its instructions test for. It holds the blocks that a slow path
//! can go to and the blocks those reach, up to each block at whose start the first copy
//! relies on no fact (`Facts::free`): there the second copy jumps back to the first,
//! which is right for any list from that point. A loop that is entered with no fact
//! starts each pass in the first copy. And in the second copy a list instruction other
//! than a `Borrow`, and a record update, is its runtime call alone, with no inline
//! path. The code that 13 programs of `bench/lang` run grew by 2,451 words, 12.5% of
//! 19,549.
//!
//! Only an instruction in a loop relies on a fact (`in_loops`). A test left out of code
//! that runs once saves a few instructions once, and costs the second copy of the code
//! after it; in a loop it saves them in every pass. An instruction outside every loop
//! makes every test, and still makes its facts for the loops after it.
//!
//! In a debug build each instruction still calls `rt_check_list`, which tests the kind,
//! the count, the index, and for a put after a take the `Unit`, through `Items`' own
//! interface, whether or not the inline test was left out.

use std::collections::{HashMap, HashSet};

use super::regs::{self, Assignment, Loc};
use crate::tir::{Func, Inst, Kind, Op, Part, Target, Val};
use crate::value::layout;

/// The most values the `inside` facts of one slot name. The oldest is forgotten first,
/// but for the index of `taken`.
const MOST_INSIDE: usize = 4;
const _: () = assert!(MOST_INSIDE >= 2);

/// The facts about the list in one owned slot (the module's comment).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotFacts {
    pub kind: Option<u8>,
    pub unique: bool,
    pub inside: Vec<Val>,
    pub taken: Option<Val>,
}

impl SlotFacts {
    pub fn is_empty(&self) -> bool {
        self.kind.is_none() && !self.unique && self.inside.is_empty() && self.taken.is_none()
    }

    /// Ends the facts that name `v`.
    fn forget(&mut self, v: Val) {
        self.inside.retain(|&i| i != v);
        if self.taken == Some(v) {
            self.taken = None;
        }
    }

    /// Adds `v` to `inside`. At `MOST_INSIDE` values the oldest is forgotten first, but
    /// never the index of `taken`, which stays inside for as long as it is taken.
    fn add_inside(&mut self, v: Val) {
        if !self.inside.contains(&v) {
            if self.inside.len() >= MOST_INSIDE {
                let oldest = (self.inside.iter()).position(|&i| Some(i) != self.taken);
                self.inside
                    .remove(oldest.expect("at most one value is the taken index"));
            }
            self.inside.push(v);
        }
    }

    /// Whether the index of `taken` is in `inside`: a taken element is an element of the
    /// list, and the code that tests `taken` again reads it (`FnGen::test_again`). Every
    /// change of the facts keeps this (`settle`).
    fn settled(&self) -> bool {
        self.taken.is_none_or(|i| self.inside.contains(&i))
    }

    /// Ends `taken` when its index is no longer in `inside`.
    fn settle(&mut self) {
        if !self.settled() {
            self.taken = None;
        }
    }

    /// Keeps only the facts that are in `other` too, and returns whether that changed
    /// the facts.
    fn keep_common(&mut self, other: &SlotFacts) -> bool {
        let before = self.clone();
        if self.kind != other.kind {
            self.kind = None;
        }
        self.unique &= other.unique;
        self.inside.retain(|i| other.inside.contains(i));
        if self.taken != other.taken {
            self.taken = None;
        }
        self.settle();
        *self != before
    }
}

/// The facts of the owned slots that have any, by slot, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct State(Vec<(u32, SlotFacts)>);

impl State {
    fn get(&self, slot: u32) -> Option<&SlotFacts> {
        let at = self.0.binary_search_by_key(&slot, |e| e.0).ok()?;
        Some(&self.0[at].1)
    }

    fn slot(&mut self, slot: u32) -> &mut SlotFacts {
        let at = match self.0.binary_search_by_key(&slot, |e| e.0) {
            Ok(at) => at,
            Err(at) => {
                self.0.insert(at, (slot, SlotFacts::default()));
                at
            }
        };
        &mut self.0[at].1
    }

    fn clear(&mut self, slot: u32) {
        if let Ok(at) = self.0.binary_search_by_key(&slot, |e| e.0) {
            self.0.remove(at);
        }
    }

    fn forget(&mut self, v: Val) {
        for (_, f) in &mut self.0 {
            f.forget(v);
        }
        self.0.retain(|(_, f)| !f.is_empty());
    }

    /// Keeps only the facts that are in `other` too, and returns whether that changed
    /// the state.
    fn keep_common(&mut self, other: &State) -> bool {
        let mut changed = false;
        self.0.retain_mut(|(slot, f)| match other.get(*slot) {
            Some(o) => {
                changed |= f.keep_common(o);
                !f.is_empty()
            }
            None => {
                changed = true;
                false
            }
        });
        changed
    }
}

/// How a list instruction uses its list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    /// `ListLen`.
    Len,
    /// `ListGet`, `Index`, and a `Borrow` of an element.
    Read,
    /// `ListSet`.
    Set,
    /// `ListTakeAt`.
    Take,
    /// `ListPutAt`.
    Put,
    /// `ListPush`.
    Push,
}

/// An instruction that keeps the facts of its list's slot: its list, how it uses it,
/// the kind byte its fast path needs (none for `ListLen`), and its index.
#[derive(Clone, Copy, Debug)]
struct ListOp {
    list: Val,
    access: Access,
    kind: Option<u8>,
    index: Option<Val>,
}

/// The kind byte of a list stored flat whose elements are values of kind `k`.
pub fn flat_kind(k: Kind) -> u8 {
    match k {
        Kind::Int(_) => layout::KIND_INTS,
        Kind::F64 => layout::KIND_F64S,
        Kind::Bool => layout::KIND_BOOLS,
        _ => unreachable!("`verify` checks that a flat list holds numbers, not {k:?}"),
    }
}

/// The kind byte of a list that holds `value` as `ListSet` and `ListPush` store it.
pub fn stored_kind(func: &Func, value: Val) -> u8 {
    match func.kind(value) {
        Kind::Value => layout::KIND_VALUES,
        k => flat_kind(k),
    }
}

/// `inst` as an instruction of the closed list (the module's comment), or `None`.
fn list_op(func: &Func, inst: &Inst) -> Option<ListOp> {
    let values = Some(layout::KIND_VALUES);
    let (list, access, kind, index) = match &inst.op {
        Op::ListLen { list } => (*list, Access::Len, None, None),
        Op::ListGet { list, index } => {
            let kind = flat_kind(func.kind(inst.dst?));
            (*list, Access::Read, Some(kind), Some(*index))
        }
        Op::Index { list, index } => (*list, Access::Read, values, Some(*index)),
        Op::Borrow {
            holder,
            part: Part::Element(index),
        } => (*holder, Access::Read, values, Some(*index)),
        Op::ListSet { list, index, value } => {
            let kind = stored_kind(func, *value);
            (*list, Access::Set, Some(kind), Some(*index))
        }
        Op::ListTakeAt { list, index } => (*list, Access::Take, values, Some(*index)),
        Op::ListPutAt { list, index, .. } => (*list, Access::Put, values, Some(*index)),
        Op::ListPush { list, value } => {
            (*list, Access::Push, Some(stored_kind(func, *value)), None)
        }
        _ => return None,
    };
    Some(ListOp {
        list,
        access,
        kind,
        index,
    })
}

/// What is known where a list instruction starts, and what its slow path tests again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Known {
    /// The list has the kind the instruction needs.
    pub kind: bool,
    /// The list has one reference.
    pub unique: bool,
    /// The instruction's index is below the length.
    pub inside: bool,
    /// The element at the instruction's index is `Unit` (`ListPutAt`).
    pub taken: bool,
    /// The facts of the list's slot after the instruction that some instruction of the
    /// function relies on. The fast path makes or keeps each. The slow path tests each
    /// after its runtime call, and goes to the code made with no facts when one does not
    /// hold. With `taken`, the kind and the index of `taken` are here too
    /// (`SlotFacts::settled`), since the test of `taken` reads the element.
    pub after: SlotFacts,
}

/// The facts of a function, for its code generator: `Known` by block and instruction, for
/// each list instruction whose list is in an owned slot.
#[derive(Debug, Default)]
pub struct Facts {
    known: HashMap<(u32, u32), Known>,
    /// By block: whether some fact known at its start is relied on by an instruction of
    /// the function. Empty when no fact is.
    relied_at: Vec<bool>,
}

/// A fact some instruction relies on, of one slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Relied {
    Kind,
    Unique,
    Inside(Val),
    Taken(Val),
}

impl Facts {
    /// What is known at instruction `inst` of block `block`. Nothing for an instruction
    /// that is not a list instruction on an owned slot.
    pub fn known(&self, block: usize, inst: usize) -> Option<&Known> {
        self.known.get(&(block as u32, inst as u32))
    }

    /// Whether the code made with facts relies on none where block `block` starts: no
    /// fact known there is one that an instruction of the function relies on. The code
    /// from the start of such a block is right whatever the lists are, as the code made
    /// with no facts is.
    pub fn free(&self, block: usize) -> bool {
        !self.relied_at.get(block).copied().unwrap_or(false)
    }

    /// Whether some instruction relies on a fact: its code leaves a test out.
    #[cfg(test)]
    pub fn relied_on(&self) -> bool {
        (self.known.values()).any(|k| k.kind || k.unique || k.inside || k.taken)
    }

    /// The facts of `func`, whose values live where `asg` says. Only an instruction in a
    /// loop relies on one.
    pub fn of(func: &Func, asg: &Assignment) -> Facts {
        #[cfg(test)]
        let everywhere = tests::EVERYWHERE.get();
        #[cfg(not(test))]
        let everywhere = false;
        Facts::relied(func, asg, everywhere)
    }

    /// `of`, where every instruction relies on the facts known at it (`everywhere`), or
    /// only an instruction in a loop.
    fn relied(func: &Func, asg: &Assignment, everywhere: bool) -> Facts {
        let slot_of = |v: Val| match asg.locs[v.0 as usize] {
            Some(Loc::Owned(k)) => Some(k),
            _ => None,
        };
        // Without two list instructions on owned slots, no fact is relied on.
        let tracked = (func.blocks.iter().flat_map(|b| &b.insts))
            .filter(|i| list_op(func, i).is_some_and(|o| slot_of(o.list).is_some()))
            .count();
        if tracked < 2 {
            return Facts::default();
        }
        // The facts at the start of each block; `None` is every fact, for a block that no
        // jump has reached yet.
        let mut starts: Vec<Option<State>> = vec![None; func.blocks.len()];
        starts[0] = Some(State::default());
        loop {
            let mut changed = false;
            for (bi, b) in func.blocks.iter().enumerate() {
                let Some(mut state) = starts[bi].clone() else {
                    continue;
                };
                for inst in &b.insts {
                    step(func, &slot_of, inst, &mut state);
                }
                for t in b.end.each_target() {
                    let out = passed(func, &slot_of, &state, t);
                    match &mut starts[t.block.0 as usize] {
                        Some(at) => changed |= at.keep_common(&out),
                        at @ None => {
                            *at = Some(out);
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        // What is known at each list instruction, and the facts relied on, by slot.
        let mut known = HashMap::new();
        let mut relied: HashSet<(u32, Relied)> = HashSet::new();
        let in_loops = in_loops(func);
        for (bi, b) in func.blocks.iter().enumerate() {
            let mut state = (starts[bi].clone()).expect("every block is reached from the entry");
            for (ii, inst) in b.insts.iter().enumerate() {
                let Some((slot, mut k)) = step(func, &slot_of, inst, &mut state) else {
                    continue;
                };
                if !everywhere && !in_loops[bi] {
                    k = Known {
                        after: k.after,
                        ..Known::default()
                    };
                }
                let op = list_op(func, inst).expect("`step` found a list instruction");
                if k.kind {
                    relied.insert((slot, Relied::Kind));
                }
                if k.unique {
                    relied.insert((slot, Relied::Unique));
                }
                if let Some(i) = op.index {
                    if k.inside {
                        relied.insert((slot, Relied::Inside(i)));
                    }
                    if k.taken {
                        relied.insert((slot, Relied::Taken(i)));
                    }
                }
                known.insert((bi as u32, ii as u32), (slot, k));
            }
        }
        let known = (known.into_iter())
            .map(|(at, (slot, mut k))| {
                let has = |r: Relied| relied.contains(&(slot, r));
                let after = &mut k.after;
                after.taken = after.taken.filter(|&i| has(Relied::Taken(i)));
                if !has(Relied::Kind) && after.taken.is_none() {
                    after.kind = None;
                }
                after.unique &= has(Relied::Unique);
                let taken = after.taken;
                (after.inside).retain(|&i| has(Relied::Inside(i)) || taken == Some(i));
                debug_assert!(after.settled(), "{after:?}");
                (at, k)
            })
            .collect();
        let relied_at = (starts.iter())
            .map(|state| {
                let state = state.as_ref().expect("every block is reached");
                state.0.iter().any(|(slot, f)| {
                    let has = |r: Relied| relied.contains(&(*slot, r));
                    f.kind.is_some() && has(Relied::Kind)
                        || f.unique && has(Relied::Unique)
                        || f.inside.iter().any(|&i| has(Relied::Inside(i)))
                        || f.taken.is_some_and(|i| has(Relied::Taken(i)))
                })
            })
            .collect();
        Facts { known, relied_at }
    }
}

/// By block: whether the block is in a loop, found from the order of the blocks as
/// `regs::loops` finds one: a block that a block at or after it jumps to starts a loop,
/// which holds the blocks from it to the last block that jumps to it. A block that `own`
/// added at the end for one side of a branch, and that jumps back to the start of a
/// loop, makes that loop reach to the end, so the blocks after the loop count as in it:
/// their instructions then rely on facts as those of a loop do, which is right, and
/// only costs the copy of the code after them.
fn in_loops(func: &Func) -> Vec<bool> {
    let mut out = vec![false; func.blocks.len()];
    for (from, b) in func.blocks.iter().enumerate() {
        for t in b.end.each_target() {
            let to = t.block.0 as usize;
            if to <= from {
                out[to..=from].fill(true);
            }
        }
    }
    out
}

/// Changes `state`, the facts where `inst` starts, to the facts after it. For a list
/// instruction whose list is in an owned slot, returns the slot and what is known where
/// the instruction starts, with every fact of the slot after it in `Known::after`.
fn step(
    func: &Func,
    slot_of: &dyn Fn(Val) -> Option<u32>,
    inst: &Inst,
    state: &mut State,
) -> Option<(u32, Known)> {
    let op = list_op(func, inst);
    // The list instruction's list and its slot, when the facts of that slot are kept:
    // the list is an owned value and no other operand of the instruction is that value.
    let mut uses = 0;
    inst.op
        .each_operand(|v, _| uses += (Some(v) == op.map(|o| o.list)) as u32);
    let mut kept = op
        .filter(|_| uses == 1)
        .and_then(|o| Some((o, slot_of(o.list)?)));
    let mut known = Known::default();
    if let Some((o, slot)) = kept
        && let Some(f) = state.get(slot)
    {
        known.kind = o.kind.is_some() && f.kind == o.kind;
        known.unique = f.unique && !matches!(o.access, Access::Len | Access::Read);
        known.inside = o.index.is_some_and(|i| f.inside.contains(&i));
        known.taken = o.access == Access::Put && o.index.is_some() && f.taken == o.index;
    }
    // Every other use of an owned value ends the facts of its slot.
    inst.op.each_operand(|v, _| {
        if kept.is_none_or(|(o, _)| o.list != v)
            && let Some(slot) = slot_of(v)
        {
            state.clear(slot);
        }
    });
    if let Some(d) = inst.dst {
        match slot_of(d) {
            // The same list in the same slot.
            Some(to)
                if kept.is_some_and(|(_, at)| at == to) && regs::in_place(&inst.op).is_some() => {}
            // A new value in the slot. A list that moved here from its own slot is not
            // followed: the facts of both slots end.
            Some(to) => {
                state.clear(to);
                if regs::in_place(&inst.op).is_some()
                    && let Some((_, at)) = kept.take()
                {
                    state.clear(at);
                }
            }
            None => state.forget(d),
        }
    }
    let (o, slot) = kept?;
    if o.access != Access::Len {
        let f = state.slot(slot);
        f.kind = o.kind;
        if let Some(i) = o.index {
            f.add_inside(i);
        }
        match o.access {
            Access::Len | Access::Read => {}
            Access::Set | Access::Put => {
                f.unique = true;
                f.taken = None;
            }
            Access::Take => {
                f.unique = true;
                f.taken = o.index;
            }
            Access::Push => {
                f.unique = true;
                f.taken = None;
                f.inside.clear();
            }
        }
    }
    known.after = state.get(slot).cloned().unwrap_or_default();
    debug_assert!(known.after.settled(), "{:?}", known.after);
    Some((slot, known))
}

/// The facts at the start of the block of `t` when the jump `t` is taken with the facts
/// `state`: a jump that moves an owned value from one slot to another ends the facts of
/// both, and the block's parameters are defined, which ends the facts that name them.
fn passed(func: &Func, slot_of: &dyn Fn(Val) -> Option<u32>, state: &State, t: &Target) -> State {
    let mut out = state.clone();
    let params = &func.blocks[t.block.0 as usize].params;
    for (&a, &p) in t.args.iter().zip(params) {
        match (slot_of(a), slot_of(p)) {
            (Some(from), Some(to)) if from == to => {}
            (from, to) => {
                for slot in [from, to].into_iter().flatten() {
                    out.clear(slot);
                }
            }
        }
        out.forget(p);
    }
    out
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::store::Workspace;

    thread_local! {
        /// Whether `Facts::of` lets every instruction rely on a fact, in a loop or not,
        /// on this thread: a test of the facts, or of the code that relies on them, sets
        /// it to try an instruction in a function of one block, where the form is short
        /// enough to write by hand. Code outside tests has no such switch.
        pub static EVERYWHERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// What is known at each list instruction of function `name` of the module body
    /// `src`, in the order of the form: the instruction's name, then `k` for the kind,
    /// `u` for one reference, `i` for the index, and `t` for the taken element, each `-`
    /// when it is not known; and whether some instruction relies on a fact.
    fn known(src: &str, name: &str) -> (Vec<String>, bool) {
        let text = format!("module t\n\ntype P = record {{\n  n: I64\n}}\n\n{src}");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
        let id = ws
            .lookup("t", name)
            .expect("the module defines the function");
        let f = ws.typed(id).expect("the function has a typed form");
        let facts = Facts::relied(f, &regs::assign(f), true);
        let mut out = Vec::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            for (ii, inst) in b.insts.iter().enumerate() {
                let Some(k) = facts.known(bi, ii) else {
                    continue;
                };
                let op = match inst.op {
                    Op::ListLen { .. } => "len",
                    Op::ListGet { .. } => "get",
                    Op::Index { .. } => "index",
                    Op::Borrow { .. } => "borrow",
                    Op::ListSet { .. } => "set",
                    Op::ListTakeAt { .. } => "take",
                    Op::ListPutAt { .. } => "put",
                    Op::ListPush { .. } => "push",
                    _ => unreachable!("only a list instruction has facts"),
                };
                let flag = |known: bool, c: char| if known { c } else { '-' };
                let flags: String = [
                    flag(k.kind, 'k'),
                    flag(k.unique, 'u'),
                    flag(k.inside, 'i'),
                    flag(k.taken, 't'),
                ]
                .iter()
                .collect();
                out.push(format!("{op}:{flags}"));
            }
        }
        (out, facts.relied_on())
    }

    #[test]
    fn a_fact_is_known_after_the_instruction_that_tested_it() {
        let (found, relied) = known(
            "function f(xs: List<I64>, i: I64, j: I64) -> List<I64> {
  const a = xs[i]
  const b = xs[i]
  const c = xs[j]
  var ys = list_set<I64>(xs, i, a + b + c)
  ys = list_set<I64>(ys, j, 0)
  return list_push<I64>(ys, ys[i])
}
",
            "f",
        );
        // The first read tests the kind and `i`; the second tests nothing; the third
        // tests `j`. The first set tests the count; the second tests nothing. The read
        // after them still knows `i`, and the push knows the kind and the count.
        let expected = [
            "get:----",
            "get:k-i-",
            "get:k---",
            "set:k-i-",
            "set:kui-",
            "get:k-i-",
            "push:ku--",
        ];
        assert_eq!(found, expected);
        assert!(relied);
        // One list instruction, and two on two lists: no fact is relied on.
        let (found, relied) = known(
            "function f(xs: List<I64>, ys: List<I64>, i: I64) -> List<I64> {
  return list_set<I64>(xs, i, 0 - ys[i])
}
",
            "f",
        );
        assert!(found.iter().all(|k| k.ends_with("----")), "{found:?}");
        assert!(!relied);
    }

    #[test]
    fn a_fact_ends_at_a_copy_a_push_and_a_call() {
        let (found, _) = known(
            "function f(xs: List<I64>, i: I64) -> I64 {
  var ys = list_set<I64>(xs, i, 1)
  const kept = ys
  const a = ys[i]
  ys = list_push<I64>(ys, a)
  const b = ys[i]
  const n = list_length<I64>(list_concat<I64>([], ys))
  const c = ys[i]
  ys = list_set<I64>(ys, i, c)
  return a + b + c + n + list_length<I64>(kept) + list_length<I64>(ys)
}
",
            "f",
        );
        // The form copies the list for `kept` where the push takes it, so the read before
        // the push still knows the kind and the index from the set, and the push, after
        // the copy, tests the kind and the count again. The push ends the index: the
        // read after it tests it. The call that reads the list ends every fact: the read
        // after it tests the kind and the index, and the set the count. The lengths are
        // those of the result of `list_concat`, of `kept`, and of the list.
        let expected = [
            "set:----",
            "get:k-i-",
            "push:----",
            "get:k---",
            "len:----",
            "get:----",
            "set:k-i-",
            "len:----",
            "len:----",
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn a_fact_is_known_at_the_top_of_a_loop_only_when_the_loop_is_entered_with_it() {
        let (found, _) = known(
            "function f(xs: List<I64>, n: I64, k: I64) -> List<I64> {
  var ys = xs
  var i = 0
  var t = 0
  while i < n {
    t = t + ys[i]
    t = t + ys[k]
    i = i + 1
  }
  ys = list_set<I64>(ys, k, t)
  i = 0
  while i < n {
    t = t + ys[k]
    ys = list_set<I64>(ys, k, t)
    t = t + ys[i]
    i = i + 1
  }
  return ys
}
",
            "f",
        );
        // The first loop is entered with no fact: its first read tests everything in
        // every pass, and its second knows the kind from the first. Nothing is known
        // after it, where a run with no pass arrives too. The second loop is entered
        // with the kind, the count, and `k` from the set before it, and every pass
        // keeps them, so its read of `k` and its set test nothing; `i` is another
        // number in each pass.
        let expected = [
            "get:----", "get:k---", "set:----", "get:k-i-", "set:kui-", "get:k---",
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn a_fact_is_known_after_a_join_only_when_every_side_has_it() {
        let (found, _) = known(
            "function f(xs: List<I64>, i: I64, j: I64, c: Bool) -> List<I64> {
  var ys = list_set<I64>(xs, 0, 1)
  var t = 0
  if c {
    t = ys[i]
  }
  t = t + ys[i]
  if c {
    t = t + ys[j]
  } else {
    t = t - ys[j]
  }
  t = t + ys[j]
  var kept: List<I64> = []
  if c {
    kept = ys
  }
  ys = list_set<I64>(ys, j, t)
  return list_concat<I64>(ys, kept)
}
",
            "f",
        );
        // One side of the first `if` reads `i`: the read after it tests `i`. Both sides
        // of the second read `j`: the read after it does not. One side of the third
        // copies the list: the set after it tests the kind, the count, and the index.
        let expected = [
            "set:----", "get:k---", "get:k---", "get:k---", "get:k---", "get:k-i-", "set:----",
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn a_put_after_a_take_at_the_same_index_knows_the_element_is_taken() {
        let (found, _) = known(
            "function f(xs: List<P>, i: I64, j: I64) -> List<P> {
  var ys = list_update<P>(xs, i, fn(q: P) -> P { return P { ..q, n: q.n + 1 } })
  ys = list_update<P>(ys, j, fn(q: P) -> P { return P { ..q, n: q.n + 1 } })
  const a = ys[j]
  return list_set<P>(ys, i, a)
}
",
            "f",
        );
        // The first take tests everything, and its put nothing: the element is the
        // `Unit` the take left. The second take tests its index. The read after the
        // second put knows `j`, and the set knows `i` still.
        let expected = [
            "take:----",
            "put:kuit",
            "take:ku--",
            "put:kuit",
            "index:k-i-",
            "set:kui-",
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn only_an_instruction_in_a_loop_relies_on_a_fact() {
        let (ws, _) = Workspace::build(
            vec![(
                "t.rift".into(),
                "module t

function f(xs: List<I64>, n: I64, k: I64) -> List<I64> {
  var ys = list_set<I64>(xs, k, 1)
  var t = ys[k] + ys[k]
  var i = 0
  while i < n {
    t = t + ys[k] + ys[k]
    i = i + 1
  }
  return list_set<I64>(ys, k, t + ys[k])
}
"
                .into(),
            )],
            1,
        );
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        let facts = Facts::of(f, &regs::assign(f));
        let relies = |k: &Known| k.kind || k.unique || k.inside || k.taken;
        let mut found = Vec::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            for ii in 0..b.insts.len() {
                if let Some(k) = facts.known(bi, ii) {
                    found.push((in_loops(f)[bi], relies(k)));
                }
            }
        }
        // The set and the two reads before the loop, the two reads in it, and the read
        // and the set after it. The kind, the count, and `k` are known from the first
        // set on, and only the reads in the loop rely on them.
        let expected = [
            (false, false),
            (false, false),
            (false, false),
            (true, true),
            (true, true),
            (false, false),
            (false, false),
        ];
        assert_eq!(found, expected);
        assert!(facts.relied_on());
    }
}
