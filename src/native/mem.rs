//! Executable memory for generated machine code. A mapping is never writable and
//! executable at the same time: the code is copied into read-write memory, which then
//! becomes read-execute. When macOS refuses that change, `MAP_JIT` memory is used, with
//! writes turned on for this thread only while the code is copied.
//!
//! Also the stack that machine code built from the typed form runs on (`Stack`), which
//! is read-write and never executable.

use super::Exit;
use super::rt::RawMachine;
use super::typed_rt::RawContext;

/// A native loop. `slots` points to the loop's slot array, and `budget` is how many
/// more steps the run may count.
pub type LoopFn = unsafe extern "C" fn(slots: *mut u64, budget: u64) -> Exit;

/// Enters function code at `at` with the machine `m`. Returns a status from `rt.rs`
/// when the run ends, stops, or leaves machine code.
pub type Enter = unsafe extern "C" fn(m: *mut RawMachine, at: *const u8) -> u64;

/// The entry stub of machine code built from the typed form: switches to the stack
/// whose highest address is `top`, calls the function at `at` with the arguments in the
/// context, and returns the stop flag. See `typed_rt`.
pub type TypedEnter = unsafe extern "C" fn(cx: *mut RawContext, at: *const u8, top: *mut u8) -> u64;

unsafe extern "C" {
    /// Makes the instruction cache see new code (libSystem).
    fn sys_icache_invalidate(start: *mut libc::c_void, len: libc::size_t);
}

/// How a mapping became executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Read-write, then read-execute with `mprotect`.
    Protect,
    /// `MAP_JIT`, with writes turned on for this thread while copying.
    MapJit,
}

/// Machine code in its own mapping. The memory is read-execute after `new` returns and
/// never changes again.
pub struct ExecMem {
    ptr: *mut u8,
    len: usize,
    words: usize,
}

// SAFETY: the mapping is read-execute from the end of construction until `Drop` unmaps
// it, and nothing writes to it in between, so sharing the pointer between threads
// cannot cause a data race.
unsafe impl Send for ExecMem {}
// SAFETY: as for `Send`: every access after construction is a read or an execution of
// memory that never changes.
unsafe impl Sync for ExecMem {}

fn page_size() -> usize {
    // SAFETY: `sysconf` reads a system constant and has no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if n > 0 { n as usize } else { 16384 }
}

impl ExecMem {
    /// Copies `words` into new executable memory. `None` when there is no code or the
    /// system gives no executable memory.
    pub fn new(words: &[u32]) -> Option<ExecMem> {
        #[cfg(test)]
        if tests::refuse_mapping() {
            return None;
        }
        ExecMem::with_method(words, Method::Protect)
            .or_else(|| ExecMem::with_method(words, Method::MapJit))
    }

    fn with_method(words: &[u32], method: Method) -> Option<ExecMem> {
        if words.is_empty() {
            return None;
        }
        let bytes = words.len().checked_mul(4)?;
        let page = page_size();
        let len = bytes.checked_add(page - 1)? / page * page;
        let (prot, flags) = match method {
            Method::Protect => (
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
            ),
            // The hardware keeps `MAP_JIT` memory writable or executable for each
            // thread, never both; `pthread_jit_write_protect_np` picks which.
            Method::MapJit => (
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT,
            ),
        };
        // SAFETY: an anonymous mapping at an address the system picks touches no
        // existing memory.
        let ptr = unsafe { libc::mmap(std::ptr::null_mut(), len, prot, flags, -1, 0) };
        if ptr == libc::MAP_FAILED {
            return None;
        }
        // From here `Drop` unmaps the memory on every path.
        let mem = ExecMem {
            ptr: ptr as *mut u8,
            len,
            words: words.len(),
        };
        match method {
            Method::Protect => {
                // SAFETY: the mapping is `len >= bytes` bytes, read-write, and owned by
                // `mem` alone; `words` is `bytes` bytes and cannot overlap a new mapping.
                unsafe {
                    std::ptr::copy_nonoverlapping(words.as_ptr() as *const u8, mem.ptr, bytes)
                };
                // SAFETY: `ptr` and `len` are exactly the mapping made above.
                let r = unsafe { libc::mprotect(ptr, len, libc::PROT_READ | libc::PROT_EXEC) };
                if r != 0 {
                    return None;
                }
            }
            Method::MapJit => {
                // SAFETY: turning writes on for this thread changes only this thread's
                // view of `MAP_JIT` memory, and no code in this mapping runs yet.
                unsafe { libc::pthread_jit_write_protect_np(0) };
                // SAFETY: as in the `Protect` case; this thread can write the mapping
                // until writes are turned off below.
                unsafe {
                    std::ptr::copy_nonoverlapping(words.as_ptr() as *const u8, mem.ptr, bytes)
                };
                // SAFETY: turns this thread's view back to execute-only, its default.
                unsafe { libc::pthread_jit_write_protect_np(1) };
            }
        }
        // SAFETY: the range is inside the mapping, which holds the new code.
        unsafe { sys_icache_invalidate(ptr, bytes) };
        Some(mem)
    }

