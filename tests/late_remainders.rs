//! `s = (s + x) % m` and `s = (s * k + x) % m` in a loop, whose remainder compiled code takes late
//! (`src/tir/late.rs`): compared in the `off`, `tir`, and `typed` modes, in compiled
//! programs, and with the numbers that Rust gives.

mod common;
#[path = "common/compiled.rs"]
mod compiled;

use common::modes::*;
use common::numbers::Rng;
use compiled::{agree_with_bytecode, compile, has_cc};
use rift::store::Workspace;
use rift::vm::Native;
use std::fmt::Write as _;

/// Runs `t.main` in the three modes, checks that they agree, and gives the outcome.
fn agree_at(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let entry = ws.lookup("t", "main").expect("the program has a main");
    let run = |mode| run_entry(ws, entry, Vec::new(), mode, max_steps).0;
    let off = run(Native::Off);
    for mode in [Native::Tir, Native::Typed] {
        let what = || format!("{mode:?} differs from off, limit {max_steps:?}: {what}");
        assert_eq!(off, run(mode), "{}", what());
    }
    off
}

fn built(src: &str) -> Workspace {
    let ws = common::build(&[("t.rift", src)]);
    let found: Vec<_> = common::diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{found:#?}\n{src}");
    ws
}

/// `n` as an expression. The lowest number has no literal of its own.
fn written(n: i64) -> String {
    match n {
        i64::MIN => format!("(0 - {} - 1)", i64::MAX),
        _ if n < 0 => format!("(0 - {})", -n),
        _ => n.to_string(),
    }
}

/// The sum the loop gives, or `None` when an addition does not fit.
fn sum(xs: &[i64], start: i64, m: i64) -> Option<i64> {
    xs.iter()
        .try_fold(start, |s, &x| Some(s.checked_add(x)? % m))
}

/// The functions that sum a list by one modulus. Each gives the same number.
const SHAPES: [&str; 6] = [
    "function a_M(xs: List<I64>, start: I64) -> I64 {
  var s = start
  for x in xs { s = (s + x) % MOD }
  return s
}",
    "function b_M(xs: List<I64>, start: I64) -> I64 {
  var s = start
  var i = 0
  while i < list_length<I64>(xs) {
    const x = xs[i]
    s = (x + s) % MOD
    i = i + 1
  }
  return s
}",
    "function c_M(xs: List<I64>, start: I64) -> I64 {
  return list_fold<I64, I64>(xs, start, fn(s: I64, x: I64) -> I64 { return (s + x) % MOD })
}",
    // Two sums in one loop, and a `match` of the pass before them.
    "function d_M(xs: List<I64>, start: I64) -> I64 {
  var s = start
  var r = 1
  for x in xs {
    const small = if x > 0 { x % 100 } else { 1 }
    r = (r + small) % 97
    s = (s + x) % MOD
  }
  if r < 0 { return r }
  return s
}",
    // The sum of the outer loop goes through the inner one.
    "function e_M(xs: List<I64>, start: I64) -> I64 {
  var s = start
  for k in list_range(0, 2) {
    for x in xs {
      s = (s + x) % MOD
    }
    if k == 0 { s = start }
  }
  return s
}",
    // The loop reads the sum, so its remainder stays where it is.
    "function f_M(xs: List<I64>, start: I64) -> I64 {
  var s = start
  var most = 0
  for x in xs {
    s = (s + x) % MOD
    if s > most { most = s }
  }
  if most < 0 { return most }
  return s
}",
];

const MODULI: [i64; 8] = [2, 3, 10, 64, 1_000_000_007, 1 << 62, i64::MAX - 1, i64::MAX];

fn any_number(rng: &mut Rng, m: i64) -> i64 {
    match rng.below(12) {
        0 => 0,
        1 => m - 1,
        2 => m,
        3 => 1 - m,
        4 => -m,
        5 => i64::MAX - rng.below(3) as i64,
        6 => i64::MIN + rng.below(3) as i64,
        7 => -(rng.below(50) as i64),
        8 => (rng.next() >> 1) as i64,
        9 => rng.next() as i64,
        _ => rng.below(1000) as i64,
    }
}

