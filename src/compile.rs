//! Compiles one checked function body to stack bytecode. The compiler reads the
//! checker's `Annotations` for every type, field position, variant tag, and call
//! target, so it never resolves a name itself.

use std::collections::HashMap;

use crate::ast::*;
use crate::check::{Annotations, IntKind, Res, SymbolId, Ty};
use crate::liveness;
use crate::span::Span;
use crate::value::Value;

/// The number type an arithmetic or comparison instruction works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Num {
    I32,
    I64,
    U8,
    U32,
    U64,
    F64,
}

impl Num {
    pub fn name(self) -> &'static str {
        match self {
            Num::I32 => "I32",
            Num::I64 => "I64",
            Num::U8 => "U8",
            Num::U32 => "U32",
            Num::U64 => "U64",
            Num::F64 => "F64",
        }
    }

    fn of(t: &Ty) -> Num {
        match t {
            Ty::Int(IntKind::I32) => Num::I32,
            Ty::Int(IntKind::I64) => Num::I64,
            Ty::Int(IntKind::U8) => Num::U8,
            Ty::Int(IntKind::U32) => Num::U32,
            Ty::Int(IntKind::U64) => Num::U64,
            Ty::F64 => Num::F64,
            other => panic!("arithmetic on {other:?}; the checker should prevent this"),
        }
    }
}

/// `Op::CallExtern::types` for a call without recorded type arguments.
pub const NO_TYPES: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rel {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

/// The arithmetic operator of `Op::I64Bin` and `Op::F64Bin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// A bit operator on integers: `&`, `|`, `^`, `<<`, and `>>`. A shift's count is an
/// `I64`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BitOp {
    And,
    Or,
    Xor,
    Shl,
    Shr,
}

impl BitOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BitOp::And => "&",
            BitOp::Or => "|",
            BitOp::Xor => "^",
            BitOp::Shl => "<<",
            BitOp::Shr => ">>",
        }
    }

    /// The operator of a bit expression.
    pub fn of(op: BinOp) -> Option<BitOp> {
        Some(match op {
            BinOp::BitAnd => BitOp::And,
            BinOp::BitOr => BitOp::Or,
            BinOp::BitXor => BitOp::Xor,
            BinOp::Shl => BitOp::Shl,
            BinOp::Shr => BitOp::Shr,
            _ => return None,
        })
    }
}

/// Where a typed instruction reads a number: a local slot, or a constant of the chunk.
/// Bit 15 marks a constant; the other bits are the slot or the constant's index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Src(u16);

impl Src {
    /// Slots and constant indexes must be below this to fit in a `Src`.
    pub const LIMIT: usize = 0x8000;
    const CONST: u16 = 0x8000;

    pub fn local(slot: usize) -> Src {
        assert!(slot < Self::LIMIT, "slot {slot} does not fit in a Src");
        Src(slot as u16)
    }

    pub fn constant(index: usize) -> Src {
        assert!(
            index < Self::LIMIT,
            "constant {index} does not fit in a Src"
        );
        Src(index as u16 | Self::CONST)
    }

    pub fn is_const(self) -> bool {
        self.0 & Self::CONST != 0
    }

    /// The slot, or the index into `Chunk::consts`.
    pub fn index(self) -> usize {
        (self.0 & !Self::CONST) as usize
    }
}

/// How a call of a named function compiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallKind {
    /// A function with a body: `Op::Call`.
    Body,
    /// A prelude function the interpreter runs: `Op::CallExtern`.
    Extern,
    /// `list_update`. `set` is `list_set`, for the plain form.
    ListUpdate { set: SymbolId },
    /// `map_update`. `get_or` is `map_get_or` and `set` is `map_set`, for the plain form.
    MapUpdate { get_or: SymbolId, set: SymbolId },
    /// `wait`: `Op::Wait`.
    Wait,
    /// `channel`, `send`, `receive`, and `close`: `Op::Channel`.
    Channel(ChannelOp),
    /// A network prelude function that may also stand as a `select` arm (`net_accept`,
    /// `net_read`, `udp_recv`); outside `select` it compiles as `CallKind::Extern`.
    NetSelect(NetSelectOp),
    /// `list_range`. A `for` over the call counts from its start to its end and makes no
    /// list; anywhere else it compiles as `CallKind::Extern`.
    ListRange,
}

/// The start and the end of the `list_range` call that `iter`, the list of a `for`, is.
/// Such a loop counts and makes no list, in every mode and in every backend.
pub(crate) fn range_bounds(
    f: &FnDef,
    ann: &Annotations,
    call_kind: impl Fn(SymbolId) -> CallKind,
    iter: ExprId,
) -> Option<[ExprId; 2]> {
    let ExprKind::Call { args, .. } = &f.exprs[iter.0 as usize].kind else {
        return None;
    };
    let &Res::Call(func) = &ann.res[iter.0 as usize] else {
        return None;
    };
    match args[..] {
        [start, end] if call_kind(func) == CallKind::ListRange => Some([start, end]),
        _ => None,
    }
}

/// A socket-reading built-in that may stand as an arm of a `select`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetSelectOp {
    Accept,
    Read,
    UdpRecv,
}

/// A channel built-in, as an instruction runs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelOp {
    /// `channel<T>(capacity)`: pops the capacity and pushes the new channel.
    Make,
    /// `send<T>(c, v)`: pops the value and the channel, and pushes `()`.
    Send,
    /// `receive<T>(c)`: pops the channel and pushes the `Option` it got.
    Receive,
    /// `close<T>(c)`: pops the channel and pushes `()`.
    Close,
}

impl ChannelOp {
    /// How many operands the instruction pops.
    pub fn args(self) -> usize {
        match self {
            ChannelOp::Send => 2,
            _ => 1,
        }
    }
}

/// An arm of a `select`, as `Op::Select` reads its operands (plan 095).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectKind {
    /// `receive<T>(c)`: the channel.
    Receive,
    /// `send<T>(c, v)`: the channel, then the value.
    Send,
    /// `wait<T>(t)`: the task.
    Wait,
    /// `net_accept(l)`: the listener.
    NetAccept,
    /// `net_read(c, max)`: the connection, then the maximum bytes.
    NetRead,
    /// `udp_recv(s, max)`: the UDP socket, then the maximum bytes.
    UdpRecv,
    /// `after ms`: the milliseconds.
    After,
    /// `otherwise`: no operand.
    Otherwise,
}

impl SelectKind {
    /// How many operands the arm has.
    pub fn args(self) -> usize {
        match self {
            SelectKind::Receive | SelectKind::Wait | SelectKind::NetAccept | SelectKind::After => 1,
            SelectKind::Send | SelectKind::NetRead | SelectKind::UdpRecv => 2,
            SelectKind::Otherwise => 0,
        }
    }

    /// Whether the arm is an operation: a `receive`, `send`, `wait`, `net_accept`,
    /// `net_read`, or `udp_recv`.
    pub fn is_operation(self) -> bool {
        matches!(
            self,
            SelectKind::Receive
                | SelectKind::Send
                | SelectKind::Wait
                | SelectKind::NetAccept
                | SelectKind::NetRead
                | SelectKind::UdpRecv
        )
    }
}

/// The arms of one `select`, in written order, for `Op::Select`: what each is, and where
/// it is in the source (the call of an operation, the head of `after` or `otherwise`).
#[derive(Clone, Debug, PartialEq)]
pub struct SelectTable {
    pub kinds: Box<[SelectKind]>,
    pub spans: Box<[Span]>,
    /// The spans as `tasks::Effects::select` takes them: each operation's, in order, then
    /// the one of `after` or `otherwise`.
    pub at: Box<[Span]>,
}

impl SelectTable {
    pub fn new(kinds: Vec<SelectKind>, spans: Vec<Span>) -> SelectTable {
        let of = |operation: bool| {
            (kinds.iter().zip(spans.iter()))
                .filter(move |(k, _)| k.is_operation() == operation)
                .map(|(_, s)| *s)
        };
        let at = of(true).chain(of(false)).collect();
        SelectTable {
            kinds: kinds.into(),
            spans: spans.into(),
            at,
        }
    }

    /// How many operands the instruction pops.
    pub fn args(&self) -> usize {
        self.kinds.iter().map(|k| k.args()).sum()
    }

    /// How many arms are operations.
    pub fn operations(&self) -> usize {
        self.kinds.iter().filter(|k| k.is_operation()).count()
    }
}

/// The number a `select` gives for the arm it took (`Op::Select`, the typed form's
/// `Selected`), with `operations` arms that are operations: the place of an operation
/// among them, from 0; `operations` for `after` and `otherwise`; and for a `send` arm
/// whose channel is closed, `operations + 1` plus its place, where the program stops with
/// `channel::SEND_CLOSED`.
pub fn select_closed(operations: usize, arm: usize) -> i64 {
    (operations + 1 + arm) as i64
}

