//! The table inside a map (`MapData`).
//!
//! Entries are a vector in insertion order. Each holds its key, its value, and a mark of
//! the key, which a lookup compares before the key. In a map with an index the mark is the
//! key's hash (`hash.rs`), so growing the index never hashes again.
//!
//! Up to `SMALL` entries the map has no index, and a lookup scans the entries. No operation
//! on such a map hashes a key: the mark is then a few bytes of the key (`quick_mark`).
//! Input can choose keys with one such mark, which costs a scan at most `SMALL`
//! comparisons of keys. `build_index` changes the marks when the map gets its first index
//! or loses it.
//!
//! Past `SMALL` the map keeps an index of a power-of-two number of slots, at least 32, never more
//! than half full. Each slot has a tag byte and an entry number (`u32`). The tag of a
//! slot in use is the top 7 bits of its entry's hash; `EMPTY` (0x80) marks a free slot
//! and `GAP` (0xFF) the slot of a removed entry. The slots are in groups of 8, and the 8
//! tags of a group are one `u64`, so a lookup compares a key's tag with 8 slots, and
//! finds whether one is `EMPTY`, with a few operations on one word (the bit tricks are
//! at `matches` and `empties`). A lookup starts at the group the low bits of the hash
//! name, reads the entry of each slot whose tag matches, and ends at the first group
//! with an `EMPTY` slot. With the index at most half full, that is the first group for
//! most keys, and a key that is not in the map is found missing without reading an
//! entry 127 times in 128. The index holds no keys.
//!
//! The index is one allocation of `u64` words: first the tags of every group, then the
//! entry numbers, two to a word.
//!
//! Removing a key leaves a gap: the entry's key and value become `Unit`, and its slot's
//! tag becomes `GAP`, which lookups pass over, so they still reach the keys after it.
//! A new key takes the first `GAP` or `EMPTY` slot of the groups it read. When gaps
//! outnumber the entries by more than 8, the entries are compacted and the index is
//! built again from the stored hashes, or dropped when the entries fit in `SMALL`.
//!
//! The bound when hashes collide: the slots that are not `EMPTY` are never more than the
//! entries, gaps included, and the index has at least twice as many slots, so a lookup
//! reaches a group with an `EMPTY` slot after reading each group at most once: at most
//! the index's size, which is under four times the entries, gaps included, and the gaps
//! are at most the live entries plus 8. A build of the index places each entry with at
//! most that many probes too, and happens only when the entries double or are
//! compacted. So even if every key had the same hash, the operations on a map cost work
//! in proportion to its size each, on average over a run of them, and results stay
//! right. `every_key_with_the_same_hash_still_finds_each_value` tests it.
//!
//! No `unsafe`.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::hash;
use crate::value::{Key, Value};

/// The most entries, gaps included, that a map keeps without an index. A lookup in a
/// map of this many entries scans them, comparing marks first.
pub const SMALL: usize = 8;

/// The tag of a free slot.
const EMPTY: u8 = 0x80;

/// The tag of the slot of a removed entry.
const GAP: u8 = 0xFF;

/// The slots of a group, whose tags are one `u64`.
const GROUP: usize = 8;

/// The low bit of each byte of a group's tags.
const LOW: u64 = 0x0101_0101_0101_0101;

/// The high bit of each byte of a group's tags.
const HIGH: u64 = 0x8080_8080_8080_8080;

/// The tag of a slot in use: the top 7 bits of the hash. The low bits name the group.
#[inline(always)]
fn tag_of(hash: u64) -> u8 {
    (hash >> 57) as u8
}

/// The high bit of each byte of `tags` that may equal `tag`, which is below 0x80.
/// Every byte equal to `tag` has its bit set; a byte just above an equal one may too
/// (the subtraction borrows into it), so the caller checks the byte. (A byte of
/// `tags ^ tag * LOW` is zero where the tag is equal, and subtracting 1 from each byte
/// sets the high bit of a zero byte; `& !x` drops the bytes that had it set already.)
#[inline(always)]
fn matches(tags: u64, tag: u8) -> u64 {
    let x = tags ^ (tag as u64 * LOW);
    x.wrapping_sub(LOW) & !x & HIGH
}

/// The high bit of each byte of `tags` that is `EMPTY`: its high bit set and its next
/// bit clear. Exact: `GAP` has both set, and a tag in use has its high bit clear.
#[inline(always)]
fn empties(tags: u64) -> u64 {
    tags & !(tags << 1) & HIGH
}

/// The slot number in a group of the lowest byte that `mask` marks.
#[inline(always)]
fn first(mask: u64) -> usize {
    mask.trailing_zeros() as usize / 8
}

#[derive(Clone)]
struct Entry {
    /// `hash_of` the key in a map with an index, and `quick_mark` in one without.
    mark: u64,
    /// `Unit` for a gap.
    key: Key,
    value: Value,
}

impl Entry {
    #[inline(always)]
    fn is_gap(&self) -> bool {
        matches!(self.key.0, Value::Unit)
    }
}

/// The bytes from an entry to the next. Machine code reads the entries of a map that a loop
/// goes over (`Op::EntryAt`).
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) const ENTRY_SIZE: usize = std::mem::size_of::<Entry>();

/// A map's entries in insertion order, and their index once there are more than
/// `SMALL` (see the module's notes).
#[derive(Clone, Default)]
pub struct MapData {
    entries: Vec<Entry>,
    /// Empty when the map has no index. Otherwise the tags of each group, one word a
    /// group, then the entry numbers of the slots, two to a word, the lower slot in the
    /// low half. It holds every entry that is not a gap.
    index: Box<[u64]>,
    /// Entries that are not gaps. At most `u32::MAX` (`push`). A `u32`, so that it and
    /// `noted` take the 8 bytes the count took alone: a larger `MapData` goes to the
    /// allocator's next size, which cost `json` of `bench/lang` 0.2% more instructions.
    len: u32,
    /// The entry a lookup found last, for the set that follows it (see `Noted`).
    noted: Noted,
}

