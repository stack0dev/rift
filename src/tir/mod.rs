//! The typed form of a function: basic blocks whose values are each defined once and
//! have a machine-level kind. It is built from the checked source (`lower`), checked by
//! `verify`, printed by `Display`, and run by `run`, the reference interpreter for the
//! machine code built from it.
//!
//! A value is a number, a `Bool`, `Unit`, or an owned value (`Kind::Value`): any other
//! Rift value, held as the same `Value` the bytecode interpreter uses and changed only
//! by calls into the runtime (see `lower` for what qualifies). A function value is an
//! owned value, and so is a value whose type is a type parameter: a generic function has
//! one typed form, and its callers box and unbox numbers around its calls.
//!
//! A value that differs by the path that reached a block is a parameter of that block,
//! and each jump passes it. There are no variables and no memory.
//!
//! The ownership rule: every owned value is owned by exactly one place, and on every
//! path from its definition it is given up exactly once. `Op::operands` and
//! `End::operands` say which operands take an owned value (the instruction now owns it),
//! which borrow it (it is still owned after), and which borrow it and may write it in
//! place (`Use::Write`). Lowering inserts `Dup` and `Drop` to follow the rule, `verify`
//! checks it, and the interpreter moves a taken value out of its slot. Machine code
//! trusts it: a wrong count is a leak or a use after free.
//!
//! The borrow rule: a value that `Op::Borrow` defines is borrowed. It names an owned
//! value that another value, its holder, keeps alive: an element of a list, a field of a
//! record, or a value of a case. The frame owns no reference to it, and it is never given
//! up. Its root is its holder, or the root of its holder when the holder is borrowed too
//! (`bodies[i].q`). A borrowed value is used only by the instructions of
//! `Op::reads_borrowed`, which read their operands and write none, and never by a block
//! end. Each use is reached from the `Borrow` only along paths on which its root is not
//! taken (any take of the ownership table: a `Drop`, a call's argument at a position the
//! callee takes, a value stored in a list, record, case, or function value, a jump's
//! argument, a return) and not written in place (`Use::Write`: `TakeField`, `ListTakeAt`,
//! `MapTakeAt`). `borrow` marks the reads that follow the rule before `own` runs, `verify`
//! checks it, and machine code trusts it: a mistake is a use after free. The address of a
//! map's entry (`Part::Entry`) follows the same rule from the `Builtin::MapFind` that
//! gives it.
//!
//! Borrowed parameters (plan 068): a function borrows a parameter (`Func::borrows`) when
//! every use of it in the form is a read of `Op::reads_borrowed` or an argument at a
//! position its callee borrows (`lend`). A call passes such an argument without giving it
//! up (`Op::Call::borrows`), and the caller still owns it after the call. In the callee
//! the parameter is a borrowed value with no root in the frame: it is valid for the whole
//! call, because the caller does not run until the call returns, and no other argument
//! of the same call takes the caller's root (`verify`). Every other owned parameter, and
//! every other owned value, is owned by the frame. A call whose target is not known
//! (`CallValue`) and the entry of a run pass owned arguments; where they reach a function
//! that borrows, the place that owns them keeps them for the call and drops them after.

mod borrow;
pub(crate) mod cases;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod direct;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod divide;
pub(crate) mod dominance;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod edges;
pub(crate) mod elements;
pub(crate) mod emptied;
pub(crate) mod ending;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod entries;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod fill;
pub(crate) mod inline;
pub(crate) mod late;
mod lend;
pub(crate) mod listed;
mod live;
pub(crate) mod loops;
mod lower;
pub(crate) mod moves;
mod own;
pub(crate) mod positions;
mod print;
pub(crate) mod prove;
mod qualify;
pub mod run;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod series;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod shared;
mod slices;
pub mod specialize;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod split;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) mod stream;
pub(crate) mod sums;
mod verify;

pub use lend::{Lending, ParamUse, Taken, To, Uses, param_uses};
pub use live::{Liveness, Values, liveness};
pub use lower::{finish, lower_body, lower_tests};
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) use own::{compact, insert as insert_ownership};
pub use prove::Proofs;
pub use qualify::{Answer, Answers, Qualified, Start, qualifies};
pub(crate) use verify::Checks;
pub use verify::verify;

use crate::check::{IntKind, SymbolId, Ty};
use crate::compile::{Arith, BitOp, ChannelOp, Rel};
use crate::span::Span;
use crate::value::Value;
use crate::vm;
use std::sync::Arc;

/// The machine-level type of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// An integer of this kind, held in 64 bits. A `U64` above `i64::MAX` is held as its
    /// bit pattern, as in `Value::Int`.
    Int(IntKind),
    F64,
    Bool,
    Unit,
    /// An owned value: text, a list, a map, a record, a case of a union, `Option`, or
    /// `Result`, a function value, a value of a type parameter, or a number boxed as a
    /// `Value`. See the ownership rule above.
    Value,
}

/// A value: defined once, by a block parameter, a function parameter, or an
/// instruction, and never changed. Indexes `Func::kinds`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Val(pub u32);

/// A block of a function. Indexes `Func::blocks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u32);

/// One function in the typed form.
#[derive(Clone, Debug, PartialEq)]
pub struct Func {
    pub symbol: SymbolId,
    /// The qualified name, `module.function`.
    pub name: Box<str>,
    /// The values of the parameters, in order. The entry block starts with them.
    pub params: Vec<Val>,
    /// The parameters the function borrows (see the module notes): each is an owned
    /// value that its caller keeps, and the frame neither owns nor drops it.
    pub borrows: Borrows,
    pub ret: Kind,
    /// The kind of every value, by `Val`.
    pub kinds: Vec<Kind>,
    /// `blocks[0]` is the entry. No jump goes to it.
    pub blocks: Vec<Block>,
    /// The functions with a body that this function or its function values call or
    /// name in `Op::FuncRef`, each once, in the order of their first use. A function
    /// value's form has its owner's list. So every function a typed function can make a
    /// function value of is in its call graph.
    pub callees: Vec<Callee>,
    /// The prelude functions the runtime implements that `Op::CallExtern` calls or
    /// `Op::FuncRef` names, each once, in the order of their first use.
    pub externs: Vec<Callee>,
    /// The constants of `Op::ConstValue`: text literals, and the values `match`
    /// patterns compare with.
    pub values: Vec<Value>,
    /// The definition's text. Spans index it, and the printer shows the line and column
    /// of each instruction within it. The forms made from one definition share it: a
    /// definition has a form for each `example` line and each function value, and its text
    /// has all of them.
    pub text: Arc<str>,
    /// The function values written in this definition, at any depth, by the index
    /// `Op::MakeClosure` names, as `Chunk::lambdas` holds their bytecode. Each has the
    /// definition's `symbol` and `text`, so a call stack names the definition, as in
    /// bytecode. Its parameters are its declared parameters, then its captures. Empty in
    /// a function value's own form. A function value whose body is lowered in place of
    /// its one call (`Op::Enter`) has a form with its parameters, its result kind, and no
    /// blocks: no code is made for it.
    pub lambdas: Vec<Func>,
    /// The bodies in place of their calls, which `Block::inlined` names.
    pub inlined: Vec<Inlined>,
}

/// What code is made for at once, as machine code (`native::CodeStore`) and for the
/// typed interpreter (`run::Programs`): a function with the function values written in
/// it, or the lines of a definition's tests with the function values written in them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Unit {
    /// The code of a function and of each function value written in it.
    Func(SymbolId),
    /// The lines of a definition's tests (`Tests::parts`) and the function values written
    /// in them.
    Tests(SymbolId),
}

/// The typed forms of a definition's `example` lines, or of a law's `requires` lines, and
/// the definition they run with (`lower_tests`). Each line's form is made the way a
/// function value's is: it has the definition's symbol and text, so a call stack names
/// the definition as bytecode does, and the lines share one list of callees and externs.
/// A run of the definition never builds these; `rift check` does.
#[derive(Clone, Debug, PartialEq)]
pub struct Tests {
    /// The definition's typed form, with the function values written in the lines after
    /// its own in `lambdas`, by the index their bytecode has in `Chunk::lambdas`.
    pub owner: Func,
    /// The index in `owner.lambdas` of the first function value written in a line.
    pub first_line_lambda: usize,
    /// The functions with a body that the definition, its function values, and the lines
    /// call or name: the owner's `callees` first, then the ones only the lines name. The
    /// lines and their function values have this list.
    pub callees: Vec<Callee>,
    /// Each line, in written order.
    pub lines: Vec<Line>,
}

