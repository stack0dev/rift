//! One slot for an owned value through a loop (plan 101): in machine code, an owned
//! value that a jump passes to a block parameter, and the result of `list_set`,
//! `list_push`, `list_update`, a record update, and `map_update`, live in the slot of the
//! value they come from when the two are never live at once. Each program here runs in
//! the `off`, `tir`, and `typed` modes, and the three runs must print the same output,
//! end the same way with the same message and frames, and count the same steps, also at
//! every step limit from 1 to the steps of the whole run. Live allocations are counted
//! around runs at every step limit, so a value dropped twice or not at all fails here.
//! A debug build of this file runs the checks that machine code calls (`rt_check_list`,
//! `rt_check_count`, the tag of every slot a runtime function reads, and that a slot it
//! writes holds `Unit`).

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

fn int(n: i64) -> Value {
    Value::Int(n)
}

fn workspace(body: &str) -> Workspace {
    modes::workspace(&[("t.rift", &modes::program(body))])
}

/// What the programs print lists with.
const SHOW: &str = "function ints(xs: List<I64>) -> Text {
  var out = \"[\"
  for x in xs {
    out = out + text_of_int(x) + \" \"
  }
  return out + \"]\"
}

function bools(xs: List<Bool>) -> Text {
  var out = \"[\"
  for x in xs {
    const digit = if x { \"1\" } else { \"0\" }
    out = out + digit
  }
  return out + \"]\"
}

function texts(xs: List<Text>) -> Text {
  return \"[\" + text_join(xs, \" \") + \"]\"
}

function floats(xs: List<F64>) -> Text {
  var out = \"[\"
  for x in xs {
    out = out + text_of_f64(x) + \" \"
  }
  return out + \"]\"
}

function rows(xs: List<List<I64>>) -> Text {
  var out = \"[\"
  for x in xs {
    out = out + ints(x)
  }
  return out + \"]\"
}

";

/// `list_push` and `list_set` in loops, on lists of numbers and of owned values. With
/// `shared` 1 another name holds each list before its loop, so the first pass copies it
/// in the runtime and the passes after it write the copy in place. `bad` is the pass of
/// the `list_set` loops that sets index 99, outside the list; no pass does with -1.
const LOOPS: &str = "function flat(n: I64, shared: I64, bad: I64) -> Text {
  var xs: List<I64> = []
  var bs: List<Bool> = []
  var fs: List<F64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i * i)
    bs = list_push<Bool>(bs, false)
    fs = list_push<F64>(fs, 0.5)
    i = i + 1
  }
  const kept = xs
  const kept_bs = bs
  if shared == 0 {
    xs = list_push<I64>(xs, 7)
    bs = list_push<Bool>(bs, true)
  }
  i = 0
  while i < n {
    const at = if i == bad { 99 } else { i }
    xs = list_set<I64>(xs, at, xs[i] + 1)
    bs = list_set<Bool>(bs, at, i % 2 == 0)
    fs = list_set<F64>(fs, at, fs[i] + 1.0)
    i = i + 1
  }
  return ints(xs) + bools(bs) + ints(kept) + bools(kept_bs) + floats(fs)
}