/// What `MapData::insert_noted` reads to set the value of the key just looked up
/// without hashing the key or reading the index again, so that
/// `map_set(m, k, map_get_or(m, k, 0) + 1)` hashes `k` once. One of:
///
/// - `ARMED`: no entry is noted, and the next lookup that finds its key notes its entry.
/// - an entry number: the entry that lookup found.
/// - `OFF`: no entry is noted, and a lookup notes nothing.
///
/// A lookup (`MapData::value_noting`, which has `&self`) that finds its key stores the
/// entry when it reads `ARMED`, stores `OFF` when it reads an entry (the lookup before
/// it was followed by no set), and stores nothing when it reads `OFF`. A set
/// (`insert_noted`, which has `&mut self`) stores `ARMED`. So a map that is only read
/// gets a store from its first two lookups and none after: tasks that read one map
/// write to it at most a few times each (a task that read `ARMED` or an entry before
/// another task stored `OFF` still stores once), and then leave its memory alone. A
/// store for each lookup made 8 tasks that read one map 9 to 23 times slower (plan
/// 100). The count of the map's handle says nothing of this: a map in a record that
/// tasks share has one reference.
///
/// The entry is only where to look first. `insert_noted` uses it only when its key
/// equals the key to set, so a number left by a lookup of another key, by a lookup
/// before entries were removed, or by another thread gives the same map as `insert`.
///
/// An atomic, because a lookup has `&self` and a map may be read from several threads.
struct Noted(AtomicU32);

/// No entry is noted, and a lookup may note one. An entry number is below `OFF`
/// (`MapData::push`).
const ARMED: u32 = u32::MAX;

/// No entry is noted, and lookups note none until a set.
const OFF: u32 = u32::MAX - 1;

impl Default for Noted {
    fn default() -> Noted {
        Noted(AtomicU32::new(ARMED))
    }
}

impl Clone for Noted {
    /// A copy of a map has the same entries at the same numbers.
    fn clone(&self) -> Noted {
        Noted(AtomicU32::new(self.0.load(Ordering::Relaxed)))
    }
}

/// The hash of a key: a `Bool`, an integer, a text, or a `Bytes`. A text and a `Bytes`
/// share one call of `hash::bytes`, so that it stays inlined here.
#[inline]
pub fn hash_of(key: &Value) -> u64 {
    let bytes = match key {
        Value::Int(i) => return hash::int(*i as u64),
        Value::Bool(b) => return hash::int(*b as u64),
        Value::Text(t) => t.as_str().as_bytes(),
        Value::Bytes(b) => b.as_slice(),
        other => panic!("{other:?} is not a map key; the checker should prevent this"),
    };
    hash::bytes(bytes)
}

/// What a scan of a map without an index compares before the keys.
#[inline]
fn quick_mark(key: &Value) -> u64 {
    let bytes = match key {
        Value::Int(i) => return *i as u64,
        Value::Bool(b) => return *b as u64,
        Value::Text(t) => t.as_str().as_bytes(),
        Value::Bytes(b) => b.as_slice(),
        other => panic!("{other:?} is not a map key; the checker should prevent this"),
    };
    crate::text::word(bytes)
}

/// The mark of a key in a map with an index, or in one without.
#[inline(always)]
fn mark_of(key: &Value, indexed: bool) -> u64 {
    if indexed {
        hash_of(key)
    } else {
        quick_mark(key)
    }
}

/// `mark_of` a text.
#[inline(always)]
fn text_mark(key: &str, indexed: bool) -> u64 {
    let bytes = key.as_bytes();
    if indexed {
        hash::bytes(bytes)
    } else {
        crate::text::word(bytes)
    }
}

/// Whether two keys of the types other than `Bytes` are equal. A gap's `Unit` equals no
/// key. A `Bytes` key is compared by `same_bytes_key` in a probe loop of its own
/// (`MapData::find_slot` and `MapData::place`): a `Bytes` arm here, which every probe inlines,
/// made the lookups of text keys 4% slower in instructions (`bench/lang` `wordfreq`).
#[inline(always)]
fn same_key(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => crate::text::same(x.as_str(), y.as_str()),
        (Value::Bool(x), Value::Bool(y)) => x == y,
        _ => false,
    }
}

/// Whether `a` is the text key `b`. A gap's `Unit` is not.
#[inline(always)]
fn is_text(a: &Value, b: &str) -> bool {
    matches!(a, Value::Text(t) if crate::text::same(t.as_str(), b))
}

/// Whether `a` is the `Bytes` key `b`. A gap's `Unit` is not.
fn same_bytes_key(a: &Value, b: &crate::value::Bytes) -> bool {
    matches!(a, Value::Bytes(x) if x == b)
}

/// Whether the key `a` of an entry is `key`, of any key type. A gap's `Unit` is not.
#[inline(always)]
fn is_key(a: &Value, key: &Value) -> bool {
    match key {
        Value::Bytes(b) => same_bytes_key(a, b),
        _ => same_key(a, key),
    }
}

/// Where a key is, or where a new one goes.
enum Place {
    /// The entry number of the key.
    Found(usize),
    /// The key is not in the map: the slot for it in the index (0 without one), and its
    /// mark.
    New(usize, u64),
}

#[cfg(test)]
thread_local! {
    /// Probes on this thread: entries a scan compares and groups of an index read.
    static PROBES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline(always)]
fn probe() {
    #[cfg(test)]
    PROBES.with(|p| p.set(p.get() + 1));
}

/// The probes `f` makes on this thread.
#[cfg(test)]
pub(crate) fn probes_of(f: impl FnOnce()) -> u64 {
    let before = PROBES.with(|p| p.get());
    f();
    PROBES.with(|p| p.get()) - before
}

/// An index of `slots` slots, all `EMPTY`.
fn new_index(slots: usize) -> Box<[u64]> {
    debug_assert!(slots.is_power_of_two() && slots >= 4 * GROUP);
    let groups = slots / GROUP;
    let mut index = vec![0u64; groups + slots / 2];
    index[..groups].fill(EMPTY as u64 * LOW);
    index.into_boxed_slice()
}

/// The index size, in slots, for `n` entries: a power of two of at least twice `n`.
fn index_size(n: usize) -> usize {
    (2 * n).next_power_of_two().max(4 * GROUP)
}

