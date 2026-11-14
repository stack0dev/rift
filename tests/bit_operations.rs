//! Bit operators, integer conversions, and wrapping arithmetic (plan 086). Every operator
//! and function runs in the `off`, `tir`, and `typed` modes on each integer type at the
//! edges of its range and is compared with the same operation computed here in Rust. The
//! conversions and wrapping functions have no entry of their own in machine code (they
//! are instructions), so these runs are their check in `typed` mode. The parser's rule for
//! parentheses, `|` in patterns, `>>` in types, and the formatter are checked too.

mod common;

use common::modes::*;
use common::{codes, diags};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::Native;

#[derive(Clone, Copy, Debug, PartialEq)]
enum K {
    I32,
    I64,
    U8,
    U32,
    U64,
}

const KINDS: [K; 5] = [K::I32, K::I64, K::U8, K::U32, K::U64];

impl K {
    fn name(self) -> &'static str {
        match self {
            K::I32 => "I32",
            K::I64 => "I64",
            K::U8 => "U8",
            K::U32 => "U32",
            K::U64 => "U64",
        }
    }

    /// The type's name in small letters, for function names.
    fn tag(self) -> String {
        self.name().to_lowercase()
    }

    fn bits(self) -> u32 {
        match self {
            K::U8 => 8,
            K::I32 | K::U32 => 32,
            K::I64 | K::U64 => 64,
        }
    }

    fn signed(self) -> bool {
        matches!(self, K::I32 | K::I64)
    }

    /// The word that holds `v`, a number of this kind's range or its low bits: an `I32`
    /// sign-extended, a `U8` or `U32` zero-extended, a `U64` as its bits.
    fn word(self, v: i128) -> i64 {
        match self {
            K::I32 => v as i32 as i64,
            K::I64 => v as i64,
            K::U8 => v as u8 as i64,
            K::U32 => v as u32 as i64,
            K::U64 => v as u64 as i64,
        }
    }

    /// The number a word of this kind holds.
    fn number(self, w: i64) -> i128 {
        match self {
            K::U64 => w as u64 as i128,
            _ => w as i128,
        }
    }

    /// The smallest, -1 where there is one, 0, 1, the middle, and the largest value.
    fn edges(self) -> Vec<i64> {
        let v: Vec<i128> = match self {
            K::I32 => vec![i32::MIN as i128, -1, 0, 1, 0x1234_5678, i32::MAX as i128],
            K::I64 => vec![
                i64::MIN as i128,
                -1,
                0,
                1,
                0x0123_4567_89ab_cdef,
                i64::MAX as i128,
            ],
            K::U8 => vec![0, 1, 0x5a, 127, 128, 255],
            K::U32 => vec![0, 1, 0x8000_0000, 0xdead_beef, u32::MAX as i128],
            K::U64 => vec![0, 1, 1 << 63, 0xdead_beef_cafe_f00d, u64::MAX as i128],
        };
        v.into_iter().map(|n| self.word(n)).collect()
    }
}

/// One function for each operator and type: `and_I32(a, b)` and the rest, `not_U8(a)`,
/// `shl_U64(a, n)`, and shifts by the constant counts 0, 1, and the width less one.
fn operator_program() -> String {
    let mut src = String::from("module t\n");
    for k in KINDS {
        let (t, g) = (k.name(), k.tag());
        for (name, op) in [("and", "&"), ("or", "|"), ("xor", "^")] {
            src += &format!(
                "\nfunction {name}_{g}(a: {t}, b: {t}) -> {t} {{\n  return a {op} b\n}}\n"
            );
        }
        src += &format!("\nfunction not_{g}(a: {t}) -> {t} {{\n  return ~a\n}}\n");
        for (name, op) in [("shl", "<<"), ("shr", ">>")] {
            src += &format!(
                "\nfunction {name}_{g}(a: {t}, n: I64) -> {t} {{\n  return a {op} n\n}}\n"
            );
            for c in [0, 1, k.bits() - 1, k.bits()] {
                src += &format!(
                    "\nfunction {name}{c}_{g}(a: {t}) -> {t} {{\n  return a {op} {c}\n}}\n"
                );
            }
        }
    }
    src
}