/// One `example` line, or one `requires` line of a law.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Returns the condition. An example's takes no parameters; a law's takes the law's.
    pub test: Func,
    /// For an example that compares numbers, `Bool`s, or `Text`: each side by itself, with
    /// no parameters, and the type of both, so a failed example can show the two values.
    pub sides: Option<(Func, Func, Ty)>,
}

impl Tests {
    /// The forms of the lines, one after another: each line's test, then its two sides
    /// when it has them. A run names a part by its place in this order (`part`).
    pub fn parts(&self) -> impl Iterator<Item = &Func> {
        self.lines.iter().flat_map(|l| {
            let sides = l.sides.iter().flat_map(|(a, b, _)| [a, b]);
            std::iter::once(&l.test).chain(sides)
        })
    }

    /// The place in `parts` of part `part` of line `line`: 0 the test, 1 and 2 the
    /// sides. `None` when the line or the part does not exist.
    pub fn part(&self, line: usize, part: usize) -> Option<u32> {
        let l = self.lines.get(line)?;
        if part > 0 && (l.sides.is_none() || part > 2) {
            return None;
        }
        let before: usize = (self.lines[..line].iter())
            .map(|l| if l.sides.is_some() { 3 } else { 1 })
            .sum();
        Some((before + part) as u32)
    }
}

/// A function that `Op::Call` or `Op::CallExtern` names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Callee {
    pub symbol: SymbolId,
    /// The qualified name, for the printer.
    pub name: Box<str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// Values that differ by which block jumped here. Each jump passes one argument for
    /// each.
    pub params: Vec<Val>,
    pub insts: Vec<Inst>,
    pub end: End,
    /// The body in place of its call that the block starts in: `k + 1` for
    /// `Func::inlined[k]`, or 0 for the function itself. An `Op::Enter` or `Op::Leave` in
    /// the block changes it for the instructions after it (`Func::context_after`), and
    /// every jump goes to a block that starts where it ends (`verify`).
    pub inlined: u32,
}

/// A body in place of a call (`Op::Enter`): of a function value written at a call of
/// `list_update` or `map_update`, or, in the private copies of machine code, of a small
/// function (`inline`). A stop inside it reports the body's frame above the caller's, as
/// a call would.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inlined {
    /// The span of the call the body stands for: the frame of the caller.
    pub call: Span,
    /// The body the call is in, as `Block::inlined` names it: 0 for the function itself.
    pub outer: u32,
    /// The function whose body it is, or `None` for a function value of the definition
    /// that the call is in.
    pub func: Option<SymbolId>,
}

