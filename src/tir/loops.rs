//! Loop facts shared by the native and C backends.
use super::{Block, Const, End, Func, Kind, Op, Target, Val};
use crate::check::IntKind;
use crate::compile::{Arith, Rel};
use crate::vm;

pub(crate) struct Facts<'a> {
    pub(crate) defs: Vec<Option<&'a Op>>,
    pub(crate) uses: Vec<usize>,
    pub(crate) incoming: Incoming<'a>,
}

/// The jumps to each block: the block that jumps, and the side of its end that does.
/// `incoming[b]` is those to block `b`, in the order of the blocks they come from.
pub(crate) struct Incoming<'a> {
    jumps: Vec<(usize, &'a Target)>,
    /// Where the jumps to each block start in `jumps`, and the count of all of them.
    starts: Vec<usize>,
}

impl<'a> Incoming<'a> {
    fn of(f: &'a Func) -> Self {
        let each = || {
            (f.blocks.iter().enumerate())
                .flat_map(|(from, b)| b.end.each_target().map(move |t| (from, t)))
        };
        // While the jumps are placed, `starts[b + 1]` is where the next jump to `b` goes, and
        // after that it is where the jumps to `b + 1` start.
        let mut starts = vec![0; f.blocks.len() + 2];
        for (_, t) in each() {
            starts[t.block.0 as usize + 2] += 1;
        }
        for b in 1..starts.len() {
            starts[b] += starts[b - 1];
        }
        let mut jumps: Vec<(usize, &Target)> = each().collect();
        for jump in each() {
            let next = &mut starts[jump.1.block.0 as usize + 1];
            jumps[*next] = jump;
            *next += 1;
        }
        starts.pop();
        Self { jumps, starts }
    }

    /// The jumps to each block, the first block first.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &[(usize, &'a Target)]> {
        (0..self.starts.len() - 1).map(|b| &self[b])
    }
}

