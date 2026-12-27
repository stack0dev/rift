//! `/` and `%` by a constant in a loop, which machine code computes with a multiplication
//! (`src/tir/divide.rs`), compared in the `off`, `tir`, and `typed` modes and with the
//! numbers that Rust's `/` and `%` give.

mod common;

use common::modes::*;
use common::numbers::Rng;
use rift::store::Workspace;
use rift::vm::Native;
use std::fmt::Write as _;

/// Runs `t.main` in the three modes, checks that they agree, and gives the outcome.
fn agree_at(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let entry = ws.lookup("t", "main").expect("the program has a main");
    let run = |mode| run_entry(ws, entry, Vec::new(), mode, max_steps).0;
    let off = run(Native::Off);
    for mode in [Native::Tir, Native::Typed] {
        assert_eq!(
            off,
            run(mode),
            "{mode:?} differs from off, limit {max_steps:?}: {what}"
        );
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

/// A kind with the ends of its range, and how to write a number and a text of it.
struct Kind {
    name: &'static str,
    min: i128,
    max: i128,
    text: &'static str,
}

const KINDS: [Kind; 5] = [
    Kind {
        name: "I64",
        min: i64::MIN as i128,
        max: i64::MAX as i128,
        text: "text_of_int(X)",
    },
    Kind {
        name: "I32",
        min: i32::MIN as i128,
        max: i32::MAX as i128,
        text: "text_of_int(int_of_i32(X))",
    },
    Kind {
        name: "U8",
        min: 0,
        max: u8::MAX as i128,
        text: "text_of_int(int_of_u8(X))",
    },
    Kind {
        name: "U32",
        min: 0,
        max: u32::MAX as i128,
        text: "text_of_int(int_of_u32(X))",
    },
    Kind {
        name: "U64",
        min: 0,
        max: u64::MAX as i128,
        text: "text_of_int(int_bits(X))",
    },
];

impl Kind {
    /// `n` as an expression. The lowest number has no literal of its own.
    fn written(&self, n: i128) -> String {
        match n {
            _ if n >= 0 => n.to_string(),
            _ if n == self.min => format!("(0 - {} - 1)", self.max),
            _ => format!("(0 - {})", -n),
        }
    }

    fn any(&self, rng: &mut Rng) -> i128 {
        let wide = i128::from(rng.next()) >> rng.below(63);
        self.min + wide.rem_euclid(self.max - self.min + 1)
    }
}

#[test]
fn a_division_by_a_constant_gives_the_right_number_for_each_kind() {
    let mut rng = Rng(0xd1_71de_2026);
    for kind in &KINDS {
        let mut divisors = vec![3, 5, 7, 10, 100, 127, 129, 255, 641, 1000, 65_537];
        divisors.extend([1_000_000_007, kind.max, kind.max - 1, kind.max / 2 + 2]);
        divisors.extend((0..20).map(|_| kind.any(&mut rng).abs().max(3)));
        divisors.retain(|&d| (2..=kind.max).contains(&d));
        for some in divisors.chunks(5) {
            let mut numbers = vec![kind.min, kind.min + 1, 0, 1, kind.max - 1, kind.max];
            for &d in some {
                let last = kind.max / d * d;
                numbers.extend([d - 1, d, d + 1, last - 1, last, last + 1]);
                numbers.extend([-d - 1, -d, 1 - d, -last - 1, -last, 1 - last]);
            }
            numbers.extend((0..20).map(|_| kind.any(&mut rng)));
            numbers.retain(|n| (kind.min..=kind.max).contains(n));
            let list: Vec<String> = numbers.iter().map(|&n| kind.written(n)).collect();
            let mut body = String::new();
            let mut wanted = String::new();
            for d in some {
                for op in ["/", "%"] {
                    let value = kind.text.replace('X', &format!("a {op} {d}"));
                    let _ = writeln!(body, "    print({value})");
                }
            }
            for &n in &numbers {
                for &d in some {
                    // A `U64` is printed as the `I64` of the same bits.
                    let _ = writeln!(wanted, "{}\n{}", (n / d) as i64, (n % d) as i64);
                }
            }
            let name = kind.name;
            let src = format!(
                "module t

function main() -> Unit
effects {{ io }}
{{
  const numbers: List<{name}> = [{}]
  for a in numbers {{
{body}  }}
}}
",
                list.join(", ")
            );
            let ws = built(&src);
            let out = agree_at(&ws, None, &src);
            assert!(out.result.is_ok(), "{out:?}\n{src}");
            assert_eq!(out.output, wanted, "{src}");
        }
    }
}

#[test]
fn a_loop_of_divisions_stops_at_the_same_step_in_each_mode() {
    let src = "module t

function main() -> Unit
effects { io }
{
  var total = 7
  var small: I32 = 90
  const seen = list_map<I64, I64>(list_range(0, 9), fn(x: I64) -> I64 { return x * x % 7 })
  for x in seen {
    total = (total * 31 + x) % 1000000007
    small = small * 5 / 3
    if total % 10 == 3 { continue }
    total = total + list_fold<I64, I64>(seen, 0, fn(t: I64, y: I64) -> I64 { return (t + y) % 11 })
    print(text_of_int(total / 3) + \" \" + text_of_int(int_of_i32(small % 1000)))
  }
  // Stops: the divisor reaches 0, beside a division that cannot.
  for i in list_range(0, 9) {
    print(text_of_int(total / 9 + total / (4 - i)))
  }
}
";
    let ws = built(src);
    let out = agree_at(&ws, None, src);
    let error = format!("{:?}", out.result);
    assert!(error.contains("zero"), "{out:?}");
    for limit in 1..=out.steps {
        agree_at(&ws, Some(limit), src);
    }
}
