//! List checks before the loop (plan 103): machine code tests the kind and the one
//! reference of a list once on the way into a loop whose body starts with an instruction
//! that needs them, calls the runtime there to copy a shared list or to give the empty
//! list an allocation, keeps the address of the elements and the length in registers
//! across the loop, and counts the steps of a block together when only a stop can
//! come between them (`src/native/facts.rs`, `regs.rs`, `typed.rs`). Each
//! program here is built to show a
//! difference if one of those were done where it must not be: the list has another
//! holder before the loop or gets one inside it, the loop makes no pass, the instruction
//! is under an `if` or after a `break`, an index is outside the list in the first, a
//! middle, or the last pass, a push moves the list, a generic function reaches the loop
//! with a list of another kind, or the run stops at a step limit. Each runs in the
//! `off`, `tir`, and `typed` modes, and the three runs must print the same output, end
//! the same way with the same message and frames, and count the same steps, also at
//! every step limit from 1 to the steps of the whole run. Live allocations are counted
//! around runs at every step limit. A debug build of this file runs the checks that
//! machine code calls: `rt_check_list` tests the kind, the count, and the index at every
//! instruction, whether or not its inline test was left out, and `rt_check_kept` tests
//! the registers that hold a list's elements and length.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::{self, Outcome};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::Native;

/// The step limit of a run that names none, so a program that does not end fails in
/// seconds. No program here that ends counts as many steps.
const STEP_CAP: u64 = 3_000_000;

/// Runs `t.name` with `args` in the three modes and checks that the runs agree. On a
/// platform with machine code, checks that the `typed` run ran it. A run without a step
/// limit gets `STEP_CAP`.
fn agree(ws: &Workspace, name: &str, args: &[Value], max_steps: Option<u64>) -> Outcome {
    let max_steps = Some(max_steps.unwrap_or(STEP_CAP));
    let entry = ws.lookup("t", name).expect("the program defines the entry");
    let what = format!("t.{name}({args:?}) at {max_steps:?}");
    let (off, _) = modes::run_entry(ws, entry, args.to_vec(), Native::Off, max_steps);
    let (tir, _) = modes::run_entry(ws, entry, args.to_vec(), Native::Tir, max_steps);
    let (typed, stats) = modes::run_entry(ws, entry, args.to_vec(), Native::Typed, max_steps);
    assert_eq!(off, typed, "`off` and `typed` differ: {what}");
    assert_eq!(tir, typed, "`tir` and `typed` differ: {what}");
    if cfg!(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    )) {
        let ran = stats.machine_entries + stats.owned_machine_entries;
        assert!(ran > 0, "no machine code ran: {what}");
    }
    typed
}

/// Runs `t.name` with `args` in `mode` twice, then twice more, and checks that the live
/// allocations after the first two runs are those after the last two.
fn no_leak(ws: &Workspace, name: &str, args: &[Value], mode: Native, max_steps: u64) {
    let entry = ws.lookup("t", name).unwrap();
    let run = || {
        modes::run_entry(ws, entry, args.to_vec(), mode, Some(max_steps));
    };
    run();
    run();
    let before = counting::live();
    run();
    run();
    assert_eq!(
        counting::live(),
        before,
        "t.{name}({args:?}) in {mode:?} with limit {max_steps} leaks or frees twice"
    );
}

/// Checks `t.name` with `args`: the whole run agrees in the three modes and ends as
/// `ends_well` says, every step limit from 1 to one past its steps agrees, and no run in
/// the `typed` or `tir` mode, whole or stopped at any limit, changes the count of live
/// allocations.
fn check(ws: &Workspace, name: &str, args: &[Value], ends_well: bool) -> Outcome {
    let whole = agree(ws, name, args, None);
    assert_eq!(
        whole.result.is_ok(),
        ends_well,
        "t.{name}({args:?}): {:?}",
        whole.result
    );
    assert!(
        whole.steps < 5_000,
        "t.{name}({args:?}) counts {} steps: too many to stop at each",
        whole.steps
    );
    for limit in 1..=whole.steps + 1 {
        let o = agree(ws, name, args, Some(limit));
        if limit > whole.steps {
            assert_eq!(o, whole, "t.{name}({args:?}) at {limit}");
        }
        no_leak(ws, name, args, Native::Typed, limit);
    }
    for limit in [1, whole.steps / 2, whole.steps, STEP_CAP] {
        no_leak(ws, name, args, Native::Tir, limit.max(1));
    }
    whole
}

/// `check` of a run that ends well: the text it returns.
fn text(ws: &Workspace, name: &str, args: &[i64]) -> String {
    let args: Vec<Value> = args.iter().map(|&n| Value::Int(n)).collect();
    let shown = check(ws, name, &args, true).result.unwrap();
    let inner = shown
        .strip_prefix("Text(\"")
        .and_then(|s| s.strip_suffix("\")"));
    inner.expect("the program returns a text").to_string()
}

/// `check` of a run that stops: its message.
fn stops(ws: &Workspace, name: &str, args: &[i64]) -> String {
    let args: Vec<Value> = args.iter().map(|&n| Value::Int(n)).collect();
    let o = check(ws, name, &args, false);
    modes::message(&o).to_string()
}

fn workspace(body: &str) -> Workspace {
    modes::workspace(&[("t.rift", &modes::program(body))])
}

/// What the programs print lists with.
const SHOW: &str = "type P = record {
  n: I64
  name: Text
}

function p(n: I64) -> P {
  return P { n: n, name: text_of_int(n) }
}

function ints(xs: List<I64>) -> Text {
  var out = \"[\"
  for x in xs {
    out = out + text_of_int(x) + \" \"
  }
  return out + \"]\"
}

function f64s(xs: List<F64>) -> Text {
  var out = \"[\"
  for x in xs {
    out = out + text_of_f64(x) + \" \"
  }
  return out + \"]\"
}

function bools(xs: List<Bool>) -> Text {
  var out = \"[\"
  for x in xs {
    if x {
      out = out + \"1\"
    } else {
      out = out + \"0\"
    }
  }
  return out + \"]\"
}

function texts(xs: List<Text>) -> Text {
  return \"[\" + text_join(xs, \" \") + \"]\"
}

function ps(xs: List<P>) -> Text {
  var out = \"[\"
  for q in xs {
    out = out + text_of_int(q.n) + \":\" + q.name + \" \"
  }
  return out + \"]\"
}

";

/// A loop of `start` to `n` that sets element `i` of a list of four elements of `kind`
/// to `value`: `alone` with the list held by the loop only, and `held` with another name
/// holding it from before the loop, so that the way into the loop copies it. `shown`
/// names the function of `SHOW` that prints such a list.
fn set_loops(kind: &str, list: &str, value: &str, shown: &str) -> String {
    format!(
        "function alone(start: I64, n: I64) -> Text {{
  var xs: List<{kind}> = {list}
  var i = start
  while i < n {{
    xs = list_set<{kind}>(xs, i, {value})
    i = i + 1
  }}
  return {shown}(xs)
}}

function held(start: I64, n: I64) -> Text {{
  var xs: List<{kind}> = {list}
  const kept = xs
  var i = start
  while i < n {{
    xs = list_set<{kind}>(xs, i, {value})
    i = i + 1
  }}
  return {shown}(xs) + \"|\" + {shown}(kept)
}}
"
    )
}

/// The element kinds: the type, a list of four, the value a pass stores, the function
/// that prints the list, the list after four passes, and the list before any.
const KINDS: [(&str, &str, &str, &str, &str, &str); 4] = [
    (
        "I64",
        "[1, 2, 3, 4]",
        "7",
        "ints",
        "[7 7 7 7 ]",
        "[1 2 3 4 ]",
    ),
    (
        "F64",
        "[1.5, 2.5, 3.5, 4.5]",
        "0.25",
        "f64s",
        "[0.25 0.25 0.25 0.25 ]",
        "[1.5 2.5 3.5 4.5 ]",
    ),
    (
        "Bool",
        "[false, false, true, false]",
        "true",
        "bools",
        "[1111]",
        "[0010]",
    ),
    (
        "Text",
        "[\"a\", \"b\", \"c\", \"d\"]",
        "\"z\"",
        "texts",
        "[z z z z]",
        "[a b c d]",
    ),
];