function owned(n: I64, shared: I64, bad: I64) -> Text {
  var ts: List<Text> = []
  var ls: List<List<I64>> = []
  var i = 0
  while i < n {
    ts = list_push<Text>(ts, text_of_int(i))
    ls = list_push<List<I64>>(ls, [i])
    i = i + 1
  }
  const kept = ts
  const kept_ls = ls
  if shared == 0 {
    ts = list_push<Text>(ts, \"end\")
    ls = list_push<List<I64>>(ls, [])
  }
  i = 0
  while i < n {
    const at = if i == bad { 99 } else { i }
    ts = list_set<Text>(ts, at, ts[i] + \"!\")
    ls = list_set<List<I64>>(ls, at, list_push<I64>(ls[i], i + 1))
    i = i + 1
  }
  return texts(ts) + rows(ls) + texts(kept) + rows(kept_ls)
}

function updated(n: I64, shared: I64, bad: I64) -> Text {
  var ts: List<Text> = []
  var ls: List<List<I64>> = []
  var i = 0
  while i < n {
    ts = list_push<Text>(ts, text_of_int(i))
    ls = list_push<List<I64>>(ls, [i])
    i = i + 1
  }
  var kept: List<Text> = []
  var kept_ls: List<List<I64>> = []
  if shared == 1 {
    kept = ts
    kept_ls = ls
  }
  i = 0
  while i < n {
    const at = if i == bad { 99 } else { i }
    ts = list_update<Text>(ts, at, fn(t: Text) -> Text { return t + \"?\" })
    ls = list_update<List<I64>>(ls, at, fn(l: List<I64>) -> List<I64> { return list_push<I64>(l, 9) })
    i = i + 1
  }
  return texts(ts) + rows(ls) + texts(kept) + rows(kept_ls)
}
";

#[test]
fn lists_set_and_pushed_in_loops_agree_alone_and_shared_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{LOOPS}"));
    for name in ["flat", "owned", "updated"] {
        for shared in [0, 1] {
            let o = check(&ws, name, &[int(4), int(shared), int(-1)], true);
            let text = o.result.unwrap();
            assert!(text.contains('['), "{text}");
        }
    }
    // A list of no element takes the runtime path on the first pass.
    for name in ["flat", "owned", "updated"] {
        check(&ws, name, &[int(0), int(1), int(-1)], true);
        check(&ws, name, &[int(1), int(0), int(-1)], true);
    }
}

#[test]
fn an_index_outside_the_list_in_the_first_a_middle_and_the_last_pass_stops_the_same() {
    let ws = workspace(&format!("{SHOW}{LOOPS}"));
    for name in ["flat", "owned", "updated"] {
        for shared in [0, 1] {
            for bad in [0, 2, 4] {
                let o = check(&ws, name, &[int(5), int(shared), int(bad)], false);
                let failure = o.result.unwrap_err();
                assert!(failure.message.contains("99"), "{failure:?}");
            }
        }
    }
}

/// Loops that leave early, skip passes, nest, trade their lists, and return from inside.
const SHAPES: &str = "function leaves(n: I64) -> Text {
  var xs: List<I64> = [0, 0, 0, 0, 0, 0]
  var ts: List<Text> = [\"a\", \"b\", \"c\", \"d\", \"e\", \"f\"]
  var i = 0
  while i < 6 {
    if i == n {
      break
    }
    if i % 2 == 1 {
      i = i + 1
      continue
    }
    xs = list_set<I64>(xs, i, i + 10)
    ts = list_set<Text>(ts, i, ts[i] + ts[i])
    i = i + 1
  }
  return ints(xs) + texts(ts)
}

function sieve(n: I64) -> Text {
  var composite: List<Bool> = []
  var i = 0
  while i <= n {
    composite = list_push<Bool>(composite, false)
    i = i + 1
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
  return text_of_int(count) + bools(composite)
}

function nested_two(n: I64) -> Text {
  var sums: List<I64> = []
  var names: List<Text> = []
  var i = 0
  while i < n {
    sums = list_push<I64>(sums, 0)
    names = list_push<Text>(names, \"\")
    var j = 0
    while j <= i {
      sums = list_set<I64>(sums, i, sums[i] + j)
      names = list_set<Text>(names, j, names[j] + text_of_int(i))
      j = j + 1
    }
    i = i + 1
  }
  return ints(sums) + texts(names)
}

function trade(n: I64) -> Text {
  var a: List<I64> = [1]
  var b: List<I64> = [2]
  var s: List<Text> = [\"s\"]
  var t: List<Text> = [\"t\"]
  var i = 0
  while i < n {
    const old = a
    a = list_push<I64>(b, i)
    b = old
    const kept = s
    s = t
    t = list_set<Text>(kept, 0, kept[0] + \".\")
    i = i + 1
  }
  return ints(a) + ints(b) + texts(s) + texts(t)
}

function found(n: I64) -> List<I64> {
  var xs: List<I64> = []
  var i = 0
  while i < 10 {
    xs = list_push<I64>(xs, i)
    if i == n {
      return xs
    }
    xs = list_set<I64>(xs, 0, i)
    i = i + 1
  }
  return []
}

function returns(n: I64) -> Text {
  return ints(found(n)) + ints(found(n + 20))
}
";

#[test]
fn loops_with_break_continue_nesting_trades_and_returns_agree_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{SHAPES}"));
    for n in [0, 3, 9] {
        check(&ws, "leaves", &[int(n)], true);
    }
    let o = check(&ws, "sieve", &[int(30)], true);
    assert!(o.result.unwrap().contains("10["), "ten primes up to 30");
    check(&ws, "nested_two", &[int(4)], true);
    for n in [0, 1, 2, 5] {
        check(&ws, "trade", &[int(n)], true);
    }
    for n in [0, 4] {
        check(&ws, "returns", &[int(n)], true);
    }
}

/// Loops whose jump back passes owned values crossed, so the moves form a cycle that goes
/// through the cycle slot: two lists that trade places, and three that rotate. Then a
/// result of `list_set` that is read once and dropped, and a list that one side of an
/// `if` changes in place and the other side replaces.
const CYCLES: &str = "function swap(n: I64) -> Text {
  var a: List<I64> = [1]
  var b: List<I64> = [2, 3]
  var s: List<Text> = [\"s\"]
  var t: List<Text> = [\"t\", \"u\"]
  var i = 0
  while i < n {
    const old = a
    a = b
    b = old
    const kept = s
    s = t
    t = kept
    i = i + 1
  }
  return ints(a) + ints(b) + texts(s) + texts(t)
}

function rotate(n: I64, bad: I64) -> Text {
  var a: List<Text> = [\"a\"]
  var b: List<Text> = [\"b\", \"b\"]
  var c: List<Text> = [\"c\", \"c\", \"c\"]
  var i = 0
  while i < n {
    const old = a
    a = b
    b = c
    c = old
    if i == bad {
      c = list_set<Text>(c, 99, \"x\")
    }
    if i % 2 == 1 {
      c = list_push<Text>(c, text_of_int(i))
    }
    i = i + 1
  }
  return texts(a) + texts(b) + texts(c)
}

function dropped(n: I64) -> Text {
  var xs: List<Text> = [\"a\", \"b\"]
  var i = 0
  while i < n {
    const other = list_set<Text>(xs, 0, \"z\")
    xs = list_push<Text>(xs, other[0])
    i = i + 1
  }
  return texts(xs)
}

function replaced(n: I64) -> Text {
  var xs: List<I64> = [0]
  var ys: List<I64> = [5, 6]
  var i = 0
  while i < n {
    if i % 2 == 0 {
      xs = list_push<I64>(xs, i)
    } else {
      xs = ys
      ys = [i]
    }
    i = i + 1
  }
  return ints(xs) + ints(ys)
}
";

#[test]
fn lists_that_trade_places_rotate_are_dropped_and_are_replaced_agree_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{CYCLES}"));
    for n in [0, 1, 2, 5] {
        let o = check(&ws, "swap", &[int(n)], true);
        let want = if n % 2 == 0 {
            "[1 ][2 3 ][s][t u]"
        } else {
            "[2 3 ][1 ][t u][s]"
        };
        assert_eq!(o.result.unwrap(), format!("Text({want:?})"));
        check(&ws, "rotate", &[int(n), int(-1)], true);
        check(&ws, "dropped", &[int(n)], true);
        check(&ws, "replaced", &[int(n)], true);
    }
    let o = check(&ws, "rotate", &[int(3), int(-1)], true);
    assert_eq!(
        o.result.unwrap(),
        format!("Text({:?})", "[a][b b 1][c c c]")
    );
    // The list that `list_set` takes in the pass that fails came round the cycle.
    for bad in [0, 1, 3] {
        let o = check(&ws, "rotate", &[int(4), int(bad)], false);
        assert!(o.result.unwrap_err().message.contains("99"));
    }
}

/// A list held by a function value while a loop changes it, a loop that passes its list
/// through a call, loops on a map, and a record updated in a loop.
const HOLDERS: &str = "type P = record {
  n: I64
  t: Text
  xs: List<I64>
}

function captured(n: I64) -> Text {
  var xs: List<I64> = [1, 2, 3]
  var ts: List<Text> = [\"a\", \"b\"]
  const held = xs
  const held_ts = ts
  const read = fn(i: I64) -> I64 { return held[i] }
  const name = fn(i: I64) -> Text { return held_ts[i] }
  var i = 0
  while i < n {
    xs = list_set<I64>(xs, i % 3, read(i % 3) + 10)
    ts = list_set<Text>(ts, i % 2, name(i % 2) + \"+\")
    xs = list_push<I64>(xs, i)
    i = i + 1
  }
  return ints(xs) + texts(ts) + text_of_int(read(0)) + name(1)
}

function grow(xs: List<I64>, i: I64) -> List<I64> {
  return list_push<I64>(xs, i)
}

function mark(ts: List<Text>, i: I64) -> List<Text> {
  if i == 3 {
    return [ts[99]]
  }
  return list_set<Text>(ts, 0, ts[0] + text_of_int(i))
}

function through_calls(n: I64) -> Text {
  var xs: List<I64> = []
  var ts: List<Text> = [\"t\"]
  var i = 0
  while i < n {
    xs = grow(xs, i)
    ts = mark(ts, i)
    i = i + 1
  }
  return ints(xs) + texts(ts)
}

function maps(n: I64, shared: I64) -> Text {
  var m: Map<Text, I64> = map_empty<Text, I64>()
  var lists: Map<I64, List<I64>> = map_empty<I64, List<I64>>()
  m = map_set<Text, I64>(m, \"k0\", 5)
  const kept = if shared == 1 { m } else { map_empty<Text, I64>() }
  const kept_lists = lists
  var i = 0
  while i < n {
    const k = \"k\" + text_of_int(i % 3)
    m = map_set<Text, I64>(m, k, map_get_or<Text, I64>(m, k, 0) + i)
    m = map_update<Text, I64>(m, k, 0, fn(v: I64) -> I64 { return v * 2 })
    lists = map_update<I64, List<I64>>(lists, i % 2, [], fn(l: List<I64>) -> List<I64> { return list_push<I64>(l, 7) })
    i = i + 1
  }
  var out = \"\"
  for k in map_keys<Text, I64>(m) {
    out = out + k + \"=\" + text_of_int(map_get_or<Text, I64>(m, k, 0)) + \" \"
  }
  for k in map_keys<I64, List<I64>>(lists) {
    out = out + ints(map_get_or<I64, List<I64>>(lists, k, []))
  }
  return out + text_of_int(map_size<Text, I64>(kept)) + text_of_int(map_size<I64, List<I64>>(kept_lists))
}

function records(n: I64, shared: I64) -> Text {
  var p = P { n: 0, t: \"\", xs: [] }
  const kept = if shared == 1 { p } else { P { n: 9, t: \"other\", xs: [9] } }
  var i = 0
  while i < n {
    p = P { ..p, n: p.n + i }
    p = P { ..p, t: p.t + text_of_int(i), xs: list_push<I64>(p.xs, i) }
    i = i + 1
  }
  return text_of_int(p.n) + p.t + ints(p.xs) + text_of_int(kept.n) + kept.t + ints(kept.xs)
}
";

#[test]
fn a_captured_list_a_list_passed_through_a_call_maps_and_records_agree_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{HOLDERS}"));
    for n in [0, 1, 4] {
        check(&ws, "captured", &[int(n)], true);
    }
    for n in [0, 3] {
        check(&ws, "through_calls", &[int(n)], true);
    }
    // The fourth pass reads index 99 of the list in the callee.
    let o = check(&ws, "through_calls", &[int(6)], false);
    assert!(o.result.unwrap_err().message.contains("99"));
    for shared in [0, 1] {
        for n in [0, 1, 5] {
            check(&ws, "maps", &[int(n), int(shared)], true);
            check(&ws, "records", &[int(n), int(shared)], true);
        }
    }
}

#[test]
fn a_list_set_ten_thousand_times_in_a_loop_allocates_it_once() {
    // A copy on each pass would allocate the list again each time.
    let ws = workspace(
        "function fill(n: I64) -> I64 {
  var xs: List<I64> = []
  var ts: List<Text> = []
  var i = 0
  while i < 64 {
    xs = list_push<I64>(xs, 0)
    ts = list_push<Text>(ts, \"\")
    i = i + 1
  }
  i = 0
  while i < n {
    xs = list_set<I64>(xs, i % 64, i)
    ts = list_set<Text>(ts, i % 64, \"x\")
    i = i + 1
  }
  return xs[5] + text_length(ts[5])
}
",
    );
    let entry = ws.lookup("t", "fill").unwrap();
    let bytes = |n: i64, mode: Native| {
        let run = || modes::run_entry(&ws, entry, vec![int(n)], mode, Some(STEP_CAP));
        run();
        let ((o, _), bytes) = counting::allocated_by(run);
        assert!(o.result.is_ok(), "{:?}", o.result);
        bytes
    };
    for mode in [Native::Typed, Native::Tir] {
        let (few, many) = (bytes(100, mode), bytes(10_000, mode));
        assert!(
            many < few + 4096,
            "{mode:?}: {few} bytes for 100 passes and {many} for 10,000"
        );
    }
    agree(&ws, "fill", &[int(10_000)], None);
}

/// A function body of `lines` statements, each of which makes one owned value that
/// takes the place of the one before: a `list_push` and a `list_set` in turn. At
/// `outside`, the index of the `list_set` is outside the list.
fn many_owned_values(lines: usize, outside: Option<usize>) -> String {
    let mut body = String::from("function f() -> Text {\n  var xs = [0]\n");
    for i in 0..lines {
        if i % 2 == 0 {
            body += &format!("  xs = list_push<I64>(xs, {i})\n");
        } else if outside == Some(i) {
            body += &format!("  xs = list_set<I64>(xs, {lines}, {i})\n");
        } else {
            body += &format!("  xs = list_set<I64>(xs, {}, {i})\n", i / 2);
        }
    }
    body + "  return text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(xs[700]) + \" \" + text_of_int(xs[1500])\n}\n"
}

/// A function with 3,000 owned values, more than a frame has room for when each has a
/// slot of its own (2,048), runs as machine code since its values share slots (the test
/// `a_function_with_three_thousand_owned_values_shares_slots_and_has_machine_code` in
/// `src/native/code_tests.rs` checks that it has code). The three modes agree on the
/// whole run, on a stop in the middle, and at step limits through the function, and no
/// run leaks.
#[test]
fn a_function_with_three_thousand_owned_values_agrees_and_leaks_nothing() {
    let ws = workspace(&many_owned_values(3000, None));
    let whole = agree(&ws, "f", &[], None);
    let text = whole.result.as_ref().expect("the run ends well");
    assert!(text.contains("1501 1401 2998"), "{text}");
    for limit in [1, 2, 3, 1499, 1500, 2998, whole.steps - 1, whole.steps] {
        agree(&ws, "f", &[], Some(limit));
        no_leak(&ws, "f", &[], Native::Typed, limit);
        no_leak(&ws, "f", &[], Native::Tir, limit);
    }
    let ws = workspace(&many_owned_values(3000, Some(2001)));
    let stopped = agree(&ws, "f", &[], None);
    assert!(stopped.result.is_err(), "{:?}", stopped.result);
    no_leak(&ws, "f", &[], Native::Typed, STEP_CAP);
}

/// A function with 40 cases, each with lists, texts, and records of its own, a loop, and a
/// call. Its values share slots although no move joins them (`regs::FEW_SLOTS`). A debug
/// build also has a slot for each borrowed value, and with 120 cases its frame is too large
/// for machine code.
fn many_cases() -> String {
    let mut text = String::from(
        "type Pair = record {
  name: Text
  items: List<List<I64>>
}

function sum(p: Pair, at: I64) -> I64 {
  var total = text_length(p.name)
  for row in p.items { for x in row { total += x } }
  return total + p.items[at][0]
}

function f(n: I64, name: Text) -> Text {
  var seen: List<Text> = []
",
    );
    for i in 0..40 {
        text += &format!(
            "  if n % 40 == {i} || n % 7 == {} {{
    var p = Pair {{ name: name + \"{i}\", items: [[{i}, n], [n]] }}
    for k in [0, 1] {{
      p = Pair {{ ..p, items: list_push(p.items, [k, {i}]) }}
      if n % 11 == 3 && k == 1 {{ continue }}
      seen = list_push(seen, p.name + text_of_int(sum(p, k)))
    }}
    if sum(p, n / 40) > 100000 {{ return p.name }}
  }}
",
            i % 7
        );
    }
    text + "  return text_join(seen, \" \")\n}\n"
}

#[test]
fn a_function_with_many_cases_agrees_and_leaks_nothing_at_step_limits() {
    let ws = workspace(&many_cases());
    let name = || Value::text("a name");
    for n in [0, 1, 5, 14, 39, 41, 58, 159] {
        let whole = agree(&ws, "f", &[int(n), name()], None);
        assert!(whole.result.is_ok(), "{n}: {:?}", whole.result);
        for limit in (1..=whole.steps).step_by(7) {
            agree(&ws, "f", &[int(n), name()], Some(limit));
            no_leak(&ws, "f", &[int(n), name()], Native::Typed, limit);
        }
    }
    // The index of the read in `sum` is outside of the list.
    let stopped = agree(&ws, "f", &[int(160), name()], None);
    assert!(stopped.result.is_err(), "{:?}", stopped.result);
    no_leak(&ws, "f", &[int(160), name()], Native::Typed, STEP_CAP);
}

/// Records and cases built from values in their own slots, in order and out of order, and
/// returned to the caller's slot, by functions without a loop, whose owned values share
/// slots whenever they are never live at once. `bad` 1 stops at an index outside a list
/// while a part is built.
const BUILT: &str = "type Tree = union {
  Leaf
  Tip(I64)
  Node(Tree, Tree)
  Named(Text, Tree)
  Wide(Tree, I64, Text)
}

type Pair = record { left: Text, right: Text }

type Mixed = record { n: I64, name: Text, on: Bool, tree: Tree }

function make(depth: I64) -> Tree {
  if depth == 0 {
    return Tree.Leaf
  }
  return Tree.Node(make(depth - 1), make(depth - 1))
}

function mirrored(depth: I64) -> Tree {
  if depth == 0 {
    return Tree.Tip(depth)
  }
  const first = mirrored(depth - 1)
  const second = Tree.Named(\"n\" + text_of_int(depth), Tree.Leaf)
  return Tree.Node(second, first)
}

function twice(t: Tree) -> Tree {
  return Tree.Node(t, t)
}

function wide(depth: I64, bad: I64) -> Tree {
  const xs = [\"zero\", \"one\"]
  const t = make(depth)
  return Tree.Wide(t, depth, xs[bad * 2] + text_of_int(depth))
}

function pair(a: Text, b: Text) -> Pair {
  const left = a + b
  const right = b + a
  return Pair { left: left, right: right }
}

function crossed(a: Text, b: Text) -> Pair {
  const right = b + a
  const left = a + b
  return Pair { left: left, right: right }
}

function through(a: Text, b: Text) -> Pair {
  const p = pair(a, b)
  if text_length(p.left) > 100 {
    return p
  }
  return crossed(p.right, p.left)
}

function mixed(n: I64, bad: I64) -> Mixed {
  const xs = [1, 2]
  const name = \"m\" + text_of_int(n)
  return Mixed { n: xs[n + bad * 9], name: name, on: n > 0, tree: twice(make(1)) }
}

function some(n: I64) -> Option<Text> {
  if n == 0 {
    return None
  }
  return Some(\"s\" + text_of_int(n))
}

function checked(n: I64) -> Result<Pair, Text> {
  const t = some(n)
  match t {
    None => return Err(\"no \" + text_of_int(n))
    Some(v) => return Ok(pair(v, \"!\"))
  }
}

function show(t: Tree) -> Text {
  match t {
    Tree.Leaf => return \".\"
    Tree.Tip(n) => return text_of_int(n)
    Tree.Node(l, r) => return \"(\" + show(l) + show(r) + \")\"
    Tree.Named(n, u) => return n + show(u)
    Tree.Wide(u, n, x) => return show(u) + text_of_int(n) + x
  }
}

function shown(p: Pair) -> Text {
  return p.left + \"/\" + p.right
}

function main(bad: I64) -> Unit
effects { io }
{
  print(show(make(3)) + show(mirrored(3)) + show(twice(mirrored(1))))
  print(shown(pair(\"a\", \"b\")) + shown(crossed(\"c\", \"d\")) + shown(through(\"e\", \"f\")))
  match checked(0) {
    Err(e) => print(e)
    Ok(p) => print(shown(p))
  }
  match checked(5) {
    Err(e) => print(e)
    Ok(p) => print(shown(p))
  }
  const m = mixed(1, if bad == 2 { 1 } else { 0 })
  print(m.name + text_of_int(m.n) + show(m.tree))
  print(show(wide(2, if bad == 1 { 1 } else { 0 })))
}
";

#[test]
fn parts_built_in_their_own_slots_and_returned_in_place_agree_at_every_step_limit() {
    let ws = workspace(BUILT);
    let whole = check(&ws, "main", &[int(0)], true);
    assert_eq!(
        whole.output,
        "(((..)(..))((..)(..)))(n3.(n2.(n1.0)))((n1.0)(n1.0))\n\
         ab/bacd/dcfeef/effe\nno 0\ns5!/!s5\nm12((..)(..))\n((..)(..))2zero2\n"
    );
    check(&ws, "main", &[int(1)], false);
    check(&ws, "main", &[int(2)], false);
}