/// Switches for the compiler. The default is what programs run with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Compile `I64` and `F64` arithmetic on locals to the typed instructions. Tests turn
    /// this off to compare the two kinds of code.
    pub typed_arith: bool,
    /// Compile `list_update` and `map_update` to the take and put instructions. Tests
    /// turn this off to compare with the plain form, `list_set` of `f` of the element.
    pub update_ops: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            typed_arith: true,
            update_ops: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Const(u32),
    Unit,
    True,
    False,
    Load(u32),
    /// Pushes a local's value and leaves `Unit` in the slot, so the value has one fewer
    /// reference. Used at a variable's last read and for record literal temporaries.
    Take(u32),
    Store(u32),
    Pop,
    /// Counts a step, for a call that the compiler writes out in other instructions.
    Step,
    /// Drops every operand of the current frame and leaves the locals. A `?` that
    /// returns through the `ensures` checks emits it, so the checks start with no
    /// operands.
    DropOperands,
    Dup,
    Add(Num),
    Sub(Num),
    Mul(Num),
    Div(Num),
    Rem(Num),
    Neg(Num),
    /// Pops two integers of the kind and pushes `a op b`. A shift pops an `I64` count
    /// and stops the program when it is below 0 or not below the kind's width.
    Bit(BitOp, IntKind),
    /// Pops an integer of the kind and pushes it with every bit flipped.
    BitNot(IntKind),
    Lt(Num),
    Le(Num),
    Gt(Num),
    Ge(Num),
    Eq,
    Ne,
    Not,
    Concat,
    /// Pops two texts and pushes how they order, by Unicode code point.
    CompareText(Rel),
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    Call {
        func: SymbolId,
        argc: u16,
    },
    /// A prelude function. `types` indexes `Chunk::types`, the call's type arguments,
    /// or is `NO_TYPES` when the function does not need them.
    CallExtern {
        func: SymbolId,
        argc: u16,
        types: u32,
    },
    Return,
    MakeRecord(u16),
    Field(u16),
    /// Pushes field `field` of the record in slot `slot`. When the slot holds the only
    /// reference to the record, the value is moved out and the field is left as `Unit`;
    /// the compiler emits this only where nothing reads that field again.
    TakeField {
        slot: u32,
        field: u16,
    },
    MakeVariant {
        tag: u16,
        n: u16,
    },
    /// Pops a variant and pushes whether its tag is this tag.
    TagIs(u16),
    /// Pops a variant and pushes its n-th value.
    Payload(u16),
    /// Stops the program with `messages[i]`.
    Trap(u32),
    /// Pops n values and pushes a list of them, in order.
    MakeList(u32),
    /// Pops an index and a list and pushes the element. Stops the program when the
    /// index is outside the list.
    Index,
    /// Pops a list and pushes its length.
    ListLen,
    /// Leaves the operands as they are. The `Err` on top of the stack was just made at
    /// this position: it becomes the run's last `Err`, with no `?` passed yet.
    ErrMade,
    /// Leaves the operands as they are. The `Err` on top of the stack is returned by
    /// the `?` at this position: it is added to the run's last `Err`.
    ErrPassed,
    /// Pops `captures` values and pushes function value `index` of this definition
    /// holding them.
    MakeClosure {
        index: u32,
        captures: u16,
    },
    /// Pushes a named function as a value.
    FuncRef(SymbolId),
    /// A record update. The stack holds the record to copy and the values of the
    /// written fields, in written order; the record is above the values when
    /// `base_last`. Writes the values at `Chunk::updates[table]` into the record, in
    /// place when nothing else refers to it, and pushes it.
    UpdateRecord {
        table: u32,
        base_last: bool,
    },
    /// Pops two integers and pushes whether they are equal, or not equal.
    EqInt,
    NeInt,
    /// Pops two `I64`s and jumps to `target` unless `a rel b` holds. `Eq` and `Ne`
    /// apply to every integer kind.
    JumpUnlessI64 {
        rel: Rel,
        target: u32,
    },
    /// Adds the `I64` constant `konst` to local `slot`, stopping on overflow.
    AddLocal {
        slot: u32,
        konst: u32,
    },
    /// Pushes whether the variant in local `slot` has case `tag`.
    TagIsLocal {
        slot: u32,
        tag: u16,
    },
    /// Jumps to `target` unless the variant in local `slot` has case `tag`.
    JumpUnlessTag {
        slot: u32,
        tag: u16,
        target: u32,
    },
    /// Pushes value `index` of the variant in local `slot`.
    PayloadLocal {
        slot: u32,
        index: u16,
    },
    /// Pushes field `index` of the record in local `slot`.
    FieldLocal {
        slot: u32,
        index: u16,
    },
    /// Pops `argc` arguments and a function value, and calls it.
    CallValue(u16),
    /// `spawn`: pops `argc` arguments, makes a task whose job calls `func` with them, puts
    /// it on the run's queue, and pushes the task. It counts a step and checks the nesting
    /// as `Call` does.
    Spawn {
        func: SymbolId,
        argc: u16,
    },
    /// The one instruction of the frame that the call of a job a `wait` runs returns into
    /// (`vm::job_return`): the task holds the result on top, and the frame that waits gets
    /// it. The compiler never writes it.
    JobReturned,
    /// `JobReturned` for a job of a run that counts each task's own steps
    /// (`tasks::Counted`, `vm::counted_job_return`): the job first gives back the steps
    /// it took and did not count. The compiler never writes it.
    CountedJobReturned,
    /// `wait`: pops a task and pushes its result, or stops the program with its error.
    Wait,
    /// A channel built-in (`ChannelOp`): pops its operands and pushes its result, after
    /// it waits when the channel is full or empty. It counts a step, as a built-in does.
    Channel(ChannelOp),
    /// `select` (plan 095): pops the operands of the arms of `Chunk::selects[i]`, in
    /// written order, waits until the first arm can go on, performs its operation, and
    /// pushes the `Option` a `receive` arm got (`()` for every other arm), then the
    /// number of the arm (`select_closed`). A `wait` arm is only found finished: the
    /// `Wait` in the arm's code reads the result. It counts a step.
    Select(u32),
    /// The stack holds a list, an index, and a function value. Stops the program when
    /// the index is outside the list. Otherwise it moves the element out of the list,
    /// which keeps a `Unit` in its place, and pushes it. The first half of
    /// `list_update`; `ListPutAt` fills the place again.
    ListTakeAt,
    /// The stack holds a list, an index, and a value. Pops the value and the index and
    /// stores the value in the list at the index.
    ListPutAt,
    /// The stack holds a map, a key, a default, and a function value. Replaces the
    /// default with the key's value, moved out of the map and leaving a `Unit` in its
    /// place, or keeps the default when the key is new. The first half of `map_update`;
    /// the stack is then the map, the key, the function value, and the value.
    MapTakeAt,
    /// The stack holds a map, a key, and a value. Pops the value and the key and stores
    /// the value for the key; a new key goes last.
    MapPutAt,
    /// `dst = a op b` on `I64`, stopping on overflow and on division by zero.
    I64Bin {
        op: Arith,
        dst: u16,
        a: Src,
        b: Src,
    },
    /// `dst = a op b` on `F64`.
    F64Bin {
        op: Arith,
        dst: u16,
        a: Src,
        b: Src,
    },
    /// `dst = -a` on `I64`, stopping on overflow.
    I64Neg {
        dst: u16,
        a: Src,
    },
    /// `dst = -a` on `F64`.
    F64Neg {
        dst: u16,
        a: Src,
    },
    /// Copies an `I64` or `F64` into local `dst`.
    MoveNum {
        dst: u16,
        src: Src,
    },
    /// Jumps to `target` unless `a rel b` holds, on `I64`.
    JumpUnlessI64L {
        rel: Rel,
        a: Src,
        b: Src,
        target: u32,
    },
    /// Jumps to `target` unless `a rel b` holds, on `F64`. A comparison with NaN is false,
    /// except `Ne`.
    JumpUnlessF64L {
        rel: Rel,
        a: Src,
        b: Src,
        target: u32,
    },
}

/// Bytecode for one function. `spans[i]` is the source of `code[i]`, relative to the
/// definition's text.
#[derive(Debug)]
pub struct Chunk {
    pub symbol: SymbolId,
    pub code: Vec<Op>,
    pub spans: Vec<Span>,
    pub consts: Vec<Value>,
    pub messages: Vec<String>,
    /// Type arguments of calls to prelude functions that need them, like `list_sort`.
    pub types: Vec<Box<[Ty]>>,
    /// For each record update, the declaration positions of the written fields, in
    /// written order.
    pub updates: Vec<Box<[u16]>>,
    /// The arms of each `select`, which `Op::Select` names.
    pub selects: Vec<SelectTable>,
    pub nparams: u16,
    pub nlocals: u32,
    /// The function values written in this definition, at any depth, by the index
    /// `Op::MakeClosure` names. Empty in a function value's own chunk.
    pub lambdas: Vec<std::sync::Arc<Chunk>>,
    /// The definition's `example` lines, or a law's `requires` lines, in written order.
    /// Empty in other chunks.
    pub examples: Vec<ExampleCode>,
    /// How many operands are on the stack before each instruction, and the most at
    /// any point. Computed when the chunk is built.
    pub depths: crate::depth::Depths,
}

impl Chunk {
    fn empty(symbol: SymbolId) -> Chunk {
        Chunk {
            symbol,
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
        }
    }
}

/// The bytecode of one `example` line, or of one `requires` line of a law. Each chunk
/// returns a value; its function values are in the definition's chunk.
#[derive(Debug)]
pub struct ExampleCode {
    /// Returns the condition. An example's takes no arguments; a law's takes the law's
    /// parameters.
    pub test: Chunk,
    /// For a comparison of numbers, `Bool`s, or `Text`: each side by itself, and their
    /// type.
    pub sides: Option<(Chunk, Chunk, Ty)>,
}

/// Whether an example that compares values of type `t` reports the two values.
fn shows_sides(t: &Ty) -> bool {
    matches!(t, Ty::Int(_) | Ty::F64 | Ty::Bool | Ty::Text)
}

struct Gen<'a> {
    symbol: SymbolId,
    f: &'a FnDef,
    ann: &'a Annotations,
    text: &'a str,
    call_kind: &'a dyn Fn(SymbolId) -> CallKind,
    code: Vec<Op>,
    spans: Vec<Span>,
    consts: Vec<Value>,
    messages: Vec<String>,
    types: Vec<Box<[Ty]>>,
    updates: Vec<Box<[u16]>>,
    selects: Vec<SelectTable>,
    /// Names in scope and their slots. Slots are never reused.
    scope: Vec<Local<'a>>,
    nlocals: u32,
    /// Where `return` stores its value when `ensures` must run first.
    result_slot: Option<u32>,
    /// Jumps from each `return` to the `ensures` checks.
    to_epilogue: Vec<usize>,
    /// For each enclosing loop, the jumps that `break` and `continue` emitted.
    loops: Vec<LoopJumps>,
    /// How many value blocks (`ExprKind::Block`) enclose the statement compiled, whose
    /// `return` may leave operands below its value.
    value_blocks: u32,
    /// Variable reads after which the variable is not read again; see `liveness`.
    last_reads: std::collections::HashSet<ExprId>,
    /// Field reads that move the field out of a local record; see `liveness::field_takes`.
    field_takes: std::collections::HashSet<ExprId>,
    /// Captures after which the variable is not read again; see `liveness::last_captures`.
    last_captures: std::collections::HashSet<(ExprId, Box<str>)>,
    /// The definition's function values compiled so far.
    lambdas: Vec<Chunk>,
    /// The furthest position a jump targets so far. Instructions are not merged across
    /// it.
    labels: usize,
    options: Options,
    /// Temporary slots for the typed instructions that are free to use. They hold only
    /// numbers.
    free_temps: Vec<u32>,
}

/// The number type that typed instructions compute.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NumTy {
    I64,
    F64,
}

/// A number computed by typed instructions: a constant, a local, or a temporary slot
/// that the user of the value frees.
#[derive(Clone, Copy)]
struct Operand {
    src: Src,
    temp: bool,
}

/// The most nodes in one expression that typed instructions lower. Together with the
/// limit on slots and constants at the start of an expression, this keeps every slot and
/// constant index inside a `Src`.
const MAX_LOWERED_NODES: usize = 0x1000;
const LOWER_ROOM: usize = 0x2000;