#[test]
fn a_list_held_by_another_name_before_a_loop_of_sets_is_copied_once_for_each_kind() {
    for (kind, list, value, shown, after, before) in KINDS {
        let ws = workspace(&format!("{SHOW}{}", set_loops(kind, list, value, shown)));
        assert_eq!(text(&ws, "alone", &[0, 4]), after, "{kind}");
        // The holder keeps the list as it was, whatever the loop wrote.
        let both = text(&ws, "held", &[0, 4]);
        assert_eq!(both, format!("{after}|{before}"), "{kind}");
        // No pass: nothing is written, and both names show the same list.
        assert_eq!(text(&ws, "alone", &[0, 0]), before, "{kind}");
        assert_eq!(
            text(&ws, "held", &[4, 4]),
            format!("{before}|{before}"),
            "{kind}"
        );
        // Some passes.
        for n in 1..4 {
            let got = text(&ws, "held", &[0, n]);
            assert!(got.ends_with(&format!("|{before}")), "{kind} {n}: {got}");
            assert_ne!(got, format!("{before}|{before}"), "{kind} {n}");
        }
    }
}

#[test]
fn an_index_outside_the_list_stops_the_loop_in_the_first_a_middle_and_the_last_pass() {
    for (kind, list, value, shown, _, _) in KINDS {
        let ws = workspace(&format!("{SHOW}{}", set_loops(kind, list, value, shown)));
        for name in ["alone", "held"] {
            // The first pass, a middle pass of six, and the last of five.
            for (start, n) in [(4, 6), (9, 10), (0, 6), (0, 5), (-1, 3)] {
                let message = stops(&ws, name, &[start, n]);
                assert!(
                    message.contains("is outside the list"),
                    "{kind} {name}: {message}"
                );
            }
        }
    }
}

/// Loops whose list instruction the way in must not make ready, or must make ready
/// only in part. In `inside` another name takes the list in pass `at`, so a later pass
/// must copy it: the one reference is not a fact of the loop. In `each` every pass
/// pushes the list to a list of lists, in a loop of one block that calls nothing, so
/// every pass after the first must copy. In `under` the set is
/// under an `if`, and in `leaves` a `break` comes before it, so a run can go round with
/// no set. In `none` the loop makes no pass over a list of 20,000 elements that another
/// name holds, and in `one` it makes one.
const NOT_READY: &str = "function inside(at: I64) -> Text {
  var xs = [1, 2, 3, 4]
  var kept: List<I64> = []
  var i = 0
  while i < 4 {
    xs = list_set<I64>(xs, i, 10 + i)
    if i == at {
      kept = xs
    }
    i = i + 1
  }
  return ints(xs) + \"|\" + ints(kept)
}

function each(v: I64) -> Text {
  var xs = [1, 2, 3, 4]
  var olds: List<List<I64>> = []
  var i = 0
  while i < 3 {
    xs = list_set<I64>(xs, i, v)
    olds = list_push<List<I64>>(olds, xs)
    i = i + 1
  }
  var out = ints(xs)
  for old in olds {
    out = out + ints(old)
  }
  return out
}

function under(from: I64) -> Text {
  var xs = [1, 2, 3, 4]
  const kept = xs
  var i = 0
  while i < 4 {
    if i >= from {
      xs = list_set<I64>(xs, i, 10 + i)
    }
    i = i + 1
  }
  return ints(xs) + \"|\" + ints(kept)
}

function leaves(stop: I64) -> Text {
  var xs = [1, 2, 3, 4]
  const kept = xs
  var i = 0
  while i < 4 {
    if i == stop {
      break
    }
    xs = list_set<I64>(xs, i, 10 + i)
    i = i + 1
  }
  return ints(xs) + \"|\" + ints(kept)
}

function passes(n: I64) -> I64 {
  var xs = list_range(0, 20000)
  const kept = xs
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, 7)
    i = i + 1
  }
  return xs[0] + kept[0] + list_length<I64>(xs)
}
";

#[test]
fn a_list_that_another_name_takes_inside_the_loop_is_copied_by_the_pass_after() {
    let ws = workspace(&format!("{SHOW}{NOT_READY}"));
    assert_eq!(text(&ws, "inside", &[9]), "[10 11 12 13 ]|[]");
    assert_eq!(text(&ws, "inside", &[0]), "[10 11 12 13 ]|[10 2 3 4 ]");
    assert_eq!(text(&ws, "inside", &[2]), "[10 11 12 13 ]|[10 11 12 4 ]");
    assert_eq!(text(&ws, "inside", &[3]), "[10 11 12 13 ]|[10 11 12 13 ]");
    assert_eq!(
        text(&ws, "each", &[9]),
        "[9 9 9 4 ][9 2 3 4 ][9 9 3 4 ][9 9 9 4 ]"
    );
}

#[test]
fn a_set_under_an_if_or_after_a_break_copies_a_held_list_only_when_it_runs() {
    let ws = workspace(&format!("{SHOW}{NOT_READY}"));
    assert_eq!(text(&ws, "under", &[0]), "[10 11 12 13 ]|[1 2 3 4 ]");
    assert_eq!(text(&ws, "under", &[2]), "[1 2 12 13 ]|[1 2 3 4 ]");
    assert_eq!(text(&ws, "under", &[4]), "[1 2 3 4 ]|[1 2 3 4 ]");
    assert_eq!(text(&ws, "leaves", &[0]), "[1 2 3 4 ]|[1 2 3 4 ]");
    assert_eq!(text(&ws, "leaves", &[2]), "[10 11 3 4 ]|[1 2 3 4 ]");
    assert_eq!(text(&ws, "leaves", &[9]), "[10 11 12 13 ]|[1 2 3 4 ]");
}

#[test]
fn a_loop_that_makes_no_pass_copies_no_list() {
    let ws = workspace(&format!("{SHOW}{NOT_READY}"));
    let entry = ws.lookup("t", "passes").unwrap();
    // The bytes a run allocates in the `typed` mode, after a first run that builds the
    // code.
    let bytes = |n: i64| {
        let run = || modes::run_entry(&ws, entry, vec![Value::Int(n)], Native::Typed, None);
        let (first, _) = run();
        let sum = if n > 0 { 7 } else { 0 } + 20000;
        assert_eq!(first.result, Ok(format!("Int({sum})")));
        counting::allocated_by(run).1
    };
    let (none, one, many) = (bytes(0), bytes(1), bytes(50));
    // The list is 160,000 bytes. One pass copies it once, and so do fifty.
    assert!(none + 150_000 < one, "no pass {none}, one pass {one}");
    assert!(one.abs_diff(many) < 10_000, "one pass {one}, fifty {many}");
}

/// Loops of pushes: onto the empty list, onto a list with elements, and onto a list that
/// another name holds; forty pushes grow each list several times, which moves it. `read`
/// reads the element it pushed in the same pass, so a pass after the list moved reads
/// the new allocation. `texts_of` pushes owned values.
const PUSHES: &str = "function onto_empty(n: I64) -> Text {
  var xs: List<I64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i)
    i = i + 1
  }
  return ints(xs)
}

function onto_held(n: I64) -> Text {
  var xs = [5, 6]
  const kept = xs
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i)
    i = i + 1
  }
  return ints(xs) + \"|\" + ints(kept)
}

function read(n: I64) -> Text {
  var xs = [5]
  var t = 0
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i + 1)
    t = t + xs[i] * xs[i + 1]
    xs = list_set<I64>(xs, i, t)
    i = i + 1
  }
  return text_of_int(t) + ints(xs)
}

function flags(n: I64) -> Text {
  var xs: List<Bool> = []
  var i = 0
  while i < n {
    xs = list_push<Bool>(xs, true)
    i = i + 1
  }
  return bools(xs)
}

