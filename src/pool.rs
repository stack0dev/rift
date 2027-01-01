//! The memory allocator of the `rift` program: blocks of up to `LARGEST` bytes come from
//! pages that this module keeps, and larger ones from the system's allocator. Most
//! values of a Rift program are small (a text, a record, a case with values, a map
//! entry), and one `malloc` and `free` of macOS costs about 330 instructions.
//!
//! `src/main.rs` declares `Pool` as the global allocator, and the test binaries that
//! count allocations wrap it (`tests/common/counting.rs`). `thin.rs` and `items.rs` call
//! `std::alloc` and name nothing here.
//!
//! # Layout
//!
//! A region is `REGION` bytes at an address that is a multiple of `REGION`, cut into
//! `PAGES` pages of `PAGE` bytes. The first page holds the headers (`Page`) of the
//! others, so no block is next to a header of a page in use, and the header of a
//! block's page is found from the address alone (`page_of`). A page holds blocks of one
//! class. Up to `FINE` bytes the class of a size is the size in units of 16 bytes, rounded
//! up. Above it there are 8 classes between two powers of two, the sizes that `thin.rs`
//! gives to long texts, so at most an eighth of such a block is unused. The free
//! blocks of a page are those of its free list and those from `bump` to `end`, which
//! were never used since the page got its class.
//!
//! # Threads
//!
//! A heap (`Heap`) owns pages, and at most one thread owns a heap. Only the owner reads
//! or writes the free lists of the heap's pages, with no atomic operation. A thread that
//! frees a block of another heap puts the block on that heap's `remote` list with a
//! compare and swap; the owner takes the whole list with one exchange when a page has no
//! block left, so the list has no ABA problem. A block on that list still counts in its
//! page's `used`, so its page is not given up before.
//!
//! A thread gets a heap at its first small allocation (`heap_of_thread`), an idle one
//! when there is one. When the thread ends, a destructor of a pthread key gives the heap
//! back as idle, with its pages. Heaps and regions are never unmapped, so an address of
//! one stays valid for the whole process.
//!
//! No address of the thread's variable, and no base of its slots, may be kept across a
//! switch of stacks (`tasks::StackRun`): every function that reads one is `inline(never)`,
//! or is inline only in functions of this module that are, and reads it once.
//!
//! On macOS a read of a thread's variable is a call, twice for each block. The heap is
//! also the value of the pthread key, so on arm64 `heap_in_slot` reads it from where
//! `pthread_getspecific` reads it, once `find_slot` saw it there. Until then, and
//! wherever it is not there, the variable is read (`alloc_first`, `free_elsewhere`).
//!
//! # Memory given back
//!
//! A page with no block in use goes back to the list all heaps share, unless it is the
//! page its class allocates from. Past `KEEP` such pages, the system may take the
//! memory of a page (`cool`).
//!
//! # Checks
//!
//! These stop the process:
//!
//! - a block freed twice: the header of a page has a bit for each block in use
//!   (`Page::in_use`), which only the owner of the heap reads and writes. A block freed
//!   on another thread is checked when the owner takes it back. Nothing reads the bytes
//!   of a block that is freed: the program need not have written them, and a read of
//!   such bytes is undefined;
//! - a write to a freed block: the first word of a free block is encoded with a secret
//!   of the process, and a link that does not lead to the same page is not followed, so
//!   the next allocations do not give out an address that was written there.
//!
//! These are weaker than those of the system's allocator on macOS, which also separates
//! blocks by the kind of code that allocates them.

use std::alloc::{GlobalAlloc, Layout, System};

/// The largest block, in bytes, that comes from the pages of this module.
pub const LARGEST: usize = 4096;

/// The largest block with a size in steps of 16 bytes. Most blocks are not larger, and
/// only these are allocated inline.
pub const FINE: usize = 512;

/// The global allocator of the `rift` program.
pub struct Pool;

/// Whether a block of `layout` comes from this module's pages. It depends on the layout
/// alone, so `dealloc`, which gets the layout of the allocation, answers the same.
#[inline(always)]
fn small(layout: Layout) -> bool {
    cfg!(all(unix, target_pointer_width = "64", not(rift_tsan)))
        && layout.size() <= LARGEST
        && layout.align() <= 16
}

/// `Pool::alloc` of a block above `FINE` bytes, or with a larger alignment. Out of line: it
/// needs a stack frame, which every block up to `FINE` bytes would pay.
///
/// # Safety
/// As for `System.alloc`.
#[inline(never)]
unsafe fn alloc_long(layout: Layout) -> *mut u8 {
    if small(layout) {
        return blocks::alloc(layout.size());
    }
    // SAFETY: the caller's contract.
    unsafe { System.alloc(layout) }
}

// SAFETY: `alloc` gives a block of at least `layout.size()` bytes at a multiple of 16, or
// one of `System`, or null. `small` gives one answer for one layout, so each block goes
// back to the allocator that gave it. No method unwinds: a failed check aborts.
//
// Every method is `inline(never)`: each reads the heap of its thread, and a caller may
// continue on another thread after a switch of stacks.
unsafe impl GlobalAlloc for Pool {
    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if small(layout) && layout.size() <= FINE {
            return blocks::alloc_fine(layout.size());
        }
        // SAFETY: the caller's contract is `System`'s.
        unsafe { alloc_long(layout) }
    }

    #[inline(never)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if small(layout) {
            let block = blocks::alloc(layout.size());
            if !block.is_null() {
                // SAFETY: the block has at least `layout.size()` bytes.
                unsafe { block.write_bytes(0, layout.size()) };
            }
            return block;
        }
        // SAFETY: as in `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    #[inline(never)]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if small(layout) {
            // SAFETY: the caller gives up a block that `alloc` gave for a layout for
            // which `small` held, so `blocks::alloc` gave it.
            unsafe { blocks::free(ptr) };
            return;
        }
        // SAFETY: as above, and `System` gave it.
        unsafe { System.dealloc(ptr, layout) }
    }

    #[inline(never)]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller promises that `new_size`, rounded up to the alignment, does
        // not overflow `isize`, and that the alignment is that of a layout.
        let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        match (small(layout), small(new)) {
            (true, true) if blocks::class_of(layout.size()) == blocks::class_of(new_size) => ptr,
            // SAFETY: the caller's contract is `System`'s, which gave the block.
            (false, false) => unsafe { System.realloc(ptr, layout, new_size) },
            _ => {
                // SAFETY: `new` is a layout of a size that is not 0, by the caller's
                // promise. The two blocks are apart and both have the bytes copied. The
                // old one is given up once, and only when there is a new one.
                unsafe {
                    let to = self.alloc(new);
                    if !to.is_null() {
                        to.copy_from_nonoverlapping(ptr, layout.size().min(new_size));
                        self.dealloc(ptr, layout);
                    }
                    to
                }
            }
        }
    }
}

/// On a platform without the pages, `small` is false for every layout.
#[cfg(not(all(unix, target_pointer_width = "64")))]
mod blocks {
    pub fn class_of(_: usize) -> usize {
        unreachable!("no block is small on this platform")
    }
    pub fn alloc(_: usize) -> *mut u8 {
        unreachable!("no block is small on this platform")
    }
    pub fn alloc_fine(_: usize) -> *mut u8 {
        unreachable!("no block is small on this platform")
    }
    pub unsafe fn free(_: *mut u8) {
        unreachable!("no block is small on this platform")
    }
}

