//! Runs functions in the typed form. It is the reference that machine code built from
//! the form is tested against, and runs whole programs in the `tir` and `typed` modes.
//!
//! A number, `Bool`, or `Unit` is one 64-bit word: an integer as `Value::Int` holds it,
//! an `F64` as its bits, a `Bool` as 0 or 1, `Unit` as 0. An owned value is a `Value` in
//! a slot of its own. An operand that takes the value (`Op::operands`) moves it out and
//! leaves the slot empty; reading an empty slot panics, so a missing `Dup` or a value
//! taken twice fails loudly in tests.
//!
//! A borrowed value (`Op::Borrow`) has no slot and no reference: it is a view
//! (`Code::views`) that names its holder and the part it reads, and each operand that
//! reads it reads it through its holder again (`read`). So it is valid only under the
//! borrow rule, as in machine code: a holder given up before the read panics, and in a
//! debug build a read checks that the part is the one the `Borrow` found, at the same
//! address, so a holder changed in place fails loudly too. A stop drops the frame's
//! owned slots, and a view is in none.
//!
//! A parameter the function borrows (`Func::borrows`) is a view too (`ViewPart::Lent`),
//! of where the caller's argument is (`Lent`): an owned slot of a frame below, and the
//! parts read from the value there. A call finds that place for each argument it passes
//! borrowed, from the argument's own place in the caller's frame, so a read in the callee
//! goes through the owned slot of the frame that owns the value, with no reference and no
//! copy. A place reads at most `PATH` parts: past that, the call keeps a copy of the
//! argument in a slot of its own below the callee's frame (a pin) for the call. Where
//! owned arguments meet a function that borrows (the entry of a run, `CallValue`), the
//! arguments go to pins, which the call drops when it returns. The slots of pins are
//! outside every frame, so a stop drops them with the stack, as it drops the frames.
//!
//! Arithmetic, comparisons, records, cases, built-ins, effects, the last `Err` path,
//! step counting, and the nested-call limit call the bytecode interpreter's own
//! functions (`src/vm.rs`), so the results, the effects, the error messages, and the
//! reported `Err` path are the same.
//!
//! Before a function first runs, it is translated into a flat list of instructions
//! (`Code`), and the workspace keeps the result for every run and every entry until a
//! typed form it was translated from changes (`Programs`): constants are written once
//! when a frame starts, a compare whose only use is
//! the branch after it becomes part of the branch, a step before a jump becomes part of
//! the jump, and the arguments of a jump become moves between slots.
//!
//! Calls do not use the Rust stack: the interpreter keeps its own frames, so a run can
//! nest as deeply as the bytecode interpreter allows.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use super::{Builtin, Const, End, Func, Kind, Op, Part, Qualified, Start, Target, Unit, Val};
use crate::check::{IntKind, SymbolId, Ty};
use crate::compile::{Arith, BitOp, Num, Rel};
use crate::observe::Seen;
use crate::span::Span;
use crate::store::Workspace;
use crate::tasks::{Effects, Job, JobCode, Tried};
use crate::value::{Callee, Func as FuncValue, Key, Outcome, Task, Value};
use crate::vm::{self, ErrorPath, Extern, TRAP_INNER_FRAMES, Trap, ValueTarget};

/// What a run counts, carried in from the caller and back out.
#[derive(Clone, Copy, Debug)]
pub struct Counters {
    /// Steps the task counted so far, and the steps it took from the run's budget: past
    /// `limit` it takes more (`vm::more_steps`).
    pub steps: u64,
    pub limit: u64,
    /// Frames running, in the whole program, including the function being entered.
    pub depth: usize,
}

/// A run-time error: the message and the typed frames, innermost first, each with the
/// span of the instruction it was running.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub message: String,
    /// The frames kept. When `hidden` is above 0, that many frames are left out after
    /// the first `TRAP_INNER_FRAMES`: machine code keeps only the frames a trap reports.
    pub frames: Vec<(SymbolId, Span)>,
    pub hidden: usize,
    /// The positions among every frame, kept or not, of the lines of a spawn, in order
    /// (`vm::Trap`).
    pub spawns: Vec<usize>,
}

impl Stop {
    /// How many frames there are, kept or not.
    pub fn count(&self) -> usize {
        self.frames.len() + self.hidden
    }

    /// The call stack of a task that failed (`vm::Trap`), to which the frames of the
    /// function that waited for it are added.
    pub fn of_trap(trap: &Trap) -> Stop {
        Stop {
            message: trap.message.clone(),
            frames: trap.frames.clone(),
            hidden: trap.omitted,
            spawns: trap.spawn_lines().collect(),
        }
    }

    /// The trap that reports this stop.
    pub fn trap(&self) -> Trap {
        let spawns = self.spawns.iter().copied();
        vm::shortened_trap(
            self.message.clone(),
            self.count(),
            |i| self.frame(i),
            spawns,
        )
    }

    /// Frame `i`, counting from the innermost. `vm::shortened_trap` asks only for frames
    /// that are kept.
    pub fn frame(&self, i: usize) -> (SymbolId, Span) {
        if i < TRAP_INNER_FRAMES || self.hidden == 0 {
            self.frames[i]
        } else {
            self.frames[i - self.hidden]
        }
    }
}

/// Runs a call that enters a graph of number functions as machine code: the function,
/// one word per argument, the counters, and the run's host. `None` when the graph has no
/// machine code.
pub type MachineCall<'a, 'w> =
    dyn FnMut(&'w Func, &[u64], &mut Counters, &mut dyn Effects) -> Option<Result<u64, Stop>> + 'a;

/// What a run of the interpreter uses from outside it.
pub struct Env<'a, 'w> {
    pub ws: &'w Workspace,
    /// Performs the effects of built-in calls.
    pub host: &'a mut dyn Effects,
    /// The typed forms of this run. The function called and everything it can call are
    /// decided already.
    pub numbers: &'a Qualified<'w>,
    pub counters: Counters,
    /// Runs calls that enter a graph of number functions, in `typed` mode.
    pub machine: Option<&'a mut MachineCall<'a, 'w>>,
    /// The run's last `Err` and the `?` it passed (`Machine::error_path`), which
    /// `ErrMade` and `ErrPassed` change as the bytecode's instructions do.
    pub error_path: &'a mut Option<ErrorPath>,
}

/// The word for a `Value` of a number, `Bool`, or `Unit`.
pub fn word(v: &Value) -> u64 {
    match v {
        Value::Int(i) => *i as u64,
        Value::F64(f) => f.to_bits(),
        Value::Bool(b) => *b as u64,
        Value::Unit => 0,
        other => panic!("{other:?} is not a number; it is held as an owned value"),
    }
}

/// The `Value` of a word of kind `kind`.
pub fn value(kind: Kind, w: u64) -> Value {
    match kind {
        Kind::Int(_) => Value::Int(w as i64),
        Kind::F64 => Value::F64(f64::from_bits(w)),
        Kind::Bool => Value::Bool(w != 0),
        Kind::Unit => Value::Unit,
        Kind::Value => panic!("an owned value is not held as a word"),
    }
}

fn num(k: IntKind) -> Num {
    match k {
        IntKind::I32 => Num::I32,
        IntKind::I64 => Num::I64,
        IntKind::U8 => Num::U8,
        IntKind::U32 => Num::U32,
        IntKind::U64 => Num::U64,
    }
}

fn f(w: u64) -> f64 {
    f64::from_bits(w)
}

/// Whether `a rel b` holds on two words of kind `kind`.
#[inline(always)]
fn holds(kind: Kind, rel: Rel, a: u64, b: u64) -> bool {
    match kind {
        Kind::Int(IntKind::I64) => vm::holds(rel, a as i64, b as i64),
        Kind::Int(k) => vm::int_holds(rel, num(k), a as i64, b as i64),
        Kind::F64 => vm::holds(rel, f(a), f(b)),
        Kind::Bool | Kind::Unit => vm::holds(rel, a, b),
        Kind::Value => unreachable!("`verify` rejects a compare of owned values"),
    }
}

/// Where a value lives in a frame: a word slot or an owned slot, by index from the
/// frame's start.
#[derive(Clone, Copy, Debug)]
enum Place {
    Word(u32),
    Owned(u32),
}

/// The owned slot that operands give a borrowed value: `VIEW | k` names view `k` of
/// `Code::views`, which has no slot of its own. An operand that reads one goes through
/// `read`; any other use of it is outside every frame's slots and panics.
const VIEW: u32 = 1 << 31;

/// A borrowed value of a frame: the owned slot of its holder (`VIEW` for a borrowed
/// holder), what it reads of it, and the word that keeps the address of the part as the
/// `Borrow` found it, for the check of a debug build.
#[derive(Clone, Copy, Debug)]
struct Borrowed {
    holder: u32,
    part: ViewPart,
    word: u32,
}

/// What a view reads of its holder: the element at the index in a word slot, a field, or
/// a value of a case; or, for a parameter the function borrows, which one it is, counted
/// among those parameters (`Lent`), which has no holder in the frame.
#[derive(Clone, Copy, Debug)]
enum ViewPart {
    Element(u32),
    Field(u16),
    Payload(u16),
    Lent(u32),
}

/// The most parts a borrowed argument's place reads (`Lent`).
const PATH: usize = 8;

/// One part a borrowed argument's place reads: the element at an index, a field, or a
/// value of a case.
#[derive(Clone, Copy, Debug)]
enum Step {
    Element(u64),
    Field(u16),
    Payload(u16),
}

/// Where the value of a borrowed parameter is: the value in owned slot `slot` of the
/// stack (`Stacks::owned`), in a frame below the callee's or a pin, and the first `len`
/// parts of `steps` read from it in turn. `at` is the address the value had when the call
/// started, or 0 for an element built as a value, for the check of a debug build.
#[derive(Clone, Copy, Debug)]
struct Lent {
    slot: usize,
    len: u8,
    steps: [Step; PATH],
    at: u64,
}

impl Lent {
    /// The value in owned slot `slot` of the stack itself.
    fn slot(slot: usize) -> Lent {
        Lent {
            slot,
            len: 0,
            steps: [Step::Field(0); PATH],
            at: 0,
        }
    }
}

/// What a read in a frame sees: every owned slot of the stack, where the frame's start,
/// and the frame's words and borrowed arguments.
#[derive(Clone, Copy)]
struct Here<'a> {
    owned: &'a [Option<Value>],
    ob: usize,
    words: &'a [u64],
    lent: &'a [Lent],
}

/// A value of a record update: its place, and its kind, by which a number is boxed.
type UpdateValue = (Place, Kind);

/// One move of a jump's argument to a block parameter, or of a call's argument to a
/// parameter of the callee.
#[derive(Clone, Copy, Debug)]
struct Move {
    from: Place,
    to: Place,
}

/// A call of a function with a body.
struct CallSite {
    /// The callee's index in `Program::codes`.
    callee: u32,
    args: Vec<Place>,
    /// The arguments passed borrowed (`Op::Call::borrows`).
    lent: super::Borrows,
    dst: Place,
    /// The call enters a graph of number functions from a function whose graph holds
    /// owned values: machine code can run it.
    enters_numbers: bool,
    /// The call's `requires` sites are proved (`Op::Call::proved`): it starts the
    /// callee at `Code::proved_start`.
    proved: bool,
}

/// A `spawn` (`Op::Spawn`): the callee's index in `Program::codes` and its symbol, the
/// arguments and their kinds, and the owned slot of the task.
struct SpawnSite {
    callee: u32,
    func: SymbolId,
    args: Vec<Place>,
    kinds: Vec<Kind>,
    dst: u32,
}

/// A `select` (`Op::Select`): the owned slot of the channel or the task of each arm, read
/// as an operand that borrows, and of the value of a `send`, which it takes; the word
/// slot of the milliseconds of `after`; the span of each arm, as `Effects::select` takes
/// them; and the owned slot of what a `receive` arm got.
struct SelectSite {
    arms: Vec<SelectSlots>,
    last: SelectEnd,
    at: Box<[Span]>,
    dst: u32,
}

#[derive(Clone, Copy)]
enum SelectSlots {
    Receive { chan: u32 },
    Send { chan: u32, value: u32 },
    Wait { task: u32 },
    NetAccept { sock: u32 },
    NetRead { sock: u32, max: u32 },
    UdpRecv { sock: u32, max: u32 },
}

#[derive(Clone, Copy)]
enum SelectEnd {
    None,
    After(u32),
    Otherwise,
}

/// A job a `wait` runs in the frames above it: the length of `Stacks::frames` when its
/// call started, so the frame that waits is the last of those; the depth of the frame
/// that waits (`Counters::depth`); where the call's word slots, owned slots (its pins
/// first), and borrowed parameters start; the task, the line of its spawn, and the last
/// `Err` of the task that waits, which comes back when the call ends.
struct JobMark {
    frame: usize,
    depth: usize,
    words: usize,
    owned: usize,
    lent: usize,
    task: Task,
    spawn: (SymbolId, Span),
    error_path: Option<ErrorPath>,
}

/// A call of a function value (`Op::CallValue`): the value's slot, the arguments' slots,
/// and the slot of the result. Each is an owned slot.
struct ValueSite {
    f: u32,
    args: Vec<u32>,
    dst: u32,
}

/// The most parameters a built-in has (`vm::BUILTINS`).
const MAX_BUILTIN_ARGS: usize = 4;

/// A call of a prelude function: a built-in through `vm::run_builtin`, or a function with
/// effects through `vm::call_extern`.
struct ExternSite {
    func: SymbolId,
    kind: Extern,
    types: Box<[Ty]>,
    /// Each argument and its kind.
    args: Vec<(Place, Kind)>,
    /// The arguments passed borrowed: the parameters the built-in only reads.
    lent: super::Borrows,
    dst: Place,
    dst_kind: Kind,
}

