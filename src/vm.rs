//! A stack bytecode interpreter. Locals live on the value stack above each frame's
//! base. Integer arithmetic is checked: overflow and division by zero stop the program
//! with a stack trace instead of wrapping.

pub(crate) mod stream;

use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::channel;
use crate::check::{Iface, IntKind, SymbolId, Ty, subst};
use crate::compile::{Arith, BitOp, ChannelOp, Chunk, Num, Op, Rel, Src};
use crate::host::Host;
use crate::items::{self, View, ViewMut};
use crate::json_value;
use crate::native;
use crate::observe::Seen;
use crate::span::Span;
use crate::store::Workspace;
use crate::tasks::{self, Effects, Here, Job, Leave, ROOT, Run, Tried, Work};
use crate::text;
use crate::tir;
use crate::value::{
    Bytes, Callee, Fields, Func, Items, Key, Map, Outcome, Task, Text, TextGrow, Value,
};

/// Calls deeper than this stop the program instead of exhausting memory.
pub const MAX_FRAMES: usize = 100_000;
/// How many of the innermost frames a trap keeps.
pub const TRAP_INNER_FRAMES: usize = 32;
/// How many of the outermost frames a trap keeps.
pub const TRAP_OUTER_FRAMES: usize = 8;

/// A run-time error: the message and the call stack, innermost frame first.
/// A deep stack keeps its innermost `TRAP_INNER_FRAMES` frames and its outermost
/// `TRAP_OUTER_FRAMES`; `omitted` counts the frames left out between them.
///
/// The error of a task shows at the `wait` for it: its call stack is the task's frames,
/// then the frame of the function that spawned the task at its `spawn`, which is a line of
/// a spawn (`spawns`), then the frames of the function that waited, from the `wait`.
#[derive(Clone, Debug, PartialEq)]
pub struct Trap {
    pub message: String,
    pub frames: Vec<(SymbolId, Span)>,
    /// Frames left out after the first `TRAP_INNER_FRAMES` entries of `frames`.
    pub omitted: usize,
    /// The positions in `frames` of the lines of a spawn, in order.
    pub spawns: Vec<usize>,
    /// When every task waits and none can go on: each task that waits, by its id. Empty
    /// for every other error.
    pub waiting: Waited,
}

/// The tasks that waited when every task waited (`Trap::waiting`), which is read as a
/// slice of them.
///
/// The error of a recorded run that a replay ends with (`Host::recorded_stop`) has no
/// such tasks, and has in their place the frames as the trace has them (`Recorded`),
/// which `report::trace` and `report::frame_lines` give in place of `Trap::frames`.
/// They are here, and not in a field of their own, so that a `Trap` is as large as it
/// was before a replay could end with a recorded error: with a field more, a ring of
/// 100 tasks that pass a token ran 0.14% more instructions in a run that neither
/// records nor replays (plan 113).
#[derive(Clone, Debug, PartialEq)]
pub enum Waited {
    Tasks(Vec<Waiting>),
    Recorded(Box<crate::json::Json>),
}

const _: () = assert!(size_of::<Waited>() == size_of::<Vec<Waiting>>());

impl Waited {
    /// No task: what every error has but the two above.
    pub const fn none() -> Waited {
        Waited::Tasks(Vec::new())
    }
}

impl From<Vec<Waiting>> for Waited {
    fn from(tasks: Vec<Waiting>) -> Waited {
        Waited::Tasks(tasks)
    }
}

impl std::ops::Deref for Waited {
    type Target = [Waiting];

    fn deref(&self) -> &[Waiting] {
        match self {
            Waited::Tasks(tasks) => tasks,
            Waited::Recorded(_) => &[],
        }
    }
}

impl Trap {
    /// The frames of the error of a recorded run that a replay ended with, as the trace
    /// has them.
    pub fn recorded(&self) -> Option<&crate::json::Json> {
        match &self.waiting {
            Waited::Tasks(_) => None,
            Waited::Recorded(frames) => Some(frames),
        }
    }
}

/// A task that waits when every task of the run waits: its id, what it waits for, and
/// its call stack, from the `send`, `receive`, or `wait` it waits in to the lines of its
/// spawns.
#[derive(Clone, Debug, PartialEq)]
pub struct Waiting {
    pub task: crate::tasks::TaskId,
    pub waits: Waits,
    pub trap: Trap,
}

/// What a waiting task waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waits {
    /// Room in a channel, in `send`.
    Send,
    /// A value in a channel, or its close, in `receive`.
    Receive,
    /// Another task, in `wait`.
    Wait,
    /// The network, in the call of the `net` effect it names: `net_accept`,
    /// `net_connect`, `net_read`, `net_write`, or `net_listen` while it finds a name.
    Net(&'static str),
    /// A time, in the call it names (`sleep_ms`): in a replay of a run that stopped
    /// while the task waited there.
    Time(&'static str),
    /// A slow effect, in the call it names (`host::SLOW`: `read_line`, `process_run`, a
    /// call of the file system): in a replay of a run that stopped while the task
    /// waited there.
    Effect(&'static str),
    /// Nothing: in a replay, the task ran past the place where the recorded run stopped
    /// it (`tasks::Counted`), and waits for the replay to stop.
    Past,
    /// The first of the arms of a `select` (plan 095).
    Select(SelectArms),
}

impl Waits {
    pub fn name(self) -> &'static str {
        match self {
            Waits::Send => "send",
            Waits::Receive => "receive",
            Waits::Wait => "wait",
            Waits::Net(call) => call,
            Waits::Time(call) => call,
            Waits::Effect(call) => call,
            Waits::Past => "the recorded stop",
            Waits::Select(_) => "select",
        }
    }
}

/// What each arm of a `select` waits for, in the order of the arms: `receive`, `send`,
/// `wait`, `net_accept`, `net_read`, or `udp_recv`. It keeps the first `SelectArms::KEPT`
/// arms and counts the rest, so that `Waits` stays a small value that is copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectArms {
    /// Three bits for each arm kept, the first arm lowest.
    kinds: u128,
    /// How many arms the `select` has.
    count: u32,
}

impl SelectArms {
    /// How many arms are kept by kind.
    pub const KEPT: usize = 32;

    /// The arms that wait for `arms`, in order.
    pub fn of(arms: impl Iterator<Item = Waits>) -> SelectArms {
        let mut out = SelectArms { kinds: 0, count: 0 };
        for (i, w) in arms.enumerate() {
            let bits: u128 = match w {
                Waits::Receive => 0,
                Waits::Send => 1,
                Waits::Wait => 2,
                Waits::Net("net_accept") => 3,
                Waits::Net("net_read") => 4,
                Waits::Net("udp_recv") => 5,
                other => unreachable!("an arm of a `select` waits in `{other}`"),
            };
            if i < SelectArms::KEPT {
                out.kinds |= bits << (3 * i);
            }
            out.count += 1;
        }
        out
    }

    /// What each arm kept waits for, in order.
    pub fn names(self) -> impl Iterator<Item = &'static str> {
        (0..(self.count as usize).min(SelectArms::KEPT)).map(move |i| {
            match (self.kinds >> (3 * i)) & 7 {
                0 => "receive",
                1 => "send",
                2 => "wait",
                3 => "net_accept",
                4 => "net_read",
                5 => "udp_recv",
                _ => "wait",
            }
        })
    }

    /// How many arms come after the ones `names` gives.
    pub fn more(self) -> usize {
        (self.count as usize).saturating_sub(SelectArms::KEPT)
    }
}

impl std::fmt::Display for Waits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl Trap {
    /// How many frames the call stack has, kept or not.
    pub fn total(&self) -> usize {
        self.frames.len() + self.omitted
    }

    /// Frame `i` of the whole call stack, counting from the innermost. Only a kept frame:
    /// one of the first `TRAP_INNER_FRAMES`, or one after the frames left out.
    pub fn frame(&self, i: usize) -> (SymbolId, Span) {
        if i < TRAP_INNER_FRAMES || self.omitted == 0 {
            self.frames[i]
        } else {
            self.frames[i - self.omitted]
        }
    }

    /// The positions of the lines of a spawn in the whole call stack, in order.
    pub fn spawn_lines(&self) -> impl Iterator<Item = usize> + '_ {
        (self.spawns.iter()).map(|&k| {
            if k < TRAP_INNER_FRAMES {
                k
            } else {
                k + self.omitted
            }
        })
    }
}

/// How many of the first `?` positions an error path keeps.
pub const PATH_FIRST: usize = 8;
/// How many of the last `?` positions an error path keeps.
pub const PATH_LAST: usize = 56;

/// The last `Err` a run made and the `?` it returned through, in order. A run that
/// fails or ends with a nonzero exit status reports it.
#[derive(Clone, Debug)]
pub struct ErrorPath {
    /// The `Err` the path describes. Holding it lets a `?` tell that the `Err` it
    /// returns is the same one.
    value: Value,
    /// Where `Err(...)` was written. `None` when a prelude function written in Rust
    /// made the `Err`.
    pub made: Option<(SymbolId, Span)>,
    /// The first `PATH_FIRST` and the last `PATH_LAST` positions of `?` it returned
    /// through.
    pub passed: Vec<(SymbolId, Span)>,
    /// Positions left out between the first and the last.
    pub omitted: usize,
}

impl ErrorPath {
    fn is_for(&self, v: &Value) -> bool {
        matches!(
            (&self.value, v),
            (Value::Variant(_, Some(a)), Value::Variant(_, Some(b))) if a.same_allocation(b)
        )
    }

    fn pass(&mut self, at: (SymbolId, Span)) {
        if self.passed.len() == PATH_FIRST + PATH_LAST {
            self.passed.remove(PATH_FIRST);
            self.omitted += 1;
        }
        self.passed.push(at);
    }
}

/// Which code runs a program. The results are the same in every mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Native {
    /// The bytecode interpreter runs the whole program. It is the oracle that the tests
    /// compare the other modes with.
    Off,
    /// The typed interpreter (`tir::run`) runs the whole program in the typed form. It
    /// is the reference for machine code built from the typed form.
    Tir,
    /// As `Tir`, with every call graph that has machine code (`native::CodeStore`) run
    /// as machine code. Where the platform has no native code, this is `Tir`.
    Typed,
}

impl Native {
    /// The mode named `off`, `tir`, or `typed`.
    pub fn parse(name: &str) -> Option<Native> {
        match name {
            "off" => Some(Native::Off),
            "tir" => Some(Native::Tir),
            "typed" => Some(Native::Typed),
            _ => None,
        }
    }

    /// The mode a value of `RIFT_NATIVE` names: `Typed` when the variable is not set.
    /// A value that names no mode is reported on stderr, and `Typed` is used.
    fn from_value(value: Option<&std::ffi::OsStr>) -> Native {
        let Some(value) = value else {
            return Native::Typed;
        };
        value.to_str().and_then(Native::parse).unwrap_or_else(|| {
            eprintln!(
                "rift: RIFT_NATIVE is `{}`, which is not off, tir, or typed; using typed",
                value.to_string_lossy()
            );
            Native::Typed
        })
    }

    /// The mode in the environment variable `RIFT_NATIVE`, read once, or `Typed` when
    /// it is not set. A value that names no mode is reported once on stderr, and
    /// `Typed` is used.
    pub fn from_env() -> Native {
        static MODE: std::sync::OnceLock<Native> = std::sync::OnceLock::new();
        *MODE.get_or_init(|| Native::from_value(std::env::var_os("RIFT_NATIVE").as_deref()))
    }

    /// The one mode that examples and laws run in: `Native::from_env` when the variable is
    /// set, and else none (`Workspace::examples_native`).
    pub fn of_tests() -> Option<Native> {
        std::env::var_os("RIFT_NATIVE").map(|_| Native::from_env())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Stop after this many instructions. `None` runs without a limit.
    pub max_steps: Option<u64>,
    /// Which code runs the program. The results are the same in every mode.
    pub native: Native,
    /// How many threads the run may use, the calling thread included. At least 1. With 1
    /// no thread is started, and the run is in one order that the program fixes.
    pub tasks: usize,
}

impl Default for Limits {
    /// No step limit, the mode from `Native::from_env`, and one thread.
    fn default() -> Limits {
        Limits {
            max_steps: None,
            native: Native::from_env(),
            tasks: 1,
        }
    }
}

/// What a run counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// How many steps the run counted: backward jumps, calls, and prelude calls.
    pub steps: u64,
    /// How many calls entered a graph of number functions (one whose functions hold only
    /// numbers, `Bool`, and `Unit`) from outside it: at the start of the run, or from a
    /// function of the typed form whose graph holds owned values, in the typed
    /// interpreter or in machine code.
    pub typed_entries: u64,
    /// How many of those ran as machine code.
    pub machine_entries: u64,
    /// 1 when the run started at a function of the typed form whose graph holds owned
    /// values, else 0.
    pub owned_entries: u64,
    /// How many of those ran as machine code, in `typed` mode.
    pub owned_machine_entries: u64,
    /// Whether the run's entry ran in the typed form (`tir` and `typed` mode), so the
    /// bytecode interpreter ran none of the program.
    pub entry_typed: bool,
}

/// One call's place on the value stack. Its slots start at `base`: the locals, then
/// room for the most operands the chunk holds. `top` is the absolute index of the next
/// operand slot; every slot from `top` up is `Unit`.
struct Frame<'w> {
    chunk: &'w Chunk,
    pc: usize,
    base: usize,
    top: usize,
}

fn wide(n: Num, v: i64) -> i128 {
    if n == Num::U64 {
        v as u64 as i128
    } else {
        v as i128
    }
}

fn fits(n: Num, v: i128) -> bool {
    match n {
        Num::I32 => (i32::MIN as i128..=i32::MAX as i128).contains(&v),
        Num::I64 => (i64::MIN as i128..=i64::MAX as i128).contains(&v),
        Num::U8 => (0..=u8::MAX as i128).contains(&v),
        Num::U32 => (0..=u32::MAX as i128).contains(&v),
        Num::U64 => (0..=u64::MAX as i128).contains(&v),
        Num::F64 => true,
    }
}

fn narrow(n: Num, v: i128) -> i64 {
    if n == Num::U64 {
        v as u64 as i64
    } else {
        v as i64
    }
}

fn arith(op: Op, n: Num, a: &Value, b: &Value) -> Result<Value, String> {
    if n == Num::F64 {
        let (x, y) = (a.as_f64(), b.as_f64());
        return Ok(Value::F64(match op {
            Op::Add(_) => x + y,
            Op::Sub(_) => x - y,
            Op::Mul(_) => x * y,
            Op::Div(_) => x / y,
            Op::Rem(_) => x % y,
            _ => unreachable!("not an arithmetic instruction"),
        }));
    }
    int_arith(arith_of(op), n, a.as_int(), b.as_int()).map(Value::Int)
}

/// Checked arithmetic on two integers of kind `n`, held as `Value::Int` holds them. The
/// stack instructions for the kinds other than `I64` and the typed interpreter use it.
pub(crate) fn int_arith(op: Arith, n: Num, a: i64, b: i64) -> Result<i64, String> {
    let (x, y) = (wide(n, a), wide(n, b));
    let (sym, r) = match op {
        Arith::Add => ("+", x.checked_add(y)),
        Arith::Sub => ("-", x.checked_sub(y)),
        Arith::Mul => ("*", x.checked_mul(y)),
        Arith::Div | Arith::Rem if y == 0 => return Err("division by zero".into()),
        Arith::Div => ("/", x.checked_div(y)),
        // The smallest value of a signed type has no remainder by -1 that the
        // machine operation defines; every signed width treats it as an overflow.
        Arith::Rem if y == -1 && matches!(n, Num::I32 | Num::I64) && !fits(n, -x) => ("%", None),
        Arith::Rem => ("%", x.checked_rem(y)),
    };
    match r {
        Some(v) if fits(n, v) => Ok(narrow(n, v)),
        _ => Err(format!(
            "integer overflow: the result of `{sym}` does not fit in {}",
            n.name()
        )),
    }
}

/// The integer of kind `k` with the low bits of `v`, held as `Value::Int` holds it: an
/// `I32` sign-extended, a `U8` or `U32` zero-extended, an `I64` or `U64` as its 64 bits.
#[inline(always)]
pub(crate) fn int_wrap(k: IntKind, v: i64) -> i64 {
    match k {
        IntKind::I64 | IntKind::U64 => v,
        IntKind::I32 => v as i32 as i64,
        IntKind::U32 => v as u32 as i64,
        IntKind::U8 => v as u8 as i64,
    }
}

/// `a op b` on two integers of kind `k`, held as `Value::Int` holds them; a shift's `b`
/// is the `I64` count. Every mode computes bit operators and their errors here.
#[inline(always)]
pub(crate) fn int_bit(op: BitOp, k: IntKind, a: i64, b: i64) -> Result<i64, String> {
    match op {
        BitOp::And => Ok(a & b),
        BitOp::Or => Ok(a | b),
        BitOp::Xor => Ok(a ^ b),
        BitOp::Shl | BitOp::Shr => {
            let width = k.bits() as i64;
            if !(0..width).contains(&b) {
                return Err(shift_error(op, k, b));
            }
            Ok(match (op, k.signed()) {
                (BitOp::Shl, _) => int_wrap(k, a.wrapping_shl(b as u32)),
                (_, true) => a >> b,
                (_, false) => ((a as u64) >> b) as i64,
            })
        }
    }
}

/// The message of a shift whose count `n` is outside 0 to the width of `k` less one.
#[cold]
pub(crate) fn shift_error(op: BitOp, k: IntKind, n: i64) -> String {
    format!(
        "the count of `{}` is {n}; it must be 0 to {} for {}",
        op.symbol(),
        k.bits() - 1,
        k.name()
    )
}

/// `a op b` on two integers of kind `k`, `+`, `-`, or `*`, keeping the low bits of the
/// result: the `_wrapping` functions of the prelude.
#[inline(always)]
pub(crate) fn int_wrapping(k: IntKind, op: Arith, a: i64, b: i64) -> i64 {
    int_wrap(
        k,
        match op {
            Arith::Add => a.wrapping_add(b),
            Arith::Sub => a.wrapping_sub(b),
            Arith::Mul => a.wrapping_mul(b),
            Arith::Div | Arith::Rem => unreachable!("no wrapping division"),
        },
    )
}

/// `~a` on an integer of kind `k`.
#[inline(always)]
pub(crate) fn int_not(k: IntKind, a: i64) -> i64 {
    int_wrap(k, !a)
}

/// Checked negation of an integer of kind `n`, shared like `int_arith`.
#[inline]
pub(crate) fn int_neg(n: Num, a: i64) -> Result<i64, String> {
    let v = -wide(n, a);
    if !fits(n, v) {
        return Err(format!(
            "integer overflow: the result of `-` does not fit in {}",
            n.name()
        ));
    }
    Ok(narrow(n, v))
}

fn compare(op: Op, n: Num, a: &Value, b: &Value) -> bool {
    let rel = match op {
        Op::Lt(_) => Rel::Lt,
        Op::Le(_) => Rel::Le,
        Op::Gt(_) => Rel::Gt,
        Op::Ge(_) => Rel::Ge,
        _ => unreachable!("not a comparison"),
    };
    if n == Num::F64 {
        return holds(rel, a.as_f64(), b.as_f64());
    }
    int_holds(rel, n, a.as_int(), b.as_int())
}

/// Whether `a rel b` holds on two integers of kind `n`, held as `Value::Int` holds them.
/// A `U64` compares as unsigned.
pub(crate) fn int_holds(rel: Rel, n: Num, a: i64, b: i64) -> bool {
    holds(rel, wide(n, a), wide(n, b))
}

/// Checked `I64` arithmetic. The stack instructions and `Op::I64Bin` both use it, so
/// they stop with the same messages.
#[inline(always)]
pub(crate) fn i64_arith(op: Arith, a: i64, b: i64) -> Result<i64, &'static str> {
    let (r, overflow) = match op {
        Arith::Add => (
            a.checked_add(b),
            "integer overflow: the result of `+` does not fit in I64",
        ),
        Arith::Sub => (
            a.checked_sub(b),
            "integer overflow: the result of `-` does not fit in I64",
        ),
        Arith::Mul => (
            a.checked_mul(b),
            "integer overflow: the result of `*` does not fit in I64",
        ),
        Arith::Div | Arith::Rem if b == 0 => return Err("division by zero"),
        Arith::Div => (
            a.checked_div(b),
            "integer overflow: the result of `/` does not fit in I64",
        ),
        Arith::Rem => (
            a.checked_rem(b),
            "integer overflow: the result of `%` does not fit in I64",
        ),
    };
    r.ok_or(overflow)
}

/// Checked `I64` negation, shared like `i64_arith`.
#[inline(always)]
pub(crate) fn i64_neg(a: i64) -> Result<i64, &'static str> {
    a.checked_neg()
        .ok_or("integer overflow: the result of `-` does not fit in I64")
}

/// The operator of `Op::Add` through `Op::Rem`.
#[inline(always)]
fn arith_of(op: Op) -> Arith {
    match op {
        Op::Add(_) => Arith::Add,
        Op::Sub(_) => Arith::Sub,
        Op::Mul(_) => Arith::Mul,
        Op::Div(_) => Arith::Div,
        Op::Rem(_) => Arith::Rem,
        other => unreachable!("{other:?} is not an arithmetic instruction"),
    }
}

/// `F64` arithmetic follows IEEE rules and never stops the program.
#[inline(always)]
pub(crate) fn f64_arith(op: Arith, a: f64, b: f64) -> f64 {
    match op {
        Arith::Add => a + b,
        Arith::Sub => a - b,
        Arith::Mul => a * b,
        Arith::Div => a / b,
        Arith::Rem => a % b,
    }
}

/// Whether `a rel b` holds. For `F64`, a comparison with NaN is false except `Ne`.
#[inline(always)]
pub(crate) fn holds<T: PartialOrd>(rel: Rel, a: T, b: T) -> bool {
    match rel {
        Rel::Lt => a < b,
        Rel::Le => a <= b,
        Rel::Gt => a > b,
        Rel::Ge => a >= b,
        Rel::Eq => a == b,
        Rel::Ne => a != b,
    }
}

/// The number a typed instruction reads from `s`.
#[inline(always)]
fn num_at<'a>(stack: &'a [Value], base: usize, consts: &'a [Value], s: Src) -> &'a Value {
    if s.is_const() {
        &consts[s.index()]
    } else {
        &stack[base + s.index()]
    }
}

/// Writes a number into a slot that already holds a number, without dropping a value.
#[inline(always)]
fn set_int(slot: &mut Value, v: i64) {
    match slot {
        Value::Int(x) => *x = v,
        other => *other = Value::Int(v),
    }
}

#[inline(always)]
fn set_f64(slot: &mut Value, v: f64) {
    match slot {
        Value::F64(x) => *x = v,
        other => *other = Value::F64(v),
    }
}

/// The runtime implements the prelude functions in `BUILTINS` and the
/// compiler operations in `INTRINSICS`. Only the former have prelude names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    TextOfInt,
    TextLength,
    TextSlice,
    TextFind,
    TextFindLast,
    TextContains,
    TextStartsWith,
    TextEndsWith,
    TextSplit,
    TextJoin,
    TextTrim,
    TextReplace,
    TextUpper,
    TextLower,
    TextChars,
    TextCodes,
    TextOfCodes,
    IntOfText,
    F64OfText,
    TextOfF64,
    IntAddChecked,
    IntSubChecked,
    IntMulChecked,
    IntDivChecked,
    IntRemChecked,
    F64Round,
    F64Floor,
    F64Ceil,
    F64Abs,
    F64Sqrt,
    TextOfF64Fixed,
    F64OfInt,
    IntOfF64,
    ListLength,
    ListPush,
    ListSet,
    ListSlice,
    ListSort,
    ListSortByKeys,
    ListContains,
    ListIndexOf,
    ListReverse,
    ListInsert,
    ListRemove,
    ListRange,
    JsonParse,
    JsonText,
    MapEmpty,
    MapSize,
    MapGet,
    MapFind,
    MapHas,
    MapSet,
    MapRemove,
    MapGetOr,
    MapKeys,
    MapValues,
    ListConcat,
    IntOfU64,
    U8OfInt,
    I32OfInt,
    U32OfInt,
    U64OfInt,
    BytesEmpty,
    BytesLength,
    BytesPush,
    BytesConcat,
    BytesSlice,
    BytesSet,
    BytesFind,
    BytesStartsWith,
    BytesOfText,
    TextOfBytes,
    TextOfBytesLossy,
    BytesOfList,
    ListOfBytes,
    BytesPackF32Le,
    BytesUnpackF32Le,
    BytesOfHex,
    HexOfBytes,
    BytesU16Le,
    BytesU16Be,
    BytesU32Le,
    BytesU32Be,
    BytesU64Le,
    BytesU64Be,
    BytesPushU16Le,
    BytesPushU16Be,
    BytesPushU32Le,
    BytesPushU32Be,
    BytesPushU64Le,
    BytesPushU64Be,
    /// The bytes and text functions of plan 092, after the others so that those keep
    /// their numbers.
    BytesFindByte,
    BytesEndsWith,
    BytesSplit,
    BytesTrim,
    BytesTrimSet,
    BytesLowerAscii,
    BytesUpperAscii,
    BytesEqualIgnoreAsciiCase,
    IntOfBytes,
    PercentDecode,
    PercentEncode,
    TextLowerAscii,
    TextUpperAscii,
    TextEqualIgnoreAsciiCase,
    TextFindFrom,
    TextTrimSet,
    /// Scalar math functions and `Array` kernels (plan 105), after the others so those
    /// keep their numbers.
    F64Exp,
    F64Log,
    F64Sin,
    F64Cos,
    F64Tanh,
    F64Pow,
    ArrayZeros,
    ArrayFull,
    ArrayOfList,
    ArrayOfRows,
    ArrayRange,
    ArrayLinspace,
    ArrayIdentity,
    ArrayReshape,
    ArrayTranspose,
    ArrayRows,
    ArrayAt1,
    ArrayAt2,
    ArrayGet,
    ArrayPut1,
    ArrayPut2,
    ArrayPut,
    ArrayRow,
    ArrayColumn,
    ArraySlice,
    ArrayAdd,
    ArraySub,
    ArrayMul,
    ArrayDiv,
    ArrayMinOf,
    ArrayMaxOf,
    ArrayAddNumber,
    ArrayScale,
    ArrayDivNumber,
    ArrayPower,
    ArrayNeg,
    ArrayAbs,
    ArraySqrt,
    ArrayExp,
    ArrayLog,
    ArraySin,
    ArrayCos,
    ArrayTanh,
    ArrayFloor,
    ArrayCeil,
    ArrayRound,
    ArraySum,
    ArrayProduct,
    ArrayMin,
    ArrayMax,
    ArrayArgmin,
    ArrayArgmax,
    ArrayDot,
    ArrayNorm,
    ArraySumAxis,
    ArrayMeanAxis,
    ArrayMatmul,
    ArrayEqual,
    ArrayClose,
    TextOfArray,
    /// Base64, crypto, and scalar F64 helpers, after the others so those keep their numbers.
    Base64Encode,
    Base64Decode,
    Base64UrlEncode,
    Base64UrlDecode,
    Sha256,
    HmacSha256,
    BytesEqConst,
    F64IsNan,
    F64IsFinite,
    F64Min,
    F64Max,
    F64Atan2,
    /// A function on integers that machine code runs as instructions: a conversion or a
    /// wrapping operation (`tir::Builtin::Convert` and `tir::Builtin::Wrapping`).
    Number(tir::Builtin),
    // Internal operations for private native code. No prelude names.
    JoinPush,
    JoinThree,
    JoinDecimal,
    JoinFinish,
    JoinRepeat,
    JsonPush,
    JsonFinish,
    SplitSource,
    SplitEnd,
    SplitBound,
    SplitSecondBound,
    SplitNumber,
    SplitField,
    SplitSecond,
    SplitGetOr,
    SplitSet,
    SplitFind,
    IntRemoving,
    RangeLength,
    ListFill,
    ListEmptied,
    Leave,
    MapFindNear,
    MapListed,
    MapFirst,
    MapGetOrNear,
    ListPart,
}

impl Builtin {
    /// Whether this built-in charges additional steps proportional to its input size
    /// (`work / 1024`) before running.
    pub(crate) fn charges_steps(self) -> bool {
        matches!(
            self,
            Builtin::ArrayZeros
                | Builtin::ArrayFull
                | Builtin::ArrayOfRows
                | Builtin::ArrayRange
                | Builtin::ArrayLinspace
                | Builtin::ArrayIdentity
                | Builtin::ArrayTranspose
                | Builtin::ArrayRows
                | Builtin::ArrayRow
                | Builtin::ArrayColumn
                | Builtin::ArraySlice
                | Builtin::ArrayAdd
                | Builtin::ArraySub
                | Builtin::ArrayMul
                | Builtin::ArrayDiv
                | Builtin::ArrayMinOf
                | Builtin::ArrayMaxOf
                | Builtin::ArrayAddNumber
                | Builtin::ArrayScale
                | Builtin::ArrayDivNumber
                | Builtin::ArrayPower
                | Builtin::ArrayNeg
                | Builtin::ArrayAbs
                | Builtin::ArraySqrt
                | Builtin::ArrayExp
                | Builtin::ArrayLog
                | Builtin::ArraySin
                | Builtin::ArrayCos
                | Builtin::ArrayTanh
                | Builtin::ArrayFloor
                | Builtin::ArrayCeil
                | Builtin::ArrayRound
                | Builtin::ArraySum
                | Builtin::ArrayProduct
                | Builtin::ArrayMin
                | Builtin::ArrayMax
                | Builtin::ArrayArgmin
                | Builtin::ArrayArgmax
                | Builtin::ArrayDot
                | Builtin::ArrayNorm
                | Builtin::ArraySumAxis
                | Builtin::ArrayMeanAxis
                | Builtin::ArrayMatmul
                | Builtin::ArrayEqual
                | Builtin::ArrayClose
                | Builtin::TextOfArray
        )
    }

    /// The built-in that the prelude function `name` is, by its row of `BUILTINS`.
    pub(crate) fn of(name: &str) -> Option<Builtin> {
        match row(name)?.runs {
            Runs::Rust(b) => Some(b),
            Runs::Host | Runs::Compiler => None,
        }
    }

    /// The calling convention for this built-in.
    pub(crate) fn row(self) -> &'static Row {
        BUILTINS
            .iter()
            .chain(INTRINSICS)
            .find(|r| r.runs == Runs::Rust(self))
            .expect("every built-in has a calling convention")
    }
}

/// How the typed form passes a parameter of a prelude function declared `extern`, and
/// how the function uses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Param {
    /// An integer of any kind, as the number itself: the 64-bit word that holds it.
    I64,
    /// An `F64`, as the number itself.
    F64,
    /// An owned value that the function only reads. The caller keeps it: the function
    /// takes it by shared reference and keeps no part of it without adding a reference.
    Read,
    /// An owned value that the function takes: it stores it, changes it in place, or
    /// gives it up.
    Take,
}

/// What runs a prelude function declared `extern`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Runs {
    /// The runtime: `run_builtin`, and in machine code the built-in's own entry or
    /// `rt_extern` (`native::typed_rt`).
    Rust(Builtin),
    /// The run's host. The function has effects.
    Host,
    /// The compiler writes each call out in other instructions (`CallKind::ListUpdate`,
    /// `CallKind::MapUpdate`, `CallKind::Wait`, and `CallKind::Channel`).
    Compiler,
}

/// The calling convention for one runtime or compiler operation.
/// A test checks each public row against the prelude declaration.
#[derive(Debug)]
pub(crate) struct Row {
    pub(crate) name: &'static str,
    pub(crate) runs: Runs,
    pub(crate) params: &'static [Param],
    /// The kind the typed form gives the result: `Kind::Value` for every owned type and
    /// for a type parameter.
    pub(crate) ret: tir::Kind,
    /// Whether a call can stop the program with an error.
    pub(crate) fails: bool,
}

impl Row {
    /// The positions of the parameters the function only reads (`Param::Read`), which a
    /// call passes borrowed.
    pub(crate) fn reads(&self) -> tir::Borrows {
        (self.params.iter().enumerate())
            .filter(|&(_, &p)| p == Param::Read)
            .fold(tir::Borrows::NONE, |b, (i, _)| b.with(i))
    }
}

const INT: tir::Kind = tir::Kind::Int(IntKind::I64);
const F64: tir::Kind = tir::Kind::F64;
const BOOL: tir::Kind = tir::Kind::Bool;
const UNIT: tir::Kind = tir::Kind::Unit;
const VALUE: tir::Kind = tir::Kind::Value;
const FAILS: bool = true;
const OK: bool = false;

const fn rust(
    name: &'static str,
    b: Builtin,
    params: &'static [Param],
    ret: tir::Kind,
    fails: bool,
) -> Row {
    Row {
        name,
        runs: Runs::Rust(b),
        params,
        ret,
        fails,
    }
}

/// A function with effects. The host can refuse any effect, and a replay can fail.
const fn host(name: &'static str, params: &'static [Param], ret: tir::Kind) -> Row {
    Row {
        name,
        runs: Runs::Host,
        params,
        ret,
        fails: FAILS,
    }
}

const fn compiler(name: &'static str, params: &'static [Param], ret: tir::Kind) -> Row {
    Row {
        name,
        runs: Runs::Compiler,
        params,
        ret,
        fails: FAILS,
    }
}

