//! Which values are live at the start and at the end of each block: a value is live
//! where a later use can still read it. Machine code uses this to give values
//! registers (`native::regs`).
//!
//! A jump's arguments are uses at the end of the jumping block, and a block's
//! parameters are defined at its start, so they are not live into it.

use super::{Func, Val};

/// How many words of bits a set holds without allocating.
const INLINE: usize = 2;

/// A set of values, as bits by `Val`. A function with at most `64 * INLINE` values
/// keeps its sets inline, so most sets need no allocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values(Words);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Words {
    Inline([u64; INLINE]),
    Heap(Vec<u64>),
}

impl Default for Values {
    fn default() -> Values {
        Values(Words::Inline([0; INLINE]))
    }
}

impl Values {
    pub(super) fn with_room(n: usize) -> Values {
        let words = n.div_ceil(64);
        if words <= INLINE {
            Values::default()
        } else {
            Values(Words::Heap(vec![0; words]))
        }
    }

    fn words(&self) -> &[u64] {
        match &self.0 {
            Words::Inline(w) => w,
            Words::Heap(w) => w,
        }
    }

    fn words_mut(&mut self) -> &mut [u64] {
        match &mut self.0 {
            Words::Inline(w) => w,
            Words::Heap(w) => w,
        }
    }

    pub fn contains(&self, v: Val) -> bool {
        let i = v.0 as usize;
        self.words()[i / 64] & (1 << (i % 64)) != 0
    }

    pub(super) fn insert(&mut self, v: Val) {
        let i = v.0 as usize;
        self.words_mut()[i / 64] |= 1 << (i % 64);
    }

    pub(super) fn remove(&mut self, v: Val) {
        let i = v.0 as usize;
        self.words_mut()[i / 64] &= !(1 << (i % 64));
    }

    fn add_all(&mut self, other: &Values) {
        for (a, b) in self.words_mut().iter_mut().zip(other.words()) {
            *a |= b;
        }
    }

    /// Adds the values of `out` that this block does not define.
    fn add_flow(&mut self, out: &Values, defines: &Values) -> bool {
        let mut changed = false;
        let sources = out.words().iter().zip(defines.words());
        for (i, (&o, &d)) in self.words_mut().iter_mut().zip(sources) {
            let new = *i | (o & !d);
            changed |= new != *i;
            *i = new;
        }
        changed
    }

    /// Keeps only the values that are in `other` too, and returns whether that changed
    /// the set.
    pub(super) fn keep_common(&mut self, other: &Values) -> bool {
        let mut changed = false;
        for (a, b) in self.words_mut().iter_mut().zip(other.words()) {
            let new = *a & b;
            changed |= new != *a;
            *a = new;
        }
        changed
    }

    /// The lowest value in one set and not the other.
    pub(super) fn first_difference(&self, other: &Values) -> Option<Val> {
        let mut words = self.words().iter().zip(other.words()).enumerate();
        let (w, bits) = words.find_map(|(w, (a, b))| (a ^ b != 0).then_some((w, a ^ b)))?;
        Some(Val((w * 64) as u32 + bits.trailing_zeros()))
    }

    /// The values in the set, in order.
    pub fn iter(&self) -> impl Iterator<Item = Val> + '_ {
        self.words().iter().enumerate().flat_map(|(w, &bits)| {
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
/// without `defines`. Start with the local reads. Each pass can only add values,
/// so keep both sets and propagate changes in reverse block order.
pub fn liveness(func: &Func) -> Liveness {
    liveness_with_roots(func, &[])
}

/// The live values of `func`'s blocks, where a use of a borrowed value is also a use of
/// its root (`roots`, by `Val`, from `Func::roots`): a root stays live while a value
/// borrowed from it can be read, so `own` gives the root up after that value's last use.
pub(super) fn liveness_with_roots(func: &Func, roots: &[Option<Val>]) -> Liveness {
    let root = |v: Val| roots.get(v.0 as usize).copied().flatten();
    let n = func.kinds.len();
    let blocks = func.blocks.len();
    let mut live_in = Vec::with_capacity(blocks);
    let mut defines = Vec::with_capacity(blocks);
    for b in &func.blocks {
        let mut r = Values::with_room(n);
        let mut d = Values::with_room(n);
        b.end.each_operand(|v, _| r.insert(v));
        for inst in b.insts.iter().rev() {
            if let Some(v) = inst.dst {
                r.remove(v);
                d.insert(v);
            }
            inst.op.each_operand(|v, _| {
                r.insert(v);
                if let Some(h) = root(v) {
                    r.insert(h);
                }
            });
        }
        for &p in &b.params {
            r.remove(p);
            d.insert(p);
        }
        live_in.push(r);
        defines.push(d);
    }
    let mut live_out = vec![Values::with_room(n); blocks];
    loop {
        let mut repeat = false;
        let mut read_through = 0;
        for (bi, b) in func.blocks.iter().enumerate().rev() {
            let out = &mut live_out[bi];
            for t in b.end.each_target() {
                let target = t.block.0 as usize;
                out.add_all(&live_in[target]);
                if target <= bi {
                    read_through = read_through.max(target + 1);
                }
            }
            // Only a jump already visited in this pass can have read an
            // older set. With forward jumps alone one pass suffices.
            if live_in[bi].add_flow(out, &defines[bi]) && bi < read_through {
                repeat = true;
            }
        }
        if !repeat {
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
    fn backward_jumps_propagate_a_read_across_multiple_passes() {
        use crate::tir::{Block, BlockId, End, Target};

        let src = "module t\nfunction keep(n: I64) -> I64 { return n }\n";
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let mut f = ws.typed(ws.lookup("t", "keep").unwrap()).unwrap().clone();
        // 0 -> 3 -> 2 -> 1 -> 4. A reverse pass visits each of 3 and 2
        // before its successor. Exercise both representations of Values.
        for value in [0, 64 * INLINE] {
            let v = Val(value as u32);
            f.kinds.resize(value + 1, f.kinds[0]);
            f.params = vec![v];
            let jump = |block| {
                End::Jump(Target {
                    block: BlockId(block),
                    args: vec![],
                })
            };
            f.blocks = [jump(3), jump(4), jump(1), jump(2), End::Return(v)]
                .into_iter()
                .map(|end| Block {
                    params: vec![],
                    insts: vec![],
                    end,
                    inlined: 0,
                })
                .collect();
            let live = liveness(&f);
            for block in 0..5 {
                assert_eq!(set(&live.live_in[block]), [v.0]);
                assert_eq!(live.live_out[block].contains(v), block != 4);
            }
        }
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