impl<'a> std::ops::Index<usize> for Incoming<'a> {
    type Output = [(usize, &'a Target)];

    fn index(&self, block: usize) -> &Self::Output {
        &self.jumps[self.starts[block]..self.starts[block + 1]]
    }
}

impl<'a> Facts<'a> {
    pub(crate) fn collect(f: &'a Func) -> Self {
        let mut defs = vec![None; f.kinds.len()];
        let mut uses = vec![0; f.kinds.len()];
        let mut count = |v: Val, _| uses[v.0 as usize] += 1;
        for b in &f.blocks {
            for inst in &b.insts {
                if let Some(d) = inst.dst {
                    defs[d.0 as usize] = Some(&inst.op);
                }
                inst.op.each_operand(&mut count);
            }
            b.end.each_operand(&mut count);
        }
        Self {
            defs,
            uses,
            incoming: Incoming::of(f),
        }
    }

    pub(crate) fn def(&self, v: Val) -> Option<&Op> {
        self.defs[v.0 as usize]
    }

    pub(crate) fn int(&self, v: Val) -> Option<i64> {
        match self.def(v)? {
            Op::Const(Const::Int(n)) => Some(*n),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Loop<'a> {
    pub header: &'a Block,
    pub body: &'a Block,
    pub entry: usize,
    pub init: &'a Target,
    pub back: &'a Target,
    pub counter: Val,
    pub rel: Rel,
    pub bound: Val,
}

impl<'a> Loop<'a> {
    /// Only the true edge of the header can reach this body.
    pub(crate) fn find(f: &'a Func, facts: &Facts<'a>, bi: usize) -> Option<Self> {
        Self::find_inner(f, facts, bi, false)
    }

    /// A range loop can put the increment and its step in a separate
    /// block. Only use this form for passes that keep both blocks.
    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    pub(crate) fn with_increment(f: &'a Func, facts: &Facts<'a>, bi: usize) -> Option<Self> {
        Self::find_inner(f, facts, bi, true)
    }

    fn find_inner(
        f: &'a Func,
        facts: &Facts<'a>,
        bi: usize,
        allow_increment: bool,
    ) -> Option<Self> {
        let header = &f.blocks[bi];
        let End::Branch { cond, then, .. } = &header.end else {
            return None;
        };
        let body_id = then.block.0 as usize;
        let body = &f.blocks[body_id];
        let End::Jump(back) = &body.end else {
            return None;
        };
        if facts.incoming[body_id].len() != 1 || !then.args.is_empty() {
            return None;
        }
        let (from, back) = if back.block.0 as usize == bi {
            (body_id, back)
        } else {
            let increment = back.block.0 as usize;
            if !allow_increment || !back.args.is_empty() || facts.incoming[increment].len() != 1 {
                return None;
            }
            let End::Jump(edge) = &f.blocks[increment].end else {
                return None;
            };
            if edge.block.0 as usize != bi {
                return None;
            }
            (increment, edge)
        };
        let [left, right] = &facts.incoming[bi] else {
            return None;
        };
        let &(entry, init) = if left.0 == from { right } else { left };
        let &Op::Compare {
            kind: Kind::Int(IntKind::I64),
            rel,
            a: counter,
            b,
        } = facts.def(*cond)?
        else {
            return None;
        };

        Some(Self {
            header,
            body,
            entry,
            init,
            back,
            counter,
            rel,
            bound: b,
        })
    }

    /// The counter starts at zero and advances by one on every back edge.
    pub(crate) fn count(&self, facts: &Facts, bound: i64) -> Option<(i64, Val)> {
        let n = match self.rel {
            Rel::Lt => bound,
            Rel::Le => bound.checked_add(1)?,
            _ => return None,
        };
        let i = self.header.params.iter().position(|&v| v == self.counter)?;
        let next = self.back.args[i];
        let &Op::IntArith {
            op: Arith::Add,
            a,
            b,
            ..
        } = facts.def(next)?
        else {
            return None;
        };
        if a != self.counter || facts.int(b)? != 1 || facts.int(self.init.args[i])? != 0 || n <= 0 {
            return None;
        }

        Some((n, next))
    }

    /// At entry the accumulator is in [0,d). Each iteration adds a term
    /// in [0,d] and takes the remainder. If the checked sum succeeds, it
    /// is below 2d. Subtracting d at most once restores the invariant.
    pub(crate) fn can_subtract(
        &self,
        facts: &Facts,
        n: i64,
        j: usize,
        sum: Val,
        divisor: Val,
    ) -> bool {
        let Some(&Op::IntArith {
            op: Arith::Add,
            a,
            b,
            ..
        }) = facts.def(sum)
        else {
            return false;
        };
        let v = self.header.params[j];
        let term = if a == v {
            b
        } else if b == v {
            a
        } else {
            return false;
        };
        // The counter bound holds inside the body. It need not hold on
        // the final test of the header.
        if self
            .body
            .insts
            .iter()
            .any(|inst| inst.dst == Some(self.back.args[j]))
            && let Some(d) = facts.int(divisor)
            && let Some(start) = facts.int(self.init.args[j])
            && (0..d).contains(&start)
            && let Some(max) = upper(facts, Some((self.counter, n - 1)), term, 8)
            && max <= d
        {
            return true;
        }
        false
    }
}

// Return an inclusive upper bound only for nonnegative expressions.
// Bound the walk even for a graph with repeated shared operands.
pub(crate) fn upper(
    facts: &Facts,
    induction: Option<(Val, i64)>,
    v: Val,
    depth: usize,
) -> Option<i64> {
    if let Some((counter, max)) = induction
        && v == counter
    {
        return Some(max);
    }
    if depth == 0 {
        return None;
    }
    let bound = |x| upper(facts, induction, x, depth - 1);
    match *facts.def(v)? {
        Op::Const(Const::Int(n)) if n >= 0 => Some(n),
        Op::CallBuiltin {
            builtin:
                super::Builtin::Convert {
                    from: IntKind::U8,
                    to: IntKind::I64,
                },
            ..
        } => Some(i64::from(u8::MAX)),
        Op::ListGet { list, .. } => {
            let Op::CallExtern {
                builtin: Some(vm::Builtin::ListRange),
                args,
                ..
            } = facts.def(list)?
            else {
                return None;
            };
            let start = facts.int(args[0])?;
            let end = facts.int(args[1])?;
            if start < 0 || end <= start {
                return None;
            }
            Some(end - 1)
        }
        Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Rem,
            a,
            b,
            ..
        } => {
            let max = bound(a)?;
            let d = facts.int(b)?;
            if d <= 0 {
                return None;
            }
            Some(max.min(d - 1))
        }
        Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Mul,
            a,
            b,
            ..
        } => bound(a)?.checked_mul(bound(b)?),
        Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Add,
            a,
            b,
            ..
        } => bound(a)?.checked_add(bound(b)?),
        _ => None,
    }
}
