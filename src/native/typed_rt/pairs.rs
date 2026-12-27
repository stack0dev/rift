//! Share repeated two-field case payloads within one native run.
//! Constructors still evaluate both arguments. The enclosing case keeps
//! its own tag. Only its immutable fields can share storage.
use crate::value::{Fields, Value};

const LIMIT: usize = 64;
/// The slots of the table. At most half are occupied, so a probe ends.
const SLOTS: usize = LIMIT * 2;

#[derive(Default)]
pub(super) struct Pairs {
    table: Option<Box<[Option<Entry>; SLOTS]>>,
    misses: usize,
}

struct Entry {
    id: PairId,
    fields: Fields,
}

/// Which two values a pair holds: their kinds and case tags in the first word, then the
/// word of each. Equal only for equal pairs, because a child is named by its address and
/// the entry's fields keep that child alive.
#[derive(Clone, Copy, PartialEq)]
struct PairId([u64; 3]);

impl PairId {
    /// None when a value is neither a case nor a scalar the table keeps.
    #[inline(always)]
    fn of(a: &Value, b: &Value) -> Option<PairId> {
        let ((kind_a, a), (kind_b, b)) = (id(a)?, id(b)?);
        Some(PairId([u64::from(kind_a) << 32 | u64::from(kind_b), a, b]))
    }

    /// Where the probe for this pair starts.
    #[inline(always)]
    fn slot(self) -> usize {
        let [kinds, a, b] = self.0;
        let hash = (kinds ^ a.rotate_left(23) ^ b).wrapping_mul(0x9e3779b97f4a7c15);
        (hash >> (64 - SLOTS.ilog2())) as usize
    }
}

/// The kind of a value, with its tag for a case, and its word.
#[inline(always)]
fn id(v: &Value) -> Option<(u32, u64)> {
    Some(match v {
        Value::Variant(tag, child) => (
            1 << 16 | u32::from(*tag),
            child.as_ref().map_or(0, |f| f.as_ptr() as u64),
        ),
        Value::Int(n) => (1, *n as u64),
        Value::Bool(b) => (2, u64::from(*b)),
        Value::Unit => (3, 0),
        _ => return None,
    })
}

impl Pairs {
    /// Whether the table is not searched any more: the program makes many different pairs.
    /// Rejected pairs count too, so the linear membership check has a fixed total cost.
    #[inline(always)]
    pub(super) fn is_full(&self) -> bool {
        self.misses == LIMIT
    }

    /// The fields of an earlier pair of the same values, when the table has them. They
    /// hold a reference to what `a` and `b` refer to. Inline: this runs once for each
    /// case with two values.
    #[inline(always)]
    pub(super) fn find(&self, a: &Value, b: &Value) -> Option<Fields> {
        let (table, id) = (self.table.as_ref()?, PairId::of(a, b)?);
        let mut i = id.slot();
        // A hash match alone never establishes equality, even for two scalar values.
        while let Some(entry) = &table[i] {
            if entry.id == id {
                return Some(entry.fields.clone());
            }
            i = (i + 1) % SLOTS;
        }
        None
    }

    /// New fields `a` and `b`, a pair that `find` did not find in a table that is not full.
    #[inline(always)]
    pub(super) fn add(&mut self, a: Value, b: Value) -> Fields {
        match PairId::of(&a, &b) {
            Some(id) => self.add_new(id, a, b),
            None => Fields::from([a, b]),
        }
    }

