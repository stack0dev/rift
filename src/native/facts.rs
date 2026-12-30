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
//! - `ListLen`, `BytesLen`, and `BytesRead` read the header, and `BytesRead` some bytes
//!   after it, and write nothing.
//! - `ListGet`, `Index`, and a `Borrow` of an element read the header and one element.
//!   Their fast path tested the kind and the index. `BytesGet` tests only the index: a
//!   `Bytes` has one kind, or is the empty header, whose length is 0.
//! - `ListSet`, `ListTakeAt`, and `ListPutAt` write one element in place after testing
//!   the kind, the count, and the index. The kind, the count, and the length are as
//!   before. A write ends `taken`: the element is no longer known to be `Unit`, and two
//!   values may be one index. `ListTakeAt` then makes `taken` for its own index.
//! - `ElementUpdate` tests the same and writes the numbers of a record in the list. It
//!   writes nothing of the list itself, and is taken as a set.
//! - `ListPush` and `BytesPush` store one element and add one to the length after testing
//!   the kind, the count, and the room. The kind and the count stay the same. Each index in
//!   `inside` is still valid because the length increased. As for a set, clear `taken`.
//!
//! The result of `ListSet`, `ListPutAt`, `ElementUpdate`, and `ListPush` is the same list.
//! When it has the operand's slot, the facts stay; when it has another slot, the facts of
//! both end.
//!
//! Borrowed values. A list or a `Bytes` that the function borrows, a parameter or an
//! `Op::Borrow`, has facts too, under a slot number of its own (`lent_slot`). The borrow
//! rule (`src/tir/mod.rs`) makes them simple: from the definition of a borrowed value to
//! its last use its holder is neither taken nor written in place, and the instructions
//! that use it only read it. So the value names one allocation that does not change, and
//! no use of it, in a call or anywhere else, ends its facts. They end where the value is
//! defined, and at the start of a block where it is not live (`starts`), since the
//! registers that hold it may hold another value there. A borrowed value never has
//! `unique` or `taken`: nothing writes it.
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
//! at its top only when it is also known where the loop is entered, or when the code
//! makes it on the way in.
//!
//! Facts made on the way into a loop (plan 103). A loop whose first pass tests a list's
//! kind and count tests them again in every pass, though every pass keeps them. So for
//! a loop with one place between the test at its top and its body (`regs::Entered`),
//! the code makes, at that place, the facts that the instructions at the start of the
//! body need: the kind of each list they read or write, and one reference for each
//! list they write (`wanted`). The runtime may copy or allocate there for an
//! instruction only when every instruction of the body's block before it goes on to the
//! next (`goes_on`), so that a first pass always reaches it and what is made for it is
//! not made for nothing. For any other instruction of that block, one that comes after
//! an instruction that can stop the program, the way in makes the tests alone
//! (`Make::can_ready`): a list that fails one runs the pass in the second copy, which
//! no program can see. A loop that calls a function makes none: the tests are a small
//! part of such a pass, and the second copy of the loop would hold the call. A fact is
//! made only when every pass keeps it to the next: taken as made, it must be known again after
//! each jump back (`not_kept`). The body is then reached only from the way in, which
//! made the fact, and from the end of a pass, which kept it.
//!
//! A fact is made only when the instruction it is for relies on it where it runs
//! (`not_used`): an instruction before it in the body can end the facts of the slot,
//! and a copy made on the way in for a list that a `Dup` then shares again would be
//! made a second time by the instruction.
//!
//! The way in tests the kind byte and the count as the instruction would
//! (`typed::FnGen::enter`). A list that fails calls `rt_list_ready`, which copies a
//! shared list of the kind, and gives the empty list an allocation of a flat kind
//! before a push, as the instruction's own runtime call would have done in the first
//! pass. It is called only when that instruction is sure to run and to do the same:
//! as many steps are left as the body counts before it, and its index, when it has
//! one, is inside the list (`typed::Cold::Ready`). Else the pass runs in the second
//! copy, where the instruction's own call copies, or stops the program with nothing
//! copied. Its comment in `typed_rt.rs` says why no program can see the difference. No function is trusted
//! to have made a fact: the tests are made again after the call. A list that cannot be
//! made ready, one of another kind, or the empty list where the kind is that of
//! values, runs the pass in the second copy of the code, and the end of each such pass
//! tests again what the first copy relies on at the start of the body
//! (`typed::Cold::Reenter`), so the loop goes on in the first copy from the pass after
//! the one that made the list usable.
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
//! on a fact has no second copy. A fact counts as relied on at a place only when an
//! instruction that relies on a fact of the same slot can run after it (plan 103): a
//! slow path after the last such instruction tests nothing, and a block from which none
//! can run is free.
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
//! A list in registers (plan 103). A loop with one place on the way in can also keep
//! the address of the first element of a list and its length in registers
//! (`Wish`, `regs::keep_lists`), when nothing in the loop ends the facts of the list's
//! slot, and for the length when nothing in the loop pushes to the list. The way in
//! loads them, an instruction of the loop reads them in place of the slot and the
//! header, and every runtime call that can have written the slot loads them again.
//! The blocks of such a loop after its header are not free: the second copy comes back
//! to the loop only where the registers are loaded.
//!
//! A `ListGet` whose list is known to have its kind, and a `ListSet` of a number whose
//! list is known to have its kind and one reference, have one test left, that of the
//! index. Their runtime call only stops the program (`only_stops`), so the steps
//! around them can be counted together (`typed::FnGen::counts_on`).
//!
//! Only an instruction in a loop relies on a fact (`in_loops`). A test left out of code
//! that runs once saves a few instructions once, and costs the second copy of the code
//! after it; in a loop it saves them in every pass. An instruction outside every loop
//! makes every test, and still makes its facts for the loops after it.
//!
//! In a debug build each instruction still calls `rt_check_list`, which tests the kind,
//! the count, the index, and for a put after a take the `Unit`, through `Items`' own
//! interface, whether or not the inline test was left out.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::regs::{self, Entered};
use crate::compile::Arith;
use crate::tir::{Func, Inst, Kind, Liveness, Op, Part, Target, Val};
use crate::value::layout;

/// The most values the `inside` facts of one slot name. The oldest is forgotten first,
/// but for the index of `taken`.
const MOST_INSIDE: usize = 4;
const _: () = assert!(MOST_INSIDE >= 2);