/// A program that prints the sum of many short lists, by every shape and modulus, and the
/// numbers it must print. No addition in it stops.
fn many_sums(seed: u64, moduli: &[i64], lists: usize) -> (String, String) {
    let mut rng = Rng(seed);
    let (mut functions, mut body, mut wanted) = (String::new(), String::new(), String::new());
    let mut stops = 0;
    for (k, &m) in moduli.iter().enumerate() {
        for shape in SHAPES {
            let shape = shape.replace("_M", &format!("_{k}"));
            let _ = writeln!(functions, "{}\n", shape.replace("MOD", &m.to_string()));
        }
        for n in 0..lists {
            let len = rng.below(9) as usize;
            let xs: Vec<i64> = (0..len).map(|_| any_number(&mut rng, m)).collect();
            let start = any_number(&mut rng, m);
            let Some(s) = sum(&xs, start, m) else {
                stops += 1;
                continue;
            };
            let list: Vec<String> = xs.iter().map(|&x| written(x)).collect();
            let _ = writeln!(body, "  const l_{k}_{n}: List<I64> = [{}]", list.join(", "));
            for f in ["a", "b", "c", "d", "e", "f"] {
                let call = format!("{f}_{k}(l_{k}_{n}, {})", written(start));
                let _ = writeln!(body, "  print(text_of_int({call}))");
                let _ = writeln!(wanted, "{s}");
            }
            // A start that the loop knows.
            let _ = writeln!(body, "  var s_{k}_{n} = {}", written(start));
            let _ = writeln!(
                body,
                "  for x in l_{k}_{n} {{ s_{k}_{n} = (s_{k}_{n} + x) % {m} }}"
            );
            let _ = writeln!(body, "  print(text_of_int(s_{k}_{n}))");
            let _ = writeln!(wanted, "{s}");
        }
    }
    assert!(stops < moduli.len() * lists * 2 / 3, "{stops} sums stop");
    let src =
        format!("module t\n\n{functions}function main() -> Unit\neffects {{ io }}\n{{\n{body}}}\n");
    (src, wanted)
}

#[test]
fn sums_of_any_numbers_by_any_modulus_are_right_in_each_mode() {
    for seed in 1..=24 {
        let (src, wanted) = many_sums(seed, &MODULI[seed as usize % 7..][..2], 12);
        let out = agree_at(&built(&src), None, &src);
        assert!(out.result.is_ok(), "{out:?}\n{src}");
        assert_eq!(out.output, wanted, "{src}");
    }
}

#[test]
fn a_sum_that_does_not_fit_stops_at_the_same_step_with_the_same_message() {
    let mut rng = Rng(0x1a7e);
    let mut stopped = 0;
    for round in 0..120 {
        let m = MODULI[round % MODULI.len()];
        let mut xs: Vec<i64> = (0..rng.below(5)).map(|_| any_number(&mut rng, m)).collect();
        let start = any_number(&mut rng, m);
        // The sum after `xs` is the largest number short by a little, or over it.
        if let Some(s) = sum(&xs, start, m) {
            let over = rng.below(3) as i64;
            xs.push(match s {
                0.. => (i64::MAX - s).saturating_add(over),
                _ => (i64::MIN - s).saturating_sub(over),
            });
        }
        xs.push(1);
        let list: Vec<String> = xs.iter().map(|&x| written(x)).collect();
        let shape = SHAPES[round / MODULI.len() % SHAPES.len()];
        let name = &shape["function ".len()..][..1];
        let src = format!(
            "module t\n\n{}\n\nfunction main() -> Unit\neffects {{ io }}\n{{
  print(text_of_int({name}_0([{}], {})))\n}}\n",
            shape.replace("_M", "_0").replace("MOD", &m.to_string()),
            list.join(", "),
            written(start)
        );
        let ws = built(&src);
        let out = agree_at(&ws, None, &src);
        match sum(&xs, start, m) {
            Some(s) => assert_eq!(out.output, format!("{s}\n"), "{src}"),
            None => {
                stopped += 1;
                assert!(format!("{:?}", out.result).contains("overflow"), "{src}");
            }
        }
        for limit in 1..=out.steps {
            agree_at(&ws, Some(limit), &src);
        }
    }
    assert!((40..110).contains(&stopped), "{stopped}");
}