/// One instruction of `Code`. Slots are indexes from the frame's start: word slots for
/// numbers and owned slots for owned values. Jump targets are instruction indexes.
#[derive(Clone, Copy, Debug)]
enum Ins {
    I64Arith {
        op: Arith,
        d: u32,
        a: u32,
        b: u32,
    },
    IntArith {
        kind: IntKind,
        op: Arith,
        d: u32,
        a: u32,
        b: u32,
    },
    IntNeg {
        kind: IntKind,
        d: u32,
        a: u32,
    },
    IntBit {
        kind: IntKind,
        op: BitOp,
        d: u32,
        a: u32,
        b: u32,
    },
    /// `IntArith` of `I64` whose every check is proved (plan 097): no stop.
    I64Proved {
        op: Arith,
        d: u32,
        a: u32,
        b: u32,
    },
    /// `IntArith` of another kind whose every check is proved.
    ArithProved {
        kind: IntKind,
        op: Arith,
        d: u32,
        a: u32,
        b: u32,
    },
    /// A division or a remainder with one of its two checks proved: the divisor is not
    /// zero (`zero`), or else the quotient fits.
    DivPartly {
        kind: IntKind,
        op: Arith,
        zero: bool,
        d: u32,
        a: u32,
        b: u32,
    },
    /// `IntNeg` at a proved site.
    NegProved {
        kind: IntKind,
        d: u32,
        a: u32,
    },
    /// A shift whose count is proved.
    ShiftProved {
        kind: IntKind,
        op: BitOp,
        d: u32,
        a: u32,
        b: u32,
    },
    IntNot {
        kind: IntKind,
        d: u32,
        a: u32,
    },
    F64Arith {
        op: Arith,
        d: u32,
        a: u32,
        b: u32,
    },
    F64Neg {
        d: u32,
        a: u32,
    },
    Compare {
        kind: Kind,
        rel: Rel,
        d: u32,
        a: u32,
        b: u32,
    },
    Not {
        d: u32,
        a: u32,
    },
    Builtin {
        builtin: Builtin,
        d: u32,
        a: u32,
        /// The second argument, of a built-in with two; else unused.
        b: u32,
    },
    Step,
    Check {
        cond: u32,
        /// The index of the message in `Code::messages`.
        message: u32,
    },
    Call(u32),
    CallExtern(u32),
    ConstValue {
        d: u32,
        index: u32,
    },
    Dup {
        d: u32,
        a: u32,
    },
    Drop {
        a: u32,
    },
    Box {
        kind: Kind,
        d: u32,
        a: u32,
    },
    Unbox {
        d: u32,
        a: u32,
    },
    MakeList {
        d: u32,
        /// The index of the items in `Code::lists`.
        items: u32,
    },
    Index {
        d: u32,
        list: u32,
        index: u32,
    },
    ListLen {
        d: u32,
        list: u32,
    },
    BytesLen {
        d: u32,
        bytes: u32,
    },
    ListGet {
        d: u32,
        list: u32,
        index: u32,
    },
    BytesGet {
        d: u32,
        bytes: u32,
        index: u32,
    },
    BytesRead {
        d: u32,
        bytes: u32,
        at: u32,
        width: vm::Width,
        big: bool,
    },
    BytesPush {
        d: u32,
        bytes: u32,
        byte: u32,
    },
    ListSet {
        /// The kind of `value`: an owned value is in its owned slot, a number in its word.
        kind: Kind,
        d: u32,
        list: u32,
        index: u32,
        value: u32,
    },
    ListPush {
        kind: Kind,
        d: u32,
        list: u32,
        value: u32,
    },
    Concat {
        d: u32,
        a: u32,
        b: u32,
    },
    CompareText {
        rel: Rel,
        d: u32,
        a: u32,
        b: u32,
    },
    CompareValue {
        rel: Rel,
        d: u32,
        a: u32,
        b: u32,
    },
    MakeRecord {
        d: u32,
        /// The index of the fields in `Code::lists`.
        fields: u32,
    },
    Field {
        d: u32,
        record: u32,
        index: u16,
    },
    FieldNumber {
        d: u32,
        record: u32,
        index: u16,
    },
    TakeField {
        d: u32,
        record: u32,
        index: u16,
    },
    UpdateRecord {
        d: u32,
        base: u32,
        /// The index of the values and positions in `Code::updates`.
        update: u32,
    },
    MakeVariant {
        tag: u16,
        d: u32,
        /// The index of the values in `Code::lists`.
        values: u32,
    },
    TagIs {
        tag: u16,
        d: u32,
        a: u32,
    },
    Payload {
        index: u16,
        d: u32,
        a: u32,
    },
    /// `Op::Borrow` of view `Code::views[view]`: checks the index of an element, and keeps
    /// the address of the part.
    Borrow {
        view: u32,
    },
    PayloadNumber {
        index: u16,
        d: u32,
        a: u32,
    },
    ErrMade {
        a: u32,
    },
    ErrPassed {
        a: u32,
    },
    FuncRef {
        d: u32,
        func: SymbolId,
    },
    MakeClosure {
        d: u32,
        index: u32,
        /// The index of the captures in `Code::lists`.
        captures: u32,
    },
    CallValue(u32),
    /// `Op::Spawn`, by its index in `Code::spawns`.
    Spawn(u32),
    /// `Op::Wait`: the result of the task in owned slot `task` to `d`.
    Wait {
        d: Place,
        task: u32,
    },
    /// `Op::MakeChannel`: a channel with the capacity in word slot `capacity` to `d`.
    MakeChannel {
        d: u32,
        capacity: u32,
    },
    /// `Op::Channel`: `op` on the channel in owned slot `chan`, with the value in owned
    /// slot `value` for a `send`; the `Option` of a `receive`, or `Unit`, to `d`. With
    /// `split` (`Op::Receive`), the value received, or `Unit`, to `d`, and whether there
    /// was one to `Stacks::received`.
    Channel {
        op: crate::compile::ChannelOp,
        d: Place,
        chan: u32,
        value: u32,
        split: bool,
    },
    /// `Op::Received`: `Stacks::received` to word slot `d`.
    Received {
        d: u32,
    },
    /// `Op::Select`, by its index in `Code::selects`.
    Select(u32),
    /// `Op::Selected`: `Stacks::selected` to word slot `d`.
    Selected {
        d: u32,
    },
    /// `Op::Enter`: checks the nesting and counts one call more.
    Enter,
    /// `Op::Leave`: counts one call fewer.
    Leave,
    ListTakeAt {
        d: u32,
        list: u32,
        index: u32,
    },
    ListPutAt {
        d: u32,
        list: u32,
        index: u32,
        value: u32,
    },
    MapTakeAt {
        d: u32,
        map: u32,
        key: u32,
        default: u32,
    },
    MapPutAt {
        d: u32,
        map: u32,
        key: u32,
        value: u32,
    },
    /// Stops the program with `Code::messages[message]`.
    Stop {
        message: u32,
    },
    /// Counts a step first when `step`. Runs `Code::moves[moves..moves + len]`, through
    /// a copy of the sources first when `parallel`, then goes to `to`.
    Jump {
        to: u32,
        moves: u32,
        len: u16,
        step: bool,
        parallel: bool,
    },
    Branch {
        cond: u32,
        then: u32,
        els: u32,
    },
    BranchI64 {
        rel: Rel,
        a: u32,
        b: u32,
        then: u32,
        els: u32,
    },
    BranchCompare {
        kind: Kind,
        rel: Rel,
        a: u32,
        b: u32,
        then: u32,
        els: u32,
    },
    Return(Place),
}

/// A function translated for the interpreter. It holds copies of what it uses from the
/// typed form, so that the workspace can keep it.
struct Code {
    /// The symbol of the function, or of the definition a function value is written in.
    symbol: SymbolId,
    name: Box<str>,
    ret: Kind,
    /// The constants of `Op::ConstValue`.
    values: Vec<Value>,
    ins: Vec<Ins>,
    /// The span of each instruction, for errors.
    spans: Vec<Span>,
    /// The body each instruction is in (`Block::inlined`), which names its `around`.
    inlined: Vec<u32>,
    /// The calls around the instructions of each body, innermost first
    /// (`Func::calls_around`): the frames a stop there reports below its own.
    around: Vec<Box<[(SymbolId, Span)]>>,
    /// A frame's word slots when it starts: the constants in place, zero elsewhere.
    template: Vec<u64>,
    owned: u32,
    /// The borrowed values, by the `k` of `VIEW | k`.
    views: Vec<Borrowed>,
    params: Vec<Place>,
    moves: Vec<Move>,
    calls: Vec<CallSite>,
    value_calls: Vec<ValueSite>,
    externs: Vec<ExternSite>,
    spawns: Vec<SpawnSite>,
    selects: Vec<SelectSite>,
    /// The owned slots of the items of a list, the fields of a record, or the values of
    /// a case.
    lists: Vec<Vec<u32>>,
    /// The values of each record update, and their fields.
    updates: Vec<(Vec<UpdateValue>, Box<[u16]>)>,
    /// The messages of `Check` and `Stop`.
    messages: Vec<Box<str>>,
    /// Where a proved call starts the function (`End::Entry`): the first instruction
    /// of the side without `requires` checks. 0 for a function without such an end,
    /// which no proved call names.
    proved_start: u32,
    /// In a run that audits proofs: each instruction whose site is proved, in order,
    /// with the kinds it is flagged for (`stops::audit::mask`). Its check is kept, and
    /// a stop there of a flagged kind is a defect of Rift (`flagged_stop`).
    flagged: Vec<(u32, u16)>,
}

impl Code {
    /// What a `View` holds at a free index: no code in the store calls it, and a run of
    /// it panics at its first instruction.
    fn dropped() -> Code {
        Code {
            symbol: 0,
            name: "".into(),
            ret: Kind::Unit,
            values: Vec::new(),
            ins: Vec::new(),
            spans: Vec::new(),
            inlined: Vec::new(),
            around: Vec::new(),
            template: Vec::new(),
            owned: 0,
            views: Vec::new(),
            params: Vec::new(),
            moves: Vec::new(),
            calls: Vec::new(),
            value_calls: Vec::new(),
            externs: Vec::new(),
            spawns: Vec::new(),
            selects: Vec::new(),
            lists: Vec::new(),
            updates: Vec::new(),
            messages: Vec::new(),
            proved_start: 0,
            flagged: Vec::new(),
        }
    }
}

/// A caller waiting for a call to return.
struct Frame {
    code: u32,
    /// The index of the instruction after the call.
    pc: u32,
    words: usize,
    owned: usize,
    /// Where the caller's borrowed parameters start in `Stacks::lent`.
    lent: usize,
    /// The owned slots of the stack before the call: the call's pins, and then the
    /// callee's frame, start there.
    top: usize,
}

/// Where the code of each target of a function value is, by symbol, for `CallValue`.
#[derive(Clone, Default)]
struct Targets {
    /// The index in `View::codes` of each translated function, or `NONE`.
    named: Vec<u32>,
    /// The code of each function value written in each translated definition, in the
    /// order of `Func::lambdas`.
    lambdas: Vec<Option<Arc<[u32]>>>,
    /// The code of each function value written in the lines of a definition's tests: the
    /// index of the first in `Tests::owner.lambdas`, and theirs in order.
    lines: Vec<Option<(u32, Arc<[u32]>)>>,
}

const NONE: u32 = u32::MAX;

/// Puts `value` at `i` of `v`, which grows with `fill` to hold it.
fn set_at<T: Clone>(v: &mut Vec<T>, i: SymbolId, value: T, fill: T) {
    let i = i as usize;
    if v.len() <= i {
        v.resize(i + 1, fill);
    }
    v[i] = value;
}

impl Targets {
    /// The code a call of `callee` runs. A target without a typed form is a bug in the
    /// rules of `qualify`: every target is in the graph of the run's entry.
    fn code(&self, ws: &Workspace, callee: Callee) -> u32 {
        let at = match callee {
            Callee::Named(func) => self.named.get(func as usize).copied(),
            Callee::Lambda { owner, index } => {
                let own = self.lambdas.get(owner as usize).and_then(Option::as_ref);
                match own.and_then(|own| own.get(index as usize)) {
                    Some(&i) => Some(i),
                    None => {
                        let lines = self.lines.get(owner as usize).and_then(Option::as_ref);
                        lines.and_then(|(first, l)| {
                            l.get(index.checked_sub(*first)? as usize).copied()
                        })
                    }
                }
            }
        };
        match at {
            Some(i) if i != NONE => i,
            _ => no_typed_target(ws, callee),
        }
    }
}

/// Panics for a call of a function value whose target has no typed form in the run: a
/// bug in the rules of `qualify`, which keep every target in the graph of the run's
/// entry. Machine code panics with the same message.
pub fn no_typed_target(ws: &Workspace, callee: Callee) -> ! {
    let symbol = match callee {
        Callee::Named(func) => func,
        Callee::Lambda { owner, .. } => owner,
    };
    panic!(
        "a function value calls `{}`, which has no typed form in this run",
        ws.qualified_name(symbol)
    )
}

/// What a run of the interpreter reads: every translated function of the store when the
/// run started, by index, and where the targets of function values are. Never changed
/// after it is made, so a thread that translates more while the run goes on changes
/// nothing the run reads.
pub struct View {
    codes: Vec<Arc<Code>>,
    targets: Targets,
}

/// The code of the typed interpreter of a workspace: each function and each function
/// value written in it, and the lines of each definition's tests with their function
/// values, translated once and shared by every run and thread (`View`). A request
/// translates the unit it names (`Unit`) and every unit it can reach that is not
/// translated yet.
///
/// A call names its callee's code by index, and counts an entry by whether the callee's
/// graph holds only numbers, so a unit's code is valid under the rule of machine code
/// (`native::CodeStore`): while the typed forms it was translated from are unchanged
/// and the code of each function it names is the code it was translated against.
/// `forget` drops the units of a definition and every unit that names a dropped
/// function, and frees their indexes for reuse. It needs `&mut`, so no run is in
/// progress then; after it, no code in the store names a freed index.
#[derive(Default)]
pub struct Programs {
    state: RwLock<Translated>,
    translated: AtomicU64,
}

#[derive(Default)]
struct Translated {
    /// The code at each index; `None` at a free index.
    codes: Vec<Option<Arc<Code>>>,
    free: Vec<u32>,
    units: HashMap<Unit, TranslatedUnit>,
    /// For each function, the units that name it.
    callers: HashMap<SymbolId, HashSet<Unit>>,
    targets: Targets,
    /// The view runs read; `None` after a change, made again on next use.
    view: Option<Arc<View>>,
}

/// A translated unit: the index of each of its codes, in the order of its items (the
/// function, then its function values; or the function values of the lines, then the
/// lines), and the functions it names.
struct TranslatedUnit {
    codes: Box<[u32]>,
    /// For tests, where the lines start in `codes`.
    lines: usize,
    names: Box<[SymbolId]>,
}

/// The forms of a unit, and the functions it names.
struct UnitForms<'w> {
    unit: Unit,
    /// Each form, and whether it is one of the lines.
    items: Vec<(&'w Func, bool)>,
    lines: usize,
    names: Vec<SymbolId>,
    /// The functions whose calls count entries for the function's own forms, or for a
    /// definition's lines and their function values.
    callees: &'w [super::Callee],
}

impl Programs {
    /// How many functions the store translated: each function counts each time.
    pub fn functions_translated(&self) -> u64 {
        self.translated.load(Ordering::Relaxed)
    }

    /// The view and the index of the code where `start` runs, translated now with
    /// everything it can reach that is not translated yet.
    pub fn entry(&self, ws: &Workspace, start: &Start) -> (Arc<View>, u32) {
        // A line's form has its definition's symbol.
        let symbol = start.func.symbol;
        let unit = match start.line {
            Some(_) => Unit::Tests(symbol),
            None => Unit::Func(symbol),
        };
        let index = |st: &Translated| {
            let u = &st.units[&unit];
            u.codes[u.lines + start.line.unwrap_or(0) as usize]
        };
        {
            let st = self.state.read().unwrap_or_else(PoisonError::into_inner);
            if let (true, Some(view)) = (st.units.contains_key(&unit), &st.view) {
                return (view.clone(), index(&st));
            }
        }
        let mut st = self.state.write().unwrap_or_else(PoisonError::into_inner);
        if !st.units.contains_key(&unit) {
            self.add(&mut st, ws, &[unit]);
        }
        if st.view.is_none() {
            let dropped = Arc::new(Code::dropped());
            let codes = (st.codes.iter())
                .map(|c| c.clone().unwrap_or_else(|| dropped.clone()))
                .collect();
            let targets = st.targets.clone();
            st.view = Some(Arc::new(View { codes, targets }));
        }
        let view = st.view.clone().expect("made above");
        (view, index(&st))
    }

    /// Drops the units of `id` and every unit that names a function whose code is
    /// dropped.
    pub fn forget(&mut self, id: SymbolId) {
        let st = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut todo = vec![Unit::Func(id), Unit::Tests(id)];
        while let Some(u) = todo.pop() {
            let Some(t) = st.units.remove(&u) else {
                continue;
            };
            st.view = None;
            for n in t.names.iter() {
                if let Some(c) = st.callers.get_mut(n) {
                    c.remove(&u);
                    if c.is_empty() {
                        st.callers.remove(n);
                    }
                }
            }
            for &i in t.codes.iter() {
                st.codes[i as usize] = None;
                st.free.push(i);
            }
            match u {
                Unit::Func(s) => {
                    set_at(&mut st.targets.named, s, NONE, NONE);
                    set_at(&mut st.targets.lambdas, s, None, None);
                    if let Some(users) = st.callers.remove(&s) {
                        todo.extend(users);
                    }
                }
                Unit::Tests(s) => set_at(&mut st.targets.lines, s, None, None),
            }
        }
    }

    /// Translates every unit of `units`, each of which qualifies, and every unit they
    /// can reach that is not translated yet, before they run.
    pub fn prepare(&self, ws: &Workspace, units: &[Unit]) {
        let mut st = self.state.write().unwrap_or_else(PoisonError::into_inner);
        self.add(&mut st, ws, units);
    }