/// These entries use the built-in calling convention. Only the compiler
/// can construct them. Name lookup only searches `BUILTINS`.
pub(crate) const INTRINSICS: &[Row] = {
    use Builtin as B;
    use Param::{I64 as I, Read as R, Take as T};
    &[
        rust("join.push", B::JoinPush, &[T, R, T], VALUE, OK),
        rust("join.three", B::JoinThree, &[T, R, R, R, R], VALUE, OK),
        rust("join.decimal", B::JoinDecimal, &[T, R, R, I, R], VALUE, OK),
        rust("join.finish", B::JoinFinish, &[R, R], VALUE, OK),
        rust("join.repeat", B::JoinRepeat, &[I, R, T], VALUE, OK),
        rust("json.push", B::JsonPush, &[T, T], VALUE, OK),
        rust("json.finish", B::JsonFinish, &[R], VALUE, OK),
        rust("split.source", B::SplitSource, &[R], VALUE, OK),
        rust(
            "split.number",
            B::SplitNumber,
            &[R, I, I, I, I],
            VALUE,
            FAILS,
        ),
        rust("split.bound", B::SplitBound, &[R, I, I, I], INT, OK),
        rust(
            "split.second_bound",
            B::SplitSecondBound,
            &[R, I, I, I],
            VALUE,
            FAILS,
        ),
        rust("split.end", B::SplitEnd, &[R, I, I], INT, OK),
        rust("split.get_or", B::SplitGetOr, &[R, R, I, I, T], VALUE, OK),
        rust("split.set", B::SplitSet, &[T, R, I, I, T], VALUE, OK),
        rust("split.find", B::SplitFind, &[R, R, I, I], INT, OK),
        rust("split.second", B::SplitSecond, &[R, I, I], VALUE, FAILS),
        rust("split.field", B::SplitField, &[R, I, I], VALUE, OK),
        rust("map.find", B::MapFind, &[R, R], INT, OK),
        rust("map.find_near", B::MapFindNear, &[R, R, I], INT, OK),
        rust("map.listed", B::MapListed, &[R, I], VALUE, OK),
        rust("map.first", B::MapFirst, &[R, I], INT, OK),
        rust("map.get_or_near", B::MapGetOrNear, &[R, R, T, I], VALUE, OK),
        rust("list.fill", B::ListFill, &[T, I], VALUE, OK),
        rust("list.emptied", B::ListEmptied, &[T], VALUE, OK),
        rust("leave", B::Leave, &[T], INT, OK),
        rust("list.part", B::ListPart, &[R, I, I], VALUE, FAILS),
        rust("range.length", B::RangeLength, &[I, I], INT, FAILS),
        rust("int.removing", B::IntRemoving, &[R, R], VALUE, OK),
    ]
};

/// Every prelude function declared `extern`, in the prelude's order: what runs it, its
/// parameters, its result's kind, and whether it can fail. The typed interpreter, machine
/// code, and `call_extern` read it. A parameter is `Param::Read` only when the built-in's
/// function below takes it by shared reference.
pub(crate) const BUILTINS: &[Row] = {
    use crate::compile::Arith::{Add, Mul, Sub};
    use Builtin as B;
    use IntKind::{I32, I64, U8, U32, U64};
    use Param::{F64 as F, I64 as I, Read as R, Take as T};
    use tir::Builtin as N;
    &[
        host("print", &[T], UNIT),
        host("eprint", &[T], UNIT),
        host("read_line", &[], VALUE),
        host("set_exit_status", &[I], UNIT),
        host("print_raw", &[T], UNIT),
        host("term_size", &[], VALUE),
        host("term_raw_enter", &[], VALUE),
        host("term_raw_exit", &[], VALUE),
        host("read_stdin_within", &[I, I], VALUE),
        host("program_args", &[], VALUE),
        host("env_get", &[T], VALUE),
        host("file_read", &[T], VALUE),
        host("file_write", &[T, T], VALUE),
        host("file_append", &[T, T], VALUE),
        host("file_read_bytes", &[T], VALUE),
        host("file_write_bytes", &[T, T], VALUE),
        host("file_append_bytes", &[T, T], VALUE),
        host("file_exists", &[T], BOOL),
        host("file_remove", &[T], VALUE),
        host("dir_list", &[T], VALUE),
        host("dir_create", &[T], VALUE),
        host("process_run", &[T, T], VALUE),
        host("process_run_in", &[T, T, T], VALUE),
        rust("int_add_checked", B::IntAddChecked, &[I, I], VALUE, OK),
        rust("int_sub_checked", B::IntSubChecked, &[I, I], VALUE, OK),
        rust("int_mul_checked", B::IntMulChecked, &[I, I], VALUE, OK),
        rust("int_div_checked", B::IntDivChecked, &[I, I], VALUE, OK),
        rust("int_rem_checked", B::IntRemChecked, &[I, I], VALUE, OK),
        number(
            "int_of_u8",
            N::Convert { from: U8, to: I64 },
            &[I],
            tir::Kind::Int(I64),
        ),
        number(
            "int_of_i32",
            N::Convert { from: I32, to: I64 },
            &[I],
            tir::Kind::Int(I64),
        ),
        number(
            "int_of_u32",
            N::Convert { from: U32, to: I64 },
            &[I],
            tir::Kind::Int(I64),
        ),
        number(
            "u8_wrap",
            N::Convert { from: I64, to: U8 },
            &[I],
            tir::Kind::Int(U8),
        ),
        number(
            "i32_wrap",
            N::Convert { from: I64, to: I32 },
            &[I],
            tir::Kind::Int(I32),
        ),
        number(
            "u32_wrap",
            N::Convert { from: I64, to: U32 },
            &[I],
            tir::Kind::Int(U32),
        ),
        number(
            "u64_bits",
            N::Convert { from: I64, to: U64 },
            &[I],
            tir::Kind::Int(U64),
        ),
        number(
            "int_bits",
            N::Convert { from: U64, to: I64 },
            &[I],
            tir::Kind::Int(I64),
        ),
        number(
            "int_add_wrapping",
            N::Wrapping { kind: I64, op: Add },
            &[I, I],
            tir::Kind::Int(I64),
        ),
        number(
            "int_sub_wrapping",
            N::Wrapping { kind: I64, op: Sub },
            &[I, I],
            tir::Kind::Int(I64),
        ),
        number(
            "int_mul_wrapping",
            N::Wrapping { kind: I64, op: Mul },
            &[I, I],
            tir::Kind::Int(I64),
        ),
        number(
            "u64_add_wrapping",
            N::Wrapping { kind: U64, op: Add },
            &[I, I],
            tir::Kind::Int(U64),
        ),
        number(
            "u64_sub_wrapping",
            N::Wrapping { kind: U64, op: Sub },
            &[I, I],
            tir::Kind::Int(U64),
        ),
        number(
            "u64_mul_wrapping",
            N::Wrapping { kind: U64, op: Mul },
            &[I, I],
            tir::Kind::Int(U64),
        ),
        number(
            "u32_add_wrapping",
            N::Wrapping { kind: U32, op: Add },
            &[I, I],
            tir::Kind::Int(U32),
        ),
        number(
            "u32_sub_wrapping",
            N::Wrapping { kind: U32, op: Sub },
            &[I, I],
            tir::Kind::Int(U32),
        ),
        number(
            "u32_mul_wrapping",
            N::Wrapping { kind: U32, op: Mul },
            &[I, I],
            tir::Kind::Int(U32),
        ),
        rust("int_of_u64", B::IntOfU64, &[I], VALUE, OK),
        rust("u8_of_int", B::U8OfInt, &[I], VALUE, OK),
        rust("i32_of_int", B::I32OfInt, &[I], VALUE, OK),
        rust("u32_of_int", B::U32OfInt, &[I], VALUE, OK),
        rust("u64_of_int", B::U64OfInt, &[I], VALUE, OK),
        rust("text_of_int", B::TextOfInt, &[I], VALUE, OK),
        rust("text_length", B::TextLength, &[R], INT, OK),
        rust("text_slice", B::TextSlice, &[R, I, I], VALUE, FAILS),
        rust("text_find", B::TextFind, &[R, R], VALUE, OK),
        rust("text_find_last", B::TextFindLast, &[R, R], VALUE, OK),
        rust("text_find_from", B::TextFindFrom, &[R, R, I], VALUE, FAILS),
        rust("text_contains", B::TextContains, &[R, R], BOOL, OK),
        rust("text_starts_with", B::TextStartsWith, &[R, R], BOOL, OK),
        rust("text_ends_with", B::TextEndsWith, &[R, R], BOOL, OK),
        rust("text_split", B::TextSplit, &[R, R], VALUE, FAILS),
        rust("text_join", B::TextJoin, &[R, R], VALUE, OK),
        rust("text_trim", B::TextTrim, &[R], VALUE, OK),
        rust("text_trim_set", B::TextTrimSet, &[R, R], VALUE, OK),
        rust("text_replace", B::TextReplace, &[R, R, R], VALUE, FAILS),
        rust("text_upper", B::TextUpper, &[R], VALUE, OK),
        rust("text_lower", B::TextLower, &[R], VALUE, OK),
        rust("text_upper_ascii", B::TextUpperAscii, &[R], VALUE, OK),
        rust("text_lower_ascii", B::TextLowerAscii, &[R], VALUE, OK),
        rust(
            "text_equal_ignore_ascii_case",
            B::TextEqualIgnoreAsciiCase,
            &[R, R],
            BOOL,
            OK,
        ),
        rust("text_chars", B::TextChars, &[R], VALUE, OK),
        rust("text_codes", B::TextCodes, &[R], VALUE, OK),
        rust("text_of_codes", B::TextOfCodes, &[R], VALUE, FAILS),
        rust("int_of_text", B::IntOfText, &[R], VALUE, OK),
        rust("f64_of_text", B::F64OfText, &[R], VALUE, OK),
        rust("text_of_f64", B::TextOfF64, &[F], VALUE, OK),
        rust("f64_round", B::F64Round, &[F], F64, OK),
        rust("f64_floor", B::F64Floor, &[F], F64, OK),
        rust("f64_ceil", B::F64Ceil, &[F], F64, OK),
        rust("f64_abs", B::F64Abs, &[F], F64, OK),
        rust("f64_sqrt", B::F64Sqrt, &[F], F64, OK),
        rust("f64_exp", B::F64Exp, &[F], F64, OK),
        rust("f64_log", B::F64Log, &[F], F64, OK),
        rust("f64_sin", B::F64Sin, &[F], F64, OK),
        rust("f64_cos", B::F64Cos, &[F], F64, OK),
        rust("f64_tanh", B::F64Tanh, &[F], F64, OK),
        rust("f64_pow", B::F64Pow, &[F, F], F64, OK),
        rust("f64_is_nan", B::F64IsNan, &[F], BOOL, OK),
        rust("f64_is_finite", B::F64IsFinite, &[F], BOOL, OK),
        rust("f64_min", B::F64Min, &[F, F], F64, OK),
        rust("f64_max", B::F64Max, &[F, F], F64, OK),
        rust("f64_atan2", B::F64Atan2, &[F, F], F64, OK),
        rust(
            "text_of_f64_fixed",
            B::TextOfF64Fixed,
            &[F, I],
            VALUE,
            FAILS,
        ),
        rust("f64_of_int", B::F64OfInt, &[I], F64, OK),
        rust("int_of_f64", B::IntOfF64, &[F], INT, FAILS),
        host("now_ms", &[], INT),
        host("sleep_ms", &[I], UNIT),
        host("random_below", &[I], INT),
        host("random_bytes", &[I], VALUE),
        rust("list_length", B::ListLength, &[R], INT, OK),
        rust("list_push", B::ListPush, &[T, T], VALUE, OK),
        rust("list_set", B::ListSet, &[T, I, T], VALUE, FAILS),
        compiler("list_update", &[T, I, T], VALUE),
        rust("list_slice", B::ListSlice, &[T, I, I], VALUE, FAILS),
        rust("list_concat", B::ListConcat, &[T, R], VALUE, OK),
        rust("list_sort", B::ListSort, &[T], VALUE, OK),
        rust(
            "list_sort_by_keys",
            B::ListSortByKeys,
            &[R, R],
            VALUE,
            FAILS,
        ),
        rust("list_contains", B::ListContains, &[R, R], BOOL, OK),
        rust("list_index_of", B::ListIndexOf, &[R, R], VALUE, OK),
        rust("list_reverse", B::ListReverse, &[T], VALUE, OK),
        rust("list_insert", B::ListInsert, &[T, I, T], VALUE, FAILS),
        rust("list_remove", B::ListRemove, &[T, I], VALUE, FAILS),
        rust("list_range", B::ListRange, &[I, I], VALUE, FAILS),
        rust("map_empty", B::MapEmpty, &[], VALUE, OK),
        rust("map_size", B::MapSize, &[R], INT, OK),
        rust("map_get", B::MapGet, &[R, R], VALUE, OK),
        rust("map_has", B::MapHas, &[R, R], BOOL, OK),
        rust("map_set", B::MapSet, &[T, T, T], VALUE, OK),
        compiler("map_update", &[T, T, T, T], VALUE),
        rust("map_remove", B::MapRemove, &[T, R], VALUE, OK),
        rust("map_get_or", B::MapGetOr, &[R, R, T], VALUE, OK),
        rust("map_keys", B::MapKeys, &[R], VALUE, OK),
        rust("map_values", B::MapValues, &[R], VALUE, OK),
        rust("bytes_empty", B::BytesEmpty, &[], VALUE, OK),
        rust("bytes_length", B::BytesLength, &[R], INT, OK),
        rust("bytes_push", B::BytesPush, &[T, I], VALUE, OK),
        rust("bytes_concat", B::BytesConcat, &[T, R], VALUE, OK),
        rust("bytes_slice", B::BytesSlice, &[R, I, I], VALUE, FAILS),
        rust("bytes_set", B::BytesSet, &[T, I, I], VALUE, FAILS),
        rust("bytes_find", B::BytesFind, &[R, R, I], VALUE, FAILS),
        rust(
            "bytes_find_byte",
            B::BytesFindByte,
            &[R, I, I],
            VALUE,
            FAILS,
        ),
        rust("bytes_starts_with", B::BytesStartsWith, &[R, R], BOOL, OK),
        rust("bytes_ends_with", B::BytesEndsWith, &[R, R], BOOL, OK),
        rust("bytes_split", B::BytesSplit, &[R, R], VALUE, OK),
        rust("bytes_trim", B::BytesTrim, &[R], VALUE, OK),
        rust("bytes_trim_set", B::BytesTrimSet, &[R, R], VALUE, OK),
        rust("bytes_lower_ascii", B::BytesLowerAscii, &[T], VALUE, OK),
        rust("bytes_upper_ascii", B::BytesUpperAscii, &[T], VALUE, OK),
        rust(
            "bytes_equal_ignore_ascii_case",
            B::BytesEqualIgnoreAsciiCase,
            &[R, R],
            BOOL,
            OK,
        ),
        rust("int_of_bytes", B::IntOfBytes, &[R], VALUE, OK),
        rust("percent_decode", B::PercentDecode, &[R], VALUE, OK),
        rust("percent_encode", B::PercentEncode, &[R], VALUE, OK),
        rust("bytes_of_text", B::BytesOfText, &[R], VALUE, OK),
        rust("text_of_bytes", B::TextOfBytes, &[R], VALUE, OK),
        rust("text_of_bytes_lossy", B::TextOfBytesLossy, &[R], VALUE, OK),
        rust("bytes_of_list", B::BytesOfList, &[R], VALUE, OK),
        rust("list_of_bytes", B::ListOfBytes, &[R], VALUE, OK),
        rust("bytes_pack_f32_le", B::BytesPackF32Le, &[R], VALUE, OK),
        rust("bytes_unpack_f32_le", B::BytesUnpackF32Le, &[R], VALUE, OK),
        rust("bytes_of_hex", B::BytesOfHex, &[R], VALUE, OK),
        rust("hex_of_bytes", B::HexOfBytes, &[R], VALUE, OK),
        rust("base64_encode", B::Base64Encode, &[R], VALUE, OK),
        rust("base64_decode", B::Base64Decode, &[R], VALUE, OK),
        rust("base64url_encode", B::Base64UrlEncode, &[R], VALUE, OK),
        rust("base64url_decode", B::Base64UrlDecode, &[R], VALUE, OK),
        rust("sha256", B::Sha256, &[R], VALUE, OK),
        rust("hmac_sha256", B::HmacSha256, &[R, R], VALUE, OK),
        rust("bytes_eq_const", B::BytesEqConst, &[R, R], BOOL, OK),
        rust("bytes_u16_le", B::BytesU16Le, &[R, I], INT, FAILS),
        rust("bytes_u16_be", B::BytesU16Be, &[R, I], INT, FAILS),
        rust(
            "bytes_u32_le",
            B::BytesU32Le,
            &[R, I],
            tir::Kind::Int(U32),
            FAILS,
        ),
        rust(
            "bytes_u32_be",
            B::BytesU32Be,
            &[R, I],
            tir::Kind::Int(U32),
            FAILS,
        ),
        rust(
            "bytes_u64_le",
            B::BytesU64Le,
            &[R, I],
            tir::Kind::Int(U64),
            FAILS,
        ),
        rust(
            "bytes_u64_be",
            B::BytesU64Be,
            &[R, I],
            tir::Kind::Int(U64),
            FAILS,
        ),
        rust(
            "bytes_push_u16_le",
            B::BytesPushU16Le,
            &[T, I],
            VALUE,
            FAILS,
        ),
        rust(
            "bytes_push_u16_be",
            B::BytesPushU16Be,
            &[T, I],
            VALUE,
            FAILS,
        ),
        rust("bytes_push_u32_le", B::BytesPushU32Le, &[T, I], VALUE, OK),
        rust("bytes_push_u32_be", B::BytesPushU32Be, &[T, I], VALUE, OK),
        rust("bytes_push_u64_le", B::BytesPushU64Le, &[T, I], VALUE, OK),
        rust("bytes_push_u64_be", B::BytesPushU64Be, &[T, I], VALUE, OK),
        rust("json_parse", B::JsonParse, &[R], VALUE, OK),
        rust("json_text", B::JsonText, &[R], VALUE, OK),
        compiler("wait", &[R], VALUE),
        host("cancel", &[T], VALUE),
        compiler("channel", &[I], VALUE),
        compiler("send", &[R, T], UNIT),
        compiler("receive", &[R], VALUE),
        compiler("close", &[R], UNIT),
        host("receive_within", &[T, I], VALUE),
        host("net_listen", &[T], VALUE),
        host("net_listener_address", &[T], VALUE),
        host("net_accept", &[T], VALUE),
        host("net_connect", &[T], VALUE),
        host("net_read", &[T, I], VALUE),
        host("net_write", &[T, T], VALUE),
        host("net_peer_address", &[T], VALUE),
        host("net_close", &[T], UNIT),
        host("net_close_listener", &[T], UNIT),
        host("net_close_write", &[T], UNIT),
        host("net_read_within", &[T, I, I], VALUE),
        host("net_accept_within", &[T, I], VALUE),
        host("net_connect_within", &[T, I], VALUE),
        host("net_write_within", &[T, T, I], VALUE),
        host("udp_bind", &[T], VALUE),
        host("udp_address", &[T], VALUE),
        host("udp_send", &[T, T, T], VALUE),
        host("udp_recv", &[T, I], VALUE),
        host("udp_recv_within", &[T, I, I], VALUE),
        host("udp_close", &[T], UNIT),
        host("tls_connect", &[T, T], VALUE),
        host("tls_connect_within", &[T, T, I], VALUE),
        host("tls_connect_with_ca", &[T, T, T], VALUE),
        host("tls_upgrade", &[T, T], VALUE),
        host("tls_upgrade_with_ca", &[T, T, T], VALUE),
        host("tls_accept", &[T, T, T], VALUE),
        host("tls_accept_within", &[T, T, T, I], VALUE),
        host("tls_protocol", &[T], VALUE),
        host("tls_group", &[T], VALUE),
        host("unix_listen", &[T], VALUE),
        host("unix_connect", &[T], VALUE),
        host("unix_connect_within", &[T, I], VALUE),
        host("c_alloc", &[I], tir::Kind::Int(U64)),
        host("c_free", &[I], UNIT),
        host("c_read_u64", &[I, I], tir::Kind::Int(U64)),
        host("c_write_u64", &[I, I, I], UNIT),
        host("c_read_bytes", &[I, I], VALUE),
        host("c_write_bytes", &[I, I, T], UNIT),
        host("c_read_text", &[I], VALUE),
        rust("array_zeros", B::ArrayZeros, &[R], VALUE, FAILS),
        rust("array_full", B::ArrayFull, &[R, F], VALUE, FAILS),
        rust("array_of_list", B::ArrayOfList, &[T], VALUE, FAILS),
        rust("array_of_rows", B::ArrayOfRows, &[R], VALUE, FAILS),
        rust("array_range", B::ArrayRange, &[F, F, F], VALUE, FAILS),
        rust("array_linspace", B::ArrayLinspace, &[F, F, I], VALUE, FAILS),
        rust("array_identity", B::ArrayIdentity, &[I], VALUE, FAILS),
        rust("array_reshape", B::ArrayReshape, &[T, R], VALUE, FAILS),
        rust("array_transpose", B::ArrayTranspose, &[R], VALUE, FAILS),
        rust("array_rows", B::ArrayRows, &[R], VALUE, FAILS),
        rust("array_at1", B::ArrayAt1, &[R, I], F64, FAILS),
        rust("array_at2", B::ArrayAt2, &[R, I, I], F64, FAILS),
        rust("array_get", B::ArrayGet, &[R, R], F64, FAILS),
        rust("array_put1", B::ArrayPut1, &[T, I, F], VALUE, FAILS),
        rust("array_put2", B::ArrayPut2, &[T, I, I, F], VALUE, FAILS),
        rust("array_put", B::ArrayPut, &[T, R, F], VALUE, FAILS),
        rust("array_row", B::ArrayRow, &[R, I], VALUE, FAILS),
        rust("array_column", B::ArrayColumn, &[R, I], VALUE, FAILS),
        rust("array_slice", B::ArraySlice, &[R, I, I, I], VALUE, FAILS),
        rust("array_add", B::ArrayAdd, &[T, R], VALUE, FAILS),
        rust("array_sub", B::ArraySub, &[T, R], VALUE, FAILS),
        rust("array_mul", B::ArrayMul, &[T, R], VALUE, FAILS),
        rust("array_div", B::ArrayDiv, &[T, R], VALUE, FAILS),
        rust("array_min_of", B::ArrayMinOf, &[T, R], VALUE, FAILS),
        rust("array_max_of", B::ArrayMaxOf, &[T, R], VALUE, FAILS),
        rust("array_add_number", B::ArrayAddNumber, &[T, F], VALUE, FAILS),
        rust("array_scale", B::ArrayScale, &[T, F], VALUE, FAILS),
        rust("array_div_number", B::ArrayDivNumber, &[T, F], VALUE, FAILS),
        rust("array_power", B::ArrayPower, &[T, F], VALUE, FAILS),
        rust("array_neg", B::ArrayNeg, &[T], VALUE, FAILS),
        rust("array_abs", B::ArrayAbs, &[T], VALUE, FAILS),
        rust("array_sqrt", B::ArraySqrt, &[T], VALUE, FAILS),
        rust("array_exp", B::ArrayExp, &[T], VALUE, FAILS),
        rust("array_log", B::ArrayLog, &[T], VALUE, FAILS),
        rust("array_sin", B::ArraySin, &[T], VALUE, FAILS),
        rust("array_cos", B::ArrayCos, &[T], VALUE, FAILS),
        rust("array_tanh", B::ArrayTanh, &[T], VALUE, FAILS),
        rust("array_floor", B::ArrayFloor, &[T], VALUE, FAILS),
        rust("array_ceil", B::ArrayCeil, &[T], VALUE, FAILS),
        rust("array_round", B::ArrayRound, &[T], VALUE, FAILS),
        rust("array_sum", B::ArraySum, &[R], F64, FAILS),
        rust("array_product", B::ArrayProduct, &[R], F64, FAILS),
        rust("array_min", B::ArrayMin, &[R], VALUE, FAILS),
        rust("array_max", B::ArrayMax, &[R], VALUE, FAILS),
        rust("array_argmin", B::ArrayArgmin, &[R], VALUE, FAILS),
        rust("array_argmax", B::ArrayArgmax, &[R], VALUE, FAILS),
        rust("array_dot", B::ArrayDot, &[R, R], F64, FAILS),
        rust("array_norm", B::ArrayNorm, &[R], F64, FAILS),
        rust("array_sum_axis", B::ArraySumAxis, &[R, I], VALUE, FAILS),
        rust("array_mean_axis", B::ArrayMeanAxis, &[R, I], VALUE, FAILS),
        rust("array_matmul", B::ArrayMatmul, &[R, R], VALUE, FAILS),
        rust("array_equal", B::ArrayEqual, &[R, R], BOOL, FAILS),
        rust("array_close", B::ArrayClose, &[R, R, F], BOOL, FAILS),
        rust("text_of_array", B::TextOfArray, &[R], VALUE, FAILS),
    ]
};

/// The row of a function on integers that machine code runs as instructions
/// (`tir::Builtin::Convert` and `tir::Builtin::Wrapping`). An integer parameter of any
/// kind is `Param::I64`, the word that holds it.
const fn number(
    name: &'static str,
    b: tir::Builtin,
    params: &'static [Param],
    ret: tir::Kind,
) -> Row {
    Row {
        name,
        runs: Runs::Rust(Builtin::Number(b)),
        params,
        ret,
        fails: false,
    }
}

/// The row of `BUILTINS` for the prelude function `name`.
pub(crate) fn row(name: &str) -> Option<&'static Row> {
    BUILTINS.iter().find(|r| r.name == name)
}

/// Prelude functions without effects run here. Functions with effects go to the host.
/// How a prelude function runs, found once per run for each function called.
#[derive(Clone, Copy)]
pub(crate) enum Extern {
    /// It has effects: the host performs it.
    Effect,
    /// `cancel<T>(task)`: cancels `task`'s subtree and waits for it to end.
    Cancel,
    /// A C FFI function (`extern "C"`): the run calls it, or a replay gives its result (`Host::begin_ffi`).
    Ffi,
    Builtin(Builtin),
    /// No implementation; calling it is an error.
    Missing,
}

/// Error returned by `call_extern`: either a plain message or a task's `Trap` (from `cancel`).
pub(crate) enum CallErr {
    Message(String),
    Trap(Box<Trap>),
}

impl From<String> for CallErr {
    fn from(m: String) -> Self {
        CallErr::Message(m)
    }
}

/// Whether `entry`, or a task of its run, can call a C function: each needs the effect.
/// The generated inputs of a law have an entry that is no definition, and no effects.
fn can_call_c(ws: &Workspace, entry: SymbolId) -> bool {
    let ffi = crate::check::Effects::from_name("ffi").expect("`ffi` is an effect");
    matches!(ws.ifaces.get(entry as usize), Some(Some(Iface::Function(sig))) if sig.effects.contains(ffi))
}

pub(crate) fn resolve_extern(ws: &Workspace, func: SymbolId) -> Extern {
    let name = ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
    match &ws.ifaces[func as usize] {
        Some(Iface::Function(sig)) if sig.extern_c.is_some() => Extern::Ffi,
        Some(Iface::Function(sig)) if sig.effects.0 != 0 => Extern::Effect,
        Some(Iface::Function(_)) if name == "cancel" => Extern::Cancel,
        Some(Iface::Function(_)) => Builtin::of(name).map_or(Extern::Missing, Extern::Builtin),
        _ => Extern::Missing,
    }
}

/// `args` holds the arguments; the call may take them, and the caller clears it after.
/// The bytecode's `CallExtern`, a call of a prelude function as a function value, and
/// a call of a function with effects in the typed interpreter and in machine code run
/// here. `unused` gives back the steps the task took and did not count, for a slow
/// effect that suspends the task (`Effects::effect`).
#[inline(never)]
fn call_extern_builtin(
    ws: &Workspace,
    b: Builtin,
    args: &mut [Value],
    types: &[Ty],
    host: &mut dyn Effects,
    charge: &mut dyn FnMut(&mut dyn Effects, u64) -> Result<(), String>,
) -> Result<Value, CallErr> {
    Ok(run_builtin_steps(ws, b, args, types, &mut |extra| {
        charge(host, extra)
    })?)
}

#[cold]
#[inline(never)]
fn call_extern_cancel(
    args: &mut [Value],
    host: &mut dyn Effects,
    unused: &mut dyn FnMut() -> u64,
) -> Result<Value, CallErr> {
    let task = as_task(&args[0]);
    match host.cancel_task(&task, unused) {
        Ok(Outcome::Done(v)) => Ok(Value::variant(0, [v])),
        Ok(Outcome::Cancelled) => Ok(Value::variant(1, [])),
        Ok(Outcome::Failed(trap)) => Err(CallErr::Trap(trap)),
        Err(msg) => Err(CallErr::Message(msg)),
    }
}

#[cold]
#[inline(never)]
fn call_extern_ffi(
    ws: &Workspace,
    func: SymbolId,
    args: &mut [Value],
    host: &mut dyn Effects,
) -> Result<Value, CallErr> {
    let name = ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
    let Some(Iface::Function(sig)) = &ws.ifaces[func as usize] else {
        return Err(format!("`{name}` is not a function").into());
    };
    let Some(ext) = &sig.extern_c else {
        return Err(format!("`{name}` is not an `extern \"C\"` function").into());
    };
    let mut params = Vec::with_capacity(sig.params.len());
    for (_, ty) in &sig.params {
        let ct = crate::ffi::c_param_type(ty)
            .ok_or_else(|| format!("`{name}` has an unsupported `extern \"C\"` parameter type"))?;
        params.push(ct);
    }
    let ret = crate::ffi::c_ret_type(&sig.ret)
        .ok_or_else(|| format!("`{name}` has an unsupported `extern \"C\"` return type"))?;
    let spec = crate::ffi::CallSpec {
        lib: ext.lib.clone(),
        symbol: ext.symbol.clone(),
        params,
        ret,
    };
    let eff_name = crate::ffi::effect_name(&ext.lib, &ext.symbol);
    let v = host.ffi_call(&eff_name, &spec, args)?;
    if !has_type(ws, &v, &sig.ret, 0) {
        return Err(format!(
            "effect `{eff_name}` returned a value that does not have its return type"
        )
        .into());
    }
    Ok(v)
}