    /// The function whose first instruction is word `word` of the code.
    pub fn entry(&self, word: usize) -> LoopFn {
        assert!(word < self.words, "the entry is inside the code");
        // SAFETY: `ptr + 4*word` is inside the mapping and 4-byte aligned, which is
        // all a function pointer to arm64 code needs. Calling it is `unsafe`: the
        // caller must know that the code there follows the `LoopFn` contract.
        unsafe { std::mem::transmute::<*mut u8, LoopFn>(self.ptr.add(4 * word)) }
    }

    /// The address of word `word` of the code.
    pub fn address(&self, word: usize) -> *const u8 {
        assert!(word < self.words, "the address is inside the code");
        self.ptr.wrapping_add(4 * word)
    }

    /// The function code entry whose first instruction is word `word` of the code.
    pub fn enter(&self, word: usize) -> Enter {
        let at = self.address(word);
        // SAFETY: `at` is inside the mapping and 4-byte aligned, which is all a function
        // pointer to arm64 code needs. Calling it is `unsafe`: the caller must know that
        // the code there follows the `Enter` contract.
        unsafe { std::mem::transmute::<*const u8, Enter>(at) }
    }

    /// The entry stub of typed code whose first instruction is word `word` of the code.
    pub fn typed_enter(&self, word: usize) -> TypedEnter {
        let at = self.address(word);
        // SAFETY: `at` is inside the mapping and 4-byte aligned, which is all a function
        // pointer to arm64 code needs. Calling it is `unsafe`: the caller must know that
        // the code there follows the `TypedEnter` contract.
        unsafe { std::mem::transmute::<*const u8, TypedEnter>(at) }
    }
}

impl Drop for ExecMem {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` are the mapping `new` made, and no `LoopFn` from it
        // runs after its owner is dropped: callers hold the owner while they call.
        unsafe { libc::munmap(self.ptr as *mut libc::c_void, self.len) };
    }
}

/// A stack for machine code: an anonymous read-write mapping with an inaccessible guard
/// page at its low end. It is never executable. Memory is only touched as the code uses
/// it, so a large stack costs little until it is used.
pub struct Stack {
    ptr: *mut u8,
    /// The whole mapping, guard page included.
    len: usize,
}

impl Stack {
    /// A stack with at least `size` usable bytes above its guard page. `None` when the
    /// system refuses the mapping or the guard page.
    pub fn new(size: usize) -> Option<Stack> {
        let page = page_size();
        let usable = size.checked_add(page - 1)? / page * page;
        let len = usable.checked_add(page)?;
        // SAFETY: an anonymous mapping at an address the system picks touches no
        // existing memory.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return None;
        }
        // From here `Drop` unmaps the memory on every path.
        let stack = Stack {
            ptr: ptr as *mut u8,
            len,
        };
        // SAFETY: the first page is inside the mapping made above, which nothing else
        // uses. Code that runs past the stack's end faults on it instead of writing
        // other memory.
        let r = unsafe { libc::mprotect(ptr, page, libc::PROT_NONE) };
        if r != 0 {
            return None;
        }
        Some(stack)
    }

    /// The usable bytes, above the guard page.
    pub fn size(&self) -> usize {
        self.len - page_size()
    }

    /// The address just above the highest usable byte, where the stack starts. It is
    /// a multiple of the page size, so it is 16-byte aligned.
    pub fn top(&self) -> *mut u8 {
        self.ptr.wrapping_add(self.len)
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` are the mapping `new` made. No code runs on the stack
        // after its owner is dropped: the entry stub switches back before it returns,
        // and callers hold the owner while they call.
        unsafe { libc::munmap(self.ptr as *mut libc::c_void, self.len) };
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::native::arm64::{Asm, Cond, X, XZR};
    use std::cell::Cell;

    thread_local! {
        /// How many more mappings `ExecMem::new` makes on this thread before it refuses
        /// every one. `None` puts no limit.
        static MAPPINGS_LEFT: Cell<Option<usize>> = const { Cell::new(None) };
    }

