//! Which blocks of a function every path to a block goes through.
use super::Func;

pub(crate) struct Dominance {
    /// The blocks in reverse postorder.
    pub(super) order: Vec<usize>,
    /// The place of each block in `order`.
    rank: Vec<usize>,
    /// The immediate dominator of each block; the entry's is the entry.
    idom: Vec<usize>,
    /// Whether a jump goes back in `order`: the function has a loop.
    pub(super) loops: bool,
}

impl Dominance {
    /// By the method of Cooper, Harvey, and Kennedy, from the blocks that jump to each
    /// block. Fails when a block is not reached from the entry.
    pub(crate) fn new(func: &Func, preds: &[Vec<usize>]) -> Result<Self, String> {
        let order = reverse_postorder(func);
        let n = func.blocks.len();
        let mut seen = vec![false; n];
        for &b in &order {
            seen[b] = true;
        }
        if let Some(b) = seen.iter().position(|s| !s) {
            return Err(format!("b{b} is not reached from the entry"));
        }
        let mut rank = vec![0; n];
        for (i, &b) in order.iter().enumerate() {
            rank[b] = i;
        }
        let mut idom: Vec<Option<usize>> = vec![None; n];
        idom[0] = Some(0);
        // Without a loop, every block that jumps to a block comes before it, and one pass
        // finds each dominator.
        let loops = (preds.iter().enumerate()).any(|(b, p)| p.iter().any(|&p| rank[p] >= rank[b]));
        let mut changed = true;
        while changed {
            changed = false;
            for &b in order.iter().skip(1) {
                let mut new: Option<usize> = None;
                for &p in &preds[b] {
                    if idom[p].is_none() {
                        continue;
                    }
                    new = Some(match new {
                        None => p,
                        Some(mut x) => {
                            let mut y = p;
                            while x != y {
                                while rank[x] > rank[y] {
                                    x = idom[x].expect("set for every processed block");
                                }
                                while rank[y] > rank[x] {
                                    y = idom[y].expect("set for every processed block");
                                }
                            }
                            x
                        }
                    });
                }
                if new.is_some() && idom[b] != new {
                    idom[b] = new;
                    changed = loops;
                }
            }
        }
        let idom = idom
            .into_iter()
            .map(|d| d.expect("every block is reached"))
            .collect();
        Ok(Self {
            order,
            rank,
            idom,
            loops,
        })
    }

    /// A block's place in reverse postorder. A block comes after those that dominate it.
    pub(crate) fn rank(&self, block: usize) -> usize {
        self.rank[block]
    }

    /// Whether every path to block `b` goes through block `a`.
    pub(crate) fn dominates(&self, a: usize, mut b: usize) -> bool {
        loop {
            if a == b {
                return true;
            }
            if b == 0 {
                return false;
            }
            b = self.idom[b];
        }
    }
}

/// The blocks reached from the entry in reverse postorder: each block after every block
/// that jumps to it, except along a loop's jump back.
pub(crate) fn reverse_postorder(func: &Func) -> Vec<usize> {
    let n = func.blocks.len();
    let mut order = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
    seen[0] = true;
    while let Some((b, next)) = stack.pop() {
        let target = func.blocks[b].end.each_target().nth(next);
        if let Some(t) = target {
            stack.push((b, next + 1));
            let to = t.block.0 as usize;
            if !seen[to] {
                seen[to] = true;
                stack.push((to, 0));
            }
        } else {
            order.push(b);
        }
    }
    order.reverse();
    order
}