impl MapData {
    /// An empty map with room for `n` entries, and an index for them when `n` is past
    /// `SMALL`, so building it allocates once for each.
    pub fn with_capacity(n: usize) -> MapData {
        let mut m = MapData {
            entries: Vec::with_capacity(n),
            index: Box::default(),
            len: 0,
            noted: Noted::default(),
        };
        if n > SMALL {
            m.index = new_index(index_size(n));
        }
        m
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The groups of the index (0 without one).
    #[inline(always)]
    fn groups(&self) -> usize {
        // The index is `groups` words of tags and `groups * GROUP / 2` of entry numbers.
        self.index.len() / (1 + GROUP / 2)
    }

    /// The number of slots of the index (0 without one).
    fn slots(&self) -> usize {
        self.groups() * GROUP
    }

    /// The entry number in slot `at`.
    #[inline(always)]
    fn entry_at(&self, at: usize) -> usize {
        let w = self.index[self.groups() + at / 2];
        (w >> (32 * (at & 1))) as u32 as usize
    }

    /// Puts entry `i`, with `tag`, in slot `at`.
    #[inline(always)]
    fn set_slot(&mut self, at: usize, tag: u8, i: usize) {
        let groups = self.groups();
        set_slot(&mut self.index, groups, at, tag, i);
    }

    /// The entry number of the key for which `eq` is true, and its slot in the index (0
    /// without one). `mark` is `mark_of` the key. `eq` must be false for `Unit`, the key
    /// of a gap.
    #[inline(always)]
    fn find_by(
        &self,
        mark: impl FnOnce(bool) -> u64,
        eq: impl Fn(&Value) -> bool,
    ) -> Option<(usize, usize)> {
        if self.index.is_empty() {
            return Some((self.scan(mark(false), eq)?, 0));
        }
        self.find_indexed(mark(true), eq)
    }

    /// `find_by` in a map without an index. Not inlined, so that a lookup in an index
    /// keeps no registers for this loop.
    #[inline(never)]
    fn scan(&self, mark: u64, eq: impl Fn(&Value) -> bool) -> Option<usize> {
        self.scan_here(mark, eq)
    }

    #[inline(always)]
    fn scan_here(&self, mark: u64, eq: impl Fn(&Value) -> bool) -> Option<usize> {
        self.entries.iter().position(|e| {
            probe();
            e.mark == mark && eq(&e.key.0)
        })
    }

    /// `find_by` in a map with an index.
    #[inline(always)]
    fn find_indexed(&self, hash: u64, eq: impl Fn(&Value) -> bool) -> Option<(usize, usize)> {
        let mask = self.groups() - 1;
        let tag = tag_of(hash);
        let mut g = hash as usize & mask;
        loop {
            probe();
            let tags = self.index[g];
            let mut m = matches(tags, tag);
            while m != 0 {
                let k = first(m);
                if (tags >> (8 * k)) as u8 == tag {
                    let i = self.entry_at(g * GROUP + k);
                    let e = &self.entries[i];
                    if e.mark == hash && eq(&e.key.0) {
                        return Some((i, g * GROUP + k));
                    }
                }
                m &= m - 1;
            }
            if empties(tags) != 0 {
                return None;
            }
            g = (g + 1) & mask;
        }
    }

    #[inline]
    fn find(&self, key: &Value) -> Option<usize> {
        Some(self.find_slot(key)?.0)
    }

    /// `find_by` with the comparison for the type of `key`.
    #[inline]
    fn find_slot(&self, key: &Value) -> Option<(usize, usize)> {
        let mark = |indexed| mark_of(key, indexed);
        match key {
            Value::Bytes(b) => self.find_by(mark, |k| same_bytes_key(k, b)),
            _ => self.find_by(mark, |k| same_key(k, key)),
        }
    }

    /// The entry of `key`, or where it goes. One probe sequence for both.
    #[inline]
    fn place(&self, key: &Value) -> Place {
        let mark = |indexed| mark_of(key, indexed);
        match key {
            Value::Bytes(b) => self.place_by(mark, |k| same_bytes_key(k, b)),
            _ => self.place_by(mark, |k| same_key(k, key)),
        }
    }

    /// `place` with `eq` as the comparison, which is false for `Unit`, the key of a gap.
    #[inline]
    fn place_by(&self, mark: impl FnOnce(bool) -> u64, eq: impl Fn(&Value) -> bool) -> Place {
        if self.index.is_empty() {
            let mark = mark(false);
            return match self.scan_here(mark, eq) {
                Some(i) => Place::Found(i),
                None => Place::New(0, mark),
            };
        }
        let hash = mark(true);
        let mask = self.groups() - 1;
        let tag = tag_of(hash);
        let mut g = hash as usize & mask;
        // The first `GAP` or `EMPTY` slot, which the new key takes.
        let mut free = None;
        loop {
            probe();
            let tags = self.index[g];
            let mut m = matches(tags, tag);
            while m != 0 {
                let k = first(m);
                if (tags >> (8 * k)) as u8 == tag {
                    let i = self.entry_at(g * GROUP + k);
                    let e = &self.entries[i];
                    if e.mark == hash && eq(&e.key.0) {
                        return Place::Found(i);
                    }
                }
                m &= m - 1;
            }
            // `EMPTY` and `GAP` are the tags with the high bit set.
            let open = tags & HIGH;
            if free.is_none() && open != 0 {
                free = Some(g * GROUP + first(open));
            }
            if empties(tags) != 0 {
                let slot = free.expect("a group with an EMPTY slot has a free slot");
                return Place::New(slot, hash);
            }
            g = (g + 1) & mask;
        }
    }

    pub fn get(&self, key: &Key) -> Option<&Value> {
        self.value_of(&key.0)
    }

    /// The value for the key `key`, which the caller keeps: `get` without a `Key`.
    pub fn value_of(&self, key: &Value) -> Option<&Value> {
        let i = self.find(key)?;
        Some(&self.entries[i].value)
    }

    /// `value_of`, which looks at entry `near` first.
    #[inline]
    pub(crate) fn value_near(&self, near: i64, key: &Value) -> Option<&Value> {
        match self.entry_near(near, key) {
            Some(i) => Some(&self.entries[i].value),
            None => self.value_of(key),
        }
    }

    /// `value_noting`, which looks at entry `near` first.
    #[inline]
    pub(crate) fn value_near_noting(&self, near: i64, key: &Value) -> Option<&Value> {
        let Some(i) = self.entry_near(near, key) else {
            return self.value_noting(key);
        };
        self.note(i);
        Some(&self.entries[i].value)
    }

    /// `near` when that entry has the key `key`.
    #[inline]
    fn entry_near(&self, near: i64, key: &Value) -> Option<usize> {
        let near = usize::try_from(near).ok()?;
        let entry = self.entries.get(near)?;
        is_key(&entry.key.0, key).then_some(near)
    }

    /// `value_of`, which also notes the entry it found for `insert_noted`, by the rules
    /// of `Noted`. A key that is not in the map changes nothing.
    #[inline]
    pub(crate) fn value_noting(&self, key: &Value) -> Option<&Value> {
        let i = self.find(key)?;
        self.note(i);
        Some(&self.entries[i].value)
    }

    /// Borrow a text key directly from a split field.
    #[inline]
    pub(crate) fn text_value_noting(&self, key: &str) -> Option<&Value> {
        let i = self.find_text(key)?;
        self.note(i);
        Some(&self.entries[i].value)
    }

    /// `text_value_noting`, which notes nothing.
    #[inline]
    pub(crate) fn text_value(&self, key: &str) -> Option<&Value> {
        Some(&self.entries[self.find_text(key)?].value)
    }

    #[inline]
    fn find_text(&self, key: &str) -> Option<usize> {
        let (i, _) = self.find_by(|indexed| text_mark(key, indexed), |k| is_text(k, key))?;
        Some(i)
    }

    #[inline]
    fn note(&self, i: usize) {
        match self.noted.0.load(Ordering::Relaxed) {
            OFF => {}
            // Entry numbers are below `OFF` (`push`).
            ARMED => self.noted.0.store(i as u32, Ordering::Relaxed),
            _ => self.noted.0.store(OFF, Ordering::Relaxed),
        }
    }

    /// A note is only a hint. Check the key again, including after
    /// another lookup or a copy of a shared map. Only new keys need a text.
    #[inline]
    pub(crate) fn insert_text(&mut self, key: &str, value: Value) -> Option<Value> {
        let noted = std::mem::replace(self.noted.0.get_mut(), ARMED) as usize;
        let same = |k: &Value| is_text(k, key);
        if let Some(entry) = self.entries.get_mut(noted)
            && same(&entry.key.0)
        {
            return Some(std::mem::replace(&mut entry.value, value));
        }
        match self.place_by(|indexed| text_mark(key, indexed), same) {
            Place::Found(i) => Some(std::mem::replace(&mut self.entries[i].value, value)),
            Place::New(slot, mark) => {
                self.push(mark, Key(Value::text(key)), value, slot);
                None
            }
        }
    }

    /// The value for `key`, to change in place. Notes the entry it found for
    /// `insert_noted`, whatever was noted before: the caller has the map to itself.
    pub fn value_mut(&mut self, key: &Key) -> Option<&mut Value> {
        let i = self.find(&key.0)?;
        *self.noted.0.get_mut() = i as u32;
        Some(&mut self.entries[i].value)
    }

    /// `insert`, which first looks at the entry the last lookup noted: when that
    /// entry's key is `key`, its value is set with no hash and no read of the index.
    /// Any other key, or no entry noted, is an `insert`. Lookups may note again after
    /// it (`ARMED`).
    ///
    /// The test of the note is inlined into its two callers, `vm::map_set` and
    /// `vm::map_put_at`, and the insert is one call of a function that does nothing
    /// else. Measured in `bench/lang` with one codegen unit (plan 100): this shape took
    /// 6.5% to 7.1% off `wordfreq` in the `typed` mode and costs a set that follows no lookup
    /// two loads, a compare, and the frame of `insert_unnoted`, 0.25% to 0.33% of `json`,
    /// which sets 400,000 keys of new maps. With the insert inlined after the test, or
    /// the test in a function of its own, `json` was within 0.15% and `wordfreq` took
    /// 5.7% to 6.3% less: the code of a set that finds its note got longer.
    #[inline(always)]
    pub(crate) fn insert_noted(&mut self, key: Key, value: Value) {
        let noted = *self.noted.0.get_mut() as usize;
        match self.entries.get_mut(noted) {
            // A gap's key is `Unit`, which equals no key.
            Some(e) if is_key(&e.key.0, &key.0) => {
                e.value = value;
                *self.noted.0.get_mut() = ARMED;
            }
            _ => self.insert_unnoted(key, value),
        }
    }

    /// `insert`, after the note did not name `key`.
    #[inline(never)]
    fn insert_unnoted(&mut self, key: Key, value: Value) {
        *self.noted.0.get_mut() = ARMED;
        self.insert(key, value);
    }

    /// The text key of the map that is equal to `key`.
    pub(crate) fn text_key(&self, key: &str) -> Option<&Value> {
        Some(&self.entries[self.find_text(key)?].key.0)
    }

    /// Sets the value for `key`. A new key goes at the end; an existing key keeps its place.
    #[inline]
    pub fn insert(&mut self, key: Key, value: Value) {
        match self.place(&key.0) {
            Place::Found(i) => self.entries[i].value = value,
            Place::New(slot, mark) => self.push(mark, key, value, slot),
        }
    }

    /// Adds a new key at the end. `slot` and `mark` are those of `Place::New`.
    fn push(&mut self, mark: u64, key: Key, value: Value, slot: usize) {
        let i = self.entries.len();
        // Entry numbers are `u32` below `OFF`, so the live count is a `u32` too. A
        // map of 4 billion entries of 40 bytes would need 160 GB.
        assert!(
            i < OFF as usize,
            "a map has more than 4,294,967,294 entries"
        );
        if self.entries.capacity() == 0 {
            // The room `push` makes first, in one call of the allocator and no more.
            self.entries = Vec::with_capacity(4);
        }
        self.entries.push(Entry { mark, key, value });
        self.len += 1;
        if self.index.is_empty() {
            if self.entries.len() > SMALL {
                self.build_index();
            }
        } else if 2 * self.entries.len() > self.slots() {
            self.build_index();
        } else {
            self.set_slot(slot, tag_of(mark), i);
        }
    }

    /// Gives each entry its mark for a map with an index, or for one without.
    fn mark_again(&mut self, indexed: bool) {
        for e in self.entries.iter_mut().filter(|e| !e.is_gap()) {
            e.mark = mark_of(&e.key.0, indexed);
        }
    }

    /// Builds the index for the entries, or drops it when they fit in `SMALL`. The first
    /// index hashes each key; a later one uses the marks.
    fn build_index(&mut self) {
        if self.entries.len() <= SMALL {
            if !self.index.is_empty() {
                self.index = Box::default();
                self.mark_again(false);
            }
            return;
        }
        if self.index.is_empty() {
            self.mark_again(true);
        }
        let slots = index_size(self.entries.len());
        let mut index = new_index(slots);
        let groups = slots / GROUP;
        let mask = groups - 1;
        for (i, e) in self.entries.iter().enumerate() {
            if e.is_gap() {
                continue;
            }
            let mut g = e.mark as usize & mask;
            let at = loop {
                probe();
                let open = empties(index[g]);
                if open != 0 {
                    break g * GROUP + first(open);
                }
                g = (g + 1) & mask;
            };
            set_slot(&mut index, groups, at, tag_of(e.mark), i);
        }
        self.index = index;
    }

    pub fn remove(&mut self, key: &Key) {
        self.remove_value(&key.0);
    }

    pub(crate) fn remove_value(&mut self, key: &Value) {
        let Some((i, at)) = self.find_slot(key) else {
            return;
        };
        if !self.index.is_empty() {
            let w = &mut self.index[at / GROUP];
            *w |= (GAP as u64) << (8 * (at % GROUP));
        }
        let e = &mut self.entries[i];
        let old = (
            std::mem::replace(&mut e.key, Key(Value::Unit)),
            std::mem::replace(&mut e.value, Value::Unit),
        );
        self.len -= 1;
        if self.entries.len() > 2 * self.len() + 8 {
            self.entries.retain(|e| !e.is_gap());
            self.build_index();
        }
        drop(old);
    }

    /// The entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&Value, &Value)> {
        self.entries
            .iter()
            .filter(|e| !e.is_gap())
            .map(|e| (&e.key.0, &e.value))
    }