/// Runs `t.name` with `args` in every mode, checks that the runs agree, and returns the
/// outcome.
fn agree(ws: &Workspace, name: &str, args: &[Value]) -> Outcome {
    let entry = ws
        .lookup("t", name)
        .unwrap_or_else(|| panic!("no t.{name}"));
    let (off, _) = run_entry(ws, entry, args.to_vec(), Native::Off, None);
    for mode in [Native::Tir, Native::Typed] {
        let (o, stats) = run_entry(ws, entry, args.to_vec(), mode, None);
        assert_eq!(off, o, "{mode:?} differs from off: t.{name}({args:?})");
        assert!(stats.entry_typed, "{mode:?} did not run typed: t.{name}");
    }
    off
}

/// Checks that `t.name(args)` gives the word `want` in every mode.
fn gives(ws: &Workspace, name: &str, args: &[i64], want: i64) {
    let args: Vec<Value> = args.iter().map(|&a| Value::Int(a)).collect();
    let o = agree(ws, name, &args);
    assert_eq!(o.result, Ok(format!("Int({want})")), "t.{name}({args:?})");
}

/// Checks that `t.name(args)` stops with `message` in every mode.
fn stops(ws: &Workspace, name: &str, args: &[i64], message: &str) {
    let args: Vec<Value> = args.iter().map(|&a| Value::Int(a)).collect();
    let o = agree(ws, name, &args);
    match &o.result {
        Err(f) => assert_eq!(f.message, message, "t.{name}({args:?})"),
        Ok(v) => panic!("t.{name}({args:?}) gave {v}, not the error {message:?}"),
    }
}

/// `a op n` as the plan defines the shifts: `<<` drops the bits that leave the type,
/// `>>` copies the sign of a signed type and fills an unsigned one with zeros.
fn shift(k: K, shl: bool, a: i64, n: u32) -> i64 {
    let x = k.number(a);
    if shl {
        return k.word(((x as u128) << n) as i128);
    }
    if k.signed() {
        k.word(x >> n)
    } else {
        k.word(((x as u128) >> n) as i128)
    }
}

#[test]
fn every_bit_operator_of_each_integer_type_agrees_with_rust_at_the_edges_in_every_mode() {
    let ws = workspace(&[("t.rift", &operator_program())]);
    for k in KINDS {
        let t = k.tag();
        for &a in &k.edges() {
            for &b in &k.edges() {
                gives(
                    &ws,
                    &format!("and_{t}"),
                    &[a, b],
                    k.word(k.number(a) & k.number(b)),
                );
                gives(
                    &ws,
                    &format!("or_{t}"),
                    &[a, b],
                    k.word(k.number(a) | k.number(b)),
                );
                gives(
                    &ws,
                    &format!("xor_{t}"),
                    &[a, b],
                    k.word(k.number(a) ^ k.number(b)),
                );
            }
            gives(&ws, &format!("not_{t}"), &[a], k.word(!k.number(a)));
            for n in [0, 1, 3, k.bits() / 2, k.bits() - 1] {
                gives(
                    &ws,
                    &format!("shl_{t}"),
                    &[a, n as i64],
                    shift(k, true, a, n),
                );
                gives(
                    &ws,
                    &format!("shr_{t}"),
                    &[a, n as i64],
                    shift(k, false, a, n),
                );
            }
            for n in [0, 1, k.bits() - 1] {
                gives(&ws, &format!("shl{n}_{t}"), &[a], shift(k, true, a, n));
                gives(&ws, &format!("shr{n}_{t}"), &[a], shift(k, false, a, n));
            }
        }
    }
}

#[test]
fn a_shift_count_below_zero_or_not_below_the_width_stops_the_program_in_every_mode() {
    let ws = workspace(&[("t.rift", &operator_program())]);
    for k in KINDS {
        let (t, g) = (k.name(), k.tag());
        let w = k.bits() as i64;
        for (name, sym) in [("shl", "<<"), ("shr", ">>")] {
            for n in [-1, w, w + 1, 64, 1000, i64::MIN, i64::MAX] {
                let message = format!(
                    "the count of `{sym}` is {n}; it must be 0 to {} for {t}",
                    w - 1
                );
                stops(&ws, &format!("{name}_{g}"), &[1, n], &message);
            }
            let message = format!(
                "the count of `{sym}` is {w}; it must be 0 to {} for {t}",
                w - 1
            );
            stops(&ws, &format!("{name}{w}_{g}"), &[1], &message);
        }
    }
}

#[test]
fn a_failed_shift_reports_the_frames_of_its_callers_in_every_mode() {
    let src = program(
        "function inner(x: U32, n: I64) -> U32 {\n  return x << n\n}\n\nfunction main() -> U32 {\n  const a: U32 = 1\n  return inner(a, 40)\n}\n",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let o = agree(&ws, "main", &[]);
    let f = o.result.expect_err("the shift stops");
    assert_eq!(
        f.message,
        "the count of `<<` is 40; it must be 0 to 31 for U32"
    );
    let names: Vec<&str> = f.frames.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["t.inner", "t.main"]);
    assert_eq!(f.frames[0].1, Some((4, 10)));
}

