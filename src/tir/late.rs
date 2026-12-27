//! Takes the remainder of a running sum late, in the private copies of compiled code.
//!
//! In a loop `s = (s + x) % m` each pass waits for the remainder of the pass before it. The
//! remainder of the whole sum is the same number when nothing is negative and the sum fits,
//! so the loop adds only, and takes the remainder when one of the two does not hold and once
//! after the loop. `sums` leaves out these tests where it can prove them.
//!
//! The loop carries two numbers for `s`:
//!
//! - `held`, whose remainder by `m` is `s`, or which is `s` itself;
//! - `left`, how many more passes may take the slow side. Once it is below 0, `held` is `s`.
//!
//! `m` is a constant above 1. A pass takes the fast side when `x`, `held + x` without a
//! check, and `left` are all 0 or above:
//!
//! - Fast: `held` becomes `held + x`. For a `held` of 0 or above, `s` is at most `held`, so
//!   `s + x` fits as well and the check the loop had does not stop. The two sums have one
//!   remainder, since both are 0 or above and differ by a multiple of `m`. A `held` below 0
//!   is `s` itself (see below), so the two sums are one number.
//! - Slow: `s` is computed from `held`, the checked sum and its remainder are the ones the
//!   loop had, `held` becomes the new `s`, and `left` goes down by one.
//!
//! `s` from `held`: when `left` is below 0 it is `held`. Else it is `held % m`, which is
//! right for a `held` below 0 too: only the slow side or the start gives one, it is `s`, and
//! it is above `-m`. That needs a start above `-m` and below `m`. For any other start `left`
//! begins at -1, and a start that is not a constant is tested before the loop.
//!
//! # A sum that is multiplied
//!
//! `s = (s * k + x) % m`, the hash of a sequence, is a loop of the same kind for a constant
//! `k` above 1. `held` then grows by a factor of `k` in each pass, so a pass has one more
//! test before the others:
//!
//! - While `held` is at most `limit` (2^62 / k), `held * k` is at most 2^62. With an `x`
//!   that is 0 or above, a sum that does not fit is then below 0, so the test above finds
//!   it. As `s` is at most `held`, neither the product nor the sum of the loop stops.
//! - Above it, `held % m` takes the place of `held` in this pass. The slow side does not
//!   read it when `left` is below 0, since `held` is then `s` itself.
//!
//! With `k` = 31 and `m` near 10^9 that is one remainder in six passes. `find` wants room
//! for three passes.
//!
//! The product moves down to the sum. What is between the two can stop the program, and an
//! `s * k` that does not fit has to stop it first. A remainder times `k` always fits. For
//! a start that may be anything the test also finds a `held` below 0, and when `left` is
//! below 0 the pass computes the checked product where the loop had it.
//!
//! # Slow passes
//!
//! `left` bounds what a list of many negative numbers costs: each of them takes a second
//! remainder and a branch that is hard to predict. After `SLOW_PASSES` and one of them the loop
//! does what it did before, with a branch that always goes one way.

use super::loops::Facts;
use super::{Block, BlockId, Builtin, Const, End, Func, Inst, Kind, Op, Proved, Target, Val};
use crate::check::IntKind;
use crate::compile::{Arith, BitOp, Rel};
use crate::span::Span;

const SLOW_PASSES: i64 = 1024;

/// The most that `held * k` may be.
const MOST_PRODUCT: i64 = 1 << 62;

/// The most sums of one function: each adds at most nine blocks.
const MOST_SUMS: usize = 8;

/// `f` with its running sums changed, or `None` when it has none.
#[cfg(any(
    test,
    all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    )
))]
pub(crate) fn lower(f: &Func) -> Option<Func> {
    lower_except(f, |_| false).map(|(changed, _)| changed)
}

