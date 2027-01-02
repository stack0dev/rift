//! `Thin<T>`: a reference-counted, fixed-length array whose length and one flag live
//! in the same allocation as the elements, so the pointer is one word.
//!
//! `Arc<[T]>` and `Arc<str>` keep the length beside the pointer, which made every Rift
//! value 24 bytes. With a one-word pointer a value fits in 16. This is the technique of
//! the `triomphe` crate, written here because Rift depends only on `libc`.
//!
//! Layout of an allocation: the reference count, the length with the flag in its top
//! bit, then the elements. The header is 16 bytes, like `Arc`'s.

use std::alloc::{self, Layout};
use std::marker::PhantomData;
use std::mem::{ManuallyDrop, MaybeUninit};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};

#[repr(C)]
struct Head {
    count: AtomicUsize,
    /// The length, with the flag in the top bit. No array is that long.
    len_flag: usize,
}

const FLAG: usize = 1 << (usize::BITS - 1);

// Machine code reads the header at the offsets of `value::layout` (`THIN_*`).
const _: () = {
    use crate::value::layout;
    assert!(std::mem::offset_of!(Head, count) == layout::THIN_COUNT);
    assert!(std::mem::offset_of!(Head, len_flag) == layout::THIN_LEN);
    assert!(std::mem::size_of::<Head>() == layout::THIN_DATA);
    assert!(FLAG as u64 == layout::THIN_FLAG);
};

/// `T` is `'static` because a loan can drop the elements after the last handle is gone
/// (`crate::loan`).
pub struct Thin<T: 'static> {
    ptr: NonNull<Head>,
    _owns: PhantomData<T>,
}

// The count is atomic and the contents are shared only immutably, as with `Arc`.
unsafe impl<T: Send + Sync> Send for Thin<T> {}
unsafe impl<T: Send + Sync> Sync for Thin<T> {}

/// The allocation's layout and the offset of the first element. Always inline: called out
/// of line from the frees of a drop, it cost `trees` 1.2% more instructions in the `typed`
/// mode (plan 092).
#[inline(always)]
fn layout<T>(len: usize) -> (Layout, usize) {
    try_layout::<T>(len).expect("array too large")
}

#[inline(always)]
fn try_layout<T>(len: usize) -> Option<(Layout, usize)> {
    let (layout, offset) = Layout::new::<Head>()
        .extend(Layout::array::<T>(len).ok()?)
        .ok()?;
    Some((layout.pad_to_align(), offset))
}

/// Whether an array of `T` with this layout is a long array of bytes, whose allocation has
/// room at its end (`roomy`).
#[inline(always)]
fn has_room<T>(layout: Layout) -> bool {
    size_of::<T>() == 1 && layout.size() > crate::pool::LARGEST
}

/// The layout that an array of bytes with `layout` is allocated with. Above the size of a
/// block of the pool it is rounded up to one of 8 sizes between two powers of two, so
/// arrays of near lengths have one size, and `Thin::append` writes into the room at the
/// end. The size follows from the length alone, so the header does not hold it. At most an
/// eighth of an allocation is room.
fn roomy(layout: Layout) -> Option<Layout> {
    if !has_room::<u8>(layout) {
        return Some(layout);
    }
    let step = 1 << (layout.size().ilog2() - 3);
    let size = layout.size().checked_next_multiple_of(step)?;
    Layout::from_size_align(size, layout.align()).ok()
}

/// The memory of an array of `T` with `layout`, or null. A long array of bytes takes the
/// call out of line, so the code of a short text holds only the test of the size.
///
/// # Safety
///
/// `layout` has a non-zero size.
#[inline(always)]
unsafe fn allocate<T>(layout: Layout) -> *mut u8 {
    #[cold]
    #[inline(never)]
    unsafe fn long(layout: Layout) -> *mut u8 {
        let layout = roomy(layout).expect("array too large");
        // SAFETY: the caller's rule; the size only grew.
        unsafe { alloc::alloc(layout) }
    }
    // SAFETY: the caller's rule.
    unsafe {
        if has_room::<T>(layout) {
            long(layout)
        } else {
            alloc::alloc(layout)
        }
    }
}

/// Frees the memory of an array of `T` with `layout`.
///
/// # Safety
///
/// `allocate::<T>` gave `raw` for `layout`, or for one with the same `roomy` layout, and
/// nothing uses it after this.
#[inline(always)]
unsafe fn release<T>(raw: *mut u8, layout: Layout) {
    #[cold]
    #[inline(never)]
    unsafe fn long(raw: *mut u8, layout: Layout) {
        let layout = roomy(layout).expect("array too large");
        // SAFETY: the caller's rule; `raw` was allocated with the rounded layout.
        unsafe { alloc::dealloc(raw, layout) }
    }
    // SAFETY: the caller's rule.
    unsafe {
        if has_room::<T>(layout) {
            long(raw, layout);
        } else {
            alloc::dealloc(raw, layout);
        }
    }
}

/// Owns a new allocation until every element is written. If building stops early (a
/// panic, or too few items), it drops the elements written and frees the memory with the
/// layout it was allocated with.
struct Building<T> {
    raw: *mut u8,
    data: *mut T,
    len: usize,
    written: usize,
    layout: Layout,
}

impl<T> Building<T> {
    /// An allocation for `len` elements, none written yet.
    #[inline]
    fn new(len: usize) -> Building<T> {
        assert!(len & FLAG == 0, "array too large");
        let (layout, offset) = layout::<T>(len);
        // SAFETY: the layout has a non-zero size, since `Head` is not empty.
        let raw = unsafe { allocate::<T>(layout) };
        if raw.is_null() {
            alloc::handle_alloc_error(layout);
        }
        Building {
            raw,
            // SAFETY: the elements start `offset` bytes into the allocation.
            data: unsafe { raw.add(offset).cast::<T>() },
            len,
            written: 0,
            layout,
        }
    }

    /// Writes the header and gives up the allocation to a handle. Panics, and frees the
    /// allocation, unless all `len` elements are written.
    #[inline]
    fn finish(self, flag: bool) -> Thin<T> {
        if self.written != self.len {
            not_filled(self.written, self.len);
        }
        let this = ManuallyDrop::new(self);
        let head = this.raw.cast::<Head>();
        // SAFETY: offset 0 holds space for a properly aligned `Head`.
        unsafe {
            head.write(Head {
                count: AtomicUsize::new(1),
                len_flag: this.len | if flag { FLAG } else { 0 },
            });
        }
        Thin {
            // SAFETY: `new` checked that `raw` is not null.
            ptr: unsafe { NonNull::new_unchecked(head) },
            _owns: PhantomData,
        }
    }
}

