//! The verdict of a law (plan 098). A `proved` law that is false for some input, or
//! that stops, is the result that must not happen, so every test here runs the law in
//! the bytecode interpreter on inputs of its own and compares.
//!
//! A law cannot be called, so each law of a test is written with twins (`Case::text`):
//! a function with the law's body, and a function per `requires` line. The verdict is
//! the law's; the runs are the twins'.
//!
//! - The forms of a claim at their edges, by hand (`CASES`).
//! - Each proved law of `CASES` changed in one place, mechanically (`variants`): a
//!   comparison, a number, `&&` for `||`, a `requires` line left out. A variant that is
//!   false for some input must not be proved.
//! - Each rule of plan 098 made wrong (`mutant(82)` to `mutant(86)`), and the law that
//!   is then proved and false.
//! - The audit: a proved law that fails when it runs is reported as a defect of Rift.
//! - `law_fuzz.rs` has the generated laws.

use super::fuzz::Rng;
use super::*;
use crate::check::{Iface, IntKind, Ty};
use crate::items::Items;
use crate::stops::law::{self, LawVerdict};

/// How many steps one run of a twin may take.
pub(super) const STEPS: u64 = 20_000;

/// A law of a test: the functions it calls, its parameters, its `requires` lines, and
/// its body.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Case {
    pub helpers: String,
    pub params: String,
    pub requires: Vec<String>,
    pub body: String,
}

pub(super) fn case(helpers: &str, params: &str, requires: &[&str], body: &str) -> Case {
    Case {
        helpers: helpers.to_string(),
        params: params.to_string(),
        requires: requires.iter().map(|r| r.to_string()).collect(),
        body: body.to_string(),
    }
}

impl Case {
    /// The law `name` and its twins: `name_b` with the body, and `name_r0`, `name_r1`,
    /// and so on, with the `requires` lines.
    pub(super) fn text(&self, name: &str) -> String {
        let params = &self.params;
        let mut out = format!("law {name}({params})\n");
        for r in &self.requires {
            out.push_str(&format!("requires {r}\n"));
        }
        out.push_str(&format!("{{\n{}\n}}\n", self.body));
        for (i, r) in self.requires.iter().enumerate() {
            out.push_str(&format!(
                "function {name}_r{i}({params}) -> Bool {{\n  return {r}\n}}\n"
            ));
        }
        out.push_str(&format!(
            "function {name}_b({params}) -> Bool {{\n{}\n}}\n",
            self.body
        ));
        out
    }
}

/// Checks a program, runs its laws on Rift's own inputs, and decides its sites, as
/// `rift check` does. `Err` with the first error when it has one.
pub(super) fn build(src: &str) -> Result<Program, String> {
    let files = vec![("t.rift".to_string(), format!("module t\n{src}\n"))];
    let mut ws = Workspace::build(files, 1).0;
    ws.no_audit_of_proofs();
    if let Some(d) = ws.errors().first() {
        return Err(format!("{}: {} {}", d.at.line, d.code, d.message));
    }
    ws.stops_of_prelude = false;
    ws.run_examples();
    ws.prove_stops();
    Ok(Program {
        ws,
        sites: RefCell::new(HashMap::new()),
    })
}

pub(super) fn verdict_of(p: &Program, name: &str) -> LawVerdict {
    law::verdict(&p.ws, p.id(name)).unwrap_or_else(|| panic!("law {name} has no verdict"))
}

/// What one run of a law's twins gave.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Ran {
    /// A `requires` line was false.
    Rejected,
    True,
    False,
    /// A run-time error of an analysed kind, or of a kind the tests do not know.
    Stopped(String),
    /// The step limit, or another error no site stands for.
    Limit,
}

impl Ran {
    /// The run shows that the law does not hold for the input.
    pub(super) fn refutes(&self) -> bool {
        matches!(self, Ran::False | Ran::Stopped(_))
    }
}

/// What a stop of a twin says: only an error that is known to be of a kind no site
/// stands for is a limit. An error of no known kind counts against a proved law.
pub(super) fn stopped(t: Trap) -> Ran {
    if kind_of(&t.message).is_none() && not_analysed(&t.message) {
        Ran::Limit
    } else {
        Ran::Stopped(t.message)
    }
}

pub(super) fn run_law(p: &Program, name: &str, requires: usize, args: &[Value]) -> Ran {
    for i in 0..requires {
        match p.run(p.id(&format!("{name}_r{i}")), args.to_vec(), STEPS) {
            Ok(Value::Bool(true)) => {}
            Ok(_) => return Ran::Rejected,
            Err(t) => return stopped(t),
        }
    }
    match p.run(p.id(&format!("{name}_b")), args.to_vec(), STEPS) {
        Ok(Value::Bool(true)) => Ran::True,
        Ok(_) => Ran::False,
        Err(t) => stopped(t),
    }
}

/// The types of a law's parameters.
pub(super) fn param_types(p: &Program, name: &str) -> Vec<Ty> {
    match &p.ws.ifaces[p.id(name) as usize] {
        Some(Iface::Law(sig)) => sig.params.iter().map(|(_, t)| t.clone()).collect(),
        _ => panic!("{name} is not a law"),
    }
}

/// The smallest and the largest number of an integer type.
fn int_range(t: &Ty) -> Option<(i128, i128)> {
    Some(match t {
        Ty::Int(IntKind::I64) => (i64::MIN as i128, i64::MAX as i128),
        Ty::Int(IntKind::I32) => (i32::MIN as i128, i32::MAX as i128),
        Ty::Int(IntKind::U8) => (0, u8::MAX as i128),
        Ty::Int(IntKind::U32) => (0, u32::MAX as i128),
        Ty::Int(IntKind::U64) => (0, u64::MAX as i128),
        _ => return None,
    })
}

/// A number as a value. A `U64` above the largest `I64` is held as its bits.
fn int_value(n: i128) -> Value {
    Value::Int(n as u64 as i64)
}

/// The numbers written in a text, each also with a minus sign.
pub(super) fn constants(text: &str) -> Vec<i128> {
    let bytes = text.as_bytes();
    let mut out: Vec<i128> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let starts = bytes[i].is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'));
        if !starts {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if let Ok(v) = text[i..end].parse::<i128>() {
            for c in [v, -v] {
                if !out.contains(&c) {
                    out.push(c);
                }
            }
        }
        i = end;
    }
    out
}

/// The values of an integer type at each of `consts`, one below, and one above.
pub(super) fn near(t: &Ty, consts: &[i128]) -> Vec<Value> {
    let Some((lo, hi)) = int_range(t) else {
        return Vec::new();
    };
    let mut all: Vec<i128> = Vec::new();
    for &c in consts {
        for n in [c - 1, c, c + 1] {
            if n >= lo && n <= hi && !all.contains(&n) {
                all.push(n);
            }
        }
    }
    all.into_iter().map(int_value).collect()
}

