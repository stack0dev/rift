//! Executable memory for generated machine code. A mapping is never writable and
//! executable at the same time: the code is copied into read-write memory, which then
//! becomes read-execute. When macOS refuses that change, `MAP_JIT` memory is used, with
//! writes turned on for this thread only while the code is copied.
//!
//! Also the stack that machine code built from the typed form runs on (`Stack`), which
//! is read-write and never executable.

#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::typed_rt::RawContext;

/// The entry stub of machine code built from the typed form: switches to the stack
/// whose highest address is `top`, calls the function at `at` with the arguments in the
/// context, and returns the stop flag. See `typed_rt`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub type TypedEnter = unsafe extern "C" fn(cx: *mut RawContext, at: *const u8, top: *mut u8) -> u64;

/// One unit of generated machine code: a 32-bit instruction word on arm64, a byte on x86_64.
#[cfg(target_arch = "aarch64")]
pub type CodeUnit = u32;
#[cfg(target_arch = "x86_64")]
pub type CodeUnit = u8;

/// Byte width of one `CodeUnit` (4 on arm64, 1 on x86_64).
pub const CODE_UNIT_BYTES: usize = std::mem::size_of::<CodeUnit>();

#[cfg(target_os = "windows")]
mod win32 {
    pub const MEM_COMMIT: u32 = 0x0000_1000;
    pub const MEM_RESERVE: u32 = 0x0000_2000;
    pub const MEM_RESET: u32 = 0x0008_0000;
    pub const MEM_RELEASE: u32 = 0x0000_8000;
    pub const PAGE_NOACCESS: u32 = 0x01;
    pub const PAGE_READWRITE: u32 = 0x04;
    pub const PAGE_EXECUTE_READ: u32 = 0x20;

    #[repr(C)]
    pub struct SystemInfo {
        pub oem_id: u32,
        pub page_size: u32,
        pub min_app_addr: *mut libc::c_void,
        pub max_app_addr: *mut libc::c_void,
        pub active_processor_mask: usize,
        pub number_of_processors: u32,
        pub processor_type: u32,
        pub allocation_granularity: u32,
        pub processor_level: u16,
        pub processor_revision: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn VirtualAlloc(
            addr: *mut libc::c_void,
            size: usize,
            alloc_type: u32,
            protect: u32,
        ) -> *mut libc::c_void;
        pub fn VirtualProtect(
            addr: *mut libc::c_void,
            size: usize,
            new_protect: u32,
            old_protect: *mut u32,
        ) -> i32;
        pub fn VirtualFree(addr: *mut libc::c_void, size: usize, free_type: u32) -> i32;
        pub fn GetSystemInfo(info: *mut SystemInfo);
        pub fn GetCurrentProcess() -> *mut libc::c_void;
        pub fn FlushInstructionCache(
            process: *mut libc::c_void,
            base: *const libc::c_void,
            size: usize,
        ) -> i32;
    }
}

/// Tracks active `Stack` and `StackArena` virtual ranges on Windows so `switch::prepare`
/// and `switch::prepare_saved` can populate the Win64 TIB `StackLimit` and
/// `DeallocationStack` fields directly from a stack's `top` pointer.
#[cfg(target_os = "windows")]
mod regions {
    use std::sync::{Mutex, OnceLock};

    enum Entry {
        Single {
            top: usize,
            low: usize,
        },
        Arena {
            base: usize,
            end: usize,
            usable: usize,
        },
    }

    fn table() -> &'static Mutex<Vec<Entry>> {
        static TABLE: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();
        TABLE.get_or_init(|| Mutex::new(Vec::new()))
    }

    pub(super) fn register_stack(top: *mut u8, low: usize) {
        let mut g = table().lock().unwrap_or_else(|e| e.into_inner());
        g.push(Entry::Single {
            top: top as usize,
            low,
        });
    }

    pub(super) fn unregister_stack(top: *mut u8) {
        let addr = top as usize;
        let mut g = table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = g
            .iter()
            .position(|e| matches!(e, Entry::Single { top, .. } if *top == addr))
        {
            g.swap_remove(i);
        }
    }

    pub(super) fn register_arena(base: *mut u8, total_len: usize, usable: usize) {
        let base = base as usize;
        let mut g = table().lock().unwrap_or_else(|e| e.into_inner());
        g.push(Entry::Arena {
            base,
            end: base + total_len,
            usable,
        });
    }

    pub(super) fn unregister_arena(base: *mut u8) {
        let addr = base as usize;
        let mut g = table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = g
            .iter()
            .position(|e| matches!(e, Entry::Arena { base, .. } if *base == addr))
        {
            g.swap_remove(i);
        }
    }

    pub(crate) fn stack_low(top: *mut u8) -> usize {
        let addr = top as usize;
        let g = table().lock().unwrap_or_else(|e| e.into_inner());
        for entry in g.iter() {
            match *entry {
                Entry::Single { top, low } if top == addr => return low,
                Entry::Arena { base, end, usable } if addr > base && addr <= end => {
                    return addr - usable;
                }
                _ => {}
            }
        }
        addr.saturating_sub(64 * 1024)
    }
}