impl<T> Drop for Building<T> {
    fn drop(&mut self) {
        // SAFETY: exactly `written` elements were initialized, and `raw` was allocated
        // with `layout`. The header is not initialized yet.
        unsafe {
            std::ptr::drop_in_place(std::ptr::slice_from_raw_parts_mut(self.data, self.written));
            release::<T>(self.raw, self.layout);
        }
    }
}

// The panics of building take numbers, not references: a reference to a field of a
// `Building` would keep all of it in memory where no panic happens.

#[cold]
#[inline(never)]
fn not_filled(written: usize, len: usize) -> ! {
    panic!("{written} of the {len} elements were written")
}

#[cold]
#[inline(never)]
fn does_not_fit(more: usize, written: usize, len: usize) -> ! {
    panic!("{more} more elements do not fit: {written} of {len} are written")
}

/// Copies `len` elements. Up to 16 bytes are copied here, since most texts are short and a
/// call of `memcpy` costs more than their bytes: as two words, or two halves of a word,
/// that overlap when the length is between two sizes.
///
/// # Safety
///
/// As for `std::ptr::copy_nonoverlapping`.
#[inline(always)]
pub(crate) unsafe fn copy<T: Copy>(from: *const T, to: *mut T, len: usize) {
    if size_of::<T>() != 1 || len > 16 {
        // SAFETY: the caller's contract.
        unsafe { std::ptr::copy_nonoverlapping(from, to, len) };
        return;
    }
    let (from, to) = (from.cast::<u8>(), to.cast::<u8>());
    // SAFETY: each read and write is inside the `len` bytes, which are apart, and needs no
    // alignment. The bytes are copied as `MaybeUninit`, so they may be of any type.
    unsafe {
        if len >= 8 {
            ends::<8>(from, to, len);
        } else if len >= 4 {
            ends::<4>(from, to, len);
        } else if len >= 2 {
            ends::<2>(from, to, len);
        } else if len == 1 {
            ends::<1>(from, to, len);
        }
    }
}

/// `to.copy_from_slice(from)`, with `copy`. Panics when the lengths differ.
#[inline(always)]
pub(crate) fn copy_bytes(from: &[u8], to: &mut [u8]) {
    assert_eq!(from.len(), to.len());
    // SAFETY: both slices have `from.len()` bytes, and a slice that can be written
    // overlaps no other.
    unsafe { copy(from.as_ptr(), to.as_mut_ptr(), from.len()) };
}

/// Copies the first `N` and the last `N` of `len` bytes.
///
/// # Safety
///
/// `len` is `N` to `2 * N`, and `from` and `to` are `len` bytes each that do not overlap.
#[inline(always)]
unsafe fn ends<const N: usize>(from: *const u8, to: *mut u8, len: usize) {
    // SAFETY: the caller's contract.
    unsafe {
        let first = from.cast::<[MaybeUninit<u8>; N]>().read();
        let last = from.add(len - N).cast::<[MaybeUninit<u8>; N]>().read();
        to.cast::<[MaybeUninit<u8>; N]>().write(first);
        to.add(len - N).cast::<[MaybeUninit<u8>; N]>().write(last);
    }
}

/// Writes the elements of a new array from slices, in order (`Thin::from_slices`).
pub struct Fill<'a, T> {
    building: &'a mut Building<T>,
}

impl<T: Copy> Fill<'_, T> {
    /// Copies `items` after the elements already written. Panics when they do not fit in
    /// the length the array was made with.
    #[inline]
    pub fn push(&mut self, items: &[T]) {
        let b = &mut *self.building;
        if items.len() > b.len - b.written {
            does_not_fit(items.len(), b.written, b.len);
        }
        // SAFETY: slots `written..written + items.len()` are inside the allocation and not
        // initialized, and `items` is borrowed from elsewhere, so they do not overlap.
        unsafe {
            copy(items.as_ptr(), b.data.add(b.written), items.len());
        }
        b.written += items.len();
    }
}

impl<T: Copy> Thin<T> {
    /// An array of `len` items with a flag, in one allocation, written by `write` with
    /// `Fill::push`. Panics, and frees the allocation, unless `write` writes exactly
    /// `len` items.
    #[inline]
    pub fn from_slices(flag: bool, len: usize, write: impl FnOnce(&mut Fill<'_, T>)) -> Thin<T> {
        let mut building = Building::<T>::new(len);
        write(&mut Fill {
            building: &mut building,
        });
        building.finish(flag)
    }

    /// A copy of `items` with a flag, in one allocation.
    #[inline]
    pub fn from_slice(flag: bool, items: &[T]) -> Thin<T> {
        Thin::from_slices(flag, items.len(), |fill| fill.push(items))
    }
}

impl Thin<u8> {
    /// The bytes followed by `more`, with a flag. The only handle of an array adds them to
    /// its allocation, which moves to a larger one when there is no room (`roomy`), so
    /// `n` appends copy a number of bytes in proportion to the length they reach.
    pub fn append(self, more: &[u8], flag: bool) -> Thin<u8> {
        let len = self.len();
        let whole = len.checked_add(more.len()).expect("array too large");
        // Acquire as in `get_mut`.
        if self.head().count.load(Ordering::Acquire) != 1 {
            return Thin::from_slices(flag, whole, |fill| {
                fill.push(self.as_slice());
                fill.push(more);
            });
        }
        assert!(whole & FLAG == 0, "array too large");
        let (old, new) = (roomy_layout(len), roomy_layout(whole));
        let this = ManuallyDrop::new(self);
        let mut raw = this.ptr.as_ptr().cast::<u8>();
        if new.size() != old.size() {
            // SAFETY: the allocation has the layout `old`, that of its length, and no other
            // handle exists to use its address after this. `new` has the same alignment
            // and a non-zero size.
            raw = unsafe { alloc::realloc(raw, old, new.size()) };
            if raw.is_null() {
                alloc::handle_alloc_error(new);
            }
        }
        // SAFETY: the allocation has the layout `new`, which has room for the header and
        // `whole` bytes. `realloc` kept the header and the first `len` bytes. `more` is
        // borrowed from elsewhere, since `self` was moved in, so it does not overlap. The
        // header is written last with the length that is now initialized, through the
        // pointer of the only handle.
        unsafe {
            let end = raw.add(BYTES_AT + len);
            std::ptr::copy_nonoverlapping(more.as_ptr(), end, more.len());
            let head = raw.cast::<Head>();
            (*head).len_flag = whole | if flag { FLAG } else { 0 };
            Thin {
                ptr: NonNull::new_unchecked(head),
                _owns: PhantomData,
            }
        }
    }
}

/// The bytes of a new array whose length is not known first, written in order with
/// `push` into an allocation laid out as a `Thin<u8>`'s. The allocation grows as needed,
/// and `finish` fits it to the length and writes the header, so the bytes are never
/// copied into another array.
pub struct Grow {
    raw: NonNull<u8>,
    /// The bytes the allocation has room for, at `roomy_layout(cap)`.
    cap: usize,
    /// The bytes written.
    len: usize,
}

/// The layout that an array of `len` bytes is allocated with.
fn roomy_layout(len: usize) -> Layout {
    roomy(layout::<u8>(len).0).expect("array too large")
}

/// Where the bytes of a `Thin<u8>` start: right after the header.
const BYTES_AT: usize = std::mem::size_of::<Head>();

// SAFETY: a `Grow` owns its allocation and shares it with nothing, as a `Vec<u8>` does.
unsafe impl Send for Grow {}

impl Grow {
    /// An array with room for `cap` bytes, none written yet.
    pub fn new(cap: usize) -> Grow {
        assert!(cap & FLAG == 0, "array too large");
        let (layout, offset) = layout::<u8>(cap);
        assert_eq!(offset, BYTES_AT);
        // SAFETY: the layout has a non-zero size, since `Head` is not empty.
        let raw = unsafe { allocate::<u8>(layout) };
        let Some(raw) = NonNull::new(raw) else {
            alloc::handle_alloc_error(layout);
        };
        Grow { raw, cap, len: 0 }
    }

