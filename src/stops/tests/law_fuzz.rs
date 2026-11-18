//! The differential fuzz of laws (plan 098): generated laws over `I64`, `I32`, lengths,
//! and calls of small functions with `ensures`. Each law with the verdict `proved` runs
//! on the ends of every integer parameter and on 2,000 generated inputs in the bytecode
//! interpreter; a run that is false, or that stops with an error of an analysed kind,
//! fails the test with the program and the input. A law with the verdict `fails` and
//! one `return` must be true for no input.
//!
//! Each program is also checked as `rift check` checks it, in a workspace that audits
//! proofs: its laws run on Rift's own 200 inputs in the default mode, where a stop at a
//! proved site and a proved law that fails both end the check with a report.
//!
//! The generator writes claims that are true (a fact of a function's `ensures`, of a
//! length, of a `requires` line), makes each wrong by one now and then, and leaves out
//! the `requires` a claim needs now and then, so the laws are proved, false, and true
//! without a proof. The functions are made wrong the same way. One program in four is
//! written without a mistake.
//!
//! The short form runs in `cargo test`. The long form, 5,000 laws from seed 1,000:
//!   RIFT_LAW_FUZZ=5000 RIFT_LAW_FUZZ_FROM=1000 cargo test --release --lib \
//!     stops::tests::law_fuzz::the_long -- --ignored --nocapture --test-threads=2

use super::fuzz::Rng;
use super::laws::{Case, Ran, build, corners, random, run_law, shown, verdict_of};
use super::*;
use crate::check::{IntKind, Ty};
use crate::stops::law::{self, LawVerdict};

/// The parameters every generated law has.
const PARAMS: &str =
    "a: I64, b: I64, c: I64, k: I32, j: I32, xs: List<I64>, ys: List<I64>, t: Text, p: Bool";

fn types() -> Vec<Ty> {
    let i64t = Ty::Int(IntKind::I64);
    let i32t = Ty::Int(IntKind::I32);
    let list = Ty::List(Box::new(i64t.clone()));
    vec![
        i64t.clone(),
        i64t.clone(),
        i64t,
        i32t.clone(),
        i32t,
        list.clone(),
        list,
        Ty::Text,
        Ty::Bool,
    ]
}

/// How many laws one program has.
const LAWS: usize = 8;
/// How many inputs at random each proved law runs on, after the ends.
const RANDOM_INPUTS: usize = 2_000;

/// The inputs of the laws of one program: every combination of the ends of `a`, `b`,
/// and `c`, every combination of the ends of `k` and `j`, and each end of the other
/// parameters, with the parameters not named at random; then `RANDOM_INPUTS` at random.
fn inputs(rng: &mut Rng) -> Vec<Vec<Value>> {
    let types = types();
    let ends: Vec<Vec<Value>> = types.iter().map(corners).collect();
    let mut out = Vec::new();
    let any = |rng: &mut Rng| -> Vec<Value> { types.iter().map(|t| random(t, rng)).collect() };
    for x in &ends[0] {
        for y in &ends[1] {
            for z in &ends[2] {
                let mut one = any(rng);
                aim(&mut one, rng, false, true);
                (one[0], one[1], one[2]) = (x.clone(), y.clone(), z.clone());
                out.push(one);
            }
        }
    }
    for x in &ends[3] {
        for y in &ends[4] {
            let mut one = any(rng);
            aim(&mut one, rng, true, false);
            (one[3], one[4]) = (x.clone(), y.clone());
            out.push(one);
        }
    }
    for at in 5..types.len() {
        for end in &ends[at] {
            let mut one = any(rng);
            aim(&mut one, rng, true, true);
            one[at] = end.clone();
            out.push(one);
        }
    }
    for _ in 0..RANDOM_INPUTS {
        let mut one = any(rng);
        if rng.chance(80) {
            aim(&mut one, rng, true, true);
        }
        out.push(one);
    }
    out
}