/// Marks the slot number of a borrowed value (`lent_slot`).
const LENT: u32 = 1 << 31;

/// The number that the facts of borrowed value `v` are kept under, apart from the number
/// of every owned slot.
pub fn lent_slot(v: Val) -> u32 {
    debug_assert!(v.0 < LENT);
    v.0 | LENT
}

/// The borrowed value whose facts are kept under `slot`, or `None` for an owned slot.
pub fn lent(slot: u32) -> Option<Val> {
    (slot & LENT != 0).then_some(Val(slot & !LENT))
}

/// The facts about the list in one owned slot, or about one borrowed list (the module's
/// comment).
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

    /// Leaves one fact, that the list in `slot` has one reference.
    fn mark(&mut self, slot: u32) {
        self.0.clear();
        self.slot(slot).unique = true;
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
    /// `ListLen` and `BytesLen`.
    Len,
    /// `BytesRead`: more than one byte from an index on.
    Span,
    /// `ListGet`, `Index`, `BytesGet`, and a `Borrow` of an element.
    Read,
    /// `ListSet`.
    Set,
    /// `ListTakeAt`.
    Take,
    /// `ListPutAt`.
    Put,
    /// `ListPush` and `BytesPush`.
    Push,
}

impl Access {
    /// Whether the instruction writes the list, for which it needs one reference.
    fn writes(self) -> bool {
        !matches!(self, Access::Len | Access::Span | Access::Read)
    }
}

/// An instruction that keeps the facts of its list's slot: its list, how it uses it,
/// the kind byte its fast path needs (none for `ListLen` and the reads of a `Bytes`), and
/// its index.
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
        Op::ListLen { list } | Op::BytesLen { bytes: list } => (*list, Access::Len, None, None),
        Op::BytesRead { bytes, .. } => (*bytes, Access::Span, None, None),
        Op::BytesGet { bytes, index } => (*bytes, Access::Read, None, Some(*index)),
        Op::BytesPush { bytes, .. } => (*bytes, Access::Push, Some(layout::KIND_BYTES), None),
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
        Op::ElementUpdate { list, index, .. } => (*list, Access::Set, values, Some(*index)),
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
    /// function that can run after it relies on. The fast path makes or keeps each. The slow path tests each
    /// after its runtime call, and goes to the code made with no facts when one does not
    /// hold. With `taken`, the kind and the index of `taken` are here too
    /// (`SlotFacts::settled`), since the test of `taken` reads the element.
    pub after: SlotFacts,
}

/// The facts of a function, for its code generator: `Known` by block and instruction, for
/// each list instruction whose list is in an owned slot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    known: HashMap<(u32, u32), Known>,
    /// By block: whether some fact known at its start is relied on by an instruction of
    /// the function. Empty when no fact is.
    relied_at: Vec<bool>,
    /// The loops with one place on the way in (`regs::Entered`), each with what the code
    /// does there (plan 103).
    entries: Vec<Entry>,
    /// The lists that loops could keep in registers, the widest loop first.
    wishes: Vec<Wish>,
}

/// A list that a loop could keep in registers (plan 103): the list in the owned slot
/// `slot`, through the loop `at`. `base` says that an instruction of the loop reads or
/// writes its elements where they start, and `len` that one reads its length and none
/// changes it.
///
/// Why the registers stay right through the loop. The slot holds a list where the body
/// starts: a value of the slot is live there, and it is the list of a list instruction
/// of the loop, or passed on to one. No instruction of the loop's blocks and no jump
/// between them ends the facts of the slot (`disturbed`): each one that names the slot
/// is an instruction of the closed list on the list in it, which leaves the list in
/// the slot. So the slot's word changes only where a runtime call of such an
/// instruction, or of the way into a loop, writes a list there, and the code loads
/// the registers again after each such call that comes back
/// (`typed::FnGen::reloads`). The allocation is not moved or freed by another holder:
/// the slot holds one of its references. Its length changes only through the one
/// handle of a list with one reference, which is this slot's, by a `ListPush`: a loop
/// with a push of the list keeps no length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wish {
    pub at: Entered,
    pub slot: u32,
    pub base: bool,
    pub len: bool,
}

/// A fact that the code makes about the list in the owned slot `slot` on the way into a
/// loop (plan 103, the module's comment): that it has kind `kind`, when `test_kind`, and
/// one reference, when `test_unique`. `extra` is the room the runtime function makes
/// when it copies the list: 1 where the instruction that needs the fact is a `ListPush`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Make {
    pub slot: u32,
    pub kind: u8,
    pub test_kind: bool,
    pub test_unique: bool,
    /// Whether the way in may call `rt_list_ready` to copy a shared list (true for a
    /// push and for an indexed write whose index is live at the start of the body or
    /// constant; false for a computed index, where a shared list goes straight to the
    /// second copy with no call and no early allocation, plan 111; false too for a
    /// read, for a borrowed list, and for an instruction after one that can stop).
    pub can_ready: bool,
    pub extra: u8,
    /// The index operand of the instruction that needs the fact, when it has one: the
    /// way in copies or allocates nothing unless that index is inside the list, since
    /// the instruction stops for an index outside it before it copies. The value is
    /// live where the body starts or is a constant, so the way in can read it.
    pub index: Option<Val>,
    /// The `Step`s of the body's block before that instruction: the way in copies or
    /// allocates nothing unless as many steps are left, since a run can end at a `Step`
    /// that finds none.
    pub steps: u32,
    /// The `Enter`s of the body's block before that instruction: the way in copies or
    /// allocates nothing unless as many calls may still nest, since the program stops at
    /// an `Enter` that finds none.
    pub enters: u32,
}

/// What the code does on the way into a loop: the facts it makes there, and the facts
/// known where the body starts that some instruction relies on, by slot, which the code
/// tests when it comes to the body from the code made with no facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub at: Entered,
    pub makes: Vec<Make>,
    pub known: Vec<(u32, SlotFacts)>,
    /// Whether the loop keeps a list in registers (`Facts::keep`).
    pub kept: bool,
}

