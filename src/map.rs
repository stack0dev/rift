//! The table inside a map (`MapData`).
//!
//! Entries are a vector in insertion order. Each holds its key, its value, and the key's
//! hash (`hash.rs`), so growing the index and comparing keys never hash again, and a
//! lookup compares hashes before keys.
//!
//! Up to `SMALL` entries the map has no index, and a lookup scans the entries. Past it
//! the map keeps an index: a power-of-two array of entry numbers (`u32`, `EMPTY` for a
//! free slot), filled by linear probing from the low bits of the hash, and never more
//! than half full, so a lookup probes about two slots. The index holds no keys.
//!
//! Removing a key leaves a gap: the entry's key and value become `Unit`, and the slot of
//! the index that points to it stays, so the probes that pass over it still reach the
//! keys after it. A gap's slot is used again by the next new key that probes past it.
//! When gaps outnumber the entries by more than 8, the entries are compacted and the
//! index is built again from the stored hashes, or dropped when the entries fit in
//! `SMALL`.
//!
//! The bound when hashes collide: the index is never full, so a lookup ends at a free
//! slot after at most the index's size of probes, which is at most four times the number
//! of entries plus 64. A build of the index places each entry with at most that many
//! probes too, and happens only when the entries double or are compacted, so even if
//! every key had the same hash, each operation costs work in proportion to the map's
//! size, and results stay right. `every_key_with_the_same_hash_still_finds_each_value`
//! tests it.
//!
//! No `unsafe`.

use crate::hash;
use crate::value::{Key, Value};

/// The most entries, gaps included, that a map keeps without an index. A lookup in a
/// map of this many entries scans them, comparing hashes first.
pub const SMALL: usize = 8;

/// A free slot of the index.
const EMPTY: u32 = u32::MAX;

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
    /// Empty when the map has no index. When not empty, it holds every entry that is
    /// not a gap.
    index: Box<[u32]>,
    /// Entries that are not gaps.
    len: usize,
}

/// The hash of a key: a `Bool`, an integer, or a text.
#[inline]
pub fn hash_of(key: &Value) -> u64 {
    match key {
        Value::Int(i) => hash::int(*i as u64),
        Value::Text(t) => hash::bytes(t.as_str().as_bytes()),
        Value::Bool(b) => hash::int(*b as u64),
        other => panic!("{other:?} is not a map key; the checker should prevent this"),
    }
}