    /// Whether entry `i` is the key at position `i`: no gap is left by a removed key.
    pub(crate) fn is_dense(&self) -> bool {
        self.entries.len() == self.len as usize
    }

    /// The entries in insertion order with no gap and no index, for a loop over them. With
    /// `values` false each value is `Unit`.
    pub(crate) fn listed(&self, values: bool) -> MapData {
        let live = self.entries.iter().filter(|e| !e.is_gap());
        let entries: Vec<Entry> = live
            .map(|e| Entry {
                // The map made here has no index.
                mark: quick_mark(&e.key.0),
                key: Key(e.key.0.clone()),
                value: if values { e.value.clone() } else { Value::Unit },
            })
            .collect();
        MapData {
            len: self.len,
            entries,
            ..MapData::default()
        }
    }

    /// The key and the value of the first entry, which is not a gap in a dense map. Those
    /// of entry `i` are `ENTRY_SIZE * i` bytes after them.
    pub(crate) fn first(&self) -> Option<(&Value, &Value)> {
        self.entries.first().map(|e| (&e.key.0, &e.value))
    }

    /// The values, moved out in insertion order, for a drop that frees the map. The keys
    /// are dropped as the values are taken; a key is never a container.
    pub(crate) fn into_values(self) -> impl Iterator<Item = Value> {
        self.entries.into_iter().map(|e| e.value)
    }
}