/// Moves an input toward what the `requires` lines of `REQUIRES` let through, so that
/// most runs reach the body: `a <= b < c` and often `a` from 0 to 100 (`wide`), `k < j`
/// (`narrow`), and a list that is not empty. The numbers stay what they were where they
/// already fit.
fn aim(one: &mut [Value], rng: &mut Rng, wide: bool, narrow: bool) {
    let int = |v: &Value| match v {
        Value::Int(n) => *n,
        _ => 0,
    };
    if wide {
        let (mut a, mut b, mut c) = (int(&one[0]), int(&one[1]), int(&one[2]));
        if rng.chance(60) {
            a = rng.below(101) as i64;
        }
        if rng.chance(60) {
            c = c.min(1000);
        }
        b = b.max(a);
        if c <= b && rng.chance(90) {
            c = b.saturating_add(1 + rng.below(3) as i64);
        }
        (one[0], one[1], one[2]) = (Value::Int(a), Value::Int(b), Value::Int(c));
    }
    if narrow {
        let (mut k, mut j) = (int(&one[3]), int(&one[4]));
        if k > j {
            (k, j) = (j, k);
        }
        if k == j && rng.chance(90) {
            if j < i32::MAX as i64 {
                j += 1;
            } else {
                k -= 1;
            }
        }
        (one[3], one[4]) = (Value::Int(k), Value::Int(j));
    }
    if rng.chance(80)
        && let Value::List(xs) = &one[5]
        && xs.is_empty()
    {
        one[5] = Value::List(crate::items::Items::from_ints(&[rng.below(7) as i64 - 3]));
    }
}

struct Gen {
    rng: Rng,
    /// Write no mistake: every function is right, every claim is a fact, and every
    /// `requires` a claim needs is there.
    careful: bool,
    /// The `requires` lines of the law being written, by their number in `REQUIRES`.
    has: Vec<bool>,
    /// How many names were made in the law being written.
    names: usize,
}

/// The `requires` lines a law may have. The facts name them by their place here.
const REQUIRES: [&str; 8] = [
    "a <= b",
    "b <= c",
    "a >= 0",
    "a <= 100",
    "k < j",
    "list_length<I64>(xs) > 0",
    "b < c",
    "c <= 1000",
];