/// Whether two keys are equal. A gap's `Unit` equals no key.
#[inline(always)]
fn same_key(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Text(x), Value::Text(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        _ => false,
    }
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
    /// Probes on this thread: entries a scan compares and slots of an index read.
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

/// The index size for `n` entries: a power of two of at least twice `n`.
fn index_size(n: usize) -> usize {
    (2 * n).next_power_of_two()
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
            m.index = vec![EMPTY; index_size(n)].into_boxed_slice();
        }
        m
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The entry number of the key with `hash` for which `eq` is true. `eq` must be
    /// false for `Unit`, the key of a gap.
    #[inline]
    fn find_by(&self, hash: u64, eq: impl Fn(&Value) -> bool) -> Option<usize> {
        if self.index.is_empty() {
            return self.entries.iter().position(|e| {
                probe();
                e.hash == hash && eq(&e.key.0)
            });
        }
        let mask = self.index.len() - 1;
        let mut at = hash as usize & mask;
        loop {
            probe();
            let i = self.index[at];
            if i == EMPTY {
                return None;
            }
            let e = &self.entries[i as usize];
            if e.hash == hash && eq(&e.key.0) {
                return Some(i as usize);
            }
            at = (at + 1) & mask;
        }
    }

    #[inline]
    fn find(&self, hash: u64, key: &Value) -> Option<usize> {
        self.find_by(hash, |k| same_key(k, key))
    }

    /// The entry of `key`, or where it goes. One probe sequence for both.
    #[inline]
    fn place(&self, hash: u64, key: &Value) -> Place {
        if self.index.is_empty() {
            return match self.find(hash, key) {
                Some(i) => Place::Found(i),
                None => Place::New(0),
            };
        }
        let mask = self.index.len() - 1;
        let mut at = hash as usize & mask;
        // The first slot that points to a gap, which the new key can take.
        let mut free = None;
        loop {
            probe();
            let i = self.index[at];
            if i == EMPTY {
                return Place::New(free.unwrap_or(at));
            }
            let e = &self.entries[i as usize];
            if e.hash == hash && same_key(&e.key.0, key) {
                return Place::Found(i as usize);
            }
            if free.is_none() && e.is_gap() {
                free = Some(at);
            }
            at = (at + 1) & mask;
        }
    }

    pub fn get(&self, key: &Key) -> Option<&Value> {
        let i = self.find(hash_of(&key.0), &key.0)?;
        Some(&self.entries[i].value)
    }

    /// The value for `key`, to change in place.
    pub fn value_mut(&mut self, key: &Key) -> Option<&mut Value> {
        let i = self.find(hash_of(&key.0), &key.0)?;
        Some(&mut self.entries[i].value)
    }

    /// The key with `hash` for which `eq` is true. `eq` must be false for `Unit`.
    pub(crate) fn key_by(&self, hash: u64, eq: impl Fn(&Value) -> bool) -> Option<&Value> {
        let i = self.find_by(hash, eq)?;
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
        // Entry numbers are `u32`, and `EMPTY` is not one. A map of 4 billion entries of
        // 40 bytes would need 160 GB.
        assert!(
            i < EMPTY as usize,
            "a map has more than 4,294,967,294 entries"
        );
        self.entries.push(Entry { hash, key, value });
        self.len += 1;
        if self.index.is_empty() {
            if self.entries.len() > SMALL {
                self.build_index();
            }
        } else if 2 * self.entries.len() > self.index.len() {
            self.build_index();
        } else {
            self.index[slot] = i as u32;
        }
    }

    /// Builds the index again for the entries, from their stored hashes, or drops it
    /// when they fit in `SMALL`.
    fn build_index(&mut self) {
        if self.entries.len() <= SMALL {
            self.index = Box::default();
            return;
        }
        let mut index = vec![EMPTY; index_size(self.entries.len())].into_boxed_slice();
        let mask = index.len() - 1;
        for (i, e) in self.entries.iter().enumerate() {
            if e.is_gap() {
                continue;
            }
            let mut at = e.hash as usize & mask;
            loop {
                probe();
                if index[at] == EMPTY {
                    break;
                }
                at = (at + 1) & mask;
            }
            index[at] = i as u32;
        }
        self.index = index;
    }

    pub fn remove(&mut self, key: &Key) {
        let Some(i) = self.find(hash_of(&key.0), &key.0) else {
            return;
        };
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

impl PartialEq for MapData {
    /// Two maps are equal when they have the same keys with equal values, in any order.
    fn eq(&self, other: &MapData) -> bool {
        self.len() == other.len()
            && self.entries.iter().filter(|e| !e.is_gap()).all(|e| {
                other
                    .find(e.hash, &e.key.0)
                    .is_some_and(|i| other.entries[i].value == e.value)
            })
    }
}

impl std::fmt::Debug for MapData {
    /// The entries in insertion order. The hashes and the index are left out: they
    /// depend on the process's secret.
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
    /// `SMALL` entries, and that an index holds every live entry once and is at most half
    /// full.
    fn check(m: &MapData) {
        assert_eq!(m.len, m.entries.iter().filter(|e| !e.is_gap()).count());
        if m.index.is_empty() {
            assert!(m.entries.len() <= SMALL);
            return;
        }
        assert!(m.index.len().is_power_of_two());
        assert!(2 * m.entries.len() <= m.index.len());
        let mut seen = vec![false; m.entries.len()];
        for &i in m.index.iter().filter(|&&i| i != EMPTY) {
            assert!(!seen[i as usize], "entry {i} is in the index twice");
            seen[i as usize] = true;
        }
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
        let size = m.index.len();
        let cap = m.entries.capacity();
        for i in 0..1000 {
            m.insert(text(i), Value::Int(i));
        }
        check(&m);
        assert_eq!(m.index.len(), size);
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
            assert!(most <= m.index.len() as u64, "{most} probes for one lookup");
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