    /// Initialize up to len bytes directly in the final allocation.
    pub(crate) fn read_prefix(
        len: usize,
        read: impl FnOnce(&mut [u8]) -> std::io::Result<usize>,
    ) -> std::io::Result<Self> {
        let (layout, offset) = try_layout::<u8>(len)
            .and_then(|(layout, offset)| Some((roomy(layout)?, offset)))
            .ok_or(std::io::ErrorKind::OutOfMemory)?;
        assert_eq!(offset, BYTES_AT);
        // SAFETY: the layout includes the non-empty header.
        let raw = unsafe { alloc::alloc_zeroed(layout) };
        let raw = NonNull::new(raw).ok_or(std::io::ErrorKind::OutOfMemory)?;
        let mut out = Grow {
            raw,
            cap: len,
            len: 0,
        };
        if len > 0 {
            // SAFETY: out owns len initialized bytes after its header.
            // The reader's borrow ends before any resize or free.
            let data = unsafe { std::slice::from_raw_parts_mut(raw.as_ptr().add(BYTES_AT), len) };
            let used = read(data)?;
            assert!(used <= len);
            out.len = used;
        }
        Ok(out)
    }

    /// Writes `bytes` after the bytes already written.
    #[inline]
    pub fn push(&mut self, bytes: &[u8]) {
        if bytes.len() > self.cap - self.len {
            self.grow(bytes.len());
        }
        // SAFETY: bytes `len..len + bytes.len()` of the elements are inside the allocation,
        // which starts with the 16-byte header, and `bytes` is borrowed from elsewhere, so
        // they do not overlap.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.raw.as_ptr().add(BYTES_AT + self.len),
                bytes.len(),
            );
        }
        self.len += bytes.len();
    }

    /// Makes room for `more` bytes after the `len` written, at least doubling the room.
    #[cold]
    fn grow(&mut self, more: usize) {
        let need = self.len.checked_add(more).expect("array too large");
        self.resize(need.max(self.cap.saturating_mul(2)));
    }

    /// Moves the bytes written to an allocation with room for `cap` bytes, `cap >= len`.
    fn resize(&mut self, cap: usize) {
        assert!(cap & FLAG == 0, "array too large");
        let (old, new) = (roomy_layout(self.cap), roomy_layout(cap));
        // SAFETY: `raw` was allocated with `old`'s size and alignment, `new` has the same
        // alignment and a non-zero size, and `realloc` keeps the first `len` bytes of the
        // elements, since `cap >= len`. The header is not written yet.
        let raw = unsafe { alloc::realloc(self.raw.as_ptr(), old, new.size()) };
        let Some(raw) = NonNull::new(raw) else {
            alloc::handle_alloc_error(new);
        };
        self.raw = raw;
        self.cap = cap;
    }

    /// The bytes written so far.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Read only the initialized prefix before setting the header flag.
    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: read_prefix and push initialize the first len bytes after the header.
        // The borrow prevents a resize or write while the slice is live.
        unsafe { std::slice::from_raw_parts(self.raw.as_ptr().add(BYTES_AT), self.len) }
    }

    /// Fits the allocation to the bytes written, writes the header with `flag`, and gives
    /// it up to a handle.
    pub fn finish(mut self, flag: bool) -> Thin<u8> {
        if roomy_layout(self.cap) != roomy_layout(self.len) {
            self.resize(self.len);
        }
        let this = ManuallyDrop::new(self);
        let head = this.raw.as_ptr().cast::<Head>();
        // SAFETY: offset 0 holds space for a `Head`, aligned to 8 as `layout` asks, and
        // the allocation's size is now that of `roomy_layout(len)`, the layout `Thin`
        // frees it with.
        unsafe {
            head.write(Head {
                count: AtomicUsize::new(1),
                len_flag: this.len | if flag { FLAG } else { 0 },
            });
        }
        Thin {
            ptr: this.raw.cast::<Head>(),
            _owns: PhantomData,
        }
    }
}

impl Drop for Grow {
    fn drop(&mut self) {
        // SAFETY: `raw` was allocated with the size and alignment of `roomy_layout(cap)`,
        // and nothing else refers to it.
        unsafe { release::<u8>(self.raw.as_ptr(), layout::<u8>(self.cap).0) };
    }
}

impl<T> Thin<T> {
    /// Move a fixed number of owned elements into the allocation together.
    #[inline]
    pub(crate) fn from_array<const N: usize>(flag: bool, items: [T; N]) -> Thin<T> {
        let mut building = Building::<T>::new(N);
        // SAFETY: The allocation has N contiguous slots aligned for T.
        // An array has the same alignment and occupies exactly those slots.
        // The write transfers ownership of all N elements to building.
        unsafe { building.data.cast::<[T; N]>().write(items) };
        building.written = N;
        building.finish(flag)
    }

    /// An array of the items, which must number exactly `iter.len()`, with a flag.
    // Without this, the runtime's case constructor (`rt_make_variant`) calls this once per
    // case: `trees` measured 3.4 to 4.8% slower (plan 057). `#[inline]` was not enough:
    // with 16 codegen units, code added anywhere in the crate made the compiler call it
    // out of line for a case of one value, which cost `json` 1.2% more instructions in
    // the `typed` mode (plan 092).
    #[inline(always)]
    pub fn new<I>(flag: bool, iter: I) -> Thin<T>
    where
        I: IntoIterator<Item = T>,
        I::IntoIter: ExactSizeIterator,
    {
        let mut iter = iter.into_iter();
        let len = iter.len();
        let mut building = Building::<T>::new(len);
        while building.written < len {
            let Some(item) = iter.next() else {
                panic!(
                    "the iterator gave {} items but said {len}",
                    building.written
                );
            };
            // SAFETY: slot `written` is inside the allocation and not yet initialized.
            unsafe { building.data.add(building.written).write(item) };
            building.written += 1;
        }
        assert!(
            iter.next().is_none(),
            "the iterator gave more than the {len} items it said"
        );
        building.finish(flag)
    }

