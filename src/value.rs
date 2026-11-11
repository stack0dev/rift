//! Run-time values.
//!
//! Memory is reference counted. That is complete for the current language: heap values
//! never change after they are built (a list or map changes in place only when nothing
//! else refers to it), and there are no closures or references, so a value can never
//! point back to itself. Mutable heap objects or closures will need a tracing collector;
//! see docs/plan.md.

use std::mem::ManuallyDrop;
use std::ops::Deref;
use std::sync::Arc;

pub use crate::items::Items;
use crate::items::View;
use crate::thin::{Fill, Grow, Thin};

/// The values inside a record or variant.
///
/// Dropping a deeply nested value with the default destructor recurses once per level
/// and can overflow the Rust stack (a list of 300,000 links, for example). `Fields`
/// releases nested values with a work list instead, so dropping uses bounded stack.
///
/// The handle is in a `ManuallyDrop` because `Fields`' own `drop` gives it up (with
/// `Thin::release_with`), so that one atomic subtraction decides whether this drop frees
/// the values. `ManuallyDrop` does not change the layout.
#[derive(Clone)]
pub struct Fields(ManuallyDrop<Thin<Value>>);

impl std::fmt::Debug for Fields {
    /// `Fields([..])`, as when the handle was not in a `ManuallyDrop`: tests and traces
    /// compare this text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Fields").field(&&**self).finish()
    }
}

impl Deref for Fields {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        self.0.as_slice()
    }
}

impl Fields {
    /// The values in one allocation, from an iterator that knows its length, such as a
    /// drain of the interpreter's stack.
    pub fn from_exact<I>(values: I) -> Fields
    where
        I: IntoIterator<Item = Value>,
        I::IntoIter: ExactSizeIterator,
    {
        Fields(ManuallyDrop::new(Thin::new(false, values)))
    }

    /// Gives up this reference. When it was the last, returns it again as the only one,
    /// so the caller can move the values out before they are freed; else `None`.
    fn release(self) -> Option<Fields> {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped, so `Fields::drop` does not run for it, and its
        // handle is taken once here and not used again.
        let thin = unsafe { ManuallyDrop::take(&mut this.0) };
        thin.release().map(|t| Fields(ManuallyDrop::new(t)))
    }

    /// Whether both are the same allocation, so one was cloned from the other.
    pub fn same_allocation(&self, other: &Fields) -> bool {
        Thin::ptr_eq(&self.0, &other.0)
    }

    /// The values to change in place, when nothing else refers to them.
    pub fn get_mut(&mut self) -> Option<&mut [Value]> {
        self.0.get_mut()
    }

    /// The address of the allocation (`layout::THIN_*`).
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    /// The reference count. Another thread can change it right after the load.
    pub fn count(&self) -> usize {
        self.0.count()
    }
}

impl From<Vec<Value>> for Fields {
    fn from(values: Vec<Value>) -> Fields {
        Fields::from_exact(values)
    }
}

impl PartialEq for Fields {
    /// Compares the values even when both are the same allocation: a NaN field is not
    /// equal to itself.
    fn eq(&self, other: &Fields) -> bool {
        **self == **other
    }
}

/// A text value: its bytes, and whether every character is ASCII, so character
/// positions are byte positions. One allocation, behind a one-word pointer.
#[derive(Clone)]
pub struct Text(Thin<u8>);

/// Writes the parts of a new text, in order (`Text::build`). It takes only `&str`, so
/// the bytes it writes are UTF-8.
pub struct TextFill<'a, 'b>(&'a mut Fill<'b, u8>);

impl TextFill<'_, '_> {
    /// Writes `s` after the parts already written. Panics when it does not fit in the
    /// length the text was made with.
    #[inline]
    pub fn push(&mut self, s: &str) {
        self.0.push(s.as_bytes());
    }
}

impl Text {
    /// A copy of `s`, in one allocation.
    #[inline]
    pub fn new(s: &str, ascii: bool) -> Text {
        debug_assert_eq!(ascii, s.is_ascii());
        Text(Thin::from_slice(ascii, s.as_bytes()))
    }

    /// The text of `len` bytes that `write` writes with `TextFill::push`, in one
    /// allocation. `ascii` is whether every part is ASCII. Panics unless `write` writes
    /// exactly `len` bytes.
    #[inline]
    pub fn build(len: usize, ascii: bool, write: impl FnOnce(&mut TextFill<'_, '_>)) -> Text {
        let text = Text(Thin::from_slices(ascii, len, |fill| {
            write(&mut TextFill(fill))
        }));
        debug_assert_eq!(ascii, text.as_str().is_ascii());
        text
    }