/// An element of a list by its index, in Rift and in Rust.
type Item = (&'static str, fn(i64) -> i64);

/// Lists long enough that the loop has taken the slow side as often as it may, before and
/// after the pass where that happens (1,024 passes).
const LONG: [Item; 4] = [
    ("0 - i % 5", |i| -(i % 5)),
    ("i * 7919 % 1001 - 500", |i| i * 7919 % 1001 - 500),
    ("9223372036854775807 - 20 - i", |i| i64::MAX - 20 - i),
    ("if i < 1100 { 0 - i } else { i }", |i| {
        if i < 1100 { -i } else { i }
    }),
];

fn long_sums() -> (String, String) {
    let mut wanted = String::new();
    let mut body = String::new();
    for (item, number) in LONG {
        for len in [1000, 1023, 1024, 1025, 1026, 1027, 3000] {
            let xs: Vec<i64> = (0..len).map(number).collect();
            for start in [0, 3, 12, -12] {
                let _ = writeln!(
                    body,
                    "  show(list_map<I64, I64>(list_range(0, {len}), fn(i: I64) -> I64 {{ return {item} }}), {})",
                    written(start)
                );
                let s = sum(&xs, start, 10).expect("the sum fits");
                let known = sum(&xs, 4, 10).expect("the sum fits");
                let _ = writeln!(wanted, "{s} {s} {known}");
            }
        }
    }
    let shapes = [SHAPES[0], SHAPES[2]].map(|f| f.replace("_M", "").replace("MOD", "10"));
    let src = format!(
        "module t

{}

{}

function show(xs: List<I64>, start: I64) -> Unit
effects {{ io }}
{{
  var known = 4
  for x in xs {{ known = (known + x) % 10 }}
  print(text_of_int(a(xs, start)) + \" \" + text_of_int(c(xs, start)) + \" \" + text_of_int(known))
}}

function main() -> Unit
effects {{ io }}
{{
{body}}}
",
        shapes[0], shapes[1]
    );
    (src, wanted)
}

#[test]
fn a_sum_that_takes_its_remainder_early_too_often_goes_on_as_the_loop_was_written() {
    let (src, wanted) = long_sums();
    let out = agree_at(&built(&src), None, &src);
    assert_eq!(out.output, wanted, "{:?}", out.result);
}

#[test]
fn an_addition_that_does_not_fit_after_many_early_remainders_stops_the_program() {
    for negatives in [1022, 1023, 1024, 1025, 1026] {
        let src = format!(
            "module t

function main() -> Unit
effects {{ io }}
{{
  var s = 0
  for i in list_range(0, 2000) {{
    const x = if i < {negatives} {{ 0 - 3 }} else {{ 9223372036854775800 }}
    s = (s + x) % 1000
    if i % 500 == 0 {{ print(\"at \" + text_of_int(i)) }}
  }}
  print(text_of_int(s))
}}
"
        );
        let out = agree_at(&built(&src), None, &src);
        assert!(
            format!("{:?}", out.result).contains("overflow"),
            "{negatives}: {out:?}"
        );
    }
}

/// The hash the loop gives, or `None` when a product or a sum does not fit.
fn hash(xs: &[i64], start: i64, k: i64, m: i64) -> Option<i64> {
    xs.iter()
        .try_fold(start, |h, &x| Some(h.checked_mul(k)?.checked_add(x)? % m))
}

/// The functions that hash a list. Each gives the same number.
const HASHES: [&str; 5] = [
    "function a_N(xs: List<I64>, start: I64) -> I64 {
  var h = start
  for x in xs { h = (h * BY + x) % MOD }
  return h
}",
    // The read of the list is between the product and the sum.
    "function b_N(xs: List<I64>, start: I64) -> I64 {
  var h = start
  var i = 0
  while i < list_length<I64>(xs) {
    h = (h * BY + xs[i]) % MOD
    i = i + 1
  }
  return h
}",
    // The loop of the list function gets the constants that the function value captures.
    "function c_N(xs: List<I64>, start: I64) -> I64 {
  const by = BY
  const m = MOD
  return list_fold<I64, I64>(xs, start, fn(h: I64, x: I64) -> I64 { return (x + by * h) % m })
}",
    // A sum and a hash in one loop, with a `match` of the pass before them.
    "function d_N(xs: List<I64>, start: I64) -> I64 {
  var h = start
  var r = 1
  for x in xs {
    const small = if x > 0 { x % 100 } else { 1 }
    r = (r + small) % 97
    h = (BY * h + x) % MOD
  }
  if r < 0 { return r }
  return h
}",
    "function e_N(xs: List<I64>, start: I64) -> I64 {
  var h = start
  for k in list_range(0, 2) {
    for x in xs {
      h = (h * BY + x) % MOD
    }
    if k == 0 { h = start }
  }
  return h
}",
];