/// The conversions and wrapping functions, each wrapped in a function of `t` so that a
/// test can call it with arguments: `c_int_of_u8(a)` and the rest.
fn function_program() -> String {
    let mut src = String::from("module t\n");
    let unary = [
        ("int_of_u8", "U8", "I64"),
        ("int_of_i32", "I32", "I64"),
        ("int_of_u32", "U32", "I64"),
        ("u8_wrap", "I64", "U8"),
        ("i32_wrap", "I64", "I32"),
        ("u32_wrap", "I64", "U32"),
        ("u64_bits", "I64", "U64"),
        ("int_bits", "U64", "I64"),
    ];
    for (f, from, to) in unary {
        src += &format!("\nfunction c_{f}(a: {from}) -> {to} {{\n  return {f}(a)\n}}\n");
    }
    for (pre, t) in [("int", "I64"), ("u64", "U64"), ("u32", "U32")] {
        for op in ["add", "sub", "mul"] {
            let f = format!("{pre}_{op}_wrapping");
            src += &format!("\nfunction c_{f}(a: {t}, b: {t}) -> {t} {{\n  return {f}(a, b)\n}}\n");
        }
    }
    let checked = [
        ("int_of_u64", "U64", "I64"),
        ("u8_of_int", "I64", "U8"),
        ("i32_of_int", "I64", "I32"),
        ("u32_of_int", "I64", "U32"),
        ("u64_of_int", "I64", "U64"),
    ];
    for (f, from, to) in checked {
        src += &format!(
            "\nfunction c_{f}(a: {from}) -> {to} {{\n  match {f}(a) {{\n    Some(x) => return x\n    None => return 7\n  }}\n}}\n"
        );
        src += &format!(
            "\nfunction n_{f}(a: {from}) -> Bool {{\n  match {f}(a) {{\n    Some(_) => return false\n    None => return true\n  }}\n}}\n"
        );
    }
    src
}

/// The edges of every type, as words of `I64`: each kind's own edges, and the numbers
/// just outside the ranges of the narrow kinds.
fn all_edges() -> Vec<i64> {
    let mut v: Vec<i64> = KINDS.iter().flat_map(|k| k.edges()).collect();
    v.extend([
        256,
        -129,
        4_294_967_296,
        -2_147_483_649,
        2_147_483_648,
        -256,
    ]);
    v.sort_unstable();
    v.dedup();
    v
}

#[test]
fn each_conversion_and_wrapping_function_agrees_with_rust_at_the_edges_in_every_mode() {
    let ws = workspace(&[("t.rift", &function_program())]);
    for &a in &K::U8.edges() {
        gives(&ws, "c_int_of_u8", &[a], a);
    }
    for &a in &K::I32.edges() {
        gives(&ws, "c_int_of_i32", &[a], a);
    }
    for &a in &K::U32.edges() {
        gives(&ws, "c_int_of_u32", &[a], a);
    }
    for &a in &K::U64.edges() {
        gives(&ws, "c_int_bits", &[a], a);
    }
    for &a in &all_edges() {
        gives(&ws, "c_u8_wrap", &[a], a as u8 as i64);
        gives(&ws, "c_i32_wrap", &[a], a as i32 as i64);
        gives(&ws, "c_u32_wrap", &[a], a as u32 as i64);
        gives(&ws, "c_u64_bits", &[a], a);
    }
    for (pre, k) in [("int", K::I64), ("u64", K::U64), ("u32", K::U32)] {
        for &a in &k.edges() {
            for &b in &k.edges() {
                let (x, y) = (k.number(a), k.number(b));
                gives(
                    &ws,
                    &format!("c_{pre}_add_wrapping"),
                    &[a, b],
                    k.word(x + y),
                );
                gives(
                    &ws,
                    &format!("c_{pre}_sub_wrapping"),
                    &[a, b],
                    k.word(x - y),
                );
                let product = (x as u128).wrapping_mul(y as u128) as i128;
                gives(
                    &ws,
                    &format!("c_{pre}_mul_wrapping"),
                    &[a, b],
                    k.word(product),
                );
            }
        }
    }
}