    /// `s` with its ASCII letters in capitals, or in small letters when `upper` is false,
    /// in one allocation. Other characters are unchanged.
    pub fn ascii_case(s: &str, upper: bool) -> Text {
        let mut bytes = Thin::from_slice(s.is_ascii(), s.as_bytes());
        let b = bytes.get_mut().expect("a new array has one reference");
        // Changing ASCII letters leaves every other byte as it was, so the bytes stay UTF-8.
        if upper {
            b.make_ascii_uppercase();
        } else {
            b.make_ascii_lowercase();
        }
        Text(bytes)
    }

    /// `a` followed by `b`, in one allocation.
    #[inline]
    pub fn concat(a: &Text, b: &Text) -> Text {
        let (x, y) = (a.as_str(), b.as_str());
        // A text is valid UTF-8, so both are ASCII exactly when the whole is.
        Text::build(x.len() + y.len(), a.ascii() && b.ascii(), |fill| {
            fill.push(x);
            fill.push(y);
        })
    }

    pub fn as_str(&self) -> &str {
        // SAFETY: a `Text` is only built from a `&str`, so its bytes are UTF-8.
        unsafe { std::str::from_utf8_unchecked(self.0.as_slice()) }
    }

    pub fn ascii(&self) -> bool {
        self.0.flag()
    }

    /// The address of the allocation (`layout::THIN_*`).
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    /// The reference count. Another thread can change it right after the load.
    pub fn count(&self) -> usize {
        self.0.count()
    }
}

/// Writes a new text whose length is not known first, part by part, into the text's own
/// allocation, which grows as needed (`thin::Grow`). It takes only `&str`, so the bytes
/// it writes are UTF-8.
pub struct TextGrow(Grow);

impl TextGrow {
    /// A text with room for `cap` bytes, empty so far.
    pub fn new(cap: usize) -> TextGrow {
        TextGrow(Grow::new(cap))
    }

    /// Writes `s` after the parts already written.
    #[inline]
    pub fn push(&mut self, s: &str) {
        self.0.push(s.as_bytes());
    }

    /// The text written. `ascii` is whether every part is ASCII.
    pub fn finish(self, ascii: bool) -> Text {
        let text = Text(self.0.finish(ascii));
        debug_assert_eq!(ascii, text.as_str().is_ascii());
        text
    }
}

impl std::fmt::Write for TextGrow {
    #[inline]
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.push(s);
        Ok(())
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Text) -> bool {
        Thin::ptr_eq(&self.0, &other.0) || self.as_str() == other.as_str()
    }
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

/// A map key: a `Bool`, an integer, or a `Text`. The checker allows no other key types.
#[derive(Clone, Debug)]
pub struct Key(pub Value);

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        self.0 == other.0
    }
}

impl Eq for Key {}

impl std::hash::Hash for Key {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        match &self.0 {
            Value::Bool(b) => b.hash(h),
            Value::Int(i) => i.hash(h),
            Value::Text(t) => t.as_str().hash(h),
            other => panic!("{other:?} is not a map key; the checker should prevent this"),
        }
    }
}

impl Key {
    /// Whether `v` can be a key. Used for values from outside the program, like traces.
    pub fn allowed(v: &Value) -> bool {
        matches!(v, Value::Bool(_) | Value::Int(_) | Value::Text(_))
    }
}

/// A map's entries in insertion order. Removed entries leave a gap until there are more
/// gaps than entries, so removal does not shift the rest.
#[derive(Clone, Debug, Default)]
pub struct MapData {
    entries: Vec<Option<(Key, Value)>>,
    index: std::collections::HashMap<Key, usize>,
}

impl MapData {
    pub fn len(&self) -> usize {
        self.index.len()
    }

    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    pub fn get(&self, key: &Key) -> Option<&Value> {
        let &i = self.index.get(key)?;
        self.entries[i].as_ref().map(|(_, v)| v)
    }

    /// The value for `key`, to change in place.
    pub fn value_mut(&mut self, key: &Key) -> Option<&mut Value> {
        let &i = self.index.get(key)?;
        self.entries[i].as_mut().map(|(_, v)| v)
    }

    /// Sets the value for `key`. A new key goes at the end; an existing key keeps its place.
    pub fn insert(&mut self, key: Key, value: Value) {
        match self.index.get(&key) {
            Some(&i) => {
                if let Some((_, v)) = &mut self.entries[i] {
                    *v = value;
                }
            }
            None => {
                self.index.insert(key.clone(), self.entries.len());
                self.entries.push(Some((key, value)));
            }
        }
    }

