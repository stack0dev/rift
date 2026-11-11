//! Native code on arm64 macOS: machine code built from the typed form (`src/tir/`) for
//! a call graph (`typed.rs`, `regs.rs`, `typed_rt.rs`), with values in registers and
//! frame slots, real calls, and its own stack. Everywhere else the typed interpreter
//! runs it.

/// The stack one run's typed code runs on. Each thread keeps one spare stack: a run
/// takes it the first time it needs a stack, and gives it back when the run ends, so
/// short runs do not map and unmap a stack each.
///
/// A stack is in one place at a time, the thread's spare or one `RunStack`, and only the
/// run that owns a `RunStack` runs code on its stack. So two runs never use one stack:
/// a run that starts inside another on the same thread, from a host's effect for
/// example, finds no spare while the outer run holds it, and maps a stack of its own.
#[derive(Default)]
pub struct RunStack(Option<Stack>);

thread_local! {
    static SPARE_STACK: std::cell::Cell<Option<Stack>> = const { std::cell::Cell::new(None) };
}

impl RunStack {
    /// The run's stack, with at least `size` usable bytes: the one it has when that is
    /// large enough, else the thread's spare when that is, else a new one. `None` when
    /// the system refuses a new stack.
    pub fn get(&mut self, size: usize) -> Option<&mut Stack> {
        if self.0.as_ref().is_none_or(|s| s.size() < size) {
            let spare = SPARE_STACK.try_with(|s| s.take()).ok().flatten();
            self.0 = match spare.filter(|s| s.size() >= size) {
                Some(s) => Some(s),
                None => Some(Stack::new(size)?),
            };
        }
        self.0.as_mut()
    }
}

impl Drop for RunStack {
    /// Gives the stack back as the thread's spare; of two, the larger stays.
    fn drop(&mut self) {
        let Some(mine) = self.0.take() else {
            return;
        };
        let _ = SPARE_STACK.try_with(|s| {
            let kept = match s.take() {
                Some(other) if other.size() > mine.size() => other,
                _ => mine,
            };
            s.set(Some(kept));
        });
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod arm64;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod mem;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod num;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod regs;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod store;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod typed;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
mod typed_rt;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use mem::Stack;
#[cfg(all(test, target_arch = "aarch64", target_os = "macos"))]
pub(crate) use mem::tests::limit_mappings;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use store::{CodeStore, EntryCode, Unit};
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use typed::TypedCode;
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub use typed_rt::{Outside, Stopped, run as run_typed};

#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
pub use none::{CodeStore, EntryCode, Outside, Stack, Stopped, TypedCode, Unit, run_typed};

/// No native code on this platform: the typed interpreter runs every typed function.
#[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
mod none {
    use crate::value::Value;

    /// Never built: every function runs in the typed interpreter.
    pub struct TypedCode {
        never: std::convert::Infallible,
    }

    impl TypedCode {
        pub fn build(
            _graph: &[&crate::tir::Func],
            _lines: &[&crate::tir::Func],
            _lines_numbers: bool,
        ) -> Option<TypedCode> {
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

    /// What a unit of code would be: no unit has code on this platform.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum Unit {
        Func(crate::check::SymbolId),
        Tests(crate::check::SymbolId),
    }

    /// Never built.
    pub struct EntryCode {
        never: std::convert::Infallible,
    }

    impl EntryCode {
        pub fn stack_size(&self) -> usize {
            match self.never {}
        }
    }

    /// The machine code of a workspace, which is always empty here.
    #[derive(Default)]
    pub struct CodeStore;

    impl CodeStore {
        pub fn functions_compiled(&self) -> u64 {
            0
        }

        pub fn code_batches(&self) -> u64 {
            0
        }

        pub fn code_drops(&self) -> u64 {
            0
        }

        pub fn code_bytes(&self) -> (usize, usize) {
            (0, 0)
        }

        pub fn entry(
            &self,
            _ws: &crate::store::Workspace,
            _unit: Unit,
            _line: Option<u32>,
        ) -> Option<EntryCode> {
            None
        }

        pub fn prepare(&self, _ws: &crate::store::Workspace, _units: &[Unit]) {}

        pub fn forget(&mut self, _id: crate::check::SymbolId) {}
    }

    pub fn run_typed(
        code: &EntryCode,
        _func: &crate::tir::Func,
        _args: &mut [Value],
        _stack: &mut Stack,
        _counters: &mut crate::tir::run::Counters,
        _entries: &mut u64,
        _outside: Outside,
    ) -> Result<Value, Stopped> {
        match code.never {}
    }
}
