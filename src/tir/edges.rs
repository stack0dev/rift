//! Sends an edge whose condition is known to where it goes, in the private copies of
//! machine code (`native::store::private`).
//!
//! Lowering writes `a && b` as a branch on `a` into a block that takes the result as its
//! parameter (`Lowerer::binary`), and `if a && b` branches on that parameter again. So
//! machine code writes each comparison to a register and tests the register. Here every
//! edge into a block that only branches on its own parameter goes on itself:
//!
//! - a side of a branch that passes the condition of that branch goes to the side that the
//!   block would take, and so does a jump that passes a constant;
//! - any other jump ends its block with the block's branch.
//!
//! Then the code generator joins each comparison with its branch (`FnGen::fused`). The
//! block between has no instruction that counts a step, stops, or gives up a value, so a
//! run does the same work in the same order.

use super::{Block, Const, End, Func, Op, Target, Val};

/// `f` and its function values with their edges changed, or `None` when none is.
pub(crate) fn lower(f: &Func, audited: bool) -> Option<Func> {
    let mut out = lower_one(f, audited);
    for (i, lambda) in f.lambdas.iter().enumerate() {
        if let Some(lambda) = lower_one(lambda, audited) {
            out.get_or_insert_with(|| f.clone()).lambdas[i] = lambda;
        }
    }
    out
}

fn lower_one(f: &Func, audited: bool) -> Option<Func> {
    // Most functions have no such block, and pay for no copy and no table.
    if !(1..f.blocks.len()).any(|at| Between::of(f, at).is_some()) {
        return None;
    }
    let mut out = f.clone();
    let mut facts = Facts::of(f);
    let mut changed = false;
    // The branch of `(a && b) && c` can be joined with that of `a && b` in its turn: a
    // later block takes the edges first.
    for at in (1..f.blocks.len()).rev() {
        if let Some(between) = Between::of(&out, at)
            && !facts.kept[at]
            && facts.reads_only_its_own(&out.blocks[at])
        {
            changed |= between.skip(&mut out, &mut facts);
        }
    }
    if !changed {
        return None;
    }
    super::prove::drop_unreached(&mut out);
    super::own::compact(&mut out);
    let verified = super::verify(&out, audited);
    debug_assert!(verified.is_ok(), "{verified:?}\n{out}");
    verified.ok().map(|()| out)
}

/// What the pass asks about a function, kept right while its edges change.
struct Facts {
    /// How many operands read each value.
    reads: Vec<u32>,
    /// The values that are a `Bool` constant.
    constants: Vec<Option<bool>>,
    /// The blocks that a jump back goes to. A loop keeps its one test at the top.
    kept: Vec<bool>,
}

impl Facts {
    fn of(f: &Func) -> Facts {
        let mut facts = Facts {
            reads: vec![0; f.kinds.len()],
            constants: vec![None; f.kinds.len()],
            kept: vec![false; f.blocks.len()],
        };
        for (at, b) in f.blocks.iter().enumerate() {
            for i in &b.insts {
                i.op.each_operand(|v, _| facts.reads[v.0 as usize] += 1);
                if let (Op::Const(Const::Bool(c)), Some(d)) = (&i.op, i.dst) {
                    facts.constants[d.0 as usize] = Some(*c);
                }
            }
            b.end.each_operand(|v, _| facts.reads[v.0 as usize] += 1);
            for t in b.end.each_target() {
                let to = t.block.0 as usize;
                facts.kept[to] |= to <= at;
            }
        }
        facts
    }

    /// Whether only `b` reads its parameters and what it defines.
    fn reads_only_its_own(&self, b: &Block) -> bool {
        let mut own: Vec<Val> = b.params.clone();
        own.extend(b.insts.iter().filter_map(|i| i.dst));
        let mut inside = vec![0; own.len()];
        let mut see = |v: Val, _| {
            if let Some(i) = own.iter().position(|&o| o == v) {
                inside[i] += 1;
            }
        };
        b.insts.iter().for_each(|i| i.op.each_operand(&mut see));
        b.end.each_operand(&mut see);
        (own.iter().zip(&inside)).all(|(v, &n)| self.reads[v.0 as usize] == n)
    }

    /// Ends block `b` with `end`.
    fn set_end(&mut self, b: &mut Block, end: End) {
        b.end.each_operand(|v, _| self.reads[v.0 as usize] -= 1);
        end.each_operand(|v, _| self.reads[v.0 as usize] += 1);
        b.end = end;
    }
}

/// Whether a side of the branch `end` passes `v` to its block.
fn passed_on(v: Val, end: &End) -> bool {
    end.each_target().any(|t| t.args.contains(&v))
}

/// A block that only branches on one of its parameters.
struct Between {
    at: usize,
    params: Vec<Val>,
    /// The place of the condition in `params`.
    cond: usize,
    /// Where it goes when the condition is true, and when it is false.
    then: Target,
    els: Target,
}