    pub fn remove(&mut self, key: &Key) {
        let Some(i) = self.index.remove(key) else {
            return;
        };
        self.entries[i] = None;
        if self.entries.len() > 2 * self.index.len() + 8 {
            self.entries.retain(Option::is_some);
            for (i, e) in self.entries.iter().enumerate() {
                if let Some((k, _)) = e {
                    *self.index.get_mut(k).expect("every entry is in the index") = i;
                }
            }
        }
    }

    /// The entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&Value, &Value)> {
        self.entries.iter().flatten().map(|(k, v)| (&k.0, v))
    }
}

impl PartialEq for MapData {
    /// Two maps are equal when they have the same keys with equal values, in any order.
    fn eq(&self, other: &MapData) -> bool {
        self.len() == other.len()
            && self
                .entries
                .iter()
                .flatten()
                .all(|(k, v)| other.get(k) == Some(v))
    }
}

/// A map value. Like a list, it cannot change once built, but a function that holds the
/// only reference can change it in place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Map(Arc<MapData>);

impl Deref for Map {
    type Target = MapData;

    fn deref(&self) -> &MapData {
        &self.0
    }
}

impl Map {
    /// The map to change: this one, if this is the only reference, or a copy.
    pub fn make_mut(&mut self) -> &mut MapData {
        Arc::make_mut(&mut self.0)
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        if let Some(data) = Arc::get_mut(&mut self.0) {
            let mut work = Vec::new();
            take_map_children(data, &mut work);
            release(work);
        }
    }
}

/// Gives up the containers among a map's values with `release_child`, leaving `Unit` in
/// their place. Keys are never containers.
fn take_map_children(data: &mut MapData, work: &mut Vec<Value>) {
    for (_, v) in data.entries.iter_mut().flatten() {
        if is_container(v) {
            release_child(std::mem::replace(v, Value::Unit), work);
        }
    }
}

fn is_container(v: &Value) -> bool {
    matches!(
        v,
        Value::Record(_)
            | Value::Variant(_, Some(_))
            | Value::List(_)
            | Value::Map(_)
            | Value::Func(_)
    )
}

/// What a function value runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Callee {
    /// A named function, which may be a prelude function.
    Named(u32),
    /// Function value `index` written inside definition `owner`.
    Lambda { owner: u32, index: u32 },
}

#[derive(Debug)]
pub struct FuncData {
    pub callee: Callee,
    /// The enclosing constants the body reads, copied when the value was created.
    pub captures: Vec<Value>,
}

/// A function value. A closure can only capture values that existed before it, and
/// values never change, so function values cannot form a cycle.
#[derive(Clone, Debug)]
pub struct Func(pub Arc<FuncData>);

impl Func {
    pub fn new(callee: Callee, captures: Vec<Value>) -> Func {
        Func(Arc::new(FuncData { callee, captures }))
    }
}

impl Drop for Func {
    fn drop(&mut self) {
        if let Some(data) = Arc::get_mut(&mut self.0) {
            let mut work = Vec::new();
            take_children(&mut data.captures, &mut work);
            release(work);
        }
    }
}

/// Gives up the containers in `items` with `release_child`, leaving `Unit` in their
/// place.
fn take_children(items: &mut [Value], work: &mut Vec<Value>) {
    for v in items.iter_mut() {
        if is_container(v) {
            release_child(std::mem::replace(v, Value::Unit), work);
        }
    }
}

/// Gives up `v`, a container taken out of a value this drop frees, so that no drop runs
/// inside another drop more than one level deep. A record or a case is given up here:
/// when this was not its last reference, that only lowers its count; when it was and it
/// holds no container, dropping it frees no container. So is a list that holds no
/// values (an empty list, or one of numbers or `Bool`s). A record or a case that holds a
/// container, a list of values, a map, and a function value go on `work`, which
/// allocates only then. `Fields::release` decides with one atomic subtraction, so no
/// other thread can free the record or case between the test and the drop.
fn release_child(v: Value, work: &mut Vec<Value>) {
    match v {
        Value::Record(f) => {
            if let Some(f) = f.release()
                && f.iter().any(is_container)
            {
                work.push(Value::Record(f));
            }
        }
        Value::Variant(tag, Some(f)) => {
            if let Some(f) = f.release()
                && f.iter().any(is_container)
            {
                work.push(Value::Variant(tag, Some(f)));
            }
        }
        // An empty list, or one of numbers or `Bool`s, holds no container.
        Value::List(l) => {
            if matches!(l.view(), View::Values(v) if !v.is_empty()) {
                work.push(Value::List(l));
            }
        }
        Value::Map(_) | Value::Func(_) => work.push(v),
        _ => {}
    }
}

