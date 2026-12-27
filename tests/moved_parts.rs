//! Machine code moves a part out of the list, map, or record that holds it before it is
//! changed and put back (`src/tir/moves.rs`), so `g[i]` or the list of a key changes in
//! place. These tests compare the `off`, `tir`, and `typed` modes, at every step limit, on
//! each way to write such a change, on holders and parts that something else holds, on
//! reads of the place around the change, and on stops inside it, then on generated
//! programs. They count live allocations, and the bytes a loop of changes allocates.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::Rng;
use common::parts;
use rift::store::Workspace;
use rift::vm::Native;

fn build(src: &str) -> Workspace {
    let ws = common::build(&[("t.rift", src)]);
    let found: Vec<_> = common::diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{found:#?}\n{src}");
    ws
}

/// Runs `t.main` in the three modes with `max_steps`, checks that they agree and that
/// machine code leaves no allocation behind, and returns the outcome.
fn agree_at(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let entry = ws.lookup("t", "main").expect("the program has a main");
    let run = |mode| run_entry(ws, entry, Vec::new(), mode, max_steps).0;
    let off = run(Native::Off);
    for mode in [Native::Tir, Native::Typed] {
        assert_eq!(off, run(mode), "{mode:?} differs from off: {what}");
    }
    let before = counting::live();
    run(Native::Typed);
    assert_eq!(
        counting::live(),
        before,
        "limit {max_steps:?} leaks: {what}"
    );
    off
}

/// The outcome of `src`, which every mode has, also at each step limit it reaches.
fn agree(src: &str) -> Outcome {
    let ws = build(src);
    let out = agree_at(&ws, None, src);
    for limit in 1..=out.steps {
        agree_at(&ws, Some(limit), src);
    }
    out
}

/// A program whose `main` runs `body` over a list `g` of lists, a map `m` of lists, and a
/// record `s` that holds both.
fn program(body: &str) -> String {
    format!(
        "{}
function main() -> Unit
effects {{ io }}
{{
  var g = [[1, 2], [3, 4], [5, 6]]
  var m = map_set<I64, List<I64>>(map_empty<I64, List<I64>>(), 1, [8, 9])
  var s = S {{ xs: [1], rows: g, groups: map_empty<Text, List<I64>>(), n: 0 }}
  for i in list_range(0, 3) {{
    {body}
  }}
  print(show_all(g) + show_map(m))
  print(show_record(s))
}}
",
        parts::START
    )
}

/// Changes of the part at `i` or `k`, each written so that it is read once or twice.
const CHANGES: &[&str] = &[
    "g = list_set<List<I64>>(g, i, list_set<I64>(g[i], 1, g[i][1] + 10))",
    "g = list_set<List<I64>>(g, i, list_push<I64>(g[i], i))",
    "const row = g[i]
    if row[0] % 3 == 0 { g = list_set<List<I64>>(g, i, list_push<I64>(row, row[1])) }",
    "g = list_set<List<I64>>(g, i, grown(g[i], list_length<I64>(g[i])))",
    "m = map_set<I64, List<I64>>(m, i, list_push<I64>(map_get_or<I64, List<I64>>(m, i, []), i))",
    "const xs = map_get_or<I64, List<I64>>(m, 1, [])
    m = map_set<I64, List<I64>>(m, 1, list_push<I64>(xs, list_length<I64>(xs) + map_size<I64, List<I64>>(m)))",
    "match map_get<I64, List<I64>>(m, i) {
      Some(xs) => { m = map_set<I64, List<I64>>(m, i, list_push<I64>(xs, i)) }
      None => { m = map_set<I64, List<I64>>(m, i, [i]) }
    }",
    "m = put(m, i, 4)",
    "s = S { ..s, xs: list_push<I64>(s.xs, s.n), n: s.n + 1 }",
    "s = S { ..s, rows: list_set<List<I64>>(s.rows, i, list_push<I64>(s.rows[i], x_of(s.xs))) }",
    "s = S { ..s, groups: map_set<Text, List<I64>>(s.groups, \"a\" + text_of_int(i % 2), list_push<I64>(map_get_or<Text, List<I64>>(s.groups, \"a\" + text_of_int(i % 2), []), i)) }",
];

#[test]
fn each_way_to_change_a_part_agrees_at_every_step_limit() {
    for change in CHANGES {
        agree(&program(change));
        let twice = format!("if i < 5 {{ {change} }}\n    ").repeat(2);
        agree(&program(&twice));
    }
}

