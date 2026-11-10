//! The typed form of a function: basic blocks whose values are each defined once and
//! have a machine-level kind. It is built from the checked source (`lower`), checked by
//! `verify`, printed by `Display`, and run by `run`, the reference interpreter for the
//! machine code built from it.
//!
//! Stage 1 covers number functions: functions whose values are all integers, `F64`,
//! `Bool`, or `Unit` (see `lower`).
//!
//! A value that differs by the path that reached a block is a parameter of that block,
//! and each jump passes it. There are no variables and no memory.

mod live;
mod lower;
mod print;
mod qualify;
pub mod run;
mod verify;

pub use live::{Liveness, Values, liveness};
pub use lower::lower;
pub use qualify::{NumberFunctions, qualifies};
pub use verify::verify;

use crate::check::{IntKind, SymbolId};
use crate::compile::{Arith, Rel};
use crate::span::Span;

/// The machine-level type of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// An integer of this kind, held in 64 bits. A `U64` above `i64::MAX` is held as its
    /// bit pattern, as in `Value::Int`.
    Int(IntKind),
    F64,
    Bool,
    Unit,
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
    pub ret: Kind,
    /// The kind of every value, by `Val`.
    pub kinds: Vec<Kind>,
    /// `blocks[0]` is the entry. No jump goes to it.
    pub blocks: Vec<Block>,
    /// The functions with a body that this function calls, each once, in the order of
    /// their first call.
    pub callees: Vec<Callee>,
    /// The definition's text. Spans index it, and the printer shows the line and column
    /// of each instruction within it.
    pub text: Box<str>,
}

/// A function that `Inst::Call` names.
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
    /// zero.
    IntArith {
        kind: IntKind,
        op: Arith,
        a: Val,
        b: Val,
    },
    /// Integer negation of a signed kind. Stops the program on overflow.
    IntNeg {
        kind: IntKind,
        a: Val,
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
    /// Calls a number function. A `Step` comes before it. Stops the program when the
    /// call would nest too deeply.
    Call {
        func: SymbolId,
        args: Vec<Val>,
    },
    /// Calls a prelude function that the runtime implements. A `Step` comes before it.
    CallBuiltin {
        builtin: Builtin,
        args: Vec<Val>,
    },
    /// Counts one step. Stops the program when the run is out of steps. Placed where the
    /// bytecode interpreter counts: before every call and at every jump back to the
    /// start of a loop.
    Step,
    /// Stops the program with `message` when `cond` is false: a `requires` or `ensures`
    /// check.
    Check {
        cond: Val,
        message: Box<str>,
    },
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
    Jump(Target),
    /// Goes to `then` when `cond` is true, else to `els`.
    Branch {
        cond: Val,
        then: Target,
        els: Target,
    },
    Return(Val),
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
}

impl Builtin {
    pub const ALL: [Builtin; 7] = [
        Builtin::F64Round,
        Builtin::F64Floor,
        Builtin::F64Ceil,
        Builtin::F64Abs,
        Builtin::F64Sqrt,
        Builtin::F64OfInt,
        Builtin::IntOfF64,
    ];

    /// The built-in with this prelude name.
    pub fn of(name: &str) -> Option<Builtin> {
        Builtin::ALL.into_iter().find(|b| b.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Builtin::F64Round => "f64_round",
            Builtin::F64Floor => "f64_floor",
            Builtin::F64Ceil => "f64_ceil",
            Builtin::F64Abs => "f64_abs",
            Builtin::F64Sqrt => "f64_sqrt",
            Builtin::F64OfInt => "f64_of_int",
            Builtin::IntOfF64 => "int_of_f64",
        }
    }

    /// The kind of the one parameter.
    pub fn param(self) -> Kind {
        match self {
            Builtin::F64OfInt => Kind::Int(IntKind::I64),
            _ => Kind::F64,
        }
    }

    pub fn ret(self) -> Kind {
        match self {
            Builtin::IntOfF64 => Kind::Int(IntKind::I64),
            _ => Kind::F64,
        }
    }
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Int(k) => k.name(),
            Kind::F64 => "F64",
            Kind::Bool => "Bool",
            Kind::Unit => "Unit",
        }
    }
}

impl Op {
    /// The values the instruction reads, in order.
    pub fn uses(&self) -> Vec<Val> {
        match self {
            Op::Const(_) | Op::Step => Vec::new(),
            Op::IntArith { a, b, .. } | Op::F64Arith { a, b, .. } | Op::Compare { a, b, .. } => {
                vec![*a, *b]
            }
            Op::IntNeg { a, .. } | Op::F64Neg { a } | Op::Not { a } => vec![*a],
            Op::Call { args, .. } | Op::CallBuiltin { args, .. } => args.clone(),
            Op::Check { cond, .. } => vec![*cond],
        }
    }
}

impl End {
    /// The blocks the end can go to, with their arguments.
    pub fn targets(&self) -> Vec<&Target> {
        match self {
            End::Jump(t) => vec![t],
            End::Branch { then, els, .. } => vec![then, els],
            End::Return(_) => Vec::new(),
        }
    }

    /// The values the end reads, in order: the condition or the returned value, then the
    /// arguments of each target.
    pub fn uses(&self) -> Vec<Val> {
        let mut out = match self {
            End::Branch { cond, .. } => vec![*cond],
            End::Return(v) => vec![*v],
            End::Jump(_) => Vec::new(),
        };
        for t in self.targets() {
            out.extend(t.args.iter().copied());
        }
        out
    }
}

impl Func {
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
            .find(|c| c.symbol == symbol)
            .map_or("?", |c| &c.name)
    }
}