/// The ends of a type: for an integer the smallest and largest numbers and the ones
/// beside them, and the numbers around zero; for a list, lengths up to 9.
pub(super) fn corners(t: &Ty) -> Vec<Value> {
    if let Some((lo, hi)) = int_range(t) {
        let mut all = vec![lo, lo + 1, -1, 0, 1, hi - 1, hi];
        if hi > i64::MAX as i128 {
            // The two numbers where the bits of a `U64` change sign as an `I64`.
            all.extend([i64::MAX as i128, i64::MAX as i128 + 1]);
        }
        all.retain(|v| *v >= lo && *v <= hi);
        all.sort_unstable();
        all.dedup();
        return all.into_iter().map(int_value).collect();
    }
    match t {
        Ty::Bool => vec![Value::Bool(false), Value::Bool(true)],
        Ty::List(_) => vec![
            Value::List(Items::from_ints(&[])),
            Value::List(Items::from_ints(&[0])),
            Value::List(Items::from_ints(&[i64::MIN, i64::MAX])),
            Value::List(Items::from_ints(&[3, -1, 0, 7, 2, 2, -5, 1])),
            Value::List(Items::from_ints(&[1, 2, 3, 4, 5, 6, 7, 8, 9])),
        ],
        Ty::Text => vec![Value::text(""), Value::text("a")],
        Ty::F64 => vec![Value::F64(0.0), Value::F64(-1.5), Value::F64(1e300)],
        other => panic!("the tests have no inputs of type {other:?}"),
    }
}

/// A value of a type: an end of the type one time in three, else something small.
pub(super) fn random(t: &Ty, rng: &mut Rng) -> Value {
    if rng.chance(33) {
        let all = corners(t);
        return all[rng.below(all.len())].clone();
    }
    let small = |rng: &mut Rng| rng.below(14) as i64 - 4;
    match t {
        Ty::Int(IntKind::U8 | IntKind::U32 | IntKind::U64) => Value::Int(rng.below(10) as i64),
        Ty::Int(_) => Value::Int(small(rng)),
        Ty::Bool => Value::Bool(rng.chance(50)),
        Ty::List(_) => {
            let len = rng.below(10);
            let xs: Vec<i64> = (0..len).map(|_| small(rng)).collect();
            Value::List(Items::from_ints(&xs))
        }
        Ty::Text => Value::text(["", "a", "ab", "h\u{e9}llo", "abcdefgh"][rng.below(5)]),
        Ty::F64 => Value::F64(small(rng) as f64 / 2.0),
        other => panic!("the tests have no inputs of type {other:?}"),
    }
}

/// The inputs a law is tried on. The ends of a parameter are the ends of its type and,
/// for an integer, each number of `consts` with the one below and the one above (the
/// numbers written in the law). Every combination of the ends while there are at most
/// 2,500, else each end of each parameter with the others at random; then `more` inputs
/// at random.
pub(super) fn inputs(types: &[Ty], consts: &[i128], more: usize, rng: &mut Rng) -> Vec<Vec<Value>> {
    let ends: Vec<Vec<Value>> = (types.iter())
        .map(|t| {
            let mut all = corners(t);
            all.extend(near(t, consts));
            all
        })
        .collect();
    let all: usize = ends.iter().map(Vec::len).product();
    let mut out: Vec<Vec<Value>> = Vec::new();
    if types.is_empty() {
        return vec![Vec::new()];
    }
    if all <= 2_500 {
        for mut n in 0..all {
            let mut one = Vec::with_capacity(types.len());
            for e in &ends {
                one.push(e[n % e.len()].clone());
                n /= e.len();
            }
            out.push(one);
        }
    } else {
        for (at, e) in ends.iter().enumerate() {
            for end in e {
                for _ in 0..4 {
                    let mut one: Vec<Value> = types.iter().map(|t| random(t, rng)).collect();
                    one[at] = end.clone();
                    out.push(one);
                }
            }
        }
    }
    for _ in 0..more {
        out.push(types.iter().map(|t| random(t, rng)).collect());
    }
    out
}

pub(super) fn shown(p: &Program, name: &str, args: &[Value]) -> String {
    let module = p.ws.headers[p.id(name) as usize]
        .as_ref()
        .map_or(0, |h| h.module);
    let parts: Vec<String> = (param_types(p, name).iter().zip(args))
        .map(|(t, v)| p.ws.value_text(v, t, module, 200).0)
        .collect();
    parts.join(", ")
}

impl Case {
    /// The numbers written in the law and in the functions it calls.
    pub(super) fn constants(&self) -> Vec<i128> {
        constants(&format!(
            "{}\n{}\n{}",
            self.helpers,
            self.requires.join("\n"),
            self.body
        ))
    }
}

/// The first input for which the law `name` of `c` is false or stops, and what the run
/// gave.
pub(super) fn refuted(
    p: &Program,
    name: &str,
    c: &Case,
    more: usize,
    rng: &mut Rng,
) -> Option<(String, Ran)> {
    for args in inputs(&param_types(p, name), &c.constants(), more, rng) {
        let ran = run_law(p, name, c.requires.len(), &args);
        if ran.refutes() {
            return Some((shown(p, name, &args), ran));
        }
    }
    None
}

/// What a case of `CASES` must be.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Expect {
    /// Proved, and true on every input tried.
    Proved,
    /// Not proved, and false or stopped for some input: a `proved` would be wrong.
    Refuted,
    /// Not proved though it is true: outside what the engine reads.
    Tried,
    /// False on every run that reaches a `return`.
    Fails,
}

const CLAMP: &str = "function clamp(v: I64, lo: I64, hi: I64) -> I64
requires lo <= hi
ensures result >= lo
ensures result <= hi
{
  if v < lo {
    return lo
  }
  if v > hi {
    return hi
  }
  return v
}
";

/// `clamp` without its `ensures` lines: a caller knows nothing about the result.
const CLAMP_BARE: &str = "function clamp(v: I64, lo: I64, hi: I64) -> I64
requires lo <= hi
{
  if v < lo {
    return lo
  }
  if v > hi {
    return hi
  }
  return v
}
";

/// A function whose `ensures` is proved and whose body can overflow.
const BUMP: &str = "function bump(a: I64) -> I64
ensures result > a
{
  return a + 1
}
";

const SUM: &str = "function sum(xs: List<I64>) -> I64 {
  var total = 0
  for x in xs {
    if x > 0 && x < 100 && total < 1000000 {
      total = total + x
    }
  }
  return total
}
";