#[test]
fn each_checked_conversion_gives_none_exactly_outside_the_range_in_every_mode() {
    let ws = workspace(&[("t.rift", &function_program())]);
    let none = |name: &str, a: i64| {
        let o = agree(&ws, &format!("n_{name}"), &[Value::Int(a)]);
        o.result == Ok("Bool(true)".to_string())
    };
    for &a in &K::U64.edges() {
        let fits = (a as u64) <= i64::MAX as u64;
        assert_eq!(none("int_of_u64", a), !fits, "int_of_u64({})", a as u64);
        if fits {
            gives(&ws, "c_int_of_u64", &[a], a);
        }
    }
    for &a in &all_edges() {
        for (name, k, lo, hi) in [
            ("u8_of_int", K::U8, 0, 255),
            ("i32_of_int", K::I32, i32::MIN as i64, i32::MAX as i64),
            ("u32_of_int", K::U32, 0, u32::MAX as i64),
            ("u64_of_int", K::U64, 0, i64::MAX),
        ] {
            let fits = (lo..=hi).contains(&a);
            assert_eq!(none(name, a), !fits, "{name}({a})");
            if fits {
                gives(&ws, &format!("c_{name}"), &[a], k.word(a as i128));
            }
        }
    }
}

#[test]
fn a_bit_operator_next_to_another_or_to_arithmetic_needs_parentheses() {
    let body = |e: &str| {
        format!("module t\n\nfunction f(a: I64, b: I64, c: I64) -> I64 {{\n  return {e}\n}}\n")
    };
    for e in [
        "a & b | c",
        "a | b & c",
        "a ^ b & c",
        "a + b << 2",
        "a << b + 2",
        "a * b & c",
        "a & b - c",
        "a << 1 >> 2",
        "a | b ^ c",
    ] {
        assert_eq!(codes(&body(e)), ["SYN009"], "{e}");
    }
    for e in [
        "a & b & c",
        "a | b | c",
        "a ^ b ^ c",
        "(a & b) | c",
        "a & (b | c)",
        "(a + b) << 2",
        "a << (b + 2)",
        "a << 1 << 2",
        "-a & ~b",
    ] {
        assert!(codes(&body(e)).is_empty(), "{e}: {:?}", diags(&body(e)));
    }
    let d = diags(&body("a & b | c"));
    assert_eq!(
        d[0].message,
        "`a & b | c` can be read as `(a & b) | c` or as `a & (b | c)`; add parentheses to pick one"
    );
    let d = diags(&body("a + b << 2"));
    assert_eq!(
        d[0].message,
        "`a + b << 2` can be read as `(a + b) << 2` or as `a + (b << 2)`; add parentheses to pick one"
    );
}

#[test]
fn a_bit_operator_binds_tighter_than_a_comparison() {
    let src = program(
        "function even(x: I64) -> Bool {\n  return x & 1 == 0\n}\n\nfunction main() -> I64 {\n  var n = 0\n  for i in list_range(0, 10) {\n    if even(i) && i >> 1 < 3 {\n      n = n + 1\n    }\n  }\n  return n\n}\n",
    );
    let ws = workspace(&[("t.rift", &src)]);
    assert_eq!(agree(&ws, "main", &[]).result, Ok("Int(3)".to_string()));
}

#[test]
fn pipes_in_patterns_and_two_closing_angles_in_types_are_unchanged() {
    let src = program(
        "function kind(n: I64) -> Text {\n  match n {\n    0 | 1 => return \"small\"\n    _ => return \"big\"\n  }\n}\n\nfunction size(n: I64) -> Text {\n  return match n { 0 => \"none\", 1 | 2 => \"few\", _ => \"many\" }\n}\n\nfunction nested() -> List<List<I64>> {\n  const xs: List<List<I64>> = [[1, 2], [3]]\n  return xs\n}\n\nfunction main() -> I64 {\n  const m = map_empty<Text, List<Option<I64>>>()\n  const a = list_length<List<I64>>(nested())\n  const b = if kind(1) == \"small\" && size(2) == \"few\" { 1 } else { 0 }\n  const c = 16 >> 2\n  const d = a < c >> 1\n  return a + b + c + map_size<Text, List<Option<I64>>>(m) + if d { 100 } else { 0 }\n}\n",
    );
    let ws = workspace(&[("t.rift", &src)]);
    assert_eq!(agree(&ws, "main", &[]).result, Ok("Int(7)".to_string()));
}