#[cold]
#[inline(never)]
fn call_extern_bad_return(name: &str) -> CallErr {
    format!("effect `{name}` returned a value that does not have its return type").into()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn call_extern(
    ws: &Workspace,
    func: SymbolId,
    kind: Extern,
    args: &mut [Value],
    types: &[Ty],
    host: &mut dyn Effects,
    unused: &mut dyn FnMut() -> u64,
    charge: &mut dyn FnMut(&mut dyn Effects, u64) -> Result<(), String>,
) -> Result<Value, CallErr> {
    match kind {
        Extern::Effect => {
            let name = ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
            let Some(Iface::Function(sig)) = &ws.ifaces[func as usize] else {
                return Err(format!("`{name}` is not a function").into());
            };
            // A replay trace can hold anything, so check the value before the program
            // uses it.
            let v = host.effect(name, args, unused)?;
            if !has_type(ws, &v, &sig.ret, 0) {
                return Err(call_extern_bad_return(name));
            }
            Ok(v)
        }
        Extern::Builtin(b) => call_extern_builtin(ws, b, args, types, host, charge),
        Extern::Cancel => call_extern_cancel(args, host, unused),
        Extern::Ffi => call_extern_ffi(ws, func, args, host),
        Extern::Missing => {
            let name = ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
            Err(format!("the runtime has no function `{name}`").into())
        }
    }
}

/// The steps a task took to `limit` and did not count, past the `steps` it counted, for
/// `call_extern`'s `unused`: the task keeps none of them (`limit` falls to `steps`).
pub(crate) fn unused_steps(limit: &mut u64, steps: u64) -> u64 {
    let n = limit.saturating_sub(steps);
    *limit -= n;
    n
}

/// The arguments of a built-in call, each at its parameter's position: a value the call
/// owns, or, at a position whose parameter is `Param::Read`, one it may only read.
pub(crate) trait Args {
    /// The argument at `i`, to read.
    fn read(&self, i: usize) -> &Value;
    /// The argument at `i`, which the call owns, moved out.
    fn take(&mut self, i: usize) -> Value;
}

/// Arguments the call owns, each of them.
impl Args for [Value] {
    fn read(&self, i: usize) -> &Value {
        &self[i]
    }

    fn take(&mut self, i: usize) -> Value {
        std::mem::replace(&mut self[i], Value::Unit)
    }
}

/// Arguments of the typed interpreter: owned, or borrowed from the caller's frame at
/// the positions the built-in only reads.
impl Args for [Cow<'_, Value>] {
    fn read(&self, i: usize) -> &Value {
        &self[i]
    }

    fn take(&mut self, i: usize) -> Value {
        debug_assert!(
            matches!(self[i], Cow::Owned(_)),
            "argument {i} is borrowed, but the built-in takes it"
        );
        std::mem::replace(&mut self[i], Cow::Owned(Value::Unit)).into_owned()
    }
}

/// `run_builtin` of the bytes and text functions of plan 092. Out of line: with their arms
/// in `run_builtin`, the bytecode interpreter's calls of `list_push` and `list_set` cost
/// `sieve` and `sort` about 1% more instructions in the `off` mode, with any number of
/// codegen units.
#[inline(never)]
fn run_bytes_and_text<A: Args + ?Sized>(builtin: Builtin, args: &mut A) -> Result<Value, String> {
    let int = |args: &A, i: usize| args.read(i).as_int();
    Ok(match builtin {
        Builtin::BytesFindByte => bytes_find_byte(args.read(0), int(args, 1), int(args, 2))?,
        Builtin::BytesEndsWith => Value::Bool(bytes_ends_with(args.read(0), args.read(1))),
        Builtin::BytesSplit => bytes_split(args.read(0), args.read(1)),
        Builtin::BytesTrim => bytes_trim_set(args.read(0), BLANKS),
        Builtin::BytesTrimSet => bytes_trim_set(args.read(0), args.read(1).as_bytes().as_slice()),
        Builtin::BytesLowerAscii => bytes_case_ascii(args.take(0), false),
        Builtin::BytesUpperAscii => bytes_case_ascii(args.take(0), true),
        Builtin::BytesEqualIgnoreAsciiCase => {
            Value::Bool(bytes_equal_ignore_ascii_case(args.read(0), args.read(1)))
        }
        Builtin::IntOfBytes => int_of_bytes(args.read(0)),
        Builtin::PercentDecode => percent_decode(args.read(0)),
        Builtin::PercentEncode => percent_encode(args.read(0)),
        Builtin::TextLowerAscii => text_case_ascii(args.read(0), false),
        Builtin::TextUpperAscii => text_case_ascii(args.read(0), true),
        Builtin::TextEqualIgnoreAsciiCase => {
            Value::Bool(text_equal_ignore_ascii_case(args.read(0), args.read(1)))
        }
        _ => unreachable!("`run_builtin` passes only the functions of plan 092"),
    })
}

/// `run_builtin` of the scalar math and `Array` functions of plan 105. Out of line so
/// existing built-ins in `run_builtin` keep their code size and speed.
#[inline(never)]
fn run_array_builtin<A: Args + ?Sized>(
    builtin: Builtin,
    args: &mut A,
    charge: crate::array::StepCharge<'_>,
) -> Result<Value, String> {
    use crate::array;
    let int = |args: &A, i: usize| args.read(i).as_int();
    let f64_arg = |args: &A, i: usize| args.read(i).as_f64();
    Ok(match builtin {
        Builtin::F64Exp => Value::F64(f64_arg(args, 0).exp()),
        Builtin::F64Log => Value::F64(f64_arg(args, 0).ln()),
        Builtin::F64Sin => Value::F64(f64_arg(args, 0).sin()),
        Builtin::F64Cos => Value::F64(f64_arg(args, 0).cos()),
        Builtin::F64Tanh => Value::F64(f64_arg(args, 0).tanh()),
        Builtin::F64Pow => Value::F64(f64_arg(args, 0).powf(f64_arg(args, 1))),
        Builtin::F64IsNan => Value::Bool(f64_arg(args, 0).is_nan()),
        Builtin::F64IsFinite => Value::Bool(f64_arg(args, 0).is_finite()),
        Builtin::F64Min => Value::F64(array::min_f64(f64_arg(args, 0), f64_arg(args, 1))),
        Builtin::F64Max => Value::F64(array::max_f64(f64_arg(args, 0), f64_arg(args, 1))),
        Builtin::F64Atan2 => Value::F64(f64_arg(args, 0).atan2(f64_arg(args, 1))),
        Builtin::ArrayZeros => array::array_zeros(args.read(0), charge)?,
        Builtin::ArrayFull => array::array_full(args.read(0), f64_arg(args, 1), charge)?,
        Builtin::ArrayOfList => array::array_of_list(args.take(0))?,
        Builtin::ArrayOfRows => array::array_of_rows(args.read(0), charge)?,
        Builtin::ArrayRange => {
            array::array_range(f64_arg(args, 0), f64_arg(args, 1), f64_arg(args, 2), charge)?
        }
        Builtin::ArrayLinspace => {
            array::array_linspace(f64_arg(args, 0), f64_arg(args, 1), int(args, 2), charge)?
        }
        Builtin::ArrayIdentity => array::array_identity(int(args, 0), charge)?,
        Builtin::ArrayReshape => {
            let a = args.take(0);
            array::array_reshape(a, args.read(1))?
        }
        Builtin::ArrayTranspose => array::array_transpose(args.read(0), charge)?,
        Builtin::ArrayRows => array::array_rows(args.read(0), charge)?,
        Builtin::ArrayAt1 => Value::F64(array::array_at1(args.read(0), int(args, 1))?),
        Builtin::ArrayAt2 => {
            Value::F64(array::array_at2(args.read(0), int(args, 1), int(args, 2))?)
        }
        Builtin::ArrayGet => Value::F64(array::array_get(args.read(0), args.read(1))?),
        Builtin::ArrayPut1 => {
            let (i, v) = (int(args, 1), f64_arg(args, 2));
            array::array_put1(args.take(0), i, v)?
        }
        Builtin::ArrayPut2 => {
            let (i, j, v) = (int(args, 1), int(args, 2), f64_arg(args, 3));
            array::array_put2(args.take(0), i, j, v)?
        }
        Builtin::ArrayPut => {
            let v = f64_arg(args, 2);
            let a = args.take(0);
            array::array_put(a, args.read(1), v)?
        }
        Builtin::ArrayRow => array::array_row(args.read(0), int(args, 1), charge)?,
        Builtin::ArrayColumn => array::array_column(args.read(0), int(args, 1), charge)?,
        Builtin::ArraySlice => array::array_slice(
            args.read(0),
            int(args, 1),
            int(args, 2),
            int(args, 3),
            charge,
        )?,
        Builtin::ArrayAdd => {
            let a = args.take(0);
            array::array_add(a, args.read(1), charge)?
        }
        Builtin::ArraySub => {
            let a = args.take(0);
            array::array_sub(a, args.read(1), charge)?
        }
        Builtin::ArrayMul => {
            let a = args.take(0);
            array::array_mul(a, args.read(1), charge)?
        }
        Builtin::ArrayDiv => {
            let a = args.take(0);
            array::array_div(a, args.read(1), charge)?
        }
        Builtin::ArrayMinOf => {
            let a = args.take(0);
            array::array_min_of(a, args.read(1), charge)?
        }
        Builtin::ArrayMaxOf => {
            let a = args.take(0);
            array::array_max_of(a, args.read(1), charge)?
        }
        Builtin::ArrayAddNumber => {
            let v = f64_arg(args, 1);
            array::array_add_number(args.take(0), v, charge)?
        }
        Builtin::ArrayScale => {
            let v = f64_arg(args, 1);
            array::array_scale(args.take(0), v, charge)?
        }
        Builtin::ArrayDivNumber => {
            let v = f64_arg(args, 1);
            array::array_div_number(args.take(0), v, charge)?
        }
        Builtin::ArrayPower => {
            let v = f64_arg(args, 1);
            array::array_power(args.take(0), v, charge)?
        }
        Builtin::ArrayNeg => array::array_neg(args.take(0), charge)?,
        Builtin::ArrayAbs => array::array_abs(args.take(0), charge)?,
        Builtin::ArraySqrt => array::array_sqrt(args.take(0), charge)?,
        Builtin::ArrayExp => array::array_exp(args.take(0), charge)?,
        Builtin::ArrayLog => array::array_log(args.take(0), charge)?,
        Builtin::ArraySin => array::array_sin(args.take(0), charge)?,
        Builtin::ArrayCos => array::array_cos(args.take(0), charge)?,
        Builtin::ArrayTanh => array::array_tanh(args.take(0), charge)?,
        Builtin::ArrayFloor => array::array_floor(args.take(0), charge)?,
        Builtin::ArrayCeil => array::array_ceil(args.take(0), charge)?,
        Builtin::ArrayRound => array::array_round(args.take(0), charge)?,
        Builtin::ArraySum => Value::F64(array::array_sum(args.read(0), charge)?),
        Builtin::ArrayProduct => Value::F64(array::array_product(args.read(0), charge)?),
        Builtin::ArrayMin => array::array_min(args.read(0), charge)?,
        Builtin::ArrayMax => array::array_max(args.read(0), charge)?,
        Builtin::ArrayArgmin => array::array_argmin(args.read(0), charge)?,
        Builtin::ArrayArgmax => array::array_argmax(args.read(0), charge)?,
        Builtin::ArrayDot => Value::F64(array::array_dot(args.read(0), args.read(1), charge)?),
        Builtin::ArrayNorm => Value::F64(array::array_norm(args.read(0), charge)?),
        Builtin::ArraySumAxis => array::array_sum_axis(args.read(0), int(args, 1), charge)?,
        Builtin::ArrayMeanAxis => array::array_mean_axis(args.read(0), int(args, 1), charge)?,
        Builtin::ArrayMatmul => array::array_matmul(args.read(0), args.read(1), charge)?,
        Builtin::ArrayEqual => Value::Bool(array::array_equal(args.read(0), args.read(1), charge)?),
        Builtin::ArrayClose => Value::Bool(array::array_close(
            args.read(0),
            args.read(1),
            f64_arg(args, 2),
            charge,
        )?),
        Builtin::TextOfArray => array::text_of_array(args.read(0), charge)?,
        _ => unreachable!("`run_builtin` passes only plan 105 functions here"),
    })
}

/// Runs `builtin` on `args`, with the call's type arguments `types`, through the function
/// below that each built-in's entry in machine code calls too.
pub(crate) fn run_builtin<A: Args + ?Sized>(
    ws: &Workspace,
    builtin: Builtin,
    args: &mut A,
    types: &[Ty],
) -> Result<Value, String> {
    run_builtin_steps(ws, builtin, args, types, &mut |_| Ok(()))
}

/// As `run_builtin`, passing `charge` for bulk kernels that count extra steps by size.
pub(crate) fn run_builtin_steps<A: Args + ?Sized>(
    ws: &Workspace,
    builtin: Builtin,
    args: &mut A,
    types: &[Ty],
    charge: crate::array::StepCharge<'_>,
) -> Result<Value, String> {
    let int = |args: &A, i: usize| args.read(i).as_int();
    Ok(match builtin {
        Builtin::JoinPush => {
            let buf = args.take(0);
            let item = args.take(2);
            stream::append(buf, args.read(1), [item.as_text()])
        }
        Builtin::JoinThree => stream::append(
            args.take(0),
            args.read(1),
            [
                args.read(2).as_text(),
                args.read(3).as_text(),
                args.read(4).as_text(),
            ],
        ),
        Builtin::JoinDecimal => stream::decimal(
            args.take(0),
            args.read(1),
            args.read(2),
            int(args, 3),
            args.read(4),
        ),
        Builtin::JoinFinish => stream::finish(args.read(0), args.read(1)),
        Builtin::JoinRepeat => {
            let item = args.take(2);
            stream::repeat(int(args, 0), args.read(1), item)
        }
        Builtin::JsonPush => stream::json_push(args.take(0), args.take(1)),
        Builtin::JsonFinish => stream::json_finish(args.read(0)),
        Builtin::ListFill => list_fill(args.take(0), int(args, 1)),
        Builtin::ListEmptied => list_emptied(args.take(0)),
        Builtin::Leave => Value::Int(leave(args.take(0))),
        Builtin::ListPart => list_part(args.read(0), int(args, 1), int(args, 2))?,
        Builtin::RangeLength => Value::Int(range_length(int(args, 0), int(args, 1))?),
        Builtin::IntRemoving => text::optional_int(text::int_removing(args.read(0), args.read(1))),
        Builtin::SplitSource => args.read(0).clone(),
        Builtin::SplitBound => Value::Int(stream::split_bound(
            args.read(0),
            int(args, 1),
            int(args, 2),
            int(args, 3),
        )),
        Builtin::SplitNumber => text::optional_int(stream::split_number(
            args.read(0),
            int(args, 1),
            int(args, 2),
            int(args, 3),
            int(args, 4),
        )?),
        Builtin::SplitSecondBound => {
            let (field, ascii) =
                stream::split_second_bound(args.read(0), int(args, 1), int(args, 2), int(args, 3))?;
            text::part(field, ascii)
        }
        Builtin::SplitEnd => {
            Value::Int(stream::split_end(args.read(0), int(args, 1), int(args, 2)))
        }
        Builtin::SplitGetOr => {
            let default = args.take(4);
            stream::get_or(
                args.read(0),
                args.read(1),
                int(args, 2),
                int(args, 3),
                default,
                drop,
            )
        }
        Builtin::SplitSet => {
            let map = args.take(0);
            let v = args.take(4);
            stream::set(map, args.read(1), int(args, 2), int(args, 3), v, drop)
        }
        Builtin::SplitFind => Value::Int(stream::find(
            args.read(0),
            args.read(1),
            int(args, 2),
            int(args, 3),
        )),
        Builtin::SplitSecond => {
            let (field, ascii) = stream::split_second(args.read(0), int(args, 1), int(args, 2))?;
            text::part(field, ascii)
        }
        Builtin::SplitField => {
            let (field, ascii) = stream::split_field(args.read(0), int(args, 1), int(args, 2));
            text::part(field, ascii)
        }
        Builtin::TextOfInt => text_of_int(int(args, 0)),
        Builtin::TextLength => Value::Int(text_length(args.read(0))),
        Builtin::TextSlice => text_slice(args.read(0), int(args, 1), int(args, 2))?,
        Builtin::TextFind => text_find(args.read(0), args.read(1)),
        Builtin::TextFindLast => text_find_last(args.read(0), args.read(1)),
        Builtin::TextFindFrom => text_find_from(args.read(0), args.read(1), int(args, 2))?,
        Builtin::TextContains => Value::Bool(text_contains(args.read(0), args.read(1))),
        Builtin::TextStartsWith => Value::Bool(text_starts_with(args.read(0), args.read(1))),
        Builtin::TextEndsWith => Value::Bool(text_ends_with(args.read(0), args.read(1))),
        Builtin::TextSplit => text_split(args.read(0), args.read(1))?,
        Builtin::TextJoin => text_join(args.read(0), args.read(1)),
        Builtin::TextTrim => text_trim(args.read(0)),
        Builtin::TextTrimSet => text_trim_set(args.read(0), args.read(1)),
        Builtin::TextReplace => text_replace(args.read(0), args.read(1), args.read(2))?,
        Builtin::TextUpper => text_upper(args.read(0)),
        Builtin::TextLower => text_lower(args.read(0)),
        Builtin::TextChars => text_chars(args.read(0)),
        Builtin::TextCodes => text_codes(args.read(0)),
        Builtin::TextOfCodes => text_of_codes(args.read(0))?,
        Builtin::IntOfText => int_of_text(args.read(0)),
        Builtin::F64OfText => f64_of_text(args.read(0)),
        Builtin::TextOfF64 => text_of_f64(args.read(0).as_f64()),
        Builtin::IntAddChecked => int_add_checked(int(args, 0), int(args, 1)),
        Builtin::IntSubChecked => int_sub_checked(int(args, 0), int(args, 1)),
        Builtin::IntMulChecked => int_mul_checked(int(args, 0), int(args, 1)),
        Builtin::IntDivChecked => int_div_checked(int(args, 0), int(args, 1)),
        Builtin::IntRemChecked => int_rem_checked(int(args, 0), int(args, 1)),
        Builtin::F64Round => number_builtin(tir::Builtin::F64Round, &[args.read(0)])?,
        Builtin::F64Floor => number_builtin(tir::Builtin::F64Floor, &[args.read(0)])?,
        Builtin::F64Ceil => number_builtin(tir::Builtin::F64Ceil, &[args.read(0)])?,
        Builtin::F64Abs => number_builtin(tir::Builtin::F64Abs, &[args.read(0)])?,
        Builtin::F64Sqrt => number_builtin(tir::Builtin::F64Sqrt, &[args.read(0)])?,
        Builtin::TextOfF64Fixed => text_of_f64_fixed(args.read(0).as_f64(), int(args, 1))?,
        Builtin::F64OfInt => number_builtin(tir::Builtin::F64OfInt, &[args.read(0)])?,
        Builtin::IntOfF64 => number_builtin(tir::Builtin::IntOfF64, &[args.read(0)])?,
        Builtin::ListLength => Value::Int(list_length(args.read(0))),
        Builtin::ListPush => {
            let item = args.take(1);
            list_push(args.take(0), item)
        }
        Builtin::ListSet => {
            let (item, index) = (args.take(2), int(args, 1));
            list_set(args.take(0), index, item)?
        }
        Builtin::ListSlice => {
            let (start, end) = (int(args, 1), int(args, 2));
            list_slice(args.take(0), start, end)?
        }
        Builtin::ListSort => {
            let elem = types.first().expect("the checker records list_sort's type");
            list_sort(ws, elem, args.take(0))
        }
        Builtin::ListSortByKeys => {
            let key = types
                .get(1)
                .expect("the checker records list_sort_by_keys's types");
            list_sort_by_keys(ws, key, args.read(0), args.read(1))?
        }
        Builtin::ListContains => Value::Bool(list_contains(args.read(0), args.read(1))),
        Builtin::ListIndexOf => list_index_of(args.read(0), args.read(1)),
        Builtin::ListReverse => list_reverse(args.take(0)),
        Builtin::ListInsert => {
            let (item, index) = (args.take(2), int(args, 1));
            list_insert(args.take(0), index, item)?
        }
        Builtin::ListRemove => {
            let index = int(args, 1);
            list_remove(args.take(0), index)?
        }
        Builtin::ListRange => list_range(int(args, 0), int(args, 1))?,
        Builtin::JsonParse => json_parse(args.read(0)),
        Builtin::JsonText => json_text(args.read(0)),
        Builtin::MapEmpty => map_empty(),
        Builtin::MapSize => Value::Int(map_size(args.read(0))),
        Builtin::MapGet => map_get(args.read(0), args.read(1)),
        Builtin::MapFind => Value::Int(map_find(args.read(0), args.read(1))),
        Builtin::MapListed => map_listed(args.read(0), int(args, 1)),
        Builtin::MapFirst => Value::Int(map_first(args.read(0), int(args, 1))),
        Builtin::MapFindNear => Value::Int(map_find_near(args.read(0), args.read(1), int(args, 2))),
        Builtin::MapGetOrNear => {
            let default = args.take(2);
            map_get_or_near(args.read(0), args.read(1), default, int(args, 3))
        }
        Builtin::MapHas => Value::Bool(map_has(args.read(0), args.read(1))),
        Builtin::MapSet => {
            let (value, key) = (args.take(2), args.take(1));
            map_set(args.take(0), key, value)
        }
        Builtin::MapRemove => {
            let map = args.take(0);
            map_remove(map, args.read(1))
        }
        Builtin::MapGetOr => {
            let default = args.take(2);
            map_get_or(args.read(0), args.read(1), default)
        }
        Builtin::MapKeys => map_keys(args.read(0)),
        Builtin::MapValues => map_values(args.read(0)),
        Builtin::ListConcat => list_concat(args.take(0), args.read(1)),
        Builtin::IntOfU64 => int_of_u64(int(args, 0)),
        Builtin::U8OfInt => int_in_range(int(args, 0), IntKind::U8),
        Builtin::I32OfInt => int_in_range(int(args, 0), IntKind::I32),
        Builtin::U32OfInt => int_in_range(int(args, 0), IntKind::U32),
        Builtin::U64OfInt => int_in_range(int(args, 0), IntKind::U64),
        Builtin::BytesEmpty => bytes_empty(),
        Builtin::BytesLength => Value::Int(bytes_length(args.read(0))),
        Builtin::BytesPush => {
            let byte = int(args, 1);
            bytes_push(args.take(0), byte)
        }
        Builtin::BytesConcat => bytes_concat(args.take(0), args.read(1)),
        Builtin::BytesSlice => bytes_slice(args.read(0), int(args, 1), int(args, 2))?,
        Builtin::BytesSet => {
            let (index, byte) = (int(args, 1), int(args, 2));
            bytes_set(args.take(0), index, byte)?
        }
        Builtin::BytesFind => bytes_find(args.read(0), args.read(1), int(args, 2))?,
        Builtin::BytesStartsWith => Value::Bool(bytes_starts_with(args.read(0), args.read(1))),
        Builtin::BytesFindByte
        | Builtin::BytesEndsWith
        | Builtin::BytesSplit
        | Builtin::BytesTrim
        | Builtin::BytesTrimSet
        | Builtin::BytesLowerAscii
        | Builtin::BytesUpperAscii
        | Builtin::BytesEqualIgnoreAsciiCase
        | Builtin::IntOfBytes
        | Builtin::PercentDecode
        | Builtin::PercentEncode
        | Builtin::TextLowerAscii
        | Builtin::TextUpperAscii
        | Builtin::TextEqualIgnoreAsciiCase => run_bytes_and_text(builtin, args)?,
        Builtin::BytesOfText => bytes_of_text(args.read(0)),
        Builtin::TextOfBytes => text_of_bytes(args.read(0)),
        Builtin::TextOfBytesLossy => text_of_bytes_lossy(args.read(0)),
        Builtin::BytesOfList => bytes_of_list(args.read(0)),
        Builtin::ListOfBytes => list_of_bytes(args.read(0)),
        Builtin::BytesPackF32Le => bytes_pack_f32_le(args.read(0)),
        Builtin::BytesUnpackF32Le => bytes_unpack_f32_le(args.read(0)),
        Builtin::BytesOfHex => bytes_of_hex(args.read(0)),
        Builtin::HexOfBytes => hex_of_bytes(args.read(0)),
        Builtin::Base64Encode => base64_encode(args.read(0)),
        Builtin::Base64Decode => base64_decode(args.read(0)),
        Builtin::Base64UrlEncode => base64url_encode(args.read(0)),
        Builtin::Base64UrlDecode => base64url_decode(args.read(0)),
        Builtin::Sha256 => sha256(args.read(0)),
        Builtin::HmacSha256 => hmac_sha256(args.read(0), args.read(1)),
        Builtin::BytesEqConst => Value::Bool(bytes_eq_const(args.read(0), args.read(1))),
        Builtin::BytesU16Le => {
            Value::Int(bytes_read(args.read(0), int(args, 1), Width::U16, false)?)
        }
        Builtin::BytesU16Be => {
            Value::Int(bytes_read(args.read(0), int(args, 1), Width::U16, true)?)
        }
        Builtin::BytesU32Le => {
            Value::Int(bytes_read(args.read(0), int(args, 1), Width::U32, false)?)
        }
        Builtin::BytesU32Be => {
            Value::Int(bytes_read(args.read(0), int(args, 1), Width::U32, true)?)
        }
        Builtin::BytesU64Le => {
            Value::Int(bytes_read(args.read(0), int(args, 1), Width::U64, false)?)
        }
        Builtin::BytesU64Be => {
            Value::Int(bytes_read(args.read(0), int(args, 1), Width::U64, true)?)
        }
        Builtin::BytesPushU16Le => {
            let x = int(args, 1);
            bytes_push_u16(args.take(0), x, false)?
        }
        Builtin::BytesPushU16Be => {
            let x = int(args, 1);
            bytes_push_u16(args.take(0), x, true)?
        }
        Builtin::BytesPushU32Le => {
            let x = int(args, 1);
            bytes_push_word(args.take(0), x, Width::U32, false)
        }
        Builtin::BytesPushU32Be => {
            let x = int(args, 1);
            bytes_push_word(args.take(0), x, Width::U32, true)
        }
        Builtin::BytesPushU64Le => {
            let x = int(args, 1);
            bytes_push_word(args.take(0), x, Width::U64, false)
        }
        Builtin::BytesPushU64Be => {
            let x = int(args, 1);
            bytes_push_word(args.take(0), x, Width::U64, true)
        }
        Builtin::F64Exp
        | Builtin::F64Log
        | Builtin::F64Sin
        | Builtin::F64Cos
        | Builtin::F64Tanh
        | Builtin::F64Pow
        | Builtin::F64IsNan
        | Builtin::F64IsFinite
        | Builtin::F64Min
        | Builtin::F64Max
        | Builtin::F64Atan2
        | Builtin::ArrayZeros
        | Builtin::ArrayFull
        | Builtin::ArrayOfList
        | Builtin::ArrayOfRows
        | Builtin::ArrayRange
        | Builtin::ArrayLinspace
        | Builtin::ArrayIdentity
        | Builtin::ArrayReshape
        | Builtin::ArrayTranspose
        | Builtin::ArrayRows
        | Builtin::ArrayAt1
        | Builtin::ArrayAt2
        | Builtin::ArrayGet
        | Builtin::ArrayPut1
        | Builtin::ArrayPut2
        | Builtin::ArrayPut
        | Builtin::ArrayRow
        | Builtin::ArrayColumn
        | Builtin::ArraySlice
        | Builtin::ArrayAdd
        | Builtin::ArraySub
        | Builtin::ArrayMul
        | Builtin::ArrayDiv
        | Builtin::ArrayMinOf
        | Builtin::ArrayMaxOf
        | Builtin::ArrayAddNumber
        | Builtin::ArrayScale
        | Builtin::ArrayDivNumber
        | Builtin::ArrayPower
        | Builtin::ArrayNeg
        | Builtin::ArrayAbs
        | Builtin::ArraySqrt
        | Builtin::ArrayExp
        | Builtin::ArrayLog
        | Builtin::ArraySin
        | Builtin::ArrayCos
        | Builtin::ArrayTanh
        | Builtin::ArrayFloor
        | Builtin::ArrayCeil
        | Builtin::ArrayRound
        | Builtin::ArraySum
        | Builtin::ArrayProduct
        | Builtin::ArrayMin
        | Builtin::ArrayMax
        | Builtin::ArrayArgmin
        | Builtin::ArrayArgmax
        | Builtin::ArrayDot
        | Builtin::ArrayNorm
        | Builtin::ArraySumAxis
        | Builtin::ArrayMeanAxis
        | Builtin::ArrayMatmul
        | Builtin::ArrayEqual
        | Builtin::ArrayClose
        | Builtin::TextOfArray => run_array_builtin(builtin, args, charge)?,
        Builtin::Number(b) => {
            let n = b.params().len();
            let read: Vec<&Value> = (0..n).map(|i| args.read(i)).collect();
            number_builtin(b, &read)?
        }
    })
}

/// `int_of_u64`: the `U64` whose bits are `bits` as an `I64`, or `None` above the
/// largest `I64`.
pub(crate) fn int_of_u64(bits: i64) -> Value {
    if bits < 0 {
        return Value::variant(1, []);
    }
    Value::variant(0, [Value::Int(bits)])
}

/// `u8_of_int` and the others: `n` as an integer of kind `k`, or `None` when it is
/// outside the kind's range.
pub(crate) fn int_in_range(n: i64, k: IntKind) -> Value {
    if n < 0 && !k.signed() || int_wrap(k, n) != n {
        return Value::variant(1, []);
    }
    Value::variant(0, [Value::Int(n)])
}

// The `Bytes` built-ins.

pub(crate) fn bytes_empty() -> Value {
    Value::Bytes(Bytes::new())
}

pub(crate) fn bytes_length(b: &Value) -> i64 {
    b.as_bytes().len() as i64
}

/// `bytes_push`: in place when `b` has one reference.
pub(crate) fn bytes_push(b: Value, byte: i64) -> Value {
    let mut bytes = b.into_bytes();
    bytes.push(byte as u8);
    Value::Bytes(bytes)
}

/// `bytes_concat`: adds to `first` in place when it has one reference.
pub(crate) fn bytes_concat(first: Value, second: &Value) -> Value {
    let mut bytes = first.into_bytes();
    bytes.extend(second.as_bytes());
    Value::Bytes(bytes)
}

pub(crate) fn bytes_slice(b: &Value, start: i64, end: i64) -> Result<Value, String> {
    let bytes = b.as_bytes();
    let len = bytes.len() as i64;
    if start < 0 || end < start || end > len {
        return Err(format!(
            "bytes_slice from {start} to {end} is outside the bytes (length {len})"
        ));
    }
    Ok(Value::Bytes(bytes.slice(start as usize, end as usize)))
}

/// The error of the byte at `index` of bytes of length `len`, which `b[i]` and
/// `bytes_set` stop with.
#[cold]
pub(crate) fn bytes_index_error(index: i64, len: i64) -> String {
    format!("index {index} is outside the bytes (length {len})")
}

/// `b[index]`: the byte, or the error that stops the program.
#[inline]
pub(crate) fn bytes_get(b: &Value, index: i64) -> Result<i64, String> {
    let bytes = b.as_bytes().as_slice();
    match usize::try_from(index).ok().and_then(|i| bytes.get(i)) {
        Some(&x) => Ok(x as i64),
        None => Err(bytes_index_error(index, bytes.len() as i64)),
    }
}

/// `bytes_set`: in place when `b` has one reference.
pub(crate) fn bytes_set(b: Value, index: i64, byte: i64) -> Result<Value, String> {
    let mut bytes = b.into_bytes();
    let len = bytes.len();
    if index < 0 || index as u64 >= len as u64 {
        return Err(bytes_index_error(index, len as i64));
    }
    bytes.set(index as usize, byte as u8);
    Ok(Value::Bytes(bytes))
}

pub(crate) fn bytes_find(b: &Value, part: &Value, from: i64) -> Result<Value, String> {
    let (hay, needle) = (b.as_bytes().as_slice(), part.as_bytes().as_slice());
    let len = hay.len() as i64;
    if from < 0 || from > len {
        return Err(format!(
            "bytes_find from {from} is outside the bytes (length {len})"
        ));
    }
    Ok(option_int(crate::search::find_bytes(
        hay,
        needle,
        from as usize,
    )))
}

/// `Some(i)` or `None`.
fn option_int(found: Option<usize>) -> Value {
    match found {
        Some(i) => Value::variant(0, [Value::Int(i as i64)]),
        None => Value::variant(1, []),
    }
}

/// `bytes_find_byte`: the first `byte` at or after `from`.
pub(crate) fn bytes_find_byte(b: &Value, byte: i64, from: i64) -> Result<Value, String> {
    let hay = b.as_bytes().as_slice();
    let len = hay.len() as i64;
    if from < 0 || from > len {
        return Err(format!(
            "bytes_find_byte from {from} is outside the bytes (length {len})"
        ));
    }
    let at = crate::search::find_byte(&hay[from as usize..], byte as u8);
    Ok(option_int(at.map(|i| from as usize + i)))
}

pub(crate) fn bytes_starts_with(b: &Value, prefix: &Value) -> bool {
    b.as_bytes()
        .as_slice()
        .starts_with(prefix.as_bytes().as_slice())
}

pub(crate) fn bytes_ends_with(b: &Value, suffix: &Value) -> bool {
    b.as_bytes()
        .as_slice()
        .ends_with(suffix.as_bytes().as_slice())
}

/// `bytes_split`: the parts between the matches of `separator`, found as `bytes_find`
/// finds them, from the end of each match. An empty separator gives one part, `b`.
pub(crate) fn bytes_split(b: &Value, separator: &Value) -> Value {
    let (hay, sep) = (b.as_bytes().as_slice(), separator.as_bytes().as_slice());
    let mut parts = Items::new();
    let mut start = 0;
    if !sep.is_empty() {
        for at in crate::search::byte_matches(hay, sep) {
            parts.push(Value::Bytes(Bytes::from_slice(&hay[start..at])));
            start = at + sep.len();
        }
    }
    parts.push(if start == 0 {
        b.clone()
    } else {
        Value::Bytes(Bytes::from_slice(&hay[start..]))
    });
    Value::List(parts)
}

/// `bytes_trim` and `bytes_trim_set`: `b` without the bytes of `set` at its start and
/// its end.
pub(crate) fn bytes_trim_set(b: &Value, set: &[u8]) -> Value {
    let hay = b.as_bytes().as_slice();
    let start = hay
        .iter()
        .position(|c| !set.contains(c))
        .unwrap_or(hay.len());
    let end = hay
        .iter()
        .rposition(|c| !set.contains(c))
        .map_or(start, |i| i + 1);
    if start == 0 && end == hay.len() {
        return b.clone();
    }
    Value::Bytes(Bytes::from_slice(&hay[start..end]))
}

/// The bytes `bytes_trim` removes: ASCII space and tab.
pub(crate) const BLANKS: &[u8] = b" \t";

/// `bytes_lower_ascii` and `bytes_upper_ascii`: in place when `b` has one reference.
pub(crate) fn bytes_case_ascii(b: Value, upper: bool) -> Value {
    let mut bytes = b.into_bytes();
    let changes = |c: &u8| {
        if upper {
            c.is_ascii_lowercase()
        } else {
            c.is_ascii_uppercase()
        }
    };
    if bytes.as_slice().iter().any(changes) {
        let out = bytes.make_mut();
        if upper {
            out.make_ascii_uppercase();
        } else {
            out.make_ascii_lowercase();
        }
    }
    Value::Bytes(bytes)
}

pub(crate) fn bytes_equal_ignore_ascii_case(a: &Value, b: &Value) -> bool {
    a.as_bytes()
        .as_slice()
        .eq_ignore_ascii_case(b.as_bytes().as_slice())
}

/// `int_of_bytes`: decimal digits with an optional `-`, as `int_of_text` reads them.
pub(crate) fn int_of_bytes(b: &Value) -> Value {
    match text::int_of_digits(b.as_bytes().as_slice()) {
        Some(n) => Value::variant(0, [Value::Int(n)]),
        None => Value::variant(1, []),
    }
}

/// `percent_decode`: each `%` and two hex digits in either case as its byte, every
/// other byte as it is; `None` for a `%` without two hex digits after it.
pub(crate) fn percent_decode(b: &Value) -> Value {
    let hay = b.as_bytes().as_slice();
    if !hay.contains(&b'%') {
        return Value::variant(0, [b.clone()]);
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Bytes::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if hay[i] != b'%' {
            out.push(hay[i]);
            i += 1;
            continue;
        }
        match (
            hay.get(i + 1).copied().and_then(digit),
            hay.get(i + 2).copied().and_then(digit),
        ) {
            (Some(h), Some(l)) => out.push(h * 16 + l),
            _ => return Value::variant(1, []),
        }
        i += 3;
    }
    Value::variant(0, [Value::Bytes(out)])
}

/// `percent_encode`: ASCII letters, digits, and `-._~` as they are, every other byte as
/// `%` and two upper-case hex digits.
pub(crate) fn percent_encode(b: &Value) -> Value {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let hay = b.as_bytes().as_slice();
    let plain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~');
    let len = hay.iter().map(|&c| if plain(c) { 1 } else { 3 }).sum();
    Value::Text(Text::build(len, true, |fill| {
        for &c in hay {
            let code = [b'%', HEX[usize::from(c >> 4)], HEX[usize::from(c & 15)]];
            let part: &[u8] = if plain(c) { &[c] } else { &code };
            fill.push(std::str::from_utf8(part).expect("each part is ASCII"));
        }
    }))
}

/// `text_lower_ascii` and `text_upper_ascii`: only the ASCII letters change.
pub(crate) fn text_case_ascii(s: &Value, upper: bool) -> Value {
    let (t, ascii) = s.as_text_ascii();
    let changes = |c: u8| {
        if upper {
            c.is_ascii_lowercase()
        } else {
            c.is_ascii_uppercase()
        }
    };
    if !t.bytes().any(changes) {
        return s.clone();
    }
    Value::Text(Text::build(t.len(), ascii, |fill| {
        // The runs of bytes that stay, and each letter that changes, which is ASCII.
        let mut run = 0;
        for (i, c) in t.bytes().enumerate() {
            if changes(c) {
                fill.push(&t[run..i]);
                let other = [c ^ 0x20];
                fill.push(std::str::from_utf8(&other).expect("an ASCII letter"));
                run = i + 1;
            }
        }
        fill.push(&t[run..]);
    }))
}

pub(crate) fn text_equal_ignore_ascii_case(a: &Value, b: &Value) -> bool {
    a.as_text().eq_ignore_ascii_case(b.as_text())
}

pub(crate) fn bytes_of_text(t: &Value) -> Value {
    Value::Bytes(Bytes::from_slice(t.as_text().as_bytes()))
}

pub(crate) fn text_of_bytes(b: &Value) -> Value {
    match std::str::from_utf8(b.as_bytes().as_slice()) {
        Ok(s) => Value::variant(0, [Value::text(s)]),
        Err(_) => Value::variant(1, []),
    }
}

pub(crate) fn text_of_bytes_lossy(b: &Value) -> Value {
    Value::text(&String::from_utf8_lossy(b.as_bytes().as_slice()))
}

/// `bytes_of_list` of a `List<U8>`, whose elements the checker keeps from 0 to 255.
pub(crate) fn bytes_of_list(items: &Value) -> Value {
    let list = items.as_list();
    let mut bytes = Bytes::with_capacity(list.len());
    match list.as_ints() {
        Some(words) => {
            let b: Vec<u8> = words.iter().map(|&n| n as u8).collect();
            bytes.extend_from_slice(&b);
        }
        None => {
            for v in list.iter() {
                bytes.push(v.as_int() as u8);
            }
        }
    }
    Value::Bytes(bytes)
}

pub(crate) fn list_of_bytes(b: &Value) -> Value {
    let words: Vec<i64> = b.as_bytes().as_slice().iter().map(|&x| x as i64).collect();
    Value::List(Items::from_ints(&words))
}

pub(crate) fn bytes_pack_f32_le(items: &Value) -> Value {
    let xs = items.as_list().f64_slice().expect("expected List<F64>");
    let bytes = Bytes::read_prefix(xs.len() * 4, |out| {
        for (dst, &x) in out.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
            let bits = if x.is_nan() {
                0x7fc0_0000
            } else {
                (x as f32).to_bits()
            };
            *dst = bits.to_le_bytes();
        }
        Ok(out.len())
    })
    .expect("cannot allocate packed floats");
    Value::Bytes(bytes)
}