/// Puts entry `i`, with `tag`, in slot `at` of `index`, which has `groups` groups.
#[inline(always)]
fn set_slot(index: &mut [u64], groups: usize, at: usize, tag: u8, i: usize) {
    let shift = 8 * (at % GROUP);
    let w = &mut index[at / GROUP];
    *w = *w & !(0xFF << shift) | (tag as u64) << shift;
    let shift = 32 * (at & 1);
    let w = &mut index[groups + at / 2];
    *w = *w & !(0xFFFF_FFFF << shift) | (i as u64) << shift;
}

impl MapData {
    /// For each key of `self`, in insertion order, its value in `self` and its value in
    /// `other`, or `None` when `other` does not have the key. `==` on values
    /// (`value::equal`) compares the pairs.
    pub fn matched<'a>(
        &'a self,
        other: &'a MapData,
    ) -> impl Iterator<Item = Option<(&'a Value, &'a Value)>> + 'a {
        self.entries.iter().filter(|e| !e.is_gap()).map(|e| {
            other
                .find(&e.key.0)
                .map(|i| (&e.value, &other.entries[i].value))
        })
    }
}

impl PartialEq for MapData {
    /// Two maps are equal when they have the same keys with equal values, in any order.
    fn eq(&self, other: &MapData) -> bool {
        self.len() == other.len() && self.matched(other).all(|p| p.is_some_and(|(a, b)| a == b))
    }
}

impl std::fmt::Debug for MapData {
    /// The entries in insertion order. The hashes and the index are left out: they
    /// depend on the process's hash key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MapData")
            .field("entries", &self.iter().collect::<Vec<_>>())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::with_one_hash;

    #[test]
    fn text_slices_check_the_key_after_collisions_removals_and_other_reads() {
        with_one_hash(|| {
            let mut m = MapData::default();
            for i in 0..24 {
                m.insert_text(&format!("key {i}"), Value::Int(i));
            }
            for i in (0..24).step_by(3) {
                m.remove(&text(i));
            }
            for i in 0..24 {
                let want = (i % 3 != 0).then_some(Value::Int(i));
                let key = format!("key {i}");
                assert_eq!(m.text_value_noting(&key), want.as_ref());
                m.text_value_noting("key 23");
                m.insert_text(&key, Value::Int(-i));
                assert_eq!(m.value_of(&text(i).0), Some(&Value::Int(-i)));
                check(&m);
            }
            assert_eq!(m.len(), 24);
            for i in 0..24 {
                assert_eq!(
                    m.text_value_noting(&format!("key {i}")),
                    Some(&Value::Int(-i))
                );
            }
        });
    }

    fn int(i: i64) -> Key {
        Key(Value::Int(i))
    }

    fn text(i: i64) -> Key {
        Key(Value::text(&format!("key {i}")))
    }