/// Factors and moduli: with room for many passes, for three just so and not quite (`by`
/// squared times the modulus is at most 2^62 / `by`), and for none.
const FACTORS: [(i64, i64); 9] = [
    (31, 1_000_000_007),
    (131, 1_000_000_007),
    (2, 1 << 59),
    (2, (1 << 59) + 1),
    (1 << 20, 4),
    (1 << 20, 5),
    (3, 2),
    (48271, 2_147_483_647),
    (1_000_003, 1_000_000_007),
];

fn hash_function(n: usize, shape: &str, (k, m): (i64, i64)) -> String {
    shape
        .replace("_N", &format!("_{n}"))
        .replace("BY", &k.to_string())
        .replace("MOD", &m.to_string())
}

fn any_start(rng: &mut Rng, k: i64, m: i64) -> i64 {
    let limit = (1 << 62) / k;
    match rng.below(8) {
        0 => limit + rng.below(3) as i64 - 1,
        1 => -limit - rng.below(3) as i64 + 1,
        2 => i64::MAX / k + rng.below(2) as i64,
        3 => i64::MIN / k - rng.below(2) as i64,
        _ => any_number(rng, m),
    }
}

/// Programs as those of `many_sums`, for hashes. Most starts and items are small, so that
/// `held` grows to its limit.
fn many_hashes(seed: u64, factors: &[(i64, i64)], lists: usize) -> (String, String) {
    let mut rng = Rng(seed);
    let (mut functions, mut body, mut wanted) = (String::new(), String::new(), String::new());
    let mut fit = 0;
    for (n, &(k, m)) in factors.iter().enumerate() {
        for shape in HASHES {
            let _ = writeln!(functions, "{}\n", hash_function(n, shape, (k, m)));
        }
        for l in 0..lists {
            let len = rng.below(40) as usize;
            let odd = rng.below(3) == 0;
            let xs: Vec<i64> = (0..len)
                .map(|_| match odd && rng.below(6) == 0 {
                    true => any_number(&mut rng, m) / 2,
                    false => rng.below(256) as i64,
                })
                .collect();
            let start = match odd {
                true => any_start(&mut rng, k, m),
                false => rng.below(m as u64) as i64,
            };
            let Some(h) = hash(&xs, start, k, m) else {
                continue;
            };
            fit += 1;
            let list: Vec<String> = xs.iter().map(|&x| written(x)).collect();
            let _ = writeln!(body, "  const l_{n}_{l}: List<I64> = [{}]", list.join(", "));
            for f in ["a", "b", "c", "d", "e"] {
                let call = format!("{f}_{n}(l_{n}_{l}, {})", written(start));
                let _ = writeln!(body, "  print(text_of_int({call}))");
                let _ = writeln!(wanted, "{h}");
            }
            let _ = writeln!(body, "  var h_{n}_{l} = {}", written(start));
            let _ = writeln!(
                body,
                "  for x in l_{n}_{l} {{ h_{n}_{l} = (h_{n}_{l} * {k} + x) % {m} }}"
            );
            let _ = writeln!(body, "  print(text_of_int(h_{n}_{l}))");
            let _ = writeln!(wanted, "{h}");
        }
    }
    assert!(fit > factors.len() * lists / 2, "{fit} hashes fit");
    let src =
        format!("module t\n\n{functions}function main() -> Unit\neffects {{ io }}\n{{\n{body}}}\n");
    (src, wanted)
}