#[test]
fn a_holder_or_a_part_that_something_else_holds_keeps_its_values() {
    for change in CHANGES {
        for held in [
            "const a = g\n    const b = m\n    const c = s",
            "const a = g[i]\n    const b = map_get_or<I64, List<I64>>(m, i, [0])\n    const c = s.xs",
            "const a = s.rows\n    const b = map_get_or<I64, List<I64>>(m, 1, [0])\n    const c = s.groups",
        ] {
            let show = match held {
                h if h.contains("= s.xs") => "show(a) + show(b) + show(c)",
                h if h.contains("= s.rows") => {
                    "show_all(a) + show(b) + text_of_int(map_size<Text, List<I64>>(c))"
                }
                _ => "show_all(a) + show_map(b) + show_record(c)",
            };
            agree(&program(&format!(
                "{held}\n    {change}\n    print({show})"
            )));
        }
    }
}

#[test]
fn a_change_that_reads_its_place_or_another_reads_the_values_before_it() {
    for body in [
        // The place is read again after the copy that the change takes.
        "g = list_set<List<I64>>(g, i, list_push<I64>(g[i], x_of(g[i]) + x_of(g[2 - i])))",
        "g = list_set<List<I64>>(g, i, list_concat<I64>(g[i], g[i]))",
        "g = list_set<List<I64>>(g, i, longer(g[i], g[(i + 1) % 3]))",
        "m = map_set<I64, List<I64>>(m, 1, list_push<I64>(map_get_or<I64, List<I64>>(m, 1, []), list_length<I64>(map_get_or<I64, List<I64>>(m, 1, []))))",
        "m = map_set<I64, List<I64>>(m, i, list_push<I64>(map_get_or<I64, List<I64>>(m, i + 1, [3]), 1))",
        "g = list_set<List<I64>>(g, i, list_push<I64>(g[(i + 1) % 3], 1))",
        // Two changes that trade places.
        "const a = g[0]\n    const b = g[1]\n    g = list_set<List<I64>>(list_set<List<I64>>(g, 0, list_push<I64>(b, i)), 1, list_push<I64>(a, i))",
        // The holder is read between the change and the put.
        "const row = list_push<I64>(g[i], 5)\n    print(show_all(g))\n    g = list_set<List<I64>>(g, i, row)",
        "const xs = list_push<I64>(map_get_or<I64, List<I64>>(m, 1, []), 5)\n    print(show_map(m))\n    m = map_set<I64, List<I64>>(m, 1, xs)",
        // The holder of the put is not the one that was read.
        "const before = g\n    g = list_push<List<I64>>(g, [i])\n    g = list_set<List<I64>>(g, i, list_push<I64>(before[i], 5))\n    print(show_all(before))",
        // The copy is read after the put.
        "const row = g[i]\n    g = list_set<List<I64>>(g, i, list_push<I64>(row, 5))\n    print(show(row))",
        // The field is read on one side of a branch, which lowering moves out there.
        "const old = s.xs\n    s = S { ..s, xs: list_concat<I64>(old, if i > 0 { list_push<I64>(s.xs, i) } else { [] }) }",
        "s = S { ..s, xs: list_push<I64>(s.xs, i), rows: list_set<List<I64>>(s.rows, i, list_concat<I64>(s.rows[i], s.xs)) }",
        // The field is copied twice before its last read.
        "const a = s.xs\n    const b = s.xs\n    s = S { ..s, xs: list_concat<I64>(list_push<I64>(a, i), list_concat<I64>(list_push<I64>(b, 7), s.xs)) }",
        // A `return` between the read and the put.
        "const row = g[i]\n    if row[0] == 3 { return }\n    g = list_set<List<I64>>(g, i, list_push<I64>(row, 5))",
        // The parts of a part.
        "var cube = [g, g]\n    cube = list_set<List<List<I64>>>(cube, 1, list_set<List<I64>>(cube[1], i, list_set<I64>(cube[1][i], 0, cube[1][i][1] + cube[0][i][0])))\n    print(show_all(cube[0]) + show_all(cube[1]))",
    ] {
        agree(&program(body));
    }
}

