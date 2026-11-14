//! The table inside a map (`MapData`).
//!
//! Entries are a vector in insertion order. Each holds its key, its value, and the key's
//! hash (`hash.rs`), so growing the index and comparing keys never hash again, and a
//! lookup compares hashes before keys.
//!
//! Up to `SMALL` entries the map has no index, and a lookup scans the entries. Past it
//! the map keeps an index of a power-of-two number of slots, at least 32, never more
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

use crate::hash;
use crate::value::{Key, Value};

/// The most entries, gaps included, that a map keeps without an index. A lookup in a
/// map of this many entries scans them, comparing hashes first.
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
    hash: u64,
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

/// A map's entries in insertion order, and their index once there are more than
/// `SMALL` (see the module's notes).
#[derive(Clone, Default)]
pub struct MapData {
    entries: Vec<Entry>,
    /// Empty when the map has no index. Otherwise the tags of each group, one word a
    /// group, then the entry numbers of the slots, two to a word, the lower slot in the
    /// low half. It holds every entry that is not a gap.
    index: Box<[u64]>,
    /// Entries that are not gaps.
    len: usize,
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

/// Whether two keys of the types other than `Bytes` are equal. A gap's `Unit` equals no
/// key. A `Bytes` key is compared by `same_bytes_key` in a probe loop of its own
/// (`MapData::find_slot` and `MapData::place`): a `Bytes` arm here, which every probe inlines,
/// made the lookups of text keys 4% slower in instructions (`bench/lang` `wordfreq`).
#[inline(always)]
fn same_key(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        _ => false,
    }
}

/// Whether `a` is the `Bytes` key `b`. A gap's `Unit` is not.
fn same_bytes_key(a: &Value, b: &crate::value::Bytes) -> bool {
    matches!(a, Value::Bytes(x) if x == b)
}