    /// Translates `units` and every unit they can reach that is not translated yet.
    fn add(&self, st: &mut Translated, ws: &Workspace, units: &[Unit]) {
        let mut forms: Vec<UnitForms> = Vec::new();
        let mut seen = HashSet::new();
        let mut todo = units.to_vec();
        while let Some(u) = todo.pop() {
            if st.units.contains_key(&u) || !seen.insert(u) {
                continue;
            }
            let f = unit_forms(ws, u);
            todo.extend(f.names.iter().map(|&n| Unit::Func(n)));
            forms.push(f);
        }
        // Every code gets its index first, so a call can name its callee's.
        let mut indexes: Vec<Vec<u32>> = Vec::with_capacity(forms.len());
        for f in &forms {
            let at: Vec<u32> = (0..f.items.len())
                .map(|_| match st.free.pop() {
                    Some(i) => i,
                    None => {
                        st.codes.push(None);
                        (st.codes.len() - 1) as u32
                    }
                })
                .collect();
            indexes.push(at);
        }
        if forms.is_empty() {
            return;
        }
        // The code of each function the new units name.
        let mut main: HashMap<SymbolId, u32> = (forms.iter().zip(&indexes))
            .filter_map(|(f, at)| match f.unit {
                Unit::Func(s) => Some((s, at[0])),
                Unit::Tests(_) => None,
            })
            .collect();
        for &n in forms.iter().flat_map(|f| &f.names) {
            main.entry(n)
                .or_insert_with(|| st.units[&Unit::Func(n)].codes[0]);
        }
        // Whether a function's own graph holds only numbers, as `qualify` decided it.
        let numbers = |s: SymbolId| ws.typed_answer(s).is_some_and(|a| a.holds_only_numbers());
        // Each unit's codes, translated on the workspace's threads.
        let translated: Vec<Vec<Code>> = crate::par::par_map(&forms, ws.threads, |k, f| {
            let own = match f.unit {
                Unit::Func(s) => numbers(s),
                Unit::Tests(s) => ws
                    .tests_answer(s)
                    .is_some_and(|a| a.lines_hold_only_numbers()),
            };
            let definition = match f.unit {
                Unit::Func(s) | Unit::Tests(s) => numbers(s),
            };
            let enters = |number_graph: bool| -> HashMap<SymbolId, bool> {
                (f.callees.iter())
                    .map(|c| (c.symbol, !number_graph && numbers(c.symbol)))
                    .collect()
            };
            // A line counts as the lines' graph; every other form as its function's or
            // definition's.
            let (line_enters, other_enters) = (enters(own), enters(definition));
            // The codes of the unit's function values, from the index of the first.
            let at = &indexes[k];
            let lambdas = match f.unit {
                Unit::Func(_) => Lambdas {
                    first: 0,
                    codes: &at[1..],
                },
                Unit::Tests(s) => Lambdas {
                    first: typed_tests(ws, s).first_line_lambda as u32,
                    codes: &at[..f.lines],
                },
            };
            (f.items.iter())
                .map(|&(g, line)| {
                    let enters = if line { &line_enters } else { &other_enters };
                    translate(g, ws, &main, enters, &lambdas)
                })
                .collect()
        });
        for ((f, at), codes) in forms.into_iter().zip(indexes).zip(translated) {
            for (code, &i) in codes.into_iter().zip(&at) {
                st.codes[i as usize] = Some(Arc::new(code));
            }
            match f.unit {
                Unit::Func(s) => {
                    self.translated.fetch_add(1, Ordering::Relaxed);
                    set_at(&mut st.targets.named, s, at[0], NONE);
                    let lambdas = (at.len() > 1).then(|| Arc::from(&at[1..]));
                    set_at(&mut st.targets.lambdas, s, lambdas, None);
                }
                Unit::Tests(s) => {
                    let first = typed_tests(ws, s).first_line_lambda as u32;
                    let lines = (f.lines > 0).then(|| (first, Arc::from(&at[..f.lines])));
                    set_at(&mut st.targets.lines, s, lines, None);
                }
            }
            for &n in &f.names {
                st.callers.entry(n).or_default().insert(f.unit);
            }
            let unit = TranslatedUnit {
                codes: at.into_boxed_slice(),
                lines: f.lines,
                names: f.names.into_boxed_slice(),
            };
            st.units.insert(f.unit, unit);
        }
        st.view = None;
    }
}

fn typed_tests(ws: &Workspace, id: SymbolId) -> &super::Tests {
    match ws.tests(id) {
        Ok(t) => t,
        Err(reason) => panic!("symbol {id} has no typed forms of its tests: {reason}"),
    }
}

/// The forms of `unit`: a function and its function values, or the function values of a
/// definition's lines and the lines.
fn unit_forms(ws: &Workspace, unit: Unit) -> UnitForms<'_> {
    let names = |callees: &[super::Callee]| {
        let mut out: Vec<SymbolId> = Vec::with_capacity(callees.len());
        for c in callees {
            if !out.contains(&c.symbol) {
                out.push(c.symbol);
            }
        }
        out
    };
    match unit {
        Unit::Func(s) => {
            let f = match ws.typed(s) {
                Ok(f) => f,
                Err(reason) => panic!("symbol {s} has no typed form: {reason}"),
            };
            let items = std::iter::once((f, false))
                .chain(f.lambdas.iter().map(|l| (l, false)))
                .collect();
            UnitForms {
                unit,
                items,
                lines: 0,
                names: names(&f.callees),
                callees: &f.callees,
            }
        }
        Unit::Tests(s) => {
            let t = typed_tests(ws, s);
            let lambdas = t.owner.lambdas[t.first_line_lambda..].iter();
            let items: Vec<(&Func, bool)> = (lambdas.map(|l| (l, false)))
                .chain(t.parts().map(|p| (p, true)))
                .collect();
            UnitForms {
                unit,
                items,
                lines: t.owner.lambdas.len() - t.first_line_lambda,
                names: names(&t.callees),
                callees: &t.callees,
            }
        }
    }
}

/// The words and owned slots the interpreter's stacks have room for when a call starts.
/// Initial room reserved for typed-interpreter stacks (32 slots = 256 B words + 512 B
/// owned, well above one cache line to prevent false sharing while keeping idle tasks small).
const STACK_ROOM: usize = 32;

/// The interpreter's stacks, kept between calls so a run allocates them once.
#[derive(Default)]
pub struct Interpreter {
    stacks: Stacks,
    /// How many calls entered a graph of number functions from a function whose graph
    /// holds owned values.
    pub entries: u64,
}

#[derive(Default)]
struct Stacks {
    frames: Vec<Frame>,
    /// Every frame's word slots, the outermost first.
    words: Vec<u64>,
    /// Every frame's owned slots, the outermost first, with the pins of each call below
    /// its callee's frame.
    owned: Vec<Option<Value>>,
    /// Every frame's borrowed parameters, the outermost first.
    lent: Vec<Lent>,
    /// The jobs a `wait` runs here, the innermost last.
    jobs: Vec<JobMark>,
    /// In their place, in a run that counts each task's own steps (`tasks::Counted`):
    /// the jobs that `Effects::nested_job` gave, each of which gives back the steps it
    /// did not count before it leaves. Such a run has no job in `jobs`, and any other
    /// run none here, so the return of a job asks only whether `jobs` has one, as it
    /// did before a run could count.
    counted: Vec<JobMark>,
    /// The view the run's code is in, which a job keeps (`JobCode`).
    view: Option<Arc<View>>,
    /// The sources of a parallel move, and the arguments of a built-in call.
    move_words: Vec<u64>,
    move_owned: Vec<Option<Value>>,
    extern_args: Vec<Value>,
    machine_args: Vec<u64>,
    /// Whether the last `Op::Receive` received a value, for the `Op::Received` after it.
    received: bool,
    /// The number of the arm the last `Op::Select` took, for the `Op::Selected` after it.
    selected: i64,
    /// How each prelude function called as a function value runs, by symbol, found on
    /// its first call.
    value_externs: Vec<Option<Extern>>,
}

impl Interpreter {
    /// Calls `start` with `args`, one value per parameter, and returns the result. The
    /// caller has counted the step of this call and checked its nesting.
    pub fn call<'w>(
        &mut self,
        start: Start<'w>,
        args: Vec<Value>,
        env: &mut Env<'_, 'w>,
    ) -> Result<Value, Stop> {
        let (view, entry) = env.ws.program(&start);
        let stacks = &mut self.stacks;
        stacks.frames.clear();
        stacks.words.clear();
        stacks.owned.clear();
        stacks.lent.clear();
        stacks.jobs.clear();
        stacks.counted.clear();
        stacks.view = Some(view.clone());
        // Room for many frames at once, so that the words of two runs on two threads,
        // which every step writes, are never on one cache line.
        stacks.words.reserve(STACK_ROOM);
        stacks.owned.reserve(STACK_ROOM);
        let code = &view.codes[entry as usize];
        stacks.words.extend_from_slice(&code.template);
        // An argument for a parameter the entry borrows goes to a pin, which the run
        // keeps and drops after the entry returns.
        let mut args: Vec<Option<Value>> = args.into_iter().map(Some).collect();
        for (&p, v) in code.params.iter().zip(&mut args) {
            if let Place::Owned(i) = p
                && i & VIEW != 0
            {
                let slot = stacks.owned.len();
                stacks.owned.push(v.take());
                stacks.lent.push(Lent::slot(slot));
            }
        }
        let base = stacks.owned.len();
        stacks.owned.resize(base + code.owned as usize, None);
        for (&p, v) in code.params.iter().zip(args) {
            let Some(v) = v else { continue };
            match p {
                Place::Word(i) => stacks.words[i as usize] = word(&v),
                Place::Owned(i) => stacks.owned[base + i as usize] = Some(v),
            }
        }
        let ret = start.func.ret;
        let codes = (&view.codes[..], &view.targets);
        let (w, owned) = run(codes, stacks, &mut self.entries, entry, base, env)?;
        stacks.owned.clear();
        stacks.lent.clear();
        Ok(match owned {
            Some(v) => v,
            None => value(ret, w),
        })
    }
}

/// The places of a function's values: a word slot for each number, `Bool`, and `Unit`,
/// and an owned slot for each owned value.
/// The place of each value of `func`, the number of word slots and of owned slots, and
/// the number of borrowed values, each a view `VIEW | k`. The word of view `k` comes
/// after the word slots of the values, at `words + k`.
fn places(func: &Func) -> (Vec<Place>, u32, u32, u32) {
    let borrowed = func.borrowed();
    let (mut words, mut owned, mut views) = (0u32, 0u32, 0u32);
    let places = (func.kinds.iter().enumerate())
        .map(|(i, &k)| {
            if k == Kind::Value && borrowed.contains(Val(i as u32)) {
                views += 1;
                Place::Owned(VIEW | (views - 1))
            } else if k == Kind::Value {
                owned += 1;
                Place::Owned(owned - 1)
            } else {
                words += 1;
                Place::Word(words - 1)
            }
        })
        .collect();
    (places, words, owned, views)
}

/// The codes of the function values of a unit, which `Op::CallLambda` calls: function
/// value `first + i` of the definition is at `codes[i]`.
struct Lambdas<'a> {
    first: u32,
    codes: &'a [u32],
}

/// A jump target before the layout is known: a block, or a stub that moves a side's
/// arguments of a branch and then jumps.
const STUB: u32 = 1 << 31;