#[cfg(target_os = "windows")]
pub(crate) use regions::stack_low;

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
unsafe extern "C" {
    /// Makes the instruction cache see new code (libSystem).
    fn sys_icache_invalidate(start: *mut libc::c_void, len: libc::size_t);
}

#[cfg(all(target_arch = "aarch64", target_os = "linux"))]
unsafe extern "C" {
    /// Makes the instruction cache see new code (libgcc / compiler-rt).
    fn __clear_cache(start: *mut libc::c_void, end: *mut libc::c_void);
}

unsafe fn flush_icache(_start: *mut libc::c_void, _len: usize) {
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    // SAFETY: Caller guarantees `[_start, _start + _len)` is a mapped code range.
    unsafe {
        sys_icache_invalidate(_start, _len);
    }
    #[cfg(all(target_arch = "aarch64", target_os = "linux"))]
    // SAFETY: Caller guarantees `[_start, _start + _len)` is a mapped code range.
    unsafe {
        __clear_cache(_start, _start.cast::<u8>().add(_len).cast());
    }
    #[cfg(target_os = "windows")]
    // SAFETY: Caller guarantees `[_start, _start + _len)` is a mapped code range.
    unsafe {
        let _ = win32::FlushInstructionCache(win32::GetCurrentProcess(), _start.cast(), _len);
    }
    // Unix x86_64 hardware maintains coherent instruction caches across mprotect.
}

/// How a mapping became executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Read-write, then read-execute with `mprotect` (or `VirtualProtect` on Windows).
    Protect,
    /// `MAP_JIT`, with writes turned on for this thread while copying.
    MapJit,
}

/// Machine code in its own mapping. The memory is read-execute after `new` returns and
/// never changes again.
pub struct ExecMem {
    ptr: *mut u8,
    #[cfg_attr(target_os = "windows", allow(dead_code))]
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

#[cfg(not(target_os = "windows"))]
fn page_size() -> usize {
    // SAFETY: `sysconf` reads a system constant and has no preconditions.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if n > 0 { n as usize } else { 16384 }
}

#[cfg(target_os = "windows")]
fn page_size() -> usize {
    let mut info = std::mem::MaybeUninit::<win32::SystemInfo>::zeroed();
    // SAFETY: `info` points to valid writable storage for `SYSTEM_INFO`, which
    // `GetSystemInfo` initializes before returning.
    let n = unsafe {
        win32::GetSystemInfo(info.as_mut_ptr());
        info.assume_init().page_size as usize
    };
    if n > 0 { n } else { 4096 }
}

impl ExecMem {
    /// Copies `words` into new executable memory. `None` when there is no code or the
    /// system gives no executable memory.
    #[cfg(test)]
    pub fn new(words: &[CodeUnit]) -> Option<ExecMem> {
        ExecMem::linked(words, &[])
    }

    /// Copies `words` into new executable memory, patching each far-call site in `far`
    /// to a direct relative call when the target is in reach (`bl` ±128 MB on arm64,
    /// `call rel32` ±2 GB on x86_64). A call left to its veneer reaches the same code.
    pub fn linked(words: &[CodeUnit], far: &[(usize, u64)]) -> Option<ExecMem> {
        #[cfg(test)]
        if tests::refuse_mapping() {
            return None;
        }
        ExecMem::with_method(words, far, Method::Protect)
            .or_else(|| ExecMem::with_method(words, far, Method::MapJit))
    }

    /// The direct `bl` from word `at` of code mapped at `base` to `target`, when it is in
    /// reach.
    #[cfg(target_arch = "aarch64")]
    fn direct_bl(base: usize, at: usize, target: u64) -> Option<u32> {
        #[cfg(test)]
        if tests::keeps_veneers() {
            return None;
        }
        let from = (base + 4 * at) as i64;
        let delta = (target as i64).checked_sub(from)?;
        let words = delta / 4;
        let limit = 1i64 << 25;
        (delta % 4 == 0 && (-limit..limit).contains(&words))
            .then_some(0x9400_0000 | (words as u32 & 0x03FF_FFFF))
    }