function texts_of(n: I64) -> Text {
  var xs: List<Text> = []
  var i = 0
  while i < n {
    xs = list_push<Text>(xs, \"w\")
    i = i + 1
  }
  return texts(xs)
}
";

#[test]
fn a_loop_of_pushes_grows_an_empty_a_held_and_a_read_list() {
    let ws = workspace(&format!("{SHOW}{PUSHES}"));
    assert_eq!(text(&ws, "onto_empty", &[0]), "[]");
    assert_eq!(text(&ws, "onto_empty", &[1]), "[0 ]");
    assert_eq!(text(&ws, "onto_empty", &[6]), "[0 1 2 3 4 5 ]");
    let forty = text(&ws, "onto_empty", &[40]);
    assert!(forty.ends_with(" 38 39 ]"), "{forty}");
    assert_eq!(text(&ws, "onto_held", &[0]), "[5 6 ]|[5 6 ]");
    assert_eq!(text(&ws, "onto_held", &[3]), "[5 6 0 1 2 ]|[5 6 ]");
    let forty = text(&ws, "onto_held", &[40]);
    assert!(forty.ends_with("38 39 ]|[5 6 ]"), "{forty}");
    assert_eq!(text(&ws, "read", &[3]), "13[5 7 13 3 ]");
    let twelve = text(&ws, "read", &[12]);
    assert!(twelve.ends_with(" 12 ]"), "{twelve}");
    assert_eq!(text(&ws, "flags", &[9]), "[111111111]");
    assert_eq!(text(&ws, "texts_of", &[0]), "[]");
    assert_eq!(text(&ws, "texts_of", &[7]), "[w w w w w w w]");
}

/// Loops that push to a list whose length a register holds, and read the length and the
/// elements in the same pass. `twice` pushes two times in a pass, under an `if` too.
/// `nested` pushes in an inner loop and around it, and reads the last element in the
/// outer loop. `tested` pushes in the condition of the loop, where no register is
/// written. `growing` runs while the list is short, by its length. `other` replaces the
/// list in the middle of the loop. `words` pushes texts and `raw` bytes. `kept` gives
/// the list another holder in some passes. `swapped` trades its numbers in each pass, so
/// the jump back moves them, and its condition has a step.
const LENGTHS: &str = "function swapped(n: I64) -> Text {
  const xs = list_range(0, n)
  var a = 1
  var b = 2
  var c = 3
  var i = 0
  while i < list_length<I64>(xs) {
    const t = a
    a = b
    b = c
    c = t + i
    i = i + 1
  }
  return text_of_int(a) + \" \" + text_of_int(b) + \" \" + text_of_int(c)
}

function twice(n: I64) -> Text {
  var xs: List<I64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i)
    if i % 3 == 1 {
      xs = list_push<I64>(xs, xs[list_length<I64>(xs) - 1] * 10)
    }
    xs = list_push<I64>(xs, list_length<I64>(xs))
    i = i + 1
  }
  return ints(xs)
}

function nested(n: I64) -> Text {
  var xs = [1]
  var i = 0
  var last = 0
  while i < n {
    var j = 0
    while j < i {
      xs = list_push<I64>(xs, j + last)
      j = j + 1
    }
    last = xs[list_length<I64>(xs) - 1]
    xs = list_push<I64>(xs, 0 - last)
    i = i + 1
  }
  return ints(xs)
}

function tested(n: I64) -> Text {
  var xs: List<I64> = []
  var i = 0
  while list_length<I64>(list_push<I64>(xs, i)) < n {
    xs = list_push<I64>(xs, i * i)
    i = i + 1
  }
  return ints(xs)
}

function growing(n: I64) -> Text {
  var xs = [2, 3]
  while list_length<I64>(xs) < n {
    const at = list_length<I64>(xs)
    if at % 4 == 3 {
      xs = list_push<I64>(xs, 0)
      continue
    }
    xs = list_push<I64>(xs, xs[at - 1] + xs[at - 2])
    if xs[at] > 500 { break }
  }
  return ints(xs)
}

function other(n: I64) -> Text {
  var xs: List<I64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i)
    if i == 5 {
      xs = [7, 7, 7]
    }
    xs = list_push<I64>(xs, list_length<I64>(xs))
    i = i + 1
  }
  return ints(xs)
}

function words(n: I64) -> Text {
  var xs: List<Text> = []
  var i = 0
  while i < n {
    xs = list_push<Text>(xs, \"w\" + text_of_int(i))
    xs = list_push<Text>(xs, xs[list_length<Text>(xs) - 1])
    i = i + 1
  }
  return texts(xs)
}

function raw(n: I64) -> Text {
  var xs = bytes_empty()
  var total = 0
  var i = 0
  while i < n {
    xs = bytes_push(xs, u8_wrap(i * 77))
    xs = bytes_push(xs, u8_wrap(bytes_length(xs)))
    total = total * 3 % 1009 + int_of_u8(xs[bytes_length(xs) - 1]) + int_of_u8(xs[i])
    i = i + 1
  }
  return text_of_int(total) + \" \" + text_of_int(bytes_length(xs))
}

function kept(n: I64) -> Text {
  var xs: List<I64> = []
  var held: List<I64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i)
    if i % 4 == 2 {
      held = xs
    }
    i = i + 1
  }
  return ints(xs) + ints(held)
}
";

#[test]
fn a_loop_that_pushes_and_reads_the_length_of_the_list_agrees_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{LENGTHS}"));
    for name in [
        "swapped", "twice", "nested", "tested", "growing", "other", "words", "raw", "kept",
    ] {
        for n in [0, 1, 2, 5, 11] {
            text(&ws, name, &[n]);
        }
    }
    // A task takes its steps in chunks, so in a long run a chunk ends at each `Step` of
    // a group, and the run goes on from there. Lengths beside each other put the end of
    // a chunk at another `Step`.
    for name in ["swapped", "twice", "nested", "growing", "raw", "kept"] {
        for n in 0..9 {
            let n = if name == "nested" { 170 + n } else { 9000 + n };
            agree(&ws, name, &[Value::Int(n)], None);
        }
    }
    assert_eq!(text(&ws, "twice", &[3]), "[0 1 1 10 4 2 6 ]");
    assert_eq!(text(&ws, "nested", &[3]), "[1 -1 1 -1 1 2 -2 ]");
    assert_eq!(text(&ws, "tested", &[4]), "[0 1 4 ]");
    assert_eq!(text(&ws, "growing", &[7]), "[2 3 5 0 5 5 10 ]");
    assert_eq!(text(&ws, "other", &[7]).matches("7 7 7 3 6 5 ").count(), 1);
}

/// Loops in loops on one list. `sieve` is `bench/lang/rift/sieve.rift` with a limit and
/// with another name that holds the list from before the outer loop when `share` is 1:
/// the outer loop reads the list that both names hold, and the way into the first inner
/// loop copies it, so the outer loop reads another allocation from then on. `both`
/// writes the list in the outer loop and in the inner one. `rows` sets two elements in
/// one pass and counts three steps in it.
const NESTED: &str = "function sieve(n: I64, share: I64) -> Text {
  var composite: List<Bool> = []
  var i = 0
  while i <= n {
    composite = list_push<Bool>(composite, false)
    i = i + 1
  }
  var kept: List<Bool> = []
  if share == 1 {
    kept = composite
  }
  var count = 0
  var p = 2
  while p <= n {
    if !composite[p] {
      count = count + 1
      var m = p * p
      while m <= n {
        composite = list_set<Bool>(composite, m, true)
        m = m + p
      }
    }
    p = p + 1
  }
  return text_of_int(count) + bools(composite) + \"|\" + bools(kept)
}

function both(n: I64, m: I64) -> Text {
  var xs = [0, 0, 0, 0, 0, 0]
  const kept = xs
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, 100)
    var j = i
    while j < m {
      xs = list_set<I64>(xs, j, xs[j] + 1)
      j = j + 1
    }
    i = i + 1
  }
  return ints(xs) + \"|\" + ints(kept)
}

function rows(n: I64) -> Text {
  var xs = [0, 0, 0, 0]
  const kept = xs
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, 1)
    xs = list_set<I64>(xs, i, xs[i] + i)
    i = i + 1
  }
  return ints(xs) + \"|\" + ints(kept)
}
";

#[test]
fn loops_in_loops_on_one_list_read_and_write_the_list_the_slot_holds() {
    let ws = workspace(&format!("{SHOW}{NESTED}"));
    // What `sieve` marks up to 30: every number with a divisor from 2 below it.
    let marks: String = (0..=30)
        .map(|n| match (2..n).any(|d| n % d == 0) {
            true => '1',
            false => '0',
        })
        .collect();
    assert_eq!(text(&ws, "sieve", &[30, 0]), format!("10[{marks}]|[]"));
    // The other name keeps the list of `false` that the pushes made.
    let kept = "0".repeat(31);
    assert_eq!(
        text(&ws, "sieve", &[30, 1]),
        format!("10[{marks}]|[{kept}]")
    );
    assert_eq!(text(&ws, "sieve", &[1, 1]), "0[00]|[00]");
    assert_eq!(text(&ws, "sieve", &[3, 1]), "2[0000]|[0000]");
    assert_eq!(text(&ws, "both", &[0, 0]), "[0 0 0 0 0 0 ]|[0 0 0 0 0 0 ]");
    assert_eq!(
        text(&ws, "both", &[3, 4]),
        "[101 101 101 3 0 0 ]|[0 0 0 0 0 0 ]"
    );
    let message = stops(&ws, "both", &[3, 7]);
    assert!(message.contains("is outside the list"), "{message}");
    assert_eq!(text(&ws, "rows", &[4]), "[1 2 3 4 ]|[0 0 0 0 ]");
    let message = stops(&ws, "rows", &[5]);
    assert!(message.contains("is outside the list"), "{message}");
}