pub(crate) fn bytes_unpack_f32_le(b: &Value) -> Value {
    let (words, tail) = b.as_bytes().as_slice().as_chunks::<4>();
    if !tail.is_empty() {
        return Value::variant(1, []);
    }
    let list = Items::try_f64s_init(words.len(), |out| {
        for (dst, &word) in out.iter_mut().zip(words) {
            dst.write(f64::from(f32::from_le_bytes(word)));
        }
    })
    .expect("cannot allocate unpacked floats");
    Value::variant(0, [Value::List(list)])
}

pub(crate) fn bytes_of_hex(t: &Value) -> Value {
    let digits = t.as_text().as_bytes();
    if !digits.len().is_multiple_of(2) {
        return Value::variant(1, []);
    }
    let digit = |c: u8| (c as char).to_digit(16);
    let mut out = Vec::with_capacity(digits.len() / 2);
    for &[high, low] in digits.as_chunks::<2>().0 {
        match (digit(high), digit(low)) {
            (Some(h), Some(l)) => out.push((h * 16 + l) as u8),
            _ => return Value::variant(1, []),
        }
    }
    Value::variant(0, [Value::Bytes(Bytes::from_slice(&out))])
}

pub(crate) fn hex_of_bytes(b: &Value) -> Value {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let bytes = b.as_bytes().as_slice();
    let mut grow = TextGrow::new(bytes.len() * 2);
    for &x in bytes {
        let pair = [DIGITS[(x >> 4) as usize], DIGITS[(x & 15) as usize]];
        grow.push(std::str::from_utf8(&pair).expect("hexadecimal digits are ASCII"));
    }
    Value::Text(grow.finish(true))
}

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn base64_encode_impl(bytes: &[u8], alphabet: &[u8; 64], pad: bool) -> Value {
    let (chunks, rem) = bytes.as_chunks::<3>();
    let tail_len = match rem.len() {
        0 => 0,
        1 => {
            if pad {
                4
            } else {
                2
            }
        }
        2 => {
            if pad {
                4
            } else {
                3
            }
        }
        _ => unreachable!(),
    };
    let mut grow = TextGrow::new(chunks.len() * 4 + tail_len);
    for &[b0, b1, b2] in chunks {
        let quad = [
            alphabet[(b0 >> 2) as usize],
            alphabet[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize],
            alphabet[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize],
            alphabet[(b2 & 0x3f) as usize],
        ];
        grow.push(std::str::from_utf8(&quad).expect("base64 characters are ASCII"));
    }
    match *rem {
        [b0] => {
            let quad = [
                alphabet[(b0 >> 2) as usize],
                alphabet[((b0 & 0x03) << 4) as usize],
                b'=',
                b'=',
            ];
            let slice = if pad { &quad[..] } else { &quad[..2] };
            grow.push(std::str::from_utf8(slice).expect("base64 characters are ASCII"));
        }
        [b0, b1] => {
            let quad = [
                alphabet[(b0 >> 2) as usize],
                alphabet[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize],
                alphabet[((b1 & 0x0f) << 2) as usize],
                b'=',
            ];
            let slice = if pad { &quad[..] } else { &quad[..3] };
            grow.push(std::str::from_utf8(slice).expect("base64 characters are ASCII"));
        }
        _ => {}
    }
    Value::Text(grow.finish(true))
}

fn base64_decode_val(c: u8, url: bool) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' if !url => Some(62),
        b'/' if !url => Some(63),
        b'-' if url => Some(62),
        b'_' if url => Some(63),
        _ => None,
    }
}

fn base64_decode_impl(text: &str, url: bool) -> Value {
    let src = text.as_bytes();
    if src.is_empty() {
        return Value::variant(0, [Value::Bytes(Bytes::new())]);
    }
    let body = if !url {
        if !src.len().is_multiple_of(4) {
            return Value::variant(1, []);
        }
        if let Some(rest) = src.strip_suffix(b"==") {
            rest
        } else if let Some(rest) = src.strip_suffix(b"=") {
            rest
        } else {
            src
        }
    } else if src.ends_with(b"=") {
        if !src.len().is_multiple_of(4) {
            return Value::variant(1, []);
        }
        if let Some(rest) = src.strip_suffix(b"==") {
            rest
        } else {
            &src[..src.len() - 1]
        }
    } else {
        src
    };
    if body.len() % 4 == 1 {
        return Value::variant(1, []);
    }
    let (chunks, rem) = body.as_chunks::<4>();
    let mut out = Vec::with_capacity(chunks.len() * 3 + rem.len().saturating_sub(1));
    for &[c0, c1, c2, c3] in chunks {
        let (Some(v0), Some(v1), Some(v2), Some(v3)) = (
            base64_decode_val(c0, url),
            base64_decode_val(c1, url),
            base64_decode_val(c2, url),
            base64_decode_val(c3, url),
        ) else {
            return Value::variant(1, []);
        };
        out.push((v0 << 2) | (v1 >> 4));
        out.push((v1 << 4) | (v2 >> 2));
        out.push((v2 << 6) | v3);
    }
    match *rem {
        [] => {}
        [c0, c1] => {
            let (Some(v0), Some(v1)) = (base64_decode_val(c0, url), base64_decode_val(c1, url))
            else {
                return Value::variant(1, []);
            };
            if (v1 & 0x0f) != 0 {
                return Value::variant(1, []);
            }
            out.push((v0 << 2) | (v1 >> 4));
        }
        [c0, c1, c2] => {
            let (Some(v0), Some(v1), Some(v2)) = (
                base64_decode_val(c0, url),
                base64_decode_val(c1, url),
                base64_decode_val(c2, url),
            ) else {
                return Value::variant(1, []);
            };
            if (v2 & 0x03) != 0 {
                return Value::variant(1, []);
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        }
        _ => return Value::variant(1, []),
    }
    Value::variant(0, [Value::Bytes(Bytes::from_slice(&out))])
}

pub(crate) fn base64_encode(b: &Value) -> Value {
    base64_encode_impl(b.as_bytes().as_slice(), B64_STD, true)
}

pub(crate) fn base64_decode(t: &Value) -> Value {
    base64_decode_impl(t.as_text(), false)
}

pub(crate) fn base64url_encode(b: &Value) -> Value {
    base64_encode_impl(b.as_bytes().as_slice(), B64_URL, false)
}

pub(crate) fn base64url_decode(t: &Value) -> Value {
    base64_decode_impl(t.as_text(), true)
}

pub(crate) fn sha256(b: &Value) -> Value {
    let digest = crate::crypto::sha256(b.as_bytes().as_slice());
    Value::Bytes(Bytes::from_slice(&digest))
}

pub(crate) fn hmac_sha256(key: &Value, data: &Value) -> Value {
    let mac = crate::crypto::hmac_sha256(key.as_bytes().as_slice(), data.as_bytes().as_slice());
    Value::Bytes(Bytes::from_slice(&mac))
}

pub(crate) fn bytes_eq_const(a: &Value, b: &Value) -> bool {
    let a = a.as_bytes().as_slice();
    let b = b.as_bytes().as_slice();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// The width of a number that `bytes_u16_le` and the others read and write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Width {
    U16,
    U32,
    U64,
}

impl Width {
    pub(crate) fn bytes(self) -> usize {
        match self {
            Width::U16 => 2,
            Width::U32 => 4,
            Width::U64 => 8,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Width::U16 => "u16",
            Width::U32 => "u32",
            Width::U64 => "u64",
        }
    }
}

/// The error that `bytes_u16_le` and the others stop with when `at` reads outside bytes
/// of length `len`.
#[cold]
pub(crate) fn bytes_read_error(at: i64, len: i64, width: Width, big: bool) -> String {
    let n = width.bytes();
    let end = if big { "be" } else { "le" };
    format!(
        "bytes_{}_{end} at {at} reads {n} bytes outside the bytes (length {len})",
        width.name()
    )
}

/// The number of `width` at `at` of `b`, most significant byte first when `big`, as the
/// word that holds it (a `U64` as its bits), or the error that stops the program.
pub(crate) fn bytes_read(b: &Value, at: i64, width: Width, big: bool) -> Result<i64, String> {
    let bytes = b.as_bytes().as_slice();
    let n = width.bytes();
    let len = bytes.len();
    let Some(part) = usize::try_from(at)
        .ok()
        .and_then(|a| bytes.get(a..a.checked_add(n)?))
    else {
        return Err(bytes_read_error(at, len as i64, width, big));
    };
    let mut word = [0u8; 8];
    if big {
        word[8 - n..].copy_from_slice(part);
        Ok(u64::from_be_bytes(word) as i64)
    } else {
        word[..n].copy_from_slice(part);
        Ok(u64::from_le_bytes(word) as i64)
    }
}

/// `b` with the 16-bit number `x` added, most significant byte first when `big`, or the
/// error that stops the program for an `x` outside 0 to 65535.
pub(crate) fn bytes_push_u16(b: Value, x: i64, big: bool) -> Result<Value, String> {
    if !(0..=0xffff).contains(&x) {
        let end = if big { "be" } else { "le" };
        return Err(format!(
            "bytes_push_u16_{end} of {x}, which is outside 0 to 65535"
        ));
    }
    Ok(bytes_push_word(b, x, Width::U16, big))
}

/// `b` with the number `x` of `width` added, most significant byte first when `big`: in
/// place when `b` has one reference.
pub(crate) fn bytes_push_word(b: Value, x: i64, width: Width, big: bool) -> Value {
    let n = width.bytes();
    let mut bytes = b.into_bytes();
    let word = x as u64;
    if big {
        bytes.extend_from_slice(&word.to_be_bytes()[8 - n..]);
    } else {
        bytes.extend_from_slice(&word.to_le_bytes()[..n]);
    }
    Value::Bytes(bytes)
}

// The built-ins. `run_builtin` and the entries of machine code (`native::typed_rt`) call
// these functions, so every mode gets the same results and messages. A parameter the
// function takes by shared reference is `Param::Read` in `BUILTINS`.

pub(crate) fn text_of_int(n: i64) -> Value {
    let mut buf = [0; 20];
    Value::Text(Text::new(text::int_digits(n, &mut buf), true))
}

pub(crate) fn text_length(s: &Value) -> i64 {
    let (s, ascii) = s.as_text_ascii();
    text::length(s, ascii) as i64
}

pub(crate) fn text_slice(s: &Value, start: i64, end: i64) -> Result<Value, String> {
    text::slice(s, start, end)
}

pub(crate) fn text_find(s: &Value, part: &Value) -> Value {
    let (s, ascii) = s.as_text_ascii();
    text::find(s, ascii, part.as_text())
}

pub(crate) fn text_find_last(s: &Value, part: &Value) -> Value {
    let (s, ascii) = s.as_text_ascii();
    text::found(s, ascii, s.rfind(part.as_text()))
}

pub(crate) fn text_find_from(s: &Value, part: &Value, from: i64) -> Result<Value, String> {
    let (s, ascii) = s.as_text_ascii();
    text::find_from(s, ascii, part.as_text(), from)
}

pub(crate) fn text_contains(s: &Value, part: &Value) -> bool {
    crate::search::contains(s.as_text(), part.as_text())
}

pub(crate) fn text_starts_with(s: &Value, prefix: &Value) -> bool {
    s.as_text().starts_with(prefix.as_text())
}

pub(crate) fn text_ends_with(s: &Value, suffix: &Value) -> bool {
    s.as_text().ends_with(suffix.as_text())
}

pub(crate) fn text_split(s: &Value, separator: &Value) -> Result<Value, String> {
    text::split(s, separator.as_text())
}

pub(crate) fn text_join(parts: &Value, separator: &Value) -> Value {
    text::join(parts.as_list().values(), separator.as_text())
}

pub(crate) fn text_trim(s: &Value) -> Value {
    text::part_of(s, s.as_text().trim())
}

pub(crate) fn text_trim_set(s: &Value, set: &Value) -> Value {
    text::trim_set(s, set.as_text())
}

pub(crate) fn text_replace(s: &Value, from: &Value, to: &Value) -> Result<Value, String> {
    text::replace(s, from.as_text(), to.as_text())
}

pub(crate) fn text_upper(s: &Value) -> Value {
    let (s, ascii) = s.as_text_ascii();
    text::case(s, ascii, true)
}

pub(crate) fn text_lower(s: &Value) -> Value {
    let (s, ascii) = s.as_text_ascii();
    text::case(s, ascii, false)
}

pub(crate) fn text_chars(s: &Value) -> Value {
    text::chars(s.as_text())
}

pub(crate) fn text_codes(s: &Value) -> Value {
    text::codes(s.as_text())
}

pub(crate) fn text_of_codes(codes: &Value) -> Result<Value, String> {
    text::of_codes(codes.as_list())
}

#[inline]
pub(crate) fn int_of_text(s: &Value) -> Value {
    text::parse_int(s.as_text())
}

#[inline]
pub(crate) fn f64_of_text(s: &Value) -> Value {
    text::parse_f64(s.as_text())
}

pub(crate) fn text_of_f64(x: f64) -> Value {
    text::of_f64(x)
}

/// `Some(n)` of an arithmetic that gave `n`, or `None` of one that did not fit.
fn checked(r: Option<i64>) -> Value {
    match r {
        Some(n) => Value::variant(0, [Value::Int(n)]),
        None => Value::variant(1, []),
    }
}

pub(crate) fn int_add_checked(a: i64, b: i64) -> Value {
    checked(a.checked_add(b))
}

pub(crate) fn int_sub_checked(a: i64, b: i64) -> Value {
    checked(a.checked_sub(b))
}

pub(crate) fn int_mul_checked(a: i64, b: i64) -> Value {
    checked(a.checked_mul(b))
}

pub(crate) fn int_div_checked(a: i64, b: i64) -> Value {
    checked(a.checked_div(b))
}

pub(crate) fn int_rem_checked(a: i64, b: i64) -> Value {
    checked(a.checked_rem(b))
}

pub(crate) fn text_of_f64_fixed(x: f64, decimals: i64) -> Result<Value, String> {
    if !(0..=17).contains(&decimals) {
        return Err(format!(
            "text_of_f64_fixed needs 0 to 17 decimals, but got {decimals}"
        ));
    }
    if let Some(s) =
        text::decimal::fixed(x, decimals as usize, &mut text::decimal::Buffer::default())
    {
        return Ok(Value::Text(Text::new(s, true)));
    }
    // Only large magnitudes and non-finite values reach this path.
    let text = text::Formatted::new(format_args!("{:.*}", decimals as usize, x));
    Ok(Value::text(text.as_str()))
}

#[inline]
pub(crate) fn list_length(items: &Value) -> i64 {
    items.as_list().len() as i64
}

/// `list_slice`, which changes a list with one reference in place.
pub(crate) fn list_slice(items: Value, start: i64, end: i64) -> Result<Value, String> {
    let list = items.into_list();
    let (start, end) = slice_range(&list, start, end)?;
    Ok(Value::List(list.into_slice(start, end)))
}

/// `list_slice` of a list that the caller keeps.
pub(crate) fn list_part(items: &Value, start: i64, end: i64) -> Result<Value, String> {
    let list = items.as_list();
    let (start, end) = slice_range(list, start, end)?;
    Ok(Value::List(list.slice(start, end)))
}

/// The range of a `list_slice`, when it is inside `list`.
fn slice_range(list: &Items, start: i64, end: i64) -> Result<(usize, usize), String> {
    let len = list.len() as i64;
    if start < 0 || end < start || end > len {
        return Err(format!(
            "list_slice from {start} to {end} is outside the list (length {len})"
        ));
    }
    Ok((start as usize, end as usize))
}

/// `list_sort` of a list whose elements have type `elem`.
pub(crate) fn list_sort(ws: &Workspace, elem: &Ty, items: Value) -> Value {
    let mut list = items.into_list();
    sort(ws, elem, &mut list);
    Value::List(list)
}

/// `list_sort_by_keys` with keys of type `key`.
pub(crate) fn list_sort_by_keys(
    ws: &Workspace,
    key: &Ty,
    items: &Value,
    keys: &Value,
) -> Result<Value, String> {
    let (items, keys) = (items.as_list(), keys.as_list());
    if keys.len() != items.len() {
        return Err(format!(
            "list_sort_by_keys needs one key per item, but has {} keys for {} items",
            keys.len(),
            items.len()
        ));
    }
    let keys: Vec<Value> = keys.iter().collect();
    let mut order: Vec<usize> = (0..items.len()).collect();
    // Stable: items with equal keys keep their order.
    order.sort_by(|&a, &b| self::order(ws, key, &keys[a], &keys[b]));
    Ok(Value::List(
        order
            .into_iter()
            .map(|i| items.get(i).expect("the order holds positions in the list"))
            .collect(),
    ))
}

#[inline]
pub(crate) fn list_contains(items: &Value, item: &Value) -> bool {
    position(items.as_list(), item).is_some()
}

pub(crate) fn list_index_of(items: &Value, item: &Value) -> Value {
    match position(items.as_list(), item) {
        Some(i) => Value::variant(0, [Value::Int(i as i64)]),
        None => Value::variant(1, []),
    }
}

pub(crate) fn list_reverse(items: Value) -> Value {
    let mut list = items.into_list();
    list.reverse();
    Value::List(list)
}

pub(crate) fn list_insert(items: Value, index: i64, item: Value) -> Result<Value, String> {
    let mut list = items.into_list();
    // `index` may equal the length: the item goes at the end.
    let i = in_list(index, list.len() + 1).map_err(|_| {
        format!(
            "list_insert at {index} is outside the list (length {})",
            list.len()
        )
    })?;
    list.insert(i, item);
    Ok(Value::List(list))
}

pub(crate) fn list_remove(items: Value, index: i64) -> Result<Value, String> {
    let mut list = items.into_list();
    let i = in_list(index, list.len())?;
    list.remove(i);
    Ok(Value::List(list))
}

/// Leaves `value` where it is, for the end of the process to take its memory back.
pub(crate) fn leave(value: Value) -> i64 {
    std::mem::forget(value);
    0
}

/// Gives `list` up and returns an empty list, in the memory of the old one when nothing else
/// holds it (`Items::emptied`).
pub(crate) fn list_emptied(list: Value) -> Value {
    match list {
        Value::List(items) => Value::List(items.emptied()),
        other => panic!("a list was emptied, and it is {other:?}"),
    }
}

pub(crate) fn list_fill(value: Value, n: i64) -> Value {
    Value::List(Items::filled(
        &value,
        usize::try_from(n).expect("nonnegative fill length"),
    ))
}

/// The native runner can skip a private range allocation up to this many
/// elements. Larger ranges keep the original allocation and its error.
pub(crate) const MAX_PRIVATE_RANGE: i64 = 1 << 22;

pub(crate) fn range_length(start: i64, end: i64) -> Result<i64, String> {
    if end <= start {
        return Ok(0);
    }
    if let Some(len) = end.checked_sub(start)
        && len <= MAX_PRIVATE_RANGE
    {
        return Ok(len);
    }
    Ok(list_range(start, end)?.as_list().len() as i64)
}

pub(crate) fn list_range(start: i64, end: i64) -> Result<Value, String> {
    match Items::try_int_range(start, end) {
        Some(items) => Ok(Value::List(items)),
        None => Err(format!(
            "list_range from {start} to {end} needs more memory than there is"
        )),
    }
}

pub(crate) fn list_concat(first: Value, second: &Value) -> Value {
    let mut first = first.into_list();
    first.extend(second.as_list());
    Value::List(first)
}

pub(crate) fn json_parse(text: &Value) -> Value {
    json_value::parse(text.as_text())
}

pub(crate) fn json_text(v: &Value) -> Value {
    json_value::to_text(v)
}

pub(crate) fn map_empty() -> Value {
    Value::Map(Map::default())
}

#[inline]
pub(crate) fn map_size(map: &Value) -> i64 {
    map.as_map().len() as i64
}

pub(crate) fn map_get(map: &Value, key: &Value) -> Value {
    match map.as_map().value_of(key) {
        Some(v) => Value::variant(0, [v.clone()]),
        None => Value::variant(1, []),
    }
}

/// The address of the value of `key` in `map`, or 0 when the map does not have the key.
/// Machine code reads the value there while it holds the map and nothing writes it
/// (`Part::Entry`), and writes numbers there when the map has one reference
/// (`Op::EntrySet`).
pub(crate) fn map_find(map: &Value, key: &Value) -> i64 {
    entry_address(map.as_map().value_of(key))
}

/// `map_find`, which looks at entry `near` first (`tir::positions`).
pub(crate) fn map_find_near(map: &Value, key: &Value, near: i64) -> i64 {
    entry_address(map.as_map().value_near(near, key))
}

/// What a loop over the entries of `map` reads of each.
pub(crate) const LIST_KEYS: i64 = 0;
pub(crate) const LIST_VALUES: i64 = 1;

/// The map that a loop over the keys or the values of `map` reads (`tir::listed`): `map`
/// itself, or a copy of its entries when a removed key left a gap. A loop over the keys
/// must not keep the values alive when giving one up can be seen, as the end of a
/// connection is, so it gets a copy of the keys when the values may hold a handle. The
/// first value shows that: values of one type have one tag but for the cases of a union.
pub(crate) fn map_listed(map: &Value, what: i64) -> Value {
    let data = map.as_map();
    let values = what == LIST_VALUES;
    if data.is_dense() && (values || data.first().is_none_or(|(_, v)| holds_no_handle(v))) {
        return map.clone();
    }
    Value::Map(Map::from_data(data.listed(values)))
}

/// Whether no value of the type of `v` holds a handle, by its tag and those of its fields.
fn holds_no_handle(v: &Value) -> bool {
    let plain = |v: &Value| {
        matches!(
            v,
            Value::Unit
                | Value::Bool(_)
                | Value::Int(_)
                | Value::F64(_)
                | Value::Text(_)
                | Value::Bytes(_)
        )
    };
    match v {
        Value::Record(fields) => fields.iter().all(plain),
        v => plain(v),
    }
}

/// The address of the key or the value of the first entry of `map`, which `map_listed`
/// gave, or 0 when it is empty.
pub(crate) fn map_first(map: &Value, what: i64) -> i64 {
    let part = |(key, value)| if what == LIST_VALUES { value } else { key };
    entry_address(map.as_map().first().map(part))
}

fn entry_address(value: Option<&Value>) -> i64 {
    value.map_or(0, |v| std::ptr::from_ref(v) as i64)
}

pub(crate) fn map_has(map: &Value, key: &Value) -> bool {
    map.as_map().value_of(key).is_some()
}

/// `map_set`. A set right after a `map_get_or` that found the same key in the same map,
/// such as `map_set(m, k, map_get_or(m, k, 0) + 1)`, does not hash the key again
/// (`MapData::insert_noted`).
#[inline]
pub(crate) fn map_set(map: Value, key: Value, value: Value) -> Value {
    let mut map = map.into_map();
    map.make_mut().insert_noted(Key(key), value);
    Value::Map(map)
}

pub(crate) fn map_remove(map: Value, key: &Value) -> Value {
    let mut map = map.into_map();
    // One lookup when nothing else refers to the map; otherwise a missing key leaves the
    // map as it is, without a copy.
    map.remove_value(key);
    Value::Map(map)
}

/// The value for `key`, a copy with a reference added, or `default`. No `Option` is made.
/// The entry found is noted for a `map_set` of the same key (`MapData::value_noting`).
#[inline]
pub(crate) fn map_get_or(map: &Value, key: &Value, default: Value) -> Value {
    match map.as_map().value_noting(key) {
        Some(v) => v.clone(),
        None => default,
    }
}

/// `map_get_or`, which looks at entry `near` first (`tir::positions`).
pub(crate) fn map_get_or_near(map: &Value, key: &Value, default: Value, near: i64) -> Value {
    match map.as_map().value_near_noting(near, key) {
        Some(v) => v.clone(),
        None => default,
    }
}

pub(crate) fn map_keys(map: &Value) -> Value {
    Value::List(map.as_map().iter().map(|(k, _)| k.clone()).collect())
}

pub(crate) fn map_values(map: &Value) -> Value {
    Value::List(map.as_map().iter().map(|(_, v)| v.clone()).collect())
}

/// The prelude functions on numbers without effects. `call_extern` and the typed
/// interpreter both run them here.
pub(crate) fn number_builtin(b: tir::Builtin, args: &[&Value]) -> Result<Value, String> {
    let arg = args[0];
    Ok(match b {
        tir::Builtin::F64Round => Value::F64(arg.as_f64().round()),
        tir::Builtin::F64Floor => Value::F64(arg.as_f64().floor()),
        tir::Builtin::F64Ceil => Value::F64(arg.as_f64().ceil()),
        tir::Builtin::F64Abs => Value::F64(arg.as_f64().abs()),
        tir::Builtin::F64Sqrt => Value::F64(arg.as_f64().sqrt()),
        tir::Builtin::F64OfInt => Value::F64(arg.as_int() as f64),
        tir::Builtin::IntOfF64 => return text::int_of_f64(arg.as_f64()),
        tir::Builtin::Convert { to, .. } => Value::Int(int_wrap(to, arg.as_int())),
        tir::Builtin::Wrapping { kind, op } => {
            Value::Int(int_wrapping(kind, op, arg.as_int(), args[1].as_int()))
        }
    })
}

/// The limit of a task that has counted `steps`, past the `limit` it took from the run's
/// budget: takes chunks (`Effects::take_steps`) until the step is in it. `Err` with the
/// step limit error when the run has no more. A program runs without end only through a
/// backward jump or a call, so those are the only places that count a step;
/// `Machine::count_step` and the typed interpreter count, and call this past the limit.
#[cold]
#[inline(never)]
pub(crate) fn more_steps(
    steps: u64,
    mut limit: u64,
    host: &mut dyn Effects,
) -> Result<u64, String> {
    while steps > limit {
        limit += host.take_steps()?;
    }
    Ok(limit)
}

/// Charges `extra` additional steps (beyond the 1 base step of a call) before a bulk
/// kernel runs, refilling `limit` from `host` as needed. Leaves `*steps` unchanged if
/// the step limit is exceeded so all three execution modes report the same step count.
pub(crate) fn charge_steps(
    steps: &mut u64,
    limit: &mut u64,
    host: &mut dyn Effects,
    extra: u64,
) -> Result<(), String> {
    if extra == 0 {
        return Ok(());
    }
    while limit.saturating_sub(*steps) < extra {
        *limit += host.take_steps()?;
    }
    *steps += extra;
    Ok(())
}

/// Whether a call may start while `live` frames are running.
#[inline(always)]
pub(crate) fn check_nesting(live: usize) -> Result<(), String> {
    if live >= MAX_FRAMES {
        return Err(format!(
            "stack overflow: more than {MAX_FRAMES} nested calls"
        ));
    }
    Ok(())
}

/// A run-time error with a call stack of `total` frames, where `frame(0)` is the
/// innermost, and the lines of a spawn at the positions `spawns`, in order. A deep stack
/// keeps its innermost `TRAP_INNER_FRAMES` frames and its outermost `TRAP_OUTER_FRAMES`,
/// and the lines of a spawn among them.
pub(crate) fn shortened_trap(
    message: String,
    total: usize,
    frame: impl Fn(usize) -> (SymbolId, Span),
    spawns: impl IntoIterator<Item = usize>,
) -> Trap {
    let omitted = total.saturating_sub(TRAP_INNER_FRAMES + TRAP_OUTER_FRAMES);
    let kept = |p: usize| match p {
        _ if omitted == 0 || p < TRAP_INNER_FRAMES => Some(p),
        _ if p >= TRAP_INNER_FRAMES + omitted => Some(p - omitted),
        _ => None,
    };
    let frames = if omitted == 0 {
        (0..total).map(frame).collect()
    } else {
        (0..TRAP_INNER_FRAMES)
            .chain(total - TRAP_OUTER_FRAMES..total)
            .map(frame)
            .collect()
    };
    Trap {
        message,
        frames,
        omitted,
        spawns: spawns.into_iter().filter_map(kept).collect(),
        waiting: Waited::none(),
    }
}

/// Sorts `list`, whose elements have type `t`, by `order`. The sort is stable.
fn sort(ws: &Workspace, t: &Ty, list: &mut Items) {
    // A flat list sorts its words with the order `order` gives their values. Elements that
    // order as equal there are the same bits, so an unstable sort gives the same list.
    match (unnamed(ws, t), list.view_mut()) {
        (_, ViewMut::Values(items)) => items.sort_by(|a, b| order(ws, t, a, b)),
        (Ty::Int(IntKind::U64), ViewMut::Ints(words)) => items::sort_ints(words, true),
        (Ty::Int(_), ViewMut::Ints(words)) => items::sort_ints(words, false),
        (Ty::F64, ViewMut::F64s(words)) => words.sort_unstable_by(|x, y| f64_order(*x, *y)),
        (Ty::Bool, ViewMut::Bools(words)) => {
            let falses = words.iter().filter(|b| !**b).count();
            words[..falses].fill(false);
            words[falses..].fill(true);
        }
        _ => {
            let mut items: Vec<Value> = list.iter().collect();
            items.sort_by(|a, b| order(ws, t, a, b));
            *list = Items::from(items);
        }
    }
}

/// The type under the nominal types `t` names, if any.
fn unnamed<'a>(ws: &'a Workspace, mut t: &'a Ty) -> &'a Ty {
    while let Ty::Named(id, _) = t {
        match &ws.ifaces[*id as usize] {
            Some(Iface::Nominal { inner, .. }) => t = inner,
            _ => break,
        }
    }
    t
}

/// -inf up to inf, with -0.0 before 0.0, then every NaN whatever its sign.
fn f64_order(x: f64, y: f64) -> std::cmp::Ordering {
    x.is_nan().cmp(&y.is_nan()).then(x.total_cmp(&y))
}

/// The position of the first element of `list` equal to `item`. A flat list compares
/// words: integers by value, `F64` with `==` (a NaN equals nothing, `-0.0` equals `0.0`),
/// as `Value`'s equality does.
fn position(list: &Items, item: &Value) -> Option<usize> {
    match (list.view(), item) {
        (View::Values(items), item) => items.iter().position(|v| v == item),
        (View::Ints(words), Value::Int(n)) => words.iter().position(|w| w == n),
        (View::F64s(words), Value::F64(f)) => words.iter().position(|w| w == f),
        (View::Bools(words), Value::Bool(b)) => words.iter().position(|w| w == b),
        _ => list.iter().position(|v| v == *item),
    }
}

/// How two values of type `t` order. The checker allows `list_sort` only on `Bool`,
/// `Text`, `Bytes`, numbers, and nominal types over those.
fn order(ws: &Workspace, t: &Ty, a: &Value, b: &Value) -> std::cmp::Ordering {
    match t {
        Ty::Int(IntKind::U64) => (a.as_int() as u64).cmp(&(b.as_int() as u64)),
        Ty::Int(_) => a.as_int().cmp(&b.as_int()),
        Ty::F64 => f64_order(a.as_f64(), b.as_f64()),
        // UTF-8 byte order is code point order.
        Ty::Text => a.as_text().cmp(b.as_text()),
        Ty::Bytes => a.as_bytes().as_slice().cmp(b.as_bytes().as_slice()),
        Ty::Bool => a.as_bool().cmp(&b.as_bool()),
        Ty::Named(id, _) => match &ws.ifaces[*id as usize] {
            Some(Iface::Nominal { inner, .. }) => order(ws, inner, a, b),
            other => panic!("cannot order values of {other:?}; the checker should prevent this"),
        },
        other => panic!("cannot order values of {other:?}; the checker should prevent this"),
    }
}

/// The bytecode of `func`, from this run's table, or from the workspace on its first call.
fn chunk_of<'w>(
    chunks: &mut [Option<&'w Chunk>],
    ws: &'w Workspace,
    func: SymbolId,
) -> Option<&'w Chunk> {
    let slot = &mut chunks[func as usize];
    if slot.is_none() {
        *slot = ws.chunk_ref(func);
    }
    *slot
}

/// Whether `func` is a prelude function the runtime implements.
pub(crate) fn is_extern(ws: &Workspace, func: SymbolId) -> bool {
    matches!(&ws.ifaces[func as usize], Some(Iface::Function(sig)) if sig.is_extern)
}

fn list_index_error(index: i64, len: usize) -> String {
    format!("index {index} is outside the list (length {len})")
}

/// The position `index` in a list of `len` elements, or the error that stops the program.
fn in_list(index: i64, len: usize) -> Result<usize, String> {
    if index < 0 || index as u64 >= len as u64 {
        return Err(list_index_error(index, len));
    }
    Ok(index as usize)
}

/// What a call of the function value `f` runs: a prelude function that the runtime
/// implements, or the body of a named function or of a function value. `call_value`
/// and the typed interpreter decide it here.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ValueTarget {
    /// Called through `call_extern`, with no type arguments.
    Extern(SymbolId),
    Body(Callee),
}

