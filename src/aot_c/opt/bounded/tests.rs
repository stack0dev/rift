use super::*;
use crate::store::Workspace;

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }

    /// An end of the range as often as a number inside it.
    fn number(&mut self, range: Range) -> i128 {
        match self.below(4) {
            0 => range.lo,
            1 => range.hi,
            _ => {
                let width = (range.hi - range.lo + 1).min(1 << 60);
                range.lo + self.below(width as usize) as i128
            }
        }
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

fn function(source: &str) -> Func {
    let (ws, _) = Workspace::build(vec![("t.rift".into(), format!("module t\n\n{source}"))], 1);
    let id = ws.lookup("t", "f").expect("the module defines f");
    match ws.typed(id) {
        Ok(f) => f.clone(),
        Err(e) => panic!("{e}\n{source}"),
    }
}

/// The only loop of `f`.
fn shape<'a>(f: &'a Func, facts: &Facts<'a>) -> Option<Shape<'a>> {
    let plan = Plan::default();
    (0..f.blocks.len()).find_map(|b| Shape::find(&plan, f, facts, b))
}

/// Runs the loop with real numbers from the limits of its test, and checks the
/// operands and the result of each arithmetic instruction against its ranges.
/// Returns the number of passes.
fn run(r: &mut Random, f: &Func, ranges: &Ranges, source: &str) -> i128 {
    let shape = ranges.shape;
    let limits = ranges.limits;
    let bound = [1i128 << limits.passes, (1 << limits.passes) - 1][r.below(2)];
    let mut values: BTreeMap<Val, i128> = BTreeMap::new();
    let outside = |r: &mut Random, values: &mut BTreeMap<Val, i128>, v: Val| {
        *values.entry(v).or_insert_with(|| {
            let kind = int_kind(f, v).unwrap();
            ranges.constant(v).unwrap_or_else(|| {
                let limited = limits.outside && kind == IntKind::I64;
                r.number(if limited {
                    Range::within(OUTSIDE)
                } else {
                    Range::of(kind)
                })
            })
        })
    };
    for &p in &f.blocks[shape.header].params {
        let Some(kind) = int_kind(f, p) else { continue };
        let first = ranges.constant(shape.start(f, p)).unwrap_or_else(|| {
            if p == shape.counter {
                r.below(3) as i128
            } else if kind == IntKind::I64 && ranges.params[&p] != Range::of(kind) {
                r.number(Range::within(limits.start))
            } else {
                r.number(Range::of(kind))
            }
        });
        values.insert(p, first);
    }

    let mut at = shape.header;
    let mut passes = 0;
    loop {
        for inst in &f.blocks[at].insts {
            let Some(d) = inst.dst else { continue };
            let mut number = |v: Val| {
                if v == shape_bound(f, shape) {
                    bound
                } else {
                    outside(r, &mut values, v)
                }
            };
            let result = match inst.op {
                Op::Const(Const::Int(n)) => i128::from(n),
                Op::Compare { rel, a, b, .. } => {
                    let (x, y) = (number(a), number(b));
                    i128::from(match rel {
                        Rel::Eq => x == y,
                        Rel::Ne => x != y,
                        Rel::Lt => x < y,
                        Rel::Le => x <= y,
                        Rel::Gt => x > y,
                        Rel::Ge => x >= y,
                    })
                }
                Op::IntArith { op, a, b, .. } => {
                    let (x, y) = (number(a), number(b));
                    let sum = ranges.sums[&d];
                    assert!(
                        sum.a.has(x),
                        "{d}: {x} is not in {:?}\n{f}\n{source}",
                        sum.a
                    );
                    assert!(
                        sum.b.has(y),
                        "{d}: {y} is not in {:?}\n{f}\n{source}",
                        sum.b
                    );
                    if y == 0 && matches!(op, Arith::Div | Arith::Rem) {
                        return passes;
                    }
                    let exact = match op {
                        Arith::Add => x + y,
                        Arith::Sub => x - y,
                        Arith::Mul => x * y,
                        Arith::Div => x / y,
                        Arith::Rem => x % y,
                    };
                    assert!(
                        sum.exact.has(exact),
                        "{d}: {exact} is not in {:?}\n{f}\n{source}",
                        sum.exact
                    );
                    exact
                }
                Op::IntBit { op, a, b, .. } => {
                    let (x, y) = (number(a) as i64, number(b) as i64);
                    i128::from(match op {
                        BitOp::And => x & y,
                        BitOp::Shr => x >> y,
                        _ => unreachable!("not in these programs"),
                    })
                }
                Op::CallBuiltin { ref args, .. } => number(args[0]),
                Op::Step | Op::ListLen { .. } | Op::BytesLen { .. } => continue,
                Op::ListGet { .. } | Op::BytesGet { .. } => {
                    r.number(Range::of(int_kind(f, d).unwrap()))
                }
                ref op => unreachable!("not in these programs: {op:?}"),
            };
            if int_kind(f, d).is_some_and(|k| !Range::of(k).has(result)) {
                return passes;
            }
            values.insert(d, result);
        }
        let to = match &f.blocks[at].end {
            End::Jump(t) => t,
            End::Branch { cond, then, els } => {
                if values[cond] != 0 {
                    then
                } else {
                    els
                }
            }
            end => unreachable!("not in a loop: {end:?}"),
        };
        let next = to.block.0 as usize;
        if !shape.order.contains(&next) {
            return passes;
        }
        passes += i128::from(next == shape.header);
        let moved: Vec<(Val, i128)> = f.blocks[next]
            .params
            .iter()
            .zip(&to.args)
            .filter(|(p, _)| int_kind(f, **p).is_some())
            .map(|(&p, &a)| (p, outside(r, &mut values, a)))
            .collect();
        values.extend(moved);
        at = next;
    }
}

fn shape_bound(f: &Func, shape: &Shape) -> Val {
    let insts = &f.blocks[shape.header].insts;
    let bound = insts.iter().rev().find_map(|i| match i.op {
        Op::Compare { b, .. } => Some(b),
        _ => None,
    });
    bound.expect("the header compares the counter with the bound")
}

fn expression(r: &mut Random, depth: usize) -> String {
    if depth == 0 {
        return r
            .pick(&[
                "a",
                "a",
                "c",
                "i",
                "k",
                "xs[i]",
                "int_of_u8(b[i])",
                "3",
                "31",
                "(-7)",
            ])
            .into();
    }
    let (a, b) = (expression(r, depth - 1), expression(r, depth - 1));
    match r.below(9) {
        0..=2 => format!("({a} + {b})"),
        3 | 4 => format!("({a} - {b})"),
        5 => format!("({a} * {b})"),
        6 => format!("({a} % {})", r.pick(&["7", "1000", "(-9)", "k"])),
        7 => format!("({a} / {})", r.pick(&["2", "1000", "(-1)", "k"])),
        _ => r
            .pick(&["(a & 255)", "(c >> 3)", "(i & c)", "(a >> 63)"])
            .into(),
    }
}

fn source(r: &mut Random) -> String {
    let (x, y, z) = (expression(r, 1), expression(r, 2), expression(r, 1));
    let step = r.pick(&["1", "1", "2"]);
    let less = r.pick(&["<", "<="]);
    let start = r.pick(&["s", "0", "5"]);
    let body = match r.below(4) {
        0 => format!("    a = a + {x}\n    c = {y}\n"),
        1 => format!(
            "    if {x} > {z} {{\n      a = a - {z}\n    }} else {{\n      c = c + i\n    }}\n"
        ),
        2 => format!("    a = {y} % 1000\n    c = c + a\n"),
        _ => format!("    c = a\n    a = {y}\n"),
    };
    format!(
        "function f(xs: List<I64>, b: Bytes, s: I64, n: I64, k: I64) -> I64 {{\n  \
         var a = {start}\n  var c = s\n  var i = 0\n  while i {less} n {{\n{body}    i = i + {step}\n  }}\n  \
         return a + c\n}}\n"
    )
}

#[test]
fn every_number_of_a_loop_at_its_limits_is_in_its_range() {
    let mut r = Random(0x2545_f491_4f6c_dd1d);
    let (mut loops, mut settled, mut longest) = (0, 0, 0);
    for _ in 0..400 {
        let source = source(&mut r);
        let f = function(&source);
        let facts = Facts::collect(&f);
        let Some(shape) = shape(&f, &facts) else {
            continue;
        };
        loops += 1;
        for (passes, start) in [(3, 5), (3, 61), (4, 31), (1, 8)] {
            for outside in [false, true] {
                let limits = Limits {
                    passes,
                    start,
                    outside,
                };
                let ranges = Ranges::settle(&f, &facts, &shape, limits).expect("a counted loop");
                settled += usize::from(!ranges.unchecked(&Plan::default()).is_empty());
                for _ in 0..12 {
                    longest = longest.max(run(&mut r, &f, &ranges, &source));
                }
            }
        }
    }
    assert!(loops > 380, "{loops} loops");
    assert!(
        settled > 1500,
        "{settled} choices of limits left out a check"
    );
    assert_eq!(longest, 17, "a closed bound of 16 allows 17 passes");
}

/// The lines of the copy that differ from the loop.
fn copied(source: &str) -> Option<(String, Vec<String>)> {
    let f = function(source);
    let facts = Facts::collect(&f);
    let mut plan = Plan::default();
    plan.bounded(&f, &facts);
    let copy = plan.bounded.into_values().next()?;
    Some((
        copy.test,
        copy.code.into_values().map(|c| c.trim().into()).collect(),
    ))
}

#[test]
fn a_sum_of_bytes_is_added_without_a_check_and_read_through_a_pointer() {
    let (test, code) = copied(
        "function f(b: Bytes) -> I64 {\n  var a = 0\n  var i = 0\n  while i < bytes_length(b) {\n    \
         a = a + int_of_u8(b[i])\n    i = i + 1\n  }\n  return a\n}\n",
    )
    .expect("a copy");
    assert!(test.contains("<= 1099511627776LL"), "{test}");
    assert!(code.iter().any(|c| c.contains("_at_v0_")), "{code:?}");
    assert!(code.iter().all(|c| !c.contains("overflow")), "{code:?}");
}

#[test]
fn a_sum_of_any_numbers_keeps_its_check() {
    let (_, code) = copied(
        "function f(xs: List<I64>) -> I64 {\n  var a = 0\n  var i = 0\n  while i < list_length<I64>(xs) {\n    \
         a = a + xs[i]\n    i = i + 1\n  }\n  return a\n}\n",
    )
    .expect("a copy that reads through a pointer");
    assert!(
        code.iter().all(|c| c.is_empty() || c.contains("_at_v0_")),
        "{code:?}"
    );
    assert!(code.len() <= 2, "{code:?}");
}

#[test]
fn a_loop_that_pushes_or_counts_down_gets_no_copy() {
    for body in [
        "var ys = xs\n  var i = 0\n  while i < n {\n    ys = list_push(ys, i)\n    i = i + 1\n  }\n  return list_length<I64>(ys)",
        "var a = 0\n  var i = n\n  while i > 0 {\n    a = a + 1\n    i = i - 1\n  }\n  return a",
        "var a = 0\n  var i = 0\n  while i < n {\n    a = a + 1\n    i = i + a\n  }\n  return a",
    ] {
        let source = format!("function f(xs: List<I64>, n: I64) -> I64 {{\n  {body}\n}}\n");
        assert!(copied(&source).is_none(), "{source}");
    }
}

#[test]
fn an_element_that_a_pass_before_set_is_read_from_a_local() {
    let set = |at: &str, value: &str| {
        let (_, code) = copied(&format!(
            "function f(xs: List<I64>) -> List<I64> {{\n  var ys = xs\n  var i = 9\n  \
             while i < list_length<I64>(ys) {{\n    ys = list_set(ys, {at}, {value})\n    \
             i = i + 1\n  }}\n  return ys\n}}\n"
        ))
        .expect("a copy that sets through a pointer");
        code.join("\n")
    };
    let sums = set("i", "(ys[i - 1] + ys[i - 2]) % 1000");
    assert!(sums.contains("_2 = _set_"), "{sums}");
    assert_eq!(sums.matches("_at_").count(), 1, "one set: {sums}");
    // No pass set the element before, so it is read from the list.
    let fresh = set("i", "ys[i] % 1000");
    assert!(!fresh.contains("_set_"), "{fresh}");
    assert_eq!(fresh.matches("_at_").count(), 2, "{fresh}");
    // Too far back for a local: the read keeps its check.
    let far = set("i", "ys[i - 3] % 1000 + ys[i - 5] % 10");
    assert!(far.contains("_3 = _set_"), "{far}");
    assert_eq!(far.matches("_at_").count(), 1, "{far}");
    // The set is outside the list in the last pass, so it keeps its check, and
    // no local follows it.
    let past = copied(
        "function f(xs: List<I64>) -> List<I64> {\n  var ys = xs\n  var i = 0\n  \
         while i < list_length<I64>(ys) {\n    ys = list_set(ys, i + 1, ys[i] % 1000)\n    \
         i = i + 1\n  }\n  return ys\n}\n",
    );
    if let Some((_, code)) = past {
        assert!(!code.join("").contains("_set_"), "{code:?}");
    }
}