    /// The direct `rel32` displacement for `call rel32` (`E8`) at byte `at` of code
    /// mapped at `base` to `target`, when it fits in `i32`.
    #[cfg(target_arch = "x86_64")]
    fn direct_call_rel32(base: usize, at: usize, target: u64) -> Option<i32> {
        #[cfg(test)]
        if tests::keeps_veneers() {
            return None;
        }
        let next = (base + at + 5) as i64;
        let delta = (target as i64).checked_sub(next)?;
        i32::try_from(delta).ok()
    }

    /// The code units to copy into a mapping at `base`, with in-reach `far` calls patched.
    fn patched(words: &[CodeUnit], far: &[(usize, u64)], base: usize) -> Vec<CodeUnit> {
        let mut out = words.to_vec();
        #[cfg(target_arch = "aarch64")]
        for &(at, target) in far {
            debug_assert_eq!(out[at] & 0xFC00_0000, 0x9400_0000, "word {at} is a `bl`");
            if let Some(w) = ExecMem::direct_bl(base, at, target) {
                out[at] = w;
            }
        }
        #[cfg(target_arch = "x86_64")]
        for &(at, target) in far {
            debug_assert_eq!(out[at], 0xE8, "byte {at} is a near `call`");
            if let Some(disp) = ExecMem::direct_call_rel32(base, at, target) {
                out[at + 1..at + 5].copy_from_slice(&disp.to_le_bytes());
            }
        }
        out
    }

    #[cfg(not(target_os = "windows"))]
    fn with_method(words: &[CodeUnit], far: &[(usize, u64)], method: Method) -> Option<ExecMem> {
        if words.is_empty() {
            return None;
        }
        let bytes = words.len().checked_mul(CODE_UNIT_BYTES)?;
        let page = page_size();
        let len = bytes.checked_add(page - 1)? / page * page;
        let (prot, flags) = match method {
            Method::Protect => (
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
            ),
            // The hardware keeps `MAP_JIT` memory writable or executable for each
            // thread, never both; `pthread_jit_write_protect_np` picks which.
            #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
            Method::MapJit => (
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT,
            ),
            #[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
            Method::MapJit => return None,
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
        let patched;
        let words = if far.is_empty() {
            words
        } else {
            patched = ExecMem::patched(words, far, ptr as usize);
            &patched[..]
        };
        match method {
            Method::Protect => {
                // SAFETY: the mapping is `len >= bytes` bytes, read-write, and owned by
                // `mem` alone; `words` is `bytes` bytes and cannot overlap a new mapping.
                unsafe {
                    std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), mem.ptr, bytes)
                };
                // SAFETY: `ptr` and `len` are exactly the mapping made above.
                let r = unsafe { libc::mprotect(ptr, len, libc::PROT_READ | libc::PROT_EXEC) };
                if r != 0 {
                    return None;
                }
            }
            #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
            Method::MapJit => {
                // SAFETY: turning writes on for this thread changes only this thread's
                // view of `MAP_JIT` memory, and no code in this mapping runs yet.
                unsafe { libc::pthread_jit_write_protect_np(0) };
                // SAFETY: as in the `Protect` case; this thread can write the mapping
                // until writes are turned off below.
                unsafe {
                    std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), mem.ptr, bytes)
                };
                // SAFETY: turns this thread's view back to execute-only, its default.
                unsafe { libc::pthread_jit_write_protect_np(1) };
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
            Method::MapJit => return None,
        }
        // SAFETY: the range is inside the mapping, which holds the new code.
        unsafe { flush_icache(ptr, bytes) };
        Some(mem)
    }

    #[cfg(target_os = "windows")]
    fn with_method(words: &[CodeUnit], far: &[(usize, u64)], method: Method) -> Option<ExecMem> {
        if words.is_empty() || method != Method::Protect {
            return None;
        }
        let bytes = words.len().checked_mul(CODE_UNIT_BYTES)?;
        let page = page_size();
        let len = bytes.checked_add(page - 1)? / page * page;
        // SAFETY: allocating anonymous read-write memory at a system-chosen address
        // touches no existing memory.
        let ptr = unsafe {
            win32::VirtualAlloc(
                std::ptr::null_mut(),
                len,
                win32::MEM_COMMIT | win32::MEM_RESERVE,
                win32::PAGE_READWRITE,
            )
        };
        if ptr.is_null() {
            return None;
        }
        // From here `Drop` releases the allocation on every path.
        let mem = ExecMem {
            ptr: ptr as *mut u8,
            len,
            words: words.len(),
        };
        let patched;
        let words = if far.is_empty() {
            words
        } else {
            patched = ExecMem::patched(words, far, ptr as usize);
            &patched[..]
        };
        // SAFETY: the allocation is `len >= bytes` bytes, read-write, and owned by `mem`
        // alone; `words` is `bytes` bytes and cannot overlap a fresh `VirtualAlloc`.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), mem.ptr, bytes) };
        let mut old = 0u32;
        // SAFETY: `[ptr, ptr + len)` is the allocation made above; transitioning to
        // `PAGE_EXECUTE_READ` ensures the mapping is never writable and executable at once.
        let ok = unsafe { win32::VirtualProtect(ptr, len, win32::PAGE_EXECUTE_READ, &mut old) };
        if ok == 0 {
            return None;
        }
        // SAFETY: the range is inside the allocation, which holds the new code.
        unsafe { flush_icache(ptr, bytes) };
        Some(mem)
    }

    /// The bytes the mapping takes.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn len(&self) -> usize {
        self.len
    }

    /// The address of code unit `word` (word offset on arm64, byte offset on x86_64).
    pub fn address(&self, word: usize) -> *const u8 {
        assert!(word < self.words, "the address is inside the code");
        self.ptr.wrapping_add(CODE_UNIT_BYTES * word)
    }

    /// The entry stub of typed code whose first instruction is at `word`.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn typed_enter(&self, word: usize) -> TypedEnter {
        let at = self.address(word);
        // SAFETY: `at` is inside the executable mapping. Calling it is `unsafe`: the
        // caller must know that the code there follows the `TypedEnter` contract.
        unsafe { std::mem::transmute::<*const u8, TypedEnter>(at) }
    }
}