/// One instruction: the value it defines, if any, what it does, and the source it came
/// from.
#[derive(Clone, Debug, PartialEq)]
pub struct Inst {
    pub dst: Option<Val>,
    pub op: Op,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// Defines a constant.
    Const(Const),
    /// Integer arithmetic of one kind. Stops the program on overflow and on division by
    /// zero, unless `proved` says the check is left out (`Proved`).
    IntArith {
        kind: IntKind,
        op: Arith,
        a: Val,
        b: Val,
        proved: Proved,
    },
    /// A bit operator on integers of one kind (`vm::int_bit`). A shift's `b` is an `I64`
    /// count; a count below 0 or not below the kind's width stops the program, unless
    /// the count's site is `proved`. `&`, `|`, and `^` never stop it.
    IntBit {
        kind: IntKind,
        op: BitOp,
        a: Val,
        b: Val,
        proved: bool,
    },
    /// `~a`: every bit of an integer of the kind flipped. Never stops the program.
    IntNot {
        kind: IntKind,
        a: Val,
    },
    /// Integer negation of a signed kind. Stops the program on overflow, unless the
    /// site is `proved`.
    IntNeg {
        kind: IntKind,
        a: Val,
        proved: bool,
    },
    /// `F64` arithmetic. Follows IEEE rules and never stops the program.
    F64Arith {
        op: Arith,
        a: Val,
        b: Val,
    },
    F64Neg {
        a: Val,
    },
    /// Defines whether `a rel b` holds. `Bool` and `Unit` have only `Eq` and `Ne`. A
    /// comparison of `F64`s with NaN is false, except `Ne`.
    Compare {
        kind: Kind,
        rel: Rel,
        a: Val,
        b: Val,
    },
    /// `Bool` negation.
    Not {
        a: Val,
    },
    /// Calls a function with a typed form. A `Step` comes before it. Stops the program
    /// when the call would nest too deeply. The arguments at the positions of `borrows`,
    /// the parameters the callee borrows, are passed without being given up. A `proved`
    /// call is one whose every `requires` site is proved: it goes on at the `proved`
    /// side of the callee's `End::Entry`, which runs no `requires` check.
    Call {
        func: SymbolId,
        args: Vec<Val>,
        borrows: Borrows,
        proved: bool,
    },
    /// Calls a prelude function on numbers that the runtime implements. A `Step` comes
    /// before it.
    CallBuiltin {
        builtin: Builtin,
        args: Vec<Val>,
    },
    /// Calls any other prelude function that the runtime implements, with the call's
    /// type arguments, through the function the bytecode's `CallExtern` uses. A function
    /// with effects goes to the run's host. A `Step` comes before it. Machine code runs
    /// the built-ins in `CallBuiltin` itself, so they stay there. `builtin` is the
    /// built-in the runtime runs, whose row of `vm::BUILTINS` gives its parameters, or
    /// `None` for a function with effects. The arguments at the positions of `borrows`,
    /// the parameters the built-in only reads (`vm::Row::reads`), are passed without
    /// being given up, as for `Call`; `qualify` checks that they are the row's.
    CallExtern {
        func: SymbolId,
        types: Box<[Ty]>,
        args: Vec<Val>,
        builtin: Option<vm::Builtin>,
        borrows: Borrows,
    },
    /// Defines a copy of `Func::values[index]`.
    ConstValue(u32),
    /// Defines a second owned reference to `a`.
    Dup {
        a: Val,
    },
    /// Gives up `a`.
    Drop {
        a: Val,
    },
    /// Defines the number, `Bool`, or `Unit` `a` as an owned value: an element of a list
    /// or an argument of a generic built-in.
    Box {
        a: Val,
    },
    /// Defines the number, `Bool`, or `Unit` of kind `kind` that the owned value `a`
    /// holds.
    Unbox {
        a: Val,
        kind: Kind,
    },
    /// Defines a list of `items`, in order.
    MakeList {
        items: Vec<Val>,
    },
    /// Defines the element of `list` at `index`. Stops the program when the index is
    /// outside the list.
    Index {
        list: Val,
        index: Val,
    },
    /// Defines byte `index` of `bytes`, a `U8`: `b[i]` of a `Bytes`. Stops the program
    /// when the index is outside the bytes.
    BytesGet {
        bytes: Val,
        index: Val,
    },
    /// Defines the `width`-byte integer at `at` of `bytes`, most significant byte first
    /// when `big`: `bytes_u16_le` through `bytes_u64_be`. Stops when `at..at + width` is
    /// outside the bytes. A `Step` comes before it, as before the call it stands for.
    BytesRead {
        bytes: Val,
        at: Val,
        width: crate::vm::Width,
        big: bool,
    },
    /// `bytes_push`: defines `bytes` with `byte` added at the end, in place when `bytes`
    /// has one reference and room for it. A `Step` comes before it.
    BytesPush {
        bytes: Val,
        byte: Val,
    },
    /// Defines the number of bytes in `bytes`, an `I64`: `bytes_length`. A `Step` comes
    /// before it, as before the call it stands for.
    BytesLen {
        bytes: Val,
    },
    /// Defines the length of `list`, an `I64`: `list_length` of a list of any element
    /// type, and the bound of a `for` loop.
    ListLen {
        list: Val,
    },
    /// Defines the element of `list` at `index`, of a list whose element type is an
    /// integer type, `F64`, or `Bool` (a nominal type over one of those too), as the
    /// number or `Bool` itself: its kind is the result's. `items::Items` stores such a
    /// list flat. Stops the program when the index is outside the list, as `Index` does.
    ListGet {
        list: Val,
        index: Val,
    },
    /// `list_set`: defines `list` with `value` at `index`, changed in place when `list`
    /// has one reference, else a copy. `value` is the number or `Bool` itself for a list
    /// whose element type `ListGet` reads, else an owned value, which the instruction
    /// takes. Stops the program when the index is outside the list. A `Step` comes
    /// before it, as before the call it stands for.
    ListSet {
        list: Val,
        index: Val,
        value: Val,
    },
    /// `list_push`: defines `list` with `value` added at the end, in place when `list`
    /// has one reference and room for it. `value` is as for `ListSet`. A `Step` comes
    /// before it.
    ListPush {
        list: Val,
        value: Val,
    },
    /// Defines the text `a` followed by `b`.
    Concat {
        a: Val,
        b: Val,
    },
    /// Defines whether `a rel b` holds on two texts, by Unicode code point, or on two
    /// `Bytes`, by byte (`vm::compare_text`).
    CompareText {
        rel: Rel,
        a: Val,
        b: Val,
    },
    /// Defines whether `a rel b` holds on two owned values of the same type, by
    /// `Value`'s `==`. `rel` is `Eq` or `Ne`.
    CompareValue {
        rel: Rel,
        a: Val,
        b: Val,
    },
    /// Defines a record of `fields`, in declaration order.
    MakeRecord {
        fields: Vec<Val>,
    },
    /// Defines a copy of field `index` of `record`.
    Field {
        record: Val,
        index: u16,
    },
    /// Defines field `index` of `record`, a field whose type is a number type, `Bool`, or
    /// `Unit` (a nominal type over one of those too), as the number itself: its kind is
    /// the result's. `Field` and an `Unbox` in one.
    FieldNumber {
        record: Val,
        index: u16,
    },
    /// Defines field `index` of `record`, moved out when the record has one reference,
    /// which leaves `Unit` in the field, else a copy: the bytecode's `TakeField`.
    /// Lowering puts it only where the bytecode does, and only when no other variable
    /// holds the record, so nothing reads the field before the record is given up or
    /// the field is written again.
    TakeField {
        record: Val,
        index: u16,
    },
    /// Defines `base` with `values[i]` written at field `positions[i]`: `base` itself,
    /// changed in place, when it has one reference, else a copy. A value of a number
    /// kind, `Bool`, or `Unit` is boxed into its field: it is not boxed before.
    UpdateRecord {
        base: Val,
        values: Vec<Val>,
        positions: Box<[u16]>,
    },
    /// Defines the case `tag` of a union, `Option`, or `Result` with `values`.
    MakeVariant {
        tag: u16,
        values: Vec<Val>,
    },
    /// Defines whether the case `a` has tag `tag`.
    TagIs {
        a: Val,
        tag: u16,
    },
    /// Defines a copy of value `index` of the case `a`.
    Payload {
        a: Val,
        index: u16,
    },
    /// Defines a borrowed value (see the borrow rule): the part `part` of `holder`, read
    /// without a reference of its own. `Part::Element` stops the program when the index
    /// is outside the list, as `Index` does. `borrow` puts it in place of an `Index`,
    /// `Field`, or `Payload` whose result follows the rule.
    Borrow {
        holder: Val,
        part: Part,
    },
    /// Defines value `index` of the case `a`, a value whose type is a number type, `Bool`,
    /// or `Unit`, as the number itself, as `FieldNumber` does for a field.
    PayloadNumber {
        a: Val,
        index: u16,
    },
    /// The `Err` `a` was made here: the run's last `Err` path starts again at this
    /// instruction.
    ErrMade {
        a: Val,
    },
    /// A `?` here returns the `Err` `a`: the run's last `Err` path gets this position.
    ErrPassed {
        a: Val,
    },
    /// Defines the named function `func` as a function value: a function with a body, or
    /// a prelude function the runtime implements.
    FuncRef(SymbolId),
    /// Defines function value `index` of the definition (`Func::lambdas`), holding
    /// `captures`: the values its body reads from the code around it, in the order of
    /// `Annotations::captures`, each boxed.
    MakeClosure {
        index: u32,
        captures: Vec<Val>,
    },
    /// Calls the function value `f` with `args`. Every argument and the result is an
    /// owned value, whatever the value's type: a value of type `fn(I64) -> I64` can be
    /// passed where `fn(T) -> U` is expected, so the caller does not know the kinds of
    /// the function it calls. A `Step` comes before it. Stops the program when the call
    /// would nest too deeply.
    ///
    /// `lent` is set only in the private copies of machine code (`shared`):
    /// the call reads `f` where it is and leaves it there. Without it the call takes `f`.
    CallValue {
        f: Val,
        args: Vec<Val>,
        lent: bool,
    },
    /// Calls function value `index` of the definition (`Func::lambdas`) where it is
    /// written: the function value of `list_update` or `map_update` is a literal at the
    /// call, so its code is known and no value is made for it. `args` are its declared
    /// arguments, then its captures, each of the kind its form's parameter has, and it
    /// defines a value of its form's result kind, as `Call` does, and passes the
    /// arguments at the positions of `borrows` without giving them up. A `Step` comes
    /// before it. Stops the program when the call would nest too deeply.
    CallLambda {
        index: u32,
        args: Vec<Val>,
        borrows: Borrows,
    },
    /// The start of body `k` in place of its call (`Func::inlined`, counted from 1 as
    /// `Block::inlined` does), after the call's `Step`, with the call's span: stops the
    /// program when the call would nest too deeply, as a call does, and else counts one
    /// call more toward the depth. The instructions after it are the body's.
    Enter(u32),
    /// The end of body `k`, where its `return`s join: counts one call fewer. The
    /// instructions after it are of the code that the call is in.
    Leave(u32),
    /// `spawn`: defines a task (a `Value::Handle` of kind `KIND_TASK`) whose job calls the function with a typed
    /// form `func` with `args`, and puts it on the run's queue; the call runs at a `wait`
    /// for the task or when a thread has no other work, and the task holds its result,
    /// boxed. A `Step` comes before it, and it stops the program when the call would nest
    /// too deeply, as `Call` does. It takes every argument, also where the callee borrows
    /// its parameter: the job owns its arguments, and gives up the ones the callee borrows
    /// when the call ends. When a run-time error stops the call, the task holds the error
    /// and the frames of the call; when the steps run out in the call, the program stops.
    Spawn {
        func: SymbolId,
        args: Vec<Val>,
        /// The kind of the callee's result, which the task holds boxed.
        ret: Kind,
    },
    /// `wait`: defines the result of the task `task`, which it borrows, as a value of its
    /// own kind (a number unboxed), or stops the program with the task's error, whose call
    /// stack comes before this instruction's frames.
    Wait {
        task: Val,
    },
    /// `channel<T>(capacity)`: defines a new, empty channel with room for `capacity`
    /// values (an `I64`), made by the task that runs, or stops the program for a capacity
    /// below 1. A `Step` comes before it.
    MakeChannel {
        capacity: Val,
    },
    /// `send`, `receive`, or `close` (`op`, never `ChannelOp::Make`) on the channel
    /// `chan`, which it borrows; a `send` takes `value`, owned (boxed). It waits while the
    /// operation cannot go on (`tasks::Effects::channel_wait`), and stops the program with
    /// the operation's run-time error. Defines `Unit` for `send` and `close`, and the
    /// `Option` a `receive` got, owned. A `Step` comes before it.
    Channel {
        op: ChannelOp,
        chan: Val,
        value: Option<Val>,
    },
    /// A `receive` on the channel `chan`, which it borrows, whose result goes straight to
    /// a `match` that only tests its case and reads the value of `Some` (`Lowerer::
    /// match_on`): defines the value received, owned, or `Unit` when the channel is closed
    /// and empty, and builds no `Option`. Whether it received a value is the result of the
    /// `Received` right after it, with only `Dup` and `Drop` between (`verify`). It waits
    /// and stops as `Channel` does. A `Step` comes before it.
    Receive {
        chan: Val,
    },
    /// Defines a `Bool`: whether the `Receive` before it received a value.
    Received,
    /// `select` (plan 095): waits until the first of `arms` can go on, in order, performs
    /// its operation and no other (`tasks::Effects::select`), and defines what a
    /// `receive` arm got, the `Option`, owned; `Unit` for any other arm. It borrows each
    /// channel and task and takes the value of each `send`, owned (boxed), whether that
    /// arm is taken or not. With `SelectLast::After` it waits no longer than that many
    /// milliseconds, and with `SelectLast::Otherwise` it does not wait. Which arm it took
    /// is the result of the `Selected` right after it, with only `Dup` and `Drop` between
    /// (`verify`). A `wait` arm is only found finished: lowering puts a `Wait` in the
    /// arm's code, which reads the result or stops with the task's error; a `send` arm
    /// whose channel is closed is a number of its own, where lowering puts an
    /// `End::Stop`. So the instruction itself stops the program only when the run stops
    /// while it waits, when every task waits, or when a replay diverges, none of which
    /// has a site (`prove`). `at` has the span of each arm's call, then the span of the
    /// last arm, for a host that observes. A `Step` comes before it.
    Select {
        arms: Box<[SelectArm]>,
        last: SelectLast,
        at: Box<[Span]>,
    },
    /// Defines an `I64`: the number of the arm the `Select` before it took
    /// (`compile::select_closed`).
    Selected,
    /// The first half of `list_update`: defines the element of `list` at `index`, moved
    /// out, which leaves `Unit` in its place, as the bytecode's `ListTakeAt` does. Stops
    /// the program when the index is outside the list. `list` changes in place when it
    /// has one reference, else it is copied first. Lowering gives it a list that no
    /// other place holds, a `Dup` of the argument, so nothing reads the hole before
    /// `ListPutAt` fills it.
    ListTakeAt {
        list: Val,
        index: Val,
    },
    /// Defines `list` with `value` at `index`: the second half of `list_update`. The
    /// index was checked by `ListTakeAt`.
    ListPutAt {
        list: Val,
        index: Val,
        value: Val,
    },
    /// Defines `list` with each of `values`, which are numbers, written at field
    /// `positions[i]` of the record at `index`. The list and the record change in place
    /// when each has one reference; else a copy changes. An instruction before it read the
    /// element at `index` of the list, so the index is inside it, and it cannot stop. Only
    /// the private copies of machine code and the C backend have it (`elements`).
    ElementUpdate {
        list: Val,
        index: Val,
        values: Vec<Val>,
        positions: Box<[u16]>,
    },
    /// The first half of `map_update`: defines the value of `map` for `key`, moved out,
    /// which leaves `Unit` in its place, or `default` when the key is new, as the
    /// bytecode's `MapTakeAt` does. `map` follows the rule of `ListTakeAt`.
    MapTakeAt {
        map: Val,
        key: Val,
        default: Val,
    },
    /// Defines `map` with `value` for `key`; a new key goes last. The second half of
    /// `map_update`.
    MapPutAt {
        map: Val,
        key: Val,
        value: Val,
    },
    /// Defines the number that is the value of an entry of `map`, at the address `entry`
    /// that a `Builtin::MapFind` or a `Builtin::SplitFind` of the same map gave. Only the
    /// private copies of machine code have it, as `Part::Entry` (`entries`).
    EntryNumber {
        map: Val,
        entry: Val,
    },
    /// Defines the address of the key or the value of entry `index` of `map`, which
    /// `Builtin::MapListed` gave: `first`, from `Builtin::MapFirst` of the map, is that of
    /// entry 0, and `size`, from `Builtin::MapSize` of it, is the number of entries. It
    /// stops the program for an index outside them. `EntryNumber` and `Part::Entry` read
    /// from the address. Only the private copies of machine code have it (`listed`).
    EntryAt {
        map: Val,
        first: Val,
        index: Val,
        size: Val,
    },
    /// Writes `values` as the value of an entry of `map`, at the address `entry` as in
    /// `EntryNumber`, and defines whether it did. With `record`, the value there is a
    /// record with one field for each of `values`, in order, and its fields are written;
    /// else it is a number and `values` is one number. It writes nothing when `entry` is 0
    /// or when the map or the record has another reference. `map` follows the rule of
    /// `ListTakeAt`.
    EntrySet {
        map: Val,
        entry: Val,
        values: Vec<Val>,
        record: bool,
    },
    /// `a` divided by a constant from 3 that is no power of two, as a multiplication by
    /// `inverse`, a constant that `divide::Inverse` makes from the divisor with `shift`
    /// and `adds`. The result is the quotient, or the remainder when `remainder` has the
    /// divisor. `a` is of a kind whose word is the number as a signed one: any but `U64`.
    /// It cannot stop. Only the private copies of machine code have it (`divide`).
    DivideBy {
        a: Val,
        inverse: Val,
        shift: u32,
        adds: bool,
        remainder: Option<Val>,
    },
    /// Counts one step. Stops the program when the run is out of steps. Placed where the
    /// bytecode interpreter counts: before every call and at every jump back to the
    /// start of a loop.
    Step,
    /// Stops the program with `message` when `cond` is false: a `requires` or `ensures`
    /// check. A `proved` check is one the engine proved (an `ensures`, or a `requires`
    /// on the side of `End::Entry` that proved calls take): only a run that audits
    /// proofs has one, and there a false `cond` is a defect of Rift. Every other form
    /// has the check and what only computed its condition removed (`prove::drop_checks`).
    Check {
        cond: Val,
        message: Box<str>,
        proved: bool,
    },
}