#[test]
fn two_angles_apart_are_not_a_shift() {
    let src = |e: &str| format!("module t\n\nfunction f(a: I64) -> I64 {{\n  return {e}\n}}\n");
    assert!(codes(&src("a >> 1")).is_empty());
    assert!(codes(&src("a << 1")).is_empty());
    assert_eq!(codes(&src("a > > 1")), ["SYN001"]);
    assert_eq!(codes(&src("a < < 1")), ["SYN001"]);
}

#[test]
fn the_checker_wants_integers_of_one_type_for_bit_operators() {
    let src = |sig: &str, e: &str| {
        format!("module t\n\nfunction f({sig}) -> Unit {{\n  const _ = {e}\n}}\n")
    };
    assert_eq!(codes(&src("a: I64, b: U8", "a & b")), ["TYP008"]);
    assert_eq!(codes(&src("a: F64, b: F64", "a | b")), ["TYP008"]);
    assert_eq!(codes(&src("a: Bool", "~a")), ["TYP008"]);
    assert_eq!(codes(&src("a: F64", "a << 1")), ["TYP008"]);
    assert_eq!(codes(&src("a: U8, n: U8", "a << n")), ["TYP001"]);
    assert!(codes(&src("a: U8, n: I64", "a << n")).is_empty());
    assert!(codes(&src("a: U32", "a & 255")).is_empty());
}

#[test]
fn the_formatter_keeps_each_operator_and_adds_no_parentheses() {
    use rift::format::format_chunk;
    let src = "function f(a: U32, n: I64) -> U32\n{\n  const m:List<List<I64>> =[]\n  return ((a<<n)|(a>>(32-n)))^(~a&(a>>3))\n}";
    let want = "function f(a: U32, n: I64) -> U32\n{\n  const m: List<List<I64>> = []\n  return ((a << n) | (a >> (32 - n))) ^ (~a & (a >> 3))\n}";
    assert_eq!(format_chunk(src), want);
    assert_eq!(format_chunk(want), want);
    let apart = "function f(a: I64) -> I64\n{\n  return a > > 1\n}";
    assert_eq!(format_chunk(apart), apart);
}

/// Rotations written with two shifts and `|`, which machine code makes one `ror`, and
/// shapes close to one that it must not: counts that do not add up to the width, a shift
/// whose value is used again, the shifts of two values, and a signed type.
const ROTATIONS: &str = "module t

function rotr_u32(x: U32) -> U32 {
  return (x >> 7) | (x << 25)
}

function rotl_u32(x: U32) -> U32 {
  return (x << 3) | (x >> 29)
}

function rotr_u64(x: U64) -> U64 {
  return (x >> 1) | (x << 63)
}

function rotl_u64(x: U64) -> U64 {
  return (x << 40) | (x >> 24)
}

function not_a_rotation(x: U32) -> U32 {
  return (x >> 7) | (x << 24)
}

function shift_used_twice(x: U32) -> U32 {
  const a = x >> 7
  return (a | (x << 25)) ^ a
}

function two_values(x: U32, y: U32) -> U32 {
  return (x >> 7) | (y << 25)
}

function signed(x: I64) -> I64 {
  return (x >> 7) | (x << 57)
}

function sigma(x: U32) -> U32 {
  return ((x >> 7) | (x << 25)) ^ ((x >> 18) | (x << 14)) ^ (x >> 3)
}
";

#[test]
fn a_rotation_written_with_shifts_agrees_with_rust_in_every_mode() {
    let ws = workspace(&[("t.rift", ROTATIONS)]);
    for &a in &K::U32.edges() {
        let x = a as u32;
        let w = |v: u32| v as i64;
        gives(&ws, "rotr_u32", &[a], w(x.rotate_right(7)));
        gives(&ws, "rotl_u32", &[a], w(x.rotate_left(3)));
        gives(&ws, "not_a_rotation", &[a], w((x >> 7) | (x << 24)));
        gives(
            &ws,
            "shift_used_twice",
            &[a],
            w(x.rotate_right(7) ^ (x >> 7)),
        );
        gives(
            &ws,
            "two_values",
            &[a, 0x1234_5678],
            w((x >> 7) | (0x1234_5678u32 << 25)),
        );
        let sigma = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
        gives(&ws, "sigma", &[a], w(sigma));
    }
    for &a in &K::U64.edges() {
        let x = a as u64;
        gives(&ws, "rotr_u64", &[a], x.rotate_right(1) as i64);
        gives(&ws, "rotl_u64", &[a], x.rotate_left(40) as i64);
    }
    for &a in &K::I64.edges() {
        gives(&ws, "signed", &[a], (a >> 7) | a.wrapping_shl(57));
    }
}
