//! Native code on arm64 and x86_64 (macOS and Linux): machine code built from the
//! typed form (`src/tir/`) for a call graph (`typed.rs` on arm64, `typed_x64.rs` on
//! x86_64, sharing `store.rs`, `mem.rs`, `switch.rs`, and `typed_rt.rs`), with values in
//! registers and frame slots, real calls, and its own stack. On x86_64 Windows, `mem.rs`,
//! `switch.rs`, and `x64.rs` provide Win64 stack switching (`Stack`, `StackArena`,
//! `switch`) while the typed interpreter runs typed code. Elsewhere (e.g. FreeBSD)
//! the typed interpreter runs without stack switching.

/// The stack one run's typed code runs on. Each thread keeps up to `SPARES` spare
/// stacks: a run takes one the first time it needs a stack, and gives it back when the
/// run ends, so short runs do not map and unmap a stack each. Runs nest on a thread when
/// a `wait` runs a job of a task (`tasks`) or a host's effect starts a run, and each
/// nested run takes another spare.
///
/// A stack is in one place at a time, among the thread's spares or in one `RunStack`,
/// and only the run that owns a `RunStack` runs code on its stack. So two runs never use
/// one stack: a run that starts inside another on the same thread finds no spare the
/// outer run holds, and takes another or maps a stack of its own.
#[derive(Default)]
pub struct RunStack(Option<Stack>);

/// How many spare stacks a thread keeps.
const SPARES: usize = 8;

thread_local! {
    static SPARE_STACKS: std::cell::RefCell<Vec<Stack>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl RunStack {
    /// The run's stack, with at least `size` usable bytes: the one it has when that is
    /// large enough, else the largest of the thread's spares when that is, else a new
    /// one. `None` when the system refuses a new stack.
    ///
    /// Not inlined, as `give_back` is not: a run on a stack run (`tasks::StackRun`) may be
    /// suspended on one thread and resumed on another between two calls, and each call
    /// must find the spares of the thread it runs on, not an address of the thread-local
    /// that the compiler kept from an earlier call in the same function.
    #[inline(never)]
    pub fn get(&mut self, size: usize) -> Option<&mut Stack> {
        if self.0.as_ref().is_none_or(|s| s.size() < size) {
            let spare = SPARE_STACKS
                .try_with(|s| {
                    let mut s = s.borrow_mut();
                    let largest = (0..s.len()).max_by_key(|&i| s[i].size())?;
                    (s[largest].size() >= size).then(|| s.swap_remove(largest))
                })
                .ok()
                .flatten();
            let old = match spare {
                Some(s) => self.0.replace(s),
                None => self.0.replace(Stack::new(size)?),
            };
            give_back(old);
        }
        self.0.as_mut()
    }
}

/// Keeps `stack` among the thread's spares, unless it keeps `SPARES` larger ones. Not
/// inlined (see `RunStack::get`).
#[inline(never)]
fn give_back(stack: Option<Stack>) {
    let Some(mine) = stack else {
        return;
    };
    let _ = SPARE_STACKS.try_with(|s| {
        let mut s = s.borrow_mut();
        s.push(mine);
        if s.len() > SPARES {
            let smallest = (0..s.len()).min_by_key(|&i| s[i].size());
            if let Some(i) = smallest {
                s.swap_remove(i);
            }
        }
    });
}

/// How many spare stacks this thread keeps, for the tests that count the stacks mapped.
#[inline(never)]
pub fn spare_stacks() -> usize {
    SPARE_STACKS.try_with(|s| s.borrow().len()).unwrap_or(0)
}

impl Drop for RunStack {
    /// Gives the stack back to the thread's spares.
    fn drop(&mut self) {
        give_back(self.0.take());
    }
}

#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
mod args;
#[cfg(all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")))]
mod arm64;
#[cfg(all(
    test,
    target_arch = "aarch64",
    any(target_os = "macos", target_os = "linux")
))]
mod code_tests;
#[cfg(all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")))]
mod consts;
#[cfg(all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")))]
mod facts;
#[cfg(any(
    all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ),
    all(target_arch = "x86_64", target_os = "windows")
))]
mod mem;
#[cfg(all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")))]
mod num;
#[cfg(all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")))]
mod regs;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
mod store;
#[cfg(any(
    all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ),
    all(target_arch = "x86_64", target_os = "windows")
))]
pub mod switch;
#[cfg(all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")))]
mod typed;
#[cfg(all(target_arch = "x86_64", any(target_os = "macos", target_os = "linux")))]
#[path = "typed_x64.rs"]
mod typed;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
mod typed_rt;
#[cfg(all(
    target_arch = "x86_64",
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod x64;

#[cfg(all(
    test,
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) use mem::tests::limit_mappings;
#[cfg(any(
    all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ),
    all(target_arch = "x86_64", target_os = "windows")
))]
pub use mem::{Stack, StackArena, restore_stack_bytes, save_stack_bytes};
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub use store::{CodeStore, EntryCode, Unit};
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub use typed::TypedCode;
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub use typed_rt::{Outside, Stopped, run as run_typed, run_below as run_typed_below};