/// Translates `func`. `index` gives each callee's code, and `enters` whether a call of
/// it enters a graph of number functions; `lambdas` gives the code of each function
/// value of its unit.
fn translate<'f>(
    func: &'f Func,
    ws: &Workspace,
    index: &HashMap<SymbolId, u32>,
    enters: &HashMap<SymbolId, bool>,
    lambdas: &Lambdas,
) -> Code {
    let (places, words, owned, views) = places(func);
    let word_of = |v: Val| match places[v.0 as usize] {
        Place::Word(i) => i,
        Place::Owned(_) => unreachable!("{v} is an owned value"),
    };
    let owned_of = |v: Val| match places[v.0 as usize] {
        Place::Owned(i) => i,
        Place::Word(_) => unreachable!("{v} is not an owned value"),
    };
    // The place of an element `ListSet` or `ListPush` stores: its word or its owned slot.
    let element_of = |v: Val| match places[v.0 as usize] {
        Place::Word(i) | Place::Owned(i) => i,
    };
    let mut uses = vec![0u32; func.kinds.len()];
    for b in &func.blocks {
        for i in &b.insts {
            for v in i.op.uses() {
                uses[v.0 as usize] += 1;
            }
        }
        for v in b.end.uses() {
            uses[v.0 as usize] += 1;
        }
    }
    let mut code = Code {
        symbol: func.symbol,
        name: func.name.clone(),
        ret: func.ret,
        values: func.values.clone(),
        ins: Vec::new(),
        spans: Vec::new(),
        inlined: Vec::new(),
        around: (0..=func.inlined.len() as u32)
            .map(|k| func.calls_around(k).into())
            .collect(),
        template: vec![0; (words + views) as usize],
        owned,
        views: vec![
            Borrowed {
                holder: 0,
                part: ViewPart::Field(0),
                word: 0,
            };
            views as usize
        ],
        params: func.params.iter().map(|p| places[p.0 as usize]).collect(),
        moves: Vec::new(),
        calls: Vec::new(),
        value_calls: Vec::new(),
        externs: Vec::new(),
        spawns: Vec::new(),
        selects: Vec::new(),
        lists: Vec::new(),
        updates: Vec::new(),
        messages: Vec::new(),
        proved_start: 0,
        flagged: Vec::new(),
    };
    // A run that audits proofs keeps the check of every flagged instruction and notes
    // the instruction (plan 097); any other run leaves the check out.
    let audit = ws.audits_proofs();
    // Each parameter the function borrows is a view of the place its caller gave.
    for (j, p) in func.borrowed_params().enumerate() {
        let view = owned_of(p) & !VIEW;
        code.views[view as usize] = Borrowed {
            holder: VIEW,
            part: ViewPart::Lent(j as u32),
            word: words + view,
        };
    }
    let mut starts = Vec::with_capacity(func.blocks.len());
    // Jumps with arguments out of a branch, made after the blocks.
    let mut stubs: Vec<(&Target, Span)> = Vec::new();
    let moves_of = |code: &mut Code, t: &Target| -> (u32, u16, bool) {
        let params = &func.block(t.block).params;
        let start = code.moves.len();
        for (&a, &p) in t.args.iter().zip(params) {
            if a != p {
                code.moves.push(Move {
                    from: places[a.0 as usize],
                    to: places[p.0 as usize],
                });
            }
        }
        let moves = &code.moves[start..];
        let same = |x: Place, y: Place| match (x, y) {
            (Place::Word(a), Place::Word(b)) | (Place::Owned(a), Place::Owned(b)) => a == b,
            _ => false,
        };
        let parallel = moves
            .iter()
            .any(|m| moves.iter().any(|n| same(m.from, n.to)));
        (start as u32, (code.moves.len() - start) as u16, parallel)
    };
    for b in &func.blocks {
        starts.push(code.ins.len() as u32);
        let last = b.insts.len().checked_sub(1);
        // The compare that the branch tests, when nothing else reads it.
        let fused_compare = match (&b.end, last.map(|l| &b.insts[l])) {
            (End::Branch { cond, .. }, Some(i))
                if i.dst == Some(*cond)
                    && uses[cond.0 as usize] == 1
                    && matches!(i.op, Op::Compare { .. }) =>
            {
                Some(&i.op)
            }
            _ => None,
        };
        let fused_step = match (&b.end, last.map(|l| &b.insts[l])) {
            (End::Jump(_), Some(i)) if matches!(i.op, Op::Step) => Some(i.span),
            _ => None,
        };
        let skip_last = fused_compare.is_some() || fused_step.is_some();
        // The body the current instruction is in.
        let mut inside = b.inlined;
        for (ii, inst) in b.insts.iter().enumerate() {
            if skip_last && Some(ii) == last {
                break;
            }
            let span = inst.span;
            let d = || inst.dst.expect("the instruction has a result");
            let kinds = crate::stops::audit::flags(&inst.op);
            if audit && kinds != 0 {
                code.flagged.push((code.ins.len() as u32, kinds));
            }
            let ins = match &inst.op {
                Op::Const(c) => {
                    code.template[word_of(d()) as usize] = match *c {
                        Const::Int(v) => v as u64,
                        Const::F64(v) => v.to_bits(),
                        Const::Bool(v) => v as u64,
                        Const::Unit => 0,
                    };
                    continue;
                }
                Op::IntArith {
                    kind: IntKind::I64,
                    op,
                    a,
                    b,
                    proved,
                } if !audit && proved.all(IntKind::I64, *op) => Ins::I64Proved {
                    op: *op,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::IntArith {
                    kind,
                    op,
                    a,
                    b,
                    proved,
                } if !audit && proved.all(*kind, *op) => Ins::ArithProved {
                    kind: *kind,
                    op: *op,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::IntArith {
                    kind,
                    op: op @ (Arith::Div | Arith::Rem),
                    a,
                    b,
                    proved,
                } if !audit && proved.any() => Ins::DivPartly {
                    kind: *kind,
                    op: *op,
                    zero: proved.zero,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::IntArith {
                    kind: IntKind::I64,
                    op,
                    a,
                    b,
                    ..
                } => Ins::I64Arith {
                    op: *op,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::IntArith { kind, op, a, b, .. } => Ins::IntArith {
                    kind: *kind,
                    op: *op,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::IntNeg {
                    kind,
                    a,
                    proved: true,
                } if !audit => Ins::NegProved {
                    kind: *kind,
                    d: word_of(d()),
                    a: word_of(*a),
                },
                Op::IntNeg { kind, a, .. } => Ins::IntNeg {
                    kind: *kind,
                    d: word_of(d()),
                    a: word_of(*a),
                },
                Op::IntBit {
                    kind,
                    op,
                    a,
                    b,
                    proved: true,
                } if !audit => Ins::ShiftProved {
                    kind: *kind,
                    op: *op,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::IntBit { kind, op, a, b, .. } => Ins::IntBit {
                    kind: *kind,
                    op: *op,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::IntNot { kind, a } => Ins::IntNot {
                    kind: *kind,
                    d: word_of(d()),
                    a: word_of(*a),
                },
                Op::F64Arith { op, a, b } => Ins::F64Arith {
                    op: *op,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::F64Neg { a } => Ins::F64Neg {
                    d: word_of(d()),
                    a: word_of(*a),
                },
                Op::Compare { kind, rel, a, b } => Ins::Compare {
                    kind: *kind,
                    rel: *rel,
                    d: word_of(d()),
                    a: word_of(*a),
                    b: word_of(*b),
                },
                Op::Not { a } => Ins::Not {
                    d: word_of(d()),
                    a: word_of(*a),
                },
                Op::CallBuiltin { builtin, args } => Ins::Builtin {
                    builtin: *builtin,
                    d: word_of(d()),
                    a: word_of(args[0]),
                    b: args.get(1).map_or(0, |b| word_of(*b)),
                },
                Op::Step => Ins::Step,
                Op::Enter(_) => Ins::Enter,
                Op::Leave(_) => Ins::Leave,
                Op::Check {
                    cond,
                    message,
                    proved,
                } => {
                    // `prove::drop_checks` removed every proved check of a form that
                    // is not audited.
                    assert!(
                        audit || !proved,
                        "a proved check in `{}`, which is not audited",
                        func.name
                    );
                    code.messages.push(message.clone());
                    Ins::Check {
                        cond: word_of(*cond),
                        message: code.messages.len() as u32 - 1,
                    }
                }
                Op::Call {
                    func: callee,
                    args,
                    borrows,
                    proved,
                } => {
                    code.calls.push(CallSite {
                        callee: index[callee],
                        args: args.iter().map(|a| places[a.0 as usize]).collect(),
                        lent: *borrows,
                        dst: places[d().0 as usize],
                        enters_numbers: enters[callee],
                        proved: *proved,
                    });
                    Ins::Call(code.calls.len() as u32 - 1)
                }
                // A call of a function value whose code is known runs as a call of a
                // function: the same nesting check, depth, and frame as `CallValue`. A
                // function value's graph is its definition's, so the call enters none.
                Op::CallLambda {
                    index: i,
                    args,
                    borrows,
                } => {
                    code.calls.push(CallSite {
                        callee: lambdas.codes[(*i - lambdas.first) as usize],
                        args: args.iter().map(|a| places[a.0 as usize]).collect(),
                        lent: *borrows,
                        dst: places[d().0 as usize],
                        enters_numbers: false,
                        proved: false,
                    });
                    Ins::Call(code.calls.len() as u32 - 1)
                }
                Op::CallExtern {
                    func: callee,
                    types,
                    args,
                    builtin,
                    borrows,
                } => {
                    code.externs.push(ExternSite {
                        func: *callee,
                        kind: match builtin {
                            Some(b) => vm::Extern::Builtin(*b),
                            None => vm::resolve_extern(ws, *callee),
                        },
                        types: types.clone(),
                        lent: *borrows,
                        args: args
                            .iter()
                            .map(|a| (places[a.0 as usize], func.kind(*a)))
                            .collect(),
                        dst: places[d().0 as usize],
                        dst_kind: func.kind(d()),
                    });
                    Ins::CallExtern(code.externs.len() as u32 - 1)
                }
                Op::ConstValue(i) => Ins::ConstValue {
                    d: owned_of(d()),
                    index: *i,
                },
                Op::Dup { a } => Ins::Dup {
                    d: owned_of(d()),
                    a: owned_of(*a),
                },
                Op::Drop { a } => Ins::Drop { a: owned_of(*a) },
                Op::Box { a } => Ins::Box {
                    kind: func.kind(*a),
                    d: owned_of(d()),
                    a: word_of(*a),
                },
                Op::Unbox { a, .. } => Ins::Unbox {
                    d: word_of(d()),
                    a: owned_of(*a),
                },
                Op::MakeList { items } => {
                    code.lists
                        .push(items.iter().map(|&v| owned_of(v)).collect());
                    Ins::MakeList {
                        d: owned_of(d()),
                        items: code.lists.len() as u32 - 1,
                    }
                }
                Op::Index { list, index } => Ins::Index {
                    d: owned_of(d()),
                    list: owned_of(*list),
                    index: word_of(*index),
                },
                Op::ListLen { list } => Ins::ListLen {
                    d: word_of(d()),
                    list: owned_of(*list),
                },
                Op::BytesLen { bytes } => Ins::BytesLen {
                    d: word_of(d()),
                    bytes: owned_of(*bytes),
                },
                Op::ListGet { list, index } => Ins::ListGet {
                    d: word_of(d()),
                    list: owned_of(*list),
                    index: word_of(*index),
                },
                Op::BytesGet { bytes, index } => Ins::BytesGet {
                    d: word_of(d()),
                    bytes: owned_of(*bytes),
                    index: word_of(*index),
                },
                Op::BytesRead {
                    bytes,
                    at,
                    width,
                    big,
                } => Ins::BytesRead {
                    d: word_of(d()),
                    bytes: owned_of(*bytes),
                    at: word_of(*at),
                    width: *width,
                    big: *big,
                },
                Op::BytesPush { bytes, byte } => Ins::BytesPush {
                    d: owned_of(d()),
                    bytes: owned_of(*bytes),
                    byte: word_of(*byte),
                },
                Op::ListSet { list, index, value } => Ins::ListSet {
                    kind: func.kind(*value),
                    d: owned_of(d()),
                    list: owned_of(*list),
                    index: word_of(*index),
                    value: element_of(*value),
                },
                Op::ListPush { list, value } => Ins::ListPush {
                    kind: func.kind(*value),
                    d: owned_of(d()),
                    list: owned_of(*list),
                    value: element_of(*value),
                },
                Op::Concat { a, b } => Ins::Concat {
                    d: owned_of(d()),
                    a: owned_of(*a),
                    b: owned_of(*b),
                },
                Op::CompareText { rel, a, b } => Ins::CompareText {
                    rel: *rel,
                    d: word_of(d()),
                    a: owned_of(*a),
                    b: owned_of(*b),
                },
                Op::CompareValue { rel, a, b } => Ins::CompareValue {
                    rel: *rel,
                    d: word_of(d()),
                    a: owned_of(*a),
                    b: owned_of(*b),
                },
                Op::MakeRecord { fields } => {
                    code.lists
                        .push(fields.iter().map(|&v| owned_of(v)).collect());
                    Ins::MakeRecord {
                        d: owned_of(d()),
                        fields: code.lists.len() as u32 - 1,
                    }
                }
                Op::Field { record, index } => Ins::Field {
                    d: owned_of(d()),
                    record: owned_of(*record),
                    index: *index,
                },
                Op::FieldNumber { record, index } => Ins::FieldNumber {
                    d: word_of(d()),
                    record: owned_of(*record),
                    index: *index,
                },
                Op::TakeField { record, index } => Ins::TakeField {
                    d: owned_of(d()),
                    record: owned_of(*record),
                    index: *index,
                },
                Op::UpdateRecord {
                    base,
                    values,
                    positions,
                } => {
                    let values = (values.iter())
                        .map(|&v| (places[v.0 as usize], func.kind(v)))
                        .collect();
                    code.updates.push((values, positions.clone()));
                    Ins::UpdateRecord {
                        d: owned_of(d()),
                        base: owned_of(*base),
                        update: code.updates.len() as u32 - 1,
                    }
                }
                Op::MakeVariant { tag, values } => {
                    code.lists
                        .push(values.iter().map(|&v| owned_of(v)).collect());
                    Ins::MakeVariant {
                        tag: *tag,
                        d: owned_of(d()),
                        values: code.lists.len() as u32 - 1,
                    }
                }
                Op::TagIs { a, tag } => Ins::TagIs {
                    tag: *tag,
                    d: word_of(d()),
                    a: owned_of(*a),
                },
                Op::Payload { a, index } => Ins::Payload {
                    index: *index,
                    d: owned_of(d()),
                    a: owned_of(*a),
                },
                Op::PayloadNumber { a, index } => Ins::PayloadNumber {
                    index: *index,
                    d: word_of(d()),
                    a: owned_of(*a),
                },
                Op::ElementUpdate { .. } => {
                    unreachable!("only machine code and C update a record inside a list")
                }
                Op::DivideBy { .. } => {
                    unreachable!("only machine code divides by an inverse")
                }
                Op::EntryAt { .. } | Op::EntryNumber { .. } | Op::EntrySet { .. } => {
                    unreachable!("only machine code reads and writes an entry")
                }
                Op::Borrow { holder, part } => {
                    let view = owned_of(d()) & !VIEW;
                    code.views[view as usize] = Borrowed {
                        holder: owned_of(*holder),
                        part: match *part {
                            Part::Element(i) => ViewPart::Element(word_of(i)),
                            Part::Field(n) => ViewPart::Field(n),
                            Part::Payload(n) => ViewPart::Payload(n),
                            Part::Entry(_) => unreachable!("only machine code reads an entry"),
                        },
                        word: words + view,
                    };
                    Ins::Borrow { view }
                }
                Op::ErrMade { a } => Ins::ErrMade { a: owned_of(*a) },
                Op::ErrPassed { a } => Ins::ErrPassed { a: owned_of(*a) },
                Op::FuncRef(func) => Ins::FuncRef {
                    d: owned_of(d()),
                    func: *func,
                },
                Op::MakeClosure { index, captures } => {
                    code.lists
                        .push(captures.iter().map(|&v| owned_of(v)).collect());
                    Ins::MakeClosure {
                        d: owned_of(d()),
                        index: *index,
                        captures: code.lists.len() as u32 - 1,
                    }
                }
                Op::CallValue { f, args, lent } => {
                    debug_assert!(!lent, "only machine code lends a function value");
                    code.value_calls.push(ValueSite {
                        f: owned_of(*f),
                        args: args.iter().map(|&a| owned_of(a)).collect(),
                        dst: owned_of(d()),
                    });
                    Ins::CallValue(code.value_calls.len() as u32 - 1)
                }
                Op::Spawn {
                    func: callee, args, ..
                } => {
                    code.spawns.push(SpawnSite {
                        callee: index[callee],
                        func: *callee,
                        args: args.iter().map(|a| places[a.0 as usize]).collect(),
                        kinds: args.iter().map(|&a| func.kind(a)).collect(),
                        dst: owned_of(d()),
                    });
                    Ins::Spawn(code.spawns.len() as u32 - 1)
                }
                Op::Wait { task } => Ins::Wait {
                    d: places[d().0 as usize],
                    task: owned_of(*task),
                },
                Op::MakeChannel { capacity } => Ins::MakeChannel {
                    d: owned_of(d()),
                    capacity: word_of(*capacity),
                },
                Op::Channel { op, chan, value } => Ins::Channel {
                    op: *op,
                    d: places[d().0 as usize],
                    chan: owned_of(*chan),
                    value: value.map_or(u32::MAX, owned_of),
                    split: false,
                },
                Op::Receive { chan } => Ins::Channel {
                    op: crate::compile::ChannelOp::Receive,
                    d: places[d().0 as usize],
                    chan: owned_of(*chan),
                    value: u32::MAX,
                    split: true,
                },
                Op::Received => Ins::Received { d: word_of(d()) },
                Op::Select { arms, last, at } => {
                    use super::{SelectArm, SelectLast};
                    let arms = (arms.iter())
                        .map(|arm| match *arm {
                            SelectArm::Receive { chan } => SelectSlots::Receive {
                                chan: owned_of(chan),
                            },
                            SelectArm::Send { chan, value } => SelectSlots::Send {
                                chan: owned_of(chan),
                                value: owned_of(value),
                            },
                            SelectArm::Wait { task } => SelectSlots::Wait {
                                task: owned_of(task),
                            },
                            SelectArm::NetAccept { sock } => SelectSlots::NetAccept {
                                sock: owned_of(sock),
                            },
                            SelectArm::NetRead { sock, max } => SelectSlots::NetRead {
                                sock: owned_of(sock),
                                max: owned_of(max),
                            },
                            SelectArm::UdpRecv { sock, max } => SelectSlots::UdpRecv {
                                sock: owned_of(sock),
                                max: owned_of(max),
                            },
                        })
                        .collect();
                    let last = match last {
                        SelectLast::None => SelectEnd::None,
                        SelectLast::After(ms) => SelectEnd::After(word_of(*ms)),
                        SelectLast::Otherwise => SelectEnd::Otherwise,
                    };
                    code.selects.push(SelectSite {
                        arms,
                        last,
                        at: at.clone(),
                        dst: owned_of(d()),
                    });
                    Ins::Select(code.selects.len() as u32 - 1)
                }
                Op::Selected => Ins::Selected { d: word_of(d()) },
                Op::ListTakeAt { list, index } => Ins::ListTakeAt {
                    d: owned_of(d()),
                    list: owned_of(*list),
                    index: word_of(*index),
                },
                Op::ListPutAt { list, index, value } => Ins::ListPutAt {
                    d: owned_of(d()),
                    list: owned_of(*list),
                    index: word_of(*index),
                    value: owned_of(*value),
                },
                Op::MapTakeAt { map, key, default } => Ins::MapTakeAt {
                    d: owned_of(d()),
                    map: owned_of(*map),
                    key: owned_of(*key),
                    default: owned_of(*default),
                },
                Op::MapPutAt { map, key, value } => Ins::MapPutAt {
                    d: owned_of(d()),
                    map: owned_of(*map),
                    key: owned_of(*key),
                    value: owned_of(*value),
                },
            };
            code.ins.push(ins);
            code.spans.push(span);
            code.inlined.push(inside);
            inside = func.context_after(inside, &inst.op);
        }
        let end_span = b.insts.last().map_or(Span::default(), |i| i.span);
        let mut target = |t: &'f Target| -> u32 {
            if t.args.is_empty() {
                t.block.0
            } else {
                stubs.push((t, end_span));
                STUB | (stubs.len() as u32 - 1)
            }
        };
        let ins = match &b.end {
            End::Stop { message, .. } => {
                code.messages.push(message.clone());
                Ins::Stop {
                    message: code.messages.len() as u32 - 1,
                }
            }
            End::Return(v) => Ins::Return(places[v.0 as usize]),
            // Every way into the function but a proved call starts at instruction 0
            // and goes on at the side with the checks. The proved side is made after
            // the blocks.
            End::Entry { checked, proved } => {
                assert!(
                    checked.args.is_empty() && proved.args.is_empty(),
                    "an entry end passes no argument"
                );
                Ins::Jump {
                    to: checked.block.0,
                    moves: 0,
                    len: 0,
                    step: false,
                    parallel: false,
                }
            }
            End::Jump(t) => {
                let (moves, len, parallel) = moves_of(&mut code, t);
                Ins::Jump {
                    to: t.block.0,
                    moves,
                    len,
                    step: fused_step.is_some(),
                    parallel,
                }
            }
            End::Branch { cond, then, els } => {
                let (then, els) = (target(then), target(els));
                match fused_compare {
                    Some(&Op::Compare {
                        kind: Kind::Int(IntKind::I64),
                        rel,
                        a,
                        b,
                    }) => Ins::BranchI64 {
                        rel,
                        a: word_of(a),
                        b: word_of(b),
                        then,
                        els,
                    },
                    Some(&Op::Compare { kind, rel, a, b }) => Ins::BranchCompare {
                        kind,
                        rel,
                        a: word_of(a),
                        b: word_of(b),
                        then,
                        els,
                    },
                    _ => Ins::Branch {
                        cond: word_of(*cond),
                        then,
                        els,
                    },
                }
            }
        };
        code.ins.push(ins);
        code.spans.push(match &b.end {
            End::Stop { span, .. } => *span,
            _ => fused_step.unwrap_or(end_span),
        });
        code.inlined.push(inside);
    }
    let mut stub_starts = Vec::with_capacity(stubs.len());
    for (t, span) in stubs {
        stub_starts.push(code.ins.len() as u32);
        let (moves, len, parallel) = moves_of(&mut code, t);
        code.ins.push(Ins::Jump {
            to: t.block.0,
            moves,
            len,
            step: false,
            parallel,
        });
        code.spans.push(span);
        // A jump of a stub stops nothing.
        code.inlined.push(0);
    }
    // Where a proved call starts: the drops of the first block again, then the side
    // without checks (`verify` holds that the first block has nothing else).
    if let Some(End::Entry { proved, .. }) = func.blocks.first().map(|b| &b.end) {
        code.proved_start = code.ins.len() as u32;
        for i in 0..func.blocks[0].insts.len() {
            let at = starts[0] as usize + i;
            code.ins.push(code.ins[at]);
            code.spans.push(code.spans[at]);
            code.inlined.push(0);
        }
        code.ins.push(Ins::Jump {
            to: proved.block.0,
            moves: 0,
            len: 0,
            step: false,
            parallel: false,
        });
        code.spans.push(Span::default());
        code.inlined.push(0);
    }
    let at = |t: u32| {
        if t & STUB != 0 {
            stub_starts[(t & !STUB) as usize]
        } else {
            starts[t as usize]
        }
    };
    for ins in &mut code.ins {
        match ins {
            Ins::Jump { to, .. } => *to = at(*to),
            Ins::Branch { then, els, .. }
            | Ins::BranchI64 { then, els, .. }
            | Ins::BranchCompare { then, els, .. } => {
                *then = at(*then);
                *els = at(*els);
            }
            _ => {}
        }
    }
    code
}

/// `vm::call_extern` of `func`, which runs as `kind` says: a function with effects, or one
/// the runtime lacks (a built-in runs through `vm::run_builtin`). A slow effect that
/// suspends the task takes the steps it did not count from `env.counters`
/// (`vm::unused_steps`), and the caller reloads its limit. Out of the loop of `run`, which
/// it would make larger.
#[inline(never)]
fn call_extern(
    env: &mut Env,
    func: SymbolId,
    kind: Extern,
    args: &mut [Value],
    types: &[Ty],
) -> Result<Value, vm::CallErr> {
    let counters = &mut env.counters;
    if let Extern::Builtin(b) = kind {
        return Ok(vm::run_builtin_steps(
            env.ws,
            b,
            args,
            types,
            &mut |extra| {
                vm::charge_steps(
                    &mut counters.steps,
                    &mut counters.limit,
                    &mut *env.host,
                    extra,
                )
            },
        )?);
    }
    let unused = &mut || vm::unused_steps(&mut counters.limit, counters.steps);
    vm::call_extern(
        env.ws,
        func,
        kind,
        args,
        types,
        &mut *env.host,
        unused,
        &mut |_, _| Ok(()),
    )
}

/// Takes the owned value out of slot `i`.
#[inline(always)]
fn take(owned: &mut [Option<Value>], i: usize) -> Value {
    owned[i]
        .take()
        .expect("an owned value is taken once; a `Dup` is missing")
}

/// The element `ListSet` or `ListPush` stores, of kind `kind` at place `at`: the owned
/// value taken out of its slot, or the value of a word.
#[inline(always)]
fn element(owned: &mut [Option<Value>], ob: usize, w: &[u64], kind: Kind, at: u32) -> Value {
    match kind {
        Kind::Value => take(owned, ob + at as usize),
        _ => value(kind, w[at as usize]),
    }
}

/// The owned value in slot `i`, still owned there.
#[inline(always)]
fn borrow(owned: &[Option<Value>], i: usize) -> &Value {
    owned[i]
        .as_ref()
        .expect("an owned value is read after it is given up")
}

/// The value that an operand that borrows reads at owned slot `i` of the frame `here`:
/// the owned value in the slot, or, for a borrowed value (`VIEW`), the part of its holder
/// that it names, read through the holder again, or the value of a borrowed parameter,
/// read through the place its caller gave. A flat list's element is built as a value.
#[inline(always)]
fn read<'a>(code: &Code, here: Here<'a>, i: u32) -> Cow<'a, Value> {
    if i & VIEW == 0 {
        return Cow::Borrowed(borrow(here.owned, here.ob + i as usize));
    }
    read_view(code, here, i & !VIEW)
}

/// The value of view `k` of `code`, read through its holder, or, for a borrowed parameter,
/// through its place (`walk`). In a debug build, checks that the part is at the address
/// the `Borrow`, or the call, found: the borrow rule keeps the holder unchanged while the
/// view is read.
fn read_view<'a>(code: &Code, here: Here<'a>, k: u32) -> Cow<'a, Value> {
    let view = &code.views[k as usize];
    if let ViewPart::Lent(j) = view.part {
        let lent = &here.lent[j as usize];
        let (v, at) = with_address(walk(here.owned, lent));
        debug_assert!(
            lent.at == 0 || lent.at == at,
            "a borrowed parameter of `{}` is read after its caller's value changed",
            code.name
        );
        return v;
    }
    let Cow::Borrowed(holder) = read(code, here, view.holder) else {
        unreachable!("a number has no parts");
    };
    let (v, at) = part_of(holder, view.part, here.words);
    debug_assert_eq!(
        at, here.words[view.word as usize],
        "a borrowed value of `{}` is read after its holder changed",
        code.name
    );
    v
}

/// The value at the place `lent` of the stack `owned`.
fn walk<'a>(owned: &'a [Option<Value>], lent: &Lent) -> Cow<'a, Value> {
    let root = owned[lent.slot]
        .as_ref()
        .expect("a borrowed argument is read after its owner gave it up");
    let mut v = Cow::Borrowed(root);
    for &s in &lent.steps[..lent.len as usize] {
        let Cow::Borrowed(holder) = v else {
            unreachable!("a number has no parts");
        };
        v = step_of(holder, s);
    }
    v
}

/// `v`, and its address when it is read in place, or 0 for a value built.
fn with_address(v: Cow<'_, Value>) -> (Cow<'_, Value>, u64) {
    let at = match &v {
        Cow::Borrowed(v) => std::ptr::from_ref::<Value>(v) as usize as u64,
        Cow::Owned(_) => 0,
    };
    (v, at)
}

/// The part `part` of `holder`, whose index, for an element, is in `words`, and where it
/// is: the address of the value read in place, or 0 for an element built as a value.
fn part_of<'a>(holder: &'a Value, part: ViewPart, words: &[u64]) -> (Cow<'a, Value>, u64) {
    let v = match part {
        ViewPart::Element(w) => step_of(holder, Step::Element(words[w as usize])),
        ViewPart::Field(n) => step_of(holder, Step::Field(n)),
        ViewPart::Payload(n) => step_of(holder, Step::Payload(n)),
        ViewPart::Lent(_) => unreachable!("a borrowed parameter has no holder"),
    };
    with_address(v)
}