pub(crate) fn value_target(ws: &Workspace, f: &Func) -> ValueTarget {
    match f.0.callee {
        Callee::Named(func) if is_extern(ws, func) => ValueTarget::Extern(func),
        callee => ValueTarget::Body(callee),
    }
}

/// `list_push`, and `Op::ListPush`: `list` with `item` at the end, changed in place when
/// nothing else refers to it. The typed interpreter and machine code use it too.
#[inline]
pub(crate) fn list_push(list: Value, item: Value) -> Value {
    let mut list = list.into_list();
    list.push(item);
    Value::List(list)
}

/// `list_set`, and `Op::ListSet`: `list` with `item` at `index`, changed in place when
/// nothing else refers to it, or the error that stops the program. The typed interpreter
/// and machine code use it too.
pub(crate) fn list_set(list: Value, index: i64, item: Value) -> Result<Value, String> {
    let mut list = list.into_list();
    let i = in_list(index, list.len())?;
    list.set(i, item);
    Ok(Value::List(list))
}

/// `Op::ListTakeAt`: the element of `list` at `index`, moved out, which leaves `Unit` in
/// its place. The list is copied first when something else refers to it. The typed
/// interpreter uses it too.
pub(crate) fn list_take_at(list: &mut Value, index: i64) -> Result<Value, String> {
    let Value::List(list) = list else {
        panic!("list_update of a value that is not a list; the checker should prevent this");
    };
    let i = in_list(index, list.len())?;
    Ok(list.take(i))
}

/// `Op::ListPutAt`: stores `value` in `list` at `index`, which `list_take_at` checked.
pub(crate) fn list_put_at(list: &mut Value, index: i64, value: Value) {
    let Value::List(list) = list else {
        panic!("list_update of a value that is not a list; the checker should prevent this");
    };
    list.put(index as usize, value);
}

/// `Op::MapTakeAt`: the value of `map` for `key`, moved out, which leaves `Unit` in its
/// place, or `default` when the key is new. The map is copied first when something else
/// refers to it. The typed interpreter uses it too. One hash and one probe sequence,
/// and the entry found is noted for `map_put_at`.
pub(crate) fn map_take_at(map: &mut Value, key: &Key, default: Value) -> Value {
    let Value::Map(map) = map else {
        panic!("map_update of a value that is not a map; the checker should prevent this");
    };
    match map.make_mut().value_mut(key) {
        Some(slot) => std::mem::replace(slot, Value::Unit),
        None => default,
    }
}

/// `Op::MapPutAt`: stores `value` for `key`; a new key goes last. A key that
/// `map_take_at` found is set in the entry it noted, with no hash; for a new key one
/// hash and one probe sequence find the slot for it (`MapData::insert_noted`).
pub(crate) fn map_put_at(map: &mut Value, key: Key, value: Value) {
    let Value::Map(map) = map else {
        panic!("map_update of a value that is not a map; the checker should prevent this");
    };
    map.make_mut().insert_noted(key, value);
}

/// `Op::Index`: the element of `list` at `index`, or the error that stops the program.
/// The typed interpreter uses it too.
#[inline(always)]
pub(crate) fn list_item(list: &Value, index: i64) -> Result<Value, String> {
    let items = match list {
        Value::List(items) => items,
        Value::Bytes(_) => return bytes_get(list, index).map(Value::Int),
        other => panic!("expected a List, found {other:?}; the checker should prevent this"),
    };
    let i = in_list(index, items.len())?;
    Ok(items.get(i).expect("in_list checked the index"))
}

/// `Op::Concat`: the text `a` followed by `b`. The typed interpreter uses it too.
pub fn concat(a: &Value, b: &Value) -> Value {
    let (Value::Text(x), Value::Text(y)) = (a, b) else {
        panic!("concatenation of {a:?} and {b:?}; the checker should prevent this");
    };
    Value::Text(Text::concat(x, y))
}

/// `Op::CompareText`: whether `a rel b` holds on two texts, or on two `Bytes`. UTF-8 byte
/// order is code point order. The typed interpreter uses it too.
pub(crate) fn compare_text(rel: Rel, a: &Value, b: &Value) -> bool {
    let (x, y) = match (a, b) {
        (Value::Bytes(x), Value::Bytes(y)) => (x.as_slice(), y.as_slice()),
        _ => (a.as_text().as_bytes(), b.as_text().as_bytes()),
    };
    match rel {
        Rel::Lt => x < y,
        Rel::Le => x <= y,
        Rel::Gt => x > y,
        Rel::Ge => x >= y,
        Rel::Eq => x == y,
        Rel::Ne => x != y,
    }
}

/// Whether `v` is a value of type `t`.
fn has_type(ws: &Workspace, v: &Value, t: &Ty, depth: usize) -> bool {
    if depth > 256 {
        return false;
    }
    let each = |vals: &[Value], tys: &[Ty], args: &[Ty]| {
        vals.len() == tys.len()
            && vals
                .iter()
                .zip(tys)
                .all(|(v, t)| has_type(ws, v, &subst(t, args), depth + 1))
    };
    match (t, v) {
        (Ty::Error | Ty::Param(_), _) => true,
        (Ty::Unit, Value::Unit) | (Ty::Bool, Value::Bool(_)) | (Ty::Text, Value::Text(_)) => true,
        (Ty::Bytes, Value::Bytes(_)) | (Ty::F64, Value::F64(_)) => true,
        (Ty::Int(k), Value::Int(i)) => match k {
            IntKind::I64 | IntKind::U64 => true,
            IntKind::I32 => i32::try_from(*i).is_ok(),
            IntKind::U8 => u8::try_from(*i).is_ok(),
            IntKind::U32 => u32::try_from(*i).is_ok(),
        },
        (Ty::Option(x), Value::Variant(0, Some(vals))) => each(vals, std::slice::from_ref(x), &[]),
        (Ty::Option(_), Value::Variant(1, None)) => true,
        (Ty::Result(a, _), Value::Variant(0, Some(vals))) => {
            each(vals, std::slice::from_ref(a), &[])
        }
        (Ty::Result(_, b), Value::Variant(1, Some(vals))) => {
            each(vals, std::slice::from_ref(b), &[])
        }
        // A function value from outside the program is never accepted; no effect
        // returns one.
        (Ty::Fn(_), Value::Func(_)) => false,
        // Nor a task, which only a `spawn` makes.
        // A listener or a connection comes from the network functions, or from a trace
        // that names one.
        (Ty::Listener, Value::Handle(h)) => h
            .get::<crate::net::Socket>()
            .is_some_and(|s| s.kind() == crate::net::Kind::Listener),
        (Ty::Conn, Value::Handle(h)) => h
            .get::<crate::net::Socket>()
            .is_some_and(|s| s.kind() == crate::net::Kind::Conn),
        (Ty::UdpSocket, Value::Handle(h)) => h
            .get::<crate::net::Socket>()
            .is_some_and(|s| s.kind() == crate::net::Kind::Udp),
        (Ty::List(t), Value::List(items)) => items.iter().all(|v| has_type(ws, &v, t, depth + 1)),
        (Ty::Map(k, t), Value::Map(m)) => m
            .iter()
            .all(|(key, v)| has_type(ws, key, k, depth + 1) && has_type(ws, v, t, depth + 1)),
        (Ty::Named(id, args), v) => match (&ws.ifaces[*id as usize], v) {
            (Some(Iface::Nominal { range: Some(r), .. }), Value::Int(n)) => {
                (r.lo..=r.hi).contains(n)
            }
            (Some(Iface::Nominal { inner, .. }), v) => has_type(ws, v, inner, depth + 1),
            (Some(Iface::Record { fields, .. }), Value::Record(vals)) => {
                let tys: Vec<Ty> = fields.iter().map(|(_, t)| t.clone()).collect();
                each(vals, &tys, args)
            }
            (Some(Iface::Union { variants, .. }), Value::Variant(tag, vals)) => variants
                .get(*tag as usize)
                .is_some_and(|(_, tys)| each(vals.as_deref().unwrap_or(&[]), tys, args)),
            _ => false,
        },
        _ => false,
    }
}

/// `MakeRecord`: a record of `fields`, in declaration order.
#[inline(always)]
pub fn make_record<I>(fields: I) -> Value
where
    I: IntoIterator<Item = Value>,
    I::IntoIter: ExactSizeIterator,
{
    Value::Record(Fields::from_exact(fields))
}

/// `Field` and `FieldLocal`: a copy of field `index` of `record`.
#[inline(always)]
pub fn field(record: &Value, index: u16) -> Value {
    match record {
        Value::Record(fields) => fields[index as usize].clone(),
        other => panic!("field of {other:?}; the checker should prevent this"),
    }
}

/// `TakeField`: field `index` of `record`, moved out when nothing else refers to the
/// record, which leaves `Unit` in the field; else a copy.
#[inline(always)]
pub fn take_field(record: &mut Value, index: u16) -> Value {
    match record {
        Value::Record(fields) => match fields.get_mut() {
            Some(values) => std::mem::replace(&mut values[index as usize], Value::Unit),
            None => fields[index as usize].clone(),
        },
        other => panic!("field of {other:?}; the checker should prevent this"),
    }
}

/// `UpdateRecord`: `base` with each of `values` written at its field in `positions`.
/// The record changes in place when nothing else refers to it; else a copy changes.
#[inline]
pub fn update_record(base: Value, values: impl Iterator<Item = Value>, positions: &[u16]) -> Value {
    let Value::Record(mut fields) = base else {
        panic!("record update of {base:?}; the checker should prevent this");
    };
    if fields.get_mut().is_none() {
        // Shared: change a copy.
        fields = Fields::from_exact(fields.iter().cloned());
    }
    let slots = fields.get_mut().expect("a new copy has one reference");
    for (value, &pos) in values.zip(positions.iter()) {
        slots[pos as usize] = value;
    }
    Value::Record(fields)
}

/// `MakeVariant`: the case `tag` with `values`. A case without values allocates
/// nothing.
#[inline(always)]
pub fn make_variant<I>(tag: u16, values: I) -> Value
where
    I: IntoIterator<Item = Value>,
    I::IntoIter: ExactSizeIterator,
{
    Value::variant(tag, values)
}

/// `TagIs`, `TagIsLocal`, and `JumpUnlessTag`: whether `v` is the case `tag`.
#[inline(always)]
pub fn tag_is(v: &Value, tag: u16) -> bool {
    matches!(v, Value::Variant(t, _) if *t == tag)
}

/// `Payload` and `PayloadLocal`: a copy of value `index` of the case `v`.
#[inline(always)]
pub fn payload(v: &Value, index: u16) -> Value {
    match v {
        Value::Variant(_, Some(values)) => values[index as usize].clone(),
        other => panic!("payload of {other:?}; the checker should prevent this"),
    }
}

/// `Eq` and `Ne`: whether `a rel b` holds by `Value`'s `==`. `rel` is `Eq` or `Ne`.
#[inline(always)]
pub fn values_hold(rel: Rel, a: &Value, b: &Value) -> bool {
    match rel {
        Rel::Eq => a == b,
        Rel::Ne => a != b,
        _ => unreachable!("only numbers and text are ordered"),
    }
}

/// `ErrMade`: the `Err` `err` was made at `at`, so the run's last `Err` path starts
/// again there.
pub fn err_made(path: &mut Option<ErrorPath>, err: &Value, at: (SymbolId, Span)) {
    *path = Some(ErrorPath {
        value: err.clone(),
        made: Some(at),
        passed: Vec::new(),
        omitted: 0,
    });
}

/// `ErrPassed`: a `?` at `at` returns the `Err` `err`. An `Err` that is not the run's
/// last one, such as one a prelude function written in Rust made, starts a path with no
/// `made` position.
pub fn err_passed(path: &mut Option<ErrorPath>, err: &Value, at: (SymbolId, Span)) {
    match path {
        Some(p) if p.is_for(err) => p.pass(at),
        slot => {
            *slot = Some(ErrorPath {
                value: err.clone(),
                made: None,
                passed: vec![at],
                omitted: 0,
            });
        }
    }
}

/// The function of a frame and the span of the instruction it ran last.
fn at(f: &Frame) -> (SymbolId, Span) {
    at_pc(f.chunk, f.pc)
}

/// The function of `chunk` and the span of the instruction before `pc`.
fn at_pc(chunk: &Chunk, pc: usize) -> (SymbolId, Span) {
    let i = pc
        .saturating_sub(1)
        .min(chunk.spans.len().saturating_sub(1));
    (
        chunk.symbol,
        chunk.spans.get(i).copied().unwrap_or_default(),
    )
}

/// The error `message` at the current frame `cur`, whose callers are `frames`, outermost
/// first. When the error is a task's at a `wait`, `inner` is the task's call stack, which
/// comes first, with its message.
fn trap(message: String, inner: Option<&Trap>, cur: &Frame, frames: &[Frame]) -> Trap {
    let (before, message) = match inner {
        Some(t) => (t.total(), t.message.clone()),
        None => (0, message),
    };
    let n = frames.len();
    let total = before + 1 + n;
    let spawns = inner.into_iter().flat_map(Trap::spawn_lines);
    let frame = |i: usize| match (i.checked_sub(before), inner) {
        (None, Some(t)) => t.frame(i),
        (Some(0), _) => at(cur),
        (Some(j), _) => at(&frames[n - j]),
        (None, None) => unreachable!("no frame comes before the current one"),
    };
    shortened_trap(message, total, frame, spawns)
}

/// The trap of a stop of machine code.
#[allow(dead_code)]
pub(crate) fn trap_of_machine(s: native::Stopped) -> Trap {
    machine_stop(s).trap()
}

/// How machine code stopped, with the frames `shortened_trap` reports: the innermost
/// `TRAP_INNER_FRAMES` and the outermost `TRAP_OUTER_FRAMES`.
fn machine_stop(s: native::Stopped) -> tir::run::Stop {
    let n = s.count;
    let first = n.min(TRAP_INNER_FRAMES);
    let last = n.saturating_sub(TRAP_OUTER_FRAMES).max(first);
    let mut frames: Vec<(SymbolId, Span)> = (0..first).map(|i| s.frame(i)).collect();
    frames.extend((last..n).map(|i| s.frame(i)));
    tir::run::Stop {
        message: s.message,
        frames,
        hidden: last - first,
        spawns: s.spawns,
    }
}

/// The machine code for a call that starts at `start`, with a stack large enough for it,
/// or `None` when the call runs in the typed interpreter: the mode is not `typed`, or the
/// graph has no machine code. The workspace keeps the code.
fn machine_code<'s>(
    ws: &Workspace,
    machine: bool,
    stack: &'s mut native::RunStack,
    start: &tir::Start,
) -> Option<(native::EntryCode, &'s mut native::Stack)> {
    if !machine {
        return None;
    }
    let code = ws.machine_code(start)?;
    let stack = stack.get(code.stack_size())?;
    Some((code, stack))
}

/// Runs `entry` with `args`. The workspace must have no errors.
pub fn run(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    host: &mut dyn Host,
    limits: Limits,
) -> Result<Value, Trap> {
    run_with_error_path(ws, entry, args, host, limits).0
}

/// Like `run`, and also returns what the run counted.
pub fn run_with_stats(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    host: &mut dyn Host,
    limits: Limits,
) -> (Result<Value, Trap>, Stats) {
    let (result, stats, _) = run_all(ws, entry, args, host, limits);
    (result, stats)
}

/// Like `run`, and also returns the last `Err` the run made, when it made one.
pub fn run_with_error_path(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    host: &mut dyn Host,
    limits: Limits,
) -> (Result<Value, Trap>, Option<ErrorPath>) {
    let (result, _, path) = run_all(ws, entry, args, host, limits);
    (result, path)
}

/// What the entry's machine counted. The steps are the run's (`Run::counted`).
fn stats_of(m: &Machine) -> Stats {
    let typed = m.typed.as_deref();
    Stats {
        steps: 0,
        typed_entries: typed.map_or(0, |t| t.entries + t.interpreter.entries),
        machine_entries: typed.map_or(0, |t| t.machine_entries),
        owned_entries: typed.map_or(0, |t| t.owned_entries),
        owned_machine_entries: typed.map_or(0, |t| t.owned_machine_entries),
        entry_typed: typed.is_some(),
    }
}

/// Runs `entry` with `args`, on one thread or, when `limits.tasks` is above 1, on up to
/// that many: the result, what the run counted, and the last `Err` of the entry's task.
fn run_all(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    host: &mut dyn Host,
    limits: Limits,
) -> (Result<Value, Trap>, Stats, Option<ErrorPath>) {
    struct RestoreTerminal<'r, 'h>(&'r Run<'h>);
    impl Drop for RestoreTerminal<'_, '_> {
        fn drop(&mut self) {
            self.0.host(|h| h.restore_terminal());
        }
    }
    let tasks = limits.tasks;
    let mut run = Run::new(host, limits.max_steps, tasks).with_stack_runs();
    if can_call_c(ws, entry) {
        run = run.without_slices();
    }
    if ws.audits_proofs() {
        run = run.judged_by(Box::new(|trap| crate::stops::audit::judge(ws, trap)));
    }
    let _restore_terminal = RestoreTerminal(&run);
    let timeout_ms = run.timeout_ms();
    let (mut result, mut stats, path) = if let Some(ms) = timeout_ms {
        struct WatchdogGuard<'a> {
            done: &'a std::sync::Mutex<bool>,
            wake: &'a std::sync::Condvar,
        }
        impl Drop for WatchdogGuard<'_> {
            fn drop(&mut self) {
                *crate::channel::lock(self.done) = true;
                self.wake.notify_all();
            }
        }
        let done = std::sync::Mutex::new(false);
        let wake = std::sync::Condvar::new();
        std::thread::scope(|s| {
            let run_ref = &run;
            let done_ref = &done;
            let wake_ref = &wake;
            let _watchdog = s.spawn(move || {
                let mut g = crate::channel::lock(done_ref);
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
                while !*g {
                    let now = std::time::Instant::now();
                    if now >= deadline {
                        run_ref.stop_timeout();
                        return;
                    }
                    let (ng, _) = wake_ref
                        .wait_timeout(g, deadline.saturating_duration_since(now))
                        .unwrap_or_else(|e| e.into_inner());
                    g = ng;
                }
            });
            // Guard notifies the watchdog on both normal return and panic unwind.
            let _notify_on_exit = WatchdogGuard {
                done: &done,
                wake: &wake,
            };
            if tasks > 1 {
                run_on_threads(ws, entry, args, &run, limits)
            } else {
                run_alone(ws, entry, args, &run, limits)
            }
        })
    } else if tasks > 1 {
        run_on_threads(ws, entry, args, &run, limits)
    } else {
        run_alone(ws, entry, args, &run, limits)
    };
    if run.timed_out()
        && let Some(ms) = timeout_ms
    {
        run.host(|h| h.timed_out());
        let msg = format!("run timed out after {ms} ms");
        result = Err(match result {
            Err(mut trap) => {
                trap.message = msg;
                trap
            }
            Ok(_) => Trap {
                message: msg,
                frames: Vec::new(),
                omitted: 0,
                spawns: Vec::new(),
                waiting: Waited::Tasks(Vec::new()),
            },
        });
    }
    stats.steps = run.counted();
    // A host that records gets how the tasks stood when the run did not end well.
    if !ended_well(ws, entry, &result)
        && let Some(stop) = run.take_stop(result.is_err())
    {
        run.host(|h| h.stopped(stop));
    }
    (result, stats, path)
}

/// `run_all` on one thread, the one that called the run, as a pool of one: a `spawn` puts
/// its job on the queue, and a `wait` for a job that has not started runs it nested, as on
/// more threads. When the entry's call returns, the jobs left on the queue run, the oldest
/// first, and with them the jobs they spawn (`Here::next_queued`), until none is left or
/// the run stops. The result is the entry's, unless a job made the run stop: then it is
/// that job's error. The host finishes after every task ran. One `Here` serves the run
/// while no task waits, so its queue takes no lock, and no stack run is needed.
///
/// The entry and the jobs left when it returned run on this thread's stack, the home run
/// (`StackRun::home`). When a task must wait in a channel operation, or in a `wait` for a
/// task that does, the home run's first wait starts a stack run that runs the queue
/// (`Run::start_scheduler`), as a thread of the pool does, and from then on the home run
/// is suspended and resumed as any stack run. When what it runs ends, it hands the thread
/// back to that stack run (`Run::hand_over`), which runs the queue to its end. On one
/// thread this is one order fixed by the program: work made ready goes to the end of the
/// queue of ready work, which runs first in, first out, before the jobs not started.
fn run_alone(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    run: &Run,
    limits: Limits,
) -> (Result<Value, Trap>, Stats, Option<ErrorPath>) {
    let native = limits.native;
    let home = tasks::StackRun::home();
    let serve_all = || serve_run(ws, native, run, true, 0);
    let mut here = run.root_alone(&home, &serve_all);
    // A panic on this stack while other stack runs wait would end frames they borrow:
    // the run stops and its stack runs end first.
    let ran = catch_unwind(AssertUnwindSafe(|| {
        let (mut result, stats, path) = match run_entry(ws, entry, args, run, &mut here, limits) {
            Ok(r) => r,
            Err(trap) => return (Err(trap), Stats::default(), None),
        };
        if let (Some(waited), Err(trap)) = (here.waited(), &result) {
            add_waiting(run, waited, trap.clone());
        }
        // The job the entry spawned last waits in the `Here`, which lives until after the
        // stack run that runs the queue ends (`hand_over`): it goes on the queue now.
        here.publish_next();
        let queued = match run.switched() {
            true => Ok(()),
            false if run.counts() => run_queued_alone::<true>(ws, native, run, &mut here),
            false => run_queued_alone::<false>(ws, native, run, &mut here),
        };
        if let Err(trap) = queued {
            result = Err(trap);
        }
        (result, stats, path)
    }));
    let (result, stats, path) = match ran {
        Ok(r) => r,
        Err(payload) => {
            run.stop_by(ROOT);
            run.hand_over(&home);
            drop(here);
            resume_unwind(payload);
        }
    };
    run.hand_over(&home);
    drop(here);
    drop(home);
    (end_run(ws, run, result, None), stats, path)
}

/// How a run of an entry ended: the result, what the machine counted, and the last `Err`
/// of the entry's task.
type EntryEnd = (Result<Value, Trap>, Stats, Option<ErrorPath>);

/// Runs the entry's call in the task of `here` and tells the run how it ended
/// (`Run::entry_returned`): the result, what the machine counted, and the last `Err` of
/// the entry's task. `Err` when the call cannot start. In a run that counts each task's
/// own steps the task runs with `tasks::Counted`, chosen here once.
fn run_entry(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    run: &Run,
    here: &mut Here,
    limits: Limits,
) -> Result<EntryEnd, Trap> {
    let call = |fx: &mut dyn Effects| {
        let mut m = Machine::new(ws, entry, args, fx, limits)?;
        m.finish = false;
        let result = m.run();
        Ok((result, stats_of(&m), m.error_path.take()))
    };
    let r = match run.counts() {
        false => call(here)?,
        true => {
            let mut counted = tasks::Counted::entry(here);
            let r = call(&mut counted)?;
            counted.entry_left(r.0.as_ref().err().map(|t| t.message.as_str()));
            r
        }
    };
    run.entry_returned(ended_well(ws, entry, &r.0));
    Ok(r)
}

/// Keeps the task that waited when every task waited, `waited`, with `trap`, its call
/// stack, for the run's error.
/// Whether the call of `entry` ended well: it returned, and, when it returns a `Result`,
/// returned `Ok`. A run-time error or a returned `Err` is the run's error even when the
/// run then stops tasks that wait on the network (`Run::entry_returned`). An entry that
/// is a line of an example or a law has an id past the definitions and returns no
/// `Result`.
fn ended_well(ws: &Workspace, entry: SymbolId, result: &Result<Value, Trap>) -> bool {
    let returns_result = matches!(
        ws.ifaces.get(entry as usize),
        Some(Some(Iface::Function(sig))) if matches!(sig.ret, Ty::Result(..))
    );
    match result {
        Err(_) => false,
        Ok(Value::Variant(1, _)) if returns_result => false,
        Ok(_) => true,
    }
}

fn add_waiting(run: &Run, waited: (tasks::TaskId, Waits), trap: Trap) {
    let (task, waits) = waited;
    run.add_waiting(Waiting { task, waits, trap });
}

/// The end of a run after every task ran or the run stopped, on any thread count: a
/// panic of a task (or `lost`, one of a thread of the pool) is raised again; when every
/// task waited, the error lists them; else the error of a task that made the run stop,
/// if any, replaces `result`, which is the entry's. The host finishes when the run ended
/// normally.
fn end_run(
    ws: &Workspace,
    run: &Run,
    result: Result<Value, Trap>,
    lost: Option<Box<dyn std::any::Any + Send>>,
) -> Result<Value, Trap> {
    crate::loan::finish();
    let mut result = end_of(ws, run, result, lost);
    // A replay that follows a stop and stopped with lines of its trace not matched.
    if !run.over()
        && let Err(t) = &mut result
        && let Some(diverged) = run.host(|h| h.lines_unused())
    {
        t.message = format!("{diverged}: {}", t.message);
    }
    result
}

/// `end_run`, but for the lines of a trace that a replay did not match.
fn end_of(
    ws: &Workspace,
    run: &Run,
    mut result: Result<Value, Trap>,
    lost: Option<Box<dyn std::any::Any + Send>>,
) -> Result<Value, Trap> {
    let (owner, trap, panic) = run.take_cause();
    // Every task ended. A socket a cycle of values still holds is closed: none outlives
    // the run. The jobs a stop left go with their arguments, and any remaining unreachable
    // channel/task cycles are collected.
    run.close_sockets();
    run.drop_jobs_left();
    run.collect_cycles_at_end();
    if let Some(payload) = panic.or(lost) {
        resume_unwind(payload);
    }
    if run.audits() {
        end_audit(run, result.as_ref().err().into_iter().chain(&trap));
    }
    // A replay that came to the place where the recorded run stopped at its step limit
    // ends with the recorded error, wherever its own tasks were then. Its own step
    // limit, when it came first, stands.
    let mut stopped = Vec::new();
    let mut frames_of = |task: &tasks::TaskId| {
        stopped = run.take_waiting();
        let at = stopped.iter().find(|w| w.task == *task)?;
        Some(crate::report::trace(ws, &at.trap))
    };
    if !run.over()
        && let Some(recorded) = run.host(|h| h.recorded_stop(run.counted(), &mut frames_of))
    {
        run.take_waiting();
        return Err(match recorded {
            Ok(recorded) => Trap {
                omitted: recorded.frames_omitted,
                waiting: Waited::Recorded(Box::new(recorded.frames)),
                ..no_frames(recorded.message)
            },
            Err(diverged) => no_frames(diverged),
        });
    }
    // A task that the record of the stop lists did not come to its place and ended, or
    // waits for good elsewhere: the program no longer does what the recorded run did.
    if !run.over()
        && let Some((task, place)) = run.host(|h| h.missed())
    {
        let waiting = run.take_waiting();
        let who = match task.is_root() {
            true => "the entry".to_string(),
            false => format!("task {task}"),
        };
        let did = match waiting.iter().find(|w| w.task == task) {
            Some(w) if matches!(w.waits, Waits::Past) => {
                "counted the steps of the recorded task first".to_string()
            }
            Some(w) => format!("waits in {}", w.waits.name()),
            None => "ended".to_string(),
        };
        return Err(no_frames(match place {
            crate::host::Missed::Call(call) => format!(
                "replay diverged: the recorded run stopped while {who} waited in {call}, but \
                 in the replay it {did} and did not come to that call"
            ),
            crate::host::Missed::Steps(steps) => format!(
                "replay diverged: the recorded run stopped {who} after {steps} steps of its \
                 code, but in the replay it {did} and did not count that many"
            ),
        }));
    }
    for (ended, on_the_network, in_calls) in [
        (run.stranded(), tasks::STRANDED, tasks::STRANDED_IN_CALLS),
        (
            run.trace_ended(),
            tasks::TRACE_ENDED,
            tasks::TRACE_ENDED_IN_CALLS,
        ),
    ] {
        if ended {
            let waiting = run.take_waiting();
            // In a replay the tasks may wait in other calls that have no line left.
            let message = match waiting.iter().all(|w| matches!(w.waits, Waits::Net(_))) {
                true => on_the_network,
                false => in_calls,
            };
            return Err(Trap {
                waiting: waiting.into(),
                ..no_frames(message.into())
            });
        }
    }
    if run.deadlocked() {
        let waiting = run.take_waiting();
        return Err(match run.host(|h| h.every_task_waits()) {
            Some(diverged) => no_frames(diverged),
            None => Trap {
                waiting: waiting.into(),
                ..no_frames(tasks::EVERY_TASK_WAITS.into())
            },
        });
    }
    if let (Some(owner), Some(trap)) = (owner, trap)
        && owner != ROOT
    {
        result = Err(trap);
    }
    if result.is_ok()
        && let Err(message) = run.host(|h| h.finish())
    {
        result = Err(no_frames(message));
    }
    // A call that diverged from the trace is the run's error, also when another task
    // stopped the run first because it found the host ended.
    if let Some(message) = run.host(|h| h.diverged_at_a_call())
        && result.as_ref().err().is_none_or(|t| t.message != message)
    {
        result = Err(no_frames(message));
    }
    if run.over()
        && let Err(t) = &mut result
    {
        // A replay that needs more steps than its recorded run counted to its limit.
        match run.host(|h| h.out_of_steps()) {
            Some(message) => t.message = message,
            None if run.started() => t.message.push_str(STEPS_ON_THREADS),
            None => {}
        }
    }
    result
}

/// The end of a run that audits proofs (plan 097): judges `traps`, the run-time errors
/// of the entry and of the task that made the run stop, and panics when one of them, or
/// the error of a task before, started at a proved site: a defect of Rift.
#[cold]
fn end_audit<'t>(run: &Run, traps: impl Iterator<Item = &'t Trap>) {
    for t in traps {
        run.audit(t);
    }
    if let Some(report) = run.take_defect() {
        panic!("{report}");
    }
}

/// Runs the jobs on the queue of `here`, the one `Here` of a run on one thread, the oldest
/// first, until none is left or a task waited (`Run::switched`): from then on the stack
/// run that runs the queue runs the rest (`Run::hand_over`). `Err` with the error of the
/// job that made the run stop; the jobs left on the queue are dropped with `here`. With
/// `COUNTS` the run counts each task's own steps (`Run::counts`).
fn run_queued_alone<const COUNTS: bool>(
    ws: &Workspace,
    native: Native,
    run: &Run,
    here: &mut Here,
) -> Result<(), Trap> {
    while !run.stopping()
        && !run.switched()
        && let Some(task) = here.next_queued()
    {
        let Some(job) = here.take_job(&task) else {
            continue;
        };
        let task = run.finishes(task);
        let ran = match COUNTS {
            false => run_job(ws, native, here, job),
            true => {
                let mut counted = tasks::Counted::new(here);
                let ran = run_job(ws, native, &mut counted, job);
                counted.ran(&task, &ran);
                ran
            }
        };
        match ran {
            Ran::Done(v) => here.finished(&task, Outcome::Done(v)),
            Ran::Failed(trap) => here.finished(&task, Outcome::Failed(trap)),
            Ran::Cancelled => here.finished(&task, Outcome::Cancelled),
            Ran::Stopped(trap) => match here.waited() {
                Some(waited) => add_waiting(run, waited, *trap),
                // The run stopped the tasks that waited on the network after the entry
                // returned: the entry's result stands.
                None if run.strand_stopped() => {}
                None => return Err(*trap),
            },
        }
    }
    Ok(())
}

/// The stack of a thread of a run's pool, as much as a thread of the checker has
/// (`par::STACK_BYTES`).
const POOL_STACK: usize = 16 << 20;

/// Added to the step limit error of a run on more than one thread: where the run stopped
/// depends on how the threads ran.
const STEPS_ON_THREADS: &str = " (on more than one thread the run stops where a task found no steps left; `--tasks 1` gives the exact place)";

/// `run_all` on more than one thread. The entry's task starts on this thread, on a stack
/// run like each job when the run has them (`Run::stack_runs`), so that a `wait` of the
/// entry leaves this thread to other work too and the entry's task may end on another
/// thread. The other threads of the pool run the jobs on the queue. Each starts when there
/// is work for it and no other sleeps, from the first `spawn` on (`Run::starts_threads`).
/// This thread then runs work too, until every task the run spawned ran, or, when the run
/// stops (the step limit, a panic, an ended host), until no thread runs work and no stack
/// run is left; the threads are joined before it returns. The result is the entry's, unless a task on
/// another thread made the run stop: then it is that task's error, or its panic, raised
/// here again. The host finishes after every task ran.
fn run_on_threads(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    run: &Run,
    limits: Limits,
) -> (Result<Value, Trap>, Stats, Option<ErrorPath>) {
    let native = limits.native;
    let mut lost = None;
    // From the first thread's start until the threads are joined.
    let threaded = crate::loan::Threaded::default();
    let root = std::thread::scope(|scope| {
        let threads = Mutex::new(Vec::new());
        let start = |me: usize| {
            threaded.start();
            let thread = std::thread::Builder::new()
                .name("rift-task".into())
                .stack_size(POOL_STACK)
                .spawn_scoped(scope, move || serve_run(ws, native, run, false, me));
            let made = thread.is_ok();
            (threads.lock().unwrap_or_else(PoisonError::into_inner)).extend(thread);
            made
        };
        // SAFETY: `starts` is dropped below, before `threads` and `start`, and the rest of
        // what `start` borrows lives longer.
        let starts = unsafe { run.starts_threads(&start) };
        let root = Mutex::new(None);
        let entry_task = |leave: Option<Leave>| {
            let r = catch_unwind(AssertUnwindSafe(|| {
                let mut here = run.root_with(true);
                here.on_stack_run(leave);
                let r = match run_entry(ws, entry, args, run, &mut here, limits) {
                    Ok(r) => r,
                    Err(trap) => return (Err(trap), Stats::default(), None),
                };
                if let (Some(waited), Err(trap)) = (here.waited(), &r.0) {
                    add_waiting(run, waited, trap.clone());
                }
                r
            }));
            // A run-time error of the entry's call does not stop the run: each job spawned
            // runs to its end, and then the run reports the entry's error, or the step
            // limit error when a task went over. A panic stops the run.
            if r.is_err() {
                run.stop_by(ROOT);
            }
            *root.lock().unwrap_or_else(PoisonError::into_inner) = Some(r);
        };
        {
            let _abort = abort_on_panic();
            if run.stack_runs() {
                run.begin_work();
                // SAFETY: the entry's task borrows `ws`, `run`, `args`'s caller, `start`,
                // and `root`, which live until `serve` below returned, which is when no
                // stack run is live (`Run::next_work`); `_abort` keeps a panic from
                // ending them sooner.
                unsafe { run.start(Box::new(entry_task), 0) };
                run.work_ended(0);
            } else {
                entry_task(None);
            }
            serve_run(ws, native, run, true, 0);
        }
        let root = (root.into_inner().unwrap_or_else(PoisonError::into_inner))
            .expect("the entry's task ended before every stack run did");
        run.close();
        // No thread starts from here on.
        drop(starts);
        // Joined here, not only by the scope, so that each thread has ended, its
        // thread-locals freed, when the run returns.
        let threads = std::mem::take(&mut *threads.lock().unwrap_or_else(PoisonError::into_inner));
        for t in threads {
            if let Err(payload) = t.join() {
                lost.get_or_insert(payload);
            }
        }
        root
    });
    let (result, stats, path) = match root {
        Ok(r) => r,
        Err(payload) => resume_unwind(payload),
    };
    (end_run(ws, run, result, lost), stats, path)
}