#[cfg(all(unix, target_pointer_width = "64"))]
mod blocks {
    use super::{FINE, LARGEST};
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::{Cell, UnsafeCell};
    use std::ptr::{self, null_mut};
    use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

    const PAGE: usize = 1 << 16;
    const REGION: usize = 1 << 22;
    const PAGES: usize = REGION / PAGE;
    /// Class 0 is not used.
    const CLASSES: usize = class_of(LARGEST) + 1;
    /// The classes up to `FINE` bytes, one for each 16 bytes.
    const FINE_CLASSES: usize = FINE / 16;
    /// The distance in the first word of a block on a `remote` list. The distance between
    /// two blocks is a multiple of 16, so no block on a free list has it.
    const REMOTE: usize = 8;
    /// The words of `Page::in_use`, which has a bit for each 16 bytes of a page.
    const BIT_WORDS: usize = PAGE / 16 / 64;
    /// How many empty pages (16 MB) keep their memory for the next use.
    const KEEP: usize = 256;

    /// The header of a page. All but `heap` is read and written by the owner of the
    /// heap alone, or under `LOCK` while the page is in a list that all heaps share.
    #[repr(C, align(128))]
    pub(super) struct Page {
        /// The heap the page belongs to. Written while no block of the page is in use,
        /// so a thread that frees a block reads the heap that gave the block.
        pub(super) heap: AtomicPtr<Heap>,
        /// The first block of the free list, or null.
        free: Cell<*mut u8>,
        /// The first block never used since the page got its class, and the end of the
        /// last block.
        bump: Cell<*mut u8>,
        end: Cell<*mut u8>,
        /// The blocks given out and not yet back on the free list.
        pub(super) used: Cell<usize>,
        class: Cell<usize>,
        /// Whether the page is in the list of its class in its heap.
        listed: Cell<bool>,
        next: Cell<*mut Page>,
        prev: Cell<*mut Page>,
        /// A bit for each 16 bytes of the page: 1 where a block in use starts. All are 0
        /// in a page with no block in use.
        in_use: [Cell<u64>; BIT_WORDS],
    }

    // The headers of a region fit in its first page.
    const _: () = assert!(PAGES * size_of::<Page>() <= PAGE);

    impl Page {
        const fn empty() -> Page {
            Page {
                heap: AtomicPtr::new(null_mut()),
                free: Cell::new(null_mut()),
                bump: Cell::new(null_mut()),
                end: Cell::new(null_mut()),
                used: Cell::new(0),
                class: Cell::new(0),
                listed: Cell::new(false),
                next: Cell::new(null_mut()),
                prev: Cell::new(null_mut()),
                in_use: [const { Cell::new(0) }; BIT_WORDS],
            }
        }

        /// The word of `in_use` with the bit of `block`, a block of this page, and the bit.
        #[inline(always)]
        fn bit_of(&self, block: *mut u8) -> (&Cell<u64>, u64) {
            let unit = (block.addr() & (PAGE - 1)) / 16;
            (&self.in_use[unit / 64], 1 << (unit % 64))
        }

        /// Counts `block` as given out.
        #[inline(always)]
        fn give_out(&self, block: *mut u8) {
            let (word, bit) = self.bit_of(block);
            word.set(word.get() | bit);
            self.used.set(self.used.get() + 1);
        }

        /// A block of this page, whose blocks have `size` bytes, that was not used since
        /// the page got its class. A program that frees all it built empties its pages, and fills them from
        /// here again.
        #[inline(always)]
        fn take_unused(&self, size: usize) -> Option<*mut u8> {
            let block = self.bump.get();
            if block >= self.end.get() {
                return None;
            }
            // `end` is a whole number of blocks after the start of the page.
            self.bump.set(block.wrapping_add(size));
            self.give_out(block);
            Some(block)
        }

        /// Counts `block` as given back, and says how many blocks are still given out.
        /// Stops the process when `block` is not in use.
        #[inline(always)]
        fn take_back(&self, block: *mut u8) -> usize {
            self.check_in_use(block);
            let (word, bit) = self.bit_of(block);
            word.set(word.get() & !bit);
            let used = self.used.get() - 1;
            self.used.set(used);
            used
        }

        /// Stops the process when `block`, which is being freed, is not in use.
        #[inline(always)]
        fn check_in_use(&self, block: *mut u8) {
            let (word, bit) = self.bit_of(block);
            if word.get() & bit == 0 {
                stop(TWICE);
            }
        }
    }

    /// The pages of one thread, or of none while it is in `Shared::idle`.
    #[repr(C, align(128))]
    pub(super) struct Heap {
        /// For each class, the first of the listed pages, which allocations take from,
        /// or null. A page leaves the list when an allocation finds it full, and comes
        /// back when a block of it is freed.
        pages: [Cell<*mut Page>; CLASSES],
        secret: usize,
        next_idle: Cell<*mut Heap>,
        /// The blocks of this heap that other threads freed, on a cache line of its own.
        remote: Remote,
    }

    #[repr(align(128))]
    struct Remote(AtomicPtr<u8>);

    /// What the heaps share, under `LOCK`.
    struct Shared {
        /// Empty pages that kept their memory, how many, and empty pages whose memory
        /// the system may have taken.
        warm: *mut Page,
        warm_count: usize,
        cold: *mut Page,
        /// The heaps no thread owns.
        idle: *mut Heap,
        /// The key whose destructor gives back the heap of a thread that ends.
        key: Option<libc::pthread_key_t>,
    }

    struct Locked {
        mutex: UnsafeCell<libc::pthread_mutex_t>,
        shared: UnsafeCell<Shared>,
    }

    // SAFETY: `with_shared` is the only reader of `shared` and holds the mutex for as
    // long as it lends it; a pthread mutex may be used from any thread.
    unsafe impl Sync for Locked {}

    /// A pthread mutex and not one of `std`: `std` may allocate to make its own.
    static LOCK: Locked = Locked {
        mutex: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
        shared: UnsafeCell::new(Shared {
            warm: null_mut(),
            warm_count: 0,
            cold: null_mut(),
            idle: null_mut(),
            key: None,
        }),
    };

    /// The secret of the links of free blocks, 0 until the first heap is made.
    static SECRET: AtomicUsize = AtomicUsize::new(0);

    thread_local! {
        /// The heap this thread owns, or null.
        pub(super) static HEAP: Cell<*mut Heap> = const { Cell::new(null_mut()) };
    }