/// The part `step` of `holder`.
fn step_of(holder: &Value, step: Step) -> Cow<'_, Value> {
    match step {
        Step::Element(i) => {
            let items = holder.as_list();
            match items.as_values() {
                Some(values) => Cow::Borrowed(&values[i as usize]),
                None => Cow::Owned(
                    items
                        .get(i as usize)
                        .expect("the `Borrow` checked the index"),
                ),
            }
        }
        Step::Field(n) => match holder {
            Value::Record(fields) => Cow::Borrowed(&fields[n as usize]),
            other => panic!("field of {other:?}; the checker should prevent this"),
        },
        Step::Payload(n) => match holder {
            Value::Variant(_, Some(values)) => Cow::Borrowed(&values[n as usize]),
            other => panic!("payload of {other:?}; the checker should prevent this"),
        },
    }
}

/// The place of the value at owned slot `i` of the frame `here`, for a call that passes it
/// borrowed: the frame's own slot, the place a view of it reads through, or the place its
/// caller gave a borrowed parameter. `None` when the place would read more than `PATH`
/// parts.
fn locate(code: &Code, here: Here, i: u32) -> Option<Lent> {
    if i & VIEW == 0 {
        return Some(Lent::slot(here.ob + i as usize));
    }
    let view = &code.views[(i & !VIEW) as usize];
    let step = match view.part {
        ViewPart::Lent(j) => return Some(here.lent[j as usize]),
        ViewPart::Element(w) => Step::Element(here.words[w as usize]),
        ViewPart::Field(n) => Step::Field(n),
        ViewPart::Payload(n) => Step::Payload(n),
    };
    let mut lent = locate(code, here, view.holder)?;
    let at = lent.len as usize;
    if at == PATH {
        return None;
    }
    lent.steps[at] = step;
    lent.len += 1;
    Some(lent)
}

/// Gives the callee of a call the arguments of `args` at the positions of `lent`, read in
/// the caller's frame at `ob`, `wb`, and `lb`: their places go to `Stacks::lent`, and an
/// argument whose place would read more than `PATH` parts is copied to a pin first, which
/// goes below the callee's frame.
fn lend_args(
    code: &Code,
    st: &mut Stacks,
    (ob, wb, lb): (usize, usize, usize),
    args: &[Place],
    lent: super::Borrows,
) {
    for (i, &a) in args.iter().enumerate() {
        if !lent.has(i) {
            continue;
        }
        let Place::Owned(a) = a else {
            unreachable!("an argument passed borrowed is an owned value")
        };
        let here = Here {
            owned: &st.owned,
            ob,
            words: &st.words[wb..],
            lent: &st.lent[lb..],
        };
        let place = match locate(code, here, a) {
            Some(mut place) => {
                if cfg!(debug_assertions) && place.len > 0 {
                    place.at = with_address(walk(here.owned, &place)).1;
                }
                place
            }
            None => {
                let pin = read(code, here, a).into_owned();
                st.owned.push(Some(pin));
                Lent::slot(st.owned.len() - 1)
            }
        };
        st.lent.push(place);
    }
}

/// Runs code `entry` on the frame the caller set up, and returns its result: a word, or
/// an owned value. `codes` is every translated function, with where the targets of
/// function values are.
fn run<'w>(
    codes: (&[Arc<Code>], &Targets),
    st: &mut Stacks,
    entries: &mut u64,
    entry: u32,
    base: usize,
    env: &mut Env<'_, 'w>,
) -> Result<(u64, Option<Value>), Stop> {
    // A run-time error ends `run_until_error`, and the run stops with the frames of the
    // callers (`fail`). The loop that runs instructions has no other way out, so a job
    // costs it nothing.
    match run_until_error(codes, st, entries, (entry, 0, base, 0, 0), env) {
        Ok(result) => Ok(result),
        Err(f) => Err(fail(codes.0, st, env, f.at, f.message, f.inner)),
    }
}

/// `a op b` on two integers of kind `k` at a site the engine proved (plan 097): the
/// result of `int_arith` or `i64_arith` when their checks pass, with no stop. Were the
/// proof wrong, the result is still an integer of the kind: the low bits of a sum, a
/// difference, a product, or a quotient, and 0 for a division by zero. Machine code
/// has the same results.
#[inline(always)]
fn int_arith_proved(op: Arith, k: IntKind, a: i64, b: i64) -> i64 {
    match (op, k) {
        (Arith::Add | Arith::Sub | Arith::Mul, _) => vm::int_wrapping(k, op, a, b),
        (Arith::Div, IntKind::U64) => (a as u64).checked_div(b as u64).unwrap_or(0) as i64,
        (Arith::Rem, IntKind::U64) => match b {
            0 => a,
            _ => ((a as u64) % (b as u64)) as i64,
        },
        (Arith::Div, _) => vm::int_wrap(k, if b == 0 { 0 } else { a.wrapping_div(b) }),
        // The remainder as machine code computes it: `a - (a / b) * b`.
        (Arith::Rem, _) => vm::int_wrap(k, if b == 0 { a } else { a.wrapping_rem(b) }),
    }
}

/// `-a` on an integer of signed kind `k` at a site the engine proved, as
/// `int_arith_proved`.
#[inline(always)]
fn int_neg_proved(k: IntKind, a: i64) -> i64 {
    vm::int_wrap(k, a.wrapping_neg())
}

/// `a << b` or `a >> b` on an integer of kind `k` at a site the engine proved: the
/// result of `int_bit` when the count is in range, with no stop. Were the proof wrong,
/// the count is taken as the instruction of machine code takes it (`FnGen::int_bit`):
/// modulo 32 for `<<` of a `U32`, which is the 32-bit `lslv`, and modulo 64 for every
/// other shift, which is a 64-bit `lslv`, `lsrv`, or `asrv`. So the two modes give the
/// same number for any count.
#[inline(always)]
fn int_shift_proved(op: BitOp, k: IntKind, a: i64, b: i64) -> i64 {
    let n = b as u32;
    match (op, k.signed()) {
        (BitOp::Shl, _) if k == IntKind::U32 => i64::from((a as u32).wrapping_shl(n)),
        (BitOp::Shl, _) => vm::int_wrap(k, a.wrapping_shl(n)),
        (_, true) => a.wrapping_shr(n),
        (_, false) => (a as u64).wrapping_shr(n) as i64,
    }
}

/// In a run that audits proofs: the instruction before `pc` of `code` stopped with
/// `message`. Panics when the instruction's site is proved and the error is of a kind
/// its flags name (`stops::audit::flagged_stop`).
#[cold]
#[inline(never)]
fn flagged_stop(
    ws: &Workspace,
    codes: &[Arc<Code>],
    caller: Option<&Frame>,
    code: &Code,
    pc: usize,
    message: &str,
) {
    let at = (pc - 1) as u32;
    if let Some(&(_, kinds)) = code.flagged.iter().find(|(i, _)| *i == at) {
        // The frame below is the call that entered the function.
        let call = caller.map(|f| {
            let c = &codes[f.code as usize];
            (c.symbol, c.spans[f.pc as usize - 1])
        });
        let here = (code.symbol, code.spans[pc - 1]);
        crate::stops::audit::flagged_stop(ws, here, call, kinds, message);
    }
}

/// A run-time error of the interpreter, before its call stack is known: the code and the
/// instruction after the one that failed, and its message, or the error of machine code
/// called there or of a task at a `wait`.
struct Failure {
    at: (u32, usize),
    message: String,
    inner: Option<Stop>,
}