/// The empty list in a loop of sets and in a loop of reads, each of which stops in its
/// first pass, and a list of records that `list_update` changes, alone and held.
const EMPTY_AND_RECORDS: &str = "function set_empty(n: I64) -> Text {
  var xs: List<I64> = []
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, 1)
    i = i + 1
  }
  return ints(xs)
}

function read_empty(n: I64) -> Text {
  const xs: List<F64> = []
  var t = 0.0
  var i = 0
  while i < n {
    t = t + xs[i]
    i = i + 1
  }
  return text_of_f64(t)
}

function update(n: I64, share: I64) -> Text {
  var xs = [p(1), p(2), p(3)]
  var kept: List<P> = []
  if share == 1 {
    kept = xs
  }
  var i = 0
  while i < n {
    xs = list_update<P>(xs, i, fn(q: P) -> P { return P { ..q, n: q.n + 10 } })
    i = i + 1
  }
  return ps(xs) + \"|\" + ps(kept)
}
";

#[test]
fn the_empty_list_stops_a_loop_of_sets_and_reads_and_a_loop_updates_records() {
    let ws = workspace(&format!("{SHOW}{EMPTY_AND_RECORDS}"));
    assert_eq!(text(&ws, "set_empty", &[0]), "[]");
    let message = stops(&ws, "set_empty", &[2]);
    assert!(message.contains("is outside the list"), "{message}");
    assert_eq!(text(&ws, "read_empty", &[0]), "0.0");
    let message = stops(&ws, "read_empty", &[2]);
    assert!(message.contains("is outside the list"), "{message}");
    assert_eq!(text(&ws, "update", &[3, 0]), "[11:1 12:2 13:3 ]|[]");
    assert_eq!(
        text(&ws, "update", &[2, 1]),
        "[11:1 12:2 3:3 ]|[1:1 2:2 3:3 ]"
    );
    assert_eq!(
        text(&ws, "update", &[0, 1]),
        "[1:1 2:2 3:3 ]|[1:1 2:2 3:3 ]"
    );
    let message = stops(&ws, "update", &[4, 1]);
    assert!(message.contains("is outside the list"), "{message}");
}

/// Generic functions whose loops reach the instructions for lists of values with a list
/// of numbers: the way in finds another kind than the loop's instructions test for,
/// cannot change it, and every pass goes through the runtime calls. `grow` starts from
/// the empty list, whose kind the first push decides: numbers make a flat list, which
/// `long` then reads inline, and texts a list of values.
const GENERIC: &str = "function fill<T>(xs: List<T>, v: T, n: I64) -> List<T> {
  var ys = xs
  var i = 0
  while i < n {
    ys = list_set<T>(ys, i, v)
    i = i + 1
  }
  return ys
}

function grow<T>(v: T, n: I64) -> List<T> {
  var ys: List<T> = []
  var i = 0
  while i < n {
    ys = list_push<T>(ys, v)
    i = i + 1
  }
  return ys
}

function numbers(n: I64) -> Text {
  const xs = [1, 2, 3, 4]
  const ys = fill<I64>(xs, 9, n)
  return ints(ys) + \"|\" + ints(xs) + \"|\" + ints(grow<I64>(5, n))
}

function words(n: I64) -> Text {
  const xs = [\"a\", \"b\", \"c\", \"d\"]
  const ys = fill<Text>(xs, \"z\", n)
  return texts(ys) + \"|\" + texts(xs) + \"|\" + texts(grow<Text>(\"w\", n))
}

function long(n: I64) -> I64 {
  const xs = grow<I64>(3, n)
  var t = 0
  for x in xs {
    t = t + x
  }
  return t
}
";

#[test]
fn a_generic_loop_over_a_list_of_numbers_runs_through_the_runtime_and_keeps_the_kind() {
    let ws = workspace(&format!("{SHOW}{GENERIC}"));
    assert_eq!(text(&ws, "numbers", &[0]), "[1 2 3 4 ]|[1 2 3 4 ]|[]");
    assert_eq!(text(&ws, "numbers", &[3]), "[9 9 9 4 ]|[1 2 3 4 ]|[5 5 5 ]");
    let message = stops(&ws, "numbers", &[5]);
    assert!(message.contains("is outside the list"), "{message}");
    assert_eq!(text(&ws, "words", &[0]), "[a b c d]|[a b c d]|[]");
    assert_eq!(text(&ws, "words", &[4]), "[z z z z]|[a b c d]|[w w w w]");
    let message = stops(&ws, "words", &[5]);
    assert!(message.contains("is outside the list"), "{message}");
    // A list of numbers that a generic function grew from the empty list is a flat
    // list, 8 bytes an element: the way into the loop gave the empty list no
    // allocation of values, 16 bytes an element.
    let entry = ws.lookup("t", "long").unwrap();
    let run = || modes::run_entry(&ws, entry, vec![Value::Int(40_000)], Native::Typed, None);
    let (first, _) = run();
    assert_eq!(first.result, Ok("Int(120000)".to_string()));
    let ((_, _), bytes) = counting::allocated_by(run);
    // A list that doubles as it grows allocates up to twice its last size.
    assert!(bytes < 2 * 8 * 65_536 + 50_000, "{bytes} bytes");
}

/// Steps and stops between two steps of one block. In `overflows` a product overflows
/// in the seventh pass, between the step of the set and the step of the jump back, and
/// in `far` the index of the second set of a pass is outside the list from pass `at`
/// on. The steps a stopped run reports are those the `off` mode counts.
const BETWEEN_STEPS: &str = "function overflows(n: I64) -> Text {
  var xs = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
  var big = 1
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, big)
    big = big * 1000
    i = i + 1
  }
  return ints(xs)
}

function far(n: I64, at: I64) -> Text {
  var xs = [0, 0, 0, 0, 0, 0]
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, 1)
    xs = list_set<I64>(xs, i + i / at * 100, 2)
    i = i + 1
  }
  return ints(xs)
}

function sums(n: I64) -> I64 {
  const xs = [3, 1, 4, 1, 5, 9, 2, 6]
  var t = 0
  var i = 0
  while i < n {
    t = t + xs[i] * 2
    i = i + 1
  }
  return t
}
";

#[test]
fn a_stop_between_two_steps_of_a_pass_counts_the_steps_before_it() {
    let ws = workspace(&format!("{SHOW}{BETWEEN_STEPS}"));
    assert_eq!(
        text(&ws, "overflows", &[3]),
        "[1 1000 1000000 0 0 0 0 0 0 0 ]"
    );
    let message = stops(&ws, "overflows", &[9]);
    assert!(message.contains("overflow"), "{message}");
    assert_eq!(text(&ws, "far", &[4, 9]), "[2 2 2 2 0 0 ]");
    let message = stops(&ws, "far", &[6, 3]);
    assert!(message.contains("is outside the list"), "{message}");
    let message = stops(&ws, "far", &[6, 1]);
    assert!(message.contains("is outside the list"), "{message}");
    let o = check(&ws, "sums", &[Value::Int(8)], true);
    assert_eq!(o.result, Ok("Int(62)".to_string()));
    let message = stops(&ws, "sums", &[9]);
    assert!(message.contains("is outside the list"), "{message}");
}

/// Two tasks that each write a list of their own in loops and send what they have after
/// each round on a channel of one place, which the entry reads in turn. Each task stops
/// where its steps run out, in the middle of a loop of sets, and what was sent and
/// received by then is the trace of the run.
const TASKS: &str = "function work(c: Channel<I64>, id: I64, rounds: I64, n: I64) -> I64 {
  var xs: List<I64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, id)
    i = i + 1
  }
  var r = 0
  var t = 0
  while r < rounds {
    var m = 0
    while m < n {
      xs = list_set<I64>(xs, m, r)
      m = m + 1
    }
    m = 0
    while m < n {
      xs = list_set<I64>(xs, m, xs[m] + id)
      m = m + 1
    }
    t = t + xs[r]
    send<I64>(c, id * 1000 + t)
    r = r + 1
  }
  return t
}