/// An arm of `Op::Select` that is an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectArm {
    /// `receive` on the channel `chan`, which it borrows.
    Receive { chan: Val },
    /// `send` of `value`, owned (boxed), which it takes, on the channel `chan`, which it
    /// borrows.
    Send { chan: Val, value: Val },
    /// The task `task`, which it borrows, has finished.
    Wait { task: Val },
    /// `net_accept` on the listener `sock`, which it borrows.
    NetAccept { sock: Val },
    /// `net_read` on the connection `sock` with boxed `max`, both borrowed.
    NetRead { sock: Val, max: Val },
    /// `udp_recv` on the UDP socket `sock` with boxed `max`, both borrowed.
    UdpRecv { sock: Val, max: Val },
}

/// The arm of `Op::Select` that is no operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectLast {
    None,
    /// `after`: the milliseconds, an `I64`.
    After(Val),
    Otherwise,
}

/// Which checks of an `IntArith` its sites proved (plan 097, `prove`). A proved check is
/// left out by the typed interpreter and by machine code; a run that audits proofs keeps
/// it and reports a failure as a defect of Rift.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Proved {
    /// The result fits the kind: no check of `+`, `-`, `*`, or of the smallest number
    /// of a signed kind divided by -1.
    pub overflow: bool,
    /// The divisor of `/` or `%` is not zero.
    pub zero: bool,
    /// An unsigned remainder with 0 < b and a <= b can select between a and zero.
    pub bounded_remainder: bool,
}

impl Proved {
    pub const NONE: Proved = Proved {
        overflow: false,
        zero: false,
        bounded_remainder: false,
    };

    pub fn any(self) -> bool {
        self.overflow || self.zero
    }

    /// Whether no check of `op` on `kind` is left: the instruction cannot stop.
    pub fn all(self, kind: IntKind, op: Arith) -> bool {
        match op {
            Arith::Add | Arith::Sub | Arith::Mul => self.overflow,
            Arith::Div | Arith::Rem => self.zero && (self.overflow || !kind.signed()),
        }
    }
}

/// What `Op::Borrow` reads of its holder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The element of a list at the index, an `I64`, as `Index` reads it.
    Element(Val),
    /// A field of a record, as `Field` reads it.
    Field(u16),
    /// A value of a case, as `Payload` reads it.
    Payload(u16),
    /// The value of an entry of a map, at the address that a `Builtin::MapFind` of the same
    /// map gave. Only the private copies of machine code have it (`shared`).
    Entry(Val),
}

/// A set of parameter positions: the parameters a function borrows, or the arguments a
/// call passes borrowed. Bit `i` is position `i`; a position from 64 on is never in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Borrows(pub u64);

