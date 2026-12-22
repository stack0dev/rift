//! `for i in list_range(a, b)` counts from `a` to below `b` and makes no list. A loop over
//! a name that holds the list is the reference: both print, stop, and count steps alike.

mod common;

use common::modes::{Modes, Outcome, agree_ws, by_step_limit, workspace};
use rift::store::Workspace;
use rift::vm::Native;

const MODES: [Modes; 2] = [
    Modes {
        base: Native::Off,
        new: Native::Tir,
    },
    Modes {
        base: Native::Off,
        new: Native::Typed,
    },
];

/// Runs `main` in the three modes, which must agree.
fn run(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let [a, b] = MODES.map(|m| agree_ws(m, ws, max_steps, what));
    assert_eq!(a, b, "{what}");
    a
}

/// `main` with `before`, then a loop over `range` with `body`, then a line with `sum`.
/// `named` holds the list in a name first.
fn program(before: &str, range: &str, body: &str, named: bool) -> String {
    let (list, over) = if named {
        (format!("  const items = {range}\n"), "items")
    } else {
        (String::new(), range)
    };
    format!(
        "module t

function bound(n: I64) -> I64
effects {{ io }}
{{
  print(\"bound \" + text_of_int(n))
  return n
}}

function first_over(limit: I64) -> I64 {{
  for i in list_range(limit, 9223372036854775807) {{
    if i > limit {{
      return i
    }}
  }}
  return 0
}}

function main() -> Unit
effects {{ io }}
{{
  var sum = 0
  var n = 4
{before}{list}  for i in {over} {{
{body}  }}
  print(\"sum \" + text_of_int(sum))
}}
"
    )
}

#[test]
fn a_loop_over_a_range_does_what_a_loop_over_its_list_does_at_every_step_limit() {
    let add = "    sum = sum * 3 + i\n";
    let cases = [
        ("", "list_range(0, 5)", add),
        ("", "list_range(-3, 2)", add),
        ("", "list_range(3, 3)", add),
        ("", "list_range(4, -4)", add),
        (
            "",
            "list_range(9223372036854775807, -9223372036854775807)",
            add,
        ),
        // The last number is one below the largest `I64`.
        (
            "",
            "list_range(9223372036854775804, 9223372036854775807)",
            "    sum = i\n    print(text_of_int(i))\n",
        ),
        // The start is evaluated before the end, each once.
        ("", "list_range(bound(1), bound(4))", add),
        // The bounds are read before the loop.
        (
            "",
            "list_range(n - 4, n)",
            "    n = n + i\n    sum = sum + n\n",
        ),
        (
            "",
            "list_range(0, 9)",
            "    if i % 2 == 0 {\n      continue\n    }\n    if i > 6 {\n      break\n    }\n    sum = sum + i\n",
        ),
        (
            "",
            "list_range(0, 4)",
            "    for j in list_range(i, 4) {\n      sum = sum + i * 10 + j\n    }\n",
        ),
        // Each pass has its own `i`, also in a function value.
        (
            "  var adders: List<fn(I64) -> I64> = []\n",
            "list_range(0, 4)",
            "    adders = list_push(adders, fn(x: I64) -> I64 { return x + i })\n    sum = list_fold(adders, sum, fn(a: I64, f: fn(I64) -> I64) -> I64 { return f(a) })\n",
        ),
        // The program stops inside the loop.
        ("", "list_range(-2, 3)", "    sum = sum + 10 / i\n"),
        ("", "list_range(0, 4)", "    sum = sum + first_over(i)\n"),
    ];
    for (before, range, body) in cases {
        let counted = program(before, range, body, false);
        let ws = workspace(&[("t.rift", &counted)]);
        let named = workspace(&[("t.rift", &program(before, range, body, true))]);
        let result = |o: Outcome| (o.output, o.steps, o.result.map_err(|f| f.message));
        let whole = run(&ws, None, &counted);
        assert!(whole.steps < 200, "{counted}");
        for limit in (0..=whole.steps).map(Some).chain([None]) {
            let what = format!("at {limit:?}: {counted}");
            let one = result(run(&ws, limit, &what));
            assert_eq!(one, result(run(&named, limit, &what)), "{what}");
        }
    }
}

#[test]
fn a_loop_without_a_name_for_the_number_counts_too() {
    let src = "module t

function main() -> Unit
effects { io }
{
  var sum = 0
  for _ in list_range(2, 7) {
    sum = sum + 1
  }
  print(text_of_int(sum))
}
";
    let o = run(&workspace(&[("t.rift", src)]), None, src);
    assert_eq!((&*o.output, o.steps), ("5\n", 8), "{o:?}");
}

#[test]
fn a_range_longer_than_any_list_is_counted_until_the_loop_ends() {
    let src = program(
        "",
        "list_range(-9223372036854775807, 9223372036854775807)",
        "    sum = sum + 1\n    if sum == 1000 {\n      break\n    }\n",
        false,
    );
    let ws = workspace(&[("t.rift", &src)]);
    let o = run(&ws, None, &src);
    assert_eq!((&*o.output, o.result), ("sum 1000\n", Ok("Unit".into())));
    assert!(by_step_limit(&run(&ws, Some(500), &src)));
}
