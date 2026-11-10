//! Native code on arm64 macOS. Everywhere else the interpreter runs everything.
//!
//! Three kinds of native code exist. Number loops (`loops.rs`) run loops whose body is
//! only typed number instructions. Function code (`func.rs`, `rt.rs`) runs every
//! instruction of a chunk: jumps are machine jumps, the typed number instructions are
//! inline, and every other instruction is a call of a runtime function that runs it on
//! the `Machine` with the interpreter's own code. Both use the same code for the typed
//! number instructions (`num.rs`). Typed code (`typed.rs`, `regs.rs`, `typed_rt.rs`) is
//! a call graph of number functions built from the typed form (`src/tir/`), with values
//! in registers and frame slots, real calls, and its own stack.
//!
//! A number loop never reads or writes a `Value`. The interpreter copies the loop's
//! slots into an array of 64-bit words, calls the code, and copies the written slots
//! back. Function code reads and writes the `Int` and `F64` values of the current
//! frame's slots in place, at the offsets in `value::layout`. Neither writes an error:
//! a number loop stops before any instruction that would stop the program and before
//! the step limit, and the interpreter then runs that instruction itself; function
//! code calls the instruction's runtime function. So errors keep the interpreter's
//! messages and positions.

/// The number type a slot holds in a native loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    I64,
    F64,
}

/// A slot that a native loop uses: the local slot, its kind, and whether the loop can
/// write it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub slot: u32,
    pub kind: Kind,
    pub written: bool,
}

/// Where native code stopped: the instruction the interpreter runs next, and the steps
/// the native code counted.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub pc: u64,
    pub steps: u64,
}

pub mod depth;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod arm64;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod func;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod loops;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod mem;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod num;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod regs;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod rt;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod typed;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod typed_rt;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use func::FuncCode;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use loops::{Loop, Loops, loop_ends};
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use mem::Stack;
#[cfg(all(test, target_arch = "aarch64", target_os = "macos"))]
pub(crate) use mem::tests::limit_mappings;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use rt::run_functions;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use typed::TypedCode;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use typed_rt::{Outside, Stopped, run as run_typed};

#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
pub use none::{
    FuncCode, Loop, Loops, Outside, Stack, Stopped, TypedCode, run_functions, run_typed,
};

/// No native code on this platform: no chunk has a native loop or function code.
#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
mod none {
    use super::{Exit, Slot};
    use crate::compile::Op;
    use crate::value::Value;
    use crate::vm::{Machine, Trap};

    #[derive(Debug)]
    pub struct FuncCode {
        never: std::convert::Infallible,
    }

    /// Never runs anything: the interpreter runs the whole program.
    pub fn run_functions(_m: &mut Machine) -> Option<Result<Value, Trap>> {
        None
    }

    pub struct Loop {
        pub slots: Box<[Slot]>,
        never: std::convert::Infallible,
    }

    impl Loop {
        pub fn run(&self, _slots: &mut [u64], _budget: u64) -> Exit {
            match self.never {}
        }
    }

    /// Never built: number functions run in the typed interpreter.
    pub struct TypedCode {
        never: std::convert::Infallible,
    }

    impl TypedCode {
        pub fn build(_graph: &[&crate::tir::Func]) -> Option<TypedCode> {
            None
        }

        pub fn stack_size(&self) -> usize {
            match self.never {}
        }
    }

    pub struct Stack {
        never: std::convert::Infallible,
    }

    impl Stack {
        pub fn new(_size: usize) -> Option<Stack> {
            None
        }

        pub fn size(&self) -> usize {
            match self.never {}
        }
    }

    /// The run's workspace, host, and last `Err` path, as machine code would use them.
    pub struct Outside<'c> {
        pub ws: &'c crate::store::Workspace,
        pub host: &'c mut dyn crate::host::Host,
        pub error_path: &'c mut Option<crate::vm::ErrorPath>,
    }

    pub struct Stopped {
        pub message: String,
        pub count: usize,
        never: std::convert::Infallible,
    }

    impl Stopped {
        pub fn frame(&self, _i: usize) -> (crate::check::SymbolId, crate::span::Span) {
            match self.never {}
        }
    }

    pub fn run_typed(
        code: &TypedCode,
        _entry: crate::check::SymbolId,
        _args: &mut [Value],
        _stack: &mut Stack,
        _counters: &mut crate::tir::run::Counters,
        _entries: &mut u64,
        _outside: Outside,
    ) -> Result<Value, Stopped> {
        match code.never {}
    }

    #[derive(Debug)]
    pub struct Loops;

    impl Loops {
        pub fn build(_code: &[Op], _consts: &[Value]) -> Loops {
            Loops
        }

        pub fn at(&self, _start: usize) -> Option<&Loop> {
            None
        }
    }
}