/// Runs the work this thread, thread `me` of the pool, takes from the queues
/// (`Run::next_work`): jobs, each on a stack run of its own when the run has them
/// (`Run::stack_runs`), and the stack runs that a finished task, a channel operation, or
/// a stop woke. Until the pool closes, or, with `until_done` (the thread that called the
/// run, thread 0), until no work and no stack run is left. With `COUNTS` the run counts
/// each task's own steps (`Run::counts`).
///
/// Not inlined: the two forms would become one function in `serve_run`, and the loop of
/// the form that does not count would no longer be the code it was before a run could
/// count (the ring of the channels benchmark ran 0.15% more instructions).
#[inline(never)]
fn serve<const COUNTS: bool>(
    ws: &Workspace,
    native: Native,
    run: &Run,
    until_done: bool,
    me: usize,
) {
    let _abort = abort_on_panic();
    let mut next = run.next_work(me, until_done);
    while let Some(work) = next {
        match work {
            Work::Job(task) if run.stack_runs() => {
                let body =
                    Box::new(move |leave| run_queued::<COUNTS>(ws, native, run, task, leave));
                // SAFETY: the body borrows `ws` and `run`, which the caller of
                // `run_on_threads` holds until it returns; it returns after this loop
                // ended on its thread with `until_done`, which is when no stack run is
                // live (`Run::next_work`), and `_abort` keeps a panic from ending it
                // sooner.
                unsafe { run.start(body, me) };
            }
            Work::Job(task) => run_queued::<COUNTS>(ws, native, run, task, None),
            Work::Resume(stack_run) => run.resume(stack_run, me),
        }
        next = run.end_and_next_work(me, until_done);
    }
}

/// `serve` for `run`, which says once whether it counts each task's own steps.
fn serve_run(ws: &Workspace, native: Native, run: &Run, until_done: bool, me: usize) {
    match run.counts() {
        true => serve::<true>(ws, native, run, until_done, me),
        false => serve::<false>(ws, native, run, until_done, me),
    }
    crate::loan::finish();
}

/// Stops the process when a panic unwinds past the value this returns, which a thread
/// holds while stack runs may borrow from its frames (`Run::start`): ending those frames
/// while a stack run lives would leave it with dangling borrows. Each stack run, each job,
/// and each runtime function catches its own panics, so this guards against bugs only.
fn abort_on_panic() -> impl Drop {
    struct Abort;
    impl Drop for Abort {
        fn drop(&mut self) {
            if std::thread::panicking() {
                eprintln!("a thread of a run panicked while stack runs could borrow from it");
                std::process::abort();
            }
        }
    }
    Abort
}

#[cold]
#[inline(never)]
fn finish_queued_other(
    run: &Run,
    task: &Task,
    token: u64,
    waited: Option<(tasks::TaskId, Waits)>,
    at: usize,
    ran: Result<Ran, Box<dyn std::any::Any + Send>>,
) {
    match ran {
        Ok(Ran::Done(v)) => run.finish(task, Outcome::Done(v), at),
        Ok(Ran::Failed(trap)) => run.finish(task, Outcome::Failed(trap), at),
        Ok(Ran::Cancelled) => run.finish(task, Outcome::Cancelled, at),
        Ok(Ran::Stopped(trap)) => match waited {
            Some(waited) => add_waiting(run, waited, *trap),
            None => run.set_trap(token, *trap),
        },
        Err(payload) => run.panicked(token, payload),
    }
}

/// Runs the job of `task`, which a thread took from the queue, unless a `wait` took it
/// first, and sets the task's outcome, on the stack run `leave`, or on this thread's stack
/// with `None`. When the run is over, keeps the error for the run if this task made it
/// stop (`Run::set_trap`); a panic is kept for the run's caller. With `COUNTS` the run
/// counts each task's own steps (`Run::counts`).
fn run_queued<const COUNTS: bool>(
    ws: &Workspace,
    native: Native,
    run: &Run,
    task: Task,
    leave: Option<Leave>,
) {
    let Some(job) = task.take_job() else {
        return;
    };
    // The job of a carrier finishes the task it was spawned as (`Run::carry`).
    let task = run.finishes(task);
    let mut here = run.job_here();
    here.on_stack_run(leave);
    let token = here.token();
    let ran = catch_unwind(AssertUnwindSafe(|| match COUNTS {
        false => run_job(ws, native, &mut here, job),
        true => {
            let mut counted = tasks::Counted::new(&mut here);
            let ran = run_job(ws, native, &mut counted, job);
            counted.ran(&task, &ran);
            ran
        }
    }));
    let waited = here.waited();
    drop(here);
    // The thread the stack run is on now, which may not be the one it started on.
    let at = leave.map_or(0, Leave::thread);
    match ran {
        Ok(Ran::Done(v)) => run.finish(&task, Outcome::Done(v), at),
        other => finish_queued_other(run, &task, token, waited, at, other),
    }
}

/// How the call of a job ended.
pub(crate) enum Ran {
    Done(Value),
    /// A run-time error the task holds, with its call stack to the line of its spawn.
    Failed(Box<Trap>),
    /// Stopped by `cancel<T>` (plan 109): no error line printed, no exit status change.
    Cancelled,
    /// The run is over (`Effects::ended`), so the task does not hold the error, with its
    /// call stack to the line of its spawn.
    Stopped(Box<Trap>),
}

#[cold]
#[inline(never)]
fn job_before_start_cancelled(fx: &mut dyn Effects, spawn: (SymbolId, Span)) -> Ran {
    let ended = fx.ended();
    fx.leave_job();
    if ended {
        Ran::Stopped(Box::new(with_spawn_line(
            Trap {
                message: tasks::STOPPED_WAITING.into(),
                frames: Vec::new(),
                spawns: Vec::new(),
                omitted: 0,
                waiting: Waited::none(),
            },
            spawn,
        )))
    } else {
        Ran::Cancelled
    }
}

#[cold]
#[inline(never)]
fn run_job_machine(
    ws: &Workspace,
    func: SymbolId,
    args: Vec<Value>,
    fx: &mut dyn Effects,
    native: Native,
    depth: usize,
) -> Result<Value, Box<Trap>> {
    Machine::for_job(ws, func, args, fx, native, depth)
        .and_then(|mut m| m.run())
        .map_err(Box::new)
}

#[cold]
#[inline(never)]
fn finish_job_err(fx: &mut dyn Effects, spawn: (SymbolId, Span), mut trap: Box<Trap>) -> Ran {
    let ended = fx.ended();
    let cancelled = !ended && trap.message == tasks::TASK_CANCELLED && fx.task_cancelled();
    fx.leave_job();
    if cancelled {
        return Ran::Cancelled;
    }
    let inner = std::mem::replace(
        &mut *trap,
        Trap {
            message: String::new(),
            frames: Vec::new(),
            spawns: Vec::new(),
            omitted: 0,
            waiting: Waited::none(),
        },
    );
    *trap = with_spawn_line(inner, spawn);
    if ended {
        Ran::Stopped(trap)
    } else {
        Ran::Failed(trap)
    }
}

/// Direct `Native::Typed` job fast path: avoids allocating bytecode `Machine`, `Box<Typed>`,
/// `tir::Qualified`, and `tir::run::Interpreter` on the stack/heap of every spawned task
/// (shrinking parked idle connection frames by ~2 KB). Returns `Err(args)` to fall back to
/// `run_job_machine` when machine code is unavailable or does not fit below the current sp.
#[inline(never)]
fn prepare_typed_job(
    ws: &Workspace,
    func: SymbolId,
    nargs: usize,
) -> Result<Option<(&tir::Func, native::EntryCode)>, Box<Trap>> {
    if ws.test_entry(func).is_some() {
        return Ok(None);
    }
    if ws.typed(func).is_err() {
        return Err(Box::new(not_a_body()));
    }
    let numbers = tir::Qualified::new(ws);
    let Some(start) = numbers.entry(func) else {
        return Ok(None);
    };
    if nargs != start.func.params.len() {
        return Err(Box::new(wrong_count(start.func.params.len(), nargs)));
    }
    let Some(code) = ws.machine_code(&start) else {
        return Ok(None);
    };
    Ok(Some((start.func, code)))
}

#[inline(never)]
fn run_typed_job_direct(
    ws: &Workspace,
    func_ir: &tir::Func,
    code: &native::EntryCode,
    args: &mut [Value],
    fx: &mut dyn Effects,
    low: usize,
    depth: usize,
) -> Option<Result<Value, Box<Trap>>> {
    let mut counters = tir::run::Counters {
        steps: 0,
        limit: 0,
        depth,
    };
    let mut inner = 0;
    let mut error_path = None;
    let outside = native::Outside {
        ws,
        host: fx,
        error_path: &mut error_path,
    };
    let ran =
        native::run_typed_below(code, func_ir, args, low, &mut counters, &mut inner, outside)?;
    if counters.limit > counters.steps {
        fx.give_back(counters.limit - counters.steps);
    }
    Some(ran.map_err(|stop| Box::new(trap_of_machine(stop))))
}

/// Runs `job` on this thread in mode `native`, as a run of its own in the task of `fx`:
/// its own frames and last `Err`, and its depth from the job's. Its steps come from the
/// run (`Effects::take_steps`), and it gives back what it did not count.
pub(crate) fn run_job(ws: &Workspace, native: Native, fx: &mut dyn Effects, job: Job) -> Ran {
    let Job {
        func,
        mut args,
        id,
        depth,
        spawn,
        ..
    } = job;
    fx.enter_job(id);
    if fx.before_start_cancelled() {
        drop(args);
        return job_before_start_cancelled(fx, spawn);
    }
    let result = if native == Native::Typed
        && let Some(low) = fx.stack_low()
    {
        let fast = match prepare_typed_job(ws, func, args.len()) {
            Ok(Some((func_ir, code))) => {
                run_typed_job_direct(ws, func_ir, &code, &mut args, fx, low, depth)
            }
            Ok(None) => None,
            Err(trap) => Some(Err(trap)),
        };
        match fast {
            Some(r) => r,
            None => run_job_machine(ws, func, args, fx, native, depth),
        }
    } else {
        run_job_machine(ws, func, args, fx, native, depth)
    };
    match result {
        Ok(v) => {
            fx.leave_job();
            Ran::Done(v)
        }
        Err(trap) => finish_job_err(fx, spawn, trap),
    }
}

/// The channel `v` holds.
pub(crate) fn as_channel(v: &Value) -> crate::handle::Ref<'_, channel::Channel> {
    v.opaque::<channel::Channel>().unwrap_or_else(|| {
        panic!("expected a channel, found {v:?}; the checker should prevent this")
    })
}

/// The task `v` holds.
pub(crate) fn as_task(v: &Value) -> crate::handle::Ref<'_, Task> {
    v.opaque::<Task>()
        .unwrap_or_else(|| panic!("expected a task, found {v:?}; the checker should prevent this"))
}

pub(crate) fn as_socket(v: &Value) -> crate::handle::Ref<'_, crate::net::Socket> {
    v.opaque::<crate::net::Socket>().unwrap_or_else(|| {
        panic!("expected a socket, found {v:?}; the checker should prevent this")
    })
}

/// Runs a `select` of the task of `host` over `arms` and `last` (`Effects::select`), and
/// gives what each way of running leaves for it: the `Option` a `receive` arm got, the
/// `Result` a socket arm got, or `()` for any other arm, and the number of the arm taken
/// (`compile::select_closed`). `Err` when the run stopped while the task waited, or a
/// replay diverged.
pub(crate) fn select(
    host: &mut dyn Effects,
    arms: &mut [tasks::SelectArm<'_>],
    last: tasks::Last,
    at: (SymbolId, &[Span]),
    unused: &mut dyn FnMut() -> u64,
) -> Result<(Value, i64), String> {
    let operations = arms.len();
    let chosen = host.select(arms, last, at, unused)?;
    if chosen.closed {
        let number = crate::compile::select_closed(operations, chosen.arm);
        return Ok((Value::Unit, number));
    }
    let value = match arms.get(chosen.arm) {
        Some(tasks::SelectArm::Receive(_)) => option_of(chosen.received),
        Some(
            tasks::SelectArm::NetAccept { .. }
            | tasks::SelectArm::NetRead { .. }
            | tasks::SelectArm::UdpRecv { .. },
        ) => chosen
            .received
            .expect("a socket select arm returns a Result"),
        _ => Value::Unit,
    };
    Ok((value, chosen.arm as i64))
}

/// The `Option` a `receive` gives: `Some(v)` or `None`.
pub(crate) fn option_of(got: Option<Value>) -> Value {
    match got {
        Some(v) => Value::variant(0, [v]),
        None => Value::Variant(1, None),
    }
}

/// `trap` with `line`, the line of a spawn, added as its outermost frame: the call stack
/// of a task whose job stopped with `trap`.
pub(crate) fn with_spawn_line(trap: Trap, line: (SymbolId, Span)) -> Trap {
    let total = trap.total();
    let spawns: Vec<usize> = trap.spawn_lines().chain([total]).collect();
    let frame = |i: usize| if i == total { line } else { trap.frame(i) };
    shortened_trap(trap.message.clone(), total + 1, frame, spawns)
}

/// The whole state of one run: the value stack, the frames, and what the run has
/// found and counted so far. Nothing in it is tied to a thread.
pub struct Machine<'w, 'h> {
    ws: &'w Workspace,
    host: &'h mut dyn Effects,
    stack: Vec<Value>,
    /// The callers of the current frame, outermost first.
    frames: Vec<Frame<'w>>,
    cur: Frame<'w>,
    /// The steps this task counted, and the steps it took from the run's budget: past
    /// `limit` it takes more (`Effects::take_steps`).
    steps: u64,
    limit: u64,
    /// How each prelude function runs, found the first time it is called.
    externs: Vec<Option<Extern>>,
    /// Each function's bytecode, found in the store the first time it is called.
    chunks: Vec<Option<&'w Chunk>>,
    /// The arguments of a prelude call, reused so a call does not allocate.
    scratch: Vec<Value>,
    /// The last `Err` the run made, if any.
    error_path: Option<ErrorPath>,
    /// The state of a run in `tir` and `typed` mode, which runs the whole program in the
    /// typed form, else `None`. Boxed, so it adds one word to `Machine`.
    typed: Option<Box<Typed<'w>>>,
    /// What the length of `frames` lacks of the depth of nested calls, which a call
    /// checks (`check_nesting`): the depth a job's call starts at, less the frames below
    /// it. Added with wrapping, so it can stand for a negative number.
    base: usize,
    /// The host finishes when the entry returns: false for a job and for the entry of a
    /// run, whose host finishes after every task ran (`run_all`).
    finish: bool,
    /// The jobs that a `wait` runs on this thread in frames above it, innermost last.
    jobs: Vec<InlineJob>,
    /// The host observes what each task does (`Effects::observes`, `rift trace`): an
    /// effect, a channel operation, and a `wait` tell it where they are.
    observes: bool,
}

/// A job that a `wait` runs on this thread, in frames above the frame that waits: the
/// length of `frames` when its call started (the frame that waits and `job_return`'s are
/// the last two of those), the task, the line of its spawn, and the depth base and last
/// `Err` of the frame that waits, which come back when the call ends.
struct InlineJob {
    frames: usize,
    task: Task,
    spawn: (SymbolId, Span),
    base: usize,
    error_path: Option<ErrorPath>,
}

/// The code of the frame that the call of a job a `wait` runs here returns into
/// (`Machine::start_job`): one `JobReturned`, which finds the result on top.
fn job_return() -> &'static Chunk {
    static JOB_RETURN: OnceLock<Chunk> = OnceLock::new();
    JOB_RETURN.get_or_init(|| return_chunk(Op::JobReturned))
}

/// `job_return` for a job of a run that counts each task's own steps
/// (`Machine::start_counted_job`): one `CountedJobReturned`.
fn counted_job_return() -> &'static Chunk {
    static JOB_RETURN: OnceLock<Chunk> = OnceLock::new();
    JOB_RETURN.get_or_init(|| return_chunk(Op::CountedJobReturned))
}

/// A chunk of the one instruction `op`, which a job's call returns into.
fn return_chunk(op: Op) -> Chunk {
    Chunk {
        symbol: 0,
        code: vec![op],
        spans: vec![Span::default()],
        consts: Vec::new(),
        messages: Vec::new(),
        types: Vec::new(),
        updates: Vec::new(),
        selects: Vec::new(),
        nparams: 0,
        nlocals: 0,
        lambdas: Vec::new(),
        examples: Vec::new(),
        depths: crate::depth::Depths {
            before: [1].into(),
            max: 1,
        },
    }
}

/// A run-time error of the bytecode interpreter, before its call stack is known: its
/// message, or the call stack of the task that a `wait` found failed.
struct Failure {
    message: String,
    inner: Option<Box<Trap>>,
}

/// What a run in `tir` or `typed` mode keeps for the typed form.
struct Typed<'w> {
    numbers: tir::Qualified<'w>,
    /// Where the run starts, until `run` starts it.
    entry: Option<tir::Start<'w>>,
    interpreter: tir::run::Interpreter,
    /// Whether number functions run as machine code where they have it (`typed` mode).
    machine: bool,
    /// The stack machine code runs on, taken the first time the run needs it and reused
    /// for every call after.
    stack: native::RunStack,
    /// How many calls entered a graph of number functions from the start of the run or
    /// from machine code (`Stats::typed_entries`).
    entries: u64,
    /// How many calls entered a graph of number functions as machine code.
    machine_entries: u64,
    /// `Stats::owned_entries`.
    owned_entries: u64,
    /// `Stats::owned_machine_entries`.
    owned_machine_entries: u64,
    /// The depth of nested calls the entry's call starts at (`tir::run::Counters`): 1, or
    /// a job's.
    depth: usize,
}

/// The bytecode of a frame that has none: the first frame of a run whose entry runs in the
/// typed form. The interpreter never runs it.
fn no_code() -> &'static Chunk {
    static NO_CODE: OnceLock<Chunk> = OnceLock::new();
    NO_CODE.get_or_init(|| Chunk {
        symbol: 0,
        code: Vec::new(),
        spans: Vec::new(),
        consts: Vec::new(),
        messages: Vec::new(),
        types: Vec::new(),
        updates: Vec::new(),
        selects: Vec::new(),
        nparams: 0,
        nlocals: 0,
        lambdas: Vec::new(),
        examples: Vec::new(),
        depths: crate::depth::Depths::default(),
    })
}

fn no_frames(message: String) -> Trap {
    Trap {
        message,
        frames: Vec::new(),
        omitted: 0,
        spawns: Vec::new(),
        waiting: Waited::none(),
    }
}

fn not_a_body() -> Trap {
    no_frames("the entry is not a function with a body".into())
}

fn wrong_count(takes: usize, given: usize) -> Trap {
    no_frames(format!(
        "the entry takes {takes} argument(s), but {given} were given"
    ))
}

impl<'w, 'h> Machine<'w, 'h> {
    /// A machine about to run `entry` with `args`. In `tir` and `typed` mode the whole
    /// run is in the typed form: the entry's (`Qualified::entry`), or, for a part
    /// of the tests of a definition (`Workspace::test_entry`), the tests'
    /// (`Qualified::tests_entry`), and no function's bytecode is built. In `off`
    /// mode the machine is about to run the first instruction of the entry's bytecode, as
    /// `new_bytecode` makes it.
    ///
    /// Panics when an entry with a body does not run in the typed form: every function
    /// with a body has a typed form, so that is a compiler bug.
    pub fn new(
        ws: &'w Workspace,
        entry: SymbolId,
        args: Vec<Value>,
        host: &'h mut dyn Effects,
        limits: Limits,
    ) -> Result<Machine<'w, 'h>, Trap> {
        if limits.native == Native::Off {
            return Machine::new_bytecode(ws, entry, args, host);
        }
        let numbers = tir::Qualified::new(ws);
        let start = match ws.test_entry(entry) {
            Some((owner, line)) => numbers.tests_entry(owner, line).unwrap_or_else(|| {
                panic!(
                    "the tests of `{}` have no typed form: {}",
                    ws.qualified_name(owner),
                    ws.tests(owner)
                        .err()
                        .unwrap_or("a function they call has none")
                )
            }),
            None => {
                if ws.typed(entry).is_err() {
                    return Err(not_a_body());
                }
                numbers.entry(entry).unwrap_or_else(|| {
                    panic!(
                        "the entry `{}` does not run in the typed form: {}",
                        ws.qualified_name(entry),
                        tir::qualifies(ws, entry).err().unwrap_or_default()
                    )
                })
            }
        };
        let params = start.func.params.len();
        if args.len() != params {
            return Err(wrong_count(params, args.len()));
        }
        // Typed and TIR runs never execute bytecode on `Machine::stack`, so keep only
        // the entry arguments instead of reserving a 16 KB bytecode operand stack.
        let stack = args;
        let top = stack.len();
        let typed = Typed {
            numbers,
            entry: Some(start),
            interpreter: tir::run::Interpreter::default(),
            machine: limits.native == Native::Typed,
            stack: native::RunStack::default(),
            entries: 0,
            machine_entries: 0,
            owned_entries: 0,
            owned_machine_entries: 0,
            depth: 1,
        };
        let typed = Some(Box::new(typed));
        Ok(Machine::with_frame(ws, host, stack, no_code(), top, typed))
    }

    /// A machine about to run the first instruction of the bytecode of `entry` with
    /// `args`. The whole run is bytecode, whatever the mode. The step limit is the run's
    /// (`Effects::take_steps`).
    pub fn new_bytecode(
        ws: &'w Workspace,
        entry: SymbolId,
        args: Vec<Value>,
        host: &'h mut dyn Effects,
    ) -> Result<Machine<'w, 'h>, Trap> {
        let chunk = ws.chunk_ref(entry).ok_or_else(not_a_body)?;
        if args.len() != chunk.nparams as usize {
            return Err(wrong_count(chunk.nparams as usize, args.len()));
        }
        let needed = frame_size(chunk);
        let mut stack: Vec<Value> = Vec::with_capacity(needed.max(16));
        stack.extend(args);
        stack.resize(needed, Value::Unit);
        let top = chunk.nlocals as usize;
        Ok(Machine::with_frame(ws, host, stack, chunk, top, None))
    }

    /// A machine whose first frame runs `chunk` on `stack`, with its operands from `top`.
    fn with_frame(
        ws: &'w Workspace,
        host: &'h mut dyn Effects,
        stack: Vec<Value>,
        chunk: &'w Chunk,
        top: usize,
        typed: Option<Box<Typed<'w>>>,
    ) -> Machine<'w, 'h> {
        let observes = host.observes();
        let is_bytecode = typed.is_none();
        Machine {
            ws,
            host,
            stack,
            frames: Vec::new(),
            cur: Frame {
                chunk,
                pc: 0,
                base: 0,
                top,
            },
            steps: 0,
            limit: 0,
            externs: if is_bytecode {
                vec![None; ws.headers.len()]
            } else {
                Vec::new()
            },
            chunks: if is_bytecode {
                vec![None; ws.headers.len()]
            } else {
                Vec::new()
            },
            scratch: Vec::new(),
            error_path: None,
            typed,
            base: 0,
            finish: true,
            jobs: Vec::new(),
            observes,
        }
    }

    /// A machine about to run the call of a job of `func` with `args`, whose call starts
    /// at `depth`, in mode `native`. Its host does not finish when the call returns.
    fn for_job(
        ws: &'w Workspace,
        func: SymbolId,
        args: Vec<Value>,
        host: &'h mut dyn Effects,
        native: Native,
        depth: usize,
    ) -> Result<Machine<'w, 'h>, Trap> {
        let limits = Limits {
            max_steps: None,
            native,
            tasks: 1,
        };
        let mut m = Machine::new(ws, func, args, host, limits)?;
        m.finish = false;
        match m.typed.as_mut() {
            Some(t) => t.depth = depth,
            None => m.base = depth,
        }
        Ok(m)
    }

    /// The run-time error `message` at the current instruction, with the call stack.
    pub fn trap(&self, message: String) -> Trap {
        trap(message, None, &self.cur, &self.frames)
    }

    /// Puts `v` in the next operand slot.
    #[inline(always)]
    fn push(&mut self, v: Value) {
        self.stack[self.cur.top] = v;
        self.cur.top += 1;
    }

    /// Takes the top operand out and leaves `Unit` in its slot.
    #[inline(always)]
    fn pop(&mut self) -> Value {
        self.cur.top -= 1;
        std::mem::replace(&mut self.stack[self.cur.top], Value::Unit)
    }

    /// The top operand, changed in place.
    #[inline(always)]
    fn last_mut(&mut self) -> &mut Value {
        &mut self.stack[self.cur.top - 1]
    }