/// Releases the containers in `work` one at a time. A container whose last reference
/// this is gives up its own containers first, so nothing is dropped recursively. Every
/// record and case on `work` is its last reference (`release_child`).
fn release(mut work: Vec<Value>) {
    while let Some(v) = work.pop() {
        match v {
            Value::Record(mut f) | Value::Variant(_, Some(mut f)) => {
                if let Some(items) = f.get_mut() {
                    take_children(items, &mut work);
                }
            }
            Value::List(mut l) => {
                if let Some(items) = l.unique_values_mut() {
                    take_children(items, &mut work);
                }
            }
            Value::Map(mut m) => {
                if let Some(data) = Arc::get_mut(&mut m.0) {
                    take_map_children(data, &mut work);
                }
            }
            Value::Func(mut f) => {
                if let Some(data) = Arc::get_mut(&mut f.0) {
                    take_children(&mut data.captures, &mut work);
                }
            }
            _ => {}
        }
        // `v`'s container, if it was the last reference, now holds no containers.
    }
}

impl Drop for Fields {
    fn drop(&mut self) {
        // SAFETY: `drop` runs once, and `self.0` is not used after it.
        let thin = unsafe { ManuallyDrop::take(&mut self.0) };
        thin.release_with(release_nested);
    }
}

/// Releases the containers among `items`, which are about to be dropped, one at a time,
/// leaving `Unit` in their place. `Items` and `Fields` call it when their last reference
/// goes. It allocates a work list only when it frees a container that holds one
/// (`release_child`).
pub(crate) fn release_nested(items: &mut [Value]) {
    let mut work = Vec::new();
    take_children(items, &mut work);
    if !work.is_empty() {
        release(work);
    }
}

/// The layout is fixed with `repr(u8)`, so native code can read and write values
/// directly. See `layout` for the offsets.
#[derive(Clone, Debug)]
#[repr(u8)]
pub enum Value {
    Unit = 0,
    Bool(bool) = 1,
    /// Every integer type. A `U64` above `i64::MAX` is stored as its bit pattern.
    Int(i64) = 2,
    F64(f64) = 3,
    /// Build text with `Value::text` or `Value::text_of`, which set its ASCII flag.
    Text(Text) = 4,
    /// Fields in declaration order.
    Record(Fields) = 5,
    /// A union variant, `Option`, or `Result` case: the tag and its values.
    Variant(u16, Option<Fields>) = 6,
    List(Items) = 7,
    Map(Map) = 8,
    Func(Func) = 9,
}

/// Byte offsets inside a `Value`, which is `SIZE` bytes with 8-byte alignment.
///
/// Byte `TAG` holds the variant number (`TAG_*`). `Bool` keeps its `bool` at `BOOL`.
/// `Variant` keeps its `u16` tag at `VARIANT_TAG`. At `PAYLOAD` there is the `i64` of
/// `Int`, the `f64` of `F64`, or the one-word pointer of `Text`, `Record`, `List`,
/// `Map`, and `Func`. For `Variant` the word at `PAYLOAD` is the pointer to the
/// fields, or zero when there are none. Bytes that a variant does not use are padding.
///
/// A change to the variants or their order changes these constants and the tests
/// `the_layout_of_*` in the same commit.
pub mod layout {
    pub const SIZE: usize = 16;
    pub const TAG: usize = 0;
    pub const TAG_UNIT: u8 = 0;
    pub const TAG_BOOL: u8 = 1;
    pub const TAG_INT: u8 = 2;
    pub const TAG_F64: u8 = 3;
    pub const TAG_TEXT: u8 = 4;
    pub const TAG_RECORD: u8 = 5;
    pub const TAG_VARIANT: u8 = 6;
    pub const TAG_LIST: u8 = 7;
    pub const TAG_MAP: u8 = 8;
    pub const TAG_FUNC: u8 = 9;
    pub const BOOL: usize = 1;
    pub const VARIANT_TAG: usize = 2;
    pub const PAYLOAD: usize = 8;

    // The allocation a `List`'s pointer points at (`crate::items`): the reference count
    // at `LIST_COUNT`, then the length, the capacity, and the kind byte, then the
    // elements from `LIST_DATA`. Element `i` is at `LIST_DATA + i * size`, where the
    // size is 16 for `KIND_VALUES` (a `Value`), 8 for `KIND_INTS` (an `i64`) and
    // `KIND_F64S` (an `f64`), and 1 for `KIND_BOOLS` (a `bool`). The empty list without
    // an allocation has kind `KIND_EMPTY`, length 0, and capacity 0; its header is
    // never written.
    pub const LIST_COUNT: usize = 0;
    pub const LIST_LEN: usize = 8;
    pub const LIST_CAP: usize = 16;
    pub const LIST_KIND: usize = 24;
    pub const LIST_DATA: usize = 32;
    /// The size of an element of `KIND_INTS` and `KIND_F64S`.
    pub const LIST_WORD_SIZE: usize = 8;
    /// The size of an element of `KIND_BOOLS`.
    pub const LIST_BOOL_SIZE: usize = 1;
    pub const KIND_VALUES: u8 = 0;
    pub const KIND_INTS: u8 = 1;
    pub const KIND_F64S: u8 = 2;
    pub const KIND_BOOLS: u8 = 3;
    pub const KIND_EMPTY: u8 = 4;