/// As `lower`, but for each sum whose remainder `keeps` names: the caller has a cheaper
/// form for it. Also gives, for each value of the changed function, the value of `f` that
/// it was.
pub(crate) fn lower_except(
    f: &Func,
    keeps: impl Fn(Val) -> bool,
) -> Option<(Func, Vec<Option<Val>>)> {
    let remainder = |i: &Inst| {
        matches!(
            i.op,
            Op::IntArith {
                kind: IntKind::I64,
                op: Arith::Rem,
                ..
            }
        )
    };
    if !f.blocks.iter().flat_map(|b| &b.insts).any(remainder) {
        return None;
    }
    let mut out: Option<Func> = None;
    let mut origin: Vec<Option<Val>> = (0..f.kinds.len() as u32).map(|v| Some(Val(v))).collect();
    let mut from = 0;
    for _ in 0..MOST_SUMS {
        let g = out.as_ref().unwrap_or(f);
        let facts = Facts::collect(g);
        let next = (from..g.blocks.len())
            .flat_map(|header| (0..g.blocks[header].params.len()).map(move |j| (header, j)))
            .filter_map(|(header, j)| Some((header, Sum::find(g, &facts, header, j)?)))
            .filter(|(_, sum)| {
                let rem = g.blocks[sum.body].insts[sum.rem].dst;
                !rem.and_then(|v| origin[v.0 as usize]).is_some_and(&keeps)
            })
            .map(|(header, sum)| (header, sum.put(g)))
            // A read of the sum that the end of the loop does not come before.
            .find(|(_, (g, _))| super::verify(g, false).is_ok());
        let Some((header, (next, number))) = next else {
            break;
        };
        let mut moved = vec![None; next.kinds.len()];
        // The values that the change added come after those that have an origin.
        for (new, &old) in number.iter().zip(&origin) {
            if let Some(new) = new {
                moved[new.0 as usize] = old;
            }
        }
        (out, origin, from) = (Some(next), moved, header);
    }
    out.map(|changed| (changed, origin))
}

/// The number whose remainder block `b` computes, when it does nothing else and passes the
/// remainder on: the first remainder of the slow side. The C backend keeps it behind its
/// branch: computed on every pass, it would make a pass wait for two remainders.
pub(crate) fn lone_remainder(b: &Block) -> Option<Val> {
    let [
        Inst {
            op: Op::Const(_), ..
        },
        Inst {
            op:
                Op::IntArith {
                    kind: IntKind::I64,
                    op: Arith::Rem,
                    a,
                    ..
                },
            ..
        },
    ] = b.insts[..]
    else {
        return None;
    };
    matches!(b.end, End::Jump(_)).then_some(a)
}

/// A sum `s = (s + x) % m` or `s = (s * k + x) % m` that a loop carries and reads nowhere
/// else in the loop.
struct Sum {
    header: usize,
    /// The place of `s` in the parameters of the header.
    param: usize,
    /// The block that enters the loop and the one that jumps back.
    entry: usize,
    last: usize,
    /// The block of the sum, and the places of the sum and of its remainder in it.
    body: usize,
    add: usize,
    rem: usize,
    /// The number added.
    term: Val,
    modulus: i64,
    product: Option<Product>,
}

/// `s * k` of a sum.
struct Product {
    /// Its place in the block of the sum, before the sum.
    place: usize,
    inst: Inst,
    by: i64,
}

impl Product {
    /// The product of `s` and a constant that defines `v` in `block`, when `facts` has one.
    fn find(facts: &Facts, block: &Block, s: Val, v: Val) -> Option<Product> {
        let &Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Mul,
            a,
            b,
            ..
        } = facts.def(v)?
        else {
            return None;
        };
        let factor = match (a == s, b == s) {
            (true, false) => b,
            (false, true) => a,
            _ => return None,
        };
        let by = facts.int(factor).filter(|&k| k > 1)?;
        let place = block.insts.iter().position(|i| i.dst == Some(v))?;
        let inst = block.insts[place].clone();
        (facts.uses[v.0 as usize] == 1).then_some(Product { place, inst, by })
    }

    /// The most that `held` may be for a pass that multiplies it.
    fn limit(&self) -> i64 {
        MOST_PRODUCT / self.by
    }

    /// Whether three passes fit between two remainders by `m`: whether `m * k * k`, which
    /// can be too large for any integer, is at most the limit.
    fn has_room(&self, m: i64) -> bool {
        m <= self.limit() / self.by / self.by
    }

    /// How many blocks `Sum::room` and the test after it add to the body.
    fn blocks(any_start: bool) -> usize {
        if any_start { 4 } else { 2 }
    }
}