fn arith_of(op: BinOp) -> Option<Arith> {
    match op {
        BinOp::Add => Some(Arith::Add),
        BinOp::Sub => Some(Arith::Sub),
        BinOp::Mul => Some(Arith::Mul),
        BinOp::Div => Some(Arith::Div),
        BinOp::Rem => Some(Arith::Rem),
        _ => None,
    }
}

fn rel_of(op: BinOp) -> Option<Rel> {
    match op {
        BinOp::Lt => Some(Rel::Lt),
        BinOp::Le => Some(Rel::Le),
        BinOp::Gt => Some(Rel::Gt),
        BinOp::Ge => Some(Rel::Ge),
        BinOp::Eq => Some(Rel::Eq),
        BinOp::Ne => Some(Rel::Ne),
        _ => None,
    }
}

/// A slot with a name in scope. Hidden slots, such as a `for` loop's list, have names
/// that start with `$`.
struct Local<'a> {
    name: &'a str,
    slot: u32,
    /// Whether the slot can hold a list or map, directly or inside another value. Such a
    /// slot is emptied when its scope ends, so its value does not keep a list or map
    /// shared and a later `list_push` or `map_set` does not copy it.
    clear: bool,
}

/// Whether a value of type `t` can hold a list or map.
fn may_hold_list(t: &Ty) -> bool {
    !matches!(
        t,
        Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::F64 | Ty::Text | Ty::Error
    )
}

#[derive(Default)]
struct LoopJumps {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    /// The scope length when the loop body started. `break` and `continue` empty the
    /// slots above it.
    scope: usize,
}

/// Compiles a function whose body checked clean. `text` is the definition's source.
pub fn compile(
    symbol: SymbolId,
    f: &FnDef,
    ann: &Annotations,
    text: &str,
    call_kind: &dyn Fn(SymbolId) -> CallKind,
    options: Options,
) -> Chunk {
    build(symbol, f, ann, text, call_kind, options, false)
}

/// Compiles a law whose body checked clean. Its `requires` lines do not stop the
/// program: each is a chunk in `examples` that the store runs before the body.
pub fn compile_law(
    symbol: SymbolId,
    f: &FnDef,
    ann: &Annotations,
    text: &str,
    call_kind: &dyn Fn(SymbolId) -> CallKind,
    options: Options,
) -> Chunk {
    build(symbol, f, ann, text, call_kind, options, true)
}

fn build(
    symbol: SymbolId,
    f: &FnDef,
    ann: &Annotations,
    text: &str,
    call_kind: &dyn Fn(SymbolId) -> CallKind,
    options: Options,
    law: bool,
) -> Chunk {
    let last_reads = liveness::last_reads(f, ann);
    let field_takes = liveness::field_takes(f, ann, &last_reads);
    let mut g = Gen::new(symbol, f, ann, text, call_kind, last_reads, field_takes);
    g.options = options;
    g.last_captures = liveness::last_captures(f, ann);
    for (p, _) in &f.params {
        g.declare(&p.text, false);
    }
    if !law {
        for &r in &f.requires {
            g.contract(r, "requires");
        }
    }
    if !f.ensures.is_empty() || !f.inout_params.is_empty() {
        g.result_slot = Some(g.declare("$result", false));
    }
    let body = f.body.as_ref().expect("extern functions have no bytecode");
    g.block(body);
    // A `Unit` function can end without `return`.
    let end = Span::new(body.span.end as usize - 1, body.span.end as usize);
    g.emit(Op::Unit, end);
    g.ret(end);
    if let Some(slot) = g.result_slot {
        let epilogue = g.here();
        for j in std::mem::take(&mut g.to_epilogue) {
            g.patch(j, epilogue);
        }
        if !f.ensures.is_empty() {
            g.scope.push(Local {
                name: "result",
                slot,
                clear: false,
            });
            for &e in &f.ensures {
                g.contract(e, "ensures");
            }
        }
        if f.inout_params.is_empty() {
            g.emit(Op::Load(slot), end);
        } else {
            g.emit(Op::Take(slot), end);
            for &pidx in &f.inout_params {
                g.emit(Op::Take(pidx as u32), end);
            }
            g.emit(Op::MakeRecord((1 + f.inout_params.len()) as u16), end);
        }
        g.emit(Op::Return, end);
    }
    let examples = if law {
        f.requires.iter().map(|&e| g.condition(e)).collect()
    } else {
        f.examples.iter().map(|&e| g.example(e)).collect()
    };
    let lambdas = std::mem::take(&mut g.lambdas);
    let mut chunk = g.into_chunk(f.params.len());
    chunk.lambdas = lambdas.into_iter().map(std::sync::Arc::new).collect();
    chunk.examples = examples;
    chunk
}