impl Borrows {
    pub const NONE: Borrows = Borrows(0);

    /// Whether position `i` is in the set.
    pub fn has(self, i: usize) -> bool {
        i < 64 && self.0 & (1 << i) != 0
    }

    /// The set with position `i`, which is below 64, added.
    pub fn with(self, i: usize) -> Borrows {
        debug_assert!(i < 64);
        Borrows(self.0 | 1 << i)
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The number of positions in the set.
    pub fn len(self) -> u32 {
        self.0.count_ones()
    }
}

/// A constant. An integer holds its bits as in `Value::Int`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Const {
    Int(i64),
    F64(f64),
    Bool(bool),
    Unit,
}

/// How a block ends.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    /// The end of the entry block of a function with `requires` lines (plan 097): a
    /// call whose `requires` sites are all proved (`Op::Call::proved`) goes to `proved`,
    /// and every other way into the function (a call that is not proved, a function
    /// value, a `spawn`, the entry of a run, an example) goes to `checked`. Both sides
    /// run the `requires` lines; only `checked` has their checks. Only block 0 ends so.
    Entry {
        checked: Target,
        proved: Target,
    },
    Jump(Target),
    /// Goes to `then` when `cond` is true, else to `els`.
    Branch {
        cond: Val,
        then: Target,
        els: Target,
    },
    Return(Val),
    /// Stops the program with the run-time error `message` at `span`: the bytecode's
    /// `Trap`, after the last arm of a `match`. The end gives up nothing; the frame's
    /// owned values are dropped as at every other stop.
    Stop {
        message: Box<str>,
        span: Span,
    },
}

/// A jump's destination and the arguments for its parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub block: BlockId,
    pub args: Vec<Val>,
}

/// The prelude functions without effects whose parameters and result are numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Builtin {
    F64Round,
    F64Floor,
    F64Ceil,
    F64Abs,
    F64Sqrt,
    F64OfInt,
    /// Stops the program when the number does not fit in `I64`.
    IntOfF64,
    /// An integer of kind `from` as one of kind `to`, with the low bits of its 64-bit
    /// word (`vm::int_wrap`): `int_of_u8`, `u8_wrap`, `u64_bits`, and the others.
    Convert {
        from: IntKind,
        to: IntKind,
    },
    /// `+`, `-`, or `*` on two integers of the kind, keeping the low bits of the result:
    /// `int_add_wrapping`, `u32_mul_wrapping`, and the others.
    Wrapping {
        kind: IntKind,
        op: crate::compile::Arith,
    },
}

impl Builtin {
    pub const ALL: [Builtin; 24] = {
        use crate::compile::Arith::{Add, Mul, Sub};
        use IntKind::{I32, I64, U8, U32, U64};
        [
            Builtin::F64Round,
            Builtin::F64Floor,
            Builtin::F64Ceil,
            Builtin::F64Abs,
            Builtin::F64Sqrt,
            Builtin::F64OfInt,
            Builtin::IntOfF64,
            Builtin::Convert { from: U8, to: I64 },
            Builtin::Convert { from: I32, to: I64 },
            Builtin::Convert { from: U32, to: I64 },
            Builtin::Convert { from: I64, to: U8 },
            Builtin::Convert { from: I64, to: I32 },
            Builtin::Convert { from: I64, to: U32 },
            Builtin::Convert { from: I64, to: U64 },
            Builtin::Convert { from: U64, to: I64 },
            Builtin::Wrapping { kind: I64, op: Add },
            Builtin::Wrapping { kind: I64, op: Sub },
            Builtin::Wrapping { kind: I64, op: Mul },
            Builtin::Wrapping { kind: U64, op: Add },
            Builtin::Wrapping { kind: U64, op: Sub },
            Builtin::Wrapping { kind: U64, op: Mul },
            Builtin::Wrapping { kind: U32, op: Add },
            Builtin::Wrapping { kind: U32, op: Sub },
            Builtin::Wrapping { kind: U32, op: Mul },
        ]
    };

    /// The built-in with this prelude name.
    pub fn of(name: &str) -> Option<Builtin> {
        Builtin::ALL.into_iter().find(|b| b.name() == name)
    }

    pub fn name(self) -> &'static str {
        use crate::compile::Arith::{Add, Mul, Sub};
        use IntKind::{I32, I64, U8, U32, U64};
        match self {
            Builtin::F64Round => "f64_round",
            Builtin::F64Floor => "f64_floor",
            Builtin::F64Ceil => "f64_ceil",
            Builtin::F64Abs => "f64_abs",
            Builtin::F64Sqrt => "f64_sqrt",
            Builtin::F64OfInt => "f64_of_int",
            Builtin::IntOfF64 => "int_of_f64",
            Builtin::Convert { from: U8, to: I64 } => "int_of_u8",
            Builtin::Convert { from: I32, to: I64 } => "int_of_i32",
            Builtin::Convert { from: U32, to: I64 } => "int_of_u32",
            Builtin::Convert { from: I64, to: U8 } => "u8_wrap",
            Builtin::Convert { from: I64, to: I32 } => "i32_wrap",
            Builtin::Convert { from: I64, to: U32 } => "u32_wrap",
            Builtin::Convert { from: I64, to: U64 } => "u64_bits",
            Builtin::Convert { from: U64, to: I64 } => "int_bits",
            Builtin::Wrapping { kind: I64, op: Add } => "int_add_wrapping",
            Builtin::Wrapping { kind: I64, op: Sub } => "int_sub_wrapping",
            Builtin::Wrapping { kind: I64, op: Mul } => "int_mul_wrapping",
            Builtin::Wrapping { kind: U64, op: Add } => "u64_add_wrapping",
            Builtin::Wrapping { kind: U64, op: Sub } => "u64_sub_wrapping",
            Builtin::Wrapping { kind: U64, op: Mul } => "u64_mul_wrapping",
            Builtin::Wrapping { kind: U32, op: Add } => "u32_add_wrapping",
            Builtin::Wrapping { kind: U32, op: Sub } => "u32_sub_wrapping",
            Builtin::Wrapping { kind: U32, op: Mul } => "u32_mul_wrapping",
            Builtin::Convert { .. } | Builtin::Wrapping { .. } => {
                unreachable!("{self:?} is not in `Builtin::ALL`")
            }
        }
    }

    /// The kinds of the parameters.
    pub fn params(self) -> &'static [Kind] {
        use IntKind::{I32, I64, U8, U32, U64};
        match self {
            Builtin::F64OfInt => &[Kind::Int(I64)],
            Builtin::Convert { from, .. } => match from {
                I64 => &[Kind::Int(I64)],
                I32 => &[Kind::Int(I32)],
                U8 => &[Kind::Int(U8)],
                U32 => &[Kind::Int(U32)],
                U64 => &[Kind::Int(U64)],
            },
            Builtin::Wrapping { kind, .. } => match kind {
                I64 => &[Kind::Int(I64), Kind::Int(I64)],
                U64 => &[Kind::Int(U64), Kind::Int(U64)],
                U32 => &[Kind::Int(U32), Kind::Int(U32)],
                I32 => &[Kind::Int(I32), Kind::Int(I32)],
                U8 => &[Kind::Int(U8), Kind::Int(U8)],
            },
            _ => &[Kind::F64],
        }
    }

    pub fn ret(self) -> Kind {
        match self {
            Builtin::IntOfF64 => Kind::Int(IntKind::I64),
            Builtin::Convert { to, .. } => Kind::Int(to),
            Builtin::Wrapping { kind, .. } => Kind::Int(kind),
            _ => Kind::F64,
        }
    }
}

impl Kind {
    /// Whether a list of values of this kind is stored flat (`items::Items`), so that
    /// `ListGet` reads it and `ListSet` and `ListPush` write the number itself: an
    /// integer, `F64`, or `Bool`.
    pub fn is_flat(self) -> bool {
        matches!(self, Kind::Int(_) | Kind::F64 | Kind::Bool)
    }
    pub fn name(self) -> &'static str {
        match self {
            Kind::Int(k) => k.name(),
            Kind::F64 => "F64",
            Kind::Bool => "Bool",
            Kind::Unit => "Unit",
            Kind::Value => "Value",
        }
    }
}

