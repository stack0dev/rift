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
use std::sync::atomic::{self, AtomicUsize, Ordering};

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
        debug_assert!(self.is_unique());
        let kind = self.kind();
        let cap = self.cap();
        let new_cap = need.max(cap.saturating_mul(2)).max(MIN_CAP);
        let (Some(old), Some(new)) = (layout(kind, cap), layout(kind, new_cap)) else {
            capacity_overflow();
        };
        // SAFETY: the allocation was made with `old` (its capacity is `cap`), the new size
        // is not zero and is at most `isize::MAX` rounded to the alignment, as
        // `Layout::from_size_align` checked. The header and elements move with the bytes;
        // no reference to them lives.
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

    /// Makes this the only handle of an allocation with room for `extra` more bytes.
    fn reserve(&mut self, extra: usize) {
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
        if bytes.is_empty() {
            return;
        }
        self.reserve(bytes.len());
        let len = self.0.len();
        // SAFETY: `reserve` made the handle unique with room for `bytes.len()` more bytes
        // after the first `len`; `bytes` cannot be inside this allocation, which no other
        // handle reads. The length counts the bytes after they are written.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), self.0.data().add(len), bytes.len());
            self.0.set_len(len + bytes.len());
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
            items.reserve(1);
            let len = items.len();
            // SAFETY: `reserve` left the handle unique with room for one more element,
            // and the kind holds `v`.
            unsafe {
                items.write(len, v);
                items.set_len(len + 1);
            }
        }
        items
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
        // Relaxed is enough to add a reference, as in `Arc::clone`.
        let old = self.head().count.fetch_add(1, Ordering::Relaxed);
        if old > isize::MAX as usize {
            // Wrapping the count would free memory still in use.
            std::process::abort();
        }
        Items { ptr: self.ptr }
    }
}

impl Drop for Items {
    #[inline(never)]
    fn drop(&mut self) {
        if self.kind() == Kind::Empty {
            return;
        }
        if self.head().count.fetch_sub(1, Ordering::Release) != 1 {
            return;
        }
        if self.kind() == Kind::Values {
            // SAFETY: this was the last handle, and it is not used after `drop`.
            crate::value::drop_contents(|below| unsafe { self.free_each(|v| below.drop(v)) });
        } else {
            // SAFETY: as above; a flat list holds no values for `free_each` to move out.
            unsafe { self.free_each(drop) };
        }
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
        if this.head().count.fetch_sub(1, Ordering::Release) != 1 {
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
        atomic::fence(Ordering::Acquire);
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
            match rng.below(13) {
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
}