impl<'a> Gen<'a> {
    fn new(
        symbol: SymbolId,
        f: &'a FnDef,
        ann: &'a Annotations,
        text: &'a str,
        call_kind: &'a dyn Fn(SymbolId) -> CallKind,
        last_reads: std::collections::HashSet<ExprId>,
        field_takes: std::collections::HashSet<ExprId>,
    ) -> Gen<'a> {
        Gen {
            symbol,
            f,
            ann,
            text,
            call_kind,
            code: Vec::new(),
            spans: Vec::new(),
            consts: Vec::new(),
            messages: Vec::new(),
            types: Vec::new(),
            updates: Vec::new(),
            selects: Vec::new(),
            scope: Vec::new(),
            nlocals: 0,
            result_slot: None,
            to_epilogue: Vec::new(),
            loops: Vec::new(),
            value_blocks: 0,
            last_reads,
            field_takes,
            last_captures: std::collections::HashSet::new(),
            lambdas: Vec::new(),
            labels: 0,
            options: Options::default(),
            free_temps: Vec::new(),
        }
    }

    fn into_chunk(self, nparams: usize) -> Chunk {
        let mut chunk = Chunk {
            code: self.code,
            spans: self.spans,
            consts: self.consts,
            messages: self.messages,
            types: self.types,
            updates: self.updates,
            selects: self.selects,
            nparams: nparams as u16,
            nlocals: self.nlocals,
            ..Chunk::empty(self.symbol)
        };
        // Depths that cannot be computed are a compiler bug, not a program error.
        let text = self.text;
        chunk.depths = crate::depth::depths(&chunk).unwrap_or_else(|m| {
            panic!(
                "the operand depths of symbol {} (`{}`) cannot be computed: {m}\n{:#?}",
                self.symbol,
                text.lines().next().unwrap_or(""),
                chunk.code
            )
        });
        chunk
    }

    /// Compiles a function value into its own chunk, then pushes its captures and
    /// builds the value. Its slots are its parameters, then its captures.
    fn lambda(&mut self, id: ExprId, l: &'a Lambda, span: Span) {
        let captures: &'a [Box<str>] = self.ann.captures.get(&id.0).map_or(&[], Vec::as_slice);
        for c in captures {
            let slot = self.slot(c);
            // Moving the value is safe for any type: the analysis says nothing reads the
            // variable again. The type test used for name reads is an optimization and is
            // not needed here.
            if self.last_captures.contains(&(id, c.clone())) {
                self.emit(Op::Take(slot), span);
            } else {
                self.emit(Op::Load(slot), span);
            }
        }
        let index = self.lambdas.len();
        // Reserve the index; nested function values compile while this one does.
        self.lambdas.push(Chunk::empty(self.symbol));
        let last_reads = liveness::last_reads_in(self.f, self.ann, &l.body);
        let field_takes = liveness::field_takes_in(self.f, self.ann, &l.body, &last_reads);
        let mut child = Gen::new(
            self.symbol,
            self.f,
            self.ann,
            self.text,
            self.call_kind,
            last_reads,
            field_takes,
        );
        child.options = self.options;
        child.last_captures = liveness::last_captures_in(self.f, self.ann, &l.body);
        child.lambdas = std::mem::take(&mut self.lambdas);
        for (p, _) in &l.params {
            child.declare(&p.text, false);
        }
        for c in captures {
            child.declare(c, false);
        }
        child.block(&l.body);
        let end = Span::new(l.body.span.end as usize - 1, l.body.span.end as usize);
        child.emit(Op::Unit, end);
        child.emit(Op::Return, end);
        self.lambdas = std::mem::take(&mut child.lambdas);
        self.lambdas[index] = child.into_chunk(l.params.len());
        self.emit(
            Op::MakeClosure {
                index: index as u32,
                captures: captures.len() as u16,
            },
            span,
        );
    }

    /// Compiles an `example` condition, and the sides of a comparison that shows them.
    fn example(&mut self, e: ExprId) -> ExampleCode {
        let test = self.standalone(e);
        let sides = match &self.ex(e).kind {
            ExprKind::Binary(op, l, r) if rel_of(*op).is_some() && shows_sides(self.ty(*l)) => {
                let t = self.ty(*l).clone();
                Some((self.standalone(*l), self.standalone(*r), t))
            }
            _ => None,
        };
        ExampleCode { test, sides }
    }

    /// Compiles a law's `requires` condition as a chunk that takes the law's parameters
    /// and returns the condition. Its function values join this definition's.
    fn condition(&mut self, e: ExprId) -> ExampleCode {
        let mut child = Gen::new(
            self.symbol,
            self.f,
            self.ann,
            self.text,
            self.call_kind,
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
        );
        child.options = self.options;
        child.lambdas = std::mem::take(&mut self.lambdas);
        for (p, _) in &self.f.params {
            child.declare(&p.text, false);
        }
        child.expr(e);
        child.emit(Op::Return, self.ex(e).span);
        self.lambdas = std::mem::take(&mut child.lambdas);
        ExampleCode {
            test: child.into_chunk(self.f.params.len()),
            sides: None,
        }
    }

    /// Compiles one expression that reads no locals as a chunk with no parameters that
    /// returns its value. Its function values join this definition's.
    fn standalone(&mut self, e: ExprId) -> Chunk {
        let mut child = Gen::new(
            self.symbol,
            self.f,
            self.ann,
            self.text,
            self.call_kind,
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
        );
        child.options = self.options;
        child.lambdas = std::mem::take(&mut self.lambdas);
        child.expr(e);
        child.emit(Op::Return, self.ex(e).span);
        self.lambdas = std::mem::take(&mut child.lambdas);
        child.into_chunk(0)
    }

    fn emit(&mut self, op: Op, span: Span) -> usize {
        if let Some(at) = self.fuse(op) {
            return at;
        }
        self.code.push(op);
        self.spans.push(span);
        self.code.len() - 1
    }

    /// Merges `op` into the instructions just before it when they form a common
    /// pattern, and returns the merged instruction's index. Never merges across a
    /// position that a jump targets.
    fn fuse(&mut self, op: Op) -> Option<usize> {
        let len = self.code.len();
        match (op, self.code.last().copied()) {
            // `a < b` then a branch on it: one instruction.
            (
                Op::JumpIfFalse(target),
                Some(
                    Op::Lt(Num::I64)
                    | Op::Le(Num::I64)
                    | Op::Gt(Num::I64)
                    | Op::Ge(Num::I64)
                    | Op::EqInt
                    | Op::NeInt,
                ),
            ) if self.labels < len => {
                let rel = match self.code[len - 1] {
                    Op::Lt(_) => Rel::Lt,
                    Op::Le(_) => Rel::Le,
                    Op::Gt(_) => Rel::Gt,
                    Op::Ge(_) => Rel::Ge,
                    Op::EqInt => Rel::Eq,
                    _ => Rel::Ne,
                };
                self.code[len - 1] = Op::JumpUnlessI64 { rel, target };
                Some(len - 1)
            }
            // Reading one part of a local without copying the whole value.
            (Op::TagIs(tag), Some(Op::Load(slot))) if self.labels < len => {
                self.code[len - 1] = Op::TagIsLocal { slot, tag };
                Some(len - 1)
            }
            (Op::Payload(i), Some(Op::Load(slot))) if self.labels < len => {
                self.code[len - 1] = Op::PayloadLocal { slot, index: i };
                Some(len - 1)
            }
            (Op::Field(i), Some(Op::Load(slot))) if self.labels < len => {
                self.code[len - 1] = Op::FieldLocal { slot, index: i };
                Some(len - 1)
            }
            // A case test then a branch on it: one instruction.
            (Op::JumpIfFalse(target), Some(Op::TagIsLocal { slot, tag })) if self.labels < len => {
                self.code[len - 1] = Op::JumpUnlessTag { slot, tag, target };
                Some(len - 1)
            }
            // `x = x + k` on an `I64` local: one instruction.
            (Op::Store(slot), Some(Op::Add(Num::I64))) if len >= 3 && self.labels + 2 < len => {
                match (self.code[len - 3], self.code[len - 2]) {
                    (Op::Load(s), Op::Const(k))
                        if s == slot && matches!(self.consts[k as usize], Value::Int(_)) =>
                    {
                        self.code.truncate(len - 3);
                        self.spans.truncate(len - 2);
                        self.code.push(Op::AddLocal { slot, konst: k });
                        Some(len - 3)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn patch(&mut self, at: usize, target: usize) {
        let t = target as u32;
        self.code[at] = match self.code[at] {
            Op::Jump(_) => Op::Jump(t),
            Op::JumpIfFalse(_) => Op::JumpIfFalse(t),
            Op::JumpIfTrue(_) => Op::JumpIfTrue(t),
            Op::JumpUnlessI64 { rel, .. } => Op::JumpUnlessI64 { rel, target: t },
            Op::JumpUnlessTag { slot, tag, .. } => Op::JumpUnlessTag {
                slot,
                tag,
                target: t,
            },
            Op::JumpUnlessI64L { rel, a, b, .. } => Op::JumpUnlessI64L {
                rel,
                a,
                b,
                target: t,
            },
            Op::JumpUnlessF64L { rel, a, b, .. } => Op::JumpUnlessF64L {
                rel,
                a,
                b,
                target: t,
            },
            other => panic!("patching {other:?}, which is not a jump"),
        };
    }

    /// The position of the next instruction, as a jump target.
    fn here(&mut self) -> usize {
        self.labels = self.labels.max(self.code.len());
        self.code.len()
    }

    fn constant(&mut self, v: Value, span: Span) {
        let i = self.consts.len() as u32;
        self.consts.push(v);
        self.emit(Op::Const(i), span);
    }

    fn trap(&mut self, message: String, span: Span) {
        let i = self.messages.len() as u32;
        self.messages.push(message);
        self.emit(Op::Trap(i), span);
    }

    fn declare(&mut self, name: &'a str, clear: bool) -> u32 {
        let slot = self.nlocals;
        self.nlocals += 1;
        self.scope.push(Local { name, slot, clear });
        slot
    }

    /// Ends the scope of every local after `mark`, emptying the slots that can hold a list.
    fn end_scope(&mut self, mark: usize, span: Span) {
        let ended: Vec<u32> = self.scope[mark..]
            .iter()
            .filter(|l| l.clear)
            .map(|l| l.slot)
            .collect();
        for slot in ended.into_iter().rev() {
            self.clear(slot, span);
        }
        self.scope.truncate(mark);
    }

    fn slot(&self, name: &str) -> u32 {
        self.scope
            .iter()
            .rev()
            .find(|l| l.name == name)
            .map(|l| l.slot)
            .unwrap_or_else(|| panic!("`{name}` is not in scope; the checker should prevent this"))
    }

    fn source(&self, span: Span) -> &'a str {
        self.text
            .get(span.start as usize..span.end as usize)
            .unwrap_or("?")
    }

    fn ex(&self, id: ExprId) -> &'a Expr {
        &self.f.exprs[id.0 as usize]
    }

    fn ty(&self, id: ExprId) -> &'a Ty {
        &self.ann.tys[id.0 as usize]
    }

    fn res(&self, id: ExprId) -> &'a Res {
        &self.ann.res[id.0 as usize]
    }

    /// A `requires` or `ensures` check: stops the program when the condition is false.
    fn contract(&mut self, cond: ExprId, kind: &str) {
        let span = self.ex(cond).span;
        self.expr(cond);
        let skip = self.emit(Op::JumpIfTrue(0), span);
        let msg = format!("`{kind} {}` failed", self.source(span));
        self.trap(msg, span);
        let after = self.here();
        self.patch(skip, after);
    }

    /// Returns the value on top of the stack, running `ensures` checks first.
    fn ret(&mut self, span: Span) {
        self.ret_from(span, false);
    }

    /// Like `ret`. With `drop_operands`, the operands below the value are dropped
    /// before the `ensures` checks, which must start with none. A plain `Return` drops
    /// them itself.
    fn ret_from(&mut self, span: Span, drop_operands: bool) {
        match self.result_slot {
            Some(slot) => {
                self.emit(Op::Store(slot), span);
                if drop_operands {
                    self.emit(Op::DropOperands, span);
                }
                let j = self.emit(Op::Jump(0), span);
                self.to_epilogue.push(j);
            }
            None => {
                self.emit(Op::Return, span);
            }
        }
    }

    fn block(&mut self, b: &'a Block) {
        let mark = self.scope.len();
        for s in &b.stmts {
            self.stmt(s);
        }
        let end = Span::new(b.span.end.saturating_sub(1) as usize, b.span.end as usize);
        self.end_scope(mark, end);
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Let {
                name, value, span, ..
            } => {
                if &*name.text != "_"
                    && let Some(kind) = self.typed_tree(*value)
                {
                    // The name is in scope only after its value is computed.
                    let slot = self.nlocals;
                    self.nlocals += 1;
                    self.lower(*value, kind, Some(slot as u16));
                    self.scope.push(Local {
                        name: &name.text,
                        slot,
                        clear: false,
                    });
                    return;
                }
                self.expr(*value);
                if &*name.text == "_" {
                    self.emit(Op::Pop, *span);
                } else {
                    let clear = may_hold_list(self.ty(*value));
                    let slot = self.declare(&name.text, clear);
                    self.emit(Op::Store(slot), *span);
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => {
                let slot = self.slot(&target.text);
                if let Some(kind) = self.typed_tree(*value) {
                    self.lower(*value, kind, Some(slot as u16));
                    return;
                }
                self.expr(*value);
                self.emit(Op::Store(slot), *span);
            }
            Stmt::If {
                cond, then, els, ..
            } => {
                let span = self.ex(*cond).span;
                let to_else = self.branch_unless(*cond, span);
                self.block(then);
                match els.as_deref() {
                    None => {
                        let after = self.here();
                        self.patch(to_else, after);
                    }
                    Some(e) => {
                        let to_end = self.emit(Op::Jump(0), span);
                        let else_start = self.here();
                        self.patch(to_else, else_start);
                        match e {
                            Else::Block(b) => self.block(b),
                            Else::If(s) => self.stmt(s),
                        }
                        let after = self.here();
                        self.patch(to_end, after);
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                let span = self.ex(*cond).span;
                let start = self.here();
                let to_end = self.branch_unless(*cond, span);
                let mark = self.scope.len();
                self.open_loop(mark);
                self.block(body);
                self.emit(Op::Jump(start as u32), span);
                let after = self.here();
                self.patch(to_end, after);
                self.end_loop(start, after);
            }
            Stmt::For {
                name, iter, body, ..
            } => {
                let span = self.ex(*iter).span;
                let outer = self.scope.len();
                let range = range_bounds(self.f, self.ann, self.call_kind, *iter);
                // What the index is compared with: the end of a range, or the list, whose
                // length is read before each element.
                let bound = if let Some([start, end]) = range {
                    self.expr(start);
                    self.expr(end);
                    self.emit(Op::Step, span);
                    self.declare("$end", false)
                } else {
                    self.expr(*iter);
                    self.declare("$list", true)
                };
                self.emit(Op::Store(bound), span);
                let index = self.declare("$index", false);
                if range.is_none() {
                    self.constant(Value::Int(0), span);
                }
                self.emit(Op::Store(index), span);
                let start = self.here();
                self.emit(Op::Load(index), span);
                self.emit(Op::Load(bound), span);
                if range.is_none() {
                    self.emit(Op::ListLen, span);
                }
                self.emit(Op::Lt(Num::I64), span);
                let to_end = self.emit(Op::JumpIfFalse(0), span);
                let mark = self.scope.len();
                if range.is_none() {
                    self.emit(Op::Load(bound), name.span);
                }
                self.emit(Op::Load(index), name.span);
                if range.is_none() {
                    self.emit(Op::Index, name.span);
                }
                self.open_loop(mark);
                if &*name.text == "_" {
                    self.emit(Op::Pop, name.span);
                } else {
                    let clear = match self.ty(*iter) {
                        Ty::List(t) => may_hold_list(t),
                        _ => true,
                    };
                    let slot = self.declare(&name.text, clear);
                    self.emit(Op::Store(slot), name.span);
                }
                self.block(body);
                self.end_scope(mark, span);
                let next = self.here();
                self.emit(Op::Load(index), span);
                self.constant(Value::Int(1), span);
                self.emit(Op::Add(Num::I64), span);
                self.emit(Op::Store(index), span);
                self.emit(Op::Jump(start as u32), span);
                let after = self.here();
                self.patch(to_end, after);
                self.end_loop(next, after);
                self.end_scope(outer, span);
            }
            Stmt::Break { span } => {
                self.clear_loop_scope(*span);
                let j = self.emit(Op::Jump(0), *span);
                self.loops
                    .last_mut()
                    .expect("the checker allows `break` only in a loop")
                    .breaks
                    .push(j);
            }
            Stmt::Continue { span } => {
                self.clear_loop_scope(*span);
                let j = self.emit(Op::Jump(0), *span);
                self.loops
                    .last_mut()
                    .expect("the checker allows `continue` only in a loop")
                    .continues
                    .push(j);
            }
            Stmt::Match {
                scrut, arms, span, ..
            } => self.match_stmt(*scrut, arms, *span),
            Stmt::Return { value, span } => {
                match value {
                    Some(v) => self.expr(*v),
                    None => {
                        self.emit(Op::Unit, *span);
                    }
                }
                // Inside a value block, operands of the expression around it may be on
                // the stack, as for `?`.
                self.ret_from(*span, self.value_blocks > 0);
            }
            Stmt::Expr { expr, span } => {
                self.expr(*expr);
                self.emit(Op::Pop, *span);
            }
            Stmt::Select { select, .. } => self.select(select, |g, b| g.block(b)),
            Stmt::Consume { .. } | Stmt::Lemma { .. } => {}
        }
    }

    fn open_loop(&mut self, scope: usize) {
        self.loops.push(LoopJumps {
            scope,
            ..LoopJumps::default()
        });
    }

    fn clear(&mut self, slot: u32, span: Span) {
        self.emit(Op::Unit, span);
        self.emit(Op::Store(slot), span);
    }

    /// Empties the slots declared inside the innermost loop's body, which `break` and
    /// `continue` leave. A `for` loop's own list is declared before the body: it stays
    /// for `continue`, and `break` jumps to the code that empties it.
    fn clear_loop_scope(&mut self, span: Span) {
        let from = self.loops.last().map_or(self.scope.len(), |l| l.scope);
        let slots: Vec<u32> = self.scope[from..]
            .iter()
            .filter(|l| l.clear)
            .map(|l| l.slot)
            .collect();
        for slot in slots.into_iter().rev() {
            self.clear(slot, span);
        }
    }

    /// Points the innermost loop's `continue` jumps at `next` and its `break` jumps at
    /// `after`.
    fn end_loop(&mut self, next: usize, after: usize) {
        let jumps = self.loops.pop().expect("a loop is open");
        for j in jumps.continues {
            self.patch(j, next);
        }
        for j in jumps.breaks {
            self.patch(j, after);
        }
    }

    /// A slot that only this call's code uses.
    fn temp(&mut self) -> u32 {
        let slot = self.nlocals;
        self.nlocals += 1;
        slot
    }

    /// `list_update(items, index, f)` as `list_set(items, index, f(items[index]))`. Each
    /// argument is evaluated once, in order, and `index` is checked before `f` runs.
    fn list_update_plain(&mut self, args: &[ExprId], set: SymbolId, span: Span) {
        for &a in args {
            self.expr(a);
        }
        let (list, index, f, result) = (self.temp(), self.temp(), self.temp(), self.temp());
        for slot in [f, index, list] {
            self.emit(Op::Store(slot), span);
        }
        self.emit(Op::Take(f), span);
        self.emit(Op::Load(list), span);
        self.emit(Op::Load(index), span);
        self.emit(Op::Index, span);
        self.emit(Op::CallValue(1), span);
        self.emit(Op::Store(result), span);
        for slot in [list, index, result] {
            self.emit(Op::Take(slot), span);
        }
        self.emit(
            Op::CallExtern {
                func: set,
                argc: 3,
                types: NO_TYPES,
            },
            span,
        );
    }

    /// `map_update(map, key, default, f)` as
    /// `map_set(map, key, f(map_get_or(map, key, default)))`. Each argument is evaluated
    /// once, in order.
    fn map_update_plain(&mut self, args: &[ExprId], get_or: SymbolId, set: SymbolId, span: Span) {
        for &a in args {
            self.expr(a);
        }
        let (map, key, default, f, result) = (
            self.temp(),
            self.temp(),
            self.temp(),
            self.temp(),
            self.temp(),
        );
        for slot in [f, default, key, map] {
            self.emit(Op::Store(slot), span);
        }
        self.emit(Op::Take(f), span);
        self.emit(Op::Load(map), span);
        self.emit(Op::Load(key), span);
        self.emit(Op::Take(default), span);
        self.emit(
            Op::CallExtern {
                func: get_or,
                argc: 3,
                types: NO_TYPES,
            },
            span,
        );
        self.emit(Op::CallValue(1), span);
        self.emit(Op::Store(result), span);
        for slot in [map, key, result] {
            self.emit(Op::Take(slot), span);
        }
        self.emit(
            Op::CallExtern {
                func: set,
                argc: 3,
                types: NO_TYPES,
            },
            span,
        );
    }

    /// Between `ListTakeAt` and `ListPutAt` the list on the stack has a `Unit` where the
    /// element was. Nothing reads it: no variable holds the list (it was moved, or
    /// `ListTakeAt` made a private copy), and the function value runs above it on the
    /// stack.
    fn list_update(&mut self, args: &[ExprId], set: SymbolId, span: Span) {
        if !self.options.update_ops {
            return self.list_update_plain(args, set, span);
        }
        for &a in args {
            self.expr(a);
        }
        self.emit(Op::ListTakeAt, span);
        self.emit(Op::CallValue(1), span);
        self.emit(Op::ListPutAt, span);
    }

    /// The same for the map: `MapTakeAt` leaves a `Unit` in the value's place until
    /// `MapPutAt`.
    fn map_update(&mut self, args: &[ExprId], get_or: SymbolId, set: SymbolId, span: Span) {
        if !self.options.update_ops {
            return self.map_update_plain(args, get_or, set, span);
        }
        for &a in args {
            self.expr(a);
        }
        self.emit(Op::MapTakeAt, span);
        self.emit(Op::CallValue(1), span);
        self.emit(Op::MapPutAt, span);
    }

    fn emit_call(&mut self, id: ExprId, args: &[ExprId], span: Span) {
        let argc = args.len() as u16;
        match self.res(id) {
            Res::Call(func) => {
                let op = if matches!(
                    (self.call_kind)(*func),
                    CallKind::Extern | CallKind::NetSelect(_) | CallKind::ListRange
                ) {
                    let types = match self.ann.call_types.get(&id.0) {
                        Some(t) => {
                            self.types.push(t.clone());
                            (self.types.len() - 1) as u32
                        }
                        None => NO_TYPES,
                    };
                    Op::CallExtern {
                        func: *func,
                        argc,
                        types,
                    }
                } else {
                    Op::Call { func: *func, argc }
                };
                self.emit(op, span);
            }
            Res::Variant(tag) => {
                self.emit(Op::MakeVariant { tag: *tag, n: argc }, span);
                // Tag 1 is `Err` only in a `Result`: a union can have a tag 1 too.
                if *tag == 1 && matches!(self.ty(id), Ty::Result(..)) {
                    self.emit(Op::ErrMade, span);
                }
            }
            Res::Nominal => {}
            Res::Refine(range) => {
                let IntRange { lo, hi } = *range;
                let num = Num::of(self.ty(args[0]));
                self.emit(Op::Dup, span);
                self.constant(Value::Int(lo), span);
                self.emit(Op::Ge(num), span);
                let low = self.emit(Op::JumpIfFalse(0), span);
                self.emit(Op::Dup, span);
                self.constant(Value::Int(hi), span);
                self.emit(Op::Le(num), span);
                let high = self.emit(Op::JumpIfFalse(0), span);
                self.emit(Op::MakeVariant { tag: 0, n: 1 }, span);
                let done = self.emit(Op::Jump(0), span);
                let none = self.here();
                self.patch(low, none);
                self.patch(high, none);
                self.emit(Op::Pop, span);
                self.emit(Op::MakeVariant { tag: 1, n: 0 }, span);
                let end = self.here();
                self.patch(done, end);
            }
            other => panic!("call resolved to {other:?}"),
        }
    }

    /// Pushes the value at `path` inside the match temporary: each step takes one value
    /// out of a case.
    fn load_path(&mut self, tmp: u32, path: &[u16], span: Span) {
        self.emit(Op::Load(tmp), span);
        for &i in path {
            self.emit(Op::Payload(i), span);
        }
    }

    /// Emits the tests of `pat`, outer cases first, so a value is read only after its
    /// case is known. Each failed test jumps to a jump in `fails`.
    fn pattern_tests(
        &mut self,
        pat: &Pattern,
        tmp: u32,
        path: &mut Vec<u16>,
        fails: &mut Vec<usize>,
    ) {
        let span = pat.span;
        match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) => return,
            PatKind::Or(alts) => {
                // Each alternative but the last jumps to the next one when it fails and
                // to `matched` when it succeeds. The last one fails the whole pattern.
                let mut matched = Vec::new();
                let (last, first) = alts.split_last().expect("an or-pattern has alternatives");
                for alt in first {
                    let mut next = Vec::new();
                    self.pattern_tests(alt, tmp, path, &mut next);
                    matched.push(self.emit(Op::Jump(0), span));
                    let here = self.here();
                    for j in next {
                        self.patch(j, here);
                    }
                }
                self.pattern_tests(last, tmp, path, fails);
                let here = self.here();
                for j in matched {
                    self.patch(j, here);
                }
                return;
            }
            PatKind::Ctor { args, .. } => {
                let tag = *self
                    .ann
                    .patterns
                    .get(&span.start)
                    .expect("the checker records every pattern's tag");
                self.load_path(tmp, path, span);
                self.emit(Op::TagIs(tag), span);
                fails.push(self.emit(Op::JumpIfFalse(0), span));
                for (i, a) in args.iter().enumerate() {
                    path.push(i as u16);
                    self.pattern_tests(a, tmp, path, fails);
                    path.pop();
                }
                return;
            }
            PatKind::Int { value, negative } => {
                self.load_path(tmp, path, span);
                // A `U64` above `i64::MAX` is stored as its bit pattern.
                let v = if *negative {
                    (*value as i128).wrapping_neg() as i64
                } else {
                    *value as i64
                };
                self.constant(Value::Int(v), span);
            }
            PatKind::Text(t) => {
                self.load_path(tmp, path, span);
                self.constant(Value::text(t), span);
            }
            PatKind::Bool(b) => {
                self.load_path(tmp, path, span);
                self.emit(if *b { Op::True } else { Op::False }, span);
            }
        }
        self.emit(Op::Eq, span);
        fails.push(self.emit(Op::JumpIfFalse(0), span));
    }

    /// Stores each value that `pat` binds in a new local.
    fn pattern_binds(&mut self, pat: &'a Pattern, tmp: u32, path: &mut Vec<u16>) {
        match &pat.kind {
            PatKind::Bind(n) => {
                self.load_path(tmp, path, n.span);
                let clear = self
                    .ann
                    .bindings
                    .get(&n.span.start)
                    .is_none_or(may_hold_list);
                let slot = self.declare(&n.text, clear);
                self.emit(Op::Store(slot), n.span);
            }
            PatKind::Ctor { args, .. } => {
                for (i, a) in args.iter().enumerate() {
                    path.push(i as u16);
                    self.pattern_binds(a, tmp, path);
                    path.pop();
                }
            }
            _ => {}
        }
    }

    /// A binding can own a list or map that the arm then updates. Drop
    /// the extra reference in the match slot once all bindings exist.
    /// Scalar arms share the normal clear at the end of the match.
    fn bind_arm(&mut self, pat: &'a Pattern, tmp: u32) {
        let mark = self.scope.len();
        self.pattern_binds(pat, tmp, &mut Vec::new());
        if self.scope[mark..].iter().any(|binding| binding.clear) {
            self.clear(tmp, pat.span);
        }
    }

    fn match_stmt(&mut self, scrut: ExprId, arms: &'a [Arm], span: Span) {
        let outer = self.scope.len();
        self.expr(scrut);
        let tmp = self.declare("$match", true);
        self.emit(Op::Store(tmp), span);
        let mut to_end = Vec::new();
        for arm in arms {
            let mark = self.scope.len();
            let pspan = arm.pat.span;
            let mut fails = Vec::new();
            self.pattern_tests(&arm.pat, tmp, &mut Vec::new(), &mut fails);
            self.bind_arm(&arm.pat, tmp);
            self.block(&arm.body);
            self.end_scope(mark, pspan);
            to_end.push(self.emit(Op::Jump(0), pspan));
            let next = self.here();
            for j in fails {
                self.patch(j, next);
            }
        }
        // The checker proves the match is exhaustive.
        self.trap("no `match` arm matched".into(), span);
        let after = self.here();
        for j in to_end {
            self.patch(j, after);
        }
        self.end_scope(outer, span);
    }

    /// Like `match_stmt`, but each arm leaves its value on the stack.
    /// A value block: its statements, then its value, or `()` after a last statement.
    /// Out of line, so that the frame of `expr` stays as it was.
    #[inline(never)]
    fn value_block(&mut self, b: &'a Block, value: Option<ExprId>, span: Span) {
        let mark = self.scope.len();
        self.value_blocks += 1;
        for s in &b.stmts {
            self.stmt(s);
        }
        self.value_blocks -= 1;
        match value {
            Some(v) => self.expr(v),
            // After a block that returns, this is never reached.
            None => {
                self.emit(Op::Unit, span);
            }
        }
        let end = Span::new(b.span.end.saturating_sub(1) as usize, b.span.end as usize);
        self.end_scope(mark, end);
    }

    fn match_expr(&mut self, scrut: ExprId, arms: &'a [(Pattern, ExprId)], span: Span) {
        let outer = self.scope.len();
        self.expr(scrut);
        let tmp = self.declare("$match", true);
        self.emit(Op::Store(tmp), span);
        let mut to_end = Vec::new();
        for (pat, value) in arms {
            let mark = self.scope.len();
            let mut fails = Vec::new();
            self.pattern_tests(pat, tmp, &mut Vec::new(), &mut fails);
            self.bind_arm(pat, tmp);
            self.expr(*value);
            self.end_scope(mark, pat.span);
            to_end.push(self.emit(Op::Jump(0), pat.span));
            let next = self.here();
            for j in fails {
                self.patch(j, next);
            }
        }
        self.trap("no `match` arm matched".into(), span);
        let after = self.here();
        for j in to_end {
            self.patch(j, after);
        }
        self.end_scope(outer, span);
    }

    /// A `select` (plan 095): the operands of every arm in written order (the channel of
    /// a `receive`, the channel and the value of a `send`, the task of a `wait`, the
    /// milliseconds of `after`), then `Op::Select`, which waits and leaves what a
    /// `receive` arm got and the number of the arm taken. Then, for each arm in order, a
    /// test of that number, the arm's name, and its body, which `body` compiles: a block
    /// for a statement, a value left on the stack for a `select` used as a value.
    ///
    /// A `wait` arm keeps its task in a slot: `Op::Select` only finds the task finished,
    /// and the `Wait` at the start of the arm's code reads the result, or stops with the
    /// task's error, as a `wait` alone does. After the arms come the stops of the `send`
    /// arms whose channel is closed (`select_closed`), each at its arm's call.
    fn select<B>(&mut self, s: &'a Select<B>, mut body: impl FnMut(&mut Self, &'a B)) {
        let span = s.kw;
        let outer = self.scope.len();
        let mut kinds = Vec::with_capacity(s.arms.len());
        let mut spans = Vec::with_capacity(s.arms.len());
        // The slot of the task of each `wait` arm, by the arm's place.
        let mut tasks: Vec<(usize, u32)> = Vec::new();
        for (i, arm) in s.arms.iter().enumerate() {
            match arm.on {
                SelectOn::Call(call) => {
                    let (ExprKind::Call { args, .. }, Res::Call(func)) =
                        (&self.ex(call).kind, self.res(call))
                    else {
                        panic!("an arm of a `select` the checker did not resolve");
                    };
                    let kind = match (self.call_kind)(*func) {
                        CallKind::Channel(ChannelOp::Receive) => SelectKind::Receive,
                        CallKind::Channel(ChannelOp::Send) => SelectKind::Send,
                        CallKind::Wait => SelectKind::Wait,
                        CallKind::NetSelect(NetSelectOp::Accept) => SelectKind::NetAccept,
                        CallKind::NetSelect(NetSelectOp::Read) => SelectKind::NetRead,
                        CallKind::NetSelect(NetSelectOp::UdpRecv) => SelectKind::UdpRecv,
                        other => panic!("an arm of a `select` is {other:?}; `SEL001`"),
                    };
                    assert_eq!(args.len(), kind.args(), "`{kind:?}` with another arity");
                    let at = self.ex(call).span;
                    for &a in args {
                        self.expr(a);
                    }
                    if kind == SelectKind::Wait {
                        let slot = self.declare("$select", true);
                        self.emit(Op::Dup, at);
                        self.emit(Op::Store(slot), at);
                        tasks.push((i, slot));
                    }
                    kinds.push(kind);
                    spans.push(at);
                }
                SelectOn::After(ms) => {
                    self.expr(ms);
                    kinds.push(SelectKind::After);
                    spans.push(arm.span);
                }
                SelectOn::Otherwise => {
                    kinds.push(SelectKind::Otherwise);
                    spans.push(arm.span);
                }
            }
        }
        let table = SelectTable::new(kinds, spans);
        let operations = table.operations();
        self.emit(Op::Select(self.selects.len() as u32), span);
        // Before the arms, whose bodies may hold a `select` of their own.
        self.selects.push(table.clone());
        let index = self.temp();
        self.emit(Op::Store(index), span);
        let value = self.declare("$select", true);
        self.emit(Op::Store(value), span);
        let mut to_end = Vec::new();
        let mut operation = 0;
        for (i, arm) in s.arms.iter().enumerate() {
            let (kind, at) = (table.kinds[i], table.spans[i]);
            let number = match kind.is_operation() {
                true => {
                    operation += 1;
                    operation - 1
                }
                false => operations,
            };
            self.emit(Op::Load(index), at);
            self.constant(Value::Int(number as i64), at);
            self.emit(Op::EqInt, at);
            let skip = self.emit(Op::JumpIfFalse(0), at);
            let mark = self.scope.len();
            // The tasks of the other `wait` arms are given up.
            for &(of, slot) in &tasks {
                if of != i {
                    self.clear(slot, at);
                }
            }
            let name = arm.bind.as_ref().filter(|n| &*n.text != "_");
            let declare = |g: &mut Self, n: &'a Ident| {
                let clear = (g.ann.bindings.get(&n.span.start)).is_none_or(may_hold_list);
                let slot = g.declare(&n.text, clear);
                g.emit(Op::Store(slot), n.span);
            };
            match kind {
                SelectKind::Receive
                | SelectKind::NetAccept
                | SelectKind::NetRead
                | SelectKind::UdpRecv => match name {
                    Some(n) => {
                        self.emit(Op::Take(value), n.span);
                        declare(self, n);
                    }
                    None => self.clear(value, at),
                },
                SelectKind::Wait => {
                    let slot = (tasks.iter().find(|(of, _)| *of == i))
                        .expect("a `wait` arm has its task's slot")
                        .1;
                    self.emit(Op::Take(slot), at);
                    self.emit(Op::Wait, at);
                    match name {
                        Some(n) => declare(self, n),
                        None => {
                            self.emit(Op::Pop, at);
                        }
                    }
                }
                SelectKind::Send | SelectKind::After | SelectKind::Otherwise => {}
            }
            body(self, &arm.body);
            self.end_scope(mark, at);
            to_end.push(self.emit(Op::Jump(0), at));
            let next = self.here();
            self.patch(skip, next);
        }
        // Each `send` arm, by its place among the operations.
        let operation_arms = (table.kinds.iter().zip(table.spans.iter()))
            .filter(|(k, _)| k.is_operation())
            .enumerate();
        let sends: Vec<(usize, Span)> = operation_arms
            .filter(|(_, (k, _))| **k == SelectKind::Send)
            .map(|(place, (_, at))| (place, *at))
            .collect();
        for (place, at) in sends {
            self.emit(Op::Load(index), at);
            self.constant(Value::Int(select_closed(operations, place)), at);
            self.emit(Op::EqInt, at);
            let skip = self.emit(Op::JumpIfFalse(0), at);
            self.trap(crate::channel::SEND_CLOSED.into(), at);
            let next = self.here();
            self.patch(skip, next);
        }
        // `Op::Select` gives one of the numbers tested above.
        self.trap("no arm of the `select` was taken".into(), span);
        let after = self.here();
        for j in to_end {
            self.patch(j, after);
        }
        self.end_scope(outer, span);
    }

    fn expr(&mut self, id: ExprId) {
        let e = self.ex(id);
        let span = e.span;
        if matches!(e.kind, ExprKind::Binary(..) | ExprKind::Unary(UnOp::Neg, _))
            && let Some(kind) = self.typed_tree(id)
        {
            let value = self.lower(id, kind, None);
            self.push_operand(value, span);
            return;
        }
        match &e.kind {
            ExprKind::Int(v) => self.constant(Value::Int(*v as i64), span),
            ExprKind::Float(v) => self.constant(Value::F64(*v), span),
            ExprKind::Text(t) => self.constant(Value::text(t), span),
            ExprKind::Format(parts) => {
                if parts.is_empty() {
                    self.constant(Value::text(""), span);
                } else {
                    for (idx, part) in parts.iter().enumerate() {
                        match part {
                            FormatPart::Literal(s) => self.constant(Value::text(s), span),
                            FormatPart::Expr(sub) => {
                                let sspan = self.ex(*sub).span;
                                self.expr(*sub);
                                let syms = self.ann.format_syms;
                                match self.ty(*sub) {
                                    Ty::Text => {}
                                    Ty::Bool => {
                                        let else_at = self.emit(Op::JumpIfFalse(0), sspan);
                                        self.constant(Value::text("true"), sspan);
                                        let end_at = self.emit(Op::Jump(0), sspan);
                                        let else_target = self.code.len();
                                        self.patch(else_at, else_target);
                                        self.constant(Value::text("false"), sspan);
                                        let end_target = self.code.len();
                                        self.patch(end_at, end_target);
                                    }
                                    Ty::Int(IntKind::I64) => {
                                        let func = syms.text_of_int.expect("text_of_int resolved");
                                        self.emit(
                                            Op::CallExtern {
                                                func,
                                                argc: 1,
                                                types: NO_TYPES,
                                            },
                                            sspan,
                                        );
                                    }
                                    Ty::Int(k @ (IntKind::U8 | IntKind::I32 | IntKind::U32)) => {
                                        let widen = match k {
                                            IntKind::U8 => syms.int_of_u8,
                                            IntKind::I32 => syms.int_of_i32,
                                            IntKind::U32 => syms.int_of_u32,
                                            _ => None,
                                        }
                                        .expect("widen helper resolved");
                                        let fmt = syms.text_of_int.expect("text_of_int resolved");
                                        self.emit(
                                            Op::CallExtern {
                                                func: widen,
                                                argc: 1,
                                                types: NO_TYPES,
                                            },
                                            sspan,
                                        );
                                        self.emit(
                                            Op::CallExtern {
                                                func: fmt,
                                                argc: 1,
                                                types: NO_TYPES,
                                            },
                                            sspan,
                                        );
                                    }
                                    Ty::F64 => {
                                        let func = syms.text_of_f64.expect("text_of_f64 resolved");
                                        self.emit(
                                            Op::CallExtern {
                                                func,
                                                argc: 1,
                                                types: NO_TYPES,
                                            },
                                            sspan,
                                        );
                                    }
                                    other => {
                                        panic!("unsupported format type {other:?}");
                                    }
                                }
                            }
                        }
                        if idx > 0 {
                            self.emit(Op::Concat, span);
                        }
                    }
                }
            }
            ExprKind::Byte(b) => self.constant(Value::Int(i64::from(*b)), span),
            ExprKind::Bytes(b) => {
                self.constant(Value::Bytes(crate::value::Bytes::from_slice(b)), span)
            }
            ExprKind::Bool(true) => {
                self.emit(Op::True, span);
            }
            ExprKind::Bool(false) => {
                self.emit(Op::False, span);
            }
            ExprKind::Unit => {
                self.emit(Op::Unit, span);
            }
            ExprKind::Name(n) => match self.res(id) {
                Res::Variant(tag) => {
                    self.emit(Op::MakeVariant { tag: *tag, n: 0 }, span);
                }
                Res::FuncRef(func) => {
                    self.emit(Op::FuncRef(*func), span);
                }
                _ => {
                    let slot = self.slot(&n.text);
                    // Moving the value out at its last read leaves one fewer reference,
                    // so a list or map passed on can change in place.
                    if self.last_reads.contains(&id) && may_hold_list(self.ty(id)) {
                        self.emit(Op::Take(slot), span);
                    } else {
                        self.emit(Op::Load(slot), span);
                    }
                }
            },
            ExprKind::Field(base, _) => match self.res(id) {
                Res::Variant(tag) => {
                    self.emit(Op::MakeVariant { tag: *tag, n: 0 }, span);
                }
                Res::Field(i) => {
                    let local = match &self.f.exprs[base.0 as usize].kind {
                        ExprKind::Name(n) => Some(&n.text),
                        _ => None,
                    };
                    match local {
                        Some(name)
                            if self.field_takes.contains(&id) && may_hold_list(self.ty(id)) =>
                        {
                            let slot = self.slot(name);
                            self.emit(Op::TakeField { slot, field: *i }, span);
                        }
                        _ => {
                            self.expr(*base);
                            self.emit(Op::Field(*i), span);
                        }
                    }
                }
                Res::NominalValue => self.expr(*base),
                Res::FuncRef(func) => {
                    self.emit(Op::FuncRef(*func), span);
                }
                other => panic!("field access resolved to {other:?}"),
            },
            ExprKind::Call {
                callee,
                args,
                inout_args,
                ..
            } => {
                let kind = match self.res(id) {
                    Res::Call(func) => (self.call_kind)(*func),
                    _ => CallKind::Body,
                };
                match kind {
                    CallKind::ListUpdate { set } => return self.list_update(args, set, span),
                    CallKind::MapUpdate { get_or, set } => {
                        return self.map_update(args, get_or, set, span);
                    }
                    CallKind::Wait => {
                        let [task] = &args[..] else {
                            panic!("`wait` with other than one argument");
                        };
                        self.expr(*task);
                        self.emit(Op::Wait, span);
                        return;
                    }
                    CallKind::Channel(op) => {
                        assert_eq!(args.len(), op.args(), "`{op:?}` with another arity");
                        for &a in args {
                            self.expr(a);
                        }
                        self.emit(Op::Channel(op), span);
                        return;
                    }
                    CallKind::Body
                    | CallKind::Extern
                    | CallKind::NetSelect(_)
                    | CallKind::ListRange => {}
                }
                let value = matches!(self.res(id), Res::CallValue);
                if value {
                    // The checker does not record a type for the callee name, so the
                    // type test in the name read would keep a `Load`. A function value in
                    // a local can hold captured lists, so its last call moves it out.
                    match &self.ex(*callee).kind {
                        ExprKind::Name(n) if self.last_reads.contains(callee) => {
                            let slot = self.slot(&n.text);
                            self.emit(Op::Take(slot), span);
                        }
                        _ => self.expr(*callee),
                    }
                }
                for &a in args {
                    self.expr(a);
                }
                if value {
                    self.emit(Op::CallValue(args.len() as u16), span);
                } else {
                    self.emit_call(id, args, span);
                }
                if !inout_args.is_empty() {
                    let tmp = self.nlocals;
                    self.nlocals += 1;
                    self.emit(Op::Store(tmp), span);
                    for (j, &arg_idx) in inout_args.iter().enumerate() {
                        if let ExprKind::Name(n) = &self.ex(args[arg_idx as usize]).kind {
                            let var_slot = self.slot(&n.text);
                            self.emit(Op::Load(tmp), span);
                            self.emit(Op::Field((1 + j) as u16), span);
                            self.emit(Op::Store(var_slot), span);
                        }
                    }
                    self.emit(Op::Take(tmp), span);
                    self.emit(Op::Field(0), span);
                }
            }
            ExprKind::Lambda(l) => self.lambda(id, l, span),
            ExprKind::Spawn(call) => {
                let (ExprKind::Call { args, .. }, Res::Call(func)) =
                    (&self.ex(*call).kind, self.res(*call))
                else {
                    panic!("`spawn` of a call the checker did not resolve");
                };
                let func = *func;
                for &a in args {
                    self.expr(a);
                }
                self.emit(
                    Op::Spawn {
                        func,
                        argc: args.len() as u16,
                    },
                    span,
                );
            }
            ExprKind::Try(inner) => {
                // `Ok` and `Some` are tag 0. An `Err` or `None` value is returned as it
                // is: it has the same form in the function's return type.
                self.expr(*inner);
                self.emit(Op::Dup, span);
                self.emit(Op::TagIs(0), span);
                let ok = self.emit(Op::JumpIfTrue(0), span);
                if matches!(self.ty(*inner), Ty::Result(..)) {
                    // The span of the `?`, the last character of the expression.
                    let question =
                        Span::new(span.end.saturating_sub(1) as usize, span.end as usize);
                    self.emit(Op::ErrPassed, question);
                }
                // The operands of the unfinished expression are still on the stack.
                self.ret_from(span, true);
                let here = self.here();
                self.patch(ok, here);
                self.emit(Op::Payload(0), span);
            }
            ExprKind::List(items) => {
                for &i in items {
                    self.expr(i);
                }
                self.emit(Op::MakeList(items.len() as u32), span);
            }
            ExprKind::Index(base, index) => {
                self.expr(*base);
                self.expr(*index);
                self.emit(Op::Index, span);
            }
            ExprKind::Record {
                fields,
                base: Some(b),
                ..
            } => {
                let Res::Record(order, _) = self.res(id) else {
                    panic!("record literal without a resolution");
                };
                let last = liveness::record_base_last(self.f, self.ann, *b, fields);
                if !last {
                    self.expr(*b);
                }
                for (_, v) in fields {
                    self.expr(*v);
                }
                if last {
                    self.expr(*b);
                }
                self.updates.push(order.clone());
                let table = (self.updates.len() - 1) as u32;
                self.emit(
                    Op::UpdateRecord {
                        table,
                        base_last: last,
                    },
                    span,
                );
            }
            ExprKind::Record { fields, base, .. } => {
                let Res::Record(order, total) = self.res(id) else {
                    panic!("record literal without a resolution");
                };
                // The record to copy first, then the written fields in written order;
                // then build in declaration order, taking unwritten fields from the copy.
                let base_slot = base.map(|b| {
                    self.expr(b);
                    let slot = self.nlocals;
                    self.nlocals += 1;
                    self.emit(Op::Store(slot), span);
                    slot
                });
                let mut slots: HashMap<u16, u32> = HashMap::new();
                for ((_, v), &decl) in fields.iter().zip(order.iter()) {
                    self.expr(*v);
                    let slot = self.nlocals;
                    self.nlocals += 1;
                    self.emit(Op::Store(slot), span);
                    slots.insert(decl, slot);
                }
                for decl in 0..*total {
                    match (slots.get(&decl), base_slot) {
                        (Some(&slot), _) => {
                            self.emit(Op::Take(slot), span);
                        }
                        (None, Some(b)) => {
                            self.emit(Op::Load(b), span);
                            self.emit(Op::Field(decl), span);
                        }
                        (None, None) => unreachable!("the checker requires every field"),
                    }
                }
                if let Some(b) = base_slot {
                    // Release the copy so the new record holds the only references.
                    self.clear(b, span);
                }
                self.emit(Op::MakeRecord(*total), span);
            }
            ExprKind::Match(scrut, arms) => self.match_expr(*scrut, arms, span),
            ExprKind::Select(s) => self.select(s, |g, e| g.expr(*e)),
            ExprKind::Block(b, value) => self.value_block(b, *value, span),
            ExprKind::If(c, a, b) => {
                let to_else = self.branch_unless(*c, span);
                self.expr(*a);
                let to_end = self.emit(Op::Jump(0), span);
                let else_start = self.here();
                self.patch(to_else, else_start);
                self.expr(*b);
                let end = self.here();
                self.patch(to_end, end);
            }
            ExprKind::Unary(UnOp::Neg, x) => {
                if let ExprKind::Int(v) = self.ex(*x).kind {
                    self.constant(Value::Int((v as i128).wrapping_neg() as i64), span);
                } else {
                    self.expr(*x);
                    let n = Num::of(self.ty(id));
                    self.emit(Op::Neg(n), span);
                }
            }
            ExprKind::Unary(UnOp::Not, x) => {
                self.expr(*x);
                self.emit(Op::Not, span);
            }
            ExprKind::Unary(UnOp::BitNot, x) => {
                self.expr(*x);
                let Ty::Int(kind) = self.ty(id) else {
                    panic!("`~` of {:?}; the checker should prevent this", self.ty(id));
                };
                self.emit(Op::BitNot(*kind), span);
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, *l, *r, span),
        }
    }

    /// The number type of `id` when it is an `I64` or `F64`.
    fn num_ty(&self, id: ExprId) -> Option<NumTy> {
        match self.ty(id) {
            Ty::Int(IntKind::I64) => Some(NumTy::I64),
            Ty::F64 => Some(NumTy::F64),
            _ => None,
        }
    }

    /// Whether the tree under `id` has the number type `kind` and holds only literals,
    /// reads of locals, `-`, and arithmetic. `budget` is the number of nodes still allowed.
    fn lowerable(&self, id: ExprId, kind: NumTy, budget: &mut usize) -> bool {
        if *budget == 0 || self.num_ty(id) != Some(kind) {
            return false;
        }
        *budget -= 1;
        match &self.ex(id).kind {
            ExprKind::Int(_) => kind == NumTy::I64,
            ExprKind::Float(_) => kind == NumTy::F64,
            ExprKind::Name(_) => !matches!(self.res(id), Res::Variant(_) | Res::FuncRef(_)),
            ExprKind::Unary(UnOp::Neg, x) => self.lowerable(*x, kind, budget),
            ExprKind::Binary(op, l, r) => {
                arith_of(*op).is_some()
                    && self.lowerable(*l, kind, budget)
                    && self.lowerable(*r, kind, budget)
            }
            _ => false,
        }
    }

    /// The number type of `id` when the typed instructions compute it.
    fn typed_tree(&self, id: ExprId) -> Option<NumTy> {
        if !self.options.typed_arith
            || self.consts.len() >= LOWER_ROOM
            || self.nlocals as usize >= LOWER_ROOM
        {
            return None;
        }
        let kind = self.num_ty(id)?;
        let mut budget = MAX_LOWERED_NODES;
        self.lowerable(id, kind, &mut budget).then_some(kind)
    }

    fn alloc_temp(&mut self) -> u16 {
        let slot = self.free_temps.pop().unwrap_or_else(|| {
            self.nlocals += 1;
            self.nlocals - 1
        });
        slot as u16
    }

    fn release(&mut self, o: Operand) {
        if o.temp {
            self.free_temps.push(o.src.index() as u32);
        }
    }

    fn number_const(&mut self, v: Value) -> Operand {
        self.consts.push(v);
        Operand {
            src: Src::constant(self.consts.len() - 1),
            temp: false,
        }
    }

    /// Emits the typed instructions that compute the tree under `id`, which `typed_tree`
    /// accepted, and returns where the value is. Operands are computed left to right,
    /// each instruction has the span of the operator it came from, and an inner result
    /// goes to a temporary slot. With `dst`, the value ends in that local; only the last
    /// instruction writes it, so the tree may read the old value.
    fn lower(&mut self, id: ExprId, kind: NumTy, dst: Option<u16>) -> Operand {
        let e = self.ex(id);
        let span = e.span;
        let value = match &e.kind {
            ExprKind::Int(v) => self.number_const(Value::Int(*v as i64)),
            ExprKind::Float(v) => self.number_const(Value::F64(*v)),
            ExprKind::Name(n) => Operand {
                src: Src::local(self.slot(&n.text) as usize),
                temp: false,
            },
            ExprKind::Unary(UnOp::Neg, x) => match self.ex(*x).kind {
                ExprKind::Int(v) => {
                    self.number_const(Value::Int((v as i128).wrapping_neg() as i64))
                }
                ExprKind::Float(v) => self.number_const(Value::F64(-v)),
                _ => {
                    let a = self.lower(*x, kind, None);
                    self.release(a);
                    let (dst, temp) = self.destination(dst);
                    let a = a.src;
                    let op = match kind {
                        NumTy::I64 => Op::I64Neg { dst, a },
                        NumTy::F64 => Op::F64Neg { dst, a },
                    };
                    self.emit(op, span);
                    return Operand {
                        src: Src::local(dst as usize),
                        temp,
                    };
                }
            },
            ExprKind::Binary(op, l, r) => {
                let op = arith_of(*op).expect("`lowerable` accepts only arithmetic");
                let a = self.lower(*l, kind, None);
                let b = self.lower(*r, kind, None);
                self.release(a);
                self.release(b);
                let (dst, temp) = self.destination(dst);
                let (a, b) = (a.src, b.src);
                let instr = match kind {
                    NumTy::I64 => Op::I64Bin { op, dst, a, b },
                    NumTy::F64 => Op::F64Bin { op, dst, a, b },
                };
                self.emit(instr, span);
                return Operand {
                    src: Src::local(dst as usize),
                    temp,
                };
            }
            other => panic!("lowering {other:?}, which `lowerable` rejects"),
        };
        match dst {
            Some(dst) => {
                self.emit(
                    Op::MoveNum {
                        dst,
                        src: value.src,
                    },
                    span,
                );
                Operand {
                    src: Src::local(dst as usize),
                    temp: false,
                }
            }
            None => value,
        }
    }

    /// The slot an instruction writes: `dst`, or a temporary, which the second value
    /// marks.
    fn destination(&mut self, dst: Option<u16>) -> (u16, bool) {
        match dst {
            Some(d) => (d, false),
            None => (self.alloc_temp(), true),
        }
    }

    /// Pushes a number that `lower` computed, and frees its temporary.
    fn push_operand(&mut self, o: Operand, span: Span) {
        if o.src.is_const() {
            self.emit(Op::Const(o.src.index() as u32), span);
        } else {
            self.emit(Op::Load(o.src.index() as u32), span);
        }
        self.release(o);
    }

    /// Emits a jump that is taken when `cond` is false, and returns its position to patch.
    /// A comparison of two `I64` or two `F64` trees compares them in the jump itself.
    fn branch_unless(&mut self, cond: ExprId, span: Span) -> usize {
        if let ExprKind::Binary(op, l, r) = &self.ex(cond).kind
            && let Some(rel) = rel_of(*op)
            && let Some(kind) = self.num_ty(*l)
            && self.typed_tree(*l).is_some()
            && self.typed_tree(*r) == Some(kind)
        {
            let a = self.lower(*l, kind, None);
            let b = self.lower(*r, kind, None);
            self.release(a);
            self.release(b);
            let (a, b) = (a.src, b.src);
            let jump = match kind {
                NumTy::I64 => Op::JumpUnlessI64L {
                    rel,
                    a,
                    b,
                    target: 0,
                },
                NumTy::F64 => Op::JumpUnlessF64L {
                    rel,
                    a,
                    b,
                    target: 0,
                },
            };
            return self.emit(jump, span);
        }
        self.expr(cond);
        self.emit(Op::JumpIfFalse(0), span)
    }

    fn binary(&mut self, op: BinOp, l: ExprId, r: ExprId, span: Span) {
        match op {
            BinOp::And | BinOp::Or => {
                self.expr(l);
                self.emit(Op::Dup, span);
                let skip = if op == BinOp::And {
                    self.emit(Op::JumpIfFalse(0), span)
                } else {
                    self.emit(Op::JumpIfTrue(0), span)
                };
                self.emit(Op::Pop, span);
                self.expr(r);
                let after = self.here();
                self.patch(skip, after);
                return;
            }
            _ => {}
        }
        self.expr(l);
        self.expr(r);
        let lt = self.ty(l);
        let instr = match op {
            BinOp::Add if *lt == Ty::Text => Op::Concat,
            BinOp::Add => Op::Add(Num::of(lt)),
            BinOp::Sub => Op::Sub(Num::of(lt)),
            BinOp::Mul => Op::Mul(Num::of(lt)),
            BinOp::Div => Op::Div(Num::of(lt)),
            BinOp::Rem => Op::Rem(Num::of(lt)),
            // Bytes order by byte, as texts do by their UTF-8 bytes.
            BinOp::Lt if matches!(lt, Ty::Text | Ty::Bytes) => Op::CompareText(Rel::Lt),
            BinOp::Le if matches!(lt, Ty::Text | Ty::Bytes) => Op::CompareText(Rel::Le),
            BinOp::Gt if matches!(lt, Ty::Text | Ty::Bytes) => Op::CompareText(Rel::Gt),
            BinOp::Ge if matches!(lt, Ty::Text | Ty::Bytes) => Op::CompareText(Rel::Ge),
            BinOp::Lt => Op::Lt(Num::of(lt)),
            BinOp::Le => Op::Le(Num::of(lt)),
            BinOp::Gt => Op::Gt(Num::of(lt)),
            BinOp::Ge => Op::Ge(Num::of(lt)),
            // Integers of every kind compare by their stored bits.
            BinOp::Eq if matches!(lt, Ty::Int(_)) => Op::EqInt,
            BinOp::Ne if matches!(lt, Ty::Int(_)) => Op::NeInt,
            BinOp::Eq => Op::Eq,
            BinOp::Ne => Op::Ne,
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                let Ty::Int(kind) = lt else {
                    panic!(
                        "`{}` on {lt:?}; the checker should prevent this",
                        op.symbol()
                    );
                };
                Op::Bit(BitOp::of(op).expect("a bit operator"), *kind)
            }
            BinOp::And | BinOp::Or => unreachable!("handled above"),
        };
        self.emit(instr, span);
    }
}