#[cfg(not(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
)))]
pub use none::{
    CodeStore, EntryCode, Outside, Stopped, TypedCode, Unit, run_typed, run_typed_below,
};

#[cfg(not(any(
    all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ),
    all(target_arch = "x86_64", target_os = "windows")
)))]
pub use no_switch::{Stack, StackArena, restore_stack_bytes, save_stack_bytes, switch};

/// No native code on this platform: the typed interpreter runs every typed function.
#[cfg(not(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
)))]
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

    /// The run's workspace, host, and last `Err` path, as machine code would use them.
    pub struct Outside<'c> {
        pub ws: &'c crate::store::Workspace,
        pub host: &'c mut dyn crate::tasks::Effects,
        pub error_path: &'c mut Option<crate::vm::ErrorPath>,
    }

    pub struct Stopped {
        pub message: String,
        pub count: usize,
        pub spawns: Vec<usize>,
        never: std::convert::Infallible,
    }

    impl Stopped {
        pub fn frame(&self, _i: usize) -> (crate::check::SymbolId, crate::span::Span) {
            match self.never {}
        }
    }

    pub use crate::tir::Unit;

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
    pub struct CodeStore(());

    impl CodeStore {
        pub fn plain() -> CodeStore {
            CodeStore(())
        }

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
        _stack: &mut super::Stack,
        _counters: &mut crate::tir::run::Counters,
        _entries: &mut u64,
        _outside: Outside,
    ) -> Result<Value, Stopped> {
        match code.never {}
    }

    pub fn run_typed_below(
        code: &EntryCode,
        _func: &crate::tir::Func,
        _args: &mut [Value],
        _low: usize,
        _counters: &mut crate::tir::run::Counters,
        _entries: &mut u64,
        _outside: Outside,
    ) -> Option<Result<Value, Stopped>> {
        match code.never {}
    }
}

/// No stack switching on this platform: a run never makes a stack run (`switch::available`
/// is false).
#[cfg(not(any(
    all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ),
    all(target_arch = "x86_64", target_os = "windows")
)))]
mod no_switch {
    pub struct Stack {
        never: std::convert::Infallible,
    }

    impl Stack {
        pub fn new(_size: usize) -> Option<Stack> {
            None
        }

        pub fn mapped() -> usize {
            0
        }

        pub fn unmapped() -> usize {
            0
        }

        pub fn peak() -> usize {
            0
        }

        pub fn reset_peak() {}

        pub fn size(&self) -> usize {
            match self.never {}
        }

        pub fn top(&self) -> *mut u8 {
            match self.never {}
        }

        pub fn low(&self) -> usize {
            match self.never {}
        }
    }

    pub struct StackArena {
        never: std::convert::Infallible,
    }

    impl StackArena {
        pub fn new(_slot_size: usize, _max_slots: usize) -> Option<StackArena> {
            None
        }

        pub fn max_slots(&self) -> usize {
            match self.never {}
        }

        pub fn committed(&self) -> usize {
            match self.never {}
        }

        pub fn commit_next(&mut self) -> Option<(usize, *mut u8, usize)> {
            match self.never {}
        }

        pub fn slot_bounds(&self, _index: usize) -> (*mut u8, usize) {
            match self.never {}
        }

        /// # Safety
        ///
        /// Never called: `new` returns `None`.
        pub unsafe fn release_pages(&self, _index: usize, _from_sp: usize) {
            match self.never {}
        }
    }

    /// # Safety
    ///
    /// Never called: `switch::available` is false.
    pub unsafe fn save_stack_bytes(_sp: u64, _top: *mut u8) -> Box<[u8]> {
        unreachable!("no stack switching on this platform")
    }

    /// # Safety
    ///
    /// Never called: `switch::available` is false.
    pub unsafe fn restore_stack_bytes(_sp: u64, _top: *mut u8, _bytes: &[u8]) {
        unreachable!("no stack switching on this platform")
    }

    /// No stack switching: a run never makes a stack run (`switch::available` is false).
    pub mod switch {
        pub type Entry = unsafe extern "C" fn(arg: *mut (), message: u64) -> !;

        pub fn available() -> bool {
            false
        }

        /// # Safety
        ///
        /// Never called: `available` is false.
        pub unsafe fn prepare(_top: *mut u8, _entry: Entry, _arg: *mut ()) -> u64 {
            unreachable!("no stack switching on this platform")
        }

        pub fn prepare_saved(_top: *mut u8, _entry: Entry, _arg: *mut ()) -> (u64, Box<[u8]>) {
            unreachable!("no stack switching on this platform")
        }

        /// # Safety
        ///
        /// Never called: `available` is false.
        pub unsafe fn switch(_save: *mut u64, _to: u64, _message: u64) -> u64 {
            unreachable!("no stack switching on this platform")
        }
    }
}