/// Where a key is, or where a new one goes.
enum Place {
    /// The entry number of the key.
    Found(usize),
    /// The key is not in the map; with an index, the slot for it.
    New(usize),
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
        };
        if n > SMALL {
            m.index = new_index(index_size(n));
        }
        m
    }

    pub fn len(&self) -> usize {
        self.len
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

    /// The entry number of the key with `hash` for which `eq` is true, and its slot in
    /// the index (0 without one). `eq` must be false for `Unit`, the key of a gap.
    #[inline]
    fn find_by(&self, hash: u64, eq: impl Fn(&Value) -> bool) -> Option<(usize, usize)> {
        if self.index.is_empty() {
            let i = self.entries.iter().position(|e| {
                probe();
                e.hash == hash && eq(&e.key.0)
            })?;
            return Some((i, 0));
        }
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
                    if e.hash == hash && eq(&e.key.0) {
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
    fn find(&self, hash: u64, key: &Value) -> Option<usize> {
        Some(self.find_slot(hash, key)?.0)
    }

    /// `find_by` with the comparison for the type of `key`.
    #[inline]
    fn find_slot(&self, hash: u64, key: &Value) -> Option<(usize, usize)> {
        match key {
            Value::Bytes(b) => self.find_by(hash, |k| same_bytes_key(k, b)),
            _ => self.find_by(hash, |k| same_key(k, key)),
        }
    }

    /// The entry of `key`, or where it goes. One probe sequence for both.
    #[inline]
    fn place(&self, hash: u64, key: &Value) -> Place {
        match key {
            Value::Bytes(b) => self.place_by(hash, |k| same_bytes_key(k, b)),
            _ => self.place_by(hash, |k| same_key(k, key)),
        }
    }

    /// `place` with `eq` as the comparison, which is false for `Unit`, the key of a gap.
    #[inline]
    fn place_by(&self, hash: u64, eq: impl Fn(&Value) -> bool) -> Place {
        if self.index.is_empty() {
            return match self.find_by(hash, &eq) {
                Some((i, _)) => Place::Found(i),
                None => Place::New(0),
            };
        }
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
                    if e.hash == hash && eq(&e.key.0) {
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
                return Place::New(free.expect("a group with an EMPTY slot has a free slot"));
            }
            g = (g + 1) & mask;
        }
    }

    pub fn get(&self, key: &Key) -> Option<&Value> {
        self.value_of(&key.0)
    }

    /// The value for the key `key`, which the caller keeps: `get` without a `Key`.
    pub fn value_of(&self, key: &Value) -> Option<&Value> {
        let i = self.find(hash_of(key), key)?;
        Some(&self.entries[i].value)
    }

    /// The value for `key`, to change in place.
    pub fn value_mut(&mut self, key: &Key) -> Option<&mut Value> {
        let i = self.find(hash_of(&key.0), &key.0)?;
        Some(&mut self.entries[i].value)
    }

    /// The key with `hash` for which `eq` is true. `eq` must be false for `Unit`.
    pub(crate) fn key_by(&self, hash: u64, eq: impl Fn(&Value) -> bool) -> Option<&Value> {
        let (i, _) = self.find_by(hash, eq)?;
        Some(&self.entries[i].key.0)
    }

    /// Sets the value for `key`. A new key goes at the end; an existing key keeps its place.
    pub fn insert(&mut self, key: Key, value: Value) {
        self.insert_hashed(hash_of(&key.0), key, value);
    }

    /// `insert` of a key whose hash (`hash_of`) the caller has.
    #[inline]
    pub(crate) fn insert_hashed(&mut self, hash: u64, key: Key, value: Value) {
        debug_assert_eq!(hash, hash_of(&key.0));
        match self.place(hash, &key.0) {
            Place::Found(i) => self.entries[i].value = value,
            Place::New(slot) => self.push(hash, key, value, slot),
        }
    }

    /// Adds a new key at the end. `slot` is the free slot of the index for it.
    fn push(&mut self, hash: u64, key: Key, value: Value, slot: usize) {
        let i = self.entries.len();
        // Entry numbers are `u32`. A map of 4 billion entries of 40 bytes would need
        // 160 GB.
        assert!(
            i <= u32::MAX as usize,
            "a map has more than 4,294,967,296 entries"
        );
        self.entries.push(Entry { hash, key, value });
        self.len += 1;
        if self.index.is_empty() {
            if self.entries.len() > SMALL {
                self.build_index();
            }
        } else if 2 * self.entries.len() > self.slots() {
            self.build_index();
        } else {
            self.set_slot(slot, tag_of(hash), i);
        }
    }

    /// Builds the index again for the entries, from their stored hashes, or drops it
    /// when they fit in `SMALL`.
    fn build_index(&mut self) {
        if self.entries.len() <= SMALL {
            self.index = Box::default();
            return;
        }
        let slots = index_size(self.entries.len());
        let mut index = new_index(slots);
        let groups = slots / GROUP;
        let mask = groups - 1;
        for (i, e) in self.entries.iter().enumerate() {
            if e.is_gap() {
                continue;
            }
            let mut g = e.hash as usize & mask;
            let at = loop {
                probe();
                let open = empties(index[g]);
                if open != 0 {
                    break g * GROUP + first(open);
                }
                g = (g + 1) & mask;
            };
            set_slot(&mut index, groups, at, tag_of(e.hash), i);
        }
        self.index = index;
    }

    pub fn remove(&mut self, key: &Key) {
        let Some((i, at)) = self.find_slot(hash_of(&key.0), &key.0) else {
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
        if self.entries.len() > 2 * self.len + 8 {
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
                .find(e.hash, &e.key.0)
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
        assert_eq!(m.len, m.entries.iter().filter(|e| !e.is_gap()).count());
        if m.index.is_empty() {
            assert!(m.entries.len() <= SMALL);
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
            assert_eq!(tag, tag_of(m.entries[i].hash));
            seen[i] = true;
        }
        assert!(used <= m.entries.len());
        for (i, e) in m.entries.iter().enumerate() {
            assert!(e.is_gap() || seen[i], "entry {i} is not in the index");
            assert!(e.is_gap() || e.hash == hash_of(&e.key.0));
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
        for i in 0..1000 {
            m.insert(int(i), Value::Int(i));
            check(&m);
        }
        for i in 0..998 {
            m.remove(&int(i));
            check(&m);
        }
        assert_eq!(m.len(), 2);
        assert!(m.index.is_empty(), "{} entries", m.entries.len());
        assert_eq!(
            m.iter().map(|(k, _)| k.as_int()).collect::<Vec<_>>(),
            [998, 999]
        );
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
            let n = 2000i64;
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
        let small = work(250_000);
        let large = work(1_000_000);
        assert!(
            large < 5 * small,
            "{small} probes at 250,000, {large} at 1,000,000"
        );
        // About two probes for each operation.
        assert!(large < 4 * 3 * 1_000_000 * 2, "{large} probes");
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