function main() -> Unit
effects { io }
{
  const a = channel<I64>(1)
  const b = channel<I64>(1)
  const ta = spawn work(a, 1, 6, 400)
  const tb = spawn work(b, 2, 6, 500)
  var seen = 0
  var k = 0
  while k < 6 {
    match receive<I64>(a) {
      Some(v) => {
        seen = seen + v
      }
      None => {
        seen = seen - 1
      }
    }
    match receive<I64>(b) {
      Some(v) => {
        seen = seen + v
      }
      None => {
        seen = seen - 1
      }
    }
    print(text_of_int(seen))
    k = k + 1
  }
  print(text_of_int(wait<I64>(ta) + wait<I64>(tb)))
}
";

#[test]
fn two_tasks_that_write_lists_stop_at_the_same_place_at_every_step_limit() {
    let ws = workspace(TASKS);
    let main = rift::vm::find_entry(&ws, None).unwrap();
    let run = |mode: Native, limit: Option<u64>| {
        modes::run_entry(&ws, main, Vec::new(), mode, limit.or(Some(STEP_CAP))).0
    };
    let whole = run(Native::Typed, None);
    assert_eq!(whole.result, Ok("Unit".to_string()));
    assert_eq!(run(Native::Off, None), whole);
    assert_eq!(run(Native::Tir, None), whole);
    assert!(whole.steps > 4 * 4096, "{} steps", whole.steps);
    // A task takes its steps 4,096 at a time: the limits around each multiple of that,
    // where a task asks for more in the middle of a loop, and every 97th limit.
    let mut limits: Vec<u64> = (1..=whole.steps + 1).step_by(97).collect();
    for chunk in 1..=whole.steps / 4096 {
        limits.extend(chunk * 4096 - 3..=chunk * 4096 + 3);
    }
    limits.extend(whole.steps - 3..=whole.steps + 1);
    for limit in limits {
        let typed = run(Native::Typed, Some(limit));
        assert_eq!(run(Native::Off, Some(limit)), typed, "`off` at {limit}");
        assert_eq!(run(Native::Tir, Some(limit)), typed, "`tir` at {limit}");
        assert_eq!(
            modes::by_step_limit(&typed),
            limit < whole.steps,
            "at {limit}: {:?}",
            typed.result
        );
    }
    // On more threads the order of the tasks is not fixed, and the run still ends with
    // the same result, steps, lines, and effects of each task.
    for mode in [Native::Typed, Native::Tir] {
        modes::agree_on_threads(&ws, main, mode, None, &whole, "the tasks");
    }
}

/// Loops whose lists are in registers while numbers are live in the other registers.
/// `mix` reads a list in one loop and sets it in another, with four numbers live through
/// both: when the list is one of numbers stored as values, every read and set goes
/// through its runtime call, which must keep every register. `full` pushes with six
/// numbers live across the push, which take every register a call keeps, so the loop
/// keeps the list in none. `pair` pushes to an empty list of texts and to a full list of
/// numbers: the way in cannot make the empty list ready, so the first pass goes through
/// the runtime calls, which move the list of numbers as it grows, and the second pass
/// comes back to the code that keeps that list's elements in a register.
const REGISTERS: &str = "function mix(xs0: List<I64>, n: I64, a: I64, b: I64) -> Text {
  var xs = xs0
  var t = 0
  var i = 0
  while i < n {
    t = t + xs[i] * a + b
    i = i + 1
  }
  i = 0
  while i < n {
    xs = list_set<I64>(xs, i, t)
    t = t + a + b * i
    i = i + 1
  }
  return text_of_int(t + n + a + b) + ints(xs)
}

function pair(n: I64) -> Text {
  var ws: List<Text> = []
  var xs = [1, 2, 3]
  var i = 0
  while i < n {
    ws = list_push<Text>(ws, \"w\")
    xs = list_push<I64>(xs, i)
    i = i + 1
  }
  return texts(ws) + ints(xs)
}

function full(n: I64, a: I64, b: I64, c: I64) -> Text {
  var xs: List<I64> = []
  var t = 1
  var m = 0
  while m < n {
    xs = list_push<I64>(xs, t)
    t = t + a + b + c
    m = m + 1
  }
  return text_of_int(t + a + b + c + n) + ints(xs)
}
";

#[test]
fn a_list_in_registers_and_the_numbers_of_its_loop_keep_their_registers_through_runtime_calls() {
    let ws = workspace(&format!("{SHOW}{REGISTERS}"));
    let int = Value::Int;
    let flat = || Value::List(vec![int(5), int(6), int(7), int(8)].into());
    // The same numbers stored as values: a list that held a text, which was removed.
    let values = || {
        let mut items: rift::items::Items =
            vec![int(5), int(6), int(7), int(8), Value::text("x")].into();
        items.remove(4);
        assert_eq!(items.kind(), rift::items::Kind::Values);
        Value::List(items)
    };
    let mut shown = Vec::new();
    let lists: [&dyn Fn() -> Value; 2] = [&flat, &values];
    for list in lists {
        for n in [0, 1, 4] {
            let o = check(&ws, "mix", &[list(), int(n), int(3), int(10)], true);
            shown.push(o.result.unwrap());
        }
        let o = check(&ws, "mix", &[list(), int(5), int(3), int(10)], false);
        assert!(modes::message(&o).contains("is outside the list"));
    }
    // Both lists give the same texts.
    assert_eq!(shown[..3], shown[3..]);
    assert_eq!(shown[2], "Text(\"207[118 121 134 157 ]\")");
    assert_eq!(text(&ws, "pair", &[0]), "[][1 2 3 ]");
    assert_eq!(text(&ws, "pair", &[1]), "[w][1 2 3 0 ]");
    assert_eq!(text(&ws, "pair", &[4]), "[w w w w][1 2 3 0 1 2 3 ]");
    assert_eq!(text(&ws, "full", &[0, 1, 2, 3]), "7[]");
    assert_eq!(text(&ws, "full", &[5, 1, 2, 3]), "42[1 7 13 19 25 ]");
    let forty = text(&ws, "full", &[40, 1, 2, 3]);
    assert!(forty.ends_with(" 229 235 ]"), "{forty}");
}

/// Loops that must not copy a list on the way in, each on a list of 200,000 numbers,
/// 1.6 MB, that another name holds. In `again` the body takes a second reference to
/// the list before it sets an element, so the set copies whatever the way in did: one
/// copy a pass, not two. In `outside` the first set has its index outside the list and
/// stops the program before it copies. `first(n)` sets an element in each of `n`
/// passes; a run that a step limit ends before the first set has copied nothing.
const NO_EARLY_COPY: &str = "function again(n: I64) -> I64 {
  var xs = list_range(0, 200000)
  var olds: List<List<I64>> = []
  var t = 0
  var r = 0
  while r < n {
    const snap = xs
    var i = 0
    while i < 1 {
      olds = list_push<List<I64>>(olds, xs)
      xs = list_set<I64>(xs, i, r)
      i = i + 1
    }
    t = t + snap[0]
    if list_length<List<I64>>(olds) > 2 {
      olds = []
    }
    r = r + 1
  }
  return t + xs[0] + list_length<List<I64>>(olds)
}

function outside(from: I64) -> I64 {
  var xs = list_range(0, 200000)
  const kept = xs
  var i = from
  while i < 200002 {
    xs = list_set<I64>(xs, i, 7)
    i = i + 1
  }
  return xs[0] + kept[0]
}

function first(n: I64) -> I64 {
  var xs = list_range(0, 200000)
  const kept = xs
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, 7)
    i = i + 1
  }
  return xs[0] + kept[0]
}
";

/// Runs `t.name` with `args` in `mode` and returns what it gives and how many
/// allocations of 1 MB or more it made: the lists of `NO_EARLY_COPY` and their copies.
fn big_allocations(
    ws: &Workspace,
    name: &str,
    args: &[i64],
    mode: Native,
    limit: Option<u64>,
) -> (Outcome, u64) {
    let entry = ws.lookup("t", name).unwrap();
    let args: Vec<Value> = args.iter().map(|&n| Value::Int(n)).collect();
    let before = counting::bigs();
    let limit = limit.or(Some(STEP_CAP));
    let (o, _) = modes::run_entry(ws, entry, args, mode, limit);
    (o, counting::bigs() - before)
}

