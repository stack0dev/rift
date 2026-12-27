//! Machine code writes the numbers of a record inside a list where they are, when the list
//! and the record have one reference (`src/tir/elements.rs`). These tests compare the
//! `off`, `tir`, and `typed` modes, at every step limit, on lists and records that
//! something else holds, on each way to write an update, and on stops around it, then on
//! generated programs, and count live allocations.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::Rng;
use rift::store::Workspace;
use rift::vm::Native;
use std::fmt::Write as _;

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
    let ws = common::build(&[("t.rift", src)]);
    let found: Vec<_> = common::diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{found:#?}\n{src}");
    let out = agree_at(&ws, None, src);
    for limit in 1..=out.steps {
        agree_at(&ws, Some(limit), src);
    }
    out
}

/// A program that runs `body` for each `i` below 4 over the list `rows` of four records.
/// The names are made at run time, so each is counted.
fn program(body: &str) -> String {
    format!(
        "module t

type Row = record {{
  n: I64
  x: F64
  odd: Bool
  small: U8
  name: Text
  tags: List<I64>
}}

function row(i: I64) -> Row {{
  return Row {{ n: i, x: 0.5, odd: false, small: 250, name: \"row\" + text_of_int(i), tags: [i, 7] }}
}}

function show(rows: List<Row>) -> Text {{
  var out = \"\"
  for r in rows {{
    out = out + r.name + \"=\" + text_of_int(r.n) + \",\" + text_of_f64(r.x) + (if r.odd {{ \"o\" }} else {{ \"e\" }}) + text_of_int(int_of_u8(r.small)) + text_of_int(list_length<I64>(r.tags)) + \" \"
  }}
  return out
}}

function main() -> Unit
effects {{ io }}
{{
  var rows = [row(0), row(1), row(2), row(3)]
  var held: List<Row> = []
  var kept: List<Row> = []
  for i in list_range(0, 4) {{
    {body}
  }}
  print(show(rows))
  print(show(held))
  print(show(kept))
}}
"
    )
}

const UPDATE: &str = "rows = list_update<Row>(rows, i, fn(r: Row) -> Row { return Row { ..r, n: r.n + 10, x: r.x * 3.0, odd: !r.odd, small: r.small + 1 } })";
const SET: &str = "rows = list_set<Row>(rows, i, Row { ..rows[i], n: rows[i].n + 10, x: rows[i].x * 3.0, odd: !rows[i].odd, small: rows[i].small + 1 })";
const NAMED: &str = "const r = rows[i]
    rows = list_set<Row>(rows, i, Row { ..r, n: r.n + 10, x: r.x * 3.0, odd: !r.odd, small: r.small + 1 })";

const ALL: &str = "row0=10,1.5o2512 row1=11,1.5o2512 row2=12,1.5o2512 row3=13,1.5o2512 \n";

#[test]
fn each_way_to_update_the_numbers_of_an_element_agrees_at_every_step_limit() {
    for update in [UPDATE, SET, NAMED] {
        let out = agree(&program(update));
        assert_eq!(out.output, format!("{ALL}\n\n"));
    }
}

#[test]
fn a_list_or_a_record_that_something_else_holds_keeps_its_numbers() {
    for update in [UPDATE, SET, NAMED] {
        // Another name holds the list before each update.
        let out = agree(&program(&format!("held = rows\n    {update}")));
        assert!(out.output.starts_with(ALL), "{out:?}");
        assert!(
            out.output.contains("row2=12,1.5o2512 row3=3,0.5e2502"),
            "{out:?}"
        );
        // Another list holds the record.
        let push = "kept = list_push<Row>(kept, rows[i])";
        let before = agree(&program(&format!("{push}\n    {update}")));
        assert!(before.output.starts_with(ALL), "{before:?}");
        assert!(
            before
                .output
                .ends_with("\nrow0=0,0.5e2502 row1=1,0.5e2502 row2=2,0.5e2502 row3=3,0.5e2502 \n"),
            "{before:?}"
        );
        // Or gets it between two updates.
        agree(&program(&format!(
            "if i > 0 {{ {update} }}\n    {push}\n    if i > 0 {{ {update} }}"
        )));
        // One record at two indexes.
        let twice = format!("if i > 0 {{ rows = list_set<Row>(rows, i, rows[0]) }}\n    {update}");
        let out = agree(&program(&twice));
        assert!(
            out.output.starts_with("row0=10,1.5o2512 row0=20,4.5e2522 "),
            "{out:?}"
        );
    }
}

#[test]
fn an_element_read_before_and_after_its_update_has_the_numbers_of_its_time() {
    let sum = "kept = list_push<Row>(kept, Row { ..a, n: a.n * 100 + rows[i].n })";
    for update in [UPDATE, SET] {
        agree(&program(&format!(
            "const a = rows[i]\n    {update}\n    {sum}"
        )));
        agree(&program(&format!(
            "const a = rows[i]\n    const n = a.n\n    {update}\n    print(a.name + text_of_int(n + rows[i].n))"
        )));
        agree(&program(&format!(
            "for a in rows {{ {update}\n print(a.name + text_of_int(a.n) + text_of_int(rows[i].n)) }}"
        )));
    }
    // The update reads the list it changes, and another element.
    agree(&program(
        "const all = rows
    rows = list_update<Row>(rows, i, fn(r: Row) -> Row { return Row { ..r, n: r.n + all[3 - i].n } })",
    ));
    agree(&program(
        "rows = list_set<Row>(rows, i, Row { ..rows[3 - i], n: rows[i].n + 5 })",
    ));
    // Fields that are not numbers, alone and beside numbers.
    agree(&program(
        "rows = list_update<Row>(rows, i, fn(r: Row) -> Row { return Row { ..r, n: r.n + 1, name: r.name + \"!\" } })",
    ));
    agree(&program(
        "rows = list_update<Row>(rows, i, fn(r: Row) -> Row { return Row { ..r, tags: list_push<I64>(r.tags, r.n) } })",
    ));
}

#[test]
fn callbacks_with_branches_and_functions_that_own_the_list_agree() {
    agree(&program(
        "rows = list_update<Row>(rows, i, fn(r: Row) -> Row {
      if r.n % 2 == 0 { return r }
      return Row { ..r, n: r.n * 3 }
    })",
    ));
    agree(&program(
        "rows = list_update<Row>(rows, i, fn(r: Row) -> Row {
      var n = r.n
      for t in r.tags { n = n + t }
      return Row { ..r, n: n, odd: n > 9 }
    })",
    ));
    let src = "module t