    /// Runs `f` on what the heaps share. `f` allocates nothing from this module.
    fn with_shared<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
        // SAFETY: the mutex is initialized and never moves. No `f` in this module calls
        // `with_shared`, so this thread does not hold it yet, and `shared` is lent once.
        unsafe {
            libc::pthread_mutex_lock(LOCK.mutex.get());
            let r = f(&mut *LOCK.shared.get());
            libc::pthread_mutex_unlock(LOCK.mutex.get());
            r
        }
    }

    const TWICE: &str = "rift: internal: memory was freed twice\n";
    const WRITTEN: &str = "rift: internal: freed memory was written\n";

    /// Stops the process. Nothing here allocates.
    #[cold]
    #[inline(never)]
    fn stop(message: &str) -> ! {
        // SAFETY: the message is a string of `len` bytes; descriptor 2 may be closed, and
        // then nothing is written.
        unsafe {
            libc::write(2, message.as_ptr().cast(), message.len());
            libc::abort()
        }
    }

    /// The class of a block of `size` bytes, which is 1 to `LARGEST`.
    #[inline(always)]
    pub const fn class_of(size: usize) -> usize {
        if size <= FINE {
            return size.div_ceil(16);
        }
        // `last` is from a power of two to below the next, and the three bits under its
        // highest say which of the 8 classes there holds it.
        let last = size - 1;
        let power = last.ilog2();
        let doublings = (power - FINE.ilog2()) as usize;
        FINE_CLASSES + doublings * 8 + ((last >> (power - 3)) & 7) + 1
    }

    /// The bytes of a block of `class`.
    const fn size_of_class(class: usize) -> usize {
        if class <= FINE_CLASSES {
            return class * 16;
        }
        let above = class - FINE_CLASSES - 1;
        ((above % 8 + 9) * (FINE / 8)) << (above / 8)
    }

    // The classes cover each size up to `LARGEST`, in order, and every block starts at a
    // multiple of 16.
    const _: () = {
        let mut class = 1;
        while class < CLASSES {
            let size = size_of_class(class);
            assert!(size.is_multiple_of(16) && class_of(size) == class);
            assert!(class_of(size_of_class(class - 1) + 1) == class);
            class += 1;
        }
        assert!(size_of_class(CLASSES - 1) == LARGEST);
    };

    /// The header of the page of `block`. A pointer that comes back from the program
    /// may be used for the bytes of its block only, so an address in a region is used
    /// through the region's own pointer, which `new_region` exposed.
    ///
    /// # Safety
    /// `block` is a block of this module.
    #[inline(always)]
    pub(super) unsafe fn page_of(block: *mut u8) -> *mut Page {
        let offset = block.addr() & (REGION - 1);
        let base = ptr::with_exposed_provenance_mut::<Page>(block.addr() - offset);
        // SAFETY: a block is inside a region, whose start holds a header for each page.
        unsafe { base.add(offset / PAGE) }
    }

    /// Reads the first word of a free block.
    ///
    /// # Safety
    /// `block` is a block of this module that was freed: `put` or `put_remote` wrote the
    /// word.
    #[inline(always)]
    unsafe fn word(block: *mut u8) -> usize {
        // SAFETY: a block has at least 16 bytes at a multiple of 16, and the word was
        // written when the block was freed. The read is volatile because a program with an
        // error may have written there since.
        unsafe { block.cast::<usize>().read_volatile() }
    }

    /// Where a thread keeps the values of its pthread keys on macOS.
    #[cfg(all(target_vendor = "apple", target_arch = "aarch64", not(miri)))]
    pub(super) mod slot {
        use super::Heap;
        use std::ptr::null_mut;
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// The distance in bytes from a thread's first slot to that of the heap, or 0
        /// while `find_slot` has not seen a heap there.
        static OFFSET: AtomicUsize = AtomicUsize::new(0);

        /// Reads the slot of this thread at `offset` bytes from its first one, whose address
        /// `pthread_getspecific` also takes from this register. The low three bits are not
        /// part of the address.
        ///
        /// # Safety
        /// `offset` is that of the slot of a key that `pthread_key_create` made.
        #[inline(always)]
        unsafe fn read(offset: usize) -> *mut Heap {
            let base: usize;
            // SAFETY: a read of a register that any program may read. It is not `pure`,
            // so no value of it is kept from before a switch of stacks.
            unsafe {
                std::arch::asm!(
                    "mrs {}, tpidrro_el0",
                    out(reg) base,
                    options(nomem, nostack, preserves_flags)
                );
            }
            let slots = std::ptr::with_exposed_provenance::<u8>(base & !7);
            // SAFETY: every thread has a slot, a word, for each key, at one offset, and only
            // the thread itself writes it.
            unsafe { slots.add(offset).cast::<*mut Heap>().read() }
        }

        /// The heap this thread owns, or null when it has none or its slot is not known.
        #[inline(always)]
        pub fn heap_in_slot() -> *mut Heap {
            #[cfg(test)]
            if super::UNKNOWN.get() {
                return null_mut();
            }
            let offset = OFFSET.load(Ordering::Relaxed);
            if offset == 0 {
                return null_mut();
            }
            // SAFETY: `find_slot` stored the offset of the key's slot.
            unsafe { read(offset) }
        }

        /// Notes where the slot of `key` is, when `heap`, the key's value on this thread,
        /// is there.
        pub fn find_slot(key: libc::pthread_key_t, heap: *mut Heap) {
            if OFFSET.load(Ordering::Relaxed) != 0 {
                return;
            }
            let offset = key as usize * size_of::<usize>();
            // SAFETY: `pthread_key_create` made the key.
            if offset != 0 && unsafe { read(offset) } == heap {
                OFFSET.store(offset, Ordering::Relaxed);
            }
        }
    }

    /// Elsewhere the thread's variable is read, which is no call on Linux.
    #[cfg(not(all(target_vendor = "apple", target_arch = "aarch64", not(miri))))]
    pub(super) mod slot {
        use super::{HEAP, Heap};

        #[inline(always)]
        pub fn heap_in_slot() -> *mut Heap {
            #[cfg(test)]
            if super::UNKNOWN.get() {
                return std::ptr::null_mut();
            }
            HEAP.get()
        }

        pub fn find_slot(_: libc::pthread_key_t, _: *mut Heap) {}
    }

    /// A block of at least `size` bytes, which is 1 to `LARGEST`, at a multiple of 16, or
    /// null when the system has no memory. Inline in the methods of `Pool` alone.
    #[inline(always)]
    pub fn alloc(size: usize) -> *mut u8 {
        alloc_class(class_of(size))
    }

    /// `alloc` for a `size` of 1 to `FINE`.
    #[inline(always)]
    pub fn alloc_fine(size: usize) -> *mut u8 {
        let class = size.div_ceil(16);
        // SAFETY: the class of a block of up to `FINE` bytes. The compiler then needs no
        // test for the size of a block of the class.
        unsafe { std::hint::assert_unchecked(class <= FINE_CLASSES) };
        alloc_class(class)
    }

    #[inline(always)]
    fn alloc_class(class: usize) -> *mut u8 {
        let heap = slot::heap_in_slot();
        if heap.is_null() {
            return alloc_first(class);
        }
        // SAFETY: this thread owns the heap in its slot.
        unsafe { take(heap, class) }
    }

    /// `alloc` on a thread that has no heap, or whose slot is not known.
    #[cold]
    #[inline(never)]
    fn alloc_first(class: usize) -> *mut u8 {
        let mut heap = HEAP.get();
        if heap.is_null() {
            heap = heap_of_thread();
        }
        if heap.is_null() {
            return null_mut();
        }
        // SAFETY: `HEAP` and `heap_of_thread` give the heap this thread owns.
        unsafe { take(heap, class) }
    }

    /// Takes a block of class `class` from `heap`.
    ///
    /// # Safety
    /// This thread owns `heap`, and `class` is 1 to `CLASSES - 1`.
    #[inline(always)]
    unsafe fn take(heap: *mut Heap, class: usize) -> *mut u8 {
        // SAFETY: heaps live as long as the process. A page in the list of a class is a
        // page of the heap, which this thread owns.
        unsafe {
            let page = (*heap).pages.get_unchecked(class).get();
            if !page.is_null() {
                let block = (*page).free.get();
                if !block.is_null() {
                    return unlink(&*heap, &*page, block);
                }
                if let Some(block) = (*page).take_unused(size_of_class(class)) {
                    return block;
                }
            }
            take_slow(&*heap, class)
        }
    }

    /// Takes `block`, the first of the free list of `page`.
    ///
    /// # Safety
    /// This thread owns `heap` and `page` is a page of it.
    #[inline(always)]
    unsafe fn unlink(heap: &Heap, page: &Page, block: *mut u8) -> *mut u8 {
        // SAFETY: a block of the free list is in use by nobody. Its word gives the
        // distance to the next one, checked to stay in the page before it is followed.
        unsafe {
            let distance = word(block) ^ heap.secret;
            // At once: the distance is under `PAGE` and a multiple of 16.
            if distance.rotate_right(4) >= PAGE / 16 {
                stop(WRITTEN);
            }
            // A distance of 0 ends the list. The distance is the exclusive or of the two
            // addresses, which differ in the bits inside a page only.
            let next = block.map_addr(|a| a ^ distance);
            page.free.set(if distance == 0 { null_mut() } else { next });
        }
        page.give_out(block);
        block
    }

    #[inline(never)]
    unsafe fn take_slow(heap: &Heap, class: usize) -> *mut u8 {
        let mut collected = false;
        loop {
            let page = heap.pages[class].get();
            if page.is_null() {
                // SAFETY: this thread owns `heap` (the contract of `take`).
                if !unsafe { new_page(heap, class) } {
                    return null_mut();
                }
                continue;
            }
            // SAFETY: a listed page is a page of the heap, which this thread owns, and
            // `bump` to `end` is memory of the page that no block in use holds.
            unsafe {
                let page = &*page;
                let block = page.free.get();
                if !block.is_null() {
                    return unlink(heap, page, block);
                }
                if let Some(block) = page.take_unused(size_of_class(class)) {
                    return block;
                }
                // The page is full. Blocks that other threads freed can be in it.
                if !collected {
                    collected = true;
                    collect(heap);
                    continue;
                }
                delist(heap, page);
            }
        }
    }

    /// Gives up a block.
    ///
    /// # Safety
    /// `alloc` gave `block`, and nothing uses it any more.
    #[inline(always)]
    pub unsafe fn free(block: *mut u8) {
        // SAFETY: by the contract, the block is of this module and this thread has it to
        // itself. While it counts in `used`, its page keeps its heap. A page of this
        // thread's heap is this thread's to change.
        unsafe {
            let block = ptr::with_exposed_provenance_mut::<u8>(block.addr());
            let page = page_of(block);
            let heap = (*page).heap.load(Ordering::Relaxed);
            if heap != slot::heap_in_slot() {
                free_elsewhere(&*heap, &*page, block);
                return;
            }
            put(&*heap, &*page, block);
        }
    }

    /// `free` of a block of another thread's heap, or on a thread whose slot is not known.
    ///
    /// # Safety
    /// `block` is of `page`, a page of `heap`, and nobody's.
    #[inline(never)]
    unsafe fn free_elsewhere(heap: &Heap, page: &Page, block: *mut u8) {
        // SAFETY: the contract of this function. This thread owns the heap in `HEAP`.
        unsafe {
            if ptr::eq(heap, HEAP.get()) {
                put(heap, page, block);
            } else {
                put_remote(heap, block);
            }
        }
    }

    /// Puts `block` on the free list of `page`, or stops the process when it is not
    /// in use.
    ///
    /// # Safety
    /// This thread owns `heap`; `block` is of `page`, a page of `heap`, and nobody's.
    #[inline(always)]
    unsafe fn put(heap: &Heap, page: &Page, block: *mut u8) {
        let used = page.take_back(block);
        let next = page.free.get();
        let distance = if next.is_null() {
            0
        } else {
            next.addr() ^ block.addr()
        };
        // SAFETY: the block is nobody's, and has room for a word.
        unsafe { block.cast::<usize>().write(distance ^ heap.secret) };
        page.free.set(block);
        if used == 0 || !page.listed.get() {
            // SAFETY: the contract of `put`.
            unsafe { put_slow(heap, page) };
        }
    }

    /// Lists a page that was full, and gives up a page with no block in use that is not
    /// the first of its class.
    #[inline(never)]
    unsafe fn put_slow(heap: &Heap, page: &Page) {
        // SAFETY: this thread owns the heap and its pages (the contract of `put`), and
        // a page without a block in use has no reader outside the heap.
        unsafe {
            if !page.listed.get() {
                list(heap, page);
            }
            if page.used.get() == 0 && !ptr::eq(heap.pages[page.class.get()].get(), page) {
                delist(heap, page);
                with_shared(|s| release(s, page));
            }
        }
    }

    /// Puts a page in the list of its class: after the first page, so that the class
    /// goes on taking from the page it takes from, which has more free blocks.
    ///
    /// # Safety
    /// This thread owns `heap`, and `page` is a page of it that is not listed.
    unsafe fn list(heap: &Heap, page: &Page) {
        let head = &heap.pages[page.class.get()];
        let first = head.get();
        page.listed.set(true);
        let this = ptr::from_ref(page).cast_mut();
        if first.is_null() {
            page.next.set(null_mut());
            page.prev.set(null_mut());
            head.set(this);
            return;
        }
        // SAFETY: the pages of the list are the heap's, and live as long as the process.
        unsafe {
            let second = (*first).next.get();
            page.prev.set(first);
            page.next.set(second);
            (*first).next.set(this);
            if !second.is_null() {
                (*second).prev.set(this);
            }
        }
    }

    /// Takes a page out of the list of its class.
    ///
    /// # Safety
    /// This thread owns `heap`, and `page` is a listed page of it.
    unsafe fn delist(heap: &Heap, page: &Page) {
        let (prev, next) = (page.prev.get(), page.next.get());
        // SAFETY: as in `list`.
        unsafe {
            if prev.is_null() {
                heap.pages[page.class.get()].set(next);
            } else {
                (*prev).next.set(next);
            }
            if !next.is_null() {
                (*next).prev.set(prev);
            }
        }
        page.listed.set(false);
    }

    /// Puts `block` on the list of blocks that other threads freed, of the heap that
    /// gave it. The first word says so, and the second holds the next block. The owner
    /// finds out whether the block was in use (`each_remote`).
    ///
    /// # Safety
    /// `block` is of `heap` and nobody's.
    unsafe fn put_remote(heap: &Heap, block: *mut u8) {
        // SAFETY: a block has room for two words, and is this thread's until the
        // exchange, whose `Release` the `Acquire` in `collect` pairs with.
        unsafe {
            block.cast::<usize>().write(REMOTE ^ heap.secret);
            let link = block.cast::<*mut u8>().add(1);
            let mut first = heap.remote.0.load(Ordering::Relaxed);
            loop {
                link.write(first.map_addr(|a| a ^ heap.secret));
                match heap.remote.0.compare_exchange_weak(
                    first,
                    block,
                    Ordering::Release,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return,
                    Err(now) => first = now,
                }
            }
        }
    }

    /// Takes every block that other threads freed back to its page.
    ///
    /// # Safety
    /// This thread owns `heap`.
    unsafe fn collect(heap: &Heap) {
        if heap.remote.0.load(Ordering::Relaxed).is_null() {
            return;
        }
        // SAFETY: the contract of `collect`; `put` gets a block that is nobody's, with
        // its page.
        unsafe { each_remote(heap, |page, block| put(heap, page, block)) };
    }

    /// Takes the whole `remote` list of `heap` and passes each block of it to `f`, with
    /// its page. `f` puts the block on the free list of the page.
    ///
    /// A block that was put on the list twice comes twice: the second time, `f` has put it
    /// on the free list, and it is not in use.
    ///
    /// # Safety
    /// This thread owns `heap`, or holds `LOCK` while the heap is idle.
    unsafe fn each_remote(heap: &Heap, mut f: impl FnMut(&Page, *mut u8)) {
        let mut block = heap.remote.0.swap(null_mut(), Ordering::Acquire);
        while !block.is_null() {
            // SAFETY: the exchange gave this thread the whole list. Each block is nobody's
            // and of a page of the heap.
            unsafe {
                let next = block.cast::<*mut u8>().add(1).read();
                let page = &*page_of(block);
                page.check_in_use(block);
                if word(block) ^ heap.secret != REMOTE {
                    stop(WRITTEN);
                }
                f(page, block);
                block = next.map_addr(|a| a ^ heap.secret);
            }
        }
    }

    /// Puts an empty page in the list that all heaps share.
    ///
    /// # Safety
    /// No block of the page is in use, and no heap has it in a list.
    unsafe fn release(s: &mut Shared, page: &Page) {
        let this = ptr::from_ref(page).cast_mut();
        if s.warm_count < KEEP {
            page.next.set(s.warm);
            s.warm = this;
            s.warm_count += 1;
        } else {
            // SAFETY: the contract of `release`: nothing reads the memory of the page.
            unsafe { cool(start_of(this)) };
            page.next.set(s.cold);
            s.cold = this;
        }
    }

    /// The memory of a page, from its header.
    fn start_of(page: *mut Page) -> *mut u8 {
        let base = page.addr() & !(REGION - 1);
        let index = (page.addr() - base) / size_of::<Page>();
        ptr::with_exposed_provenance_mut(base + index * PAGE)
    }

    /// Lets the system take the memory of an empty page. The page may be used again
    /// after `warm`, and holds anything then.
    unsafe fn cool(_start: *mut u8) {
        // SAFETY: the page is mapped, starts at a multiple of the system's page size, and
        // holds nothing that is read again. A failure leaves the memory as it is.
        #[cfg(not(miri))]
        unsafe {
            #[cfg(target_vendor = "apple")]
            libc::madvise(_start.cast(), PAGE, libc::MADV_FREE_REUSABLE);
            #[cfg(not(target_vendor = "apple"))]
            libc::madvise(_start.cast(), PAGE, libc::MADV_DONTNEED);
        }
    }

    /// Tells the system that a page given to `cool` is used again. Only macOS counts
    /// the memory of a process by it.
    unsafe fn warm(_start: *mut u8) {
        // SAFETY: as in `cool`.
        #[cfg(all(target_vendor = "apple", not(miri)))]
        unsafe {
            libc::madvise(_start.cast(), PAGE, libc::MADV_FREE_REUSE);
        }
    }

    /// Gives `heap` an empty page for `class`, first in its list. False when the system
    /// has no memory.
    ///
    /// # Safety
    /// This thread owns `heap`, and the list of the class is empty.
    #[cold]
    #[inline(never)]
    unsafe fn new_page(heap: &Heap, class: usize) -> bool {
        // SAFETY: a page of the shared lists is nobody's until it is taken out, under
        // `LOCK`.
        let page = with_shared(|s| unsafe {
            if s.warm.is_null() && s.cold.is_null() {
                sweep(s);
            }
            if s.warm.is_null() && s.cold.is_null() && !new_region(s) {
                return null_mut();
            }
            let page = s.warm;
            if !page.is_null() {
                s.warm = (*page).next.get();
                s.warm_count -= 1;
                return page;
            }
            let page = s.cold;
            s.cold = (*page).next.get();
            warm(start_of(page));
            page
        });
        if page.is_null() {
            return false;
        }
        let size = size_of_class(class);
        let start = start_of(page);
        // SAFETY: the page is this thread's now, and `PAGE / size * size` bytes from its
        // start are in it.
        unsafe {
            let page = &*page;
            page.free.set(null_mut());
            page.bump.set(start);
            page.end.set(start.add(PAGE / size * size));
            page.used.set(0);
            page.class.set(class);
            page.heap
                .store(ptr::from_ref(heap).cast_mut(), Ordering::Relaxed);
            list(heap, page);
        }
        true
    }

    /// Takes the empty pages out of the idle heaps, whose blocks other threads may have
    /// freed since the heaps' threads ended.
    fn sweep(s: &mut Shared) {
        let mut heap = s.idle;
        while !heap.is_null() {
            // SAFETY: an idle heap is nobody's, and `LOCK`, which lends `s`, keeps a
            // thread from taking it.
            unsafe {
                give_up_empty(s, &*heap);
                heap = (*heap).next_idle.get();
            }
        }
    }

    /// Collects the blocks that other threads freed and releases every empty page of
    /// `heap`, the first of each class too.
    ///
    /// # Safety
    /// `heap` belongs to this thread or is idle, under `LOCK`.
    unsafe fn give_up_empty(s: &mut Shared, heap: &Heap) {
        // SAFETY: the contract of this function. `LOCK` is held, so the pages are released
        // through `s` below, and not by `put_slow`, which takes it: the page is listed
        // here, and counts one block more while `put` runs.
        unsafe {
            each_remote(heap, |page, block| {
                if !page.listed.get() {
                    list(heap, page);
                }
                page.used.set(page.used.get() + 1);
                put(heap, page, block);
                page.used.set(page.used.get() - 1);
            });
            for head in &heap.pages {
                let mut page = head.get();
                while !page.is_null() {
                    let next = (*page).next.get();
                    if (*page).used.get() == 0 {
                        delist(heap, &*page);
                        release(s, &*page);
                    }
                    page = next;
                }
            }
        }
    }

    /// Maps a region and puts its pages in the shared list. False when the system has no
    /// memory.
    fn new_region(s: &mut Shared) -> bool {
        let base = map_region();
        if base.is_null() {
            return false;
        }
        // `page_of`, `start_of`, and `free` make pointers into the region from addresses.
        base.expose_provenance();
        // The last page first, so that the pages are used in the order of their
        // addresses. The first page holds the headers.
        for index in (1..PAGES).rev() {
            // SAFETY: the region is new and has room for `PAGES` headers at its start.
            unsafe {
                let page = base.cast::<Page>().add(index);
                page.write(Page::empty());
                (*page).next.set(s.warm);
                s.warm = page;
            }
        }
        s.warm_count += PAGES - 1;
        true
    }

    /// `REGION` bytes at a multiple of `REGION`, never unmapped, or null.
    #[cfg(not(miri))]
    fn map_region() -> *mut u8 {
        // SAFETY: a new private mapping of twice the size holds an aligned region; the
        // rest, before and after it, is unmapped, and nothing has its address.
        unsafe {
            let raw = libc::mmap(
                null_mut(),
                2 * REGION,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            if raw == libc::MAP_FAILED {
                return null_mut();
            }
            let raw = raw.cast::<u8>();
            let before = raw.addr().next_multiple_of(REGION) - raw.addr();
            if before > 0 {
                libc::munmap(raw.cast(), before);
            }
            let base = raw.add(before);
            libc::munmap(base.add(REGION).cast(), REGION - before);
            base
        }
    }

    #[cfg(miri)]
    fn map_region() -> *mut u8 {
        // SAFETY: the layout has a size that is not 0.
        unsafe { System.alloc(Layout::from_size_align(REGION, REGION).unwrap()) }
    }

    /// The heap of this thread, which gets one when it has none. Null when the system has
    /// no memory.
    fn heap_of_thread() -> *mut Heap {
        let heap = with_shared(|s| {
            let key = match s.key {
                Some(key) => key,
                None => {
                    let mut key = 0;
                    // SAFETY: `key` is written by the call, and the destructor may run on
                    // any thread.
                    if unsafe { libc::pthread_key_create(&mut key, Some(thread_ended)) } != 0 {
                        return null_mut();
                    }
                    s.key = Some(key);
                    key
                }
            };
            // The system may have freed the thread's variables, `HEAP` among them, before
            // it calls the key's destructor: the heap is then the key's value.
            // SAFETY: the key was made above or before.
            let own = unsafe { libc::pthread_getspecific(key) };
            if !own.is_null() {
                return own.cast::<Heap>();
            }
            let heap = if s.idle.is_null() {
                new_heap()
            } else {
                let heap = s.idle;
                // SAFETY: an idle heap is nobody's, and is taken out here.
                s.idle = unsafe { (*heap).next_idle.get() };
                heap
            };
            if !heap.is_null() && !give_back_at_end(key, heap) {
                // The system has no memory for the value. Nothing would give the heap back
                // when this thread ends, so the thread does not get it.
                // SAFETY: the heap is nobody's, under `LOCK`.
                unsafe { (*heap).next_idle.set(s.idle) };
                s.idle = heap;
                return null_mut();
            }
            heap
        });
        HEAP.set(heap);
        heap
    }

    /// Makes `heap` the value of `key` for this thread, so that `thread_ended` gets it when
    /// the thread ends. False when the system refuses.
    fn give_back_at_end(key: libc::pthread_key_t, heap: *mut Heap) -> bool {
        #[cfg(test)]
        if REFUSED.get() {
            return false;
        }
        // SAFETY: the key was made before and is never deleted.
        let set = unsafe { libc::pthread_setspecific(key, heap.cast_const().cast()) == 0 };
        if set {
            slot::find_slot(key, heap);
        }
        set
    }

    #[cfg(test)]
    thread_local! {
        /// Whether `give_back_at_end` fails on this thread.
        pub static REFUSED: Cell<bool> = const { Cell::new(false) };
        /// Whether `slot::heap_in_slot` does not know the slot of this thread.
        pub static UNKNOWN: Cell<bool> = const { Cell::new(false) };
    }

    /// The destructor of the key: the heap of a thread that ends becomes idle. An
    /// allocation of a destructor that runs later gets the thread a heap again, and the
    /// system then calls this again.
    unsafe extern "C" fn thread_ended(heap: *mut libc::c_void) {
        HEAP.set(null_mut());
        let heap = heap.cast::<Heap>();
        with_shared(|s| {
            // SAFETY: the value of the key is the heap this thread owned, and `HEAP` does
            // not name it any more.
            unsafe {
                give_up_empty(s, &*heap);
                (*heap).next_idle.set(s.idle);
            }
            s.idle = heap;
        });
    }

    /// A heap with no page, never freed, or null. Runs under `LOCK`.
    fn new_heap() -> *mut Heap {
        let mut secret = SECRET.load(Ordering::Relaxed);
        if secret == 0 {
            let mut bytes = [0u8; 8];
            // SAFETY: the call writes 8 bytes to `bytes`.
            if unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), 8) } != 0 {
                stop("rift: cannot read random bytes\n");
            }
            // A free block over which 0 was written is found: 0 would be a link only with
            // a secret under `PAGE`.
            secret = usize::from_ne_bytes(bytes) | 1 << 63;
            SECRET.store(secret, Ordering::Relaxed);
        }
        // SAFETY: the layout has a size that is not 0, and the heap is written whole
        // before anything reads it.
        unsafe {
            let heap = System.alloc(Layout::new::<Heap>()).cast::<Heap>();
            if !heap.is_null() {
                heap.write(Heap {
                    pages: [const { Cell::new(null_mut()) }; CLASSES],
                    secret,
                    next_idle: Cell::new(null_mut()),
                    remote: Remote(AtomicPtr::new(null_mut())),
                });
            }
            heap
        }
    }
}