    /// Checks the invariants: the live count, that a map without an index has at most
    /// `SMALL` entries, and that an index holds every live entry once, with its tag, and
    /// is at most half full.
    fn check(m: &MapData) {
        assert_eq!(m.len(), m.entries.iter().filter(|e| !e.is_gap()).count());
        if m.index.is_empty() {
            assert!(m.entries.len() <= SMALL);
            let marked = |e: &Entry| e.is_gap() || e.mark == quick_mark(&e.key.0);
            assert!(m.entries.iter().all(marked));
            return;
        }
        assert!(m.slots().is_power_of_two());
        assert_eq!(m.index.len(), m.groups() * 5);
        assert!(2 * m.entries.len() <= m.slots());
        let mut seen = vec![false; m.entries.len()];
        let mut used = 0;
        for at in 0..m.slots() {
            let tag = (m.index[at / GROUP] >> (8 * (at % GROUP))) as u8;
            if tag == EMPTY {
                continue;
            }
            used += 1;
            if tag == GAP {
                continue;
            }
            let i = m.entry_at(at);
            assert!(!seen[i], "entry {i} is in the index twice");
            assert!(!m.entries[i].is_gap(), "the slot of a gap is not GAP");
            assert_eq!(tag, tag_of(m.entries[i].mark));
            seen[i] = true;
        }
        assert!(used <= m.entries.len());
        for (i, e) in m.entries.iter().enumerate() {
            assert!(e.is_gap() || seen[i], "entry {i} is not in the index");
            assert!(e.is_gap() || e.mark == hash_of(&e.key.0));
        }
    }

    #[test]
    fn the_index_appears_past_small_and_goes_when_compaction_brings_it_back() {
        let mut m = MapData::default();
        for i in 0..SMALL as i64 {
            m.insert(int(i), Value::Int(i));
            check(&m);
            assert!(m.index.is_empty());
        }
        m.insert(int(SMALL as i64), Value::Int(0));
        assert!(!m.index.is_empty());
        // Miri runs the sizes of this file's tests made smaller.
        let many = if cfg!(miri) { 40 } else { 1000 };
        for i in 0..many {
            m.insert(int(i), Value::Int(i));
            check(&m);
        }
        for i in 0..many - 2 {
            m.remove(&int(i));
            check(&m);
        }
        assert_eq!(m.len(), 2);
        assert!(m.index.is_empty(), "{} entries", m.entries.len());
        assert_eq!(
            m.iter().map(|(k, _)| k.as_int()).collect::<Vec<_>>(),
            [many - 2, many - 1]
        );
    }

    #[test]
    fn keys_with_one_quick_mark_stay_apart_in_a_small_map_and_past_it() {
        // The same length and the same first and last eight bytes.
        let same = |i: i64| format!("the same {i:03} the same");
        let blob = |i| Value::Bytes(crate::items::Bytes::from_slice(same(i).as_bytes()));
        let keys: [&dyn Fn(i64) -> Value; 2] = [&|i| Value::text(&same(i)), &blob];
        for key in keys {
            let mut m = MapData::default();
            for i in 0..40 {
                assert_eq!(quick_mark(&key(i)), quick_mark(&key(0)));
                assert_eq!(m.value_of(&key(i)), None);
                m.insert(Key(key(i)), Value::Int(i));
                check(&m);
                // A copy and a list of the entries find each key too.
                for m in [&m, &m.clone(), &m.listed(true)] {
                    for j in 0..=i {
                        assert_eq!(m.value_of(&key(j)), Some(&Value::Int(j)));
                    }
                }
            }
            for i in 0..40 {
                m.remove_value(&key(i));
                check(&m);
                assert_eq!(m.value_of(&key(i)), None);
                for j in i + 1..40 {
                    assert_eq!(m.value_of(&key(j)), Some(&Value::Int(j)));
                }
            }
        }
    }

    #[test]
    fn maps_with_and_without_an_index_are_equal_when_their_entries_are() {
        let mut large = MapData::default();
        for i in 0..20 {
            large.insert(text(i), Value::Int(i));
        }
        // Its gaps keep the index while it has as few entries as the small map.
        for i in 3..15 {
            large.remove(&text(i));
        }
        assert!(!large.index.is_empty());
        let mut small = MapData::default();
        for i in (15..20).chain(0..3) {
            small.insert(text(i), Value::Int(i));
        }
        assert!(small.index.is_empty());
        assert!(large == small && small == large);
        small.insert(text(0), Value::Int(-1));
        assert!(large != small && small != large);
    }

    #[test]
    fn keys_removed_and_added_without_compaction_keep_the_index_valid() {
        let mut m = MapData::default();
        for i in 0..100 {
            m.insert(int(i), Value::Int(i));
        }
        // Remove and add keys, never more than 100 at once and not enough gaps to
        // compact: new keys take the slots of gaps or free ones.
        for round in 0..50 {
            m.remove(&int(round));
            m.insert(int(1000 + round), Value::Int(round));
            check(&m);
        }
        assert_eq!(m.entries.len(), 150);
        for i in 50..100 {
            assert_eq!(m.get(&int(i)), Some(&Value::Int(i)));
        }
        for round in 0..50 {
            assert_eq!(m.get(&int(round)), None);
            assert_eq!(m.get(&int(1000 + round)), Some(&Value::Int(round)));
        }
    }

    #[test]
    fn a_map_with_a_known_size_allocates_its_index_once() {
        let mut m = MapData::with_capacity(1000);
        let size = m.slots();
        let cap = m.entries.capacity();
        for i in 0..1000 {
            m.insert(text(i), Value::Int(i));
        }
        check(&m);
        assert_eq!(m.slots(), size);
        assert_eq!(m.entries.capacity(), cap);
    }

    #[test]
    fn every_key_with_the_same_hash_still_finds_each_value() {
        with_one_hash(|| {
            let n = if cfg!(miri) { 60i64 } else { 2000 };
            let mut m = MapData::default();
            // Each operation on a map of at most `n` entries probes at most the index's
            // size, 4n + 64, and a build of the index adds at most that much for each
            // entry, which the doublings make at most twice the work of the inserts.
            let bound = |ops: u64| ops * (4 * n as u64 + 64) * 3;
            let inserts = probes_of(|| {
                for i in 0..n {
                    m.insert(text(i), Value::Int(i));
                }
            });
            check(&m);
            assert!(
                inserts <= bound(n as u64),
                "{inserts} probes for {n} inserts"
            );
            let mut most = 0;
            for i in 0..2 * n {
                let p = probes_of(|| {
                    let want = (i < n).then_some(Value::Int(i));
                    assert_eq!(m.get(&text(i)), want.as_ref());
                });
                most = most.max(p);
            }
            assert!(
                most <= m.groups() as u64,
                "{most} groups read for one lookup"
            );
            for i in (0..n).step_by(3) {
                m.remove(&text(i));
            }
            check(&m);
            for i in 0..n {
                let want = (i % 3 != 0).then_some(Value::Int(i));
                assert_eq!(m.get(&text(i)), want.as_ref());
            }
            assert_eq!(
                m.iter().map(|(_, v)| v.as_int()).collect::<Vec<_>>(),
                (0..n).filter(|i| i % 3 != 0).collect::<Vec<_>>()
            );
        });
    }