/// Runs code `ci` from instruction `pc`, on the frame at word, owned, and borrowed bases
/// `wb`, `ob`, and `lb`, until the entry returns or a run-time error.
fn run_until_error<'w>(
    (codes, targets): (&[Arc<Code>], &Targets),
    st: &mut Stacks,
    entries: &mut u64,
    (ci, wb, ob, lb, pc): (u32, usize, usize, usize, usize),
    env: &mut Env<'_, 'w>,
) -> Result<(u64, Option<Value>), Failure> {
    let (mut ci, mut wb, mut ob, mut lb, mut pc) = (ci, wb, ob, lb, pc);
    let mut code = &codes[ci as usize];
    // The limit of the task's steps, kept here and in `env.counters`, where machine code
    // a call runs may raise it.
    let mut limit = env.counters.limit;
    // A run-time error at the instruction before `pc` with `$message`, or the error
    // `$inner` of machine code called there or of a task at a `wait`.
    macro_rules! fail {
        ($message:expr, $inner:expr) => {{
            let message: String = $message;
            return Err(Failure {
                at: (ci, pc),
                message,
                inner: $inner,
            });
        }};
    }
    // The error at the instruction before `pc`.
    macro_rules! stop {
        ($message:expr) => {{
            let message: String = $message;
            if !code.flagged.is_empty() {
                flagged_stop(env.ws, codes, st.frames.last(), code, pc, &message);
            }
            fail!(message, None)
        }};
    }
    macro_rules! check {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(m) => stop!(m.to_string()),
            }
        };
    }
    // Counts a step, and past the limit takes more steps or stops.
    macro_rules! step {
        () => {{
            env.counters.steps += 1;
            if env.counters.steps > limit {
                limit = check!(vm::more_steps(
                    env.counters.steps,
                    env.counters.limit,
                    &mut *env.host
                ));
                env.counters.limit = limit;
            }
        }};
    }
    // The frame as a read sees it.
    macro_rules! here {
        () => {
            Here {
                owned: &st.owned,
                ob,
                words: &st.words[wb..],
                lent: &st.lent[lb..],
            }
        };
    }
    // The value an operand that borrows reads at owned slot `$i` of the frame.
    macro_rules! read {
        ($i:expr) => {
            read(code, here!(), $i)
        };
    }
    loop {
        let ins = code.ins[pc];
        pc += 1;
        let w = &mut st.words[wb..];
        match ins {
            Ins::I64Arith { op, d, a, b } => {
                let r = check!(vm::i64_arith(
                    op,
                    w[a as usize] as i64,
                    w[b as usize] as i64
                ));
                w[d as usize] = r as u64;
            }
            Ins::IntArith { kind, op, d, a, b } => {
                let (x, y) = (w[a as usize] as i64, w[b as usize] as i64);
                w[d as usize] = check!(vm::int_arith(op, num(kind), x, y)) as u64;
            }
            Ins::IntNeg { kind, d, a } => {
                let x = w[a as usize] as i64;
                let r = match kind {
                    IntKind::I64 => vm::i64_neg(x).map_err(str::to_string),
                    k => vm::int_neg(num(k), x),
                };
                w[d as usize] = check!(r) as u64;
            }
            Ins::IntBit { kind, op, d, a, b } => {
                let (x, y) = (w[a as usize] as i64, w[b as usize] as i64);
                w[d as usize] = check!(vm::int_bit(op, kind, x, y)) as u64;
            }
            Ins::I64Proved { op, d, a, b } => {
                let (x, y) = (w[a as usize] as i64, w[b as usize] as i64);
                w[d as usize] = int_arith_proved(op, IntKind::I64, x, y) as u64;
            }
            Ins::ArithProved { kind, op, d, a, b } => {
                let (x, y) = (w[a as usize] as i64, w[b as usize] as i64);
                w[d as usize] = int_arith_proved(op, kind, x, y) as u64;
            }
            Ins::DivPartly {
                kind,
                op,
                zero,
                d,
                a,
                b,
            } => {
                let (x, y) = (w[a as usize] as i64, w[b as usize] as i64);
                // The check that is left can fail only for a divisor that is not zero
                // when the divisor's check is the proved one, and only for a divisor of
                // zero when the quotient's is.
                let r = if (y == 0) == zero {
                    int_arith_proved(op, kind, x, y)
                } else if kind == IntKind::I64 {
                    check!(vm::i64_arith(op, x, y))
                } else {
                    check!(vm::int_arith(op, num(kind), x, y))
                };
                w[d as usize] = r as u64;
            }
            Ins::NegProved { kind, d, a } => {
                w[d as usize] = int_neg_proved(kind, w[a as usize] as i64) as u64;
            }
            Ins::ShiftProved { kind, op, d, a, b } => {
                let (x, y) = (w[a as usize] as i64, w[b as usize] as i64);
                w[d as usize] = int_shift_proved(op, kind, x, y) as u64;
            }
            Ins::IntNot { kind, d, a } => {
                w[d as usize] = vm::int_not(kind, w[a as usize] as i64) as u64;
            }
            Ins::F64Arith { op, d, a, b } => {
                w[d as usize] = vm::f64_arith(op, f(w[a as usize]), f(w[b as usize])).to_bits();
            }
            Ins::F64Neg { d, a } => w[d as usize] = (-f(w[a as usize])).to_bits(),
            Ins::Compare { kind, rel, d, a, b } => {
                w[d as usize] = holds(kind, rel, w[a as usize], w[b as usize]) as u64;
            }
            Ins::Not { d, a } => w[d as usize] = (w[a as usize] == 0) as u64,
            Ins::Builtin { builtin, d, a, b } => {
                let params = builtin.params();
                let x = value(params[0], w[a as usize]);
                let r = match params.get(1) {
                    Some(&k) => vm::number_builtin(builtin, &[&x, &value(k, w[b as usize])]),
                    None => vm::number_builtin(builtin, &[&x]),
                };
                w[d as usize] = word(&check!(r));
            }
            Ins::Step => step!(),
            Ins::Check { cond, message } => {
                if w[cond as usize] == 0 {
                    stop!(code.messages[message as usize].to_string());
                }
            }
            Ins::Stop { message } => stop!(code.messages[message as usize].to_string()),
            Ins::Jump {
                to,
                moves,
                len,
                step,
                parallel,
            } => {
                if step {
                    step!();
                }
                let moves = &code.moves[moves as usize..moves as usize + len as usize];
                if parallel {
                    move_parallel(st, wb, ob, moves);
                } else {
                    for m in moves {
                        move_one(st, wb, ob, m.from, m.to);
                    }
                }
                pc = to as usize;
            }
            Ins::Branch { cond, then, els } => {
                pc = if w[cond as usize] != 0 { then } else { els } as usize;
            }
            Ins::BranchI64 {
                rel,
                a,
                b,
                then,
                els,
            } => {
                let yes = vm::holds(rel, w[a as usize] as i64, w[b as usize] as i64);
                pc = if yes { then } else { els } as usize;
            }
            Ins::BranchCompare {
                kind,
                rel,
                a,
                b,
                then,
                els,
            } => {
                let yes = holds(kind, rel, w[a as usize], w[b as usize]);
                pc = if yes { then } else { els } as usize;
            }
            Ins::Call(site) => {
                let site = &code.calls[site as usize];
                if let Err(m) = vm::check_nesting(env.counters.depth) {
                    stop!(m);
                }
                env.counters.depth += 1;
                let callee = &codes[site.callee as usize];
                if site.enters_numbers {
                    *entries += 1;
                    if let Some(machine) = env.machine.as_mut() {
                        st.machine_args.clear();
                        for &a in &site.args {
                            match a {
                                Place::Word(i) => st.machine_args.push(st.words[wb + i as usize]),
                                Place::Owned(_) => {
                                    unreachable!("a number graph takes no owned value")
                                }
                            }
                        }
                        let (args, counters) = (&st.machine_args, &mut env.counters);
                        if let Some(r) = machine(
                            env.numbers.func(callee.symbol),
                            args,
                            counters,
                            &mut *env.host,
                        ) {
                            limit = env.counters.limit;
                            match r {
                                Ok(result) => {
                                    env.counters.depth -= 1;
                                    if let Place::Word(d) = site.dst {
                                        st.words[wb + d as usize] = result;
                                    }
                                    continue;
                                }
                                Err(inner) => fail!(String::new(), Some(inner)),
                            }
                        }
                    }
                }
                let (top, nlb) = (st.owned.len(), st.lent.len());
                if !site.lent.is_empty() {
                    lend_args(code, st, (ob, wb, lb), &site.args, site.lent);
                }
                let (nwb, nob) = (st.words.len(), st.owned.len());
                st.words.extend_from_slice(&callee.template);
                st.owned.resize(nob + callee.owned as usize, None);
                for (i, (&from, &to)) in site.args.iter().zip(&callee.params).enumerate() {
                    match (from, to) {
                        (Place::Word(a), Place::Word(p)) => {
                            st.words[nwb + p as usize] = st.words[wb + a as usize];
                        }
                        _ if site.lent.has(i) => {}
                        (Place::Owned(a), Place::Owned(p)) => {
                            st.owned[nob + p as usize] = Some(take(&mut st.owned, ob + a as usize));
                        }
                        _ => unreachable!("an argument has its parameter's kind"),
                    }
                }
                st.frames.push(Frame {
                    code: ci,
                    pc: pc as u32,
                    words: wb,
                    owned: ob,
                    lent: lb,
                    top,
                });
                let start = if site.proved {
                    callee.proved_start as usize
                } else {
                    0
                };
                (ci, wb, ob, lb, pc) = (site.callee, nwb, nob, nlb, start);
                code = callee;
            }
            Ins::Return(place) => {
                let (result, owned) = match place {
                    Place::Word(i) => (w[i as usize], None),
                    Place::Owned(i) => (0, Some(take(&mut st.owned, ob + i as usize))),
                };
                debug_assert!(
                    st.owned[ob..].iter().all(Option::is_none),
                    "`{}` returns while it still owns a value",
                    code.name
                );
                st.words.truncate(wb);
                st.owned.truncate(ob);
                st.lent.truncate(lb);
                let Some(caller) = st.frames.pop() else {
                    return Ok((result, owned));
                };
                // The pins of the call.
                st.owned.truncate(caller.top);
                env.counters.depth -= 1;
                let ret = code.ret;
                (ci, wb, ob, lb, pc) = (
                    caller.code,
                    caller.words,
                    caller.owned,
                    caller.lent,
                    caller.pc as usize,
                );
                code = &codes[ci as usize];
                match code.ins[pc - 1] {
                    Ins::Call(site) => match (code.calls[site as usize].dst, owned) {
                        (Place::Word(d), None) => st.words[wb + d as usize] = result,
                        (Place::Owned(d), Some(v)) => st.owned[ob + d as usize] = Some(v),
                        _ => unreachable!("a call's result has the callee's kind"),
                    },
                    // The result of a call of a function value is boxed.
                    Ins::CallValue(site) => {
                        let v = owned.unwrap_or_else(|| value(ret, result));
                        st.owned[ob + code.value_calls[site as usize].dst as usize] = Some(v);
                    }
                    // The call of a job a `wait` ran here returned: the task holds the
                    // result, and the `wait` gives it.
                    Ins::Wait { d, .. } => {
                        let j = match st.jobs.pop() {
                            Some(j) => j,
                            None => counted_job(st, env),
                        };
                        env.counters.depth = j.depth;
                        *env.error_path = j.error_path;
                        env.host.leave_job();
                        let v = owned.unwrap_or_else(|| value(ret, result));
                        env.host.finished(&j.task, Outcome::Done(v.clone()));
                        if env.host.observes() {
                            let at = (code.symbol, code.spans[pc - 1]);
                            env.host.observe(Seen::Waited { task: &j.task, at });
                        }
                        match d {
                            Place::Word(i) => st.words[wb + i as usize] = word(&v),
                            Place::Owned(i) => st.owned[ob + i as usize] = Some(v),
                        }
                    }
                    _ => unreachable!("a frame waits at a call"),
                }
            }
            Ins::CallExtern(site) => {
                let site = &code.externs[site as usize];
                let r = if let Extern::Builtin(b) = site.kind {
                    // The arguments the built-in takes move out of their slots first; then
                    // the ones it only reads are read where they are, without a copy.
                    let mut args: [Cow<'_, Value>; MAX_BUILTIN_ARGS] =
                        std::array::from_fn(|_| Cow::Owned(Value::Unit));
                    for (i, &(p, kind)) in site.args.iter().enumerate() {
                        if site.lent.has(i) {
                            continue;
                        }
                        args[i] = Cow::Owned(match p {
                            Place::Word(i) => value(kind, st.words[wb + i as usize]),
                            Place::Owned(i) => take(&mut st.owned, ob + i as usize),
                        });
                    }
                    for (i, &(p, _)) in site.args.iter().enumerate() {
                        if let (true, Place::Owned(a)) = (site.lent.has(i), p) {
                            args[i] = read!(a);
                        }
                    }
                    let r = if b.charges_steps() {
                        env.counters.limit = limit;
                        let r = vm::run_builtin_steps(
                            env.ws,
                            b,
                            &mut args[..site.args.len()],
                            &site.types,
                            &mut |extra| {
                                vm::charge_steps(
                                    &mut env.counters.steps,
                                    &mut env.counters.limit,
                                    &mut *env.host,
                                    extra,
                                )
                            },
                        );
                        limit = env.counters.limit;
                        r
                    } else {
                        vm::run_builtin(env.ws, b, &mut args[..site.args.len()], &site.types)
                    };
                    debug_assert!(
                        r.is_ok() || b.row().fails,
                        "{b:?} failed, but its row of the table says it cannot"
                    );
                    debug_assert_eq!(site.dst_kind, b.row().ret, "{b:?}");
                    r.map_err(vm::CallErr::Message)
                } else {
                    let args = &mut st.extern_args;
                    for &(p, kind) in &site.args {
                        args.push(match p {
                            Place::Word(i) => value(kind, st.words[wb + i as usize]),
                            Place::Owned(i) => take(&mut st.owned, ob + i as usize),
                        });
                    }
                    if env.host.observes() {
                        env.host.observe(Seen::At(code.symbol, code.spans[pc - 1]));
                    }
                    let r = call_extern(env, site.func, site.kind, args, &site.types);
                    // A slow effect that waited gave back the steps the task held.
                    limit = env.counters.limit;
                    args.clear();
                    r
                };
                let r = match r {
                    Ok(v) => v,
                    Err(vm::CallErr::Message(m)) => fail!(m, None),
                    Err(vm::CallErr::Trap(trap)) => {
                        fail!(String::new(), Some(Stop::of_trap(&trap)))
                    }
                };
                match site.dst {
                    Place::Word(d) => {
                        debug_assert_ne!(site.dst_kind, Kind::Value);
                        st.words[wb + d as usize] = word(&r);
                    }
                    Place::Owned(d) => st.owned[ob + d as usize] = Some(r),
                }
            }
            Ins::ConstValue { d, index } => {
                st.owned[ob + d as usize] = Some(code.values[index as usize].clone());
            }
            Ins::Dup { d, a } => {
                let v = borrow(&st.owned, ob + a as usize).clone();
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::Drop { a } => drop(take(&mut st.owned, ob + a as usize)),
            Ins::Box { kind, d, a } => {
                st.owned[ob + d as usize] = Some(value(kind, w[a as usize]));
            }
            Ins::Unbox { d, a } => {
                let v = take(&mut st.owned, ob + a as usize);
                st.words[wb + d as usize] = word(&v);
            }
            Ins::MakeList { d, items } => {
                let items = code.lists[items as usize]
                    .iter()
                    .map(|&i| take(&mut st.owned, ob + i as usize));
                let list = make_list(items);
                st.owned[ob + d as usize] = Some(list);
            }
            Ins::Index { d, list, index } => {
                let i = w[index as usize] as i64;
                let item = check!(vm::list_item(&read!(list), i));
                st.owned[ob + d as usize] = Some(item);
            }
            Ins::ListLen { d, list } => {
                let n = read!(list).as_list().len();
                st.words[wb + d as usize] = n as u64;
            }
            Ins::BytesLen { d, bytes } => {
                let n = vm::bytes_length(&read!(bytes));
                st.words[wb + d as usize] = n as u64;
            }
            Ins::ListGet { d, list, index } => {
                let i = w[index as usize] as i64;
                let item = check!(vm::list_item(&read!(list), i));
                st.words[wb + d as usize] = word(&item);
            }
            Ins::BytesGet { d, bytes, index } => {
                let i = w[index as usize] as i64;
                let byte = check!(vm::bytes_get(&read!(bytes), i));
                st.words[wb + d as usize] = byte as u64;
            }
            Ins::BytesRead {
                d,
                bytes,
                at,
                width,
                big,
            } => {
                let i = w[at as usize] as i64;
                let word = check!(vm::bytes_read(&read!(bytes), i, width, big));
                st.words[wb + d as usize] = word as u64;
            }
            Ins::BytesPush { d, bytes, byte } => {
                let b = w[byte as usize] as i64;
                let bytes = take(&mut st.owned, ob + bytes as usize);
                st.owned[ob + d as usize] = Some(vm::bytes_push(bytes, b));
            }
            Ins::ListSet {
                kind,
                d,
                list,
                index,
                value: v,
            } => {
                let i = w[index as usize] as i64;
                let item = element(&mut st.owned, ob, w, kind, v);
                let list = take(&mut st.owned, ob + list as usize);
                st.owned[ob + d as usize] = Some(check!(vm::list_set(list, i, item)));
            }
            Ins::ListPush {
                kind,
                d,
                list,
                value: v,
            } => {
                let item = element(&mut st.owned, ob, w, kind, v);
                let list = take(&mut st.owned, ob + list as usize);
                st.owned[ob + d as usize] = Some(vm::list_push(list, item));
            }
            Ins::Concat { d, a, b } => {
                let v = vm::concat(&read!(a), &read!(b));
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::CompareText { rel, d, a, b } => {
                let yes = vm::compare_text(rel, &read!(a), &read!(b));
                st.words[wb + d as usize] = yes as u64;
            }
            Ins::CompareValue { rel, d, a, b } => {
                let yes = vm::values_hold(rel, &read!(a), &read!(b));
                st.words[wb + d as usize] = yes as u64;
            }
            Ins::MakeRecord { d, fields } => {
                let owned = &mut st.owned;
                let fields = code.lists[fields as usize]
                    .iter()
                    .map(|&i| take(owned, ob + i as usize));
                let v = vm::make_record(fields);
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::Field { d, record, index } => {
                let v = vm::field(&read!(record), index);
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::FieldNumber { d, record, index } => {
                let v = vm::field(&read!(record), index);
                st.words[wb + d as usize] = word(&v);
            }
            Ins::TakeField { d, record, index } => {
                let record = st.owned[ob + record as usize]
                    .as_mut()
                    .expect("an owned value is read after it is given up");
                let v = vm::take_field(record, index);
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::UpdateRecord { d, base, update } => {
                let (values, positions) = &code.updates[update as usize];
                let base = take(&mut st.owned, ob + base as usize);
                let (owned, words) = (&mut st.owned, &st.words);
                let values = values.iter().map(|&(p, kind)| match p {
                    Place::Word(i) => value(kind, words[wb + i as usize]),
                    Place::Owned(i) => take(owned, ob + i as usize),
                });
                let v = vm::update_record(base, values, positions);
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::MakeVariant { tag, d, values } => {
                let owned = &mut st.owned;
                let values = code.lists[values as usize]
                    .iter()
                    .map(|&i| take(owned, ob + i as usize));
                let v = vm::make_variant(tag, values);
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::TagIs { tag, d, a } => {
                let yes = vm::tag_is(&read!(a), tag);
                st.words[wb + d as usize] = yes as u64;
            }
            Ins::Payload { index, d, a } => {
                let v = vm::payload(&read!(a), index);
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::Borrow { view } => {
                let v = &code.views[view as usize];
                let here = here!();
                let words = here.words;
                let holder = read(code, here, v.holder);
                if let ViewPart::Element(index) = v.part {
                    let i = words[index as usize] as i64;
                    if !(0..holder.as_list().len() as i64).contains(&i) {
                        let e = vm::list_item(&holder, i).expect_err("the index is outside");
                        stop!(e);
                    }
                }
                let (_, at) = part_of(&holder, v.part, words);
                st.words[wb + v.word as usize] = at;
            }
            Ins::PayloadNumber { index, d, a } => {
                let v = vm::payload(&read!(a), index);
                st.words[wb + d as usize] = word(&v);
            }
            Ins::ErrMade { a } => {
                let at = (code.symbol, code.spans[pc - 1]);
                vm::err_made(env.error_path, borrow(&st.owned, ob + a as usize), at);
            }
            Ins::ErrPassed { a } => {
                let at = (code.symbol, code.spans[pc - 1]);
                vm::err_passed(env.error_path, borrow(&st.owned, ob + a as usize), at);
            }
            Ins::FuncRef { d, func } => {
                let f = FuncValue::new(Callee::Named(func), Vec::new());
                st.owned[ob + d as usize] = Some(Value::Func(f));
            }
            Ins::MakeClosure { d, index, captures } => {
                let owned = &mut st.owned;
                let held: Vec<Value> = code.lists[captures as usize]
                    .iter()
                    .map(|&i| take(owned, ob + i as usize))
                    .collect();
                let callee = Callee::Lambda {
                    owner: code.symbol,
                    index,
                };
                st.owned[ob + d as usize] = Some(Value::Func(FuncValue::new(callee, held)));
            }
            Ins::Spawn(site) => {
                let site = &code.spawns[site as usize];
                if let Err(m) = vm::check_nesting(env.counters.depth) {
                    stop!(m);
                }
                let args = (site.args.iter().zip(&site.kinds))
                    .map(|(&a, &k)| match a {
                        Place::Word(i) => value(k, st.words[wb + i as usize]),
                        Place::Owned(i) => take(&mut st.owned, ob + i as usize),
                    })
                    .collect();
                let job_code = (st.view.clone()).map(|view| JobCode {
                    view,
                    index: site.callee,
                });
                let spawn = (code.symbol, code.spans[pc - 1]);
                let depth = env.counters.depth + 1;
                let task = env.host.spawn_job(site.func, args, depth, spawn, job_code);
                st.owned[ob + site.dst as usize] = Some(Value::handle(task));
            }
            Ins::Wait { d, task } => {
                let mut unused = || {
                    let n = env.counters.limit - env.counters.steps;
                    env.counters.limit = env.counters.steps;
                    limit = env.counters.limit;
                    n
                };
                let mut result = finished(&read!(task), &mut *env.host, &mut unused);
                if result.is_none() {
                    let held = read!(task);
                    let Some(t) = held.opaque::<Task>() else {
                        unreachable!("`finished` found a task")
                    };
                    let t = Task::clone(&t);
                    // This task holds no steps while the job runs nested in a run of its
                    // own, or on another thread; a job run in this task's frames counts
                    // on its steps.
                    macro_rules! give_back {
                        () => {
                            if env.counters.limit > env.counters.steps {
                                env.host.give_back(env.counters.limit - env.counters.steps);
                                env.counters.limit = env.counters.steps;
                                limit = env.counters.limit;
                            }
                        };
                    }
                    match env.host.take_job(&t) {
                        Some(job) => {
                            let here = (st.view.as_ref(), job.code.as_ref());
                            if let (Some(view), Some(c)) = here
                                && Arc::ptr_eq(view, &c.view)
                            {
                                let waiter = (ci, wb, ob, lb, pc);
                                (ci, wb, ob, lb, pc) = start_job(codes, st, env, waiter, t, job);
                                code = &codes[ci as usize];
                                continue;
                            }
                            give_back!();
                            let native = match env.machine {
                                Some(_) => vm::Native::Typed,
                                None => vm::Native::Tir,
                            };
                            match vm::run_job(env.ws, native, &mut *env.host, job) {
                                vm::Ran::Done(v) => env.host.finished(&t, Outcome::Done(v)),
                                vm::Ran::Failed(trap) => {
                                    env.host.finished(&t, Outcome::Failed(trap))
                                }
                                vm::Ran::Cancelled => env.host.finished(&t, Outcome::Cancelled),
                                vm::Ran::Stopped(trap) => {
                                    fail!(String::new(), Some(Stop::of_trap(&trap)))
                                }
                            }
                        }
                        None => {
                            give_back!();
                            if let Err(m) = env.host.wait_running(&t) {
                                // A run that counts each task's own steps gives the job
                                // to run here, after this task gave back its steps.
                                let waiter = (ci, wb, ob, lb, pc);
                                match counted_wait(codes, st, env, waiter, t, m) {
                                    CountedWait::Started(at) => {
                                        (ci, wb, ob, lb, pc) = at;
                                        code = &codes[ci as usize];
                                        continue;
                                    }
                                    CountedWait::Ran => {}
                                    CountedWait::Stopped(m) => stop!(m),
                                    CountedWait::Failed(inner) => {
                                        fail!(String::new(), Some(inner))
                                    }
                                }
                            }
                        }
                    }
                    let mut unused = || {
                        let n = env.counters.limit - env.counters.steps;
                        env.counters.limit = env.counters.steps;
                        limit = env.counters.limit;
                        n
                    };
                    result = finished(&read!(task), &mut *env.host, &mut unused);
                }
                if result.as_ref().is_some_and(Result::is_ok) && env.host.observes() {
                    let held = read!(task);
                    let Some(t) = held.opaque::<Task>() else {
                        unreachable!("`finished` found a task")
                    };
                    let at = (code.symbol, code.spans[pc - 1]);
                    env.host.observe(Seen::Waited { task: &t, at });
                }
                match (result.expect("the task finished"), d) {
                    (Ok(v), Place::Word(i)) => st.words[wb + i as usize] = word(&v),
                    (Ok(v), Place::Owned(i)) => st.owned[ob + i as usize] = Some(v),
                    (Err(inner), _) => fail!(String::new(), Some(inner)),
                }
            }
            Ins::MakeChannel { d, capacity } => {
                let capacity = st.words[wb + capacity as usize] as i64;
                match env.host.make_channel(capacity) {
                    Ok(c) => st.owned[ob + d as usize] = Some(Value::handle(c)),
                    Err(m) => stop!(m),
                }
            }
            Ins::Channel {
                op,
                d,
                chan,
                value,
                split,
            } => {
                use crate::compile::ChannelOp;
                let c = crate::channel::Channel::clone(&vm::as_channel(&read!(chan)));
                let op = match op {
                    ChannelOp::Send => {
                        crate::channel::Op::Send(take(&mut st.owned, ob + value as usize))
                    }
                    ChannelOp::Receive => crate::channel::Op::Receive,
                    ChannelOp::Close => crate::channel::Op::Close,
                    ChannelOp::Make => unreachable!("`MakeChannel` makes a channel"),
                };
                if env.host.observes() {
                    env.host.observe(Seen::At(code.symbol, code.spans[pc - 1]));
                }
                let r = match env.host.channel(&c, op) {
                    Tried::Done(v) => Ok(v),
                    Tried::Failed(m) => Err(m),
                    Tried::Waits(pending) => {
                        // This task holds no steps while it waits.
                        if env.counters.limit > env.counters.steps {
                            env.host.give_back(env.counters.limit - env.counters.steps);
                            env.counters.limit = env.counters.steps;
                            limit = env.counters.limit;
                        }
                        env.host.channel_wait(&c, pending)
                    }
                };
                let got = match r {
                    Ok(got) => got,
                    Err(m) => stop!(m),
                };
                match (d, split) {
                    (Place::Word(i), _) => st.words[wb + i as usize] = 0,
                    (Place::Owned(i), false) => {
                        st.owned[ob + i as usize] = Some(vm::option_of(got))
                    }
                    (Place::Owned(i), true) => {
                        st.received = got.is_some();
                        st.owned[ob + i as usize] = Some(got.unwrap_or(Value::Unit));
                    }
                }
            }
            Ins::Received { d } => st.words[wb + d as usize] = st.received as u64,
            Ins::Select(site) => {
                use crate::tasks::{Last, SelectArm};
                let site = &code.selects[site as usize];
                // A copy of each channel and task, which the arms read while the task
                // may wait: a borrowed one is read through its holder, in this frame.
                let held: Vec<Value> = (site.arms.iter())
                    .map(|arm| match *arm {
                        SelectSlots::Receive { chan } | SelectSlots::Send { chan, .. } => {
                            read!(chan).into_owned()
                        }
                        SelectSlots::Wait { task } => read!(task).into_owned(),
                        SelectSlots::NetAccept { sock }
                        | SelectSlots::NetRead { sock, .. }
                        | SelectSlots::UdpRecv { sock, .. } => read!(sock).into_owned(),
                    })
                    .collect();
                let mut arms: Vec<SelectArm<'_>> = (site.arms.iter().zip(&held))
                    .map(|(arm, v)| match *arm {
                        SelectSlots::Receive { .. } => SelectArm::Receive(vm::as_channel(v)),
                        SelectSlots::Send { value, .. } => {
                            let value = take(&mut st.owned, ob + value as usize);
                            SelectArm::Send(vm::as_channel(v), Some(value))
                        }
                        SelectSlots::Wait { .. } => SelectArm::Wait(vm::as_task(v)),
                        SelectSlots::NetAccept { .. } => SelectArm::NetAccept {
                            sock: vm::as_socket(v),
                            waited: None,
                        },
                        SelectSlots::NetRead { max, .. } => SelectArm::NetRead {
                            sock: vm::as_socket(v),
                            max: read!(max).as_int(),
                            waited: None,
                        },
                        SelectSlots::UdpRecv { max, .. } => SelectArm::UdpRecv {
                            sock: vm::as_socket(v),
                            max: read!(max).as_int(),
                            waited: None,
                        },
                    })
                    .collect();
                let last = match site.last {
                    SelectEnd::None => Last::None,
                    SelectEnd::After(ms) => Last::After(st.words[wb + ms as usize] as i64),
                    SelectEnd::Otherwise => Last::Otherwise,
                };
                let counters = &mut env.counters;
                // This task holds no steps while it waits.
                let unused = &mut || {
                    let n = counters.limit.saturating_sub(counters.steps);
                    counters.limit -= n;
                    n
                };
                let place = (code.symbol, &*site.at);
                let r = vm::select(&mut *env.host, &mut arms, last, place, unused);
                limit = env.counters.limit;
                drop(arms);
                drop(held);
                match r {
                    Ok((got, number)) => {
                        st.selected = number;
                        st.owned[ob + site.dst as usize] = Some(got);
                    }
                    Err(m) => stop!(m),
                }
            }
            Ins::Selected { d } => st.words[wb + d as usize] = st.selected as u64,
            Ins::Enter => {
                if let Err(m) = vm::check_nesting(env.counters.depth) {
                    stop!(m);
                }
                env.counters.depth += 1;
            }
            Ins::Leave => env.counters.depth -= 1,
            Ins::CallValue(site) => {
                let site = &code.value_calls[site as usize];
                if let Err(m) = vm::check_nesting(env.counters.depth) {
                    stop!(m);
                }
                let Value::Func(f) = take(&mut st.owned, ob + site.f as usize) else {
                    panic!(
                        "called a value that is not a function; the checker should prevent this"
                    );
                };
                let callee = match vm::value_target(env.ws, &f) {
                    ValueTarget::Extern(func) => {
                        let ws = env.ws;
                        let externs = &mut st.value_externs;
                        if externs.len() <= func as usize {
                            externs.resize(func as usize + 1, None);
                        }
                        let kind = *externs[func as usize]
                            .get_or_insert_with(|| vm::resolve_extern(ws, func));
                        let args = &mut st.extern_args;
                        for &a in &site.args {
                            args.push(take(&mut st.owned, ob + a as usize));
                        }
                        if matches!(kind, Extern::Effect) && env.host.observes() {
                            env.host.observe(Seen::At(code.symbol, code.spans[pc - 1]));
                        }
                        let r = call_extern(env, func, kind, args, &[]);
                        // As for a built-in call above.
                        limit = env.counters.limit;
                        args.clear();
                        let r = match r {
                            Ok(v) => v,
                            Err(vm::CallErr::Message(m)) => fail!(m, None),
                            Err(vm::CallErr::Trap(trap)) => {
                                fail!(String::new(), Some(Stop::of_trap(&trap)))
                            }
                        };
                        st.owned[ob + site.dst as usize] = Some(r);
                        continue;
                    }
                    ValueTarget::Body(callee) => callee,
                };
                let ti = targets.code(env.ws, callee);
                let target = &codes[ti as usize];
                env.counters.depth += 1;
                // The arguments, unboxed to the target's kinds, then a copy of each
                // capture. One for a parameter the target borrows goes to a pin, which
                // the call drops when it returns.
                let n = site.args.len();
                let (top, nlb) = (st.owned.len(), st.lent.len());
                let values = &mut st.move_owned;
                values.clear();
                for (i, &p) in target.params.iter().enumerate() {
                    let v = match site.args.get(i) {
                        Some(&a) => take(&mut st.owned, ob + a as usize),
                        None => f.0.captures[i - n].clone(),
                    };
                    if matches!(p, Place::Owned(o) if o & VIEW != 0) {
                        st.owned.push(Some(v));
                        st.lent.push(Lent::slot(st.owned.len() - 1));
                        values.push(None);
                    } else {
                        values.push(Some(v));
                    }
                }
                let (nwb, nob) = (st.words.len(), st.owned.len());
                st.words.extend_from_slice(&target.template);
                st.owned.resize(nob + target.owned as usize, None);
                for (&p, v) in target.params.iter().zip(st.move_owned.drain(..)) {
                    let Some(v) = v else { continue };
                    match p {
                        Place::Word(w) => st.words[nwb + w as usize] = word(&v),
                        Place::Owned(o) => st.owned[nob + o as usize] = Some(v),
                    }
                }
                drop(f);
                st.frames.push(Frame {
                    code: ci,
                    pc: pc as u32,
                    words: wb,
                    owned: ob,
                    lent: lb,
                    top,
                });
                (ci, wb, ob, lb, pc) = (ti, nwb, nob, nlb, 0);
                code = target;
            }
            Ins::ListTakeAt { d, list, index } => {
                let i = w[index as usize] as i64;
                let list = st.owned[ob + list as usize]
                    .as_mut()
                    .expect("an owned value is read after it is given up");
                let element = check!(vm::list_take_at(list, i));
                st.owned[ob + d as usize] = Some(element);
            }
            Ins::ListPutAt {
                d,
                list,
                index,
                value,
            } => {
                let i = w[index as usize] as i64;
                let value = take(&mut st.owned, ob + value as usize);
                let mut list = take(&mut st.owned, ob + list as usize);
                vm::list_put_at(&mut list, i, value);
                st.owned[ob + d as usize] = Some(list);
            }
            Ins::MapTakeAt {
                d,
                map,
                key,
                default,
            } => {
                let default = take(&mut st.owned, ob + default as usize);
                // The key is read where it is, and goes back to its slot after.
                let k = Key(take(&mut st.owned, ob + key as usize));
                let map = st.owned[ob + map as usize]
                    .as_mut()
                    .expect("an owned value is read after it is given up");
                let v = vm::map_take_at(map, &k, default);
                st.owned[ob + key as usize] = Some(k.0);
                st.owned[ob + d as usize] = Some(v);
            }
            Ins::MapPutAt { d, map, key, value } => {
                let value = take(&mut st.owned, ob + value as usize);
                let key = Key(take(&mut st.owned, ob + key as usize));
                let mut map = take(&mut st.owned, ob + map as usize);
                vm::map_put_at(&mut map, key, value);
                st.owned[ob + d as usize] = Some(map);
            }
        }
    }
}

/// `Op::MakeList`: the list of `items`. Machine code builds lists with it too.
/// The iterator reports its length so the list needs no temporary buffer.
pub fn make_list(items: impl IntoIterator<Item = Value>) -> Value {
    Value::List(items.into_iter().collect())
}

/// Moves one value between the slots of the frame at `wb` and `ob`.
#[inline(always)]
fn move_one(st: &mut Stacks, wb: usize, ob: usize, from: Place, to: Place) {
    match (from, to) {
        (Place::Word(a), Place::Word(p)) => st.words[wb + p as usize] = st.words[wb + a as usize],
        (Place::Owned(a), Place::Owned(p)) => {
            let v = take(&mut st.owned, ob + a as usize);
            st.owned[ob + p as usize] = Some(v);
        }
        _ => unreachable!("a jump argument has its parameter's kind"),
    }
}

/// Moves values whose sources and destinations overlap: every source is read first.
fn move_parallel(st: &mut Stacks, wb: usize, ob: usize, moves: &[Move]) {
    st.move_words.clear();
    st.move_owned.clear();
    for m in moves {
        match m.from {
            Place::Word(a) => st.move_words.push(st.words[wb + a as usize]),
            Place::Owned(a) => {
                let v = take(&mut st.owned, ob + a as usize);
                st.move_owned.push(Some(v));
            }
        }
    }
    let (mut w, mut o) = (0, 0);
    for m in moves {
        match m.to {
            Place::Word(p) => {
                st.words[wb + p as usize] = st.move_words[w];
                w += 1;
            }
            Place::Owned(p) => {
                st.owned[ob + p as usize] = st.move_owned[o].take();
                o += 1;
            }
        }
    }
}

/// The error that stops the run, after a run-time error `message` at the instruction
/// before `pc` of code `ci`, or the error `inner` of machine code called there or of a
/// task at a `wait`. When the error stops the call of a job a `wait` runs here, the
/// frames, slots, and pins of the call are dropped, the error gets the line of the job's
/// spawn, the task holds it, and the `wait` fails with it in turn, until the error stops
/// a call that is no job's; the error has the frames of every caller. When the run is out
/// of steps or its host has ended (`Host::ended`), no task holds the error, and the frames
/// of each task that waits come after the frames of the task it waits for, as for an
/// error a task holds.
#[cold]
#[inline(never)]
fn fail(
    codes: &[Arc<Code>],
    st: &mut Stacks,
    env: &mut Env<'_, '_>,
    (ci, pc): (u32, usize),
    message: String,
    inner: Option<Stop>,
) -> Stop {
    let (mut ci, mut pc, mut message, mut inner) = (ci, pc, message, inner);
    let mut ended = None;
    // In a run that counts each task's own steps (`tasks::Counted`), a job that a `wait`
    // runs here leaves with no steps it did not count, so that the count is the
    // task's, and the run is asked whether it is over before the job leaves, as
    // `vm::run_job` asks. Any other run does here what it did before a run could count.
    let counted = !st.counted.is_empty();
    if counted && env.counters.limit > env.counters.steps {
        env.host.give_back(env.counters.limit - env.counters.steps);
        env.counters.limit = env.counters.steps;
    }
    while let Some(j) = st.jobs.pop().or_else(|| st.counted.pop()) {
        let mut failed = stop(codes, &st.frames[j.frame..], ci, pc, message, inner);
        failed.spawns.push(failed.count());
        failed.frames.push(j.spawn);
        st.words.truncate(j.words);
        st.owned.truncate(j.owned);
        st.lent.truncate(j.lent);
        st.frames.truncate(j.frame);
        let waiter = st.frames.pop().expect("the frame that waits");
        env.counters.depth = j.depth;
        *env.error_path = j.error_path;
        if counted {
            ended.get_or_insert_with(|| env.host.ended());
        }
        let job_cancelled = failed.message == crate::tasks::TASK_CANCELLED
            && env.host.task_cancelled()
            && !*ended.get_or_insert_with(|| env.host.ended());
        env.host.leave_job();
        if job_cancelled {
            env.host.finished(&j.task, Outcome::Cancelled);
            inner = None;
            let next_msg = if env.host.task_cancelled() {
                crate::tasks::TASK_CANCELLED.into()
            } else {
                crate::tasks::WAITED_CANCELLED.into()
            };
            (ci, pc, message) = (waiter.code, waiter.pc as usize, next_msg);
        } else {
            let trap = failed.trap();
            inner = Some(Stop::of_trap(&trap));
            if !*ended.get_or_insert_with(|| env.host.ended()) {
                env.host.finished(&j.task, Outcome::Failed(Box::new(trap)));
            }
            (ci, pc, message) = (waiter.code, waiter.pc as usize, String::new());
        }
    }
    stop(codes, &st.frames, ci, pc, message, inner)
}

/// The error `message` at the instruction before `pc` of code `ci`, with the frames of
/// the callers. With `inner`, the error happened in machine code called there, or is the
/// error of a task at a `wait`: its message and frames come first.
fn stop(
    codes: &[Arc<Code>],
    frames: &[Frame],
    ci: u32,
    pc: usize,
    message: String,
    inner: Option<Stop>,
) -> Stop {
    // The frame of the instruction, then those of the calls of function values it is
    // lowered in place of.
    let at = |frames: &mut Vec<(SymbolId, Span)>, ci: u32, pc: usize| {
        let c = &codes[ci as usize];
        frames.push((c.symbol, c.spans[pc - 1]));
        let around = &c.around[c.inlined[pc - 1] as usize];
        frames.extend(around.iter());
    };
    let mut out = inner.unwrap_or(Stop {
        message,
        frames: Vec::new(),
        hidden: 0,
        spawns: Vec::new(),
    });
    at(&mut out.frames, ci, pc);
    for f in frames.iter().rev() {
        at(&mut out.frames, f.code, f.pc as usize);
    }
    out
}

/// The job that returned in a run that counts each task's own steps (`Stacks::counted`):
/// it first gives back the steps it took and did not count.
#[cold]
#[inline(never)]
fn counted_job(st: &mut Stacks, env: &mut Env<'_, '_>) -> JobMark {
    // The steps it gives back go off as if it had counted them, not off the limit: the
    // interpreter keeps the limit in a variable of its own, which this function cannot
    // write, and only the difference of the two says how many steps the task holds.
    if env.counters.limit > env.counters.steps {
        env.host.give_back(env.counters.limit - env.counters.steps);
        env.counters.steps = env.counters.limit;
    }
    st.counted.pop().expect("a job runs here")
}

/// Starts the call of `job`, the job of task `t`, in frames above the frame `waiter`,
/// which waits at the `wait` before its `pc`, in the view the run's code is in: as a call
/// starts, with the job's arguments, its depth, and a last `Err` of its
/// own. Returns where the callee starts.
fn start_job(
    codes: &[Arc<Code>],
    st: &mut Stacks,
    env: &mut Env<'_, '_>,
    waiter: (u32, usize, usize, usize, usize),
    t: Task,
    job: Job,
) -> (u32, usize, usize, usize, usize) {
    start_job_in(codes, st, env, waiter, t, job, false)
}

/// What `counted_wait` did.
enum CountedWait {
    /// The job runs in frames above the frame that waits: where its callee starts.
    Started((u32, usize, usize, usize, usize)),
    /// The job ran as a run of its own, and its task has its outcome.
    Ran,
    /// There was no job: the run stopped while the task waited, with this error.
    Stopped(String),
    /// The run stopped in the job, which ran as a run of its own.
    Failed(Stop),
}

/// After `Effects::wait_running` gave `Err(m)` for the task `t` to the frame `waiter`,
/// which gave back its steps: in a run that counts each task's own steps
/// (`tasks::Counted`) the effects then give the job of the task (`Effects::nested_job`),
/// and it runs here as the job of a `wait` runs in any run, kept in `Stacks::counted`.
/// Out of line, so that the code of a `wait` in the interpreter is what it was before a
/// run could count: with this written in place, the job's start was no longer inlined
/// there, and a million spawns and waits ran 0.7% more instructions.
#[cold]
#[inline(never)]
fn counted_wait(
    codes: &[Arc<Code>],
    st: &mut Stacks,
    env: &mut Env<'_, '_>,
    waiter: (u32, usize, usize, usize, usize),
    t: Task,
    m: String,
) -> CountedWait {
    let Some(job) = env.host.nested_job() else {
        return CountedWait::Stopped(m);
    };
    let here = (st.view.as_ref(), job.code.as_ref());
    if let (Some(view), Some(c)) = here
        && Arc::ptr_eq(view, &c.view)
    {
        return CountedWait::Started(start_job_in(codes, st, env, waiter, t, job, true));
    }
    let native = match env.machine {
        Some(_) => vm::Native::Typed,
        None => vm::Native::Tir,
    };
    match vm::run_job(env.ws, native, &mut *env.host, job) {
        vm::Ran::Done(v) => env.host.finished(&t, Outcome::Done(v)),
        vm::Ran::Failed(trap) => env.host.finished(&t, Outcome::Failed(trap)),
        vm::Ran::Cancelled => env.host.finished(&t, Outcome::Cancelled),
        vm::Ran::Stopped(trap) => return CountedWait::Failed(Stop::of_trap(&trap)),
    }
    CountedWait::Ran
}

/// `start_job`; `counted` for a job `Effects::nested_job` gave (`Stacks::counted`).
#[inline(always)]
fn start_job_in(
    codes: &[Arc<Code>],
    st: &mut Stacks,
    env: &mut Env<'_, '_>,
    (ci, wb, ob, lb, pc): (u32, usize, usize, usize, usize),
    t: Task,
    job: Job,
    counted: bool,
) -> (u32, usize, usize, usize, usize) {
    let Job {
        args,
        id,
        depth,
        spawn,
        code,
        ..
    } = job;
    let index = code.expect("the job runs in this view").index;
    let callee = &codes[index as usize];
    let (top, nlb) = (st.owned.len(), st.lent.len());
    // An argument for a parameter the callee borrows goes to a pin, as for `CallValue`.
    let mut args: Vec<Option<Value>> = args.into_iter().map(Some).collect();
    for (&p, v) in callee.params.iter().zip(&mut args) {
        if let Place::Owned(o) = p
            && o & VIEW != 0
        {
            st.owned.push(v.take());
            st.lent.push(Lent::slot(st.owned.len() - 1));
        }
    }
    let (nwb, nob) = (st.words.len(), st.owned.len());
    st.words.extend_from_slice(&callee.template);
    st.owned.resize(nob + callee.owned as usize, None);
    for (&p, v) in callee.params.iter().zip(args) {
        let Some(v) = v else { continue };
        match p {
            Place::Word(i) => st.words[nwb + i as usize] = word(&v),
            Place::Owned(i) => st.owned[nob + i as usize] = Some(v),
        }
    }
    let jobs = match counted {
        true => &mut st.counted,
        false => &mut st.jobs,
    };
    jobs.push(JobMark {
        frame: st.frames.len() + 1,
        depth: env.counters.depth,
        words: nwb,
        owned: top,
        lent: nlb,
        task: t,
        spawn,
        error_path: env.error_path.take(),
    });
    env.counters.depth = depth;
    env.host.enter_job(id);
    st.frames.push(Frame {
        code: ci,
        pc: pc as u32,
        words: wb,
        owned: ob,
        lent: lb,
        top,
    });
    (index, nwb, nob, nlb, 0)
}

/// How the call of the task `v` ended: its result, or its error as a stop to which the
/// waiting frames are added; `None` when it has not finished.
fn finished(
    v: &Value,
    host: &mut dyn Effects,
    unused: &mut dyn FnMut() -> u64,
) -> Option<Result<Value, Stop>> {
    let Some(t) = v.opaque::<Task>() else {
        panic!("waited for {v:?}, which is not a task; the checker should prevent this")
    };
    match &*t.outcome()? {
        Outcome::Done(v) => Some(Ok(v.clone())),
        Outcome::Failed(trap) => Some(Err(Stop::of_trap(trap))),
        Outcome::Cancelled => Some(Err(Stop {
            message: if host.is_cancelled_at(unused) {
                crate::tasks::TASK_CANCELLED.into()
            } else {
                crate::tasks::WAITED_CANCELLED.into()
            },
            frames: Vec::new(),
            spawns: Vec::new(),
            hidden: 0,
        })),
    }
}