#[test]
fn a_stop_around_a_change_is_the_same_and_drops_what_the_holder_has_left() {
    for (body, wanted) in [
        (
            "g = list_set<List<I64>>(g, i, list_set<I64>(g[i], i, 7))",
            "index 2",
        ),
        (
            "g = list_set<List<I64>>(g, i + 1, list_push<I64>(g[i + 1], 7))",
            "index 3",
        ),
        (
            "g = list_set<List<I64>>(g, i - 1, list_push<I64>(g[i - 1], 7))",
            "index -1",
        ),
        (
            "g = list_set<List<I64>>(g, i, list_push<I64>(g[i], 6 / (1 - i)))",
            "zero",
        ),
        (
            "m = map_set<I64, List<I64>>(m, i, list_set<I64>(map_get_or<I64, List<I64>>(m, i, [1]), i, 7))",
            "index 2",
        ),
        (
            "match map_get<I64, List<I64>>(m, 1) {
      Some(xs) => { m = map_set<I64, List<I64>>(m, 1, list_set<I64>(xs, i, 7)) }
      None => { }
    }",
            "index 2",
        ),
        (
            "s = S { ..s, rows: list_set<List<I64>>(s.rows, i, list_set<I64>(s.rows[i], i, 7)) }",
            "index 2",
        ),
    ] {
        for held in ["", "const a = g\n    const b = m\n    const c = s\n    "] {
            let out = agree(&program(&format!("{held}{body}")));
            let error = format!("{:?}", out.result);
            assert!(error.contains(wanted), "{error}\n{body}");
        }
    }
}

/// The bytes that `body`, run `n` times, allocates in machine code.
fn bytes(body: &str, n: u32) -> u64 {
    let src = program(body).replace("list_range(0, 3)", &format!("list_range(0, {n})"));
    let src = src.replace("print(show", "print(\"\" + text_of_int(3)) // ");
    let ws = build(&src);
    let entry = ws.lookup("t", "main").unwrap();
    let run = || run_entry(&ws, entry, Vec::new(), Native::Typed, None).0;
    run();
    let (out, bytes) = counting::allocated_by(run);
    assert!(out.result.is_ok(), "{out:?}");
    bytes
}

#[test]
fn a_loop_of_changes_copies_no_part() {
    for body in [
        "g = list_set<List<I64>>(g, 1, list_push<I64>(g[1], i))",
        "g = list_set<List<I64>>(g, 1, list_push<I64>(g[1], x_of(g[1])))",
        "g = list_set<List<I64>>(g, i % 3, grown(g[i % 3], i))",
        "const row = g[1]\n    if i % 7 > 0 { g = list_set<List<I64>>(g, 1, list_push<I64>(row, i)) }",
        "m = map_set<I64, List<I64>>(m, 1, list_push<I64>(map_get_or<I64, List<I64>>(m, 1, []), i))",
        "const xs = map_get_or<I64, List<I64>>(m, i % 2, [])\n    m = map_set<I64, List<I64>>(m, i % 2, list_push<I64>(xs, list_length<I64>(xs)))",
        "match map_get<I64, List<I64>>(m, 1) {
      Some(xs) => { m = map_set<I64, List<I64>>(m, 1, list_push<I64>(xs, i)) }
      None => { }
    }",
        "m = put(m, i % 2, i)",
        "s = S { ..s, rows: list_set<List<I64>>(s.rows, 1, list_push<I64>(s.rows[1], i)), n: s.n + 1 }",
        "s = S { ..s, groups: map_set<Text, List<I64>>(s.groups, \"a\", list_push<I64>(map_get_or<Text, List<I64>>(s.groups, \"a\", []), i)) }",
    ] {
        // A copy of the part in each pass makes the bytes grow with the square of `n`.
        let (few, many) = (bytes(body, 2_000), bytes(body, 8_000));
        assert!(many < few * 6, "{few} bytes, then {many}: {body}");
    }
}

#[test]
fn generated_changes_of_parts_agree_in_every_mode() {
    // `RIFT_MOVED_PARTS=N` runs `N` programs.
    let count = std::env::var("RIFT_MOVED_PARTS").map_or(1_500, |n| n.parse().unwrap());
    let mut rng = Rng(0x9a27_2026 ^ count);
    let mut ended = 0;
    for _ in 0..count {
        let main = parts::function(&mut rng, "main");
        let src = format!("{}{main}", parts::START);
        let ws = build(&src);
        let out = agree_at(&ws, None, &src);
        ended += out.result.is_ok() as u64;
        for _ in 0..6 {
            agree_at(&ws, Some(1 + rng.below(out.steps)), &src);
        }
    }
    // The other programs stop at an index outside a list.
    assert!((count / 4..count).contains(&ended), "{ended}");
}