impl Sum {
    fn find(f: &Func, facts: &Facts, header: usize, param: usize) -> Option<Sum> {
        let s = f.blocks[header].params[param];
        if f.kind(s) != Kind::Int(IntKind::I64) {
            return None;
        }
        let [(entry, _), (last, back)] = facts.incoming[header][..] else {
            return None;
        };
        if entry >= header || last < header {
            return None;
        }
        // One way in and, for the reads after the loop, the way out of the header.
        let End::Branch { then, els, .. } = &f.blocks[header].end else {
            return None;
        };
        let inside = |b: usize| (header..=last).contains(&b);
        if !inside(then.block.0 as usize)
            || inside(els.block.0 as usize)
            || (header + 1..=last).any(|b| facts.incoming[b].iter().any(|&(p, _)| !inside(p)))
        {
            return None;
        }

        let result = back.args[param];
        let &Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Rem,
            a: total,
            b: divisor,
            ..
        } = facts.def(result)?
        else {
            return None;
        };
        let modulus = facts.int(divisor).filter(|&m| m > 1)?;
        let &Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Add,
            a,
            b,
            ..
        } = facts.def(total)?
        else {
            return None;
        };
        let (body, block) = (f.blocks.iter().enumerate().skip(header))
            .find(|(_, b)| b.insts.iter().any(|i| i.dst == Some(total)))?;
        let (term, product) = match (a == s, b == s) {
            (true, false) => (b, None),
            (false, true) => (a, None),
            (true, true) => return None,
            (false, false) => match Product::find(facts, block, s, a) {
                Some(product) => (b, Some(product)),
                None => (a, Some(Product::find(facts, block, s, b)?)),
            },
        };
        let once = |v: Val| facts.uses[v.0 as usize] == 1;
        if !once(total) || !once(result) || reads(&f.blocks[header..=last], s) != 1 {
            return None;
        }
        let place = |v| block.insts.iter().position(|i| i.dst == Some(v));
        let (add, rem) = (place(total)?, place(result)?);
        if product.as_ref().is_some_and(|p| !p.has_room(modulus)) {
            return None;
        }
        inside(body).then_some(Sum {
            header,
            param,
            entry,
            last,
            body,
            add,
            rem,
            term,
            modulus,
            product,
        })
    }

    /// `f` with this sum changed, and the new number of each value.
    fn put(&self, f: &Func) -> (Func, Vec<Option<Val>>) {
        let mut f = f.clone();
        let s = f.blocks[self.header].params[self.param];
        let total = f.blocks[self.body].insts[self.add].clone();
        let rem = f.blocks[self.body].insts[self.rem].clone();
        let (Some(checked), Some(result)) = (total.dst, rem.dst) else {
            unreachable!("`find` found both by the values they define");
        };
        let span = rem.span;
        let m = self.modulus;

        // Before the loop: how many passes may be slow.
        let start = *arg(&f.blocks[self.entry].end, self.header, self.param);
        let known = f
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|i| match i.op {
                Op::Const(Const::Int(n)) if i.dst == Some(start) => Some(n),
                _ => None,
            });
        let mut out = Code::new(&mut f, span);
        let passes = out.int(SLOW_PASSES);
        // Whether `held` can be a start that is not in the range of the remainders.
        let any_start = !in_range(known, m);
        let first = if any_start {
            // Both numbers are 0 or above for a start in the range. A sum that does not fit
            // is below 0, which is safe: the loop then does what it did.
            let top = out.int(m - 1);
            let above = out.wrapping(Arith::Add, start, top);
            let below = out.wrapping(Arith::Sub, top, start);
            let either = out.bit(BitOp::Or, above, below);
            let outside = out.negative(either);
            out.bit(BitOp::Or, passes, outside)
        } else {
            passes
        };
        let before = out.insts;
        f.blocks[self.entry].insts.extend(before);

        let held = number(&mut f);
        let left = number(&mut f);
        let (next_held, next_left) = (number(&mut f), number(&mut f));

        // The test, at the place of the sum. A product is one of `held` or its remainder.
        let base = match &self.product {
            Some(_) => number(&mut f),
            None => held,
        };
        let mut out = Code::new(&mut f, span);
        let signs = out.bit(BitOp::Or, self.term, left);
        let summand = match &self.product {
            Some(product) => {
                let by = out.int(product.by);
                out.wrapping(Arith::Mul, base, by)
            }
            None => base,
        };
        let sum = out.wrapping(Arith::Add, summand, self.term);
        let signs = out.bit(BitOp::Or, signs, sum);
        let zero = out.int(0);
        let fits = out.at_least(signs, zero);
        let test = out.insts;

        // The slow side: `s` from `held`, by a branch, so a loop that has no passes left
        // to take slowly waits for one remainder in a pass, as before.
        let mut out = Code::new(&mut f, span);
        let zero = out.int(0);
        let early = out.at_least(left, zero);
        let slow = out.insts;
        let mut out = Code::new(&mut f, span);
        let divisor = out.int(m);
        let reduced = out.rem(held, divisor);
        let reduce = out.insts;

        // Then the sum and the remainder the loop had.
        let exact = number(&mut f);
        let mut out = Code::new(&mut f, span);
        let product = self.product.as_ref().map(|p| &p.inst);
        for inst in product.into_iter().chain([&total]) {
            out.insts.push(with_operand(inst, s, exact));
        }
        let divisor = out.int(m);
        let slow_held = out.rem(checked, divisor);
        let one = out.int(1);
        let slow_left = out.wrapping(Arith::Sub, left, one);
        let written = out.insts;

        // After the loop.
        let mut out = Code::new(&mut f, span);
        let after = out.exact(held, left, m, any_start);
        let after_insts = out.insts;

        // The rest of the body, from the sum on, and what is between the product and it.
        let mut rest = f.blocks[self.body].insts.split_off(self.add);
        rest.remove(self.rem - self.add);
        rest.remove(0);
        let context = f.context_at_end(&f.blocks[self.body]);

        // The blocks: the test of `held` before a product, the test, the slow side, and the
        // rest of the body follow the body, and the way out follows the loop.
        let before_test = match self.product {
            None => 0,
            Some(_) => Product::blocks(any_start),
        };
        let test_at = self.body + before_test;
        let [slow_at, reduce_at, written_at, rest_at] = [1, 2, 3, 4].map(|k| test_at + k);
        let added = before_test + 4;
        let out_at = self.last + added + 1;
        for b in &mut f.blocks {
            b.end.each_target_mut(|t| {
                let to = t.block.0 as usize;
                t.block.0 =
                    (to + added * usize::from(to > self.body) + usize::from(to > self.last)) as u32;
            });
        }
        let mut sides = Vec::with_capacity(added);
        let test_end = End::Branch {
            cond: fits,
            then: jump(rest_at, vec![sum, left]),
            els: jump(slow_at, Vec::new()),
        };
        let end;
        if let Some(product) = &self.product {
            let mut between = f.blocks[self.body].insts.split_off(product.place);
            between.remove(0);
            between.extend(test);
            let (insts, room_end, blocks) = self.room(&mut f, product, held, left, any_start);
            let body = &mut f.blocks[self.body];
            body.insts.extend(insts);
            end = std::mem::replace(&mut body.end, room_end);
            sides.extend(blocks);
            sides.push(Block {
                params: vec![base],
                insts: between,
                end: test_end,
                inlined: context,
            });
        } else {
            let body = &mut f.blocks[self.body];
            body.insts.extend(test);
            end = std::mem::replace(&mut body.end, test_end);
        }
        sides.extend([
            Block {
                params: Vec::new(),
                insts: slow,
                end: End::Branch {
                    cond: early,
                    then: jump(reduce_at, Vec::new()),
                    els: jump(written_at, vec![held]),
                },
                inlined: context,
            },
            Block {
                params: Vec::new(),
                insts: reduce,
                end: End::Jump(jump(written_at, vec![reduced])),
                inlined: context,
            },
            Block {
                params: vec![exact],
                insts: written,
                end: End::Jump(jump(rest_at, vec![slow_held, slow_left])),
                inlined: context,
            },
            Block {
                params: vec![next_held, next_left],
                insts: rest,
                end,
                inlined: context,
            },
        ]);
        f.blocks.splice(self.body + 1..self.body + 1, sides);

        // The block that jumps back, which the body can be.
        let last = self.last + added;
        f.blocks[last].end.each_target_mut(|t| {
            if t.block.0 as usize == self.header {
                t.args[self.param] = next_held;
                t.args.push(next_left);
            }
        });
        f.blocks[self.entry].end.each_target_mut(|t| {
            if t.block.0 as usize == self.header {
                t.args.push(first);
            }
        });
        let header = &mut f.blocks[self.header];
        header.params[self.param] = held;
        header.params.push(left);
        let inlined = f.context_at_end(&f.blocks[self.header]);
        let End::Branch { els, .. } = &mut f.blocks[self.header].end else {
            unreachable!("`find` found the branch of the header");
        };
        let way_out = std::mem::replace(els, jump(out_at, Vec::new()));
        f.blocks.insert(
            out_at,
            Block {
                params: Vec::new(),
                insts: after_insts,
                end: End::Jump(way_out),
                inlined,
            },
        );
        debug_assert!(
            !f.blocks
                .iter()
                .any(|b| b.insts.iter().any(|i| i.dst == Some(result)))
        );
        // `s` has no reads left in the loop.
        let new = |v: &mut Val| {
            if *v == s {
                *v = after;
            }
        };
        for b in &mut f.blocks {
            b.insts.iter_mut().for_each(|i| i.op.each_operand_mut(new));
            b.end.each_operand_mut(new);
        }
        let number = super::own::compact(&mut f);
        (f, number)
    }

    /// The test before a product. The body ends where the product was: its last
    /// instructions, its end, and the blocks up to the one that takes the number to
    /// multiply.
    fn room(
        &self,
        f: &mut Func,
        product: &Product,
        held: Val,
        left: Val,
        any_start: bool,
    ) -> (Vec<Inst>, End, Vec<Block>) {
        let inlined = f.context_at_end(&f.blocks[self.body]);
        let span = product.inst.span;
        let test_at = self.body + Product::blocks(any_start);
        let block = |insts, end| Block {
            params: Vec::new(),
            insts,
            end,
            inlined,
        };

        let mut out = Code::new(f, span);
        let limit = out.int(product.limit());
        let fits = if any_start {
            let zero = out.int(0);
            let room = out.wrapping(Arith::Sub, limit, held);
            let signs = out.bit(BitOp::Or, held, room);
            out.at_least(signs, zero)
        } else {
            out.at_least(limit, held)
        };
        let test = out.insts;
        let branch = End::Branch {
            cond: fits,
            then: jump(test_at, vec![held]),
            els: jump(self.body + 1, Vec::new()),
        };

        let mut out = Code::new(f, span);
        let divisor = out.int(self.modulus);
        let reduced = out.rem(held, divisor);
        let reduce = block(out.insts, End::Jump(jump(test_at, vec![reduced])));
        if !any_start {
            return (test, branch, vec![reduce]);
        }

        let mut out = Code::new(f, span);
        let zero = out.int(0);
        let early = out.at_least(left, zero);
        let which = block(
            out.insts,
            End::Branch {
                cond: early,
                then: jump(self.body + 2, Vec::new()),
                els: jump(self.body + 3, Vec::new()),
            },
        );
        // Its value is not read: the slow side computes it again.
        let s = f.blocks[self.header].params[self.param];
        let multiplied = Inst {
            dst: Some(number(f)),
            ..with_operand(&product.inst, s, held)
        };
        let check = block(vec![multiplied], End::Jump(jump(test_at, vec![held])));
        (test, branch, vec![which, reduce, check])
    }
}