    /// The probes of `n` new keys set and then each looked up once, of each key kind.
    fn work(n: u64) -> u64 {
        let mut total = 0;
        for key in [int, text] {
            let mut m = MapData::default();
            total += probes_of(|| {
                for i in 0..n as i64 {
                    m.insert(key(i), Value::Int(i));
                }
                for i in 0..n as i64 {
                    assert!(m.get(&key(i)).is_some());
                    assert!(m.get(&key(-1 - i)).is_none());
                }
            });
        }
        total
    }

    #[test]
    fn a_million_sets_and_lookups_take_probes_in_proportion() {
        let n = if cfg!(miri) { 400 } else { 1_000_000 };
        let small = work(n / 4);
        let large = work(n);
        assert!(
            large < 5 * small,
            "{small} probes at {}, {large} at {n}",
            n / 4
        );
        // About two probes for each operation.
        assert!(large < 4 * 3 * n * 2, "{large} probes");
    }

    #[test]
    fn the_note_adds_nothing_to_the_size_of_a_map() {
        // The entries, the index, and one word for the live count and the note.
        assert_eq!(std::mem::size_of::<MapData>(), 48);
    }

    fn bytes(i: i64) -> Key {
        Key(Value::Bytes(crate::items::Bytes::from_slice(
            format!("bytes {i}").as_bytes(),
        )))
    }