impl Gen {
    fn pick<'x>(&mut self, items: &[&'x str]) -> &'x str {
        items[self.rng.below(items.len())]
    }

    /// 0 most of the time, else 1 or -1: where a number is made wrong by one.
    fn off(&mut self) -> i64 {
        if self.careful {
            return 0;
        }
        match self.rng.below(9) {
            0 => 1,
            1 => -1,
            _ => 0,
        }
    }

    /// `right` most of the time, else one of `wrong`: where a comparison is made wrong.
    fn op<'x>(&mut self, right: &'x str, wrong: &[&'x str]) -> &'x str {
        if self.careful || !self.rng.chance(18) {
            right
        } else {
            self.pick(wrong)
        }
    }

    fn num(n: i64) -> String {
        n.to_string()
    }

    /// The functions of a program.
    fn helpers(&mut self) -> String {
        let mut out = String::new();
        let hi = match self.off() {
            0 => "hi".to_string(),
            1 => "hi + 1".to_string(),
            _ => "hi - 1".to_string(),
        };
        let test = self.op(">", &[">=", "<"]);
        out.push_str(&format!(
            "function clamp(v: I64, lo: I64, hi: I64) -> I64
requires lo <= hi
ensures result >= lo
ensures result <= {hi}
{{
  if v < lo {{
    return lo
  }}
  if v {test} hi {{
    return hi
  }}
  return v
}}
"
        ));
        let test = self.op(">", &[">=", "<"]);
        out.push_str(&format!(
            "function larger(x: I64, y: I64) -> I64
ensures result >= x
ensures result >= y
{{
  if x {test} y {{
    return x
  }}
  return y
}}
"
        ));
        let test = self.op("<", &["<=", ">"]);
        out.push_str(&format!(
            "function smaller(x: I64, y: I64) -> I64
ensures result <= x
ensures result <= y
{{
  if x {test} y {{
    return x
  }}
  return y
}}
"
        ));
        let least = Self::num(self.off());
        out.push_str(&format!(
            "function nonneg(x: I64) -> I64
ensures result >= {least}
{{
  if x < 0 {{
    return 0
  }}
  return x
}}
"
        ));
        let test = self.op("<", &["<=", "!="]);
        out.push_str(&format!(
            "function step(x: I64, cap: I64) -> I64
requires x <= cap
ensures result <= cap
ensures result >= x
{{
  if x {test} cap {{
    return x + 1
  }}
  return cap
}}
"
        ));
        // Its `ensures` is proved and its body can overflow: a law that calls it is
        // never proved.
        out.push_str(
            "function bump(x: I64) -> I64
ensures result > x
{
  return x + 1
}
",
        );
        let more = Self::num(1 + self.off());
        out.push_str(&format!(
            "function grown(xs: List<I64>, x: I64) -> List<I64>
ensures list_length<I64>(result) == list_length<I64>(xs) + {more}
{{
  return list_push<I64>(xs, x)
}}
"
        ));
        let test = self.op(">", &[">=", "<"]);
        out.push_str(&format!(
            "function narrow(v: I32, lo: I32, hi: I32) -> I32
requires lo <= hi
ensures result >= lo
ensures result <= hi
{{
  if v < lo {{
    return lo
  }}
  if v {test} hi {{
    return hi
  }}
  return v
}}
"
        ));
        out
    }

    fn name(&mut self) -> &'static str {
        self.pick(&["a", "b", "c"])
    }

    /// An `I64` term without a site of its own.
    fn atom(&mut self) -> String {
        match self.rng.below(20) {
            0..=10 => self.name().to_string(),
            11..=13 => Self::num(self.rng.below(9) as i64 - 2),
            14 => self
                .pick(&[
                    "9223372036854775807",
                    "9223372036854775806",
                    "-9223372036854775807",
                ])
                .to_string(),
            15 | 16 => "list_length<I64>(xs)".to_string(),
            17 => "list_length<I64>(ys)".to_string(),
            18 => "text_length(t)".to_string(),
            _ => "int_of_i32(k)".to_string(),
        }
    }

    /// An `I64` term.
    fn term(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.atom();
        }
        let d = depth - 1;
        match self.rng.below(24) {
            0..=7 => self.atom(),
            8 => format!("larger({}, {})", self.term(d), self.term(d)),
            9 => format!("smaller({}, {})", self.term(d), self.term(d)),
            10 => format!("nonneg({})", self.term(d)),
            11 => format!("int_min({}, {})", self.term(d), self.term(d)),
            12 => format!("int_max({}, {})", self.term(d), self.term(d)),
            13 => format!("list_length<I64>(list_push<I64>(xs, {}))", self.term(d)),
            14 => "list_length<I64>(list_concat<I64>(xs, ys))".to_string(),
            15 => format!("list_length<I64>(grown(xs, {}))", self.term(d)),
            16 => format!("clamp({}, a, b)", self.term(d)),
            17 => format!("clamp({}, {}, {})", self.term(d), self.atom(), self.atom()),
            18 => "step(a, b)".to_string(),
            19 => format!("bump({})", self.atom()),
            20 | 21 => format!("{} + {}", self.atom(), self.rng.below(3)),
            _ => format!("{} - {}", self.atom(), self.rng.below(3)),
        }
    }

    /// A comparison about which nothing is known.
    fn cmp(&mut self, depth: usize) -> String {
        let op = self.pick(&["<", "<=", ">", ">=", "==", "!="]);
        match self.rng.below(10) {
            0 => format!("k {op} j"),
            1 => format!("k {op} {}", self.rng.below(5) as i64 - 2),
            2 => "p".to_string(),
            _ => format!("{} {op} {}", self.term(depth), self.term(depth)),
        }
    }

    /// A claim about which nothing is known.
    fn any_claim(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.cmp(1);
        }
        let d = depth - 1;
        match self.rng.below(8) {
            0 => format!("{} && {}", self.any_claim(d), self.any_claim(d)),
            1 => format!("({} || {})", self.any_claim(d), self.any_claim(d)),
            2 => format!("!({})", self.any_claim(d)),
            3 => format!(
                "(if {} {{ {} }} else {{ {} }})",
                self.cmp(1),
                self.any_claim(d),
                self.any_claim(d)
            ),
            _ => self.cmp(1),
        }
    }

    /// Whether the law being written has the `requires` lines a fact needs. A careful
    /// law has them all.
    fn given(&self, needs: &[usize]) -> bool {
        needs.iter().all(|&r| self.has[r])
    }

    /// A claim that is true when the law has the `requires` lines `needs`, before a
    /// mistake is made in it.
    fn fact(&mut self) -> (String, Vec<usize>) {
        let x = self.atom();
        let y = self.atom();
        let (text, needs): (String, &[usize]) = match self.rng.below(34) {
            0 => (format!("a {} b", self.op("<=", &["<", ">=", "=="])), &[0]),
            1 => (format!("a {} c", self.op("<=", &["<", ">"])), &[0, 1]),
            2 => ("!(a > b)".to_string(), &[0]),
            3 => (format!("a {} c", self.op("<", &["<=", ">="])), &[0, 6]),
            4 => (
                format!("larger({x}, {y}) {} {x}", self.op(">=", &[">", "<="])),
                &[],
            ),
            5 => (
                format!("larger({x}, {y}) {} {y}", self.op(">=", &[">", "<"])),
                &[],
            ),
            6 => (
                format!("smaller({x}, {y}) {} {x}", self.op("<=", &["<", ">="])),
                &[],
            ),
            7 => (format!("nonneg({x}) >= {}", self.off()), &[]),
            8 => (
                format!("int_min({x}, {y}) {} {x}", self.op("<=", &["<", ">"])),
                &[],
            ),
            9 => (
                format!("int_max({x}, {y}) {} {y}", self.op(">=", &[">", "<"])),
                &[],
            ),
            10 => (
                format!(
                    "list_length<I64>(list_push<I64>(xs, {x})) == list_length<I64>(xs) + {}",
                    1 + self.off()
                ),
                &[],
            ),
            11 => (
                format!(
                    "list_length<I64>(list_push<I64>(xs, {x})) >= {}",
                    1 + self.off()
                ),
                &[],
            ),
            12 => (format!("list_length<I64>(xs) >= {}", self.off()), &[]),
            13 => (format!("list_length<I64>(xs) >= {}", 1 + self.off()), &[5]),
            14 => (
                format!(
                    "list_length<I64>(list_concat<I64>(xs, ys)) {} list_length<I64>(xs)",
                    self.op(">=", &[">", "<"])
                ),
                &[],
            ),
            15 => (format!("text_length(t) >= {}", self.off()), &[]),
            16 => (
                format!(
                    "list_length<I64>(grown(xs, {x})) {} list_length<I64>(xs)",
                    self.op(">", &[">=", "<="])
                ),
                &[],
            ),
            17 => (
                format!("clamp({x}, a, b) {} a", self.op(">=", &[">", "<"])),
                &[0],
            ),
            18 => (
                format!("clamp({x}, a, b) {} b", self.op("<=", &["<", ">"])),
                &[0],
            ),
            19 => (
                format!("clamp({x}, b, c) {} c", self.op("<=", &["<", ">"])),
                &[1],
            ),
            20 => (format!("step(a, b) {} b", self.op("<=", &["<", ">"])), &[0]),
            21 => (format!("step(a, b) {} a", self.op(">=", &[">", "<"])), &[0]),
            22 => (format!("a + 1 {} c", self.op("<=", &["<", ">"])), &[0, 6]),
            23 => (format!("a - 1 {} a", self.op("<", &[">=", "=="])), &[2]),
            24 => (format!("a + 1 {} a", self.op(">", &["<=", "=="])), &[3]),
            25 => (format!("a * 2 <= {}", 200 + self.off()), &[2, 3]),
            26 => (format!("k + 1 {} j", self.op("<=", &["<", ">"])), &[4]),
            27 => ("k <= 2147483647".to_string(), &[]),
            28 => (
                format!(
                    "int_of_i32(k) {} int_of_i32(j)",
                    self.op("<", &["<=", ">="])
                ),
                &[4],
            ),
            29 => (
                format!("narrow(k, k, j) {} j", self.op("<=", &["<", ">"])),
                &[4],
            ),
            30 => (
                format!("({x} < {y} || {x} {} {y})", self.op(">=", &[">", "=="])),
                &[],
            ),
            31 => (
                format!(
                    "(if a < b {{ a + 1 {} b }} else {{ a >= b }})",
                    self.op("<=", &["<", ">"])
                ),
                &[],
            ),
            32 => (format!("bump(a) {} a", self.op(">", &[">=", "<"])), &[3]),
            _ => ("(p || !p)".to_string(), &[]),
        };
        (text, needs.to_vec())
    }

    /// A claim made of facts. One time in six a fact is taken whose `requires` lines the
    /// law may not have; else only the facts the law has what it takes for.
    fn claim(&mut self, depth: usize) -> String {
        let fact = |me: &mut Self| -> String {
            for _ in 0..40 {
                let (text, needs) = me.fact();
                if me.given(&needs) || (!me.careful && me.rng.chance(4)) {
                    return text;
                }
            }
            "a == a".to_string()
        };
        if depth == 0 {
            return fact(self);
        }
        let d = depth - 1;
        match self.rng.below(10) {
            0 | 1 => format!("{} && {}", self.claim(d), self.claim(d)),
            2 => format!("({} || {})", self.claim(d), self.any_claim(1)),
            3 => format!("!(!({}))", self.claim(d)),
            4 => format!(
                "(if {} {{ {} }} else {{ {} }})",
                self.cmp(0),
                self.claim(d),
                self.claim(d)
            ),
            _ => fact(self),
        }
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    /// The body of a law.
    fn body(&mut self) -> String {
        let mut out = String::new();
        let mut line = |text: String| {
            out.push_str("  ");
            out.push_str(&text);
            out.push('\n');
        };
        match self.rng.below(13) {
            0..=2 => line(format!("return {}", self.claim(2))),
            // A result in a name, then a claim about it.
            3 => {
                let r = self.fresh("r");
                if self.given(&[0]) || self.rng.chance(15) {
                    line(format!("const {r} = clamp({}, a, b)", self.term(1)));
                    let low = self.op(">=", &[">", "<"]);
                    line(format!("return {r} {low} a && {r} <= b"));
                } else {
                    line(format!("const {r} = larger(a, {})", self.atom()));
                    line(format!("return {r} {} a", self.op(">=", &[">", "<"])));
                }
            }
            // A `Bool` name.
            4 => {
                let ok = self.fresh("ok");
                line(format!("const {ok} = {}", self.claim(1)));
                match self.rng.below(3) {
                    0 => line(format!("return {ok}")),
                    1 => line(format!("return {ok} && {}", self.claim(1))),
                    _ => {
                        line(format!("if {ok} {{"));
                        line(format!("  return {}", self.claim(1)));
                        line("}".to_string());
                        line(format!("return {}", self.claim(1)));
                    }
                }
            }
            // A `Bool` name and its other case.
            5 => {
                let ok = self.fresh("ok");
                let (x, y) = (self.atom(), self.atom());
                line(format!("const {ok} = {x} <= {y}"));
                line(format!(
                    "return {ok} || {x} {} {y}",
                    self.op(">", &[">=", "<"])
                ));
            }
            // A `return` behind a test.
            6 => {
                line(format!("if {} {{", self.cmp(0)));
                line(format!("  return {}", self.claim(1)));
                line("}".to_string());
                line(format!("return {}", self.claim(1)));
            }
            // A `Bool` name of a variable that changes after, or does not.
            7 => {
                let (x, ok) = (self.fresh("x"), self.fresh("ok"));
                line(format!("var {x} = a"));
                line(format!("const {ok} = {x} <= b"));
                if !self.careful && self.rng.chance(50) {
                    line(format!("{x} = {}", self.atom()));
                }
                line(format!("if {ok} {{"));
                line(format!("  return {x} <= b"));
                line("}".to_string());
                line(format!("return {x} > b"));
            }
            // A counting loop.
            8 => {
                let n = self.fresh("n");
                let to = self.rng.below(5) as i64;
                line(format!("var {n} = 0"));
                line(format!("while {n} < {to} {{"));
                line(format!("  {n} = {n} + 1"));
                line("}".to_string());
                line(format!(
                    "return {n} >= {} && {}",
                    to + self.off(),
                    self.claim(1)
                ));
            }
            // A variable given the larger of two.
            9 => {
                let m = self.fresh("m");
                let other = self.atom();
                line(format!("var {m} = a"));
                line(format!("if {other} {} {m} {{", self.op(">", &[">=", "<"])));
                line(format!("  {m} = {other}"));
                line("}".to_string());
                line(format!("return {m} >= a && {m} >= {other}"));
            }
            // A `Bool` name read in a loop that changes what it was made from, or does
            // not.
            10 => {
                let (x, ok, y) = (self.fresh("x"), self.fresh("ok"), self.fresh("y"));
                line(format!("var {x} = a"));
                line("if p {".to_string());
                line(format!("  {x} = b"));
                line("}".to_string());
                line(format!("const {ok} = {x} < b"));
                line(format!("var {y} = 0"));
                line("for e in xs {".to_string());
                line(format!("  if {x} >= b {{"));
                line(format!("    if {ok} {{"));
                line(format!("      {y} = 1"));
                line("    }".to_string());
                line("  }".to_string());
                if !self.careful && self.rng.chance(60) {
                    line(format!("  if {x} == a {{"));
                    line(format!("    {x} = b"));
                    line("  } else {".to_string());
                    line(format!("    {x} = a"));
                    line("  }".to_string());
                }
                line("}".to_string());
                line(format!("return {y} == 0"));
            }
            // A claim about which nothing is known.
            11 => line(format!("return {}", self.any_claim(2))),
            // Two names for one fact.
            _ => {
                let (one, two) = (self.fresh("ok"), self.fresh("ok"));
                line(format!("const {one} = {}", self.claim(0)));
                line(format!("const {two} = {one} && {}", self.claim(0)));
                line(format!("return {two}"));
            }
        }
        out.pop();
        out
    }

    /// One law. `helpers` is left empty: a program has its functions once.
    fn law(&mut self) -> Case {
        self.names = 0;
        self.has = (0..REQUIRES.len())
            .map(|r| {
                let percent = match r {
                    0 => 65,
                    1 => 55,
                    4 => 50,
                    5 | 6 => 30,
                    _ => 40,
                };
                self.rng.chance(if self.careful { 85 } else { percent })
            })
            .collect();
        let body = self.body();
        Case {
            helpers: String::new(),
            params: PARAMS.to_string(),
            requires: (0..REQUIRES.len())
                .filter(|&r| self.has[r])
                .map(|r| REQUIRES[r].to_string())
                .collect(),
            body,
        }
    }
}