    /// Takes the top `n` operands out, in order, and leaves `Unit` in their slots.
    #[inline(always)]
    fn take_top(&mut self, n: usize) -> impl ExactSizeIterator<Item = Value> + '_ {
        self.cur.top -= n;
        let from = self.cur.top;
        self.stack[from..from + n].iter_mut().map(take_unit)
    }

    /// Starts a frame for `chunk` whose first argument is at `base`. The caller's
    /// operands end at `base`, or just below it for a call of a function value.
    fn push_frame(&mut self, chunk: &'w Chunk, base: usize, caller_top: usize) {
        let end = base + frame_size(chunk);
        if self.stack.len() < end {
            self.stack.resize(end, Value::Unit);
        }
        self.cur.top = caller_top;
        let callee = Frame {
            chunk,
            pc: 0,
            base,
            top: base + chunk.nlocals as usize,
        };
        self.frames.push(std::mem::replace(&mut self.cur, callee));
    }

    /// Runs until the entry returns or the program stops. When `new` found that the
    /// entry runs in the typed form, the bytecode interpreter runs none of the program.
    /// Gives back the steps the run took and did not count.
    pub fn run(&mut self) -> Result<Value, Trap> {
        let result = match self.typed.as_mut().and_then(|t| t.entry.take()) {
            Some(f) => self.run_typed_entry(f),
            None => self.interpret(),
        };
        self.give_back_steps();
        result
    }

    /// Gives back the steps this task took and did not count.
    fn give_back_steps(&mut self) {
        if self.limit > self.steps {
            self.host.give_back(self.limit - self.steps);
            self.limit = self.steps;
        }
    }

    /// Runs the whole program in the typed form, from `start`, whose arguments are the
    /// first slots of the stack. Ends as `ret` does when the entry returns.
    #[inline(never)]
    fn run_typed_entry(&mut self, start: tir::Start<'w>) -> Result<Value, Trap> {
        let result = match self.typed_call(start) {
            Ok(v) => v,
            Err(stop) => {
                let (message, total) = (stop.message.clone(), stop.count());
                let spawns = stop.spawns.iter().copied();
                return Err(shortened_trap(message, total, |i| stop.frame(i), spawns));
            }
        };
        if self.finish {
            self.host.finish().map_err(no_frames)?;
        }
        Ok(result)
    }

    /// Runs in the interpreter, from the next instruction, until the entry returns or
    /// the program stops.
    fn interpret(&mut self) -> Result<Value, Trap> {
        // A run-time error ends `run_until_error`, and the run of this machine stops
        // (`fail`). The loop that runs instructions has no other way out, so a job costs
        // it nothing.
        match self.run_until_error() {
            Ok(v) => Ok(v),
            Err(Failure { message, inner }) => Err(self.fail(message, inner)),
        }
    }

    /// Runs in the interpreter, from the next instruction, until the entry returns or a
    /// run-time error: its message, or the call stack of the task a `wait` found failed,
    /// with `self.cur.pc` past the instruction that failed.
    fn run_until_error(&mut self) -> Result<Value, Failure> {
        // The next instruction's index and the current frame's code stay in locals. `pc`
        // goes back to `self.cur.pc` before anything that reads it: a call, a return,
        // native code, and building a trap.
        let mut pc = self.cur.pc;
        let mut code: &'w [Op] = &self.cur.chunk.code;
        macro_rules! fail {
            ($message:expr, $inner:expr) => {{
                self.cur.pc = pc;
                return Err(Failure {
                    message: $message,
                    inner: $inner,
                });
            }};
        }
        // The value of a step that succeeded, or the step's error.
        macro_rules! check {
            ($step:expr) => {
                match $step {
                    Ok(v) => v,
                    Err(m) => fail!(m, None),
                }
            };
        }
        loop {
            self.check_depth(pc);
            let op = code[pc];
            pc += 1;
            match op {
                Op::Jump(t) => {
                    // Only a loop's `Jump` goes backward: the compiler patches every other
                    // jump to a later instruction.
                    if (t as usize) < pc {
                        check!(self.count_step());
                    }
                    pc = t as usize;
                }
                Op::JumpIfFalse(t) | Op::JumpIfTrue(t) => {
                    if self.branch(op) {
                        pc = t as usize;
                    }
                }
                Op::JumpUnlessI64 { target, .. } => {
                    if self.branch(op) {
                        pc = target as usize;
                    }
                }
                // The conditional jumps that the benchmarks run most test their condition
                // with the same helper as `branch`.
                Op::JumpUnlessTag { slot, tag, target } => {
                    if !self.has_tag(slot, tag) {
                        pc = target as usize;
                    }
                }
                Op::JumpUnlessI64L { rel, a, b, target } => {
                    if !self.i64_holds(rel, a, b) {
                        pc = target as usize;
                    }
                }
                Op::JumpUnlessF64L { rel, a, b, target } => {
                    if !self.f64_holds(rel, a, b) {
                        pc = target as usize;
                    }
                }
                // The hottest instructions in the benchmarks. Each does what `do_op` does,
                // through the same helper.
                Op::Load(s) => self.load(s),
                Op::Store(s) => self.store(s),
                Op::Take(s) => self.take(s),
                Op::Const(i) => self.konst(i),
                Op::I64Bin { op, dst, a, b } => check!(self.i64_bin(op, dst, a, b)),
                Op::F64Bin { op, dst, a, b } => self.f64_bin(op, dst, a, b),
                Op::FieldLocal { slot, index } => self.field_local(slot, index),
                Op::Add(Num::I64) => check!(self.i64_top(Arith::Add)),
                Op::Add(Num::F64) => self.f64_top(Arith::Add),
                Op::Sub(Num::F64) => self.f64_top(Arith::Sub),
                Op::Index => check!(self.index()),
                Op::CallExtern { func, argc, types } => {
                    if let Err(err) = self.call_builtin(func, argc, types, pc) {
                        match err {
                            CallErr::Message(m) => fail!(m, None),
                            CallErr::Trap(t) => fail!(String::new(), Some(t)),
                        }
                    }
                }
                // They record the position of the instruction, which is `pc - 1`, so
                // `self.cur.pc` is brought up to date first.
                Op::ErrMade => {
                    self.cur.pc = pc;
                    self.err_made();
                }
                Op::ErrPassed => {
                    self.cur.pc = pc;
                    self.err_passed();
                }
                Op::Call { func, argc } => {
                    self.cur.pc = pc;
                    check!(self.call(func, argc));
                    // The callee's first instruction, or the next one here when the typed
                    // interpreter ran the call.
                    pc = self.cur.pc;
                    code = &self.cur.chunk.code;
                }
                Op::CallValue(argc) => {
                    self.cur.pc = pc;
                    if let Err(err) = self.call_value_inner(argc) {
                        match err {
                            CallErr::Message(m) => fail!(m, None),
                            CallErr::Trap(t) => fail!(String::new(), Some(t)),
                        }
                    }
                    pc = self.cur.pc;
                    code = &self.cur.chunk.code;
                }
                Op::Spawn { func, argc } => {
                    self.cur.pc = pc;
                    check!(self.spawn_job(func, argc));
                }
                // `job_return`'s, which goes back to the frame that waits.
                Op::JobReturned => {
                    self.cur.pc = pc;
                    self.job_returned();
                    pc = self.cur.pc;
                    code = &self.cur.chunk.code;
                }
                // `counted_job_return`'s: the job leaves with no steps it did not count.
                Op::CountedJobReturned => {
                    self.cur.pc = pc;
                    self.give_back_steps();
                    self.job_returned();
                    pc = self.cur.pc;
                    code = &self.cur.chunk.code;
                }
                Op::Wait => {
                    self.cur.pc = pc;
                    check!(self.count_step());
                    match self.wait() {
                        Ok(false) => {}
                        // A wait that runs a job here goes on at the job's first
                        // instruction.
                        Ok(true) => {
                            if let Err(f) = self.wait_pending() {
                                fail!(f.message, f.inner);
                            }
                            pc = self.cur.pc;
                            code = &self.cur.chunk.code;
                        }
                        Err(task) => fail!(String::new(), Some(task)),
                    }
                }
                Op::Channel(op) => {
                    self.cur.pc = pc;
                    check!(self.channel(op));
                }
                Op::Select(table) => {
                    self.cur.pc = pc;
                    check!(self.select(table));
                }
                Op::Return => {
                    self.cur.pc = pc;
                    if let Some(v) = check!(self.ret()) {
                        return Ok(v);
                    }
                    pc = self.cur.pc;
                    code = &self.cur.chunk.code;
                }
                _ => check!(self.do_op(op)),
            }
        }
    }

    /// The error that stops the run of this machine, after a run-time error with `message`
    /// at the current instruction, or with the error of the task `inner` at a `wait`. When
    /// the error stops the call of the innermost job a `wait` runs here, the job's frames
    /// and the values on the stack above the frame that waits are dropped, the error gets
    /// the line of the job's spawn, the task holds it, and the `wait` fails with it in
    /// turn, until the error stops a call that is no job's. When the run is over
    /// (`Effects::ended`: out of steps, stopping, or its host has ended), no task holds
    /// the error, and the frames of each task that waits come after the frames of the task
    /// it waits for, as for an error a task holds.
    #[cold]
    #[inline(never)]
    fn fail(&mut self, message: String, inner: Option<Box<Trap>>) -> Trap {
        let (mut message, mut inner) = (message, inner);
        let mut ended = None;
        // In a run that counts each task's own steps (`tasks::Counted`), a job that a
        // `wait` runs here leaves with no steps it did not count, so that the count is
        // the task's (the frames below it hold none: a job starts there after its
        // waiter gave back its steps), and the run is asked whether it is over before
        // the job leaves, as `run_job` asks. Any other run does here what it did before
        // a run could count. Such a job returns into `counted_job_return`.
        let counted = (self.jobs.last())
            .is_some_and(|j| std::ptr::eq(self.frames[j.frames - 1].chunk, counted_job_return()));
        if counted {
            self.give_back_steps();
        }
        while let Some(j) = self.jobs.pop() {
            let frames = &self.frames[j.frames..];
            let failed = trap(message, inner.as_deref(), &self.cur, frames);
            let failed = with_spawn_line(failed, j.spawn);
            let from = self.frames[j.frames - 1].base;
            self.stack[from..self.cur.top].fill(Value::Unit);
            self.frames.truncate(j.frames - 1);
            self.cur = self.frames.pop().expect("the frame that waits");
            self.base = j.base;
            self.error_path = j.error_path;
            if counted {
                ended.get_or_insert_with(|| self.host.ended());
            }
            let job_cancelled = failed.message == tasks::TASK_CANCELLED
                && self.host.task_cancelled()
                && !*ended.get_or_insert_with(|| self.host.ended());
            self.host.leave_job();
            if !*ended.get_or_insert_with(|| self.host.ended()) {
                let outcome = match job_cancelled {
                    true => Outcome::Cancelled,
                    false => Outcome::Failed(Box::new(failed.clone())),
                };
                self.host.finished(&j.task, outcome);
            }
            // The `wait` took the task, as when it finds a task that failed.
            self.cur.top -= 1;
            self.stack[self.cur.top] = Value::Unit;
            (message, inner) = if job_cancelled {
                let text = if self.host.task_cancelled() {
                    tasks::TASK_CANCELLED
                } else {
                    tasks::WAITED_CANCELLED
                };
                (text.into(), None)
            } else {
                (String::new(), Some(Box::new(failed)))
            };
        }
        trap(message, inner.as_deref(), &self.cur, &self.frames)
    }

    /// `Op::Wait`: the result of the task on top in its place, or the call stack of the
    /// task when its call stopped with a run-time error. `Ok(true)` when the task has not
    /// finished: it stays on top for `wait_pending`.
    #[inline(always)]
    fn wait(&mut self) -> Result<bool, Box<Trap>> {
        let v = self.pop();
        let Some(task) = v.opaque::<Task>() else {
            panic!("waited for {v:?}, which is not a task; the checker should prevent this");
        };
        if let Some(outcome) = task.outcome() {
            return match &*outcome {
                Outcome::Done(result) => {
                    if self.observes {
                        self.observe_wait(&task);
                    }
                    let result = result.clone();
                    self.push(result);
                    Ok(false)
                }
                Outcome::Failed(trap) => Err(trap.clone()),
                Outcome::Cancelled => {
                    let mut unused = || {
                        let n = self.limit - self.steps;
                        self.limit = self.steps;
                        n
                    };
                    let msg = if self.host.is_cancelled_at(&mut unused) {
                        tasks::TASK_CANCELLED.into()
                    } else {
                        tasks::WAITED_CANCELLED.into()
                    };
                    Err(Box::new(Trap {
                        message: msg,
                        frames: Vec::new(),
                        spawns: Vec::new(),
                        omitted: 0,
                        waiting: Waited::none(),
                    }))
                }
            };
        }
        self.push(v);
        Ok(true)
    }

    /// `wait` for the task on top, which has not finished. When its job has not started,
    /// it runs here, in frames above this one (`start_job`), and the next instruction is
    /// its first; when it runs on another thread, this task gives back its steps and waits
    /// for it, or fails when the run stops first.
    #[cold]
    #[inline(never)]
    fn wait_pending(&mut self) -> Result<(), Failure> {
        let Some(task) = self.stack[self.cur.top - 1].opaque::<Task>() else {
            unreachable!("the task is on top");
        };
        let task = Task::clone(&task);
        match self.host.take_job(&task) {
            Some(job) => {
                self.start_job(task, job);
                Ok(())
            }
            None => self.wait_running(task),
        }
    }

    /// `wait_pending` for a task whose job the effects did not give: the task runs on
    /// another thread, or the run counts each task's own steps. In a function of its own
    /// so that `wait_pending`, which runs for every `wait` that starts a job here, keeps
    /// the registers and the frame it had before a run could count: with this code in
    /// it, each such `wait` ran 7 instructions more.
    #[cold]
    #[inline(never)]
    fn wait_running(&mut self, task: Task) -> Result<(), Failure> {
        self.give_back_steps();
        if let Err(message) = self.host.wait_running(&task) {
            // A run that counts each task's own steps gives the job to run here.
            let Some(job) = self.host.nested_job() else {
                return Err(Failure {
                    message,
                    inner: None,
                });
            };
            self.start_counted_job(task, job);
            return Ok(());
        }
        match self.wait() {
            Ok(pending) => {
                debug_assert!(!pending, "`wait_running` waited until the task finished");
                Ok(())
            }
            Err(trap) => Err(Failure {
                message: String::new(),
                inner: Some(trap),
            }),
        }
    }

    /// Starts the call of `job`, the job of `task`, in frames above the frame that waits,
    /// whose next instruction is after its `wait`: a frame of `job_return` the call returns
    /// into, then the callee's, with the job's arguments as its first locals. The call
    /// counts its depth from the job's, and has a last `Err` of its own.
    fn start_job(&mut self, task: Task, job: Job) {
        self.start_job_into(task, job, job_return())
    }

    /// `start_job` in a run that counts each task's own steps (`tasks::Counted`), for
    /// the job `Effects::nested_job` gave: this task gave back its steps, and the job
    /// gives back its own before it leaves (`Op::CountedJobReturned`, `fail`).
    #[cold]
    #[inline(never)]
    fn start_counted_job(&mut self, task: Task, job: Job) {
        self.start_job_into(task, job, counted_job_return())
    }

    /// `start_job`, with `back` as the code the call returns into.
    #[inline(always)]
    fn start_job_into(&mut self, task: Task, job: Job, back: &'static Chunk) {
        let Job {
            func,
            args,
            id,
            depth,
            spawn,
            ..
        } = job;
        let chunk =
            chunk_of(&mut self.chunks, self.ws, func).expect("a spawned function has a body");
        let at = self.cur.top;
        let back = Frame {
            chunk: back,
            pc: 0,
            base: at,
            top: at,
        };
        self.frames.push(std::mem::replace(&mut self.cur, back));
        if self.stack.len() < at + args.len() {
            self.stack.resize(at + args.len(), Value::Unit);
        }
        for v in args {
            self.push(v);
        }
        self.push_frame(chunk, at, at);
        self.jobs.push(InlineJob {
            frames: self.frames.len(),
            task,
            spawn,
            base: self.base,
            error_path: self.error_path.take(),
        });
        self.base = depth.wrapping_sub(self.frames.len());
        self.host.enter_job(id);
    }

    /// `Op::JobReturned` in a frame of `job_return`: the call of a job a `wait` ran here
    /// returned. The task holds the result, and the frame that waits has it in place of
    /// the task.
    #[inline(never)]
    fn job_returned(&mut self) {
        debug_assert!(
            std::ptr::eq(self.cur.chunk, job_return())
                || std::ptr::eq(self.cur.chunk, counted_job_return())
        );
        {
            let result = self.pop();
            let j = self.jobs.pop().expect("a job runs here");
            self.cur = self.frames.pop().expect("the frame that waits");
            self.base = j.base;
            self.error_path = j.error_path;
            self.host.leave_job();
            self.host.finished(&j.task, Outcome::Done(result.clone()));
            if self.observes {
                self.observe_wait(&j.task);
            }
            let top = self.cur.top - 1;
            self.stack[top] = result;
        }
    }

    /// Tells the host that observes that the `wait` before `self.cur.pc` got the result
    /// of `task`.
    #[cold]
    #[inline(never)]
    fn observe_wait(&mut self, task: &Task) {
        let at = at(&self.cur);
        self.host.observe(Seen::Waited { task, at });
    }

    /// `Op::Channel`: counts a step, pops the operands of `op`, runs it (`run_channel`),
    /// and pushes its result.
    #[inline(never)]
    fn channel(&mut self, op: ChannelOp) -> Result<(), String> {
        self.count_step()?;
        let result = match op {
            ChannelOp::Make => {
                let capacity = self.pop().as_int();
                Value::handle(self.host.make_channel(capacity)?)
            }
            ChannelOp::Send => {
                let v = self.pop();
                let c = self.pop();
                self.run_channel(&c, channel::Op::Send(v))?;
                Value::Unit
            }
            ChannelOp::Receive => {
                let c = self.pop();
                option_of(self.run_channel(&c, channel::Op::Receive)?)
            }
            ChannelOp::Close => {
                let c = self.pop();
                self.run_channel(&c, channel::Op::Close)?;
                Value::Unit
            }
        };
        self.push(result);
        Ok(())
    }

    /// Runs `op` on the channel `c`: at once, or, when it must wait, after this task gave
    /// back the steps it took and did not count (`Effects::channel_wait`).
    fn run_channel(&mut self, c: &Value, op: channel::Op) -> Result<Option<Value>, String> {
        let c = &*as_channel(c);
        if self.observes {
            let (symbol, span) = at(&self.cur);
            self.host.observe(Seen::At(symbol, span));
        }
        match self.host.channel(c, op) {
            Tried::Done(v) => Ok(v),
            Tried::Failed(message) => Err(message),
            Tried::Waits(pending) => {
                self.give_back_steps();
                self.host.channel_wait(c, pending)
            }
        }
    }

    /// `Op::Select`: counts a step, pops the operands of the arms of table `i`, runs the
    /// `select` (`select`), and pushes what a `receive` arm got, then the number of the
    /// arm taken.
    #[inline(never)]
    fn select(&mut self, i: u32) -> Result<(), String> {
        use crate::compile::SelectKind;
        self.count_step()?;
        let chunk = self.cur.chunk;
        let table = &chunk.selects[i as usize];
        let mut operands: Vec<Value> = self.take_top(table.args()).collect();
        // The value of each `send` arm, in order, and the last arm.
        let mut sends = Vec::new();
        let mut last = tasks::Last::None;
        let mut at = 0;
        for k in table.kinds.iter() {
            match k {
                SelectKind::Send => sends.push(Some(take_unit(&mut operands[at + 1]))),
                SelectKind::After => last = tasks::Last::After(operands[at].as_int()),
                SelectKind::Otherwise => last = tasks::Last::Otherwise,
                SelectKind::Receive
                | SelectKind::Wait
                | SelectKind::NetAccept
                | SelectKind::NetRead
                | SelectKind::UdpRecv => {}
            }
            at += k.args();
        }
        let mut arms = Vec::with_capacity(table.operations());
        let mut sends = sends.into_iter();
        let mut at = 0;
        for k in table.kinds.iter() {
            let v = operands.get(at);
            match k {
                SelectKind::Receive => {
                    let c = as_channel(v.expect("a `receive` arm has its channel"));
                    arms.push(tasks::SelectArm::Receive(c));
                }
                SelectKind::Send => {
                    let c = as_channel(v.expect("a `send` arm has its channel"));
                    let value = sends.next().expect("a `send` arm has its value");
                    arms.push(tasks::SelectArm::Send(c, value));
                }
                SelectKind::Wait => arms.push(tasks::SelectArm::Wait(as_task(
                    v.expect("a `wait` arm has its task"),
                ))),
                SelectKind::NetAccept => arms.push(tasks::SelectArm::NetAccept {
                    sock: as_socket(v.expect("a `net_accept` arm has its listener")),
                    waited: None,
                }),
                SelectKind::NetRead => arms.push(tasks::SelectArm::NetRead {
                    sock: as_socket(v.expect("a `net_read` arm has its connection")),
                    max: operands[at + 1].as_int(),
                    waited: None,
                }),
                SelectKind::UdpRecv => arms.push(tasks::SelectArm::UdpRecv {
                    sock: as_socket(v.expect("a `udp_recv` arm has its socket")),
                    max: operands[at + 1].as_int(),
                    waited: None,
                }),
                SelectKind::After | SelectKind::Otherwise => {}
            }
            at += k.args();
        }
        let (limit, steps) = (&mut self.limit, self.steps);
        let unused = &mut || unused_steps(limit, steps);
        let place = (chunk.symbol, &*table.at);
        let (value, number) = select(&mut *self.host, &mut arms, last, place, unused)?;
        drop(arms);
        drop(operands);
        self.push(value);
        self.push(Value::Int(number));
        Ok(())
    }

    /// `Op::Spawn`: counts a step and checks the nesting as a call does, takes the top
    /// `argc` operands as the arguments of a job of `func`, and pushes its task, which has
    /// not started and is on the run's queue.
    #[inline(never)]
    fn spawn_job(&mut self, func: SymbolId, argc: u16) -> Result<(), String> {
        self.count_step()?;
        let depth = self.frames.len().wrapping_add(self.base) + 1;
        check_nesting(depth)?;
        let spawn = at(&self.cur);
        let args: Vec<Value> = self.take_top(argc as usize).collect();
        let task = self.host.spawn_job(func, args, depth, spawn, None);
        self.push(Value::handle(task));
        Ok(())
    }

    /// In a debug build, panics when the operand count differs from the depth the
    /// compiler computed before instruction `pc` of the current frame.
    #[inline(always)]
    pub(crate) fn check_depth(&self, pc: usize) {
        debug_assert_eq!(
            self.cur.top - self.cur.base - self.cur.chunk.nlocals as usize,
            self.cur.chunk.depths.before[pc] as usize,
            "the operand count differs from the computed depth before instruction {} ({:?}) of symbol {}",
            pc,
            self.cur.chunk.code[pc],
            self.cur.chunk.symbol
        );
    }

    /// The chunk of the current frame. Tests that run a program one instruction at a
    /// time use it to fetch the next instruction.
    pub fn chunk(&self) -> &'w Chunk {
        self.cur.chunk
    }

    /// The index of the next instruction in the current frame.
    pub fn pc(&self) -> usize {
        self.cur.pc
    }

    /// Sets the index of the next instruction in the current frame. A caller that runs
    /// instructions itself sets it past each instruction before it runs it, as the
    /// interpreter does, so a run-time error reports that instruction.
    pub fn set_pc(&mut self, pc: usize) {
        self.cur.pc = pc;
    }

    /// Counts one step. A program runs without end only through a backward jump or a
    /// call, so those are the only places that count.
    #[inline(always)]
    pub fn count_step(&mut self) -> Result<(), String> {
        self.steps += 1;
        if self.steps > self.limit {
            return self.take_steps();
        }
        Ok(())
    }

    /// `count_step` past the limit: takes more steps (`more_steps`). Out of the loop of
    /// `run_until_error`, so that the loop keeps its registers.
    #[cold]
    #[inline(never)]
    fn take_steps(&mut self) -> Result<(), String> {
        self.limit = more_steps(self.steps, self.limit, &mut *self.host)?;
        Ok(())
    }

    /// `Op::Jump`: goes to `target`, and counts a step when the jump goes backward.
    #[inline(always)]
    pub fn jump(&mut self, target: u32) -> Result<(), String> {
        // Only a loop's `Jump` goes backward: the compiler patches every other jump to a
        // later instruction.
        if (target as usize) < self.cur.pc {
            self.count_step()?;
        }
        self.cur.pc = target as usize;
        Ok(())
    }

    /// Tests the condition of a conditional jump: `JumpIfFalse`, `JumpIfTrue`,
    /// `JumpUnlessI64`, `JumpUnlessTag`, `JumpUnlessI64L`, or `JumpUnlessF64L`. Pops the
    /// operands the instruction pops and returns whether to jump to its target.
    #[inline(always)]
    pub fn branch(&mut self, op: Op) -> bool {
        match op {
            Op::JumpIfFalse(_) => !self.pop().as_bool(),
            Op::JumpIfTrue(_) => self.pop().as_bool(),
            Op::JumpUnlessI64 { rel, .. } => {
                let b = self.pop().as_int();
                let a = self.pop().as_int();
                !holds(rel, a, b)
            }
            Op::JumpUnlessTag { slot, tag, .. } => !self.has_tag(slot, tag),
            Op::JumpUnlessI64L { rel, a, b, .. } => !self.i64_holds(rel, a, b),
            Op::JumpUnlessF64L { rel, a, b, .. } => !self.f64_holds(rel, a, b),
            other => unreachable!("{other:?} is not a conditional jump"),
        }
    }

    /// Whether the variant in local `slot` has case `tag`.
    #[inline(always)]
    fn has_tag(&self, slot: u32, tag: u16) -> bool {
        tag_is(&self.stack[self.cur.base + slot as usize], tag)
    }

    /// Whether `a rel b` holds on the `I64`s in locals or constants.
    #[inline(always)]
    fn i64_holds(&self, rel: Rel, a: Src, b: Src) -> bool {
        let consts = &self.cur.chunk.consts;
        let x = num_at(&self.stack, self.cur.base, consts, a).as_int();
        let y = num_at(&self.stack, self.cur.base, consts, b).as_int();
        holds(rel, x, y)
    }

    /// Whether `a rel b` holds on the `F64`s in locals or constants.
    #[inline(always)]
    fn f64_holds(&self, rel: Rel, a: Src, b: Src) -> bool {
        let consts = &self.cur.chunk.consts;
        let x = num_at(&self.stack, self.cur.base, consts, a).as_f64();
        let y = num_at(&self.stack, self.cur.base, consts, b).as_f64();
        holds(rel, x, y)
    }

    /// `Op::Call`: counts a step and starts a frame for `func`, whose arguments are the
    /// top `argc` operands. The next instruction is the callee's first.
    #[inline(always)]
    pub fn call(&mut self, func: SymbolId, argc: u16) -> Result<(), String> {
        self.count_step()?;
        check_nesting(self.frames.len().wrapping_add(self.base) + 1)?;
        // The arguments become the callee's first locals where they are.
        let base = self.cur.top - argc as usize;
        let Some(chunk) = chunk_of(&mut self.chunks, self.ws, func) else {
            return Err(format!("`{}` has no body", self.ws.qualified_name(func)));
        };
        self.push_frame(chunk, base, base);
        Ok(())
    }

    /// Runs `start` in the typed form on its arguments, the operands of the first frame,
    /// which it takes. Its graph runs as machine code in `typed` mode when it has it; else
    /// it runs in the typed interpreter, which runs the calls it makes into graphs of
    /// number functions as machine code the same way.
    fn typed_call(&mut self, start: tir::Start<'w>) -> Result<Value, tir::run::Stop> {
        let mut typed = self
            .typed
            .take()
            .expect("only a run in `tir` and `typed` mode runs the typed form");
        let mut args: Vec<Value> = self.stack[..self.cur.top]
            .iter_mut()
            .map(take_unit)
            .collect();
        self.cur.top = 0;
        let mut counters = tir::run::Counters {
            steps: self.steps,
            limit: self.limit,
            depth: typed.depth,
        };
        let Typed {
            numbers,
            interpreter,
            machine,
            stack,
            entries,
            machine_entries,
            owned_entries,
            owned_machine_entries,
            ..
        } = &mut *typed;
        let numbers = &*numbers;
        let ws = self.ws;
        let number_graph = start.holds_only_numbers();
        if number_graph {
            *entries += 1;
        } else {
            *owned_entries += 1;
        }
        let stack_low = self.host.stack_low();
        let outcome = if *machine {
            if let Some(code) = ws.machine_code(&start) {
                let mut inner = 0;
                // Plan 090 Step 2: when running on a `StackRun`'s own stack, run
                // machine code directly below this Rust frame so a waiting task touches
                // one stack instead of two, falling back to `RunStack` only when the
                // function's worst-case stack requirement exceeds the remaining room.
                let direct = stack_low.and_then(|low| {
                    let outside = native::Outside {
                        ws,
                        host: &mut *self.host,
                        error_path: &mut self.error_path,
                    };
                    native::run_typed_below(
                        &code,
                        start.func,
                        &mut args,
                        low,
                        &mut counters,
                        &mut inner,
                        outside,
                    )
                });
                let ran = match direct {
                    Some(r) => Some(r),
                    None => stack.get(code.stack_size()).map(|stack| {
                        let outside = native::Outside {
                            ws,
                            host: &mut *self.host,
                            error_path: &mut self.error_path,
                        };
                        native::run_typed(
                            &code,
                            start.func,
                            &mut args,
                            stack,
                            &mut counters,
                            &mut inner,
                            outside,
                        )
                    }),
                };
                if let Some(r) = ran {
                    if number_graph {
                        *machine_entries += 1;
                    } else {
                        *owned_machine_entries += 1;
                    }
                    *entries += inner;
                    *machine_entries += inner;
                    Some(r.map_err(machine_stop))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let outcome = match outcome {
            Some(outcome) => outcome,
            None => {
                let mut values = Vec::new();
                let mut call = |g: &'w tir::Func,
                                words: &[u64],
                                counters: &mut tir::run::Counters,
                                host: &mut dyn Effects| {
                    let start = tir::Start::of(numbers.answer(g.symbol), g);
                    let (code, stack) = machine_code(ws, *machine, stack, &start)?;
                    *machine_entries += 1;
                    values.clear();
                    let kinds = g.params.iter().map(|&p| g.kind(p));
                    values.extend(kinds.zip(words).map(|(k, &w)| tir::run::value(k, w)));
                    // A graph of number functions makes no entries of its own, and holds
                    // no `Err`, so its `Err` path stays empty.
                    let mut inner = 0;
                    let mut no_path = None;
                    let outside = native::Outside {
                        ws,
                        host,
                        error_path: &mut no_path,
                    };
                    let r = native::run_typed(
                        &code,
                        g,
                        &mut values,
                        stack,
                        counters,
                        &mut inner,
                        outside,
                    );
                    Some(r.map(|v| tir::run::word(&v)).map_err(machine_stop))
                };
                let mut env = tir::run::Env {
                    ws,
                    host: &mut *self.host,
                    numbers,
                    counters,
                    machine: Some(&mut call),
                    error_path: &mut self.error_path,
                };
                let r = interpreter.call(start, args, &mut env);
                counters = env.counters;
                r
            }
        };
        (self.steps, self.limit) = (counters.steps, counters.limit);
        self.typed = Some(typed);
        outcome
    }

    /// `Op::CallValue`: counts a step and calls the function value below the top `argc`
    /// operands. A prelude function runs at once and its result is pushed. Any other
    /// function gets a frame, and the next instruction is its first.
    pub fn call_value(&mut self, argc: u16) -> Result<(), String> {
        self.call_value_inner(argc).map_err(|e| match e {
            CallErr::Message(m) => m,
            CallErr::Trap(t) => t.message,
        })
    }

    fn call_value_inner(&mut self, argc: u16) -> Result<(), CallErr> {
        self.count_step()?;
        check_nesting(self.frames.len().wrapping_add(self.base) + 1)?;
        // The function value is below the arguments. Its slot becomes the caller's next
        // operand slot, where the result goes.
        let at = self.cur.top - argc as usize - 1;
        let Value::Func(f) = std::mem::replace(&mut self.stack[at], Value::Unit) else {
            panic!("called a value that is not a function; the checker should prevent this");
        };
        let base = at + 1;
        let callee = match value_target(self.ws, &f) {
            ValueTarget::Extern(func) => {
                let kind = *self.externs[func as usize]
                    .get_or_insert_with(|| resolve_extern(self.ws, func));
                self.scratch
                    .extend(self.stack[base..self.cur.top].iter_mut().map(take_unit));
                self.cur.top = at;
                let ws = self.ws;
                let mut args = std::mem::take(&mut self.scratch);
                let r = match kind {
                    Extern::Effect | Extern::Cancel => {
                        self.call_effect(func, kind, &mut args, &[], self.cur.pc)
                    }
                    _ => {
                        let (steps, limit) = (&mut self.steps, &mut self.limit);
                        let mut charge =
                            |host: &mut dyn Effects, extra| charge_steps(steps, limit, host, extra);
                        call_extern(
                            ws,
                            func,
                            kind,
                            &mut args,
                            &[],
                            &mut *self.host,
                            &mut || 0,
                            &mut charge,
                        )
                    }
                };
                self.scratch = args;
                self.scratch.clear();
                self.push(r?);
                return Ok(());
            }
            ValueTarget::Body(callee) => callee,
        };
        let chunk = match callee {
            Callee::Named(func) => match chunk_of(&mut self.chunks, self.ws, func) {
                Some(chunk) => chunk,
                None => {
                    return Err(format!("`{}` has no body", self.ws.qualified_name(func)).into());
                }
            },
            Callee::Lambda { owner, index } => match chunk_of(&mut self.chunks, self.ws, owner) {
                Some(chunk) => &*chunk.lambdas[index as usize],
                None => {
                    return Err(format!("`{}` has no body", self.ws.qualified_name(owner)).into());
                }
            },
        };
        self.push_frame(chunk, base, at);
        // The captured values follow the arguments.
        let held = base + argc as usize;
        for (slot, v) in self.stack[held..].iter_mut().zip(f.0.captures.iter()) {
            *slot = v.clone();
        }
        Ok(())
    }

    /// `Op::Return`. The top operand is the result. The frame's locals and any other
    /// operands, which a `?` inside an argument list leaves, are released: every slot
    /// from the frame's base up is `Unit` afterward. The result goes to the caller's
    /// next operand slot, and `None` comes back. When the entry returns, the host
    /// finishes and the result comes back.
    #[inline(always)]
    pub fn ret(&mut self) -> Result<Option<Value>, String> {
        let v = self.pop();
        // A loop, not `fill`: `fill` of values is a call of a function of the standard
        // library whose code changed with code elsewhere in the crate (plan 094: `fib` in
        // `off` took 0.55% more instructions for it), and the loop inline takes 7% fewer.
        for slot in &mut self.stack[self.cur.base..self.cur.top] {
            *slot = Value::Unit;
        }
        match self.frames.pop() {
            Some(caller) => {
                self.cur = caller;
                self.push(v);
                Ok(None)
            }
            None => {
                if self.finish {
                    self.host.finish()?;
                }
                Ok(Some(v))
            }
        }
    }

    // The instructions below run in `do_op`, and the hottest of them also as their own
    // arms in `run`, so the loop does not dispatch twice. Both call these.

    #[inline(always)]
    pub(crate) fn konst(&mut self, i: u32) {
        self.push(self.cur.chunk.consts[i as usize].clone());
    }

    #[inline(always)]
    pub(crate) fn load(&mut self, slot: u32) {
        self.push(self.stack[self.cur.base + slot as usize].clone());
    }

    #[inline(always)]
    pub(crate) fn take(&mut self, slot: u32) {
        let v = take_unit(&mut self.stack[self.cur.base + slot as usize]);
        self.push(v);
    }

    #[inline(always)]
    pub(crate) fn store(&mut self, slot: u32) {
        let v = self.pop();
        self.stack[self.cur.base + slot as usize] = v;
    }

    /// `I64` arithmetic on the top two operands, without widening to 128 bits.
    #[inline(always)]
    pub(crate) fn i64_top(&mut self, op: Arith) -> Result<(), String> {
        let b = self.pop().as_int();
        let top = self.last_mut();
        *top = Value::Int(i64_arith(op, top.as_int(), b)?);
        Ok(())
    }

    /// `F64` arithmetic on the top two operands. It never fails, so the top operand is
    /// updated in place.
    #[inline(always)]
    pub(crate) fn f64_top(&mut self, op: Arith) {
        let b = self.pop().as_f64();
        let top = self.last_mut();
        *top = Value::F64(f64_arith(op, top.as_f64(), b));
    }

    #[inline(always)]
    pub(crate) fn field_local(&mut self, slot: u32, index: u16) {
        let v = field(&self.stack[self.cur.base + slot as usize], index);
        self.push(v);
    }

    #[inline(always)]
    pub(crate) fn i64_bin(&mut self, op: Arith, dst: u16, a: Src, b: Src) -> Result<(), String> {
        let consts = &self.cur.chunk.consts;
        let x = num_at(&self.stack, self.cur.base, consts, a).as_int();
        let y = num_at(&self.stack, self.cur.base, consts, b).as_int();
        set_int(
            &mut self.stack[self.cur.base + dst as usize],
            i64_arith(op, x, y)?,
        );
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn f64_bin(&mut self, op: Arith, dst: u16, a: Src, b: Src) {
        let consts = &self.cur.chunk.consts;
        let x = num_at(&self.stack, self.cur.base, consts, a).as_f64();
        let y = num_at(&self.stack, self.cur.base, consts, b).as_f64();
        set_f64(
            &mut self.stack[self.cur.base + dst as usize],
            f64_arith(op, x, y),
        );
    }

    /// `Op::CallExtern`: counts a step and runs a prelude function on the top `argc`
    /// operands. `pc` is the index of the next instruction.
    #[inline(always)]
    pub(crate) fn call_builtin(
        &mut self,
        func: SymbolId,
        argc: u16,
        types: u32,
        pc: usize,
    ) -> Result<(), CallErr> {
        self.count_step()?;
        let kind =
            *self.externs[func as usize].get_or_insert_with(|| resolve_extern(self.ws, func));
        let from = self.cur.top - argc as usize;
        self.scratch
            .extend(self.stack[from..self.cur.top].iter_mut().map(take_unit));
        self.cur.top = from;
        let types = self
            .cur
            .chunk
            .types
            .get(types as usize)
            .map_or(&[][..], |t| t);
        let ws = self.ws;
        let mut args = std::mem::take(&mut self.scratch);
        let r = match kind {
            Extern::Effect | Extern::Cancel => self.call_effect(func, kind, &mut args, types, pc),
            _ => {
                let (steps, limit) = (&mut self.steps, &mut self.limit);
                let mut charge =
                    |host: &mut dyn Effects, extra| charge_steps(steps, limit, host, extra);
                call_extern(
                    ws,
                    func,
                    kind,
                    &mut args,
                    types,
                    &mut *self.host,
                    &mut || 0,
                    &mut charge,
                )
            }
        };
        self.scratch = args;
        self.scratch.clear();
        self.push(r?);
        Ok(())
    }

    /// `call_extern` of `func`, a function with effects or `cancel`, called at the
    /// instruction before `pc`: a slow effect or `cancel` that suspends the task takes
    /// the steps it did not count (`unused_steps`). Out of the path of the built-ins,
    /// which keep `limit` where they are.
    #[inline(never)]
    fn call_effect(
        &mut self,
        func: SymbolId,
        kind: Extern,
        args: &mut [Value],
        types: &[Ty],
        pc: usize,
    ) -> Result<Value, CallErr> {
        if self.observes && matches!(kind, Extern::Effect) {
            let (symbol, span) = at_pc(self.cur.chunk, pc);
            self.host.observe(Seen::At(symbol, span));
        }
        let (limit, steps) = (&mut self.limit, self.steps);
        let unused = &mut || unused_steps(limit, steps);
        call_extern(
            self.ws,
            func,
            kind,
            args,
            types,
            &mut *self.host,
            unused,
            &mut |_, _| Ok(()),
        )
    }

    /// `Op::ErrMade`: the `Err` on top was made at the instruction before `pc`. The
    /// caller has set `self.cur.pc` past the instruction.
    fn err_made(&mut self) {
        err_made(
            &mut self.error_path,
            &self.stack[self.cur.top - 1],
            at(&self.cur),
        );
    }

    /// `Op::ErrPassed`: a `?` at the instruction before `pc` returns the `Err` on top.
    /// An `Err` that is not the run's last one, such as one a prelude function written
    /// in Rust made, starts a path with no `made` position.
    fn err_passed(&mut self) {
        err_passed(
            &mut self.error_path,
            &self.stack[self.cur.top - 1],
            at(&self.cur),
        );
    }

    /// `Op::MakeList`: the list of the top `n` values. Not inlined into `do_op`, whose
    /// code for the other instructions is faster without it.
    #[inline(never)]
    fn make_list(&mut self, n: usize) {
        let items: Items = self.take_top(n).collect();
        self.push(Value::List(items));
    }

    /// `Op::Bit`, out of line, so that the code of the interpreter's loop does not grow.
    #[inline(never)]
    fn bit(&mut self, bit: BitOp, k: IntKind) -> Result<(), String> {
        let b = self.pop();
        let a = self.pop();
        self.push(Value::Int(int_bit(bit, k, a.as_int(), b.as_int())?));
        Ok(())
    }

    /// `Op::BitNot`, out of line as `bit` is.
    #[inline(never)]
    fn bit_not(&mut self, k: IntKind) {
        let a = self.pop();
        self.push(Value::Int(int_not(k, a.as_int())));
    }

    #[inline(always)]
    pub(crate) fn index(&mut self) -> Result<(), String> {
        let index = self.pop().as_int();
        let list = self.pop();
        let item = list_item(&list, index)?;
        self.push(item);
        Ok(())
    }

    /// Runs one instruction that does not jump, call, or return. `Err` is the message
    /// of a run-time error; `trap` adds the call stack.
    #[inline(always)]
    pub fn do_op(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::Const(i) => self.konst(i),
            Op::Unit => self.push(Value::Unit),
            Op::True => self.push(Value::Bool(true)),
            Op::False => self.push(Value::Bool(false)),
            Op::Load(s) => self.load(s),
            Op::Take(s) => self.take(s),
            Op::Store(s) => self.store(s),
            Op::Pop => {
                self.pop();
            }
            Op::Step => self.count_step()?,
            Op::DropOperands => {
                let operands = self.cur.base + self.cur.chunk.nlocals as usize;
                self.stack[operands..self.cur.top].fill(Value::Unit);
                self.cur.top = operands;
            }
            Op::Dup => self.push(self.stack[self.cur.top - 1].clone()),
            // `I64`, the common case: checked 64-bit arithmetic on the top of the stack,
            // without widening to 128 bits.
            Op::Add(Num::I64)
            | Op::Sub(Num::I64)
            | Op::Mul(Num::I64)
            | Op::Div(Num::I64)
            | Op::Rem(Num::I64) => self.i64_top(arith_of(op))?,
            Op::Lt(Num::I64) | Op::Le(Num::I64) | Op::Gt(Num::I64) | Op::Ge(Num::I64) => {
                let b = self.pop().as_int();
                let top = self.last_mut();
                let a = top.as_int();
                *top = Value::Bool(match op {
                    Op::Lt(_) => a < b,
                    Op::Le(_) => a <= b,
                    Op::Gt(_) => a > b,
                    _ => a >= b,
                });
            }
            // `F64` follows IEEE rules: no errors, so the top of the stack is updated in
            // place.
            Op::Add(Num::F64)
            | Op::Sub(Num::F64)
            | Op::Mul(Num::F64)
            | Op::Div(Num::F64)
            | Op::Rem(Num::F64) => self.f64_top(arith_of(op)),
            Op::Add(n) | Op::Sub(n) | Op::Mul(n) | Op::Div(n) | Op::Rem(n) => {
                let b = self.pop();
                let a = self.pop();
                let v = arith(op, n, &a, &b)?;
                self.push(v);
            }
            Op::Neg(Num::I64) => {
                let top = self.last_mut();
                match i64_neg(top.as_int()) {
                    Ok(v) => *top = Value::Int(v),
                    Err(m) => return Err(m.to_string()),
                }
            }
            Op::Neg(n) => {
                let a = self.pop();
                if n == Num::F64 {
                    self.push(Value::F64(-a.as_f64()));
                } else {
                    self.push(Value::Int(int_neg(n, a.as_int())?));
                }
            }
            Op::Lt(n) | Op::Le(n) | Op::Gt(n) | Op::Ge(n) => {
                let b = self.pop();
                let a = self.pop();
                self.push(Value::Bool(compare(op, n, &a, &b)));
            }
            Op::Bit(bit, k) => self.bit(bit, k)?,
            Op::BitNot(k) => self.bit_not(k),
            Op::Eq | Op::Ne => {
                let b = self.pop();
                let a = self.pop();
                let rel = if op == Op::Eq { Rel::Eq } else { Rel::Ne };
                self.push(Value::Bool(values_hold(rel, &a, &b)));
            }
            Op::Not => {
                let a = self.pop();
                self.push(Value::Bool(!a.as_bool()));
            }
            Op::Concat => {
                let b = self.pop();
                let a = self.pop();
                self.push(concat(&a, &b));
            }
            Op::CompareText(rel) => {
                let b = self.pop();
                let a = self.pop();
                self.push(Value::Bool(compare_text(rel, &a, &b)));
            }
            Op::EqInt | Op::NeInt => {
                let b = self.pop().as_int();
                let top = self.last_mut();
                let same = top.as_int() == b;
                *top = Value::Bool(if op == Op::EqInt { same } else { !same });
            }
            Op::TagIsLocal { slot, tag } => {
                let is = self.has_tag(slot, tag);
                self.push(Value::Bool(is));
            }
            Op::PayloadLocal { slot, index } => {
                let v = payload(&self.stack[self.cur.base + slot as usize], index);
                self.push(v);
            }
            Op::FieldLocal { slot, index } => self.field_local(slot, index),
            Op::AddLocal { slot, konst } => {
                let k = self.cur.chunk.consts[konst as usize].as_int();
                let local = &mut self.stack[self.cur.base + slot as usize];
                match local.as_int().checked_add(k) {
                    Some(v) => *local = Value::Int(v),
                    None => {
                        return Err(
                            "integer overflow: the result of `+` does not fit in I64".to_string()
                        );
                    }
                }
            }
            Op::I64Bin { op, dst, a, b } => self.i64_bin(op, dst, a, b)?,
            Op::F64Bin { op, dst, a, b } => self.f64_bin(op, dst, a, b),
            Op::I64Neg { dst, a } => {
                let x = num_at(&self.stack, self.cur.base, &self.cur.chunk.consts, a).as_int();
                match i64_neg(x) {
                    Ok(v) => set_int(&mut self.stack[self.cur.base + dst as usize], v),
                    Err(m) => return Err(m.to_string()),
                }
            }
            Op::F64Neg { dst, a } => {
                let x = num_at(&self.stack, self.cur.base, &self.cur.chunk.consts, a).as_f64();
                set_f64(&mut self.stack[self.cur.base + dst as usize], -x);
            }
            Op::MoveNum { dst, src } => {
                match *num_at(&self.stack, self.cur.base, &self.cur.chunk.consts, src) {
                    Value::Int(v) => set_int(&mut self.stack[self.cur.base + dst as usize], v),
                    Value::F64(v) => set_f64(&mut self.stack[self.cur.base + dst as usize], v),
                    ref other => panic!("moved {other:?}; the compiler moves only numbers"),
                }
            }
            Op::FuncRef(func) => {
                self.push(Value::Func(Func::new(Callee::Named(func), Vec::new())));
            }
            Op::MakeClosure { index, captures } => {
                let held: Vec<Value> = self.take_top(captures as usize).collect();
                let callee = Callee::Lambda {
                    owner: self.cur.chunk.symbol,
                    index,
                };
                self.push(Value::Func(Func::new(callee, held)));
            }
            Op::ListTakeAt => {
                let at = self.cur.top - 3;
                let index = self.stack[at + 1].as_int();
                let element = list_take_at(&mut self.stack[at], index)?;
                self.push(element);
            }
            Op::ListPutAt => {
                let value = self.pop();
                let index = self.pop().as_int();
                list_put_at(self.last_mut(), index, value);
            }
            Op::MapTakeAt => {
                let f = self.pop();
                let default = self.pop();
                let key = Key(self.pop());
                let value = map_take_at(self.last_mut(), &key, default);
                self.push(key.0);
                self.push(f);
                self.push(value);
            }
            Op::MapPutAt => {
                let value = self.pop();
                let key = Key(self.pop());
                map_put_at(self.last_mut(), key, value);
            }
            Op::CallExtern { func, argc, types } => self
                .call_builtin(func, argc, types, self.cur.pc)
                .map_err(|e| match e {
                    CallErr::Message(m) => m,
                    CallErr::Trap(t) => t.message,
                })?,
            Op::UpdateRecord { table, base_last } => {
                let chunk = self.cur.chunk;
                let positions = &chunk.updates[table as usize];
                let n = positions.len();
                let base = if base_last {
                    self.pop()
                } else {
                    let at = self.cur.top - n - 1;
                    std::mem::replace(&mut self.stack[at], Value::Unit)
                };
                let v = update_record(base, self.take_top(n), positions);
                if !base_last {
                    self.pop();
                }
                self.push(v);
            }
            Op::MakeRecord(n) => {
                let v = make_record(self.take_top(n as usize));
                self.push(v);
            }
            Op::Field(i) => {
                let record = self.pop();
                self.push(field(&record, i));
            }
            Op::TakeField { slot, field } => {
                let v = take_field(&mut self.stack[self.cur.base + slot as usize], field);
                self.push(v);
            }
            Op::MakeVariant { tag, n } => {
                let v = make_variant(tag, self.take_top(n as usize));
                self.push(v);
            }
            Op::TagIs(t) => {
                let v = self.pop();
                self.push(Value::Bool(tag_is(&v, t)));
            }
            Op::Payload(i) => {
                let v = self.pop();
                self.push(payload(&v, i));
            }
            Op::Trap(i) => return Err(self.cur.chunk.messages[i as usize].clone()),
            Op::MakeList(n) => self.make_list(n as usize),
            Op::Index => self.index()?,
            Op::ErrMade => self.err_made(),
            Op::ErrPassed => self.err_passed(),
            Op::ListLen => {
                let n = self.pop().as_list().len();
                self.push(Value::Int(n as i64));
            }
            Op::Jump(_)
            | Op::JumpIfFalse(_)
            | Op::JumpIfTrue(_)
            | Op::JumpUnlessI64 { .. }
            | Op::JumpUnlessTag { .. }
            | Op::JumpUnlessI64L { .. }
            | Op::JumpUnlessF64L { .. }
            | Op::Call { .. }
            | Op::CallValue(_)
            | Op::Spawn { .. }
            | Op::JobReturned
            | Op::CountedJobReturned
            | Op::Wait
            | Op::Channel(_)
            | Op::Select(_)
            | Op::Return => unreachable!("{op:?} changes control flow; do_op does not run it"),
        }
        Ok(())
    }
}

/// How many slots a frame of `chunk` takes: its locals, then its operands.
fn frame_size(chunk: &Chunk) -> usize {
    chunk.nlocals as usize + chunk.depths.max as usize
}

/// Takes a value out of a slot and leaves `Unit` there.
#[inline(always)]
fn take_unit(slot: &mut Value) -> Value {
    std::mem::replace(slot, Value::Unit)
}

/// The function to run: `spec` as `module.function`, or the only `main` outside the
/// prelude. It must take no parameters and return `Unit` or `Result<Unit, Text>`.
pub fn find_entry(ws: &Workspace, spec: Option<&str>) -> Result<SymbolId, String> {
    let id = match spec {
        Some(spec) => {
            let (m, n) = spec
                .split_once('.')
                .ok_or("write the entry as module.function")?;
            ws.lookup(m, n)
                .ok_or(format!("there is no function `{n}` in module `{m}`"))?
        }
        None => {
            let mains: Vec<SymbolId> = ws
                .functions_named("main")
                .into_iter()
                .filter(|&id| {
                    Some(
                        ws.headers[id as usize]
                            .as_ref()
                            .map_or(u32::MAX, |h| h.module),
                    ) != ws.prelude
                })
                .collect();
            match mains.as_slice() {
                [] => {
                    return Err(
                        "there is no function named `main`; name an entry as module.function"
                            .into(),
                    );
                }
                [one] => *one,
                many => {
                    let names: Vec<String> = many.iter().map(|&id| ws.qualified_name(id)).collect();
                    return Err(format!(
                        "more than one module has `main` ({}); name an entry as module.function",
                        names.join(", ")
                    ));
                }
            }
        }
    };
    match &ws.ifaces[id as usize] {
        Some(Iface::Function(_)) if is_entry(ws, id) => Ok(id),
        Some(Iface::Function(_)) => Err(format!(
            "the entry `{}` must take no parameters and return Unit or Result<Unit, Text>",
            ws.qualified_name(id)
        )),
        _ => Err(format!("`{}` is not a function", ws.qualified_name(id))),
    }
}

/// Whether a run may start at `id`: a function without parameters that returns `Unit` or
/// `Result<Unit, Text>`.
pub fn is_entry(ws: &Workspace, id: SymbolId) -> bool {
    matches!(&ws.ifaces[id as usize], Some(Iface::Function(sig))
        if sig.params.is_empty() && is_entry_return(&sig.ret))
}

/// Whether an entry may return `ty`: `Unit` or `Result<Unit, Text>`.
fn is_entry_return(ty: &Ty) -> bool {
    match ty {
        Ty::Unit => true,
        Ty::Result(ok, err) => **ok == Ty::Unit && **err == Ty::Text,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::LiveHost;
    use std::ffi::OsStr;

    #[test]
    fn a_loop_over_keys_keeps_no_value_that_can_hold_a_handle() {
        use crate::map::MapData;
        let listed = |value: Value, what| {
            let mut data = MapData::default();
            data.insert(Key(Value::Int(1)), value);
            let map = Value::Map(Map::from_data(data));
            let listed = map_listed(&map, what);
            let same = std::ptr::eq::<MapData>(&**map.as_map(), &**listed.as_map());
            assert_eq!(listed.as_map().len(), 1);
            same
        };
        let list = || Value::List([Value::Int(1)].into_iter().collect());
        let record = |field| Value::Record(Fields::from_exact([Value::Int(1), field]));
        assert!(listed(Value::text("a"), LIST_KEYS));
        assert!(listed(record(Value::text("a")), LIST_KEYS));
        assert!(!listed(list(), LIST_KEYS));
        assert!(!listed(record(list()), LIST_KEYS));
        assert!(listed(list(), LIST_VALUES));
    }

    #[test]
    fn a_split_with_no_separator_shares_the_input_until_a_write() {
        let input = Value::Bytes(Bytes::from_slice(b"source"));
        for sep in [b"".as_slice(), b".", b"source!"] {
            let output = bytes_split(&input, &Value::Bytes(Bytes::from_slice(sep)));
            let [part] = output.as_list().values() else {
                panic!()
            };
            assert_eq!(
                part.as_bytes().as_slice().as_ptr(),
                input.as_bytes().as_slice().as_ptr()
            );
            let mut changed = part.clone().into_bytes();
            changed.set(0, b'S');
            assert_eq!(changed.as_slice(), b"Source");
            assert_eq!(input.as_bytes().as_slice(), b"source");
        }
    }

    #[test]
    fn a_part_that_is_the_whole_text_shares_its_allocation() {
        for s in [
            "",
            "source",
            "é is not ASCII",
            "a longer text, with no such part",
        ] {
            let whole = Value::text(s);
            let none = Value::text("no part");
            let list = Value::List([whole.clone()].into_iter().collect());
            let length = text_length(&whole);
            let parts = [
                text_split(&whole, &Value::text("|"))
                    .unwrap()
                    .as_list()
                    .values()[0]
                    .clone(),
                text_split(&whole, &none).unwrap().as_list().values()[0].clone(),
                text_join(&list, &none),
                text_replace(&whole, &none, &whole).unwrap(),
                text_trim(&whole),
                text_trim_set(&whole, &Value::text("|")),
                text_slice(&whole, 0, length).unwrap(),
            ];
            for (i, part) in parts.iter().enumerate() {
                assert_eq!(part.as_text(), s, "{i}");
                assert_eq!(
                    part.as_text().as_ptr(),
                    whole.as_text().as_ptr(),
                    "{i}: {s}"
                );
            }
        }
    }

    /// The kind the typed form gives a value of type `t` of a prelude declaration: a type
    /// parameter, like every owned type, is an owned value.
    fn declared_kind(t: &Ty) -> tir::Kind {
        match t {
            Ty::Int(k) => tir::Kind::Int(*k),
            Ty::F64 => tir::Kind::F64,
            Ty::Bool => tir::Kind::Bool,
            Ty::Unit => tir::Kind::Unit,
            _ => tir::Kind::Value,
        }
    }

    #[test]
    fn the_table_of_built_ins_has_one_row_for_each_extern_function_of_the_prelude_as_it_is_declared()
     {
        let ws = Workspace::build(Vec::new(), 1).0;
        let prelude = ws.prelude.expect("the workspace has the prelude");
        let mut declared = Vec::new();
        for id in 0..ws.headers.len() {
            let (Some(h), Some(Iface::Function(sig))) = (&ws.headers[id], &ws.ifaces[id]) else {
                continue;
            };
            if h.module != prelude || !sig.is_extern {
                continue;
            }
            declared.push(h.name.to_string());
            let row = row(&h.name).unwrap_or_else(|| panic!("`{}` has no row", h.name));
            assert_eq!(row.params.len(), sig.params.len(), "{}", h.name);
            for (p, (name, t)) in row.params.iter().zip(&sig.params) {
                let want = match declared_kind(t) {
                    tir::Kind::Int(_) => vec![Param::I64],
                    tir::Kind::F64 => vec![Param::F64],
                    tir::Kind::Value => vec![Param::Read, Param::Take],
                    other => panic!("`{}` has a parameter of kind {other}", h.name),
                };
                assert!(want.contains(p), "`{}`: `{name}` is {p:?}", h.name);
            }
            assert_eq!(row.ret, declared_kind(&sig.ret), "{}", h.name);
            match row.runs {
                Runs::Host => assert!(
                    sig.effects.0 != 0 || h.name.as_ref() == "cancel",
                    "{}",
                    h.name
                ),
                Runs::Rust(b) => {
                    assert_eq!(sig.effects.0, 0, "{}", h.name);
                    assert_eq!(Builtin::of(&h.name), Some(b));
                    assert!(std::ptr::eq(b.row(), row), "{}", h.name);
                }
                Runs::Compiler => assert!(
                    matches!(
                        ws.call_kind(id as SymbolId),
                        crate::compile::CallKind::ListUpdate { .. }
                            | crate::compile::CallKind::MapUpdate { .. }
                            | crate::compile::CallKind::Wait
                            | crate::compile::CallKind::Channel(_)
                    ),
                    "{}",
                    h.name
                ),
            }
            // A function with effects takes its arguments in every mode, as before the
            // table.
            if row.runs == Runs::Host {
                assert!(!row.params.contains(&Param::Read), "{}", h.name);
            }
        }
        let names: Vec<&str> = BUILTINS.iter().map(|r| r.name).collect();
        assert_eq!(names, declared, "the rows follow the prelude's order");
    }

    #[test]
    fn each_number_row_runs_the_typed_built_in_of_its_name_with_its_kinds() {
        let mut seen = 0;
        for row in BUILTINS {
            let Runs::Rust(Builtin::Number(b)) = row.runs else {
                continue;
            };
            seen += 1;
            assert_eq!(tir::Builtin::of(row.name), Some(b), "{}", row.name);
            assert_eq!(b.name(), row.name);
            assert_eq!(b.params().len(), row.params.len(), "{}", row.name);
            assert!(b.params().iter().all(|k| matches!(k, tir::Kind::Int(_))));
            assert_eq!(b.ret(), row.ret, "{}", row.name);
            assert!(!row.fails, "{}", row.name);
        }
        assert_eq!(seen, 17);
        for b in tir::Builtin::ALL {
            if matches!(
                b,
                tir::Builtin::Convert { .. } | tir::Builtin::Wrapping { .. }
            ) {
                assert_eq!(
                    Builtin::of(b.name()),
                    Some(Builtin::Number(b)),
                    "{}",
                    b.name()
                );
            }
        }
    }

    #[test]
    fn the_mode_is_typed_when_rift_native_is_not_set_or_names_no_mode() {
        assert_eq!(Native::from_value(None), Native::Typed);
        assert_eq!(Native::from_value(Some(OsStr::new("fast"))), Native::Typed);
        for (name, mode) in [
            ("off", Native::Off),
            ("tir", Native::Tir),
            ("typed", Native::Typed),
        ] {
            assert_eq!(Native::from_value(Some(OsStr::new(name))), mode);
        }
    }

    /// What a machine asked of its effects, for the calls `Watched` keeps.
    #[derive(Debug, PartialEq)]
    enum Asked {
        GiveBack(u64),
        Ended,
        EnterJob,
        LeaveJob,
    }

    /// The effects of a task, which keep when the machine gave back steps, asked whether
    /// the run is over, and entered and left a job.
    struct Watched<'a, 'r, 'h> {
        here: &'a mut tasks::Here<'r, 'h>,
        asked: std::cell::RefCell<Vec<Asked>>,
    }

    impl Effects for Watched<'_, '_, '_> {
        fn effect(
            &mut self,
            name: &str,
            args: &[Value],
            unused: &mut dyn FnMut() -> u64,
        ) -> Result<Value, String> {
            self.here.effect(name, args, unused)
        }

        fn ended(&self) -> bool {
            self.asked.borrow_mut().push(Asked::Ended);
            self.here.ended()
        }

        fn finish(&mut self) -> Result<(), String> {
            self.here.finish()
        }

        fn take_steps(&mut self) -> Result<u64, String> {
            self.here.take_steps()
        }

        fn give_back(&mut self, steps: u64) {
            self.asked.get_mut().push(Asked::GiveBack(steps));
            self.here.give_back(steps)
        }

        fn spawn_job(
            &mut self,
            func: SymbolId,
            args: Vec<Value>,
            depth: usize,
            spawn: (SymbolId, Span),
            code: Option<tasks::JobCode>,
        ) -> Task {
            self.here.spawn_job(func, args, depth, spawn, code)
        }

        fn enter_job(&mut self, id: tasks::JobId) {
            self.asked.get_mut().push(Asked::EnterJob);
            self.here.enter_job(id)
        }

        fn leave_job(&mut self) {
            self.asked.get_mut().push(Asked::LeaveJob);
            self.here.leave_job()
        }

        fn take_job(&mut self, task: &Task) -> Option<tasks::Job> {
            self.here.take_job(task)
        }

        fn wait_running(&mut self, task: &Task) -> Result<(), String> {
            self.here.wait_running(task)
        }

        fn finished(&mut self, task: &Task, outcome: crate::value::Outcome) {
            self.here.finished(task, outcome)
        }

        fn make_channel(&mut self, capacity: i64) -> Result<crate::channel::Channel, String> {
            self.here.make_channel(capacity)
        }

        fn channel(&mut self, c: &crate::channel::Channel, op: crate::channel::Op) -> tasks::Tried {
            self.here.channel(c, op)
        }

        fn channel_wait(
            &mut self,
            c: &crate::channel::Channel,
            pending: tasks::Pending,
        ) -> Result<Option<Value>, String> {
            self.here.channel_wait(c, pending)
        }

        fn select(
            &mut self,
            arms: &mut [tasks::SelectArm<'_>],
            last: tasks::Last,
            at: (SymbolId, &[Span]),
            unused: &mut dyn FnMut() -> u64,
        ) -> Result<tasks::Chosen, String> {
            self.here.select(arms, last, at, unused)
        }
    }

    #[test]
    fn a_run_that_does_not_count_gives_back_no_steps_and_does_not_ask_whether_it_is_over_before_a_job_leaves()
     {
        // The entry waits for a task that returns, then for a task that waits for a task
        // that divides by zero. On one thread each `wait` runs the job in the waiter's
        // machine, so the error stops a job inside a `wait` two deep. A run that counts
        // each task's own steps (`tasks::Counted`) gives back the steps of a job before
        // the job leaves, at its return and at its error, and asks there whether the run
        // is over. A run that does not count must do neither: it asks once, after the
        // first job has left, as it did before a run could count.
        let src = "module t\n\n\
                   function fine(k: I64) -> I64 {\n  return k + 1\n}\n\n\
                   function inner(k: I64) -> I64 {\n  return 10 / k\n}\n\n\
                   function outer(k: I64) -> I64 {\n  return wait<I64>(spawn inner(k)) + 1\n}\n\n\
                   function main() -> I64 {\n  var a = wait<I64>(spawn fine(1))\n  \
                   return a + wait<I64>(spawn outer(0))\n}\n";
        let ws = Workspace::build(vec![("t.rift".to_string(), src.to_string())], 1).0;
        let entry = ws.lookup("t", "main").expect("the program defines t.main");
        for native in [Native::Off, Native::Tir] {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let limits = Limits {
                max_steps: None,
                native,
                tasks: 1,
            };
            let run = Run::new(&mut host, limits.max_steps, 1);
            let mut here = run.root();
            let mut watched = Watched {
                here: &mut here,
                asked: Default::default(),
            };
            let mut m = Machine::new(&ws, entry, Vec::new(), &mut watched, limits).unwrap();
            m.finish = false;
            let failed = m.run().expect_err("the division by zero stops the run");
            assert!(
                failed.message.contains("division by zero"),
                "{native:?}: {failed:?}"
            );
            drop(m);
            let asked = watched.asked.into_inner();
            let jobs = |a: &Asked| matches!(a, Asked::EnterJob | Asked::LeaveJob);
            let entered_and_left: Vec<&Asked> = asked.iter().filter(|a| jobs(a)).collect();
            assert_eq!(
                entered_and_left,
                [
                    &Asked::EnterJob,
                    &Asked::LeaveJob,
                    &Asked::EnterJob,
                    &Asked::EnterJob,
                    &Asked::LeaveJob,
                    &Asked::LeaveJob
                ],
                "{native:?}: {asked:?}"
            );
            // Up to the last job's leaving, no steps go back, at a return or at an error.
            let last_left = asked.iter().rposition(|a| *a == Asked::LeaveJob).unwrap();
            assert!(
                !asked[..last_left]
                    .iter()
                    .any(|a| matches!(a, Asked::GiveBack(_))),
                "{native:?}: {asked:?}"
            );
            // The error is in the third job. The machine asks whether the run is over
            // only after that job left, and once for the two jobs the error stops.
            let third = asked.iter().rposition(|a| *a == Asked::EnterJob).unwrap();
            let after_the_error: Vec<&Asked> = asked[third + 1..]
                .iter()
                .filter(|a| !matches!(a, Asked::GiveBack(_)))
                .collect();
            assert_eq!(
                after_the_error,
                [&Asked::LeaveJob, &Asked::Ended, &Asked::LeaveJob],
                "{native:?}: {asked:?}"
            );
        }
    }

    /// Runs `t.main` one instruction at a time in the bytecode interpreter, as
    /// `Machine::run` does in `off` mode, and checks after every return to a caller that
    /// no slot above the caller's operands holds a value. Returns the result and how many
    /// such returns ran.
    fn run_checking_returns(src: &str) -> (Result<Value, Trap>, usize) {
        let ws = Workspace::build(vec![("t.rift".to_string(), src.to_string())], 1).0;
        let entry = ws.lookup("t", "main").expect("the program defines t.main");
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: None,
            native: Native::Off,
            tasks: 1,
        };
        let run = Run::new(&mut host, limits.max_steps, 1);
        let mut here = run.root();
        let mut m = Machine::new(&ws, entry, Vec::new(), &mut here, limits).unwrap();
        let mut returns = 0;
        loop {
            let op = m.chunk().code[m.pc()];
            m.set_pc(m.pc() + 1);
            let done = match op {
                Op::Jump(t) => m.jump(t),
                Op::JumpIfFalse(t)
                | Op::JumpIfTrue(t)
                | Op::JumpUnlessI64 { target: t, .. }
                | Op::JumpUnlessTag { target: t, .. }
                | Op::JumpUnlessI64L { target: t, .. }
                | Op::JumpUnlessF64L { target: t, .. } => {
                    if m.branch(op) {
                        m.set_pc(t as usize);
                    }
                    Ok(())
                }
                Op::Call { func, argc } => m.call(func, argc),
                Op::CallValue(argc) => m.call_value(argc),
                Op::Return => {
                    let callee_base = m.cur.base;
                    match m.ret() {
                        Ok(Some(v)) => return (Ok(v), returns),
                        Ok(None) => {
                            returns += 1;
                            assert!(m.cur.top <= callee_base + 1);
                            assert!(
                                m.stack[m.cur.top..]
                                    .iter()
                                    .all(|v| matches!(v, Value::Unit)),
                                "a slot above the caller's operands holds a value after a return"
                            );
                            Ok(())
                        }
                        Err(message) => Err(message),
                    }
                }
                _ => m.do_op(op),
            };
            if let Err(message) = done {
                return (Err(m.trap(message)), returns);
            }
        }
    }

    #[test]
    fn a_return_releases_the_operands_a_try_leaves_below_the_result() {
        // The failed `?` in `h` returns with a list and a text still on the stack.
        let src = "module t

function g(x: I64) -> Result<I64, Text> {
  if x > 2 {
    return Err(\"too big\")
  }
  return Ok(x)
}

function f(xs: List<I64>, s: Text, n: I64) -> I64 {
  return list_length<I64>(xs) + text_length(s) + n
}

function h(x: I64) -> Result<I64, Text> {
  const xs = [x, x, x]
  return Ok(f(xs, \"ab\" + text_of_int(x), g(x)?))
}

function main() -> Result<I64, Text> {
  const a = h(1)?
  return h(a + 1)
}
";
        let (result, returns) = run_checking_returns(src);
        assert_eq!(result, Ok(Value::variant(1, vec![Value::text("too big")])));
        assert!(returns >= 5, "only {returns} returns ran");
    }

    // Only the machines that have machine code map executable memory.
    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    mod without_executable_memory {
        use super::*;

        /// `main` calls `g`, which calls `f` in a loop until `f` divides by zero.
        const THREE_DEEP: &str = "module t

function f(x: I64) -> I64 {
  return 100 / (x - 3)
}

function g(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    total = total + f(i)
    i = i + 1
  }
  return total
}

function main() -> Unit
effects { io }
{
  print(text_of_int(g(3)))
  print(text_of_int(g(5)))
}
";

        /// Runs `t.main` of `src` in `native` mode, and returns the result, the output, and
        /// the steps.
        fn run_mode(src: &str, native: Native) -> (Result<Value, Trap>, String, u64) {
            let ws = Workspace::build(vec![("t.rift".to_string(), src.to_string())], 1).0;
            let entry = ws.lookup("t", "main").expect("the program defines t.main");
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, false);
            let limits = Limits {
                max_steps: None,
                native,
                tasks: 1,
            };
            let (result, stats) = run_with_stats(&ws, entry, Vec::new(), &mut host, limits);
            drop(host);
            (result, String::from_utf8(out).unwrap(), stats.steps)
        }

        /// With no executable memory on this thread, a run in the default mode builds no
        /// machine code and runs in the typed interpreter. With one mapping, the graph has
        /// machine code. Both end as the bytecode interpreter's run does.
        #[test]
        fn a_run_without_executable_memory_runs_in_the_typed_interpreter() {
            let interpreted = run_mode(THREE_DEEP, Native::Off);
            assert_eq!(interpreted.1, "-183\n");
            assert_eq!(
                interpreted.0.as_ref().unwrap_err().message,
                "division by zero"
            );
            assert_eq!(interpreted.0.as_ref().unwrap_err().frames.len(), 3);
            for n in 0..=1 {
                let _limit = native::limit_mappings(n);
                assert_eq!(run_mode(THREE_DEEP, Native::Typed), interpreted, "{n}");
            }
        }

        /// The same, for a function value inside a prelude function.
        #[test]
        fn a_function_value_without_executable_memory_runs_in_the_typed_interpreter() {
            let src = "module t

function main() -> Unit
effects { io }
{
  const xs = list_map<I64, I64>([1, 2, 3], fn(x: I64) -> I64 { return x * 2 })
  print(text_of_int(xs[0] + xs[1] + xs[2]))
}
";
            let interpreted = run_mode(src, Native::Off);
            assert_eq!(interpreted.1, "12\n");
            for n in 0..=1 {
                let _limit = native::limit_mappings(n);
                assert_eq!(run_mode(src, Native::Typed), interpreted, "{n}");
            }
        }
    }

    /// A program that uses maps of every key type, across the size where an index
    /// starts, with removals, `map_update`, equality, and JSON objects.
    const MAPS: &str = r#"module t

function show(m: Map<I64, I64>) -> Text {
  var parts: List<Text> = []
  for k in map_keys<I64, I64>(m) {
    parts = list_push<Text>(parts, text_of_int(k) + "=" + text_of_int(map_get_or<I64, I64>(m, k, 0)))
  }
  return text_join(parts, ",")
}

function main() -> Unit
effects { io }
{
  var n = 0
  while n < 40 {
    var m = map_empty<I64, I64>()
    var i = 0
    while i < n {
      m = map_set<I64, I64>(m, i * i - 50, i)
      if i % 4 == 1 {
        m = map_remove<I64, I64>(m, (i - 1) * (i - 1) - 50)
      }
      i = i + 1
    }
    m = map_update<I64, I64>(m, 7, 100, fn(x: I64) -> I64 { return x + 1 })
    print(text_of_int(n) + ": " + show(m))
    n = n + 1
  }
  var t = map_empty<Text, I64>()
  var j = 0
  while j < 3000 {
    t = map_set<Text, I64>(t, text_of_int(j * 7919 % 3001), j)
    if j % 3 == 0 {
      t = map_remove<Text, I64>(t, text_of_int(j * 13 % 3001))
    }
    j = j + 1
  }
  print(text_join(map_keys<Text, I64>(t), ","))
  var vs: List<Text> = []
  for v in map_values<Text, I64>(t) {
    vs = list_push<Text>(vs, text_of_int(v))
  }
  print(text_join(vs, ","))
  var a = map_empty<Text, Bool>()
  var b = map_empty<Text, Bool>()
  var k = 0
  while k < 20 {
    a = map_set<Text, Bool>(a, text_of_int(k), k % 2 == 0)
    b = map_set<Text, Bool>(b, text_of_int(19 - k), (19 - k) % 2 == 0)
    k = k + 1
  }
  if a == b {
    print("equal")
  } else {
    print("different")
  }
  var flags = map_empty<Bool, Text>()
  flags = map_set<Bool, Text>(flags, true, "yes")
  flags = map_set<Bool, Text>(flags, false, "no")
  print(text_join(map_values<Bool, Text>(flags), " "))
  match json_parse("[{\"b\":1,\"a\":2,\"c\":{\"z\":[],\"y\":null}},{\"a\":1,\"a\":3}]") {
    Ok(v) => print(json_text(v))
    Err(e) => print(e)
  }
}
"#;

    /// The output and result of `MAPS` in `native` mode, stopped after `steps` if set.
    fn run_maps(native: Native, steps: Option<u64>) -> (String, String) {
        let ws = Workspace::build(vec![("t.rift".to_string(), MAPS.to_string())], 1).0;
        let entry = ws.lookup("t", "main").expect("the program defines t.main");
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: steps,
            native,
            tasks: 1,
        };
        let r = run(&ws, entry, Vec::new(), &mut host, limits);
        drop(host);
        let r = match r {
            Ok(v) => format!("{v:?}"),
            Err(t) => t.message,
        };
        (String::from_utf8(out).unwrap(), r)
    }

    #[test]
    fn a_program_gives_the_same_output_under_two_hash_secrets() {
        use crate::hash::with_secret;
        let one = [0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210];
        let two = [0x9e37_79b9_7f4a_7c15, 0x0bad_f00d_c0ff_ee00];
        let full = with_secret(one, || run_maps(Native::Off, None));
        assert!(full.0.contains("equal\nyes no\n"), "{}", full.0);
        for native in [Native::Off, Native::Tir, Native::Typed] {
            for steps in [None, Some(1_000), Some(50_000), Some(400_000)] {
                let a = with_secret(one, || run_maps(native, steps));
                let b = with_secret(two, || run_maps(native, steps));
                assert!(a == b, "{native:?} at {steps:?} steps");
                if steps.is_none() {
                    assert!(a == full, "{native:?}");
                }
            }
        }
    }
}
