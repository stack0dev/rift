//! `Items`: the elements of a list, in one reference-counted allocation whose layout this
//! module fixes, so that machine code can read it (see `value::layout`).
//!
//! An allocation is a header (`Head`: the reference count, the length, the capacity, and
//! the element kind), then the elements. Integers of every type, `F64`, and `Bool` are
//! stored flat, as 8, 8, and 1 bytes; every other element is a 16-byte `Value`. A list
//! takes its kind from its first element (`Kind::of`). The checker makes every element
//! of a list the same type, and every value of a type has the same tag, so the kind fits
//! every later element. If an element of another tag arrives at a flat list anyway, the
//! list is rewritten as `Values` before the element is stored, so a checker bug cannot
//! become memory unsafety; a debug build stops there.
//!
//! The empty list without an allocation is `EMPTY`, a static header of kind `Empty`
//! whose count is never read or changed. Every operation that writes finds a fresh
//! allocation first when the list is `Empty` or shared.
//!
//! Machine code reads and writes these allocations itself (`native::typed`, the inline
//! list instructions, whose comment lists what they rely on): the header's fields at the
//! offsets of `value::layout`, the element sizes, that the first `len` elements are
//! initialized and `len <= cap`, that only a handle whose count is 1 writes, and that
//! `EMPTY` has kind `Empty`, length 0, and capacity 0 and is never written. A change to
//! any of these changes that code in the same commit.

use std::alloc::{self, Layout};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::value::Value;

/// What the elements of an allocation are. The numbers are `value::layout::KIND_*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// 16-byte `Value`s.
    Values = 0,
    /// The `i64` of `Value::Int`: every integer type, a `U64` as its bits.
    Ints = 1,
    /// The `f64` of `Value::F64`.
    F64s = 2,
    /// The `bool` of `Value::Bool`, one byte each.
    Bools = 3,
    /// Only `EMPTY` has this kind. It has no elements and no allocation.
    Empty = 4,
    /// The bytes of a `Bytes`, one each. A list never has this kind (`Kind::of` never
    /// gives it); only `Bytes` makes it.
    Bytes = 5,
}

impl Kind {
    /// The size of one element.
    const fn size(self) -> usize {
        match self {
            Kind::Values => std::mem::size_of::<Value>(),
            Kind::Ints => std::mem::size_of::<i64>(),
            Kind::F64s => std::mem::size_of::<f64>(),
            Kind::Bools => std::mem::size_of::<bool>(),
            Kind::Bytes => std::mem::size_of::<u8>(),
            Kind::Empty => 0,
        }
    }

    /// The kind of a list whose first element is `v`.
    pub fn of(v: &Value) -> Kind {
        match v {
            Value::Int(_) => Kind::Ints,
            Value::F64(_) => Kind::F64s,
            Value::Bool(_) => Kind::Bools,
            _ => Kind::Values,
        }
    }

    /// The kind of a list whose kind byte is `byte` (`value::layout::KIND_*`).
    #[allow(dead_code)]
    pub(crate) fn of_byte(byte: u8) -> Option<Kind> {
        [Kind::Values, Kind::Ints, Kind::F64s, Kind::Bools]
            .into_iter()
            .find(|k| *k as u8 == byte)
    }

    /// Whether an allocation of this kind can store `v`.
    fn holds(self, v: &Value) -> bool {
        matches!(
            (self, v),
            (Kind::Values, _)
                | (Kind::Ints, Value::Int(_))
                | (Kind::F64s, Value::F64(_))
                | (Kind::Bools, Value::Bool(_))
        )
    }
}

/// The header of an allocation. The offsets are `value::layout::LIST_*`.
#[repr(C)]
struct Head {
    count: AtomicUsize,
    len: usize,
    cap: usize,
    kind: Kind,
}

/// The offset of the first element, after the header padded to 8 bytes.
pub(crate) const DATA: usize = 32;
/// The most bytes of elements that `Items::emptied` keeps the memory of. A list that stays
/// short after a long one holds at most this much for nothing.
const MOST_KEPT: usize = 512;
/// Every allocation is aligned to 8, the largest alignment of an element and the header.
const ALIGN: usize = 8;
/// The capacity of the first allocation of a list that grows by one element.
const MIN_CAP: usize = 4;

const _: () = {
    assert!(std::mem::size_of::<Head>() == DATA);
    assert!(std::mem::align_of::<Head>() == ALIGN);
    assert!(std::mem::align_of::<Value>() <= ALIGN);
};

static EMPTY: Head = Head {
    count: AtomicUsize::new(1),
    len: 0,
    cap: 0,
    kind: Kind::Empty,
};

/// The layout of an allocation of `kind` with room for `cap` elements, or `None` when it
/// would be over `isize::MAX` bytes.
fn layout(kind: Kind, cap: usize) -> Option<Layout> {
    let bytes = cap.checked_mul(kind.size())?.checked_add(DATA)?;
    Layout::from_size_align(bytes, ALIGN).ok()
}

/// What `Vec` does when a capacity is over `isize::MAX` bytes.
fn capacity_overflow() -> ! {
    panic!("capacity overflow");
}

/// A list's elements. A list cannot change once built, but a function that holds the
/// only reference can change it in place, so `items = list_push<T>(items, x)` in a loop
/// does not copy the list each time.
pub struct Items {
    /// `EMPTY`, or an allocation that this handle holds one count of.
    ptr: NonNull<Head>,
}

// SAFETY: the count is atomic, and elements are changed only through the one handle of an
// allocation whose count is 1, as with `Arc<Vec<Value>>`. `Value` is `Send` and `Sync`.
unsafe impl Send for Items {}
// SAFETY: as for `Send`; `&Items` gives only shared access to the elements.
unsafe impl Sync for Items {}