    /// Makes the fields of a pair the table does not have, and keeps them if it may.
    #[cold]
    #[inline(never)]
    fn add_new(&mut self, id: PairId, a: Value, b: Value) -> Fields {
        self.misses += 1;
        let table = self
            .table
            .get_or_insert_with(|| Box::new([const { None }; SLOTS]));
        // Keep a child with a payload only if this table already holds it.
        // This bounds retained storage to LIMIT pairs, even if a child
        // from outside the table owns a large graph or an open resource.
        let known = |v: &Value| match v {
            Value::Variant(_, Some(child)) => {
                (table.iter().flatten()).any(|e| e.fields.same_allocation(child))
            }
            _ => true,
        };
        let keep = known(&a) && known(&b);
        let fields = Fields::from([a, b]);
        if keep {
            let mut i = id.slot();
            while table[i].is_some() {
                i = (i + 1) % SLOTS;
            }
            table[i] = Some(Entry {
                id,
                fields: fields.clone(),
            });
        }
        fields
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Pairs {
        /// The fields `a` and `b`, found or added, as `rt_make_pair` makes them.
        fn make(&mut self, a: Value, b: Value) -> Fields {
            match self.find(&a, &b) {
                _ if self.is_full() => Fields::from([a, b]),
                Some(fields) => fields,
                None => self.add(a, b),
            }
        }
    }

    #[test]
    fn a_match_requires_both_values_and_their_kinds() {
        let mut pairs = Pairs::default();
        let first = pairs.make(Value::Int(0), Value::Bool(false));
        let same = pairs.make(Value::Int(0), Value::Bool(false));
        assert!(same.same_allocation(&first));
        for (a, b) in [
            (Value::Unit, Value::Bool(false)),
            (Value::Int(0), Value::Int(0)),
            (Value::Int(0), Value::Variant(0, None)),
            (Value::Bool(false), Value::Int(0)),
        ] {
            let next = pairs.make(a.clone(), b.clone());
            assert!(!first.same_allocation(&next));
            assert_eq!(&*next, &[a, b]);
        }
    }

    #[test]
    fn pairs_whose_probes_start_at_one_slot_are_told_apart() {
        let slot = |n| PairId::of(&Value::Int(n), &Value::Unit).unwrap().slot();
        // The last slot, so that the probe goes on at the first.
        let ints: Vec<i64> = (0..).filter(|n| slot(*n) == SLOTS - 1).take(5).collect();
        let mut pairs = Pairs::default();
        let mut make = |n| pairs.make(Value::Int(n), Value::Unit);
        let first: Vec<Fields> = ints.iter().map(|n| make(*n)).collect();
        for (n, fields) in ints.iter().zip(&first) {
            assert_eq!(&**fields, &[Value::Int(*n), Value::Unit]);
            assert!(make(*n).same_allocation(fields));
        }
        assert_eq!(pairs.misses, ints.len());
    }

    #[test]
    fn empty_cases_share_only_when_both_tags_match_in_order() {
        let mut pairs = Pairs::default();
        let case = |tag| Value::Variant(tag, None);
        let a = pairs.make(case(1), case(2));
        assert!(a.same_allocation(&pairs.make(case(1), case(2))));
        for (x, y) in [(1, 3), (3, 2), (2, 1)] {
            let b = pairs.make(case(x), case(y));
            assert!(!a.same_allocation(&b));
            assert_eq!(&*b, &[case(x), case(y)]);
        }
        assert!(a.same_allocation(&pairs.make(case(1), case(2))));
    }

    #[test]
    fn shared_children_keep_their_tags_and_outlive_the_table() {
        let mut pairs = Pairs::default();
        let leaf = || Value::Variant(1, None);
        let child = pairs.make(leaf(), leaf());
        let wrap = |tag| Value::Variant(tag, Some(child.clone()));
        let a = pairs.make(wrap(3), leaf());
        let b = pairs.make(wrap(3), leaf());
        let c = pairs.make(wrap(4), leaf());
        assert!(a.same_allocation(&b));
        assert!(!a.same_allocation(&c));
        drop(pairs);
        assert_eq!(&*a, &[wrap(3), leaf()]);
        assert_eq!(&*c, &[wrap(4), leaf()]);
    }

    #[test]
    fn foreign_payloads_are_never_retained_and_probes_stop_at_the_limit() {
        let mut pairs = Pairs::default();
        let foreign = Fields::from([Value::text("outside")]);
        for i in 0..=LIMIT {
            let child = Value::Variant(2, Some(foreign.clone()));
            drop(pairs.make(child, Value::Int(i as i64)));
            assert_eq!(foreign.count(), 1);
        }
        assert_eq!(pairs.misses, LIMIT);
        let a = pairs.make(Value::Int(1), Value::Unit);
        let b = pairs.make(Value::Int(1), Value::Unit);
        assert!(!a.same_allocation(&b));
    }
}