/// How an instruction or a block end uses an operand. Only an operand of kind `Value`
/// has an owner; a number is always read, which counts as a borrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// The instruction now owns the value, and the place that held it does not.
    Take,
    /// The value is still owned by the same place after the instruction.
    Borrow,
    /// The value is still owned by the same place after the instruction, which may change
    /// it in place: `TakeField` moves a field out, and `ListTakeAt` and `MapTakeAt` move an
    /// element out, when the value has one reference. For the ownership rule it is a
    /// borrow; for the borrow rule it ends every value borrowed from it.
    Write,
}

impl Op {
    /// The values the instruction reads, in order.
    pub fn uses(&self) -> Vec<Val> {
        let mut out = Vec::new();
        self.each_operand(|v, _| out.push(v));
        out
    }

    /// The ownership table: each operand the instruction reads, in order, and whether it
    /// takes it, borrows it, or borrows it and may write it in place. Lowering, `borrow`,
    /// `verify`, and the interpreter all read it.
    pub fn operands(&self) -> Vec<(Val, Use)> {
        let mut out = Vec::new();
        self.each_operand(|v, how| out.push((v, how)));
        out
    }

    /// Calls `f` with each entry of the ownership table (`operands`), in order, without
    /// allocating.
    pub fn each_operand(&self, mut f: impl FnMut(Val, Use)) {
        use Use::{Borrow, Take, Write};
        match self {
            Op::Const(_)
            | Op::ConstValue(_)
            | Op::FuncRef(_)
            | Op::Step
            | Op::Enter(_)
            | Op::Leave(_)
            | Op::Received
            | Op::Selected => {}
            Op::Select { arms, last, .. } => {
                for arm in arms.iter() {
                    match *arm {
                        SelectArm::Receive { chan } => f(chan, Borrow),
                        SelectArm::Send { chan, value } => {
                            f(chan, Borrow);
                            f(value, Take);
                        }
                        SelectArm::Wait { task } => f(task, Borrow),
                        SelectArm::NetAccept { sock } => f(sock, Borrow),
                        SelectArm::NetRead { sock, max } | SelectArm::UdpRecv { sock, max } => {
                            f(sock, Borrow);
                            f(max, Borrow);
                        }
                    }
                }
                if let SelectLast::After(ms) = last {
                    f(*ms, Borrow);
                }
            }
            Op::IntArith { a, b, .. }
            | Op::IntBit { a, b, .. }
            | Op::F64Arith { a, b, .. }
            | Op::Compare { a, b, .. }
            | Op::Concat { a, b }
            | Op::CompareText { a, b, .. }
            | Op::CompareValue { a, b, .. } => {
                f(*a, Borrow);
                f(*b, Borrow);
            }
            Op::IntNeg { a, .. }
            | Op::IntNot { a, .. }
            | Op::F64Neg { a }
            | Op::Not { a }
            | Op::Dup { a }
            | Op::Box { a }
            | Op::TagIs { a, .. }
            | Op::Payload { a, .. }
            | Op::PayloadNumber { a, .. }
            | Op::ErrMade { a }
            | Op::ErrPassed { a }
            | Op::Field { record: a, .. }
            | Op::FieldNumber { record: a, .. } => f(*a, Borrow),
            Op::TakeField { record, .. } => f(*record, Write),
            Op::Borrow { holder, part } => {
                f(*holder, Borrow);
                if let Part::Element(index) | Part::Entry(index) = part {
                    f(*index, Borrow);
                }
            }
            Op::DivideBy {
                a,
                inverse,
                remainder,
                ..
            } => {
                f(*a, Borrow);
                f(*inverse, Borrow);
                if let Some(d) = remainder {
                    f(*d, Borrow);
                }
            }
            Op::EntryAt {
                map,
                first,
                index,
                size,
            } => {
                for v in [map, first, index, size] {
                    f(*v, Borrow);
                }
            }
            Op::EntryNumber { map, entry } => {
                f(*map, Borrow);
                f(*entry, Borrow);
            }
            Op::EntrySet {
                map, entry, values, ..
            } => {
                f(*map, Write);
                f(*entry, Borrow);
                for &v in values {
                    f(v, Borrow);
                }
            }
            Op::Check { cond, .. } => f(*cond, Borrow),
            Op::Index { list, index } => {
                f(*list, Borrow);
                f(*index, Borrow);
            }
            Op::ListLen { list } => f(*list, Borrow),
            Op::BytesLen { bytes } => f(*bytes, Borrow),
            Op::BytesGet { bytes, index } => {
                f(*bytes, Borrow);
                f(*index, Borrow);
            }
            Op::BytesRead { bytes, at, .. } => {
                f(*bytes, Borrow);
                f(*at, Borrow);
            }
            Op::BytesPush { bytes, byte } => {
                f(*bytes, Take);
                f(*byte, Borrow);
            }
            Op::ListGet { list, index } => {
                f(*list, Borrow);
                f(*index, Borrow);
            }
            Op::ListSet { list, index, value } => {
                f(*list, Take);
                f(*index, Borrow);
                f(*value, Take);
            }
            Op::ListPush { list, value } => {
                f(*list, Take);
                f(*value, Take);
            }
            Op::Drop { a } | Op::Unbox { a, .. } => f(*a, Take),
            Op::Call { args, borrows, .. }
            | Op::CallLambda { args, borrows, .. }
            | Op::CallExtern { args, borrows, .. } => {
                for (i, &a) in args.iter().enumerate() {
                    f(a, if borrows.has(i) { Borrow } else { Take });
                }
            }
            Op::CallBuiltin { args, .. }
            | Op::Spawn { args, .. }
            | Op::MakeList { items: args }
            | Op::MakeRecord { fields: args }
            | Op::MakeVariant { values: args, .. }
            | Op::MakeClosure { captures: args, .. } => {
                for &a in args {
                    f(a, Take);
                }
            }
            Op::Wait { task } | Op::Receive { chan: task } => f(*task, Borrow),
            Op::MakeChannel { capacity } => f(*capacity, Take),
            Op::Channel { chan, value, .. } => {
                f(*chan, Borrow);
                if let Some(v) = value {
                    f(*v, Take);
                }
            }
            Op::ElementUpdate {
                list,
                index,
                values,
                ..
            } => {
                f(*list, Take);
                f(*index, Borrow);
                for &a in values {
                    f(a, Borrow);
                }
            }
            Op::UpdateRecord { base, values, .. } => {
                f(*base, Take);
                for &a in values {
                    f(a, Take);
                }
            }
            Op::CallValue {
                f: func,
                args,
                lent,
            } => {
                f(*func, if *lent { Borrow } else { Take });
                for &a in args {
                    f(a, Take);
                }
            }
            Op::ListTakeAt { list, index } => {
                f(*list, Write);
                f(*index, Borrow);
            }
            Op::ListPutAt { list, index, value } => {
                f(*list, Take);
                f(*index, Borrow);
                f(*value, Take);
            }
            Op::MapTakeAt { map, key, default } => {
                f(*map, Write);
                f(*key, Borrow);
                f(*default, Take);
            }
            Op::MapPutAt { map, key, value } => {
                f(*map, Take);
                f(*key, Take);
                f(*value, Take);
            }
        }
    }
}

