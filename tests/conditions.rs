//! Conditions of several parts, which machine code branches on part by part
//! (`src/tir/edges.rs`), compared in the `off`, `tir`, and `typed` modes: which parts run,
//! in what order, how many steps are counted, and where a stop comes.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::Rng;
use rift::store::Workspace;
use rift::vm::Native;
use std::fmt::Write as _;

/// Runs `t.main` in the three modes and checks that they agree, and that machine code
/// leaves no allocation behind.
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
    // The first run made the code, which the workspace keeps.
    let before = counting::live();
    run(Native::Typed);
    assert_eq!(
        counting::live(),
        before,
        "limit {max_steps:?} leaks: {what}"
    );
    off
}

const HEAD: &str = "module t

function seen(n: I64, b: Bool) -> Bool
effects { io }
{
  print(text_of_int(n))
  return b
}

function plain(n: I64) -> Bool { return n % 3 == 1 }

";

/// A condition over the names in scope, `depth` operators deep at most.
fn condition(rng: &mut Rng, depth: usize, n: &mut u32) -> String {
    if depth == 0 || rng.chance(15) {
        *n += 1;
        return match rng.below(9) {
            0 => format!("seen({n}, i % 2 == 0)"),
            1 => format!("seen({n}, j > i)"),
            2 => "plain(i + j)".into(),
            3 => format!("i < {}", rng.below(6)),
            4 => "x > 1.5".into(),
            5 => "flag".into(),
            6 => rng.pick(&["true", "false"]).into(),
            7 => "word + text_of_int(i) == \"a2\"".into(),
            // Stops when `i` is 3.
            _ => "12 / (i - 3) > j".into(),
        };
    }
    let (a, b) = (condition(rng, depth - 1, n), condition(rng, depth - 1, n));
    match rng.below(7) {
        0..=2 => format!("({a} && {b})"),
        3..=5 => format!("({a} || {b})"),
        _ => format!("!({a})"),
    }
}

fn statements(rng: &mut Rng, depth: usize, n: &mut u32) -> String {
    let mut out = String::new();
    for _ in 0..1 + rng.below(2) {
        let c = condition(rng, 3, n);
        *n += 1;
        let name = format!("c{n}");
        let inside = match depth {
            0 => format!("j = j + {}\n", 1 + rng.below(3)),
            _ => statements(rng, depth - 1, n),
        };
        let _ = match rng.below(6) {
            0 | 1 => write!(out, "if {c} {{\n{inside}}} else {{ x = x + 0.25 }}\n"),
            // Read as a value after the branch on it.
            2 => write!(
                out,
                "const {name} = {c}\nif {name} {{\n{inside}}}\nif {name} || flag {{ j = j + 1 }}\n"
            ),
            3 => write!(
                out,
                "var {name} = 0\nwhile {name} < 3 && {c} {{\n{name} = {name} + 1\n{inside}}}\n"
            ),
            4 => writeln!(out, "flag = {c}"),
            _ => write!(
                out,
                "word = if {c} {{ word + \"b\" }} else {{ \"a\" }}\nif text_length(word) > 6 {{ {} }}\n",
                rng.pick(&["continue", "break", "word = \"a\""])
            ),
        };
    }
    out
}

fn generated(rng: &mut Rng) -> String {
    let mut n = 0;
    let body = statements(rng, 2, &mut n);
    format!(
        "{HEAD}function main() -> Unit
effects {{ io }}
{{
  var j = 0
  var x = 0.5
  var flag = false
  var word = \"a\"
  for i in list_range(0, 5) {{
    {body}
  }}
  print(text_of_int(j) + word + text_of_f64(x))
}}
"
    )
}

#[test]
fn generated_conditions_agree() {
    let mut rng = Rng(0xc0_4d17_1045);
    let (mut ended, mut stopped) = (0, 0);
    for _ in 0..500 {
        let src = generated(&mut rng);
        let ws = common::build(&[("t.rift", &src)]);
        let found: Vec<_> = common::diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(found.is_empty(), "{found:#?}\n{src}");
        let out = agree_at(&ws, Some(100_000), &src);
        assert!(!by_step_limit(&out), "{src}");
        match out.result {
            Ok(_) => ended += 1,
            Err(_) => stopped += 1,
        }
        for _ in 0..4 {
            agree_at(&ws, Some(1 + rng.below(out.steps.max(1))), &src);
        }
    }
    assert!(ended > 100 && stopped > 100, "{ended} {stopped}");
}

#[test]
fn each_part_runs_only_when_the_ones_before_it_leave_the_answer_open() {
    let mut body = String::new();
    for (i, cond) in [
        "seen(1, a) && seen(2, b) && seen(3, c)",
        "seen(1, a) || seen(2, b) || seen(3, c)",
        "seen(1, a) && seen(2, b) || seen(3, c)",
        "(seen(1, a) || seen(2, b)) && seen(3, c)",
        "!(seen(1, a) && !(seen(2, b) || seen(3, c)))",
    ]
    .iter()
    .enumerate()
    {
        let _ = write!(
            body,
            "  if {cond} {{ print(\"yes {i}\") }} else {{ print(\"no {i}\") }}\n  \
             while ({cond}) && left > 0 {{ left = left - 1 }}\n"
        );
    }
    let mut main = String::new();
    for bits in 0..8 {
        let bit = |b: u32| if bits & b != 0 { "true" } else { "false" };
        let _ = writeln!(main, "  each({}, {}, {})", bit(1), bit(2), bit(4));
    }
    let src = format!(
        "{HEAD}function each(a: Bool, b: Bool, c: Bool) -> Unit
effects {{ io }}
{{
  var left = 2
{body}}}

function main() -> Unit
effects {{ io }}
{{
{main}}}
"
    );
    let ws = common::build(&[("t.rift", &src)]);
    let out = agree_at(&ws, None, &src);
    assert!(out.result.is_ok(), "{out:?}\n{:?}", common::diags_of(&ws));
    for limit in 1..=out.steps {
        agree_at(&ws, Some(limit), &src);
    }
}