/// The cases: what the law says, what it must be, and the law. Three per form where
/// the form has them: true and proved; false for exactly one input, at an end of the
/// type; and true only because of its `requires`.
fn cases() -> Vec<(&'static str, Expect, Case)> {
    use Expect::*;
    let i = "a: I64, b: I64";
    vec![
        // A comparison of two names.
        (
            "<= from requires",
            Proved,
            case("", i, &["a <= b"], "  return a <= b"),
        ),
        (
            "<= without it",
            Refuted,
            case("", i, &[], "  return a <= b"),
        ),
        (
            "< from <",
            Proved,
            case("", i, &["a < b"], "  return a < b"),
        ),
        (
            "< from <=",
            Refuted,
            case("", i, &["a <= b"], "  return a < b"),
        ),
        (
            "> swapped",
            Proved,
            case("", i, &["a < b"], "  return b > a"),
        ),
        (
            ">= swapped",
            Proved,
            case("", i, &["a <= b"], "  return b >= a"),
        ),
        (
            "== from both",
            Proved,
            case("", i, &["a <= b", "b <= a"], "  return a == b"),
        ),
        (
            "== from one",
            Refuted,
            case("", i, &["a <= b"], "  return a == b"),
        ),
        (
            "!= from <",
            Proved,
            case("", i, &["a < b"], "  return a != b"),
        ),
        (
            "!= from <=",
            Refuted,
            case("", i, &["a <= b"], "  return a != b"),
        ),
        // A comparison with a number, at the ends of `I64`.
        (
            "every I64 is at most the largest",
            Proved,
            case("", "a: I64", &[], "  return a <= 9223372036854775807"),
        ),
        (
            "false for the largest I64 only",
            Refuted,
            case("", "a: I64", &[], "  return a <= 9223372036854775806"),
        ),
        (
            "every I64 is at least the smallest",
            Proved,
            case("", "a: I64", &[], "  return a >= -9223372036854775808"),
        ),
        (
            "false for the smallest I64 only",
            Refuted,
            case("", "a: I64", &[], "  return a > -9223372036854775808"),
        ),
        (
            "!= the largest, from a requires",
            Proved,
            case(
                "",
                "a: I64",
                &["a < 9223372036854775807"],
                "  return a != 9223372036854775807",
            ),
        ),
        (
            "!= the largest, without",
            Refuted,
            case("", "a: I64", &[], "  return a != 9223372036854775807"),
        ),
        // `I32`.
        (
            "every I32 is at most the largest",
            Proved,
            case("", "k: I32", &[], "  return k <= 2147483647"),
        ),
        (
            "false for the largest I32 only",
            Refuted,
            case("", "k: I32", &[], "  return k < 2147483647"),
        ),
        (
            "false for the smallest I32 only",
            Refuted,
            case("", "k: I32", &[], "  return k > -2147483648"),
        ),
        (
            "I32 from requires",
            Proved,
            case("", "k: I32, j: I32", &["k < j"], "  return k + 1 <= j"),
        ),
        (
            "I32 without: false, and `+` overflows",
            Refuted,
            case("", "k: I32, j: I32", &[], "  return k + 1 <= j"),
        ),
        // Arithmetic in the claim: the operator is a site of the law.
        (
            "a + 1 from requires",
            Proved,
            case("", i, &["a < b"], "  return a + 1 <= b"),
        ),
        (
            "a + 1 > a stops for the largest",
            Refuted,
            case("", "a: I64", &[], "  return a + 1 > a"),
        ),
        (
            "a + 1 > a under a bound",
            Proved,
            case(
                "",
                "a: I64",
                &["a < 9223372036854775807"],
                "  return a + 1 > a",
            ),
        ),
        (
            "a - 1 < a stops for the smallest",
            Refuted,
            case("", "a: I64", &[], "  return a - 1 < a"),
        ),
        (
            "a - 1 < a under a bound",
            Proved,
            case(
                "",
                "a: I64",
                &["a > -9223372036854775808"],
                "  return a - 1 < a",
            ),
        ),
        // `&&`, `||`, `!`.
        (
            "&& of two facts",
            Proved,
            case(
                "",
                "a: I64, b: I64, c: I64",
                &["a <= b", "b <= c"],
                "  return a <= b && a <= c",
            ),
        ),
        (
            "&& with one side false for one input",
            Refuted,
            case(
                "",
                i,
                &["a <= b"],
                "  return a <= b && a <= 9223372036854775806",
            ),
        ),
        (
            "|| that covers every case",
            Proved,
            case("", i, &[], "  return a < b || a >= b"),
        ),
        (
            "|| that leaves one case out",
            Refuted,
            case("", i, &[], "  return a < b || a > b"),
        ),
        (
            "|| with the largest left out",
            Refuted,
            case(
                "",
                "a: I64",
                &[],
                "  return a < 9223372036854775806 || a == 9223372036854775806",
            ),
        ),
        (
            "! of a false comparison",
            Proved,
            case("", i, &["a <= b"], "  return !(a > b)"),
        ),
        (
            "! of a comparison true for one input",
            Refuted,
            case("", "a: I64", &[], "  return !(a >= 9223372036854775807)"),
        ),
        (
            "! of !",
            Proved,
            case("", i, &["a < b"], "  return !(!(a < b))"),
        ),
        // An `if` expression of type `Bool`.
        (
            "if expression, both sides true",
            Proved,
            case("", i, &[], "  return if a < b { a <= b } else { b <= a }"),
        ),
        (
            "if expression, one side wrong at the equal case",
            Refuted,
            case("", i, &[], "  return if a < b { a <= b } else { b < a }"),
        ),
        (
            "if expression with true and false",
            Proved,
            case(
                "",
                i,
                &["a < b"],
                "  return if a < b { true } else { false }",
            ),
        ),
        (
            "if expression that is false for the largest only",
            Refuted,
            case(
                "",
                "a: I64",
                &[],
                "  return if a < 9223372036854775807 { a + 1 > a } else { false }",
            ),
        ),
        (
            "if expression that covers the largest",
            Proved,
            case(
                "",
                "a: I64",
                &[],
                "  return if a < 9223372036854775807 { a + 1 > a } else { true }",
            ),
        ),
        (
            "if expression as a condition of &&",
            Proved,
            case(
                "",
                i,
                &["a <= b"],
                "  return (if a == b { b <= a } else { a < b }) && a <= b",
            ),
        ),
        // A `Bool` name.
        (
            "a Bool name returned",
            Proved,
            case("", i, &["a <= b"], "  const ok = a <= b\n  return ok"),
        ),
        (
            "a Bool name that is false for one input",
            Refuted,
            case(
                "",
                "a: I64",
                &[],
                "  const ok = a > -9223372036854775808\n  return ok",
            ),
        ),
        (
            "a Bool name with its other case",
            Proved,
            case("", i, &[], "  const ok = a <= b\n  return ok || a > b"),
        ),
        (
            "a Bool name tested and then used",
            Proved,
            case(
                "",
                i,
                &[],
                "  const less = a < b\n  if less {\n    return a + 1 <= b\n  }\n  return a >= b",
            ),
        ),
        (
            "a Bool name made of another",
            Proved,
            case(
                "",
                "a: I64, b: I64, c: I64",
                &["a <= b", "b <= c"],
                "  const one = a <= b\n  const two = one && b <= c\n  return two && a <= c",
            ),
        ),
        (
            "a Bool name of a name that changed since",
            Refuted,
            case(
                "",
                "a: I64, b: I64, c: I64",
                &["a < b"],
                "  var x = a\n  const ok = x < b\n  x = c\n  if ok {\n    return x < b\n  }\n  return true",
            ),
        ),
        (
            "a Bool name of a name that did not change",
            Proved,
            case(
                "",
                i,
                &["a < b"],
                "  var x = a\n  const ok = x < b\n  if ok {\n    return x < b\n  }\n  return false",
            ),
        ),
        (
            "a Bool variable assigned again",
            Fails,
            case(
                "",
                i,
                &[],
                "  var ok = a <= b\n  ok = a > b\n  if ok {\n    return a <= b\n  }\n  return true",
            ),
        ),
        // A `return` behind an `if`.
        (
            "each return in its own case",
            Proved,
            case(
                "",
                i,
                &[],
                "  if a < b {\n    return a <= b\n  }\n  if a == b {\n    return a >= b\n  }\n  return a > b",
            ),
        ),
        (
            "one return wrong",
            Refuted,
            case(
                "",
                i,
                &[],
                "  if a < b {\n    return a <= b\n  }\n  return a > b",
            ),
        ),
        // A call of a function with `ensures`.
        (
            "the guide's law of clamp",
            Proved,
            case(
                CLAMP,
                "value: I64, low: I64, high: I64",
                &["low <= high"],
                "  const r = clamp(value, low, high)\n  return r >= low && r <= high",
            ),
        ),
        // Pure loop-free direct callees are symbolically unfolded in laws, so `clamp`
        // proves even without repeating `ensures`.
        (
            "clamp without its ensures",
            Proved,
            case(
                CLAMP_BARE,
                "value: I64, low: I64, high: I64",
                &["low <= high"],
                "  const r = clamp(value, low, high)\n  return r >= low && r <= high",
            ),
        ),
        (
            "clamp without the requires of the law",
            Refuted,
            case(
                CLAMP,
                "value: I64, low: I64, high: I64",
                &[],
                "  const r = clamp(value, low, high)\n  return r >= low && r <= high",
            ),
        ),
        (
            "clamp, one past its range",
            Refuted,
            case(
                CLAMP,
                "value: I64, low: I64, high: I64",
                &["low <= high"],
                "  const r = clamp(value, low, high)\n  return r >= low && r < high",
            ),
        ),
        (
            "a function whose body can stop",
            Refuted,
            case(BUMP, "a: I64", &[], "  return bump(a) > a"),
        ),
        // Lengths, from the prelude's facts.
        (
            "list_push makes a list one longer",
            Proved,
            case(
                "",
                "xs: List<I64>, x: I64",
                &[],
                "  return list_length<I64>(list_push<I64>(xs, x)) == list_length<I64>(xs) + 1",
            ),
        ),
        (
            "list_push, one off",
            Fails,
            case(
                "",
                "xs: List<I64>, x: I64",
                &[],
                "  return list_length<I64>(list_push<I64>(xs, x)) == list_length<I64>(xs) + 2",
            ),
        ),
        (
            "a list has a length of 0 or more",
            Proved,
            case(
                "",
                "xs: List<I64>",
                &[],
                "  return list_length<I64>(xs) >= 0",
            ),
        ),
        (
            "false for the empty list only",
            Refuted,
            case(
                "",
                "xs: List<I64>",
                &[],
                "  return list_length<I64>(xs) >= 1",
            ),
        ),
        (
            "not empty from requires",
            Proved,
            case(
                "",
                "xs: List<I64>",
                &["list_length<I64>(xs) > 0"],
                "  return list_length<I64>(xs) >= 1",
            ),
        ),
        (
            "an index inside the list, from requires",
            Proved,
            case(
                "",
                "xs: List<I64>, n: I64",
                &["n >= 0", "n < list_length<I64>(xs)"],
                "  const x = xs[n]\n  return list_length<I64>(xs) > n",
            ),
        ),
        (
            "an index that may be outside",
            Refuted,
            case(
                "",
                "xs: List<I64>, n: I64",
                &["n >= 0"],
                "  const x = xs[n]\n  return list_length<I64>(xs) > n",
            ),
        ),
        (
            "text_length of a text and a letter",
            Proved,
            case(
                "",
                "t: Text",
                &[],
                "  return text_length(t + \"a\") == text_length(t) + 1",
            ),
        ),
        (
            "int_max is at least both",
            Proved,
            case(
                "",
                i,
                &[],
                "  return int_max(a, b) >= a && int_max(a, b) >= b",
            ),
        ),
        (
            "int_min is not above the larger by one",
            Refuted,
            case("", i, &[], "  return int_min(a, b) < a || a < b"),
        ),
        // A loop.
        (
            "a counter after its loop",
            Proved,
            case(
                "",
                "a: I64",
                &[],
                "  var n = 0\n  while n < 3 {\n    n = n + 1\n  }\n  return n >= 3",
            ),
        ),
        (
            "a Bool name read in a loop that changes what it was made from",
            Refuted,
            case(
                "",
                "a: I64, b: I64, p: Bool, xs: List<I64>",
                &["a < b"],
                "  var x = a\n  if p {\n    x = b\n  }\n  const ok = x < b\n  var y = 0\n  for e in xs {\n    if x >= b {\n      if ok {\n        y = 1\n      }\n    }\n    if x == a {\n      x = b\n    } else {\n      x = a\n    }\n  }\n  return y == 0",
            ),
        ),
        // A law that is false wherever it returns.
        (
            "false for every input",
            Fails,
            case("", "a: I64", &[], "  return a < a"),
        ),
        (
            "the literal false",
            Fails,
            case("", "", &[], "  return false"),
        ),
        (
            "the literal true",
            Proved,
            case("", "", &[], "  return true"),
        ),
        // A `return false` that no run reaches. The site fails (the value is `false`
        // wherever it is reached); the law is true, and is `tried`.
        (
            "return false behind a test the engine cannot decide",
            Tried,
            case(
                "",
                "t: Text",
                &[],
                "  if t + \"\" != t {\n    return false\n  }\n  return true",
            ),
        ),
        (
            "return false in a case that never comes",
            Tried,
            case(
                "",
                "xs: List<I64>, x: I64",
                &[],
                "  match list_index_of<I64>(list_push<I64>(xs, x), x) {\n    None => {\n      return false\n    }\n    Some(i) => {\n      return i >= 0\n    }\n  }",
            ),
        ),
        // `U64`, at the ends of its range.
        (
            "every U64 is 0 or more",
            Proved,
            case("", "u: U64", &[], "  return u >= 0"),
        ),
        (
            "false for the largest U64 only",
            Refuted,
            case("", "u: U64", &[], "  return u < 18446744073709551615"),
        ),
        // A number in the middle of the type: the inputs take it from the law's text.
        (
            "false for one number that is no end of the type",
            Refuted,
            case("", "a: I64", &[], "  return a != 123456789"),
        ),
        (
            "false for lists of exactly eight",
            Refuted,
            case(
                "",
                "xs: List<I64>",
                &[],
                "  return list_length<I64>(xs) != 8",
            ),
        ),
        // What stays `tried` though it is true, and what a later plan would need.
        // Text contents: a model of the characters of a text, not only of its length.
        (
            "text contents",
            Tried,
            case("", "t: Text", &[], "  return t + \"\" == t"),
        ),
        // `F64`: a domain of floats (ranges and the IEEE rules).
        (
            "F64",
            Tried,
            case(
                "",
                "x: F64",
                &[],
                "  return x * 0.0 == 0.0 || x * 0.0 == -0.0",
            ),
        ),
        // Map contents: a model of the entries of a map (which keys it has, and what
        // `map_get` gives after `map_set`).
        (
            "map contents",
            Tried,
            case(
                "",
                "k: I64, v: I64",
                &[],
                "  const m = map_set<I64, I64>(map_empty<I64, I64>(), k, v)\n  return map_get_or<I64, I64>(m, k, 0) == v",
            ),
        ),
        // The elements of a list: more than one range for all of them.
        (
            "list contents",
            Tried,
            case(
                "",
                "xs: List<I64>, x: I64",
                &[],
                "  const ys = list_push<I64>(xs, x)\n  return ys[list_length<I64>(xs)] == x",
            ),
        ),
        // A pure non-recursive looping function unfolded in a law proves `sum(xs) >= 0`.
        (
            "induction over a list",
            Proved,
            case(SUM, "xs: List<I64>", &[], "  return sum(xs) >= 0"),
        ),
        // A product of two names: the engine keeps differences, not products.
        (
            "a product of two names",
            Tried,
            case(
                "",
                i,
                &["a >= 0", "a <= 1000", "b >= 0", "b <= 1000"],
                "  return a * b >= a || b == 0",
            ),
        ),
    ]
}