/// A fact that the instructions at the start of a loop's body need of the list in a
/// slot, which the code could make on the way in: the loop, by its place in the list of
/// `regs::entered`, the slot, the kind, whether one reference is needed, and the room
/// (`Make::extra`).
#[derive(Clone, Copy, Debug)]
struct Wanted {
    at: usize,
    slot: u32,
    kind: u8,
    unique: bool,
    can_ready: bool,
    extra: u8,
    /// The index in the body's block of the instruction that needs the fact.
    inst: usize,
    /// The first instruction of the block that reads the list, when `inst` is a write
    /// after it: the kind is made for that one when the one reference cannot be.
    read: Option<usize>,
    /// That instruction's index operand, and the `Step`s and `Enter`s of the block
    /// before it (`Make::index`, `Make::steps`, `Make::enters`).
    index: Option<Val>,
    steps: u32,
    enters: u32,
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
    /// fact known there is one that an instruction that can run from there on relies
    /// on. The code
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

    /// What the code does on the way into the loop whose header is block `header`, when
    /// it makes a fact or loads a register there.
    pub fn entry(&self, header: usize) -> Option<&Entry> {
        self.entries().find(|e| e.at.header == header)
    }

    /// The loops that the code makes facts or loads registers for on the way in.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        (self.entries.iter()).filter(|e| e.kept || !e.makes.is_empty())
    }

    /// Whether the runtime call of `op`, instruction `inst` of block `block` of `func`,
    /// can only stop the program: a `ListGet` whose list is known to have its kind, and
    /// a `ListSet` of a number or a `Bool` whose list is known to have its kind and one
    /// reference. The only test left in such an instruction is that of its index.
    pub fn only_stops(&self, func: &Func, block: usize, inst: usize, op: &Op) -> bool {
        self.known(block, inst).is_some_and(|k| match op {
            Op::ListGet { .. } => k.kind,
            Op::ListSet { value, .. } => k.kind && k.unique && func.kind(*value) != Kind::Value,
            _ => false,
        })
    }

    /// The lists that loops could keep in registers, the widest loop first.
    pub fn wishes(&self) -> &[Wish] {
        &self.wishes
    }

    /// Notes that the loop with header `header` keeps a list in registers. The code
    /// made with facts then relies on those registers in every block of the loop
    /// after the header, so none of them is `free`: the code made with no facts comes
    /// back to the loop only through the way in, at the header, or through
    /// `Cold::Reenter`, at the body, and both load the registers.
    pub fn keep(&mut self, header: usize) {
        let entry = (self.entries.iter_mut()).find(|e| e.at.header == header);
        let entry = entry.expect("a loop that keeps a list has one place on the way in");
        entry.kept = true;
        if self.relied_at.is_empty() {
            self.relied_at = vec![false; entry.at.last + 1];
        }
        self.relied_at[entry.at.body..=entry.at.last].fill(true);
    }

    /// The facts of `func`, whose owned values live in the slots `slot_of` gives and
    /// whose live values are `live`. Only an instruction in a loop relies on one.
    pub fn of(func: &Func, slot_of: &dyn Fn(Val) -> Option<u32>, live: &Liveness) -> Facts {
        #[cfg(test)]
        let everywhere = tests::EVERYWHERE.get();
        #[cfg(not(test))]
        let everywhere = false;
        Facts::relied(func, slot_of, live, everywhere)
    }

    /// `of`, where every instruction relies on the facts known at it (`everywhere`), or
    /// only an instruction in a loop.
    fn relied(
        func: &Func,
        slot_of: &dyn Fn(Val) -> Option<u32>,
        live: &Liveness,
        everywhere: bool,
    ) -> Facts {
        // Without a list instruction on an owned slot, there is no fact.
        let tracked = (func.blocks.iter().flat_map(|b| &b.insts))
            .any(|i| list_op(func, i).is_some_and(|o| slot_of(o.list).is_some()));
        if !tracked {
            return Facts::default();
        }
        // Outside loops the generator keeps all checks. Avoid the data-flow
        // analysis entirely when no instruction can use its result.
        let in_loops = in_loops(func);
        if !everywhere && !in_loops.iter().any(|&inside| inside) {
            return Facts::default();
        }
        // The facts made on the way into loops (the module's comment). Each is taken as
        // made, the facts are worked out, and those that some pass does not keep to the
        // next are given up, until all that are left are kept. To give one up only ends
        // facts, so the others found with it would be found again without it.
        let loops = regs::entered(func);
        let mut wanted = wanted(func, slot_of, live, &loops);
        let starts = loop {
            let starts = starts(func, slot_of, live, &loops, &wanted);
            let mut found = not_kept(func, slot_of, &loops, &wanted, &starts);
            if found.is_empty() {
                found = not_used(func, slot_of, &loops, &wanted, &starts);
            }
            if found.is_empty() {
                break starts;
            }
            // From the last, so that the places of the others in `wanted` stay.
            for (at, kind_kept) in found.into_iter().rev() {
                // A list whose kind every pass keeps, but not its one reference, still
                // has its kind made on the way in, for the instructions that read it.
                // So does one that an instruction before the write reads
                // (`Wanted::read`).
                let w = &mut wanted[at];
                let read = w.read.take();
                if w.unique && (kind_kept || read.is_some()) {
                    w.unique = false;
                    w.inst = read.unwrap_or(w.inst);
                } else {
                    wanted.remove(at);
                }
            }
        };
        // What is known at each list instruction, and the facts relied on, by slot.
        let mut known = HashMap::new();
        let mut relied: HashSet<(u32, Relied)> = HashSet::new();
        // By slot, and block where one is: the last instruction that relies on a fact.
        let mut reliers: BTreeMap<u32, HashMap<usize, usize>> = BTreeMap::new();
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
                if k.kind || k.unique || k.inside || k.taken {
                    reliers.entry(slot).or_default().insert(bi, ii);
                }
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
        // A fact of a slot matters at a place only when an instruction that relies on a
        // fact of that slot can run after it: by slot and block, whether such an
        // instruction is in a block that one jump or more from the block leads to.
        let mut before: Vec<Vec<usize>> = vec![Vec::new(); func.blocks.len()];
        for (bi, b) in func.blocks.iter().enumerate() {
            for t in b.end.each_target() {
                before[t.block.0 as usize].push(bi);
            }
        }
        let ahead: HashMap<u32, Vec<bool>> = (reliers.iter())
            .map(|(&slot, last)| {
                let mut ahead = vec![false; func.blocks.len()];
                let mut reached: Vec<usize> = last.keys().copied().collect();
                while let Some(to) = reached.pop() {
                    for &from in &before[to] {
                        if !std::mem::replace(&mut ahead[from], true) {
                            reached.push(from);
                        }
                    }
                }
                (slot, ahead)
            })
            .collect();
        // Whether an instruction that relies on a fact of `slot` can run after
        // instruction `after` of block `bi`, or after the start of the block.
        let relies_later = |slot: u32, bi: usize, after: Option<usize>| {
            let last = reliers.get(&slot).and_then(|of| of.get(&bi));
            last.is_some_and(|&last| after.is_none_or(|ii| last > ii))
                || ahead.get(&slot).is_some_and(|a| a[bi])
        };
        let known = (known.into_iter())
            .map(|(at, (slot, mut k))| {
                if relies_later(slot, at.0 as usize, Some(at.1 as usize)) {
                    only_relied(&mut k.after, &|r| relied.contains(&(slot, r)));
                } else {
                    k.after = SlotFacts::default();
                }
                (at, k)
            })
            .collect();
        // The facts known where block `bi` starts in `state` that an instruction that
        // can run from there on relies on, by slot.
        let relied_in = |bi: usize, state: &State| -> Vec<(u32, SlotFacts)> {
            let mut out = Vec::new();
            for (slot, f) in &state.0 {
                let mut f = f.clone();
                only_relied(&mut f, &|r| relied.contains(&(*slot, r)));
                if !f.is_empty() && relies_later(*slot, bi, None) {
                    out.push((*slot, f));
                }
            }
            out
        };
        let reached = |bi: usize| starts[bi].as_ref().expect("every block is reached");
        let relied_at = (0..starts.len())
            .map(|bi| !relied_in(bi, reached(bi)).is_empty())
            .collect();
        // What the code tests on the way into each loop: what is wanted and not known
        // already where the header ends.
        let mut entries: Vec<Entry> = Vec::new();
        for (at, l) in loops.iter().enumerate() {
            let mut state = reached(l.header).clone();
            for inst in &func.blocks[l.header].insts {
                step(func, slot_of, inst, &mut state);
            }
            let makes: Vec<Make> = (wanted.iter().filter(|w| w.at == at))
                .map(|w| {
                    let f = state.get(w.slot);
                    Make {
                        slot: w.slot,
                        kind: w.kind,
                        test_kind: f.is_none_or(|f| f.kind != Some(w.kind)),
                        test_unique: w.unique && f.is_none_or(|f| !f.unique),
                        can_ready: w.can_ready,
                        extra: w.extra,
                        index: w.index,
                        steps: w.steps,
                        enters: w.enters,
                    }
                })
                .filter(|m| m.test_kind || m.test_unique)
                .collect();
            entries.push(Entry {
                at: *l,
                makes,
                known: relied_in(l.body, reached(l.body)),
                kept: false,
            });
        }
        Facts {
            known,
            relied_at,
            entries,
            wishes: wishes(func, slot_of, live, &loops),
        }
    }
}

