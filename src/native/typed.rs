//! Machine code built from the typed form (`src/tir/`), for a call graph of functions
//! whose values are all integers, `F64`, `Bool`, `Unit`, or owned values.
//!
//! Code is generated in batches (`store.rs`): each unit, a function with its function
//! values or a definition's lines, is generated once, into the batch of the first
//! request that reaches it. A call of a function of the same batch is a `bl` to its
//! label. A call of a function of an earlier batch is a `bl` to a veneer at the end of
//! the batch, which puts the function's address in `x16` and branches there with `br`;
//! when the batch is mapped, a call whose target is within the 128 MB of `bl` becomes a
//! `bl` to the target (`ExecMem::linked`). So a call between batches keeps the calling
//! convention of a call in one batch. Code names a site, a constant, or the positions of
//! a record update by batch, part of the batch, and index (`store::table_index`). A function follows the arm64 calling convention: integer and
//! `Bool` arguments in `x0` to `x7` and `F64` arguments in `d0` to `d7`, each in order,
//! `Unit` in none, and the arguments beyond those registers in 8-byte words at the
//! caller's `sp` (`args.rs`); the result in `x0` or `d0`. A `Bool` is 0 or 1 in a 64-bit register.
//!
//! Registers `x19` to `x22` hold the run's state in all of this code and are never used
//! for values: `x19` the context pointer (`typed_rt::Context`), `x20` the steps left,
//! `x21` the calls that may still start, and `x22` the stop flag, which is zero while
//! the program runs. `x18` is never used.
//!
//! Rift's rules: `I64` arithmetic uses the checked sequences of `num.rs`, and the other
//! integer kinds the checked sequences of `FnGen::int_arith`; a `Step`
//! stops the program when `x20` is zero and else subtracts one; a call stops it when
//! `x21` is zero, else subtracts one, calls, and adds one back, then tests `x22`. A
//! check that fails branches to an out-of-line block that calls `rt_stop` with its
//! place in its batch's sites, sets `x22`, and returns through the epilogue. After a
//! call that returns with `x22` set, the caller calls `rt_frame` to add its own frame,
//! and returns too. So a stop builds the same call stack as the typed interpreter.
//!
//! An owned value (`Kind::Value`) lives in a 16-byte slot of its function's frame, never
//! in a register (`Frame`). A slot holds a live `Value` or `Unit`: the prologue writes
//! `Unit` to every owned slot, because the stack is reused and holds old bytes, and an
//! instruction that takes a value copies its 16 bytes to where it goes and writes `Unit`
//! to the slot it came from. So every owned slot is `Unit` when a function returns, and
//! a stop drops exactly what each frame still owns: the path from a stop to the
//! epilogue calls `rt_drop_slots` on the frame's owned slots. A value of `Unit`, `Bool`,
//! `Int`, or `F64` holds no pointer, so the code copies and drops it inline, at the
//! offsets in `value::layout`. A copy or a drop of a text, a record, a case, or a list
//! changes its reference count inline, and calls the runtime for the last reference, a
//! map, and a function value. `FieldNumber`, `PayloadNumber`, `Field`, and `Payload` read
//! a record's fields and a case's values inline, and `TakeField` and `UpdateRecord`
//! write a record with one reference in place; the rules that code relies on are in the
//! comment before `FnGen::element_at`. `TagIs` reads the case tag of a union value
//! inline, and a case with no values is written inline. `ListLen` reads a list's length
//! inline. `ListGet`, `ListSet`, and `ListPush` read and write a list stored flat, and
//! `Index`, `ListTakeAt`, `ListPutAt`, and `ListSet` and `ListPush` of an owned value a
//! list of values, inline when its kind byte, reference count, and length allow, and
//! call a runtime function otherwise; the rules that code relies on are in the comment
//! before `FnGen::list_cold`. A borrowed value (`Op::Borrow`) is the 16 bytes of a
//! field, a case value, or an element of a list of values, copied with no reference to a
//! slot that the prologue does not write and a stop does not drop (`Frame`), or to one or
//! two registers when its uses read only its words (`regs::Held`); its holder keeps it
//! alive by the borrow rule of `tir`. A parameter the function borrows (plan 068) comes
//! as the address of the caller's slot, as an owned argument does, and the prologue
//! copies its 16 bytes to a borrowed slot or its registers and leaves the caller's slot
//! as it is;
//! the caller still owns the value and gives it up after the call, or as it unwinds after
//! a stop. A value entry owns the arguments and captures its target borrows and gives
//! them up after the target returns (`give_up`). Every other instruction on lists,
//! records, and cases, value comparisons, the `Err` path, function values, and the take
//! and put instructions of `map_update` call a runtime function.
//!
//! Each function value written in a definition (`Func::lambdas`) has code of its own, as
//! a function does. A call of a function value (`Op::CallValue`) passes and returns
//! boxed values, because its target is not known where it is written. The caller moves
//! the arguments to its argument area, asks `rt_value_target` for the address of the
//! target's value entry, and calls it with `x0` the address of the area, `x1` the
//! address of the slot that holds the function value, and `x8` the address of the slot
//! for the result. The value entry (`value_entry`) has one owned slot for each capture:
//! it calls `rt_captures` to take the function value and copy its captures there, then
//! passes each argument and capture to the target as its normal code expects, unboxing
//! the numbers, calls it, and boxes a number result. Every function of the graph that
//! an `Op::FuncRef` names, and every function value that `Op::MakeClosure` makes, has a
//! value entry. A prelude function the runtime implements has none: `rt_value_extern`
//! runs it.
//!
//! A function value written at `list_update` or `map_update` is not made (plan 062).
//! Lowering puts its body in place of the call, between `Op::Enter` and `Op::Leave`,
//! which check and change `x21` as a call does; its form has no blocks and gets no code.
//! The body of a small function stands in place of a call of it in the same way
//! (`tir::inline`). A site made in such a body holds the calls around it
//! (`Site::around`), so a stop there reports the frames the calls would have. Inside
//! four such bodies the function value is called with `Op::CallLambda`: a `bl` to its
//! code, which takes the arguments and then the captures as its normal code takes its
//! parameters, so no value entry runs and the runtime is not asked for the target.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::args::{self, Place};
use super::arm64::{self, Asm, Cond, D, Extend, INDEX_LIMIT, Imm12, Label, SP, X, XZR};
use super::consts::{Immediate, Uses, immediate};
use super::facts::{self, Entry, Facts, Known, Make, SlotFacts, flat_kind, stored_kind};
use super::num::{self, F0, F1, F2, Operands, T0, T1, T2, T3};
use super::regs::{self, Assignment, Held, KeptList, Loc};
use super::store::{Batch, BatchId, EntryCode, MOST_PARTS, TableStarts, Tables, table_index};
use super::typed_rt::{
    self, ARGS, CALLS_LEFT, CAPTURES, ENTRIES, Frames, MEMORY_ARGS, MEMORY_END, OPERANDS,
    RESULT_ADDRESS, RESULT_D, RESULT_X, SAVED_SP, STACK_FLOOR, STEPS_LEFT, Site, SiteKind,
};
use crate::check::{IntKind, SymbolId};
use crate::compile::{Arith, BitOp, Rel, Src};
use crate::par::par_map_slow;
use crate::stops::{self, audit::mask};
use crate::tir::{Borrows, Builtin, Const, End, Func, Inst, Kind, Op, Part, Proved, Target, Val};
use crate::value::{Value, layout};
use crate::vm::{self, MAX_FRAMES};

/// The 8-byte words of a `Value`.
const VALUE_WORDS: u32 = (layout::SIZE / 8) as u32;
/// The word of a `Value` that holds its tag, which is that word's lowest byte, and the
/// `bool` of `Bool` in another byte.
const TAG_WORD: u32 = (layout::TAG / 8) as u32;
/// The word of a `Value` that holds the number of `Int` and `F64`.
const PAYLOAD_WORD: u32 = (layout::PAYLOAD / 8) as u32;
/// The shift of the `bool` of `Bool` in the tag's word.
const BOOL_SHIFT: u32 = 8 * (layout::BOOL % 8) as u32;
/// The shift of the `u16` case tag of `Variant` in the tag's word.
const VARIANT_SHIFT: u32 = 8 * (layout::VARIANT_TAG % 8) as u32;
/// The highest tag of a value that holds no pointer: `Unit`, `Bool`, `Int`, and `F64` are
/// copied as 16 bytes and dropped by writing `Unit`.
const PLAIN_TAG: u8 = layout::TAG_F64;
const _: () = {
    // The counts that `count_up` and `count_down` change are at offset 0 of their
    // allocations, and the tags fall in the order their comparisons assume: the plain
    // tags, then `Text` and `Record`, `Variant`, `List`, and last `Map`, `Func`, `Handle`,
    // and `Bytes`, which go to the runtime.
    assert!(layout::THIN_COUNT == 0 && layout::LIST_COUNT == 0);
    assert!(layout::TAG_TEXT == PLAIN_TAG + 1 && layout::TAG_RECORD == PLAIN_TAG + 2);
    assert!(layout::TAG_VARIANT == layout::TAG_RECORD + 1);
    assert!(layout::TAG_LIST == layout::TAG_VARIANT + 1);
    assert!(layout::TAG_MAP > layout::TAG_LIST && layout::TAG_FUNC > layout::TAG_LIST);
    assert!(layout::TAG_HANDLE > layout::TAG_LIST && layout::TAG_BYTES > layout::TAG_LIST);
    // The values of fields start aligned for `ldr` and `str`, and a value's tag, its
    // `bool`, and its payload are within its 16 bytes.
    assert!(layout::THIN_DATA.is_multiple_of(16) && layout::THIN_DATA < 4096);
    assert!(layout::BOOL < layout::SIZE && layout::PAYLOAD + 8 <= layout::SIZE);
    assert!(layout::LIST_KIND < 4096);
};

/// The words of a list's header (`value::layout`), for the inline list instructions.
const LIST_COUNT_WORD: u32 = (layout::LIST_COUNT / 8) as u32;
const LIST_LEN_WORD: u32 = (layout::LIST_LEN / 8) as u32;
const LIST_CAP_WORD: u32 = (layout::LIST_CAP / 8) as u32;
/// The shift that scales an index to the offset of an element of `KIND_VALUES`, a
/// `Value` of `layout::SIZE` bytes.
const LIST_VALUE_SHIFT: u32 = 4;
/// The words of a list's first element of `KIND_VALUES`, from the header's address.
const LIST_VALUE_TAG_WORD: u32 = (layout::LIST_DATA / 8) as u32 + TAG_WORD;
const LIST_VALUE_PAYLOAD_WORD: u32 = (layout::LIST_DATA / 8) as u32 + PAYLOAD_WORD;

const _: () = {
    // The header's words are aligned for `ldr` and `str`, and the kind byte and the
    // elements are within reach of the immediate forms.
    assert!(layout::LIST_COUNT.is_multiple_of(8) && layout::LIST_LEN.is_multiple_of(8));
    assert!(layout::LIST_CAP.is_multiple_of(8) && layout::LIST_DATA.is_multiple_of(8));
    assert!(layout::LIST_KIND < 4096 && layout::LIST_DATA < 4096);
    // Elements of `KIND_INTS` and `KIND_F64S` are 8 bytes (`lsl #3`), of `KIND_BOOLS` 1,
    // and of `KIND_VALUES` a `Value` of 16 (`lsl #4`), whose words the elements' start
    // keeps aligned for `ldr` and `str`.
    assert!(layout::LIST_WORD_SIZE == 8 && layout::LIST_BOOL_SIZE == 1);
    assert!(1 << LIST_VALUE_SHIFT == layout::SIZE);
    assert!(layout::LIST_DATA + layout::SIZE < 4096);
};

const TEXT_LEN_WORD: u32 = (layout::THIN_LEN / 8) as u32;

const _: () = {
    // The length of a text is a word above a flag in its top bit, and its bytes start at
    // a word (`texts_differ`).
    assert!(layout::THIN_LEN.is_multiple_of(8) && layout::THIN_DATA.is_multiple_of(8));
    assert!(layout::THIN_FLAG == 1 << 63);
};

const _: () = {
    assert!(layout::SIZE == 16);
    assert!(layout::TAG.is_multiple_of(8) && layout::PAYLOAD.is_multiple_of(8));
    assert!(layout::PAYLOAD / 8 != layout::TAG / 8 && layout::BOOL / 8 == layout::TAG / 8);
    // The case tag is in the tag's word, after the tag byte, and aligned for `ldrh`.
    assert!(layout::VARIANT_TAG / 8 == layout::TAG / 8 && layout::VARIANT_TAG > layout::TAG);
    assert!(layout::VARIANT_TAG.is_multiple_of(2) && layout::VARIANT_TAG % 8 + 2 <= 8);
    // A word of zeros at the tag's word is `Unit`.
    assert!(layout::TAG_UNIT == 0);
    assert!(layout::TAG_BOOL <= PLAIN_TAG && layout::TAG_INT <= PLAIN_TAG);
    assert!(layout::TAG_TEXT > PLAIN_TAG && layout::TAG_RECORD > PLAIN_TAG);
    assert!(layout::TAG_VARIANT > PLAIN_TAG && layout::TAG_LIST > PLAIN_TAG);
    assert!(layout::TAG_MAP > PLAIN_TAG && layout::TAG_FUNC > PLAIN_TAG);
    assert!(layout::TAG_HANDLE > PLAIN_TAG && layout::TAG_BYTES > PLAIN_TAG);
};

/// The context pointer.
pub const CONTEXT: X = X(19);
/// The steps left.
pub const STEPS: X = X(20);
/// The calls that may still start.
pub const CALLS: X = X(21);
/// The stop flag.
pub const STOP: X = X(22);
/// Holds the address of a function the code calls through a register.
const TARGET: X = X(16);
const SCRATCH: X = X(9);
/// Holds the address where a call's owned result goes.
const RESULT: X = X(8);
const FP: X = X(29);
const LR: X = X(30);

/// The pairs of general registers and of `F64` registers that `FnGen::keeping_registers`
/// keeps around a runtime call, and the bytes of stack they take.
const KEPT_X: &[(u8, u8)] = &[
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7),
    (8, 9),
    (10, 11),
    (12, 13),
    (14, 15),
];
const KEPT_D: &[(u8, u8)] = &[
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7),
    (16, 17),
    (18, 19),
    (20, 21),
    (22, 23),
    (24, 25),
    (26, 27),
    (28, 29),
    (30, 31),
];
const KEPT_BYTES: u32 = 16 * (KEPT_X.len() + KEPT_D.len()) as u32;

/// Room on the stack for the runtime functions that the code calls, which run built-ins
/// and effects: as much as a main thread has. The stack's memory is only touched as it is
/// used.
const RUNTIME_ROOM: usize = 8 << 20;
/// A graph whose code could need a larger stack runs in the typed interpreter.
const STACK_LIMIT: usize = 1 << 30;

/// The code of a function, `(symbol, None)`, or of function value `i` written in it
/// (`Func::lambdas`), `(symbol, Some(i))`. The lines of a definition's tests
/// (`tir::Tests::parts`) follow the function values of `Tests::owner`: line `k` has
/// `(symbol, Some(lambdas + k))`.
pub(super) type Key = (SymbolId, Option<u32>);

/// What an item of a unit is, which decides how its calls count entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ItemKind {
    /// The function itself.
    Main,
    /// A function value written in the function.
    Lambda,
    /// A line of a definition's tests.
    Line,
    /// A function value written in a line.
    LineLambda,
}

/// A function, a function value, or a line of a unit (`store::Unit`).
#[derive(Clone, Copy)]
pub(super) struct Item<'f> {
    key: Key,
    func: &'f Func,
    kind: ItemKind,
}

/// The items of the unit of function `f`: `f` and its function values.
pub(super) fn function_items(f: &Func) -> Vec<Item<'_>> {
    let lambdas = (f.lambdas.iter().enumerate()).map(|(i, l)| Item {
        key: (f.symbol, Some(i as u32)),
        func: l,
        kind: ItemKind::Lambda,
    });
    let main = Item {
        key: (f.symbol, None),
        func: f,
        kind: ItemKind::Main,
    };
    std::iter::once(main).chain(lambdas).collect()
}

/// The items of the unit of a definition's tests: the function values of `owner` from
/// `first` on, which the lines make, and the lines.
pub(super) fn tests_items<'f>(owner: &'f Func, first: usize, lines: &[&'f Func]) -> Vec<Item<'f>> {
    let s = owner.symbol;
    let lambdas = (owner.lambdas.iter().enumerate().skip(first)).map(|(i, l)| Item {
        key: (s, Some(i as u32)),
        func: l,
        kind: ItemKind::LineLambda,
    });
    let base = owner.lambdas.len();
    let lines = lines.iter().enumerate().map(|(k, l)| Item {
        key: (s, Some((base + k) as u32)),
        func: l,
        kind: ItemKind::Line,
    });
    lambdas.chain(lines).collect()
}

/// An item with its registers and frame, and whether its own graph holds only numbers.
struct Prep<'f> {
    item: Item<'f>,
    asg: Assignment,
    frame: Frame,
    numbers: bool,
}

/// A unit whose items all fit, with registers assigned: ready to generate.
pub(super) struct Prepared<'f> {
    items: Vec<Prep<'f>>,
    /// The function values the unit makes, each with the captures it gives: each gets a
    /// value entry.
    lambda_targets: Vec<(Key, u32)>,
    /// The functions the unit names in `FuncRef`, each once.
    named: Vec<SymbolId>,
    /// The largest frame of the unit's items and of the value entries of its function
    /// values with their targets'.
    deepest: u32,
    /// The bytes of the frame of the function's own code, for a function's unit.
    frame: u32,
    /// For a function's unit: the function holds no owned value. For tests: no line
    /// does.
    holds_no_owned: bool,
    /// For a function's unit, the number of its function values; for tests, of the
    /// function values the lines make. A function value lowered in place of its call has
    /// no item, and counts.
    lambdas: u32,
    /// For tests: the index of the first function value written in a line.
    first_line_lambda: u32,
}

impl Prepared<'_> {
    pub(super) fn named(&self) -> &[SymbolId] {
        &self.named
    }

    pub(super) fn deepest(&self) -> u32 {
        self.deepest
    }

    pub(super) fn frame(&self) -> u32 {
        self.frame
    }

    pub(super) fn holds_no_owned(&self) -> bool {
        self.holds_no_owned
    }

    /// Sets whether each item's own graph holds only numbers: `lines` for a line, and
    /// for any other item its function's or definition's (`function`), as the typed
    /// interpreter counts them.
    pub(super) fn set_numbers(&mut self, lines: bool, function: &dyn Fn(SymbolId) -> bool) {
        for p in &mut self.items {
            p.numbers = match p.item.kind {
                ItemKind::Line => lines,
                ItemKind::Main | ItemKind::Lambda | ItemKind::LineLambda => {
                    function(p.item.func.symbol)
                }
            };
        }
    }

    /// The bytes of the frame of item `key`.
    fn frame_of(&self, key: Key) -> u32 {
        let p = self.items.iter().find(|p| p.item.key == key);
        p.expect("the item is in the unit").frame.bytes()
    }

    /// For a function's unit, the number of its function values; for tests, of the
    /// function values the lines make.
    pub(super) fn lambdas(&self) -> u32 {
        self.lambdas
    }

    /// For tests: the index of the first function value written in a line.
    pub(super) fn first_line_lambda(&self) -> u32 {
        self.first_line_lambda
    }

    /// For tests: the key of line `k`.
    pub(super) fn line_key(&self, k: usize) -> Key {
        let first = self.items.iter().find(|p| p.item.kind == ItemKind::Line);
        let (s, base) = first.expect("the tests have lines").item.key;
        (s, Some(base.expect("a line's key has an index") + k as u32))
    }
}

/// The unit of `items` with its registers and frames, or `None` when an item does not
/// fit (`fits`, `Frame::new`), or the function values it makes are not its own or get
/// different numbers of captures. `names` are the functions with a body the unit can
/// name. The form of a function value lowered in place of its call has no code and no
/// item.
pub(super) fn prepare<'f>(mut items: Vec<Item<'f>>, names: &[SymbolId]) -> Option<Prepared<'f>> {
    let is_lambda = |i: &Item| matches!(i.kind, ItemKind::Lambda | ItemKind::LineLambda);
    let lambdas = items.iter().filter(|i| is_lambda(i)).count() as u32;
    let first_line_lambda = (items.iter())
        .find(|i| i.kind == ItemKind::LineLambda)
        .and_then(|i| i.key.1)
        .unwrap_or(0);
    items.retain(|i| i.func.has_code());
    if !items.iter().all(|i| fits(i.func)) {
        return None;
    }
    let mut lambda_targets: Vec<(Key, u32)> = Vec::new();
    let mut named = Vec::new();
    for i in &items {
        for inst in i.func.blocks.iter().flat_map(|b| &b.insts) {
            match &inst.op {
                Op::FuncRef(s) if names.contains(s) && !named.contains(s) => named.push(*s),
                Op::MakeClosure { index, captures } => {
                    let n = u32::try_from(captures.len()).ok()?;
                    // A function value's own form has its owner's symbol.
                    let key = (i.func.symbol, Some(*index));
                    match lambda_targets.iter().find(|(k, _)| *k == key) {
                        Some(&(_, m)) if m != n => return None,
                        Some(_) => {}
                        None => lambda_targets.push((key, n)),
                    }
                }
                _ => {}
            }
        }
    }
    let mut prepped = Vec::with_capacity(items.len());
    for item in items {
        let asg = regs::assign(item.func);
        let frame = Frame::new(item.func, &asg)?;
        prepped.push(Prep {
            item,
            asg,
            frame,
            numbers: false,
        });
    }
    let mut deepest = prepped.iter().map(|p| p.frame.bytes()).max().unwrap_or(0);
    for &(key, captures) in &lambda_targets {
        // A function value made here is written in this unit.
        let p = prepped.iter().find(|p| p.item.key == key)?;
        if captures as usize > p.item.func.params.len() {
            return None;
        }
        // A call of a function value runs two frames: the value entry's, then the
        // target's.
        deepest = deepest.max(p.frame.bytes() + value_entry_bytes(captures));
    }
    let main = prepped.iter().find(|p| p.item.kind == ItemKind::Main);
    let frame = main.map_or(0, |p| p.frame.bytes());
    let holds_no_owned = match main {
        Some(p) => !p.item.func.holds_owned(),
        None => (prepped.iter())
            .filter(|p| p.item.kind == ItemKind::Line)
            .all(|p| !p.item.func.holds_owned()),
    };
    Some(Prepared {
        items: prepped,
        lambda_targets,
        named,
        deepest,
        frame,
        holds_no_owned,
        lambdas,
        first_line_lambda,
    })
}

/// The bytes of stack that code whose largest frame, with all it can reach, is
/// `deepest` needs: `MAX_FRAMES` of them and room for the runtime functions. `None` over
/// `STACK_LIMIT`: such code runs in the typed interpreter.
pub(super) fn stack_size(deepest: u32) -> Option<usize> {
    let size = (deepest as usize)
        .checked_mul(MAX_FRAMES)?
        .checked_add(RUNTIME_ROOM)?;
    (size <= STACK_LIMIT).then_some(size)
}

/// What the code of one part of a batch refers to by index (`store::table_index`): the
/// sites and the field positions of the record updates.
struct CodeTables {
    batch: BatchId,
    part: usize,
    sites: Vec<Site>,
    positions: Vec<Box<[u16]>>,
}

/// Where the calls of a batch's code go: a function of the batch by its label, and a
/// function of an earlier batch through a veneer at the end of the part, which loads
/// its address and branches there. `ExecMem::linked` writes a direct `bl` over each call
/// whose target is in its reach once the batch's address is known (`far`).
struct Linker {
    calls: Arc<Calls>,
    /// The veneers: the function, whether the veneer is for proved calls, its label.
    veneers: Vec<(SymbolId, bool, Label)>,
    far: Vec<(usize, u64)>,
}

/// What the parts of a batch share of their `Linker`s.
struct Calls {
    labels: HashMap<Key, Label>,
    /// Where a proved call enters each function of the batch whose form starts with an
    /// `End::Entry` (plan 097): its second prologue, which goes on at the side without
    /// `requires` checks. The word before such a function's own start is a branch
    /// there, so a proved call from a later batch calls the address before the
    /// function's (`PROVED_ENTRY`).
    proved: HashMap<SymbolId, Label>,
    /// The batch's `steps_trampoline`.
    steps: Label,
    /// The batch's `kept_call`.
    kept: Label,
    /// The batch's `texts_differ`.
    texts: Label,
    /// Whether code tests a count for a loan before it changes it (`lent`).
    lends: bool,
    outside: HashMap<SymbolId, u64>,
}

/// How many bytes before the start of a function with an `End::Entry` its entry for
/// proved calls is: one instruction, a branch to the second prologue.
const PROVED_ENTRY: u64 = 4;

impl Linker {
    /// Whether code can call function `func`.
    fn knows(&self, func: SymbolId) -> bool {
        self.calls.labels.contains_key(&(func, None)) || self.calls.outside.contains_key(&func)
    }

    /// `bl` to the normal code of function `func`, or, for a `proved` call, to where
    /// its form goes on without `requires` checks.
    fn call(&mut self, a: &mut Asm, func: SymbolId, proved: bool) {
        let inside = match proved {
            true => self.calls.proved.get(&func),
            false => self.calls.labels.get(&(func, None)),
        };
        if let Some(&l) = inside {
            a.bl(l);
            return;
        }
        let address = self.address(func, proved);
        let known = (self.veneers.iter()).find(|(s, p, _)| *s == func && *p == proved);
        let l = match known {
            Some(&(_, _, l)) => l,
            None => {
                let l = a.label();
                self.veneers.push((func, proved, l));
                l
            }
        };
        self.far.push((a.position(), address));
        a.bl(l);
    }

    /// The address a call of function `func` of an earlier batch goes to.
    fn address(&self, func: SymbolId, proved: bool) -> u64 {
        self.calls.outside[&func] - if proved { PROVED_ENTRY } else { 0 }
    }

    /// The veneers, after the rest of the part.
    fn emit_veneers(&self, a: &mut Asm) {
        for &(func, proved, l) in &self.veneers {
            a.bind(l);
            a.mov_imm(TARGET, self.address(func, proved));
            a.br(TARGET);
        }
    }
}

/// The code of a unit in a batch.
pub(super) struct UnitWords {
    /// Where each item starts.
    pub starts: HashMap<Key, usize>,
    /// Where the value entry of each function value it makes starts.
    pub entries: HashMap<Key, usize>,
    /// The words of its items and value entries.
    pub words: usize,
}

/// The code of a batch before it is mapped.
#[derive(Default)]
pub(super) struct Generated {
    pub words: Vec<u32>,
    /// The calls of functions of earlier batches: the word of the `bl` and the target's
    /// address.
    pub far: Vec<(usize, u64)>,
    pub units: Vec<UnitWords>,
    /// The value entry of each named function the batch makes one for, in the order
    /// asked: where it starts and its words.
    pub named: Vec<(usize, usize)>,
    pub sites: Vec<Site>,
    pub positions: Vec<Box<[u16]>>,
    pub values: Vec<Value>,
    /// Where the entries of each part of the batch start in the three tables.
    pub parts: Vec<TableStarts>,
    /// The items `RIFT_DUMP_CODE` names (`dump_name`): each one's name, the word where
    /// it starts, and the word after its last. Empty when the variable is not set.
    pub dumped: Vec<(Box<str>, usize, usize)>,
    /// The second copy of the blocks of each item that has one (plan 102, `facts.rs`),
    /// with the cold code of that copy: the word where it starts and the word after its
    /// last, where the item's epilogue starts.
    pub seconds: Vec<(usize, usize)>,
    /// The out-of-line code of the first copy of each item's blocks: the word where it
    /// starts and the word after its last. `RIFT_DUMP_CODE` marks it with a comment, and
    /// the tests that look for loops in code leave its jumps back out
    /// (`tests::without_seconds`).
    pub colds: Vec<(usize, usize)>,
}

/// The function whose machine code `RIFT_DUMP_CODE=module.function` asks for, read
/// once: a switch for developers, who read the code with `otool` (`AGENTS.md`). It
/// changes no generated code.
fn dump_name() -> Option<&'static str> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::env::var("RIFT_DUMP_CODE")
            .ok()
            .filter(|n| !n.is_empty())
    })
    .as_deref()
}

/// Writes the code of each item of `g.dumped` to the standard error as assembler
/// source: a comment with the item's name, its number of words, and its address in the
/// batch mapped at `base`, then one `.inst` for each word. A call of a function of an
/// earlier batch is printed as generated, a `bl` to a veneer at the end of the batch,
/// though the mapped code may hold a direct `bl` there (`ExecMem::linked`). A comment
/// marks where the out-of-line code of the item starts (`Generated::colds`), and
/// another where the second copy of its blocks starts (`Generated::seconds`).
pub(super) fn write_dump(g: &Generated, base: u64) {
    use std::fmt::Write;
    for (name, start, end) in &g.dumped {
        let mut text = String::new();
        let at = base + 4 * *start as u64;
        let _ = writeln!(text, "// {name}: {} words at {at:#x}", end - start);
        for (k, w) in g.words[*start..*end].iter().enumerate() {
            if let Some((_, to)) = g.colds.iter().find(|s| s.0 == start + k && s.1 > s.0) {
                let words = to - (start + k);
                let _ = writeln!(text, "// the out-of-line code: {words} words");
            }
            if let Some((_, to)) = g.seconds.iter().find(|s| s.0 == start + k) {
                let words = to - (start + k);
                let _ = writeln!(text, "// the second copy of the blocks: {words} words");
            }
            let _ = writeln!(text, "  .inst {w:#010x}");
        }
        eprint!("{text}");
    }
}

/// Whether `unit` has a `spawn`, so that its values can be shared by threads.
pub(super) fn spawns(unit: &Prepared) -> bool {
    unit.items.iter().any(|p| p.item.func.spawns())
}

/// How many instructions of the typed form a part of a batch has at least, but for the
/// last (`generate`): the work of about 200 microseconds.
const PART_INSTS: usize = 2_000;

/// `PART_INSTS`, or what a test set (`tests::small_parts`).
fn part_insts() -> usize {
    #[cfg(test)]
    if tests::SMALL_PARTS.get() {
        return 1;
    }
    PART_INSTS
}

/// What each part of a batch is generated from (`generate`).
struct Batched<'u> {
    batch: BatchId,
    /// The labels that the parts share.
    labels: Asm,
    calls: Arc<Calls>,
    numbers: &'u HashSet<SymbolId>,
    audit: bool,
}

/// The words of batch `batch`: the entry stub, then each unit's items and the value
/// entries of the function values it makes, then the value entries of the functions of
/// `named`, then the veneers. `numbers` holds every function the batch's code calls whose
/// own graph holds only numbers; `outside` the address of each function of an earlier
/// batch it calls. `None` when a branch is too far for its instruction. With `audit`
/// the code keeps the check of every instruction whose site is proved and marks its
/// site (`Site::flagged`); without, it leaves the check out (plan 097).
///
/// A large batch is generated in parts, on up to `threads` threads: runs of units, each
/// with its own veneers and its own entries in the tables. The parts, and so the code,
/// depend on the units alone.
#[allow(clippy::too_many_arguments)]
pub(super) fn generate(
    batch: BatchId,
    units: &[Prepared],
    numbers: &HashSet<SymbolId>,
    outside: &HashMap<SymbolId, u64>,
    named: &[(SymbolId, &Func)],
    audit: bool,
    lends: bool,
    threads: usize,
) -> Option<Generated> {
    let mut shared = Asm::with_capacity(0);
    let (steps, kept, texts) = (shared.label(), shared.label(), shared.label());
    let mut labels = HashMap::new();
    let mut proved = HashMap::new();
    for p in units.iter().flat_map(|u| &u.items) {
        labels.insert(p.item.key, shared.label());
        if let (func, None) = p.item.key
            && has_proved_entry(p.item.func)
        {
            proved.insert(func, shared.label());
        }
    }
    let of = Batched {
        batch,
        labels: shared,
        calls: Arc::new(Calls {
            labels,
            proved,
            steps,
            kept,
            texts,
            lends,
            outside: outside.clone(),
        }),
        numbers,
        audit,
    };
    let parts = in_parts(units);
    let last = parts.len() - 1;
    let made = par_map_slow(&parts, threads, |k, &(units, insts)| {
        let named = if k == last { named } else { &[] };
        generate_part(&of, k, units, insts, named)
    });
    let mut all = Generated::default();
    let mut codes = Vec::with_capacity(made.len());
    let mut start = 0;
    for part in made {
        let (code, mut part) = part?;
        part.move_by(start);
        start += code.words.len();
        codes.push(code);
        all.append(part);
    }
    all.words = arm64::join(codes)?;
    Some(all)
}

/// `units` in the parts that `generate` makes them in, each with its number of
/// instructions: one at least, and at most `MOST_PARTS`.
fn in_parts<'u, 'f>(units: &'u [Prepared<'f>]) -> Vec<(&'u [Prepared<'f>], usize)> {
    let insts = |u: &Prepared| -> usize {
        (u.items.iter().flat_map(|p| &p.item.func.blocks))
            .map(|b| b.insts.len() + 1)
            .sum()
    };
    let counts: Vec<usize> = units.iter().map(insts).collect();
    let least = part_insts().max(counts.iter().sum::<usize>().div_ceil(MOST_PARTS - 1));
    let mut out = Vec::new();
    let (mut from, mut sum) = (0, 0);
    for (i, n) in counts.iter().enumerate() {
        sum += n;
        if sum >= least && i + 1 < units.len() {
            out.push((&units[from..=i], sum));
            (from, sum) = (i + 1, 0);
        }
    }
    out.push((&units[from..], sum));
    out
}

/// Part `part` of a batch: the code of `units`, which have `insts` instructions, and of
/// the value entries of `named`. The first part starts with the entry stub and the
/// batch's trampolines.
fn generate_part(
    of: &Batched,
    part: usize,
    units: &[Prepared],
    insts: usize,
    named: &[(SymbolId, &Func)],
) -> Option<(arm64::Part, Generated)> {
    // Room for the code at once, so that the buffer is not copied as it grows: about 13
    // words per instruction in the benchmarks, and twice that as a margin. Pages of the
    // room that the code does not reach are never touched.
    let mut a = of.labels.part(32 * insts + 1024);
    if part == 0 {
        stub(&mut a);
        a.bind(of.calls.steps);
        steps_trampoline(&mut a, of.calls.kept);
        a.bind(of.calls.kept);
        kept_call(&mut a);
        a.bind(of.calls.texts);
        texts_differ(&mut a, of.calls.kept);
    }
    let mut link = Linker {
        calls: of.calls.clone(),
        veneers: Vec::new(),
        far: Vec::new(),
    };
    let mut tables = CodeTables {
        batch: of.batch,
        part,
        sites: Vec::new(),
        positions: Vec::new(),
    };
    let mut values = Vec::new();
    let mut out = Vec::with_capacity(units.len());
    let dump = dump_name();
    let mut dumped = Vec::new();
    let mut seconds = Vec::new();
    let mut colds = Vec::new();
    for u in units {
        let begin = a.position();
        let mut starts = HashMap::with_capacity(u.items.len());
        for p in &u.items {
            if let (func, None) = p.item.key
                && let Some(&proved) = of.calls.proved.get(&func)
            {
                // `PROVED_ENTRY` before the function's start.
                a.b(proved);
            }
            starts.insert(p.item.key, a.position());
            a.bind(of.calls.labels[&p.item.key]);
            let value_base = values.len();
            values.extend(p.item.func.values.iter().cloned());
            let mut g = FnGen::new(
                &mut a,
                p.item.func,
                &mut link,
                of.numbers,
                &mut tables,
                &p.asg,
                &p.frame,
            )?;
            g.own_numbers = p.numbers;
            g.value_base = value_base;
            g.audit = of.audit;
            let (cold, second) = g.emit();
            colds.push(cold);
            seconds.extend(second);
            if dump == Some(&*p.item.func.name) {
                let start = starts[&p.item.key];
                dumped.push((p.item.func.name.clone(), start, a.position()));
            }
        }
        let mut entries = HashMap::with_capacity(u.lambda_targets.len());
        for &(key, captures) in &u.lambda_targets {
            entries.insert(key, a.position());
            let target = (u.items.iter().find(|p| p.item.key == key))
                .expect("a function value made in a unit is one of its items");
            value_entry(&mut a, target.item.func, &mut link, key, captures);
        }
        out.push(UnitWords {
            starts,
            entries,
            words: a.position() - begin,
        });
    }
    let mut named_out = Vec::with_capacity(named.len());
    for &(s, f) in named {
        let begin = a.position();
        value_entry(&mut a, f, &mut link, (s, None), 0);
        named_out.push((begin, a.position() - begin));
    }
    link.emit_veneers(&mut a);
    let made = Generated {
        words: Vec::new(),
        far: link.far,
        units: out,
        named: named_out,
        sites: tables.sites,
        positions: tables.positions,
        values,
        parts: Vec::new(),
        dumped,
        seconds,
        colds,
    };
    Some((a.finish_part()?, made))
}

impl Generated {
    /// Adds `by` to every position in the code.
    fn move_by(&mut self, by: usize) {
        for (at, _) in &mut self.far {
            *at += by;
        }
        for u in &mut self.units {
            for at in u.starts.values_mut().chain(u.entries.values_mut()) {
                *at += by;
            }
        }
        for (at, _) in &mut self.named {
            *at += by;
        }
        for (_, from, to) in &mut self.dumped {
            *from += by;
            *to += by;
        }
        for (from, to) in self.seconds.iter_mut().chain(&mut self.colds) {
            *from += by;
            *to += by;
        }
    }

    /// Adds `part`, the next part of the batch, whose positions are those in the batch.
    fn append(&mut self, part: Generated) {
        self.parts.push(TableStarts {
            sites: self.sites.len(),
            values: self.values.len(),
            positions: self.positions.len(),
        });
        self.far.extend(part.far);
        self.units.extend(part.units);
        self.named.extend(part.named);
        self.sites.extend(part.sites);
        self.positions.extend(part.positions);
        self.values.extend(part.values);
        self.dumped.extend(part.dumped);
        self.seconds.extend(part.seconds);
        self.colds.extend(part.colds);
    }
}

/// The machine code of one call graph in a batch of its own, for tests and for checks
/// that a graph has machine code: every function of `graph` (which holds every function
/// they call) and its function values, and `lines`, the forms of the lines of a graph of
/// tests, which are entries with the symbol of the graph's first function.
/// `lines_numbers` says whether the lines and what they call hold only numbers, `Bool`,
/// and `Unit`.
pub struct TypedCode {
    tables: Arc<Tables>,
    batch: Arc<Batch>,
    starts: HashMap<Key, usize>,
    /// The key of the first line.
    lines: Key,
    stack_size: usize,
}

impl TypedCode {
    /// The code of `graph` and `lines` (see `TypedCode`). `None` when one of them does not
    /// fit, when the code could need a stack over 1 GB, or when it cannot be built, for
    /// example because the system gives no executable memory.
    pub fn build(graph: &[&Func], lines: &[&Func], lines_numbers: bool) -> Option<TypedCode> {
        let g = generate_graph(graph, lines, lines_numbers)?;
        let (tables, batch) = super::store::single_batch(g.generated, &g.lambdas, &g.named)?;
        Some(TypedCode {
            tables,
            batch,
            starts: g.starts,
            lines: line_key(graph, 0),
            stack_size: g.stack_size,
        })
    }

    /// The bytes of stack the code needs at most.
    pub fn stack_size(&self) -> usize {
        self.stack_size
    }

    /// The code of function `symbol` of the graph, or of line `k` for `Some(k)`.
    pub fn entry(&self, symbol: SymbolId, line: Option<u32>) -> EntryCode {
        let key = match (line, self.lines) {
            (None, _) => (symbol, None),
            (Some(k), (first, Some(n))) if first == symbol => (symbol, Some(n + k)),
            _ => panic!("symbol {symbol} has no lines in this graph"),
        };
        let address = self.batch.address(self.starts[&key]);
        EntryCode::new(
            self.tables.clone(),
            self.batch.clone(),
            address,
            self.stack_size,
        )
    }
}

/// The key of line `k` of a graph of tests whose first function is `graph[0]`.
fn line_key(graph: &[&Func], k: usize) -> Key {
    (graph[0].symbol, Some((graph[0].lambdas.len() + k) as u32))
}

/// A graph's code generated as one batch (`TypedCode`).
pub(super) struct GraphCode {
    pub generated: Generated,
    /// Where each item starts.
    pub starts: HashMap<Key, usize>,
    /// The value entries of the function values of each function, in order, by word.
    pub lambdas: Vec<(SymbolId, Vec<Option<usize>>)>,
    /// The value entries of the named functions, by word.
    pub named: Vec<(SymbolId, usize)>,
    pub stack_size: usize,
}

/// The code of `graph` and `lines` in one batch, as `TypedCode::build` makes it: one
/// unit of every function, function value, and line, as a graph was compiled before
/// the store.
pub(super) fn generate_graph(
    graph: &[&Func],
    lines: &[&Func],
    lines_numbers: bool,
) -> Option<GraphCode> {
    let names: Vec<SymbolId> = graph.iter().map(|f| f.symbol).collect();
    let mut items: Vec<Item> = graph.iter().flat_map(|f| function_items(f)).collect();
    if !lines.is_empty() {
        let owner = graph[0];
        items.extend(tests_items(owner, owner.lambdas.len(), lines));
    }
    let mut unit = prepare(items, &names)?;
    let numbers = number_graphs(graph);
    unit.set_numbers(lines_numbers, &|s| numbers.contains(&s));
    // Every function a `FuncRef` names has a value entry, below its target's frame.
    let named = unit.named().to_vec();
    let deepest = (named.iter())
        .map(|&s| unit.frame_of((s, None)) + value_entry_bytes(0))
        .fold(unit.deepest(), u32::max);
    let stack_size = stack_size(deepest)?;
    let by_symbol: HashMap<SymbolId, &Func> = graph.iter().map(|f| (f.symbol, *f)).collect();
    let named_funcs: Vec<(SymbolId, &Func)> = named.iter().map(|&s| (s, by_symbol[&s])).collect();
    let units = std::slice::from_ref(&unit);
    let generated = generate(
        0,
        units,
        &numbers,
        &HashMap::new(),
        &named_funcs,
        false,
        spawns(&unit),
        1,
    )?;
    let words = &generated.units[0];
    let starts = words.starts.clone();
    let lambdas = (graph.iter())
        .filter(|f| !f.lambdas.is_empty())
        .map(|f| {
            let all = (0..f.lambdas.len() as u32)
                .map(|k| words.entries.get(&(f.symbol, Some(k))).copied());
            (f.symbol, all.collect())
        })
        .collect();
    let named = (named.iter().zip(&generated.named))
        .map(|(&s, &(w, _))| (s, w))
        .collect();
    Some(GraphCode {
        generated,
        starts,
        lambdas,
        named,
        stack_size,
    })
}

/// The functions of `graph` whose own call graph holds only numbers, `Bool`, and `Unit`.
/// A call from any other function to one of them counts as an entry into a graph of
/// number functions, as the typed interpreter counts it (`Stats::typed_entries`).
fn number_graphs(graph: &[&Func]) -> HashSet<SymbolId> {
    let by_symbol: HashMap<SymbolId, &Func> = graph.iter().map(|f| (f.symbol, *f)).collect();
    graph
        .iter()
        .filter(|f| {
            let mut seen = HashSet::from([f.symbol]);
            let mut todo = vec![**f];
            while let Some(g) = todo.pop() {
                if g.holds_owned() {
                    return false;
                }
                for c in &g.callees {
                    if seen.insert(c.symbol) {
                        // A callee outside the graph leaves the graph without code.
                        let Some(callee) = by_symbol.get(&c.symbol) else {
                            return false;
                        };
                        todo.push(callee);
                    }
                }
            }
            true
        })
        .map(|f| f.symbol)
        .collect()
}

/// Whether machine code can run `f`, a function or a function value, whose parameters
/// are its declared parameters and its captures: it has at most `args::MOST_PARAMS`
/// parameters and fewer than `Src::LIMIT` values. A graph with a function that does not
/// fit runs in the typed interpreter.
///
/// Every kind of value has machine code. An integer of each kind is held in a 64-bit
/// register as the typed interpreter's word and `Value::Int` hold it: an `I64` or an
/// `I32` as its value, which for an `I32` is the 32-bit value sign-extended; a `U8` or a
/// `U32` as its value, zero-extended; and a `U64` as its 64 bits. So boxing, unboxing,
/// block parameters, calls, and runtime calls move the word unchanged, and only the
/// arithmetic and the comparisons differ by kind.
fn fits(f: &Func) -> bool {
    args::fits(f) && f.kinds.len() < Src::LIMIT
}

/// The owned slot of the first of `values` when each has one and they follow each other in
/// this order.
fn first_in_order(asg: &Assignment, values: &[Val]) -> Option<u32> {
    let slot = |v: Val| match asg.locs[v.0 as usize] {
        Some(Loc::Owned(k)) => Some(k),
        _ => None,
    };
    let first = slot(*values.first()?)?;
    let in_order = (values.iter().zip(first..)).all(|(&v, k)| slot(v) == Some(k));
    in_order.then_some(first)
}

/// The bytes of the callee-saved registers, which come in pairs.
fn saved_bytes(asg: &Assignment) -> u32 {
    8 * (asg.saved_x.len() + asg.saved_d.len()) as u32
}

/// A function's frame below its saved registers, in bytes from `sp`: the word slots
/// (`Loc::Slot`) from 0, the first of them for the arguments its calls pass in memory
/// (`args::most_words_passed`), then the 16-byte slots of `Value`s, from `region`: the
/// area where the arguments of a runtime call are built, a slot for each group of owned
/// values (`Loc::Owned`, `regs::owned_slots`: values that are never live at once and that
/// a jump or an update in place hands on share one), and, when a jump can need it, a slot
/// that holds a value while a cycle of moves is broken; then a slot for each borrowed
/// value (`Loc::Borrowed`). Last, the word that keeps the address where an owned result goes.
///
/// The prologue writes `Unit` to the slots up to the cycle slot, and a stop drops them
/// (`drop_frame`). A borrowed slot is neither: it holds the 16 bytes of a value that its
/// holder keeps, with no reference of its own (the borrow rule of `tir`), and is written
/// before it is read, by the `Borrow` that defines it.
struct Frame {
    /// The bytes of the saved registers above the frame.
    saved: u32,
    /// Where the 16-byte slots start. A multiple of 16, so each slot is aligned.
    region: u32,
    /// The slots of the argument area.
    area: u32,
    /// The owned slots.
    owned: u32,
    /// The 16-byte slots that hold owned values: the area, the owned slots, and, when a
    /// jump passes more than one owned value, the cycle slot. The borrowed slots follow
    /// them.
    slots: u32,
    /// The borrowed slots.
    borrowed: u32,
    /// The offset of the word that keeps the address for an owned result, when the
    /// function returns one.
    result: Option<u32>,
    /// The bytes from `sp` to the saved registers, a multiple of 16.
    room: u32,
    /// The bytes above the frame of the arguments the function takes in memory.
    incoming: u32,
}

impl Frame {
    /// The frame of `f`. `None` when a slot would be beyond the reach of the load and
    /// store forms.
    fn new(f: &Func, asg: &Assignment) -> Option<Frame> {
        let region = (asg.slots * 8).next_multiple_of(16);
        // A built-in call's arguments, and the `Value` of a result the form holds as a
        // number; a list's items, a record's fields, a case's values, the values of a
        // record update, a function value's captures, and the arguments of a call of a
        // function value.
        let area = f
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .map(|i| match &i.op {
                // An entry reads its arguments where they are (`call_entry`).
                Op::CallExtern {
                    builtin: Some(b), ..
                } if typed_rt::entry(*b).is_some() => 0,
                Op::CallExtern { args, .. } => args.len().max(1),
                // A result the form holds as a number comes boxed there.
                Op::Wait { .. } => 1,
                // The slow path boxes the element there.
                Op::ListSet { .. } | Op::ListPush { .. } => 1,
                // `FnGen::build` leaves values whose own slots are in order there.
                Op::MakeRecord { fields: values } | Op::MakeVariant { values, .. }
                    if first_in_order(asg, values).is_some() =>
                {
                    0
                }
                Op::MakeList { items: values }
                | Op::MakeRecord { fields: values }
                | Op::MakeVariant { values, .. }
                | Op::UpdateRecord { values, .. }
                | Op::ElementUpdate { values, .. }
                | Op::MakeClosure {
                    captures: values, ..
                }
                | Op::CallValue { args: values, .. } => values.len(),
                _ => 0,
            })
            .max()
            .unwrap_or(0);
        let area = u32::try_from(area).ok()?;
        let owned = asg.owned;
        // One move at a jump is no cycle.
        let owned_at = |v: &Val| matches!(asg.locs[v.0 as usize], Some(Loc::Owned(_)));
        let passes_several = |t: &Target| t.args.iter().filter(|v| owned_at(v)).count() > 1;
        let has_cycle = (f.blocks.iter()).any(|b| b.end.each_target().any(passes_several));
        let slots = area + owned + u32::from(has_cycle);
        let all = slots.checked_add(asg.borrowed)?;
        let end = region.checked_add(all.checked_mul(layout::SIZE as u32)?)?;
        let result = (f.ret == Kind::Value).then_some(end);
        let room = (end + if result.is_some() { 8 } else { 0 }).next_multiple_of(16);
        // The last word of the frame is within reach of `ldr` and `str`.
        if room / 8 >= INDEX_LIMIT {
            return None;
        }
        Some(Frame {
            saved: saved_bytes(asg),
            region,
            area,
            owned,
            slots,
            borrowed: asg.borrowed,
            result,
            room,
            incoming: args::memory_bytes(args::words_taken(f)),
        })
    }

    /// The bytes the function's frame takes: the saved `x29` and `x30`, the callee-saved
    /// registers, and the room below them, with the arguments it takes in memory. A
    /// function that calls it has those in its own frame too; the entry stub and a value
    /// entry count them only here.
    fn bytes(&self) -> u32 {
        16 + self.saved + self.room + self.incoming
    }

    /// The offset of 16-byte slot `i`: the area's slots first, then the owned slots.
    fn slot(&self, i: u32) -> u32 {
        debug_assert!(i < self.slots);
        self.region + i * layout::SIZE as u32
    }

    /// The offset of owned slot `k`; slot `self.owned` is the cycle slot, if there is one.
    fn owned_slot(&self, k: u32) -> u32 {
        self.slot(self.area + k)
    }

    /// The offset of borrowed slot `k`, after every slot that holds an owned value.
    fn borrowed_slot(&self, k: u32) -> u32 {
        debug_assert!(k < self.borrowed);
        self.region + (self.slots + k) * layout::SIZE as u32
    }
}

/// The entry stub, `TypedEnter(cx, at, top)`: saves the registers it changes, switches
/// `sp` to `top`, copies the arguments passed in memory to the stack, loads the counters,
/// the other arguments, and the address for an owned result from the context, calls `at`,
/// stores the results and the counters, switches back, and returns the stop flag.
///
/// With `top` 0 the code runs on the stack the stub was entered on, from the stub's own
/// `sp` after it saved its registers: every live byte of the caller is above that `sp`.
/// The stub first compares that `sp` with `Context::stack_floor`, the lowest `sp` at
/// which the code fits, and returns `NO_ROOM` without calling `at` when it is lower.
pub fn stub(a: &mut Asm) {
    let (switch, no_room, back) = (a.label(), a.label(), a.label());
    let (copied, copy) = (a.label(), a.label());
    a.push_x(FP, LR);
    a.mov_from_sp(FP);
    a.push_x(CONTEXT, STEPS);
    a.push_x(CALLS, STOP);
    a.mov(CONTEXT, X(0));
    a.mov(TARGET, X(1));
    a.mov_from_sp(SCRATCH);
    a.str_x(SCRATCH, CONTEXT, SAVED_SP);
    a.cbnz(X(2), switch);
    // `sp` is 16-byte aligned: the caller's was, and the stub pushed 48 bytes.
    a.mov(X(2), SCRATCH);
    a.ldr_x(X(3), CONTEXT, STACK_FLOOR);
    a.cmp(X(2), X(3));
    a.b_cond(Cond::Lo, no_room);
    a.bind(switch);
    a.mov_to_sp(X(2));
    // Pairs of words from the last to the first, so the first is at `sp` for the call.
    a.ldr_x(T0, CONTEXT, MEMORY_END);
    a.cbz(T0, copied);
    a.ldr_x(T1, CONTEXT, MEMORY_ARGS);
    a.bind(copy);
    a.sub_imm(T0, T0, 16);
    a.ldr_x(T2, T0, 0);
    a.ldr_x(T3, T0, 1);
    a.push_x(T2, T3);
    a.cmp(T0, T1);
    a.b_cond(Cond::Ne, copy);
    a.bind(copied);
    a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
    a.ldr_x(CALLS, CONTEXT, CALLS_LEFT);
    a.movz(STOP, 0, 0);
    for i in 0..8 {
        a.ldr_x(X(i), CONTEXT, ARGS + i as u32);
    }
    for i in 0..8 {
        a.ldr_d(D(i), CONTEXT, ARGS + 8 + i as u32);
    }
    a.ldr_x(RESULT, CONTEXT, RESULT_ADDRESS);
    a.blr(TARGET);
    a.str_x(X(0), CONTEXT, RESULT_X);
    a.str_d(D(0), CONTEXT, RESULT_D);
    a.str_x(STEPS, CONTEXT, STEPS_LEFT);
    a.str_x(CALLS, CONTEXT, CALLS_LEFT);
    a.ldr_x(SCRATCH, CONTEXT, SAVED_SP);
    a.mov_to_sp(SCRATCH);
    a.mov(X(0), STOP);
    a.bind(back);
    a.pop_x(CALLS, STOP);
    a.pop_x(CONTEXT, STEPS);
    a.pop_x(FP, LR);
    a.ret();
    a.bind(no_room);
    a.movz(X(0), typed_rt::NO_ROOM as u16, 0);
    a.b(back);
}

/// Pushes the registers that `KEPT_X` and `KEPT_D` name.
fn push_kept(a: &mut Asm) {
    for &(x, y) in KEPT_X {
        a.push_x(X(x), X(y));
    }
    for &(x, y) in KEPT_D {
        a.push_d(D(x), D(y));
    }
}

/// Pops what `push_kept` pushed.
fn pop_kept(a: &mut Asm) {
    for &(x, y) in KEPT_D.iter().rev() {
        a.pop_d(D(x), D(y));
    }
    for &(x, y) in KEPT_X.iter().rev() {
        a.pop_x(X(x), X(y));
    }
}

/// The code a `Step` with no steps left in `x20` calls with `bl`, once in each batch: with
/// the site in `x17`, it calls `rt_steps` with every register that can hold a value kept,
/// loads the steps left into `x20`, and returns with `rt_steps`' status in `x16`. A step
/// site's cold code is four words or so: the site, the `bl`, the test of the status, and
/// the jump back. `x17` does not come back as it was.
///
/// It is `kept_call` of `rt_steps`, which it enters after its first instruction, with
/// the site moved to where `kept_call` takes its first argument.
fn steps_trampoline(a: &mut Asm, kept: Label) {
    a.push_x(X(12), LR);
    a.mov(X(12), X(17));
    a.mov_imm(TARGET, typed_rt::steps_address());
    a.bl(kept);
    a.pop_x(X(12), LR);
    a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
    a.ret();
}

/// The code that calls a runtime function with every register that can hold a value
/// kept, once in each batch (plan 103). A slow path reaches it with `bl`, with the
/// function's address in `x16` and the arguments after the context in `x12` to `x15`
/// and `x17`, the scratch registers, which hold no value: so the slow path changes no
/// register that holds one, and an instruction whose only call is made this way is not
/// a call for the registers (`regs::calls`). The function's status comes back in `x16`
/// and its second result word in `x17`.
fn kept_call(a: &mut Asm) {
    a.push_x(X(12), LR);
    push_kept(a);
    a.mov(X(0), CONTEXT);
    for (to, from) in [(1, 12), (2, 13), (3, 14), (4, 15), (5, 17)] {
        a.mov(X(to), X(from));
    }
    a.blr(TARGET);
    a.mov(TARGET, X(0));
    a.mov(X(17), X(1));
    pop_kept(a);
    a.pop_x(X(12), LR);
    a.ret();
}

/// Texts longer than this many bytes are compared by the runtime (`rt_texts_differ`), whose
/// `memcmp` reads more than a word at a time.
const LONG_TEXT: u32 = 128;

/// The code that compares the bytes of two texts of one length, once in each batch. `x12`
/// and `x13` hold the addresses of their allocations. `x14` comes back as 0 when the bytes
/// are equal and as another number when they are not. It changes the scratch registers
/// `x12` to `x17` alone, so a comparison is not a call for the registers (`regs::calls`).
///
/// It compares a word at a time, from the front. The last word is loaded whole when the
/// texts end inside it: a word at a multiple of 8 bytes is in one page, so the load reads
/// nothing that is not mapped, and the bytes past the end are shifted out before the test.
fn texts_differ(a: &mut Asm, kept: Label) {
    let (x, y, left, wx, wy) = (X(12), X(13), X(14), X(15), X(17));
    let (words, tail, long, done) = (a.label(), a.label(), a.label(), a.label());
    a.ldr_x(left, x, TEXT_LEN_WORD);
    a.lsl(left, left, 1);
    a.lsr(left, left, 1);
    a.cmp_imm(left, LONG_TEXT);
    a.b_cond(Cond::Hi, long);
    a.add_imm(x, x, layout::THIN_DATA as u32);
    a.add_imm(y, y, layout::THIN_DATA as u32);
    a.bind(words);
    a.subs_imm(left, left, 8);
    a.b_cond(Cond::Lo, tail);
    a.ldr_x(wx, x, 0);
    a.ldr_x(wy, y, 0);
    a.add_imm(x, x, 8);
    a.add_imm(y, y, 8);
    a.eor(wx, wx, wy);
    a.cbz(wx, words);
    a.mov(left, wx);
    a.ret();
    // `left` is the number of bytes in the last word, less 8. The word is shifted by the
    // bits past the end: 64 less 8 for each byte, which is `-8 * left` modulo 64.
    a.bind(tail);
    a.add_imm(left, left, 8);
    a.cbz(left, done);
    a.ldr_x(wx, x, 0);
    a.ldr_x(wy, y, 0);
    a.eor(wx, wx, wy);
    a.lsl(left, left, 3);
    a.negs(left, left);
    a.lslv(left, wx, left);
    a.bind(done);
    a.ret();
    a.bind(long);
    a.push_x(X(12), LR);
    a.mov_imm(TARGET, typed_rt::texts_differ_address());
    a.bl(kept);
    a.pop_x(X(12), LR);
    a.mov(left, X(17));
    a.ret();
}

/// The bytes below the saved `x29` and `x30` of a value entry with `captures` captures,
/// above the arguments it passes in memory: an owned slot for each capture, then the
/// words that keep the address of the caller's argument area and the address for the
/// result.
fn value_entry_room(captures: u32) -> u32 {
    captures * layout::SIZE as u32 + 16
}

/// The bytes a value entry's frame takes, without the arguments it passes in memory,
/// which its target's frame counts (`Frame::bytes`).
pub(super) fn value_entry_bytes(captures: u32) -> u32 {
    16 + value_entry_room(captures)
}

/// The value entry of `target`, item `key` of the batch or a function of an earlier batch
/// (`Linker`), whose last `captures` parameters are its captures: what a call of a
/// function value calls. `x0` holds the address of the caller's argument area, one boxed
/// value for each declared parameter; `x1` the address of the caller's slot that holds
/// the function value; `x2` 1 when the call only borrows it, else 0; `x8` the address of
/// the caller's slot for the boxed result, which holds `Unit`.
///
/// When the target borrows each owned capture (`reads_captures`), the entry passes the
/// captures from where the function value holds them (`Context::captures`), with no copy
/// and no reference added. The caller keeps the function value until the call returns, so
/// they live that long, and nothing writes them: a function value never changes.
/// Else it copies them into its own slots (`rt_captures`), which takes the function value
/// first unless the call borrows it, so a target that changes a capture finds the last
/// reference where there is one.
///
/// Then it passes each argument and capture as the target's normal code
/// takes it: a number unboxed into its register or its word at `sp` (`args.rs`), which
/// leaves `Unit` in its slot, and an owned value as the address of its slot, which the
/// target's prologue empties, or, for a parameter the target borrows (`Func::borrows`),
/// leaves as it is. So the caller's area and the entry's slots hold `Unit` when the
/// target starts, but for the values the target borrows, which the entry owns for the
/// call. After the call it boxes a number result into the result slot and drops those
/// values (`rt_drop_slots`), so the area and its slots hold `Unit` again. It counts no
/// step and no call: the caller did. When the target stops, it drops its slots and
/// returns, and the caller drops its area with its frame and adds the frame of the call,
/// as for `Op::Call`.
fn value_entry(a: &mut Asm, target: &Func, link: &mut Linker, key: Key, captures: u32) {
    let slot = layout::SIZE as u32;
    let declared = target.params.len() - captures as usize;
    let in_place = args::reads_captures(target, captures);
    // The captures the entry copies.
    let captures = if in_place { 0 } else { captures };
    let passed = args::memory_bytes(args::words_taken(target));
    let area_word = (passed + captures * slot) / 8;
    let result_word = area_word + 1;
    let room = passed + value_entry_room(captures);
    debug_assert!(room.is_multiple_of(16) && room / 8 < INDEX_LIMIT);
    let stopped = a.label();
    let epilogue = a.label();
    a.push_x(FP, LR);
    a.mov_from_sp(FP);
    a.sub_imm(SP, SP, room);
    a.str_x(X(0), SP, area_word);
    a.str_x(RESULT, SP, result_word);
    // The stack holds old bytes, and a stop drops every slot.
    for i in 0..captures {
        a.str_x(XZR, SP, (passed + i * slot) / 8 + TAG_WORD);
    }
    if in_place {
        a.ldr_x(TARGET, CONTEXT, CAPTURES);
    } else {
        // `x1` still names the caller's slot.
        a.mov(X(0), CONTEXT);
        a.mov(X(4), X(2));
        a.add_imm(X(2), SP, passed);
        a.mov_imm(X(3), captures as u64);
        a.mov_imm(TARGET, typed_rt::captures_address());
        a.blr(TARGET);
        a.cbnz(X(0), stopped);
    }
    a.ldr_x(SCRATCH, SP, area_word);
    let kinds: Vec<Kind> = target.params.iter().map(|&p| target.kind(p)).collect();
    for (i, (&kind, place)) in kinds.iter().zip(args::places(&kinds)).enumerate() {
        let (base, at) = if i < declared {
            (SCRATCH, i as u32 * slot)
        } else if in_place {
            (TARGET, (i - declared) as u32 * slot)
        } else {
            (SP, passed + (i - declared) as u32 * slot)
        };
        // The entry owns the arguments and its copies of the captures. A number holds no
        // pointer, so writing `Unit` gives it up.
        let owns = i < declared || !in_place;
        // A word for memory goes through `T0`.
        let r = match place {
            Place::Nowhere => continue,
            Place::General(r) => X(r),
            Place::Float(r) => {
                a.ldr_d(D(r), base, at / 8 + PAYLOAD_WORD);
                if owns {
                    a.str_x(XZR, base, at / 8 + TAG_WORD);
                }
                continue;
            }
            Place::Memory(_) => T0,
        };
        match kind {
            Kind::Value => a.add_imm(r, base, at),
            Kind::Bool => a.ldrb(r, base, at + layout::BOOL as u32),
            _ => a.ldr_x(r, base, at / 8 + PAYLOAD_WORD),
        }
        if let Place::Memory(k) = place {
            a.str_x(r, SP, k);
        }
        if kind != Kind::Value && owns {
            a.str_x(XZR, base, at / 8 + TAG_WORD);
        }
    }
    if target.ret == Kind::Value {
        a.ldr_x(RESULT, SP, result_word);
    }
    match key {
        (s, None) => link.call(a, s, false),
        key => a.bl(link.calls.labels[&key]),
    }
    a.cbnz(STOP, stopped);
    match target.ret {
        Kind::Int(_) => {
            a.ldr_x(SCRATCH, SP, result_word);
            a.movz(T0, layout::TAG_INT as u16, 0);
            a.str_x(T0, SCRATCH, TAG_WORD);
            a.str_x(X(0), SCRATCH, PAYLOAD_WORD);
        }
        Kind::F64 => {
            a.ldr_x(SCRATCH, SP, result_word);
            a.movz(T0, layout::TAG_F64 as u16, 0);
            a.str_x(T0, SCRATCH, TAG_WORD);
            a.str_d(D(0), SCRATCH, PAYLOAD_WORD);
        }
        Kind::Bool => {
            a.ldr_x(SCRATCH, SP, result_word);
            a.movz(T0, layout::TAG_BOOL as u16, 0);
            a.orr_lsl(T0, T0, X(0), BOOL_SHIFT);
            a.str_x(T0, SCRATCH, TAG_WORD);
        }
        // The result slot holds `Unit` already, or the target wrote its result there.
        Kind::Unit | Kind::Value => {}
    }
    // The values the target borrowed, which the entry owns.
    for i in (0..target.params.len()).filter(|&i| target.borrows.has(i)) {
        if i < declared {
            a.ldr_x(SCRATCH, SP, area_word);
            give_up(a, SCRATCH, i as u32 * slot, link.calls.lends);
        } else if !in_place {
            give_up(
                a,
                SP,
                passed + (i - declared) as u32 * slot,
                link.calls.lends,
            );
        }
    }
    a.b(epilogue);
    a.bind(stopped);
    if captures > 0 {
        a.mov(X(0), CONTEXT);
        a.add_imm(X(1), SP, passed);
        a.mov_imm(X(2), captures as u64);
        a.mov_imm(TARGET, typed_rt::drop_slots_address());
        a.blr(TARGET);
    }
    a.movz(STOP, 1, 0);
    a.bind(epilogue);
    a.sub_imm(SP, FP, 0);
    a.pop_x(FP, LR);
    a.ret();
}

/// Branches to `slow` when some thread has a loan of the value whose allocation is at `T2`
/// (`crate::loan`): the runtime then changes this thread's loan and not the count, which
/// other threads change too. Uses `T0`.
fn lent(a: &mut Asm, slow: Label) {
    a.ldr_x(T0, T2, 0);
    a.lsr(T0, T0, crate::loan::BATCH_SHIFT);
    a.cbnz(T0, slow);
}

/// Gives up the value in the 16-byte slot at `base + at` and leaves `Unit` there, as
/// `FnGen::count_down` does: inline for a value without a pointer, a case without values,
/// the empty list, and a count above 1, and through `rt_drop_slots` for the last
/// reference, a map, and a function value. Uses `T0` to `T3`, and the slow path changes
/// the registers a call may change, so a `base` other than `SP` is loaded again after.
/// `lends` is `Linker::lends`.
fn give_up(a: &mut Asm, base: X, at: u32, lends: bool) {
    let (unit, sub, other, retry, slow, done) = (
        a.label(),
        a.label(),
        a.label(),
        a.label(),
        a.label(),
        a.label(),
    );
    a.ldrb(T3, base, at + layout::TAG as u32);
    a.cmp_imm(T3, PLAIN_TAG as u32);
    a.b_cond(Cond::Ls, unit);
    a.ldr_x(T2, base, at / 8 + PAYLOAD_WORD);
    a.cmp_imm(T3, layout::TAG_VARIANT as u32);
    a.b_cond(Cond::Lo, sub);
    a.b_cond(Cond::Ne, other);
    a.cbz(T2, unit);
    a.b(sub);
    a.bind(other);
    a.cmp_imm(T3, layout::TAG_LIST as u32);
    a.b_cond(Cond::Ne, slow);
    a.ldrb(T0, T2, layout::LIST_KIND as u32);
    a.cmp_imm(T0, layout::KIND_EMPTY as u32);
    a.b_cond(Cond::Eq, unit);
    a.bind(sub);
    if lends {
        lent(a, slow);
    }
    a.bind(retry);
    a.ldxr(T0, T2);
    a.cmp_imm(T0, 1);
    a.b_cond(Cond::Eq, slow);
    a.sub_imm(T0, T0, 1);
    a.stlxr(T1, T0, T2);
    a.cbnz(T1, if lends { slow } else { retry });
    a.bind(unit);
    a.str_x(XZR, base, at / 8 + TAG_WORD);
    a.b(done);
    a.bind(slow);
    a.mov(X(0), CONTEXT);
    a.add_imm(X(1), base, at);
    a.mov_imm(X(2), 1);
    a.mov_imm(TARGET, typed_rt::drop_slots_address());
    a.blr(TARGET);
    a.bind(done);
}

/// Code after the function's blocks, reached rarely.
enum Cold<'g> {
    /// Calls `rt_stop` for the site, after storing the operands in the context. An
    /// operand that is an integer constant is built here, since the code may not have
    /// written it (`Immediate`). `undo` is for a sum with an immediate that wrote its
    /// result over its operand before the check failed (`Undo`): the operand is computed
    /// back first. `early` steps were counted before their `Step` ran
    /// (`FnGen::insts`), and are given back first.
    Stop {
        site: u64,
        operands: Vec<Val>,
        undo: Option<Undo>,
        early: u32,
    },
    /// Calls `rt_stop` for the site, after storing the registers, as they are at the branch
    /// to this code, in the context as the operands. `early` is as in `Stop`.
    StopWords {
        site: u64,
        words: [X; 2],
        early: u32,
    },
    /// The steps of a group of `Step`s of one block that were counted with one
    /// subtraction (`FnGen::insts`), where fewer than `count` are left: gives the
    /// `count` back, then writes the instructions `first..=last` of block `block`
    /// again, each `Step` counted alone, and goes to `done`, after the last of them in
    /// the block's code. So the run takes its next steps, gives way, or stops at the
    /// same `Step` as with no group. `frames`, `writing`, and `with_facts` are those of
    /// the block's code where the group starts.
    StepGroup {
        block: usize,
        first: usize,
        last: usize,
        count: u32,
        done: Label,
        frames: Frames,
        writing: (usize, usize),
        with_facts: bool,
        /// For a group that goes on in the loop's test, written again after the block
        /// (`FnGen::steps_ahead`): the jump's target and where the target's own code
        /// starts. The out-of-line code then makes the jump, and `done` is not used.
        jump: Option<(Label, &'g Target)>,
    },
    /// A callee stopped: calls `rt_frame` for the site.
    Frame { site: u64 },
    /// A `Step` at `site` found no steps left: calls the batch's `steps_trampoline`, which
    /// takes the next chunk into `x20`, and goes back to `back`, or stops.
    Steps { site: u64, back: Label },
    /// A runtime function recorded the stop already.
    Stopped,
    /// A reference count went above `isize::MAX`: calls `rt_count_overflow`, which stops
    /// the process.
    Overflow,
    /// Calls the runtime function at `address` with the context and `args`, stops when
    /// it returns a status other than 0, and else goes back to `back`: what an inline
    /// instruction does when its inline code does not apply.
    Slow {
        address: u64,
        args: Vec<Arg>,
        back: Label,
    },
    /// A call of a function value at `site` whose target is a prelude function the
    /// runtime implements: calls `rt_value_extern` with the function value's slot at
    /// `f`, the `count` arguments in the argument area, and the result's slot at `out`,
    /// stops when it returns a status other than 0, and else goes back to `back`.
    ValueExtern {
        site: u64,
        f: u32,
        count: u64,
        out: u32,
        back: Label,
    },
    /// A list instruction whose inline code does not apply: writes the slot of `held`, a
    /// list the code keeps in registers, calls its runtime function, with every register
    /// kept when `kept` (`regs::keeps_registers`), loads the registers of `reload`
    /// again (`FnGen::reloads`), and goes back to `back`, after the tests of `again`
    /// when the code at `back` relies on facts. `early` steps were counted before their
    /// `Step` ran (`FnGen::insts`): they are given back before the call, which may stop
    /// the program, and counted again where the code goes back to `back`.
    List {
        slow: ListSlow,
        back: Label,
        held: Option<Val>,
        again: Option<Again>,
        kept: bool,
        reload: Vec<KeptList>,
        early: u32,
    },
    /// On the way into a loop, the list in the owned slot at `sp + again.slot` did not
    /// pass the tests of the facts that the loop's body relies on (plan 103,
    /// `FnGen::enter`): calls `rt_list_ready` for kind `kind` and room for `extra`
    /// elements when the list has that kind, or is the empty list before a push of a
    /// flat kind, then tests the facts of `again`, and goes back to `back`. The call is
    /// made only when the instruction it stands in for is sure to run and to copy or
    /// allocate itself: at least `steps` steps are left, the `Step`s of the body before
    /// that instruction, and its index `index`, when it has one, is inside the list
    /// (`facts::Make`). A list that the call cannot make ready or is not made for, or
    /// that fails a test after it, goes to `again.resume`, the start of the body in the
    /// code made with no facts.
    Ready {
        kind: u8,
        extra: u8,
        index: Option<Val>,
        steps: u32,
        enters: u32,
        again: Again,
        back: Label,
        reload: Vec<KeptList>,
    },
    /// Where the code made with no facts comes to the body of the loop with header
    /// `header`, which makes facts on the way in: tests every fact known at the start of
    /// the body that the code relies on, and goes to the body in the code made with
    /// facts when all hold, and else to the body in the code made with no facts.
    Reenter { header: usize },
    /// A record update whose record has another reference: moves the values to the
    /// argument area, calls `rt_update_record` with update `update`'s positions, the
    /// record at `base`, and the result's slot at `out`, and goes back to `back`.
    Update {
        update: u64,
        base: u32,
        values: Vec<Val>,
        out: u32,
        back: Label,
        kept: bool,
    },
}

/// What the slow path of a list instruction tests after its runtime call (plan 102,
/// `facts.rs`): the facts `facts` of the list in the slot at `sp + slot`, which the
/// code after the instruction relies on. When one does not hold, the slow path goes to
/// `resume`, the place after the same instruction in the code made with no facts.
struct Again {
    slot: u32,
    facts: SlotFacts,
    resume: Label,
}

/// The most instructions between the `Step`s of a group that is counted as one
/// (`FnGen::insts`): the out-of-line code of the group writes each again.
const MOST_BETWEEN: usize = 32;

/// What a failed check of `adds reg, reg, #imm` or `subs reg, reg, #imm` does before it
/// stops: the opposite instruction, which puts the operand back in `reg`. Both are exact
/// in 64 bits whatever the flags were.
#[derive(Clone, Copy, Debug)]
struct Undo {
    reg: X,
    /// Whether the instruction added `imm`.
    added: bool,
    imm: Imm12,
}

/// What a branch tests: a register that is not zero, a register that is zero, or a
/// condition of the flags, with the position right after the instruction that set them.
#[derive(Clone, Copy, Debug)]
enum Test {
    NotZero(X),
    Zero(X),
    Flags(Cond, usize),
}

/// An argument of a runtime call after the context: the address of the 16-byte slot at
/// an offset from `sp`, a number, or the context's first or second operand word.
#[derive(Clone, Copy, Debug)]
enum Arg {
    Slot(u32),
    Imm(u64),
    Operand,
    Operand1,
}

/// The runtime call that does what an inline list instruction does when the list has
/// another kind, another reference, no room, or the index is outside it.
enum ListSlow {
    /// `rt_list_get` at `site` on the list in the owned slot at `list`, which defines
    /// `dst`.
    Get {
        site: u64,
        list: u32,
        index: Val,
        dst: Val,
    },
    /// `rt_list_set` at `site`, which takes the list at `list` and writes the result to
    /// the slot at `out`.
    Set {
        site: u64,
        list: u32,
        index: Val,
        value: Val,
        out: u32,
    },
    /// `rt_list_push`, as `Set`.
    Push { list: u32, value: Val, out: u32 },
    /// `rt_bytes_push`, which takes the `Bytes` at `bytes` and writes the result to the
    /// slot at `out`.
    BytesPush { bytes: u32, byte: Val, out: u32 },
    /// `rt_index` at `site` on the list in the owned slot at `list`, which writes the
    /// element to the slot at `out`.
    Index {
        site: u64,
        list: u32,
        index: Val,
        out: u32,
    },
    /// `rt_borrow_index` at `site` on the list in the slot at `list`, which writes the
    /// element of a list of numbers to the borrowed slot at `out` of `dst`, after `Unit`
    /// is written there, or stops. A `dst` the code keeps in registers is loaded from the
    /// slot after.
    Borrow {
        site: u64,
        list: u32,
        index: Val,
        out: u32,
        dst: Val,
    },
    /// `rt_list_take_at` at `site`, as `Index`; the list stays in its slot.
    TakeAt {
        site: u64,
        list: u32,
        index: Val,
        out: u32,
    },
    /// `rt_list_put_at`, which takes the list at `list` and the value at `value` and
    /// writes the list to the slot at `out`.
    PutAt {
        list: u32,
        index: Val,
        value: u32,
        out: u32,
    },
    /// `rt_update_element`, which takes the list at `list`, writes `values` at the
    /// positions of `update` in the record at `index`, and writes the list to the slot at
    /// `out`.
    Update {
        update: u64,
        list: u32,
        index: Val,
        values: Vec<Val>,
        out: u32,
    },
}

/// The `Step`s counted with one subtraction (`FnGen::step_group`).
struct StepGroup {
    /// The last instruction of the block that the group's out-of-line code writes.
    last: usize,
    /// How many `Step`s of the block the group has.
    steps: u32,
    /// How many `Step`s of the test written after the block it has.
    ahead: u32,
}

/// The `Step`s at the start of a run of instructions that can be counted together
/// (`FnGen::step_run`).
struct StepRun {
    /// The place of the last of them.
    last: usize,
    steps: u32,
    /// Whether every instruction of the run may be between two of them.
    whole: bool,
}

/// What a call returns that ends before the function makes a frame
/// (`FnGen::early_return`).
#[derive(Clone, Copy, Debug)]
enum Leaf {
    Parameter(Val),
    Constant(Const),
    EmptyCase(u16),
}

/// The code generator of one function.
struct FnGen<'g> {
    a: &'g mut Asm,
    f: &'g Func,
    link: &'g mut Linker,
    /// The functions the code calls whose own graph holds no owned value.
    numbers: &'g HashSet<SymbolId>,
    /// Whether the graph of the function, or of the lines a line is one of, holds no
    /// owned value.
    own_numbers: bool,
    tables: &'g mut CodeTables,
    asg: &'g Assignment,
    frame: &'g Frame,
    blocks: Vec<Label>,
    epilogue: Label,
    /// By `Val`, where the caller put each parameter, while the code before the prologue
    /// is written (`early_return`).
    at_entry: Option<Vec<Option<Loc>>>,
    /// The code that drops the frame's owned slots and returns with the stop flag set,
    /// made the first time a runtime function can stop.
    stopped: Option<Label>,
    /// The code that stops the process when a count would overflow, made the first time
    /// an instruction adds a reference inline.
    overflow: Option<Label>,
    cold: Vec<(Label, Cold<'g>)>,
    /// The index of the function's first constant in the constants of its part.
    value_base: usize,
    /// The frames of the block being emitted, which each site made there reports.
    frames: Frames,
    /// The holder and the part of each borrowed value, by `Val`, for the checks of a
    /// debug build.
    views: Vec<Option<(Val, Part)>>,
    /// The integer constant each value is, by `Val`, when an `Op::Const` defines it: a
    /// shift by a constant count needs no check, and an instruction may take the
    /// constant as an immediate (`Immediate`).
    ints: Vec<Option<i64>>,
    /// By `Val`, whether the code writes the value: false for a constant whose every use
    /// is the count of a shift or another operand that its instruction takes as an
    /// immediate (`immediate`), and for the first shift of a rotation (`Rotation`).
    written: Vec<bool>,
    /// The constants the code keeps in registers across loops (`regs::keep_constants`),
    /// by the block whose end builds them.
    builds: Vec<(u32, Val, Const)>,
    /// By `Val`, whether the value is a condition that only its block's branch reads
    /// and that the branch computes itself (`Test`): a comparison of numbers or a `Not`
    /// that is the last instruction of its block. The code writes no such value.
    fused: Vec<bool>,
    /// The rotations, by the `Val` of the second shift of each (see `Rotation`).
    rotations: HashMap<Val, Rotation>,
    /// By the `Val` of the `|` of each rotation, the second shift's `Val`, which holds the
    /// rotated value.
    rotated: HashMap<Val, Val>,
    /// Adjacent `~a & b` or `b & ~a` pairs collapsed into ARM64 `bic`/`bic_w`, by the
    /// `Val` of the `&`.
    bit_clears: HashMap<Val, BitClear>,
    /// Whether the code audits proofs (`generate`): it then keeps the check of each
    /// instruction whose site is proved and marks the check's site.
    audit: bool,
    /// What is known about the lists in owned slots at each list instruction (plan 102),
    /// and the facts made on the way into loops (plan 103).
    facts: &'g Facts,
    /// By body in place of its call, whether the code leaves the count of the call out
    /// (`uncounted`).
    uncounted: Vec<bool>,
    /// The field indexes of the `TakeField` instructions of the function: a record of
    /// the function may hold `Unit` at such an index, where a field was moved out
    /// (rule 6 of the records, before `FnGen::element_at`).
    taken_fields: HashSet<u16>,
    /// Whether the code being written relies on `facts`: the first copy of the blocks
    /// does, and the second copy and the start for proved calls make every test.
    with_facts: bool,
    /// The block and the index of the instruction being written.
    at: (usize, usize),
    /// The block whose code is being written, which is not the block of `at` for the
    /// instructions of a loop's test written again at the end of another block
    /// (`tests_again`), and how many instructions were written for it before the one
    /// being written. Both copies write the same instructions for a block in the same
    /// order, so the pair names the same place in each.
    writing: (usize, usize),
    /// The block written after the one being written, which a jump to it falls through
    /// to; `usize::MAX` when none follows.
    next: usize,
    /// The places of the second copy that a slow path of the first goes to, by
    /// `writing`: each is bound after the instruction with that count of that block.
    resume: HashMap<(usize, usize), Label>,
    /// Whether the second copy of the blocks is being written.
    second: bool,
    /// The labels of the blocks in the first copy, while the second is written.
    first: Vec<Label>,
    /// By block, for the body of a loop that makes facts on the way in: where the body
    /// starts in the second copy. The way in goes there when it cannot make the facts.
    /// A jump of the second copy to such a body does not: it goes to `Cold::Reenter`.
    second_starts: HashMap<usize, Label>,
    /// In the build that measures stage 2 of plan 097 (`tir::prove::stage2`): the span
    /// of the instruction being written.
    #[cfg(rift_stage2)]
    current: crate::span::Span,
}

/// By body in place of its call (`Func::inlined`), as `Block::inlined` names it: whether
/// machine code leaves the count of the call out at its `Enter` and `Leave` (plan 102),
/// because nothing in the body reads the calls left.
///
/// `Enter` checks that a call may start (`x21` is not 0) and counts it (`x21` less one),
/// and `Leave` counts it back, as a call does; the typed interpreter does the same with
/// its depth. The check stays. The count matters only to what reads `x21` before the
/// `Leave`. The readers of `x21` are: the check of a `Call`, a `CallLambda`, a
/// `CallValue`, and a `Spawn`; `Spawn`, which passes it to `rt_spawn_job` as the depth
/// of the task; the check of an `Enter`; and the entry stub (`stub`), which loads it
/// when the code is entered and stores it when the code returns, a word that nothing
/// reads after the run. No runtime function reads it: a stop reports frames, not a
/// depth (`rt_stop`, `rt_frame`), and `rt_steps` and the slow effects keep only the
/// steps. So in a body with none of those five instructions in its blocks, or in the
/// blocks of a body written inside it, the code runs the same with `x21` one higher,
/// and the nesting limit is reached at the same `Enter` or call as before.
///
/// The body an instruction is in is the one its block starts in, until an `Enter` or a
/// `Leave` before it (`Func::context_after`); `verify` checks that every path agrees.
fn uncounted(f: &Func) -> Vec<bool> {
    // By body: whether no instruction in it, or in a body inside it, reads the calls left.
    let mut out = vec![true; f.inlined.len() + 1];
    if f.inlined.is_empty() {
        return out;
    }
    for b in &f.blocks {
        let mut at = b.inlined;
        for inst in &b.insts {
            let reads = matches!(
                inst.op,
                Op::Call { .. }
                    | Op::CallLambda { .. }
                    | Op::CallValue { .. }
                    | Op::Spawn { .. }
                    | Op::Enter(_)
            );
            let mut body = at as usize;
            while reads && body != 0 && std::mem::replace(&mut out[body], false) {
                body = f.inlined[body - 1].outer as usize;
            }
            at = f.context_after(at, &inst.op);
        }
    }
    out
}

/// Whether the form of `f` starts with an `End::Entry`: it then has a second prologue
/// for proved calls.
fn has_proved_entry(f: &Func) -> bool {
    matches!(f.blocks.first().map(|b| &b.end), Some(End::Entry { .. }))
}

/// `(x >> n) | (x << (w - n))`, or the same with the two shifts the other way, on a `U32`
/// or `U64` `x` of width `w`, with constant counts, where each shift's only use is the
/// `|`, and the three are in one block, in order: one `ror`. The first shift is not
/// written; the second writes the rotation, while `x` is still live as its operand. When
/// the `|` comes right after it, the rotation goes to the `|`'s own value, whose place
/// holds nothing live there but the operands of the `|` (one of them not written), and
/// the `|` writes nothing; else it goes to the second shift's value, which is live until
/// the `|`, and the `|` moves it to its own.
#[derive(Clone, Copy, Debug)]
struct Rotation {
    kind: IntKind,
    x: Val,
    /// The count of the rotation to the right.
    right: u32,
    /// The value the rotation is written to.
    into: Val,
}

/// The rotations of `f` (`Rotation`), by the second shift's `Val`; the second shift of
/// each, by the `Val` of its `|` when the `|` moves the rotation; and the values the code
/// does not write: the first shifts, and the `|` the rotation is written to.
fn rotations(
    f: &Func,
    uses: &[u32],
    ints: &[Option<i64>],
) -> (HashMap<Val, Rotation>, HashMap<Val, Val>, Vec<Val>) {
    let mut found = HashMap::new();
    let mut rotated = HashMap::new();
    let mut skipped = Vec::new();
    for block in &f.blocks {
        // The block's shifts by a constant: the index of the instruction, the kind, the
        // operator, `x`, and the count.
        let mut shifts: HashMap<Val, (usize, IntKind, BitOp, Val, i64)> = HashMap::new();
        for (at, inst) in block.insts.iter().enumerate() {
            let Some(d) = inst.dst else { continue };
            let Op::IntBit { kind, op, a, b, .. } = inst.op else {
                continue;
            };
            if !matches!(kind, IntKind::U32 | IntKind::U64) {
                continue;
            }
            match op {
                BitOp::Shl | BitOp::Shr => {
                    if let Some(n) = ints[b.0 as usize] {
                        shifts.insert(d, (at, kind, op, a, n));
                    }
                }
                BitOp::Or => {
                    let (Some(&p), Some(&q)) = (shifts.get(&a), shifts.get(&b)) else {
                        continue;
                    };
                    let (first, second, (fv, sv)) = if p.0 < q.0 {
                        (p, q, (a, b))
                    } else {
                        (q, p, (b, a))
                    };
                    let width = kind.bits() as i64;
                    let ok = first.1 == kind
                        && second.1 == kind
                        && first.2 != second.2
                        && first.3 == second.3
                        && first.4 > 0
                        && second.4 > 0
                        && first.4 + second.4 == width
                        && uses[fv.0 as usize] == 1
                        && uses[sv.0 as usize] == 1;
                    if !ok {
                        continue;
                    }
                    let right = if first.2 == BitOp::Shr {
                        first.4
                    } else {
                        second.4
                    };
                    let adjacent = second.0 + 1 == at;
                    found.insert(
                        sv,
                        Rotation {
                            kind,
                            x: first.3,
                            right: right as u32,
                            into: if adjacent { d } else { sv },
                        },
                    );
                    if adjacent {
                        skipped.push(d);
                    } else {
                        rotated.insert(d, sv);
                    }
                    skipped.push(fv);
                }
                _ => {}
            }
        }
    }
    (found, rotated, skipped)
}

#[derive(Clone, Copy)]
struct BitClear {
    kind: IntKind,
    other: Val,
    negated: Val,
}

/// Adjacent single-use `~x` followed immediately by `other & ~x` or `~x & other` of the
/// same integer kind, collapsed into one `bic` or `bic_w` instruction. Returns the map
/// from each `&`'s `Val` to its `BitClear` and the `IntNot` `Val`s to skip.
fn bit_clears(f: &Func, uses: &[u32]) -> (HashMap<Val, BitClear>, Vec<Val>) {
    let mut found = HashMap::new();
    let mut skipped = Vec::new();
    for block in &f.blocks {
        for pair in block.insts.windows(2) {
            let [first, second] = pair else { continue };
            let (Some(not_v), Some(and_v)) = (first.dst, second.dst) else {
                continue;
            };
            let Op::IntNot { kind, a: x } = first.op else {
                continue;
            };
            let Op::IntBit {
                kind: k2,
                op: BitOp::And,
                a,
                b,
                ..
            } = second.op
            else {
                continue;
            };
            if k2 != kind || uses[not_v.0 as usize] != 1 {
                continue;
            }
            let other = if a == not_v {
                b
            } else if b == not_v {
                a
            } else {
                continue;
            };
            found.insert(
                and_v,
                BitClear {
                    kind,
                    other,
                    negated: x,
                },
            );
            skipped.push(not_v);
        }
    }
    (found, skipped)
}

impl Operands for FnGen<'_> {
    fn asm(&mut self) -> &mut Asm {
        self.a
    }

    /// Constants are values of their own in the typed form.
    fn consts(&self) -> &[Value] {
        &[]
    }

    fn x_local(&mut self, slot: u16, scratch: X) -> X {
        self.read_x(Val(slot as u32), scratch)
    }

    fn d_local(&mut self, slot: u16, scratch: D) -> D {
        self.read_d(Val(slot as u32), scratch)
    }

    fn put_x(&mut self, dst: u16, r: X) {
        self.write_x(Val(dst as u32), r);
    }

    fn put_d(&mut self, dst: u16, r: D) {
        self.write_d(Val(dst as u32), r);
    }

    fn result_d(&self, dst: u16) -> D {
        match self.loc(Val(dst as u32)) {
            Some(Loc::D(r)) => D(r),
            _ => F2,
        }
    }
}

/// The operand of a `num.rs` sequence for value `v`. `fits` keeps every value below
/// `Src::LIMIT`.
fn src(v: Val) -> Src {
    Src::local(v.0 as usize)
}

fn slot(v: Val) -> u16 {
    v.0 as u16
}

/// The code of `rel` that `rt_compare_text` and `rt_compare_value` take: its index in
/// `typed_rt::RELS`.
fn rel_code(rel: Rel) -> u64 {
    let code = typed_rt::RELS.iter().position(|&r| r == rel);
    code.expect("every relation has a code") as u64
}

/// The word at a `Value`'s tag word that the case `tag` without values has: the tag
/// byte of `Variant` and the case tag. The other bytes of the word are padding.
fn variant_word(tag: u16) -> u64 {
    layout::TAG_VARIANT as u64 | (tag as u64) << VARIANT_SHIFT
}

/// The condition that holds after `cmp a, b` when `a rel b` holds.
fn int_cond(rel: Rel) -> Cond {
    match rel {
        Rel::Lt => Cond::Lt,
        Rel::Le => Cond::Le,
        Rel::Gt => Cond::Gt,
        Rel::Ge => Cond::Ge,
        Rel::Eq => Cond::Eq,
        Rel::Ne => Cond::Ne,
    }
}

/// The condition that holds after `cmp a, b` when `a rel b` holds on unsigned integers.
fn uint_cond(rel: Rel) -> Cond {
    match rel {
        Rel::Lt => Cond::Lo,
        Rel::Le => Cond::Ls,
        Rel::Gt => Cond::Hi,
        Rel::Ge => Cond::Hs,
        Rel::Eq => Cond::Eq,
        Rel::Ne => Cond::Ne,
    }
}

/// The condition that holds after `fcmp a, b` when `a rel b` holds. Each is false when
/// the operands are unordered, except `Ne`, so a comparison with NaN is false except
/// `Ne`. `fcmp` of unordered operands sets the carry and the overflow flag and clears
/// the other two, so `Mi` (negative) is false, `Ls` (no carry, or zero) is false, `Gt`
/// and `Ge` (negative equals overflow) are false, `Eq` (zero) is false, and `Ne` is
/// true. A branch to the other side takes `Cond::inverse`, which is true exactly when
/// the condition is false, also for unordered operands: `!(a < b)` goes on with NaN.
fn f64_cond(rel: Rel) -> Cond {
    match rel {
        Rel::Lt => Cond::Mi,
        Rel::Le => Cond::Ls,
        Rel::Gt => Cond::Gt,
        Rel::Ge => Cond::Ge,
        Rel::Eq => Cond::Eq,
        Rel::Ne => Cond::Ne,
    }
}

impl<'g> FnGen<'g> {
    fn new(
        a: &'g mut Asm,
        f: &'g Func,
        link: &'g mut Linker,
        numbers: &'g HashSet<SymbolId>,
        tables: &'g mut CodeTables,
        asg: &'g Assignment,
        frame: &'g Frame,
    ) -> Option<FnGen<'g>> {
        let blocks = f.blocks.iter().map(|_| a.label()).collect();
        let epilogue = a.label();
        // Every function a call or a `FuncRef` names has code in the batch or before it.
        let calls_known = (f.callees.iter()).all(|c| link.knows(c.symbol));
        let mut views = vec![None; f.kinds.len()];
        for i in f.blocks.iter().flat_map(|b| &b.insts) {
            if let (Op::Borrow { holder, part }, Some(d)) = (&i.op, i.dst) {
                views[d.0 as usize] = Some((*holder, *part));
            }
        }
        let Uses {
            ints,
            count,
            needed,
        } = Uses::of(f);
        let (rotations, rotated, skipped) = rotations(f, &count, &ints);
        let (bit_clears, skipped_not) = bit_clears(f, &count);
        let mut written: Vec<bool> = (0..f.kinds.len())
            .map(|v| ints[v].is_none() || needed[v])
            .collect();
        for v in skipped.into_iter().chain(skipped_not) {
            written[v.0 as usize] = false;
        }
        // A constant kept across a loop is written before the loop, not where it is.
        for (v, &kept) in asg.kept.iter().enumerate() {
            if kept {
                written[v] = false;
            }
        }
        let mut fused = vec![false; f.kinds.len()];
        for b in &f.blocks {
            let (End::Branch { cond, .. }, Some(last)) = (&b.end, b.insts.last()) else {
                continue;
            };
            let folds = match last.op {
                Op::Compare { kind, .. } => kind != Kind::Unit,
                Op::Not { .. } | Op::TagIs { .. } => true,
                Op::CompareText { rel, .. } => regs::equality(rel),
                _ => false,
            };
            if folds && last.dst == Some(*cond) && count[cond.0 as usize] == 1 {
                fused[cond.0 as usize] = true;
                written[cond.0 as usize] = false;
            }
        }
        let mut builds = Vec::with_capacity(asg.builds.len());
        for i in f.blocks.iter().flat_map(|b| &b.insts) {
            if let (Op::Const(c), Some(d)) = (&i.op, i.dst)
                && let Some(&(block, _)) = asg.builds.iter().find(|(_, v)| *v == d)
            {
                builds.push((block, d, *c));
            }
        }
        calls_known.then_some(FnGen {
            a,
            f,
            link,
            numbers,
            own_numbers: numbers.contains(&f.symbol),
            tables,
            asg,
            frame,
            blocks,
            epilogue,
            at_entry: None,
            stopped: None,
            overflow: None,
            cold: Vec::new(),
            value_base: 0,
            frames: Frames::of(f, 0),
            views,
            ints,
            written,
            builds,
            fused,
            rotations,
            rotated,
            bit_clears,
            audit: false,
            facts: &asg.facts,
            uncounted: uncounted(f),
            taken_fields: (f.blocks.iter().flat_map(|b| &b.insts))
                .filter_map(|i| match i.op {
                    Op::TakeField { index, .. } => Some(index),
                    _ => None,
                })
                .collect(),
            with_facts: false,
            at: (0, 0),
            writing: (0, 0),
            next: 0,
            resume: HashMap::new(),
            second: false,
            first: Vec::new(),
            second_starts: HashMap::new(),
            #[cfg(rift_stage2)]
            current: crate::span::Span::default(),
        })
    }

    /// Whether a call of `func` enters a graph of number functions from a function whose
    /// graph holds owned values.
    fn counts_entry(&self, func: SymbolId) -> bool {
        !self.own_numbers && self.numbers.contains(&func)
    }

    /// The offset from `sp` of owned value `v`'s slot, or of borrowed value `v`'s slot,
    /// which an instruction that reads its operands reads as it reads an owned slot.
    fn owned(&self, v: Val) -> u32 {
        match self.loc(v) {
            Some(Loc::Owned(k)) => self.frame.owned_slot(k),
            Some(Loc::Borrowed(k)) => self.frame.borrowed_slot(k),
            other => unreachable!("{v} is not an owned value: {other:?}"),
        }
    }

    /// The registers of borrowed value `v` when the code keeps it in registers
    /// (`regs::Held`).
    fn held(&self, v: Val) -> Option<Held> {
        self.asg.held[v.0 as usize]
    }

    /// The register that holds the address of borrowed value `v` when the code keeps only
    /// that (`regs::Assignment::placed`).
    fn address_of(&self, v: Val) -> Option<X> {
        self.asg.placed[v.0 as usize].map(X)
    }

    /// The register that holds the payload word of owned or borrowed value `v`, the
    /// address of its list, record, or case: a borrowed value kept in registers has its
    /// own, and any other is loaded from its slot into `scratch`.
    fn payload(&mut self, v: Val, scratch: X) -> X {
        if let Some(h) = self.held(v) {
            return X(h.payload);
        }
        let at = self.owned(v);
        self.load_payload(scratch, at);
        scratch
    }

    /// Loads the payload word of the 16-byte slot at `sp + at` into `r`, unless `r`
    /// holds it already: a load of that word into `r` earlier in the block, with nothing
    /// written since that can have changed the register or the word (plan 102,
    /// `Asm::holds`). A record read field by field has its address loaded once.
    fn load_payload(&mut self, r: X, at: u32) {
        let index = at / 8 + PAYLOAD_WORD;
        if !self.a.holds(r, index) {
            self.a.ldr_x(r, SP, index);
        }
    }

    /// Defines borrowed value `v` as the 16 bytes at `base + offset`, a field, a case
    /// value, or a list's element: in its registers when the code keeps it there, as its
    /// address when the code keeps that, and in its slot when neither, or in a debug
    /// build, where the checks read the slot. Uses `T1` and `T2`.
    fn define_borrowed(&mut self, v: Val, base: X, offset: u32) {
        let (held, placed) = (self.held(v), self.address_of(v));
        if (held.is_none() && placed.is_none()) || cfg!(debug_assertions) {
            let to = self.owned(v);
            self.a.ldr_x(T1, base, offset / 8 + TAG_WORD);
            self.a.ldr_x(T2, base, offset / 8 + PAYLOAD_WORD);
            self.a.str_x(T1, SP, to / 8 + TAG_WORD);
            self.a.str_x(T2, SP, to / 8 + PAYLOAD_WORD);
            if let Some(h) = held {
                self.a.mov(X(h.payload), T2);
                if let Some(t) = h.tag {
                    self.a.lsr(T1, T1, VARIANT_SHIFT);
                    self.a.and_low(X(t), T1, 16);
                }
            }
        }
        if let Some(r) = placed {
            return self.address_from(r, base, offset);
        }
        // A debug build loaded the registers with the slot.
        let Some(h) = held.filter(|_| !cfg!(debug_assertions)) else {
            return;
        };
        // The register that is `base`, when one is, is written last.
        let payload_last = h.payload == base.0;
        if !payload_last {
            self.a.ldr_x(X(h.payload), base, offset / 8 + PAYLOAD_WORD);
        }
        if let Some(t) = h.tag {
            self.a.ldrh(X(t), base, offset + layout::VARIANT_TAG as u32);
        }
        if payload_last {
            self.a.ldr_x(X(h.payload), base, offset / 8 + PAYLOAD_WORD);
        }
    }

    /// Whether `v` is in a borrowed slot, or in registers with one: a value of the frame
    /// that has no reference of its own.
    fn in_borrowed_slot(&self, v: Val) -> bool {
        matches!(self.loc(v), Some(Loc::Borrowed(_)))
    }

    /// Defines `v`, which is read in place (`Func::constants_in_place`), as the 16 bytes of
    /// constant `i`, with no reference added. The code holds the address of the
    /// constant's allocation: `Batch::values` keeps the constant while the code is mapped,
    /// and nothing writes it, since the code never takes it. Uses `T1` and `T2`.
    fn constant_in_place(&mut self, v: Val, i: u32) {
        let (tag, payload) = (self.f.values[i as usize].constant_words())
            .expect("a constant read in place is a text or a `Bytes`");
        let held = self.held(v);
        if held.is_none() || cfg!(debug_assertions) {
            let to = self.owned(v);
            self.a.mov_imm(T1, tag);
            self.a.mov_address(T2, payload);
            self.a.str_x(T1, SP, to / 8 + TAG_WORD);
            self.a.str_x(T2, SP, to / 8 + PAYLOAD_WORD);
        }
        if let Some(h) = held {
            debug_assert!(h.tag.is_none(), "a text or a `Bytes` has no case");
            self.a.mov_address(X(h.payload), payload);
        }
    }

    /// Where the tables of a run hold constant `i` of the function, for `rt_const`.
    fn constant_index(&self, i: u32) -> u64 {
        let index = self.value_base + i as usize;
        table_index(self.tables.batch, self.tables.part, index)
    }

    /// Defines `v` as constant `i`, a text, with a reference of its own. The code holds the
    /// address of the constant's allocation, as in `constant_in_place`, and adds one to its
    /// count, as `count_up` does. Uses the scratch registers alone: a constant that a
    /// thread has a loan of goes to `rt_const` through `kept_call`.
    fn text_constant(&mut self, v: Val, i: u32) {
        let to = self.owned(v);
        let (tag, payload) = (self.f.values[i as usize].constant_words())
            .expect("a text constant has an allocation");
        let done = self.a.label();
        self.a.mov_address(T2, payload);
        if self.link.calls.lends {
            let (slow, add) = (self.a.label(), self.a.label());
            lent(self.a, slow);
            self.a.b(add);
            self.a.bind(slow);
            self.a.mov_imm(X(12), self.constant_index(i));
            self.address(X(13), to);
            self.kept_status(typed_rt::const_address());
            self.a.b(done);
            self.a.bind(add);
        }
        self.a.movz(T0, 1, 0);
        self.a.ldadd(T0, T3, T2);
        self.a.cmp_imm(T3, 0);
        let overflow = self.overflow();
        self.a.b_cond(Cond::Lt, overflow);
        self.a.mov_imm(T1, tag);
        self.a.str_x(T1, SP, to / 8 + TAG_WORD);
        self.a.str_x(T2, SP, to / 8 + PAYLOAD_WORD);
        self.a.bind(done);
    }

    /// Loads the registers of borrowed value `v`, which the code keeps in registers, from
    /// its slot, which a runtime function wrote, or puts the address of the slot in the
    /// register of a value whose address the code keeps.
    fn held_from_slot(&mut self, v: Val) {
        if let Some(r) = self.address_of(v) {
            let at = self.owned(v);
            return self.address(r, at);
        }
        let Some(h) = self.held(v) else {
            return;
        };
        let at = self.owned(v);
        self.a.ldr_x(X(h.payload), SP, at / 8 + PAYLOAD_WORD);
        if let Some(t) = h.tag {
            self.load_half(X(t), at + layout::VARIANT_TAG as u32);
        }
    }

    /// Writes the slot of list `v`, a borrowed value the code keeps in registers, from
    /// them, for a runtime function that reads the slot: the tag word of a `List` and the
    /// payload word. Uses `T1`.
    fn held_to_slot(&mut self, v: Val) {
        let Some(h) = self.held(v) else {
            return;
        };
        let at = self.owned(v);
        debug_assert!(h.tag.is_none(), "a list has no case");
        self.a.movz(T1, layout::TAG_LIST as u16, 0);
        self.a.str_x(T1, SP, at / 8 + TAG_WORD);
        self.a.str_x(X(h.payload), SP, at / 8 + PAYLOAD_WORD);
    }

    /// Puts `sp + offset` in `rd`.
    fn address(&mut self, rd: X, offset: u32) {
        self.address_from(rd, SP, offset);
    }

    /// Puts `base + offset` in `rd`.
    fn address_from(&mut self, rd: X, base: X, offset: u32) {
        if offset >= INDEX_LIMIT {
            self.a.add_imm_lsl12(rd, base, offset >> 12);
            if offset & 0xfff != 0 {
                self.a.add_imm(rd, rd, offset & 0xfff);
            }
        } else {
            self.a.add_imm(rd, base, offset);
        }
    }

    /// Loads the byte at `sp + offset` into `rd`.
    fn load_byte(&mut self, rd: X, offset: u32) {
        if offset < INDEX_LIMIT {
            self.a.ldrb(rd, SP, offset);
        } else {
            self.address(rd, offset);
            self.a.ldrb(rd, rd, 0);
        }
    }

    /// Loads the 16 bits at `sp + offset`, which is even, into `rd`.
    fn load_half(&mut self, rd: X, offset: u32) {
        if offset / 2 < INDEX_LIMIT {
            self.a.ldrh(rd, SP, offset);
        } else {
            self.address(rd, offset);
            self.a.ldrh(rd, rd, 0);
        }
    }

    /// Writes `Unit` to the 16-byte slot at `base + offset`. Only the tag's word is
    /// written; the rest of a `Unit` is padding.
    fn unit(&mut self, base: X, offset: u32) {
        self.a.str_x(XZR, base, offset / 8 + TAG_WORD);
    }

    /// Copies the `Value` at `from` to `to`, each a base register and an offset.
    fn copy_value(&mut self, from: (X, u32), to: (X, u32)) {
        for w in 0..VALUE_WORDS {
            self.a.ldr_x(T0, from.0, from.1 / 8 + w);
            self.a.str_x(T0, to.0, to.1 / 8 + w);
        }
    }

    /// Moves the `Value` at `from` to `to` and leaves `Unit` at `from`.
    fn take_value(&mut self, from: (X, u32), to: (X, u32)) {
        self.copy_value(from, to);
        self.unit(from.0, from.1);
    }

    /// The code that drops the frame's owned slots and returns with the stop flag set.
    fn stopped(&mut self) -> Label {
        if let Some(l) = self.stopped {
            return l;
        }
        let l = self.a.label();
        self.cold.push((l, Cold::Stopped));
        self.stopped = Some(l);
        l
    }

    /// The code that stops the process when a reference count would go above
    /// `isize::MAX`.
    fn overflow(&mut self) -> Label {
        if let Some(l) = self.overflow {
            return l;
        }
        let l = self.a.label();
        self.cold.push((l, Cold::Overflow));
        self.overflow = Some(l);
        l
    }

    /// A call of the runtime function at `address` with the context and `args`, out of
    /// line, that comes back to the next instruction.
    fn slow_call(&mut self, slow: Label, address: u64, args: Vec<Arg>) {
        let back = self.a.label();
        self.cold.push((
            slow,
            Cold::Slow {
                address,
                args,
                back,
            },
        ));
        self.a.bind(back);
    }

    /// Puts `args` in `x1` up, the addresses of slots `shift` bytes further from `sp` than
    /// their offsets say.
    fn put_args(&mut self, args: &[Arg], shift: u32) {
        for (i, &arg) in args.iter().enumerate() {
            match arg {
                Arg::Slot(at) => self.address(X(1 + i as u8), at + shift),
                Arg::Imm(v) => self.a.mov_imm(X(1 + i as u8), v),
                Arg::Operand => self.a.ldr_x(X(1 + i as u8), CONTEXT, OPERANDS),
                Arg::Operand1 => self.a.ldr_x(X(1 + i as u8), CONTEXT, OPERANDS + 1),
            }
        }
    }

    /// In a debug build, calls the check at `address` with the context and `args`, and
    /// stops the run when it returns a status other than 0: a failed check panics in the
    /// runtime. Every register the code can hold a value or an inline instruction's state
    /// in (`x0` to `x15`, `d0` to `d7`, and `d16` to `d31`) is saved below the frame and
    /// restored, so the check changes nothing the code sees: an inline instruction calls
    /// it wherever it needs to, and it does not count as a call (`regs::calls`).
    fn debug_check(&mut self, address: u64, args: &[Arg]) {
        if !cfg!(debug_assertions) {
            return;
        }
        let status = self.keeping_registers(|g| {
            g.put_args(args, KEPT_BYTES);
            g.a.mov(X(0), CONTEXT);
            g.a.mov_imm(TARGET, address);
            g.a.blr(TARGET);
        });
        let stopped = self.stopped();
        self.a.cbnz(status, stopped);
    }

    /// Emits `call`, a call of a runtime function, with every register that can hold a
    /// value kept on the stack around it: `x0` to `x15`, and `d0` to `d7` and `d16` to
    /// `d31`, whose low halves are the only part of `d8` to `d15` the callee keeps. The
    /// stack is `KEPT_BYTES` lower while `call` runs. Returns `x16`, which holds no value
    /// and in which the status in `x0` waits while the registers come back.
    fn keeping_registers(&mut self, call: impl FnOnce(&mut Self)) -> X {
        push_kept(self.a);
        call(self);
        self.a.mov(TARGET, X(0));
        pop_kept(self.a);
        TARGET
    }

    /// In a debug build, checks that the owned slot at `sp + at` holds `Unit`, before the
    /// code writes a value there (`rt_check_empty`). The call keeps every register
    /// (`debug_check`).
    fn check_empty(&mut self, at: u32) {
        self.debug_check(typed_rt::check_empty_address(), &[Arg::Slot(at)]);
    }

    /// In a debug build, checks before instruction `op` that the owned slot of its
    /// result `v` holds `Unit` (`check_empty`). The slot is free there: no value of its
    /// group is live (`regs::owned_slots`), and no operand of the instruction has it
    /// (rule 3 of `regs::apart`), but for the operand the instruction changes in place
    /// (`regs::in_place`), whose slot the result may have; nothing is checked then.
    fn check_result_empty(&mut self, v: Val, op: &Op) {
        if !cfg!(debug_assertions) {
            return;
        }
        let Some(Loc::Owned(k)) = self.loc(v) else {
            return;
        };
        let same = regs::in_place(op).is_some_and(|o| self.loc(o) == Some(Loc::Owned(k)));
        if !same {
            self.check_empty(self.frame.owned_slot(k));
        }
    }

    /// Drops every owned slot of the frame, as a stop leaves it.
    fn drop_frame(&mut self) {
        if self.frame.slots == 0 {
            return;
        }
        self.address(X(1), self.frame.region);
        self.a.mov_imm(X(2), self.frame.slots as u64);
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(TARGET, typed_rt::drop_slots_address());
        self.a.blr(TARGET);
    }

    /// Where value `v` lives, or before the prologue where the caller put it.
    fn loc(&self, v: Val) -> Option<Loc> {
        match &self.at_entry {
            Some(places) => places[v.0 as usize],
            None => self.asg.locs[v.0 as usize],
        }
    }

    /// The register that holds integer or `Bool` value `v`: its own register, or
    /// `scratch` after loading it. `Unit` is 0.
    fn read_x(&mut self, v: Val, scratch: X) -> X {
        match self.loc(v) {
            Some(Loc::X(r)) => X(r),
            Some(Loc::Slot(s)) => {
                self.a.ldr_x(scratch, SP, s);
                scratch
            }
            None => {
                self.a.movz(scratch, 0, 0);
                scratch
            }
            Some(Loc::D(_) | Loc::Owned(_) | Loc::Borrowed(_)) => {
                unreachable!("{v} is not an integer")
            }
        }
    }

    /// The register that holds `F64` value `v`, as `read_x` does for integers.
    fn read_d(&mut self, v: Val, scratch: D) -> D {
        match self.loc(v) {
            Some(Loc::D(r)) => D(r),
            Some(Loc::Slot(s)) => {
                self.a.ldr_d(scratch, SP, s);
                scratch
            }
            _ => unreachable!("{v} is not an F64"),
        }
    }

    /// Where to compute integer value `v`: its own register, or `scratch`.
    fn dst_x(&self, v: Val, scratch: X) -> X {
        match self.loc(v) {
            Some(Loc::X(r)) => X(r),
            _ => scratch,
        }
    }

    fn dst_d(&self, v: Val, scratch: D) -> D {
        match self.loc(v) {
            Some(Loc::D(r)) => D(r),
            _ => scratch,
        }
    }

    /// Puts the integer in `r` where value `v` lives.
    fn write_x(&mut self, v: Val, r: X) {
        match self.loc(v) {
            Some(Loc::X(t)) if t != r.0 => self.a.mov(X(t), r),
            Some(Loc::Slot(s)) => self.a.str_x(r, SP, s),
            Some(Loc::X(_)) | None => {}
            Some(Loc::D(_) | Loc::Owned(_) | Loc::Borrowed(_)) => {
                unreachable!("{v} is not an integer")
            }
        }
    }

    fn write_d(&mut self, v: Val, r: D) {
        match self.loc(v) {
            Some(Loc::D(t)) if t != r.0 => self.a.fmov(D(t), r),
            Some(Loc::Slot(s)) => self.a.str_d(r, SP, s),
            Some(Loc::D(_)) | None => {}
            Some(Loc::X(_) | Loc::Owned(_) | Loc::Borrowed(_)) => {
                unreachable!("{v} is not an F64")
            }
        }
    }

    /// A new site of this function, and its index.
    fn site(&mut self, span: crate::span::Span, kind: SiteKind) -> u64 {
        self.site_flagged(span, kind, 0)
    }

    /// A site whose instruction is flagged for the kinds of `flagged`
    /// (`Site::flagged`). Code that does not audit proofs flags none.
    fn site_flagged(&mut self, span: crate::span::Span, kind: SiteKind, flagged: u16) -> u64 {
        let sites = &mut self.tables.sites;
        sites.push(Site {
            func: self.frames.func,
            span,
            kind,
            around: self.frames.around.clone(),
            flagged: if self.audit { flagged } else { 0 },
        });
        table_index(self.tables.batch, self.tables.part, sites.len() - 1)
    }

    /// The checks of an instruction that the code leaves out: the ones its site
    /// proved, or none in code that audits proofs.
    fn left_out(&self, proved: Proved) -> Proved {
        if self.audit { Proved::NONE } else { proved }
    }

    /// A label for a block after the function's blocks that stops the program at
    /// `span` with `kind`, after storing `operands` in the context.
    fn stop_at(&mut self, span: crate::span::Span, kind: SiteKind, operands: Vec<Val>) -> Label {
        self.stop_flagged(span, kind, operands, 0)
    }

    /// `stop_at` for an instruction flagged for the kinds of `flagged`.
    fn stop_flagged(
        &mut self,
        span: crate::span::Span,
        kind: SiteKind,
        operands: Vec<Val>,
        flagged: u16,
    ) -> Label {
        self.stop_undoing(span, kind, operands, flagged, None)
    }

    /// `stop_flagged` for a check that fails after its instruction wrote its result over
    /// an operand: the stop computes the operand back first (`Undo`).
    fn stop_undoing(
        &mut self,
        span: crate::span::Span,
        kind: SiteKind,
        operands: Vec<Val>,
        flagged: u16,
        undo: Option<Undo>,
    ) -> Label {
        let site = self.site_flagged(span, kind, flagged);
        let l = self.a.label();
        let stop = Cold::Stop {
            site,
            operands,
            undo,
            early: 0,
        };
        self.cold.push((l, stop));
        l
    }

    /// Writes the return of a call that ends at the function's first test, before the
    /// frame is made: block 0 holds only a comparison of the parameters, and one side of
    /// its branch only returns a parameter, a constant, or a case without values. Such
    /// code has no step, no check, and no owned value to drop, so nothing in it can stop,
    /// and it changes only the registers of a call's result. No jump goes to block 0. The
    /// caller counts the call as any other. Returns the block where the code goes on after
    /// the prologue, or writes nothing when the function has no such side.
    fn early_return(&mut self) -> Option<usize> {
        let End::Branch { cond, then, els } = &self.f.blocks[0].end else {
            return None;
        };
        if !then.args.is_empty() || !els.args.is_empty() {
            return None;
        }
        self.at_entry = Some(self.entry_places());
        // What is returned, the other side, and whether the test holds there.
        let found = if self.tests_parameters(*cond) {
            (self.leaf(then).map(|leaf| (leaf, els, false)))
                .or_else(|| self.leaf(els).map(|leaf| (leaf, then, true)))
        } else {
            None
        };
        let next = found.map(|(leaf, other, when)| {
            let body = self.a.label();
            let test = self.entry_test(*cond);
            self.jump_if(test, when, body);
            self.write_leaf(leaf);
            self.a.ret();
            self.a.bind(body);
            other.block.0 as usize
        });
        self.at_entry = None;
        next
    }

    /// By `Val`, where the caller put each parameter: its register, or its word at `sp`,
    /// which is the caller's until the prologue runs.
    fn entry_places(&self) -> Vec<Option<Loc>> {
        let kinds: Vec<Kind> = self.f.params.iter().map(|&p| self.f.kind(p)).collect();
        let mut at = vec![None; self.f.kinds.len()];
        for (&p, place) in self.f.params.iter().zip(args::places(&kinds)) {
            at[p.0 as usize] = arg_loc(place);
        }
        at
    }

    /// Whether block 0 computes only its condition `cond`, from parameters and from
    /// constants that the comparison takes as an immediate.
    fn tests_parameters(&self, cond: Val) -> bool {
        let passed = |v: Val| self.loc(v).is_some();
        let Some((last, before)) = self.f.blocks[0].insts.split_last() else {
            return passed(cond);
        };
        let unwritten = |i: &Inst| {
            matches!(i.op, Op::Const(_)) && i.dst.is_some_and(|d| !self.written[d.0 as usize])
        };
        self.fused[cond.0 as usize]
            && before.iter().all(unwritten)
            && match &last.op {
                Op::Compare { a, b, .. } => {
                    passed(*a) && passed(*b)
                        || matches!(
                            immediate(&self.ints, &last.op),
                            Some(Immediate::Compare { reg, .. }) if passed(reg)
                        )
                }
                Op::Not { a } => passed(*a),
                Op::TagIs { a, .. } => {
                    self.f.borrowed_params().any(|p| p == *a)
                        && matches!(self.loc(*a), Some(Loc::X(_)))
                }
                _ => false,
            }
    }

    /// What the branch of block 0 tests, read where the caller put the parameters.
    fn entry_test(&mut self, cond: Val) -> Test {
        if let Some(Inst {
            op: Op::TagIs { a, tag },
            ..
        }) = self.f.blocks[0].insts.last()
            && let Some(Loc::X(address)) = self.loc(*a)
        {
            self.a.ldrh(T0, X(address), layout::VARIANT_TAG as u32);
            return self.compare_tag(T0, *tag);
        }
        self.test(0, cond)
    }

    /// What the block that `side` goes to returns, when it does nothing else.
    fn leaf(&self, side: &Target) -> Option<Leaf> {
        let block = &self.f.blocks[side.block.0 as usize];
        let End::Return(v) = block.end else {
            return None;
        };
        match block.insts.as_slice() {
            [] => {
                let readable = match self.f.kind(v) {
                    Kind::Unit => true,
                    // An owned parameter is taken from the caller's slot, whose address
                    // must be in a register.
                    Kind::Value => matches!(self.loc(v), Some(Loc::X(_))),
                    _ => self.loc(v).is_some(),
                };
                readable.then_some(Leaf::Parameter(v))
            }
            [Inst { dst, op, .. }] if *dst == Some(v) => match op {
                Op::Const(c) => Some(Leaf::Constant(*c)),
                Op::MakeVariant { tag, values } if values.is_empty() => Some(Leaf::EmptyCase(*tag)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Puts what `leaf` returns where a call returns it.
    fn write_leaf(&mut self, leaf: Leaf) {
        match leaf {
            Leaf::Parameter(v) => match self.f.kind(v) {
                Kind::Value => {
                    let Some(Loc::X(from)) = self.loc(v) else {
                        unreachable!("tested in `leaf`");
                    };
                    self.take_value((X(from), 0), (RESULT, 0));
                }
                _ => self.return_number(v),
            },
            Leaf::Constant(Const::Int(n)) => self.a.mov_imm(X(0), n as u64),
            Leaf::Constant(Const::Bool(b)) => self.a.mov_imm(X(0), u64::from(b)),
            Leaf::Constant(Const::F64(x)) => {
                self.a.mov_imm(T0, x.to_bits());
                self.a.fmov_from_x(D(0), T0);
            }
            Leaf::Constant(Const::Unit) => {}
            Leaf::EmptyCase(tag) => {
                self.a.mov_imm(T0, variant_word(tag));
                self.a.str_x(T0, RESULT, TAG_WORD);
                self.a.str_x(XZR, RESULT, PAYLOAD_WORD);
            }
        }
    }

    /// Puts `v`, which is no owned value, in the register that returns it.
    fn return_number(&mut self, v: Val) {
        match self.f.kind(v) {
            Kind::Unit => {}
            Kind::F64 => {
                let r = self.read_d(v, D(0));
                if r != D(0) {
                    self.a.fmov(D(0), r);
                }
            }
            _ => {
                let r = self.read_x(v, X(0));
                if r != X(0) {
                    self.a.mov(X(0), r);
                }
            }
        }
    }

    /// Writes the function's code: the prologue, the blocks, the start for proved calls,
    /// the cold code, the second copy of the blocks with its cold code when the function
    /// has one, and the epilogue. Returns where the cold code of the first copy starts
    /// and ends, and where the second copy does.
    fn emit(mut self) -> ((usize, usize), Option<(usize, usize)>) {
        let start = self.early_return();
        self.prologue();
        self.with_facts = true;
        self.emit_blocks(None, start);
        self.with_facts = false;
        // Where a proved call enters (plan 097): the prologue again, the first block's
        // instructions again, which are drops of parameters no side reads (`verify`),
        // and then the side without `requires` checks. Every value has one place in
        // the whole function, so both prologues leave the parameters where each side
        // reads them.
        if let Some(End::Entry { proved, .. }) = self.f.blocks.first().map(|b| &b.end)
            && let Some(&entry) = self.link.calls.proved.get(&self.f.symbol)
        {
            self.a.bind(entry);
            self.prologue();
            self.frames = Frames::of(self.f, 0);
            for (k, inst) in self.f.blocks[0].insts.iter().enumerate() {
                self.inst((0, k), inst, 0);
            }
            self.pass(proved);
            self.a.b(self.blocks[proved.block.0 as usize]);
        }
        let cold = self.a.position();
        self.emit_cold();
        let cold = (cold, self.a.position());
        // The second copy of the blocks (plan 102, `facts.rs`), made with no facts: where
        // a slow path of the first copy goes when a fact that the code after it relies
        // on does not hold. A function whose first copy relies on no fact asked for no
        // place in it, and has none. It comes after the cold code of the first copy,
        // and its own cold code after it.
        //
        // It holds the blocks that hold a place asked for, and every block they reach,
        // up to the blocks at whose start the first copy relies on no fact
        // (`Facts::free`): a jump to such a block goes to the first copy. Both copies
        // keep every value in the same place, so at the start of a block they differ
        // only in what the code after it relies on, and there that is nothing. So a run
        // leaves the first copy for the rest of one pass of a loop, where the loop is
        // entered with no fact, and not for the rest of the function.
        //
        // The body of a loop that makes facts on the way in (plan 103, `enter`) is in the
        // second copy too: the way in goes there when it cannot make the facts. A jump
        // of the second copy to such a body, which ends a pass, goes to code that tests
        // what the first copy relies on at the start of the body (`Cold::Reenter`), so
        // a list that a pass through the runtime calls made usable is used inline again
        // from the next pass on.
        let mut copied = vec![false; self.f.blocks.len()];
        let mut reached: Vec<usize> = self.resume.keys().map(|&(bi, _)| bi).collect();
        reached.extend(self.second_starts.keys());
        while let Some(bi) = reached.pop() {
            if std::mem::replace(&mut copied[bi], true) {
                continue;
            }
            let after = self.written_after(bi);
            reached.extend(after.into_iter().filter(|&to| !self.facts.free(to)));
        }
        let second = copied.contains(&true).then(|| {
            let start = self.a.position();
            self.second = true;
            // The second copy gets its own code for a stop and for a count that would
            // overflow, in its own cold code, so that each conditional branch of a copy
            // stays within that copy and its cold code, as in a function with one copy.
            (self.stopped, self.overflow) = (None, None);
            self.first = self.blocks.clone();
            for (bi, _) in copied.iter().enumerate().filter(|c| *c.1) {
                self.blocks[bi] = self.a.label();
            }
            let facts = self.facts;
            for e in facts.entries().filter(|e| copied[e.at.body]) {
                let body = e.at.body;
                self.second_starts.entry(body).or_insert(self.blocks[body]);
                self.blocks[body] = self.a.label();
                let reenter = Cold::Reenter {
                    header: e.at.header,
                };
                self.cold.push((self.blocks[body], reenter));
            }
            self.emit_blocks(Some(&copied), None);
            self.emit_cold();
            (start, self.a.position())
        });
        self.epilogue();
        (cold, second)
    }

    /// The blocks that the code written for block `bi` goes to: the targets of its end,
    /// or, for a jump back that is written as the test of its loop again
    /// (`tests_again`), the two sides of that test.
    fn written_after(&self, bi: usize) -> Vec<usize> {
        let block = |t: &Target| t.block.0 as usize;
        let end = &self.f.blocks[bi].end;
        if let End::Jump(t) = end
            && self.tests_again(bi, block(t))
        {
            return self.f.blocks[block(t)]
                .end
                .each_target()
                .map(block)
                .collect();
        }
        end.each_target().map(block).collect()
    }

    /// Writes the cold code asked for so far. Cold code can add more of it: a slow
    /// path's stop.
    fn emit_cold(&mut self) {
        while !self.cold.is_empty() {
            for (l, cold) in std::mem::take(&mut self.cold) {
                self.a.bind(l);
                self.cold(cold);
            }
        }
    }

    /// Writes the blocks of the function in order, each at its label: all of them, or
    /// those of `only`. With `start`, the code before the frame wrote block 0
    /// (`early_return`), and block 0 only goes on to block `start`: the block that
    /// returned there is left out when nothing else goes to it.
    fn emit_blocks(&mut self, only: Option<&[bool]>, start: Option<usize>) {
        let returned = start.and_then(|start| {
            let sides = self.f.blocks[0]
                .end
                .each_target()
                .map(|t| t.block.0 as usize);
            let side = sides.into_iter().find(|&b| b != start)?;
            let edges = (self.f.blocks.iter()).flat_map(|b| b.end.each_target());
            (edges.filter(|t| t.block.0 as usize == side).count() == 1).then_some(side)
        });
        let written = |bi: usize| only.is_none_or(|o| o[bi]) && returned != Some(bi);
        let count = self.f.blocks.len();
        for bi in (0..count).filter(|&bi| written(bi)) {
            let at = match self.second_starts.get(&bi) {
                Some(&l) if self.second => l,
                _ => self.blocks[bi],
            };
            self.a.bind(at);
            if bi == 0
                && let Some(start) = start
            {
                if (1..start).any(written) {
                    self.a.b(self.blocks[start]);
                }
                continue;
            }
            let block = &self.f.blocks[bi];
            // Every site is made while its block is emitted, cold code's too.
            self.frames = Frames::of(self.f, block.inlined);
            self.writing = (bi, 0);
            self.next = if bi + 1 < count && written(bi + 1) {
                bi + 1
            } else {
                usize::MAX
            };
            let ahead = self.insts(bi, &block.insts, 0);
            self.end(bi, &block.end, ahead);
        }
    }

    /// Saves `x29`, `x30`, and the callee-saved registers the function uses, makes room
    /// for the slots, keeps the address for an owned result, writes `Unit` to every
    /// 16-byte slot, takes each owned argument into its slot, and moves the other
    /// arguments to where the parameters live: those in registers first, all at once,
    /// then those in memory.
    fn prologue(&mut self) {
        self.a.push_x(FP, LR);
        self.a.mov_from_sp(FP);
        for pair in self.asg.saved_x.chunks(2) {
            self.a.push_x(X(pair[0]), X(pair[1]));
        }
        for pair in self.asg.saved_d.chunks(2) {
            self.a.push_d(D(pair[0]), D(pair[1]));
        }
        let room = self.frame.room;
        if room >= 4096 {
            self.a.sub_imm_lsl12(SP, SP, room >> 12);
        }
        if room & 0xfff != 0 {
            self.a.sub_imm(SP, SP, room & 0xfff);
        }
        // `x8` can hold a parameter after the moves below.
        if let Some(at) = self.frame.result {
            self.a.str_x(RESULT, SP, at / 8);
        }
        // The stack holds old bytes, and a stop drops every slot.
        for i in 0..self.frame.slots {
            let at = self.frame.slot(i);
            self.unit(SP, at);
        }
        let kinds: Vec<Kind> = self.f.params.iter().map(|&p| self.f.kind(p)).collect();
        let mut moves = Vec::new();
        // The parameters the function borrows and keeps in registers, with the register
        // that holds the address of the caller's slot.
        let mut lent = Vec::new();
        // The parameters passed in memory, each with its word.
        let mut memory = Vec::new();
        let places = args::places(&kinds);
        for (&p, &place) in self.f.params.iter().zip(&places) {
            if let Place::Memory(k) = place {
                memory.push((p, k));
                continue;
            }
            match (arg_loc(place), self.loc(p)) {
                // The caller's slot gives up the value: ownership moves to this frame.
                (Some(Loc::X(r)), Some(Loc::Owned(_))) => {
                    let to = self.owned(p);
                    self.take_value((X(r), 0), (SP, to));
                }
                (Some(Loc::X(r)), Some(Loc::Borrowed(_)))
                    if self.held(p).is_some() && !cfg!(debug_assertions) =>
                {
                    lent.push((X(r), p));
                }
                // A parameter the function borrows and only passes on: the address.
                (Some(from), Some(Loc::Borrowed(_))) if let Some(X(to)) = self.address_of(p) => {
                    if cfg!(debug_assertions)
                        && let Loc::X(r) = from
                    {
                        let slot = self.owned(p);
                        self.copy_value((X(r), 0), (SP, slot));
                    }
                    moves.push((from, Loc::X(to)));
                }
                // A parameter the function borrows: its 16 bytes, which the caller's slot
                // keeps, with no reference added.
                (Some(Loc::X(r)), Some(Loc::Borrowed(_))) => {
                    let to = self.owned(p);
                    self.copy_value((X(r), 0), (SP, to));
                }
                (Some(reg), Some(place)) => moves.push((reg, place)),
                (None, _) => {}
                (Some(_), None) => unreachable!("a value that is not Unit has a place"),
            }
        }
        // A borrowed parameter kept in registers is loaded from the caller's slot before
        // the moves, while every argument register holds its argument, when none of its
        // registers is the register of another argument (`define_borrowed` writes the
        // register of its own address last); else it goes through its own slot.
        let arguments: Vec<Loc> = places.iter().filter_map(|&p| arg_loc(p)).collect();
        let direct = lent.iter().all(|&(address, p)| {
            let h = self.held(p).expect("a parameter kept in registers");
            let words = std::iter::once(h.payload).chain(h.tag);
            words
                .into_iter()
                .all(|r| r == address.0 || !arguments.contains(&Loc::X(r)))
        });
        for &(r, p) in &lent {
            if direct {
                self.define_borrowed(p, r, 0);
            } else {
                let to = self.owned(p);
                self.copy_value((r, 0), (SP, to));
            }
        }
        regs::emit_all(self.a, &moves);
        let from_slots: Vec<Val> = (self.f.borrowed_params())
            .filter(|&p| self.address_of(p).is_none())
            .filter(|&p| !direct || cfg!(debug_assertions) && self.held(p).is_some())
            .filter(|&p| memory.iter().all(|&(m, _)| m != p))
            .collect();
        for p in from_slots {
            self.held_from_slot(p);
        }
        for (p, k) in memory {
            self.take_from_memory(p, args::INCOMING / 8 + k);
        }
        if cfg!(debug_assertions) {
            let lent: Vec<Val> = self.f.borrowed_params().collect();
            for p in lent {
                self.check_borrowed(p);
            }
        }
    }

    /// Puts parameter `p`, passed in memory in the word `word` words above `x29`, where it
    /// lives. The prologue does it after every argument register is read, so `p` may live
    /// in one. Uses `T0` to `T3`.
    fn take_from_memory(&mut self, p: Val, word: u32) {
        match self.loc(p) {
            None => {}
            Some(Loc::X(r)) => self.a.ldr_x(X(r), FP, word),
            Some(Loc::D(r)) => self.a.ldr_d(D(r), FP, word),
            Some(Loc::Slot(s)) => {
                self.a.ldr_x(T0, FP, word);
                self.a.str_x(T0, SP, s);
            }
            // The word is the address of the caller's slot, as in a register.
            Some(Loc::Owned(_)) => {
                self.a.ldr_x(T3, FP, word);
                let to = self.owned(p);
                self.take_value((T3, 0), (SP, to));
            }
            Some(Loc::Borrowed(_)) => {
                self.a.ldr_x(T3, FP, word);
                self.define_borrowed(p, T3, 0);
            }
        }
    }

    /// Writes the epilogue that the function's stops jump to.
    fn epilogue(&mut self) {
        self.a.bind(self.epilogue);
        self.leave();
    }

    /// Restores what the prologue saved and returns. Each `End::Return` has its own, so a
    /// call that returns takes no jump to the end of the function.
    fn leave(&mut self) {
        if self.frame.room != 0 {
            self.a.sub_imm(SP, FP, self.frame.saved);
        }
        for pair in self.asg.saved_d.chunks(2).rev() {
            self.a.pop_d(D(pair[0]), D(pair[1]));
        }
        for pair in self.asg.saved_x.chunks(2).rev() {
            self.a.pop_x(X(pair[0]), X(pair[1]));
        }
        self.a.pop_x(FP, LR);
        self.a.ret();
    }

    fn cold(&mut self, cold: Cold) {
        match cold {
            Cold::Stop {
                site,
                operands,
                undo,
                early,
            } => {
                self.give_back(early);
                if let Some(Undo { reg, added, imm }) = undo {
                    if added {
                        self.a.subs_imm12(reg, reg, imm);
                    } else {
                        self.a.adds_imm12(reg, reg, imm);
                    }
                }
                for (i, v) in operands.into_iter().enumerate() {
                    let r = match self.ints[v.0 as usize] {
                        Some(n) => {
                            self.a.mov_imm(T0, n as u64);
                            T0
                        }
                        None => self.read_x(v, T0),
                    };
                    self.a.str_x(r, CONTEXT, OPERANDS + i as u32);
                }
                self.call_runtime(typed_rt::stop_address(), site);
                self.drop_frame();
                self.a.movz(STOP, 1, 0);
            }
            Cold::StopWords { site, words, early } => {
                self.give_back(early);
                for (i, r) in words.into_iter().enumerate() {
                    self.a.str_x(r, CONTEXT, OPERANDS + i as u32);
                }
                self.call_runtime(typed_rt::stop_address(), site);
                self.drop_frame();
                self.a.movz(STOP, 1, 0);
            }
            Cold::Frame { site } => {
                self.call_runtime(typed_rt::frame_address(), site);
                self.drop_frame();
            }
            Cold::Steps { site, back } => {
                self.a.mov_imm(X(17), site);
                self.a.bl(self.link.calls.steps);
                let stopped = self.stopped();
                self.a.cbnz(TARGET, stopped);
                self.a.b(back);
                return;
            }
            Cold::Stopped => {
                self.drop_frame();
                self.a.movz(STOP, 1, 0);
            }
            Cold::Overflow => {
                self.a.mov_imm(TARGET, typed_rt::count_overflow_address());
                self.a.blr(TARGET);
                return;
            }
            Cold::Slow {
                address,
                args,
                back,
            } => {
                self.put_args(&args, 0);
                self.a.mov(X(0), CONTEXT);
                self.a.mov_imm(TARGET, address);
                self.a.blr(TARGET);
                let stopped = self.stopped();
                self.a.cbnz(X(0), stopped);
                self.a.b(back);
                return;
            }
            Cold::ValueExtern {
                site,
                f,
                count,
                out,
                back,
            } => {
                // The target may be a slow effect, which gives back the steps left, as
                // in `call_extern`.
                self.a.str_x(STEPS, CONTEXT, STEPS_LEFT);
                self.a.mov(X(0), CONTEXT);
                self.a.mov_imm(X(1), site);
                self.address(X(2), f);
                self.address(X(3), self.frame.region);
                self.a.mov_imm(X(4), count);
                self.address(X(5), out);
                self.call_runtime_status(typed_rt::value_extern_address());
                self.a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
                let stopped = self.stopped();
                self.a.cbnz(X(0), stopped);
                self.a.b(back);
                return;
            }
            Cold::List {
                slow,
                back,
                held,
                again,
                kept,
                reload,
                early,
            } => {
                self.give_back(early);
                if let Some(list) = held {
                    self.held_to_slot(list);
                }
                self.list_slow(slow, kept);
                for k in &reload {
                    self.load_kept(k);
                }
                match again {
                    Some(again) => self.test_again(again, back, early),
                    None => {
                        self.count_again(early);
                        self.a.b(back);
                    }
                }
                return;
            }
            Cold::StepGroup {
                block,
                first,
                last,
                count,
                done,
                frames,
                writing,
                with_facts,
                jump,
            } => {
                self.give_back(count);
                let frames = std::mem::replace(&mut self.frames, frames);
                let with_facts = std::mem::replace(&mut self.with_facts, with_facts);
                let writing = std::mem::replace(&mut self.writing, writing);
                let f = self.f;
                let group = &f.blocks[block].insts[first..=last];
                if group.len() >= 3 && group.iter().all(|i| *i == group[0]) {
                    // Repeated steps at one source site need only one
                    // fallback. The steps trampoline preserves T1 (x13).
                    self.at = (block, first);
                    let again = self.a.label();
                    self.a.mov_imm(T1, group.len() as u64);
                    self.a.bind(again);
                    self.inst_code(&group[0]);
                    self.a.sub_imm(T1, T1, 1);
                    self.a.cbnz(T1, again);
                } else {
                    for (k, inst) in group.iter().enumerate() {
                        self.at = (block, first + k);
                        self.inst_code(inst);
                        self.writing.1 += 1;
                    }
                }
                if let Some((to, target)) = jump {
                    self.pass(target);
                    self.a.b(to);
                } else {
                    self.a.b(done);
                }
                (self.frames, self.with_facts, self.writing) = (frames, with_facts, writing);
                return;
            }
            Cold::Update {
                update,
                base,
                values,
                out,
                back,
                kept,
            } => {
                self.update_slow(update, base, &values, out, kept);
                self.a.b(back);
                return;
            }
            Cold::Ready {
                kind,
                extra,
                index,
                steps,
                enters,
                again,
                back,
                reload,
            } => {
                // The call can make the list ready only when it has the kind already,
                // or is the empty list before a push of a flat kind (`Items::ready`).
                // It copies or allocates only what the instruction would: so not when
                // a `Step` or an `Enter` before the instruction may end the run, and not
                // when the instruction's index is outside the list, for which it stops
                // before it copies. An empty list is outside every index. Any other list
                // goes to the code made with no facts with no call.
                let (call, same, not) = (self.a.label(), self.a.label(), self.a.label());
                if steps > 0 {
                    self.a.cmp_imm(STEPS, steps);
                    self.a.b_cond(Cond::Lo, not);
                }
                if enters > 0 {
                    self.a.cmp_imm(CALLS, enters);
                    self.a.b_cond(Cond::Lo, not);
                }
                self.a.ldr_x(T0, SP, again.slot / 8 + PAYLOAD_WORD);
                self.a.ldrb(T1, T0, layout::LIST_KIND as u32);
                self.a.cmp_imm(T1, kind as u32);
                self.a.b_cond(Cond::Eq, same);
                if kind != layout::KIND_VALUES && index.is_none() && extra == 1 {
                    self.a.cmp_imm(T1, layout::KIND_EMPTY as u32);
                    self.a.b_cond(Cond::Eq, call);
                }
                self.a.b(again.resume);
                self.a.bind(same);
                if let Some(v) = index {
                    let i = match self.ints[v.0 as usize] {
                        Some(n) => {
                            self.a.mov_imm(T2, n as u64);
                            T2
                        }
                        None => self.read_x(v, T2),
                    };
                    self.a.ldr_x(T1, T0, LIST_LEN_WORD);
                    self.a.cmp(i, T1);
                    self.a.b_cond(Cond::Hs, not);
                }
                self.a.bind(call);
                self.address(X(12), again.slot);
                self.a.mov_imm(X(13), kind as u64 | (extra as u64) << 8);
                self.kept_status(typed_rt::list_ready_address());
                for k in &reload {
                    self.load_kept(k);
                }
                let resume = again.resume;
                self.test_again(again, back, 0);
                // After the code above, so that every conditional branch here goes
                // forward, as the tests that find loops by their branches back expect.
                self.a.bind(not);
                self.a.b(resume);
                return;
            }
            Cold::Reenter { header } => {
                let facts = self.facts;
                let entry = facts.entry(header).expect("the loop makes facts");
                let body = entry.at.body;
                let fail = self.a.label();
                for (slot, known) in &entry.known {
                    let head = self.list_in(*slot, T0);
                    self.tests_of(head, known, fail);
                }
                // The registers of every loop around the body: the runtime calls of the
                // code made with no facts can have written any slot.
                let lists = self.asg.lists.iter().filter(|k| k.holds(body));
                for k in lists.copied().collect::<Vec<_>>() {
                    self.load_kept(&k);
                }
                self.a.b(self.first[body]);
                self.a.bind(fail);
                self.a.b(self.second_starts[&body]);
                return;
            }
        }
        self.a.b(self.epilogue);
    }

    /// The code on the way into a loop that makes facts there (plan 103, `facts.rs`),
    /// written after the branch of the loop's header at the top and before its body,
    /// where only the first pass of each run of the loop goes (`regs::Entered`). For each
    /// fact of `entry`, the test of the instruction that needs it: the kind byte, a
    /// count of 1. A list that fails one goes to `Cold::Ready`, which calls the runtime
    /// to make the list ready and comes back, or goes to the body in the code made with
    /// no facts. Uses `T0` and `T1`.
    fn enter(&mut self, entry: &Entry) {
        let body = entry.at.body;
        for &make in &entry.makes {
            let Make {
                slot,
                kind,
                test_kind,
                test_unique,
                can_ready,
                extra,
                index,
                steps,
                enters,
            } = make;
            let at = self.slot_at(slot);
            if cfg!(debug_assertions) {
                // The slot holds a list here.
                let len = Arg::Imm(typed_rt::ListAccess::Len as u64);
                let args = [Arg::Slot(at), len, Arg::Imm(0), Arg::Imm(0)];
                self.debug_check(typed_rt::check_list_address(), &args);
            }
            if !can_ready {
                // Plan 111: the instruction reads the list, or the way in cannot tell
                // that it would copy the list: it may not be reached, or its index is
                // computed in the body. A list that passes the tests goes on; any other
                // goes straight to the second copy with no call and no early allocation,
                // and `Cold::Reenter` brings it back after a write copied it.
                let a = &mut *self.a;
                let resume = *self.second_starts.entry(body).or_insert_with(|| a.label());
                let head = self.list_in(slot, T0);
                if test_kind {
                    self.unless_list_kind(head, kind, resume);
                }
                if test_unique {
                    self.unless_list_unique(head, resume);
                }
                continue;
            }
            let (slow, back) = (self.a.label(), self.a.label());
            self.a.ldr_x(T0, SP, at / 8 + PAYLOAD_WORD);
            if test_kind {
                self.unless_list_kind(T0, kind, slow);
            }
            if test_unique {
                self.unless_list_unique(T0, slow);
            }
            let known = entry.known.iter().find(|k| k.0 == slot);
            let a = &mut *self.a;
            let again = Again {
                slot: at,
                facts: known.map(|k| k.1.clone()).unwrap_or_default(),
                resume: *self.second_starts.entry(body).or_insert_with(|| a.label()),
            };
            let ready = Cold::Ready {
                kind,
                extra,
                index,
                steps,
                enters,
                again,
                back,
                reload: self.reloads(slot, entry.at.header),
            };
            self.cold.push((slow, ready));
            self.a.bind(back);
        }
        // The registers of the lists that the loop keeps (`regs::keep_lists`).
        let header = entry.at.header;
        let lists = self.asg.lists.iter().filter(|k| k.header == header);
        for k in lists.copied().collect::<Vec<_>>() {
            self.load_kept(&k);
        }
    }

    /// The register that holds the address of the list with number `slot` in the facts:
    /// `scratch`, after loading it from the owned slot, or that of a borrowed list
    /// (`payload`), which is live here.
    fn list_in(&mut self, slot: u32, scratch: X) -> X {
        match facts::lent(slot) {
            Some(v) => self.payload(v, scratch),
            None => {
                let word = self.frame.owned_slot(slot) / 8 + PAYLOAD_WORD;
                self.a.ldr_x(scratch, SP, word);
                scratch
            }
        }
    }

    /// The offset from `sp` of the slot with number `slot` in the facts.
    fn slot_at(&self, slot: u32) -> u32 {
        match facts::lent(slot) {
            Some(v) => self.owned(v),
            None => self.frame.owned_slot(slot),
        }
    }

    /// The number of list `list` in the facts.
    fn slot_number(&self, list: Val) -> Option<u32> {
        match self.loc(list) {
            Some(Loc::Owned(slot)) => Some(slot),
            Some(Loc::Borrowed(_)) => Some(facts::lent_slot(list)),
            _ => None,
        }
    }

    /// Loads the registers of `k` from the list in its slot: the length from the
    /// header, and the address of the first element, which is the header's and
    /// `LIST_DATA`.
    fn load_kept(&mut self, k: &KeptList) {
        match (k.base, k.len) {
            (Some(base), len) => {
                let head = self.list_in(k.slot, X(base));
                if let Some(len) = len {
                    self.a.ldr_x(X(len), head, LIST_LEN_WORD);
                }
                self.a.add_imm(X(base), head, layout::LIST_DATA as u32);
            }
            (None, Some(len)) => {
                let head = self.list_in(k.slot, X(len));
                self.a.ldr_x(X(len), head, LIST_LEN_WORD);
            }
            (None, None) => {}
        }
    }

    /// The lists in registers that a runtime call on owned slot `slot`, made for an
    /// instruction of block `block` or on the way into the loop with that header, can
    /// put out of date, when the call comes back to the code made with facts: those of
    /// the slot, of every loop that holds the block. The call can have written another
    /// list to the slot, and a push can have moved the list as it grew. No call changes a
    /// borrowed list, and each keeps the registers of the loop, so one is never reloaded.
    fn reloads(&self, slot: u32, block: usize) -> Vec<KeptList> {
        if facts::lent(slot).is_some() {
            return Vec::new();
        }
        let of_slot = |k: &&KeptList| k.slot == slot && k.header <= block && block <= k.last;
        self.asg.lists.iter().filter(of_slot).copied().collect()
    }

    /// The registers that hold the address of the first element and the length of list
    /// `list` at the instruction being written (`regs::KeptList`): none in the code
    /// made with no facts.
    fn kept(&self, list: Val) -> (Option<X>, Option<X>) {
        let Some(slot) = self.slot_number(list).filter(|_| self.with_facts) else {
            return (None, None);
        };
        let block = self.at.0;
        let of_list = |k: &&KeptList| k.slot == slot && k.holds(block);
        let base = self.asg.lists.iter().filter(of_list).find_map(|k| k.base);
        let len = self.asg.lists.iter().filter(of_list).find_map(|k| k.len);
        (base.map(X), len.map(X))
    }

    /// In a debug build, checks the registers `kept` of list `list` against the list
    /// in its slot (`rt_check_kept`). The call keeps every register (`debug_check`).
    fn check_kept(&mut self, list: Val, kept: (Option<X>, Option<X>)) {
        if !cfg!(debug_assertions) || kept == (None, None) {
            return;
        }
        let at = self.owned(list);
        match kept.0 {
            Some(base) => self.a.str_x(base, CONTEXT, OPERANDS),
            None => self.a.str_x(XZR, CONTEXT, OPERANDS),
        }
        match kept.1 {
            Some(len) => self.a.str_x(len, CONTEXT, OPERANDS + 1),
            None => {
                // `x16` holds nothing between the instructions of a fast path; the
                // scratch registers of the instruction may.
                self.a.mov_imm(TARGET, u64::MAX);
                self.a.str_x(TARGET, CONTEXT, OPERANDS + 1);
            }
        }
        let args = [Arg::Slot(at), Arg::Operand, Arg::Operand1];
        self.debug_check(typed_rt::check_kept_address(), &args);
    }

    /// After the runtime call of a list instruction's slow path: tests each fact of
    /// `again` on the list as the call left it, and goes to the code made with no facts
    /// when one does not hold (plan 102, `facts.rs`). The tests are those of the fast
    /// paths: the kind byte, a count of 1, an index below the length, compared unsigned,
    /// and for `taken` the tag byte of the element, which is read only after a test of
    /// the kind and of that element's index written with it. An index is
    /// read where its value lives, or built when it is a constant, as a stop builds its
    /// operands. A value that is dead here may have lost its register to the call: its
    /// test then compares another number, and no code relies on the answer, since every
    /// use of the value comes after its definition, where its facts end. Then goes
    /// back to `back`. Uses `T0` to `T2`.
    ///
    /// A test that fails branches to a `b` right after this code, which goes to the
    /// second copy: the second copy comes after all the cold code of the first, which
    /// can be further than a conditional branch reaches in a large function, and a `b`
    /// reaches 128 MB.
    ///
    /// `early` steps that were counted before their `Step` ran are counted again on the
    /// way back to `back`, and not on the way to the second copy, which counts each
    /// step where it is (`insts`).
    fn test_again(&mut self, again: Again, back: Label, early: u32) {
        let Again {
            slot,
            facts,
            resume: second,
        } = again;
        let resume = self.a.label();
        self.a.ldr_x(T0, SP, slot / 8 + PAYLOAD_WORD);
        self.tests_of(T0, &facts, resume);
        self.count_again(early);
        self.a.b(back);
        self.a.bind(resume);
        self.a.b(second);
    }

    /// Tests each fact of `facts` on the list at `head`, as `test_again` says, and
    /// branches to `resume`, which is near, when one does not hold. Uses `T1` and `T2`.
    fn tests_of(&mut self, head: X, facts: &SlotFacts, resume: Label) {
        const _: () = assert!(layout::TAG_UNIT == 0);
        if let Some(kind) = facts.kind {
            self.unless_list_kind(head, kind, resume);
        }
        if facts.unique {
            self.unless_list_unique(head, resume);
        }
        let index = |g: &mut Self, v: Val| match g.ints[v.0 as usize] {
            Some(n) => {
                g.a.mov_imm(T2, n as u64);
                T2
            }
            None => g.read_x(v, T2),
        };
        for &v in &facts.inside {
            let i = index(self, v);
            self.a.ldr_x(T1, head, LIST_LEN_WORD);
            self.a.cmp(i, T1);
            self.a.b_cond(Cond::Hs, resume);
        }
        if let Some(v) = facts.taken {
            // The element is read only from a list of values and at an index below its
            // length, both tested here, whatever the tests above were: the register of
            // a dead index can hold any number after the call.
            self.unless_list_kind(head, layout::KIND_VALUES, resume);
            let i = index(self, v);
            self.a.ldr_x(T1, head, LIST_LEN_WORD);
            self.a.cmp(i, T1);
            self.a.b_cond(Cond::Hs, resume);
            self.a.add_lsl(T1, head, i, LIST_VALUE_SHIFT);
            self.a
                .ldrb(T1, T1, (layout::LIST_DATA + layout::TAG) as u32);
            self.a.cbnz(T1, resume);
        }
    }

    /// The runtime call of a list instruction whose inline code does not apply. The
    /// operands are where the instruction found them: the inline code branched here
    /// before it wrote anything.
    ///
    /// With `kept`, the call keeps every register (`kept_call`): the arguments go to the
    /// scratch registers, and the results come back in `x16` and `x17`. The
    /// instructions of `regs::keeps_registers` are called that way.
    fn list_slow(&mut self, slow: ListSlow, kept: bool) {
        match slow {
            ListSlow::Get {
                site,
                list,
                index,
                dst,
            } => {
                debug_assert!(kept, "`regs::keeps_registers` names `ListGet`");
                let i = self.read_x(index, X(14));
                if i != X(14) {
                    self.a.mov(X(14), i);
                }
                self.a.mov_imm(X(12), site);
                self.address(X(13), list);
                self.kept_status(typed_rt::list_get_address());
                match self.f.kind(dst) {
                    Kind::F64 => {
                        let r = self.dst_d(dst, F2);
                        self.a.fmov_from_x(r, X(17));
                        self.write_d(dst, r);
                    }
                    _ => self.write_x(dst, X(17)),
                }
            }
            ListSlow::Set {
                site,
                list,
                index,
                value,
                out,
            } if kept => {
                // Boxing uses `T0` and `T1`, which are `x12` and `x13`.
                let item = self.element_slot(value);
                let i = self.read_x(index, X(14));
                if i != X(14) {
                    self.a.mov(X(14), i);
                }
                self.a.mov_imm(X(12), site);
                self.address(X(13), list);
                self.address(X(15), item);
                self.address(X(17), out);
                self.kept_status(typed_rt::list_set_address());
            }
            ListSlow::Push { list, value, out } if kept => {
                let item = self.element_slot(value);
                self.address(X(12), list);
                self.address(X(13), item);
                self.address(X(14), out);
                self.kept_status(typed_rt::list_push_address());
            }
            ListSlow::BytesPush { bytes, byte, out } => {
                debug_assert!(kept, "`regs::keeps_registers` names `BytesPush`");
                let b = self.read_x(byte, X(14));
                if b != X(14) {
                    self.a.mov(X(14), b);
                }
                // The call cannot stop the program, so it needs no site.
                self.a.movz(X(12), 0, 0);
                self.address(X(13), bytes);
                self.address(X(15), out);
                self.kept_status(typed_rt::bytes_push_address());
            }
            ListSlow::Borrow {
                site,
                list,
                index,
                out,
                dst,
            } => {
                debug_assert!(kept, "`regs::keeps_registers` names a `Borrow`");
                // The slot holds the bytes of an earlier pass; the runtime writes a slot
                // that holds `Unit`.
                self.unit(SP, out);
                self.kept_index_args(site, list, index, out);
                self.kept_status(typed_rt::borrow_index_address());
                self.held_from_slot(dst);
            }
            ListSlow::TakeAt {
                site,
                list,
                index,
                out,
            } => {
                debug_assert!(kept, "`regs::keeps_registers` names `ListTakeAt`");
                self.kept_index_args(site, list, index, out);
                self.kept_status(typed_rt::list_take_at_address());
            }
            ListSlow::PutAt {
                list,
                index,
                value,
                out,
            } if kept => {
                let i = self.read_x(index, X(13));
                if i != X(13) {
                    self.a.mov(X(13), i);
                }
                self.address(X(12), list);
                self.address(X(14), value);
                self.address(X(15), out);
                self.kept_status(typed_rt::list_put_at_address());
            }
            ListSlow::Update {
                update,
                list,
                index,
                values,
                out,
            } => {
                debug_assert!(kept, "`regs::keeps_registers` names `ElementUpdate`");
                self.fill_area(&values);
                let i = self.read_x(index, X(14));
                if i != X(14) {
                    self.a.mov(X(14), i);
                }
                self.a.mov_imm(X(12), update);
                self.address(X(13), list);
                self.address(X(15), self.frame.region);
                self.address(X(17), out);
                self.kept_status(typed_rt::update_element_address());
            }
            _ if kept => unreachable!("`regs::keeps_registers` names no other instruction"),
            ListSlow::Set {
                site,
                list,
                index,
                value,
                out,
            } => {
                // An owned element goes from its own slot; a number goes boxed to the
                // argument area's first slot, which holds `Unit` between instructions.
                // Boxing uses `T0` and `T1`, so the index goes to `T0` after it.
                let item = self.element_slot(value);
                let i = self.index_in_t0(index);
                self.a.mov(X(0), CONTEXT);
                self.a.mov_imm(X(1), site);
                self.address(X(2), list);
                self.a.mov(X(3), i);
                self.address(X(4), item);
                self.address(X(5), out);
                self.call_status(typed_rt::list_set_address());
            }
            ListSlow::Push { list, value, out } => {
                let item = self.element_slot(value);
                self.a.mov(X(0), CONTEXT);
                self.address(X(1), list);
                self.address(X(2), item);
                self.address(X(3), out);
                self.call_status(typed_rt::list_push_address());
            }
            ListSlow::Index {
                site,
                list,
                index,
                out,
            } => {
                let i = self.index_in_t0(index);
                self.a.mov(X(0), CONTEXT);
                self.a.mov_imm(X(1), site);
                self.address(X(2), list);
                self.a.mov(X(3), i);
                self.address(X(4), out);
                self.call_status(typed_rt::index_address());
            }
            ListSlow::PutAt {
                list,
                index,
                value,
                out,
            } => {
                let i = self.index_in_t0(index);
                self.a.mov(X(0), CONTEXT);
                self.address(X(1), list);
                self.a.mov(X(2), i);
                self.address(X(3), value);
                self.address(X(4), out);
                self.call_status(typed_rt::list_put_at_address());
            }
        }
    }

    /// Puts the arguments of a runtime call at `site` that reads element `index` of the
    /// list in the slot at `list` and writes the slot at `out` where `kept_status` takes
    /// them.
    fn kept_index_args(&mut self, site: u64, list: u32, index: Val, out: u32) {
        let i = self.read_x(index, X(14));
        if i != X(14) {
            self.a.mov(X(14), i);
        }
        self.a.mov_imm(X(12), site);
        self.address(X(13), list);
        self.address(X(15), out);
    }

    /// Calls the runtime function at `address` through `kept_call`, with its arguments
    /// after the context in `x12` to `x15` and `x17`, and stops when it returns a status
    /// other than 0. Every register that holds a value is as it was after the call.
    fn kept_status(&mut self, address: u64) {
        self.a.mov_imm(TARGET, address);
        self.a.bl(self.link.calls.kept);
        let stopped = self.stopped();
        self.a.cbnz(TARGET, stopped);
    }

    /// Compares the texts `x` and `y`. The register returned is 0 when they are equal and
    /// another number when they are not. Texts of two lengths differ, and no byte of them
    /// is read; the bytes of texts of one length are compared by the batch's
    /// `texts_differ`. Uses the scratch registers `x12` to `x17` alone.
    fn texts_differ(&mut self, x: Val, y: Val) -> X {
        if cfg!(debug_assertions) {
            let args = [Arg::Slot(self.owned(x)), Arg::Slot(self.owned(y))];
            self.debug_check(typed_rt::check_texts_address(), &args);
        }
        for (constant, other) in [(x, y), (y, x)] {
            if let Some((len, word)) = self.asg.short[constant.0 as usize] {
                return self.differs_from_short(other, len, word);
            }
        }
        let done = self.a.label();
        let (px, py) = (self.payload(x, T0), self.payload(y, T1));
        self.a.ldr_x(T2, px, TEXT_LEN_WORD);
        self.a.ldr_x(X(15), py, TEXT_LEN_WORD);
        self.a.eor(T2, T2, X(15));
        // Without the flag above the length.
        self.a.lsl(T2, T2, 1);
        self.a.cbnz(T2, done);
        for (to, from) in [(T0, px), (T1, py)] {
            if to != from {
                self.a.mov(to, from);
            }
        }
        self.a.bl(self.link.calls.texts);
        self.a.bind(done);
        T2
    }

    /// `texts_differ` of `x` and a constant of `len` bytes, at most 8, which are the first
    /// of `word` (`Assignment::short`): the length and then the one word of the text are
    /// compared with immediates.
    fn differs_from_short(&mut self, x: Val, len: u32, word: u64) -> X {
        let at = self.payload(x, T0);
        self.a.ldr_x(T2, at, TEXT_LEN_WORD);
        // Without the flag above the length: twice the length.
        self.a.lsl(T2, T2, 1);
        if len == 0 {
            return T2;
        }
        let done = self.a.label();
        self.a.sub_imm(T2, T2, 2 * len);
        self.a.cbnz(T2, done);
        if len == 1 {
            self.a.ldrb(T2, at, layout::THIN_DATA as u32);
            self.a.sub_imm(T2, T2, word as u32);
        } else {
            // The bytes past the end are shifted out of the word.
            let past = 64 - 8 * len;
            self.a.ldr_x(T2, at, (layout::THIN_DATA / 8) as u32);
            if past > 0 {
                self.a.lsl(T2, T2, past);
            }
            self.a.mov_imm(T1, word << past);
            self.a.eor(T2, T2, T1);
        }
        self.a.bind(done);
        T2
    }

    /// The owned slot that holds the element `value` of a `ListSet` or `ListPush` for its
    /// runtime function: its own, or the argument area's first, where a number is boxed.
    fn element_slot(&mut self, value: Val) -> u32 {
        if self.f.kind(value) == Kind::Value {
            return self.owned(value);
        }
        let item = self.frame.slot(0);
        self.box_value(value, item);
        item
    }

    /// Calls the runtime function at `address` with the context and `site`.
    fn call_runtime(&mut self, address: u64, site: u64) {
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        self.a.mov_imm(TARGET, address);
        self.a.blr(TARGET);
    }

    /// Writes instruction `at`, a block and an index in it. In the second copy of the
    /// blocks, binds after it the place a slow path of the first copy asked for.
    ///
    /// With `early` steps counted before their `Step` ran (`insts`), every piece of
    /// out-of-line code that the instruction asks for gives them back before it leaves
    /// the code: a stop, and the runtime call of a list instruction. An instruction
    /// with any other out-of-line code is never written with steps counted early
    /// (`counts_on`), and this fails for one that is.
    fn inst(&mut self, at: (usize, usize), inst: &Inst, early: u32) {
        self.at = at;
        let asked = self.cold.len();
        self.inst_code(inst);
        if early > 0 {
            for (_, cold) in &mut self.cold[asked..] {
                match cold {
                    Cold::Stop { early: e, .. }
                    | Cold::StopWords { early: e, .. }
                    | Cold::List { early: e, .. } => *e = early,
                    // Reached after a runtime call, which the code above made with the
                    // steps given back, or on the way to stopping the process.
                    Cold::Stopped | Cold::Overflow => {}
                    _ => unreachable!("out-of-line code between two steps counted as one"),
                }
            }
        }
        self.placed();
    }

    /// Ends an instruction of the block being written: in the second copy of the
    /// blocks, binds the place a slow path of the first copy asked for after it.
    fn placed(&mut self) {
        if self.second
            && let Some(&resume) = self.resume.get(&self.writing)
        {
            self.a.bind(resume);
        }
        self.writing.1 += 1;
    }

    /// Gives back `early` steps that were counted before their `Step` ran, where the
    /// code leaves for the runtime: `x20` then holds what it would hold with each step
    /// counted where it is.
    fn give_back(&mut self, early: u32) {
        if early > 0 {
            self.a.add_imm(STEPS, STEPS, early);
        }
    }

    /// Counts again the `early` steps that `give_back` gave back.
    fn count_again(&mut self, early: u32) {
        if early > 0 {
            self.a.sub_imm(STEPS, STEPS, early);
        }
    }

    /// Writes the instructions `insts` of block `bi`, in order (plan 103). Two `Step`s
    /// or more with only instructions between them that go on to the next
    /// (`counts_on`) are counted together: the first is one subtraction of their number
    /// and one branch, taken when fewer steps are left, and the others are nothing.
    ///
    /// Why a run counts, gives way, and stops as with each step counted alone. `x20`,
    /// the steps left, is read by a `Step`, by the code that stores it for the runtime
    /// (the entry stub when the code returns, a call of a function with effects, a
    /// `wait`, a channel operation, a `select`, and a call of a prelude function
    /// through a function value), and by a callee. With at least as many steps left as
    /// the group has, no `Step` of the group would have found none: the group counts
    /// them at its start, and between there and its last `Step` only instructions of
    /// `counts_on` run, none of which is a reader. One of them can leave the code, to
    /// stop the program or for the runtime call of a list instruction; its out-of-line
    /// code first gives back the steps counted early, so a stop reports the count it
    /// reported before, and counts them again if it comes back (`inst`). With fewer
    /// steps left, the out-of-line code gives all of them back and runs the same
    /// instructions with each `Step` alone (`Cold::StepGroup`), so the `Step` that
    /// finds no step left, where the task takes its next chunk, waits, or stops, is the
    /// same one, with the same values computed before it.
    ///
    /// A group that nothing ends before the block's jump back goes on in the loop's
    /// test, which is written again after the block (`tests_again`): the `Step`s there
    /// that such a group reaches are counted with it. With fewer steps left, the
    /// out-of-line code runs the rest of the block and jumps to the loop's own test.
    ///
    /// The first `counted` `Step`s of `insts` were counted already, by the block whose
    /// jump back these instructions are written for. Returns how many `Step`s of the
    /// jump's target were counted here.
    fn insts(&mut self, bi: usize, insts: &'g [Inst], counted: u32) -> u32 {
        let mut k = 0;
        let mut early = counted;
        while early > 0 {
            self.counted_inst(bi, insts, k, &mut early);
            k += 1;
        }
        while k < insts.len() {
            let Some(group) = self.step_group(bi, insts, k) else {
                self.inst((bi, k), &insts[k], 0);
                k += 1;
                continue;
            };
            let jump = (group.ahead > 0).then(|| match &self.f.blocks[bi].end {
                End::Jump(t) => (self.blocks[t.block.0 as usize], t),
                _ => unreachable!("a group goes on through a jump only"),
            });
            let (cold, done) = (self.a.label(), self.a.label());
            let count = group.steps + group.ahead;
            let out_of_line = Cold::StepGroup {
                block: bi,
                first: k,
                last: group.last,
                count,
                done,
                frames: self.frames.clone(),
                writing: self.writing,
                with_facts: self.with_facts,
                jump,
            };
            self.cold.push((cold, out_of_line));
            self.a.subs_imm(STEPS, STEPS, count);
            self.a.b_cond(Cond::Lo, cold);
            let mut early = count;
            while k <= group.last {
                self.counted_inst(bi, insts, k, &mut early);
                k += 1;
            }
            self.a.bind(done);
            if group.ahead > 0 {
                return group.ahead;
            }
        }
        0
    }

    /// Writes instruction `k` of `insts`, those of block `bi`, where `early` steps were
    /// counted before their `Step` ran: a `Step` is one of them, and is nothing.
    fn counted_inst(&mut self, bi: usize, insts: &'g [Inst], k: usize, early: &mut u32) {
        if matches!(insts[k].op, Op::Step) {
            *early -= 1;
            self.at = (bi, k);
            self.placed();
        } else {
            self.inst((bi, k), &insts[k], *early);
        }
    }

    /// The group of `Step`s that starts at instruction `k` of `insts`, the instructions
    /// of block `bi`, when `k` is a `Step` with another after it, there or in the test
    /// that is written after the block (`steps_ahead`), and only instructions of
    /// `counts_on` between. The out-of-line code writes the instructions between them
    /// again, so a group holds at most `MOST_BETWEEN` of them.
    fn step_group(&self, bi: usize, insts: &[Inst], k: usize) -> Option<StepGroup> {
        if !matches!(insts[k].op, Op::Step) {
            return None;
        }
        let run = self.step_run(bi, &insts[k..], k);
        let mut group = StepGroup {
            last: k + run.last,
            steps: run.steps,
            ahead: 0,
        };
        if run.whole {
            group.ahead = self.steps_ahead(bi);
            if group.ahead > 0 {
                group.last = insts.len() - 1;
            }
        }
        (group.steps + group.ahead > 1).then_some(group)
    }

    /// The `Step`s that can be counted at the start of `insts`, the instructions of
    /// block `bi` from number `first` on.
    fn step_run(&self, bi: usize, insts: &[Inst], first: usize) -> StepRun {
        let mut run = StepRun {
            last: 0,
            steps: 0,
            whole: false,
        };
        let mut between = 0;
        for (j, inst) in insts.iter().enumerate() {
            if matches!(inst.op, Op::Step) {
                (run.last, run.steps) = (j, run.steps + 1);
            } else if self.counts_on(bi, first + j, inst) && between < MOST_BETWEEN {
                between += 1;
            } else {
                return run;
            }
        }
        run.whole = true;
        run
    }

    /// How many `Step`s of the loop's test, which is written after block `bi`
    /// (`tests_again`), can be counted at the end of the block: 0 for any other block.
    fn steps_ahead(&self, bi: usize) -> u32 {
        match &self.f.blocks[bi].end {
            End::Jump(t) if self.tests_again(bi, t.block.0 as usize) => {
                let to = t.block.0 as usize;
                self.step_run(to, &self.f.blocks[to].insts, 0).steps
            }
            _ => 0,
        }
    }

    /// Whether instruction `j` of block `bi` may run between two `Step`s that are
    /// counted as one (`insts`): it reads no count of steps, calls no function, makes
    /// no effect, and its out-of-line code is only a stop or the runtime call of a
    /// list instruction that keeps every register, both of which `inst` makes give the
    /// steps back. These are a constant, the edges of a body in place of its call,
    /// arithmetic and comparisons of numbers, a list's length, and, in the code made
    /// with facts, a `ListGet` or a `ListSet` whose list is known to have its kind and, for a set, one reference
    /// (`Facts::only_stops`): the call of such an instruction is made only for an
    /// index outside the list, and stops the program. A push of a number that keeps
    /// every register is one too: its call reads no count of steps, and comes back.
    /// In the code made with no facts a
    /// list instruction is its runtime call, after which the first copy's slow paths
    /// come in (`resume`), each with its steps counted where they are, so no group
    /// there holds one.
    fn counts_on(&self, bi: usize, j: usize, inst: &Inst) -> bool {
        match &inst.op {
            Op::Const(_)
            | Op::Enter(_)
            | Op::Leave(_)
            | Op::IntArith { .. }
            | Op::IntNeg { .. }
            | Op::IntBit { .. }
            | Op::IntNot { .. }
            | Op::DivideBy { .. }
            | Op::F64Neg { .. }
            | Op::Compare { .. }
            | Op::Not { .. }
            | Op::ListLen { .. }
            | Op::BytesLen { .. }
            | Op::BytesGet { .. }
            | Op::BytesRead { .. } => true,
            Op::CompareText { rel, .. } => regs::equality(*rel),
            // A constant read in place, whose `Drop` is no code.
            Op::ConstValue(_) => inst.dst.is_some_and(|d| self.in_borrowed_slot(d)),
            Op::CallBuiltin { builtin, .. } => *builtin != Builtin::IntOfF64,
            Op::F64Arith { op, .. } => *op != Arith::Rem,
            Op::ListGet { .. } | Op::ListSet { .. } => {
                self.with_facts && !self.second && self.facts.only_stops(self.f, bi, j, &inst.op)
            }
            Op::ListPush { .. } | Op::BytesPush { .. } => {
                let known = self.facts.known(bi, j);
                self.with_facts && !self.second && regs::keeps_registers(self.f, &inst.op, known)
            }
            _ => false,
        }
    }

    /// What is known about the list of the list instruction being written (`facts.rs`):
    /// nothing in code made with no facts, and for a list that is not in an owned slot.
    fn known(&self) -> Known {
        let known = (self.with_facts)
            .then(|| self.facts.known(self.at.0, self.at.1))
            .flatten();
        known.cloned().unwrap_or_default()
    }

    fn inst_code(&mut self, inst: &Inst) {
        let span = inst.span;
        // The kinds the instruction's sites proved: the mark of its stop in code that
        // audits proofs.
        let flagged = stops::audit::flags(&inst.op);
        #[cfg(rift_stage2)]
        {
            self.current = span;
        }
        let dst = inst.dst;
        let out = || dst.expect("the instruction has a result");
        if let Some(d) = dst {
            self.check_result_empty(d, &inst.op);
        }
        if cfg!(debug_assertions) {
            inst.op.each_operand(|v, _| {
                if matches!(self.loc(v), Some(Loc::Borrowed(_))) {
                    self.check_borrowed(v);
                }
            });
        }
        match &inst.op {
            Op::Const(_) if !self.written[out().0 as usize] => {}
            Op::Const(c) => self.constant(out(), *c),
            Op::IntArith {
                kind,
                op,
                a,
                b,
                proved,
            } => {
                let skip = self.left_out(*proved);
                if let Some(imm) = immediate(&self.ints, &inst.op) {
                    let checked = !skip.all(*kind, *op);
                    let stop = (span, flagged, [*a, *b]);
                    self.arith_immediate(*kind, *op, out(), imm, checked, stop);
                    return;
                }
                if *op == Arith::Rem
                    && *kind == IntKind::I64
                    && !self.audit
                    && let Some(d) = self.ints[b.0 as usize]
                    && d > 1
                    && !(d as u64).is_power_of_two()
                    && self.constant_remainder(out(), *a, *b, d as u64)
                {
                    return;
                }
                if skip.bounded_remainder {
                    let x = self.read_x(*a, T0);
                    let y = self.read_x(*b, T1);
                    let r = self.dst_x(out(), T2);
                    self.a.cmp(x, y);
                    self.a.csel(r, x, XZR, Cond::Ne);
                    self.write_x(out(), r);
                    return;
                }
                if skip.all(*kind, *op) {
                    self.int_arith_proved(*kind, *op, out(), *a, *b);
                    return;
                }
                let site = SiteKind::Arith(*kind, *op);
                let fail = self.stop_flagged(span, site, vec![*a, *b], flagged);
                match kind {
                    IntKind::I64 => {
                        num::i64_bin(self, *op, slot(out()), src(*a), src(*b), fail, skip);
                    }
                    _ => self.int_arith(*kind, *op, out(), *a, *b, fail, skip),
                }
            }
            Op::IntNeg {
                kind,
                a,
                proved: true,
            } if !self.audit => {
                // No check: the low bits of the negation, in the form of the kind.
                let x = self.read_x(*a, T0);
                let r = self.dst_x(out(), T2);
                self.a.negs(r, x);
                self.narrow(*kind, r);
                self.write_x(out(), r);
            }
            Op::IntNeg { kind, a, .. } => {
                let fail = self.stop_flagged(span, SiteKind::Neg(*kind), vec![*a], flagged);
                match kind {
                    IntKind::I64 => num::i64_neg(self, slot(out()), src(*a), fail),
                    IntKind::I32 => {
                        // The negation of a sign-extended `I32` fits in 64 bits; only
                        // the smallest `I32` has none in 32.
                        let x = self.read_x(*a, T0);
                        self.a.negs(T2, x);
                        self.a.cmp_extended(T2, T2, Extend::Sxtw);
                        self.a.b_cond(Cond::Ne, fail);
                        self.write_x(out(), T2);
                    }
                    IntKind::U8 | IntKind::U32 | IntKind::U64 => {
                        unreachable!("`verify` rejects a negation of {}", kind.name())
                    }
                }
            }
            Op::IntBit { .. } if self.rotations.contains_key(&out()) => {
                let Rotation {
                    kind,
                    x,
                    right,
                    into,
                } = self.rotations[&out()];
                let x = self.read_x(x, T0);
                let r = self.dst_x(into, T2);
                if kind == IntKind::U32 {
                    self.a.ror_w(r, x, right);
                } else {
                    self.a.ror(r, x, right);
                }
                self.write_x(into, r);
            }
            Op::IntBit { .. } if !self.written[out().0 as usize] => {}
            Op::IntBit { .. } if self.rotated.contains_key(&out()) => {
                let x = self.read_x(self.rotated[&out()], T0);
                self.write_x(out(), x);
            }
            Op::IntBit { .. } if self.bit_clears.contains_key(&out()) => {
                let BitClear {
                    kind,
                    other,
                    negated,
                } = self.bit_clears[&out()];
                let rn = self.read_x(other, T0);
                let rm = self.read_x(negated, T1);
                let r = self.dst_x(out(), T2);
                if kind == IntKind::U32 {
                    self.a.bic_w(r, rn, rm);
                } else {
                    self.a.bic(r, rn, rm);
                }
                self.write_x(out(), r);
            }
            Op::IntBit {
                kind,
                op,
                a,
                b,
                proved,
            } => self.int_bit(span, *kind, *op, out(), *a, *b, *proved),
            Op::IntNot { .. } if !self.written[out().0 as usize] => {}
            Op::IntNot { kind, a } => {
                let x = self.read_x(*a, T0);
                let r = self.dst_x(out(), T2);
                if *kind == IntKind::U32 {
                    self.a.mvn_w(r, x);
                } else {
                    self.a.mvn(r, x);
                    self.narrow(*kind, r);
                }
                self.write_x(out(), r);
            }
            Op::F64Arith {
                op: Arith::Rem,
                a,
                b,
            } => {
                let moves = [(self.loc(*a), D(0)), (self.loc(*b), D(1))]
                    .map(|(from, to)| (from.expect("an F64 has a place"), Loc::D(to.0)));
                regs::emit_all(self.a, &moves);
                self.a.mov_imm(TARGET, typed_rt::f64_rem_address());
                self.a.blr(TARGET);
                self.write_d(out(), D(0));
            }
            Op::F64Arith { op, a, b } => num::f64_bin(self, *op, slot(out()), src(*a), src(*b)),
            Op::F64Neg { a } => num::f64_neg(self, slot(out()), src(*a)),
            // The block's branch computes the condition (`FnGen::test`).
            Op::Compare { .. } | Op::Not { .. } | Op::TagIs { .. } | Op::CompareText { .. }
                if self.fused[out().0 as usize] => {}
            Op::Compare { kind, rel, a, b } => self.compare(out(), *kind, *rel, *a, *b),
            Op::Not { a } => {
                let x = self.read_x(*a, T0);
                let r = self.dst_x(out(), T2);
                self.a.eor_one(r, x);
                self.write_x(out(), r);
            }
            Op::Call {
                func, args, proved, ..
            } => self.call(span, dst, (*func, None), args, *proved),
            Op::CallLambda { index, args, .. } => {
                // A function value's own form has its definition's symbol.
                self.call(span, dst, (self.f.symbol, Some(*index)), args, false);
            }
            // The start and the end of a function value's body lowered in place of its
            // call: the nesting check and the count of `call`, without the call.
            Op::Spawn { func, args, .. } => self.spawn(span, out(), *func, args),
            Op::Wait { task } => self.wait(span, out(), *task),
            Op::MakeChannel { capacity } => self.make_channel(span, out(), *capacity),
            Op::Channel { op, chan, value } => self.channel(span, out(), *op as u64, *chan, *value),
            Op::Receive { chan } => self.channel(span, out(), typed_rt::RECEIVE_VALUE, *chan, None),
            Op::Received => {
                let r = self.dst_x(out(), T0);
                self.a.ldr_x(r, CONTEXT, typed_rt::RECEIVED);
                self.write_x(out(), r);
            }
            Op::Select { arms, last, at } => self.select(span, out(), arms, *last, at),
            Op::Selected => {
                let r = self.dst_x(out(), T0);
                self.a.ldr_x(r, CONTEXT, typed_rt::SELECTED);
                self.write_x(out(), r);
            }
            Op::Enter(body) => {
                // The check is always made. The count is left out, here and at the
                // `Leave`, when nothing in the body reads it (`uncounted`).
                let nesting = self.stop_at(span, SiteKind::Nesting, Vec::new());
                self.a.cbz(CALLS, nesting);
                if !self.uncounted[*body as usize] {
                    self.a.sub_imm(CALLS, CALLS, 1);
                }
                self.frames = Frames::of(self.f, *body);
            }
            Op::Leave(body) => {
                if !self.uncounted[*body as usize] {
                    self.a.add_imm(CALLS, CALLS, 1);
                }
                self.frames = Frames::of(self.f, self.f.inlined[*body as usize - 1].outer);
            }
            Op::CallBuiltin { builtin, args } => self.builtin(span, out(), *builtin, args),
            Op::Step => {
                // With no steps left in `x20`, the cold code takes the next chunk and
                // comes back to count the step, or stops.
                let back = self.a.label();
                self.a.bind(back);
                let site = self.site(span, SiteKind::Steps);
                let l = self.a.label();
                self.cold.push((l, Cold::Steps { site, back }));
                self.a.cbz(STEPS, l);
                self.a.sub_imm(STEPS, STEPS, 1);
            }
            // A proved check is only in a form that audits proofs
            // (`tir::prove::drop_checks`), and is kept here whatever the code audits.
            Op::Check { cond, message, .. } => {
                let kind = SiteKind::Check(message.clone());
                let l = self.stop_flagged(span, kind, Vec::new(), flagged);
                let c = self.read_x(*cond, T0);
                self.a.cbz(c, l);
            }
            Op::Box { a } => {
                let to = self.owned(out());
                self.box_value(*a, to);
            }
            Op::Unbox { a, kind } => {
                let from = self.owned(*a);
                self.unbox_value(from, out(), *kind);
            }
            Op::Dup { a } => {
                let (from, to) = (self.owned(*a), self.owned(out()));
                self.dup_value(from, to);
            }
            // A constant read in place, which has no reference of its own.
            Op::Drop { a } if self.in_borrowed_slot(*a) => {}
            Op::Drop { a } => {
                let at = self.owned(*a);
                self.drop_slot(at);
            }
            // The comparisons have the constant as an immediate. The checks of a debug
            // build read its slot.
            Op::ConstValue(_)
                if self.asg.short[out().0 as usize].is_some() && !cfg!(debug_assertions) => {}
            Op::ConstValue(i) if self.in_borrowed_slot(out()) => self.constant_in_place(out(), *i),
            Op::ConstValue(i) if matches!(self.f.values[*i as usize], Value::Text(_)) => {
                self.text_constant(out(), *i);
            }
            Op::ConstValue(i) => {
                let to = self.owned(out());
                self.a.mov(X(0), CONTEXT);
                self.a.mov_imm(X(1), self.constant_index(*i));
                self.address(X(2), to);
                self.call_status(typed_rt::const_address());
            }
            Op::CallExtern {
                func,
                types,
                args,
                builtin,
                borrows,
            } => {
                let kind = SiteKind::Extern {
                    func: *func,
                    types: types.clone(),
                };
                let site = self.site(span, kind);
                match builtin.and_then(typed_rt::entry) {
                    Some(entry) => self.call_entry(site, entry, args, out()),
                    // A call without a built-in is a function with effects.
                    None => self.call_extern(site, args, *borrows, out(), builtin.is_none()),
                }
            }
            Op::MakeList { items } => {
                self.fill_area(items);
                let to = self.owned(out());
                self.a.mov(X(0), CONTEXT);
                self.address(X(1), self.frame.region);
                self.a.mov_imm(X(2), items.len() as u64);
                self.address(X(3), to);
                self.call_status(typed_rt::make_list_address());
            }
            Op::Index { list, index } => self.list_index(span, out(), *list, *index),
            Op::ListLen { list } | Op::BytesLen { bytes: list } => self.list_len(out(), *list),
            Op::ListGet { list, index } => self.list_get(span, out(), *list, *index),
            Op::BytesGet { bytes, index } => self.bytes_get(span, out(), *bytes, *index),
            Op::BytesRead {
                bytes,
                at,
                width,
                big,
            } => self.bytes_read(span, out(), *bytes, *at, *width, *big),
            Op::BytesPush { bytes, byte } => self.bytes_push(out(), *bytes, *byte),
            Op::ListSet { list, index, value } => {
                self.list_set(span, out(), *list, *index, *value);
            }
            Op::ListPush { list, value } => self.list_push(out(), *list, *value),
            Op::Concat { a, b } => {
                let (x, y, to) = (self.owned(*a), self.owned(*b), self.owned(out()));
                self.a.mov(X(0), CONTEXT);
                self.address(X(1), x);
                self.address(X(2), y);
                self.address(X(3), to);
                let (block, at) = self.at;
                // In a borrowed slot the text has another holder.
                let appends = !self.in_borrowed_slot(*a) && self.f.drops_next(block, at, *a);
                self.call_status(if appends {
                    typed_rt::append_address()
                } else {
                    typed_rt::concat_address()
                });
            }
            Op::CompareText { rel, a, b } if regs::equality(*rel) => {
                let differ = self.texts_differ(*a, *b);
                let r = self.dst_x(out(), T0);
                self.a.cmp_imm(differ, 0);
                self.a.cset(r, int_cond(*rel));
                self.write_x(out(), r);
            }
            Op::CompareText { rel, a, b } => {
                let (x, y) = (self.owned(*a), self.owned(*b));
                self.a.mov(X(0), CONTEXT);
                self.a.mov_imm(X(1), rel_code(*rel));
                self.address(X(2), x);
                self.address(X(3), y);
                self.call_status(typed_rt::compare_text_address());
                self.write_x(out(), X(1));
            }
            Op::CompareValue { rel, a, b } => {
                let (x, y) = (self.owned(*a), self.owned(*b));
                self.a.mov(X(0), CONTEXT);
                self.a.mov_imm(X(1), rel_code(*rel));
                self.address(X(2), x);
                self.address(X(3), y);
                self.call_status(typed_rt::compare_value_address());
                self.write_x(out(), X(1));
            }
            Op::MakeRecord { fields } => {
                self.build(None, fields, out());
            }
            Op::Field { record, index } => {
                let access = typed_rt::PartAccess::Field;
                self.part_owned(out(), *record, *index, access, typed_rt::field_address());
            }
            Op::FieldNumber { record, index } => {
                self.part_number(out(), *record, *index, typed_rt::PartAccess::Field);
            }
            Op::TakeField { record, index } => self.take_field(out(), *record, *index),
            Op::UpdateRecord {
                base,
                values,
                positions,
            } => self.update_record(out(), *base, values, positions),
            Op::MakeVariant { tag, values } if values.is_empty() => {
                // A case with no values holds no pointer: its tag byte and case tag, and
                // zero for the absent fields.
                let to = self.owned(out());
                self.a.mov_imm(T0, variant_word(*tag));
                self.a.str_x(T0, SP, to / 8 + TAG_WORD);
                self.a.str_x(XZR, SP, to / 8 + PAYLOAD_WORD);
            }
            Op::MakeVariant { tag, values } => {
                self.build(Some(*tag), values, out());
            }
            Op::TagIs { a, tag } => self.tag_is(out(), *a, *tag),
            Op::Payload { a, index } => {
                let access = typed_rt::PartAccess::Payload;
                self.part_owned(out(), *a, *index, access, typed_rt::payload_address());
            }
            Op::PayloadNumber { a, index } => {
                self.part_number(out(), *a, *index, typed_rt::PartAccess::Payload);
            }
            Op::DivideBy {
                a,
                inverse,
                shift,
                adds,
                remainder,
            } => {
                let x = self.read_x(*a, T0);
                let m = self.read_x(*inverse, T1);
                self.a.smulh(T2, x, m);
                if *adds {
                    self.a.add_lsl(T2, T2, x, 0);
                }
                if *shift > 0 {
                    self.a.asr(T2, T2, *shift);
                }
                // One more for a negative number: the shift rounds down. The sign has an
                // instruction of its own, which runs beside the multiplication; an `add`
                // that shifts takes two cycles after it.
                self.a.lsr(T3, x, 63);
                let r = match remainder {
                    None => {
                        let r = self.dst_x(out(), T2);
                        self.a.add_lsl(r, T2, T3, 0);
                        r
                    }
                    Some(d) => {
                        self.a.add_lsl(T2, T2, T3, 0);
                        let d = self.read_x(*d, T1);
                        let r = self.dst_x(out(), T3);
                        self.a.msub(r, T2, d, x);
                        r
                    }
                };
                self.write_x(out(), r);
            }
            &Op::EntryAt {
                first, index, size, ..
            } => self.entry_at(span, out(), first, index, size),
            Op::EntryNumber { map, entry } => self.entry_number(out(), *map, *entry),
            Op::EntrySet {
                map,
                entry,
                values,
                record,
            } => self.entry_set(out(), *map, *entry, values, *record),
            Op::Borrow { holder, part } => self.borrow(span, out(), *holder, *part),
            Op::ErrMade { a } => self.err_path(span, *a, typed_rt::err_made_address()),
            Op::ErrPassed { a } => self.err_path(span, *a, typed_rt::err_passed_address()),
            Op::FuncRef(func) => {
                let to = self.owned(out());
                self.a.mov(X(0), CONTEXT);
                self.a.mov_imm(X(1), *func as u64);
                self.address(X(2), to);
                self.call_status(typed_rt::func_ref_address());
            }
            Op::MakeClosure { index, captures } => {
                self.fill_area(captures);
                let to = self.owned(out());
                self.a.mov(X(0), CONTEXT);
                // A function value's own form has its definition's symbol.
                self.a.mov_imm(X(1), self.f.symbol as u64);
                self.a.mov_imm(X(2), *index as u64);
                self.address(X(3), self.frame.region);
                self.a.mov_imm(X(4), captures.len() as u64);
                self.address(X(5), to);
                self.call_status(typed_rt::make_closure_address());
            }
            Op::CallValue { f, args, lent } => self.call_value(span, out(), *f, args, *lent),
            Op::ElementUpdate {
                list,
                index,
                values,
                positions,
            } => self.update_element(out(), *list, *index, values, positions),
            Op::ListTakeAt { list, index } => self.list_take_at(span, out(), *list, *index),
            Op::ListPutAt { list, index, value } => {
                self.list_put_at(out(), *list, *index, *value);
            }
            Op::MapTakeAt { map, key, default } => {
                let slots = [*map, *key, *default, out()].map(|v| self.owned(v));
                self.call_with_slots(&slots, typed_rt::map_take_at_address());
            }
            Op::MapPutAt { map, key, value } => {
                let slots = [*map, *key, *value, out()].map(|v| self.owned(v));
                self.call_with_slots(&slots, typed_rt::map_put_at_address());
            }
        }
    }

    // The inline record and case instructions read and write the values of a record or a
    // case, and the instructions that copy or drop an owned value change its reference
    // count, inline, with plain loads and stores and with atomic instructions on the
    // counts, at the offsets in `value::layout`. What they rely on:
    //
    // 1. The payload word of a `Record` value, and of a `Variant` value with values, is
    //    the address of a `Thin<Value>` allocation (`crate::thin`, through
    //    `value::Fields`): its count at `THIN_COUNT`, then value `i` of the record or case
    //    at `THIN_DATA + i * SIZE`, each initialized (`Thin::new` writes all of them). A
    //    `Variant` without values has zero there. A `Text`'s payload word is the address
    //    of a `Thin<u8>` allocation, whose count is at `THIN_COUNT` too. A `List`'s is an
    //    `Items` allocation, whose count is at `LIST_COUNT`, or the static empty list,
    //    whose kind is `KIND_EMPTY` and whose count is never changed. Both counts are an
    //    `AtomicUsize` at offset 0 of the allocation, the only form `ldadd` and `ldxr`
    //    take. A `Map` and a `Func` (`thin::One`) go to the runtime.
    // 2. What the operand holds. `FieldNumber`, `Field`, `TakeField`, and `UpdateRecord`
    //    read a slot that holds a `Record`: the checker types the operand as a record (a
    //    nominal type over a record is the record itself), and `tir::verify` checks that
    //    it is an owned value. Field `index` exists: the checker resolves the field's name
    //    in the record's type, and every record of the type holds all its fields in
    //    declaration order (`vm::make_record`, and `vm::update_record` keeps the length).
    //    `PayloadNumber` and `Payload` read a slot that holds the case whose value they
    //    read: lowering reads a case's values only on the path where `TagIs` of the same
    //    value at the same path took the branch for that case (`pattern_tests` before
    //    `pattern_binds`, and `try_value`), and a case pattern has as many values as the
    //    case (the checker). A case with values has a pointer (`vm::make_variant` and
    //    `Value::variant` make one only for values). A field or value whose type is a
    //    number type, `Bool`, or `Unit` holds `Int`, `F64`, `Bool`, or `Unit`, the one tag
    //    of that type, so no tag is tested. In a debug build the code calls
    //    `rt_check_part`, which tests each of these through `Value`'s own interface.
    // 3. A reference is added (`count_up`) with `ldadd` and no ordering, as `Thin::clone`
    //    and `Items::clone` add one with `fetch_add(Relaxed)`, which the arm64 macOS
    //    target, whose CPUs all have the `lse` atomics, compiles to `ldadd` itself. An old
    //    count above `isize::MAX` calls `rt_count_overflow`, which stops the process, as
    //    `clone` does after its add.
    // 4. A reference is given up (`count_down`) only while the count is above 1, with an
    //    `ldxr` and `stlxr` loop that stores the count less one, a release store, as
    //    `Thin::drop` and `Items::drop` subtract one with `fetch_sub(Release)`. A count of
    //    1 means the slot holds the last reference, so no other thread can change the
    //    count: the code calls `rt_drop`, which drops the value in Rust (the drop of
    //    `Fields` that releases nested values, the subtraction, the `Acquire` fence, and the
    //    free). So the inline code never takes a count to zero and never frees memory,
    //    and every free runs the Rust code with its ordering. `ldxr` and `stlxr` work
    //    beside the `ldadd` and `ldaddl` of Rust code on the same word: any write to the
    //    word between them makes the `stlxr` fail, and the loop loads again.
    //    In a batch made after the program has a `spawn` (`Linker::lends`), both first
    //    test whether a thread has a loan of the value (`lent`), and an `stlxr` that fails
    //    goes to `rt_drop` too, which takes a loan when another thread changed the count.
    //    Code without the test is right beside loans (`crate::loan`).
    // 5. `TakeField` and `UpdateRecord` write the fields in place only when the count is
    //    1, and then only the one handle of the fields writes them (`Fields::get_mut`,
    //    which `vm::take_field` and `vm::update_record` use). The count is read with a
    //    plain load, not the `Acquire` load of `get_mut`, for the reason of rule 4 of the
    //    lists below: a count of 1 means the slot holds the only handle, no other thread
    //    can make one, and a handle another thread dropped did so with a `Release`
    //    decrement after its last read, which the load read, and the stores here depend
    //    on that load through a conditional branch. A count above 1 takes the runtime
    //    call. A number written to a field replaces a number: the checker gives the value
    //    the field's type, so the old value holds no pointer. An owned value's old value
    //    is swapped into the new value's slot and given up there, as `Drop` gives it up.
    //    `ElementUpdate` writes the numbers of a record that a list holds, when the list
    //    (rule 4 of the lists) and the record have a count of 1 each: then the list is
    //    the only handle of the record, and the frame the only holder of the list.
    // 6. The tag word of a number field (plan 102). A field whose type is an integer
    //    type, `F64`, or `Unit` (or a nominal type over one) holds a value with the one
    //    tag of that type in every record that reaches a function: the checker types
    //    every record literal and update, a generic function writes a field of type `T`
    //    with a boxed value of `T`, which has the tag of its type, `vm::call_extern`
    //    tests the result of every effect with `has_type` before the program reads it,
    //    which covers the records the host builds and those a replay reads from a trace,
    //    `gen` makes the arguments of a test by their types, and `json_parse` makes the
    //    cases of `Json` and no record. The one exception is inside a function:
    //    `TakeField` leaves `Unit` in the field it moves out, and lowering writes one for
    //    a number field too when its type is a nominal type (`lower::field` takes a
    //    field that `may_hold_list`, which a nominal type always may). Such a record is
    //    dead or has the field written again before its statement ends
    //    (`liveness::field_takes`), so it leaves no function with the `Unit`. So an
    //    `UpdateRecord` stores the number of an integer or `F64` field and not its tag
    //    word, unless a `TakeField` of the function has the field's index
    //    (`FnGen::taken_fields`): then it stores both, as it did. It stores nothing for a
    //    `Unit` field, which holds `Unit` either way. A `Bool` is in the tag word, which
    //    is always stored. In a debug build `rt_check_part` tests the old tag of each
    //    field whose tag is not stored.
    //
    // Every other case goes to the instruction's runtime function, which calls the
    // function the typed interpreter calls (`vm::field`, `vm::payload`, a clone, a drop).

    /// The base register and the byte offset of value `index` of the fields whose address
    /// is in `base`: `base` itself while the value's 16 bytes are within reach of the
    /// immediate forms of loads and stores, else `scratch`, after adding the part of the
    /// offset beyond that reach.
    fn element_at(&mut self, base: X, index: u16, scratch: X) -> (X, u32) {
        let offset = (layout::THIN_DATA + index as usize * layout::SIZE) as u32;
        if offset + layout::SIZE as u32 <= INDEX_LIMIT {
            return (base, offset);
        }
        self.a.add_imm_lsl12(scratch, base, offset >> 12);
        (scratch, offset & 0xfff)
    }

    /// `FieldNumber` or `PayloadNumber`, `access`, which defines `v`: the number, `Bool`,
    /// or `Unit` of field or value `index` of the record or case `a`, loaded from its
    /// fields (rules 1 and 2). No runtime call.
    fn part_number(&mut self, v: Val, a: Val, index: u16, access: typed_rt::PartAccess) {
        let at = self.owned(a);
        let kind = self.f.kind(v);
        let args = [
            Arg::Slot(at),
            Arg::Imm(access as u64),
            Arg::Imm(index as u64),
            Arg::Imm(typed_rt::number_tag(kind)),
        ];
        self.debug_check(typed_rt::check_part_address(), &args);
        if kind == Kind::Unit {
            return;
        }
        let fields = self.payload(a, T0);
        let (base, offset) = self.element_at(fields, index, T0);
        match kind {
            Kind::F64 => {
                let r = self.dst_d(v, F2);
                self.a.ldr_d(r, base, offset / 8 + PAYLOAD_WORD);
                self.write_d(v, r);
            }
            Kind::Bool => {
                let r = self.dst_x(v, T1);
                self.a.ldrb(r, base, offset + layout::BOOL as u32);
                self.write_x(v, r);
            }
            _ => {
                let r = self.dst_x(v, T1);
                self.a.ldr_x(r, base, offset / 8 + PAYLOAD_WORD);
                self.write_x(v, r);
            }
        }
    }

    /// `Field` or `Payload`, `access`, which defines `v`: a copy of field or value `index`
    /// of the record or case in `a`'s slot, its 16 bytes copied to `v`'s slot with a
    /// reference added inline (rule 3); a map or a function value goes to the runtime
    /// function at `address`.
    fn part_owned(
        &mut self,
        v: Val,
        a: Val,
        index: u16,
        access: typed_rt::PartAccess,
        address: u64,
    ) {
        let (at, to) = (self.owned(a), self.owned(v));
        let args = [
            Arg::Slot(at),
            Arg::Imm(access as u64),
            Arg::Imm(index as u64),
            Arg::Imm(typed_rt::ANY_TAG),
        ];
        self.debug_check(typed_rt::check_part_address(), &args);
        let slow = self.a.label();
        let fields = self.payload(a, T0);
        let (base, offset) = self.element_at(fields, index, T0);
        self.a.ldrb(T3, base, offset + layout::TAG as u32);
        self.a.ldr_x(T1, base, offset / 8 + TAG_WORD);
        self.a.ldr_x(T2, base, offset / 8 + PAYLOAD_WORD);
        self.count_up(slow);
        self.a.str_x(T1, SP, to / 8 + TAG_WORD);
        self.a.str_x(T2, SP, to / 8 + PAYLOAD_WORD);
        let args = vec![Arg::Slot(at), Arg::Imm(index as u64), Arg::Slot(to)];
        self.slow_call(slow, address, args);
        self.debug_check(typed_rt::check_count_address(), &[Arg::Slot(to)]);
    }

    /// `Borrow` of a field or a case value, which defines `v`: the 16 bytes of field or
    /// value `index` of the record or case `holder`, with no reference added (rules 1 and
    /// 2, and the borrow rule of `tir`): the holder keeps the value while `v` is read. No
    /// runtime call, for every tag.
    fn borrow_part(&mut self, v: Val, holder: Val, index: u16, access: typed_rt::PartAccess) {
        let at = self.owned(holder);
        let args = [
            Arg::Slot(at),
            Arg::Imm(access as u64),
            Arg::Imm(index as u64),
            Arg::Imm(typed_rt::ANY_TAG),
        ];
        self.debug_check(typed_rt::check_part_address(), &args);
        let fields = self.payload(holder, T0);
        let (base, offset) = self.element_at(fields, index, T0);
        self.define_borrowed(v, base, offset);
        self.check_borrowed(v);
    }

    /// `Borrow` at `span`, which defines borrowed value `v`: the part `part` of `holder`,
    /// with no reference added (the borrow rule of `tir`). A field or a case value is
    /// `borrow_part`. A value of a map is at the address that `Builtin::MapFind` gave,
    /// which `verify` checks is still that of the map's entry. An element of a list of kind
    /// `KIND_VALUES` inside it is its 16 bytes (rule 6 of the lists, without the
    /// `count_up`); any other list goes to `rt_borrow_index`, which stops the program for
    /// an index outside it and writes the element of a list of numbers as a value without a
    /// pointer.
    fn borrow(&mut self, span: crate::span::Span, v: Val, holder: Val, part: Part) {
        let index = match part {
            Part::Field(n) => return self.borrow_part(v, holder, n, typed_rt::PartAccess::Field),
            Part::Payload(n) => {
                return self.borrow_part(v, holder, n, typed_rt::PartAccess::Payload);
            }
            Part::Entry(at) => {
                let base = self.read_x(at, T0);
                self.define_borrowed(v, base, 0);
                return self.check_borrowed(v);
            }
            Part::Element(index) => index,
        };
        let (at, to) = (self.owned(holder), self.owned(v));
        let known = self.known();
        let tested = !(known.kind && known.inside);
        // In both copies: the runtime call of a `Borrow` is only for a list of numbers
        // and an index outside the list, since it adds no reference (`rt_borrow_index`).
        let paths = self.list_cold(tested, &known, holder, |g| ListSlow::Borrow {
            site: g.site(span, SiteKind::Index),
            list: at,
            index,
            out: to,
            dst: v,
        });
        let kept = self.kept(holder);
        let (base, len) = kept;
        let head = self.header(holder, &known, false, kept);
        let i = self.read_x(index, T2);
        let values = layout::KIND_VALUES;
        self.list_tests(paths, &known, head, values, false, Some(i), len);
        self.check_kept(holder, kept);
        let access = typed_rt::ListAccess::Get;
        self.check_list(holder, access, layout::KIND_VALUES, Some(i));
        let (element, offset) = self.value_at(head, base, i, T0);
        self.define_borrowed(v, element, offset);
        if let Some((_, back)) = paths {
            self.a.bind(back);
        }
        self.check_borrowed(v);
    }

    /// `EntryAt` at `span`, which defines `v`: the address `ENTRY_SIZE * index` bytes after
    /// `first`. One unsigned compare with `size` finds every index outside, negative ones
    /// too; `index` counts up to `size`, so none stops a program that lowering made.
    fn entry_at(&mut self, span: crate::span::Span, v: Val, first: Val, index: Val, size: Val) {
        let i = self.read_x(index, T2);
        let len = self.read_x(size, T1);
        self.a.cmp(i, len);
        let fail = self.a.label();
        let site = self.site(span, SiteKind::BytesIndex);
        self.cold.push((
            fail,
            Cold::StopWords {
                site,
                words: [i, len],
                early: 0,
            },
        ));
        self.a.b_cond(Cond::Hs, fail);
        let base = self.read_x(first, T0);
        let r = self.dst_x(v, T1);
        const { assert!(crate::map::ENTRY_SIZE == 5 * 8) };
        self.a.add_lsl(T2, i, i, 2);
        self.a.add_lsl(r, base, T2, 3);
        self.write_x(v, r);
    }

    /// `EntryNumber`, which defines `v`: the number at the address `entry`, that of the
    /// value of an entry of `map` (`Part::Entry`).
    fn entry_number(&mut self, v: Val, map: Val, entry: Val) {
        let kind = self.f.kind(v);
        self.check_entry(map, entry, typed_rt::WHOLE_ENTRY, kind);
        let base = self.read_x(entry, T0);
        match kind {
            Kind::F64 => {
                let r = self.dst_d(v, F2);
                self.a.ldr_d(r, base, PAYLOAD_WORD);
                self.write_d(v, r);
            }
            Kind::Bool => {
                let r = self.dst_x(v, T1);
                self.a.ldrb(r, base, layout::BOOL as u32);
                self.write_x(v, r);
            }
            _ => {
                let r = self.dst_x(v, T1);
                self.a.ldr_x(r, base, PAYLOAD_WORD);
                self.write_x(v, r);
            }
        }
    }

    /// `EntrySet`, which defines `v`: writes `values` at the address `entry`, or into the
    /// fields of the record there, unless the address is 0 or the map or the record has
    /// another reference. The allocation of a map starts with its count, as that of a
    /// record does (`thin::One`). The tag of an integer or an `F64` stays as it is (rule
    /// 6: a record that a map holds has every field). No runtime call.
    fn entry_set(&mut self, v: Val, map: Val, entry: Val, values: &[Val], record: bool) {
        for (i, &value) in values.iter().enumerate() {
            let field = if record {
                i as u64
            } else {
                typed_rt::WHOLE_ENTRY
            };
            self.check_entry(map, entry, field, self.f.kind(value));
        }
        let (shared, done) = (self.a.label(), self.a.label());
        let at = self.read_x(entry, T3);
        self.a.cbz(at, shared);
        let slot = self.owned(map);
        self.load_payload(T0, slot);
        self.unless_fields_unique(shared);
        let mut base = at;
        if record {
            self.a.ldr_x(T0, at, PAYLOAD_WORD);
            self.unless_fields_unique(shared);
            base = T0;
        }
        for (i, &value) in values.iter().enumerate() {
            let offset = if record {
                (layout::THIN_DATA + i * layout::SIZE) as u32
            } else {
                0
            };
            match self.f.kind(value) {
                Kind::F64 => {
                    let r = self.read_d(value, F0);
                    self.a.str_d(r, base, offset / 8 + PAYLOAD_WORD);
                }
                Kind::Bool => {
                    let r = self.read_x(value, T2);
                    self.a.movz(T1, layout::TAG_BOOL as u16, 0);
                    self.a.orr_lsl(T1, T1, r, BOOL_SHIFT);
                    self.a.str_x(T1, base, offset / 8 + TAG_WORD);
                }
                _ => {
                    let r = self.read_x(value, T2);
                    self.a.str_x(r, base, offset / 8 + PAYLOAD_WORD);
                }
            }
        }
        let r = self.dst_x(v, T1);
        self.a.movz(r, 1, 0);
        self.a.b(done);
        self.a.bind(shared);
        self.a.movz(r, 0, 0);
        self.a.bind(done);
        self.write_x(v, r);
    }

    /// In a debug build, calls `rt_check_entry` on the address `entry` in the map `map`,
    /// where the code reads or writes a number of `kind`: the value itself, or field
    /// `field` of the record there.
    fn check_entry(&mut self, map: Val, entry: Val, field: u64, kind: Kind) {
        if !cfg!(debug_assertions) {
            return;
        }
        let at = self.read_x(entry, T0);
        self.a.str_x(at, CONTEXT, OPERANDS);
        let args = [
            Arg::Slot(self.owned(map)),
            Arg::Operand,
            Arg::Imm(field),
            Arg::Imm(typed_rt::number_tag(kind)),
        ];
        self.debug_check(typed_rt::check_entry_address(), &args);
    }

    /// In a debug build, calls `rt_check_borrow` on borrowed value `v` and its holder, and
    /// on each borrowed holder up to the root: the holder still holds the value at the
    /// same address, and its count is at least 1. A root that is a parameter the function
    /// borrows, or a constant read in place, has no holder in the frame: `rt_check_lent`
    /// checks that its count is at least 1.
    fn check_borrowed(&mut self, mut v: Val) {
        if !cfg!(debug_assertions) {
            return;
        }
        while let Some((holder, part)) = self.views[v.0 as usize] {
            let (kind, index) = match part {
                Part::Element(_) => (typed_rt::BORROW_ELEMENT, 0),
                Part::Field(n) => (typed_rt::BORROW_FIELD, n),
                Part::Payload(n) => (typed_rt::BORROW_PAYLOAD, n),
                Part::Entry(_) => (typed_rt::BORROW_ENTRY, 0),
            };
            let args = [
                Arg::Slot(self.owned(v)),
                Arg::Slot(self.owned(holder)),
                Arg::Imm(kind),
                Arg::Imm(index as u64),
            ];
            self.debug_check(typed_rt::check_borrow_address(), &args);
            v = holder;
        }
        if self.in_borrowed_slot(v) {
            let args = [Arg::Slot(self.owned(v))];
            self.debug_check(typed_rt::check_lent_address(), &args);
        }
    }

    /// Branches to `slow` unless the fields whose address is in `T0` have one reference.
    /// Uses `T1`.
    fn unless_fields_unique(&mut self, slow: Label) {
        self.a.ldr_x(T1, T0, (layout::THIN_COUNT / 8) as u32);
        self.a.cmp_imm(T1, 1);
        self.a.b_cond(Cond::Ne, slow);
    }

    /// `TakeField`, which defines `v`: when the record in `record`'s slot has one
    /// reference, field `index` moves to `v`'s slot and `Unit` takes its place (rule 5);
    /// else `rt_take_field`, which copies it.
    fn take_field(&mut self, v: Val, record: Val, index: u16) {
        let (at, to) = (self.owned(record), self.owned(v));
        let slow = self.a.label();
        self.load_payload(T0, at);
        self.unless_fields_unique(slow);
        let args = [
            Arg::Slot(at),
            Arg::Imm(typed_rt::PartAccess::Write as u64),
            Arg::Imm(index as u64),
            Arg::Imm(typed_rt::ANY_TAG),
        ];
        self.debug_check(typed_rt::check_part_address(), &args);
        let (base, offset) = self.element_at(T0, index, T0);
        self.a.ldr_x(T1, base, offset / 8 + TAG_WORD);
        self.a.ldr_x(T2, base, offset / 8 + PAYLOAD_WORD);
        self.unit(base, offset);
        self.a.str_x(T1, SP, to / 8 + TAG_WORD);
        self.a.str_x(T2, SP, to / 8 + PAYLOAD_WORD);
        let args = vec![Arg::Slot(at), Arg::Imm(index as u64), Arg::Slot(to)];
        self.slow_call(slow, typed_rt::take_field_address(), args);
    }

    /// The runtime call of a record update: moves the values to the argument area and
    /// calls `rt_update_record` with update `update`'s positions, the record in the slot
    /// at `base`, and the result's slot at `out`. With `kept`, the call keeps every
    /// register, as in `list_slow`.
    fn update_slow(&mut self, update: u64, base: u32, values: &[Val], out: u32, kept: bool) {
        self.fill_area(values);
        let count = values.len() as u64;
        if kept {
            self.a.mov_imm(X(12), update);
            self.address(X(13), base);
            self.address(X(14), self.frame.region);
            self.a.mov_imm(X(15), count);
            self.address(X(17), out);
            self.kept_status(typed_rt::update_record_address());
            return;
        }
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), update);
        self.address(X(2), base);
        self.address(X(3), self.frame.region);
        self.a.mov_imm(X(4), count);
        self.address(X(5), out);
        self.call_status(typed_rt::update_record_address());
    }

    /// The index in the tables of the positions of an update.
    fn positions(&mut self, positions: &[u16]) -> u64 {
        let table = &mut self.tables.positions;
        table.push(positions.into());
        table_index(self.tables.batch, self.tables.part, table.len() - 1)
    }

    /// The tag that field `pos` of a record has before an update writes `value` there, for
    /// the check of a debug build: that of its type, which `store_numbers` relies on (rule
    /// 6), unless a `TakeField` may have left `Unit` there.
    fn old_tag(&self, value: Val, pos: u16) -> u64 {
        match self.f.kind(value) {
            Kind::Unit => layout::TAG_UNIT as u64,
            _ if self.taken_fields.contains(&pos) => typed_rt::ANY_TAG,
            Kind::Int(_) => layout::TAG_INT as u64,
            Kind::F64 => layout::TAG_F64 as u64,
            Kind::Bool => layout::TAG_BOOL as u64,
            Kind::Value => typed_rt::ANY_TAG,
        }
    }

    /// Writes each of `values` that is a number to its field of the record whose
    /// allocation is at `T0`, which has one reference. Uses `T1` to `T3`.
    fn store_numbers(&mut self, values: &[Val], positions: &[u16]) {
        for (&value, &pos) in values.iter().zip(positions) {
            let kind = self.f.kind(value);
            if kind == Kind::Value {
                continue;
            }
            // A `Unit` field holds `Unit` already (rule 6).
            if kind == Kind::Unit {
                continue;
            }
            let (base, offset) = self.element_at(T0, pos, T1);
            let tag_word = offset / 8 + TAG_WORD;
            let payload_word = offset / 8 + PAYLOAD_WORD;
            // The tag word of an integer or `F64` field is stored only where a
            // `TakeField` may have left `Unit` (rule 6).
            let tagged = self.taken_fields.contains(&pos);
            match kind {
                Kind::Int(_) => {
                    let r = self.read_x(value, T3);
                    if tagged {
                        self.a.movz(T2, layout::TAG_INT as u16, 0);
                        self.a.str_x(T2, base, tag_word);
                    }
                    self.a.str_x(r, base, payload_word);
                }
                Kind::F64 => {
                    let r = self.read_d(value, F0);
                    if tagged {
                        self.a.movz(T2, layout::TAG_F64 as u16, 0);
                        self.a.str_x(T2, base, tag_word);
                    }
                    self.a.str_d(r, base, payload_word);
                }
                Kind::Bool => {
                    let r = self.read_x(value, T3);
                    self.a.movz(T2, layout::TAG_BOOL as u16, 0);
                    self.a.orr_lsl(T2, T2, r, BOOL_SHIFT);
                    self.a.str_x(T2, base, tag_word);
                }
                Kind::Unit | Kind::Value => unreachable!("skipped above"),
            }
        }
    }

    /// `ElementUpdate`, which defines `v`: when the list has kind `KIND_VALUES` and one
    /// reference and the record at the index has one reference, each number is written to
    /// its field in place (rule 5) and the list moves to `v`'s slot; else
    /// `rt_update_element`. The slots of the frame hold only the list, as after a
    /// `ListSet`.
    fn update_element(&mut self, v: Val, list: Val, index: Val, values: &[Val], positions: &[u16]) {
        let (at, to) = (self.owned(list), self.owned(v));
        let update = self.positions(positions);
        let known = self.known();
        let slow = |_: &mut Self| ListSlow::Update {
            update,
            list: at,
            index,
            values: values.to_vec(),
            out: to,
        };
        // The count of the record is always tested.
        let Some(paths) = self.list_paths(true, &known, list, slow) else {
            return;
        };
        let (shared, back) = paths.expect("a test has a slow path");
        let kept = self.kept(list);
        let (base, len) = kept;
        let head = if at != to {
            Some(self.payload(list, T0))
        } else {
            self.header(list, &known, true, kept)
        };
        let i = self.read_x(index, T2);
        let kind = layout::KIND_VALUES;
        self.list_tests(paths, &known, head, kind, true, Some(i), len);
        self.check_kept(list, kept);
        self.check_list(list, typed_rt::ListAccess::Set, kind, Some(i));
        let (element, offset) = self.value_at(head, base, i, T1);
        self.a.ldr_x(T0, element, offset / 8 + PAYLOAD_WORD);
        self.unless_fields_unique(shared);
        if cfg!(debug_assertions) {
            let i = self.read_x(index, T2);
            self.a.str_x(i, CONTEXT, OPERANDS);
            for (&value, &pos) in values.iter().zip(positions) {
                let args = [
                    Arg::Slot(at),
                    Arg::Operand,
                    Arg::Imm(pos as u64),
                    Arg::Imm(self.old_tag(value, pos)),
                ];
                self.debug_check(typed_rt::check_element_address(), &args);
            }
        }
        self.store_numbers(values, positions);
        if at != to {
            let head = self.payload(list, T0);
            self.move_list(layout::TAG_LIST, head, at, to);
        }
        self.a.bind(back);
    }

    /// `UpdateRecord`, which defines `v`: when the record in `base`'s slot has one
    /// reference, each value is written to its field in place (rule 5), the record moves
    /// to `v`'s slot, and the old owned values are given up; else `rt_update_record`.
    fn update_record(&mut self, v: Val, base: Val, values: &[Val], positions: &[u16]) {
        let update = self.positions(positions);
        let (at, to) = (self.owned(base), self.owned(v));
        let kept = self.keeps_registers();
        if self.second {
            // The second copy of the blocks is kept short: the runtime call alone, which
            // is right for a record with one reference too (`list_paths`).
            self.update_slow(update, at, values, to, kept);
            return;
        }
        let (slow, back) = (self.a.label(), self.a.label());
        self.cold.push((
            slow,
            Cold::Update {
                update,
                base: at,
                values: values.to_vec(),
                out: to,
                back,
                kept,
            },
        ));
        self.load_payload(T0, at);
        self.unless_fields_unique(slow);
        for (&value, &pos) in values.iter().zip(positions) {
            let tag = self.old_tag(value, pos);
            let args = [
                Arg::Slot(at),
                Arg::Imm(typed_rt::PartAccess::Write as u64),
                Arg::Imm(pos as u64),
                Arg::Imm(tag),
            ];
            self.debug_check(typed_rt::check_part_address(), &args);
        }
        // The numbers first: they are read from their registers before any call.
        self.store_numbers(values, positions);
        // Each owned value changes place with the field's old value.
        let owned: Vec<(u32, u16)> = (values.iter().zip(positions))
            .filter(|(v, _)| self.f.kind(**v) == Kind::Value)
            .map(|(&v, &pos)| (self.owned(v), pos))
            .collect();
        for &(slot, pos) in &owned {
            let (base, offset) = self.element_at(T0, pos, T1);
            self.a.ldr_x(T2, base, offset / 8 + TAG_WORD);
            self.a.ldr_x(T3, base, offset / 8 + PAYLOAD_WORD);
            self.a.ldr_x(TARGET, SP, slot / 8 + TAG_WORD);
            self.a.ldr_x(X(17), SP, slot / 8 + PAYLOAD_WORD);
            self.a.str_x(TARGET, base, offset / 8 + TAG_WORD);
            self.a.str_x(X(17), base, offset / 8 + PAYLOAD_WORD);
            self.a.str_x(T2, SP, slot / 8 + TAG_WORD);
            self.a.str_x(T3, SP, slot / 8 + PAYLOAD_WORD);
        }
        // The tag word of a `Record` and the address are all of the value. When the
        // result has the record's own slot (`regs::owned_slots`), the slot holds both
        // already: the code above changed the record's allocation and never its slot.
        if at != to {
            self.a.movz(T1, layout::TAG_RECORD as u16, 0);
            self.a.str_x(T1, SP, to / 8 + TAG_WORD);
            self.a.str_x(T0, SP, to / 8 + PAYLOAD_WORD);
            self.unit(SP, at);
        }
        for &(slot, _) in &owned {
            self.debug_check(typed_rt::check_count_address(), &[Arg::Slot(slot)]);
            let drop = self.a.label();
            self.count_down(slot, drop);
            self.slow_call(drop, typed_rt::drop_address(), vec![Arg::Slot(slot)]);
        }
        self.a.bind(back);
    }

    /// Gives up the value in the owned slot at `sp + at` and writes `Unit` there.
    fn drop_slot(&mut self, at: u32) {
        self.debug_check(typed_rt::check_count_address(), &[Arg::Slot(at)]);
        let slow = self.a.label();
        self.count_down(at, slow);
        self.slow_call(slow, typed_rt::drop_address(), vec![Arg::Slot(at)]);
    }

    /// Gives up the value in the owned slot at `sp + at` and writes `Unit` there, inline
    /// (rule 4): nothing to give up for a value without a pointer, a case without values,
    /// and the empty list; one less on the count of a text, a record, a case with values,
    /// or a list, while that count is above 1. Branches to `slow` with nothing changed
    /// for the last reference, a map, and a function value. Uses `T0` to `T3`.
    fn count_down(&mut self, at: u32, slow: Label) {
        let (unit, sub, other, retry) = (
            self.a.label(),
            self.a.label(),
            self.a.label(),
            self.a.label(),
        );
        self.load_byte(T3, at + layout::TAG as u32);
        self.a.cmp_imm(T3, PLAIN_TAG as u32);
        self.a.b_cond(Cond::Ls, unit);
        self.a.ldr_x(T2, SP, at / 8 + PAYLOAD_WORD);
        self.a.cmp_imm(T3, layout::TAG_VARIANT as u32);
        self.a.b_cond(Cond::Lo, sub);
        self.a.b_cond(Cond::Ne, other);
        self.a.cbz(T2, unit);
        self.a.b(sub);
        self.a.bind(other);
        self.a.cmp_imm(T3, layout::TAG_LIST as u32);
        self.a.b_cond(Cond::Ne, slow);
        self.a.ldrb(T0, T2, layout::LIST_KIND as u32);
        self.a.cmp_imm(T0, layout::KIND_EMPTY as u32);
        self.a.b_cond(Cond::Eq, unit);
        self.a.bind(sub);
        if self.link.calls.lends {
            lent(self.a, slow);
        }
        self.a.bind(retry);
        self.a.ldxr(T0, T2);
        self.a.cmp_imm(T0, 1);
        self.a.b_cond(Cond::Eq, slow);
        self.a.sub_imm(T0, T0, 1);
        self.a.stlxr(T1, T0, T2);
        self.a
            .cbnz(T1, if self.link.calls.lends { slow } else { retry });
        self.a.bind(unit);
        self.unit(SP, at);
    }

    /// Adds a reference to the value whose tag byte is in `T3` and whose payload word is
    /// in `T2`, inline (rule 3): nothing for a value without a pointer, a case without
    /// values, and the empty list; one more on the count of a text, a record, a case with
    /// values, or a list. Branches to `slow` for a map or a function value, with nothing
    /// changed. Uses `T0` and `T3`, and keeps `T1` and `T2`.
    fn count_up(&mut self, slow: Label) {
        let (done, add, other) = (self.a.label(), self.a.label(), self.a.label());
        self.a.cmp_imm(T3, PLAIN_TAG as u32);
        self.a.b_cond(Cond::Ls, done);
        self.a.cmp_imm(T3, layout::TAG_VARIANT as u32);
        self.a.b_cond(Cond::Lo, add);
        self.a.b_cond(Cond::Ne, other);
        self.a.cbz(T2, done);
        self.a.b(add);
        self.a.bind(other);
        self.a.cmp_imm(T3, layout::TAG_LIST as u32);
        self.a.b_cond(Cond::Ne, slow);
        self.a.ldrb(T0, T2, layout::LIST_KIND as u32);
        self.a.cmp_imm(T0, layout::KIND_EMPTY as u32);
        self.a.b_cond(Cond::Eq, done);
        self.a.bind(add);
        if self.link.calls.lends {
            lent(self.a, slow);
        }
        self.a.movz(T0, 1, 0);
        self.a.ldadd(T0, T3, T2);
        self.a.cmp_imm(T3, 0);
        let overflow = self.overflow();
        self.a.b_cond(Cond::Lt, overflow);
        self.a.bind(done);
    }

    // The inline list instructions: `ListLen`, `ListGet`, `ListSet`, `ListPush`, `Index`,
    // `ListTakeAt`, and `ListPutAt` read and write a list's allocation (`crate::items`)
    // with plain loads and stores, at the offsets in `value::layout`. What they rely on,
    // all of it from `src/items.rs`:
    //
    // 1. The payload word of a `List` value is the address of its header: an allocation
    //    or the static `EMPTY`, both aligned to 8 and readable for `LIST_DATA` bytes. The
    //    owned slot the instruction reads holds a `List` value: the checker types the
    //    operand as a list and `tir::verify` checks that it is an owned value.
    // 2. The header holds the count at `LIST_COUNT`, the length at `LIST_LEN`, the
    //    capacity at `LIST_CAP`, and the kind byte at `LIST_KIND` (`Head`), for every
    //    kind. `EMPTY` has kind `KIND_EMPTY`, length 0, capacity 0, and a count of 1 that
    //    is never read or changed; it is never written. So the length is read inline for
    //    every list, and every other instruction tests the kind first: no flat kind is
    //    `KIND_EMPTY`, so the empty list always takes the runtime call, which allocates.
    // 3. A list of kind `KIND_INTS` or `KIND_F64S` holds its elements as 8-byte words
    //    from `LIST_DATA`, and one of kind `KIND_BOOLS` as bytes of 0 or 1; the first
    //    `len` elements are initialized and `len <= cap` (`Items::set_len`). So an index
    //    below the length, compared unsigned so that a negative index is above it, names
    //    an initialized element inside the allocation, and with `len < cap` slot `len`
    //    is inside it too.
    // 4. Only the one handle of an allocation whose count is 1 writes it (`is_unique`,
    //    the `Send` and `Sync` impls of `Items`). The count is read with a plain load,
    //    not the `Acquire` load `is_unique` uses. That is sound: a count of 1 means the
    //    slot holds the only handle, so no other thread holds one, and no other thread
    //    can make one, because a handle is made only by cloning an existing one. A
    //    handle that another thread dropped did so with a `Release` decrement after its
    //    last read of the elements, and the stores here depend through a conditional
    //    branch on the load that read that decrement's result, which arm64 orders after
    //    the load; so that thread's reads come before these stores. A count above 1
    //    takes the runtime call, whatever happens to the count after the load.
    // 5. A write in place keeps the kind and changes no element's type: the instruction
    //    writes a number of the kind the kind byte names (`verify` checks the operand's
    //    kind; the kind byte was tested), so `Items::write`'s match is not needed.
    // 6. A list of kind `KIND_VALUES` holds its elements as 16-byte `Value`s from
    //    `LIST_DATA`, element `i` at `LIST_DATA + i * layout::SIZE` (`Kind::size`, tied to
    //    `layout::SIZE` by a test in `items.rs`), aligned to 8 (`ALIGN` there); the first
    //    `len` are initialized values. `Index` copies element `i` and adds a reference
    //    with `count_up`, as `Items::get` clones it; a map or a function value takes the
    //    runtime call before anything is written. A list of owned values has kind
    //    `KIND_VALUES` or `KIND_EMPTY` (`Kind::of`); a list of numbers, which a generic
    //    function reads through `Index` too, has another kind and takes the runtime call.
    // 7. `ListTakeAt`, `ListPutAt`, and `ListSet` and `ListPush` of an owned value write
    //    a list of kind `KIND_VALUES` in place only when its count is 1 (rule 4); a
    //    shared list takes the runtime call, which copies it. A take moves element `i` to
    //    the result and writes `Unit` in its place, as `Items::take` does, and the list
    //    stays in its slot. Nothing reads that `Unit` before the put: lowering gives the
    //    take a list that no other place holds (`Dup` gives it its own reference). A put
    //    and a set change the new value with the element and give up the element's old
    //    value, `Unit` after a take, with `count_down`, as `Items::set` drops it. A push
    //    moves the value to slot `len`, which `len < cap` puts inside the allocation, and
    //    then adds one to the length, as `Items::push` does. The value's slot holds `Unit`
    //    after each of them.
    //
    // Every other case goes to the instruction's runtime function (`ListSlow`), which
    // calls the function the typed interpreter calls (`vm::list_item`, `vm::list_set`,
    // `vm::list_push`, `vm::list_take_at`, `vm::list_put_at`) and is right for every
    // kind. In a debug build the inline code calls `rt_check_list`, which tests what the
    // inline code found through `Items`' own interface and keeps every register.

    /// Whether the runtime call of the instruction being written keeps every register.
    fn keeps_registers(&self) -> bool {
        let (block, inst) = self.at;
        let known = self.facts.known(block, inst);
        regs::keeps_registers(self.f, &self.f.blocks[block].insts[inst].op, known)
    }

    /// The labels of the runtime call of a list instruction on `list` and of the code
    /// after it, when the instruction makes a test (`tested`): `slow`, out of line, writes
    /// the slot of a list the code keeps in registers (`held_to_slot`) and makes the call
    /// that `slow` builds; the runtime call comes back to the second label, after it
    /// tested the facts the code there relies on (`Again`). `None` when every test of the
    /// instruction is known to pass (`known`): it then has no slow path.
    fn list_cold(
        &mut self,
        tested: bool,
        known: &Known,
        list: Val,
        slow: impl FnOnce(&mut Self) -> ListSlow,
    ) -> Option<(Label, Label)> {
        if !tested {
            return None;
        }
        let slow = slow(self);
        let (label, back) = (self.a.label(), self.a.label());
        let held = self.held(list).map(|_| list);
        let kept = self.keeps_registers();
        let slot = self.slot_number(list);
        let reload = slot.map_or(Vec::new(), |slot| self.reloads(slot, self.at.0));
        let again = (!known.after.is_empty()).then(|| {
            let slot = self.owned(list);
            let a = &mut *self.a;
            Again {
                slot,
                facts: known.after.clone(),
                resume: *self.resume.entry(self.writing).or_insert_with(|| a.label()),
            }
        });
        self.cold.push((
            label,
            Cold::List {
                slow,
                back,
                held,
                again,
                kept,
                reload,
                early: 0,
            },
        ));
        Some((label, back))
    }

    /// The slow path of a list instruction on `list`, as `list_cold` makes it, for the
    /// instruction's inline code. `None` in the second copy of the blocks, where the
    /// instruction is its runtime call and nothing else, which is written here: that copy
    /// runs after a list was found with another kind than its instructions test for, so
    /// its inline code would seldom apply, and the call is right for every list
    /// (`list_slow`). The copy is then fewer words. Not for a `Borrow`, whose runtime
    /// call is not right for every list.
    fn list_paths(
        &mut self,
        tested: bool,
        known: &Known,
        list: Val,
        slow: impl FnOnce(&mut Self) -> ListSlow,
    ) -> Option<Option<(Label, Label)>> {
        if !self.second {
            return Some(self.list_cold(tested, known, list, slow));
        }
        let slow = slow(self);
        self.held_to_slot(list);
        let kept = self.keeps_registers();
        self.list_slow(slow, kept);
        None
    }

    /// The tests of a list instruction that are not known to pass (`known`), on the list
    /// at `head`: its element kind is `kind`, it has one reference when the instruction
    /// writes it (`write`), and the index in `i` is below its length, which is read from
    /// the header, or is in `len` when a loop keeps it in a register (`kept`). A test
    /// that fails branches to the slow path of `paths`. Uses `T1`.
    #[allow(clippy::too_many_arguments)]
    fn list_tests(
        &mut self,
        paths: Option<(Label, Label)>,
        known: &Known,
        head: Option<X>,
        kind: u8,
        write: bool,
        i: Option<X>,
        len: Option<X>,
    ) {
        let slow = |paths: Option<(Label, Label)>| paths.expect("a test has a slow path").0;
        let head = || head.expect("a test of the header has its address");
        if !known.kind {
            self.unless_list_kind(head(), kind, slow(paths));
        }
        if write && !known.unique {
            self.unless_list_unique(head(), slow(paths));
        }
        if let Some(i) = i
            && !known.inside
        {
            match len {
                Some(len) => self.unless_below(i, len, slow(paths)),
                None => self.unless_list_index(head(), i, slow(paths)),
            }
        }
    }

    /// Whether the code of a list instruction reads the header of its list: for a test
    /// of the kind, of the count when the instruction writes (`write`), or of the index
    /// when no register holds the length (`len`).
    fn reads_header(known: &Known, write: bool, index: bool, len: Option<X>) -> bool {
        !known.kind || write && !known.unique || index && !known.inside && len.is_none()
    }

    /// Branches to `slow` unless the list at `head` has element kind `kind`. Uses `T1`.
    fn unless_list_kind(&mut self, head: X, kind: u8, slow: Label) {
        self.a.ldrb(T1, head, layout::LIST_KIND as u32);
        self.a.cmp_imm(T1, kind as u32);
        self.a.b_cond(Cond::Ne, slow);
    }

    /// Branches to `slow` unless the list at `head` has one reference. Uses `T1`.
    fn unless_list_unique(&mut self, head: X, slow: Label) {
        self.a.ldr_x(T1, head, LIST_COUNT_WORD);
        self.a.cmp_imm(T1, 1);
        self.a.b_cond(Cond::Ne, slow);
    }

    /// Branches to `slow` unless the index in `i` is below the length of the list at
    /// `head`, compared unsigned. Uses `T1`.
    fn unless_list_index(&mut self, head: X, i: X, slow: Label) {
        // The measurement build of stage 2 leaves the compare out at a proved site.
        #[cfg(rift_stage2)]
        if crate::tir::prove::stage2::proved(self.frames.func, self.current) {
            return;
        }
        self.a.ldr_x(T1, head, LIST_LEN_WORD);
        self.unless_below(i, T1, slow);
    }

    /// Branches to `slow` unless the index in `i` is below the length in `len`, compared
    /// unsigned.
    fn unless_below(&mut self, i: X, len: X, slow: Label) {
        #[cfg(rift_stage2)]
        if crate::tir::prove::stage2::proved(self.frames.func, self.current) {
            return;
        }
        self.a.cmp(i, len);
        self.a.b_cond(Cond::Hs, slow);
    }

    /// The register that holds number `v`: its own, or `T3` or `F0` after loading it from
    /// its frame slot.
    fn number_loc(&mut self, v: Val) -> Loc {
        match self.loc(v) {
            Some(l @ (Loc::X(_) | Loc::D(_))) => l,
            Some(Loc::Slot(s)) if self.f.kind(v) == Kind::F64 => {
                self.a.ldr_d(F0, SP, s);
                Loc::D(F0.0)
            }
            Some(Loc::Slot(s)) => {
                self.a.ldr_x(T3, SP, s);
                Loc::X(T3.0)
            }
            other => unreachable!("a number in {other:?}"),
        }
    }

    /// In a debug build, calls `rt_check_list` on `list` for `access` with element kind
    /// `kind`, at the index in `index`; a failed check stops the run. The call keeps every
    /// register (`debug_check`).
    fn check_list(&mut self, list: Val, access: typed_rt::ListAccess, kind: u8, index: Option<X>) {
        if !cfg!(debug_assertions) {
            return;
        }
        let at = self.owned(list);
        let index = match index {
            Some(i) => {
                self.a.str_x(i, CONTEXT, OPERANDS);
                Arg::Operand
            }
            None => Arg::Imm(0),
        };
        let args = [
            Arg::Slot(at),
            Arg::Imm(access as u64),
            Arg::Imm(kind as u64),
            index,
        ];
        self.debug_check(typed_rt::check_list_address(), &args);
    }

    /// `ListLen` and `BytesLen`: the length word of the header, for a list of any kind
    /// (rule 2) and for a `Bytes`, which has the same header.
    fn list_len(&mut self, v: Val, list: Val) {
        self.check_list(list, typed_rt::ListAccess::Len, 0, None);
        let kept = self.kept(list);
        if let (_, Some(len)) = kept {
            // A loop keeps the length in a register.
            self.check_kept(list, kept);
            self.write_x(v, len);
            return;
        }
        let head = self.payload(list, T0);
        let r = self.dst_x(v, T1);
        self.a.ldr_x(r, head, LIST_LEN_WORD);
        self.write_x(v, r);
    }

    /// `ListGet` at `span`, which defines `v`: when the list has the kind of `v`'s values
    /// and the index is inside it, the element, loaded; else `rt_list_get`.
    fn list_get(&mut self, span: crate::span::Span, v: Val, list: Val, index: Val) {
        let at = self.owned(list);
        let kind = self.f.kind(v);
        let known = self.known();
        let tested = !(known.kind && known.inside);
        let slow = |g: &mut Self| ListSlow::Get {
            site: g.site(span, SiteKind::Index),
            list: at,
            index,
            dst: v,
        };
        let Some(paths) = self.list_paths(tested, &known, list, slow) else {
            return;
        };
        // The header is read only for what no register of a loop holds (`kept`).
        let kept = self.kept(list);
        let (base, len) = kept;
        let head = self.header(list, &known, false, kept);
        let i = self.read_x(index, T2);
        self.list_tests(paths, &known, head, flat_kind(kind), false, Some(i), len);
        self.check_list(list, typed_rt::ListAccess::Get, flat_kind(kind), Some(i));
        self.check_kept(list, kept);
        let data = self.elements(head, base, T0);
        match kind {
            Kind::F64 => {
                let r = self.dst_d(v, F2);
                self.a.ldr_d_scaled(r, data, i);
                self.write_d(v, r);
            }
            Kind::Bool => {
                let r = self.dst_x(v, T1);
                self.a.ldrb_indexed(r, data, i);
                self.write_x(v, r);
            }
            _ => {
                let r = self.dst_x(v, T1);
                self.a.ldr_x_scaled(r, data, i);
                self.write_x(v, r);
            }
        }
        if let Some((_, back)) = paths {
            self.a.bind(back);
        }
    }

    /// The register that holds the address of the first element of a list: `base`, when
    /// a loop keeps it, or `scratch` after adding `LIST_DATA` to the header's address.
    fn elements(&mut self, head: Option<X>, base: Option<X>, scratch: X) -> X {
        if let Some(base) = base {
            return base;
        }
        let head = head.expect("the header's address was loaded");
        self.a.add_imm(scratch, head, layout::LIST_DATA as u32);
        scratch
    }

    /// The register that holds the length of a list: `len`, when a loop keeps it, or
    /// `scratch` after loading it from the header at `head`.
    fn length(&mut self, head: Option<X>, len: Option<X>, scratch: X) -> X {
        len.unwrap_or_else(|| {
            let head = head.expect("the header's address was loaded");
            self.a.ldr_x(scratch, head, LIST_LEN_WORD);
            scratch
        })
    }

    /// `BytesGet` at `span`, which defines `v`: byte `index` of a `Bytes`, whose allocation
    /// has a list's header (`items::Bytes`): the empty value is the static header of
    /// length 0, so one unsigned compare with the length finds every index outside,
    /// negative ones too, and the kind byte needs no test. An index outside stops the
    /// program with the index and the length as the stop's operands.
    fn bytes_get(&mut self, span: crate::span::Span, v: Val, bytes: Val, index: Val) {
        let known = self.known();
        let kept = self.kept(bytes);
        let (base, len) = kept;
        let i = self.read_x(index, T2);
        // The measurement build of stage 2 leaves the compare out at a proved site.
        #[cfg(rift_stage2)]
        let checked = !crate::tir::prove::stage2::proved(self.frames.func, span);
        #[cfg(not(rift_stage2))]
        let checked = true;
        let checked = checked && !known.inside;
        // The header is read only for what no register of a loop holds (`kept`).
        let head = (base.is_none() || checked && len.is_none()).then(|| self.payload(bytes, T0));
        if checked {
            let site = self.site(span, SiteKind::BytesIndex);
            let len = self.length(head, len, T1);
            self.a.cmp(i, len);
            let fail = self.a.label();
            self.cold.push((
                fail,
                Cold::StopWords {
                    site,
                    words: [i, len],
                    early: 0,
                },
            ));
            self.a.b_cond(Cond::Hs, fail);
        }
        self.check_list(
            bytes,
            typed_rt::ListAccess::Get,
            layout::KIND_BYTES,
            Some(i),
        );
        self.check_kept(bytes, kept);
        let data = self.elements(head, base, T0);
        let r = self.dst_x(v, T1);
        self.a.ldrb_indexed(r, data, i);
        self.write_x(v, r);
    }

    /// `BytesRead` at `span`, which defines `v`: `width` bytes starting at `at` of a
    /// `Bytes`, most significant byte first when `big`. Checks `len >= width` and
    /// unsigned `at <= len - width` (which also rejects negative `at` and empty bytes),
    /// then loads directly and byte-swaps when `big`.
    fn bytes_read(
        &mut self,
        span: crate::span::Span,
        v: Val,
        bytes: Val,
        at: Val,
        width: crate::vm::Width,
        big: bool,
    ) {
        let site = self.site(span, SiteKind::BytesRead(width, big));
        let kept = self.kept(bytes);
        let (base, len) = kept;
        let head = (base.is_none() || len.is_none()).then(|| self.payload(bytes, T0));
        let i = self.read_x(at, T2);
        let len = self.length(head, len, T3);
        self.a.subs_imm(T1, len, width.bytes() as u32);
        let fail = self.a.label();
        self.cold.push((
            fail,
            Cold::StopWords {
                site,
                words: [i, len],
                early: 0,
            },
        ));
        self.a.b_cond(Cond::Lo, fail);
        self.a.cmp(i, T1);
        self.a.b_cond(Cond::Hi, fail);
        self.check_kept(bytes, kept);
        let data = self.elements(head, base, T0);
        let r = self.dst_x(v, T1);
        match width {
            crate::vm::Width::U16 => {
                self.a.ldrh_indexed(r, data, i);
                if big {
                    self.a.rev16_w(r, r);
                }
            }
            crate::vm::Width::U32 => {
                self.a.ldr_w_indexed(r, data, i);
                if big {
                    self.a.rev_w(r, r);
                }
            }
            crate::vm::Width::U64 => {
                self.a.ldr_x_indexed(r, data, i);
                if big {
                    self.a.rev(r, r);
                }
            }
        }
        self.write_x(v, r);
    }

    /// `BytesPush`, which defines `v`: as `list_push` of a number, for a `Bytes`, whose one
    /// kind is `KIND_BYTES`; else `rt_bytes_push`.
    fn bytes_push(&mut self, v: Val, bytes: Val, byte: Val) {
        let slow = |at, out| ListSlow::BytesPush {
            bytes: at,
            byte,
            out,
        };
        self.push(v, bytes, byte, layout::KIND_BYTES, slow);
    }

    /// `Index` at `span`, which defines `v`: when the list has kind `KIND_VALUES` and the
    /// index is inside it, a copy of the element, its 16 bytes copied to `v`'s slot with
    /// a reference added inline (rule 6); else `rt_index`, which also copies a map or a
    /// function value.
    fn list_index(&mut self, span: crate::span::Span, v: Val, list: Val, index: Val) {
        let (at, to) = (self.owned(list), self.owned(v));
        let known = self.known();
        // The copy of a map or a function value takes the slow path, whatever is known.
        let slow = |g: &mut Self| ListSlow::Index {
            site: g.site(span, SiteKind::Index),
            list: at,
            index,
            out: to,
        };
        let Some(paths) = self.list_paths(true, &known, list, slow) else {
            return;
        };
        let (slow, back) = paths.expect("the instruction has a slow path");
        let kept = self.kept(list);
        let (base, len) = kept;
        let head = self.header(list, &known, false, kept);
        let i = self.read_x(index, T2);
        let values = layout::KIND_VALUES;
        self.list_tests(paths, &known, head, values, false, Some(i), len);
        self.check_list(
            list,
            typed_rt::ListAccess::Get,
            layout::KIND_VALUES,
            Some(i),
        );
        self.check_kept(list, kept);
        let (element, offset) = self.value_at(head, base, i, T0);
        self.a.ldrb(T3, element, offset + layout::TAG as u32);
        self.a.ldr_x(T1, element, offset / 8 + TAG_WORD);
        self.a.ldr_x(T2, element, offset / 8 + PAYLOAD_WORD);
        self.count_up(slow);
        self.a.str_x(T1, SP, to / 8 + TAG_WORD);
        self.a.str_x(T2, SP, to / 8 + PAYLOAD_WORD);
        self.debug_check(typed_rt::check_count_address(), &[Arg::Slot(to)]);
        self.a.bind(back);
    }

    /// `ListTakeAt` at `span`, which defines `v`: when the list has kind `KIND_VALUES`, one
    /// reference, and the index inside it, the element moves to `v`'s slot and `Unit`
    /// takes its place (rule 7); the list stays in its slot. Else `rt_list_take_at`,
    /// which copies a shared list first.
    fn list_take_at(&mut self, span: crate::span::Span, v: Val, list: Val, index: Val) {
        let (at, to) = (self.owned(list), self.owned(v));
        let known = self.known();
        let tested = !(known.kind && known.unique && known.inside);
        let slow = |g: &mut Self| ListSlow::TakeAt {
            site: g.site(span, SiteKind::ListTakeAt),
            list: at,
            index,
            out: to,
        };
        let Some(paths) = self.list_paths(tested, &known, list, slow) else {
            return;
        };
        let kept = self.kept(list);
        let (base, len) = kept;
        let head = self.header(list, &known, true, kept);
        let i = self.read_x(index, T2);
        let values = layout::KIND_VALUES;
        self.list_tests(paths, &known, head, values, true, Some(i), len);
        self.check_list(
            list,
            typed_rt::ListAccess::Take,
            layout::KIND_VALUES,
            Some(i),
        );
        self.check_kept(list, kept);
        let (element, offset) = self.value_at(head, base, i, T0);
        self.a.ldr_x(T1, element, offset / 8 + TAG_WORD);
        self.a.ldr_x(T2, element, offset / 8 + PAYLOAD_WORD);
        self.unit(element, offset);
        self.a.str_x(T1, SP, to / 8 + TAG_WORD);
        self.a.str_x(T2, SP, to / 8 + PAYLOAD_WORD);
        if let Some((_, back)) = paths {
            self.a.bind(back);
        }
    }

    /// `ListPutAt`, which defines `v`: when the list has kind `KIND_VALUES`, one
    /// reference, and the index inside it, the value goes to the element in place, the
    /// list moves to `v`'s slot, and the element's old value, `Unit` after a take, is
    /// given up (rule 7). Else `rt_list_put_at`.
    fn list_put_at(&mut self, v: Val, list: Val, index: Val, value: Val) {
        let (at, to, slot) = (self.owned(list), self.owned(v), self.owned(value));
        let known = self.known();
        let tested = !(known.kind && known.unique && known.inside);
        let slow = |_: &mut Self| ListSlow::PutAt {
            list: at,
            index,
            value: slot,
            out: to,
        };
        let Some(paths) = self.list_paths(tested, &known, list, slow) else {
            return;
        };
        // The header is read only for what no register of a loop holds (`kept`), to move
        // the list to another slot, and to give up the element that was there.
        let kept = self.kept(list);
        let (base, len) = kept;
        let head = if at != to || !known.taken {
            Some(self.payload(list, T0))
        } else {
            self.header(list, &known, true, kept)
        };
        let i = self.read_x(index, T2);
        let values = layout::KIND_VALUES;
        self.list_tests(paths, &known, head, values, true, Some(i), len);
        self.check_kept(list, kept);
        if known.taken {
            // A put after a take at the same index value, with no write of the list
            // between (`facts.rs`): the element holds `Unit`, which owns nothing, so the
            // value moves over it and nothing is read, moved out, or given up.
            let access = typed_rt::ListAccess::PutTaken;
            self.check_list(list, access, layout::KIND_VALUES, Some(i));
            let (element, offset) = self.value_at(head, base, i, T1);
            self.a.ldr_x(TARGET, SP, slot / 8 + TAG_WORD);
            self.a.ldr_x(X(17), SP, slot / 8 + PAYLOAD_WORD);
            self.a.str_x(TARGET, element, offset / 8 + TAG_WORD);
            self.a.str_x(X(17), element, offset / 8 + PAYLOAD_WORD);
            self.unit(SP, slot);
            if at != to {
                let head = head.expect("a list that moves has its header's address");
                self.move_list(layout::TAG_LIST, head, at, to);
            }
        } else {
            self.check_list(
                list,
                typed_rt::ListAccess::Put,
                layout::KIND_VALUES,
                Some(i),
            );
            let head = head.expect("the old element is given up through the header");
            self.put_value(head, at, to, slot, i);
        }
        if let Some((_, back)) = paths {
            self.a.bind(back);
        }
    }

    /// Changes the owned value in the slot at `value` with element `i` of the list in the
    /// owned slot at `at`, whose header's address is in `head` and which has kind
    /// `KIND_VALUES` and one reference, then moves the list to the owned slot at `to` and
    /// gives up the element's old value, which is then in the slot at `value`, as `Drop`
    /// gives it up (rule 7).
    fn put_value(&mut self, head: X, at: u32, to: u32, value: u32, i: X) {
        self.a.add_lsl(T1, head, i, LIST_VALUE_SHIFT);
        self.a.ldr_x(T2, T1, LIST_VALUE_TAG_WORD);
        self.a.ldr_x(T3, T1, LIST_VALUE_PAYLOAD_WORD);
        self.a.ldr_x(TARGET, SP, value / 8 + TAG_WORD);
        self.a.ldr_x(X(17), SP, value / 8 + PAYLOAD_WORD);
        self.a.str_x(TARGET, T1, LIST_VALUE_TAG_WORD);
        self.a.str_x(X(17), T1, LIST_VALUE_PAYLOAD_WORD);
        self.a.str_x(T2, SP, value / 8 + TAG_WORD);
        self.a.str_x(T3, SP, value / 8 + PAYLOAD_WORD);
        self.move_list(layout::TAG_LIST, head, at, to);
        self.debug_check(typed_rt::check_count_address(), &[Arg::Slot(value)]);
        let drop = self.a.label();
        self.count_down(value, drop);
        self.slow_call(drop, typed_rt::drop_address(), vec![Arg::Slot(value)]);
    }

    /// Stores the number that `loc` holds at element `i` of the elements that start at
    /// `base`, as a list or a `Bytes` of kind `kind` holds it (rule 3).
    fn store_element(&mut self, kind: u8, loc: Loc, base: X, i: X) {
        match (kind, loc) {
            (layout::KIND_F64S, Loc::D(r)) => self.a.str_d_scaled(D(r), base, i),
            (layout::KIND_BOOLS | layout::KIND_BYTES, Loc::X(r)) => {
                self.a.strb_indexed(X(r), base, i);
            }
            (layout::KIND_INTS, Loc::X(r)) => self.a.str_x_scaled(X(r), base, i),
            (kind, loc) => unreachable!("an element of kind {kind} in {loc:?}"),
        }
    }

    /// `ListSet` at `span`, which defines `v`: when the list has the kind of `value`, one
    /// reference, and the index inside it, the element is stored in place and the list
    /// moves to `v`'s slot; else `rt_list_set`. An owned value goes to a list of
    /// `KIND_VALUES` as `ListPutAt` puts it (rule 7).
    fn list_set(&mut self, span: crate::span::Span, v: Val, list: Val, index: Val, value: Val) {
        let (at, to) = (self.owned(list), self.owned(v));
        let owned = self.f.kind(value) == Kind::Value;
        let kind = stored_kind(self.f, value);
        let known = self.known();
        let tested = !(known.kind && known.unique && known.inside);
        let slow = |g: &mut Self| ListSlow::Set {
            site: g.site(span, SiteKind::ListSet),
            list: at,
            index,
            value,
            out: to,
        };
        let Some(paths) = self.list_paths(tested, &known, list, slow) else {
            return;
        };
        // The header is read only for what no register of a loop holds (`kept`), and
        // to move the list to another slot. An owned element is put through the header.
        let (base, len) = self.kept(list);
        let kept = (base.filter(|_| !owned), len);
        let reads = owned || at != to || kept.0.is_none();
        let head =
            (reads || Self::reads_header(&known, true, true, len)).then(|| self.payload(list, T0));
        let i = self.read_x(index, T2);
        self.list_tests(paths, &known, head, kind, true, Some(i), len);
        self.check_list(list, typed_rt::ListAccess::Set, kind, Some(i));
        self.check_kept(list, kept);
        if owned {
            let head = head.expect("an owned element is put through the header");
            let slot = self.owned(value);
            self.put_value(head, at, to, slot, i);
        } else {
            let loc = self.number_loc(value);
            let data = self.elements(head, kept.0, T1);
            self.store_element(kind, loc, data, i);
            if at != to {
                let head = head.expect("a list that moves has its header's address");
                self.move_list(layout::TAG_LIST, head, at, to);
            }
        }
        if let Some((_, back)) = paths {
            self.a.bind(back);
        }
    }

    /// Moves the list in the owned slot at `at`, whose header's address is in `head`, to
    /// the owned slot at `to`, which holds `Unit`, and leaves `Unit` at `at`: the tag
    /// `tag`, that of a `List` or a `Bytes`, and the address are all of the value
    /// (`value::layout`). Uses `T1`.
    ///
    /// When the result has the list's own slot (`regs::owned_slots`), nothing is written:
    /// the inline code changed the list's allocation and never its slot, which holds the
    /// tag word of a `List` and the same address still.
    fn move_list(&mut self, tag: u8, head: X, at: u32, to: u32) {
        if at == to {
            return;
        }
        self.a.movz(T1, tag as u16, 0);
        self.a.str_x(T1, SP, to / 8 + TAG_WORD);
        self.a.str_x(head, SP, to / 8 + PAYLOAD_WORD);
        self.unit(SP, at);
    }

    /// `ListPush`, which defines `v`: when the list has the kind of `value`, one
    /// reference, and room for one more element, the element is stored at the length,
    /// the length goes up by one, and the list moves to `v`'s slot; else
    /// `rt_list_push`. An owned value moves from its slot to the element (rule 7).
    fn list_push(&mut self, v: Val, list: Val, value: Val) {
        let slow = |at, out| ListSlow::Push {
            list: at,
            value,
            out,
        };
        self.push(v, list, value, stored_kind(self.f, value), slow);
    }

    /// The address of the header of `list`, which an instruction reads or writes
    /// (`write`) at an index, when the registers `kept` that a loop keeps for the list
    /// do not hold all that the instruction needs. Uses `T0`.
    fn header(
        &mut self,
        list: Val,
        known: &Known,
        write: bool,
        (base, len): (Option<X>, Option<X>),
    ) -> Option<X> {
        let needed = base.is_none() || Self::reads_header(known, write, true, len);
        needed.then(|| self.payload(list, T0))
    }

    /// The address of element `i` of a list of values, in `scratch`, and the offset of the
    /// element from it: from `base`, the address of the elements that a loop keeps, or
    /// from the header at `head`.
    fn value_at(&mut self, head: Option<X>, base: Option<X>, i: X, scratch: X) -> (X, u32) {
        if let Some(base) = base {
            self.a.add_lsl(scratch, base, i, LIST_VALUE_SHIFT);
            return (scratch, 0);
        }
        let head = head.expect("the header's address was loaded");
        self.a.add_lsl(scratch, head, i, LIST_VALUE_SHIFT);
        (scratch, layout::LIST_DATA as u32)
    }

    /// The code of `list_push` and `bytes_push`: `value` goes to the end of the list or
    /// `Bytes` `list` of kind `kind`. `slow` makes the runtime call from the offsets of
    /// the slots of `list` and `v`.
    fn push(
        &mut self,
        v: Val,
        list: Val,
        value: Val,
        kind: u8,
        slow: impl FnOnce(u32, u32) -> ListSlow,
    ) {
        let (at, to) = (self.owned(list), self.owned(v));
        let owned = self.f.kind(value) == Kind::Value;
        let known = self.known();
        // The test of the room is made whatever is known.
        let Some(paths) = self.list_paths(true, &known, list, |_| slow(at, to)) else {
            return;
        };
        let (slow, back) = paths.expect("the instruction has a slow path");
        let kept = self.kept(list);
        if let (Some(base), _) = kept
            && known.kind
            && known.unique
            && !owned
            && at == to
        {
            // A loop keeps the address of the elements in a register, and the list is
            // known to have its kind and one reference: the capacity, and the length
            // when no register has it, are read from the header before the elements,
            // and the header's address is not loaded.
            const _: () = assert!(layout::LIST_DATA == 32);
            let (len, cap) = (
                layout::LIST_LEN as i32 - layout::LIST_DATA as i32,
                layout::LIST_CAP as i32 - layout::LIST_DATA as i32,
            );
            let count = kept.1.unwrap_or(T1);
            if kept.1.is_none() {
                self.a.ldur_x(count, base, len);
            }
            self.a.ldur_x(T2, base, cap);
            self.a.cmp(count, T2);
            self.a.b_cond(Cond::Hs, slow);
            self.check_list(list, typed_rt::ListAccess::Push, kind, None);
            self.check_kept(list, kept);
            let loc = self.number_loc(value);
            self.store_element(kind, loc, base, count);
            self.a.add_imm(count, count, 1);
            self.a.stur_x(count, base, len);
            self.a.bind(back);
            return;
        }
        let head = self.payload(list, T0);
        self.list_tests(paths, &known, Some(head), kind, true, None, None);
        let count = kept.1.unwrap_or(T1);
        if kept.1.is_none() {
            self.a.ldr_x(count, head, LIST_LEN_WORD);
        }
        self.a.ldr_x(T2, head, LIST_CAP_WORD);
        self.a.cmp(count, T2);
        self.a.b_cond(Cond::Hs, slow);
        self.check_list(list, typed_rt::ListAccess::Push, kind, None);
        self.check_kept(list, kept);
        if owned {
            let slot = self.owned(value);
            self.a.add_lsl(T2, head, count, LIST_VALUE_SHIFT);
            self.a.ldr_x(TARGET, SP, slot / 8 + TAG_WORD);
            self.a.ldr_x(X(17), SP, slot / 8 + PAYLOAD_WORD);
            self.a.str_x(TARGET, T2, LIST_VALUE_TAG_WORD);
            self.a.str_x(X(17), T2, LIST_VALUE_PAYLOAD_WORD);
            self.unit(SP, slot);
        } else {
            let loc = self.number_loc(value);
            self.a.add_imm(T2, head, layout::LIST_DATA as u32);
            self.store_element(kind, loc, T2, count);
        }
        // A register that a loop keeps the length in goes on holding it.
        self.a.add_imm(count, count, 1);
        self.a.str_x(count, head, LIST_LEN_WORD);
        let tag = match kind {
            layout::KIND_BYTES => layout::TAG_BYTES,
            _ => layout::TAG_LIST,
        };
        self.move_list(tag, head, at, to);
        self.a.bind(back);
    }
    /// Puts integer value `index` in `T0`, which the argument registers of a runtime
    /// call do not overwrite.
    fn index_in_t0(&mut self, index: Val) -> X {
        let i = self.read_x(index, T0);
        if i != T0 {
            self.a.mov(T0, i);
        }
        T0
    }

    /// Calls the runtime function at `address` with the context and the addresses of the
    /// 16-byte slots at `slots`, and stops when it returns a status other than 0.
    fn call_with_slots(&mut self, slots: &[u32], address: u64) {
        self.a.mov(X(0), CONTEXT);
        for (i, &at) in slots.iter().enumerate() {
            self.address(X(1 + i as u8), at);
        }
        self.call_status(address);
    }

    /// A call at `span` of the function value `f` with `args`, which defines `v`. Every
    /// argument and the result is an owned value. Checks the nesting first, as
    /// `Op::Call` does, then moves the arguments to the argument area and asks
    /// `rt_value_target` for the target's value entry. A value entry is called with the
    /// area in `x0`, the function value's slot in `x1`, whether the call only borrows it
    /// in `x2`, and the result's slot in `x8`, with one call fewer left while it runs; a
    /// prelude function the runtime implements runs in `rt_value_extern`, out of line.
    /// The function value stays in its slot while a target reads its captures there, so
    /// a call that takes it gives it up after. A value entry that took it left `Unit`.
    fn call_value(&mut self, span: crate::span::Span, v: Val, f: Val, args: &[Val], lent: bool) {
        let nesting = self.stop_at(span, SiteKind::Nesting, Vec::new());
        self.a.cbz(CALLS, nesting);
        self.fill_area(args);
        let (from, to) = (self.owned(f), self.owned(v));
        self.a.mov(X(0), CONTEXT);
        self.address(X(1), from);
        self.call_status(typed_rt::value_target_address());
        let site = self.site(span, SiteKind::CallValue);
        let (prelude, back) = (self.a.label(), self.a.label());
        self.cold.push((
            prelude,
            Cold::ValueExtern {
                site,
                f: from,
                count: args.len() as u64,
                out: to,
                back,
            },
        ));
        self.a.cbz(X(1), prelude);
        self.a.mov(TARGET, X(1));
        self.address(X(0), self.frame.region);
        self.address(X(1), from);
        self.a.mov_imm(X(2), lent as u64);
        self.address(RESULT, to);
        self.a.sub_imm(CALLS, CALLS, 1);
        self.a.blr(TARGET);
        self.a.add_imm(CALLS, CALLS, 1);
        let frame = self.site(span, SiteKind::Frame);
        let unwind = self.a.label();
        self.cold.push((unwind, Cold::Frame { site: frame }));
        self.a.cbnz(STOP, unwind);
        self.a.bind(back);
        if !lent {
            self.drop_slot(from);
        }
    }

    /// A record of `values`, or the case `tag` of them, built by a runtime function, which
    /// defines `v`. The function takes the values from slots that follow each other: their
    /// own when those do, else the argument area.
    fn build(&mut self, tag: Option<u16>, values: &[Val], v: Val) {
        let from = match first_in_order(self.asg, values) {
            Some(first) => self.frame.owned_slot(first),
            None => {
                self.fill_area(values);
                self.frame.region
            }
        };
        // The function for two values takes no count.
        let (address, counted) = match (tag, values.len()) {
            (None, _) => (typed_rt::make_record_address(), true),
            (Some(_), 2) => (typed_rt::make_pair_address(), false),
            (Some(_), _) => (typed_rt::make_variant_address(), true),
        };
        self.a.mov(X(0), CONTEXT);
        let mut next = 1;
        if let Some(tag) = tag {
            self.a.mov_imm(X(next), tag as u64);
            next += 1;
        }
        self.address(X(next), from);
        next += 1;
        if counted {
            self.a.mov_imm(X(next), values.len() as u64);
            next += 1;
        }
        self.result_address(X(next), v);
        self.call_status(address);
    }

    /// Puts the address where the instruction being written puts its owned result `v` in
    /// `rd`: the caller's slot when the block returns `v` next, else the slot of `v`.
    fn result_address(&mut self, rd: X, v: Val) {
        if self.returned_in_place(self.at.0) == Some(v) {
            let at = self
                .frame
                .result
                .expect("the function returns an owned value");
            self.a.ldr_x(rd, SP, at / 8);
        } else {
            let to = self.owned(v);
            self.address(rd, to);
        }
    }

    /// The owned value that block `bi` returns, when its last instruction writes it to the
    /// caller's slot, which holds `Unit` until then. When the instruction stops the
    /// program, the caller drops what is there with its own slots.
    fn returned_in_place(&self, bi: usize) -> Option<Val> {
        let block = &self.f.blocks[bi];
        let (End::Return(v), Some(last)) = (&block.end, block.insts.last()) else {
            return None;
        };
        let writes = match &last.op {
            Op::Call { .. } | Op::MakeRecord { .. } => true,
            Op::MakeVariant { values, .. } => !values.is_empty(),
            _ => false,
        };
        (writes && last.dst == Some(*v) && self.f.kind(*v) == Kind::Value).then_some(*v)
    }

    /// Whether the case `a` has tag `tag`, inline. The type of `a` is a union, so it holds
    /// a `Variant`, which a debug build checks, and its case tag alone decides.
    fn tag_is(&mut self, v: Val, a: Val, tag: u16) {
        let word = self.case_tag(a);
        self.tag_flags(word, tag);
        let r = self.dst_x(v, T2);
        self.a.cset(r, Cond::Eq);
        self.write_x(v, r);
    }

    /// The register that holds the case tag of `a`: its own when the code keeps one
    /// (`regs::Held`), else `T0`, loaded from the slot.
    fn case_tag(&mut self, a: Val) -> X {
        let at = self.owned(a);
        self.debug_check(typed_rt::check_case_address(), &[Arg::Slot(at)]);
        if let Some(Held { tag: Some(t), .. }) = self.held(a) {
            return X(t);
        }
        self.load_half(T0, at + layout::VARIANT_TAG as u32);
        T0
    }

    /// The test that holds when the case tag in `word` is `tag`. Uses `T1`.
    fn compare_tag(&mut self, word: X, tag: u16) -> Test {
        if tag == 0 {
            return Test::Zero(word);
        }
        self.tag_flags(word, tag);
        Test::Flags(Cond::Eq, self.a.position())
    }

    /// Sets the flags of a comparison of the case tag in `word` with `tag`. Uses `T1`.
    fn tag_flags(&mut self, word: X, tag: u16) {
        if u32::from(tag) < 4096 {
            self.a.cmp_imm(word, u32::from(tag));
        } else {
            self.a.mov_imm(T1, u64::from(tag));
            self.a.cmp(word, T1);
        }
    }

    /// `ErrMade` or `ErrPassed` at `span` on the `Err` in `a`'s slot, through the runtime
    /// function at `address`.
    fn err_path(&mut self, span: crate::span::Span, a: Val, address: u64) {
        let site = self.site(span, SiteKind::ErrPath);
        let at = self.owned(a);
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        self.address(X(2), at);
        self.call_status(address);
    }

    /// Calls the runtime function at `address`, whose arguments are in place, and stops
    /// when it returns a status in `x0` other than 0.
    fn call_status(&mut self, address: u64) {
        self.call_runtime_status(address);
        let stopped = self.stopped();
        self.a.cbnz(X(0), stopped);
    }

    /// The call of the runtime function at `address`, whose status is in `x0` after it.
    fn call_runtime_status(&mut self, address: u64) {
        self.a.mov_imm(TARGET, address);
        self.a.blr(TARGET);
    }

    /// Puts `values` in the argument area, in order: each owned value moves there, and
    /// each number, `Bool`, and `Unit` is boxed there.
    fn fill_area(&mut self, values: &[Val]) {
        self.fill_area_lent(values, Borrows::NONE);
    }

    /// `fill_area`, with a copy of each value at a position of `lent`, which its place
    /// keeps: a reference is added to it, as `Dup` adds one.
    fn fill_area_lent(&mut self, values: &[Val], lent: Borrows) {
        debug_assert!(values.len() <= self.frame.area as usize);
        for (i, &v) in values.iter().enumerate() {
            let at = self.frame.slot(i as u32);
            if self.f.kind(v) == Kind::Value {
                let from = self.owned(v);
                if lent.has(i) {
                    self.dup_value(from, at);
                } else {
                    self.take_value((SP, from), (SP, at));
                }
            } else {
                self.box_value(v, at);
            }
        }
    }

    /// Writes a second reference to the value in the slot at `sp + from` to the slot at
    /// `sp + to`: the count changes inline (`count_up`), and a map or a function value goes
    /// to `rt_dup`.
    fn dup_value(&mut self, from: u32, to: u32) {
        self.debug_check(typed_rt::check_count_address(), &[Arg::Slot(from)]);
        let slow = self.a.label();
        self.load_byte(T3, from + layout::TAG as u32);
        self.a.ldr_x(T1, SP, from / 8 + TAG_WORD);
        self.a.ldr_x(T2, SP, from / 8 + PAYLOAD_WORD);
        self.count_up(slow);
        self.a.str_x(T1, SP, to / 8 + TAG_WORD);
        self.a.str_x(T2, SP, to / 8 + PAYLOAD_WORD);
        let args = vec![Arg::Slot(from), Arg::Slot(to)];
        self.slow_call(slow, typed_rt::dup_address(), args);
    }

    /// A call at `site` of the built-in whose entry is `entry` (see the entries in
    /// `typed_rt`), with `args`, that defines `v`: the context in `x0` and the site in
    /// `x1`, then each argument where the calling convention puts the next one, a number
    /// in a register and an owned value as the address of its slot, which the built-in
    /// reads there or takes, and an owned result's slot after them. A number or `Bool`
    /// result comes back in `x1`.
    fn call_entry(&mut self, site: u64, entry: typed_rt::Entry, args: &[Val], v: Val) {
        debug_assert!(
            args.len() == entry.params.len()
                && (args.iter().zip(entry.params)).all(|(&a, p)| match p {
                    vm::Param::I64 => matches!(self.f.kind(a), Kind::Int(_)),
                    vm::Param::F64 => self.f.kind(a) == Kind::F64,
                    vm::Param::Read | vm::Param::Take => self.f.kind(a) == Kind::Value,
                }),
            "the arguments of a built-in call do not match its entry"
        );
        let mut kinds = vec![Kind::Int(IntKind::I64); 2];
        kinds.extend(args.iter().map(|&a| self.f.kind(a)));
        let regs: Vec<Option<Loc>> = args::places(&kinds).into_iter().map(arg_loc).collect();
        assert!(
            regs.iter().all(|r| !matches!(r, Some(Loc::Slot(_)))),
            "an entry takes its arguments in registers"
        );
        let mut moves = Vec::new();
        let mut addresses = Vec::new();
        for (&a, &reg) in args.iter().zip(&regs[2..]) {
            match (reg, self.loc(a)) {
                (Some(Loc::X(r)), Some(Loc::Owned(_) | Loc::Borrowed(_))) => {
                    addresses.push((X(r), self.owned(a)));
                }
                (Some(reg), Some(place)) => moves.push((place, reg)),
                other => unreachable!("a built-in's argument {a} is at {other:?}"),
            }
        }
        regs::emit_all(self.a, &moves);
        // After the moves, which may read the registers these write.
        for (r, at) in addresses {
            self.address(r, at);
        }
        if entry.ret == Kind::Value {
            let next = regs.iter().filter(|r| matches!(r, Some(Loc::X(_)))).count();
            let to = self.owned(v);
            self.address(X(next as u8), to);
        }
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        if entry.charges_steps {
            self.a.str_x(STEPS, CONTEXT, STEPS_LEFT);
            self.call_runtime_status(entry.address);
            self.a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
            let stopped = self.stopped();
            self.a.cbnz(X(0), stopped);
        } else {
            self.call_status(entry.address);
        }
        match entry.ret {
            Kind::Value => {}
            Kind::F64 => {
                self.a.fmov_from_x(F0, X(1));
                self.write_d(v, F0);
            }
            _ => self.write_x(v, X(1)),
        }
    }

    /// A call at `site` of a prelude function through `rt_extern`, with `args`, that
    /// defines `v`: a function with effects, or a built-in without an entry of its own.
    /// The arguments at the positions of `lent`, which the built-in only reads, are copied
    /// to the area, and `rt_extern` gives the copies up. A result the form holds as a
    /// number comes back as a `Value` in the area's first slot, which the call has
    /// emptied, and is unboxed from there. A call of a function with `effects` may wait
    /// in a slow effect, which gives back the steps left, as `wait` does: `x20` goes to
    /// the context around the call.
    fn call_extern(&mut self, site: u64, args: &[Val], lent: Borrows, v: Val, effects: bool) {
        self.fill_area_lent(args, lent);
        let kind = self.f.kind(v);
        let to = match kind {
            Kind::Value => self.owned(v),
            _ => self.frame.slot(0),
        };
        if effects {
            self.a.str_x(STEPS, CONTEXT, STEPS_LEFT);
        }
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        self.address(X(2), self.frame.region);
        self.a.mov_imm(X(3), args.len() as u64);
        self.address(X(4), to);
        self.call_runtime_status(typed_rt::extern_address());
        if effects {
            self.a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
        }
        let stopped = self.stopped();
        self.a.cbnz(X(0), stopped);
        if kind != Kind::Value {
            self.unbox_value(to, v, kind);
        }
    }

    /// Writes number, `Bool`, or `Unit` value `v` as a `Value` to the 16-byte slot at
    /// `sp + to`, which holds `Unit`.
    fn box_value(&mut self, v: Val, to: u32) {
        let tag_word = to / 8 + TAG_WORD;
        match self.f.kind(v) {
            Kind::Int(_) => {
                let r = self.read_x(v, T1);
                self.a.movz(T0, layout::TAG_INT as u16, 0);
                self.a.str_x(T0, SP, tag_word);
                self.a.str_x(r, SP, to / 8 + PAYLOAD_WORD);
            }
            Kind::F64 => {
                let r = self.read_d(v, F0);
                self.a.movz(T0, layout::TAG_F64 as u16, 0);
                self.a.str_x(T0, SP, tag_word);
                self.a.str_d(r, SP, to / 8 + PAYLOAD_WORD);
            }
            Kind::Bool => {
                let r = self.read_x(v, T1);
                self.a.movz(T0, layout::TAG_BOOL as u16, 0);
                self.a.orr_lsl(T0, T0, r, BOOL_SHIFT);
                self.a.str_x(T0, SP, tag_word);
            }
            Kind::Unit => self.unit(SP, to),
            Kind::Value => unreachable!("`verify` rejects a box of an owned value"),
        }
    }

    /// Defines `v` of kind `kind` as the number, `Bool`, or `Unit` that the `Value` in the
    /// 16-byte slot at `sp + from` holds, and writes `Unit` there. A number holds no
    /// pointer, so nothing is dropped.
    fn unbox_value(&mut self, from: u32, v: Val, kind: Kind) {
        match kind {
            Kind::Int(_) => {
                let r = self.dst_x(v, T2);
                self.a.ldr_x(r, SP, from / 8 + PAYLOAD_WORD);
                self.write_x(v, r);
            }
            Kind::F64 => {
                let r = self.dst_d(v, F2);
                self.a.ldr_d(r, SP, from / 8 + PAYLOAD_WORD);
                self.write_d(v, r);
            }
            Kind::Bool => {
                let r = self.dst_x(v, T2);
                self.load_byte(r, from + layout::BOOL as u32);
                self.write_x(v, r);
            }
            Kind::Unit => {}
            Kind::Value => unreachable!("`verify` rejects an unbox to an owned value"),
        }
        self.unit(SP, from);
    }

    /// `v = a op b` on `I32`, `U8`, `U32`, or `U64`, held as `fits` states. Branches to
    /// `fail`, with nothing written, where the typed interpreter stops (`vm::int_arith`).
    /// The result goes to `T2` first, so a value's register keeps its value on that
    /// branch.
    ///
    /// `I32`, `U8`, and `U32` compute in 64 bits, where no operation on two values of the
    /// kind overflows, and the result fits in the kind when it equals its own low bits
    /// widened as the kind is (`cmp_extended`). `U64` tests the carry of `adds` and
    /// `subs` and the high half of the product.
    /// `+`, `-`, or `*` on two integers of `kind`, keeping the low bits of the result in
    /// the form of the kind: the `_wrapping` functions of the prelude, and an
    /// instruction whose overflow site is proved (plan 097), which then has the result
    /// of the checked instruction.
    fn wrapping(&mut self, kind: IntKind, op: Arith, v: Val, a: Val, b: Val) {
        let x = self.read_x(a, T0);
        let y = self.read_x(b, T1);
        let r = self.dst_x(v, T2);
        // The 32-bit forms write zeros above bit 31 themselves.
        match (op, kind == IntKind::U32) {
            (Arith::Add, true) => self.a.add_w(r, x, y),
            (Arith::Sub, true) => self.a.sub_w(r, x, y),
            (Arith::Mul, true) => self.a.mul_w(r, x, y),
            (Arith::Add, false) => self.a.adds(r, x, y),
            (Arith::Sub, false) => self.a.subs(r, x, y),
            (Arith::Mul, false) => self.a.mul(r, x, y),
            (Arith::Div | Arith::Rem, _) => unreachable!("no wrapping division"),
        }
        if kind != IntKind::U32 {
            self.narrow(kind, r);
        }
        self.write_x(v, r);
    }

    /// `IntArith` with every check proved (plan 097): the instruction alone. A sum, a
    /// difference, and a product are the wrapping ones, and a quotient of a signed kind
    /// is put in the form of the kind, so the value is an integer of the kind even if
    /// the proof were wrong, as `tir::run::int_arith_proved` has it; `sdiv` and `udiv` give 0
    /// for a divisor of zero and do not trap.
    fn int_arith_proved(&mut self, kind: IntKind, op: Arith, v: Val, a: Val, b: Val) {
        if !matches!(op, Arith::Div | Arith::Rem) {
            return self.wrapping(kind, op, v, a, b);
        }
        let x = self.read_x(a, T0);
        let y = self.read_x(b, T1);
        let r = self.dst_x(v, T2);
        // The quotient goes to a register that holds neither operand: the remainder
        // reads both after it.
        let q = if op == Arith::Rem { T2 } else { r };
        if kind.signed() {
            self.a.sdiv(q, x, y);
        } else {
            self.a.udiv(q, x, y);
        }
        if op == Arith::Rem {
            self.a.msub(r, q, y, x);
        } else if kind.signed() {
            self.narrow(kind, r);
        }
        self.write_x(v, r);
    }

    /// For positive d between 2^s and 2^(s+1), m = ceil(2^(64+s)/d)
    /// fits in 64 bits and has its top bit set. Replacing 1/d by m/2^(64+s)
    /// adds less than 1/2^(s+1) to the magnitude of any signed quotient.
    /// This is less than 1/d. Thus floor is exact for positive inputs.
    /// For a negative input add one, even at exact multiples since d is
    /// not a power of two. Signed high multiply sees m - 2^64.
    fn constant_remainder(&mut self, v: Val, a: Val, b: Val, d: u64) -> bool {
        let shift = d.ilog2();
        let m = (1u128 << (64 + shift)).div_ceil(u128::from(d)) as u64;
        // Limit this sequence to nine instructions with register operands.
        // mov_imm emits one instruction per nonzero halfword.
        if (0..4).all(|i| (m >> (16 * i)) as u16 != 0) {
            return false;
        }
        let x = self.read_x(a, T0);
        let y = self.read_x(b, T1);
        self.a.mov_imm(T2, m);
        self.a.smulh(T2, x, T2);
        self.a.add_lsl(T2, T2, x, 0);
        self.a.asr(T2, T2, shift);
        self.a.lsr(T3, x, 63);
        self.a.add_lsl(T2, T2, T3, 0);
        let r = self.dst_x(v, T3);
        self.a.msub(r, T2, y, x);
        self.write_x(v, r);
        true
    }

    /// `IntArith` of a kind other than `I64`, with its checks but the ones of `skip`: a
    /// division with one of its two checks proved.
    #[allow(clippy::too_many_arguments)]
    fn int_arith(
        &mut self,
        kind: IntKind,
        op: Arith,
        v: Val,
        a: Val,
        b: Val,
        fail: Label,
        skip: Proved,
    ) {
        let x = self.read_x(a, T0);
        let y = self.read_x(b, T1);
        let narrow = match kind {
            IntKind::I32 => Some(Extend::Sxtw),
            IntKind::U8 => Some(Extend::Uxtb),
            IntKind::U32 => Some(Extend::Uxtw),
            IntKind::U64 => None,
            IntKind::I64 => unreachable!("`num::i64_bin` computes `I64` arithmetic"),
        };
        let signed = kind == IntKind::I32;
        let a = &mut *self.a;
        match op {
            Arith::Add => a.adds(T2, x, y),
            Arith::Sub => a.subs(T2, x, y),
            Arith::Mul => {
                if narrow.is_none() {
                    a.umulh(T3, x, y);
                    a.cbnz(T3, fail);
                }
                a.mul(T2, x, y);
            }
            Arith::Div | Arith::Rem => {
                if !skip.zero {
                    a.cbz(y, fail);
                }
                if signed {
                    a.sdiv(T2, x, y);
                } else {
                    a.udiv(T2, x, y);
                }
            }
        }
        match (op, narrow) {
            // An unsigned quotient is never larger than the dividend.
            (Arith::Div | Arith::Rem, _) if !signed => {}
            // The quotient's check is proved: the quotient in the form of the kind.
            (Arith::Div | Arith::Rem, Some(_)) if skip.overflow => {
                if op == Arith::Div {
                    a.sxtw(T2, T2);
                }
            }
            // The only signed quotient that does not fit is the smallest `I32` by -1,
            // and its remainder fails with it, as `vm::int_arith` has it.
            (_, Some(extend)) => {
                a.cmp_extended(T2, T2, extend);
                a.b_cond(Cond::Ne, fail);
            }
            (Arith::Add, None) => a.b_cond(Cond::Hs, fail),
            (Arith::Sub, None) => a.b_cond(Cond::Lo, fail),
            (Arith::Mul | Arith::Div | Arith::Rem, None) => {}
        }
        if op == Arith::Rem {
            a.msub(T2, T2, y, x);
        }
        self.write_x(v, T2);
    }

    /// A bit operator, as `vm::int_bit` computes it on the 64 bits that hold an integer of
    /// `kind`: `&`, `|`, and `^` keep a value of the kind in its form, `>>` copies the
    /// sign of a signed kind and fills an unsigned one with zeros, and `<<` drops the
    /// bits above the kind's width. A count that is not a constant from 0 to the width
    /// less one is checked with one unsigned compare, which a negative count fails too.
    #[allow(clippy::too_many_arguments)]
    fn int_bit(
        &mut self,
        span: crate::span::Span,
        kind: IntKind,
        op: BitOp,
        v: Val,
        a: Val,
        b: Val,
        proved: bool,
    ) {
        let width = kind.bits();
        let x = self.read_x(a, T0);
        if matches!(op, BitOp::And | BitOp::Or | BitOp::Xor) {
            let y = self.read_x(b, T1);
            let r = self.dst_x(v, T2);
            match op {
                BitOp::And => self.a.and(r, x, y),
                BitOp::Or => self.a.orr_lsl(r, x, y, 0),
                _ => self.a.eor(r, x, y),
            }
            self.write_x(v, r);
            return;
        }
        let r = self.dst_x(v, T2);
        let signed = kind.signed();
        // `<<` of a `U32` in the 32-bit form writes zeros above bit 31 itself.
        let narrow_shl = kind == IntKind::U32 && op == BitOp::Shl;
        match self.ints[b.0 as usize].filter(|n| (0..width as i64).contains(n)) {
            Some(n) => {
                let n = n as u32;
                match op {
                    BitOp::Shl if narrow_shl => self.a.lsl_w(r, x, n),
                    BitOp::Shl => self.a.lsl(r, x, n),
                    _ if signed => self.a.asr(r, x, n),
                    _ => self.a.lsr(r, x, n),
                }
            }
            None => {
                let y = self.read_x(b, T1);
                // A count whose site is proved is not compared (plan 097), but in code
                // that audits proofs.
                if !proved || self.audit {
                    let flagged = if proved { mask(stops::Kind::Shift) } else { 0 };
                    let site = SiteKind::Bit(kind, op);
                    let fail = self.stop_flagged(span, site, vec![a, b], flagged);
                    self.a.cmp_imm(y, width);
                    self.a.b_cond(Cond::Hs, fail);
                }
                match op {
                    BitOp::Shl if narrow_shl => self.a.lslv_w(r, x, y),
                    BitOp::Shl => self.a.lslv(r, x, y),
                    _ if signed => self.a.asrv(r, x, y),
                    _ => self.a.lsrv(r, x, y),
                }
            }
        }
        if op == BitOp::Shl && !narrow_shl {
            self.narrow(kind, r);
        }
        self.write_x(v, r);
    }

    /// Puts the low bits of `r` back in the form of `kind`: an `I32` sign-extended, a `U8`
    /// or `U32` zero-extended.
    fn narrow(&mut self, kind: IntKind, r: X) {
        match kind {
            IntKind::I64 | IntKind::U64 => {}
            IntKind::I32 => self.a.sxtw(r, r),
            IntKind::U32 => self.a.uxtw(r, r),
            IntKind::U8 => self.a.uxtb(r, r),
        }
    }

    fn constant(&mut self, v: Val, c: Const) {
        match c {
            Const::Int(i) => {
                let r = self.dst_x(v, T2);
                self.a.mov_imm(r, i as u64);
                self.write_x(v, r);
            }
            Const::Bool(b) => {
                let r = self.dst_x(v, T2);
                self.a.movz(r, b as u16, 0);
                self.write_x(v, r);
            }
            Const::F64(f) => {
                let r = self.dst_d(v, F2);
                self.a.mov_imm(T3, f.to_bits());
                self.a.fmov_from_x(r, T3);
                self.write_d(v, r);
            }
            Const::Unit => {}
        }
    }

    fn compare(&mut self, v: Val, kind: Kind, rel: Rel, a: Val, b: Val) {
        let r = self.dst_x(v, T2);
        match kind {
            Kind::F64 => {
                let x = self.read_d(a, F0);
                let y = self.read_d(b, F1);
                self.a.fcmp(x, y);
                self.a.cset(r, f64_cond(rel));
            }
            Kind::Unit => {
                self.a.movz(r, vm::holds(rel, 0, 0) as u16, 0);
            }
            Kind::Int(_) | Kind::Bool => {
                let cond = self.int_flags(kind, rel, a, b);
                self.a.cset(r, cond);
            }
            Kind::Value => unreachable!("`fits` refuses an owned value"),
        }
        self.write_x(v, r);
    }

    /// Sets the flags by comparing integers or `Bool`s `a` and `b` of `kind`, with the
    /// constant as an immediate when it fits one (`Immediate::Compare`), and returns the
    /// condition that holds when `a rel b` does.
    fn int_flags(&mut self, kind: Kind, rel: Rel, a: Val, b: Val) -> Cond {
        let op = Op::Compare { kind, rel, a, b };
        let rel = match immediate(&self.ints, &op) {
            Some(Immediate::Compare {
                reg,
                rel,
                negated,
                imm,
                ..
            }) => {
                let x = self.read_x(reg, T0);
                if negated {
                    self.a.cmn_imm12(x, imm);
                } else {
                    self.a.cmp_imm12(x, imm);
                }
                rel
            }
            _ => {
                let x = self.read_x(a, T0);
                let y = self.read_x(b, T1);
                self.a.cmp(x, y);
                rel
            }
        };
        match kind {
            Kind::Int(IntKind::U8 | IntKind::U32 | IntKind::U64) => uint_cond(rel),
            _ => int_cond(rel),
        }
    }

    /// `IntArith` with a constant its instruction takes as an immediate (`Immediate`).
    /// `checked` says whether a check is left; a failed one stops at `stop`'s span, with
    /// its flags and the two operands as written.
    fn arith_immediate(
        &mut self,
        kind: IntKind,
        op: Arith,
        v: Val,
        imm: Immediate,
        checked: bool,
        stop: (crate::span::Span, u16, [Val; 2]),
    ) {
        let narrow = match kind {
            IntKind::I32 => Some(Extend::Sxtw),
            IntKind::U8 => Some(Extend::Uxtb),
            IntKind::U32 => Some(Extend::Uxtw),
            IntKind::I64 | IntKind::U64 => None,
        };
        let (span, flagged, operands) = stop;
        let site = SiteKind::Arith(kind, op);
        match imm {
            Immediate::Sum { reg, add, imm, .. } => {
                let x = self.read_x(reg, T0);
                let r = self.dst_x(v, T2);
                if !checked {
                    // The 32-bit forms write zeros above bit 31 themselves.
                    match (add, kind == IntKind::U32) {
                        (true, true) => self.a.add_w_imm12(r, x, imm),
                        (false, true) => self.a.sub_w_imm12(r, x, imm),
                        (true, false) => self.a.adds_imm12(r, x, imm),
                        (false, false) => self.a.subs_imm12(r, x, imm),
                    }
                    if kind != IntKind::U32 {
                        self.narrow(kind, r);
                    }
                    self.write_x(v, r);
                    return;
                }
                // The result goes to the value's own register. When that is the
                // operand's, a failed check computes the operand back before it stops;
                // any other register of a value holds nothing a stop reads.
                let undo = (r == x).then_some(Undo {
                    reg: r,
                    added: add,
                    imm,
                });
                let fail = self.stop_undoing(span, site, operands.to_vec(), flagged, undo);
                if add {
                    self.a.adds_imm12(r, x, imm);
                } else {
                    self.a.subs_imm12(r, x, imm);
                }
                match (narrow, kind) {
                    (Some(extend), _) => {
                        self.a.cmp_extended(r, r, extend);
                        self.a.b_cond(Cond::Ne, fail);
                    }
                    (None, IntKind::U64) => {
                        // The flags are those of the written operator (`Immediate::Sum`).
                        let lost = if op == Arith::Add { Cond::Hs } else { Cond::Lo };
                        self.a.b_cond(lost, fail);
                    }
                    (None, _) => self.a.b_cond(Cond::Vs, fail),
                }
                self.write_x(v, r);
            }
            Immediate::Product { reg, shift, .. } => {
                let x = self.read_x(reg, T0);
                if !checked {
                    let r = self.dst_x(v, T2);
                    if kind == IntKind::U32 {
                        self.a.lsl_w(r, x, shift);
                    } else {
                        self.a.lsl(r, x, shift);
                        self.narrow(kind, r);
                    }
                    self.write_x(v, r);
                    return;
                }
                let fail = self.stop_flagged(span, site, operands.to_vec(), flagged);
                self.shifted_product(kind, v, x, shift, fail);
            }
            Immediate::Quotient { reg, shift, .. } => {
                let x = self.read_x(reg, T0);
                let r = self.dst_x(v, T2);
                if kind.signed() {
                    self.biased_dividend(x, shift);
                    self.a.asr(r, T2, shift);
                } else {
                    self.a.lsr(r, x, shift);
                }
                self.write_x(v, r);
            }
            Immediate::Remainder { reg, bits, .. } => {
                let x = self.read_x(reg, T0);
                let r = self.dst_x(v, T2);
                if kind.signed() {
                    self.biased_dividend(x, bits);
                    self.a.and_low(T2, T2, bits);
                    self.a.subs(r, T2, T1);
                } else {
                    self.a.and_low(r, x, bits);
                }
                self.write_x(v, r);
            }
            Immediate::Compare { .. } => unreachable!("a comparison is not arithmetic"),
        }
    }

    /// For d = 2^bits, add d - 1 to negative x so the arithmetic
    /// shift rounds toward zero. T2 holds the sum. Subtracting the
    /// bias in T1 from its low bits gives the signed remainder.
    fn biased_dividend(&mut self, x: X, bits: u32) {
        self.a.asr(T1, x, 63);
        self.a.lsr(T1, T1, 64 - bits);
        self.a.add_lsl(T2, x, T1, 0);
    }

    /// `v = x * 2^shift` of `kind` with the check of a multiplication, which branches to
    /// `fail` before anything is written. `I64`: the product fits when shifting it back
    /// gives `x`. `U64`: when the bits shifted out, the high half of the product, are
    /// zero. The other kinds hold at most 32 bits and the shift is below 32, so the
    /// product is exact in 64 bits and is compared with itself in the form of the kind,
    /// as `int_arith` compares a product.
    fn shifted_product(&mut self, kind: IntKind, v: Val, x: X, shift: u32, fail: Label) {
        match kind {
            IntKind::I64 => {
                self.a.lsl(T2, x, shift);
                self.a.cmp_asr(x, T2, shift);
                self.a.b_cond(Cond::Ne, fail);
            }
            IntKind::U64 => {
                self.a.lsr(T3, x, 64 - shift);
                self.a.cbnz(T3, fail);
                self.a.lsl(T2, x, shift);
            }
            IntKind::I32 | IntKind::U8 | IntKind::U32 => {
                let extend = match kind {
                    IntKind::I32 => Extend::Sxtw,
                    IntKind::U8 => Extend::Uxtb,
                    _ => Extend::Uxtw,
                };
                self.a.lsl(T2, x, shift);
                self.a.cmp_extended(T2, T2, extend);
                self.a.b_cond(Cond::Ne, fail);
            }
        }
        self.write_x(v, T2);
    }

    /// Puts `args` where a call passes them (`args.rs`): each number in its register or its
    /// word at `sp`, and each owned or borrowed value as an address: that of its slot, or
    /// for a borrowed value whose address the code keeps, that one.
    /// Returns their kinds and places. `verify` rejects a `spawn` that takes a borrowed
    /// value.
    fn pass_args(&mut self, args: &[Val]) -> (Vec<Kind>, Vec<Place>) {
        let kinds: Vec<Kind> = args.iter().map(|&v| self.f.kind(v)).collect();
        let places = args::places(&kinds);
        let mut moves = Vec::new();
        let mut addresses = Vec::new();
        for (&v, &place) in args.iter().zip(&places) {
            match (arg_loc(place), self.loc(v)) {
                (Some(to), Some(Loc::Borrowed(_))) if let Some(X(from)) = self.address_of(v) => {
                    moves.push((Loc::X(from), to));
                }
                (Some(to), Some(Loc::Owned(_) | Loc::Borrowed(_))) => {
                    addresses.push((to, self.owned(v)));
                }
                (Some(to), Some(from)) => moves.push((from, to)),
                (None, _) => {}
                (Some(_), None) => unreachable!("a value that is not Unit has a place"),
            }
        }
        regs::emit_all(self.a, &moves);
        // After the moves, which may read the registers these write.
        for (to, at) in addresses {
            match to {
                Loc::X(r) => self.address(X(r), at),
                to => {
                    self.address(T0, at);
                    regs::emit(self.a, Loc::X(T0.0), to);
                }
            }
        }
        (kinds, places)
    }

    /// A call of another function of the graph, `(func, None)`, or of function value `i`
    /// of this function's definition where it is written, `(symbol, Some(i))`
    /// (`Op::CallLambda`), whose code is an item of the same unit and so of the same
    /// batch. Each owned argument goes as the address of its slot, which the callee
    /// empties, or, at a position the callee borrows, copies and leaves as it is; a
    /// borrowed value goes as the address of its borrowed slot. An owned result comes back
    /// in the slot whose address is in `x8`.
    fn call(
        &mut self,
        span: crate::span::Span,
        dst: Option<Val>,
        callee: Key,
        args: &[Val],
        proved: bool,
    ) {
        let nesting = self.stop_at(span, SiteKind::Nesting, Vec::new());
        self.a.cbz(CALLS, nesting);
        self.a.sub_imm(CALLS, CALLS, 1);
        // A function value's graph is its definition's, so its call enters none.
        if let (func, None) = callee
            && self.counts_entry(func)
        {
            self.a.ldr_x(TARGET, CONTEXT, ENTRIES);
            self.a.add_imm(TARGET, TARGET, 1);
            self.a.str_x(TARGET, CONTEXT, ENTRIES);
        }
        self.pass_args(args);
        let v = dst.expect("a call defines a value");
        if self.f.kind(v) == Kind::Value {
            self.result_address(RESULT, v);
        }
        match callee {
            (func, None) => self.link.call(self.a, func, proved),
            key => self.a.bl(self.link.calls.labels[&key]),
        }
        self.a.add_imm(CALLS, CALLS, 1);
        let site = self.site(span, SiteKind::Frame);
        let unwind = self.a.label();
        self.cold.push((unwind, Cold::Frame { site }));
        self.a.cbnz(STOP, unwind);
        match self.f.kind(v) {
            Kind::F64 => self.write_d(v, D(0)),
            Kind::Unit | Kind::Value => {}
            _ => self.write_x(v, X(0)),
        }
    }

    /// `spawn` at `span` of `func` with `args`, which defines the task `v`. Checks the
    /// nesting as `Op::Call` does, puts the arguments where a call passes them, stores
    /// those registers in `Context::args` and `sp` in `Context::memory_args` when some are
    /// in memory, and calls `rt_spawn_job`, which takes every
    /// owned argument out of its slot, makes the task with its job, its depth from the
    /// calls left, and writes the task to `v`'s slot.
    fn spawn(&mut self, span: crate::span::Span, v: Val, func: SymbolId, args: &[Val]) {
        let nesting = self.stop_at(span, SiteKind::Nesting, Vec::new());
        self.a.cbz(CALLS, nesting);
        let (kinds, places) = self.pass_args(args);
        for &place in &places {
            match place {
                Place::General(r) => self.a.str_x(X(r), CONTEXT, ARGS + r as u32),
                Place::Float(r) => self.a.str_d(D(r), CONTEXT, ARGS + 8 + r as u32),
                Place::Nowhere | Place::Memory(_) => {}
            }
        }
        // `rt_spawn_job` reads the words in memory at `sp`.
        if places.iter().any(|p| matches!(p, Place::Memory(_))) {
            self.address(T0, 0);
            self.a.str_x(T0, CONTEXT, MEMORY_ARGS);
        }
        let site = self.site(
            span,
            SiteKind::Spawn {
                func,
                kinds: kinds.into(),
            },
        );
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        let to = self.owned(v);
        self.address(X(2), to);
        self.a.mov(X(3), CALLS);
        self.call_status(typed_rt::spawn_job_address());
    }

    /// `wait` at `span` for the task `task`, which defines `v`: `rt_wait` writes a copy of
    /// the result to `v`'s slot, or to the argument area's first slot for a result the
    /// form holds as a number, which is unboxed from there, or stops.
    fn wait(&mut self, span: crate::span::Span, v: Val, task: Val) {
        let site = self.site(span, SiteKind::Wait);
        let kind = self.f.kind(v);
        let to = match kind {
            Kind::Value => self.owned(v),
            _ => self.frame.slot(0),
        };
        let from = self.owned(task);
        // `rt_wait` gives back the steps left, when it waits, through the context.
        self.a.str_x(STEPS, CONTEXT, STEPS_LEFT);
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        self.address(X(2), from);
        self.address(X(3), to);
        self.call_runtime_status(typed_rt::wait_address());
        self.a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
        let stopped = self.stopped();
        self.a.cbnz(X(0), stopped);
        if kind != Kind::Value {
            self.unbox_value(to, v, kind);
        }
    }

    /// `channel<T>(capacity)` at `span`, which defines `v`: `rt_make_channel` writes the
    /// new channel to `v`'s slot, or stops for a capacity below 1.
    fn make_channel(&mut self, span: crate::span::Span, v: Val, capacity: Val) {
        let site = self.site(span, SiteKind::Channel);
        let r = self.read_x(capacity, X(2));
        if r != X(2) {
            self.a.mov(X(2), r);
        }
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        let to = self.owned(v);
        self.address(X(3), to);
        self.call_status(typed_rt::make_channel_address());
    }

    /// `send`, `receive`, or `close` (`op`, a `ChannelOp` as a number, or
    /// `typed_rt::RECEIVE_VALUE`) at `span` on the channel `chan`, with `value` for a
    /// `send`, which defines `v`: `rt_channel` takes the value, writes the `Option` of a
    /// `receive`, or the value of one with `RECEIVE_VALUE`, to `v`'s slot, and stops with
    /// the operation's error. It may wait, as `rt_wait` does: `x20` goes to the context
    /// around the call.
    fn channel(&mut self, span: crate::span::Span, v: Val, op: u64, chan: Val, value: Option<Val>) {
        let site = self.site(span, SiteKind::Channel);
        let from = self.owned(chan);
        self.a.str_x(STEPS, CONTEXT, STEPS_LEFT);
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        self.a.mov_imm(X(2), op);
        self.address(X(3), from);
        match value {
            Some(value) => {
                let at = self.owned(value);
                self.address(X(4), at);
            }
            None => self.a.mov_imm(X(4), 0),
        }
        match self.f.kind(v) {
            Kind::Value => {
                let to = self.owned(v);
                self.address(X(5), to);
            }
            _ => self.a.mov_imm(X(5), 0),
        }
        self.call_runtime_status(typed_rt::channel_address());
        self.a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
        let stopped = self.stopped();
        self.a.cbnz(X(0), stopped);
    }

    /// `select` at `span` over `arms` and `last` (plan 095), which defines `v`: one call of
    /// `rt_select`, with the frame's `sp`. The operands stay where they are: the site has
    /// the offset of the slot of each channel and task, which the code keeps, and of the
    /// value of each `send`, which `rt_select` takes. It writes what a `receive` arm got
    /// to `v`'s slot and the number of the arm taken to the context, for the `Selected`
    /// after it. It may wait, as `rt_channel` does: `x20` goes to the context around the
    /// call.
    fn select(
        &mut self,
        span: crate::span::Span,
        v: Val,
        arms: &[crate::tir::SelectArm],
        last: crate::tir::SelectLast,
        at: &[crate::span::Span],
    ) {
        use crate::tir::{SelectArm, SelectLast};
        use typed_rt::{SelectAt, SelectEnd};
        let slots = (arms.iter())
            .map(|arm| match *arm {
                SelectArm::Receive { chan } => SelectAt::Receive {
                    chan: self.owned(chan),
                },
                SelectArm::Send { chan, value } => SelectAt::Send {
                    chan: self.owned(chan),
                    value: self.owned(value),
                },
                SelectArm::Wait { task } => SelectAt::Wait {
                    task: self.owned(task),
                },
                SelectArm::NetAccept { sock } => SelectAt::NetAccept {
                    sock: self.owned(sock),
                },
                SelectArm::NetRead { sock, max } => SelectAt::NetRead {
                    sock: self.owned(sock),
                    max: self.owned(max),
                },
                SelectArm::UdpRecv { sock, max } => SelectAt::UdpRecv {
                    sock: self.owned(sock),
                    max: self.owned(max),
                },
            })
            .collect();
        let end = match last {
            SelectLast::None => SelectEnd::None,
            SelectLast::After(_) => SelectEnd::After,
            SelectLast::Otherwise => SelectEnd::Otherwise,
        };
        let kind = SiteKind::Select {
            arms: slots,
            last: end,
            at: at.into(),
        };
        let site = self.site(span, kind);
        match last {
            SelectLast::After(ms) => {
                let r = self.read_x(ms, X(3));
                if r != X(3) {
                    self.a.mov(X(3), r);
                }
            }
            SelectLast::None | SelectLast::Otherwise => self.a.mov_imm(X(3), 0),
        }
        self.a.str_x(STEPS, CONTEXT, STEPS_LEFT);
        self.a.mov(X(0), CONTEXT);
        self.a.mov_imm(X(1), site);
        self.address(X(2), 0);
        let to = self.owned(v);
        self.address(X(4), to);
        self.call_runtime_status(typed_rt::select_address());
        self.a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
        let stopped = self.stopped();
        self.a.cbnz(X(0), stopped);
    }

    fn builtin(&mut self, span: crate::span::Span, v: Val, builtin: Builtin, args: &[Val]) {
        let arg = args[0];
        match builtin {
            // The word of an integer of one kind is the word of the other with the same low
            // bits, put back in the form of the result's kind.
            Builtin::Convert { to, .. } => {
                let x = self.read_x(arg, T0);
                let r = self.dst_x(v, T2);
                match to {
                    IntKind::I64 | IntKind::U64 if r != x => self.a.mov(r, x),
                    IntKind::I64 | IntKind::U64 => {}
                    IntKind::I32 => self.a.sxtw(r, x),
                    IntKind::U32 => self.a.uxtw(r, x),
                    IntKind::U8 => self.a.uxtb(r, x),
                }
                self.write_x(v, r);
            }
            Builtin::Wrapping { kind, op } => self.wrapping(kind, op, v, arg, args[1]),
            Builtin::IntOfF64 => {
                let from = self.loc(arg).expect("an F64 has a place");
                regs::emit_all(self.a, &[(from, Loc::D(0))]);
                let site = self.site(span, SiteKind::IntOfF64);
                self.call_runtime(typed_rt::int_of_f64_address(), site);
                let stopped = self.stopped();
                self.a.cbnz(X(0), stopped);
                self.write_x(v, X(1));
            }
            Builtin::F64OfInt => {
                let x = self.read_x(arg, T0);
                let r = self.dst_d(v, F2);
                self.a.scvtf(r, x);
                self.write_d(v, r);
            }
            _ => {
                let x = self.read_d(arg, F0);
                let r = self.dst_d(v, F2);
                match builtin {
                    Builtin::F64Sqrt => self.a.fsqrt(r, x),
                    Builtin::F64Abs => self.a.fabs(r, x),
                    Builtin::F64Floor => self.a.frintm(r, x),
                    Builtin::F64Ceil => self.a.frintp(r, x),
                    Builtin::F64Round => self.a.frinta(r, x),
                    Builtin::IntOfF64
                    | Builtin::F64OfInt
                    | Builtin::Convert { .. }
                    | Builtin::Wrapping { .. } => unreachable!("handled above"),
                }
                self.write_d(v, r);
            }
        }
    }

    /// The end `end` of block `bi`. The first `ahead` `Step`s of the test written after
    /// the block, if it has one, were counted in the block (`insts`).
    fn end(&mut self, bi: usize, end: &'g End, ahead: u32) {
        let next = self.next;
        match end {
            End::Return(v) => {
                match self.f.kind(*v) {
                    Kind::Value if self.returned_in_place(bi) == Some(*v) => {}
                    Kind::Value => {
                        // The caller's slot at the kept address holds `Unit`.
                        let from = self.owned(*v);
                        let at = self
                            .frame
                            .result
                            .expect("the function returns an owned value");
                        self.a.ldr_x(T1, SP, at / 8);
                        self.take_value((SP, from), (T1, 0));
                    }
                    _ => self.return_number(*v),
                }
                self.leave();
            }
            End::Stop { message, span } => {
                // As a failed `Check`: the stop drops the frame's slots and returns.
                let l = self.stop_at(*span, SiteKind::Stop(message.clone()), Vec::new());
                self.a.b(l);
            }
            // The function's own start goes on at the side with the checks; `emit`
            // makes the start for proved calls.
            End::Jump(t) | End::Entry { checked: t, .. } => {
                self.pass(t);
                // The constants of the loop this block's jump enters, after the moves,
                // which may read the registers the constants take.
                for k in 0..self.builds.len() {
                    let (block, v, c) = self.builds[k];
                    if block as usize == bi {
                        self.constant(v, c);
                    }
                }
                let to = t.block.0 as usize;
                if matches!(end, End::Jump(_)) && self.tests_again(bi, to) {
                    // The loop's test at the bottom: the header's instructions and its
                    // branch again, in place of a jump to them. The moves above left
                    // every value where the header reads it, as the jump would.
                    let f = self.f;
                    let header = &f.blocks[to];
                    let frames = Frames::of(f, header.inlined);
                    let frames = std::mem::replace(&mut self.frames, frames);
                    self.insts(to, &header.insts, ahead);
                    let End::Branch { cond, then, els } = &header.end else {
                        unreachable!("`tests_again` found a branch");
                    };
                    self.branch(to, *cond, then, els, next);
                    self.frames = frames;
                } else if to != next {
                    self.a.b(self.blocks[to]);
                }
            }
            End::Branch { cond, then, els } => {
                let facts = self.facts;
                let entry = facts.entry(bi).filter(|_| self.with_facts && !self.second);
                let Some(entry) = entry else {
                    self.branch(bi, *cond, then, els, next);
                    return;
                };
                // The header of a loop that makes facts on the way in, at the top: its
                // branch goes to the code that makes them, which is written here and
                // runs on into the body, the next block. The jumps back go to the body
                // itself (`tests_again`).
                let body = entry.at.body;
                debug_assert_eq!(body, next, "the body follows its loop's header");
                let way_in = self.a.label();
                let start = std::mem::replace(&mut self.blocks[body], way_in);
                self.branch(bi, *cond, then, els, next);
                self.blocks[body] = start;
                self.a.bind(way_in);
                self.enter(entry);
            }
        }
    }

    /// Whether the jump that ends block `bi` and goes back to block `to` is written as
    /// the instructions and the branch of `to` again (plan 099): `to` is at or before
    /// `bi`, ends in a branch, and has at most `regs::TESTED_AGAIN` instructions. A `while`
    /// and a `for` jump back to the block that tests their condition, so one pass ends
    /// with that test and a conditional branch to the body, and the test at the top
    /// runs once, before the first pass. The instructions run in the same order as
    /// with the jump, so steps, stops, and results are the same.
    fn tests_again(&self, bi: usize, to: usize) -> bool {
        regs::tested_again(self.f, bi, to)
    }

    /// The branch on `cond` that ends block `bi`, written where block `next` follows.
    /// The side that needs no moves and is not next is the target of the conditional
    /// branch, and the other side follows it, so the side taken most pays one branch:
    /// `then`, when it needs no moves, unless it is next and `els` needs none either.
    fn branch(&mut self, bi: usize, cond: Val, then: &Target, els: &Target, next: usize) {
        let (then_at, els_at) = (then.block.0 as usize, els.block.0 as usize);
        let (then_moves, els_moves) = (self.moves(then), self.moves(els));
        let test = self.test(bi, cond);
        if !then_moves && !els_moves && then_at == next {
            self.jump_if(test, false, self.blocks[els_at]);
        } else if !then_moves {
            self.jump_if(test, true, self.blocks[then_at]);
            self.pass(els);
            if els_at != next {
                self.a.b(self.blocks[els_at]);
            }
        } else {
            let els_edge = els_moves.then(|| self.a.label());
            self.jump_if(test, false, els_edge.unwrap_or(self.blocks[els_at]));
            self.pass(then);
            if then_at != next || els_edge.is_some() {
                self.a.b(self.blocks[then_at]);
            }
            if let Some(l) = els_edge {
                self.a.bind(l);
                self.pass(els);
                if els_at != next {
                    self.a.b(self.blocks[els_at]);
                }
            }
        }
    }

    /// Whether a jump to `t` moves anything: an argument that already is where the
    /// parameter lives moves nothing.
    fn moves(&self, t: &Target) -> bool {
        self.target_moves(t).iter().any(|(from, to)| from != to)
            || self.owned_moves(t).iter().any(|(from, to)| from != to)
    }

    /// What the branch that ends block `bi` tests for its condition `cond`. A condition
    /// the branch computes itself (`fused`) sets the flags here, with nothing after: an
    /// integer comparison with `cmp` or `cmn`, an `F64` comparison with `fcmp`, whose
    /// conditions are those of `f64_cond`; a `Not` tests its operand the other way.
    /// Any other condition is a `Bool` in a register.
    fn test(&mut self, bi: usize, cond: Val) -> Test {
        if !self.fused[cond.0 as usize] {
            return Test::NotZero(self.read_x(cond, T0));
        }
        let last = self.f.blocks[bi].insts.last();
        match last
            .expect("a fused condition is its block's last instruction")
            .op
        {
            Op::Compare {
                kind: Kind::F64,
                rel,
                a,
                b,
            } => {
                let x = self.read_d(a, F0);
                let y = self.read_d(b, F1);
                self.a.fcmp(x, y);
                Test::Flags(f64_cond(rel), self.a.position())
            }
            Op::Compare { kind, rel, a, b } => {
                let cond = self.int_flags(kind, rel, a, b);
                Test::Flags(cond, self.a.position())
            }
            Op::Not { a } => Test::Zero(self.read_x(a, T0)),
            Op::TagIs { a, tag } => {
                let word = self.case_tag(a);
                self.compare_tag(word, tag)
            }
            Op::CompareText { rel, a, b } => {
                let differ = self.texts_differ(a, b);
                match rel {
                    Rel::Eq => Test::Zero(differ),
                    _ => Test::NotZero(differ),
                }
            }
            _ => unreachable!("expected a fused branch condition"),
        }
    }

    /// Branches to `to` when `test` holds (`when`) or when it does not. A branch on the
    /// flags is the instruction right after the one that set them.
    fn jump_if(&mut self, test: Test, when: bool, to: Label) {
        match test {
            Test::NotZero(r) if when => self.a.cbnz(r, to),
            Test::NotZero(r) => self.a.cbz(r, to),
            Test::Zero(r) if when => self.a.cbz(r, to),
            Test::Zero(r) => self.a.cbnz(r, to),
            Test::Flags(cond, set) => {
                debug_assert_eq!(
                    self.a.position(),
                    set,
                    "an instruction between a comparison and its branch may change the flags"
                );
                let cond = if when { cond } else { cond.inverse() };
                self.a.b_cond(cond, to);
            }
        }
    }

    /// The moves of words that pass a jump's arguments to its block's parameters.
    fn target_moves(&self, t: &Target) -> Vec<(Loc, Loc)> {
        let params = &self.f.blocks[t.block.0 as usize].params;
        t.args
            .iter()
            .zip(params)
            .filter_map(|(&a, &p)| Some((self.loc(a)?, self.loc(p)?)))
            .filter(|(a, _)| !matches!(a, Loc::Owned(_)))
            .collect()
    }

    /// The moves of owned values that pass a jump's arguments to its block's parameters,
    /// between owned slots.
    fn owned_moves(&self, t: &Target) -> Vec<(u32, u32)> {
        let params = &self.f.blocks[t.block.0 as usize].params;
        t.args
            .iter()
            .zip(params)
            .filter_map(|(&a, &p)| match (self.loc(a)?, self.loc(p)?) {
                (Loc::Owned(a), Loc::Owned(p)) => Some((a, p)),
                _ => None,
            })
            .collect()
    }

    fn pass(&mut self, t: &Target) {
        let moves = self.target_moves(t);
        regs::emit_all(self.a, &moves);
        // The cycle slot follows the owned slots.
        let cycle = self.frame.owned;
        for (from, to) in regs::order_through(&self.owned_moves(t), cycle) {
            let (from, to) = (self.frame.owned_slot(from), self.frame.owned_slot(to));
            // The order writes a slot only after every move that reads it, and each
            // move takes its value, so the slot is empty by then.
            self.check_empty(to);
            self.take_value((SP, from), (SP, to));
        }
    }
}

/// Where a call writes an argument passed in `place`: its register, or the frame slot at
/// `sp` that is its word in memory. `None` for `Unit`.
fn arg_loc(place: Place) -> Option<Loc> {
    match place {
        Place::Nowhere => None,
        Place::General(r) => Some(Loc::X(r)),
        Place::Float(r) => Some(Loc::D(r)),
        Place::Memory(k) => Some(Loc::Slot(k)),
    }
}

#[cfg(test)]
pub(in crate::native) mod tests {
    use super::*;
    use crate::store::Workspace;
    use crate::tir::Borrows;
    use std::cell::Cell;

    /// Where an item of a graph's code starts.
    struct At {
        word: usize,
    }

    /// What tests look at in a graph's code (`generate_graph`).
    struct Code {
        words: Vec<u32>,
        funcs: HashMap<Key, At>,
        /// The value entry of each target of a function value.
        entries: HashMap<Key, usize>,
        /// The second copies of blocks (`Generated::seconds`).
        seconds: Vec<(usize, usize)>,
        /// The out-of-line code of the first copies (`Generated::colds`).
        colds: Vec<(usize, usize)>,
        values: Vec<Value>,
        sites: Vec<Site>,
        stack_size: usize,
    }

    /// The code of `graph` and `lines` as `TypedCode::build` generates it, with zero in
    /// place of each word of the second copy of a function's blocks (plan 102,
    /// `Generated::seconds`): the tests that read code look for the loops and the calls
    /// of the first copy, which is the code that runs unless a list changes its kind
    /// under a generic function. The words keep their places.
    fn generate(graph: &[&Func], lines: &[&Func], lines_numbers: bool) -> Option<Code> {
        let mut code = generate_whole(graph, lines, lines_numbers)?;
        without_seconds(&mut code.words, &code.seconds, &code.colds);
        Some(code)
    }

    /// Writes zero in place of each word of the second copies `seconds`, and in the
    /// out-of-line code `colds` a `b` to itself in place of each `b` that goes back:
    /// out-of-line code goes back to the code it does the work of, which is no loop of
    /// the source, and the tests that look for loops find them by their branches back.
    pub(in crate::native) fn without_seconds(
        words: &mut [u32],
        seconds: &[(usize, usize)],
        colds: &[(usize, usize)],
    ) {
        for &(start, end) in seconds {
            words[start..end].fill(0);
        }
        for &(start, end) in colds {
            for w in &mut words[start..end] {
                // `b` with a negative offset.
                if *w & 0xFE00_0000 == 0x1600_0000 {
                    *w = 0x1400_0000;
                }
            }
        }
    }

    thread_local! {
        pub(super) static SMALL_PARTS: Cell<bool> = const { Cell::new(false) };
    }

    /// Puts each unit of the batches that this thread makes in a part of its own
    /// (`in_parts`), until the result is dropped.
    pub(crate) fn small_parts() -> impl Drop {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                SMALL_PARTS.set(false);
            }
        }
        SMALL_PARTS.set(true);
        Reset
    }

    /// The code of `graph` and `lines` as `TypedCode::build` generates it.
    fn generate_whole(graph: &[&Func], lines: &[&Func], lines_numbers: bool) -> Option<Code> {
        let g = generate_graph(graph, lines, lines_numbers)?;
        let unit = &g.generated.units[0];
        let mut entries: HashMap<Key, usize> = unit.entries.clone();
        entries.extend(g.named.iter().map(|&(s, w)| ((s, None), w)));
        Some(Code {
            funcs: g
                .starts
                .iter()
                .map(|(&k, &word)| (k, At { word }))
                .collect(),
            entries,
            seconds: g.generated.seconds,
            colds: g.generated.colds,
            words: g.generated.words,
            values: g.generated.values,
            sites: g.generated.sites,
            stack_size: g.stack_size,
        })
    }

    /// `bench/lang/rift/fib.rift`'s `fib`.
    const FIB: &str = "module t

function fib(n: I64) -> I64 {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
";

    /// Whether `w` is `bl`, `blr`, or a load or store with `sp` as its base.
    fn is_bl(w: u32) -> bool {
        w & 0xFC00_0000 == 0x9400_0000
    }

    /// How many `bl`s of `words`, which start at word `start` of their batch, call the
    /// batch's `steps_trampoline`, which follows the entry stub.
    fn step_calls(words: &[u32], start: usize) -> usize {
        let mut a = Asm::new();
        stub(&mut a);
        let trampoline = a.finish().unwrap().len() as i64;
        (words.iter().enumerate())
            .filter(|&(k, &w)| {
                let offset = ((w << 6) as i32 >> 6) as i64;
                is_bl(w) && (start + k) as i64 + offset == trampoline
            })
            .count()
    }

    fn is_blr(w: u32) -> bool {
        w & 0xFFFF_FC1F == 0xD63F_0000
    }

    /// The address of each built-in's entry, with the built-in's name.
    fn entry_names() -> Vec<(u64, &'static str)> {
        (vm::BUILTINS.iter())
            .filter_map(|row| match row.runs {
                vm::Runs::Rust(b) => typed_rt::entry(b).map(|e| (e.address, row.name)),
                _ => None,
            })
            .collect()
    }

    /// `words` with each `movz` and `movk` run into `TARGET` written as the name of the
    /// runtime function whose address it loads, and each run of them that loads the
    /// address of one of the constants `values` as its place there, so that two builds
    /// and two processes print the same text for the same code.
    fn named_words(words: &[u32], values: &[Value]) -> Vec<String> {
        use typed_rt::*;
        let names = [
            (check_borrow_address(), "check_borrow"),
            (check_lent_address(), "check_lent"),
            (check_empty_address(), "check_empty"),
            (borrow_index_address(), "borrow_index"),
            (stop_address(), "stop"),
            (steps_address(), "steps"),
            (spawn_job_address(), "spawn_job"),
            (check_part_address(), "check_part"),
            (check_count_address(), "check_count"),
            (check_case_address(), "check_case"),
            (count_overflow_address(), "count_overflow"),
            (frame_address(), "frame"),
            (int_of_f64_address(), "int_of_f64"),
            (f64_rem_address(), "f64_rem"),
            (const_address(), "const"),
            (extern_address(), "extern"),
            (make_list_address(), "make_list"),
            (index_address(), "index"),
            (list_get_address(), "list_get"),
            (list_set_address(), "list_set"),
            (list_push_address(), "list_push"),
            (list_ready_address(), "list_ready"),
            (check_list_address(), "check_list"),
            (check_kept_address(), "check_kept"),
            (append_address(), "append"),
            (concat_address(), "concat"),
            (compare_text_address(), "compare_text"),
            (dup_address(), "dup"),
            (drop_address(), "drop"),
            (drop_slots_address(), "drop_slots"),
            (wait_address(), "wait"),
            (make_channel_address(), "make_channel"),
            (channel_address(), "channel"),
            (select_address(), "select"),
            (compare_value_address(), "compare_value"),
            (make_record_address(), "make_record"),
            (field_address(), "field"),
            (take_field_address(), "take_field"),
            (update_record_address(), "update_record"),
            (update_element_address(), "update_element"),
            (make_variant_address(), "make_variant"),
            (make_pair_address(), "make_pair"),
            (payload_address(), "payload"),
            (err_made_address(), "err_made"),
            (err_passed_address(), "err_passed"),
            (func_ref_address(), "func_ref"),
            (make_closure_address(), "make_closure"),
            (value_target_address(), "value_target"),
            (captures_address(), "captures"),
            (value_extern_address(), "value_extern"),
            (list_take_at_address(), "list_take_at"),
            (list_put_at_address(), "list_put_at"),
            (map_take_at_address(), "map_take_at"),
            (map_put_at_address(), "map_put_at"),
        ];
        let names: Vec<(u64, &str)> = names.into_iter().chain(entry_names()).collect();
        let is_mov = |w: u32| {
            w & 31 == TARGET.0 as u32 && matches!(w & 0xFF80_0000, 0xD280_0000 | 0xF280_0000)
        };
        // The words that load each constant's address, by the register they load it into.
        let constants: Vec<(u64, usize)> = (values.iter().enumerate())
            .filter_map(|(k, v)| Some((v.constant_words()?.1, k)))
            .collect();
        let constant_at = |at: usize| {
            let to = X((words[at] & 31) as u8);
            constants.iter().find_map(|&(address, k)| {
                let mut a = Asm::new();
                a.mov_address(to, address);
                let load = a.finish().unwrap();
                words[at..]
                    .starts_with(&load)
                    .then_some((k, to, load.len()))
            })
        };
        let mut out = Vec::new();
        let mut i = 0;
        while i < words.len() {
            if let Some((k, to, len)) = constant_at(i) {
                out.push(format!("value:{k}:x{}", to.0));
                i += len;
                continue;
            }
            if !is_mov(words[i]) {
                out.push(format!("{:08x}", words[i]));
                i += 1;
                continue;
            }
            let mut value = 0u64;
            while i < words.len() && is_mov(words[i]) {
                let w = words[i];
                let shift = 16 * ((w >> 21) & 3);
                let imm = ((w >> 5) & 0xFFFF) as u64;
                value = if w & 0xFF80_0000 == 0xD280_0000 {
                    imm << shift
                } else {
                    value & !(0xFFFF << shift) | imm << shift
                };
                i += 1;
            }
            match names.iter().find(|(a, _)| *a == value) {
                Some((_, name)) => out.push(format!("rt:{name}")),
                None => out.push(format!("imm:{value:x}")),
            }
        }
        out
    }

    /// The runtime functions that the code of `t.f` of the module body `src` calls.
    fn calls_of_f(src: &str) -> Vec<&'static str> {
        let text = format!("module t\n\n{src}");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        let g = generate(&[f], &[], false).expect("the function has machine code");
        runtime_calls(&g.words)
    }

    #[test]
    fn a_constant_that_is_only_read_is_made_and_dropped_with_no_call() {
        let reads = calls_of_f(
            r#"function f(t: Text, n: I64) -> I64 {
  var found = 0
  var i = 0
  while i < n {
    if text_contains(t, "a constant that is only read") {
      found = found + 1
    }
    i = i + 1
  }
  return found
}
"#,
        );
        assert!(reads.contains(&"text_contains"), "{reads:?}");
        assert!(!reads.contains(&"const"), "{reads:?}");
        assert!(!reads.contains(&"drop"), "{reads:?}");
    }

    #[test]
    fn a_text_constant_that_is_kept_takes_its_reference_inline() {
        let src = "module t\n\nfunction f() -> Text {\n  return \"kept\"\n}\n";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let id = ws.lookup("t", "f").unwrap();
        let f = ws.typed(id).unwrap();
        let g = generate(&[f], &[], false).expect("the function has machine code");
        let calls = runtime_calls(&g.words);
        assert!(!calls.contains(&"const"), "{calls:?}");
        let words = &g.words[g.funcs[&(id, None)].word..];
        assert_eq!(words.iter().filter(|&&w| is_ldadd(w)).count(), 1);
    }

    /// Prints the typed form of every function of the benchmarks, the examples, and the
    /// prelude, and the machine code of the graph of each one that has machine code,
    /// with runtime addresses by name. Two builds that print the same text build the
    /// same typed forms and the same code:
    /// `cargo test --release --lib every_typed_form_and_code -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn every_typed_form_and_code_printed() {
        let root = env!("CARGO_MANIFEST_DIR");
        let mut programs: Vec<(String, Vec<(String, String)>)> = Vec::new();
        let rift_files = |dir: &str| {
            let mut out: Vec<String> = std::fs::read_dir(format!("{root}/{dir}"))
                .unwrap()
                .map(|e| e.unwrap().path().to_string_lossy().into_owned())
                .collect();
            out.sort();
            out
        };
        let read = |path: &str| {
            (
                path[root.len() + 1..].to_string(),
                std::fs::read_to_string(path).unwrap(),
            )
        };
        for path in rift_files("bench/lang/rift") {
            programs.push((path.clone(), vec![read(&path)]));
        }
        for path in rift_files("examples") {
            let files = if std::path::Path::new(&path).is_file() {
                vec![read(&path)]
            } else {
                let mut files = Vec::new();
                for p in std::fs::read_dir(&path).unwrap() {
                    let p = p.unwrap().path().to_string_lossy().into_owned();
                    if p.ends_with(".rift") {
                        files.push(read(&p));
                    }
                }
                files.sort();
                files
            };
            programs.push((path, files));
        }
        for (name, files) in programs {
            let (ws, _) = if std::path::Path::new(&name).is_file() {
                let (path, source) = files.into_iter().next().unwrap();
                Workspace::build_standalone(path, source, 1)
            } else {
                Workspace::build(files, 1)
            };
            println!("== {}", &name[root.len() + 1..]);
            let print_code = |g: Option<Code>| {
                let Some(g) = g else {
                    println!("// no machine code");
                    return;
                };
                let mut funcs: Vec<_> = g.funcs.iter().map(|(k, s)| (*k, s.word)).collect();
                funcs.sort();
                let mut entries: Vec<_> = g.entries.iter().map(|(k, w)| (*k, *w)).collect();
                entries.sort();
                println!(
                    "// stack {} funcs {funcs:?} entries {entries:?}",
                    g.stack_size
                );
                println!("// values {} sites {}", g.values.len(), g.sites.len());
                if !g.seconds.is_empty() {
                    println!("// second copies {:?}", g.seconds);
                }
                for line in named_words(&g.words, &g.values).chunks(8) {
                    println!("{}", line.join(" "));
                }
            };
            for id in 0..ws.headers.len() as crate::check::SymbolId {
                let Ok(f) = ws.typed(id) else { continue };
                println!("{f}");
                if crate::tir::qualifies(&ws, id).is_ok() {
                    let numbers = crate::tir::Qualified::new(&ws);
                    print_code(generate_whole(&numbers.graph(id), &[], false));
                }
                // The forms of the definition's lines, and the code of the graph they run
                // in, which a check builds.
                let tests = ws
                    .tests(id)
                    .expect("a definition with a typed form has tests");
                let law = matches!(
                    ws.defs[id as usize]
                        .as_ref()
                        .and_then(|d| d.parsed.as_ref())
                        .map(|d| &d.kind),
                    Some(crate::ast::DefKind::Law(_))
                );
                if tests.lines.is_empty() && !law {
                    continue;
                }
                println!("{tests}");
                let answer = ws.tests_answer(id).expect("a definition has an answer");
                if answer.qualifies() {
                    let (funcs, lines) = (answer.funcs(&ws), answer.lines(&ws));
                    print_code(generate_whole(
                        &funcs,
                        &lines,
                        answer.lines_hold_only_numbers(),
                    ));
                }
            }
        }
    }

    /// The code of `main` of `bench/lang/rift/loop.rift` and `sieve.rift` as assembler
    /// lines, for `clang -c` and `otool -tv`:
    /// `cargo test --release --lib the_code_of_loop_and_sieve -- --nocapture`.
    #[test]
    fn the_code_of_loop_and_sieve_keeps_the_loop_counters_in_registers() {
        for name in ["loop", "sieve"] {
            let path = format!("{}/bench/lang/rift/{name}.rift", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).unwrap();
            let (ws, _) = Workspace::build(vec![(format!("{name}.rift"), text)], 1);
            let main = ws.typed(ws.lookup(name, "main").unwrap()).unwrap();
            println!("{main}");
            let g = generate(&[main], &[], false).expect("`main` has machine code");
            println!("// {name}.main");
            for w in &g.words[g.funcs[&(main.symbol, None)].word..] {
                println!("  .inst 0x{w:08x}");
            }
            // Only the text, the list, and the boxed numbers are in slots.
            let asg = regs::assign(main);
            assert_eq!(asg.slots, 0, "{name}");
        }
    }

    /// The typed form and the code of `check` and `make` of `bench/lang/rift/trees.rift`
    /// and of `main` of `json.rift`, as assembler lines, for `clang -c` and `otool -tv`:
    /// `cargo test --release --lib the_code_of_trees_and_json -- --nocapture`.
    #[test]
    fn the_code_of_trees_and_json_tests_a_case_inline_and_calls_the_runtime_for_the_rest() {
        let mut calls = HashMap::new();
        for (file, name) in [("trees", "check"), ("trees", "make"), ("json", "main")] {
            let path = format!("{}/bench/lang/rift/{file}.rift", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).unwrap();
            let (ws, _) = Workspace::build(vec![(format!("{file}.rift"), text)], 1);
            let f = ws.typed(ws.lookup(file, name).unwrap()).unwrap();
            println!("{f}");
            let g = generate(&[f], &[], false).expect("the function has machine code");
            println!("// {file}.{name}");
            let start = g.funcs[&(f.symbol, None)].word;
            let words = &g.words[start..];
            for w in words {
                println!("  .inst 0x{w:08x}");
            }
            let count = |p: fn(u32) -> bool| words.iter().filter(|&&w| p(w)).count();
            // The calls of functions, not those of the step trampoline.
            let bl = count(is_bl) - step_calls(words, start);
            calls.insert(name, (bl, count(is_blr)));
        }
        // `check` and `make` each call themselves twice. On a `Node`, `check` calls the
        // runtime for the two values and the drop of its argument, and `make` for the
        // new case; `TagIs` and a `Leaf` call nothing.
        assert_eq!(calls["check"].0, 2, "{calls:?}");
        assert_eq!(calls["make"].0, 2, "{calls:?}");
        println!("bl and blr in each function: {calls:?}");
    }

    /// The runtime functions that `words` calls, by name, in order: the address each
    /// `movz` and `movk` sequence puts in `TARGET` before a `blr` of it. A `blr` after a
    /// `mov` to `TARGET` is the call of a value entry.
    fn runtime_calls(words: &[u32]) -> Vec<&'static str> {
        use typed_rt::*;
        let names = [
            (check_borrow_address(), "check_borrow"),
            (check_lent_address(), "check_lent"),
            (check_empty_address(), "check_empty"),
            (borrow_index_address(), "borrow_index"),
            (value_target_address(), "value_target"),
            (check_part_address(), "check_part"),
            (check_count_address(), "check_count"),
            (check_case_address(), "check_case"),
            (count_overflow_address(), "count_overflow"),
            (captures_address(), "captures"),
            (value_extern_address(), "value_extern"),
            (func_ref_address(), "func_ref"),
            (make_closure_address(), "make_closure"),
            (list_take_at_address(), "list_take_at"),
            (list_put_at_address(), "list_put_at"),
            (map_take_at_address(), "map_take_at"),
            (map_put_at_address(), "map_put_at"),
            (dup_address(), "dup"),
            (drop_address(), "drop"),
            (drop_slots_address(), "drop_slots"),
            (spawn_job_address(), "spawn_job"),
            (wait_address(), "wait"),
            (make_channel_address(), "make_channel"),
            (channel_address(), "channel"),
            (select_address(), "select"),
            (stop_address(), "stop"),
            (steps_address(), "steps"),
            (frame_address(), "frame"),
            (int_of_f64_address(), "int_of_f64"),
            (f64_rem_address(), "f64_rem"),
            (const_address(), "const"),
            (extern_address(), "extern"),
            (make_list_address(), "make_list"),
            (index_address(), "index"),
            (list_get_address(), "list_get"),
            (list_set_address(), "list_set"),
            (list_push_address(), "list_push"),
            (list_ready_address(), "list_ready"),
            (check_list_address(), "check_list"),
            (check_kept_address(), "check_kept"),
            (append_address(), "append"),
            (concat_address(), "concat"),
            (compare_text_address(), "compare_text"),
            (texts_differ_address(), "texts_differ"),
            (check_texts_address(), "check_texts"),
            (compare_value_address(), "compare_value"),
            (make_record_address(), "make_record"),
            (field_address(), "field"),
            (take_field_address(), "take_field"),
            (update_record_address(), "update_record"),
            (update_element_address(), "update_element"),
            (make_variant_address(), "make_variant"),
            (make_pair_address(), "make_pair"),
            (payload_address(), "payload"),
            (err_made_address(), "err_made"),
            (err_passed_address(), "err_passed"),
        ];
        let names: Vec<(u64, &str)> = names.into_iter().chain(entry_names()).collect();
        let mut target = 0u64;
        let mut out = Vec::new();
        for &w in words {
            let rd = w & 31;
            let imm = ((w >> 5) & 0xFFFF) as u64;
            let shift = 16 * ((w >> 21) & 3);
            if rd == TARGET.0 as u32 && w & 0xFF80_0000 == 0xD280_0000 {
                target = imm << shift;
            } else if rd == TARGET.0 as u32 && w & 0xFF80_0000 == 0xF280_0000 {
                target = target & !(0xFFFF << shift) | imm << shift;
            } else if rd == TARGET.0 as u32 && w & 0xFFE0_FFE0 == 0xAA00_03E0 {
                target = u64::MAX;
            } else if w == 0xD63F_0000 | (TARGET.0 as u32) << 5 {
                let name = names.iter().find(|(a, _)| *a == target);
                let other = if target == u64::MAX {
                    "value entry"
                } else {
                    "other"
                };
                out.push(name.map_or(other, |(_, n)| *n));
            }
        }
        out
    }

    #[test]
    fn a_value_entry_that_reads_its_captures_makes_no_runtime_call() {
        let symbol = body_symbol();
        let (caller, target) = (call_four_kinds(symbol, I), four_kinds(symbol, I));
        let g = generate(&[&caller, &target], &[], false).unwrap();
        let caller_words = &g.words[g.funcs[&(0, None)].word..g.funcs[&(symbol, None)].word];
        let entry = &g.words[g.entries[&(symbol, None)]..];
        let (caller_calls, entry_calls) = (runtime_calls(caller_words), runtime_calls(entry));
        println!("caller: {caller_calls:?}\nvalue entry: {entry_calls:?}");
        // On the path that returns, the caller finds the target and, since this call takes
        // the function value, drops it after. The entry calls nothing: it copies no
        // capture, and it has no copy to drop when the target stops. Out of line: the call
        // of a prelude function, the caller's frame after a stop, the nesting stop, and
        // the drops of the frame's slots.
        let count = |calls: &[&str], name: &str| calls.iter().filter(|&&c| c == name).count();
        assert_eq!(count(&caller_calls, "value_target"), 1);
        assert_eq!(count(&caller_calls, "value_extern"), 1);
        assert_eq!(count(&caller_calls, "drop"), 1);
        assert!(entry_calls.is_empty(), "{entry_calls:?}");
    }

    /// The typed form and the code of each function and function value of `main` of
    /// `bench/lang/rift/nbody.rift`, `records.rift`, and `wordfreq.rift`, as assembler
    /// lines, for `clang -c` and `otool -tv`, with the runtime functions each calls:
    /// `cargo test --release --lib the_code_of_nbody -- --nocapture`. A function value
    /// written at `list_update` or `map_update` has its body lowered in place of the
    /// call (plan 062): it is not made, and its call asks the runtime for nothing. Every
    /// other function value is called through its value entry.
    #[test]
    fn the_code_of_nbody_records_and_wordfreq_calls_each_function_value_through_its_value_entry() {
        for name in ["nbody", "records", "wordfreq"] {
            let path = format!("{}/bench/lang/rift/{name}.rift", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).unwrap();
            let (ws, _) = Workspace::build(vec![(format!("{name}.rift"), text)], 1);
            let main = ws.lookup(name, "main").unwrap();
            let numbers = crate::tir::Qualified::new(&ws);
            numbers.entry(main).expect("`main` qualifies");
            let graph = numbers.graph(main);
            let g = generate(&graph, &[], false).expect("the graph has machine code");
            // Each function's code runs to the next one's, in the order `generate` lays
            // them out; the value entries follow the last.
            let mut starts: Vec<(usize, String)> = g
                .funcs
                .iter()
                .map(|(&(s, lambda), sig)| {
                    let name = ws.qualified_name(s);
                    let label = lambda.map_or(name.clone(), |i| format!("{name}/fn{i}"));
                    (sig.word, label)
                })
                .collect();
            starts.extend(
                g.entries
                    .iter()
                    .map(|(k, &w)| (w, format!("value entry {k:?}"))),
            );
            starts.sort();
            let mut main_calls = Vec::new();
            for (i, (start, label)) in starts.iter().enumerate() {
                let end = starts.get(i + 1).map_or(g.words.len(), |s| s.0);
                let words = &g.words[*start..end];
                let calls = runtime_calls(words);
                println!("// {label}: {} words, calls {calls:?}", words.len());
                for w in words {
                    println!("  .inst 0x{w:08x}");
                }
                if *label == format!("{name}.main") {
                    main_calls = calls;
                }
            }
            println!("{}", numbers.func(main));
            let count = |op: fn(&Op) -> bool| {
                (graph[0].blocks.iter().flat_map(|b| &b.insts))
                    .filter(|i| op(&i.op))
                    .count()
            };
            let value_calls = count(|op| matches!(op, Op::CallValue { .. }));
            let written = count(|op| matches!(op, Op::CallLambda { .. } | Op::Enter(_)));
            println!(
                "{name}.main: {value_calls} calls of function values, {written} of function values written at the call"
            );
            if name == "nbody" {
                assert_eq!((value_calls, written), (0, 3));
                for name in ["make_closure", "value_target", "captures", "value entry"] {
                    assert!(!main_calls.contains(&name), "`main` calls {name}");
                }
            }
            // A function value that some code makes has a value entry.
            let made: HashSet<(SymbolId, u32)> = (graph.iter())
                .flat_map(|f| std::iter::once(*f).chain(&f.lambdas))
                .flat_map(|l| l.blocks.iter().flat_map(|b| &b.insts).map(move |i| (l, i)))
                .filter_map(|(l, i)| match i.op {
                    Op::MakeClosure { index, .. } => Some((l.symbol, index)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                g.entries.len(),
                made.len() + {
                    let named: HashSet<SymbolId> = graph.iter().map(|f| f.symbol).collect();
                    let mut refs = HashSet::new();
                    for f in &graph {
                        for l in std::iter::once(*f).chain(&f.lambdas) {
                            for i in l.blocks.iter().flat_map(|b| &b.insts) {
                                if let Op::FuncRef(s) = i.op
                                    && named.contains(&s)
                                {
                                    refs.insert(s);
                                }
                            }
                        }
                    }
                    refs.len()
                }
            );
        }
    }

    /// The loops of `bench/lang/rift/nbody.rift`'s `main`, printed for `clang -c` and
    /// `otool -tv`: `cargo test --release --lib the_pair_loop_of_nbody -- --nocapture`.
    /// The pair loop takes, updates, and puts back two bodies with `list_update`, whose
    /// function values are lowered in place of their calls (plan 062): it calls no
    /// function and no runtime function on its fast path, nor does the inner loop of
    /// the energy, and the function values have no code of their own, so `main` is the
    /// only item of its unit.
    #[test]
    fn the_pair_loop_of_nbody_calls_nothing_on_the_fast_path() {
        let path = format!("{}/bench/lang/rift/nbody.rift", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap();
        let (ws, _) = Workspace::build(vec![("nbody.rift".into(), text)], 1);
        let main = ws.lookup("nbody", "main").unwrap();
        let f = ws.typed(main).unwrap();
        assert_eq!(f.lambdas.len(), 3);
        assert!(f.lambdas.iter().all(|l| !l.has_code()), "{f}");
        let g = generate(&[f], &[], false).expect("`main` has machine code");
        assert_eq!(g.funcs.keys().collect::<Vec<_>>(), [&(main, None)]);
        assert!(g.entries.is_empty());
        let words = &g.words[g.funcs[&(main, None)].word..];
        let found = loops(words);
        // `fsqrt`: the pair loop computes the distance of two bodies, and so does the
        // inner loop of the energy.
        let is_fsqrt = |w: u32| w & 0xFFFF_FC00 == 0x1E61_C000;
        let mut with_sqrt = 0;
        // `str` of a double at an unsigned offset.
        let is_str_d = |w: u32| w & 0xFFC0_0000 == 0xFD00_0000;
        let mut pair_loop = usize::MAX;
        for l in &found {
            let calls = runtime_calls(l);
            println!(
                "// a loop of nbody.main: {} words, calls {calls:?}",
                l.len()
            );
            for w in *l {
                println!("  .inst 0x{w:08x}");
            }
            if !l.iter().any(|&w| is_fsqrt(w)) {
                continue;
            }
            with_sqrt += 1;
            assert!(!l.iter().any(|&w| is_bl(w)), "the loop calls a function");
            if cfg!(debug_assertions) {
                let checks = [
                    "check_list",
                    "check_kept",
                    "check_part",
                    "check_count",
                    "check_borrow",
                    "check_empty",
                ];
                assert!(calls.iter().all(|c| checks.contains(c)), "{calls:?}");
            } else {
                assert_eq!(calls, Vec::<&str>::new());
                assert!(!l.iter().any(|&w| is_blr(w)), "the loop calls the runtime");
                if l.iter().any(|&w| is_str_d(w)) {
                    pair_loop = pair_loop.min(l.len());
                }
            }
        }
        // The energy's loops store no number, so the shortest loop that does is the pair
        // loop. It reads the elements and their count from registers.
        if !cfg!(debug_assertions) {
            assert!(pair_loop <= 102, "a pass over a pair has {pair_loop} words");
        }
        // `loops` keeps a loop and the loops around it: the pair loop, the loop over
        // `i`, the loop over the steps, and the two loops of the energy.
        assert_eq!(with_sqrt, 5);
    }

    /// Whether `w` is `ldadd` of a 64-bit word with no ordering, as `count_up` adds one.
    fn is_ldadd(w: u32) -> bool {
        w & 0xFFE0_FC00 == 0xF820_0000
    }

    /// Whether `w` is `ldxr` of a 64-bit word, as `count_down` starts its loop.
    fn is_ldxr(w: u32) -> bool {
        w & 0xFFFF_FC00 == 0xC85F_7C00
    }

    /// The bodies `a` and `b` of nbody's pair loop, and the bodies of the energy's loops,
    /// are read without a reference (plan 063), and the list moves to each `list_update`
    /// without a copy and a drop of it: no loop of `main` adds a reference. Each put
    /// comes after a take at the same index, so it moves its record over the `Unit` the
    /// take left and gives up nothing (plan 102): no loop of `main` has an `ldxr`, with
    /// which `count_down` gives up a reference.
    #[test]
    fn the_loops_of_nbody_add_no_reference_and_give_up_none() {
        let path = format!("{}/bench/lang/rift/nbody.rift", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap();
        let (ws, _) = Workspace::build(vec![("nbody.rift".into(), text)], 1);
        let main = ws.lookup("nbody", "main").unwrap();
        let f = ws.typed(main).unwrap();
        let g = generate(&[f], &[], false).expect("`main` has machine code");
        let words = &g.words[g.funcs[&(main, None)].word..];
        let is_fsqrt = |w: u32| w & 0xFFFF_FC00 == 0x1E61_C000;
        let mut counts = Vec::new();
        for l in loops(words) {
            let sqrts = l.iter().filter(|&&w| is_fsqrt(w)).count();
            if sqrts == 0 {
                continue;
            }
            let ldadd = l.iter().filter(|&&w| is_ldadd(w)).count();
            let ldxr = l.iter().filter(|&&w| is_ldxr(w)).count();
            println!(
                "// a loop of nbody.main: {} words, {sqrts} fsqrt, {ldadd} ldadd, {ldxr} ldxr",
                l.len()
            );
            counts.push((l.len(), sqrts, ldadd, ldxr));
        }
        // The pair loop, the loop over `i`, the loop over the steps, and the two loops of
        // the energy.
        assert_eq!(counts.len(), 5, "{counts:?}");
        assert!(
            counts
                .iter()
                .all(|&(_, _, ldadd, ldxr)| ldadd == 0 && ldxr == 0),
            "{counts:?}"
        );
    }

    /// `trees.check` borrows its tree (plan 068): it reads each node's tag and parts and
    /// passes the parts on borrowed, so its code adds no reference and gives none up, and
    /// copies its parameter's 16 bytes in its prologue. Printed for `clang -c` and
    /// `otool -tv`: `cargo test --release --lib the_walk_of_trees -- --nocapture`.
    #[test]
    fn the_walk_of_trees_changes_no_count() {
        let path = format!("{}/bench/lang/rift/trees.rift", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap();
        let (ws, _) = Workspace::build(vec![("trees.rift".into(), text)], 1);
        let check = ws.lookup("trees", "check").unwrap();
        let f = ws.typed(check).unwrap();
        assert!(f.borrows.has(0), "{f}");
        let g = generate(&[f], &[], false).expect("`check` has machine code");
        let words = &g.words[g.funcs[&(check, None)].word..];
        for w in words {
            println!("  .inst 0x{w:08x}");
        }
        assert_eq!(words.iter().filter(|&&w| is_ldadd(w)).count(), 0);
        assert_eq!(words.iter().filter(|&&w| is_ldxr(w)).count(), 0);
        let calls = runtime_calls(words);
        let allowed = [
            "stop",
            "steps",
            "frame",
            "check_part",
            "check_borrow",
            "check_lent",
        ];
        assert!(calls.iter().all(|c| allowed.contains(c)), "{calls:?}");
    }

    /// A loop that calls functions that borrow their parameter, with the parameter and a
    /// part of it, adds no reference and gives none up.
    #[test]
    fn a_loop_that_calls_borrowing_functions_changes_no_count() {
        let src = "module t

type Q = record {
  n: I64
  t: Text
}

type P = record {
  n: I64
  q: Q
}

function weight(p: P) -> I64 {
  return p.n + p.q.n
}

function name_length(q: Q) -> I64 {
  if q.t == \"x\" {
    return 1
  }
  return 2
}

function calls(p: P, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    total = total + weight(p) + name_length(p.q)
    i = i + 1
  }
  return total
}
";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let calls = ws.lookup("t", "calls").unwrap();
        let graph = crate::tir::Qualified::new(&ws).graph(calls);
        assert!(graph.iter().all(|f| f.borrows.has(0)), "{}", graph[0]);
        let g = generate(&graph, &[], false).expect("`calls` has machine code");
        let words = &g.words[g.funcs[&(calls, None)].word..];
        let found = loops(words);
        assert_eq!(found.len(), 1);
        let l = found[0];
        assert_eq!(l.iter().filter(|&&w| is_bl(w)).count(), 2, "{l:x?}");
        assert_eq!(l.iter().filter(|&&w| is_ldadd(w)).count(), 0, "{l:x?}");
        assert_eq!(l.iter().filter(|&&w| is_ldxr(w)).count(), 0, "{l:x?}");
    }

    /// A loop that passes its parameters to built-ins that only read them calls each
    /// built-in's entry with the addresses of the parameters' slots, and adds no
    /// reference and gives none up (plan 073).
    #[test]
    fn a_loop_of_reading_built_ins_calls_their_entries_and_changes_no_count() {
        let src = "module t

function reads(s: Text, words: List<Text>, m: Map<Text, I64>, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    total = total + text_length(s) + map_size<Text, I64>(m)
    if text_contains(s, s) && list_contains<Text>(words, s) && map_has<Text, I64>(m, s) {
      total = total + 1
    }
    i = i + 1
  }
  return total
}
";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let reads = ws.lookup("t", "reads").unwrap();
        let f = ws.typed(reads).unwrap();
        assert_eq!(f.borrows.len(), 3, "{f}");
        let g = generate(&[f], &[], false).expect("`reads` has machine code");
        let words = &g.words[g.funcs[&(reads, None)].word..];
        let found = loops(words);
        assert_eq!(found.len(), 1);
        let l = found[0];
        let calls: Vec<&str> = (runtime_calls(l).into_iter())
            .filter(|c| !c.starts_with("check_"))
            .collect();
        assert_eq!(
            calls,
            [
                "text_length",
                "map_size",
                "text_contains",
                "list_contains",
                "map_has"
            ],
            "{l:x?}"
        );
        assert_eq!(l.iter().filter(|&&w| is_ldadd(w)).count(), 0, "{l:x?}");
        assert_eq!(l.iter().filter(|&&w| is_ldxr(w)).count(), 0, "{l:x?}");
    }

    /// The counting loop of `bench/lang/rift/wordfreq.rift` calls the entries of
    /// `map_get_or` and `map_set` and nothing else on its fast path: no `rt_extern`, and
    /// no `Option` is made (plan 073). `main` prints through `rt_extern` after the loop.
    #[test]
    fn the_counting_loop_of_wordfreq_calls_the_entries_of_map_get_or_and_map_set() {
        let path = format!(
            "{}/bench/lang/rift/wordfreq.rift",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let (ws, _) = Workspace::build(vec![("wordfreq.rift".into(), text)], 1);
        let main = ws.lookup("wordfreq", "main").unwrap();
        let graph = crate::tir::Qualified::new(&ws).graph(main);
        let f = graph[0];
        let g = generate(&graph, &[], false).expect("`main` has machine code");
        let words = &g.words[g.funcs[&(main, None)].word..];
        // The shortest region that calls `map_set` is the counting loop; the others hold
        // it.
        let counting = (loops(words).into_iter())
            .map(|l| {
                (runtime_calls(l).into_iter())
                    .filter(|c| !c.starts_with("check_"))
                    .collect::<Vec<_>>()
            })
            .filter(|calls| calls.contains(&"map_set"))
            .min_by_key(Vec::len);
        assert_eq!(counting, Some(vec!["map_get_or", "map_set"]), "{f}");
    }

    /// The code of `fib` as assembler lines, for `clang -c` and `otool -tv`:
    /// `cargo test --release --lib the_code_of_fib -- --nocapture`.
    #[test]
    fn the_code_of_fib_calls_itself_twice_and_keeps_every_value_in_a_register() {
        let (ws, _) = Workspace::build(vec![("t.rift".into(), FIB.into())], 1);
        let id = ws.lookup("t", "fib").unwrap();
        let g = generate(&[ws.typed(id).unwrap()], &[], false).unwrap();
        let start = g.funcs[&(id, None)].word;
        let words = &g.words[start..];
        for w in words {
            println!("  .inst 0x{w:08x}");
        }
        // Two calls of itself, and out of line the two steps' calls of the batch's step
        // trampoline.
        assert_eq!(words.iter().filter(|&&w| is_bl(w)).count(), 4);
        assert_eq!(step_calls(words, start), 2);
        // Out of line: the overflow of `<`'s operands never stops, and neither do the
        // two `-`, whose sites are proved after `n < 2` returned (plan 097); `+`, two
        // nested-call checks, and two unwinds each call the runtime.
        assert_eq!(words.iter().filter(|&&w| is_blr(w)).count(), 5);
        // No slot: nothing is loaded from or stored at `sp` but the saved pairs.
        let slot_access = |w: u32| {
            let base = (w >> 5) & 31;
            let unsigned_offset = matches!(w & 0xFFC0_0000, 0xF940_0000 | 0xF900_0000);
            unsigned_offset && base == 31
        };
        assert!(!words.iter().any(|&w| slot_access(w)));
        assert_eq!(g.stack_size, 32 * MAX_FRAMES + RUNTIME_ROOM);
    }

    #[test]
    fn the_arithmetic_and_compares_of_every_integer_kind_call_the_runtime_only_to_stop() {
        let mut src = String::from("module t\n\n");
        for k in ["I32", "U8", "U32", "U64"] {
            let neg = if k == "I32" { "-a" } else { "a" };
            src.push_str(&format!(
                "function f_{k}(a: {k}, b: {k}) -> Bool {{
  return (a + b) - a * b < b / a + {neg} % b
}}

"
            ));
        }
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        for (k, ops) in [("I32", 7), ("U8", 6), ("U32", 6), ("U64", 6)] {
            let id = ws.lookup("t", &format!("f_{k}")).unwrap();
            let g = generate(&[ws.typed(id).unwrap()], &[], false).unwrap();
            let words = &g.words[g.funcs[&(id, None)].word..];
            // One stop for each operator, out of line, and nothing else.
            assert_eq!(runtime_calls(words), vec!["stop"; ops], "{k}");
            let sites: Vec<_> = g.sites.iter().map(|s| &s.kind).collect();
            assert!(
                sites
                    .iter()
                    .all(|s| matches!(s, SiteKind::Arith(..) | SiteKind::Neg(_))),
                "{k}: {sites:?}"
            );
        }
    }

    #[test]
    fn a_graph_of_any_value_kind_has_machine_code_and_one_with_nine_integer_arguments_has_none() {
        let src = "module t

function size(s: Text) -> I64 {
  return text_length(s)
}

function clock() -> I64
effects { clock }
{
  return now_ms() % 7
}

function small(a: I32) -> I32 {
  return a + a
}

function unsigned(a: U8, b: U32, c: U64) -> U64 {
  if a == 0 && b == 0 {
    return c * c
  }
  return c
}

function nine(a: Text, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64, h: I64, i: I64) -> I64 {
  return b
}
";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let f = |name| ws.typed(ws.lookup("t", name).unwrap()).unwrap();
        for name in ["size", "clock", "small", "unsigned", "nine"] {
            assert!(fits(f(name)), "{name}");
            assert!(generate(&[f(name)], &[], false).is_some(), "{name}");
        }
        let fib = Workspace::build(vec![("t.rift".into(), FIB.into())], 1).0;
        assert!(fits(fib.typed(fib.lookup("t", "fib").unwrap()).unwrap()));
    }

    /// An instruction of a hand-built function.
    pub(in crate::native) fn inst(dst: Option<u32>, op: Op) -> Inst {
        Inst {
            dst: dst.map(Val),
            op,
            span: crate::span::Span::default(),
        }
    }

    pub(in crate::native) fn jump(block: u32, args: &[u32]) -> End {
        End::Jump(target(block, args))
    }

    pub(in crate::native) fn target(block: u32, args: &[u32]) -> Target {
        Target {
            block: crate::tir::BlockId(block),
            args: args.iter().map(|&a| Val(a)).collect(),
        }
    }

    pub(in crate::native) fn block(
        params: &[u32],
        insts: Vec<Inst>,
        end: End,
    ) -> crate::tir::Block {
        crate::tir::Block {
            params: params.iter().map(|&p| Val(p)).collect(),
            insts,
            end,
            inlined: 0,
        }
    }

    /// A function `t.f`, symbol 0, whose first `params` values are its parameters. It
    /// must pass `tir::verify`.
    pub(in crate::native) fn hand(
        kinds: &[Kind],
        params: u32,
        ret: Kind,
        blocks: Vec<crate::tir::Block>,
    ) -> Func {
        hand_calling(0, &[], kinds, params, ret, blocks)
    }

    /// `hand`, for function `symbol` of a graph, which calls the functions `callees`.
    pub(in crate::native) fn hand_calling(
        symbol: SymbolId,
        callees: &[SymbolId],
        kinds: &[Kind],
        params: u32,
        ret: Kind,
        blocks: Vec<crate::tir::Block>,
    ) -> Func {
        let name = |s: SymbolId| -> Box<str> { format!("t.f{s}").into() };
        let f = Func {
            symbol,
            name: name(symbol),
            params: (0..params).map(Val).collect(),
            borrows: Borrows::NONE,
            ret,
            kinds: kinds.to_vec(),
            blocks,
            callees: callees
                .iter()
                .map(|&c| crate::tir::Callee {
                    symbol: c,
                    name: name(c),
                })
                .collect(),
            externs: Vec::new(),
            values: Vec::new(),
            text: "".into(),
            lambdas: Vec::new(),
            inlined: Vec::new(),
        };
        assert_eq!(crate::tir::verify(&f, false), Ok(()), "{f}");
        f
    }

    /// Runs `f`, the only function of its graph, with `args`, one word per parameter,
    /// and returns the result's word.
    fn run_hand(f: &Func, args: &[u64]) -> u64 {
        let kinds = f.params.iter().map(|&p| f.kind(p));
        let args = kinds
            .zip(args)
            .map(|(k, &w)| crate::tir::run::value(k, w))
            .collect();
        let r = run_graph(&[f], args, 1).expect("the function returns");
        crate::tir::run::word(&r)
    }

    /// Runs the first function of `graph` with `args`, with `depth` frames running
    /// including its own.
    fn run_graph(
        graph: &[&Func],
        args: Vec<Value>,
        depth: usize,
    ) -> Result<Value, typed_rt::Stopped> {
        run_graph_with_path(graph, args, depth).0
    }

    /// `run_graph`, which also returns the run's last `Err` path.
    fn run_graph_with_path(
        graph: &[&Func],
        mut args: Vec<Value>,
        depth: usize,
    ) -> (
        Result<Value, typed_rt::Stopped>,
        Option<crate::vm::ErrorPath>,
    ) {
        let code = TypedCode::build(graph, &[], false).expect("the graph has machine code");
        let mut stack = super::super::mem::Stack::new(code.stack_size()).unwrap();
        let mut counters = crate::tir::run::Counters {
            steps: 0,
            limit: 1000,
            depth,
        };
        let mut entries = 0;
        let entry = graph[0].symbol;
        let (ws, _) = Workspace::build(Vec::new(), 1);
        let mut out = Vec::new();
        let mut host = crate::host::LiveHost::new(&mut out, false);
        let run = crate::tasks::Run::new(&mut host, None, 1);
        let mut here = run.root();
        let mut error_path = None;
        let outside = typed_rt::Outside {
            ws: &ws,
            host: &mut here,
            error_path: &mut error_path,
        };
        let r = typed_rt::run(
            &code.entry(entry, None),
            graph[0],
            &mut args,
            &mut stack,
            &mut counters,
            &mut entries,
            outside,
        );
        // The function took every owned argument but those it borrows, which stay here.
        let borrows = graph[0].borrows;
        assert!(args.iter().enumerate().all(|(i, v)| borrows.has(i)
            || !matches!(
                v,
                Value::Text(_) | Value::List(_) | Value::Record(_) | Value::Variant(..)
            )));
        (r, error_path)
    }

    const I: Kind = Kind::Int(IntKind::I64);
    const V: Kind = Kind::Value;

    /// `return unbox(dup(box a))` for `a` of kind `k`, with the boxed original dropped.
    fn round_trip(k: Kind) -> Func {
        // `Unit` is a constant: a parameter of kind `Unit` takes no register.
        let params = (k != Kind::Unit) as u32;
        let mut insts = Vec::new();
        if k == Kind::Unit {
            insts.push(inst(Some(0), Op::Const(Const::Unit)));
        }
        insts.extend([
            inst(Some(1), Op::Box { a: Val(0) }),
            inst(Some(2), Op::Dup { a: Val(1) }),
            inst(None, Op::Drop { a: Val(1) }),
            inst(Some(3), Op::Unbox { a: Val(2), kind: k }),
        ]);
        hand(
            &[k, V, V, k],
            params,
            k,
            vec![block(&[], insts, End::Return(Val(3)))],
        )
    }

    #[test]
    fn each_number_kind_boxes_copies_drops_and_unboxes_inline() {
        for a in [0, 1, -1, i64::MIN, i64::MAX] {
            assert_eq!(run_hand(&round_trip(I), &[a as u64]) as i64, a);
        }
        for x in [0.0, -0.0, 2.5, f64::INFINITY, f64::NAN] {
            let r = f64::from_bits(run_hand(&round_trip(Kind::F64), &[x.to_bits()]));
            assert_eq!(r.to_bits(), x.to_bits());
        }
        for b in [0, 1] {
            assert_eq!(run_hand(&round_trip(Kind::Bool), &[b]), b);
        }
        assert_eq!(run_hand(&round_trip(Kind::Unit), &[]), 0);
        // The calls are the stub's, that of `kept_call`, which the step trampoline calls
        // `rt_steps` through, the out-of-line `Dup` and `Drop` of a map, a function
        // value, or a last reference, the stop of a count that would overflow, and the
        // drop of the frame's slots when one of those stops. A debug build adds the
        // checks of the two counts and of the two results' slots (`check_empty`).
        let words = generate(&[&round_trip(I)], &[], false).unwrap().words;
        let calls = if cfg!(debug_assertions) { 10 } else { 6 };
        assert_eq!(words.iter().filter(|&&w| is_blr(w)).count(), calls);
    }

    /// Boxes `a`, `b`, and `c`, then rotates the three owned values through a loop's
    /// parameters `n` times, and returns the first, unboxed.
    fn rotate() -> Func {
        // v0..v3: a, b, c, n. v4..v6 the boxes. b1(v7, v8, v9: Value, v10: I64).
        let kinds = [I, I, I, I, V, V, V, V, V, V, I, Kind::Bool, I, I, I, I];
        hand(
            &kinds,
            4,
            I,
            vec![
                block(
                    &[],
                    vec![
                        inst(Some(4), Op::Box { a: Val(0) }),
                        inst(Some(5), Op::Box { a: Val(1) }),
                        inst(Some(6), Op::Box { a: Val(2) }),
                        inst(Some(12), Op::Const(Const::Int(0))),
                    ],
                    jump(1, &[4, 5, 6, 12]),
                ),
                block(
                    &[7, 8, 9, 10],
                    vec![inst(
                        Some(11),
                        Op::Compare {
                            kind: I,
                            rel: Rel::Lt,
                            a: Val(10),
                            b: Val(3),
                        },
                    )],
                    End::Branch {
                        cond: Val(11),
                        then: target(2, &[]),
                        els: target(3, &[]),
                    },
                ),
                block(
                    &[],
                    vec![
                        inst(Some(13), Op::Const(Const::Int(1))),
                        inst(
                            Some(14),
                            Op::IntArith {
                                proved: crate::tir::Proved::NONE,
                                kind: IntKind::I64,
                                op: Arith::Add,
                                a: Val(10),
                                b: Val(13),
                            },
                        ),
                    ],
                    jump(1, &[8, 9, 7, 14]),
                ),
                block(
                    &[],
                    vec![
                        inst(None, Op::Drop { a: Val(8) }),
                        inst(None, Op::Drop { a: Val(9) }),
                        inst(Some(15), Op::Unbox { a: Val(7), kind: I }),
                    ],
                    End::Return(Val(15)),
                ),
            ],
        )
    }

    #[test]
    fn owned_values_rotate_through_block_parameters_with_the_cycle_slot() {
        let f = rotate();
        for n in 0..7u64 {
            let r = run_hand(&f, &[10, 20, 30, n]);
            assert_eq!(r, [10, 20, 30][n as usize % 3], "{n} rotations");
        }
    }

    fn add(dst: u32, a: u32, b: u32) -> Inst {
        inst(
            Some(dst),
            Op::IntArith {
                proved: crate::tir::Proved::NONE,
                kind: IntKind::I64,
                op: Arith::Add,
                a: Val(a),
                b: Val(b),
            },
        )
    }

    /// `f(a, c)`: `i = a + 1` is defined in a block that comes after the block it is
    /// read in. `b0: jump b2`, `b1(q): return i + q`, `b2: i = a + 1; branch c, b3, b4`,
    /// `b3: jump b1(i)`, `b4: j = a + 2; jump b1(j)`. `i` is passed to `q` from `b3` and
    /// is live into `b1`, where `q` is defined.
    fn passed_and_live() -> Func {
        // v0 a, v1 c, v2 q, v3 the sum, v4 the constant 1, v5 i, v6 the constant 2, v7 j.
        let kinds = [I, Kind::Bool, I, I, I, I, I, I];
        hand(
            &kinds,
            2,
            I,
            vec![
                block(&[], vec![], jump(2, &[])),
                block(&[2], vec![add(3, 5, 2)], End::Return(Val(3))),
                block(
                    &[],
                    vec![inst(Some(4), Op::Const(Const::Int(1))), add(5, 0, 4)],
                    End::Branch {
                        cond: Val(1),
                        then: target(3, &[]),
                        els: target(4, &[]),
                    },
                ),
                block(&[], vec![], jump(1, &[5])),
                block(
                    &[],
                    vec![inst(Some(6), Op::Const(Const::Int(2))), add(7, 0, 6)],
                    jump(1, &[7]),
                ),
            ],
        )
    }

    #[test]
    fn a_value_passed_to_a_parameter_and_live_into_its_block_keeps_a_register_of_its_own() {
        // With the parameter's register, the jump from `b4` would write `j` over `i`,
        // and the sum would be `j + j`.
        let f = passed_and_live();
        for a in [0u64, 10, 1000] {
            assert_eq!(run_hand(&f, &[a, 1]), 2 * (a + 1), "from b3");
            assert_eq!(run_hand(&f, &[a, 0]), (a + 1) + (a + 2), "from b4");
        }
        let asg = regs::assign(&f);
        assert_ne!(asg.locs[5], asg.locs[2], "{:?}", asg.locs);
    }

    /// `f0(s, n)`: returns `s` from `n` calls deep, after `Dup`ing and `Drop`ping it in
    /// every frame.
    fn pass_down() -> Func {
        // v0 s, v1 n, v2 zero, v3 n == 0, v4 minus one, v5 n - 1, v6 the result, v7 a
        // copy.
        let kinds = [V, I, I, Kind::Bool, I, I, V, V];
        hand_calling(
            0,
            &[0],
            &kinds,
            2,
            V,
            vec![
                block(
                    &[],
                    vec![
                        inst(Some(7), Op::Dup { a: Val(0) }),
                        inst(None, Op::Drop { a: Val(7) }),
                        inst(Some(2), Op::Const(Const::Int(0))),
                        inst(
                            Some(3),
                            Op::Compare {
                                kind: I,
                                rel: Rel::Eq,
                                a: Val(1),
                                b: Val(2),
                            },
                        ),
                    ],
                    End::Branch {
                        cond: Val(3),
                        then: target(1, &[]),
                        els: target(2, &[]),
                    },
                ),
                block(&[], Vec::new(), End::Return(Val(0))),
                block(
                    &[],
                    vec![
                        inst(Some(4), Op::Const(Const::Int(-1))),
                        add(5, 1, 4),
                        inst(
                            Some(6),
                            Op::Call {
                                proved: false,
                                func: 0,
                                args: vec![Val(0), Val(5)],
                                borrows: Borrows::NONE,
                            },
                        ),
                    ],
                    End::Return(Val(6)),
                ),
            ],
        )
    }

    #[test]
    fn an_owned_argument_and_result_pass_through_a_hundred_calls() {
        let f = pass_down();
        for v in [
            Value::text("hello"),
            Value::List(vec![Value::text("a"), Value::Int(2)].into()),
            Value::Int(5),
        ] {
            for n in [0, 1, 100] {
                let r = run_graph(&[&f], vec![v.clone(), Value::Int(n)], 1);
                assert_eq!(r.unwrap(), v, "{n} calls");
            }
        }
    }

    #[test]
    fn a_stop_deep_in_calls_that_pass_text_on_returns_the_stop() {
        let f = pass_down();
        // `depth` frames run already, so the call that would be one too many stops.
        let depth = MAX_FRAMES - 10;
        let r = run_graph(&[&f], vec![Value::text("deep"), Value::Int(100)], depth);
        let stop = r.unwrap_err();
        assert!(stop.message.contains("nest"), "{}", stop.message);
        assert_eq!(stop.count, 11);
    }

    /// `f1(s, a)`: holds twelve integers at once, so `x8` holds one of them, then
    /// returns `a`'s sum with them, boxed, and drops `s`. `f0(s, a)` calls it and unboxes
    /// the result.
    fn twelve_live() -> [Func; 2] {
        let mut kinds = vec![V, I];
        let mut insts = Vec::new();
        // v2..v13 = a + k for k in 1..=12, through constants v14..v25.
        kinds.extend([I; 12]);
        for k in 0..12u32 {
            kinds.push(I);
            insts.push(inst(Some(14 + k), Op::Const(Const::Int(k as i64 + 1))));
        }
        for k in 0..12u32 {
            insts.push(add(2 + k, 1, 14 + k));
        }
        // v26..v36: the running sum.
        let mut sum = 2;
        for k in 1..12u32 {
            kinds.push(I);
            insts.push(add(25 + k, sum, 2 + k));
            sum = 25 + k;
        }
        kinds.push(V);
        let boxed = kinds.len() as u32 - 1;
        insts.push(inst(Some(boxed), Op::Box { a: Val(sum) }));
        insts.push(inst(None, Op::Drop { a: Val(0) }));
        let callee = hand_calling(
            1,
            &[],
            &kinds,
            2,
            V,
            vec![block(&[], insts, End::Return(Val(boxed)))],
        );
        let caller = hand_calling(
            0,
            &[1],
            &[V, I, V, I],
            2,
            I,
            vec![block(
                &[],
                vec![
                    inst(
                        Some(2),
                        Op::Call {
                            proved: false,
                            func: 1,
                            args: vec![Val(0), Val(1)],
                            borrows: Borrows::NONE,
                        },
                    ),
                    inst(Some(3), Op::Unbox { a: Val(2), kind: I }),
                ],
                End::Return(Val(3)),
            )],
        );
        [caller, callee]
    }

    #[test]
    fn the_address_for_an_owned_result_survives_a_callee_that_uses_x8() {
        let [caller, callee] = twelve_live();
        let asg = regs::assign(&callee);
        assert!(asg.locs.contains(&Some(Loc::X(8))), "{:?}", asg.locs);
        let r = run_graph(
            &[&caller, &callee],
            vec![Value::text("s"), Value::Int(100)],
            1,
        );
        // Twelve times 100, plus 1 + 2 + ... + 12.
        assert_eq!(r.unwrap(), Value::Int(1200 + 78));
    }

    const B: Kind = Kind::Bool;

    fn record(fields: Vec<Value>) -> Value {
        Value::Record(fields.into())
    }

    fn list(items: &[i64]) -> Value {
        Value::List(
            items
                .iter()
                .map(|&i| Value::Int(i))
                .collect::<Vec<_>>()
                .into(),
        )
    }

    /// Whether the record in `v` has no other reference.
    fn unique(v: &mut Value) -> bool {
        match v {
            Value::Record(f) => f.get_mut().is_some(),
            _ => false,
        }
    }

    /// A function of one block with `insts` that returns `ret`.
    fn one_block(kinds: &[Kind], params: u32, insts: Vec<Inst>, ret: u32) -> Func {
        let kind = kinds[ret as usize];
        hand(
            kinds,
            params,
            kind,
            vec![block(&[], insts, End::Return(Val(ret)))],
        )
    }

    #[test]
    fn a_record_is_built_read_and_updated_through_the_runtime() {
        let make = one_block(
            &[V, V, V],
            2,
            vec![inst(
                Some(2),
                Op::MakeRecord {
                    fields: vec![Val(0), Val(1)],
                },
            )],
            2,
        );
        let r = run_graph(&[&make], vec![Value::text("a"), list(&[1])], 1).unwrap();
        assert_eq!(r, record(vec![Value::text("a"), list(&[1])]));
        let field = one_block(
            &[V, V],
            1,
            vec![
                inst(
                    Some(1),
                    Op::Field {
                        record: Val(0),
                        index: 1,
                    },
                ),
                inst(None, Op::Drop { a: Val(0) }),
            ],
            1,
        );
        let r = run_graph(&[&field], vec![record(vec![Value::Int(1), list(&[2])])], 1);
        assert_eq!(r.unwrap(), list(&[2]));
        let update = one_block(
            &[V, V, V],
            2,
            vec![inst(
                Some(2),
                Op::UpdateRecord {
                    base: Val(0),
                    values: vec![Val(1)],
                    positions: Box::new([1]),
                },
            )],
            2,
        );
        let base = || record(vec![Value::Int(1), Value::text("old")]);
        let want = record(vec![Value::Int(1), Value::text("new")]);
        // With one reference the record changes in place.
        let r = run_graph(&[&update], vec![base(), Value::text("new")], 1);
        assert_eq!(r.unwrap(), want);
        // With two, a copy changes, and the other reference keeps the old fields.
        let mut kept = base();
        let r = run_graph(&[&update], vec![kept.clone(), Value::text("new")], 1);
        assert_eq!(r.unwrap(), want);
        assert_eq!(kept, base());
        assert!(unique(&mut kept));
    }

    /// `f(r) = record { take_field(r, 0), r }`.
    fn take_then_keep() -> Func {
        one_block(
            &[V, V, V],
            1,
            vec![
                inst(
                    Some(1),
                    Op::TakeField {
                        record: Val(0),
                        index: 0,
                    },
                ),
                inst(
                    Some(2),
                    Op::MakeRecord {
                        fields: vec![Val(1), Val(0)],
                    },
                ),
            ],
            2,
        )
    }

    #[test]
    fn take_field_moves_the_field_out_of_a_record_with_one_reference_and_copies_it_from_one_with_two()
     {
        let f = take_then_keep();
        let fresh = || record(vec![list(&[1, 2]), Value::Int(3)]);
        // One reference: the field moves out and leaves `Unit` in the record.
        let r = run_graph(&[&f], vec![fresh()], 1).unwrap();
        assert_eq!(
            r,
            record(vec![
                list(&[1, 2]),
                record(vec![Value::Unit, Value::Int(3)])
            ])
        );
        // Two: the field is copied, and the record is unchanged.
        let mut kept = fresh();
        let r = run_graph(&[&f], vec![kept.clone()], 1).unwrap();
        assert_eq!(r, record(vec![list(&[1, 2]), fresh()]));
        assert_eq!(kept, fresh());
        // The result holds the other reference.
        assert!(!unique(&mut kept));
        drop(r);
        assert!(unique(&mut kept));
    }

    /// The address of the fields of the record or case `v`.
    fn fields_address(v: &Value) -> *const u8 {
        match v {
            Value::Record(f) | Value::Variant(_, Some(f)) => f.as_ptr(),
            other => panic!("{other:?} has no fields"),
        }
    }

    #[test]
    fn field_number_and_payload_number_load_each_kind_inline() {
        let values = vec![
            Value::Int(-5),
            Value::F64(2.5),
            Value::Bool(true),
            Value::Unit,
            Value::Int(i64::MAX),
        ];
        let kinds = [I, Kind::F64, B, Kind::Unit, Kind::Int(IntKind::U64)];
        for case in [false, true] {
            for (index, &k) in kinds.iter().enumerate() {
                let op = if case {
                    Op::PayloadNumber {
                        a: Val(0),
                        index: index as u16,
                    }
                } else {
                    Op::FieldNumber {
                        record: Val(0),
                        index: index as u16,
                    }
                };
                let f = one_block(
                    &[V, k],
                    1,
                    vec![inst(Some(1), op), inst(None, Op::Drop { a: Val(0) })],
                    1,
                );
                let arg = if case {
                    Value::variant(7, values.clone())
                } else {
                    record(values.clone())
                };
                let r = run_graph(&[&f], vec![arg], 1).unwrap();
                assert_eq!(r, values[index], "{case} {index}");
                // No runtime call reads the number.
                let words = generate(&[&f], &[], false).unwrap().words;
                let calls = runtime_calls(&words);
                assert!(
                    !calls.iter().any(|c| matches!(*c, "field" | "payload")),
                    "{calls:?}"
                );
            }
        }
    }

    /// `f(r) = record { field(r, index), r }`.
    fn field_then_keep(index: u16) -> Func {
        one_block(
            &[V, V, V],
            1,
            vec![
                inst(
                    Some(1),
                    Op::Field {
                        record: Val(0),
                        index,
                    },
                ),
                inst(
                    Some(2),
                    Op::MakeRecord {
                        fields: vec![Val(1), Val(0)],
                    },
                ),
            ],
            2,
        )
    }

    #[test]
    fn an_owned_field_is_copied_with_a_reference_added_inline_or_by_the_runtime_for_a_map() {
        let text = Value::text("t");
        let map = Value::Map(crate::value::Map::default());
        let func = Value::Func(crate::value::Func::new(
            crate::value::Callee::Named(0),
            Vec::new(),
        ));
        let inner = record(vec![Value::Int(1)]);
        let some = Value::variant(1, vec![Value::Int(2)]);
        let fields = vec![
            text.clone(),
            map.clone(),
            func.clone(),
            inner.clone(),
            some.clone(),
            Value::Variant(0, None),
            list(&[]),
            list(&[4, 5]),
            Value::Int(3),
        ];
        for (index, want) in fields.iter().enumerate() {
            let f = field_then_keep(index as u16);
            let before = want.count();
            let r = run_graph(&[&f], vec![record(fields.clone())], 1).unwrap();
            // The copy holds one more reference while it lives, beside the record's.
            let Value::Record(parts) = &r else {
                panic!("a record")
            };
            assert_eq!(parts[0].count(), before.map(|n| n + 2), "{want:?}");
            assert_eq!(r, record(vec![want.clone(), record(fields.clone())]));
            drop(r);
            assert_eq!(want.count(), before, "{want:?}");
        }
        drop(fields);
        for v in [&text, &map, &func, &inner, &some] {
            assert_eq!(v.count(), Some(1), "{v:?}");
        }
        // A map and a function value go to the runtime, out of line.
        let words = generate(&[&field_then_keep(1)], &[], false).unwrap().words;
        assert!(runtime_calls(&words).contains(&"field"));
    }

    /// `f(r, x, t) = update r [1: x, 2: t]`: a number and an owned value.
    fn update_two() -> Func {
        one_block(
            &[V, Kind::F64, V, V],
            3,
            vec![inst(
                Some(3),
                Op::UpdateRecord {
                    base: Val(0),
                    values: vec![Val(1), Val(2)],
                    positions: [1, 2].into(),
                },
            )],
            3,
        )
    }

    #[test]
    fn an_update_writes_a_record_with_one_reference_in_place_and_copies_a_shared_one() {
        let f = update_two();
        let old = Value::text("old");
        let fresh = || record(vec![Value::Int(1), Value::F64(0.5), old.clone()]);
        let want = record(vec![Value::Int(1), Value::F64(2.5), Value::text("new")]);
        let args = |r: Value| vec![r, Value::F64(2.5), Value::text("new")];
        // One reference: the same allocation comes back, and the old text is given up.
        let r = fresh();
        let at = fields_address(&r);
        let out = run_graph(&[&f], args(r), 1).unwrap();
        assert_eq!(out, want);
        assert_eq!(fields_address(&out), at);
        assert_eq!(old.count(), Some(1));
        // Two: a copy changes, and the other holder sees no change.
        let kept = fresh();
        let out = run_graph(&[&f], args(kept.clone()), 1).unwrap();
        assert_eq!(out, want);
        assert_ne!(fields_address(&out), fields_address(&kept));
        assert_eq!(kept, fresh());
        assert_eq!(kept.count(), Some(1));
        assert_eq!(old.count(), Some(2));
        // The shared record goes to the runtime, out of line.
        let words = generate(&[&f], &[], false).unwrap().words;
        assert!(runtime_calls(&words).contains(&"update_record"));
    }

    /// `f(a) = { drop a; () }`.
    fn drop_only() -> Func {
        one_block(
            &[V, Kind::Unit],
            1,
            vec![
                inst(Some(1), Op::Const(Const::Unit)),
                inst(None, Op::Drop { a: Val(0) }),
            ],
            1,
        )
    }

    /// `f(a) = { b = dup a; drop a; b }`.
    fn dup_drop() -> Func {
        one_block(
            &[V, V],
            1,
            vec![
                inst(Some(1), Op::Dup { a: Val(0) }),
                inst(None, Op::Drop { a: Val(0) }),
            ],
            1,
        )
    }

    #[test]
    fn dup_and_drop_of_each_kind_of_value_keep_its_count() {
        let (f, last) = (dup_drop(), drop_only());
        let values = [
            Value::text("abc"),
            record(vec![Value::text("x")]),
            Value::variant(2, vec![Value::Int(1)]),
            Value::Variant(3, None),
            list(&[]),
            list(&[1, 2, 3]),
            Value::List(vec![Value::text("y")].into()),
            Value::Map(crate::value::Map::default()),
            Value::Func(crate::value::Func::new(
                crate::value::Callee::Named(0),
                Vec::new(),
            )),
            Value::Int(9),
            Value::Unit,
        ];
        for v in values {
            let start = v.count();
            // The test holds another reference, so both run inline.
            assert_eq!(run_graph(&[&f], vec![v.clone()], 1).unwrap(), v);
            assert_eq!(v.count(), start, "{v:?}");
            // The run's `Drop` gives up one of two references inline.
            assert_eq!(
                run_graph(&[&last], vec![v.clone()], 1).unwrap(),
                Value::Unit
            );
            assert_eq!(v.count(), start, "{v:?}");
            // The test gives up its own: the run frees the value.
            assert_eq!(run_graph(&[&last], vec![v], 1).unwrap(), Value::Unit);
        }
    }

    /// `run` of `RECORD_LOOP`: a loop that reads two number fields of a record and updates
    /// one of them.
    const RECORD_LOOP: &str = "module t

type P = record {
  x: F64
  v: F64
  n: I64
}

function run(p: P, steps: I64) -> P {
  var q = p
  var i = 0
  while i < steps {
    q = P { ..q, x: q.x + q.v * 0.01 }
    i = i + 1
  }
  return q
}
";

    /// The loop of `RECORD_LOOP` reads its fields and updates its record inline: no `bl`
    /// or `blr` runs between the loop's start and its jump back, and the record changes
    /// in place. Printed for `clang -c` and `otool -tv`:
    /// `cargo test --release --lib a_loop_that_reads_two_number_fields -- --nocapture`.
    #[test]
    fn a_loop_that_reads_two_number_fields_and_updates_one_calls_nothing_on_the_fast_path() {
        let (ws, _) = Workspace::build(vec![("t.rift".into(), RECORD_LOOP.into())], 1);
        let f = ws.typed(ws.lookup("t", "run").unwrap()).unwrap();
        println!("{f}");
        let g = generate(&[f], &[], false).expect("the function has machine code");
        let words = &g.words[g.funcs[&(f.symbol, None)].word..];
        let found = loops(words);
        assert_eq!(found.len(), 1);
        let l = found[0];
        println!("// the loop of t.run: {} words", l.len());
        for w in l {
            println!("  .inst 0x{w:08x}");
        }
        assert!(!l.iter().any(|&w| is_bl(w)), "the loop calls: {l:x?}");
        let calls = runtime_calls(l);
        if cfg!(debug_assertions) {
            let checks = ["check_part", "check_empty"];
            assert!(calls.iter().all(|c| checks.contains(c)), "{calls:?}");
        } else {
            assert_eq!(calls, Vec::<&str>::new());
            assert!(!l.iter().any(|&w| is_blr(w)), "the loop calls: {l:x?}");
        }
        let p = record(vec![Value::F64(1.0), Value::F64(2.0), Value::Int(3)]);
        let at = fields_address(&p);
        let out = run_graph(&[f], vec![p, Value::Int(100)], 1).unwrap();
        assert_eq!(fields_address(&out), at);
        let Value::Record(parts) = &out else {
            panic!("a record")
        };
        let mut x = 1.0f64;
        for _ in 0..100 {
            x += 2.0 * 0.01;
        }
        assert_eq!(parts[0], Value::F64(x));
        assert_eq!(parts[2], Value::Int(3));
    }

    #[test]
    fn cases_are_built_tested_and_read_inline_and_through_the_runtime() {
        let with_value = one_block(
            &[V, V],
            1,
            vec![inst(
                Some(1),
                Op::MakeVariant {
                    tag: 3,
                    values: vec![Val(0)],
                },
            )],
            1,
        );
        let r = run_graph(&[&with_value], vec![Value::text("x")], 1).unwrap();
        assert_eq!(r, Value::variant(3, vec![Value::text("x")]));
        // A case without values is written and dropped inline.
        let bare = one_block(
            &[V, V],
            0,
            vec![
                inst(
                    Some(0),
                    Op::MakeVariant {
                        tag: 0xBEEF,
                        values: Vec::new(),
                    },
                ),
                inst(None, Op::Drop { a: Val(0) }),
                inst(
                    Some(1),
                    Op::MakeVariant {
                        tag: 5,
                        values: Vec::new(),
                    },
                ),
            ],
            1,
        );
        assert_eq!(
            run_graph(&[&bare], Vec::new(), 1).unwrap(),
            Value::Variant(5, None)
        );
        let words = generate(&[&bare], &[], false).unwrap().words;
        // The stub's call, that of `kept_call`, which the step trampoline calls
        // `rt_steps` through, the out-of-line `Drop` of a value with a count of 1, a
        // map, or a function value, the drop of the frame's slots after it stops, and
        // in a debug build the check of the `Drop` and of the slot of each of the two
        // results (`check_empty`).
        let calls = if cfg!(debug_assertions) { 7 } else { 4 };
        assert_eq!(words.iter().filter(|&&w| is_blr(w)).count(), calls);
        let tag_is = one_block(
            &[V, B],
            1,
            vec![
                inst(Some(1), Op::TagIs { a: Val(0), tag: 3 }),
                inst(None, Op::Drop { a: Val(0) }),
            ],
            1,
        );
        let cases = [
            (Value::variant(3, vec![Value::Int(1)]), true),
            (Value::Variant(3, None), true),
            (Value::Variant(4, None), false),
            (Value::Variant(3 | 1 << 8, None), false),
            (Value::variant(0, vec![Value::text("x")]), false),
        ];
        for (v, want) in cases {
            let r = run_graph(&[&tag_is], vec![v.clone()], 1).unwrap();
            assert_eq!(r, Value::Bool(want), "{v:?}");
        }
        // `TagIs` calls nothing: the stub's call, that of `kept_call`, which the step
        // trampoline calls `rt_steps` through, the `Drop`, and the frame's drop, and in
        // a debug build the check that the operand is a case and that of the `Drop`.
        let words = generate(&[&tag_is], &[], false).unwrap().words;
        let calls = if cfg!(debug_assertions) { 6 } else { 4 };
        assert_eq!(words.iter().filter(|&&w| is_blr(w)).count(), calls);
        let payload = one_block(
            &[V, V],
            1,
            vec![
                inst(
                    Some(1),
                    Op::Payload {
                        a: Val(0),
                        index: 1,
                    },
                ),
                inst(None, Op::Drop { a: Val(0) }),
            ],
            1,
        );
        let case = Value::variant(2, vec![Value::Int(7), Value::text("second")]);
        assert_eq!(
            run_graph(&[&payload], vec![case], 1).unwrap(),
            Value::text("second")
        );
    }

    #[test]
    fn owned_values_compare_by_value() {
        for rel in [Rel::Eq, Rel::Ne] {
            let f = one_block(
                &[V, V, B],
                2,
                vec![
                    inst(
                        Some(2),
                        Op::CompareValue {
                            rel,
                            a: Val(0),
                            b: Val(1),
                        },
                    ),
                    inst(None, Op::Drop { a: Val(0) }),
                    inst(None, Op::Drop { a: Val(1) }),
                ],
                2,
            );
            let r = |a: Value, b: Value| run_graph(&[&f], vec![a, b], 1).unwrap();
            let p = || record(vec![Value::Int(1), Value::text("a")]);
            let eq = rel == Rel::Eq;
            assert_eq!(r(p(), p()), Value::Bool(eq));
            let q = record(vec![Value::Int(1), Value::text("b")]);
            assert_eq!(r(p(), q), Value::Bool(!eq));
            let c = || Value::variant(1, vec![list(&[1, 2])]);
            assert_eq!(r(c(), c()), Value::Bool(eq));
            assert_eq!(r(c(), Value::Variant(1, None)), Value::Bool(!eq));
        }
    }

    #[test]
    fn err_made_and_err_passed_record_their_function_and_span() {
        let at = |start, end| crate::span::Span { start, end };
        let f = one_block(
            &[V],
            1,
            vec![
                Inst {
                    dst: None,
                    op: Op::ErrMade { a: Val(0) },
                    span: at(3, 9),
                },
                Inst {
                    dst: None,
                    op: Op::ErrPassed { a: Val(0) },
                    span: at(20, 21),
                },
            ],
            0,
        );
        let err = Value::variant(1, vec![Value::text("bad")]);
        let (r, path) = run_graph_with_path(&[&f], vec![err.clone()], 1);
        assert_eq!(r.unwrap(), err);
        let path = path.expect("the run made an `Err`");
        assert_eq!(path.made, Some((0, at(3, 9))));
        assert_eq!(path.passed, [(0, at(20, 21))]);
        assert_eq!(path.omitted, 0);
    }

    /// `f1(r)` holds `r` and a case of it, tests the case, and stops on the side it
    /// takes: no `match` arm matched. `f0(r)` holds a record and a case of `r` while it
    /// calls `f1(r)`.
    fn stop_holding_shapes() -> [Func; 2] {
        let caller = hand_calling(
            0,
            &[1],
            &[V, V, V, V, V, I],
            1,
            I,
            vec![block(
                &[],
                vec![
                    inst(Some(1), Op::Dup { a: Val(0) }),
                    inst(
                        Some(2),
                        Op::MakeRecord {
                            fields: vec![Val(1)],
                        },
                    ),
                    inst(Some(3), Op::Dup { a: Val(0) }),
                    inst(
                        Some(4),
                        Op::MakeVariant {
                            tag: 2,
                            values: vec![Val(3)],
                        },
                    ),
                    inst(
                        Some(5),
                        Op::Call {
                            proved: false,
                            func: 1,
                            args: vec![Val(0)],
                            borrows: Borrows::NONE,
                        },
                    ),
                    inst(None, Op::Drop { a: Val(2) }),
                    inst(None, Op::Drop { a: Val(4) }),
                ],
                End::Return(Val(5)),
            )],
        );
        let callee = hand_calling(
            1,
            &[],
            &[V, V, V, Kind::Bool, I],
            1,
            I,
            vec![
                block(
                    &[],
                    vec![
                        inst(Some(1), Op::Dup { a: Val(0) }),
                        inst(
                            Some(2),
                            Op::MakeVariant {
                                tag: 1,
                                values: vec![Val(1)],
                            },
                        ),
                        inst(Some(3), Op::TagIs { a: Val(2), tag: 1 }),
                    ],
                    End::Branch {
                        cond: Val(3),
                        then: target(1, &[]),
                        els: target(2, &[]),
                    },
                ),
                // A block that only stops is reached with the values the other side
                // gives up (`tir::verify`).
                block(
                    &[],
                    vec![],
                    End::Stop {
                        message: "no arm matched".into(),
                        span: crate::span::Span { start: 4, end: 8 },
                    },
                ),
                block(
                    &[],
                    vec![
                        inst(None, Op::Drop { a: Val(0) }),
                        inst(None, Op::Drop { a: Val(2) }),
                        inst(Some(4), Op::Const(Const::Int(0))),
                    ],
                    End::Return(Val(4)),
                ),
            ],
        );
        [caller, callee]
    }

    const F: Kind = Kind::F64;
    const U: Kind = Kind::Unit;

    /// The callee of a function value of a hand-built graph.
    fn callee_of(v: &Value) -> crate::value::Callee {
        match v {
            Value::Func(f) => f.0.callee,
            other => panic!("{other:?} is not a function value"),
        }
    }

    #[test]
    fn func_ref_makes_a_function_value_of_a_named_function() {
        let f = one_block(&[V], 0, vec![inst(Some(0), Op::FuncRef(9))], 0);
        let r = run_graph(&[&f], Vec::new(), 1).unwrap();
        assert_eq!(callee_of(&r), crate::value::Callee::Named(9));
        let Value::Func(func) = &r else {
            unreachable!()
        };
        assert!(func.0.captures.is_empty());
    }

    /// A symbol for the target of a function value in a hand-built graph: a prelude
    /// function with a body, which `vm::value_target` does not take for one the runtime
    /// implements.
    fn body_symbol() -> SymbolId {
        let (ws, _) = Workspace::build(Vec::new(), 1);
        ws.lookup("prelude", "list_map").unwrap()
    }

    /// Function `target(a, x, b, l)` with `ret` its result's kind: `a + list_len(l)`,
    /// `x + x`, `!b`, `l`, or `()`, dropping `l` where it does not return it.
    fn four_kinds(target: SymbolId, ret: Kind) -> Func {
        // v0 a, v1 x, v2 b, v3 l, v4 the result.
        let (insts, kinds) = match ret {
            Kind::Int(_) => (
                vec![
                    inst(Some(5), Op::ListLen { list: Val(3) }),
                    inst(None, Op::Drop { a: Val(3) }),
                    add(4, 0, 5),
                ],
                vec![I, F, B, V, I, I],
            ),
            Kind::F64 => (
                vec![
                    inst(None, Op::Drop { a: Val(3) }),
                    inst(
                        Some(4),
                        Op::F64Arith {
                            op: Arith::Add,
                            a: Val(1),
                            b: Val(1),
                        },
                    ),
                ],
                vec![I, F, B, V, F],
            ),
            Kind::Bool => (
                vec![
                    inst(None, Op::Drop { a: Val(3) }),
                    inst(Some(4), Op::Not { a: Val(2) }),
                ],
                vec![I, F, B, V, B],
            ),
            Kind::Value => (
                vec![inst(Some(4), Op::Dup { a: Val(3) })],
                vec![I, F, B, V, V],
            ),
            Kind::Unit => (
                vec![
                    inst(None, Op::Drop { a: Val(3) }),
                    inst(Some(4), Op::Const(Const::Unit)),
                ],
                vec![I, F, B, V, U],
            ),
        };
        let mut insts = insts;
        if ret == Kind::Value {
            insts.push(inst(None, Op::Drop { a: Val(3) }));
        }
        hand_calling(
            target,
            &[],
            &kinds,
            4,
            ret,
            vec![block(&[], insts, End::Return(Val(4)))],
        )
    }

    /// `f0(a, x, b, l)`: calls `target` of `four_kinds` as a function value with the four
    /// values boxed, and unboxes the result to `ret`.
    fn call_four_kinds(target: SymbolId, ret: Kind) -> Func {
        // v4 the function value, v5..v7 the boxes, v8 the boxed result, v9 unboxed.
        let mut kinds = vec![I, F, B, V, V, V, V, V, V];
        let mut insts = vec![
            inst(Some(4), Op::FuncRef(target)),
            inst(Some(5), Op::Box { a: Val(0) }),
            inst(Some(6), Op::Box { a: Val(1) }),
            inst(Some(7), Op::Box { a: Val(2) }),
            inst(
                Some(8),
                Op::CallValue {
                    f: Val(4),
                    args: vec![Val(5), Val(6), Val(7), Val(3)],
                    lent: false,
                },
            ),
        ];
        let out = if ret == Kind::Value {
            8
        } else {
            kinds.push(ret);
            insts.push(inst(
                Some(9),
                Op::Unbox {
                    a: Val(8),
                    kind: ret,
                },
            ));
            9
        };
        hand_calling(
            0,
            &[target],
            &kinds,
            4,
            ret,
            vec![block(&[], insts, End::Return(Val(out)))],
        )
    }

    #[test]
    fn a_value_call_unboxes_each_kind_of_argument_and_boxes_each_kind_of_result() {
        let args = || {
            vec![
                Value::Int(40),
                Value::F64(1.25),
                Value::Bool(true),
                list(&[1, 2]),
            ]
        };
        let want = [
            (I, Value::Int(42)),
            (F, Value::F64(2.5)),
            (B, Value::Bool(false)),
            (V, list(&[1, 2])),
            (U, Value::Unit),
        ];
        let symbol = body_symbol();
        for (kind, want) in want {
            let (caller, target) = (call_four_kinds(symbol, kind), four_kinds(symbol, kind));
            let r = run_graph(&[&caller, &target], args(), 1);
            assert_eq!(r.unwrap(), want, "{kind:?}");
        }
    }

    /// `f0(a, x, b, l)` makes function value 0 of its own, capturing `a`, `x`, and `b`
    /// boxed and `l`, and calls it with 10. The function value returns a record of its
    /// parameter and its captures: `stop` divides its parameter by zero first.
    fn closure_of_four(stop: bool) -> Func {
        // The function value: v0 y, v1 a, v2 x, v3 b, v4 l; v5..v8 boxes, v9 the record.
        let mut insts = vec![
            inst(Some(5), Op::Box { a: Val(0) }),
            inst(Some(6), Op::Box { a: Val(1) }),
            inst(Some(7), Op::Box { a: Val(2) }),
            inst(Some(8), Op::Box { a: Val(3) }),
            inst(
                Some(9),
                Op::MakeRecord {
                    fields: vec![Val(5), Val(6), Val(7), Val(8), Val(4)],
                },
            ),
        ];
        let mut kinds = vec![I, I, F, B, V, V, V, V, V, V];
        if stop {
            kinds.extend([I, I]);
            insts.insert(0, inst(Some(10), Op::Const(Const::Int(0))));
            insts.insert(
                1,
                inst(
                    Some(11),
                    Op::IntArith {
                        proved: crate::tir::Proved::NONE,
                        kind: IntKind::I64,
                        op: Arith::Div,
                        a: Val(0),
                        b: Val(10),
                    },
                ),
            );
        }
        let lambda = hand_calling(
            0,
            &[],
            &kinds,
            5,
            V,
            vec![block(&[], insts, End::Return(Val(9)))],
        );
        // The owner: v4..v6 boxes, v7 the function value, v8 ten, v9 its box, v10 the
        // result, v11 a copy of `l` held over the call.
        let mut owner = hand_calling(
            0,
            &[],
            &[I, F, B, V, V, V, V, V, I, V, V, V],
            4,
            V,
            vec![block(
                &[],
                vec![
                    inst(Some(11), Op::Dup { a: Val(3) }),
                    inst(Some(4), Op::Box { a: Val(0) }),
                    inst(Some(5), Op::Box { a: Val(1) }),
                    inst(Some(6), Op::Box { a: Val(2) }),
                    inst(
                        Some(7),
                        Op::MakeClosure {
                            index: 0,
                            captures: vec![Val(4), Val(5), Val(6), Val(3)],
                        },
                    ),
                    inst(Some(8), Op::Const(Const::Int(10))),
                    inst(Some(9), Op::Box { a: Val(8) }),
                    inst(
                        Some(10),
                        Op::CallValue {
                            f: Val(7),
                            args: vec![Val(9)],
                            lent: false,
                        },
                    ),
                    inst(None, Op::Drop { a: Val(11) }),
                ],
                End::Return(Val(10)),
            )],
        );
        owner.lambdas.push(lambda);
        owner
    }

    #[test]
    fn a_function_value_gets_a_capture_of_each_kind_and_its_argument() {
        let f = closure_of_four(false);
        let held = record(vec![list(&[7]), Value::text("held")]);
        let r = run_graph(
            &[&f],
            vec![
                Value::Int(-3),
                Value::F64(0.5),
                Value::Bool(true),
                held.clone(),
            ],
            1,
        );
        let want = record(vec![
            Value::Int(10),
            Value::Int(-3),
            Value::F64(0.5),
            Value::Bool(true),
            held,
        ]);
        assert_eq!(r.unwrap(), want);
    }

    #[test]
    fn a_stop_inside_a_function_value_drops_its_captures_and_the_callers_frame() {
        let f = closure_of_four(true);
        let mut kept = record(vec![list(&[1, 2, 3]), Value::text("kept")]);
        for _ in 0..3 {
            let args = vec![
                Value::Int(1),
                Value::F64(0.5),
                Value::Bool(false),
                kept.clone(),
            ];
            let stop = run_graph(&[&f], args, 1).unwrap_err();
            assert_eq!(stop.message, "division by zero");
            // The function value's frame and the caller's, both with the owner's symbol.
            assert_eq!(stop.count, 2);
            assert_eq!(stop.frame(0).0, 0);
            assert_eq!(stop.frame(1).0, 0);
            // The captures, the copy the caller held, and the function value are gone.
            assert!(unique(&mut kept));
        }
    }

    #[test]
    fn a_value_call_of_a_prelude_function_runs_it_and_its_error_stops_at_the_call() {
        let (ws, _) = Workspace::build(Vec::new(), 1);
        let symbol = |name| ws.lookup("prelude", name).unwrap();
        let (text_of_int, text_slice) = (symbol("text_of_int"), symbol("text_slice"));
        // f(n) = text_of_int as a value, called with n boxed.
        let show = one_block(
            &[I, V, V, V],
            1,
            vec![
                inst(Some(1), Op::FuncRef(text_of_int)),
                inst(Some(2), Op::Box { a: Val(0) }),
                inst(
                    Some(3),
                    Op::CallValue {
                        f: Val(1),
                        args: vec![Val(2)],
                        lent: false,
                    },
                ),
            ],
            3,
        );
        let r = run_graph(&[&show], vec![Value::Int(-17)], 1);
        assert_eq!(r.unwrap(), Value::text("-17"));
        // f(s, a, b) = text_slice as a value, which stops outside the text.
        let at = crate::span::Span { start: 2, end: 5 };
        let mut call = inst(
            Some(6),
            Op::CallValue {
                f: Val(3),
                args: vec![Val(0), Val(4), Val(5)],
                lent: false,
            },
        );
        call.span = at;
        let cut = one_block(
            &[V, I, I, V, V, V, V],
            3,
            vec![
                inst(Some(3), Op::FuncRef(text_slice)),
                inst(Some(4), Op::Box { a: Val(1) }),
                inst(Some(5), Op::Box { a: Val(2) }),
                call,
            ],
            6,
        );
        let ok = run_graph(
            &[&cut],
            vec![Value::text("abcd"), Value::Int(1), Value::Int(3)],
            1,
        );
        assert_eq!(ok.unwrap(), Value::text("bc"));
        let args = vec![Value::text("ab"), Value::Int(0), Value::Int(10)];
        let stop = run_graph(&[&cut], args, 1).unwrap_err();
        assert!(stop.message.contains("outside"), "{}", stop.message);
        assert_eq!(stop.count, 1);
        assert_eq!(stop.frame(0), (0, at));
    }

    #[test]
    fn a_value_call_of_a_target_without_machine_code_panics_with_the_typed_interpreters_message() {
        // The graph does not hold `list_map`: a hole in the rules of `qualify` that the
        // runtime function finds. Its panic stops the code and comes out of `run`.
        let f = one_block(
            &[V, V],
            0,
            vec![
                inst(Some(0), Op::FuncRef(body_symbol())),
                inst(
                    Some(1),
                    Op::CallValue {
                        f: Val(0),
                        args: Vec::new(),
                        lent: false,
                    },
                ),
            ],
            1,
        );
        let panic = std::panic::catch_unwind(|| run_graph(&[&f], Vec::new(), 1)).unwrap_err();
        let message = panic.downcast_ref::<String>().expect("a formatted message");
        assert_eq!(
            message,
            "a function value calls `prelude.list_map`, which has no typed form in this run"
        );
    }

    /// `f(l, i)`: takes element `i` of `l` out, drops it, and puts 100 in its place.
    fn put_hundred() -> Func {
        // v2 the element, v3 a hundred, v4 its box, v5 the list.
        one_block(
            &[V, I, V, I, V, V],
            2,
            vec![
                inst(
                    Some(2),
                    Op::ListTakeAt {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(None, Op::Drop { a: Val(2) }),
                inst(Some(3), Op::Const(Const::Int(100))),
                inst(Some(4), Op::Box { a: Val(3) }),
                inst(
                    Some(5),
                    Op::ListPutAt {
                        list: Val(0),
                        index: Val(1),
                        value: Val(4),
                    },
                ),
            ],
            5,
        )
    }

    #[test]
    fn list_take_at_changes_a_list_with_one_reference_in_place_and_copies_one_with_two() {
        let f = put_hundred();
        // One reference: the result is the same list, changed.
        let one = Value::List(vec![Value::text("a"), Value::Int(2), list(&[3])].into());
        let at = one.as_list().as_ptr();
        let r = run_graph(&[&f], vec![one, Value::Int(1)], 1).unwrap();
        assert_eq!(
            r,
            Value::List(vec![Value::text("a"), Value::Int(100), list(&[3])].into())
        );
        assert_eq!(r.as_list().as_ptr(), at);
        // Two: a copy changes, and the other reference keeps the old elements.
        let kept = list(&[5, 6, 7]);
        let r = run_graph(&[&f], vec![kept.clone(), Value::Int(2)], 1).unwrap();
        assert_eq!(r, list(&[5, 6, 100]));
        assert_ne!(r.as_list().as_ptr(), kept.as_list().as_ptr());
        assert_eq!(kept, list(&[5, 6, 7]));
        // An index outside the list stops at the take, which drops the list.
        let stop = run_graph(&[&f], vec![kept.clone(), Value::Int(3)], 1).unwrap_err();
        assert_eq!(stop.message, "index 3 is outside the list (length 3)");
        assert_eq!(stop.count, 1);
    }

    /// The loops of `words`: for each backward branch of a block's jump, the words from
    /// its target to it. A loop whose test is written again at its end (plan 099) goes
    /// back with a conditional branch, from the test to the body, so its region is one
    /// pass without the test before the first; any other loop goes back with a `b`.
    /// Out-of-line code goes back with a backward `b` too, from after the function's
    /// blocks to the instruction after the one it does the work of. Loops written in the
    /// source nest, so a region that starts inside another and ends past it is such a
    /// jump (the blocks come before the out-of-line code), and so is a `b` right after
    /// the `cbnz x0` or `cbnz x16` that tests a runtime call's status (`x16` after a call
    /// that keeps every register): a loop's jump back comes after its step or the moves
    /// of its arguments. Such a `cbnz` itself goes back when the code that stops was
    /// written before it: it comes right after a call, the load of the steps left, or the
    /// `ldp` that gives back the last registers a debug check kept.
    fn loops(words: &[u32]) -> Vec<&[u32]> {
        let mut regions = Vec::new();
        let tests_status =
            |w: u32| w & 0xFF00_001F == 0xB500_0000 || w & 0xFF00_001F == 0xB500_0010;
        let steps_load = {
            let mut a = Asm::new();
            a.ldr_x(STEPS, CONTEXT, STEPS_LEFT);
            a.finish().unwrap()[0]
        };
        // `ldp x, x, [sp], #16`.
        let gives_back = |w: u32| w & 0xFFFF_83E0 == 0xA8C1_03E0;
        for (k, &w) in words.iter().enumerate() {
            let offset = if w & 0xFC00_0000 == 0x1400_0000 {
                if k > 0 && tests_status(words[k - 1]) {
                    continue;
                }
                // The 26-bit offset in words, sign-extended.
                ((w << 6) as i32) >> 6
            } else if w & 0xFF00_0010 == 0x5400_0000 || w & 0x7E00_0000 == 0x3400_0000 {
                let after_call = k > 0
                    && (is_bl(words[k - 1])
                        || is_blr(words[k - 1])
                        || gives_back(words[k - 1])
                        || words[k - 1] == steps_load);
                if tests_status(w) && after_call {
                    continue;
                }
                // The retry of a count's `ldxr` and `stlxr` is no loop of the source.
                if k > 0 && words[k - 1] & 0xFFE0_FC00 == 0xC800_FC00 {
                    continue;
                }
                // The 19-bit offset in words, sign-extended.
                ((w << 8) as i32) >> 13
            } else {
                continue;
            };
            if offset < 0 {
                regions.push(((k as i64 + offset as i64) as usize, k));
            }
        }
        let crosses = |(a, b): (usize, usize), (c, d): (usize, usize)| a < c && c <= b && b < d;
        (regions.iter())
            .filter(|&&r| !regions.iter().any(|&o| crosses(o, r)))
            .map(|&(start, end)| &words[start..=end])
            .collect()
    }

    /// Whether `w` loads or stores a list element: `ldr` or `str` of an `x` or `d`
    /// register with a register offset shifted by 3, or `ldrb` or `strb` with a register
    /// offset.
    fn is_element_access(w: u32) -> bool {
        matches!(
            w & 0xFFE0_FC00,
            0xF860_7800 | 0xF820_7800 | 0xFC60_7800 | 0xFC20_7800 | 0x3860_6800 | 0x3820_6800
        )
    }

    /// The loops of the code of `name` in `src` that read or write a list element, each
    /// printed as assembler lines with its count of words.
    fn element_loops(file: &str, src: &str, name: &str) -> Vec<Vec<u32>> {
        let module = file.trim_end_matches(".rift");
        let (ws, _) = Workspace::build(vec![(file.into(), src.into())], 1);
        let f = ws.typed(ws.lookup(module, name).unwrap()).unwrap();
        println!("{f}");
        let g = generate(&[f], &[], false).expect("the function has machine code");
        let words = &g.words[g.funcs[&(f.symbol, None)].word..];
        let found: Vec<Vec<u32>> = loops(words)
            .into_iter()
            .filter(|l| l.iter().any(|&w| is_element_access(w)))
            .map(|l| l.to_vec())
            .collect();
        for l in &found {
            println!("// a loop of {module}.{name}: {} words", l.len());
            for w in l {
                println!("  .inst 0x{w:08x}");
            }
        }
        found
    }

    /// The loops of `sieve` and a loop over `F64` lists read and write their lists inline:
    /// no `bl` or `blr` runs between a loop's start and its jump back, and the runtime
    /// calls are out of line, after the function's blocks. The loops are printed for
    /// `clang -c` and `otool -tv`:
    /// `cargo test --release --lib the_list_loops_of_sieve -- --nocapture`.
    #[test]
    fn the_list_loops_of_sieve_and_of_f64_lists_call_no_runtime_function_on_the_fast_path() {
        let path = format!("{}/bench/lang/rift/sieve.rift", env!("CARGO_MANIFEST_DIR"));
        let sieve = std::fs::read_to_string(&path).unwrap();
        let advance = "module t

function advance(xs: List<F64>, vs: List<F64>) -> List<F64> {
  var out = xs
  var i = 0
  while i < list_length<F64>(out) {
    out = list_set<F64>(out, i, out[i] + vs[i] * 0.01)
    i = i + 1
  }
  return out
}
";

        // The push loop, the outer loop, and the inner loop of `sieve`; the outer loop
        // holds the inner one.
        let found = element_loops("sieve.rift", &sieve, "main");
        assert_eq!(found.len(), 3);
        let found_advance = element_loops("t.rift", advance, "advance");
        assert_eq!(found_advance.len(), 1);
        for l in found.iter().chain(&found_advance) {
            assert!(
                !l.iter().any(|&w| is_bl(w)),
                "a loop calls a function: {l:x?}"
            );
            // A debug build checks what the inline code found, and that a list a function
            // borrows is still alive.
            let calls = runtime_calls(l);
            if cfg!(debug_assertions) {
                let checks = ["check_list", "check_kept", "check_lent", "check_empty"];
                assert!(calls.iter().all(|c| checks.contains(c)), "{calls:?}");
            } else {
                assert_eq!(calls, Vec::<&str>::new());
                assert!(!l.iter().any(|&w| is_blr(w)), "a loop calls: {l:x?}");
            }
        }
        // The inner loop of `sieve` is the shortest: one `strb` per element.
        let inner = found.iter().min_by_key(|l| l.len()).unwrap();
        assert_eq!(inner.iter().filter(|&&w| is_element_access(w)).count(), 1);
        if !cfg!(debug_assertions) {
            assert!(inner.len() <= 40, "{} words", inner.len());
        }
    }

    /// `f(l, i, x)` of element kind `k`: reads element `i`, sets element `i` to `x`, and
    /// pushes the element read; returns the list.
    fn get_set_push(k: Kind) -> Func {
        // v0 the list, v1 the index, v2 the number, v3 the element read, v4 the list
        // after the set, v5 after the push.
        one_block(
            &[V, I, k, k, V, V],
            3,
            vec![
                inst(
                    Some(3),
                    Op::ListGet {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(
                    Some(4),
                    Op::ListSet {
                        list: Val(0),
                        index: Val(1),
                        value: Val(2),
                    },
                ),
                inst(
                    Some(5),
                    Op::ListPush {
                        list: Val(4),
                        value: Val(3),
                    },
                ),
            ],
            5,
        )
    }

    #[test]
    fn a_list_of_values_that_holds_numbers_reaches_the_flat_instructions_through_the_runtime() {
        // A list built from several elements may mix tags; it is stored as values. Every
        // flat instruction finds another kind and calls the runtime, which reads and
        // writes it as values.
        let f = get_set_push(I);
        let mixed = || Value::List(vec![Value::Int(7), Value::text("a")].into());
        let r = run_graph(&[&f], vec![mixed(), Value::Int(0), Value::Int(9)], 1).unwrap();
        assert_eq!(
            r,
            Value::List(vec![Value::Int(9), Value::text("a"), Value::Int(7)].into())
        );
        assert_eq!(r.as_list().kind(), crate::items::Kind::Values);
        // `vm::list_set` and `vm::list_push`, which the typed interpreter calls, give the
        // same.
        let set = crate::vm::list_set(mixed(), 0, Value::Int(9)).unwrap();
        assert_eq!(crate::vm::list_push(set, Value::Int(7)), r);
        let stop = run_graph(&[&f], vec![mixed(), Value::Int(2), Value::Int(9)], 1).unwrap_err();
        assert_eq!(stop.message, "index 2 is outside the list (length 2)");
    }

    #[test]
    fn the_flat_instructions_write_in_place_only_a_list_with_one_reference_and_room() {
        for (k, items, x, want) in [
            (
                I,
                vec![Value::Int(1), Value::Int(-2)],
                Value::Int(i64::MIN),
                vec![Value::Int(i64::MIN), Value::Int(-2), Value::Int(1)],
            ),
            (
                F,
                vec![Value::F64(1.5), Value::F64(-0.0)],
                Value::F64(f64::INFINITY),
                vec![Value::F64(f64::INFINITY), Value::F64(-0.0), Value::F64(1.5)],
            ),
            (
                B,
                vec![Value::Bool(true), Value::Bool(false)],
                Value::Bool(false),
                vec![Value::Bool(false), Value::Bool(false), Value::Bool(true)],
            ),
        ] {
            let f = get_set_push(k);
            let word = crate::tir::run::word(&x);
            let x = || crate::tir::run::value(k, word);
            // One reference, full: the set is in place, and the push grows the list.
            let one = Value::List(items.clone().into());
            let r = run_graph(&[&f], vec![one, Value::Int(0), x()], 1).unwrap();
            assert_eq!(
                format!("{r:?}"),
                format!("{:?}", Value::List(want.clone().into()))
            );
            // Two references: the set copies, and the other keeps its elements.
            let kept = Value::List(items.clone().into());
            let at = kept.as_list().as_ptr();
            let r = run_graph(&[&f], vec![kept.clone(), Value::Int(0), x()], 1).unwrap();
            assert_eq!(
                format!("{r:?}"),
                format!("{:?}", Value::List(want.clone().into()))
            );
            assert_ne!(r.as_list().as_ptr(), at);
            assert_eq!(kept, Value::List(items.clone().into()));
            // The result has room after its growth: a second run changes it in place.
            let at = r.as_list().as_ptr();
            let again = run_graph(&[&f], vec![r, Value::Int(2), x()], 1).unwrap();
            assert_eq!(again.as_list().as_ptr(), at);
            assert_eq!(again.as_list().len(), 4);
            // Outside the list: the read stops first, and the list is dropped.
            for i in [-1, 2, i64::MAX] {
                let l = Value::List(items.clone().into());
                let stop = run_graph(&[&f], vec![l, Value::Int(i), x()], 1).unwrap_err();
                assert_eq!(
                    stop.message,
                    format!("index {i} is outside the list (length 2)")
                );
            }
        }
        // The empty list holds no allocation: every instruction takes the runtime path.
        let f = get_set_push(I);
        let stop = run_graph(
            &[&f],
            vec![
                Value::List(Default::default()),
                Value::Int(0),
                Value::Int(1),
            ],
            1,
        )
        .unwrap_err();
        assert_eq!(stop.message, "index 0 is outside the list (length 0)");
    }

    #[test]
    fn map_take_at_and_map_put_at_change_a_map_in_place_and_keep_the_key() {
        // f(m, k, d): takes the value of `k` out, or `d`, and puts it back with `k`
        // appended to it: the key stays in its slot over the take.
        // v3 the value, v4 a copy of k, v5 the new value, v6 the map.
        let f = one_block(
            &[V, V, V, V, V, V, V],
            3,
            vec![
                inst(
                    Some(3),
                    Op::MapTakeAt {
                        map: Val(0),
                        key: Val(1),
                        default: Val(2),
                    },
                ),
                inst(Some(4), Op::Dup { a: Val(1) }),
                inst(
                    Some(5),
                    Op::Concat {
                        a: Val(3),
                        b: Val(4),
                    },
                ),
                inst(None, Op::Drop { a: Val(3) }),
                inst(None, Op::Drop { a: Val(4) }),
                inst(
                    Some(6),
                    Op::MapPutAt {
                        map: Val(0),
                        key: Val(1),
                        value: Val(5),
                    },
                ),
            ],
            6,
        );
        let map_of = |entries: &[(&str, &str)]| {
            let mut m = Value::Map(crate::value::Map::default());
            for (k, v) in entries {
                crate::vm::map_put_at(&mut m, crate::value::Key(Value::text(k)), Value::text(v));
            }
            m
        };
        let run = |m: Value, k: &str| {
            let args = vec![m, Value::text(k), Value::text("new:")];
            run_graph(&[&f], args, 1).unwrap()
        };
        assert_eq!(run(map_of(&[("a", "x")]), "a"), map_of(&[("a", "xa")]));
        assert_eq!(
            run(map_of(&[("a", "x")]), "b"),
            map_of(&[("a", "x"), ("b", "new:b")])
        );
        let kept = map_of(&[("a", "x")]);
        assert_eq!(run(kept.clone(), "a"), map_of(&[("a", "xa")]));
        assert_eq!(kept, map_of(&[("a", "x")]));
    }

    #[test]
    fn a_stop_drops_the_records_and_cases_of_every_frame() {
        let [caller, callee] = stop_holding_shapes();
        let mut kept = record(vec![list(&[1, 2, 3]), Value::text("t")]);
        for _ in 0..3 {
            let r = run_graph(&[&caller, &callee], vec![kept.clone()], 1);
            let stop = r.unwrap_err();
            assert_eq!(stop.message, "no arm matched");
            assert_eq!(stop.count, 2);
            assert_eq!(stop.frame(0), (1, crate::span::Span { start: 4, end: 8 }));
            // Both frames dropped every reference to the record they held.
            assert!(unique(&mut kept));
        }
    }

    /// `f(l, i, x)`: reads element `i` of `l`, takes it out, and puts `x` in its place;
    /// returns the list of the copy read, the element taken, and the list.
    fn read_take_put() -> Func {
        // v3 the copy, v4 the element taken, v5 the list after the put, v6 the result.
        one_block(
            &[V, I, V, V, V, V, V],
            3,
            vec![
                inst(
                    Some(3),
                    Op::Index {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(
                    Some(4),
                    Op::ListTakeAt {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(
                    Some(5),
                    Op::ListPutAt {
                        list: Val(0),
                        index: Val(1),
                        value: Val(2),
                    },
                ),
                inst(
                    Some(6),
                    Op::MakeList {
                        items: vec![Val(3), Val(4), Val(5)],
                    },
                ),
            ],
            6,
        )
    }

    fn texts(items: &[&str]) -> Value {
        Value::List(
            items
                .iter()
                .map(|t| Value::text(t))
                .collect::<Vec<_>>()
                .into(),
        )
    }

    /// Lists of every kind of element, with and without a pointer, and lists of numbers,
    /// which reach the instructions of owned values from a generic function and take the
    /// runtime path; each with a value of its element type.
    fn every_element() -> Vec<(Value, Value)> {
        let inner = record(vec![Value::Int(1), Value::text("r")]);
        let case = Value::variant(2, vec![Value::text("v")]);
        let map = Value::Map(crate::value::Map::default());
        let values = |v: Vec<Value>| Value::List(v.into());
        vec![
            (values(vec![inner.clone(), inner.clone()]), inner),
            (values(vec![case.clone(), Value::Variant(0, None)]), case),
            (
                values(vec![list(&[1]), Value::List(Default::default())]),
                list(&[2]),
            ),
            (values(vec![map.clone(), map.clone()]), map),
            (values(vec![Value::Unit, Value::Unit]), Value::Unit),
            (list(&[5, 6]), Value::Int(9)),
            (
                values(vec![Value::Bool(true), Value::Bool(false)]),
                Value::Bool(true),
            ),
            (
                Value::List(crate::items::Items::from_f64s(&[0.5, -0.0])),
                Value::F64(2.0),
            ),
        ]
    }

    #[test]
    fn index_take_and_put_change_a_list_of_values_in_place_only_with_one_reference() {
        let f = read_take_put();
        let run = |l: Value, i: i64, x: Value| run_graph(&[&f], vec![l, Value::Int(i), x], 1);
        // One reference: the copy and the element taken are the old element, and the
        // list is the same allocation with the new one.
        let one = texts(&["a", "b", "c"]);
        let at = one.as_list().as_ptr();
        let r = run(one, 1, Value::text("z")).unwrap();
        let parts = r.as_list().values();
        assert_eq!(parts[0], Value::text("b"));
        assert_eq!(parts[1], Value::text("b"));
        assert_eq!(parts[2], texts(&["a", "z", "c"]));
        assert_eq!(parts[2].as_list().as_ptr(), at);
        // Two: the take copies, and the other reference keeps every element.
        let kept = texts(&["a", "b", "c"]);
        let r = run(kept.clone(), 2, Value::text("z")).unwrap();
        let parts = r.as_list().values();
        assert_eq!(parts[1], Value::text("c"));
        assert_eq!(parts[2], texts(&["a", "b", "z"]));
        assert_ne!(parts[2].as_list().as_ptr(), kept.as_list().as_ptr());
        assert_eq!(kept, texts(&["a", "b", "c"]));
        for (l, x) in every_element() {
            let (first, old) = (l.as_list().get(0).unwrap(), l.as_list().get(1).unwrap());
            let want = Value::List(vec![first, x.clone()].into());
            let held = [old.clone(), x.clone()];
            let counts: Vec<Option<usize>> = held.iter().map(Value::count).collect();
            let kind = l.as_list().kind();
            let r = run(l.clone(), 1, x.clone()).unwrap();
            let parts = r.as_list().values();
            assert_eq!(parts[0], old, "{l:?}");
            assert_eq!(parts[1], old, "{l:?}");
            assert_eq!(parts[2], want, "{l:?}");
            assert_eq!(parts[2].as_list().kind(), kind, "{l:?}");
            drop(r);
            // The run gave up every reference it added.
            let after: Vec<Option<usize>> = held.iter().map(Value::count).collect();
            assert_eq!(after, counts, "{l:?}");
        }
        // Outside the list, and the empty list: the read stops first, with the message of
        // `vm::list_item`, and the list and the value are dropped.
        for (l, i) in [
            (texts(&["a", "b"]), -1),
            (texts(&["a", "b"]), 2),
            (texts(&["a", "b"]), i64::MAX),
            (Value::List(Default::default()), 0),
        ] {
            let len = l.as_list().len();
            let stop = run(l, i, Value::text("z")).unwrap_err();
            assert_eq!(
                stop.message,
                format!("index {i} is outside the list (length {len})")
            );
            assert_eq!(stop.count, 1);
        }
    }

    /// `run` of `LIST_LOOPS` reads a record of its list by index and in a `for` loop;
    /// `move` takes one out with `list_update`, updates it, and puts it back.
    const LIST_LOOPS: &str = "module t

type P = record {
  x: F64
  v: F64
}

function run(ps: List<P>, steps: I64) -> F64 {
  var t = 0.0
  var i = 0
  while i < steps {
    const p = ps[i % 2]
    t = t + p.x
    i = i + 1
  }
  for q in ps {
    t = t + q.v
  }
  return t
}

function move(ps: List<P>, steps: I64) -> List<P> {
  var out = ps
  var i = 0
  while i < steps {
    out = list_update<P>(out, 1, fn(p: P) -> P { return P { ..p, x: p.x + p.v } })
    i = i + 1
  }
  return out
}
";

    /// The typed form of `name` in `LIST_LOOPS` and the runtime calls of each of its
    /// loops, after checking that each loop has `bls` calls (`bl`) of other code. The
    /// loops are printed.
    fn list_loops(ws: &Workspace, name: &str, bls: usize) -> (Func, Vec<Vec<&'static str>>) {
        let f = ws.typed(ws.lookup("t", name).unwrap()).unwrap();
        println!("{f}");
        let g = generate(&[f], &[], false).expect("the function has machine code");
        let words = &g.words[g.funcs[&(f.symbol, None)].word..];
        let found = loops(words);
        for l in &found {
            println!("// a loop of t.{name}: {} words", l.len());
            for w in *l {
                println!("  .inst 0x{w:08x}");
            }
            let calls = l.iter().filter(|&&w| is_bl(w)).count();
            assert_eq!(calls, bls, "the loop calls: {l:x?}");
        }
        (f.clone(), found.iter().map(|l| runtime_calls(l)).collect())
    }

    /// A loop that reads a record from a list, by index and in a `for` loop, calls
    /// nothing; a loop that takes one out with `list_update`, updates it, and puts it
    /// back calls nothing either: the body of its function value, written at the call, is
    /// lowered in place of the call (plan 062); and it changes the list in place.
    /// Printed for `clang -c` and `otool -tv`:
    /// `cargo test --release --lib loops_over_a_list_of_records -- --nocapture`.
    #[test]
    fn loops_over_a_list_of_records_read_take_and_put_without_a_runtime_call() {
        let (ws, _) = Workspace::build(vec![("t.rift".into(), LIST_LOOPS.into())], 1);
        let checks = [
            "check_list",
            "check_kept",
            "check_part",
            "check_count",
            "check_borrow",
            "check_lent",
            "check_empty",
        ];
        // The `while` loop and the `for` loop. `run` borrows its list (plan 068), so it
        // does not drop it before it returns.
        let (run, reads) = list_loops(&ws, "run", 0);
        assert!(run.borrows.has(0), "{run}");
        assert_eq!(reads.len(), 2);
        for calls in &reads {
            if cfg!(debug_assertions) {
                assert!(calls.iter().all(|c| checks.contains(c)), "{calls:?}");
            } else {
                assert_eq!(*calls, Vec::<&str>::new());
            }
        }
        let (moving, moves) = list_loops(&ws, "move", 0);
        let calls: Vec<&str> = (moves.iter().flatten().copied())
            .filter(|c| !checks.contains(c))
            .collect();
        assert_eq!(calls, Vec::<&str>::new());
        let p = |x: f64, v: f64| record(vec![Value::F64(x), Value::F64(v)]);
        let ps = || Value::List(vec![p(1.0, 0.5), p(2.0, 0.25)].into());
        let r = run_graph(&[&run], vec![ps(), Value::Int(10)], 1).unwrap();
        assert_eq!(r, Value::F64(5.0 * 1.0 + 5.0 * 2.0 + 0.75));
        let one = ps();
        let at = one.as_list().as_ptr();
        let r = run_graph(&[&moving], vec![one, Value::Int(4)], 1).unwrap();
        assert_eq!(r.as_list().as_ptr(), at);
        assert_eq!(r, Value::List(vec![p(1.0, 0.5), p(3.0, 0.25)].into()));
    }

    /// `f(l, i, x, y)`: sets element `i` of `l` to the owned value `x`, then pushes the
    /// owned value `y`; returns the list.
    fn set_push_owned() -> Func {
        // v4 the list after the set, v5 after the push.
        one_block(
            &[V, I, V, V, V, V],
            4,
            vec![
                inst(
                    Some(4),
                    Op::ListSet {
                        list: Val(0),
                        index: Val(1),
                        value: Val(2),
                    },
                ),
                inst(
                    Some(5),
                    Op::ListPush {
                        list: Val(4),
                        value: Val(3),
                    },
                ),
            ],
            5,
        )
    }

    #[test]
    fn set_and_push_of_an_owned_value_write_in_place_only_a_list_with_one_reference_and_room() {
        let f = set_push_owned();
        let run = |l: Value, i: i64, x: Value, y: Value| {
            run_graph(&[&f], vec![l, Value::Int(i), x, y], 1)
        };
        // One reference, full: the set is in place, and the push grows the list.
        let r = run(texts(&["a", "b"]), 0, Value::text("x"), Value::text("y")).unwrap();
        assert_eq!(r, texts(&["x", "b", "y"]));
        // The result has room after its growth: a second run changes it in place.
        let at = r.as_list().as_ptr();
        let again = run(r, 2, Value::text("z"), Value::text("w")).unwrap();
        assert_eq!(again.as_list().as_ptr(), at);
        assert_eq!(again, texts(&["x", "b", "z", "w"]));
        // Two references: the set copies, and the other keeps its elements.
        let kept = texts(&["a", "b"]);
        let r = run(kept.clone(), 1, Value::text("x"), Value::text("y")).unwrap();
        assert_eq!(r, texts(&["a", "x", "y"]));
        assert_ne!(r.as_list().as_ptr(), kept.as_list().as_ptr());
        assert_eq!(kept, texts(&["a", "b"]));
        for (l, x) in every_element() {
            let (old, kept) = (l.as_list().get(0).unwrap(), l.as_list().get(1).unwrap());
            let want = Value::List(vec![x.clone(), kept, x.clone()].into());
            let held = [old.clone(), x.clone()];
            let counts: Vec<Option<usize>> = held.iter().map(Value::count).collect();
            let kind = l.as_list().kind();
            let r = run(l.clone(), 0, x.clone(), x.clone()).unwrap();
            assert_eq!(r, want, "{l:?}");
            assert_eq!(r.as_list().kind(), kind, "{l:?}");
            // In place, with room, through the same instructions again.
            let at = r.as_list().as_ptr();
            let again = run(r, 1, x.clone(), x.clone()).unwrap();
            assert_eq!(again.as_list().len(), 4, "{l:?}");
            assert_eq!(again.as_list().get(1), Some(x.clone()), "{l:?}");
            assert_eq!(again.as_list().as_ptr(), at, "{l:?}");
            drop(again);
            let after: Vec<Option<usize>> = held.iter().map(Value::count).collect();
            assert_eq!(after, counts, "{l:?}");
        }
        // Outside the list, and the empty list: the set stops, and the list and both
        // values are dropped.
        for (l, i) in [
            (texts(&["a", "b"]), -1),
            (texts(&["a", "b"]), 2),
            (texts(&["a", "b"]), i64::MAX),
            (Value::List(Default::default()), 0),
        ] {
            let len = l.as_list().len();
            let stop = run(l, i, Value::text("x"), Value::text("y")).unwrap_err();
            assert_eq!(
                stop.message,
                format!("index {i} is outside the list (length {len})")
            );
            assert_eq!(stop.count, 1);
        }
    }

    // Plan 072: machine code tests each fact about a list or a record once in a block,
    // on the path through the fast paths before it. Each function below runs on inputs
    // where a test that was wrongly left out would read or write the wrong memory: a
    // list whose kind the runtime path handled, an index outside the list, a list or a
    // record now shared, an address that a call has overwritten, and a block entered
    // again from its own end.

    /// `f(l, i, j)`: reads elements `i` and `j` of a list of `I64` and returns their sum.
    fn two_gets() -> Func {
        // v3 and v4 the elements, v5 the sum.
        one_block(
            &[V, I, I, I, I, I],
            3,
            vec![
                inst(
                    Some(3),
                    Op::ListGet {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(
                    Some(4),
                    Op::ListGet {
                        list: Val(0),
                        index: Val(2),
                    },
                ),
                add(5, 3, 4),
                inst(None, Op::Drop { a: Val(0) }),
            ],
            5,
        )
    }

    #[test]
    fn a_second_read_of_a_list_whose_first_read_took_the_runtime_path_tests_the_kind_again() {
        let _everywhere = RelyEverywhere::set();
        let f = two_gets();
        let run = |l: Value, i: i64, j: i64| {
            run_graph(&[&f], vec![l, Value::Int(i), Value::Int(j)], 1).map_err(|s| s.message)
        };
        assert_eq!(run(list(&[3, 4, 5]), 0, 2), Ok(Value::Int(8)));
        assert_eq!(run(list(&[3, 4, 5]), 1, 1), Ok(Value::Int(8)));
        // A list of values that holds numbers: both reads take the runtime path. A second
        // read that kept the first one's kind would read the tag word of element 1.
        let mixed = || Value::List(vec![Value::Int(7), Value::text("a"), Value::Int(5)].into());
        assert_eq!(run(mixed(), 0, 2), Ok(Value::Int(12)));
        assert_eq!(run(mixed(), 2, 2), Ok(Value::Int(10)));
        for (i, j, bad) in [(0, 3, 3), (3, 0, 3), (1, -1, -1)] {
            let stop = run(list(&[3, 4, 5]), i, j).unwrap_err();
            assert_eq!(stop, format!("index {bad} is outside the list (length 3)"));
        }
    }

    /// `f(l, x, j)`: pushes `x` to a list of `I64` and reads element `j` of the result.
    fn push_then_get() -> Func {
        // v3 the list after the push, v4 the element.
        one_block(
            &[V, I, I, V, I],
            3,
            vec![
                inst(
                    Some(3),
                    Op::ListPush {
                        list: Val(0),
                        value: Val(1),
                    },
                ),
                inst(
                    Some(4),
                    Op::ListGet {
                        list: Val(3),
                        index: Val(2),
                    },
                ),
                inst(None, Op::Drop { a: Val(3) }),
            ],
            4,
        )
    }

    #[test]
    fn a_read_after_a_push_tests_the_index_against_the_new_length() {
        let _everywhere = RelyEverywhere::set();
        let f = push_then_get();
        let run = |l: Value, x: i64, j: i64| {
            run_graph(&[&f], vec![l, Value::Int(x), Value::Int(j)], 1).map_err(|s| s.message)
        };
        assert_eq!(run(list(&[1, 2]), 9, 2), Ok(Value::Int(9)));
        assert_eq!(run(list(&[1, 2]), 9, 0), Ok(Value::Int(1)));
        let stop = run(list(&[1, 2]), 9, 3).unwrap_err();
        assert_eq!(stop, "index 3 is outside the list (length 3)");
        // The push of a number to a list of values takes the runtime path, and the list
        // stays a list of values: the read must test its kind.
        let mixed = || Value::List(vec![Value::Int(7), Value::text("a")].into());
        assert_eq!(run(mixed(), 9, 2), Ok(Value::Int(9)));
        assert_eq!(run(mixed(), 9, 0), Ok(Value::Int(7)));
        // The empty list takes the runtime path too, and has one element after.
        assert_eq!(
            run(Value::List(Default::default()), 4, 0),
            Ok(Value::Int(4))
        );
        let stop = run(Value::List(Default::default()), 4, 1).unwrap_err();
        assert_eq!(stop, "index 1 is outside the list (length 1)");
    }

    /// `f(l, i, x)`: borrows element `i` of `l`, tests whether it equals `x`, then takes
    /// it out and puts it back; returns the list and the test, boxed.
    fn borrow_then_take() -> Func {
        // v3 the element borrowed, v4 the test, v5 the element taken, v6 the list after
        // the put, v7 the test boxed, v8 the result.
        one_block(
            &[V, I, V, V, B, V, V, V, V],
            3,
            vec![
                inst(
                    Some(3),
                    Op::Borrow {
                        holder: Val(0),
                        part: Part::Element(Val(1)),
                    },
                ),
                inst(
                    Some(4),
                    Op::CompareValue {
                        rel: Rel::Eq,
                        a: Val(3),
                        b: Val(2),
                    },
                ),
                inst(None, Op::Drop { a: Val(2) }),
                inst(
                    Some(5),
                    Op::ListTakeAt {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(
                    Some(6),
                    Op::ListPutAt {
                        list: Val(0),
                        index: Val(1),
                        value: Val(5),
                    },
                ),
                inst(Some(7), Op::Box { a: Val(4) }),
                inst(
                    Some(8),
                    Op::MakeList {
                        items: vec![Val(6), Val(7)],
                    },
                ),
            ],
            8,
        )
    }

    #[test]
    fn a_take_after_a_borrow_that_took_the_runtime_path_tests_the_kind_again() {
        let _everywhere = RelyEverywhere::set();
        let f = borrow_then_take();
        // Lists of numbers take the runtime path of the borrow, and must take that of
        // the take too: a take that kept the borrow's kind would move 16 bytes out of a
        // list of 8-byte numbers.
        for (l, _) in every_element() {
            for i in 0..2 {
                let element = l.as_list().get(i).expect("two elements");
                for (x, equal) in [(element, true), (Value::text("none"), false)] {
                    let args = vec![l.clone(), Value::Int(i as i64), x];
                    let r = run_graph(&[&f], args, 1).unwrap();
                    let want = Value::List(vec![l.clone(), Value::Bool(equal)].into());
                    assert_eq!(r, want, "{l:?} at {i}");
                }
            }
            let args = vec![l.clone(), Value::Int(2), Value::Unit];
            let stop = run_graph(&[&f], args, 1).unwrap_err();
            assert_eq!(stop.message, "index 2 is outside the list (length 2)");
        }
    }

    /// `f(l, i, x)`: takes element `i` out of `l` and puts it back, copies the list,
    /// then takes element `i` out again and puts `x` in its place; returns the copy and
    /// the list.
    fn take_dup_take() -> Func {
        // v3 the element, v4 the list, v5 its copy, v6 the element again, v7 the list
        // after the second put, v8 the result.
        one_block(
            &[V, I, V, V, V, V, V, V, V],
            3,
            vec![
                inst(
                    Some(3),
                    Op::ListTakeAt {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(
                    Some(4),
                    Op::ListPutAt {
                        list: Val(0),
                        index: Val(1),
                        value: Val(3),
                    },
                ),
                inst(Some(5), Op::Dup { a: Val(4) }),
                inst(
                    Some(6),
                    Op::ListTakeAt {
                        list: Val(4),
                        index: Val(1),
                    },
                ),
                inst(None, Op::Drop { a: Val(6) }),
                inst(
                    Some(7),
                    Op::ListPutAt {
                        list: Val(4),
                        index: Val(1),
                        value: Val(2),
                    },
                ),
                inst(
                    Some(8),
                    Op::MakeList {
                        items: vec![Val(5), Val(7)],
                    },
                ),
            ],
            8,
        )
    }

    #[test]
    fn a_take_after_a_copy_of_the_list_tests_its_count_again() {
        let _everywhere = RelyEverywhere::set();
        let f = take_dup_take();
        let run = |l: Value, i: i64| run_graph(&[&f], vec![l, Value::Int(i), Value::text("z")], 1);
        // The copy shares the list: the second take must copy it, so the copy keeps
        // element `i`.
        let r = run(texts(&["a", "b", "c"]), 1).unwrap();
        assert_eq!(
            r,
            Value::List(vec![texts(&["a", "b", "c"]), texts(&["a", "z", "c"])].into())
        );
        let stop = run(texts(&["a", "b", "c"]), 3).unwrap_err();
        assert_eq!(stop.message, "index 3 is outside the list (length 3)");
    }

    /// `f(l, i, x, y)`: takes element `i` out of `l` and drops it, puts `x` there, then
    /// puts `y` there; returns the list.
    fn take_put_put() -> Func {
        // v4 the element, v5 the list after the first put, v6 after the second.
        one_block(
            &[V, I, V, V, V, V, V],
            4,
            vec![
                inst(
                    Some(4),
                    Op::ListTakeAt {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(None, Op::Drop { a: Val(4) }),
                inst(
                    Some(5),
                    Op::ListPutAt {
                        list: Val(0),
                        index: Val(1),
                        value: Val(2),
                    },
                ),
                inst(
                    Some(6),
                    Op::ListPutAt {
                        list: Val(5),
                        index: Val(1),
                        value: Val(3),
                    },
                ),
            ],
            6,
        )
    }

    /// A record of one number, to tell records apart.
    fn numbered(n: i64) -> Value {
        record(vec![Value::Int(n)])
    }

    /// Lets the code made on this thread rely on a fact in a function of one block
    /// (`facts::tests::EVERYWHERE`), until the value is dropped.
    struct RelyEverywhere;

    impl RelyEverywhere {
        fn set() -> RelyEverywhere {
            crate::native::facts::tests::EVERYWHERE.set(true);
            RelyEverywhere
        }
    }

    impl Drop for RelyEverywhere {
        fn drop(&mut self) {
            crate::native::facts::tests::EVERYWHERE.set(false);
        }
    }

    #[test]
    fn a_second_put_at_an_index_gives_up_the_value_the_first_put_wrote() {
        let _everywhere = RelyEverywhere::set();
        let f = take_put_put();
        let l = || Value::List(vec![numbered(0), numbered(1), numbered(2)].into());
        for i in 0..3 {
            let (mut x, y) = (numbered(10), numbered(11));
            let args = vec![l(), Value::Int(i), x.clone(), y.clone()];
            let r = run_graph(&[&f], args, 1).unwrap();
            let mut expected = vec![numbered(0), numbered(1), numbered(2)];
            expected[i as usize] = y;
            assert_eq!(r, Value::List(expected.into()));
            // The first put moved `x` over the `Unit` the take left and gave up nothing.
            // The second put found `x` there, not `Unit`: a put that kept the take's
            // word for it would write over `x` and never give it up.
            assert!(unique(&mut x), "the list still holds the first value put");
        }
        let args = vec![l(), Value::Int(3), numbered(10), numbered(11)];
        let stop = run_graph(&[&f], args, 1).unwrap_err();
        assert_eq!(stop.message, "index 3 is outside the list (length 3)");
    }

    /// `f(l, i, a, b, c, d, e, x)`: takes element `i` out of `l` and drops it, reads the
    /// elements at `a` to `e` and drops each, then puts `x` at `i`; returns the list.
    fn take_reads_put() -> Func {
        // v8 the element taken, v9 to v13 the elements read, v14 the list after the put.
        let mut insts = vec![
            inst(
                Some(8),
                Op::ListTakeAt {
                    list: Val(0),
                    index: Val(1),
                },
            ),
            inst(None, Op::Drop { a: Val(8) }),
        ];
        for k in 0..5 {
            insts.push(inst(
                Some(9 + k),
                Op::Index {
                    list: Val(0),
                    index: Val(2 + k),
                },
            ));
            insts.push(inst(None, Op::Drop { a: Val(9 + k) }));
        }
        insts.push(inst(
            Some(14),
            Op::ListPutAt {
                list: Val(0),
                index: Val(1),
                value: Val(7),
            },
        ));
        one_block(&[V, I, I, I, I, I, I, V, V, V, V, V, V, V, V], 8, insts, 14)
    }

    #[test]
    fn a_taken_index_stays_inside_the_list_through_more_reads_than_the_facts_hold() {
        let _everywhere = RelyEverywhere::set();
        let f = take_reads_put();
        // Five reads at other index values, one more than the facts of a slot name. The
        // taken index must not be the one forgotten: the slow path of each read tests
        // the `Unit` at it again, which reads the element there, and the put relies on
        // the index and on the `Unit`.
        let facts = regs::assign(&f).facts;
        let known: Vec<&Known> = (0..f.blocks[0].insts.len())
            .filter_map(|ii| facts.known(0, ii))
            .collect();
        assert_eq!(known.len(), 7);
        for (n, k) in known.iter().enumerate() {
            let after = &k.after;
            assert!(
                after.taken.is_none_or(|i| after.inside.contains(&i)),
                "list instruction {n}: {after:?}"
            );
        }
        for k in &known[1..6] {
            assert_eq!(k.after.taken, Some(Val(1)), "{:?}", k.after);
        }
        let put = known[6];
        assert!(put.kind && put.unique && put.inside && put.taken, "{put:?}");
        // The runs. A map is read through the runtime call, after which the facts are
        // tested again, the `Unit` at the taken index too.
        let map = Value::Map(crate::value::Map::default());
        let items = |map_at: usize| {
            let mut items: Vec<Value> = (0..6).map(numbered).collect();
            items[map_at] = map.clone();
            items
        };
        for (taken, reads, map_at) in [
            (0, [1, 2, 3, 4, 5], 1),
            (0, [1, 2, 3, 4, 5], 5),
            (5, [4, 3, 2, 1, 0], 2),
            (2, [0, 1, 3, 4, 5], 3),
            (3, [0, 0, 1, 1, 3], 0),
        ] {
            let mut args = vec![Value::List(items(map_at).into()), Value::Int(taken)];
            args.extend(reads.iter().map(|&r| Value::Int(r)));
            args.push(numbered(10));
            let r = run_graph(&[&f], args, 1).unwrap();
            let mut expected = items(map_at);
            expected[taken as usize] = numbered(10);
            assert_eq!(
                r,
                Value::List(expected.into()),
                "{taken} {reads:?} {map_at}"
            );
        }
        let mut args = vec![Value::List(items(1).into()), Value::Int(0)];
        args.extend([1, 2, 6, 3, 4].map(Value::Int));
        args.push(numbered(10));
        let stop = run_graph(&[&f], args, 1).unwrap_err();
        assert_eq!(stop.message, "index 6 is outside the list (length 6)");
    }

    /// `f(l, i, j, x)`: takes element `i` out of `l` and drops it, then puts `x` at `j`;
    /// returns the list.
    fn take_put_elsewhere() -> Func {
        // v4 the element, v5 the list after the put.
        one_block(
            &[V, I, I, V, V, V],
            4,
            vec![
                inst(
                    Some(4),
                    Op::ListTakeAt {
                        list: Val(0),
                        index: Val(1),
                    },
                ),
                inst(None, Op::Drop { a: Val(4) }),
                inst(
                    Some(5),
                    Op::ListPutAt {
                        list: Val(0),
                        index: Val(2),
                        value: Val(3),
                    },
                ),
            ],
            5,
        )
    }

    #[test]
    fn a_put_at_another_index_value_than_the_take_reads_and_gives_up_the_element_there() {
        let _everywhere = RelyEverywhere::set();
        let f = take_put_elsewhere();
        for (i, j) in [(0, 0), (0, 2), (2, 0), (1, 1), (1, 2)] {
            let mut kept = [numbered(0), numbered(1), numbered(2)];
            let l = Value::List(kept.to_vec().into());
            let args = vec![l, Value::Int(i), Value::Int(j), numbered(10)];
            let r = run_graph(&[&f], args, 1).unwrap();
            // The take left `Unit` at `i`. The put's index is another value, the same
            // number or not: it reads the element at `j` and gives it up.
            let mut expected = kept.to_vec();
            expected[i as usize] = Value::Unit;
            expected[j as usize] = numbered(10);
            assert_eq!(r, Value::List(expected.into()), "{i} {j}");
            drop(r);
            for (k, v) in kept.iter_mut().enumerate() {
                assert!(
                    unique(v),
                    "element {k} after a take at {i} and a put at {j}"
                );
            }
        }
    }

    /// `f(r)`: takes field 1 of record `r` out, then writes 5 to field 0 and the value
    /// taken back to field 1.
    fn take_then_update() -> Func {
        // v1 the field, v2 the number, v3 the record.
        one_block(
            &[V, V, I, V],
            1,
            vec![
                inst(
                    Some(1),
                    Op::TakeField {
                        record: Val(0),
                        index: 1,
                    },
                ),
                inst(Some(2), Op::Const(Const::Int(5))),
                inst(
                    Some(3),
                    Op::UpdateRecord {
                        base: Val(0),
                        values: vec![Val(2), Val(1)],
                        positions: [0, 1].into(),
                    },
                ),
            ],
            3,
        )
    }

    #[test]
    fn an_update_after_a_take_from_a_shared_record_tests_the_count_again() {
        let f = take_then_update();
        let want = record(vec![Value::Int(5), Value::text("t")]);
        // One reference: both change the record in place.
        let one = record(vec![Value::Int(1), Value::text("t")]);
        let at = fields_address(&one);
        let r = run_graph(&[&f], vec![one], 1).unwrap();
        assert_eq!(r, want);
        assert_eq!(fields_address(&r), at);
        // Two: the take copies the field, and the update must copy the record, which the
        // other reference keeps as it was.
        let kept = record(vec![Value::Int(1), Value::text("t")]);
        let r = run_graph(&[&f], vec![kept.clone()], 1).unwrap();
        assert_eq!(r, want);
        assert_eq!(kept, record(vec![Value::Int(1), Value::text("t")]));
        assert_ne!(fields_address(&r), fields_address(&kept));
    }

    /// `f0(r)`: reads field 0 of record `r`, calls `f1` with it, and reads field 1. `f1(a)`
    /// holds twelve integers at once, in the registers a call may change, and returns
    /// their sum.
    fn read_call_read() -> [Func; 2] {
        let mut kinds = vec![I];
        let mut insts = Vec::new();
        // v1..v12 = a + k for k in 1..=12, through constants v13..v24; v25..v35 the sum.
        kinds.extend([I; 24]);
        for k in 0..12u32 {
            insts.push(inst(Some(13 + k), Op::Const(Const::Int(k as i64 + 1))));
        }
        for k in 0..12u32 {
            insts.push(add(1 + k, 0, 13 + k));
        }
        let mut sum = 1;
        for k in 1..12u32 {
            kinds.push(I);
            insts.push(add(24 + k, sum, 1 + k));
            sum = 24 + k;
        }
        let callee = hand_calling(
            1,
            &[],
            &kinds,
            1,
            I,
            vec![block(&[], insts, End::Return(Val(sum)))],
        );
        // v1 field 0, v2 the call, v3 field 1, v4 the sum.
        let caller = hand_calling(
            0,
            &[1],
            &[V, I, I, I, I],
            1,
            I,
            vec![block(
                &[],
                vec![
                    inst(
                        Some(1),
                        Op::FieldNumber {
                            record: Val(0),
                            index: 0,
                        },
                    ),
                    inst(
                        Some(2),
                        Op::Call {
                            proved: false,
                            func: 1,
                            args: vec![Val(1)],
                            borrows: Borrows::NONE,
                        },
                    ),
                    inst(
                        Some(3),
                        Op::FieldNumber {
                            record: Val(0),
                            index: 1,
                        },
                    ),
                    add(4, 2, 3),
                    inst(None, Op::Drop { a: Val(0) }),
                ],
                End::Return(Val(4)),
            )],
        );
        [caller, callee]
    }

    #[test]
    fn a_read_after_a_call_loads_the_records_address_again() {
        let [caller, callee] = read_call_read();
        let r = record(vec![Value::Int(10), Value::Int(20)]);
        let got = run_graph(&[&caller, &callee], vec![r], 1).unwrap();
        // Twelve times 10, plus 1 + 2 + ... + 12, plus 20.
        assert_eq!(got, Value::Int(120 + 78 + 20));
    }

    /// `f(l)`: a loop that reads element `i` of `l` twice, for `i` from 0 until the sum
    /// of the two reads is 198, and returns that sum.
    fn read_until() -> Func {
        // b0: v1 = 0. b1(v2): v3 and v4 the reads, v5 their sum, v6 = 198, v7 the test,
        // v8 = 1, v9 = v2 + 1. b2: the end.
        let kinds = [V, I, I, I, I, I, I, B, I, I];
        hand(
            &kinds,
            1,
            I,
            vec![
                block(
                    &[],
                    vec![inst(Some(1), Op::Const(Const::Int(0)))],
                    jump(1, &[1]),
                ),
                block(
                    &[2],
                    vec![
                        inst(
                            Some(3),
                            Op::ListGet {
                                list: Val(0),
                                index: Val(2),
                            },
                        ),
                        inst(
                            Some(4),
                            Op::ListGet {
                                list: Val(0),
                                index: Val(2),
                            },
                        ),
                        add(5, 3, 4),
                        inst(Some(6), Op::Const(Const::Int(198))),
                        inst(
                            Some(7),
                            Op::Compare {
                                kind: I,
                                rel: Rel::Eq,
                                a: Val(5),
                                b: Val(6),
                            },
                        ),
                        inst(Some(8), Op::Const(Const::Int(1))),
                        add(9, 2, 8),
                    ],
                    End::Branch {
                        cond: Val(7),
                        then: target(2, &[]),
                        els: target(1, &[9]),
                    },
                ),
                block(
                    &[],
                    vec![inst(None, Op::Drop { a: Val(0) })],
                    End::Return(Val(5)),
                ),
            ],
        )
    }

    #[test]
    fn a_block_entered_again_from_its_own_end_tests_the_index_at_its_first_read() {
        let f = read_until();
        let r = run_graph(&[&f], vec![list(&[1, 2, 99, 4])], 1).unwrap();
        assert_eq!(r, Value::Int(198));
        // Every pass reads a new index: a test carried from the pass before would let
        // the read at the block's start past the end of the list.
        let stop = run_graph(&[&f], vec![list(&[1, 2, 3])], 1).unwrap_err();
        assert_eq!(stop.message, "index 3 is outside the list (length 3)");
    }

    /// The words of nbody's pair loop and of `trees.check`, which plan 072 made shorter by
    /// keeping borrowed values in registers: the bodies `a` and `b` of the pair loop, read
    /// field by field, and the tree `check` borrows, whose tag it tests and whose parts
    /// it borrows. Each bound is a little above the count in a release build, so a change
    /// that undoes it shows here. After plan 072 they were 265 and 131 words (279 and 138
    /// before it). Plan 102 took the pair loop from 222 words, of which a pass ran about
    /// 188, to 116, all of which a pass runs: the list's kind, count, and indexes are
    /// tested once for its two reads, two takes, and two puts (`facts.rs`), a put moves
    /// its record over the `Unit` of the take, an update stores three numbers and no
    /// tags, the address of a record is loaded once for its fields, and the two bodies
    /// written in place count no call. Printed for `clang -c` and `otool -tv`:
    /// `cargo test --release --lib the_pair_loop_of_nbody_and_trees_check -- --nocapture`.
    #[test]
    fn the_pair_loop_of_nbody_and_trees_check_keep_their_words_below_the_counts_of_plan_072() {
        let read = |name: &str| {
            let path = format!("{}/bench/lang/rift/{name}.rift", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).unwrap();
            Workspace::build(vec![(format!("{name}.rift"), text)], 1).0
        };
        let ws = read("nbody");
        let main = ws.lookup("nbody", "main").unwrap();
        let g = generate(&[ws.typed(main).unwrap()], &[], false).expect("`main` has machine code");
        let words = &g.words[g.funcs[&(main, None)].word..];
        let is_fsqrt = |w: u32| w & 0xFFFF_FC00 == 0x1E61_C000;
        // The pair loop ends before the loops around it, and before the loops of the
        // energy, which have an `fsqrt` too.
        let pair = (loops(words).into_iter())
            .filter(|l| l.iter().filter(|&&w| is_fsqrt(w)).count() == 1)
            .min_by_key(|l| l.as_ptr_range().end)
            .expect("the pair loop");
        let ws = read("trees");
        let check = ws.lookup("trees", "check").unwrap();
        let g = generate(&[ws.typed(check).unwrap()], &[], false).expect("`check` has code");
        let check_words = &g.words[g.funcs[&(check, None)].word..];
        for (label, l) in [("nbody pair loop", pair), ("trees.check", check_words)] {
            println!("// the {label}: {} words", l.len());
            for w in l {
                println!("  .inst 0x{w:08x}");
            }
        }
        if cfg!(debug_assertions) {
            return;
        }
        assert!(pair.len() <= 118, "{}", pair.len());
        assert!(check_words.len() <= 126, "{}", check_words.len());
    }
}