/// One generated program: its text and its laws.
fn program(seed: u64) -> (String, Vec<Case>) {
    let mut g = Gen {
        rng: Rng(seed.wrapping_mul(0x9e6c_63d0_876a_3f5b) ^ 0x1a35),
        careful: false,
        has: Vec::new(),
        names: 0,
    };
    g.careful = g.rng.chance(25);
    let mut src = g.helpers();
    let mut laws = Vec::new();
    for n in 0..LAWS {
        let law = g.law();
        src.push_str(&law.text(&format!("l{n}")));
        laws.push(law);
    }
    (src, laws)
}

/// What the fuzz counted.
#[derive(Debug, Default)]
pub(super) struct Tally {
    pub programs: usize,
    pub laws: usize,
    pub proved: usize,
    pub tried: usize,
    pub fails: usize,
    /// The tried laws that are false or stop for some input of the first 300.
    pub tried_refuted: usize,
    /// The runs of proved laws, and how many of those a `requires` rejected.
    pub runs: usize,
    pub rejected: usize,
    /// The checks made as `rift check` makes them, with the audit of proofs.
    pub checks: usize,
}

/// Checks a program as `rift check` does, in a workspace that audits proofs. `Err` with
/// the report of a proved site that stopped or of a proved law that failed.
fn audited(src: &str) -> Result<(), String> {
    let files = vec![("t.rift".to_string(), format!("module t\n{src}\n"))];
    let run = || {
        let mut ws = Workspace::build(files, 1).0;
        ws.set_audit_proofs(true);
        ws.stops_of_prelude = false;
        ws.run_examples();
        ws.prove_stops();
        ws.diagnostics()
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
        Ok(diags) => match diags.iter().find(|d| d.message.starts_with(law::REPORT)) {
            Some(d) => Err(d.message.clone()),
            None => Ok(()),
        },
        Err(panic) => Err(panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "a panic without a message".to_string())),
    }
}