/// Keeps of `f` only the facts that some instruction relies on (`has`). With `taken`,
/// the kind and the index of `taken` stay too (`SlotFacts::settled`), since the test of
/// `taken` reads the element.
fn only_relied(f: &mut SlotFacts, has: &dyn Fn(Relied) -> bool) {
    f.taken = f.taken.filter(|&i| has(Relied::Taken(i)));
    if !has(Relied::Kind) && f.taken.is_none() {
        f.kind = None;
    }
    f.unique &= has(Relied::Unique);
    let taken = f.taken;
    (f.inside).retain(|&i| has(Relied::Inside(i)) || taken == Some(i));
    debug_assert!(f.settled(), "{f:?}");
}

/// The facts at the start of each block of `func`, with each fact of `wanted` taken as
/// made on the way into its loop: where the header of the loop goes to its body.
fn starts(
    func: &Func,
    slot_of: &dyn Fn(Val) -> Option<u32>,
    live: &Liveness,
    loops: &[Entered],
    wanted: &[Wanted],
) -> Vec<Option<State>> {
    // `None` is every fact, for a block that no jump has reached yet.
    let mut starts: Vec<Option<State>> = vec![None; func.blocks.len()];
    starts[0] = Some(State::default());
    // The blocks whose start changed since their instructions were read.
    let mut stale = vec![false; func.blocks.len()];
    stale[0] = true;
    while stale.contains(&true) {
        for (bi, b) in func.blocks.iter().enumerate() {
            if !std::mem::take(&mut stale[bi]) {
                continue;
            }
            let mut state = starts[bi].clone().expect("a jump reached the block");
            for inst in &b.insts {
                step(func, slot_of, inst, &mut state);
            }
            for t in b.end.each_target() {
                let to = t.block.0 as usize;
                let mut out = passed(func, slot_of, &state, t);
                (out.0).retain(|e| lent(e.0).is_none_or(|v| live.live_in[to].contains(v)));
                for w in wanted {
                    let l = &loops[w.at];
                    if (l.header, l.body) == (bi, to) {
                        let f = out.slot(w.slot);
                        f.kind = Some(w.kind);
                        f.unique |= w.unique;
                    }
                }
                match &mut starts[to] {
                    Some(at) => stale[to] |= at.keep_common(&out),
                    at @ None => {
                        *at = Some(out);
                        stale[to] = true;
                    }
                }
            }
        }
    }
    starts
}