    fn head(&self) -> &Head {
        // SAFETY: `ptr` points to a live allocation while this handle exists.
        unsafe { self.ptr.as_ref() }
    }

    /// The count at the start of the allocation (`Head`), as `crate::loan` takes it.
    fn count_ptr(&self) -> *const AtomicUsize {
        self.ptr.as_ptr().cast_const().cast()
    }

    /// Gives up a reference that this handle holds. Whether it was the last
    /// (`loan::sub`). The caller does not use or drop the handle after this but to free
    /// the allocation.
    #[inline(always)]
    fn sub_one(&self) -> bool {
        // SAFETY: the handle holds a reference to the live allocation at `ptr`, which is a
        // `Thin<T>`'s, so `give_back` is its function.
        unsafe { crate::loan::sub(self.count_ptr(), Self::give_back) }
    }

    fn len(&self) -> usize {
        self.head().len_flag & !FLAG
    }

    fn data(&self) -> *mut T {
        let (_, offset) = layout::<T>(self.len());
        // SAFETY: the elements start `offset` bytes into the allocation.
        unsafe { self.ptr.as_ptr().cast::<u8>().add(offset).cast::<T>() }
    }

    pub fn flag(&self) -> bool {
        self.head().len_flag & FLAG != 0
    }

    pub fn as_slice(&self) -> &[T] {
        // SAFETY: the first `len` elements are initialized and live as long as `self`.
        unsafe { std::slice::from_raw_parts(self.data(), self.len()) }
    }

    /// The elements, when this is the only reference to them.
    pub fn get_mut(&mut self) -> Option<&mut [T]> {
        // Acquire pairs with the Release in `drop`, so writes made through other
        // handles before they were dropped are visible here.
        if self.head().count.load(Ordering::Acquire) != 1 {
            return None;
        }
        // SAFETY: no other handle exists, and `&mut self` excludes other borrows.
        Some(unsafe { std::slice::from_raw_parts_mut(self.data(), self.len()) })
    }

    pub fn ptr_eq(a: &Thin<T>, b: &Thin<T>) -> bool {
        a.ptr == b.ptr
    }

    /// The address of the allocation: the header, at the offsets `value::layout` names
    /// (`THIN_*`).
    pub fn as_ptr(&self) -> *const u8 {
        self.ptr.as_ptr().cast::<u8>()
    }

    /// The reference count, for tests and debug checks. Another thread can change it
    /// right after the load.
    pub fn count(&self) -> usize {
        self.head().count.load(Ordering::Relaxed)
    }

    /// The reference count loaded with `Acquire` ordering so it synchronizes with prior
    /// `Release` decrements (`cycle::Cycles`).
    pub(crate) fn count_acquire(&self) -> usize {
        self.head().count.load(Ordering::Acquire)
    }
}

impl<T> Thin<T> {
    /// Gives back `n` references that a loan held (`crate::loan`).
    ///
    /// # Safety
    ///
    /// `count` is the first word of a live allocation of a `Thin<T>`, and the caller holds
    /// the `n` references and gives them up.
    unsafe fn give_back(count: *const AtomicUsize, n: usize) {
        let this = ManuallyDrop::new(Thin::<T> {
            // SAFETY: the count is at the start of the allocation (`Head`), so its address
            // is not null.
            ptr: unsafe { NonNull::new_unchecked(count.cast_mut().cast()) },
            _owns: PhantomData,
        });
        if crate::loan::back(&this.head().count, n) {
            // Acquire pairs with the Release of every other handle's drop, as in `drop`.
            crate::loan::acquire(&this.head().count);
            // SAFETY: those were the last references, and `this` is not used again.
            unsafe { this.free(|_| {}) };
        }
    }
}

#[cfg(test)]
impl<T> Thin<T> {
    /// A clone that takes a loan, as one that finds another thread changing the count.
    pub(crate) fn clone_lent(&self) -> Thin<T> {
        // SAFETY: as in `clone`.
        unsafe { crate::loan::add_borrowed(self.count_ptr(), Self::give_back) };
        Thin {
            ptr: self.ptr,
            _owns: PhantomData,
        }
    }
}

impl<T> Clone for Thin<T> {
    fn clone(&self) -> Thin<T> {
        // SAFETY: as in `sub_one`.
        unsafe { crate::loan::add(self.count_ptr(), Self::give_back) };
        Thin {
            ptr: self.ptr,
            _owns: PhantomData,
        }
    }
}

impl<T> Thin<T> {
    // A handle is not the last while a thread has a loan of the array (`crate::loan`). So of
    // two handles given up at once on two threads, at most one is the last. When none is,
    // the end of the last loan drops the elements and frees the memory.

    /// Gives up this handle. When it was the last, calls `last` with the elements, which
    /// it may change (move values out of), then drops them and frees the memory.
    pub fn release_with(self, last: impl FnOnce(&mut [T])) {
        let this = ManuallyDrop::new(self);
        if !this.sub_one() {
            return;
        }
        // Acquire pairs with the Release of every other handle's drop, so their uses
        // happen before the memory is freed.
        crate::loan::acquire(&this.head().count);
        // SAFETY: this was the last handle, and `this` is never used or dropped again.
        unsafe { this.free(last) };
    }

    /// Gives up this handle. When it was the last, moves each element out, first to last,
    /// into `each`, and frees the memory: for up to `SMALL` elements before `each` runs,
    /// else after. When `each` panics, the elements not yet passed to it are dropped and
    /// the memory is freed, as in `release_with`.
    #[inline]
    pub fn release_each(self, each: impl FnMut(T)) {
        if let Some(last) = self.give_up() {
            last.free_each(each);
        }
    }

    /// Gives up this handle. When it was the last, gives the allocation, which the caller
    /// must free.
    #[inline]
    pub fn give_up(self) -> Option<Last<T>> {
        let this = ManuallyDrop::new(self);
        if !this.sub_one() {
            return None;
        }
        // Acquire pairs with the Release of every other handle's drop, so their uses
        // happen before the elements are moved out and the memory is freed.
        crate::loan::acquire(&this.head().count);
        Some(Last(this))
    }

    /// Moves each element out, first to last, into `each`, and frees the memory, also
    /// when `each` panics.
    ///
    /// # Safety
    ///
    /// As for `free`.
    #[inline]
    unsafe fn free_each(&self, each: impl FnMut(T)) {
        let len = self.len();
        let (layout, _) = layout::<T>(len);
        let free = Free {
            raw: self.ptr.as_ptr().cast::<u8>(),
            layout,
            of: PhantomData,
        };
        // SAFETY (each arm): the `len` elements are initialized, no other handle exists
        // to read them, and they are not read or dropped after this; `free` frees their
        // memory after they are moved out, also when `each` panics.
        unsafe {
            match len {
                1 => free_small::<T, 1>(self.data(), free, each),
                2 => free_small::<T, 2>(self.data(), free, each),
                3 => free_small::<T, 3>(self.data(), free, each),
                4 => free_small::<T, SMALL>(self.data(), free, each),
                _ => move_each(self.data(), len, each),
            }
        }
    }

