//! Machine code of a run after which the process ends gives nothing up at the end of the
//! program (`src/tir/ending.rs`, `Workspace::process_ends_with`). What the program does must
//! stay the same, and any other run must give up everything.
mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::{self, Outcome};
use rift::store::Workspace;
use rift::vm::Native;

const MACHINE_CODE: bool = cfg!(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
));

fn run(ws: &Workspace, mode: Native, limit: u64) -> Outcome {
    let entry = ws.lookup("t", "main").expect("the program has an entry");
    modes::run_entry(ws, entry, Vec::new(), mode, Some(limit)).0
}

fn workspace(source: &str, ends: bool) -> Workspace {
    let mut ws = modes::workspace(&[("t.rift", source)]);
    if ends {
        let entry = ws.lookup("t", "main").expect("the program has an entry");
        ws.process_ends_with(entry);
    }
    ws
}

/// The allocations that a run leaves behind.
fn left(ws: &Workspace) -> i64 {
    run(ws, Native::Typed, 1_000_000);
    let before = counting::live();
    run(ws, Native::Typed, 1_000_000);
    counting::live() - before
}

/// `main` calls `work` last, which holds a list, a map, and records at its end. `again` runs
/// in a loop, `job` in a task, and `twice` two times, so they give up what they hold.
const PROGRAM: &str = "module t

type Row = record {
  name: Text
  parts: List<Text>
}

function rows(n: I64) -> List<Row> {
  var out: List<Row> = []
  for i in list_range(0, n) {
    out = list_push(out, Row { name: \"r\" + text_of_int(i), parts: [text_of_int(i * 7), \"x\"] })
  }
  return out
}

function again(n: I64) -> I64 {
  const all = rows(n)
  return list_length(all)
}

function job(n: I64) -> I64 {
  const all = rows(n)
  return list_length(all)
}

function twice(n: I64) -> I64 {
  const all = rows(n)
  return list_length(all)
}

function work(bad: I64) -> Result<Text, Text> {
  const all = rows(6)
  const kept = all
  var names: Map<Text, List<Text>> = map_empty()
  for row in all { names = map_set(names, row.name, row.parts) }
  var total = 0
  for i in list_range(1, 4) { total += again(i) }
  total += wait(spawn job(3)) + twice(2) + twice(3)
  if total == bad { return Err(\"bad \" + kept[1].name) }
  const last = kept[if bad == 1 { 9 } else { 2 }]
  return Ok(last.name + text_of_int(total + map_size(names)))
}

function main() -> Unit effects { io } {
  const title = \"the \" + text_of_int(4)
  const answer = work(BAD)
  match answer {
    Ok(text) => print(title + text)
    Err(text) => print(title + text)
  }
}
";

fn programs() -> [String; 3] {
    ["0", "14", "1"].map(|bad| PROGRAM.replace("BAD", bad))
}

#[test]
fn a_run_that_ends_the_process_agrees_with_bytecode_at_every_step_limit() {
    for source in programs() {
        let ws = workspace(&source, true);
        let whole = run(&ws, Native::Off, 1_000_000);
        assert!(whole.steps < 5_000, "{} steps", whole.steps);
        for limit in 1..=whole.steps + 1 {
            assert_eq!(
                run(&ws, Native::Typed, limit),
                run(&ws, Native::Off, limit),
                "limit {limit}\n{source}"
            );
        }
        assert_eq!(run(&ws, Native::Typed, 1_000_000), whole);
    }
}

#[test]
fn only_a_run_that_ends_the_process_leaves_values_behind() {
    for source in &programs()[..2] {
        assert_eq!(left(&workspace(source, false)), 0, "{source}");
        let left = left(&workspace(source, true));
        // The rows of `work`, their texts and lists, and the map: not those of the
        // functions that run more than once, whose rows are some 90 allocations.
        let expected = if MACHINE_CODE { 20..=40 } else { 0..=0 };
        assert!(expected.contains(&left), "{left} left\n{source}");
    }
}

/// `rift run` reads only the part of the prelude that a program names.
#[test]
fn a_program_that_names_few_functions_of_the_prelude_leaves_its_values_behind_too() {
    let source = "module t

function main() -> Unit effects { io } {
  var kept: List<Text> = []
  for i in [1, 2, 3] { kept = list_push(kept, text_of_int(i)) }
  for text in kept { print(text) }
}
";
    let mut ws = Workspace::standalone_run("t".into(), source.into(), 1);
    assert_eq!(ws.error_count(), 0);
    assert!(ws.lookup("prelude", "list_length").is_none());
    ws.process_ends_with(ws.lookup("t", "main").unwrap());
    // The list and its three texts.
    assert_eq!(left(&ws), if MACHINE_CODE { 4 } else { 0 });
}

/// `held` is called last, and it also runs before: from a call, a task, or a function value.
#[test]
fn a_function_with_another_use_gives_up_what_it_holds() {
    for (other, expected) in [
        ("0", MACHINE_CODE),
        ("held(2)", false),
        ("wait(spawn held(2))", false),
        ("list_length(list_map([1, 2], held))", false),
    ] {
        let source = format!(
            "module t

function held(n: I64) -> I64 {{
  const kept = [text_of_int(n), text_of_int(n + 1)]
  var total = 0
  for text in kept {{ total += text_length(text) }}
  return total + list_length(kept)
}}

function main() -> Unit effects {{ io }} {{
  print(text_of_int({other}))
  print(text_of_int(held(3)))
}}
"
        );
        let left = left(&workspace(&source, true));
        assert_eq!(left > 0, expected, "{left} left\n{source}");
    }
}

/// The other end of a connection sees when its last handle goes.
#[test]
fn a_program_with_a_function_of_the_network_gives_up_everything() {
    let source = PROGRAM.replace("BAD", "0").replace(
        "function main() -> Unit effects { io } {",
        "function main() -> Unit effects { io, net } {
  match net_listen(\"127.0.0.1:0\") {
    Ok(listener) => net_close_listener(listener)
    Err(_) => {}
  }",
    );
    assert_eq!(left(&workspace(&source, true)), 0);
}