#[test]
fn hashes_of_any_numbers_are_right_in_each_mode() {
    for seed in 1..=27 {
        let factors = &FACTORS[seed as usize % 9..][..1];
        let (src, wanted) = many_hashes(seed, factors, 16);
        let out = agree_at(&built(&src), None, &src);
        assert!(out.result.is_ok(), "{out:?}\n{src}");
        assert_eq!(out.output, wanted, "{src}");
    }
}

#[test]
fn a_product_or_a_sum_of_a_hash_that_does_not_fit_stops_at_the_same_step() {
    let mut rng = Rng(0x4a51);
    let mut stopped = 0;
    for round in 0..135 {
        let (k, m) = FACTORS[round % FACTORS.len()];
        let mut xs: Vec<i64> = (0..rng.below(5)).map(|_| rng.below(9) as i64).collect();
        let start = any_start(&mut rng, k, m);
        // The last sum is the largest number short by a little, or over it.
        if let Some(h) = hash(&xs, start, k, m)
            && let Some(product) = h.checked_mul(k)
        {
            let over = rng.below(3) as i64;
            xs.push(match product {
                0.. => (i64::MAX - product).saturating_add(over),
                _ => (i64::MIN - product).saturating_sub(over),
            });
        }
        xs.push(1);
        let list: Vec<String> = xs.iter().map(|&x| written(x)).collect();
        let shape = HASHES[round / FACTORS.len() % HASHES.len()];
        let name = &shape["function ".len()..][..1];
        let src = format!(
            "module t\n\n{}\n\nfunction main() -> Unit\neffects {{ io }}\n{{
  print(text_of_int({name}_0([{}], {})))\n}}\n",
            hash_function(0, shape, (k, m)),
            list.join(", "),
            written(start)
        );
        let ws = built(&src);
        let out = agree_at(&ws, None, &src);
        match hash(&xs, start, k, m) {
            Some(h) => assert_eq!(out.output, format!("{h}\n"), "{src}"),
            None => {
                stopped += 1;
                assert!(format!("{:?}", out.result).contains("overflow"), "{src}");
            }
        }
        for limit in 1..=out.steps {
            agree_at(&ws, Some(limit), &src);
        }
    }
    assert!((45..125).contains(&stopped), "{stopped}");
}

/// `m * k * k` is 0 or small in 128 bits for some of these, and a number too large for them.
#[test]
fn a_hash_with_a_factor_near_the_end_of_i64_stops_as_the_loop_was_written() {
    for (k, m) in [
        (1_i64 << 62, 16_i64),
        (1 << 62, 48),
        (1 << 61, 64),
        (1 << 60, 1 << 8),
        (i64::MAX, 1 << 62),
        (i64::MAX, 3),
        (3 << 61, 1 << 40),
    ] {
        let stops = 4_i64.checked_mul(k).is_none();
        for start in ["0", "1", "2", "4", "n"] {
            let src = format!(
                "module t
function f(xs: List<I64>, n: I64) -> I64 {{
  var h = {start}
  for x in xs {{ h = (h * {k} + x) % {m} }}
  return h
}}
function main() -> Unit effects {{ io }} {{
  print(text_of_int(f([0], 0)))
  print(text_of_int(f([0], 4)))
  print(text_of_int(f([0, 0, 1, 0, 2], 0)))
}}
"
            );
            let ws = built(&src);
            let out = agree_at(&ws, None, &src);
            if start == "4" && stops {
                assert!(format!("{:?}", out.result).contains("overflow"), "{src}");
            }
            if start == "4" && stops && has_cc() {
                let dir = common::TestDir::new("large-factors");
                compile(&dir, &src);
                let ran = compiled::output(&mut std::process::Command::new(dir.join("t")));
                let errors = String::from_utf8_lossy(&ran.stderr);
                assert!(!ran.status.success(), "{src}");
                assert!(errors.contains("integer overflow"), "{errors}\n{src}");
            }
        }
    }
}