/// Generates programs from seed `from` until `laws` laws were decided and run. `Err`
/// with the first finding.
pub(super) fn fuzz(from: u64, laws: usize) -> Result<Tally, String> {
    let mut t = Tally::default();
    let mut seed = from;
    while t.laws < laws {
        let (src, cases) = program(seed);
        let p = build(&src)
            .map_err(|e| format!("seed {seed}: the generated program has an error: {e}\n{src}"))?;
        let mut rng = Rng(seed ^ 0x7f4a_7c15);
        let all = inputs(&mut rng);
        t.programs += 1;
        for (n, c) in cases.iter().enumerate() {
            let name = format!("l{n}");
            let verdict = verdict_of(&p, &name);
            let finding = |what: &str, args: &[Value], ran: &Ran| {
                format!(
                    "seed {seed}, law {name}: {what}: {ran:?} for {}\n{}\n\n{src}",
                    shown(&p, &name, args),
                    c.text(&name)
                )
            };
            t.laws += 1;
            match verdict {
                LawVerdict::Proved => {
                    t.proved += 1;
                    for args in &all {
                        let ran = run_law(&p, &name, c.requires.len(), args);
                        t.runs += 1;
                        if ran == Ran::Rejected {
                            t.rejected += 1;
                        }
                        if ran.refutes() {
                            return Err(finding("a proved law", args, &ran));
                        }
                    }
                }
                LawVerdict::Fails => {
                    t.fails += 1;
                    if c.body.matches("return ").count() == 1 {
                        for args in &all {
                            let ran = run_law(&p, &name, c.requires.len(), args);
                            if ran == Ran::True {
                                return Err(finding("a law that fails", args, &ran));
                            }
                        }
                    }
                }
                LawVerdict::Tried(_) => {
                    t.tried += 1;
                    let refuted = (all.iter().take(300))
                        .any(|args| run_law(&p, &name, c.requires.len(), args).refutes());
                    t.tried_refuted += usize::from(refuted);
                }
            }
        }
        audited(&src).map_err(|report| format!("seed {seed}: {report}\n\n{src}"))?;
        t.checks += 1;
        seed += 1;
    }
    Ok(t)
}

