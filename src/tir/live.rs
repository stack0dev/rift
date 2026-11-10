//! Which values are live at the start and at the end of each block: a value is live
//! where a later use can still read it. Machine code uses this to give values
//! registers (`native::regs`).
//!
//! A jump's arguments are uses at the end of the jumping block, and a block's
//! parameters are defined at its start, so they are not live into it.

use super::{Func, Val};

/// A set of values, as bits by `Val`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Values(Vec<u64>);

impl Values {
    fn with_room(n: usize) -> Values {
        Values(vec![0; n.div_ceil(64)])
    }

    pub fn contains(&self, v: Val) -> bool {
        let i = v.0 as usize;
        self.0[i / 64] & (1 << (i % 64)) != 0
    }

    fn insert(&mut self, v: Val) {
        let i = v.0 as usize;
        self.0[i / 64] |= 1 << (i % 64);
    }

    fn remove(&mut self, v: Val) {
        let i = v.0 as usize;
        self.0[i / 64] &= !(1 << (i % 64));
    }

    /// Adds every value of `other`, and returns whether that changed the set.
    fn add_all(&mut self, other: &Values) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            let new = *a | b;
            changed |= new != *a;
            *a = new;
        }
        changed
    }

    /// The values in the set, in order.
    pub fn iter(&self) -> impl Iterator<Item = Val> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &bits)| {
            (0..64)
                .filter(move |b| bits & (1 << b) != 0)
                .map(move |b| Val((w * 64 + b) as u32))
        })
    }
}

/// The live values at the start and at the end of each block, by block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Liveness {
    pub live_in: Vec<Values>,
    pub live_out: Vec<Values>,
}

/// The live values of `func`'s blocks. The sets grow until no block's set changes,
/// which takes one pass more than the deepest loop nesting.
pub fn liveness(func: &Func) -> Liveness {
    let n = func.kinds.len();
    let blocks = func.blocks.len();
    let mut live_in = vec![Values::with_room(n); blocks];
    let mut live_out = vec![Values::with_room(n); blocks];
    loop {
        let mut changed = false;
        for (bi, b) in func.blocks.iter().enumerate().rev() {
            let mut out = Values::with_room(n);
            for t in b.end.targets() {
                out.add_all(&live_in[t.block.0 as usize]);
            }
            let mut live = out.clone();
            for v in b.end.uses() {
                live.insert(v);
            }
            for inst in b.insts.iter().rev() {
                if let Some(d) = inst.dst {
                    live.remove(d);
                }
                for v in inst.op.uses() {
                    live.insert(v);
                }
            }
            for &p in &b.params {
                live.remove(p);
            }
            changed |= live_out[bi].add_all(&out);
            changed |= live_in[bi].add_all(&live);
        }
        if !changed {
            return Liveness { live_in, live_out };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    fn set(s: &Values) -> Vec<u32> {
        s.iter().map(|v| v.0).collect()
    }

    #[test]
    fn a_loop_keeps_its_bound_live_and_its_parameters_out_of_its_header() {
        // The printed form is in `the_printed_form_of_a_loop_with_a_var_stays_the_same`:
        // v0 is `n`, and b1(v3, v4) is the loop's header.
        let src = "module t

function count(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    if i % 3 == 0 {
      i = i + 1
      continue
    }
    total = total + i
    i = i + 1
  }
  return total
}
";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let id = ws.lookup("t", "count").unwrap();
        let live = liveness(ws.typed(id).unwrap());
        // A jump's arguments are read at the jump, so they are not live out of it.
        assert_eq!(set(&live.live_in[0]), [0]);
        assert_eq!(set(&live.live_out[0]), [0]);
        assert_eq!(set(&live.live_in[1]), [0]);
        assert_eq!(set(&live.live_out[1]), [0, 3, 4]);
        // b3 and b4 jump back to the header with new values.
        assert_eq!(set(&live.live_in[3]), [0, 3, 4]);
        assert_eq!(set(&live.live_out[3]), [0]);
        assert_eq!(set(&live.live_out[4]), [0]);
        // b5 returns `total`.
        assert_eq!(set(&live.live_in[5]), [3]);
        assert!(set(&live.live_out[5]).is_empty());
    }
}