#[test]
fn the_way_into_a_loop_copies_a_list_only_where_the_first_instruction_would() {
    let ws = workspace(NO_EARLY_COPY);
    let modes = [Native::Typed, Native::Tir, Native::Off];
    // What the three modes give and allocate must be the same, whole and at a limit.
    let same = |name: &str, args: &[i64], limit: Option<u64>| {
        let typed = big_allocations(&ws, name, args, Native::Typed, limit);
        for mode in modes {
            let other = big_allocations(&ws, name, args, mode, limit);
            assert_eq!(other.0, typed.0, "{name}{args:?} at {limit:?} in {mode:?}");
            assert_eq!(other.1, typed.1, "{name}{args:?} at {limit:?} in {mode:?}");
        }
        typed
    };
    // The list, and one copy for each pass: the set copies the list that the push
    // shared, and a copy on the way in would be a second one.
    let (o, bigs) = same("again", &[6], None);
    assert!(o.result.is_ok(), "{:?}", o.result);
    assert_eq!(bigs, 1 + 6);
    // An index outside the list in the first pass, and in the third: the list, and a
    // copy only where a set ran.
    let (o, bigs) = same("outside", &[200000], None);
    assert!(modes::message(&o).contains("is outside the list"));
    assert_eq!(bigs, 1);
    let (o, bigs) = same("outside", &[199998], None);
    assert!(modes::message(&o).contains("is outside the list"));
    assert_eq!(bigs, 2);
    // No pass copies nothing, and so does a run that a step limit ends before the
    // first set; any pass copies once.
    assert_eq!(same("first", &[0], None).1, 1);
    let (whole, bigs) = same("first", &[3], None);
    assert_eq!(bigs, 2);
    let mut copied_at = Vec::new();
    for limit in 1..=whole.steps + 1 {
        let (o, bigs) = same("first", &[3], Some(limit));
        assert_eq!(modes::by_step_limit(&o), limit < whole.steps, "at {limit}");
        copied_at.push(bigs);
    }
    // Both happen: a limit before the first set, with the list alone, and one after.
    assert!(
        copied_at.contains(&1) && copied_at.contains(&2),
        "{copied_at:?}"
    );
}

/// Programs of the review of plan 103. `cont` has two `continue`s, so three jumps go
/// back to the top of its loop. `forpush` pushes in a `for` loop over another list, and
/// `formut` sets the list that its `for` loop reads. In `inner` and `moved` a loop in
/// a loop pushes to an empty list of texts, which the way in cannot make ready, so
/// the first pass of the inner loop runs through the runtime calls, which move the
/// list of numbers as it grows; the pass after comes back to the code made with
/// facts in the middle of a pass of the outer loop, which keeps that list in
/// registers and reads it after the inner loop.
const REVIEWED: &str = "function cont(n: I64) -> Text {
  var xs = [0, 0, 0, 0, 0, 0, 0, 0]
  const kept = xs
  var t = 0
  var i = 0
  while i < n {
    i = i + 1
    if i % 3 == 0 {
      continue
    }
    xs = list_set<I64>(xs, i - 1, i)
    if i % 4 == 0 {
      continue
    }
    t = t + xs[i - 1] + list_length<I64>(xs)
  }
  return text_of_int(t) + ints(xs) + ints(kept)
}

function forpush(n: I64) -> Text {
  var xs = [1, 2, 3]
  var ys: List<I64> = []
  var k = 0
  while k < n {
    for x in xs {
      ys = list_push<I64>(ys, x + k)
    }
    xs = list_push<I64>(xs, list_length<I64>(ys))
    k = k + 1
  }
  return ints(xs) + ints(ys)
}

function formut(n: I64) -> Text {
  var xs = [1, 2, 3, 4]
  var t = 0
  var k = 0
  while k < n {
    for x in xs {
      xs = list_set<I64>(xs, (x + k) % 4, x + t)
      t = t + xs[k % 4]
    }
    k = k + 1
  }
  return text_of_int(t) + ints(xs)
}

function inner(n: I64) -> Text {
  var ws: List<Text> = []
  var xs = [1, 2, 3]
  var t = 0
  var i = 0
  while i < n {
    ws = list_push<Text>(ws, \"w\")
    xs = list_push<I64>(xs, i)
    xs = list_push<I64>(xs, i + 100)
    var j = 0
    while j < list_length<I64>(xs) {
      t = t + xs[j]
      j = j + 1
    }
    xs = list_set<I64>(xs, i, t)
    i = i + 1
  }
  return text_of_int(t) + ints(xs) + text_of_int(list_length<Text>(ws))
}

function moved(n: I64) -> Text {
  var xs = [1, 2, 3]
  var t = 0
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i % 3, i)
    var ws: List<Text> = []
    var j = 0
    while j < 3 {
      ws = list_push<Text>(ws, \"a\")
      xs = list_push<I64>(xs, j + t)
      j = j + 1
    }
    t = t + xs[i] + list_length<Text>(ws)
    xs = list_set<I64>(xs, i + 1, t)
    i = i + 1
  }
  return text_of_int(t) + ints(xs)
}
";

#[test]
fn loops_with_continue_for_loops_and_an_inner_loop_that_comes_back_agree_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{REVIEWED}"));
    assert_eq!(
        text(&ws, "cont", &[8]),
        "47[1 2 0 4 5 0 7 8 ][0 0 0 0 0 0 0 0 ]"
    );
    assert_eq!(
        text(&ws, "cont", &[0]),
        "0[0 0 0 0 0 0 0 0 ][0 0 0 0 0 0 0 0 ]"
    );
    let message = stops(&ws, "cont", &[10]);
    assert!(message.contains("is outside the list"), "{message}");
    assert_eq!(text(&ws, "forpush", &[0]), "[1 2 3 ][]");
    assert_eq!(
        text(&ws, "forpush", &[3]),
        "[1 2 3 3 7 12 ][1 2 3 2 3 4 4 3 4 5 5 9 ]"
    );
    for n in [0, 1, 5] {
        text(&ws, "formut", &[n]);
        text(&ws, "inner", &[n]);
        text(&ws, "moved", &[n]);
    }
    assert_eq!(
        text(&ws, "inner", &[5]),
        "9184[106 419 1253 3443 9184 1 101 2 102 3 103 4 104 ]5"
    );
    assert_eq!(
        text(&ws, "moved", &[5]),
        "57[3 4 2 12 27 57 3 4 5 7 8 9 12 13 14 27 28 29 ]"
    );
}

#[test]
fn computed_index_sets_hoist_uniqueness_without_early_copy_at_every_step_limit() {
    let src = format!(
        "{SHOW}
function unique_computed(n: I64) -> Text {{
  var xs = [10, 20, 30]
  var i = 0
  while i < n {{
    xs = list_set<I64>(xs, i % 3, i + 1)
    i = i + 1
  }}
  return ints(xs)
}}

function shared_computed(n: I64, bad: I64) -> Text {{
  const kept = [10, 20, 30]
  var xs = kept
  var i = 0
  while i < n {{
    xs = list_set<I64>(xs, i % 3 + bad, i + 1)
    i = i + 1
  }}
  return ints(xs) + ints(kept)
}}

function always_shared_computed(n: I64) -> Text {{
  var xs = [1, 2, 3]
  var all: List<List<I64>> = []
  var i = 0
  while i < n {{
    all = list_push<List<I64>>(all, xs)
    xs = list_set<I64>(xs, i % 3, i + 10)
    i = i + 1
  }}
  return ints(xs) + text_of_int(list_length<List<I64>>(all))
}}
"
    );
    let ws = workspace(&src);
    assert_eq!(text(&ws, "unique_computed", &[7]), "[7 5 6 ]");
    assert_eq!(text(&ws, "unique_computed", &[0]), "[10 20 30 ]");
    assert_eq!(text(&ws, "shared_computed", &[5, 0]), "[4 5 3 ][10 20 30 ]");
    let msg = stops(&ws, "shared_computed", &[5, 10]);
    assert!(msg.contains("is outside the list"), "{msg}");
    assert_eq!(text(&ws, "always_shared_computed", &[5]), "[13 14 12 ]5");
}