    // The allocation the pointer of a `Text`, a `Record`, or a `Variant` with values points
    // at (`crate::thin`): the reference count at `THIN_COUNT`, the length with a flag in
    // its top bit (`THIN_FLAG`) at `THIN_LEN`, then the elements from `THIN_DATA`: the
    // bytes of a text, or the 16-byte values of a record's fields or a case's values, in
    // order. Value `i` is at `THIN_DATA + i * SIZE`. The tests `the_header_*` in
    // `crate::thin` tie these to its layout.
    pub const THIN_COUNT: usize = 0;
    pub const THIN_LEN: usize = 8;
    pub const THIN_FLAG: u64 = 1 << 63;
    pub const THIN_DATA: usize = 16;
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::F64(a), Value::F64(b)) => a == b,
            (Value::Text(a), Value::Text(b)) => a == b,
            (Value::Record(a), Value::Record(b)) => a == b,
            (Value::List(a), Value::List(b)) => a == b,
            (Value::Map(a), Value::Map(b)) => a == b,
            // The checker does not let programs compare function values; this serves
            // the runtime's own checks.
            (Value::Func(a), Value::Func(b)) => Arc::ptr_eq(&a.0, &b.0),
            (Value::Variant(t, a), Value::Variant(u, b)) => {
                t == u && a.as_deref().unwrap_or(&[]) == b.as_deref().unwrap_or(&[])
            }
            _ => false,
        }
    }
}

impl Value {
    pub fn text(s: &str) -> Value {
        Value::Text(Text::new(s, s.is_ascii()))
    }

    /// Text whose ASCII flag the caller already knows, so it is not scanned again.
    pub fn text_of(s: String, ascii: bool) -> Value {
        Value::Text(Text::new(&s, ascii))
    }

    /// The case `tag` with `values`, written straight into its one allocation; a case
    /// without values allocates nothing. Pass an array, such as `[v]`: a `Vec` is a
    /// second allocation.
    #[inline(always)]
    pub fn variant<I>(tag: u16, values: I) -> Value
    where
        I: IntoIterator<Item = Value>,
        I::IntoIter: ExactSizeIterator,
    {
        let values = values.into_iter();
        if values.len() == 0 {
            Value::Variant(tag, None)
        } else {
            Value::Variant(tag, Some(Fields::from_exact(values)))
        }
    }

    /// The reference count of the allocation the value points to, for tests that check
    /// counts: of a text, of the values of a record or a case, of a map, or of a function
    /// value. `None` for a value without such an allocation, and for a list, whose count
    /// `Items` keeps to itself.
    pub fn count(&self) -> Option<usize> {
        match self {
            Value::Text(t) => Some(t.count()),
            Value::Record(f) | Value::Variant(_, Some(f)) => Some(f.count()),
            Value::Map(m) => Some(Arc::strong_count(&m.0)),
            Value::Func(f) => Some(Arc::strong_count(&f.0)),
            _ => None,
        }
    }

    pub fn as_int(&self) -> i64 {
        match self {
            Value::Int(i) => *i,
            other => {
                panic!("expected an integer, found {other:?}; the checker should prevent this")
            }
        }
    }