/// The elements, read in place.
#[derive(Clone, Copy, Debug)]
pub enum View<'a> {
    Values(&'a [Value]),
    Ints(&'a [i64]),
    F64s(&'a [f64]),
    Bools(&'a [bool]),
    Bytes(&'a [u8]),
}

/// The elements, to change in place.
#[derive(Debug)]
pub enum ViewMut<'a> {
    Values(&'a mut [Value]),
    Ints(&'a mut [i64]),
    F64s(&'a mut [f64]),
    Bools(&'a mut [bool]),
    Bytes(&'a mut [u8]),
}

impl Items {
    /// The empty list. It makes no allocation.
    pub const fn new() -> Items {
        Items {
            ptr: NonNull::from_ref(&EMPTY),
        }
    }

    /// A list of `kind` with room for `cap` elements and none yet, or `None` when the
    /// size is over `isize::MAX` bytes or the allocator has no memory.
    fn try_allocate(kind: Kind, cap: usize) -> Option<Items> {
        debug_assert!(kind != Kind::Empty);
        let layout = layout(kind, cap)?;
        // SAFETY: the layout has a non-zero size, since it holds the header.
        let raw = unsafe { alloc::alloc(layout) };
        let ptr = NonNull::new(raw.cast::<Head>())?;
        // SAFETY: the allocation starts with `DATA` bytes aligned to 8, room for a `Head`.
        unsafe {
            ptr.as_ptr().write(Head {
                count: AtomicUsize::new(1),
                len: 0,
                cap,
                kind,
            })
        };
        Some(Items { ptr })
    }

    /// As `try_allocate`, but a size over `isize::MAX` bytes panics and an allocation that
    /// fails stops the process, as with `Vec`.
    fn allocate(kind: Kind, cap: usize) -> Items {
        let Some(layout) = layout(kind, cap) else {
            capacity_overflow();
        };
        match Items::try_allocate(kind, cap) {
            Some(items) => items,
            None => alloc::handle_alloc_error(layout),
        }
    }

    fn head(&self) -> &Head {
        // SAFETY: `ptr` is `EMPTY` or an allocation that this handle keeps alive, and its
        // header is initialized. Fields change only through `&mut self` of a unique
        // handle, never while this reference lives.
        unsafe { self.ptr.as_ref() }
    }

    pub fn len(&self) -> usize {
        self.head().len
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn kind(&self) -> Kind {
        self.head().kind
    }

    pub(crate) fn cap(&self) -> usize {
        self.head().cap
    }

    /// The address of the allocation, to check that a list changed in place.
    pub fn as_ptr(&self) -> *const u8 {
        self.ptr.as_ptr().cast::<u8>()
    }

    /// Whether both are the same allocation.
    pub fn same_allocation(a: &Items, b: &Items) -> bool {
        a.ptr == b.ptr
    }

    /// Whether this handle is the only one of an allocation.
    pub(crate) fn is_unique(&self) -> bool {
        // Acquire pairs with the Release in `drop`, so writes made through other handles
        // before they were dropped are visible here.
        self.kind() != Kind::Empty && self.head().count.load(Ordering::Acquire) == 1
    }

    /// The reference count loaded with `Acquire` ordering (or 1 for the static empty list),
    /// for cycle collection (`cycle::Cycles`).
    pub(crate) fn count_acquire(&self) -> usize {
        if self.kind() == Kind::Empty {
            return 1;
        }
        self.head().count.load(Ordering::Acquire)
    }

    /// The first element. The caller has checked that the kind is not `Empty`.
    fn data(&self) -> *mut u8 {
        debug_assert!(self.kind() != Kind::Empty);
        // SAFETY: an allocation has its elements `DATA` bytes after its start.
        unsafe { self.ptr.as_ptr().cast::<u8>().add(DATA) }
    }

    /// Sets the length.
    ///
    /// # Safety
    /// The handle is unique, `len` is at most the capacity, and the first `len` elements
    /// are initialized.
    unsafe fn set_len(&mut self, len: usize) {
        debug_assert!(self.is_unique() && len <= self.cap());
        // SAFETY: the caller's contract; no reference to the header lives.
        unsafe { (*self.ptr.as_ptr()).len = len };
    }

    /// The elements, read in place.
    pub fn view(&self) -> View<'_> {
        let len = self.len();
        if self.kind() == Kind::Empty {
            return View::Values(&[]);
        }
        let data = self.data();
        // SAFETY: the first `len` elements are initialized values of the kind's type, and
        // they change only through `&mut self`, which this borrow excludes.
        unsafe {
            match self.kind() {
                Kind::Values => View::Values(std::slice::from_raw_parts(data.cast(), len)),
                Kind::Ints => View::Ints(std::slice::from_raw_parts(data.cast(), len)),
                Kind::F64s => View::F64s(std::slice::from_raw_parts(data.cast(), len)),
                Kind::Bools => View::Bools(std::slice::from_raw_parts(data.cast(), len)),
                Kind::Bytes => View::Bytes(std::slice::from_raw_parts(data, len)),
                Kind::Empty => unreachable!(),
            }
        }
    }

    /// The elements of a unique allocation, to change in place.
    ///
    /// # Safety
    /// The handle is unique.
    unsafe fn unique_view_mut(&mut self) -> ViewMut<'_> {
        debug_assert!(self.is_unique());
        let len = self.len();
        let data = self.data();
        // SAFETY: the first `len` elements are initialized values of the kind's type, and
        // no other handle exists to read them while `&mut self` is borrowed.
        unsafe {
            match self.kind() {
                Kind::Values => ViewMut::Values(std::slice::from_raw_parts_mut(data.cast(), len)),
                Kind::Ints => ViewMut::Ints(std::slice::from_raw_parts_mut(data.cast(), len)),
                Kind::F64s => ViewMut::F64s(std::slice::from_raw_parts_mut(data.cast(), len)),
                Kind::Bools => ViewMut::Bools(std::slice::from_raw_parts_mut(data.cast(), len)),
                Kind::Bytes => ViewMut::Bytes(std::slice::from_raw_parts_mut(data, len)),
                Kind::Empty => unreachable!(),
            }
        }
    }

    /// The elements to change in place: these, if this is the only reference, or a copy.
    pub fn view_mut(&mut self) -> ViewMut<'_> {
        if self.kind() == Kind::Empty {
            return ViewMut::Values(&mut []);
        }
        self.reserve(0);
        // SAFETY: `reserve` made the handle unique.
        unsafe { self.unique_view_mut() }
    }

    /// The elements as values, when the list is stored as values. The empty list without
    /// an allocation is too.
    pub fn as_values(&self) -> Option<&[Value]> {
        match self.view() {
            View::Values(v) => Some(v),
            _ => None,
        }
    }

    /// The elements of a list whose element type is not a number or `Bool`, which is
    /// always stored as values.
    pub fn values(&self) -> &[Value] {
        match self.view() {
            View::Values(v) => v,
            _ => panic!(
                "expected a list of values, found one of kind {:?}; the checker should prevent this",
                self.kind()
            ),
        }
    }

    pub fn as_ints(&self) -> Option<&[i64]> {
        match self.view() {
            View::Ints(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_f64s(&self) -> Option<&[f64]> {
        match self.view() {
            View::F64s(v) => Some(v),
            _ => None,
        }
    }

    /// The elements as `i64`s when the list is empty or stored flat as `Ints`.
    pub fn int_slice(&self) -> Option<&[i64]> {
        if self.is_empty() {
            return Some(&[]);
        }
        self.as_ints()
    }

    /// The elements as `f64`s when the list is empty or stored flat as `F64s`.
    pub fn f64_slice(&self) -> Option<&[f64]> {
        if self.is_empty() {
            return Some(&[]);
        }
        self.as_f64s()
    }

    /// The elements as mutable `f64`s when the list is empty or uniquely owned `F64s`.
    /// Never clones a shared list.
    pub fn try_f64s_mut(&mut self) -> Option<&mut [f64]> {
        if self.is_empty() {
            return Some(&mut []);
        }
        if self.kind() != Kind::F64s || !self.is_unique() {
            return None;
        }
        // SAFETY: the handle is unique and holds `Kind::F64s`.
        match unsafe { self.unique_view_mut() } {
            ViewMut::F64s(s) => Some(s),
            _ => unreachable!(),
        }
    }

    pub fn as_bools(&self) -> Option<&[bool]> {
        match self.view() {
            View::Bools(v) => Some(v),
            _ => None,
        }
    }

    /// The element at `i`, built as a value for a flat kind.
    pub fn get(&self, i: usize) -> Option<Value> {
        match self.view() {
            View::Values(v) => v.get(i).cloned(),
            View::Ints(v) => v.get(i).map(|&n| Value::Int(n)),
            View::F64s(v) => v.get(i).map(|&f| Value::F64(f)),
            View::Bools(v) => v.get(i).map(|&b| Value::Bool(b)),
            View::Bytes(v) => v.get(i).map(|&b| Value::Int(b as i64)),
        }
    }

    /// The elements in order, each built as a value for a flat kind.
    pub fn iter(&self) -> Iter<'_> {
        Iter(match self.view() {
            View::Values(v) => IterKind::Values(v.iter()),
            View::Ints(v) => IterKind::Ints(v.iter()),
            View::F64s(v) => IterKind::F64s(v.iter()),
            View::Bools(v) => IterKind::Bools(v.iter()),
            View::Bytes(v) => IterKind::Bytes(v.iter()),
        })
    }

    /// Makes this the only handle of an allocation with room for `extra` more elements,
    /// of the kind it has. The caller has checked that the kind is not `Empty`.
    fn reserve(&mut self, extra: usize) {
        let kind = self.kind();
        debug_assert!(kind != Kind::Empty);
        let len = self.len();
        let Some(need) = len.checked_add(extra) else {
            capacity_overflow();
        };
        if self.is_unique() {
            if need > self.cap() {
                self.grow(need);
            }
            return;
        }
        let mut fresh = Items::allocate(kind, need);
        match self.view() {
            View::Values(v) => {
                for (i, x) in v.iter().enumerate() {
                    // SAFETY: slot `i` is below the capacity `need` and not initialized;
                    // the length counts it only after it is written, so a panic leaves
                    // `fresh` valid.
                    unsafe {
                        fresh.data().cast::<Value>().add(i).write(x.clone());
                        fresh.set_len(i + 1);
                    }
                }
            }
            _ => {
                // SAFETY: both allocations have the same kind and room for `len` elements,
                // of a type that has no destructor, and they do not overlap.
                unsafe {
                    ptr::copy_nonoverlapping(self.data(), fresh.data(), len * kind.size());
                    fresh.set_len(len);
                }
            }
        }
        *self = fresh;
    }

    /// Grows a unique allocation to room for at least `need` elements, doubling at least.
    fn grow(&mut self, need: usize) {
        let cap = self.cap();
        self.reallocate(need.max(cap.saturating_mul(2)).max(MIN_CAP));
    }

    /// Gives a unique allocation room for `new_cap` elements, which is not zero and at
    /// least the length.
    fn reallocate(&mut self, new_cap: usize) {
        debug_assert!(self.is_unique());
        debug_assert!(new_cap > 0 && new_cap >= self.len());
        let kind = self.kind();
        let (Some(old), Some(new)) = (layout(kind, self.cap()), layout(kind, new_cap)) else {
            capacity_overflow();
        };
        // SAFETY: the allocation was made with `old` (the layout of its capacity), the new
        // size is not zero and is at most `isize::MAX` rounded to the alignment, as
        // `Layout::from_size_align` checked. The header and the elements, which are at most
        // `new_cap`, move with the bytes; no reference to them lives.
        let raw = unsafe { alloc::realloc(self.ptr.as_ptr().cast(), old, new.size()) };
        let Some(ptr) = NonNull::new(raw.cast::<Head>()) else {
            alloc::handle_alloc_error(new);
        };
        self.ptr = ptr;
        // SAFETY: the handle is unique and the header was moved with the allocation.
        unsafe { (*self.ptr.as_ptr()).cap = new_cap };
    }

    /// Makes this a unique allocation of `Values` with the same elements and room for
    /// `extra` more.
    fn make_values(&mut self, extra: usize) {
        let len = self.len();
        let Some(need) = len.checked_add(extra) else {
            capacity_overflow();
        };
        let mut fresh = Items::allocate(Kind::Values, need);
        for (i, x) in self.iter().enumerate() {
            // SAFETY: slot `i` is below the capacity and not initialized; the length
            // counts it only after it is written.
            unsafe {
                fresh.data().cast::<Value>().add(i).write(x);
                fresh.set_len(i + 1);
            }
        }
        *self = fresh;
    }

    /// Makes this the only handle of an allocation with room for `extra` more elements,
    /// of a kind that can hold `v`.
    fn prepare(&mut self, v: &Value, extra: usize) {
        match self.kind() {
            Kind::Empty => *self = Items::allocate(Kind::of(v), extra.max(MIN_CAP)),
            kind if kind.holds(v) => self.reserve(extra),
            kind => {
                debug_assert!(
                    mixing_expected(),
                    "a list of kind {kind:?} was given {v:?}; the checker should prevent this"
                );
                self.make_values(extra);
            }
        }
    }

    /// Makes this the only handle of an allocation of kind `kind` with the same elements
    /// and room for `extra` more, when it can, and says whether it did: what `prepare`
    /// does for the first element of that kind that a `set` (`extra` 0) or a `push`
    /// (`extra` 1) stores, without the element. A list of kind `kind` is copied when it
    /// is shared, and grown when it has no room for `extra` more. The empty list without
    /// an allocation gets one of `kind` with the room `prepare` gives, but not for
    /// `Kind::Values`: a generic function stores a number through the instructions for
    /// values, and its first `push` makes a flat list (`Kind::of`), which `ready` cannot
    /// know. A list of any other kind is left as it is.
    #[allow(dead_code)]
    pub(crate) fn ready(&mut self, kind: Kind, extra: usize) -> bool {
        match self.kind() {
            Kind::Empty if matches!(kind, Kind::Ints | Kind::F64s | Kind::Bools) => {
                *self = Items::allocate(kind, extra.max(MIN_CAP));
                true
            }
            now if now == kind && now != Kind::Empty => {
                self.reserve(extra);
                true
            }
            _ => false,
        }
    }

    /// Writes `v` to slot `i`, which is not initialized.
    ///
    /// # Safety
    /// The handle is unique, `i` is below the capacity, and the kind can hold `v`
    /// (`prepare` made it so).
    unsafe fn write(&mut self, i: usize, v: Value) {
        debug_assert!(self.is_unique() && i < self.cap());
        let data = self.data();
        // SAFETY: the caller's contract: slot `i` is inside the allocation, and the kind's
        // element type is the one written.
        unsafe {
            match (self.kind(), v) {
                (Kind::Values, v) => data.cast::<Value>().add(i).write(v),
                (Kind::Ints, Value::Int(n)) => data.cast::<i64>().add(i).write(n),
                (Kind::F64s, Value::F64(f)) => data.cast::<f64>().add(i).write(f),
                (Kind::Bools, Value::Bool(b)) => data.cast::<bool>().add(i).write(b),
                (kind, v) => unreachable!("{v:?} in a list of kind {kind:?}"),
            }
        }
    }

    /// Adds `v` at the end.
    pub fn push(&mut self, v: Value) {
        self.prepare(&v, 1);
        let len = self.len();
        // SAFETY: `prepare` made the handle unique with room for one more element of a
        // kind that holds `v`; slot `len` is then initialized.
        unsafe {
            self.write(len, v);
            self.set_len(len + 1);
        }
    }

    /// Replaces the element at `i`, which is below the length.
    pub fn set(&mut self, i: usize, v: Value) {
        let len = self.len();
        assert!(i < len, "set at {i} in a list of length {len}");
        self.prepare(&v, 0);
        // SAFETY: `prepare` made the handle unique.
        match (unsafe { self.unique_view_mut() }, v) {
            (ViewMut::Values(s), v) => s[i] = v,
            (ViewMut::Ints(s), Value::Int(n)) => s[i] = n,
            (ViewMut::F64s(s), Value::F64(f)) => s[i] = f,
            (ViewMut::Bools(s), Value::Bool(b)) => s[i] = b,
            (_, v) => unreachable!("{v:?} after prepare"),
        }
    }

    /// The element at `i`, which is below the length, moved out for `list_update`. A
    /// list of values gets `Unit` in its place; a flat list keeps the number, which no
    /// one reads before `put` writes the slot again.
    pub fn take(&mut self, i: usize) -> Value {
        let len = self.len();
        assert!(i < len, "take at {i} in a list of length {len}");
        match self.view() {
            View::Values(_) => match self.view_mut() {
                ViewMut::Values(s) => std::mem::replace(&mut s[i], Value::Unit),
                _ => unreachable!(),
            },
            View::Ints(s) => Value::Int(s[i]),
            View::F64s(s) => Value::F64(s[i]),
            View::Bools(s) => Value::Bool(s[i]),
            View::Bytes(s) => Value::Int(s[i] as i64),
        }
    }

    /// Stores `v` at `i`, the slot that `take` emptied.
    pub fn put(&mut self, i: usize, v: Value) {
        self.set(i, v);
    }

    /// Puts `v` at `i`, which is at most the length, and moves the later elements up.
    pub fn insert(&mut self, i: usize, v: Value) {
        let len = self.len();
        assert!(i <= len, "insert at {i} in a list of length {len}");
        self.prepare(&v, 1);
        let size = self.kind().size();
        // SAFETY: `prepare` made the handle unique with room for `len + 1` elements of a
        // kind that holds `v`. The elements from `i` move up one slot (the ranges may
        // overlap, so `copy`), which leaves slot `i` to be written.
        unsafe {
            let at = self.data().add(i * size);
            ptr::copy(at, at.add(size), (len - i) * size);
            self.write(i, v);
            self.set_len(len + 1);
        }
    }

    /// Removes and returns the element at `i`, which is below the length, and moves the
    /// later elements down.
    pub fn remove(&mut self, i: usize) -> Value {
        let len = self.len();
        assert!(i < len, "remove at {i} in a list of length {len}");
        self.reserve(0);
        let size = self.kind().size();
        // SAFETY: the handle is unique and slot `i` is initialized. Its value is read out
        // once, then the later elements move down over it, and the length drops by one,
        // so every remaining slot is initialized and the read value is owned only here.
        unsafe {
            let at = self.data().add(i * size);
            let v = match self.kind() {
                Kind::Values => at.cast::<Value>().read(),
                Kind::Ints => Value::Int(at.cast::<i64>().read()),
                Kind::F64s => Value::F64(at.cast::<f64>().read()),
                Kind::Bools => Value::Bool(at.cast::<bool>().read()),
                Kind::Bytes => Value::Int(at.read() as i64),
                Kind::Empty => unreachable!(),
            };
            ptr::copy(at.add(size), at, (len - i - 1) * size);
            self.set_len(len - 1);
            v
        }
    }

    /// Keeps the first `len` elements.
    pub fn truncate(&mut self, len: usize) {
        let old = self.len();
        if len >= old {
            return;
        }
        self.reserve(0);
        // SAFETY: the handle is unique. The length drops first, as in `Vec::truncate`, so
        // a panicking destructor cannot leave a dropped value counted.
        unsafe {
            self.set_len(len);
            if self.kind() == Kind::Values {
                ptr::drop_in_place(ptr::slice_from_raw_parts_mut(
                    self.data().cast::<Value>().add(len),
                    old - len,
                ));
            }
        }
    }

    /// Gives this list up and returns an empty one of the same element type: this one without
    /// its elements when nothing else holds it and its elements take at most `MOST_KEPT`
    /// bytes, else one without an allocation.
    pub(crate) fn emptied(mut self) -> Items {
        if !self.is_unique() || self.cap() * self.kind().size() > MOST_KEPT {
            return Items::new();
        }
        self.truncate(0);
        self
    }

    /// Adds the elements of `other` at the end.
    pub fn extend(&mut self, other: &Items) {
        if other.is_empty() {
            return;
        }
        if self.kind() == Kind::Empty {
            *self = other.clone();
            return;
        }
        let kind = self.kind();
        let n = other.len();
        if kind == other.kind() && kind != Kind::Values {
            self.reserve(n);
            let len = self.len();
            // SAFETY: the handle is unique with room for `n` more elements of the kind of
            // `other`'s, which have no destructor. `reserve` made a new allocation if
            // `other` was the same one, so the ranges do not overlap.
            unsafe {
                ptr::copy_nonoverlapping(
                    other.data(),
                    self.data().add(len * kind.size()),
                    n * kind.size(),
                );
                self.set_len(len + n);
            }
        } else {
            self.reserve(n);
            for v in other.iter() {
                self.push(v);
            }
        }
    }

    /// Reverses the order of the elements.
    pub fn reverse(&mut self) {
        match self.view_mut() {
            ViewMut::Values(s) => s.reverse(),
            ViewMut::Ints(s) => s.reverse(),
            ViewMut::F64s(s) => s.reverse(),
            ViewMut::Bools(s) => s.reverse(),
            ViewMut::Bytes(s) => s.reverse(),
        }
    }

    /// A new list of the elements from `start` up to `end`, which are in order and at
    /// most the length.
    pub fn slice(&self, start: usize, end: usize) -> Items {
        let len = self.len();
        assert!(
            start <= end && end <= len,
            "slice from {start} to {end} of a list of length {len}"
        );
        if start == end {
            return Items::new();
        }
        let kind = self.kind();
        let n = end - start;
        let mut fresh = Items::allocate(kind, n);
        match self.view() {
            View::Values(v) => {
                for (i, x) in v[start..end].iter().enumerate() {
                    // SAFETY: slot `i` is below the capacity `n` and not initialized; the
                    // length counts it only after it is written.
                    unsafe {
                        fresh.data().cast::<Value>().add(i).write(x.clone());
                        fresh.set_len(i + 1);
                    }
                }
            }
            _ => {
                // SAFETY: both have the kind, the source holds elements `start..end`, the
                // new allocation has room for `n`, and the element type has no destructor.
                unsafe {
                    ptr::copy_nonoverlapping(
                        self.data().add(start * kind.size()),
                        fresh.data(),
                        n * kind.size(),
                    );
                    fresh.set_len(n);
                }
            }
        }
        fresh
    }

    /// The elements from `start` up to `end`, which are in order and at most the length.
    /// The only handle of a list keeps its allocation: the elements outside the range are
    /// dropped and the others move down. A shared list is copied (`slice`), unless the
    /// range is all of it.
    ///
    /// An allocation left less than a quarter full is made as small as its elements, so a
    /// short part of a long list does not hold the memory of the whole list. After that, a
    /// list has to lose three quarters of its elements, or grow and lose half, before its
    /// allocation is made smaller again, so a loop that takes elements off the end one at a
    /// time costs the same for each at every length.
    pub fn into_slice(mut self, start: usize, end: usize) -> Items {
        let len = self.len();
        assert!(
            start <= end && end <= len,
            "slice from {start} to {end} of a list of length {len}"
        );
        if start == 0 && end == len {
            return self;
        }
        if start == end {
            return Items::new();
        }
        if !self.is_unique() {
            return self.slice(start, end);
        }
        let n = end - start;
        let size = self.kind().size();
        // SAFETY: the handle is unique and the first `len` slots are initialized. The
        // length is zero first, so a panicking destructor leaks elements and cannot leave a
        // dropped one counted. The elements outside the range are dropped once, those of
        // the range move to the front (the ranges may overlap, so `copy`), and the length
        // then counts exactly them.
        unsafe {
            self.set_len(0);
            if self.kind() == Kind::Values {
                let values = self.data().cast::<Value>();
                ptr::drop_in_place(ptr::slice_from_raw_parts_mut(values.add(end), len - end));
                ptr::drop_in_place(ptr::slice_from_raw_parts_mut(values, start));
            }
            if start > 0 {
                ptr::copy(self.data().add(start * size), self.data(), n * size);
            }
            self.set_len(n);
        }
        if n < self.cap() / 4 {
            self.reallocate(n);
        }
        self
    }

    /// Build a flat list from one scalar. No list exists until the
    /// source loop has taken all its steps.
    pub(crate) fn filled(value: &Value, len: usize) -> Items {
        if len == 0 {
            return Items::new();
        }
        let mut items = Items::allocate(Kind::of(value), len);
        // SAFETY: The new allocation is unique. Its element kind, size and
        // alignment follow from the same tag as the write. Each arm writes
        // exactly len initialized elements before publishing the length.
        unsafe {
            let data = items.data();
            match value {
                Value::Bool(b) => data.write_bytes(u8::from(*b), len),
                Value::Int(n) => {
                    for i in 0..len {
                        data.cast::<i64>().add(i).write(*n);
                    }
                }
                Value::F64(n) => {
                    for i in 0..len {
                        data.cast::<f64>().add(i).write(*n);
                    }
                }
                _ => unreachable!("list fill requires a scalar"),
            }
            items.set_len(len);
        }
        items
    }

    /// A list of `kind` from the words of a flat slice.
    fn from_words<T: Copy>(kind: Kind, words: &[T]) -> Items {
        debug_assert_eq!(std::mem::size_of::<T>(), kind.size());
        if words.is_empty() {
            return Items::new();
        }
        let mut fresh = Items::allocate(kind, words.len());
        // SAFETY: the new allocation has room for `words.len()` elements of `T`, the type
        // of `kind`'s elements, which has no destructor.
        unsafe {
            ptr::copy_nonoverlapping(words.as_ptr(), fresh.data().cast::<T>(), words.len());
            fresh.set_len(words.len());
        }
        fresh
    }

    /// Write one integer per Unicode scalar into a single flat allocation.
    pub(crate) fn from_codes(s: &str) -> Items {
        if s.is_empty() {
            return Items::new();
        }
        let len = s.chars().count();
        let mut items = Items::allocate(Kind::Ints, len);
        // SAFETY: The fresh list owns storage for len aligned i64 values.
        // Its length remains zero until all slots have been initialized.
        let slots = unsafe {
            std::slice::from_raw_parts_mut(items.data().cast::<std::mem::MaybeUninit<i64>>(), len)
        };
        if len == s.len() {
            for (slot, b) in slots.iter_mut().zip(s.bytes()) {
                slot.write(i64::from(b));
            }
        } else {
            for (slot, c) in slots.iter_mut().zip(s.chars()) {
                slot.write(c as i64);
            }
        }
        // SAFETY: Both iterators yield exactly len elements. Only items
        // owns the allocation and the borrow of its slots has ended.
        unsafe { items.set_len(len) };
        items
    }

    pub fn from_ints(words: &[i64]) -> Items {
        Items::from_words(Kind::Ints, words)
    }

    pub fn from_f64s(words: &[f64]) -> Items {
        Items::from_words(Kind::F64s, words)
    }

    pub fn from_bools(words: &[bool]) -> Items {
        Items::from_words(Kind::Bools, words)
    }

    /// The integers from `start` up to `end`, or `None` when the machine cannot give the
    /// memory.
    pub fn try_int_range(start: i64, end: i64) -> Option<Items> {
        if end <= start {
            return Some(Items::new());
        }
        let len = usize::try_from(end.abs_diff(start)).ok()?;
        let mut fresh = Items::try_allocate(Kind::Ints, len)?;
        let data = fresh.data().cast::<i64>();
        for (i, n) in (start..end).enumerate() {
            // SAFETY: the allocation holds `len` integers and the range has `len` numbers,
            // so slot `i` is inside it.
            unsafe { data.add(i).write(n) };
        }
        // SAFETY: the handle is unique and every one of the `len` slots was written.
        unsafe { fresh.set_len(len) };
        Some(fresh)
    }

    /// A flat `I64` list copied from `words`, or `None` when allocation fails.
    pub fn try_from_ints(words: &[i64]) -> Option<Items> {
        if words.is_empty() {
            return Some(Items::new());
        }
        let mut fresh = Items::try_allocate(Kind::Ints, words.len())?;
        // SAFETY: `fresh` has capacity for `words.len()` `i64`s aligned to 8 and does
        // not overlap `words`.
        unsafe {
            ptr::copy_nonoverlapping(words.as_ptr(), fresh.data().cast::<i64>(), words.len());
            fresh.set_len(words.len());
        }
        Some(fresh)
    }

    /// A flat `F64` list of `len` zeros (`0.0`), or `None` when allocation fails.
    pub fn try_f64s_zeroed(len: usize) -> Option<Items> {
        Self::try_zeroed(Kind::F64s, len)
    }

    fn try_zeroed(kind: Kind, len: usize) -> Option<Items> {
        assert!(matches!(kind, Kind::F64s | Kind::Bytes));
        if len == 0 {
            return Some(Items::new());
        }
        let layout = layout(kind, len)?;
        // SAFETY: the layout includes the non-empty header.
        let raw = unsafe { alloc::alloc_zeroed(layout) };
        let ptr = NonNull::new(raw.cast::<Head>())?;
        // SAFETY: the header fits at the aligned start. The remaining
        // zeroed bytes represent 0.0 for F64s or 0 for Bytes.
        unsafe {
            ptr.as_ptr().write(Head {
                count: AtomicUsize::new(1),
                len,
                cap: len,
                kind,
            });
        }
        Some(Items { ptr })
    }

    /// A flat `F64` list of `len` elements written by `fill`, or `None` when allocation
    /// fails. `fill` must initialize every slot in the slice.
    pub fn try_f64s_init(
        len: usize,
        fill: impl FnOnce(&mut [std::mem::MaybeUninit<f64>]),
    ) -> Option<Items> {
        if len == 0 {
            return Some(Items::new());
        }
        let mut fresh = Items::try_allocate(Kind::F64s, len)?;
        // SAFETY: `fresh` has room for `len` `f64`s aligned to 8, uniquely owned.
        let uninit = unsafe {
            std::slice::from_raw_parts_mut(fresh.data().cast::<std::mem::MaybeUninit<f64>>(), len)
        };
        fill(uninit);
        // SAFETY: `fresh` is unique and `fill` initialized all `len` slots (and `f64`
        // has no drop glue if `fill` panicked before this line).
        unsafe { fresh.set_len(len) };
        Some(fresh)
    }
}

/// A `Bytes` value: a sequence of bytes in an allocation of kind `Kind::Bytes`, laid out
/// as a list's (`value::layout::LIST_*`), or `EMPTY`. Like a list, it cannot change once
/// built, but the one handle of an allocation changes it in place, so a loop that appends
/// to a buffer does not copy it each time. Machine code reads its length and its bytes at
/// the list offsets.
#[derive(Clone, Default, PartialEq)]
pub struct Bytes(Items);

impl Bytes {
    /// No bytes. It makes no allocation.
    pub const fn new() -> Bytes {
        Bytes(Items::new())
    }

    /// No bytes yet, with room for `cap`.
    pub fn with_capacity(cap: usize) -> Bytes {
        if cap == 0 {
            return Bytes::new();
        }
        Bytes(Items::allocate(Kind::Bytes, cap))
    }

    /// Initialize up to len bytes. A safe reader can inspect every byte.
    pub(crate) fn read_prefix(
        len: usize,
        read: impl FnOnce(&mut [u8]) -> std::io::Result<usize>,
    ) -> std::io::Result<Self> {
        if len == 0 {
            return Ok(Self::new());
        }
        let mut out =
            Self(Items::try_zeroed(Kind::Bytes, len).ok_or(std::io::ErrorKind::OutOfMemory)?);
        let used = read(out.unique_mut())?;
        assert!(used <= len);
        if used == 0 {
            return Ok(Self::new());
        }
        out.0.truncate(used);
        Ok(out)
    }

    /// A copy of `bytes`, in one allocation.
    pub fn from_slice(bytes: &[u8]) -> Bytes {
        Bytes(Items::from_words(Kind::Bytes, bytes))
    }

    pub fn as_slice(&self) -> &[u8] {
        match self.0.view() {
            View::Bytes(b) => b,
            View::Values([]) => &[],
            _ => unreachable!("a `Bytes` has kind `Bytes` or `Empty`"),
        }
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The bytes to change in place, after `reserve` made this the only handle.
    fn unique_mut(&mut self) -> &mut [u8] {
        debug_assert!(self.0.is_unique());
        // SAFETY: the caller made the handle unique.
        match unsafe { self.0.unique_view_mut() } {
            ViewMut::Bytes(b) => b,
            _ => unreachable!("a `Bytes` with an allocation has kind `Bytes`"),
        }
    }

    /// The allocation as a list's, for the checks that machine code calls.
    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    pub(crate) fn items(&self) -> &Items {
        &self.0
    }

    /// Makes this the only handle of an allocation with room for `extra` more bytes.
    pub(crate) fn reserve(&mut self, extra: usize) {
        if self.0.kind() == Kind::Empty {
            self.0 = Items::allocate(Kind::Bytes, extra.max(MIN_CAP));
        } else {
            self.0.reserve(extra);
        }
    }

    /// Adds `byte` at the end.
    pub fn push(&mut self, byte: u8) {
        self.extend_from_slice(&[byte]);
    }

    /// Adds `bytes` at the end. When this is the only handle, the bytes go into its own
    /// allocation, which grows by doubling.
    pub fn extend_from_slice(&mut self, bytes: &[u8]) {
        self.extend_parts([], bytes);
    }

    /// Append a row of byte slices and its separator with one capacity check.
    #[inline]
    pub(crate) fn extend_parts<const N: usize>(&mut self, parts: [&[u8]; N], separator: &[u8]) {
        let Some(extra) = parts
            .iter()
            .try_fold(separator.len(), |n, p| n.checked_add(p.len()))
        else {
            capacity_overflow();
        };
        if extra == 0 {
            return;
        }
        // One slice alone (`N` is 0) keeps the calls of `reserve` and `memcpy`: `json_text`
        // writes many of them and got slower with the tests in place.
        if N == 0 || !self.0.is_unique() || extra > self.0.cap() - self.0.len() {
            self.reserve(extra);
        }
        let mut len = self.0.len();
        // SAFETY: this allocation is unique, or reserve made it so, and it has
        // room for the checked sum of all lengths. A slice from a shared handle
        // still reads the old allocation. Each copy starts after the previous
        // one. Publish the new length only after every byte has been written.
        unsafe {
            let data = self.0.data();
            let mut put = |part: &[u8]| {
                // Joined parts are mostly short words.
                if N > 0 {
                    crate::thin::copy(part.as_ptr(), data.add(len), part.len());
                } else {
                    ptr::copy_nonoverlapping(part.as_ptr(), data.add(len), part.len());
                }
                len += part.len();
            };
            // Not one loop over all of them, which the compiler does not unroll.
            for part in parts {
                put(part);
            }
            put(separator);
            self.0.set_len(len);
        }
    }

    /// Adds the bytes of `other` at the end; with no bytes of its own, it becomes another
    /// handle of `other`. `other` may be this same allocation.
    pub fn extend(&mut self, other: &Bytes) {
        if self.is_empty() {
            *self = other.clone();
            return;
        }
        // When both are one allocation it has two handles, so `extend_from_slice` copies
        // this one into a new allocation before it writes, and `other` keeps the old.
        self.extend_from_slice(other.as_slice());
    }

    /// The bytes to change in place: copied first when another handle shares them.
    pub fn make_mut(&mut self) -> &mut [u8] {
        if self.is_empty() {
            return &mut [];
        }
        self.0.reserve(0);
        self.unique_mut()
    }

    /// Replaces the byte at `i`, which is below the length.
    pub fn set(&mut self, i: usize, byte: u8) {
        let len = self.len();
        assert!(i < len, "set at {i} in bytes of length {len}");
        self.0.reserve(0);
        self.unique_mut()[i] = byte;
    }

    /// A new `Bytes` of the bytes from `start` up to `end`, which are in order and at most
    /// the length. It copies them.
    pub fn slice(&self, start: usize, end: usize) -> Bytes {
        Bytes(self.0.slice(start, end))
    }

    /// The address of the allocation, to check that a value changed in place.
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    /// The reference count, or 1 for the empty value without an allocation. Another
    /// thread can change it right after the load.
    pub fn count(&self) -> usize {
        if self.0.kind() == Kind::Empty {
            return 1;
        }
        self.0.head().count.load(Ordering::Relaxed)
    }

    /// The capacity, for tests that check growth.
    pub fn capacity(&self) -> usize {
        self.0.cap()
    }
}

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Bytes").field(&self.as_slice()).finish()
    }
}

/// Whether a test is storing an element of another tag in a flat list on purpose.
fn mixing_expected() -> bool {
    #[cfg(test)]
    {
        tests::MIXING.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        false
    }
}

impl Default for Items {
    fn default() -> Items {
        Items::new()
    }
}

impl From<Vec<Value>> for Items {
    /// A flat list when every element has the kind of the first, else a list of values.
    fn from(values: Vec<Value>) -> Items {
        let Some(first) = values.first() else {
            return Items::new();
        };
        let kind = Kind::of(first);
        let kind = if values.iter().all(|v| kind.holds(v)) {
            kind
        } else {
            Kind::Values
        };
        let len = values.len();
        let mut fresh = Items::allocate(kind, len);
        for (i, v) in values.into_iter().enumerate() {
            // SAFETY: the handle is unique, slot `i` is below the capacity `len` and not
            // initialized, and the kind holds every element. The length counts it after.
            unsafe {
                fresh.write(i, v);
                fresh.set_len(i + 1);
            }
        }
        fresh
    }
}

impl FromIterator<Value> for Items {
    /// As `From<Vec<Value>>`: a flat list when every element has the kind of the first,
    /// else a list of values. The elements go straight into the list's own allocation.
    fn from_iter<I: IntoIterator<Item = Value>>(iter: I) -> Items {
        let mut iter = iter.into_iter();
        let Some(first) = iter.next() else {
            return Items::new();
        };
        let (more, _) = iter.size_hint();
        let mut items = Items::allocate(Kind::of(&first), more.saturating_add(1));
        // SAFETY: the new allocation is unique with room for one element, and its kind
        // was chosen to hold `first`.
        unsafe {
            items.write(0, first);
            items.set_len(1);
        }
        for v in iter {
            if !items.kind().holds(&v) {
                // An element of another tag: the list was built from several at once,
                // which is allowed to mix them, so this is not a checker bug.
                items.make_values(1);
            }
            // This constructor owns the only reference until it returns.
            if items.len() == items.cap() {
                items.reserve(1);
            }
            let len = items.len();
            // SAFETY: The handle is unique, len is below capacity, and the kind holds v.
            unsafe {
                items.write(len, v);
                items.set_len(len + 1);
            }
        }
        items
    }
}

#[cfg(test)]
impl Items {
    /// A clone that takes a loan, as one that finds another thread changing the count.
    pub(crate) fn clone_lent(&self) -> Items {
        assert!(self.kind() != Kind::Empty);
        // SAFETY: as in `clone`.
        unsafe { crate::loan::add_borrowed(self.count_ptr(), Items::give_back) };
        Items { ptr: self.ptr }
    }
}

impl Clone for Items {
    /// Not inlined, nor is `drop`: inlined into every clone and drop of a `Value`, they
    /// made the bytecode interpreter's loop up to 14% slower (`bench/lang` `loop` in the
    /// `off` mode), with no gain for lists.
    #[inline(never)]
    fn clone(&self) -> Items {
        if self.kind() == Kind::Empty {
            return Items::new();
        }
        // SAFETY: as in `sub_one`.
        unsafe { crate::loan::add(self.count_ptr(), Items::give_back) };
        Items { ptr: self.ptr }
    }
}

impl Items {
    /// The count at the start of the allocation (`Head`), as `crate::loan` takes it.
    fn count_ptr(&self) -> *const AtomicUsize {
        self.ptr.as_ptr().cast_const().cast()
    }

    /// Gives up a reference that this handle, not of `EMPTY`, holds. Whether it was the
    /// last (`loan::sub`). The caller does not use or drop the handle after this but to
    /// free the allocation.
    #[inline(always)]
    fn sub_one(&self) -> bool {
        debug_assert!(self.kind() != Kind::Empty);
        // SAFETY: the handle holds a reference to the live allocation at `ptr`, which is a
        // list's, so `give_back` is its function.
        unsafe { crate::loan::sub(self.count_ptr(), Items::give_back) }
    }

    /// Gives back `n` references that a loan held (`crate::loan`).
    ///
    /// # Safety
    ///
    /// `count` is the first word of a live allocation of a list, and the caller holds the
    /// `n` references and gives them up.
    unsafe fn give_back(count: *const AtomicUsize, n: usize) {
        let mut this = std::mem::ManuallyDrop::new(Items {
            // SAFETY: the count is at the start of the allocation (`Head`), so its address
            // is not null.
            ptr: unsafe { NonNull::new_unchecked(count.cast_mut().cast()) },
        });
        if crate::loan::back(&this.head().count, n) {
            // SAFETY: those were the last references, and `this` is not used again.
            unsafe { this.free_all() };
        }
    }

    /// Frees the allocation and drops its values, after the last count was given up.
    ///
    /// # Safety
    ///
    /// As for `free_each`.
    #[inline]
    unsafe fn free_all(&mut self) {
        if self.kind() == Kind::Values {
            // SAFETY: the caller's contract.
            crate::value::drop_contents(|below| unsafe { self.free_each(|v| below.drop(v)) });
        } else {
            // SAFETY: as above; a flat list holds no values for `free_each` to move out.
            unsafe { self.free_each(drop) };
        }
    }
}

impl Drop for Items {
    #[inline(never)]
    fn drop(&mut self) {
        if self.kind() == Kind::Empty {
            return;
        }
        if !self.sub_one() {
            return;
        }
        // SAFETY: this was the last handle, and it is not used after `drop`.
        unsafe { self.free_all() };
    }
}

impl Items {
    /// Gives up this handle. When it was the last, moves each value of a list of values
    /// out, first to last, into `each`, then frees the allocation; a flat list passes
    /// nothing to `each`. When `each` panics, the values not yet moved out are dropped and
    /// the memory is freed.
    #[inline]
    pub(crate) fn release_each(self, each: impl FnMut(Value)) {
        let mut this = std::mem::ManuallyDrop::new(self);
        if this.kind() == Kind::Empty {
            return;
        }
        if !this.sub_one() {
            return;
        }
        // SAFETY: this was the last handle, and `this` is never used or dropped again.
        unsafe { this.free_each(each) };
    }

    /// Moves each value out into `each` and frees the allocation, after the last count
    /// was given up; the memory is freed also when `each` or a value's destructor panics,
    /// as `Arc` does. Its callers, `drop` and `value::free_list`, are out of line, as
    /// `Arc` keeps its `drop_slow`.
    ///
    /// # Safety
    ///
    /// The caller has given up the last count of an allocation (not `EMPTY`) and does not
    /// use this handle after the call.
    #[inline]
    unsafe fn free_each(&mut self, each: impl FnMut(Value)) {
        let kind = self.kind();
        // Acquire pairs with the Release of every other handle's drop, so their uses
        // happen before the memory is freed.
        crate::loan::acquire(&self.head().count);
        let layout = layout(kind, self.cap()).expect("the layout the list was allocated with");
        /// Frees the memory when dropped, so it is freed even when an element's destructor
        /// panics, as `Arc` does.
        struct Free {
            raw: *mut u8,
            layout: Layout,
        }
        impl Drop for Free {
            #[inline]
            fn drop(&mut self) {
                // SAFETY: `raw` was allocated with `layout`, and no handle remains.
                unsafe { alloc::dealloc(self.raw, self.layout) };
            }
        }
        let _free = Free {
            raw: self.ptr.as_ptr().cast(),
            layout,
        };
        if kind == Kind::Values {
            // SAFETY: this was the last handle, so nothing else reads the elements; the
            // first `len` are initialized values, and the handle is not used after this,
            // so none is read or dropped again. `_free` frees the memory after them.
            unsafe { crate::thin::move_each(self.data().cast::<Value>(), self.len(), each) };
        }
    }
}

impl PartialEq for Items {
    /// Compares the elements, whatever the kinds: a list of values that holds integers
    /// equals a flat list of the same integers. A NaN element is not equal to itself.
    fn eq(&self, other: &Items) -> bool {
        match (self.view(), other.view()) {
            (View::Values(a), View::Values(b)) => a == b,
            (View::Ints(a), View::Ints(b)) => a == b,
            (View::F64s(a), View::F64s(b)) => a == b,
            (View::Bools(a), View::Bools(b)) => a == b,
            (View::Bytes(a), View::Bytes(b)) => a == b,
            _ => self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| a == b),
        }
    }
}

impl std::fmt::Debug for Items {
    /// `Items([..])`, as the derived form of the earlier `Items(Arc<Vec<Value>>)` printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        struct Elements<'a>(&'a Items);
        impl std::fmt::Debug for Elements<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_list().entries(self.0.iter()).finish()
            }
        }
        f.debug_tuple("Items").field(&Elements(self)).finish()
    }
}

/// The elements of a list in order; see `Items::iter`.
pub struct Iter<'a>(IterKind<'a>);

enum IterKind<'a> {
    Values(std::slice::Iter<'a, Value>),
    Ints(std::slice::Iter<'a, i64>),
    F64s(std::slice::Iter<'a, f64>),
    Bools(std::slice::Iter<'a, bool>),
    Bytes(std::slice::Iter<'a, u8>),
}

impl Iterator for Iter<'_> {
    type Item = Value;

    #[inline]
    fn next(&mut self) -> Option<Value> {
        match &mut self.0 {
            IterKind::Values(i) => i.next().cloned(),
            IterKind::Ints(i) => i.next().map(|&n| Value::Int(n)),
            IterKind::F64s(i) => i.next().map(|&f| Value::F64(f)),
            IterKind::Bools(i) => i.next().map(|&b| Value::Bool(b)),
            IterKind::Bytes(i) => i.next().map(|&b| Value::Int(b as i64)),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.len();
        (n, Some(n))
    }
}

impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Value> {
        match &mut self.0 {
            IterKind::Values(i) => i.next_back().cloned(),
            IterKind::Ints(i) => i.next_back().map(|&n| Value::Int(n)),
            IterKind::F64s(i) => i.next_back().map(|&f| Value::F64(f)),
            IterKind::Bools(i) => i.next_back().map(|&b| Value::Bool(b)),
            IterKind::Bytes(i) => i.next_back().map(|&b| Value::Int(b as i64)),
        }
    }
}

impl ExactSizeIterator for Iter<'_> {
    fn len(&self) -> usize {
        match &self.0 {
            IterKind::Values(i) => i.len(),
            IterKind::Ints(i) => i.len(),
            IterKind::F64s(i) => i.len(),
            IterKind::Bools(i) => i.len(),
            IterKind::Bytes(i) => i.len(),
        }
    }
}

/// The shortest slice `sort_ints` sorts by its digits. A shorter one is sorted by
/// comparison.
pub(crate) const RADIX_FROM: usize = 256;

/// Sorts the words of a flat list of integers in place, ascending: as signed integers,
/// or as unsigned ones when `unsigned` (a list of `U64`, which holds each element as its
/// bits). The other integer types hold an element as the `i64` of its value, so the
/// signed order is theirs.
///
/// A slice of `RADIX_FROM` words or more that is not in order already is sorted by the
/// digits of its keys, a key being a word less the smallest word, when that costs fewer
/// instructions than the comparison sort (`digits_cost`, `compare_cost`): by counting
/// (`counting_sort`) when the keys differ in one digit of 8 bits, and by radix
/// (`radix_sort`) when they differ in more. The comparison sort costs less the fewer
/// distinct values the slice has, so its cost is estimated from a sample of the words
/// (`Sample`). Equal integers are the same bits, so every way gives the same slice.
///
/// Memory: the radix sort allocates one buffer of `words.len()` words, writes all of
/// it, and frees it before it returns, so the call needs twice the memory of the list
/// where the comparison sort needs none. The slice is sorted by comparison, in place,
/// only when the allocator refuses the reservation (`buffer`). An allocator that
/// reserves more than the machine can back, as that of macOS does, does not refuse, and
/// the process is then short of memory when the buffer is written, as it would be for
/// any other allocation of that size. The other two ways allocate nothing.
pub(crate) fn sort_ints(words: &mut [i64], unsigned: bool) {
    sort_ints_with(words, unsigned, buffer);
}

/// `sort_ints` with `buffer` as the function that allocates the radix sort's buffer.
fn sort_ints_with(
    words: &mut [i64],
    unsigned: bool,
    buffer: impl FnOnce(usize) -> Option<Vec<i64>>,
) {
    let n = words.len();
    if n < RADIX_FROM || one_run(words, unsigned) {
        return compare_sort(words, unsigned);
    }
    // The comparison sort is taken at once when it costs less than a sort by the digits
    // the sample differs in, which are seldom more than the digits the slice differs
    // in: the two passes below would cost a fifth of sorting a slice of two values.
    let sample = Sample::of(words, unsigned);
    let compare = compare_cost(n, sample.distinct);
    if compare <= digits_cost(n, sample.passes) {
        return compare_sort(words, unsigned);
    }
    let base = smallest(words, unsigned);
    let differ = differing_bits(words, base);
    let passes = passes(differ);
    if passes == 1 {
        return counting_sort(words, base, differ);
    }
    if digits_cost(n, passes) < compare
        && let Some(mut buf) = buffer(n)
    {
        return radix_sort(words, &mut buf, base, differ);
    }
    compare_sort(words, unsigned);
}

/// The sort by comparison.
fn compare_sort(words: &mut [i64], unsigned: bool) {
    if unsigned {
        words.sort_unstable_by_key(|&n| n as u64);
    } else {
        words.sort_unstable();
    }
}

/// A buffer of `n` zero words, or `None` when the allocator refuses to reserve them.
fn buffer(n: usize) -> Option<Vec<i64>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(n).ok()?;
    buf.resize(n, 0);
    Some(buf)
}

/// A word as a number whose unsigned order is the order of the sort: with the sign bit
/// turned for signed integers, so that negative numbers come first.
#[inline(always)]
fn ordered(word: i64, unsigned: bool) -> u64 {
    word as u64 ^ if unsigned { 0 } else { 1 << 63 }
}

/// Whether `words` is ascending from end to end, or descending from end to end with no
/// two equal: the slices the comparison sort finishes in one pass over them, which no
/// sort by digits does. Each test ends at the first two words that are out of its order.
fn one_run(words: &[i64], unsigned: bool) -> bool {
    let key = |w: &i64| ordered(*w, unsigned);
    words.is_sorted_by_key(key) || words.is_sorted_by(|a, b| key(a) > key(b))
}

/// The most words of a slice that `Sample::of` reads.
const SAMPLE: usize = 256;

/// What some words of a slice say of all of them.
struct Sample {
    /// About how many distinct values the slice has; `usize::MAX` when no two words of
    /// the sample were equal.
    distinct: usize,
    /// The digits of 8 bits in which the words of the sample differ from the smallest
    /// of them.
    passes: u32,
}

impl Sample {
    /// Reads one word in 64 of `words`, `SAMPLE` at most and 8 at least, each at a
    /// place of its own stretch of the slice that a fixed generator picks, so that a
    /// slice with a period is not read at one phase of it.
    ///
    /// The estimate, from `s` words of which `d` are distinct: `d` when at most half
    /// are (most values of the slice were seen), and else `s * s / (2 * (s - d))`, the
    /// number of values among which `s` draws have `s - d` repeats. It is rough, and
    /// it errs low more than high. An estimate that is too low takes the comparison
    /// sort, which costs what `list_sort` cost before the sort by digits. One that is
    /// too high takes the radix sort where comparing would have cost less: of 256
    /// words drawn from 4,096 values, none repeats 3 times in 10,000.
    ///
    /// `words` has at least `RADIX_FROM` words.
    fn of(words: &[i64], unsigned: bool) -> Sample {
        let s = (words.len() / 64).clamp(8, SAMPLE);
        // A short slice has a small sample, which gets a small array: clearing the
        // large one would cost a slice of 256 words 1% of its sort.
        if s <= 16 {
            Sample::from(&mut [0u64; 16][..s], words, unsigned)
        } else {
            Sample::from(&mut [0u64; SAMPLE][..s], words, unsigned)
        }
    }

    /// `of`, with `keys` as the room for the sample, one key for each word to read.
    fn from(keys: &mut [u64], words: &[i64], unsigned: bool) -> Sample {
        let s = keys.len();
        let stretch = words.len() / s;
        let mut state = words.len() as u64;
        for (i, key) in keys.iter_mut().enumerate() {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let at = i * stretch + (state >> 33) as usize % stretch;
            *key = ordered(words[at], unsigned);
        }
        keys.sort_unstable();
        let d = 1 + keys.windows(2).filter(|w| w[0] != w[1]).count();
        let differ = keys.iter().fold(0, |bits, &k| bits | (k - keys[0]));
        let distinct = match s - d {
            0 => usize::MAX,
            _ if 2 * d <= s => d,
            repeats => s * s / (2 * repeats),
        };
        Sample {
            distinct,
            passes: passes(differ),
        }
    }
}

/// The smallest word in the order of the sort, as its bits. A word less these bits
/// (wrapping) is its key: zero for the smallest word, and the unsigned order of the keys
/// is the order of the sort.
fn smallest(words: &[i64], unsigned: bool) -> u64 {
    let least = words.iter().map(|&w| ordered(w, unsigned)).min();
    ordered(least.unwrap_or(0) as i64, unsigned)
}

/// The key of `word`, where `base` is `smallest` of its slice.
#[inline(always)]
fn key_of(word: i64, base: u64) -> u64 {
    (word as u64).wrapping_sub(base)
}

/// The bits that are set in the key of some word. The smallest word's key is zero, so a
/// digit of 8 bits that is zero here is zero in every key.
fn differing_bits(words: &[i64], base: u64) -> u64 {
    words.iter().fold(0, |bits, &w| bits | key_of(w, base))
}

/// The digits of 8 bits that are not zero in every key: the passes of the radix sort.
fn passes(differ: u64) -> u32 {
    differ
        .to_le_bytes()
        .iter()
        .filter(|digit| **digit != 0)
        .count() as u32
}

/// Ten times the instructions for each word of a sort by digits of `n` words whose
/// keys differ in `passes` digits, as `the_cost_of_each_sort_by_length_and_passes`
/// measured them (run it again after a change to a sort). The counting sort, for one
/// digit: 14 for a word and 5,000 whatever the length. The radix sort: 13 for a word,
/// 14 more for each pass, and 2,100 for each pass whatever the length.
fn digits_cost(n: usize, passes: u32) -> u64 {
    let (n, passes) = (n.max(1) as u64, passes as u64);
    match passes {
        0 | 1 => 140 + 50_000_u64.div_ceil(n),
        _ => 130 + 140 * passes + (21_000 * passes).div_ceil(n),
    }
}

/// Ten times the instructions for each word of the comparison sort of `n` words of
/// about `distinct` distinct values, from the same table: 12 and 6.5 for each doubling
/// of the distinct values, and never more than 7.4 for each doubling of the length.
/// Only whole doublings are counted, so a number between two powers of two leans to
/// the comparison sort. Examples for words that are all distinct: 256 are sorted by
/// radix in 2 passes, 4,096 in up to 5, 65,536 in up to 7, and 262,144 or more in any
/// number. A million words of 4 values in 8 digits are sorted by comparison (24
/// instructions a word, and 122 by radix).
fn compare_cost(n: usize, distinct: usize) -> u64 {
    let n = n.max(1);
    let by_values = 120 + 65 * distinct.clamp(1, n).ilog2() as u64;
    by_values.min(74 * n.ilog2() as u64)
}

/// Sorts words whose keys differ only in the one digit that `differ` marks: counts the
/// words of each digit, then writes each digit's word that many times, in ascending
/// order. A key is then its digit at the digit's place, so the word is `base` plus that.
fn counting_sort(words: &mut [i64], base: u64, differ: u64) {
    let shift = differ.trailing_zeros() / 8 * 8;
    debug_assert_eq!(differ >> shift & !0xFF, 0);
    let mut counts = [0usize; 256];
    for &w in words.iter() {
        counts[(key_of(w, base) >> shift) as usize & 0xFF] += 1;
    }
    let mut rest = words;
    for (digit, &count) in counts.iter().enumerate() {
        let (run, after) = rest.split_at_mut(count);
        run.fill(base.wrapping_add((digit as u64) << shift) as i64);
        rest = after;
    }
}

/// Sorts `words` by the digits of 8 bits of their keys, the lowest digit first, each
/// pass a counting sort that keeps the order of equal digits, from `words` to `buf` and
/// back. `base` is `smallest` of the words and `differ` their `differing_bits`: a digit
/// that is zero in every key is skipped, since its pass would move nothing. `buf` has
/// the length of `words`.
///
/// The words hold their keys from the first loop until the last pass, which writes the
/// words back. Nothing between the two can stop.
fn radix_sort(words: &mut [i64], buf: &mut [i64], base: u64, differ: u64) {
    assert_eq!(words.len(), buf.len());
    let digit = |key: i64, shift: u32| (key as u64 >> shift) as usize & 0xFF;
    let mut shifts = (0..64)
        .step_by(8)
        .filter(|shift| differ >> shift & 0xFF != 0);
    let Some(mut shift) = shifts.next() else {
        return;
    };
    // Each word becomes its key, and the keys of each digit of the first pass are
    // counted.
    let mut counts = [0usize; 256];
    for w in words.iter_mut() {
        *w = key_of(*w, base) as i64;
        counts[digit(*w, shift)] += 1;
    }
    let mut in_words = true;
    loop {
        let (from, to): (&[i64], &mut [i64]) = if in_words {
            (&*words, &mut *buf)
        } else {
            (&*buf, &mut *words)
        };
        // Where the next key of each digit goes: the digits in ascending order.
        let mut at = 0;
        for place in &mut counts {
            at += std::mem::replace(place, at);
        }
        let next = shifts.next();
        match next {
            // The digits of the next pass are counted while this pass moves the keys:
            // the counts do not depend on the order.
            Some(next) => {
                let mut next_counts = [0usize; 256];
                for &key in from {
                    let place = &mut counts[digit(key, shift)];
                    debug_assert!(*place < to.len());
                    // SAFETY: `counts` held, for each digit of this pass, how many keys
                    // of `from` have it (counted from the same keys by the pass before,
                    // or by the first loop), and then the sum of the counts of the
                    // digits below it. A place has been added to once for each key of
                    // its digit already moved, so it is below the sum of the counts up
                    // to and with its digit, which is at most the length of `from`,
                    // the length of `to`.
                    unsafe { *to.get_unchecked_mut(*place) = key };
                    *place += 1;
                    next_counts[digit(key, next)] += 1;
                }
                counts = next_counts;
                shift = next;
            }
            // The last pass writes the words that the keys stand for.
            None => {
                for &key in from {
                    let place = &mut counts[digit(key, shift)];
                    debug_assert!(*place < to.len());
                    // SAFETY: as in the loop above.
                    unsafe {
                        *to.get_unchecked_mut(*place) = (key as u64).wrapping_add(base) as i64;
                    }
                    *place += 1;
                }
            }
        }
        in_words = !in_words;
        if next.is_none() {
            break;
        }
    }
    if !in_words {
        words.copy_from_slice(buf);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{Bytes, DATA, Items, Kind};
    use crate::value::Value;
    use std::cell::Cell;

    thread_local! {
        /// Set by a test that stores an element of another tag in a flat list.
        pub(crate) static MIXING: Cell<bool> = const { Cell::new(false) };
    }

    /// Runs `f` with stores of another tag allowed, as a checker bug would make them.
    fn mixing<R>(f: impl FnOnce() -> R) -> R {
        MIXING.with(|m| m.set(true));
        let r = f();
        MIXING.with(|m| m.set(false));
        r
    }

    #[test]
    fn an_emptied_list_keeps_its_memory_when_it_is_small_and_not_shared() {
        let text = |n: i64| Value::text(&n.to_string());
        let makes: [fn(i64) -> Value; 4] = [
            Value::Int,
            |n| Value::F64(n as f64),
            |n| Value::Bool(n % 2 == 0),
            text,
        ];
        for make in makes {
            let filled = |n: i64| {
                let mut list = Items::new();
                (0..n).for_each(|i| list.push(make(i)));
                list
            };
            let list = filled(20);
            let at = list.as_ptr();
            let mut list = list.emptied();
            assert_eq!((list.len(), list.as_ptr()), (0, at));
            list.push(make(7));
            assert_eq!((list.as_ptr(), list.get(0)), (at, Some(make(7))));

            let held = list.clone();
            let fresh = list.emptied();
            assert_eq!((fresh.len(), fresh.kind()), (0, Kind::Empty));
            assert_eq!((held.len(), held.get(0)), (1, Some(make(7))));

            assert_eq!(filled(600).emptied().kind(), Kind::Empty);
            assert_eq!(filled(0).emptied().kind(), Kind::Empty);
        }
    }

    #[test]
    fn scalar_fills_initialize_all_slots_and_preserve_float_bits() {
        for value in [
            Value::Bool(false),
            Value::Bool(true),
            Value::Int(i64::MIN),
            Value::Int(73),
            Value::F64(-0.0),
            Value::F64(f64::from_bits(0x7ff8_0000_0000_0001)),
        ] {
            for len in [0, 1, 3, 65] {
                let mut list = Items::filled(&value, len);
                assert_eq!(list.len(), len);
                assert_eq!(
                    list.kind(),
                    if len == 0 {
                        Kind::Empty
                    } else {
                        Kind::of(&value)
                    }
                );
                for i in 0..len {
                    match (&value, list.get(i).unwrap()) {
                        (Value::F64(a), Value::F64(b)) => assert_eq!(a.to_bits(), b.to_bits()),
                        (a, b) => assert_eq!(*a, b),
                    }
                }
                list.push(value.clone());
                assert_eq!(list.len(), len + 1);
            }
        }
    }

    /// A seeded generator, so a failure repeats.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            // xorshift64*
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// A value of `kind`'s element type, or of another when `other` is set.
    fn value(rng: &mut Rng, kind: Kind) -> Value {
        match kind {
            Kind::Ints => Value::Int(rng.next() as i64 >> rng.below(64)),
            Kind::F64s => {
                Value::F64([0.0, -0.0, 1.5, f64::NAN, f64::INFINITY, -2.25][rng.below(6)])
            }
            Kind::Bools => Value::Bool(rng.below(2) == 1),
            _ => match rng.below(3) {
                0 => Value::text(["a", "bé", ""][rng.below(3)]),
                1 => Value::List(Items::from(vec![Value::Int(rng.below(5) as i64)])),
                _ => Value::Unit,
            },
        }
    }

    /// Two lists are the same elements bit for bit: NaN matches NaN, `-0.0` only itself.
    fn same(items: &Items, model: &[Value]) {
        assert_eq!(items.len(), model.len());
        for (i, (a, b)) in items.iter().zip(model).enumerate() {
            let ok = match (&a, b) {
                (Value::F64(x), Value::F64(y)) => x.to_bits() == y.to_bits(),
                _ => a == *b,
            };
            assert!(ok, "element {i}: {a:?} and {b:?}");
            assert!(items.get(i).is_some());
        }
        assert!(items.get(model.len()).is_none());
    }

    /// Runs random operations on a list of `kind` elements and on a `Vec<Value>` model,
    /// with clones taken and kept along the way, and compares them after every step.
    fn against_the_model(seed: u64, kind: Kind, steps: usize, other: Option<Kind>) {
        let mut rng = Rng(seed);
        let mut items = Items::new();
        let mut model: Vec<Value> = Vec::new();
        let mut kept: Vec<(Items, Vec<Value>)> = Vec::new();
        for _ in 0..steps {
            let k = match other {
                Some(o) if rng.below(20) == 0 => o,
                _ => kind,
            };
            let len = model.len();
            match rng.below(14) {
                0..=2 => {
                    let v = value(&mut rng, k);
                    items.push(v.clone());
                    model.push(v);
                }
                3 if len > 0 => {
                    let i = rng.below(len);
                    let v = value(&mut rng, k);
                    items.set(i, v.clone());
                    model[i] = v;
                }
                4 if len > 0 => {
                    let i = rng.below(len);
                    let v = items.take(i);
                    assert_eq!(format!("{v:?}"), format!("{:?}", model[i]));
                    let w = value(&mut rng, k);
                    items.put(i, w.clone());
                    model[i] = w;
                }
                5 => {
                    let i = rng.below(len + 1);
                    let v = value(&mut rng, k);
                    items.insert(i, v.clone());
                    model.insert(i, v);
                }
                6 if len > 0 => {
                    let i = rng.below(len);
                    let v = items.remove(i);
                    let w = model.remove(i);
                    assert_eq!(format!("{v:?}"), format!("{w:?}"));
                }
                7 => {
                    let n = rng.below(len + 1);
                    items.truncate(n);
                    model.truncate(n);
                }
                8 => {
                    items.reverse();
                    model.reverse();
                }
                9 => {
                    let a = rng.below(len + 1);
                    let b = a + rng.below(len - a + 1);
                    let s = items.slice(a, b);
                    same(&s, &model[a..b]);
                    kept.push((s, model[a..b].to_vec()));
                }
                10 => {
                    // Extend by a copy of itself or of a kept list.
                    let (other, other_model) = match kept.last() {
                        Some((o, m)) if rng.below(2) == 0 => (o.clone(), m.clone()),
                        _ => (items.clone(), model.clone()),
                    };
                    items.extend(&other);
                    model.extend(other_model);
                }
                11 => kept.push((items.clone(), model.clone())),
                12 => {
                    // Mostly long parts, so that the list does not stay short.
                    let a = rng.below(len / 4 + 1);
                    let b = len - rng.below((len - a) / 4 + 1);
                    items = items.into_slice(a, b);
                    model = model[a..b].to_vec();
                }
                _ => {
                    let rebuilt = Items::from(model.clone());
                    same(&rebuilt, &model);
                    assert!(model.iter().any(|v| v.ne(v)) || rebuilt == items);
                }
            }
            same(&items, &model);
            if kept.len() > 8 {
                kept.remove(0);
            }
        }
        // A clone sees no later change.
        for (k, m) in &kept {
            same(k, m);
        }
        let rev: Vec<Value> = items.iter().rev().collect();
        let mut forward = model.clone();
        forward.reverse();
        assert_eq!(format!("{rev:?}"), format!("{forward:?}"));
    }

    const STEPS: usize = if cfg!(miri) { 300 } else { 3000 };

    #[test]
    fn every_operation_on_each_kind_matches_a_vec_of_values() {
        for (seed, kind) in [
            (1, Kind::Values),
            (2, Kind::Ints),
            (3, Kind::F64s),
            (4, Kind::Bools),
        ] {
            against_the_model(seed, kind, STEPS, None);
        }
    }

    #[test]
    fn a_list_that_is_given_another_kind_matches_a_vec_of_values() {
        mixing(|| {
            for (seed, kind, other) in [
                (5, Kind::Ints, Kind::Values),
                (6, Kind::F64s, Kind::Ints),
                (7, Kind::Bools, Kind::F64s),
                (8, Kind::Values, Kind::Ints),
                (9, Kind::Ints, Kind::Bools),
            ] {
                against_the_model(seed, kind, STEPS, Some(other));
            }
        });
    }

    #[test]
    fn the_empty_list_has_no_allocation_and_one_address() {
        let a = Items::new();
        let b = Items::default();
        assert!(Items::same_allocation(&a, &b));
        assert_eq!(a.kind(), Kind::Empty);
        assert!(a.is_empty());
        assert_eq!(a.iter().count(), 0);
        assert_eq!(a.as_values(), Some(&[][..]));
        let c = a.clone();
        drop(a);
        assert_eq!(c, b);
        assert_eq!(Items::from(Vec::new()).kind(), Kind::Empty);
        assert_eq!(Items::from_ints(&[]).kind(), Kind::Empty);
        assert_eq!(Items::new().slice(0, 0).kind(), Kind::Empty);
        let mut d = Items::new();
        d.reverse();
        d.truncate(0);
        d.extend(&Items::new());
        assert_eq!(d.kind(), Kind::Empty);
        assert_eq!(std::mem::size_of::<Items>(), 8);
        assert_eq!(std::mem::size_of::<Option<Items>>(), 8);
        assert_eq!(DATA, crate::value::layout::LIST_DATA);
        use crate::value::layout;
        assert_eq!(Kind::Values as u8, layout::KIND_VALUES);
        assert_eq!(Kind::Ints as u8, layout::KIND_INTS);
        assert_eq!(Kind::F64s as u8, layout::KIND_F64S);
        assert_eq!(Kind::Bools as u8, layout::KIND_BOOLS);
        assert_eq!(Kind::Empty as u8, layout::KIND_EMPTY);
        assert_eq!(Kind::Bytes as u8, layout::KIND_BYTES);
        assert_eq!(std::mem::offset_of!(super::Head, count), layout::LIST_COUNT);
        assert_eq!(std::mem::offset_of!(super::Head, len), layout::LIST_LEN);
        assert_eq!(std::mem::offset_of!(super::Head, cap), layout::LIST_CAP);
        assert_eq!(std::mem::offset_of!(super::Head, kind), layout::LIST_KIND);
        // The element sizes machine code scales an index by.
        assert_eq!(Kind::Ints.size(), layout::LIST_WORD_SIZE);
        assert_eq!(Kind::F64s.size(), layout::LIST_WORD_SIZE);
        assert_eq!(Kind::Bools.size(), layout::LIST_BOOL_SIZE);
        assert_eq!(Kind::Values.size(), layout::SIZE);
        assert_eq!(super::EMPTY.kind as u8, layout::KIND_EMPTY);
        assert_eq!((super::EMPTY.len, super::EMPTY.cap), (0, 0));
    }

    #[test]
    fn a_shared_list_is_copied_before_it_changes() {
        for v in [
            Value::Int(1),
            Value::F64(1.0),
            Value::Bool(true),
            Value::text("a"),
        ] {
            let mut a = Items::from(vec![v.clone(), v.clone()]);
            let b = a.clone();
            let at = a.as_ptr();
            a.push(v.clone());
            assert_ne!(a.as_ptr(), at);
            assert_eq!(b.len(), 2);
            assert_eq!(a.len(), 3);
            // Unique now: the next change is in place, unless it must grow.
            let at = a.as_ptr();
            a.set(0, v.clone());
            assert_eq!(a.as_ptr(), at);
            let c = a.clone();
            a.reverse();
            assert_ne!(a.as_ptr(), c.as_ptr());
            let mut d = c.clone();
            let _ = d.take(1);
            assert_eq!(c.len(), 3);
            assert_eq!(c.get(1), Some(v.clone()));
            let mut e = c.clone();
            e.remove(0);
            e.insert(0, v.clone());
            e.truncate(1);
            assert_eq!(c.len(), 3);
            let mut f = c.clone();
            f.extend(&c);
            assert_eq!(f.len(), 6);
            assert_eq!(c.len(), 3);
        }
    }

    #[test]
    fn ready_makes_a_list_of_the_kind_the_only_handle_and_leaves_any_other_as_it_is() {
        let first = [
            (Kind::Ints, Value::Int(1)),
            (Kind::F64s, Value::F64(1.0)),
            (Kind::Bools, Value::Bool(true)),
            (Kind::Values, Value::text("a")),
        ];
        for (kind, v) in first.clone() {
            // A shared list of the kind is copied, with the room a `set` or a `push`
            // of a shared list makes, and the other handle keeps its elements.
            for extra in [0, 1] {
                let mut a = Items::from(vec![v.clone(), v.clone()]);
                let b = a.clone();
                assert!(a.ready(kind, extra));
                assert!(a.is_unique() && b.is_unique());
                assert_ne!(a.as_ptr(), b.as_ptr());
                assert_eq!((a.kind(), a.len(), a.cap()), (kind, 2, 2 + extra));
                assert_eq!(a, b);
                // The only handle of a list with room stays where it is.
                let at = a.as_ptr();
                assert!(a.ready(kind, 0));
                assert_eq!(a.as_ptr(), at);
            }
            // A list of another kind is not changed.
            for (other, _) in first.iter().filter(|o| o.0 != kind) {
                let mut a = Items::from(vec![v.clone()]);
                let at = a.as_ptr();
                assert!(!a.ready(*other, 1));
                assert_eq!((a.as_ptr(), a.kind()), (at, kind));
            }
            // The empty list gets an allocation of a flat kind, as its first `push`
            // makes one, and none of values.
            let mut a = Items::new();
            assert_eq!(a.ready(kind, 1), kind != Kind::Values);
            if kind == Kind::Values {
                assert_eq!(a.kind(), Kind::Empty);
            } else {
                let mut pushed = Items::new();
                pushed.push(v.clone());
                assert_eq!((a.kind(), a.len(), a.cap()), (kind, 0, pushed.cap()));
                assert!(a.is_unique());
                a.push(v.clone());
                assert_eq!(a, pushed);
            }
        }
        assert_eq!(Kind::of_byte(Kind::Bools as u8), Some(Kind::Bools));
        assert_eq!(Kind::of_byte(Kind::Empty as u8), None);
        assert_eq!(Kind::of_byte(Kind::Bytes as u8), None);
    }

    #[test]
    fn into_slice_keeps_the_allocation_of_the_only_handle_and_copies_a_shared_list() {
        let numbers = |n: i64| (0..n).map(Value::Int).collect::<Items>();
        let ints = |n: std::ops::Range<i64>| n.map(Value::Int).collect::<Vec<_>>();
        let (list, cap) = (numbers(100), numbers(100).cap());
        let at = list.as_ptr();
        let list = list.into_slice(10, 90);
        assert_eq!((list.as_ptr(), list.cap()), (at, cap));
        same(&list, &ints(10..90));

        // Two handles: the other one keeps every element.
        let other = list.clone();
        let part = list.into_slice(0, 40);
        assert!(!Items::same_allocation(&part, &other));
        same(&part, &ints(10..50));
        same(&other, &ints(10..90));

        // The whole of a list is the list, shared or not.
        let whole = other.clone().into_slice(0, 80);
        assert!(Items::same_allocation(&whole, &other));

        // Less than a quarter of the allocation gives the rest of it back.
        let short = numbers(100).into_slice(98, 100);
        assert_eq!(short.cap(), 2);
        same(&short, &ints(98..100));
        assert_eq!(numbers(100).into_slice(5, 5).kind(), Kind::Empty);
        assert!(Items::new().into_slice(0, 0).is_empty());
    }

    #[test]
    fn into_slice_drops_each_element_outside_the_range_once() {
        let text = Value::text("kept once by each element");
        for (start, end) in [(0, 6), (2, 8), (3, 5), (7, 8), (4, 4), (0, 8)] {
            let list: Items = (0..8).map(|_| text.clone()).collect();
            let part = list.into_slice(start, end);
            assert_eq!(text.count(), Some(1 + end - start), "{start}..{end}");
            drop(part);
            assert_eq!(text.count(), Some(1), "{start}..{end}");
        }
    }

    #[test]
    fn flat_character_codes_have_one_slot_per_scalar() {
        for s in ["", "a\0z", "éあ🍎", "\u{7f}\u{80}\u{7ff}\u{800}\u{10ffff}"] {
            let items = Items::from_codes(s);
            let expected: Vec<i64> = s.chars().map(|c| c as i64).collect();
            assert_eq!(items.int_slice().unwrap(), expected);
            assert_eq!(items.cap(), expected.len());
        }
    }

    #[test]
    fn take_leaves_unit_in_a_list_of_values_and_keeps_the_word_in_a_flat_list() {
        let mut values = Items::from(vec![Value::text("a"), Value::text("b")]);
        assert_eq!(values.take(1), Value::text("b"));
        assert_eq!(values.as_values().unwrap()[1], Value::Unit);
        values.put(1, Value::text("c"));
        assert_eq!(values.get(1), Some(Value::text("c")));
        let mut ints = Items::from_ints(&[5, 6]);
        assert_eq!(ints.take(0), Value::Int(5));
        assert_eq!(ints.as_ints(), Some(&[5, 6][..]));
        ints.put(0, Value::Int(7));
        assert_eq!(ints.as_ints(), Some(&[7, 6][..]));
        let mut flags = Items::from_bools(&[true]);
        assert_eq!(flags.take(0), Value::Bool(true));
        flags.put(0, Value::Bool(false));
        assert_eq!(flags.as_bools(), Some(&[false][..]));
        let mut floats = Items::from_f64s(&[-0.0]);
        assert_eq!(floats.take(0).as_f64().to_bits(), (-0.0f64).to_bits());
        floats.put(0, Value::F64(2.0));
        assert_eq!(floats.as_f64s(), Some(&[2.0][..]));
    }

    #[test]
    fn a_list_grows_from_empty_to_a_hundred_thousand() {
        let n: i64 = if cfg!(miri) { 2000 } else { 100_000 };
        for make in [
            Value::Int as fn(i64) -> Value,
            |i| Value::F64(i as f64),
            |i| Value::Bool(i % 3 == 0),
            |i| Value::text(&i.to_string()),
        ] {
            let mut items = Items::new();
            for i in 0..n {
                items.push(make(i));
            }
            assert_eq!(items.len(), n as usize);
            for i in [0, 1, n / 2, n - 1] {
                assert_eq!(items.get(i as usize), Some(make(i)));
            }
        }
    }

    #[test]
    fn lists_compare_by_their_elements_whatever_their_kinds() {
        let mut emptied = Items::from_ints(&[1, 2]);
        emptied.truncate(0);
        assert_eq!(emptied, Items::new());
        assert_eq!(Items::new(), emptied);
        let mut removed = Items::from_bools(&[true]);
        removed.remove(0);
        assert_eq!(removed, emptied);
        let values = mixing(|| {
            let mut v = Items::from(vec![Value::text("x")]);
            v.set(0, Value::Int(1));
            v.push(Value::Int(2));
            v
        });
        assert_eq!(values.kind(), Kind::Values);
        let ints = Items::from_ints(&[1, 2]);
        assert_eq!(values, ints);
        assert_eq!(ints, values);
        assert_ne!(ints, Items::from_ints(&[1, 3]));
        assert_ne!(ints, Items::from_ints(&[1]));
        assert_ne!(Items::from_ints(&[1]), Items::from_f64s(&[1.0]));
        let nan = Items::from_f64s(&[f64::NAN]);
        assert_ne!(nan, nan.clone());
        assert_eq!(Items::from_f64s(&[-0.0]), Items::from_f64s(&[0.0]));
        assert_eq!(
            format!("{:?}", Items::from(vec![Value::Int(1), Value::text("a")])),
            "Items([Int(1), Text(\"a\")])"
        );
        assert_eq!(format!("{:?}", ints), "Items([Int(1), Int(2)])");
        assert_eq!(format!("{:?}", Items::new()), "Items([])");
    }

    #[test]
    fn a_flat_list_given_another_tag_becomes_a_list_of_values() {
        mixing(|| {
            let mut a = Items::from_ints(&[1, 2]);
            let b = a.clone();
            a.push(Value::text("x"));
            assert_eq!(a.kind(), Kind::Values);
            assert_eq!(b.kind(), Kind::Ints);
            assert_eq!(a.get(2), Some(Value::text("x")));
            let mut c = Items::from_f64s(&[1.0]);
            c.set(0, Value::Bool(true));
            assert_eq!(c.kind(), Kind::Values);
            let mut d = Items::from_bools(&[true]);
            d.insert(0, Value::Unit);
            assert_eq!(
                d.iter().collect::<Vec<_>>(),
                [Value::Unit, Value::Bool(true)]
            );
            let mut e = Items::from_ints(&[1]);
            e.extend(&Items::from_f64s(&[2.0]));
            assert_eq!(
                e.iter().collect::<Vec<_>>(),
                [Value::Int(1), Value::F64(2.0)]
            );
        });
    }

    #[test]
    fn a_vec_of_one_tag_of_numbers_makes_a_flat_list() {
        assert_eq!(
            Items::from(vec![Value::Int(1), Value::Int(-1)]).kind(),
            Kind::Ints
        );
        assert_eq!(Items::from(vec![Value::F64(1.0)]).kind(), Kind::F64s);
        assert_eq!(Items::from(vec![Value::Bool(false)]).kind(), Kind::Bools);
        assert_eq!(
            Items::from(vec![Value::Int(1), Value::F64(1.0)]).kind(),
            Kind::Values
        );
        assert_eq!(Items::from(vec![Value::Unit]).kind(), Kind::Values);
        // Built from several elements at once, a list may mix tags; it becomes values.
        let collected: Items = [Value::Int(1), Value::Int(2), Value::text("a")]
            .into_iter()
            .collect();
        assert_eq!(collected.kind(), Kind::Values);
        assert_eq!(
            collected.iter().collect::<Vec<_>>(),
            [Value::Int(1), Value::Int(2), Value::text("a")]
        );
        let collected: Items = (0..100).map(|i| Value::F64(i as f64)).collect();
        assert_eq!(collected.kind(), Kind::F64s);
        assert_eq!(collected.get(99), Some(Value::F64(99.0)));
        let collected: Items = std::iter::empty().collect();
        assert_eq!(collected.kind(), Kind::Empty);
        let mut pushed = Items::new();
        pushed.push(Value::F64(0.5));
        assert_eq!(pushed.kind(), Kind::F64s);
        let mut inserted = Items::new();
        inserted.insert(0, Value::Bool(true));
        assert_eq!(inserted.kind(), Kind::Bools);
        let range = Items::try_int_range(0, 5).unwrap();
        assert_eq!(range.as_ints(), Some(&[0, 1, 2, 3, 4][..]));
    }

    #[test]
    fn dropping_frees_every_value_once() {
        let shared = Value::List(Items::from(vec![Value::text("inner")]));
        let Value::List(inner) = &shared else {
            unreachable!()
        };
        let probe = inner.clone();
        let outer = Items::from(vec![shared.clone(), shared.clone(), Value::text("t")]);
        let copy = outer.clone();
        drop(outer);
        drop(shared);
        assert_eq!(copy.len(), 3);
        drop(copy);
        // Only `probe` holds the inner list now.
        assert_eq!(probe.kind(), Kind::Values);
        assert!(probe.is_unique());
    }

    #[test]
    fn release_each_moves_out_the_values_of_the_last_handle_once_in_order() {
        let t = Value::text("held");
        for len in 0..6 {
            let list: Items = (0..len).map(|_| t.clone()).collect();
            let copy = list.clone();
            list.release_each(|_| panic!("not the last handle"));
            let mut seen = 0;
            copy.release_each(|v| {
                assert_eq!(v, t);
                seen += 1;
                assert_eq!(t.count(), Some(2 + len - seen), "dropped before its turn");
            });
            assert_eq!(seen, len);
            assert_eq!(t.count(), Some(1));
        }
        // A flat list and the empty list have no values to pass.
        Items::from_ints(&[1, 2]).release_each(|_| panic!("a flat list"));
        Items::new().release_each(|_| panic!("the empty list"));
        // When `each` panics, the values not yet passed are dropped.
        let list: Items = (0..4).map(|_| t.clone()).collect();
        let made = std::panic::catch_unwind(|| {
            let mut n = 0;
            list.release_each(|_| {
                n += 1;
                if n == 2 {
                    panic!("stop");
                }
            })
        });
        assert!(made.is_err());
        assert_eq!(t.count(), Some(1));
    }

    #[test]
    fn a_deep_list_of_lists_drops_without_deep_recursion() {
        let n = if cfg!(miri) { 1000 } else { 200_000 };
        let mut v = Value::List(Items::new());
        for i in 0..n {
            v = Value::List(Items::from(vec![v, Value::Int(i)]));
        }
        drop(v);
    }

    #[test]
    fn a_partial_read_keeps_only_the_written_prefix() {
        for (len, used) in [(0, 0), (1, 0), (3, 3), (64, 2)] {
            let mut out = super::Bytes::read_prefix(len, |buf| {
                assert_eq!(buf, vec![0; len]);
                buf.fill(42);
                Ok(used)
            })
            .unwrap();
            let mut want = vec![42; used];
            assert_eq!(out.as_slice(), want);
            out.extend_from_slice(b"abc");
            want.extend_from_slice(b"abc");
            assert_eq!(out.as_slice(), want);
        }
        let error = super::Bytes::read_prefix(8, |buf| {
            buf[0] = 1;
            Err(std::io::ErrorKind::Other.into())
        });
        assert!(error.is_err());
    }

    #[test]
    fn byte_parts_grow_once_and_can_read_the_old_allocation() {
        let mut bytes = Bytes::new();
        bytes.extend_parts([b"", b""], b"");
        assert_eq!(bytes.capacity(), 0);
        bytes.extend_parts([b"ab", b"", b"cd"], b"|");
        let held = bytes.clone();
        let old = held.as_slice();
        bytes.extend_parts([&old[2..4], old, &old[..2]], &old[4..]);
        assert_eq!(held.as_slice(), b"abcd|");
        assert_eq!(bytes.as_slice(), b"abcd|cdabcd|ab|");
        let mut filled = Bytes::with_capacity(4);
        filled.extend_parts([b"a", b"bc"], b"d");
        assert_eq!(filled.as_slice(), b"abcd");
        filled.extend_parts([b"", b"ef", b""], b"");
        assert_eq!(filled.as_slice(), b"abcdef");
    }

    #[test]
    fn byte_parts_of_every_short_length_are_copied_whole() {
        let source: Vec<u8> = (1..=40).collect();
        for len in 0..=source.len() {
            let part = &source[source.len() - len..];
            let mut bytes = Bytes::new();
            bytes.extend_parts([part, b"-", part], part);
            assert_eq!(bytes.as_slice(), [part, b"-", part, part].concat());
            bytes.extend_from_slice(part);
            assert_eq!(bytes.as_slice(), [part, b"-", part, part, part].concat());
        }
    }

    /// Every operation of `Bytes`, against a `Vec<u8>`, with copies kept and dropped
    /// along the way: a value that another handle shares is copied before it changes, and
    /// one with one handle changes in place. Miri runs this.
    #[test]
    fn every_operation_on_bytes_matches_a_vec_of_bytes() {
        let mut rng = Rng(11);
        let steps = if cfg!(miri) { 300 } else { 5000 };
        let mut b = Bytes::new();
        let mut model: Vec<u8> = Vec::new();
        let mut kept: Vec<(Bytes, Vec<u8>)> = Vec::new();
        for _ in 0..steps {
            match rng.below(8) {
                0 | 1 => {
                    let x = rng.below(256) as u8;
                    let before = b.as_ptr();
                    let unique = b.count() == 1 && !b.is_empty() && b.len() < b.capacity();
                    b.push(x);
                    model.push(x);
                    if unique {
                        assert_eq!(b.as_ptr(), before, "a push with room stays in place");
                    }
                }
                2 => {
                    let n = rng.below(20);
                    let part: Vec<u8> = (0..n).map(|_| rng.below(256) as u8).collect();
                    b.extend_from_slice(&part);
                    model.extend_from_slice(&part);
                }
                3 => {
                    let other = b.clone();
                    b.extend(&other);
                    let copy = model.clone();
                    model.extend_from_slice(&copy);
                    if model.len() > 4000 {
                        b = b.slice(0, 100.min(b.len()));
                        model.truncate(100);
                    }
                }
                4 if !model.is_empty() => {
                    let i = rng.below(model.len());
                    let x = rng.below(256) as u8;
                    b.set(i, x);
                    model[i] = x;
                }
                5 => kept.push((b.clone(), model.clone())),
                6 if !kept.is_empty() => {
                    let i = rng.below(kept.len());
                    kept.swap_remove(i);
                }
                _ => {
                    let start = rng.below(model.len() + 1);
                    let end = start + rng.below(model.len() - start + 1);
                    let s = b.slice(start, end);
                    assert_eq!(s.as_slice(), &model[start..end]);
                }
            }
            assert_eq!(b.as_slice(), &model[..]);
            assert_eq!(b.len(), model.len());
            for (k, m) in &kept {
                assert_eq!(k.as_slice(), &m[..], "a kept copy did not change");
            }
        }
        assert_eq!(Bytes::from_slice(&model), b);
        assert_eq!(Bytes::new(), Bytes::from_slice(&[]));
        assert_eq!(Bytes::with_capacity(0).as_slice(), &[] as &[u8]);
        let mut grown = Bytes::with_capacity(3);
        grown.extend_from_slice(b"abcdef");
        assert_eq!(grown.as_slice(), b"abcdef");
    }

    #[test]
    fn bytes_shared_across_threads_keep_their_contents() {
        let b = Bytes::from_slice(&[1, 2, 3, 250]);
        let handles: Vec<_> = (0..4)
            .map(|i| {
                let mut t = b.clone();
                std::thread::spawn(move || {
                    t.push(i);
                    t.as_slice().iter().map(|&x| x as u64).sum::<u64>()
                })
            })
            .collect();
        for (i, h) in handles.into_iter().enumerate() {
            assert_eq!(h.join().unwrap(), 256 + i as u64);
        }
        assert_eq!(b.as_slice(), [1, 2, 3, 250]);
        assert_eq!(b.count(), 1);
    }

    /// Checks that `sort_ints` gives `words` as the comparison sort does, in each order,
    /// with a buffer and without one, and that the radix sort alone does too, whatever
    /// `radix_costs_less` says of the length.
    fn sorts_as_by_comparison(words: &[i64], what: &str) {
        for unsigned in [false, true] {
            let mut want = words.to_vec();
            super::compare_sort(&mut want, unsigned);
            let mut got = words.to_vec();
            super::sort_ints(&mut got, unsigned);
            assert_eq!(got, want, "{what}, unsigned {unsigned}");
            let mut got = words.to_vec();
            super::sort_ints_with(&mut got, unsigned, |_| None);
            assert_eq!(got, want, "{what}, unsigned {unsigned}, no buffer");
            let mut got = words.to_vec();
            let base = super::smallest(&got, unsigned);
            let differ = super::differing_bits(&got, base);
            let mut buf = vec![0; got.len()];
            super::radix_sort(&mut got, &mut buf, base, differ);
            assert_eq!(got, want, "{what}, unsigned {unsigned}, by radix");
            if super::passes(differ) == 1 {
                let mut got = words.to_vec();
                super::counting_sort(&mut got, base, differ);
                assert_eq!(got, want, "{what}, unsigned {unsigned}, by counting");
            }
        }
    }

    /// The lengths at the ends of the comparison sort's range and one long list (a
    /// shorter one under Miri).
    fn sort_lengths() -> [usize; 7] {
        [
            0,
            1,
            2,
            255,
            256,
            257,
            if cfg!(miri) { 257 } else { 100_000 },
        ]
    }

    #[test]
    fn integers_of_each_shape_sort_as_the_comparison_sort_at_each_length() {
        // The range of each integer type as the words of a flat list hold it. A `U64`
        // is held as its bits, so its range is that of `I64` sorted unsigned.
        let ranges: [(&str, i64, i64); 4] = [
            ("I64 and U64", i64::MIN, i64::MAX),
            ("I32", i32::MIN as i64, i32::MAX as i64),
            ("U8", 0, u8::MAX as i64),
            ("U32", 0, u32::MAX as i64),
        ];
        let mut rng = Rng(0x50F7);
        // Miri runs one range: the code is the same for each.
        let ranges = &ranges[..if cfg!(miri) { 1 } else { 4 }];
        for n in sort_lengths() {
            for &(kind, low, high) in ranges {
                let width = (high as i128 - low as i128 + 1) as u128;
                let any =
                    |rng: &mut Rng| (low as i128 + (rng.next() as u128 % width) as i128) as i64;
                let random: Vec<i64> = (0..n).map(|_| any(&mut rng)).collect();
                sorts_as_by_comparison(&random, &format!("{n} random {kind}"));
                let mut ascending = random.clone();
                ascending.sort_unstable();
                sorts_as_by_comparison(&ascending, &format!("{n} ascending {kind}"));
                ascending.reverse();
                sorts_as_by_comparison(&ascending, &format!("{n} descending {kind}"));
                // In order but for the last word, so the sort by digits runs.
                ascending.reverse();
                if let Some(last) = ascending.last_mut() {
                    *last = low;
                }
                sorts_as_by_comparison(&ascending, &format!("{n} nearly ascending {kind}"));
                sorts_as_by_comparison(&vec![high; n], &format!("{n} equal {kind}"));
                let ends: Vec<i64> = (0..n)
                    .map(|i| match i % 4 {
                        0 => low,
                        1 => high,
                        _ => any(&mut rng),
                    })
                    .collect();
                sorts_as_by_comparison(&ends, &format!("{n} with the ends of {kind}"));
                let both: Vec<i64> = (0..n)
                    .map(|i| if i % 3 == 0 { high } else { low })
                    .collect();
                sorts_as_by_comparison(&both, &format!("{n} of the two ends of {kind}"));
            }
            let negative: Vec<i64> = (0..n).map(|_| -1 - (rng.next() >> 1) as i64).collect();
            sorts_as_by_comparison(&negative, &format!("{n} negative"));
            let near_zero: Vec<i64> = (0..n).map(|_| rng.below(201) as i64 - 100).collect();
            sorts_as_by_comparison(&near_zero, &format!("{n} from -100 to 100"));
            let one_high_digit: Vec<i64> = (0..n).map(|_| (rng.below(256) as i64) << 40).collect();
            sorts_as_by_comparison(
                &one_high_digit,
                &format!("{n} that differ in one high digit"),
            );
            let apart: Vec<i64> = (0..n)
                .map(|_| (rng.below(256) as i64) << 48 | rng.below(256) as i64)
                .collect();
            sorts_as_by_comparison(&apart, &format!("{n} that differ in two digits apart"));
        }
    }

    #[test]
    fn random_integers_sort_as_the_comparison_sort_for_2000_seeds() {
        for seed in 1..=if cfg!(miri) { 4 } else { 2000u64 } {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let n = rng.below(if cfg!(miri) { 400 } else { 700 });
            // Keys that differ in some of the eight digits, around any number.
            let mut mask = 0u64;
            for digit in 0..8 {
                if rng.below(2) == 0 {
                    mask |= 0xFF << (8 * digit);
                }
            }
            let around = match rng.below(4) {
                0 => 0,
                1 => i64::MIN,
                2 => i64::MAX,
                _ => rng.next() as i64,
            };
            let words: Vec<i64> = (0..n)
                .map(|_| around.wrapping_add((rng.next() & mask) as i64))
                .collect();
            sorts_as_by_comparison(&words, &format!("seed {seed}"));
        }
    }

    #[test]
    fn a_buffer_the_machine_cannot_give_is_none_and_the_sort_then_sorts_in_place() {
        assert!(super::buffer(usize::MAX).is_none());
        assert!(super::buffer(1 << 60).is_none());
        assert_eq!(super::buffer(3), Some(vec![0, 0, 0]));
        let mut rng = Rng(7);
        // Words that differ in three digits, which 1,000 words are sorted by radix for.
        let words: Vec<i64> = (0..1000).map(|_| rng.next() as i64 >> 44).collect();
        let mut asked = None;
        let mut got = words.clone();
        super::sort_ints_with(&mut got, false, |n| {
            asked = Some(n);
            None
        });
        assert_eq!(asked, Some(1000), "the radix sort was not tried");
        let mut want = words;
        want.sort_unstable();
        assert_eq!(got, want);
    }

    #[test]
    fn the_radix_sort_is_taken_for_fewer_passes_on_a_shorter_slice() {
        let radix = |n: usize, passes: u32| {
            super::digits_cost(n, passes) < super::compare_cost(n, usize::MAX)
        };
        assert!(radix(256, 2));
        assert!(!radix(256, 3));
        assert!(radix(4096, 5));
        assert!(!radix(4096, 6));
        assert!(radix(1 << 20, 8));
        assert!(radix(usize::MAX, 8));
        // Few distinct values cost the comparison sort less than 8 passes.
        assert!(super::compare_cost(1 << 20, 4) < super::digits_cost(1 << 20, 8));
        assert!(super::compare_cost(1 << 20, 256) < super::digits_cost(1 << 20, 8));
        assert!(super::compare_cost(1 << 20, 256) > super::digits_cost(1 << 20, 2));
    }

    #[test]
    fn a_sample_counts_the_distinct_values_and_the_digits_of_a_slice() {
        let mut rng = Rng(0xD157);
        // Miri runs the two shortest.
        let lengths = [256usize, 1000, 4096, 100_000];
        for n in &lengths[..if cfg!(miri) { 2 } else { 4 }] {
            let n = *n;
            for values in [1usize, 2, 4, 16] {
                let from: Vec<i64> = (0..values).map(|_| rng.next() as i64).collect();
                let words: Vec<i64> = (0..n).map(|_| from[rng.below(values)]).collect();
                let s = super::Sample::of(&words, false);
                // Up to half of the smallest sample, 8 words, the estimate is the
                // values seen. Past it, it is rough: 16 values are taken for 64 at most.
                let most = if values <= 4 { values } else { 64 };
                assert!(s.distinct <= most, "{n} words of {values} values");
                assert!(
                    values == 1 || s.distinct >= 2,
                    "{n} words of {values} values"
                );
            }
            let words: Vec<i64> = (0..n as i64).map(|i| i.wrapping_mul(0x9E37_79B9)).collect();
            assert_eq!(super::Sample::of(&words, false).distinct, usize::MAX);
            let words: Vec<i64> = (0..n).map(|_| 1000 + rng.below(200) as i64).collect();
            assert_eq!(super::Sample::of(&words, false).passes, 1);
            assert_eq!(super::Sample::of(&vec![7; n], true).passes, 0);
        }
    }

    #[test]
    fn few_distinct_values_in_many_digits_are_sorted_without_the_buffer() {
        let mut rng = Rng(0xFE3);
        let from = [i64::MIN, -1, 0, i64::MAX];
        let n = if cfg!(miri) { 600 } else { 50_000 };
        let words: Vec<i64> = (0..n).map(|_| from[rng.below(4)]).collect();
        let mut got = words.clone();
        super::sort_ints_with(&mut got, false, |_| panic!("the radix sort was taken"));
        let mut want = words;
        want.sort_unstable();
        assert_eq!(got, want);
    }

    /// The instructions this process has run, by the system's count.
    #[cfg(target_os = "macos")]
    fn instructions() -> u64 {
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: `proc_pid_rusage` with `RUSAGE_INFO_V4` writes a `rusage_info_v4` to
        // the buffer, which is one, and reads nothing else.
        let status = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V4,
                info.as_mut_ptr().cast(),
            )
        };
        assert_eq!(status, 0, "proc_pid_rusage failed");
        // SAFETY: the buffer was zeroed, a valid value of every field, and then written.
        unsafe { info.assume_init() }.ri_instructions
    }

    /// The instructions for each word that the comparison sort, the sort by digits (the
    /// counting sort for one digit, the radix sort for more), and `sort_ints` take to
    /// sort `lists`, which have the same length. Checks that the three agree.
    #[cfg(target_os = "macos")]
    fn costs(lists: &[Vec<i64>]) -> (u64, u64, u64) {
        let mut by_compare = lists.to_vec();
        let mut by_digits = lists.to_vec();
        let mut chosen = lists.to_vec();
        let mut bufs: Vec<Option<Vec<i64>>> = Vec::new();
        bufs.resize_with(lists.len(), || None);
        let start = instructions();
        for words in &mut by_compare {
            super::compare_sort(words, false);
        }
        let compared = instructions() - start;
        let start = instructions();
        for (words, kept) in by_digits.iter_mut().zip(&mut bufs) {
            let base = super::smallest(words, false);
            let differ = super::differing_bits(words, base);
            if super::passes(differ) == 1 {
                super::counting_sort(words, base, differ);
            } else {
                let mut buf = super::buffer(words.len()).unwrap();
                super::radix_sort(words, &mut buf, base, differ);
                *kept = Some(buf);
            }
        }
        let by_digit = instructions() - start;
        let start = instructions();
        for words in &mut chosen {
            super::sort_ints(words, false);
        }
        let took = instructions() - start;
        assert_eq!(by_compare, by_digits);
        assert_eq!(by_compare, chosen);
        let words = lists.iter().map(|l| l.len() as u64).sum::<u64>().max(1);
        (compared / words, by_digit / words, took / words)
    }

    /// Prints the instructions for each word of the comparison sort, of the sort by
    /// digits, and of `sort_ints`, and fails where `sort_ints` costs over a tenth more
    /// than the comparison sort: for random words, by length and by the number of
    /// digits in which the keys differ, and for lists of few distinct values that
    /// differ in every digit, which the comparison sort sorts in few passes.
    /// `radix_costs_less` was written from this table. Run it alone, since the count is
    /// the whole process's:
    /// `cargo test --release --lib items::tests::the_cost_of_each_sort -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore = "prints a table of instruction counts"]
    #[cfg(target_os = "macos")]
    fn the_cost_of_each_sort_by_length_and_passes() {
        let mut rng = Rng(0x5EED);
        let mut worse = Vec::new();
        println!("length passes compare digits sort_ints (instructions for each word)");
        let lengths = [
            256usize,
            300,
            362,
            512,
            724,
            1024,
            1448,
            2048,
            2896,
            4096,
            8192,
            16384,
            65536,
            1 << 18,
            1 << 20,
        ];
        for n in lengths {
            let rounds = ((1usize << 21) / n).max(1);
            for digits in 1..=8u32 {
                let mask = u64::MAX >> (64 - 8 * digits);
                let lists: Vec<Vec<i64>> = (0..rounds)
                    .map(|_| {
                        (0..n)
                            .map(|_| ((rng.next() & mask) as i64).wrapping_sub(77))
                            .collect()
                    })
                    .collect();
                let (compared, by_digit, took) = costs(&lists);
                println!("{n:>7} {digits} {compared:>6} {by_digit:>6} {took:>6}");
                if took * 10 > compared * 11 {
                    worse.push((format!("{n} words of {digits} digits"), compared, took));
                }
            }
        }
        println!("length distinct compare digits sort_ints (instructions for each word)");
        for n in [256usize, 1024, 4096, 65536, 1_000_000] {
            let rounds = ((1usize << 21) / n).max(1);
            // 0 stands for the four values `I64::MIN`, -1, 0, and `I64::MAX`.
            for distinct in [0usize, 2, 4, 16, 64, 256, 1024, 4096, 65536] {
                if distinct > n {
                    continue;
                }
                let values: Vec<i64> = match distinct {
                    0 => vec![i64::MIN, -1, 0, i64::MAX],
                    // Values that differ in their high and their low bytes.
                    _ => (0..distinct).map(|_| rng.next() as i64).collect(),
                };
                let lists: Vec<Vec<i64>> = (0..rounds)
                    .map(|_| (0..n).map(|_| values[rng.below(values.len())]).collect())
                    .collect();
                let (compared, by_digit, took) = costs(&lists);
                println!("{n:>7} {distinct:>5} {compared:>6} {by_digit:>6} {took:>6}");
                if took * 10 > compared * 11 {
                    worse.push((format!("{n} words of {distinct} values"), compared, took));
                }
            }
        }
        assert!(
            worse.is_empty(),
            "sort_ints costs more than the comparison sort: {worse:?}"
        );
    }

    #[test]
    fn shared_across_threads() {
        let ints = Items::try_int_range(0, 1000).unwrap();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let t = ints.clone();
                std::thread::spawn(move || t.iter().map(|v| v.as_int()).sum::<i64>())
            })
            .collect();
        for h in handles {
            assert_eq!(h.join().unwrap(), 499500);
        }
    }

    #[test]
    fn fallible_f64_and_int_builders_and_unique_mut_respect_sharing() {
        assert_eq!(
            Items::try_f64s_zeroed(0).unwrap().f64_slice(),
            Some(&[][..])
        );
        assert!(Items::try_f64s_zeroed(usize::MAX).is_none());
        let mut z = Items::try_f64s_zeroed(4).unwrap();
        assert_eq!(z.f64_slice(), Some(&[0.0, 0.0, 0.0, 0.0][..]));
        z.try_f64s_mut().unwrap()[2] = 3.5;
        assert_eq!(z.f64_slice(), Some(&[0.0, 0.0, 3.5, 0.0][..]));
        let shared = z.clone();
        assert!(z.try_f64s_mut().is_none());
        drop(shared);
        assert!(z.try_f64s_mut().is_some());

        let init = Items::try_f64s_init(3, |dst| {
            for (i, slot) in dst.iter_mut().enumerate() {
                slot.write((i + 1) as f64 * 2.0);
            }
        })
        .unwrap();
        assert_eq!(init.f64_slice(), Some(&[2.0, 4.0, 6.0][..]));

        let ints = Items::try_from_ints(&[2, 3, 4]).unwrap();
        assert_eq!(ints.int_slice(), Some(&[2, 3, 4][..]));
        assert_eq!(
            Items::try_from_ints(&[]).unwrap().int_slice(),
            Some(&[][..])
        );
    }
}