// Without the pages (`small`), these would test the system's allocator, and free its
// memory twice.
#[cfg(all(test, unix, target_pointer_width = "64", not(rift_tsan)))]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).unwrap()
    }

    /// A block of `size` bytes, each written with `byte`.
    fn make(size: usize, byte: u8) -> *mut u8 {
        // SAFETY: the size is not 0, and the block has `size` bytes.
        unsafe {
            let p = Pool.alloc(layout(size));
            assert!(!p.is_null() && p.addr().is_multiple_of(16));
            p.write_bytes(byte, size);
            p
        }
    }

    /// Frees a block of `make`, after a check that every byte of it is still `byte`.
    fn check_and_free(p: *mut u8, size: usize, byte: u8) {
        // SAFETY: `make` gave the block with this size and wrote every byte.
        unsafe {
            let bytes = std::slice::from_raw_parts(p, size);
            assert!(bytes.iter().all(|&b| b == byte), "a block of {size} bytes");
            Pool.dealloc(p, layout(size));
        }
    }

    #[test]
    fn each_thread_reads_its_own_heap_where_the_system_keeps_it() {
        fn own() -> usize {
            let p = make(24, 1);
            let heap = blocks::HEAP.get();
            assert!(!heap.is_null());
            assert_eq!(blocks::slot::heap_in_slot(), heap);
            check_and_free(p, 24, 1);
            heap.addr()
        }
        let here = own();
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || send.send(own()));
        let there = receive
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the other thread did not allocate and free a block");
        assert_ne!(here, there);
        assert_eq!(own(), here);
    }

    #[test]
    fn a_thread_whose_slot_is_not_known_allocates_and_frees_in_its_own_heap() {
        let first = make(40, 1);
        let heap = blocks::HEAP.get();
        blocks::UNKNOWN.set(true);
        assert!(blocks::slot::heap_in_slot().is_null());
        let p = make(40, 2);
        assert_eq!(blocks::HEAP.get(), heap);
        // SAFETY: the block is in use, and headers of pages live as long as the process.
        let page = unsafe { &*blocks::page_of(p) };
        assert_eq!(page.heap.load(Ordering::Relaxed), heap);
        let used = page.used.get();
        check_and_free(p, 40, 2);
        // Back on the page at once, not on the list of blocks that other threads freed.
        assert_eq!(page.used.get(), used - 1);
        blocks::UNKNOWN.set(false);
        check_and_free(first, 40, 1);
    }

    #[test]
    fn blocks_of_every_size_are_apart_and_keep_their_bytes_through_frees_in_any_order() {
        let rounds = if cfg!(miri) { 400 } else { 200_000 };
        let mut live: Vec<(*mut u8, usize, u8)> = Vec::new();
        let mut x = 1u64;
        for round in 0..rounds {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let n = (x >> 33) as usize;
            if live.len() > rounds / 8 || (n.is_multiple_of(3) && !live.is_empty()) {
                let (p, size, byte) = live.swap_remove(n % live.len());
                check_and_free(p, size, byte);
            } else {
                // Past `LARGEST` too, where the system gives the block.
                let most = if n.is_multiple_of(4) { LARGEST } else { FINE };
                let size = n / 4 % (most + 40) + 1;
                live.push((make(size, round as u8), size, round as u8));
            }
        }
        for (p, size, byte) in live {
            check_and_free(p, size, byte);
        }
    }

    #[test]
    fn a_block_that_grows_and_shrinks_across_the_largest_size_keeps_its_bytes() {
        let mut size = 1;
        let mut p = make(size, 7);
        for new in [
            16, 17, 48, 500, 512, 513, 576, 577, 4000, 4096, 4097, 9000, 4096, 512, 40, 33, 1,
        ] {
            // SAFETY: `p` has `size` bytes of `layout(size)`, and `new` is not 0.
            unsafe {
                p = Pool.realloc(p, layout(size), new);
                let kept = std::slice::from_raw_parts(p, size.min(new));
                assert!(kept.iter().all(|&b| b == 7), "{size} to {new}");
                p.write_bytes(7, new);
            }
            size = new;
        }
        check_and_free(p, size, 7);
    }

    #[test]
    fn a_zeroed_block_is_zero_after_a_block_with_other_bytes_was_freed() {
        for size in [1, 16, 100, FINE, FINE + 1, LARGEST, LARGEST + 1] {
            check_and_free(make(size, 0xFF), size, 0xFF);
            // SAFETY: the size is not 0.
            let p = unsafe { Pool.alloc_zeroed(layout(size)) };
            check_and_free(p, size, 0);
        }
    }

    #[test]
    fn a_larger_alignment_is_kept() {
        for align in [32, 64, 4096] {
            let layout = Layout::from_size_align(64, align).unwrap();
            // SAFETY: the size is not 0, and the block is freed with its layout.
            unsafe {
                let p = Pool.alloc(layout);
                assert!(p.addr().is_multiple_of(align));
                Pool.dealloc(p, layout);
            }
        }
    }

    /// A block that is sent to another thread.
    struct Sent(*mut u8, usize, u8);
    // SAFETY: the sender gives the block up when it sends it.
    unsafe impl Send for Sent {}

    #[test]
    fn blocks_freed_on_another_thread_are_used_again_and_a_heap_outlives_its_thread() {
        // More bytes pass from the first thread to the second than are ever live, so the
        // first must take back what the second freed: the distinct addresses stay few.
        let (blocks, most_live) = if cfg!(miri) {
            (300, 16)
        } else {
            (300_000, 256)
        };
        let (send, receive) = mpsc::sync_channel::<Sent>(most_live);
        let maker = std::thread::spawn(move || {
            let mut seen = HashSet::new();
            for n in 0..blocks {
                let size = n % 64 + 1;
                let p = make(size, n as u8);
                seen.insert(p.addr());
                send.send(Sent(p, size, n as u8)).unwrap();
            }
            seen.len()
        });
        let mut last = Vec::new();
        for (n, Sent(p, size, byte)) in receive.into_iter().enumerate() {
            if n % 100 == 99 {
                last.push((p, size, byte));
            } else {
                check_and_free(p, size, byte);
            }
        }
        let distinct = maker.join().unwrap();
        if !cfg!(miri) {
            assert!(
                distinct < blocks / 4,
                "{distinct} addresses for {blocks} blocks"
            );
        }
        // The heap that gave these has no thread now, or another one.
        let reader = std::thread::spawn(|| make(40, 1).addr());
        reader.join().unwrap();
        for (p, size, byte) in last {
            check_and_free(p, size, byte);
        }
    }

    #[test]
    fn threads_that_free_each_others_blocks_at_once_never_share_one() {
        let (threads, rounds) = if cfg!(miri) { (3, 60) } else { (8, 40_000) };
        let (sends, receives): (Vec<_>, Vec<_>) =
            (0..threads).map(|_| mpsc::channel::<Sent>()).unzip();
        std::thread::scope(|s| {
            for (me, receive) in receives.into_iter().enumerate() {
                let sends = sends.clone();
                s.spawn(move || {
                    for n in 0..rounds {
                        let (size, byte) = ((n * 7 + me) % 200 + 1, (n + me) as u8);
                        let to = (me + n) % threads;
                        // A thread that ended takes no more: the block is freed here.
                        let sent = Sent(make(size, byte), size, byte);
                        if let Err(mpsc::SendError(Sent(p, size, byte))) = sends[to].send(sent) {
                            check_and_free(p, size, byte);
                        }
                        while let Ok(Sent(p, size, byte)) = receive.try_recv() {
                            check_and_free(p, size, byte);
                        }
                    }
                    drop(sends);
                    for Sent(p, size, byte) in receive {
                        check_and_free(p, size, byte);
                    }
                });
            }
            drop(sends);
        });
    }

    #[cfg(not(miri))]
    #[test]
    fn a_block_in_use_that_holds_an_old_link_is_freed_and_given_out_once() {
        for elsewhere in [false, true] {
            // Two blocks of one page, so that the word of the second leads to the first.
            let (a, b) = (make(48, 1), make(48, 2));
            check_and_free(a, 48, 1);
            check_and_free(b, 48, 2);
            // SAFETY: the memory is mapped for good, and this thread gave it up, so no
            // other changes the word of the free block.
            let link = unsafe { b.cast::<usize>().read_volatile() };
            let again = make(48, 3);
            assert_eq!(again, b);
            // SAFETY: the block has 48 bytes and is in use here.
            unsafe { again.cast::<usize>().write(link) };
            let sent = Sent(again, 48, 3);
            let free = move || {
                let sent = sent;
                // SAFETY: `make` gave the block, and it is freed once.
                unsafe { Pool.dealloc(sent.0, layout(48)) };
            };
            if elsewhere {
                std::thread::spawn(free).join().unwrap();
            } else {
                free();
            }
            // Enough blocks to use up the page, so the first thread takes back what the
            // other freed.
            let all: Vec<*mut u8> = (0..4000).map(|_| make(48, 4)).collect();
            let distinct: HashSet<usize> = all.iter().map(|p| p.addr()).collect();
            assert_eq!(distinct.len(), all.len());
            for p in all {
                check_and_free(p, 48, 4);
            }
        }
    }

    /// Under Miri, a read of the bytes that nothing wrote would stop the test.
    #[test]
    fn a_block_whose_bytes_were_never_written_is_freed_here_and_on_another_thread() {
        use std::mem::MaybeUninit;
        for elsewhere in [false, true] {
            for size in [8, 48] {
                let p = make(size, 1);
                // SAFETY: the block has at least 8 bytes at a multiple of 16.
                unsafe {
                    p.cast::<MaybeUninit<usize>>().write(MaybeUninit::uninit());
                }
                let sent = Sent(p, size, 1);
                let free = move || {
                    let sent = sent;
                    // SAFETY: `make` gave the block, and it is freed once.
                    unsafe { Pool.dealloc(sent.0, layout(sent.1)) };
                };
                if elsewhere {
                    std::thread::spawn(free).join().unwrap();
                } else {
                    free();
                }
            }
        }
    }

    #[test]
    fn a_thread_whose_heap_could_not_be_given_back_at_its_end_gets_no_block() {
        std::thread::spawn(|| {
            blocks::REFUSED.set(true);
            // SAFETY: the size is not 0.
            assert!(unsafe { Pool.alloc(layout(48)) }.is_null());
            blocks::REFUSED.set(false);
            check_and_free(make(48, 5), 48, 5);
        })
        .join()
        .unwrap();
    }

    /// Runs the ignored test `name` of this module in a process of its own, and gives
    /// what it wrote to its standard error and whether a signal ended it.
    #[cfg(not(miri))]
    fn in_a_process(name: &str) -> (String, bool) {
        use std::os::unix::process::ExitStatusExt;
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture", "--test-threads=1"])
            .arg(format!("pool::tests::{name}"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        (text, out.status.signal().is_some())
    }

    #[test]
    #[ignore = "stops the process; run by the_process_stops_at_a_second_free_and_after_a_late_write"]
    fn frees_a_block_twice() {
        let p = make(48, 3);
        // SAFETY: none: the second `dealloc` breaks the contract, which the allocator
        // finds and stops the process for.
        unsafe {
            Pool.dealloc(p, layout(48));
            Pool.dealloc(p, layout(48));
        }
    }

    #[test]
    #[ignore = "stops the process; run by the_process_stops_at_a_second_free_and_after_a_late_write"]
    fn frees_a_block_twice_on_another_thread() {
        let p = Sent(make(48, 3), 48, 3);
        std::thread::spawn(move || {
            let p = p;
            // SAFETY: none, as in `frees_a_block_twice`.
            unsafe {
                Pool.dealloc(p.0, layout(48));
                Pool.dealloc(p.0, layout(48));
            }
        })
        .join()
        .unwrap();
        // The thread that gave the block finds it when it takes the list.
        for _ in 0..4000 {
            make(48, 4);
        }
    }

    #[test]
    #[ignore = "stops the process; run by the_process_stops_at_a_second_free_and_after_a_late_write"]
    fn frees_a_block_here_and_then_on_another_thread() {
        let p = Sent(make(48, 3), 48, 3);
        // SAFETY: none, as in `frees_a_block_twice`.
        unsafe { Pool.dealloc(p.0, layout(48)) };
        std::thread::spawn(move || {
            let p = p;
            // SAFETY: none, as above.
            unsafe { Pool.dealloc(p.0, layout(48)) };
        })
        .join()
        .unwrap();
        for _ in 0..4000 {
            make(48, 4);
        }
    }

    #[test]
    #[ignore = "stops the process; run by the_process_stops_at_a_second_free_and_after_a_late_write"]
    fn writes_to_a_block_after_its_free() {
        let p = make(48, 3);
        // SAFETY: none: the write is to memory given up, which the allocator finds at the
        // next allocation of the class.
        unsafe {
            Pool.dealloc(p, layout(48));
            p.cast::<usize>().write_volatile(p.addr());
        }
        make(48, 4);
    }

    #[cfg(not(miri))]
    #[test]
    fn the_process_stops_at_a_second_free_and_after_a_late_write() {
        for (name, message) in [
            ("frees_a_block_twice", "memory was freed twice"),
            (
                "frees_a_block_twice_on_another_thread",
                "memory was freed twice",
            ),
            (
                "frees_a_block_here_and_then_on_another_thread",
                "internal: ",
            ),
            (
                "writes_to_a_block_after_its_free",
                "freed memory was written",
            ),
        ] {
            let (text, by_signal) = in_a_process(name);
            assert!(text.contains(message) && by_signal, "{name}: {text}");
        }
    }

    #[test]
    #[ignore = "measures the memory of its process; run by empty_pages_go_back_to_the_system"]
    fn frees_much_memory_and_prints_what_the_process_keeps() {
        let before = counted();
        let blocks: Vec<*mut u8> = (0..1_000_000).map(|_| make(128, 1)).collect();
        let full = counted();
        for p in blocks {
            check_and_free(p, 128, 1);
        }
        eprintln!("kept {} of {}", counted() - before, full - before);
        // The pages serve blocks of another size, and hold what is written.
        let again: Vec<*mut u8> = (0..400_000).map(|n| make(256, n as u8)).collect();
        for (n, p) in again.into_iter().enumerate() {
            check_and_free(p, 256, n as u8);
        }
        eprintln!("done");
    }

    /// The memory the system counts for this process, in KB. `ps` on macOS counts the
    /// pages that the process gave back too, until the system uses them.
    #[cfg(target_vendor = "apple")]
    fn counted() -> i64 {
        // SAFETY: the structure is numbers, for which zero bytes are a value, and the
        // call writes one of the version named.
        unsafe {
            let mut info: libc::rusage_info_v4 = std::mem::zeroed();
            let to = (&raw mut info).cast::<libc::rusage_info_t>();
            let r = libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, to);
            assert_eq!(r, 0);
            (info.ri_phys_footprint / 1024) as i64
        }
    }

    #[cfg(not(target_vendor = "apple"))]
    fn counted() -> i64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    #[cfg(not(miri))]
    #[test]
    fn empty_pages_go_back_to_the_system() {
        let (text, by_signal) = in_a_process("frees_much_memory_and_prints_what_the_process_keeps");
        assert!(!by_signal && text.contains("done"), "{text}");
        let line = text.lines().find(|l| l.starts_with("kept ")).expect(&text);
        let numbers: Vec<i64> = line.split(' ').filter_map(|w| w.parse().ok()).collect();
        // 128 MB of blocks: at most `KEEP` pages, 16 MB, stay, and the allowance.
        assert!(numbers[1] > 100_000 && numbers[0] < 40_000, "{line}");
    }
}