impl Between {
    /// Block `at` of `f`, when it is one.
    fn of(f: &Func, at: usize) -> Option<Between> {
        let b = &f.blocks[at];
        let End::Branch { cond, then, els } = &b.end else {
            return None;
        };
        let (param, then, els) = match b.insts[..] {
            [] => (*cond, then, els),
            // `!(a && b)`. Nothing defines the result on an edge that skips the block.
            [ref i] => match i.op {
                Op::Not { a } if i.dst == Some(*cond) && !passed_on(*cond, &b.end) => {
                    (a, els, then)
                }
                _ => return None,
            },
            _ => return None,
        };
        Some(Between {
            at,
            cond: b.params.iter().position(|&p| p == param)?,
            params: b.params.clone(),
            then: then.clone(),
            els: els.clone(),
        })
    }

    /// The target `to` of the block, for an edge that passes `args` to the block.
    fn onward(&self, to: &Target, args: &[Val]) -> Target {
        let mut to = to.clone();
        for a in &mut to.args {
            if let Some(i) = self.params.iter().position(|p| p == a) {
                *a = args[i];
            }
        }
        to
    }

    /// Where the edge `t` goes on to when `when` is the condition it passes.
    fn side(&self, when: bool, t: &Target) -> Target {
        self.onward(if when { &self.then } else { &self.els }, &t.args)
    }

    /// Sends the edges of `f` into the block on, and whether there was one to send.
    fn skip(&self, f: &mut Func, facts: &mut Facts) -> bool {
        let into = |t: &Target| t.block.0 as usize == self.at;
        let mut changed = false;
        for b in &mut f.blocks[..self.at] {
            if !b.end.each_target().any(into) {
                continue;
            }
            let mut end = b.end.clone();
            match &mut end {
                End::Jump(t) => {
                    let cond = t.args[self.cond];
                    end = match facts.constants[cond.0 as usize] {
                        Some(when) => End::Jump(self.side(when, t)),
                        None => End::Branch {
                            cond,
                            then: self.side(true, t),
                            els: self.side(false, t),
                        },
                    };
                }
                End::Branch { cond, then, els } => {
                    for (t, when) in [(then, true), (els, false)] {
                        if into(t) && t.args[self.cond] == *cond {
                            *t = self.side(when, t);
                        }
                    }
                }
                _ => continue,
            }
            if end != b.end {
                facts.set_end(b, end);
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// `t.f` with `body`, before and after the pass.
    fn lowered(body: &str) -> (Func, Option<Func>) {
        let src = format!(
            "module t

function seen(n: I64) -> Bool effects {{ io }} {{
  print(text_of_int(n))
  return n > 1
}}

function f(a: Bool, b: Bool, c: Bool, n: I64) -> I64
effects {{ io }}
{{
{body}
}}
"
        );
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        (f.clone(), lower(f, false))
    }

    /// The blocks that take a parameter and only branch on it.
    fn between(f: &Func) -> usize {
        (1..f.blocks.len())
            .filter(|&at| Between::of(f, at).is_some())
            .count()
    }

    #[test]
    fn a_condition_of_parts_branches_once_for_each_part() {
        for (cond, parts) in [
            ("a && b", 2),
            ("a || b", 2),
            ("!(a && b)", 2),
            ("a && b && c", 3),
            ("(a || b) && (c || n > 3)", 4),
            ("a && (b || !(c && n > 3))", 4),
            ("seen(n) && b || seen(n + 1)", 3),
        ] {
            let (before, after) = lowered(&format!("  if {cond} {{ return 1 }}\n  return 2"));
            let after = after.unwrap_or_else(|| panic!("{cond}: {before}"));
            assert!(between(&before) > 0, "{cond}: {before}");
            assert_eq!(between(&after), 0, "{cond}: {after}");
            let branches = (after.blocks.iter())
                .filter(|b| matches!(b.end, End::Branch { .. }))
                .count();
            assert_eq!(branches, parts, "{cond}: {after}");
        }
    }

    #[test]
    fn a_condition_that_is_read_again_stays_a_value() {
        let (before, after) = lowered(
            "  const d = a && b\n  if d { return 1 }\n  if d || c { return 2 }\n  return 3",
        );
        // The branch on `d || c` is the only one that can go on.
        let after = after.unwrap();
        assert_eq!(between(&after) + 1, between(&before), "{before}\n{after}");
        // The result of the `!` goes on as the value of `d`.
        let (_, after) = lowered(
            "  const d = !(a && b) || c\n  if d { return 1 }\n  if d || c { return 2 }\n  return 3",
        );
        assert!(after.unwrap().to_string().contains("= not"));
        let (_, after) = lowered("  if a { return 1 }\n  return 2");
        assert_eq!(after, None);
    }

    #[test]
    fn the_test_of_a_loop_stays_at_its_top() {
        let (_, after) = lowered(
            "  var i = 0\n  while i < n && i * i < 90 || i == 40 { i = i + 1 }\n  return i",
        );
        let after = after.unwrap();
        let back: Vec<usize> = (after.blocks.iter().enumerate())
            .flat_map(|(at, b)| {
                b.end
                    .each_target()
                    .map(|t| t.block.0 as usize)
                    .filter(move |&to| to <= at)
            })
            .collect();
        assert_eq!(back.len(), 1, "{after}");
        assert!(
            matches!(after.blocks[back[0]].end, End::Branch { .. }),
            "{after}"
        );
    }
}