impl Drop for ExecMem {
    fn drop(&mut self) {
        #[cfg(not(target_os = "windows"))]
        // SAFETY: `ptr` and `len` are the mapping `new` made, and no code in it
        // runs after its owner is dropped: callers hold the owner while they call.
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
        #[cfg(target_os = "windows")]
        // SAFETY: `ptr` is the base address returned by `VirtualAlloc`, `size` is 0 as
        // required for `MEM_RELEASE`, and no code in it runs after its owner is dropped.
        unsafe {
            win32::VirtualFree(self.ptr as *mut libc::c_void, 0, win32::MEM_RELEASE);
        }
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

/// How many stacks `Stack::new` mapped, how many `Stack::drop` unmapped, and the most that
/// were mapped at once since `Stack::reset_peak`.
static MAPPED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static UNMAPPED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// SAFETY: a `Stack` owns its mapping alone, and nothing in it is tied to the thread that
// mapped it: any thread may run code on it, one at a time, and unmap it. A stack run
// (`tasks::StackRun`) is suspended on one thread and resumed or freed on another.
unsafe impl Send for Stack {}

impl Stack {
    /// A stack with at least `size` usable bytes above its guard page. `None` when the
    /// system refuses the mapping or the guard page.
    pub fn new(size: usize) -> Option<Stack> {
        let page = page_size();
        let usable = size.checked_add(page - 1)? / page * page;
        let len = usable.checked_add(page)?;
        #[cfg(not(target_os = "windows"))]
        let ptr = {
            // SAFETY: an anonymous mapping at an address the system picks touches no
            // existing memory.
            let p = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            if p == libc::MAP_FAILED {
                return None;
            }
            p
        };
        #[cfg(target_os = "windows")]
        let ptr = {
            // SAFETY: an anonymous read-write allocation at an address the system picks
            // touches no existing memory and is never executable.
            let p = unsafe {
                win32::VirtualAlloc(
                    std::ptr::null_mut(),
                    len,
                    win32::MEM_COMMIT | win32::MEM_RESERVE,
                    win32::PAGE_READWRITE,
                )
            };
            if p.is_null() {
                return None;
            }
            p
        };
        // From here `Drop` unmaps the memory on every path.
        let stack = Stack {
            ptr: ptr as *mut u8,
            len,
        };
        // Counted here, as `Drop` counts each unmapping. The two counts are read one after
        // the other, so another thread may change one between them: the peak is a
        // measure, not a bound.
        let mapped = MAPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let live = mapped.saturating_sub(UNMAPPED.load(std::sync::atomic::Ordering::Relaxed));
        PEAK.fetch_max(live, std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(target_os = "windows"))]
        {
            // SAFETY: the first page is inside the mapping made above, which nothing else
            // uses. Code that runs past the stack's end faults on it instead of writing
            // other memory.
            let r = unsafe { libc::mprotect(ptr, page, libc::PROT_NONE) };
            if r != 0 {
                return None;
            }
        }
        #[cfg(target_os = "windows")]
        {
            let mut old = 0u32;
            // SAFETY: the first page is inside the allocation made above, which nothing
            // else uses. Marking it `PAGE_NOACCESS` faults on stack overflow instead of
            // writing other memory.
            let ok = unsafe { win32::VirtualProtect(ptr, page, win32::PAGE_NOACCESS, &mut old) };
            if ok == 0 {
                return None;
            }
            regions::register_stack(stack.top(), stack.low());
        }
        Some(stack)
    }

    /// How many stacks this process has mapped, for the tests that bound it.
    pub fn mapped() -> usize {
        MAPPED.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many stacks this process has unmapped.
    pub fn unmapped() -> usize {
        UNMAPPED.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The most stacks mapped at once since the last `reset_peak`.
    pub fn peak() -> usize {
        PEAK.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Starts the count of `peak` again from the stacks mapped now.
    pub fn reset_peak() {
        let live = Stack::mapped().saturating_sub(Stack::unmapped());
        PEAK.store(live, std::sync::atomic::Ordering::Relaxed);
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

    /// The lowest usable byte of the stack, immediately above the guard page.
    pub fn low(&self) -> usize {
        self.ptr.wrapping_add(page_size()) as usize
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        #[cfg(not(target_os = "windows"))]
        // SAFETY: `ptr` and `len` are the mapping `new` made. No code runs on the stack
        // after its owner is dropped: the entry stub switches back before it returns,
        // and callers hold the owner while they call.
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
        #[cfg(target_os = "windows")]
        {
            regions::unregister_stack(self.top());
            // SAFETY: `ptr` is the base address returned by `VirtualAlloc`, `size` is 0
            // for `MEM_RELEASE`, and no code runs on the stack after its owner is dropped.
            unsafe {
                win32::VirtualFree(self.ptr as *mut libc::c_void, 0, win32::MEM_RELEASE);
            }
        }
        UNMAPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A fixed-size contiguous virtual address reservation split into `max_slots` stack slots,
/// each with an inaccessible guard page below `usable` bytes of read-write stack memory
/// (`Plan 090 Step 3`).
///
/// The reservation starts completely inaccessible (1 VM region, 0 resident bytes). Each
/// slot is committed lazily on first use with read-write permissions (`mprotect` on Unix,
/// `VirtualAlloc(MEM_COMMIT)` on Windows), keeping the guard page below it inaccessible
/// and capping total OS VM regions regardless of how many thousands of tasks live at once.
pub struct StackArena {
    base: *mut u8,
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    total_len: usize,
    page: usize,
    usable: usize,
    stride: usize,
    max_slots: usize,
    committed: usize,
}

// SAFETY: `StackArena` owns its anonymous virtual reservation exclusively until `Drop`
// unmaps it; per-slot synchronization is enforced by the caller (`tasks::StackSlots`).
unsafe impl Send for StackArena {}
// SAFETY: `StackArena` exposes only read-only geometry queries and explicit synchronized
// slot operations; callers serialize mutable access to each slot's memory.
unsafe impl Sync for StackArena {}

impl StackArena {
    /// Reserves virtual address space for `max_slots` stack slots of at least `slot_size`
    /// usable bytes plus a guard page each. Costs zero resident memory and 1 VM region
    /// until slots are committed.
    pub fn new(slot_size: usize, max_slots: usize) -> Option<StackArena> {
        if max_slots == 0 {
            return None;
        }
        let page = page_size();
        let usable = slot_size.checked_add(page - 1)? / page * page;
        let stride = usable.checked_add(page)?;
        let total_len = stride.checked_mul(max_slots)?;
        #[cfg(not(target_os = "windows"))]
        let ptr = {
            #[cfg(target_os = "linux")]
            let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_NORESERVE;
            #[cfg(not(target_os = "linux"))]
            let flags = libc::MAP_PRIVATE | libc::MAP_ANON;
            // SAFETY: an anonymous `PROT_NONE` reservation at a kernel-chosen address
            // touches no existing memory and consumes no physical pages.
            let p = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    total_len,
                    libc::PROT_NONE,
                    flags,
                    -1,
                    0,
                )
            };
            if p == libc::MAP_FAILED {
                return None;
            }
            p
        };
        #[cfg(target_os = "windows")]
        let ptr = {
            // SAFETY: `MEM_RESERVE` with `PAGE_NOACCESS` reserves virtual address space
            // at an OS-chosen address without committing physical pages or touching
            // existing memory.
            let p = unsafe {
                win32::VirtualAlloc(
                    std::ptr::null_mut(),
                    total_len,
                    win32::MEM_RESERVE,
                    win32::PAGE_NOACCESS,
                )
            };
            if p.is_null() {
                return None;
            }
            regions::register_arena(p as *mut u8, total_len, usable);
            p
        };
        Some(StackArena {
            base: ptr as *mut u8,
            total_len,
            page,
            usable,
            stride,
            max_slots,
            committed: 0,
        })
    }

    /// Maximum number of slots in this reservation.
    pub fn max_slots(&self) -> usize {
        self.max_slots
    }

    /// Number of slots currently committed with read-write permissions.
    pub fn committed(&self) -> usize {
        self.committed
    }

    /// Commits the next uncommitted slot (`index == self.committed`), leaving its guard
    /// page inaccessible, and returns `(slot_id, top, low)`.
    pub fn commit_next(&mut self) -> Option<(usize, *mut u8, usize)> {
        if self.committed >= self.max_slots {
            return None;
        }
        let index = self.committed;
        let low_ptr = self.base.wrapping_add(index * self.stride + self.page);
        #[cfg(not(target_os = "windows"))]
        {
            // SAFETY: `[low_ptr, low_ptr + self.usable)` lies strictly inside this arena's
            // reservation, above slot `index`'s guard page, and no code accesses it yet.
            let r = unsafe {
                libc::mprotect(
                    low_ptr as *mut libc::c_void,
                    self.usable,
                    libc::PROT_READ | libc::PROT_WRITE,
                )
            };
            if r != 0 {
                return None;
            }
        }
        #[cfg(target_os = "windows")]
        {
            // SAFETY: `[low_ptr, low_ptr + self.usable)` lies strictly inside this arena's
            // `MEM_RESERVE` reservation, above slot `index`'s uncommitted guard page, and
            // no code accesses it yet.
            let p = unsafe {
                win32::VirtualAlloc(
                    low_ptr as *mut libc::c_void,
                    self.usable,
                    win32::MEM_COMMIT,
                    win32::PAGE_READWRITE,
                )
            };
            if p.is_null() {
                return None;
            }
        }
        self.committed += 1;
        let mapped = MAPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let live = mapped.saturating_sub(UNMAPPED.load(std::sync::atomic::Ordering::Relaxed));
        PEAK.fetch_max(live, std::sync::atomic::Ordering::Relaxed);
        let top = low_ptr.wrapping_add(self.usable);
        Some((index, top, low_ptr as usize))
    }

    /// `(top, low)` usable address bounds of committed slot `index`.
    pub fn slot_bounds(&self, index: usize) -> (*mut u8, usize) {
        debug_assert!(index < self.committed);
        let low_ptr = self.base.wrapping_add(index * self.stride + self.page);
        (low_ptr.wrapping_add(self.usable), low_ptr as usize)
    }

    /// Advises the OS that pages from `from_sp` (rounded down to a page boundary) up to
    /// slot `index`'s `top` hold no live data and can be reclaimed.
    ///
    /// # Safety
    ///
    /// Slot `index` must be committed and have no running or resident parked task using
    /// its memory while this call executes.
    pub unsafe fn release_pages(&self, index: usize, from_sp: usize) {
        debug_assert!(index < self.committed);
        let (top_ptr, low) = self.slot_bounds(index);
        let top = top_ptr as usize;
        if from_sp >= top {
            return;
        }
        let start = (from_sp & !(self.page - 1)).max(low);
        let len = top.saturating_sub(start);
        if len == 0 {
            return;
        }
        #[cfg(not(target_os = "windows"))]
        {
            #[cfg(target_os = "macos")]
            let advice = libc::MADV_FREE;
            #[cfg(not(target_os = "macos"))]
            let advice = libc::MADV_DONTNEED;
            // SAFETY: `[start, start + len)` is page-aligned within slot `index`'s
            // committed read-write range, and the caller guarantees no task holds live
            // bytes in it.
            unsafe {
                let _ = libc::madvise(start as *mut libc::c_void, len, advice);
            }
        }
        #[cfg(target_os = "windows")]
        // SAFETY: `[start, start + len)` is page-aligned within slot `index`'s committed
        // read-write range, and the caller guarantees no task holds live bytes in it.
        // `MEM_RESET` lets Windows reclaim backing storage while keeping the pages
        // committed and writable for subsequent reuse.
        unsafe {
            let _ = win32::VirtualAlloc(
                start as *mut libc::c_void,
                len,
                win32::MEM_RESET,
                win32::PAGE_READWRITE,
            );
        }
    }
}

impl Drop for StackArena {
    fn drop(&mut self) {
        #[cfg(not(target_os = "windows"))]
        // SAFETY: `[self.base, self.base + self.total_len)` is the reservation `new`
        // created, and every task bound to its slots finished before the arena dropped.
        unsafe {
            libc::munmap(self.base as *mut libc::c_void, self.total_len);
        }
        #[cfg(target_os = "windows")]
        {
            regions::unregister_arena(self.base);
            // SAFETY: `self.base` is the reservation base returned by `VirtualAlloc`,
            // `size` is 0 for `MEM_RELEASE`, and every task bound to its slots finished
            // before the arena dropped.
            unsafe {
                win32::VirtualFree(self.base as *mut libc::c_void, 0, win32::MEM_RELEASE);
            }
        }
        if self.committed > 0 {
            UNMAPPED.fetch_add(self.committed, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Copies the live bytes `[sp .. top)` of a suspended stack into a compact heap buffer.
///
/// # Safety
///
/// `sp` and `top` must bound a valid, readable range `[sp .. top)` inside a suspended
/// stack that no other thread is currently reading or writing.
pub unsafe fn save_stack_bytes(sp: u64, top: *mut u8) -> Box<[u8]> {
    let start = sp as usize;
    let end = top as usize;
    debug_assert!(start <= end);
    let len = end - start;
    let mut out = vec![0u8; len].into_boxed_slice();
    if len > 0 {
        // SAFETY: `[start .. end)` is valid readable stack memory exclusively held by
        // the caller, and `out` is a freshly allocated non-overlapping buffer of `len`.
        unsafe {
            std::ptr::copy_nonoverlapping(start as *const u8, out.as_mut_ptr(), len);
        }
    }
    out
}

/// Restores previously saved stack bytes into `[sp .. top)` before resuming a task.
///
/// # Safety
///
/// `sp + bytes.len() == top as usize`, `[sp .. top)` must lie inside a committed writable
/// stack slot owned exclusively by the caller, and no other thread may access it.
pub unsafe fn restore_stack_bytes(sp: u64, top: *mut u8, bytes: &[u8]) {
    let start = sp as usize;
    let end = top as usize;
    debug_assert_eq!(end - start, bytes.len());
    if !bytes.is_empty() {
        // SAFETY: `[start .. end)` is writable stack memory exclusively held by the
        // caller, and `bytes` is a heap buffer that cannot overlap the stack slot.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), start as *mut u8, bytes.len());
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[cfg(target_arch = "aarch64")]
    use crate::native::arm64::{Asm, Cond, X, XZR};
    use std::cell::Cell;

    thread_local! {
        /// How many more mappings `ExecMem::new` makes on this thread before it refuses
        /// every one. `None` puts no limit.
        static MAPPINGS_LEFT: Cell<Option<usize>> = const { Cell::new(None) };
    }

    /// Lets `ExecMem::new` make `n` more mappings on this thread, then refuse, until
    /// the returned value is dropped.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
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

    thread_local! {
        /// Whether `ExecMem::linked` leaves every call between mappings to its veneer.
        static KEEP_VENEERS: Cell<bool> = const { Cell::new(false) };
    }

    /// Makes `ExecMem::linked` leave every call between mappings to its veneer on this
    /// thread, as for a target out of the reach of `bl`, until the returned value is
    /// dropped.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn keep_veneers() -> impl Drop {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                KEEP_VENEERS.set(false);
            }
        }
        KEEP_VENEERS.set(true);
        Reset
    }

    pub(super) fn keeps_veneers() -> bool {
        KEEP_VENEERS.get()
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

    #[cfg(target_arch = "aarch64")]
    fn code(f: impl FnOnce(&mut Asm)) -> Vec<u32> {
        let mut a = Asm::new();
        f(&mut a);
        a.finish().unwrap()
    }

    /// `x0 = 42`, then return; `x1`, the budget, comes back as `steps`.
    #[cfg(target_arch = "aarch64")]
    fn forty_two() -> Vec<u32> {
        code(|a| {
            a.movz(X(0), 42, 0);
            a.ret();
        })
    }

    /// System V AMD64: `rax = 42, rdx = rsi` (budget -> steps), then `ret`.
    #[cfg(all(target_arch = "x86_64", not(target_os = "windows")))]
    fn forty_two() -> Vec<u8> {
        use crate::native::x64::{Asm, RAX, RDX, RSI};
        let mut a = Asm::with_capacity(16);
        a.mov_imm(RAX, 42);
        a.mov_rr(RDX, RSI);
        a.ret();
        a.finish().unwrap()
    }

    /// Win64 ABI: 16-byte `Exit` is returned via hidden sret pointer in `rcx` (`rdx = slots`,
    /// `r8 = budget`); store `{ pc: 42, steps: r8 }` at `[rcx]` and return `rcx` in `rax`.
    #[cfg(all(target_arch = "x86_64", target_os = "windows"))]
    fn forty_two() -> Vec<u8> {
        use crate::native::x64::{Asm, R8, RAX, RCX};
        let mut a = Asm::with_capacity(32);
        a.mov_imm(RAX, 42);
        a.mov_mr(RCX, 0, RAX);
        a.mov_mr(RCX, 8, R8);
        a.mov_rr(RAX, RCX);
        a.ret();
        a.finish().unwrap()
    }

    /// What a test function returns in `x0`/`x1` (arm64) or `rax`/`rdx` (x86_64).
    #[repr(C)]
    #[derive(Debug, PartialEq, Eq)]
    struct Exit {
        pc: u64,
        steps: u64,
    }

    /// A test function: it takes a pointer to slots and a count, and returns two words.
    type TestFn = unsafe extern "C" fn(slots: *mut u64, budget: u64) -> Exit;

    fn call(mem: &ExecMem, word: usize, slots: &mut [u64], budget: u64) -> Exit {
        let at = mem.address(word);
        // SAFETY: `at` is inside the executable mapping.
        let f = unsafe { std::mem::transmute::<*const u8, TestFn>(at) };
        // SAFETY: each test function reads and writes at most `slots[0..2]`, saves no
        // register it does not restore, and returns.
        unsafe { f(slots.as_mut_ptr(), budget) }
    }

    #[test]
    fn a_function_that_returns_a_constant_runs_with_each_method() {
        #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
        let methods: &[Method] = &[Method::Protect, Method::MapJit];
        #[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
        let methods: &[Method] = &[Method::Protect];
        for &method in methods {
            let mem = ExecMem::with_method(&forty_two(), &[], method)
                .unwrap_or_else(|| panic!("no executable memory with {method:?}"));
            let exit = call(&mem, 0, &mut [], 7);
            assert_eq!(exit, Exit { pc: 42, steps: 7 });
        }
    }

    /// `new` tries `mprotect` first, so this is the method it uses here.
    #[test]
    fn mprotect_gives_executable_memory() {
        assert!(ExecMem::with_method(&forty_two(), &[], Method::Protect).is_some());
    }

    // `bl .+8`, `bl .-0x8000000`, and `bl .+0x7fffffc` from `clang -c` and `otool -t`.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn a_call_in_reach_becomes_a_direct_bl_and_one_out_of_reach_stays() {
        let base = 0x1_0000_0000;
        assert_eq!(
            ExecMem::direct_bl(base, 2, base as u64 + 16),
            Some(0x94000002)
        );
        let at = base + 4 * 3;
        assert_eq!(
            ExecMem::direct_bl(base, 3, at as u64 - 0x800_0000),
            Some(0x96000000)
        );
        assert_eq!(
            ExecMem::direct_bl(base, 3, at as u64 + 0x7FF_FFFC),
            Some(0x95ffffff)
        );
        assert_eq!(ExecMem::direct_bl(base, 3, at as u64 + 0x800_0000), None);
        assert_eq!(ExecMem::direct_bl(base, 3, at as u64 - 0x800_0004), None);
        let _keep = keep_veneers();
        assert_eq!(ExecMem::direct_bl(base, 2, base as u64 + 16), None);
    }

    #[test]
    fn no_code_gives_no_memory() {
        assert!(ExecMem::new(&[]).is_none());
    }

    /// Counts the budget down to zero in a loop and returns the passes as `pc`.
    #[cfg(target_arch = "aarch64")]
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
    #[cfg(target_arch = "aarch64")]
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

    #[cfg(target_arch = "aarch64")]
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

    #[test]
    fn stack_arena_commits_slots_saves_restores_and_balances_drop() {
        let before_mapped = Stack::mapped();
        let before_unmapped = Stack::unmapped();
        let mut arena = StackArena::new(64 << 10, 4).expect("reserve 4 slots");
        assert_eq!(arena.max_slots(), 4);
        assert_eq!(arena.committed(), 0);
        let (id0, top0, low0) = arena.commit_next().expect("commit slot 0");
        let (id1, top1, low1) = arena.commit_next().expect("commit slot 1");
        assert_eq!((id0, id1), (0, 1));
        assert!(low1 >= top0 as usize + page_size());
        assert_eq!(arena.slot_bounds(0), (top0, low0));
        assert_eq!(arena.slot_bounds(1), (top1, low1));
        // Write 256 bytes below `top0`, save them, overwrite slot 0, restore, and verify.
        let sp0 = top0.wrapping_sub(256) as u64;
        let pattern: Vec<u8> = (0..256).map(|i| (i * 7 + 3) as u8).collect();
        // SAFETY: `[sp0 .. top0)` is inside committed writable slot 0, owned by this test.
        unsafe {
            restore_stack_bytes(sp0, top0, &pattern);
            let saved = save_stack_bytes(sp0, top0);
            assert_eq!(&*saved, &pattern[..]);
            let zeroes = vec![0u8; 256];
            restore_stack_bytes(sp0, top0, &zeroes);
            restore_stack_bytes(sp0, top0, &saved);
            let again = save_stack_bytes(sp0, top0);
            assert_eq!(&*again, &pattern[..]);
            arena.release_pages(0, sp0 as usize);
        }
        drop(arena);
        assert_eq!(Stack::mapped() - before_mapped, 2);
        assert_eq!(Stack::unmapped() - before_unmapped, 2);
    }
}