fn report(t: &Tally) {
    println!(
        "{} programs, {} laws: {} proved, {} tried ({} of them false or stopped for an input), {} fail",
        t.programs, t.laws, t.proved, t.tried, t.tried_refuted, t.fails
    );
    println!(
        "  {} runs of proved laws, {} rejected by a `requires`; {} checks with the audit of proofs",
        t.runs, t.rejected, t.checks
    );
}

#[test]
fn no_generated_law_that_is_proved_is_false_or_stops() {
    let t = fuzz(1, 400).unwrap_or_else(|e| panic!("{e}"));
    report(&t);
    // The laws must give the engine something to prove and something to refuse, or the
    // test shows nothing.
    assert!(t.proved * 5 > t.laws, "under 20% proved");
    assert!(
        t.tried_refuted * 10 > t.laws,
        "under 10% false and not proved"
    );
    assert!(
        t.runs - t.rejected > t.proved * 500,
        "the `requires` reject too much"
    );
}

/// Each rule of plan 098 made wrong must be found by the short fuzz: a fuzz that passes
/// on a wrong engine shows nothing.
#[test]
fn the_fuzz_of_laws_finds_each_wrong_rule() {
    let mut not_found = Vec::new();
    for n in 82..=86 {
        if with_mutant(n, || fuzz(1, 800)).is_ok() {
            not_found.push(n);
        }
    }
    assert!(not_found.is_empty(), "mutations not found: {not_found:?}");
}

/// The long form: `RIFT_LAW_FUZZ` laws, from seed `RIFT_LAW_FUZZ_FROM`. At most 5,000
/// laws in one process.
#[test]
#[ignore = "the long form of the fuzz of laws; set RIFT_LAW_FUZZ to the number of laws"]
fn the_long_fuzz_finds_no_proved_law_that_is_false_or_stops() {
    let env = |name: &str, default: u64| -> u64 {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let count = env("RIFT_LAW_FUZZ", 5_000).min(5_000) as usize;
    let from = env("RIFT_LAW_FUZZ_FROM", 1_000);
    let t = fuzz(from, count).unwrap_or_else(|e| panic!("{e}"));
    println!("seeds {from} to {}", from + t.programs as u64 - 1);
    report(&t);
    assert!(t.proved * 5 > t.laws, "under 20% proved");
}