/// `inst` with `to` for each operand `from`.
fn with_operand(inst: &Inst, from: Val, to: Val) -> Inst {
    let mut inst = inst.clone();
    inst.op.each_operand_mut(|v| {
        if *v == from {
            *v = to;
        }
    });
    inst
}

fn jump(to: usize, args: Vec<Val>) -> Target {
    Target {
        block: BlockId(to as u32),
        args,
    }
}

/// A new integer of `f`.
fn number(f: &mut Func) -> Val {
    f.kinds.push(Kind::Int(IntKind::I64));
    Val(f.kinds.len() as u32 - 1)
}

/// How many times `blocks` read `v`.
fn reads(blocks: &[Block], v: Val) -> usize {
    let mut n = 0;
    let mut count = |read: Val, _| n += usize::from(read == v);
    for b in blocks {
        b.insts.iter().for_each(|i| i.op.each_operand(&mut count));
        b.end.each_operand(&mut count);
    }
    n
}

/// Whether a start is known to be in the range of the remainders by `m`.
fn in_range(start: Option<i64>, m: i64) -> bool {
    start.is_some_and(|n| -m < n && n < m)
}

/// What the jump of `end` to `block` passes for its parameter `param`.
fn arg(end: &End, block: usize, param: usize) -> &Val {
    let targets = match end {
        End::Jump(t) => vec![t],
        End::Branch { then, els, .. } => vec![then, els],
        _ => Vec::new(),
    };
    (targets.into_iter())
        .find(|t| t.block.0 as usize == block)
        .map(|t| &t.args[param])
        .expect("the block jumps to the loop")
}