    /// Calls `last` with the elements, drops them, and frees the memory, also when `last`
    /// or an element's destructor panics, as `Arc` does.
    ///
    /// # Safety
    ///
    /// The caller has given up the last handle, after `loan::acquire`, and does not use
    /// this one after the call.
    unsafe fn free(&self, last: impl FnOnce(&mut [T])) {
        let len = self.len();
        let (layout, _) = layout::<T>(len);
        /// Drops the elements when dropped, before `Free` frees their memory.
        struct Elements<T>(*mut [T]);
        impl<T> Drop for Elements<T> {
            fn drop(&mut self) {
                // SAFETY: the elements are initialized and no handle remains; this drops
                // each once. `Head` needs no drop.
                unsafe { std::ptr::drop_in_place(self.0) };
            }
        }
        let _free = Free::<T> {
            raw: self.ptr.as_ptr().cast::<u8>(),
            layout,
            of: PhantomData,
        };
        let elements = Elements(std::ptr::slice_from_raw_parts_mut(self.data(), len));
        // SAFETY: the elements are initialized, and no other handle exists to read them.
        last(unsafe { &mut *elements.0 });
    }
}

/// An allocation whose last handle was given up (`Thin::give_up`). Dropping it leaks the
/// elements and their memory.
#[must_use = "the memory is leaked unless it is freed"]
pub struct Last<T: 'static>(ManuallyDrop<Thin<T>>);

impl<T> Last<T> {
    /// Moves each element out into `each` and frees the memory, as `Thin::release_each`.
    #[inline]
    pub fn free_each(self, each: impl FnMut(T)) {
        // SAFETY: `give_up` gave up the last handle, after `loan::acquire`, and `self`,
        // the only way to the allocation, ends here.
        unsafe { self.0.free_each(each) };
    }
}

/// Moves the `len` elements at `data` out, first to last, into `each`. When `each`
/// panics, the elements not yet moved out are dropped. `Thin` and `Items` free the
/// values of their last handle with it.
///
/// # Safety
///
/// The `len` elements at `data` are initialized and nothing else reads them, and the
/// caller neither reads nor drops them after the call.
#[inline]
pub(crate) unsafe fn move_each<T>(data: *mut T, len: usize, mut each: impl FnMut(T)) {
    /// Drops the elements from `next` on when dropped: those that `each` has not taken
    /// when it panics.
    struct Rest<T> {
        data: *mut T,
        next: usize,
        len: usize,
    }
    impl<T> Drop for Rest<T> {
        fn drop(&mut self) {
            // SAFETY: elements `next..len` are initialized and not moved out, and nothing
            // else reads them; this drops each once.
            unsafe {
                std::ptr::drop_in_place(std::ptr::slice_from_raw_parts_mut(
                    self.data.add(self.next),
                    self.len - self.next,
                ))
            };
        }
    }
    let mut rest = Rest { data, next: 0, len };
    while rest.next < rest.len {
        // SAFETY: element `next` is initialized and not moved out yet; `next` moves past
        // it before `each` runs, so it is moved out once and `Rest` never drops it.
        let item = unsafe { rest.data.add(rest.next).read() };
        rest.next += 1;
        each(item);
    }
}

/// The most elements `Thin::release_each` moves out before it frees their memory.
const SMALL: usize = 4;

/// Moves the `N` elements at `data` out, frees their memory with `free`, then passes
/// them to `each`, first to last. When `each` panics, the elements not yet passed are
/// dropped. Moving the two values of a node to registers and freeing its memory before
/// them made `trees` 12% faster than moving them out one at a time and freeing the
/// memory after them (plan 070).
///
/// # Safety
///
/// The `N` elements at `data` are initialized and nothing else reads them, `free` frees
/// the memory they are in, and the caller neither reads nor drops them after the call.
// In a debug build, inlining all four sizes reserves space for all their
// temporaries in each recursive frame. Only one size runs at each level.
#[cfg_attr(not(debug_assertions), inline(always))]
unsafe fn free_small<T, const N: usize>(data: *mut T, free: Free<T>, each: impl FnMut(T)) {
    // SAFETY: the `N` elements are initialized and `[T; N]` has `T`'s alignment; they are
    // read once, and the memory is freed only after they are copied out.
    let items = unsafe { data.cast::<[T; N]>().read() };
    drop(free);
    items.into_iter().for_each(each);
}

/// Frees the memory of an allocation whose last handle was given up, when dropped.
struct Free<T> {
    raw: *mut u8,
    layout: Layout,
    of: PhantomData<T>,
}

impl<T> Drop for Free<T> {
    fn drop(&mut self) {
        // SAFETY: `raw` was allocated with `layout`, and no handle remains.
        unsafe { release::<T>(self.raw, self.layout) };
    }
}

impl<T> Thin<T> {
    /// `give_up` while no run has a second thread; else the handle, for the caller to give
    /// up out of line. The drop of a `Value` has this inline, and then needs no stack
    /// frame, which every drop of a number would set up too: with `give_up` there,
    /// `trees` ran 9% and `json` 3% more instructions.
    #[inline(always)]
    pub(crate) fn give_up_unthreaded(self) -> Result<Option<Last<T>>, Thin<T>> {
        if crate::loan::threaded() {
            return Err(self);
        }
        let this = ManuallyDrop::new(self);
        // SAFETY: as in `sub_one`.
        if !unsafe { crate::loan::sub_plain(this.count_ptr()) } {
            return Ok(None);
        }
        // Acquire pairs with the Release of every other handle's drop, so their uses
        // happen before the elements are moved out and the memory is freed.
        crate::loan::acquire(&this.head().count);
        Ok(Some(Last(this)))
    }

    /// The drop while a run has more than one thread, out of line for the reason given at
    /// `give_up_unthreaded`.
    ///
    /// # Safety
    ///
    /// The handle is being dropped: the caller does not use it after the call.
    #[inline(never)]
    unsafe fn drop_threaded(&self) {
        if self.sub_one() {
            // Acquire as in `drop`.
            crate::loan::acquire(&self.head().count);
            // SAFETY: this was the last handle, which the caller does not use again.
            unsafe { self.free(|_| {}) };
        }
    }
}