/// The facts of `wanted`, by place, that some pass of their loop does not keep to the
/// next, each with whether every pass keeps its kind: the fact must be known again after
/// each jump back and the instructions of the header that the jump is written with, where
/// the code goes to the body without the code that made the fact. `starts` are the
/// facts with every fact of `wanted` taken as made.
fn not_kept(
    func: &Func,
    slot_of: &dyn Fn(Val) -> Option<u32>,
    loops: &[Entered],
    wanted: &[Wanted],
    starts: &[Option<State>],
) -> Vec<(usize, bool)> {
    let mut found = Vec::new();
    let mut first = 0;
    for of_loop in wanted.chunk_by(|a, b| a.at == b.at) {
        let l = &loops[of_loop[0].at];
        // What is known where each jump back goes on to the body.
        let mut again: Vec<State> = Vec::new();
        for (s, b) in func.blocks.iter().enumerate().filter(|&(s, _)| l.holds(s)) {
            let mut back = (b.end.each_target())
                .filter(|t| t.block.0 as usize == l.header)
                .peekable();
            if back.peek().is_none() {
                continue;
            }
            let mut end = (starts[s].clone()).expect("every block is reached");
            for inst in &b.insts {
                step(func, slot_of, inst, &mut end);
            }
            for t in back {
                let mut state = passed(func, slot_of, &end, t);
                for inst in &func.blocks[l.header].insts {
                    step(func, slot_of, inst, &mut state);
                }
                again.push(state);
            }
        }
        for (at, w) in (first..).zip(of_loop) {
            let kept = |has: &dyn Fn(&SlotFacts) -> bool| {
                again.iter().all(|state| state.get(w.slot).is_some_and(has))
            };
            let kind = kept(&|f| f.kind == Some(w.kind));
            if !kind || w.unique && !kept(&|f| f.unique) {
                found.push((at, kind));
            }
        }
        first += of_loop.len();
    }
    found
}

/// The facts of `wanted`, by place, that the instruction each is made for does not rely on
/// where it runs, each with whether that instruction still relies on the kind. An
/// instruction of the body before it can end the facts of the slot: a `Dup` of the
/// list gives it a second reference, so a list that the way in copied to have one
/// reference would be copied again by the instruction, where one copy was made
/// before. A fact that its instruction does not rely on saves no test, so it is not
/// made, whatever ended it. `starts` are the facts with every fact of `wanted` taken
/// as made.
fn not_used(
    func: &Func,
    slot_of: &dyn Fn(Val) -> Option<u32>,
    loops: &[Entered],
    wanted: &[Wanted],
    starts: &[Option<State>],
) -> Vec<(usize, bool)> {
    let mut found = Vec::new();
    for (at, w) in wanted.iter().enumerate() {
        let body = loops[w.at].body;
        let mut state = (starts[body].clone()).expect("every block is reached");
        let insts = &func.blocks[body].insts;
        for inst in &insts[..w.inst] {
            step(func, slot_of, inst, &mut state);
        }
        let known = step(func, slot_of, &insts[w.inst], &mut state).map(|k| k.1);
        let kind = known.as_ref().is_some_and(|k| k.kind);
        let unique = known.as_ref().is_some_and(|k| k.unique);
        if !kind || w.unique && !unique {
            found.push((at, kind));
        }
    }
    found
}

/// The facts that the code could make on the way into each loop of `loops`: for the
/// list of each list instruction in the first block of the loop's body, its kind, and
/// one reference when an instruction of the block writes the list. The list is the
/// value that the slot holds where the body starts: one that is live there.
///
/// The way in may copy a shared list or allocate for the empty one (`Make::can_ready`)
/// only where it can tell that the instruction would do so itself: every instruction
/// of the block before it goes on to the next (`goes_on`), so the first pass reaches
/// it, and a push always copies a shared list, and an instruction with an index
/// does when the index is inside the list, which the way in can test when the index
/// is live where the body starts or is a constant (`Make::index`).
fn wanted(
    func: &Func,
    slot_of: &dyn Fn(Val) -> Option<u32>,
    live: &Liveness,
    loops: &[Entered],
) -> Vec<Wanted> {
    let mut out: Vec<Wanted> = Vec::new();
    let constants: HashSet<Val> = (func.blocks.iter().flat_map(|b| &b.insts))
        .filter(|i| matches!(i.op, Op::Const(crate::tir::Const::Int(_))))
        .filter_map(|i| i.dst)
        .collect();
    for (at, l) in loops.iter().enumerate() {
        // A loop that calls a function gains little from two tests fewer in a pass, and
        // would pay for them with a second copy of its blocks, the call included.
        let blocks = &func.blocks[l.header..=l.last];
        if (blocks.iter().flat_map(|b| &b.insts)).any(|i| calls_out(&i.op)) {
            continue;
        }
        let (mut steps, mut enters) = (0, 0);
        // Whether every instruction of the block so far goes on to the next.
        let mut sure = true;
        for (k, inst) in func.blocks[l.body].insts.iter().enumerate() {
            steps += matches!(inst.op, Op::Step) as u32;
            enters += matches!(inst.op, Op::Enter(_)) as u32;
            if let Some(o) = list_op(func, inst)
                && let Some(kind) = o.kind
                && let Some(slot) = slot_of(o.list)
                && live.live_in[l.body].contains(o.list)
            {
                let mut uses = 0;
                inst.op.each_operand(|v, _| uses += (v == o.list) as u32);
                let readable = |i: Val| live.live_in[l.body].contains(i) || constants.contains(&i);
                let writes = o.access.writes();
                let had = out.iter_mut().find(|w| (w.at, w.slot) == (at, slot));
                if let Some(w) = had {
                    // A write after a read of the list: one reference is tested too.
                    if uses == 1 && writes && !w.unique && w.kind == kind {
                        w.unique = true;
                        w.read = Some(std::mem::replace(&mut w.inst, k));
                    }
                } else if uses == 1 {
                    out.push(Wanted {
                        at,
                        slot,
                        kind,
                        unique: writes,
                        can_ready: sure && writes && o.index.is_none_or(readable),
                        extra: (o.access == Access::Push) as u8,
                        inst: k,
                        read: None,
                        index: o.index.filter(|&i| readable(i)),
                        steps,
                        enters,
                    });
                }
            }
            sure &= goes_on(&inst.op);
        }
    }
    out
}

/// Whether `op` calls a function, a function value, a built-in through the runtime, or
/// the scheduler: an instruction whose cost is many times that of the tests of a list.
fn calls_out(op: &Op) -> bool {
    matches!(
        op,
        Op::Call { .. }
            | Op::CallLambda { .. }
            | Op::CallValue { .. }
            | Op::CallExtern { .. }
            | Op::Spawn { .. }
            | Op::Wait { .. }
            | Op::Channel { .. }
            | Op::Receive { .. }
            | Op::Select { .. }
    )
}