/// Instructions to be added to a function.
struct Code<'a> {
    f: &'a mut Func,
    insts: Vec<Inst>,
    span: Span,
}

impl<'a> Code<'a> {
    fn new(f: &'a mut Func, span: Span) -> Code<'a> {
        Code {
            f,
            insts: Vec::new(),
            span,
        }
    }

    fn def(&mut self, kind: Kind, op: Op) -> Val {
        self.f.kinds.push(kind);
        let v = Val(self.f.kinds.len() as u32 - 1);
        self.insts.push(Inst {
            dst: Some(v),
            op,
            span: self.span,
        });
        v
    }

    fn num(&mut self, op: Op) -> Val {
        self.def(Kind::Int(IntKind::I64), op)
    }

    fn int(&mut self, n: i64) -> Val {
        self.num(Op::Const(Const::Int(n)))
    }

    fn wrapping(&mut self, op: Arith, a: Val, b: Val) -> Val {
        let builtin = Builtin::Wrapping {
            kind: IntKind::I64,
            op,
        };
        self.num(Op::CallBuiltin {
            builtin,
            args: vec![a, b],
        })
    }

    fn bit(&mut self, op: BitOp, a: Val, b: Val) -> Val {
        // Only a shift has a check, and `negative` shifts by a constant.
        let proved = op == BitOp::Shr;
        self.num(Op::IntBit {
            kind: IntKind::I64,
            op,
            a,
            b,
            proved,
        })
    }

    fn at_least(&mut self, a: Val, b: Val) -> Val {
        let kind = Kind::Int(IntKind::I64);
        let rel = Rel::Ge;
        self.def(Kind::Bool, Op::Compare { kind, rel, a, b })
    }

    /// Every bit set for a number below 0, and none for any other.
    fn negative(&mut self, a: Val) -> Val {
        let by = self.int(63);
        self.bit(BitOp::Shr, a, by)
    }

    /// The remainder by a constant above 1, which never stops.
    fn rem(&mut self, a: Val, b: Val) -> Val {
        let proved = Proved {
            overflow: true,
            zero: true,
            bounded_remainder: false,
        };
        self.num(Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Rem,
            a,
            b,
            proved,
        })
    }