impl<T> Drop for Thin<T> {
    #[inline]
    fn drop(&mut self) {
        if crate::loan::threaded() {
            // SAFETY: the handle is not used after `drop`.
            return unsafe { self.drop_threaded() };
        }
        // SAFETY: as in `sub_one`.
        if !unsafe { crate::loan::sub_plain(self.count_ptr()) } {
            return;
        }
        // Acquire pairs with the Release of every other handle's drop, so their uses
        // happen before the memory is freed.
        crate::loan::acquire(&self.head().count);
        // SAFETY: this was the last handle, and it is not used after `drop`.
        unsafe { self.free(|_| {}) };
    }
}

/// A reference-counted value: a `Thin` of one element, read without its length. The value
/// is `THIN_DATA` bytes into the allocation, after the count, as in an `Arc`. A map and a
/// function value use it in place of an `Arc`, so that their counts can be lent
/// (`crate::loan`).
pub struct One<T: 'static>(Thin<T>);

#[cfg(test)]
impl<T> One<T> {
    pub(crate) fn clone_lent(&self) -> One<T> {
        One(self.0.clone_lent())
    }
}

impl<T> One<T> {
    #[inline]
    pub fn new(value: T) -> One<T> {
        One(Thin::from_array(false, [value]))
    }

    /// The value, when this is the only reference to it.
    #[inline]
    pub fn get_mut(&mut self) -> Option<&mut T> {
        self.0.get_mut().map(|one| &mut one[0])
    }

    /// The value to change: this one, if this is the only reference, or a copy, which takes
    /// this handle's place.
    #[inline]
    pub fn make_mut(&mut self) -> &mut T
    where
        T: Clone,
    {
        if self.0.head().count.load(Ordering::Acquire) != 1 {
            *self = One::new(T::clone(self));
        }
        self.get_mut().expect("the only reference")
    }

    /// Gives up this handle. When it was the last, gives the value and frees its memory.
    #[inline]
    pub fn into_inner(self) -> Option<T> {
        let mut value = None;
        self.0.release_each(|v| value = Some(v));
        value
    }

    pub fn ptr_eq(a: &One<T>, b: &One<T>) -> bool {
        Thin::ptr_eq(&a.0, &b.0)
    }

    /// The address of the allocation.
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    /// The reference count, as `Thin::count`.
    pub fn count(&self) -> usize {
        self.0.count()
    }

    /// The reference count, as `Thin::count_acquire`.
    pub(crate) fn count_acquire(&self) -> usize {
        self.0.count_acquire()
    }
}

impl<T> Clone for One<T> {
    #[inline]
    fn clone(&self) -> One<T> {
        One(self.0.clone())
    }
}

impl<T: Default> Default for One<T> {
    fn default() -> One<T> {
        One::new(T::default())
    }
}

impl<T: PartialEq> PartialEq for One<T> {
    /// Compares the values even when both are the same allocation, as `Fields` does.
    fn eq(&self, other: &One<T>) -> bool {
        **self == **other
    }
}