    /// Lets `ExecMem::new` make `n` more mappings on this thread, then refuse, until
    /// the returned value is dropped.
    pub(crate) fn limit_mappings(n: usize) -> impl Drop {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                MAPPINGS_LEFT.set(None);
            }
        }
        MAPPINGS_LEFT.set(Some(n));
        Reset
    }

    /// Whether `ExecMem::new` refuses this mapping, and counts it when it does not.
    pub(super) fn refuse_mapping() -> bool {
        match MAPPINGS_LEFT.get() {
            None => false,
            Some(0) => true,
            Some(n) => {
                MAPPINGS_LEFT.set(Some(n - 1));
                false
            }
        }
    }

    fn code(f: impl FnOnce(&mut Asm)) -> Vec<u32> {
        let mut a = Asm::new();
        f(&mut a);
        a.finish().unwrap()
    }

    /// `x0 = 42`, then return; `x1`, the budget, comes back as `steps`.
    fn forty_two() -> Vec<u32> {
        code(|a| {
            a.movz(X(0), 42, 0);
            a.ret();
        })
    }

    fn call(mem: &ExecMem, word: usize, slots: &mut [u64], budget: u64) -> Exit {
        let f = mem.entry(word);
        // SAFETY: each test function reads and writes at most `slots[0..2]`, saves no
        // register it does not restore, and returns.
        unsafe { f(slots.as_mut_ptr(), budget) }
    }

    #[test]
    fn a_function_that_returns_a_constant_runs_with_each_method() {
        for method in [Method::Protect, Method::MapJit] {
            let mem = ExecMem::with_method(&forty_two(), method)
                .unwrap_or_else(|| panic!("no executable memory with {method:?}"));
            let exit = call(&mem, 0, &mut [], 7);
            assert_eq!(exit, Exit { pc: 42, steps: 7 });
        }
    }

    /// `new` tries `mprotect` first, so this is the method it uses here.
    #[test]
    fn mprotect_gives_executable_memory() {
        assert!(ExecMem::with_method(&forty_two(), Method::Protect).is_some());
    }

    #[test]
    fn no_code_gives_no_memory() {
        assert!(ExecMem::new(&[]).is_none());
    }

    /// Counts the budget down to zero in a loop and returns the passes as `pc`.
    #[test]
    fn a_function_with_a_loop_runs() {
        let words = code(|a| {
            let top = a.label();
            let done = a.label();
            a.movz(X(0), 0, 0);
            a.bind(top);
            a.cbz(X(1), done);
            a.subs_imm(X(1), X(1), 1);
            a.movz(X(2), 1, 0);
            a.adds(X(0), X(0), X(2));
            a.b(top);
            a.bind(done);
            a.mov(X(1), XZR);
            a.ret();
        });
        let mem = ExecMem::new(&words).unwrap();
        assert_eq!(call(&mem, 0, &mut [], 1000), Exit { pc: 1000, steps: 0 });
    }

    /// Reads `slots[0]`, writes twice it to `slots[1]`, and returns 1 unless the sum
    /// overflowed.
    #[test]
    fn a_function_reads_and_writes_through_its_pointer() {
        let words = code(|a| {
            let overflow = a.label();
            a.ldr_x(X(2), X(0), 0);
            a.adds(X(2), X(2), X(2));
            a.b_cond(Cond::Vs, overflow);
            a.str_x(X(2), X(0), 1);
            a.movz(X(0), 1, 0);
            a.ret();
            a.bind(overflow);
            a.movz(X(0), 0, 0);
            a.ret();
        });
        let mem = ExecMem::new(&words).unwrap();
        let mut slots = [21, 0];
        assert_eq!(call(&mem, 0, &mut slots, 0).pc, 1);
        assert_eq!(slots, [21, 42]);
        let mut slots = [i64::MAX as u64, 5];
        assert_eq!(call(&mem, 0, &mut slots, 0).pc, 0);
        assert_eq!(slots, [i64::MAX as u64, 5]);
    }

    #[test]
    fn an_entry_after_the_first_word_runs() {
        let mut words = forty_two();
        words.extend(code(|a| {
            a.movz(X(0), 9, 0);
            a.ret();
        }));
        let mem = ExecMem::new(&words).unwrap();
        assert_eq!(call(&mem, 2, &mut [], 0).pc, 9);
        assert_eq!(call(&mem, 0, &mut [], 0).pc, 42);
    }

    #[test]
    fn memory_is_shared_between_threads() {
        let mem = std::sync::Arc::new(ExecMem::new(&forty_two()).unwrap());
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let mem = mem.clone();
                std::thread::spawn(move || call(&mem, 0, &mut [], 1).pc)
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), 42);
        }
    }
}
