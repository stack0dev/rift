//! Divides by a constant with a multiplication, in the loops of the private copies of
//! machine code (`native::store::private`).
//!
//! `a / d` and `a % d` with a constant `d` become `Op::DivideBy`, which multiplies by the
//! inverse of `d` in place of dividing. The inverse is a constant of the form, so the code
//! generator keeps it in a register across the loop (`regs::keep_constants`). Outside a
//! loop it would be built for one use, and the division stays.
//!
//! The inverse of `d` is `m = floor(2^(64 + s) / d) + 1` for the smallest `s` with
//! `e = m * d - 2^(64 + s) <= 2^(s + 1)`, and the quotient of `n` is the high part of
//! `n * m`, shifted right by `s`, plus one when `n` is negative. Why it is exact for every
//! `n` of 64 bits: `n * m / 2^(64 + s)` is `n / d + n * e / (d * 2^(64 + s))`.
//!
//! - For `0 <= n < 2^63` the second term is at least 0 and below `1 / d`, so both have the
//!   same whole part.
//! - For `n = -k` with `0 < k <= 2^63`, `k * m / 2^(64 + s)` is above `k / d` and at most
//!   `(k + 1) / d`, so rounding it up gives `floor(k / d) + 1`. The shift rounds the
//!   negative product down, to minus that number, and adding one gives `-floor(k / d)`.
//!
//! An `s` below 63 exists for every `d`: with `2^(s + 1)` the power of two at or above
//! `d`, `e <= d` is enough. `m` is then below `2^64`; when it is `2^63` or more, the
//! signed multiplication reads `m - 2^64`, and `n` is added to the high part.

use super::{Const, Func, Inst, Kind, Op, Val};
use crate::check::IntKind;
use crate::compile::Arith;

/// How a division by a constant multiplies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Inverse {
    /// `m`, as the bits of an `I64`.
    pub multiplier: i64,
    pub shift: u32,
}

impl Inverse {
    /// The inverse of `d`, or `None` for a divisor below 3 and for a power of two, which
    /// have shorter code (`consts::Immediate`).
    pub(crate) fn of(d: i64) -> Option<Inverse> {
        if d < 3 || d.count_ones() == 1 {
            return None;
        }
        let d = d as u128;
        (0..63).find_map(|shift| {
            let power = 1u128 << (64 + shift);
            let m = power / d + 1;
            (m < 1 << 64 && m * d - power <= 1 << (shift + 1)).then_some(Inverse {
                multiplier: m as u64 as i64,
                shift,
            })
        })
    }

    /// Whether the number divided is added to the high part of the product.
    pub(crate) fn adds(self) -> bool {
        self.multiplier < 0
    }

    /// `n / d`, as machine code computes it.
    #[cfg(test)]
    fn quotient(self, n: i64) -> i64 {
        let high = ((i128::from(n) * i128::from(self.multiplier)) >> 64) as i64;
        let high = high.wrapping_add(if self.adds() { n } else { 0 });
        (high >> self.shift).wrapping_add((n as u64 >> 63) as i64)
    }
}