/// Loops over lists and bytes that the function borrows, and over bytes it owns.
const BORROWED: &str = "
function hex(b: Bytes) -> Text {
  var out = \"<\"
  for i in list_range(0, bytes_length(b)) {
    out = out + text_of_int(int_of_u8(b[i])) + \" \"
  }
  return out + \">\"
}

function sum_to(xs: List<I64>, n: I64, d: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = t + 100 / (d - i) + xs[i]
    i = i + 1
  }
  return t
}

function sums(n: I64, d: I64) -> Text {
  return text_of_int(sum_to([5, 6, 7, 8], n, d))
}

function rows(n: I64) -> Text {
  const all = [[1, 2, 3], [], [4], [5, 6, 7, 8], [9, 10]]
  var t = 0
  for row in all {
    var i = 0
    while i < list_length<I64>(row) {
      t = t * 3 + row[i]
      i = i + 1
    }
    var j = 0
    while j < n {
      t = t + row[j]
      j = j + 1
    }
  }
  return text_of_int(t)
}

function one_of(a: List<I64>, b: List<Bool>, c: List<F64>, d: Bytes, n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = t + a[i]
    i = i + 1
  }
  i = 0
  while i < n {
    if b[i] {
      t = t + 1000
    }
    i = i + 1
  }
  i = 0
  while i < n {
    if c[i] > 1.5 {
      t = t + 100000
    }
    i = i + 1
  }
  i = 0
  while i < n {
    t = t + int_of_u8(d[i])
    i = i + 1
  }
  return t
}

function kinds(n: I64) -> Text {
  const d = bytes_push(bytes_push(bytes_push(bytes_empty(), 3), 4), 5)
  return text_of_int(one_of([1, 2, 3, 4], [true, false, true, true], [1.0, 2.0, 3.0, 4.0], d, n))
}

function nth<T>(xs: List<T>, n: I64) -> List<T> {
  var out: List<T> = []
  var i = 0
  while i < n {
    out = list_push<T>(out, xs[i])
    i = i + 1
  }
  return out
}

function generic(n: I64) -> Text {
  return ints(nth<I64>([4, 5, 6], n)) + ints(nth<I64>(nth<I64>([7, 8, 9], 3), n))
}

function pushes(n: I64) -> Text {
  var b = bytes_empty()
  var i = 0
  while i < n {
    b = bytes_push(b, u8_wrap(i * 100))
    i = i + 1
  }
  return hex(b)
}

function held_bytes(n: I64, k: I64) -> Text {
  const first = bytes_push(bytes_empty(), 9)
  var b = first
  var kept = first
  var i = 0
  while i < n {
    b = bytes_push(b, b[i])
    if i == k {
      kept = b
    }
    b = bytes_push(b, u8_wrap(bytes_length(b)))
    i = i + 1
  }
  return hex(b) + hex(kept) + hex(first)
}

function pads(n: I64) -> Text {
  var b = bytes_empty()
  for i in list_range(0, n) {
    b = bytes_push(b, 7)
  }
  const before = b
  while bytes_length(b) % 8 != 6 {
    b = bytes_push(b, 1)
  }
  return hex(b) + hex(before)
}

function word_sum(b: Bytes, n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = t + int_of_u32(bytes_u32_be(b, i * 4)) % 1000 + int_of_u8(b[i]) + bytes_length(b)
    i = i + 1
  }
  return t
}

function words(n: I64) -> Text {
  var b = bytes_empty()
  for i in list_range(0, 13) {
    b = bytes_push(b, u8_wrap(i * 37))
  }
  return text_of_int(word_sum(b, n)) + \" \" + text_of_int(word_sum(bytes_slice(b, 5, 13), 2))
}

function set_after_a_stop(n: I64, d: I64) -> Text {
  const kept = [10, 20, 30, 40]
  var xs = kept
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i, 100 / (d - i) + xs[i])
    i = i + 1
  }
  return ints(xs) + ints(kept)
}

function many(a: List<I64>, b: List<I64>, c: List<I64>, d: List<I64>, e: List<I64>, f: List<I64>, g: List<I64>, n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = t * 2 + a[i] + b[i] + c[i] + d[i] + e[i] + f[i] + g[i]
    t = t % 1000003 + a[n - 1 - i] * g[i]
    i = i + 1
  }
  return t
}

function crowded(n: I64) -> Text {
  const x = [1, 2, 3]
  const y = [4, 5, 6]
  return text_of_int(many(x, y, x, y, [7, 8, 9], x, [0, 1], n))
}
";

#[test]
fn loops_over_borrowed_lists_and_over_bytes_agree_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{BORROWED}"));
    let outside = |name: &str, args: &[i64]| {
        let message = stops(&ws, name, args);
        assert!(message.contains("is outside the"), "{name}: {message}");
    };
    // 100/9 + 5 + 100/8 + 6 + 100/7 + 7 + 100/6 + 8
    assert_eq!(text(&ws, "sums", &[4, 9]), "79");
    assert_eq!(text(&ws, "sums", &[0, 0]), "0");
    outside("sums", &[5, 9]);
    assert!(stops(&ws, "sums", &[4, 2]).contains("zero"));
    // A borrowed row has another list in each pass of the outer loop, some of them empty.
    text(&ws, "rows", &[0]);
    outside("rows", &[1]);
    outside("rows", &[4]);
    // Lists of four kinds, whose registers the loops may share.
    assert_eq!(text(&ws, "kinds", &[3]), "202018");
    outside("kinds", &[4]);
    outside("kinds", &[5]);
    // A list of numbers reaches the loop of a generic function.
    assert_eq!(text(&ws, "generic", &[3]), "[4 5 6 ][7 8 9 ]");
    outside("generic", &[4]);
    assert_eq!(text(&ws, "pushes", &[0]), "<>");
    assert_eq!(
        text(&ws, "pushes", &[10]),
        "<0 100 200 44 144 244 88 188 32 132 >"
    );
    for k in [0, 2, 9] {
        let shown = text(&ws, "held_bytes", &[4, k]);
        assert!(shown.starts_with("<9 9 2 9 4 2 6 9 8 >"), "{shown}");
        assert!(shown.ends_with("<9 >"), "{shown}");
    }
    assert_eq!(text(&ws, "pads", &[6]), "<7 7 7 7 7 7 ><7 7 7 7 7 7 >");
    assert_eq!(text(&ws, "pads", &[3]), "<7 7 7 1 1 1 ><7 7 7 >");
    text(&ws, "words", &[3]);
    assert!(!stops(&ws, "words", &[4]).is_empty());
    assert_eq!(
        text(&ws, "set_after_a_stop", &[4, 9]),
        "[21 32 44 56 ][10 20 30 40 ]"
    );
    outside("set_after_a_stop", &[5, 9]);
    assert!(stops(&ws, "set_after_a_stop", &[4, 0]).contains("zero"));
    text(&ws, "crowded", &[2]);
    outside("crowded", &[3]);
}

/// Loops over lists of records, texts, and lists with more numbers live than a call
/// keeps registers for. The runtime calls of a borrowed element, a take, a put after a
/// take, and an update of number fields must keep every one of those numbers, integer
/// and `F64`, and the loop must read the elements where the call left them. `pairs`
/// updates two records of one list in each pass, as `nbody` does. In `retaken` another
/// name takes the list inside the loop, so the take of the next pass copies it. In
/// `sometimes` the update that copies the held list is under an `if`, after a read that
/// keeps the address of the elements in a register. In
/// `shared` each record is at two indexes, so each update copies its record. `swap`
/// updates the text of a record, which frees the old one, and `reads` borrows records,
/// texts, and lists and sums over them.
const LIVE_NUMBERS: &str = "type B = record {
  x: F64
  v: F64
  n: I64
}

function bodies(n: I64) -> List<B> {
  var out: List<B> = []
  for i in list_range(0, n) {
    out = list_push<B>(out, B { x: f64_of_int(i * i), v: 0.5, n: i })
  }
  return out
}

function show(bs: List<B>) -> Text {
  var out = \"[\"
  for b in bs {
    out = out + text_of_f64(b.x) + \":\" + text_of_f64(b.v) + \":\" + text_of_int(b.n) + \" \"
  }
  return out + \"]\"
}