    /// The entries in insertion order.
    fn listed(m: &MapData) -> Vec<(Value, Value)> {
        m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    #[test]
    fn a_set_after_a_lookup_of_the_same_key_reads_no_index_and_hashes_nothing() {
        for key in [int, text, bytes] {
            // Without an index, with one, and with a large one.
            for n in [3i64, SMALL as i64 + 1, if cfg!(miri) { 40 } else { 5000 }] {
                let mut m = MapData::default();
                let mut plain = MapData::default();
                for i in 0..n {
                    m.insert(key(i), Value::Int(i));
                    plain.insert(key(i), Value::Int(i));
                }
                for i in (0..n).step_by(n as usize / 3) {
                    let found = m.value_noting(&key(i).0).cloned();
                    assert_eq!(found, Some(Value::Int(i)));
                    // No entry compared and no group read: the note names the entry.
                    let probes = probes_of(|| m.insert_noted(key(i), Value::Int(-i)));
                    assert_eq!(probes, 0, "{n} entries, key {i}");
                    plain.insert(key(i), Value::Int(-i));
                    check(&m);
                    assert_eq!(listed(&m), listed(&plain));
                    // The set used the note up: the next set of the key looks it up.
                    let probes = probes_of(|| m.insert_noted(key(i), Value::Int(6)));
                    assert!(probes > 0, "{n} entries, key {i}");
                    // A second lookup before a set takes the note away, and lookups
                    // note nothing more until a set.
                    let other = (i + 1) % n;
                    assert!(m.value_noting(&key(i).0).is_some());
                    assert!(m.value_noting(&key(other).0).is_some());
                    assert!(m.value_noting(&key(i).0).is_some());
                    let probes = probes_of(|| m.insert_noted(key(i), Value::Int(7)));
                    assert!(probes > 0, "{n} entries, key {i}");
                    plain.insert(key(i), Value::Int(7));
                    // That set lets lookups note again.
                    assert!(m.value_noting(&key(other).0).is_some());
                    let probes = probes_of(|| m.insert_noted(key(other), Value::Int(other)));
                    assert_eq!(probes, 0, "{n} entries, key {other}");
                    plain.insert(key(other), Value::Int(other));
                    // `value_mut` notes as `value_noting` does.
                    *m.value_mut(&key(i)).unwrap() = Value::Unit;
                    let probes = probes_of(|| m.insert_noted(key(i), Value::Int(8)));
                    assert_eq!(probes, 0, "{n} entries, key {i}");
                    plain.insert(key(i), Value::Int(8));
                    assert_eq!(listed(&m), listed(&plain));
                }
            }
        }
        // The two `Bool` keys.
        let mut m = MapData::default();
        m.insert(Key(Value::Bool(false)), Value::Int(0));
        m.insert(Key(Value::Bool(true)), Value::Int(1));
        assert!(m.value_noting(&Value::Bool(true)).is_some());
        let probes = probes_of(|| m.insert_noted(Key(Value::Bool(true)), Value::Int(2)));
        assert_eq!(probes, 0);
        assert_eq!(m.get(&Key(Value::Bool(false))), Some(&Value::Int(0)));
        assert_eq!(m.get(&Key(Value::Bool(true))), Some(&Value::Int(2)));
    }

    #[test]
    fn a_note_that_does_not_name_the_key_to_set_is_not_used() {
        let filled = |n: i64| {
            let mut m = MapData::default();
            for i in 0..n {
                m.insert(text(i), Value::Int(i));
            }
            m
        };
        for n in [4i64, 200] {
            // A lookup of one key, then a set of another key that is in the map.
            let mut m = filled(n);
            assert!(m.value_noting(&text(1).0).is_some());
            m.insert_noted(text(2), Value::Int(-2));
            assert_eq!(m.get(&text(1)), Some(&Value::Int(1)));
            assert_eq!(m.get(&text(2)), Some(&Value::Int(-2)));
            // Then a set of a new key, which goes last.
            assert!(m.value_noting(&text(1).0).is_some());
            m.insert_noted(text(n), Value::Int(n));
            assert_eq!(m.get(&text(1)), Some(&Value::Int(1)));
            assert_eq!(m.iter().last(), Some((&text(n).0, &Value::Int(n))));
            assert_eq!(m.len() as i64, n + 1);
            check(&m);
            // A lookup that finds nothing leaves the note of the lookup before it.
            assert!(m.value_noting(&text(3).0).is_some());
            assert!(m.value_noting(&text(-1).0).is_none());
            m.insert_noted(text(-1), Value::Int(-1));
            assert_eq!(m.get(&text(3)), Some(&Value::Int(3)));
            assert_eq!(m.get(&text(-1)), Some(&Value::Int(-1)));
            check(&m);
            // The key is removed between the lookup and the set: the entry is a gap,
            // and the key comes back as a new entry at the end.
            let mut m = filled(n);
            assert!(m.value_noting(&text(1).0).is_some());
            m.remove(&text(1));
            m.insert_noted(text(1), Value::Int(-1));
            assert_eq!(m.iter().last(), Some((&text(1).0, &Value::Int(-1))));
            assert_eq!(m.len() as i64, n);
            check(&m);
            // Other keys are removed between the two. With enough of them the entries
            // are compacted, and the number noted names no entry.
            let mut m = filled(n);
            assert!(m.value_noting(&text(n - 1).0).is_some());
            for i in 0..n - 2 {
                m.remove(&text(i));
            }
            assert_eq!((m.entries.len() as i64) < n, n == 200, "compacted");
            m.insert_noted(text(n - 1), Value::Int(-9));
            assert_eq!(
                listed(&m),
                [
                    (text(n - 2).0, Value::Int(n - 2)),
                    (text(n - 1).0, Value::Int(-9))
                ]
            );
            check(&m);
            // A copy has the note of its map, and each sets its own entries.
            let m = filled(n);
            assert!(m.value_noting(&text(2).0).is_some());
            let mut copy = m.clone();
            let probes = probes_of(|| copy.insert_noted(text(2), Value::Int(-2)));
            assert_eq!(probes, 0);
            assert_eq!(copy.get(&text(2)), Some(&Value::Int(-2)));
            assert_eq!(m.get(&text(2)), Some(&Value::Int(2)));
        }
        // A new map has no note, and a set of its first key is an insert.
        let mut m = MapData::default();
        m.insert_noted(int(5), Value::Int(50));
        m.insert_noted(int(5), Value::Int(51));
        assert_eq!(listed(&m), [(Value::Int(5), Value::Int(51))]);
    }

    #[test]
    fn lookups_and_sets_in_any_order_give_the_map_that_plain_inserts_give() {
        let runs = if cfg!(miri) { 2 } else { 300 };
        for seed in 1..=runs {
            let mut state = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut below = |n: u64| {
                state ^= state >> 12;
                state ^= state << 25;
                state ^= state >> 27;
                state.wrapping_mul(0x2545_F491_4F6C_DD1D) % n
            };
            let key = [int, text, bytes][below(3) as usize];
            // Few keys, so lookups hit, sets follow lookups of the same key and of
            // others, and removals compact the entries.
            let keys = 1 + below(40) as i64;
            let mut m = MapData::default();
            let mut plain = MapData::default();
            for step in 0..if cfg!(miri) { 120 } else { 2000 } {
                let k = below(keys as u64) as i64;
                match below(6) {
                    0 | 1 => {
                        let found = match below(4) {
                            0 => m.value_of(&key(k).0),
                            _ => m.value_noting(&key(k).0),
                        };
                        assert_eq!(found, plain.get(&key(k)));
                    }
                    2 => {
                        let had = m.value_mut(&key(k)).map(|v| v.clone());
                        assert_eq!(had.as_ref(), plain.get(&key(k)));
                    }
                    3 | 4 => {
                        m.insert_noted(key(k), Value::Int(step));
                        plain.insert(key(k), Value::Int(step));
                    }
                    _ => {
                        m.remove(&key(k));
                        plain.remove(&key(k));
                    }
                }
                assert_eq!(listed(&m), listed(&plain), "seed {seed}, step {step}");
            }
            check(&m);
        }
    }

    #[test]
    fn lookups_of_a_map_that_is_only_read_stop_writing_to_it() {
        let mut m = MapData::default();
        for i in 0..100 {
            m.insert(text(i), Value::Int(i));
        }
        let state = |m: &MapData| m.noted.0.load(Ordering::Relaxed);
        assert_eq!(state(&m), ARMED);
        // A key that is not in the map changes nothing.
        assert!(m.value_noting(&text(-1).0).is_none());
        assert_eq!(state(&m), ARMED);
        assert!(m.value_noting(&text(7).0).is_some());
        assert_eq!(state(&m), 7);
        assert!(m.value_noting(&text(7).0).is_some());
        assert_eq!(state(&m), OFF);
        for i in 0..100 {
            assert!(m.value_noting(&text(i).0).is_some());
            assert_eq!(state(&m), OFF);
        }
        // A copy of it is as it is, until a set of the copy.
        let mut copy = m.clone();
        assert!(copy.value_noting(&text(3).0).is_some());
        assert_eq!(state(&copy), OFF);
        copy.insert_noted(text(3), Value::Int(-3));
        assert_eq!(state(&copy), ARMED);
        assert_eq!(state(&m), OFF);
        // Threads that read one map leave it `OFF`, each after two lookups at most, and
        // every lookup finds its value.
        let mut shared = MapData::default();
        for i in 0..100 {
            shared.insert(int(i), Value::Int(2 * i));
        }
        let rounds = if cfg!(miri) { 3 } else { 2000 };
        std::thread::scope(|scope| {
            for t in 0..8 {
                let shared = &shared;
                scope.spawn(move || {
                    for i in 0..rounds * 100 {
                        let k = (i + t) % 100;
                        assert_eq!(
                            shared.value_noting(&Value::Int(k)),
                            Some(&Value::Int(2 * k))
                        );
                    }
                });
            }
        });
        assert_eq!(state(&shared), OFF);
        // The one that then owns it sets a key after a lookup with no probe.
        shared.insert_noted(int(5), Value::Int(0));
        assert!(shared.value_noting(&Value::Int(9)).is_some());
        let probes = probes_of(|| shared.insert_noted(int(9), Value::Int(-9)));
        assert_eq!(probes, 0);
        assert_eq!(shared.get(&int(9)), Some(&Value::Int(-9)));
        check(&shared);
    }

    #[test]
    fn a_debug_text_shows_the_entries_in_order() {
        let mut m = MapData::default();
        m.insert(int(2), Value::Int(20));
        m.insert(int(1), Value::Int(10));
        assert_eq!(
            format!("{m:?}"),
            "MapData { entries: [(Int(2), Int(20)), (Int(1), Int(10))] }"
        );
    }
}