fn law_name(n: usize) -> String {
    format!("l{n}")
}

#[test]
fn each_form_of_a_claim_has_its_verdict_at_its_edges() {
    let all = cases();
    // The helpers of two cases can have one name, so each case is a program.
    let mut wrong = Vec::new();
    for (n, (what, expect, c)) in all.iter().enumerate() {
        let name = law_name(n);
        let text = format!("{}{}", c.helpers, c.text(&name));
        let p = build(&text).unwrap_or_else(|e| panic!("{what}: {e}\n{text}"));
        let verdict = verdict_of(&p, &name);
        let mut rng = Rng(n as u64 + 1);
        let found = refuted(&p, &name, c, 400, &mut rng);
        let ok = match expect {
            Expect::Proved => verdict == LawVerdict::Proved && found.is_none(),
            Expect::Refuted => matches!(verdict, LawVerdict::Tried(_)) && found.is_some(),
            Expect::Tried => matches!(verdict, LawVerdict::Tried(_)) && found.is_none(),
            Expect::Fails => verdict == LawVerdict::Fails && found.is_some(),
        };
        if !ok {
            wrong.push(format!(
                "{what}: expected {expect:?}, the verdict is {verdict:?}, refuted by {found:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    let proved = all.iter().filter(|c| c.1 == Expect::Proved).count();
    assert!(proved >= 25, "{proved} proved cases");
}

/// Every text made from `text` by one change: a comparison for another, `&&` for `||`
/// and back, a number one higher or one lower.
fn changed(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let put =
        |at: usize, len: usize, with: &str| format!("{}{with}{}", &text[..at], &text[at + len..]);
    let mut i = 0;
    while i < bytes.len() {
        let two = text.get(i..i + 2).unwrap_or("");
        let swaps: &[&str] = match two {
            "<=" => &["<", ">=", "=="],
            ">=" => &[">", "<=", "=="],
            "==" => &["!=", "<=", ">="],
            "!=" => &["==", "<"],
            "&&" => &["||"],
            "||" => &["&&"],
            _ => &[],
        };
        if !swaps.is_empty() {
            out.extend(swaps.iter().map(|with| put(i, 2, with)));
            i += 2;
            continue;
        }
        let before_ok = i == 0 || !matches!(bytes[i - 1], b'-' | b'=' | b'<' | b'>');
        match bytes[i] {
            // Not `->`, not a type argument (`<I64>`).
            b'<' if before_ok && bytes.get(i + 1) == Some(&b' ') => {
                out.extend(["<=", ">"].iter().map(|with| put(i, 1, with)));
            }
            b'>' if before_ok
                && bytes.get(i + 1) == Some(&b' ')
                && i > 0
                && bytes[i - 1] == b' ' =>
            {
                out.extend([">=", "<"].iter().map(|with| put(i, 1, with)));
            }
            b'0'..=b'9'
                if i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') =>
            {
                let mut end = i;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if let Ok(v) = text[i..end].parse::<i128>() {
                    out.push(put(i, end - i, &(v + 1).to_string()));
                    if v > 0 {
                        out.push(put(i, end - i, &(v - 1).to_string()));
                    }
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Every case made from `c` by one change of its `requires` lines, its body, or the
/// functions it calls, or by leaving one `requires` line out.
fn variants(c: &Case) -> Vec<Case> {
    let mut out = Vec::new();
    for body in changed(&c.body) {
        out.push(Case { body, ..c.clone() });
    }
    for helpers in changed(&c.helpers) {
        out.push(Case {
            helpers,
            ..c.clone()
        });
    }
    for (i, r) in c.requires.iter().enumerate() {
        for line in changed(r) {
            let mut v = c.clone();
            v.requires[i] = line;
            out.push(v);
        }
        let mut v = c.clone();
        v.requires.remove(i);
        out.push(v);
    }
    out
}

#[test]
fn a_proved_law_changed_in_one_place_is_not_proved_when_it_is_false() {
    let mut made = 0;
    let mut refuted_count = 0;
    let mut still_proved = 0;
    let mut wrong = Vec::new();
    for (n, (what, expect, c)) in cases().iter().enumerate() {
        if *expect != Expect::Proved {
            continue;
        }
        for (k, v) in variants(c).iter().enumerate() {
            let name = "m";
            let text = format!("{}{}", v.helpers, v.text(name));
            // A change can make a program the checker refuses.
            let Ok(p) = build(&text) else {
                continue;
            };
            made += 1;
            let verdict = verdict_of(&p, name);
            let mut rng = Rng((n * 1000 + k) as u64);
            let found = refuted(&p, name, v, 600, &mut rng);
            if found.is_some() {
                refuted_count += 1;
            }
            match (&verdict, &found) {
                (LawVerdict::Proved, Some((input, ran))) => wrong.push(format!(
                    "{what}, changed: proved, and {ran:?} for {input}\n{text}"
                )),
                (LawVerdict::Proved, None) => still_proved += 1,
                _ => {}
            }
        }
    }
    println!(
        "{made} changed laws, {refuted_count} false or stopped for some input, {still_proved} still true and proved"
    );
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(made >= 150, "{made} changed laws");
    assert!(
        refuted_count * 3 >= made,
        "{refuted_count} of {made} refuted"
    );
}

/// The rules of plan 098 made wrong: the number, what it makes wrong, and a law that
/// is then proved though it is false, or stops, for the input the runs find.
fn wrong_rules() -> Vec<(u32, &'static str, Case)> {
    vec![
        (
            82,
            "an `if` expression is false only where its first side is",
            case(
                "",
                "a: I64, b: I64",
                &[],
                "  return if a < b { a <= b } else { b < a }",
            ),
        ),
        (
            83,
            "a `Bool` name is read from names that changed since",
            case(
                "",
                "a: I64, b: I64, c: I64",
                &["a < b"],
                "  var x = a\n  const ok = x < b\n  x = c\n  if ok {\n    return x < b\n  }\n  return true",
            ),
        ),
        (
            84,
            "a `return` of a law is proved whatever it returns",
            case("", "a: I64", &[], "  return a < 5"),
        ),
        (
            85,
            "a `Bool` name is read in the first pass of a loop that changes what it was made from",
            case(
                "",
                "a: I64, b: I64, p: Bool, xs: List<I64>",
                &["a < b"],
                "  var x = a\n  if p {\n    x = b\n  }\n  const ok = x < b\n  var y = 0\n  for e in xs {\n    if x >= b {\n      if ok {\n        y = 1\n      }\n    }\n    if x == a {\n      x = b\n    } else {\n      x = a\n    }\n  }\n  return y == 0",
            ),
        ),
        (
            86,
            "a law is proved though a function it calls can stop",
            case(BUMP, "a: I64", &[], "  return bump(a) > a"),
        ),
    ]
}

#[test]
fn every_wrong_rule_of_laws_proves_a_law_that_is_false_or_stops() {
    let mut missed = Vec::new();
    for (n, what, c) in wrong_rules() {
        let name = "w";
        let text = format!("{}{}", c.helpers, c.text(name));
        let p = build(&text).unwrap_or_else(|e| panic!("{what}: {e}\n{text}"));
        let mut rng = Rng(n as u64);
        let found = refuted(&p, name, &c, 2_000, &mut rng);
        assert!(found.is_some(), "mutation {n} ({what}): the law holds");
        let right = verdict_of(&p, name);
        assert!(
            right != LawVerdict::Proved,
            "mutation {n} ({what}): the engine is wrong unchanged"
        );
        let wrong = with_mutant(n, || {
            let p = build(&text).expect("checked above");
            verdict_of(&p, name)
        });
        if wrong != LawVerdict::Proved {
            missed.push(format!("{n} ({what}): {wrong:?}"));
        }
    }
    assert!(missed.is_empty(), "mutations not caught: {missed:#?}");
}

/// A workspace of one file with its laws run and its sites decided, as `rift check`
/// makes it.
fn checked(src: &str, audit: bool) -> Workspace {
    let files = vec![("t.rift".to_string(), format!("module t\n{src}\n"))];
    let mut ws = Workspace::build(files, 1).0;
    if audit {
        ws.audit_proofs();
    } else {
        ws.no_audit_of_proofs();
    }
    ws.run_examples();
    ws.prove_stops();
    ws
}

#[test]
fn a_proved_law_that_fails_when_it_runs_is_reported_as_a_defect_of_rift() {
    let false_law = "law small(a: I64) {\n  return a < 5\n}";
    // Unchanged, the law is false and not proved: the plain diagnostic.
    let ws = checked(false_law, false);
    let diags = ws.diagnostics();
    let d = diags.iter().find(|d| d.code == "LAW001").expect("LAW001");
    assert_eq!(d.message, "law `small` is false");
    // With the rule of a `return` made wrong the law is proved, and its run says no.
    let ws = with_mutant(84, || checked(false_law, false));
    let id = ws.lookup("t", "small").unwrap();
    assert_eq!(law::verdict(&ws, id), Some(LawVerdict::Proved));
    let diags = ws.diagnostics();
    let d = diags.iter().find(|d| d.code == "LAW001").expect("LAW001");
    assert!(
        d.message
            .starts_with("internal: a proved law failed: law `t.small` is false, for a: "),
        "{}",
        d.message
    );
    assert!(d.notes.iter().any(|n| n.contains("a defect of Rift")));
    // A workspace that audits proofs ends with the report.
    let ws = with_mutant(84, || checked(false_law, true));
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ws.diagnostics()))
        .expect_err("the audit reports the law");
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(message.starts_with(law::REPORT), "{message}");

    // A law that stops in a function it calls, with the functions it reaches left out
    // of the verdict.
    let stops = format!("{BUMP}law grows(a: I64) {{\n  return bump(a) > a\n}}");
    let diags = with_mutant(86, || checked(&stops, false).diagnostics());
    let d = diags.iter().find(|d| d.code == "LAW002").expect("LAW002");
    assert!(
        d.message
            .starts_with("internal: a proved law failed: law `t.grows` stopped: integer overflow"),
        "{}",
        d.message
    );
    // Unchanged, the same law is tried, and its stop is the plain diagnostic.
    let ws = checked(&stops, true);
    let diags = ws.diagnostics();
    let d = diags.iter().find(|d| d.code == "LAW002").expect("LAW002");
    assert!(
        d.message.starts_with("law `grows` stopped: "),
        "{}",
        d.message
    );
}

#[test]
fn the_step_limit_of_a_proved_law_is_no_defect() {
    // `proved` says nothing about the step limit: the law is true wherever it returns,
    // and for a large `n` it does not return in the steps a law has.
    let src = "law counts(n: I64)
requires n >= 0
{
  var i = 0
  while i < n {
    i = i + 1
  }
  return i >= 0
}";
    let ws = checked(src, true);
    let id = ws.lookup("t", "counts").unwrap();
    assert_eq!(law::verdict(&ws, id), Some(LawVerdict::Proved));
    let diags = ws.diagnostics();
    let d = diags.iter().find(|d| d.code == "LAW002").expect("LAW002");
    assert!(
        d.message.starts_with("law `counts` stopped: "),
        "{}",
        d.message
    );
    // The verdict stays, with how the run ended; the law is not counted as proved by
    // `rift check`, which counts the proved laws whose run gave no diagnostic.
    let rows = law::rows(&ws);
    assert_eq!(rows[0].run, Some(law::Run::Limit));
    assert!(!rows[0].proved_and_passed());
    let json = law::json(&rows).to_string();
    assert!(
        json.contains(r#""verdict":"proved","run":"limit""#),
        "{json}"
    );
}

#[test]
fn a_law_is_fails_only_when_its_run_found_an_input_for_which_it_is_false() {
    // The site of `return false` fails; no input reaches it.
    let truthy =
        "law keeps(t: Text) {\n  if t + \"\" != t {\n    return false\n  }\n  return true\n}";
    let ws = checked(truthy, false);
    let id = ws.lookup("t", "keeps").unwrap();
    let sites = ws.stop_sites(id).unwrap();
    assert!(
        sites
            .iter()
            .any(|s| s.kind == Kind::Law && s.verdict == Verdict::Fails)
    );
    let Some(LawVerdict::Tried(why)) = law::verdict(&ws, id) else {
        panic!("{:?}", law::verdict(&ws, id));
    };
    assert!(
        why.ends_with("is false on every run that reaches it, and no input tried was false"),
        "{why}"
    );
    assert!(ws.diagnostics().iter().all(|d| d.code != "LAW001"));
    // The same shape with a test that some input passes.
    let falsy =
        "law short(t: Text) {\n  if text_length(t) > 3 {\n    return false\n  }\n  return true\n}";
    let ws = checked(falsy, false);
    let id = ws.lookup("t", "short").unwrap();
    assert_eq!(law::verdict(&ws, id), Some(LawVerdict::Fails));
    assert!(ws.diagnostics().iter().any(|d| d.code == "LAW001"));
}

#[test]
fn a_long_chain_of_bool_names_is_read_to_a_fixed_depth() {
    let chain = |n: usize| {
        let mut body = String::from("  const b0 = a <= b");
        for i in 1..=n {
            body.push_str(&format!("\n  const b{i} = !(!b{})", i - 1));
        }
        body.push_str(&format!("\n  return b{n}"));
        case("", "a: I64, b: I64", &["a <= b"], &body)
    };
    // A short chain is read to its start.
    let short = chain(6);
    let p = build(&short.text("s")).unwrap();
    assert_eq!(verdict_of(&p, "s"), LawVerdict::Proved);
    // A long one is not: the last name says nothing, and the engine ends. Without the
    // bound each name was read through every name before it, one inside another.
    // On the 2 MB stack of a test's thread that overflowed at 4,000 names.
    let long = chain(4_000);
    let p = build(&long.text("l")).unwrap();
    let decided = verdict_of(&p, "l");
    assert!(matches!(decided, LawVerdict::Tried(_)), "{decided:?}");
}

#[test]
fn the_body_of_a_law_has_no_flag_and_runs_the_same_in_the_three_modes() {
    // `a + 1` is a proved site in both: the law's through a `Bool` name, which a
    // function does not read, so the function gets the test written out.
    let src = "law grows(a: I64, b: I64)
requires a < b
{
  const less = a < b
  if less {
    return a + 1 <= b
  }
  return false
}
function twin(a: I64, b: I64) -> Bool
requires a < b
{
  if a < b {
    return a + 1 <= b
  }
  return false
}
function half(n: I64) -> I64
requires n >= 0
ensures result <= n
{
  return n / 2
}
law halves(n: I64)
requires n >= 0
{
  return half(n) <= n
}
law overflows(a: I64) {
  return a + 1 > a
}";
    let files = || vec![("t.rift".to_string(), format!("module t\n{src}\n"))];
    let mut ws = Workspace::build(files(), 1).0;
    ws.no_audit_of_proofs();
    ws.prove_stops();
    let form = |name: &str| {
        let id = ws.lookup("t", name).unwrap();
        ws.typed(id).unwrap().to_string()
    };
    let proved_plus = |name: &str| {
        let id = ws.lookup("t", name).unwrap();
        (ws.stop_sites(id).unwrap().iter())
            .any(|s| s.kind == Kind::Overflow && s.verdict == Verdict::Proved)
    };
    // The site is proved in both, and only the function's form has the flag.
    assert!(proved_plus("grows") && proved_plus("twin"));
    assert!(form("twin").contains(" proved"), "{}", form("twin"));
    assert!(!form("grows").contains("proved"), "{}", form("grows"));
    // A call from a law whose `requires` site is proved enters on the checked side.
    let halves = form("halves");
    assert!(halves.contains("call t.half("), "{halves}");
    assert!(!halves.contains("proved"), "{halves}");
    // The laws give the same diagnostics in the three modes.
    let mut seen = Vec::new();
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut ws = Workspace::build(files(), 1).0;
        ws.no_audit_of_proofs();
        ws.examples_native = native;
        ws.run_examples();
        ws.prove_stops();
        let diags: Vec<String> = (ws.diagnostics().iter())
            .filter(|d| !crate::diag::is_lint(d.code))
            .map(|d| format!("{} {} {:?}", d.code, d.message, d.notes))
            .collect();
        seen.push(diags);
    }
    assert_eq!(seen[0].len(), 1, "{seen:#?}");
    assert!(
        seen[0][0].starts_with("LAW002 law `overflows` stopped: integer overflow"),
        "{seen:#?}"
    );
    assert!(seen.iter().all(|d| *d == seen[0]), "{seen:#?}");
}

#[test]
fn sites_decided_before_an_edit_say_nothing_about_the_law_after_it() {
    let files = vec![(
        "t.rift".to_string(),
        "module t\nlaw holds(a: I64) {\n  return a <= a\n}\n".to_string(),
    )];
    let mut ws = Workspace::build(files, 1).0;
    ws.audit_proofs();
    ws.run_examples();
    ws.prove_stops();
    let id = ws.lookup("t", "holds").unwrap();
    assert_eq!(law::verdict(&ws, id), Some(LawVerdict::Proved));
    // The law changes and runs again; its sites are still those of the old text.
    ws.replace_def(id, "law holds(a: I64) {\n  return a < 5\n}\n".to_string());
    ws.run_examples();
    assert!(!ws.stops_current());
    assert_eq!(law::verdict(&ws, id), None);
    let diags = ws.diagnostics();
    let d = diags.iter().find(|d| d.code == "LAW001").expect("LAW001");
    assert_eq!(d.message, "law `holds` is false");
    // Decided again, the law is tried.
    ws.prove_stops();
    assert!(matches!(law::verdict(&ws, id), Some(LawVerdict::Tried(_))));
}

#[test]
fn a_law_gives_no_stop_diagnostic_and_its_sites_are_in_the_report() {
    // `open` is true, and the engine proves neither its `+` nor its parity claim.
    let src = "law open(xs: List<I64>) {\n  var n = 0\n  for _ in xs {\n    n = n + 2\n  }\n  return n % 2 == 0\n}\nlaw wrong(a: I64) {\n  return a < a\n}\nlaw right(a: I64) {\n  return a <= a\n}";
    let files = vec![("t.rift".to_string(), format!("module t\nproved\n{src}\n"))];
    let mut ws = Workspace::build(files, 1).0;
    ws.no_audit_of_proofs();
    ws.deny_open = true;
    ws.stops_of_prelude = false;
    ws.run_examples();
    ws.prove_stops();
    let diags = ws.diagnostics();
    let codes: Vec<&str> = (diags.iter().map(|d| d.code))
        .filter(|code| !crate::diag::is_lint(code))
        .collect();
    // The open `+` of `open` is a site like any other; the `return`s are not.
    assert_eq!(codes, ["STP001", "LAW001"], "{diags:#?}");
    let rows = report::rows(
        &ws,
        &report::Filter {
            kind: Some(Kind::Law),
            ..report::Filter::default()
        },
    );
    let seen: Vec<(String, &str)> = rows
        .iter()
        .map(|r| (r.function.clone(), r.site.verdict.name()))
        .collect();
    assert_eq!(
        seen,
        [
            ("t.open".to_string(), "open"),
            ("t.wrong".to_string(), "fails"),
            ("t.right".to_string(), "proved")
        ]
    );
    assert!(rows.iter().all(|r| r.site.what == "return"));
    let verdicts = law::rows(&ws);
    let names: Vec<&str> = verdicts.iter().map(|r| r.verdict.name()).collect();
    assert_eq!(names, ["tried", "fails", "proved"]);
    let json = law::json(&verdicts).to_string();
    assert!(json.contains(r#""law":"t.right""#), "{json}");
    assert!(json.contains(r#""verdict":"proved""#), "{json}");
    assert!(json.contains(r#""why":"overflow `+` at t.rift:"#), "{json}");
}

#[test]
fn boolean_correlated_parse_length_law_is_proved_and_mutations_stay_tried() {
    let base = r#"
function body_limit() -> I64
example body_limit() == 1048576
{
  return 1048576
}

function digit(b: U8) -> I64
example digit(b'0') == 0
example digit(b'9') == 9
{
  if b >= b'0' && b <= b'9' {
    return int_of_u8(b) - 48
  }
  return -1
}

function parse_length(b: Bytes) -> Result<I64, I64>
example parse_length(b"0") == Ok(0)
example parse_length(b"1048577") == Err(413)
{
  if bytes_length(b) == 0 {
    return Err(400)
  }
  var n = 0
  var large = false
  for i in list_range(0, bytes_length(b)) {
    const d = digit(b[i])
    if d < 0 {
      return Err(400)
    }
    if !large {
      n = n * 10 + d
      large = n > body_limit()
    }
  }
  if large {
    return Err(413)
  }
  return Ok(n)
}

law in_range_or_refused(b: Bytes) {
  return match parse_length(b) {
    Ok(n) => n >= 0 && n <= body_limit()
    Err(s) => s == 400 || s == 413
  }
}
"#;
    let p = build(base).unwrap();
    assert_eq!(verdict_of(&p, "in_range_or_refused"), LawVerdict::Proved);

    // Negative 1: limit off by +1 -> `Ok(n)` may exceed `body_limit()`, must not prove.
    let off_by_one = base.replace("large = n > body_limit()", "large = n > body_limit() + 1");
    let p_off = build(&off_by_one).unwrap();
    assert!(
        matches!(
            verdict_of(&p_off, "in_range_or_refused"),
            LawVerdict::Tried(_)
        ),
        "expected Tried when limit is off by +1"
    );

    // Negative 2: unexpected error status 404 -> `Err(s)` must not prove `s == 400 || s == 413`.
    let bad_status = base.replace(
        "if bytes_length(b) == 0 {\n    return Err(400)\n  }",
        "if bytes_length(b) == 0 {\n    return Err(404)\n  }",
    );
    let p_bad = build(&bad_status).unwrap();
    assert!(
        matches!(
            verdict_of(&p_bad, "in_range_or_refused"),
            LawVerdict::Tried(_)
        ),
        "expected Tried when Err(404) is reachable"
    );

    // Negative 3: flag update removed -> overflow in `parse_length` stays open, law stays Tried.
    let no_update = base.replace("large = n > body_limit()", "");
    let p_no = build(&no_update).unwrap();
    assert!(
        matches!(
            verdict_of(&p_no, "in_range_or_refused"),
            LawVerdict::Tried(_)
        ),
        "expected Tried when flag update is removed"
    );
}

/// The verdict of every law under `examples/` and of the guide, printed:
///   cargo test --release --lib stops::tests::laws::print_the_laws -- --ignored --nocapture
#[test]
#[ignore = "prints the verdict of each law of the examples and the guide"]
fn print_the_laws_of_the_examples_and_the_guide() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(root.join("examples"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    dirs.sort();
    let print = |ws: &Workspace| {
        for r in law::rows(ws) {
            let why = match &r.verdict {
                LawVerdict::Tried(why) => format!(": {why}"),
                _ => String::new(),
            };
            let file = r.at.file.rsplit("examples/").next().unwrap_or(&r.at.file);
            println!("| `{}` | {file} | {}{why} |", r.law, r.verdict.name());
        }
    };
    for dir in dirs {
        let mut files = Vec::new();
        if dir.is_dir() {
            super::programs::rift_files(&dir, &mut files);
        }
        if files.is_empty() {
            continue;
        }
        let mut ws = Workspace::build(files, 1).0;
        ws.no_audit_of_proofs();
        ws.stops_of_prelude = false;
        ws.prove_stops();
        print(&ws);
    }
    for block in super::programs::guide_blocks() {
        if !block.contains("law ") {
            continue;
        }
        for src in [block.clone(), format!("module guide\n{block}")] {
            let mut ws = Workspace::build(vec![("guide.rift".to_string(), src)], 1).0;
            if !ws.errors().is_empty() {
                continue;
            }
            ws.no_audit_of_proofs();
            ws.stops_of_prelude = false;
            ws.prove_stops();
            print(&ws);
            break;
        }
    }
    for (n, (what, _, c)) in cases().iter().enumerate() {
        let name = law_name(n);
        let p = build(&format!("{}{}", c.helpers, c.text(&name))).unwrap();
        println!(
            "| {what} | src/stops/tests/laws.rs | {} |",
            verdict_of(&p, &name).name()
        );
    }
}
