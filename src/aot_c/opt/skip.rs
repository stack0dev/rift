//! Read a run of `Bool` elements eight at a time when a loop does nothing for them.
//! The pass of such an element only adds one to the counter, so moving the counter to the
//! next other element changes no result, no effect and no stop.
use super::*;

/// The blocks a pass may go through before it is back at the header.
const MOST_BLOCKS: usize = 8;

impl Plan {
    pub(super) fn skip_flags(&mut self, f: &Func, facts: &Facts, bi: usize) -> Option<()> {
        let header = &f.blocks[bi];
        let End::Branch { cond, then, .. } = &header.end else {
            return None;
        };
        let &Op::Compare {
            kind: Kind::Int(IntKind::I64),
            rel,
            a: counter,
            b: bound,
        } = facts.def(*cond)?
        else {
            return None;
        };
        let last = match rel {
            Rel::Lt => format!("{bound} - 1"),
            Rel::Le => bound.to_string(),
            _ => return None,
        };
        // The read moves the counter, so nothing made from it before the read may be used after.
        if !header.params.contains(&counter)
            || facts.uses[cond.0 as usize] != 1
            || !header.insts.iter().all(|i| {
                matches!(i.op, Op::Step | Op::Const(_) | Op::ListLen { .. }) || i.dst == Some(*cond)
            })
            || facts.incoming[then.block.0 as usize].len() != 1
        {
            return None;
        }

        let body = &f.blocks[then.block.0 as usize];
        let End::Branch {
            cond: test,
            then: yes,
            els: no,
        } = &body.end
        else {
            return None;
        };
        let (read, negated) = match facts.def(*test)? {
            Op::Not { a } => (*a, true),
            _ => (*test, false),
        };
        let &Op::ListGet { list, index } = facts.def(read)? else {
            return None;
        };
        if index != counter
            || f.kind(read) != Kind::Bool
            || !body.insts.iter().all(|i| {
                matches!(i.op, Op::Step | Op::Const(_))
                    || i.dst == Some(read)
                    || i.dst == Some(*test)
            })
        {
            return None;
        }

        let (skipped, skip, other) = if only_counts(f, facts, bi, counter, yes) {
            (!negated, yes, no)
        } else if only_counts(f, facts, bi, counter, no) {
            (negated, no, yes)
        } else {
            return None;
        };
        if cheap(f, other, skip) {
            return None;
        }
        self.plain_reads.remove(&read);
        let code = self
            .code
            .remove(&read)
            .unwrap_or_else(|| format!("{read} = (rift_list_get_byte({list}, {index}) != 0);"));
        self.code.insert(
            read,
            format!(
                "{counter} = rift_skip_flags({list}, {counter}, {last}, {}); {code}",
                u8::from(skipped)
            ),
        );
        Some(())
    }
}

/// Whether the way from `edge` back to the header adds one to the counter, leaves every
/// other parameter of the header as it is, and does nothing else.
fn only_counts(f: &Func, facts: &Facts, bi: usize, counter: Val, edge: &Target) -> bool {
    let header = &f.blocks[bi].params;
    // The value that each parameter of a block on the way stands for.
    let mut same = BTreeMap::new();
    let origin = |same: &BTreeMap<Val, Val>, v: Val| *same.get(&v).unwrap_or(&v);
    let mut next = None;
    let mut edge = edge;
    for _ in 0..MOST_BLOCKS {
        let args: Vec<Val> = edge.args.iter().map(|&v| origin(&same, v)).collect();
        if edge.block.0 as usize == bi {
            return next.is_some()
                && header.iter().zip(&args).all(|(&param, &arg)| {
                    if param == counter {
                        Some(arg) == next
                    } else {
                        arg == param
                    }
                });
        }
        let block = &f.blocks[edge.block.0 as usize];
        same.extend(block.params.iter().copied().zip(args));
        for inst in &block.insts {
            match inst.op {
                Op::Step | Op::Const(_) => {}
                Op::IntArith {
                    kind: IntKind::I64,
                    op: Arith::Add,
                    a,
                    b,
                    ..
                } if next.is_none() && origin(&same, a) == counter && facts.int(b) == Some(1) => {
                    next = inst.dst;
                }
                _ => return false,
            }
        }
        let End::Jump(target) = &block.end else {
            return false;
        };
        edge = target;
    }
    false
}

/// Whether the other side is a few numbers that the C compiler computes without a branch.
/// Such a loop is faster when it reads each element.
fn cheap(f: &Func, other: &Target, skip: &Target) -> bool {
    let block = &f.blocks[other.block.0 as usize];
    let joins =
        matches!(&block.end, End::Jump(t) if t.block == skip.block) || other.block == skip.block;
    joins
        && block.insts.iter().all(|i| {
            matches!(
                i.op,
                Op::Step
                    | Op::Const(_)
                    | Op::IntArith { .. }
                    | Op::F64Arith { .. }
                    | Op::Compare { .. }
                    | Op::Not { .. }
            )
        })
}