/// What the list instructions of a loop do with one list, for `wishes`.
#[derive(Default)]
struct ListUse {
    /// One after the header reads or writes an element at the address of the first.
    base: bool,
    /// One after the header reads the length.
    len: bool,
    /// One in the header pushes.
    pushed: bool,
}

/// The lists that the loops of `loops` could keep in registers (`Wish`).
fn wishes(
    func: &Func,
    slot_of: &dyn Fn(Val) -> Option<u32>,
    live: &Liveness,
    loops: &[Entered],
) -> Vec<Wish> {
    let mut out = Vec::new();
    for l in loops {
        // As for the facts made on the way in (`wanted`): not in a loop that calls.
        let blocks = &func.blocks[l.header..=l.last];
        if (blocks.iter().flat_map(|b| &b.insts)).any(|i| calls_out(&i.op)) {
            continue;
        }
        // By slot, what the list instructions of the loop read from registers.
        let mut uses: BTreeMap<u32, ListUse> = BTreeMap::new();
        for (bi, b) in blocks.iter().enumerate() {
            for inst in &b.insts {
                let Some(o) = list_op(func, inst) else {
                    continue;
                };
                let Some(slot) = slot_of(o.list) else {
                    continue;
                };
                let found = uses.entry(slot).or_default();
                // The header's instructions run before the way in, at the top, and
                // read and write no register: a push there would leave the length
                // in the register behind.
                if bi == 0 {
                    found.pushed |= o.access == Access::Push;
                    continue;
                }
                // A set or a push of an owned value goes through the header.
                found.base |= match inst.op {
                    Op::ListGet { .. }
                    | Op::Index { .. }
                    | Op::Borrow { .. }
                    | Op::ListTakeAt { .. }
                    | Op::ListPutAt { .. }
                    | Op::ElementUpdate { .. }
                    | Op::BytesGet { .. }
                    | Op::BytesRead { .. }
                    | Op::BytesPush { .. } => true,
                    Op::ListSet { .. } | Op::ListPush { .. } => o.kind != Some(layout::KIND_VALUES),
                    _ => false,
                };
                found.len |= o.index.is_some()
                    || matches!(o.access, Access::Len | Access::Span | Access::Push);
            }
        }
        for (slot, ListUse { base, len, pushed }) in uses {
            let len = len && !pushed;
            if !base && !len {
                continue;
            }
            let held = match lent(slot) {
                Some(v) => live.live_in[l.body].contains(v),
                None => (live.live_in[l.body].iter()).any(|v| slot_of(v) == Some(slot)),
            };
            if held && !disturbed(func, slot_of, l, slot) {
                out.push(Wish {
                    at: *l,
                    slot,
                    base,
                    len,
                });
            }
        }
    }
    out
}

/// Whether an instruction of the blocks of loop `l`, or a jump between them, ends the
/// facts of slot `slot`: it reads the list there in another way than the closed list
/// has, writes another value there, or moves the list to another slot. Asked of `step`
/// and `passed` themselves, with one fact in the slot before each instruction and each
/// jump, so that this follows the rules of the facts and no other.
fn disturbed(func: &Func, slot_of: &dyn Fn(Val) -> Option<u32>, l: &Entered, slot: u32) -> bool {
    let mut state = State::default();
    for bi in l.header..=l.last {
        let b = &func.blocks[bi];
        for inst in &b.insts {
            state.mark(slot);
            step(func, slot_of, inst, &mut state);
            if state.get(slot).is_none() {
                return true;
            }
        }
        for t in (b.end.each_target()).filter(|t| l.holds(t.block.0 as usize)) {
            state.mark(slot);
            if passed(func, slot_of, &state, t).get(slot).is_none() {
                return true;
            }
        }
    }
    false
}