    pub fn as_f64(&self) -> f64 {
        match self {
            Value::F64(f) => *f,
            other => panic!("expected an F64, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            other => panic!("expected a Bool, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_list(&self) -> &Items {
        match self {
            Value::List(l) => l,
            other => panic!("expected a List, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn into_list(self) -> Items {
        match self {
            Value::List(l) => l,
            other => panic!("expected a List, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_map(&self) -> &Map {
        match self {
            Value::Map(m) => m,
            other => panic!("expected a Map, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn into_map(self) -> Map {
        match self {
            Value::Map(m) => m,
            other => panic!("expected a Map, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_text(&self) -> &str {
        self.as_text_ascii().0
    }

    /// The text and whether every character is ASCII.
    pub fn as_text_ascii(&self) -> (&str, bool) {
        match self {
            Value::Text(t) => (t.as_str(), t.ascii()),
            other => panic!("expected Text, found {other:?}; the checker should prevent this"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Callee, Fields, Func, Items, Map, Value, layout};

    // Each read below names bytes that the variant under test sets. The padding
    // bytes of a value are never read.

    fn byte(v: &Value, offset: usize) -> u8 {
        assert!(offset < layout::SIZE);
        // SAFETY: `v` is a live 16-byte value and `offset` is in range. The caller
        // passes only offsets that the variant under test initializes.
        unsafe { (v as *const Value as *const u8).add(offset).read() }
    }

    fn half(v: &Value, offset: usize) -> u16 {
        assert!(offset + 2 <= layout::SIZE && offset.is_multiple_of(2));
        // SAFETY: as in `byte`, and the offset is 2-byte aligned within the value.
        unsafe {
            (v as *const Value as *const u8)
                .add(offset)
                .cast::<u16>()
                .read()
        }
    }

    fn word(v: &Value, offset: usize) -> u64 {
        assert!(offset + 8 <= layout::SIZE && offset.is_multiple_of(8));
        // SAFETY: as in `byte`, and the offset is 8-byte aligned within the value,
        // which has 8-byte alignment.
        unsafe {
            (v as *const Value as *const u8)
                .add(offset)
                .cast::<u64>()
                .read()
        }
    }

    /// Texts of each kind: empty, ASCII, not ASCII, and mixed.
    const TEXTS: [&str; 6] = ["", "a", "Ab cD", "é", "日本", "a É b"];

    /// Checks that `v` is the text `want`, that its ASCII flag is right, and that it
    /// equals and hashes as the same text built by `Value::text`.
    fn assert_text(v: &Value, want: &str) {
        use std::hash::{BuildHasher, RandomState};
        let (s, ascii) = v.as_text_ascii();
        assert_eq!(s, want);
        assert_eq!(ascii, want.is_ascii(), "the ASCII flag of {want:?}");
        let plain = Value::text(want);
        assert_eq!(*v, plain);
        let hasher = RandomState::new();
        assert_eq!(
            hasher.hash_one(super::Key(v.clone())),
            hasher.hash_one(super::Key(plain))
        );
    }

    #[test]
    fn texts_built_in_place_equal_the_string_operations() {
        use super::Text;
        use crate::text;
        for x in TEXTS {
            assert_text(&Value::Text(Text::new(x, x.is_ascii())), x);
            assert_text(&text::part(x, x.is_ascii()), x);
            for upper in [true, false] {
                let want = if upper {
                    x.to_ascii_uppercase()
                } else {
                    x.to_ascii_lowercase()
                };
                assert_text(&Value::Text(Text::ascii_case(x, upper)), &want);
            }
            let chars = text::chars(x);
            let want: Vec<String> = x.chars().map(String::from).collect();
            assert_eq!(chars.as_list().len(), want.len());
            for (c, w) in chars.as_list().iter().zip(&want) {
                assert_text(&c, w);
            }
            let codes: Vec<Value> = x.chars().map(|c| Value::Int(c as i64)).collect();
            assert_text(&text::of_codes(&Items::from(codes)).unwrap(), x);
            for y in TEXTS {
                assert_text(
                    &crate::vm::concat(&Value::text(x), &Value::text(y)),
                    &(x.to_owned() + y),
                );
                let parts = [x, y, x];
                let values: Vec<Value> = parts.iter().map(|p| Value::text(p)).collect();
                for sep in ["", ",", " é "] {
                    for n in 0..=parts.len() {
                        assert_text(&text::join(&values[..n], sep), &parts[..n].join(sep));
                    }
                }
            }
        }
        assert!(text::of_codes(&Items::from(vec![Value::Int(97), Value::Int(-1)])).is_err());
    }

    #[test]
    fn formatted_text_longer_than_its_buffer_is_kept_whole() {
        use crate::text::Formatted;
        assert_eq!(
            Formatted::new(format_args!("{}", i64::MIN)).as_str(),
            "-9223372036854775808"
        );
        assert_eq!(Formatted::new(format_args!("")).as_str(), "");
        let long = format!("{:.17}", 1e70);
        assert!(long.len() > 64);
        assert_eq!(Formatted::new(format_args!("{:.17}", 1e70)).as_str(), long);
        let parts = format!("{}é{}", "x".repeat(63), "y".repeat(10));
        let f = Formatted::new(format_args!("{}é{}", "x".repeat(63), "y".repeat(10)));
        assert_eq!(f.as_str(), parts);
    }

    #[test]
    fn a_text_written_with_fewer_or_more_bytes_than_its_length_panics() {
        use super::Text;
        let short = std::panic::catch_unwind(|| Text::build(3, true, |fill| fill.push("ab")));
        assert!(short.is_err());
        let long = std::panic::catch_unwind(|| Text::build(1, true, |fill| fill.push("ab")));
        assert!(long.is_err());
        let exact = Text::build(4, false, |fill| {
            fill.push("é");
            fill.push("ab");
        });
        assert_eq!(exact.as_str(), "éab");
        assert!(!exact.ascii());
    }

    #[test]
    fn dropping_a_value_gives_up_each_shared_part_once_and_frees_the_rest() {
        let text = Value::text("kept");
        let shared = Value::variant(0, [Value::Int(1), text.clone()]);
        let list = Value::List(Items::from(vec![shared.clone(), Value::Int(2)]));
        let func = Value::Func(Func::new(Callee::Named(0), vec![shared.clone()]));
        let mut map = Map::default();
        map.make_mut()
            .insert(super::Key(Value::Int(1)), shared.clone());
        let leaf = Value::Record(Fields::from(vec![text.clone(), Value::Bool(true)]));
        let tree = Value::Record(Fields::from(vec![
            shared.clone(),
            leaf,
            Value::variant(3, [shared.clone(), list.clone(), Value::Map(map)]),
            list,
            func,
            Value::variant(4, [Value::variant(5, [shared.clone()])]),
        ]));
        assert_eq!(shared.count(), Some(7));
        let copy = tree.clone();
        drop(tree);
        assert_eq!(shared.count(), Some(7));
        drop(copy);
        assert_eq!(shared.count(), Some(1));
        assert_eq!(text.count(), Some(2));
        drop(shared);
        assert_eq!(text.count(), Some(1));
    }

    #[test]
    fn a_deep_chain_of_cases_and_records_drops_without_deep_recursion() {
        let n = if cfg!(miri) { 1000 } else { 200_000 };
        let mut v = Value::Unit;
        for i in 0..n {
            v = if i % 2 == 0 {
                Value::variant(1, [Value::Int(i), v])
            } else {
                Value::Record(Fields::from(vec![v, Value::text("x")]))
            };
        }
        drop(v);
        // Every link also held by a second reference, given up after the chain.
        let mut held = Vec::new();
        let mut v = Value::Unit;
        for i in 0..n {
            v = Value::variant(1, [Value::Int(i), v]);
            held.push(v.clone());
        }
        drop(v);
        drop(held);
    }

    #[test]
    fn a_value_is_16_bytes() {
        // Lists of values cost this much per element; see `crate::thin`.
        assert_eq!(std::mem::size_of::<Value>(), layout::SIZE);
        assert_eq!(std::mem::align_of::<Value>(), 8);
    }

    #[test]
    fn the_layout_of_unit_is_its_tag() {
        assert_eq!(byte(&Value::Unit, layout::TAG), layout::TAG_UNIT);
    }

    #[test]
    fn the_layout_of_bool_has_the_flag_at_offset_1() {
        let yes = Value::Bool(true);
        assert_eq!(byte(&yes, layout::TAG), layout::TAG_BOOL);
        assert_eq!(byte(&yes, layout::BOOL), 1);
        let no = Value::Bool(false);
        assert_eq!(byte(&no, layout::TAG), layout::TAG_BOOL);
        assert_eq!(byte(&no, layout::BOOL), 0);
    }

    #[test]
    fn the_layout_of_int_has_the_number_at_offset_8() {
        let v = Value::Int(0x1122_3344_5566_7788);
        assert_eq!(byte(&v, layout::TAG), layout::TAG_INT);
        assert_eq!(word(&v, layout::PAYLOAD), 0x1122_3344_5566_7788);
    }

    #[test]
    fn the_layout_of_f64_has_the_bits_at_offset_8() {
        let v = Value::F64(1.5);
        assert_eq!(byte(&v, layout::TAG), layout::TAG_F64);
        assert_eq!(word(&v, layout::PAYLOAD), 1.5f64.to_bits());
    }

    #[test]
    fn the_layout_of_variant_has_the_tag_at_offset_2_and_the_fields_at_offset_8() {
        let bare = Value::Variant(0xBEEF, None);
        assert_eq!(byte(&bare, layout::TAG), layout::TAG_VARIANT);
        assert_eq!(half(&bare, layout::VARIANT_TAG), 0xBEEF);
        assert_eq!(word(&bare, layout::PAYLOAD), 0);
        let fields = Fields::from_exact(vec![Value::Int(1)]);
        let full = Value::Variant(7, Some(fields));
        assert_eq!(byte(&full, layout::TAG), layout::TAG_VARIANT);
        assert_eq!(half(&full, layout::VARIANT_TAG), 7);
        assert_ne!(word(&full, layout::PAYLOAD), 0);
    }

    #[test]
    fn the_layout_of_pointer_variants_has_a_pointer_at_offset_8() {
        let cases = [
            (Value::text("hi"), layout::TAG_TEXT),
            (
                Value::Record(Fields::from_exact(vec![Value::Int(1)])),
                layout::TAG_RECORD,
            ),
            (Value::List(Items::default()), layout::TAG_LIST),
            (Value::Map(Map::default()), layout::TAG_MAP),
            (
                Value::Func(Func::new(Callee::Named(0), Vec::new())),
                layout::TAG_FUNC,
            ),
        ];
        for (v, tag) in &cases {
            assert_eq!(byte(v, layout::TAG), *tag);
            assert_ne!(word(v, layout::PAYLOAD), 0);
        }
    }

    /// The pointer of a `List` value: the address of its allocation.
    fn list_base(v: &Value) -> *const u8 {
        let Value::List(items) = v else {
            panic!("not a list")
        };
        assert_eq!(word(v, layout::PAYLOAD), items.as_ptr() as u64);
        items.as_ptr()
    }

    /// The `u64` at `offset` of a list's allocation.
    fn list_word(v: &Value, offset: usize) -> u64 {
        assert!(offset.is_multiple_of(8) && offset + 8 <= layout::LIST_DATA);
        // SAFETY: the allocation (or the static empty header) starts with `LIST_DATA`
        // bytes of header aligned to 8, whose words at these offsets are initialized.
        unsafe { list_base(v).add(offset).cast::<u64>().read() }
    }

    fn list_kind(v: &Value) -> u8 {
        // SAFETY: as in `list_word`; the kind byte is initialized.
        unsafe { list_base(v).add(layout::LIST_KIND).read() }
    }

    /// The first `width` bytes of element `i` of a list whose elements are `size` bytes
    /// each, read as a little-endian number.
    fn list_element(v: &Value, i: usize, size: usize, width: usize) -> u64 {
        let Value::List(items) = v else {
            panic!("not a list")
        };
        assert!(i < items.len());
        let mut out = [0u8; 8];
        for (b, o) in out.iter_mut().zip(0..width) {
            // SAFETY: element `i` is initialized at this offset, and the caller reads only
            // initialized bytes: all of an `i64`, `f64`, or `bool`, or a value's tag.
            *b = unsafe { list_base(v).add(layout::LIST_DATA + i * size + o).read() };
        }
        u64::from_le_bytes(out)
    }

    #[test]
    fn the_layout_of_a_list_has_its_length_kind_and_elements_at_fixed_offsets() {
        let empty = Value::List(Items::default());
        assert_eq!(list_kind(&empty), layout::KIND_EMPTY);
        assert_eq!(list_word(&empty, layout::LIST_LEN), 0);
        assert_eq!(list_word(&empty, layout::LIST_CAP), 0);

        let ints = Value::List(Items::from_ints(&[7, -2]));
        assert_eq!(list_kind(&ints), layout::KIND_INTS);
        assert_eq!(list_word(&ints, layout::LIST_LEN), 2);
        assert!(list_word(&ints, layout::LIST_CAP) >= 2);
        assert_eq!(list_word(&ints, layout::LIST_COUNT), 1);
        let shared = ints.clone();
        assert_eq!(list_word(&ints, layout::LIST_COUNT), 2);
        drop(shared);
        assert_eq!(list_element(&ints, 0, 8, 8), 7);
        assert_eq!(list_element(&ints, 1, 8, 8), -2i64 as u64);

        let floats = Value::List(Items::from_f64s(&[1.5]));
        assert_eq!(list_kind(&floats), layout::KIND_F64S);
        assert_eq!(list_element(&floats, 0, 8, 8), 1.5f64.to_bits());

        let flags = Value::List(Items::from_bools(&[false, true, true]));
        assert_eq!(list_kind(&flags), layout::KIND_BOOLS);
        assert_eq!(list_word(&flags, layout::LIST_LEN), 3);
        assert_eq!(list_element(&flags, 0, 1, 1), 0);
        assert_eq!(list_element(&flags, 2, 1, 1), 1);

        let values = Value::List(Items::from(vec![Value::text("a"), Value::Unit]));
        assert_eq!(list_kind(&values), layout::KIND_VALUES);
        assert_eq!(list_word(&values, layout::LIST_LEN), 2);
        assert_eq!(
            list_element(&values, 1, layout::SIZE, 1),
            u64::from(layout::TAG_UNIT)
        );
        assert_eq!(
            list_element(&values, 0, layout::SIZE, 1),
            u64::from(layout::TAG_TEXT)
        );
    }
}
