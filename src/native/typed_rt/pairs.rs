//! Share repeated two-field case payloads within one native run.
//! Constructors still evaluate both arguments. The enclosing case keeps
//! its own tag. Only its immutable fields can share storage.
use crate::value::{Fields, Value};

const LIMIT: usize = 64;

#[derive(Default)]
pub(super) struct Pairs {
    table: Option<Box<Table>>,
    misses: usize,
}

struct Table {
    entries: [Option<Fields>; LIMIT * 2],
    // Repeated pairs of empty cases need only two tag comparisons. The
    // table still owns the entry so a parent can find it in `known`.
    empty: Option<(u16, u16, usize)>,
}

impl Pairs {
    #[inline]
    pub(super) fn make(&mut self, a: Value, b: Value) -> Fields {
        // Stop probing on high-cardinality inputs. Count rejected pairs
        // too, so the linear membership check has a fixed total cost.
        if self.misses == LIMIT {
            return Fields::from([a, b]);
        }
        if let (Value::Variant(x, None), Value::Variant(y, None)) = (&a, &b)
            && let Some(table) = &self.table
            && let Some((left, right, slot)) = table.empty
            && (*x, *y) == (left, right)
        {
            return table.entries[slot]
                .as_ref()
                .expect("cached slot stays occupied")
                .clone();
        }
        let (Some(x), Some(y)) = (key(&a), key(&b)) else {
            return Fields::from([a, b]);
        };
        let cache = self.table.get_or_insert_with(|| {
            Box::new(Table {
                entries: std::array::from_fn(|_| None),
                empty: None,
            })
        });
        let table = &mut cache.entries;
        let hash = (x.rotate_left(23) ^ y).wrapping_mul(0x9e3779b97f4a7c15);
        let mut i = (hash >> (64 - table.len().ilog2())) as usize;
        // At most half the slots are occupied. A hash match alone never
        // establishes equality, even for two scalar values.
        while let Some(fields) = &table[i] {
            if same(&a, &fields[0]) && same(&b, &fields[1]) {
                return fields.clone();
            }
            i = (i + 1) % table.len();
        }
        self.misses += 1;
        // Keep a child with a payload only if this table already holds it.
        // This bounds retained storage to LIMIT pairs, even if a child
        // from outside the table owns a large graph or an open resource.
        let known = |v: &Value| match v {
            Value::Variant(_, Some(child)) => {
                table.iter().flatten().any(|f| f.same_allocation(child))
            }
            _ => true,
        };
        let insert = known(&a) && known(&b);
        let fields = Fields::from([a, b]);
        if insert {
            if let [Value::Variant(x, None), Value::Variant(y, None)] = &*fields {
                cache.empty = Some((*x, *y, i));
            }
            table[i] = Some(fields.clone());
        }
        fields
    }
}

fn key(v: &Value) -> Option<u64> {
    Some(match v {
        Value::Variant(tag, child) => {
            u64::from(*tag) ^ child.as_ref().map_or(0, |f| f.as_ptr() as u64)
        }
        Value::Int(n) => *n as u64,
        Value::Bool(b) => u64::from(*b),
        Value::Unit => 0,
        _ => return None,
    })
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Variant(x, f), Value::Variant(y, g)) => {
            x == y && f.as_ref().map(Fields::as_ptr) == g.as_ref().map(Fields::as_ptr)
        }
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Unit, Value::Unit) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_requires_both_values_and_their_tags_even_on_a_hash_collision() {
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