/// `f` and its function values with the divisions of their loops changed, or `None` when
/// there is none.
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
    let mut found: Vec<(usize, usize, Inverse)> = Vec::new();
    let mut constants: Option<Vec<Option<i64>>> = None;
    for (from, to) in loops(f) {
        for (bi, b) in f.blocks.iter().enumerate().take(to + 1).skip(from) {
            for (ii, inst) in b.insts.iter().enumerate() {
                let Op::IntArith {
                    kind,
                    op,
                    b,
                    proved,
                    ..
                } = inst.op
                else {
                    continue;
                };
                // The word of a `U64` is not a signed number. A bounded remainder is a
                // comparison.
                if !matches!(op, Arith::Div | Arith::Rem)
                    || kind == IntKind::U64
                    || proved.bounded_remainder
                {
                    continue;
                }
                let constants = constants.get_or_insert_with(|| int_constants(f));
                if let Some(inverse) = constants[b.0 as usize].and_then(Inverse::of) {
                    found.push((bi, ii, inverse));
                }
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    let mut out = f.clone();
    // The last first, so that the places before it stay right.
    for &(bi, ii, inverse) in found.iter().rev() {
        out.kinds.push(Kind::Int(IntKind::I64));
        let by = Val(out.kinds.len() as u32 - 1);
        let insts = &mut out.blocks[bi].insts;
        let Op::IntArith { op, a, b, .. } = insts[ii].op else {
            unreachable!("a division was found there");
        };
        insts[ii].op = Op::DivideBy {
            a,
            inverse: by,
            shift: inverse.shift,
            adds: inverse.adds(),
            remainder: (op == Arith::Rem).then_some(b),
        };
        let span = insts[ii].span;
        insts.insert(
            ii,
            Inst {
                dst: Some(by),
                op: Op::Const(Const::Int(inverse.multiplier)),
                span,
            },
        );
    }
    let verified = super::verify(&out, audited);
    debug_assert!(verified.is_ok(), "{verified:?}\n{out}");
    verified.ok().map(|()| out)
}

/// By value: the integer it is a constant of.
fn int_constants(f: &Func) -> Vec<Option<i64>> {
    let mut out = vec![None; f.kinds.len()];
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        if let (Some(v), Op::Const(Const::Int(n))) = (inst.dst, &inst.op) {
            out[v.0 as usize] = Some(*n);
        }
    }
    out
}

/// The blocks of each loop, first and last: from a block that a jump goes back to, to the
/// last block that does so. A loop inside another is left out.
fn loops(f: &Func) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (at, b) in f.blocks.iter().enumerate() {
        for t in b.end.each_target() {
            let to = t.block.0 as usize;
            if to <= at {
                out.push((to, at));
            }
        }
    }
    out.sort_unstable();
    out.dedup_by(|inner, outer| {
        let overlap = inner.0 <= outer.1;
        if overlap {
            outer.1 = outer.1.max(inner.1);
        }
        overlap
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn an_inverse_gives_the_quotient_of_every_number_at_an_edge() {
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut divisors: Vec<i64> = (3..3000).collect();
        for power in 1..63 {
            divisors.extend([(1i64 << power) - 1, (1i64 << power).wrapping_add(1)]);
        }
        divisors.extend([1_000_000_007, 1_000_003, i64::MAX, i64::MAX - 1]);
        divisors.extend((0..3000).map(|_| (next() >> (1 + next() % 61)) as i64));
        let mut added = 0;
        for d in divisors {
            let Some(inverse) = Inverse::of(d) else {
                assert!(d < 3 || d.count_ones() == 1, "{d}");
                continue;
            };
            added += u32::from(inverse.adds());
            let mut numbers = vec![0, 1, -1, i64::MAX, i64::MIN, i64::MIN + 1];
            // The multiples of `d` with their neighbours, at both ends and at random: a
            // wrong quotient shows first there.
            let last = i64::MAX / d;
            for k in [1, 2, last - 1, last, next() as i64 % (last + 1)] {
                for n in [k.wrapping_mul(d), k.wrapping_mul(-d)] {
                    numbers.extend([n.wrapping_sub(1), n, n.wrapping_add(1)]);
                }
            }
            numbers.push(next() as i64);
            for n in numbers {
                assert_eq!(inverse.quotient(n), n / d, "{n} / {d}: {inverse:?}");
            }
        }
        assert!(added > 100, "{added}");
    }

    /// The form of `t.f`, a loop that computes `line` for `n` of kind `kind`, after the
    /// pass, with whether the pass changed it.
    fn lowered(kind: &str, line: &str) -> (Func, bool) {
        let src = format!(
            "module t

function f(n: {kind}, times: I64) -> {kind} {{
  var a = n
  for i in list_range(0, times) {{
    a = {line}
  }}
  return a / 11
}}
"
        );
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        lower(f, false).map_or_else(|| (f.clone(), false), |f| (f, true))
    }

    #[test]
    fn a_division_by_a_constant_in_a_loop_multiplies_and_no_other_does() {
        let count = |f: &Func, op: fn(&Op) -> bool| {
            let insts = f.blocks.iter().flat_map(|b| &b.insts);
            insts.filter(|i| op(&i.op)).count()
        };
        for (kind, line, changed) in [
            ("I64", "a / 7", 1),
            ("I64", "a % 1000 + a / 10", 2),
            ("I32", "a % 7", 1),
            ("U8", "a / 3", 1),
            ("U32", "a % 1000", 1),
            // The word of a `U64` is not a signed number.
            ("U64", "a / 7", 0),
            // Shifts, and divisors that are not constants.
            ("I64", "a / 8", 0),
            ("I64", "a % 2", 0),
            ("I64", "a / 1", 0),
            ("I64", "a / (0 - 7)", 0),
            ("I64", "a / times", 0),
        ] {
            let (f, any) = lowered(kind, line);
            assert_eq!(any, changed > 0, "{kind} {line}: {f}");
            let multiplied = count(&f, |op| matches!(op, Op::DivideBy { .. }));
            assert_eq!(multiplied, changed, "{kind} {line}: {f}");
            // The division after the loop, and the ones of the loop that stay.
            let divided = count(
                &f,
                |op| matches!(op, Op::IntArith { op, .. } if matches!(op, Arith::Div | Arith::Rem)),
            );
            let written = line.matches(['/', '%']).count();
            assert_eq!(divided, 1 + written - changed, "{kind} {line}: {f}");
        }
    }
}