impl<T> std::ops::Deref for One<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        let offset =
            const { std::mem::size_of::<Head>().next_multiple_of(std::mem::align_of::<T>()) };
        // SAFETY: `new` made the allocation with one initialized element, `offset` bytes
        // into it, which lives as long as this handle.
        unsafe { &*self.0.as_ptr().add(offset).cast::<T>() }
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for Thin<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.as_slice()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{One, Thin};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn bytes_of_every_short_length_are_copied_whole_and_nothing_past_them() {
        let bytes: Vec<u8> = (1..=40).collect();
        for len in 0..=40 {
            assert_eq!(
                Thin::from_slice(true, &bytes[..len]).as_slice(),
                &bytes[..len]
            );
            // In two parts, so that the second starts at any address.
            for cut in 0..=len {
                let two = Thin::from_slices(false, len, |fill| {
                    fill.push(&bytes[..cut]);
                    fill.push(&bytes[cut..len]);
                });
                assert_eq!(two.as_slice(), &bytes[..len]);
            }
        }
        let flags = [true, false, true];
        assert_eq!(Thin::from_slice(false, &flags).as_slice(), &flags);
    }

    #[test]
    fn copied_bytes_fill_the_slice_and_nothing_around_it() {
        let from: Vec<u8> = (1..=40).collect();
        for len in 0..=40 {
            let mut to = [0; 42];
            super::copy_bytes(&from[..len], &mut to[1..=len]);
            assert_eq!(to[1..=len], from[..len]);
            assert!(to[0] == 0 && to[len + 1..].iter().all(|b| *b == 0));
        }
        let uneven = || super::copy_bytes(&from[..3], &mut [0; 2]);
        assert!(std::panic::catch_unwind(uneven).is_err());
    }

    #[test]
    fn an_append_keeps_the_bytes_and_leaves_other_handles_as_they_were() {
        let bytes: Vec<u8> = (0..=255).cycle().take(3000).collect();
        for len in [
            0, 1, 488, 495, 496, 497, 559, 560, 561, 1000, 1007, 1008, 1009,
        ] {
            for more in [0, 1, 15, 16, 17, 63, 64, 65, 1500] {
                let start = Thin::from_slice(true, &bytes[..len]);
                let whole = start.append(&bytes[len..len + more], false);
                assert_eq!(whole.as_slice(), &bytes[..len + more]);
                assert!(!whole.flag());
                let held = whole.clone();
                let longer = whole.append(&bytes[..more], true);
                assert_eq!(held.as_slice(), &bytes[..len + more]);
                assert_eq!(longer.as_slice()[..len + more], bytes[..len + more]);
                assert_eq!(longer.as_slice()[len + more..], bytes[..more]);
                assert!(longer.flag());
            }
        }
    }

    #[test]
    fn a_large_array_of_bytes_has_at_most_an_eighth_of_room() {
        for len in (497..5000).chain([1 << 20, (1 << 20) + 1, (1 << 30) - 17]) {
            let exact = (super::BYTES_AT + len).next_multiple_of(8);
            let size = super::roomy_layout(len).size();
            assert!(size >= exact && size - exact <= exact / 8, "{len}: {size}");
        }
    }

    #[test]
    fn an_array_moves_all_its_owned_elements_once() {
        let a = Arc::new(1);
        let b = Arc::new(2);
        let pair = Thin::from_array(false, [a.clone(), b.clone()]);
        assert!(Arc::ptr_eq(&pair.as_slice()[0], &a));
        assert!(Arc::ptr_eq(&pair.as_slice()[1], &b));
        assert_eq!(Arc::strong_count(&a), 2);
        drop(pair);
        assert_eq!(Arc::strong_count(&a), 1);
        assert_eq!(Arc::strong_count(&b), 1);
        assert!(Thin::<String>::from_array(false, []).as_slice().is_empty());
    }

    #[test]
    fn holds_its_items_and_header() {
        let t: Thin<u64> = Thin::new(true, [1, 2, 3]);
        assert_eq!(t.as_slice(), &[1, 2, 3]);
        assert!(t.flag());
        assert!(!Thin::<u8>::new(false, [1]).flag());
        assert_eq!(
            std::mem::size_of::<std::sync::atomic::AtomicUsize>() * 2,
            16
        );
        let empty: Thin<String> = Thin::new(false, Vec::new());
        assert!(empty.as_slice().is_empty());
        assert_eq!(std::mem::size_of::<Thin<u8>>(), 8);
        assert_eq!(std::mem::size_of::<Option<Thin<u8>>>(), 8);
    }

    /// The length word of `t`'s header, read at `layout::THIN_LEN`.
    fn len_word<T>(t: &Thin<T>) -> u64 {
        // SAFETY: the allocation starts with the 16-byte header, aligned to 8, whose word
        // at `THIN_LEN` is initialized and changes only when the allocation is built.
        unsafe {
            t.as_ptr()
                .add(crate::value::layout::THIN_LEN)
                .cast::<u64>()
                .read()
        }
    }

    #[test]
    fn the_header_and_the_elements_are_at_the_offsets_value_layout_names() {
        use crate::value::{Value, layout};
        let values: Thin<Value> = Thin::new(false, [Value::Int(1), Value::Unit, Value::Int(3)]);
        // SAFETY: the count is the first word of the header, an `AtomicUsize`, which lives
        // as long as `values`.
        let count = unsafe {
            &*values
                .as_ptr()
                .add(layout::THIN_COUNT)
                .cast::<AtomicUsize>()
        };
        assert_eq!(count.load(Ordering::Relaxed), 1);
        let copy = values.clone();
        assert_eq!(count.load(Ordering::Relaxed), 2);
        assert_eq!(values.count(), 2);
        drop(copy);
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert_eq!(len_word(&values), 3);
        for (i, v) in values.as_slice().iter().enumerate() {
            let at = values
                .as_ptr()
                .wrapping_add(layout::THIN_DATA + i * layout::SIZE);
            assert_eq!(at, (v as *const Value).cast::<u8>());
        }
        let text: Thin<u8> = Thin::new(true, *b"ab");
        assert_eq!(len_word(&text), 2 | layout::THIN_FLAG);
        let at = text.as_ptr().wrapping_add(layout::THIN_DATA);
        assert_eq!(at, text.as_slice().as_ptr());
        let plain: Thin<u8> = Thin::new(false, *b"abc");
        assert_eq!(len_word(&plain), 3);
    }

    #[test]
    fn get_mut_only_when_unshared() {
        let mut a: Thin<u32> = Thin::new(false, [1, 2]);
        a.get_mut().unwrap()[0] = 9;
        let b = a.clone();
        assert!(a.get_mut().is_none());
        assert_eq!(b.as_slice(), &[9, 2]);
        drop(b);
        assert!(a.get_mut().is_some());
    }

    #[test]
    fn drops_every_item_once() {
        let counter = Arc::new(AtomicUsize::new(0));
        struct Count(Arc<AtomicUsize>);
        impl Drop for Count {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let t: Thin<Count> = Thin::new(false, (0..5).map(|_| Count(counter.clone())));
        let u = t.clone();
        drop(t);
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        drop(u);
        assert_eq!(counter.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn a_panicking_iterator_drops_the_items_already_written() {
        let counter = Arc::new(AtomicUsize::new(0));
        struct Count(Arc<AtomicUsize>);
        impl Drop for Count {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let c = counter.clone();
        let made = std::panic::catch_unwind(move || {
            let items = (0..4).map(move |i| {
                if i == 3 {
                    panic!("third");
                }
                Count(c.clone())
            });
            let _t: Thin<Count> = Thin::new(false, items);
        });
        assert!(made.is_err());
        assert_eq!(counter.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn shared_across_threads() {
        let t: Thin<u64> = Thin::new(false, (0..1000u32).map(u64::from));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let t = t.clone();
                std::thread::spawn(move || t.as_slice().iter().sum::<u64>())
            })
            .collect();
        for h in handles {
            assert_eq!(h.join().unwrap(), 499500);
        }
    }

    #[test]
    fn from_slices_writes_the_parts_in_order_with_the_flag() {
        let t: Thin<u8> = Thin::from_slices(true, 5, |fill| {
            fill.push(b"ab");
            fill.push(b"");
            fill.push(b"cde");
        });
        assert_eq!(t.as_slice(), b"abcde");
        assert!(t.flag());
        let empty: Thin<u8> = Thin::from_slices(false, 0, |_| {});
        assert!(empty.as_slice().is_empty());
        assert!(!empty.flag());
        let words: Thin<u64> = Thin::from_slice(false, &[1, 2, 3]);
        assert_eq!(words.as_slice(), &[1, 2, 3]);
        assert_eq!(len_word(&words), 3);
        let copy = words.clone();
        drop(words);
        assert_eq!(copy.as_slice(), &[1, 2, 3]);
    }

    #[test]
    fn from_slices_panics_and_frees_the_memory_when_too_few_are_written() {
        let made = std::panic::catch_unwind(|| {
            Thin::<u8>::from_slices(false, 4, |fill| fill.push(b"abc"));
        });
        let message = made.unwrap_err();
        assert_eq!(
            message.downcast_ref::<String>().map(String::as_str),
            Some("3 of the 4 elements were written")
        );
    }

    #[test]
    fn from_slices_panics_and_frees_the_memory_when_too_many_are_written() {
        let made = std::panic::catch_unwind(|| {
            Thin::<u8>::from_slices(false, 4, |fill| {
                fill.push(b"abc");
                fill.push(b"de");
            });
        });
        let message = made.unwrap_err();
        assert_eq!(
            message.downcast_ref::<String>().map(String::as_str),
            Some("2 more elements do not fit: 3 of 4 are written")
        );
    }

    #[test]
    fn from_slices_frees_the_memory_when_the_writer_panics() {
        let made = std::panic::catch_unwind(|| {
            Thin::<u16>::from_slices(false, 4, |fill| {
                fill.push(&[1, 2]);
                panic!("stop");
            });
        });
        assert!(made.is_err());
    }

    #[test]
    fn a_partial_read_keeps_only_the_written_prefix() {
        for (len, used) in [(0, 0), (1, 0), (3, 3), (64, 2)] {
            let mut out = super::Grow::read_prefix(len, |buf| {
                assert_eq!(buf, vec![0; len]);
                buf.fill(42);
                Ok(used)
            })
            .unwrap();
            let mut want = vec![42; used];
            assert_eq!(out.as_slice(), want);
            out.push(b"abc");
            want.extend_from_slice(b"abc");
            assert_eq!(out.as_slice(), want);
        }
        let error = super::Grow::read_prefix(8, |buf| {
            buf[0] = 1;
            Err(std::io::ErrorKind::Other.into())
        });
        assert!(error.is_err());
    }

    #[test]
    fn grow_keeps_the_bytes_as_it_grows_and_fits_the_allocation_to_them() {
        use super::Grow;
        for cap in [0, 1, 8, 13, 100] {
            let mut g = Grow::new(cap);
            assert!(g.as_slice().is_empty());
            let mut expected = Vec::new();
            for i in 0..40u8 {
                let part: Vec<u8> = (0..i % 7).map(|j| i.wrapping_mul(31) ^ j).collect();
                g.push(&part);
                expected.extend_from_slice(&part);
                assert_eq!(g.len(), expected.len());
                assert_eq!(g.as_slice(), expected);
            }
            let t = g.finish(cap % 2 == 0);
            assert_eq!(t.as_slice(), &expected[..]);
            assert_eq!(t.flag(), cap % 2 == 0);
            let flag = if t.flag() {
                crate::value::layout::THIN_FLAG
            } else {
                0
            };
            assert_eq!(len_word(&t), expected.len() as u64 | flag);
            let copy = t.clone();
            drop(t);
            assert_eq!(copy.as_slice(), &expected[..]);
        }
        // Written exactly to the room it was made with, and with nothing written.
        let mut g = Grow::new(3);
        g.push(b"abc");
        assert_eq!(g.finish(true).as_slice(), b"abc");
        let empty = Grow::new(16).finish(false);
        assert!(empty.as_slice().is_empty());
        assert!(Grow::new(0).is_empty());
    }

    #[test]
    fn grow_frees_the_memory_when_dropped_before_it_is_finished() {
        let mut g = super::Grow::new(2);
        g.push(b"abcdef");
        drop(g);
        let made = std::panic::catch_unwind(|| {
            let mut g = super::Grow::new(4);
            g.push(b"ab");
            panic!("stop");
        });
        assert!(made.is_err());
    }

    #[derive(Clone)]
    struct Count(Arc<AtomicUsize>);
    impl Drop for Count {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn release_with_sees_the_elements_of_the_last_handle_only_and_drops_them() {
        let counter = Arc::new(AtomicUsize::new(0));
        let t: Thin<Count> = Thin::new(false, (0..3).map(|_| Count(counter.clone())));
        let u = t.clone();
        let mut seen = 0;
        t.release_with(|_| seen += 1);
        assert_eq!(seen, 0);
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        let mut taken = None;
        u.release_with(|items| {
            seen = items.len();
            taken = Some(items[0].clone());
        });
        assert_eq!(seen, 3);
        assert_eq!(counter.load(Ordering::SeqCst), 3);
        drop(taken);
        assert_eq!(counter.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn release_with_drops_the_elements_and_frees_the_memory_when_it_panics() {
        let counter = Arc::new(AtomicUsize::new(0));
        let c = counter.clone();
        let made = std::panic::catch_unwind(move || {
            let t: Thin<Count> = Thin::new(false, (0..2).map(|_| Count(c.clone())));
            t.release_with(|_| panic!("stop"));
        });
        assert!(made.is_err());
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn release_each_moves_out_each_element_of_the_last_handle_once_in_order() {
        // Lengths up to `SMALL` free the memory before `each` runs; longer ones after.
        for len in 0..=super::SMALL + 3 {
            let counter = Arc::new(AtomicUsize::new(0));
            let t: Thin<(usize, Count)> =
                Thin::new(false, (0..len).map(|i| (i, Count(counter.clone()))));
            let u = t.clone();
            t.release_each(|_| panic!("not the last handle"));
            let mut seen = Vec::new();
            u.release_each(|(i, c)| {
                assert_eq!(counter.load(Ordering::SeqCst), i, "dropped before its turn");
                seen.push(i);
                drop(c);
            });
            assert_eq!(seen, (0..len).collect::<Vec<_>>());
            assert_eq!(counter.load(Ordering::SeqCst), len);
        }
    }

    #[test]
    fn release_each_drops_the_rest_and_frees_the_memory_when_each_panics() {
        for len in 1..=super::SMALL + 3 {
            for stop in 0..len {
                let counter = Arc::new(AtomicUsize::new(0));
                let c = counter.clone();
                let made = std::panic::catch_unwind(move || {
                    let t: Thin<(usize, Count)> =
                        Thin::new(false, (0..len).map(|i| (i, Count(c.clone()))));
                    t.release_each(|(i, _c)| {
                        if i == stop {
                            panic!("stop");
                        }
                    });
                });
                assert!(made.is_err());
                assert_eq!(counter.load(Ordering::SeqCst), len, "{stop} of {len}");
            }
        }
    }

    #[test]
    fn of_two_handles_given_up_at_once_on_two_threads_at_most_one_gets_the_elements() {
        let rounds = if cfg!(miri) { 20 } else { 2000 };
        for round in 0..rounds {
            let counter = Arc::new(AtomicUsize::new(0));
            let len = round % (super::SMALL + 3);
            let a: Thin<Count> = Thin::new(false, (0..len).map(|_| Count(counter.clone())));
            let b = a.clone();
            let release = |t: Thin<Count>| {
                std::thread::spawn(move || {
                    let mut n = 0;
                    t.release_each(|_| n += 1);
                    n
                })
            };
            let (one, two) = (release(a), release(b));
            let got = [one.join().unwrap(), two.join().unwrap()];
            // Neither gets them when a thread took a loan, which another test's run on
            // several threads lets it do. The end of the thread then drops them.
            assert!(
                [[len, 0], [0, len], [0, 0]].contains(&got),
                "{got:?} of {len}"
            );
            assert_eq!(counter.load(Ordering::SeqCst), len);
        }
    }

    #[test]
    fn one_reads_changes_and_gives_back_its_value_at_every_alignment() {
        #[derive(Clone, Debug, PartialEq)]
        #[repr(align(64))]
        struct Wide(u8);
        let mut a = One::new(Wide(3));
        assert_eq!(*a, Wide(3));
        a.make_mut().0 += 1;
        let b = a.clone();
        assert_eq!((a.count(), &*b), (2, &Wide(4)));
        assert!(a.get_mut().is_none());
        a.make_mut().0 += 1;
        assert_eq!((&*a, &*b), (&Wide(5), &Wide(4)));
        assert!(!One::ptr_eq(&a, &b));
        let c = b.clone();
        assert_eq!(b.into_inner(), None);
        assert_eq!(c.into_inner(), Some(Wide(4)));
        assert_eq!(One::new(()).into_inner(), Some(()));
    }

    #[test]
    fn one_drops_its_value_once() {
        let counter = Arc::new(AtomicUsize::new(0));
        let a = One::new(Count(counter.clone()));
        drop(a.clone());
        assert_eq!(counter.load(Ordering::SeqCst), 0);
        drop(a);
        assert_eq!(counter.load(Ordering::SeqCst), 1);
        drop(One::new(Count(counter.clone())).into_inner());
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }
}
