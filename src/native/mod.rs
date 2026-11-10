//! Native code: loops whose body is only typed number instructions run as arm64
//! machine code on macOS. Everywhere else the interpreter runs everything.
//!
//! Native code never reads or writes a `Value`. The interpreter copies the loop's slots
//! into an array of 64-bit words, calls the code, and copies the written slots back.
//! The code stops before any instruction that would stop the program and before the
//! step limit, and the interpreter then runs that instruction itself, so errors keep
//! the interpreter's messages and positions.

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
mod loops;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod mem;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use loops::{Loop, Loops, loop_ends};

#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
pub use none::{Loop, Loops};

/// No native code on this platform: no chunk has a native loop.
#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
mod none {
    use super::{Exit, Slot};
    use crate::compile::Op;
    use crate::value::Value;

    pub struct Loop {
        pub slots: Box<[Slot]>,
        never: std::convert::Infallible,
    }

    impl Loop {
        pub fn run(&self, _slots: &mut [u64], _budget: u64) -> Exit {
            match self.never {}
        }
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