impl Op {
    /// Calls `f` with each operand of the instruction, in the order of `each_operand`, to
    /// change it.
    pub fn each_operand_mut(&mut self, mut f: impl FnMut(&mut Val)) {
        match self {
            Op::Const(_)
            | Op::ConstValue(_)
            | Op::FuncRef(_)
            | Op::Step
            | Op::Enter(_)
            | Op::Leave(_)
            | Op::Received
            | Op::Selected => {}
            Op::Select { arms, last, .. } => {
                for arm in arms.iter_mut() {
                    match arm {
                        SelectArm::Receive { chan } => f(chan),
                        SelectArm::Send { chan, value } => {
                            f(chan);
                            f(value);
                        }
                        SelectArm::Wait { task } => f(task),
                        SelectArm::NetAccept { sock } => f(sock),
                        SelectArm::NetRead { sock, max } | SelectArm::UdpRecv { sock, max } => {
                            f(sock);
                            f(max);
                        }
                    }
                }
                if let SelectLast::After(ms) = last {
                    f(ms);
                }
            }
            Op::IntArith { a, b, .. }
            | Op::IntBit { a, b, .. }
            | Op::F64Arith { a, b, .. }
            | Op::Compare { a, b, .. }
            | Op::Concat { a, b }
            | Op::CompareText { a, b, .. }
            | Op::CompareValue { a, b, .. } => {
                f(a);
                f(b);
            }
            Op::IntNeg { a, .. }
            | Op::IntNot { a, .. }
            | Op::F64Neg { a }
            | Op::Not { a }
            | Op::Dup { a }
            | Op::Box { a }
            | Op::TagIs { a, .. }
            | Op::Payload { a, .. }
            | Op::PayloadNumber { a, .. }
            | Op::ErrMade { a }
            | Op::ErrPassed { a }
            | Op::Field { record: a, .. }
            | Op::FieldNumber { record: a, .. }
            | Op::TakeField { record: a, .. }
            | Op::Check { cond: a, .. }
            | Op::ListLen { list: a }
            | Op::BytesLen { bytes: a }
            | Op::Drop { a }
            | Op::Unbox { a, .. }
            | Op::Wait { task: a }
            | Op::Receive { chan: a }
            | Op::MakeChannel { capacity: a } => f(a),
            Op::Channel { chan, value, .. } => {
                f(chan);
                if let Some(v) = value {
                    f(v);
                }
            }
            Op::Borrow { holder, part } => {
                f(holder);
                if let Part::Element(index) | Part::Entry(index) = part {
                    f(index);
                }
            }
            Op::Index { list, index }
            | Op::ListGet { list, index }
            | Op::BytesGet { bytes: list, index }
            | Op::BytesRead {
                bytes: list,
                at: index,
                ..
            }
            | Op::ListTakeAt { list, index } => {
                f(list);
                f(index);
            }
            Op::BytesPush { bytes, byte } => {
                f(bytes);
                f(byte);
            }
            Op::ListSet { list, index, value } | Op::ListPutAt { list, index, value } => {
                f(list);
                f(index);
                f(value);
            }
            Op::ListPush { list, value } => {
                f(list);
                f(value);
            }
            Op::Call { args, .. }
            | Op::CallLambda { args, .. }
            | Op::CallBuiltin { args, .. }
            | Op::CallExtern { args, .. }
            | Op::Spawn { args, .. }
            | Op::MakeList { items: args }
            | Op::MakeRecord { fields: args }
            | Op::MakeVariant { values: args, .. }
            | Op::MakeClosure { captures: args, .. } => args.iter_mut().for_each(f),
            Op::DivideBy {
                a,
                inverse,
                remainder,
                ..
            } => {
                f(a);
                f(inverse);
                remainder.iter_mut().for_each(f);
            }
            Op::EntryAt {
                map,
                first,
                index,
                size,
            } => {
                for v in [map, first, index, size] {
                    f(v);
                }
            }
            Op::EntryNumber { map, entry } => {
                f(map);
                f(entry);
            }
            Op::EntrySet {
                map, entry, values, ..
            } => {
                f(map);
                f(entry);
                values.iter_mut().for_each(f);
            }
            Op::ElementUpdate {
                list,
                index,
                values,
                ..
            } => {
                f(list);
                f(index);
                values.iter_mut().for_each(f);
            }
            Op::UpdateRecord { base, values, .. } => {
                f(base);
                values.iter_mut().for_each(f);
            }
            Op::CallValue { f: func, args, .. } => {
                f(func);
                args.iter_mut().for_each(f);
            }
            Op::MapTakeAt { map, key, default } => {
                f(map);
                f(key);
                f(default);
            }
            Op::MapPutAt { map, key, value } => {
                f(map);
                f(key);
                f(value);
            }
        }
    }

    /// Whether the instruction may read a borrowed value at an operand it borrows (see the
    /// borrow rule): it reads each such operand and writes none, and keeps no reference to
    /// one. The reads of a part of a value, the reads of a list, the text and value
    /// comparisons and `Concat`, the calls, at the positions their callee borrows: a
    /// function, a function value, or a built-in, and `Wait`, which copies the result out.
    pub fn reads_borrowed(&self) -> bool {
        matches!(
            self,
            Op::Borrow { .. }
                | Op::Wait { .. }
                | Op::Channel { .. }
                | Op::Receive { .. }
                | Op::Select { .. }
                | Op::Call { .. }
                | Op::CallLambda { .. }
                | Op::CallExtern { .. }
                | Op::CallValue { lent: true, .. }
                | Op::Index { .. }
                | Op::ListLen { .. }
                | Op::BytesLen { .. }
                | Op::ListGet { .. }
                | Op::BytesGet { .. }
                | Op::BytesRead { .. }
                | Op::Field { .. }
                | Op::FieldNumber { .. }
                | Op::Payload { .. }
                | Op::PayloadNumber { .. }
                | Op::TagIs { .. }
                | Op::Concat { .. }
                | Op::CompareText { .. }
                | Op::CompareValue { .. }
        )
    }
}

impl End {
    /// The blocks the end can go to, with their arguments.
    pub fn targets(&self) -> Vec<&Target> {
        self.each_target().collect()
    }

    /// The blocks the end can go to, with their arguments, without allocating.
    pub fn each_target(&self) -> impl Iterator<Item = &Target> {
        let (a, b) = match self {
            End::Jump(t) => (Some(t), None),
            End::Branch { then, els, .. } => (Some(then), Some(els)),
            End::Entry { checked, proved } => (Some(checked), Some(proved)),
            End::Return(_) | End::Stop { .. } => (None, None),
        };
        a.into_iter().chain(b)
    }

    /// Calls `f` with each target, in the order of `each_target`, to change it.
    pub fn each_target_mut(&mut self, mut f: impl FnMut(&mut Target)) {
        match self {
            End::Jump(t) => f(t),
            End::Branch {
                then: a, els: b, ..
            }
            | End::Entry {
                checked: a,
                proved: b,
            } => {
                f(a);
                f(b);
            }
            End::Return(_) | End::Stop { .. } => {}
        }
    }

    /// The values the end reads, in order: the condition or the returned value, then the
    /// arguments of each target.
    pub fn uses(&self) -> Vec<Val> {
        let mut out = Vec::new();
        self.each_operand(|v, _| out.push(v));
        out
    }

    /// The ownership table of block ends, in the order of `uses`: a branch borrows its
    /// condition, and `Return` and each jump argument take their value. Only one target
    /// of a branch runs, so its arguments are taken on that path only. `Stop` reads
    /// nothing.
    pub fn operands(&self) -> Vec<(Val, Use)> {
        let mut out = Vec::new();
        self.each_operand(|v, how| out.push((v, how)));
        out
    }

    /// Calls `f` with each operand of the end, in the order of `each_operand`, to change
    /// it.
    pub fn each_operand_mut(&mut self, mut f: impl FnMut(&mut Val)) {
        match self {
            End::Branch { cond, .. } => f(cond),
            End::Return(v) => f(v),
            End::Jump(_) | End::Entry { .. } | End::Stop { .. } => {}
        }
        match self {
            End::Jump(t) => t.args.iter_mut().for_each(f),
            End::Branch {
                then: a, els: b, ..
            }
            | End::Entry {
                checked: a,
                proved: b,
            } => {
                a.args.iter_mut().for_each(&mut f);
                b.args.iter_mut().for_each(f);
            }
            End::Return(_) | End::Stop { .. } => {}
        }
    }

    /// Calls `f` with each entry of the ownership table of the end (`operands`), in
    /// order, without allocating.
    pub fn each_operand(&self, mut f: impl FnMut(Val, Use)) {
        match self {
            End::Branch { cond, .. } => f(*cond, Use::Borrow),
            End::Return(v) => f(*v, Use::Take),
            End::Jump(_) | End::Entry { .. } | End::Stop { .. } => {}
        }
        for t in self.each_target() {
            for &a in &t.args {
                f(a, Use::Take);
            }
        }
    }
}