#[test]
fn the_product_of_a_hash_stops_before_an_index_outside_the_list() {
    let (k, m) = (31, 1_000_000_007);
    let limit = (1 << 62) / k;
    for start in [
        3,
        limit,
        limit + 1,
        i64::MAX / k,
        i64::MAX / k + 1,
        i64::MAX,
        -limit - 1,
        i64::MIN / k,
        i64::MIN / k - 1,
    ] {
        let src = format!(
            "module t

function f(xs: List<I64>, start: I64, from: I64) -> I64 {{
  var h = start
  for i in list_range(from, 9) {{
    h = (h * {k} + xs[i]) % {m}
  }}
  return h
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(f([1, 2, 3], {}, 3)))
}}
",
            written(start)
        );
        let ws = built(&src);
        let out = agree_at(&ws, None, &src);
        let error = format!("{:?}", out.result);
        let first = if start.checked_mul(k).is_none() {
            "overflow"
        } else {
            "index"
        };
        assert!(error.contains(first), "{start}: {error}");
    }
}

#[test]
fn a_hash_that_takes_its_remainder_early_too_often_goes_on_as_the_loop_was_written() {
    let (k, m) = (31, 1_000_000_007);
    let mut body = String::new();
    let mut wanted = String::new();
    let items: [Item; 3] = [
        ("0 - i % 5", |i| -(i % 5)),
        ("i * 7919 % 1001 - 500", |i| i * 7919 % 1001 - 500),
        ("if i < 1100 { 0 - i } else { i }", |i| {
            if i < 1100 { -i } else { i }
        }),
    ];
    for (item, number) in items {
        for len in [1000, 1024, 1025, 1026, 3000] {
            let xs: Vec<i64> = (0..len).map(number).collect();
            for start in [0, 7, 1 << 40, -(1 << 40)] {
                let _ = writeln!(
                    body,
                    "  show(list_map<I64, I64>(list_range(0, {len}), fn(i: I64) -> I64 {{ return {item} }}), {})",
                    written(start)
                );
                let h = hash(&xs, start, k, m).expect("the hash fits");
                let known = hash(&xs, 5381, k, m).expect("the hash fits");
                let _ = writeln!(wanted, "{h} {h} {known}");
            }
        }
    }
    let [a, _, c, ..] = HASHES.map(|f| hash_function(0, f, (k, m)));
    let src = format!(
        "module t

{a}

{c}

function show(xs: List<I64>, start: I64) -> Unit
effects {{ io }}
{{
  var known = 5381
  for x in xs {{ known = (known * {k} + x) % {m} }}
  print(text_of_int(a_0(xs, start)) + \" \" + text_of_int(c_0(xs, start)) + \" \" + text_of_int(known))
}}

function main() -> Unit
effects {{ io }}
{{
{body}}}
"
    );
    let out = agree_at(&built(&src), None, &src);
    assert_eq!(out.output, wanted, "{:?}", out.result);
}

#[test]
fn compiled_sums_match_bytecode() {
    if !has_cc() {
        return;
    }
    let programs = [
        many_sums(77, &MODULI[..4], 10),
        many_sums(78, &MODULI[4..], 10),
        long_sums(),
        many_hashes(79, &FACTORS[..5], 8),
        many_hashes(80, &FACTORS[5..], 8),
    ];
    for (src, _) in &programs {
        let dir = common::TestDir::new("late-remainders");
        compile(&dir, src);
        agree_with_bytecode(&dir, src);
    }
}

/// A function with two to five loops, each with up to three of: a sum, a hash, a list of
/// integers, a list of floats, and a record with a sum and a list. A change of one loop
/// must leave the code of the others right.
fn many_loops(rng: &mut Rng, name: usize) -> String {
    let mut pick = |from: &[&str]| from[rng.below(from.len() as u64) as usize].to_string();
    let mut src = format!("function f{name}(xs: List<I64>, m: I64) -> I64 {{\n  var total = 0\n");
    for i in 0..pick(&["2", "3", "4", "5"]).parse().unwrap() {
        let over = pick(&["xs", "xs", "list_range(0, 1)", "list_range(0, 13)"]);
        let modulus = pick(&["7", "13", "1009", "1000003"]);
        let term = pick(&["x", "x * m", "x + total", "x * 3 + 1"]);
        let (mut body, mut results) = (String::new(), String::new());
        for j in 0..pick(&["1", "2", "3"]).parse().unwrap() {
            let v = format!("v{i}_{j}");
            let start = pick(&["0", "5", "m", "total"]);
            let (made, next, result) = match pick(&["sum", "hash", "ints", "floats", "record"])
                .as_str()
            {
                "sum" => (
                    format!("{v} = {start}"),
                    format!("({v} + {term}) % {modulus}"),
                    v.clone(),
                ),
                "hash" => (
                    format!("{v} = {start}"),
                    format!("({v} * 31 + {term}) % {modulus}"),
                    v.clone(),
                ),
                "ints" => (
                    format!("{v}: List<I64> = []"),
                    format!("list_push({v}, {term})"),
                    format!(
                        "list_fold({v}, 1, fn(a: I64, b: I64) -> I64 {{ return (a + b) % 1009 }})"
                    ),
                ),
                "floats" => (
                    format!("{v}: List<F64> = []"),
                    format!("list_push({v}, f64_of_int({term}))"),
                    format!("list_length({v})"),
                ),
                _ => (
                    format!("{v} = R {{ n: 4, xs: [] }}"),
                    format!(
                        "R {{ ..{v}, n: ({v}.n + {term}) % {modulus}, xs: list_push({v}.xs, x) }}"
                    ),
                    format!("{v}.n + list_length({v}.xs)"),
                ),
            };
            let _ = writeln!(src, "  var {made}");
            let _ = writeln!(body, "    {v} = {next}");
            let _ = write!(results, " + {result}");
        }
        let _ = writeln!(src, "  for x in {over} {{\n{body}  }}");
        let _ = writeln!(src, "  total = (total{results}) % 100003");
    }
    src + "  return total\n}\n"
}

#[test]
fn compiled_functions_with_many_loops_match_bytecode() {
    if !has_cc() {
        return;
    }
    let mut rng = Rng(0x10095);
    for _ in 0..6 {
        let mut src = "module t\ntype R = record { n: I64, xs: List<I64> }\n".to_string();
        let mut calls = String::new();
        for name in 0..8 {
            src += &many_loops(&mut rng, name);
            for m in [-9, 3, 41] {
                let list: Vec<String> = (0..rng.below(12))
                    .map(|_| written(rng.below(2000) as i64 - 400))
                    .collect();
                let (list, m) = (list.join(", "), written(m));
                let _ = writeln!(calls, "  print(text_of_int(f{name}([{list}], {m})))");
            }
        }
        let _ = write!(
            src,
            "function main() -> Unit effects {{ io }} {{\n{calls}}}\n"
        );
        let dir = common::TestDir::new("many-loops");
        compile(&dir, &src);
        agree_with_bytecode(&dir, &src);
        agree_at(&built(&src), None, &src);
    }
}