function pairs(size: I64, n: I64, a: I64, b: I64, c: I64) -> Text {
  var bs = bodies(size)
  const held = bs
  var t = a
  var u = b
  var w = 0.25
  var z = 1.5
  var i = 0
  while i < n {
    var j = i + 1
    while j < n {
      const p = bs[i]
      const q = bs[j]
      const d = p.x - q.x
      const m = p.n + q.n * c
      const w0 = w
      const z0 = z
      bs = list_update<B>(bs, i, fn(r: B) -> B {
      return B { ..r, v: r.v - d * w0, n: r.n + a }
    })
      bs = list_update<B>(bs, j, fn(r: B) -> B {
      return B { ..r, v: r.v + d * z0, n: r.n + b }
    })
      t = t + m * a
      u = u + m * b
      w = w + 0.5
      z = z + d
      j = j + 1
    }
    i = i + 1
  }
  return text_of_int(t + u + a + b + c) + text_of_f64(w + z) + show(bs) + show(held)
}

function retaken(size: I64, n: I64, a: I64, b: I64, c: I64) -> Text {
  var bs = bodies(size)
  var snap = bs
  var t = a
  var w = 0.25
  var i = 0
  while i < n {
    if i % 2 == 0 {
      snap = bs
    }
    t = t + bs[i].n * b + c
    w = w + bs[i].x
    const w0 = w
    const t0 = t
    bs = list_update<B>(bs, i, fn(r: B) -> B {
      return B { ..r, v: r.v + w0, n: r.n + t0 }
    })
    i = i + 1
  }
  return text_of_int(t + a + b + c) + text_of_f64(w) + show(bs) + show(snap)
}

function sometimes(size: I64, n: I64, from: I64, a: I64) -> Text {
  var bs = bodies(size)
  const held = bs
  var t = a
  var w = 0.25
  var i = 0
  while i < n {
    t = t + bs[i].n * a
    if i >= from {
      const t0 = t
      bs = list_update<B>(bs, 0, fn(r: B) -> B {
        return B { ..r, n: r.n + t0 }
      })
    }
    t = t + bs[0].n
    w = w + bs[i].x
    i = i + 1
  }
  return text_of_int(t) + text_of_f64(w) + show(bs) + show(held)
}

function shared(n: I64, a: I64, b: I64, c: I64) -> Text {
  const one = B { x: 2.0, v: 0.5, n: 7 }
  var bs = [one, one, one, one]
  var t = a
  var w = 0.25
  var i = 0
  while i < n {
    const w0 = w
    const t0 = t
    bs = list_update<B>(bs, i, fn(r: B) -> B {
      return B { ..r, v: r.v + w0, n: r.n + t0 }
    })
    t = t + a * b + c
    w = w + 0.5
    i = i + 1
  }
  return text_of_int(t + a + b + c) + text_of_f64(w) + show(bs) + show([one])
}

function swap(n: I64, a: I64, b: I64, c: I64) -> Text {
  var xs = [p(1), p(2), p(3)]
  const held = xs
  var t = a
  var i = 0
  while i < n {
    const t0 = t
    xs = list_update<P>(xs, i, fn(r: P) -> P {
      return P { ..r, name: r.name + text_of_int(t0) }
    })
    t = t + a * b + c + xs[i].n
    i = i + 1
  }
  return text_of_int(t + a + b + c) + ps(xs) + ps(held)
}

function reads(n: I64, a: I64, b: I64, c: I64) -> Text {
  const xs = [p(1), p(2), p(3)]
  const ws = [\"a\", \"bb\", \"\"]
  const rows = [[1, 2], [3], [4, 5, 6]]
  var t = a
  var u = b
  var w = 0.25
  var i = 0
  while i < n {
    t = t + xs[i].n * a + text_length(ws[i]) * b
    u = u + rows[i][0] * c + list_length<I64>(rows[i])
    w = w + f64_of_int(t)
    i = i + 1
  }
  return text_of_int(t) + \" \" + text_of_int(u + a + b + c) + \" \" + text_of_f64(w)
}

function touch<T>(xs0: List<T>, n: I64, a: I64, f: fn(T) -> T) -> List<T> {
  var xs = xs0
  var t = a
  var i = 0
  while i < n {
    xs = list_update<T>(xs, i, f)
    t = t + a
    i = i + t / t
  }
  return xs
}

function generic(n: I64) -> Text {
  const xs = [1, 2, 3]
  const more = touch<I64>(xs, n, 5, fn(x: I64) -> I64 {
    return x * 10
  })
  const twice = touch<Text>([\"a\", \"b\", \"c\"], n, 5, fn(s: Text) -> Text {
    return s + s
  })
  return ints(xs) + ints(more) + texts(twice)
}
";

#[test]
fn loops_over_records_keep_every_live_number_through_their_runtime_calls_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{LIVE_NUMBERS}"));
    let outside = |name: &str, args: &[i64]| {
        let message = stops(&ws, name, args);
        assert!(message.contains("is outside the list"), "{name}: {message}");
    };
    for n in [0, 1, 4] {
        text(&ws, "pairs", &[4, n, 3, 5, 7]);
        text(&ws, "retaken", &[4, n, 3, 5, 7]);
        for from in 0..=n {
            text(&ws, "sometimes", &[4, n, from, 3]);
        }
        text(&ws, "shared", &[n, 3, 5, 7]);
    }
    outside("pairs", &[3, 4, 3, 5, 7]);
    outside("pairs", &[0, 2, 3, 5, 7]);
    outside("retaken", &[3, 4, 3, 5, 7]);
    outside("sometimes", &[3, 4, 1, 3]);
    outside("shared", &[5, 3, 5, 7]);
    // t = 3, then 3 + 15 + 7 + 1 = 26, then 26 + 22 + 2 = 50, and 75 with the last.
    assert_eq!(
        text(&ws, "swap", &[3, 3, 5, 7]),
        "90[1:13 2:226 3:350 ][1:1 2:2 3:3 ]"
    );
    outside("swap", &[4, 3, 5, 7]);
    // t = 3 + 3 + 5, then + 6 + 10, then + 9; u = 5 + 7 + 2, then + 21 + 1, then + 28 + 3.
    assert_eq!(text(&ws, "reads", &[3, 3, 5, 7]), "36 82 74.25");
    outside("reads", &[4, 3, 5, 7]);
    assert_eq!(text(&ws, "generic", &[3]), "[1 2 3 ][10 20 30 ][aa bb cc]");
    outside("generic", &[4]);
}

/// `wide` takes 12 general arguments, so four of them, two lists and two numbers, come in
/// memory at the caller's `sp`. Its loop reads lists passed both ways and updates a list
/// it owns, with every number live, and calls a function of 12 arguments again after it,
/// so the words that it passes are frame slots next to those of its own values.
const PASSED_IN_MEMORY: &str = "function last(a: I64, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64, h: I64, xs: List<I64>, i: I64, ps: List<P>, j: I64) -> I64 {
  return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + xs[i] + ps[j].n
}

function wide(xs: List<I64>, a: I64, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64, ys: List<I64>, h: I64, qs: List<P>, n: I64) -> Text {
  var own = qs
  var t = 0
  var u = 1
  var i = 0
  while i < n {
    const add = xs[i] * a + ys[i] * b + qs[i].n * c
    own = list_update<P>(own, i, fn(r: P) -> P {
      return P { ..r, n: r.n + add }
    })
    t = t + add * d + e
    u = u + t * f + g + h
    i = i + 1
  }
  const z = last(a, b, c, d, e, f, g, h, ys, 0, own, 1)
  return text_of_int(t) + \" \" + text_of_int(u) + \" \" + text_of_int(z + a + b + c + d + e + f + g + h) + ps(own) + ps(qs)
}

function start(n: I64) -> Text {
  return wide([1, 2, 3], 1, 2, 3, 4, 5, 6, 7, [10, 20, 30], 8, [p(1), p(2), p(3)], n)
}
";

#[test]
fn a_loop_over_lists_passed_in_memory_agrees_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{PASSED_IN_MEMORY}"));
    // Each pass adds 24 more: 1 + 20 + 3, 2 + 40 + 6, 3 + 60 + 9.
    let shown = text(&ws, "start", &[3]);
    assert_eq!(
        shown, "591 5986 300[25:1 50:2 75:3 ][1:1 2:2 3:3 ]",
        "{shown}"
    );
    assert!(text(&ws, "start", &[0]).ends_with("[1:1 2:2 3:3 ][1:1 2:2 3:3 ]"));
    assert!(stops(&ws, "start", &[4]).contains("is outside the list"));
}