type P = record {
  x: F64
  n: I64
}

function moved(ps: List<P>, i: I64) -> List<P> {
  return list_update<P>(ps, i, fn(p: P) -> P { return P { ..p, x: p.x + 1.0, n: p.n + i } })
}

function main() -> Unit
effects { io }
{
  var ps = [P { x: 0.5, n: 1 }, P { x: 1.5, n: 2 }]
  const first = ps
  for i in list_range(0, 6) { ps = moved(ps, i % 2) }
  for p in ps { print(text_of_f64(p.x) + \" \" + text_of_int(p.n)) }
  for p in first { print(text_of_f64(p.x) + \" \" + text_of_int(p.n)) }
}
";
    assert_eq!(agree(src).output, "3.5 1\n4.5 5\n0.5 1\n1.5 2\n");
}

#[test]
fn an_index_outside_the_list_and_an_error_in_the_update_stop_at_the_same_place() {
    for (body, wanted) in [
        (UPDATE.replace("(rows, i,", "(rows, i * 2,"), "index"),
        (UPDATE.replace("(rows, i,", "(rows, i - 1,"), "index"),
        (SET.replace("rows[i]", "rows[i * 2]"), "index"),
        (UPDATE.replace("r.n + 10", "r.n / (2 - i)"), "zero"),
        // The last field in order overflows in the second pass over the same record.
        (
            UPDATE
                .replace("(rows, i,", "(rows, i / 2,")
                .replace("+ 1 ", "+ 3 "),
            "overflow",
        ),
    ] {
        for held in [
            "",
            "held = rows\n    ",
            "kept = list_push<Row>(kept, rows[0])\n    ",
        ] {
            let out = agree(&program(&format!("{held}{body}")));
            let error = format!("{:?}", out.result);
            assert!(error.contains(wanted), "{error}\n{body}");
        }
    }
}

#[test]
fn a_field_of_a_nominal_type_over_a_number_agrees() {
    let src = "module t

type Meters = nominal I64

type P = record {
  at: Meters
  n: I64
}

function main() -> Unit
effects { io }
{
  var ps = [P { at: Meters(4), n: 1 }, P { at: Meters(5), n: 2 }]
  for i in list_range(0, 5) {
    ps = list_update<P>(ps, i % 2, fn(p: P) -> P { return P { ..p, at: Meters(p.at.value + 2), n: p.n + 1 } })
    ps = list_update<P>(ps, 0, fn(p: P) -> P { return P { ..p, n: p.n + p.at.value } })
  }
  for p in ps { print(text_of_int(p.at.value) + \" \" + text_of_int(p.n)) }
}
";
    agree(src);
}

/// A generated body of the loop: updates of elements in each way, beside instructions
/// that give the list or a record another holder, or take one away.
fn body(rng: &mut Rng) -> String {
    let mut out = String::new();
    for k in 0..2 + rng.below(5) {
        let at = ["i", "0", "3 - i", "(i + 1) % 4", "i * i % 4"][rng.below(5) as usize];
        let read = match rng.below(4) {
            0 => ["i", "3 - i", "(i + 2) % 4"][rng.below(3) as usize],
            _ => at,
        };
        let n = ["r.n + 1", "r.n * 2 - i", "r.n + int_of_u8(r.small)"][rng.below(3) as usize];
        let rest = [
            "",
            ", x: r.x + 0.25",
            ", odd: r.n > 5",
            ", small: r.small / 2",
            ", name: r.name + \".\"",
        ][rng.below(5) as usize];
        let line = match rng.below(9) {
            0..=2 => format!(
                "rows = list_update<Row>(rows, {at}, fn(r: Row) -> Row {{ return Row {{ ..r, n: {n}{rest} }} }})"
            ),
            3 => format!(
                "const e{k} = rows[{read}]\n    rows = list_set<Row>(rows, {at}, Row {{ ..e{k}, n: {n}{rest} }})"
            )
            .replace("r.", &format!("e{k}.")),
            4 => "held = rows".into(),
            5 => "held = []".into(),
            6 => format!("kept = list_push<Row>(kept, rows[{at}])"),
            7 => format!("rows = list_set<Row>(rows, {at}, rows[i])"),
            _ => format!("if rows[{at}].n % 3 == 0 {{ kept = [] }}"),
        };
        let _ = writeln!(out, "    {line}");
    }
    out
}

#[test]
fn generated_loops_of_updates_agree_in_every_mode() {
    let mut rng = Rng(0xe1e_2026);
    for _ in 0..150 {
        let src = program(&body(&mut rng));
        let ws = common::build(&[("t.rift", &src)]);
        let found = common::diags_of(&ws);
        assert!(
            found.iter().all(|d| rift::diag::is_lint(d.code)),
            "{found:#?}\n{src}"
        );
        let out = agree_at(&ws, None, &src);
        for _ in 0..12 {
            agree_at(&ws, Some(1 + rng.below(out.steps)), &src);
        }
    }
}