impl Func {
    /// Whether the function has a `spawn`.
    pub fn spawns(&self) -> bool {
        (self.blocks.iter().flat_map(|b| &b.insts)).any(|i| matches!(i.op, Op::Spawn { .. }))
    }

    /// Whether instruction `at` of block `block`, which borrows `v` at one operand, is the
    /// last to read it: a `Drop` of `v` comes within a few instructions, before any other
    /// use. The code of the instruction may then take the value and leave `Unit`.
    pub fn drops_next(&self, block: usize, at: usize, v: Val) -> bool {
        const NEAR: usize = 8;
        let insts = &self.blocks[block].insts;
        let reads = |i: &Inst| i.op.uses().iter().filter(|&&u| u == v).count();
        reads(&insts[at]) == 1
            && (insts[at + 1..].iter().take(NEAR))
                .find(|i| reads(i) > 0)
                .is_some_and(|i| matches!(i.op, Op::Drop { .. }))
    }

    pub fn kind(&self, v: Val) -> Kind {
        self.kinds[v.0 as usize]
    }

    pub fn block(&self, b: BlockId) -> &Block {
        &self.blocks[b.0 as usize]
    }

    /// The qualified name of a function this function calls.
    pub fn callee_name(&self, symbol: SymbolId) -> &str {
        self.callees
            .iter()
            .chain(&self.externs)
            .find(|c| c.symbol == symbol)
            .map_or("?", |c| &c.name)
    }

    /// Whether any value of the function is an owned value.
    pub fn holds_owned(&self) -> bool {
        self.kinds.contains(&Kind::Value)
    }

    /// The borrowed values of the function (see the borrow rule): those `Op::Borrow`
    /// defines, and the parameters it borrows.
    pub fn borrowed(&self) -> Values {
        let mut out = Values::with_room(self.kinds.len());
        for p in self.borrowed_params() {
            out.insert(p);
        }
        for b in &self.blocks {
            for i in &b.insts {
                if let (Op::Borrow { .. }, Some(d)) = (&i.op, i.dst) {
                    out.insert(d);
                }
            }
        }
        out
    }

    /// The constants (`Op::ConstValue`) that machine code reads in place: a text or a
    /// `Bytes` whose every use is a read that a borrowed value may have
    /// (`Op::reads_borrowed`) or its `Drop`, and no use is by a block end. The table of
    /// the code's batch holds the constant for as long as the code is mapped, so such a
    /// value needs no reference of its own: its `Drop` gives up nothing. This is a rule of
    /// machine code. In the form the value is owned, as the interpreter treats it.
    pub fn constants_in_place(&self) -> Values {
        let mut out = Values::with_room(self.kinds.len());
        let insts = || self.blocks.iter().flat_map(|b| &b.insts);
        for i in insts() {
            if let (Op::ConstValue(k), Some(d)) = (&i.op, i.dst)
                && self.values[*k as usize].constant_words().is_some()
            {
                out.insert(d);
            }
        }
        if out.iter().next().is_none() {
            return out;
        }
        for i in insts() {
            if matches!(i.op, Op::Drop { .. }) {
                continue;
            }
            let reads = i.op.reads_borrowed();
            i.op.each_operand(|v, how| {
                if !(reads && how == Use::Borrow) {
                    out.remove(v);
                }
            });
        }
        for b in &self.blocks {
            b.end.each_operand(|v, _| out.remove(v));
        }
        out
    }

    /// The parameters the function borrows (`borrows`), in order.
    pub fn borrowed_params(&self) -> impl Iterator<Item = Val> + '_ {
        let b = self.borrows;
        (self.params.iter().enumerate())
            .filter(move |&(i, _)| b.has(i))
            .map(|(_, &p)| p)
    }

    /// The root of each value that `Op::Borrow` defines, by `Val` (see the borrow rule):
    /// the value it is borrowed from, through holders that are borrowed too. That is an
    /// owned value of the frame, or a parameter the function borrows. `None` for every
    /// other value, the borrowed parameters too.
    pub fn roots(&self) -> Vec<Option<Val>> {
        let mut holder: Vec<Option<Val>> = vec![None; self.kinds.len()];
        for i in self.blocks.iter().flat_map(|b| &b.insts) {
            if let (Op::Borrow { holder: h, .. }, Some(d)) = (&i.op, i.dst) {
                holder[d.0 as usize] = Some(*h);
            }
        }
        (0..holder.len())
            .map(|v| {
                let mut r = holder[v]?;
                while let Some(h) = holder[r.0 as usize] {
                    r = h;
                }
                Some(r)
            })
            .collect()
    }

    /// The body that the instruction after `op` is in, where `op` is in body `at`, both as
    /// `Block::inlined` names them.
    pub fn context_after(&self, at: u32, op: &Op) -> u32 {
        match *op {
            Op::Enter(body) => body,
            Op::Leave(body) => self.inlined[body as usize - 1].outer,
            _ => at,
        }
    }

    /// The body that the end of block `b` is in, as `Block::inlined` names it.
    pub fn context_at_end(&self, b: &Block) -> u32 {
        (b.insts.iter()).fold(b.inlined, |at, i| self.context_after(at, &i.op))
    }

    /// The calls that an instruction in body `at` stands in, each with the
    /// definition it is written in, the innermost first: the frames a stop there reports
    /// below its own.
    pub fn calls_around(&self, mut at: u32) -> Vec<(SymbolId, Span)> {
        let mut out = Vec::new();
        while at != 0 {
            let i = self.inlined[at as usize - 1];
            out.push((self.definition_at(i.outer), i.call));
            at = i.outer;
        }
        out
    }

    /// The definition that an instruction in body `at` is written in.
    pub fn definition_at(&self, mut at: u32) -> SymbolId {
        while at != 0 {
            let i = self.inlined[at as usize - 1];
            if let Some(func) = i.func {
                return func;
            }
            at = i.outer;
        }
        self.symbol
    }

    /// Whether the function's code is made: false for the form of a function value
    /// lowered in place of its one call, which has no blocks.
    pub fn has_code(&self) -> bool {
        !self.blocks.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// Whether each text or `Bytes` constant of `t.f` of the module body `src` is read in
    /// place, by the constant's text, in the order of the form.
    fn in_place(src: &str) -> Vec<(String, bool)> {
        let text = format!("module t\n\n{src}");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        let read = f.constants_in_place();
        (f.blocks.iter().flat_map(|b| &b.insts))
            .filter_map(|i| match i.op {
                Op::ConstValue(k) => {
                    let shown = match &f.values[k as usize] {
                        Value::Text(t) => t.as_str().to_string(),
                        v => format!("{v:?}"),
                    };
                    Some((shown, read.contains(i.dst?)))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_constant_is_read_in_place_only_when_every_use_reads_it() {
        let cases = [
            // Reads: a built-in, a comparison, a callee that borrows, and a concatenation.
            ("t: Text", "Bool", r#"return text_contains(t, "c")"#, true),
            ("t: Text", "Bool", r#"return t == "c""#, true),
            ("t: Text", "I64", r#"return reads("c")"#, true),
            // Kept somewhere, so it needs a reference: returned, in a list, in a record,
            // passed to a callee that takes it, and passed to a block.
            ("t: Text", "Text", r#"return "c""#, false),
            ("t: Text", "List<Text>", r#"return [t, "c"]"#, false),
            ("t: Text", "R", r#"return R { t: "c" }"#, false),
            ("t: Text", "List<Text>", r#"return takes("c")"#, false),
            (
                "b: Bool, t: Text",
                "Text",
                r#"return if b { "c" } else { t }"#,
                false,
            ),
            // Read and then returned.
            (
                "t: Text",
                "Text",
                "const c = \"c\"\n  if text_contains(t, c) {\n    return t\n  }\n  return c",
                false,
            ),
        ];
        for (params, result, body, expected) in cases {
            let src = format!(
                "type R = record {{
  t: Text
}}

function reads(t: Text) -> I64 {{
  return text_length(t) + (if text_contains(t, t) {{ 1 }} else {{ 0 }})
}}

function takes(t: Text) -> List<Text> {{
  return [t]
}}

function f({params}) -> {result} {{
  {body}
}}
"
            );
            let found = in_place(&src);
            assert_eq!(found, [("c".to_string(), expected)], "{body}");
        }
    }
}