/// Whether the instruction after `op` in its block runs whenever `op` does, in a run
/// that goes on: `op` stops no program for what the program computes. A `Step` counts
/// as going on, though a run with a step limit can end there, and an `Enter`, though the
/// program stops there at the nesting limit: the way in makes nothing ready unless the
/// steps and the calls left reach past them (`Make::steps`, `Make::enters`). A
/// `ListPush`, the copy of a constant, and a `Dup`, which adds a reference, stop no program. A read or a write at an index does: its
/// index can be outside the list.
fn goes_on(op: &Op) -> bool {
    match op {
        Op::Step
        | Op::Enter(_)
        | Op::Leave(_)
        | Op::Const(_)
        | Op::ConstValue(_)
        | Op::Dup { .. }
        | Op::Compare { .. }
        | Op::Not { .. }
        | Op::IntNot { .. }
        | Op::DivideBy { .. }
        | Op::F64Neg { .. }
        | Op::ListLen { .. }
        | Op::BytesLen { .. }
        | Op::ListPush { .. }
        | Op::BytesPush { .. }
        | Op::FieldNumber { .. }
        | Op::PayloadNumber { .. }
        | Op::TagIs { .. } => true,
        Op::IntArith {
            kind, op, proved, ..
        } => proved.all(*kind, *op),
        Op::IntNeg { proved, .. } => *proved,
        Op::F64Arith { op, .. } => *op != Arith::Rem,
        _ => false,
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
        known.unique = f.unique && o.access.writes();
        known.inside = o.index.is_some_and(|i| f.inside.contains(&i));
        known.taken = o.access == Access::Put && o.index.is_some() && f.taken == o.index;
    }
    // Every other use of an owned value ends the facts of its slot. No use of a borrowed
    // value changes what it names.
    inst.op.each_operand(|v, _| {
        if kept.is_none_or(|(o, _)| o.list != v)
            && let Some(slot) = slot_of(v)
            && lent(slot).is_none()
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
    if !matches!(o.access, Access::Len | Access::Span) {
        let f = state.slot(slot);
        f.kind = o.kind.or(f.kind);
        if let Some(i) = o.index {
            f.add_inside(i);
        }
        match o.access {
            Access::Len | Access::Span | Access::Read => {}
            Access::Set | Access::Put | Access::Push => {
                f.unique = true;
                f.taken = None;
            }
            Access::Take => {
                f.unique = true;
                f.taken = o.index;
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

    /// The facts of `f`, whose owned values have the slots that `regs::assign` gives.
    fn facts_of(f: &Func, everywhere: bool) -> Facts {
        let asg = regs::assign(f);
        let slot_of = |v: Val| match asg.locs[v.0 as usize] {
            Some(regs::Loc::Owned(k)) => Some(k),
            Some(regs::Loc::Borrowed(_)) => Some(lent_slot(v)),
            _ => None,
        };
        Facts::relied(f, &slot_of, &crate::tir::liveness(f), everywhere)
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
        let facts = facts_of(f, true);
        let mut out = Vec::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            for (ii, inst) in b.insts.iter().enumerate() {
                let Some(k) = facts.known(bi, ii) else {
                    continue;
                };
                let op = match inst.op {
                    Op::ListLen { .. } | Op::BytesLen { .. } => "len",
                    Op::BytesGet { .. } => "byte",
                    Op::BytesRead { .. } => "bytes",
                    Op::BytesPush { .. } => "push",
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
    fn a_push_preserves_checked_indices_only() {
        let (found, _) = known(
            "function f(xs: List<I64>, i: I64, j: I64) -> I64 {
  const a = xs[i]
  const ys = list_push<I64>(xs, a)
  return ys[i] + ys[j]
}
",
            "f",
        );
        assert_eq!(found, ["get:----", "push:k---", "get:k-i-", "get:k---"]);
    }

    #[test]
    fn a_fact_ends_at_a_copy_and_a_call() {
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
        // the copy, tests the kind and the count again. The copy ends the index: the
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
    fn a_fact_is_known_in_a_loop_when_the_loop_is_entered_with_it_or_makes_it_on_the_way_in() {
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
        // The first loop is entered with no fact. Its first read is the first
        // instruction of its body, so the kind is made on the way in (plan 103), and
        // the read tests its index in every pass; the second knows the kind too.
        // Nothing is known after the loop, where a run with no pass arrives too. The
        // second loop is entered with the kind, the count, and `k` from the set before
        // it, and every pass keeps them, so its read of `k` and its set test nothing;
        // `i` is another number in each pass.
        let expected = [
            "get:k---", "get:k---", "set:----", "get:k-i-", "set:kui-", "get:k---",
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

    /// What the code tests on the way into each loop of function `name` of the module
    /// body `src`, in the order of the loops' headers: for each fact made, `k` and the
    /// kind byte when the kind is tested, `u` when the one reference is, and `+` when
    /// the runtime call makes room for a push.
    fn made(src: &str, name: &str) -> Vec<String> {
        let text = format!("module t\n\n{src}");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
        let id = ws
            .lookup("t", name)
            .expect("the module defines the function");
        let f = ws.typed(id).expect("the function has a typed form");
        let facts = facts_of(f, false);
        let mut entries: Vec<&Entry> = facts.entries().collect();
        entries.sort_by_key(|e| e.at.header);
        entries
            .iter()
            .map(|e| {
                let makes = e.makes.iter().map(|m| {
                    let kind = match m.test_kind {
                        true => format!("k{}", m.kind),
                        false => String::new(),
                    };
                    let unique = if m.test_unique { "u" } else { "" };
                    let room = if m.extra == 1 { "+" } else { "" };
                    format!("{kind}{unique}{room}")
                });
                makes.collect::<Vec<_>>().join(" ")
            })
            .collect()
    }

    /// A function `f(xs0: List<I64>, ys: List<I64>, n: I64, k: I64) -> List<I64>` with
    /// the statements `body` in a loop that counts `i` from 0 to `n` over the list `xs`.
    fn looping(body: &str) -> String {
        format!(
            "function f(xs0: List<I64>, ys: List<I64>, n: I64, k: I64) -> List<I64> {{
  var xs = xs0
  var t = 0
  var i = 0
  while i < n {{
{body}
    i = i + 1
  }}
  return list_push<I64>(xs, t)
}}
"
        )
    }

    #[test]
    fn a_loop_makes_on_the_way_in_what_the_first_instruction_of_its_body_needs() {
        let ints = layout::KIND_INTS;
        // A set needs the kind and one reference; a push also room; a read the kind.
        let set = made(&looping("    xs = list_set<I64>(xs, i, 7)"), "f");
        assert_eq!(set, [format!("k{ints}u")]);
        let push = made(&looping("    xs = list_push<I64>(xs, i)"), "f");
        assert_eq!(push, [format!("k{ints}u+")]);
        let read = made(&looping("    t = t + xs[i]"), "f");
        assert_eq!(read, [format!("k{ints}")]);
        // A read of the list before its set can stop the program, so the way in only
        // tests the one reference that the set needs and calls nothing.
        let read_set = made(&looping("    xs = list_set<I64>(xs, i, xs[i] + 1)"), "f");
        assert_eq!(read_set, [format!("k{ints}u")]);
        // The same for a read of another list before the set. That list is a parameter
        // the function borrows, whose kind is made too.
        let other = made(&looping("    xs = list_set<I64>(xs, i, ys[i])"), "f");
        assert_eq!(other, [format!("k{ints} k{ints}u")]);
        // Two lists, each pushed to: a push stops no program, so both are made.
        let two = "function f(a0: List<I64>, b0: List<I64>, n: I64) -> List<I64> {
  var a = a0
  var b = b0
  var i = 0
  while i < n {
    a = list_push<I64>(a, i)
    b = list_push<I64>(b, i)
    i = i + 1
  }
  return list_concat<I64>(a, b)
}
";
        assert_eq!(made(two, "f"), [format!("k{ints}u+ k{ints}u+")]);
    }

    #[test]
    fn a_loop_makes_no_fact_for_an_instruction_that_a_pass_may_not_reach_or_does_not_keep() {
        let ints = layout::KIND_INTS;
        let none: [String; 0] = [];
        // Under an `if`, and after a `break`.
        let under = "    if i > k {\n      xs = list_set<I64>(xs, i, 7)\n    }";
        assert_eq!(made(&looping(under), "f"), none);
        let leaves = "    if i == k {\n      break\n    }\n    xs = list_set<I64>(xs, i, 7)";
        assert_eq!(made(&looping(leaves), "f"), none);
        // Another name takes the list in some pass, or a call reads it: either ends
        // every fact of its slot, so no pass keeps a fact to the next.
        let shared = "    xs = list_set<I64>(xs, i, 7)\n    if i == k {\n      t = t + list_length<I64>(list_concat<I64>(xs, xs))\n    }";
        assert_eq!(made(&looping(shared), "f"), none);
        let taken = "function f(xs0: List<I64>, n: I64, k: I64) -> List<I64> {
  var xs = xs0
  var kept: List<I64> = []
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, 7)
    if i == k {
      kept = xs
    }
    i = i + 1
  }
  return list_concat<I64>(xs, kept)
}
";
        assert_eq!(made(taken, "f"), none);
        // A comparison reads the list, which ends its facts, and a read after it makes
        // the kind again: every pass keeps the kind to the next, and not the one
        // reference.
        let read_after =
            "    xs = list_set<I64>(xs, i, 7)\n    const same = xs == ys\n    t = t + xs[i]";
        assert_eq!(made(&looping(read_after), "f"), [format!("k{ints}")]);
        let replaced = "    xs = list_set<I64>(xs, i, 7)\n    xs = list_reverse<I64>(xs)";
        assert_eq!(made(&looping(replaced), "f"), none);
        // A loop that calls a function, after the set.
        let calls = "    xs = list_set<I64>(xs, i, 7)\n    t = t + int_abs(k - i)";
        assert_eq!(made(&looping(calls), "f"), none);
    }

    #[test]
    fn a_loop_makes_no_fact_that_its_instruction_does_not_rely_on_or_could_not_have_made() {
        let (ints, values) = (layout::KIND_INTS, layout::KIND_VALUES);
        // The body takes a second reference to the list before it sets an element: the
        // set relies on nothing, and tests the list itself. A copy made on the way in
        // would be made again by the set. The list of lists is made ready for its push.
        let again = "function f(xs0: List<I64>, n: I64) -> List<List<I64>> {
  var xs = xs0
  var olds: List<List<I64>> = []
  var i = 0
  while i < n {
    olds = list_push<List<I64>>(olds, xs)
    xs = list_set<I64>(xs, 0, i)
    i = i + 1
  }
  return list_push<List<I64>>(olds, xs)
}
";
        assert_eq!(made(again, "f"), [format!("k{values}u+")]);
        // The index of the set is computed in the body, so the way in tests the kind and
        // one reference without calling `rt_list_ready` (`can_ready == false`, plan 111).
        let computed = "function f(xs0: List<I64>) -> List<I64> {
  var xs = xs0
  var i = 0
  while i < 4 {
    xs = list_set<I64>(xs, i + 1, 7)
    i = i + 1
  }
  return xs
}
";
        assert_eq!(made(computed, "f"), [format!("k{ints}u")]);
        let computed_facts = {
            let (ws, _) =
                Workspace::build(vec![("t.rift".into(), format!("module t\n{computed}"))], 1);
            let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
            facts_of(f, false)
        };
        assert!(
            computed_facts
                .entries()
                .flat_map(|e| &e.makes)
                .all(|m| !m.can_ready)
        );
        // A constant index and one that is live where the body starts can be read on
        // the way in (`can_ready == true`).
        let constant = computed.replace("i + 1, 7", "2, 7");
        assert_eq!(made(&constant, "f"), [format!("k{ints}u")]);
        let constant_facts = {
            let (ws, _) =
                Workspace::build(vec![("t.rift".into(), format!("module t\n{constant}"))], 1);
            let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
            facts_of(f, false)
        };
        assert!(
            constant_facts
                .entries()
                .flat_map(|e| &e.makes)
                .all(|m| m.can_ready)
        );
    }

    #[test]
    fn an_inner_loop_makes_only_what_the_outer_loop_did_not() {
        let bools = layout::KIND_BOOLS;
        // `bench/lang/rift/sieve.rift`: the push loop makes the kind and the one
        // reference, with room; the outer loop the kind, for its read; and the inner
        // loop the one reference, for its set, since the kind is known from the read.
        let path = format!("{}/bench/lang/rift/sieve.rift", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap();
        let (ws, _) = Workspace::build(vec![("sieve.rift".into(), text)], 1);
        let f = ws.typed(ws.lookup("sieve", "main").unwrap()).unwrap();
        let facts = facts_of(f, false);
        let mut found: Vec<(usize, Vec<Make>)> = (facts.entries())
            .map(|e| (e.at.header, e.makes.clone()))
            .collect();
        found.sort_by_key(|e| e.0);
        let flags: Vec<Vec<(bool, bool, u8)>> = (found.iter())
            .map(|(_, makes)| {
                let flags = |m: &Make| (m.test_kind, m.test_unique, m.extra);
                makes.iter().map(flags).collect()
            })
            .collect();
        assert_eq!(
            flags,
            [
                vec![(true, true, 1)],
                vec![(true, false, 0)],
                vec![(false, true, 0)]
            ]
        );
        let makes = found.iter().flat_map(|e| &e.1);
        assert!(makes.clone().all(|m| m.kind == bools));
        // One slot holds the list through the three loops.
        assert!(makes.clone().all(|m| m.slot == found[0].1[0].slot));
    }

    #[test]
    fn a_fact_is_tested_again_only_where_an_instruction_that_relies_on_one_can_still_run() {
        let (ws, _) = Workspace::build(
            vec![(
                "t.rift".into(),
                "module t

function f(xs: List<I64>, n: I64) -> List<I64> {
  const a = xs[0]
  var t = 0
  var i = 0
  while i < n {
    t = t + xs[i]
    i = i + 1
  }
  t = t + a + xs[1]
  return list_push<I64>(xs, t)
}
"
                .into(),
            )],
            1,
        );
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        let facts = facts_of(f, false);
        // The read before the loop, the read in it, and the read and the push after it. The
        // read in the loop relies on the kind, which the way in makes. A slow path of
        // the read before the loop or in it comes back to code from which that read
        // can run, so it tests the kind again; one of a read after the loop does not,
        // and the block after the loop is free: the code made with no facts need not
        // hold it.
        let mut found = Vec::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            for ii in 0..b.insts.len() {
                if let Some(k) = facts.known(bi, ii) {
                    found.push((in_loops(f)[bi], !k.after.is_empty(), facts.free(bi)));
                }
            }
        }
        let expected = [
            (false, true, true),
            (true, true, false),
            (false, false, true),
            (false, false, true),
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
        let facts = facts_of(f, false);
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
