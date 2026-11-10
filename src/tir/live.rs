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
    pub(super) fn with_room(n: usize) -> Values {
        Values(vec![0; n.div_ceil(64)])
    }

    pub fn contains(&self, v: Val) -> bool {
        let i = v.0 as usize;
        self.0[i / 64] & (1 << (i % 64)) != 0
    }

    pub(super) fn insert(&mut self, v: Val) {
        let i = v.0 as usize;
        self.0[i / 64] |= 1 << (i % 64);
    }

    pub(super) fn remove(&mut self, v: Val) {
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
            let mut rest = bits;
            std::iter::from_fn(move || {
                let b = (rest != 0).then(|| rest.trailing_zeros())?;
                rest &= rest - 1;
                Some(Val(w as u32 * 64 + b))
            })
        })
    }
}

/// The live values at the start and at the end of each block, by block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Liveness {
    pub live_in: Vec<Values>,
    pub live_out: Vec<Values>,
}

/// The live values of `func`'s blocks. Each block's own effect is found once: the values
/// it reads before defining them (`reads`) and the values it defines, parameters
/// included (`defines`). A block's live-in set is then `reads` and its live-out set
/// without `defines`. The sets grow until no block's set changes, which takes one pass
/// more than the deepest loop nesting.
pub fn liveness(func: &Func) -> Liveness {
    let n = func.kinds.len();
    let blocks = func.blocks.len();
    let mut reads = Vec::with_capacity(blocks);
    let mut defines = Vec::with_capacity(blocks);
    for b in &func.blocks {
        let mut r = Values::with_room(n);
        let mut d = Values::with_room(n);
        for (v, _) in b.end.operands() {
            r.insert(v);
        }
        for inst in b.insts.iter().rev() {
            if let Some(v) = inst.dst {
                r.remove(v);
                d.insert(v);
            }
            for (v, _) in inst.op.operands() {
                r.insert(v);
            }
        }
        for &p in &b.params {
            r.remove(p);
            d.insert(p);
        }
        reads.push(r);
        defines.push(d);
    }
    let mut live_in = vec![Values::with_room(n); blocks];
    let mut live_out = vec![Values::with_room(n); blocks];
    let mut out = Values::with_room(n);
    loop {
        let mut changed = false;
        for (bi, b) in func.blocks.iter().enumerate().rev() {
            out.0.fill(0);
            for t in b.end.targets() {
                out.add_all(&live_in[t.block.0 as usize]);
            }
            changed |= live_out[bi].add_all(&out);
            let words = (live_in[bi].0.iter_mut()).zip(&reads[bi].0);
            for ((i, &r), (&o, &d)) in words.zip(out.0.iter().zip(&defines[bi].0)) {
                let new = *i | r | (o & !d);
                changed |= new != *i;
                *i = new;
            }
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