    /// The sum that `held` stands for. Without `any_start` it is `held % m` also when `left`
    /// is below 0, since `held` is then in the range of the remainders.
    fn exact(&mut self, held: Val, left: Val, m: i64, any_start: bool) -> Val {
        let m = self.int(m);
        let rem = self.rem(held, m);
        if !any_start {
            return rem;
        }
        let itself = self.negative(left);
        let differ = self.bit(BitOp::Xor, rem, held);
        let change = self.bit(BitOp::And, differ, itself);
        self.bit(BitOp::Xor, rem, change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// How many sums of `t.f` of the module body `src` change.
    fn changed(src: &str) -> usize {
        let (ws, _) = Workspace::build(vec![("t.rift".into(), format!("module t\n{src}"))], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        let blocks = lower(f).map_or(f.blocks.len(), |g| g.blocks.len());
        // Three blocks of the slow side, the rest of the body, and the way out. A product
        // has two more with a start that is known.
        let added = blocks - f.blocks.len();
        match added % 5 {
            0 => added / 5,
            _ => {
                assert_eq!(added % 7, 0, "{src}");
                added / 7
            }
        }
    }

    #[test]
    fn a_sum_that_the_loop_reads_only_to_add_to_it_changes() {
        for (sums, before, body, after) in [
            (1, "", "s = (s + x) % 7", ""),
            (1, "", "s = (x * x + s) % 1000000007", ""),
            (
                2,
                "var r = 1",
                "s = (s + x) % 7\n r = (r + 3) % 11",
                "s = s + r",
            ),
            // The loop reads the sum, or its remainder.
            (0, "", "s = (s + x) % 7\n if s == 3 { s = 4 }", ""),
            (0, "var r = 1", "r = r + s\n s = (s + x) % 7", "s = s + r"),
            (0, "", "s = (s + s) % 7", ""),
            (1, "", "s = (s * 3 + x) % 7", ""),
            (1, "", "s = (x + 31 * s) % 1000000007", ""),
            // The factor is no constant above 1, or leaves room for two passes at most.
            (0, "", "s = (s * n + x) % 7", ""),
            (0, "", "s = (s * 1 + x) % 7", ""),
            (0, "", "s = (s * 0 + x) % 7", ""),
            (0, "", "s = (s * 48271 + x) % 2147483647", ""),
            (0, "", "s = (s * s + x) % 7", ""),
            (0, "", "s = (s * 3 + s) % 7", ""),
            // Not a sum, or not by a constant above 1.
            (0, "", "s = (s - x) % 7", ""),
            (0, "", "s = (s + x) % n", ""),
            (0, "", "s = (s + x) % 1", ""),
            // Another way out of the loop reads the sum too.
            (0, "", "if x == 9 { break }\n s = (s + x) % 7", ""),
        ] {
            let src = format!(
                "function f(xs: List<I64>, n: I64) -> I64 {{
  var s = 0
  {before}
  for x in xs {{
    {body}
  }}
  {after}
  return s
}}"
            );
            assert_eq!(changed(&src), sums, "{src}");
        }
    }

    #[test]
    fn a_product_changes_when_three_passes_fit_whatever_the_start_is() {
        // 2^59 leaves room for just three passes by 2.
        for (start, m, added) in [
            ("5381", "1000000007", 7),
            ("n", "1000000007", 9),
            ("0", "576460752303423488", 7),
            ("0", "576460752303423489", 0),
        ] {
            for item in ["x", "xs[x]"] {
                let src = format!(
                    "module t
function f(xs: List<I64>, n: I64) -> I64 {{
  var h = {start}
  for x in xs {{ h = (h * 2 + {item}) % {m} }}
  return h
}}"
                );
                let (ws, _) = Workspace::build(vec![("t.rift".into(), src.clone())], 1);
                let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
                let blocks = lower(f).map_or(f.blocks.len(), |g| g.blocks.len());
                assert_eq!(blocks - f.blocks.len(), added, "{src}");
            }
        }
    }

    #[test]
    fn a_start_that_the_loop_does_not_know_is_tested_before_it() {
        // `0 - 6` is a subtraction in the form, not a constant.
        for (start, tested) in [
            ("0", false),
            ("6", false),
            ("7", true),
            ("0 - 6", true),
            ("n", true),
        ] {
            let src = format!(
                "module t
function f(xs: List<I64>, n: I64) -> I64 {{
  var s = {start}
  for x in xs {{ s = (s + x) % 7 }}
  return s
}}"
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), src.clone())], 1);
            let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
            let g = lower(f).expect("the sum changes");
            let shifts = (g.blocks[0].insts.iter())
                .filter(|i| matches!(i.op, Op::IntBit { op: BitOp::Shr, .. }))
                .count();
            assert_eq!(shifts, usize::from(tested), "{src}\n{g}");
        }
    }
}
