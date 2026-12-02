//! A list check made once (plan 102): machine code keeps what an inline list instruction
//! found about the list in an owned slot (its kind, that it has one reference, that an
//! index is inside it, that an element was taken out) and leaves the same test out of a
//! later instruction on that list (`src/native/facts.rs`). Each program here is built to
//! break one of those facts if the code kept it where it does not hold: the list gets a
//! second reference, grows, shrinks, changes its kind under a generic function, or the
//! program stops between a take and its put. Each runs in the `off`, `tir`, and `typed`
//! modes, and the three runs must print the same output, end the same way with the same
//! message and frames, and count the same steps, also at every step limit from 1 to the
//! steps of the whole run. Live allocations are counted around runs at every step limit,
//! so a value dropped twice or not at all fails here. A debug build of this file runs
//! the checks that machine code calls: `rt_check_list` tests the kind, the count, the
//! index, and the `Unit` of a put after a take through `Items`' own interface at every
//! instruction, whether or not its inline test was left out.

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

/// The message of a run that stopped.
fn message(o: &Outcome) -> &str {
    modes::message(o)
}

/// What the programs print lists with.
const SHOW: &str = "type P = record {
  n: I64
  x: F64
  name: Text
}

function p(n: I64) -> P {
  return P { n: n, x: 0.5, name: text_of_int(n) }
}

function ints(xs: List<I64>) -> Text {
  var out = \"[\"
  for x in xs {
    out = out + text_of_int(x) + \" \"
  }
  return out + \"]\"
}

function texts(xs: List<Text>) -> Text {
  return \"[\" + text_join(xs, \" \") + \"]\"
}

function ps(xs: List<P>) -> Text {
  var out = \"[\"
  for q in xs {
    out = out + text_of_int(q.n) + \":\" + text_of_f64(q.x) + \":\" + q.name + \" \"
  }
  return out + \"]\"
}

";

/// What holds a second reference to a list: the statements that declare the holder,
/// the statements that make it hold the list `xs`, and the text that shows what it
/// holds. Another name, a record, a function value, and a channel take a copy of the
/// list. A built-in that only reads the list gives it back (`list_concat` with an empty
/// first list returns the second), and so does a function that borrows it and calls
/// that built-in: for those two the list's slot is lent and nothing copies it there.
const HOLDERS: [(&str, &str, &str); 6] = [
    ("var kept: List<P> = []", "kept = xs", "ps(kept)"),
    (
        "var holder = Holder { held: [], tag: 0 }",
        "holder = Holder { held: xs, tag: 7 }",
        "ps(holder.held)",
    ),
    (
        "var read = fn(k: I64) -> Text { return text_of_int(k) }",
        "const seen = xs\n      read = fn(k: I64) -> Text { return ps(seen) }",
        "read(1)",
    ),
    (
        "const c = channel<List<P>>(4)",
        "send<List<P>>(c, xs)",
        "ps(got(c))",
    ),
    (
        "var kept: List<P> = []",
        "kept = list_concat<P>([], xs)",
        "ps(kept)",
    ),
    ("var kept: List<P> = []", "kept = same(xs)", "ps(kept)"),
];

/// A list that gets a second reference between two updates, in one block (`block`) and
/// in pass `at` of a loop (`loop`), to holder `how` of `HOLDERS`. The update after it
/// must copy the list and leave the holder's as it was; in the loop the passes before
/// write in place, that pass copies, and the passes after it write the copy in place.
/// `alone` and `loop` with an `at` no pass has do the same updates with no holder.
fn shared(how: usize) -> String {
    let (declare, hold, show) = HOLDERS[how];
    format!(
        "type Holder = record {{
  held: List<P>
  tag: I64
}}

function bump(q: P) -> P {{
  return P {{ ..q, n: q.n + 1, x: q.x + 1.0 }}
}}

function same(xs: List<P>) -> List<P> {{
  return list_concat<P>([], xs)
}}

function got(c: Channel<List<P>>) -> List<P> {{
  match receive<List<P>>(c) {{
    Some(v) => {{
      return v
    }}
    None => {{
      return []
    }}
  }}
}}

function alone() -> Text {{
  var xs = [p(1), p(2), p(3)]
  xs = list_update<P>(xs, 1, fn(q: P) -> P {{ return bump(q) }})
  xs = list_update<P>(xs, 1, fn(q: P) -> P {{ return bump(q) }})
  xs = list_set<P>(xs, 0, p(9))
  xs = list_update<P>(xs, 2, fn(q: P) -> P {{ return bump(q) }})
  return ps(xs)
}}

function block() -> Text {{
  var xs = [p(1), p(2), p(3)]
  {declare}
  xs = list_update<P>(xs, 1, fn(q: P) -> P {{ return bump(q) }})
  {hold}
  xs = list_update<P>(xs, 1, fn(q: P) -> P {{ return bump(q) }})
  xs = list_set<P>(xs, 0, p(9))
  xs = list_update<P>(xs, 2, fn(q: P) -> P {{ return bump(q) }})
  return ps(xs) + \"|\" + {show}
}}

function loop(at: I64) -> Text {{
  var xs = [p(1), p(2), p(3)]
  {declare}
  var held = 0
  var i = 0
  while i < 6 {{
    xs = list_update<P>(xs, i % 3, fn(q: P) -> P {{ return bump(q) }})
    if i == at {{
      {hold}
      held = 1
    }}
    xs = list_update<P>(xs, i % 3, fn(q: P) -> P {{ return bump(q) }})
    xs = list_update<P>(xs, (i + 1) % 3, fn(q: P) -> P {{ return bump(q) }})
    i = i + 1
  }}
  if held == 0 {{
    return ps(xs)
  }}
  return ps(xs) + \"|\" + {show}
}}
"
    )
}

#[test]
fn a_list_shared_between_two_updates_is_copied_by_the_second_at_every_step_limit() {
    for how in 0..HOLDERS.len() {
        let ws = workspace(&format!("{SHOW}{}", shared(how)));
        let alone = check(&ws, "alone", &[], true).result.unwrap();
        assert!(alone.contains("[9:0.5:9 4:2.5:2 4:1.5:3 ]"), "{alone}");
        let text = check(&ws, "block", &[], true).result.unwrap();
        // The updates after the holder took the list do what they do with no holder,
        // and the holder has the list as it was after the first update.
        let expected = "[9:0.5:9 4:2.5:2 4:1.5:3 ]|[1:0.5:1 3:1.5:2 3:0.5:3 ]";
        assert!(text.contains(expected), "holder {how}: {text}");
        let whole = check(&ws, "loop", &[int(-1)], true).result.unwrap();
        let list = |text: &str| text[..=text.find(']').unwrap()].to_string();
        for at in [0, 1, 3, 5] {
            let text = check(&ws, "loop", &[int(at)], true).result.unwrap();
            assert_eq!(list(&text), list(&whole), "holder {how} at {at}");
            // The holder has the list of pass `at`, which no later pass changed: as many
            // updates as that pass and the passes before it made, less the two after.
            let held = &text[text.find('|').unwrap()..];
            let sum: i64 = (held.split_whitespace())
                .filter_map(|q| {
                    q.trim_start_matches("|[")
                        .split(':')
                        .next()?
                        .parse::<i64>()
                        .ok()
                })
                .sum();
            assert_eq!(sum, 6 + 3 * at + 1, "holder {how} at {at}: {text}");
        }
    }
}

/// A push between two reads at an index that the push makes valid, a read at an index
/// that a removal or a slice made invalid, and a list replaced by another between two
/// reads at one index. `drop` picks what shrinks the list in `shrink`. In `join` one
/// side of an `if` reads the index, or copies the list, and the code after the `if`
/// reads the index and writes the list: it knows only what both sides found. In `trade`
/// two lists of different lengths trade places each pass, so the slot that held the long
/// one holds the short one at the next read. In `walk` each pass reads an index that the
/// pass computes anew.
const LENGTHS: &str = "function grow(n: I64) -> Text {
  var xs = [10, 20]
  xs = list_set<I64>(xs, 0, 11)
  const i = n
  var out = \"\"
  if i < list_length<I64>(xs) {
    out = out + text_of_int(xs[i])
  }
  xs = list_push<I64>(xs, 30)
  out = out + text_of_int(xs[i])
  xs = list_push<I64>(xs, 40)
  return out + text_of_int(xs[i]) + ints(xs)
}

function shrink(drop: I64, i: I64) -> Text {
  var xs = [10, 20, 30, 40]
  xs = list_set<I64>(xs, 0, 11)
  var out = text_of_int(xs[i])
  if drop == 1 {
    xs = list_remove<I64>(xs, 3)
  }
  if drop == 2 {
    xs = list_slice<I64>(xs, 0, 2)
  }
  if drop == 3 {
    xs = [7]
  }
  if drop == 4 {
    xs = list_reverse<I64>(xs)
  }
  out = out + text_of_int(xs[i])
  xs = list_set<I64>(xs, i, 5)
  return out + ints(xs)
}

function join(c: I64, i: I64) -> Text {
  var xs = [10, 20, 30]
  xs = list_set<I64>(xs, 0, 11)
  var out = 0
  var kept: List<I64> = []
  if c == 1 {
    if i < 3 {
      out = xs[i]
    }
  }
  if c == 2 {
    kept = xs
  }
  out = out + xs[i]
  xs = list_set<I64>(xs, i, out)
  return text_of_int(out) + ints(xs) + ints(kept)
}

function trade(n: I64, i: I64) -> Text {
  var a = [1, 2, 3, 4]
  var b = [5]
  a = list_set<I64>(a, i, 9)
  var out = 0
  var k = 0
  while k < n {
    out = out + a[i]
    const old = a
    a = b
    b = old
    k = k + 1
  }
  return text_of_int(out) + ints(a) + ints(b)
}

function walk(n: I64) -> Text {
  var xs = [1, 2, 3, 4]
  xs = list_set<I64>(xs, 0, 5)
  var out = 0
  var i = 0
  while i < n {
    const k = i + 1
    out = out + xs[k]
    xs = list_set<I64>(xs, k, out)
    i = i + 1
  }
  return ints(xs) + text_of_int(out)
}

function shrink_loop(at: I64) -> Text {
  var ts = [\"a\", \"b\", \"c\", \"d\", \"e\"]
  var out = \"\"
  var i = 0
  while i < 4 {
    out = out + ts[3]
    if i == at {
      ts = list_remove<Text>(ts, 0)
      ts = list_remove<Text>(ts, 0)
    }
    ts = list_update<Text>(ts, 3, fn(t: Text) -> Text { return t + \"!\" })
    out = out + ts[3]
    i = i + 1
  }
  return out + texts(ts)
}
";

#[test]
fn a_read_after_the_list_grew_or_shrank_tests_its_index_again_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{LENGTHS}"));
    for n in [0, 1] {
        check(&ws, "grow", &[int(n)], true);
    }
    let text = check(&ws, "grow", &[int(2)], true).result.unwrap();
    assert!(text.contains("\"3030["), "{text}");
    let o = check(&ws, "grow", &[int(3)], false);
    assert_eq!(message(&o), "index 3 is outside the list (length 3)");
    for drop in 0..=4 {
        for i in 0..4 {
            let o = agree(&ws, "shrink", &[int(drop), int(i)], None);
            let len = [4, 3, 2, 1, 4][drop as usize];
            assert_eq!(o.result.is_ok(), i < len, "{drop} {i}: {:?}", o.result);
            let o = check(&ws, "shrink", &[int(drop), int(i)], i < len);
            if i >= len {
                let expected = format!("index {i} is outside the list (length {len})");
                assert_eq!(message(&o), expected);
            }
        }
    }
    for c in 0..3 {
        for i in 0..3 {
            check(&ws, "join", &[int(c), int(i)], true);
        }
        let o = check(&ws, "join", &[int(c), int(3)], false);
        assert_eq!(message(&o), "index 3 is outside the list (length 3)");
    }
    let text = agree(&ws, "join", &[int(2), int(1)], None).result.unwrap();
    assert!(
        text.contains("[11 20 30 ]\")"),
        "the copy is as it was: {text}"
    );
    for n in [0, 1] {
        check(&ws, "trade", &[int(n), int(2)], true);
    }
    check(&ws, "trade", &[int(5), int(0)], true);
    let o = check(&ws, "trade", &[int(3), int(2)], false);
    assert_eq!(message(&o), "index 2 is outside the list (length 1)");
    for n in 0..4 {
        check(&ws, "walk", &[int(n)], true);
    }
    let o = check(&ws, "walk", &[int(4)], false);
    assert_eq!(message(&o), "index 4 is outside the list (length 4)");
    check(&ws, "shrink_loop", &[int(-1)], true);
    for at in 0..4 {
        let o = check(&ws, "shrink_loop", &[int(at)], false);
        assert_eq!(message(&o), "index 3 is outside the list (length 3)");
    }
}

/// A take, then a stop before the put: the function value of `list_update` reads
/// outside a list, overflows, fails a check, or runs out of steps (every step limit).
/// The element taken and the list, which holds `Unit` where it was, are dropped once.
/// `first` and `second` pick what stops in each of two updates of one list.
const STOPS: &str = "function fail(how: I64, q: P, xs: List<I64>) -> P {
  if how == 1 {
    return P { ..q, n: xs[5] }
  }
  if how == 2 {
    return P { ..q, n: q.n + 9223372036854775807 }
  }
  if how == 3 {
    return P { ..q, n: 10 / (q.n - q.n) }
  }
  return P { ..q, n: q.n + 1, name: q.name + \"+\" }
}

function stops(first: I64, second: I64) -> Text {
  var xs = [p(1), p(2), p(3)]
  const small = [1, 2]
  xs = list_update<P>(xs, 0, fn(q: P) -> P { return fail(first, q, small) })
  xs = list_update<P>(xs, 0, fn(q: P) -> P { return fail(second, q, small) })
  xs = list_update<P>(xs, 2, fn(q: P) -> P { return fail(second, q, small) })
  return ps(xs)
}

function stops_in_loop(bad: I64, how: I64) -> Text {
  var xs = [p(1), p(2), p(3)]
  const small = [1, 2]
  var i = 0
  while i < 6 {
    const now = if i == bad { how } else { 0 }
    xs = list_update<P>(xs, i % 3, fn(q: P) -> P { return fail(now, q, small) })
    i = i + 1
  }
  return ps(xs)
}
";

#[test]
fn a_stop_between_a_take_and_its_put_drops_the_element_and_the_list_once() {
    let ws = workspace(&format!("{SHOW}{STOPS}"));
    let text = check(&ws, "stops", &[int(0), int(0)], true).result.unwrap();
    assert!(text.contains("3:0.5:1++ 2:0.5:2 4:0.5:3+"), "{text}");
    let messages = [
        "",
        "index 5 is outside the list (length 2)",
        "integer overflow",
        "division by zero",
    ];
    for how in 1..=3 {
        for (first, second) in [(how, 0), (0, how)] {
            let o = check(&ws, "stops", &[int(first), int(second)], false);
            assert!(
                message(&o).contains(messages[how as usize]),
                "{}",
                message(&o)
            );
        }
        for bad in [0, 2, 5] {
            let o = check(&ws, "stops_in_loop", &[int(bad), int(how)], false);
            assert!(
                message(&o).contains(messages[how as usize]),
                "{}",
                message(&o)
            );
        }
    }
    check(&ws, "stops_in_loop", &[int(-1), int(0)], true);
}

/// An update whose function value reads the list it updates, which is then held twice
/// while the take runs; one record held at two indexes of one list and updated at each;
/// an update inside the function value of another update of the same list, at the same
/// index and at another.
const ALIASES: &str = "function reads_itself(n: I64) -> Text {
  var xs = [p(1), p(2), p(3)]
  var i = 0
  while i < n {
    const all = xs
    const next = (i + 1) % 3
    xs = list_update<P>(xs, i % 3, fn(q: P) -> P {
      return P { ..q, n: q.n + all[next].n + list_length<P>(all) }
    })
    i = i + 1
  }
  return ps(xs)
}

function one_record_twice(n: I64) -> Text {
  const r = p(5)
  var xs = [r, r, p(6), r]
  var i = 0
  while i < n {
    xs = list_update<P>(xs, i % 4, fn(q: P) -> P { return P { ..q, n: q.n + 1, x: q.x * 2.0 } })
    i = i + 1
  }
  return ps(xs) + text_of_int(r.n)
}

function nested(n: I64, inner: I64) -> Text {
  var xs = [[1, 2], [3], [4, 5, 6]]
  var ys = [p(1), p(2), p(3)]
  var i = 0
  while i < n {
    const before = ys
    xs = list_update<List<I64>>(xs, i % 3, fn(row: List<I64>) -> List<I64> {
      const size = list_length<I64>(row)
      const changed = list_update<P>(before, inner, fn(q: P) -> P { return P { ..q, n: q.n + size } })
      const add = changed[inner].n
      return list_update<I64>(row, 0, fn(v: I64) -> I64 { return v + add })
    })
    const pass = i
    ys = list_update<P>(ys, inner, fn(q: P) -> P { return P { ..q, n: q.n + pass } })
    i = i + 1
  }
  var out = \"\"
  for row in xs {
    out = out + ints(row)
  }
  return out + ps(ys)
}
";

#[test]
fn updates_that_read_their_own_list_or_one_record_twice_agree_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{ALIASES}"));
    for n in [0, 1, 4] {
        check(&ws, "reads_itself", &[int(n)], true);
        check(&ws, "one_record_twice", &[int(n)], true);
    }
    let text = agree(&ws, "one_record_twice", &[int(4)], None)
        .result
        .unwrap();
    assert!(
        text.contains("]5\")"),
        "the record another name holds is as it was: {text}"
    );
    for inner in 0..3 {
        check(&ws, "nested", &[int(4), int(inner)], true);
    }
    let o = check(&ws, "nested", &[int(2), int(3)], false);
    assert_eq!(message(&o), "index 3 is outside the list (length 3)");
}

/// Reads, sets, pushes, and updates of a list of each kind (`I64`, `F64`, `Bool`, `Text`,
/// records, lists) that starts empty, so the first write of each takes the runtime path,
/// which allocates, and the writes after it are inline.
const KINDS: &str = "function kinds(n: I64) -> Text {
  var is: List<I64> = []
  var fs: List<F64> = []
  var bs: List<Bool> = []
  var ts: List<Text> = []
  var rs: List<P> = []
  var ls: List<List<I64>> = []
  var i = 0
  while i < n {
    is = list_push<I64>(is, i)
    fs = list_push<F64>(fs, 0.25)
    bs = list_push<Bool>(bs, i % 2 == 0)
    ts = list_push<Text>(ts, text_of_int(i))
    rs = list_push<P>(rs, p(i))
    ls = list_push<List<I64>>(ls, [])
    is = list_set<I64>(is, i, is[i] + is[0])
    fs = list_set<F64>(fs, i, fs[i] + fs[0])
    bs = list_set<Bool>(bs, i, !bs[i])
    ts = list_set<Text>(ts, i, ts[i] + ts[0])
    const first = rs[0].x
    const item = is[i]
    rs = list_update<P>(rs, i, fn(q: P) -> P { return P { ..q, x: q.x + first } })
    ls = list_update<List<I64>>(ls, i, fn(l: List<I64>) -> List<I64> { return list_push<I64>(l, item) })
    is = list_update<I64>(is, 0, fn(v: I64) -> I64 { return v + 1 })
    i = i + 1
  }
  var out = ints(is) + texts(ts) + ps(rs)
  for f in fs {
    out = out + text_of_f64(f)
  }
  for b in bs {
    out = out + (if b { \"t\" } else { \"f\" })
  }
  for l in ls {
    out = out + ints(l)
  }
  return out
}

function empty(i: I64) -> Text {
  var ts: List<Text> = []
  var is: List<I64> = []
  const n = list_length<Text>(ts) + list_length<I64>(is)
  if i == 0 {
    return text_of_int(n) + ts[0]
  }
  if i == 1 {
    return text_of_int(is[0])
  }
  if i == 2 {
    ts = list_set<Text>(ts, 0, \"x\")
  }
  if i == 3 {
    is = list_update<I64>(is, 0, fn(v: I64) -> I64 { return v + 1 })
  }
  if i == 4 {
    ts = list_update<Text>(ts, 0, fn(t: Text) -> Text { return t })
  }
  return texts(ts) + ints(is)
}
";

#[test]
fn lists_of_each_kind_and_the_empty_list_agree_at_every_step_limit() {
    let ws = workspace(&format!("{SHOW}{KINDS}"));
    for n in [0, 1, 2, 5] {
        check(&ws, "kinds", &[int(n)], true);
    }
    for i in 0..5 {
        let o = check(&ws, "empty", &[int(i)], false);
        assert_eq!(message(&o), "index 0 is outside the list (length 0)");
    }
    check(&ws, "empty", &[int(5)], true);
}

/// A generic function reaches the instructions for lists of values with a list of
/// numbers, which is stored flat: each takes its runtime path, and the list it leaves is
/// flat still, or rewritten as values. The code after such an instruction must not rely
/// on the kind its fast path would have found: the second copy of the function's blocks
/// runs. `twice` uses the list twice in one block, `round` round a loop, and `mixed`
/// reads between two updates. Each runs with a list of numbers and with a list of texts,
/// for which the fast paths apply.
const GENERIC: &str = "function twice<T>(xs: List<T>, i: I64, j: I64, x: T) -> List<T> {
  var ys = list_push<T>(xs, x)
  const a = ys[i]
  const b = ys[j]
  ys = list_set<T>(ys, i, b)
  ys = list_set<T>(ys, j, a)
  ys = list_update<T>(ys, i, fn(v: T) -> T { return v })
  return list_push<T>(ys, ys[i])
}

function round<T>(xs: List<T>, n: I64) -> List<T> {
  var ys = list_push<T>(xs, xs[0])
  var i = 0
  while i < n {
    const a = ys[i]
    const b = ys[i + 1]
    ys = list_set<T>(ys, i, b)
    ys = list_update<T>(ys, i + 1, fn(v: T) -> T { return a })
    i = i + 1
  }
  return ys
}

function mixed<T>(xs: List<T>, i: I64) -> List<T> {
  var ys = xs
  const first = ys[0]
  ys = list_update<T>(ys, i, fn(v: T) -> T { return first })
  const a = ys[i]
  ys = list_update<T>(ys, 0, fn(v: T) -> T { return a })
  return list_push<T>(ys, ys[i])
}

function numbers(i: I64, j: I64) -> Text {
  const xs = [1, 2, 3]
  const fs = [0.5, 1.5]
  const bs = [true, false]
  var out = ints(twice<I64>(xs, i, j, 9)) + ints(round<I64>(xs, 3)) + ints(mixed<I64>(xs, i))
  for f in twice<F64>(fs, i, j, 2.5) {
    out = out + text_of_f64(f)
  }
  for b in round<Bool>(bs, 2) {
    out = out + (if b { \"t\" } else { \"f\" })
  }
  return out + ints(xs)
}

function owned(i: I64, j: I64) -> Text {
  const ts = [\"a\", \"b\", \"c\"]
  const ls = [[1], [2, 2]]
  var out = texts(twice<Text>(ts, i, j, \"z\")) + texts(round<Text>(ts, 3)) + texts(mixed<Text>(ts, i))
  for l in twice<List<I64>>(ls, i, j, []) {
    out = out + ints(l)
  }
  return out + texts(ts)
}
";

#[test]
fn a_generic_function_on_a_flat_list_runs_the_code_made_with_no_facts() {
    let ws = workspace(&format!("{SHOW}{GENERIC}"));
    for (i, j) in [(0, 1), (1, 1), (2, 0)] {
        let text = check(&ws, "numbers", &[int(i), int(j)], true)
            .result
            .unwrap();
        assert!(text.contains("[1 2 3 ]\")"), "{text}");
        let text = check(&ws, "owned", &[int(i), int(j)], true).result.unwrap();
        assert!(text.contains("[a b c]\")"), "{text}");
    }
    for name in ["numbers", "owned"] {
        let o = check(&ws, name, &[int(0), int(4)], false);
        assert!(
            message(&o).contains("is outside the list"),
            "{}",
            message(&o)
        );
        let o = check(&ws, name, &[int(-1), int(0)], false);
        assert_eq!(message(&o), "index -1 is outside the list (length 4)");
    }
}

/// A record whose number fields were made by each constructor: a literal, `..base`, a
/// generic record's field of type `T`, a nominal type over a number, a record in a
/// record, and a record that went through a list, a map, a channel, and a function
/// value. An update of each field stores the number alone when the field's tag is the
/// one tag of its type (plan 102, item 3), which a debug build checks at each update.
/// The field of the nominal type `Meters` is moved out where it is read for its own
/// update, which leaves `Unit` in its place: that update must store the tag too, and
/// `show` compares the whole record with one built anew, tags and numbers.
const FIELDS: &str = "type Meters = nominal F64

type Pair<T> = record {
  first: T
  second: T
  count: I64
}

type Wide = record {
  i: I64
  small: I32
  byte: U8
  big: U32
  f: F64
  flag: Bool
  none: Unit
  far: Meters
  inner: P
}

function wide(n: I64) -> Wide {
  return Wide { i: n, small: 3, byte: 4, big: 5, f: 0.5, flag: true, none: (), far: Meters(1.5), inner: p(n) }
}

function swap<T>(q: Pair<T>) -> Pair<T> {
  return Pair<T> { ..q, first: q.second, second: q.first }
}

function show(w: Wide) -> Text {
  const flag = if w.flag { \"t\" } else { \"f\" }
  const far = w.far.value
  const fresh = Wide { i: w.i, small: w.small, byte: w.byte, big: w.big, f: w.f, flag: w.flag, none: (), far: Meters(far), inner: w.inner }
  const whole = if w == fresh { \"=\" } else { \"!\" }
  return whole + text_of_int(w.i) + \" \" + text_of_int(int_of_i32(w.small)) + \" \" + text_of_int(int_of_u8(w.byte)) + \" \" + text_of_int(int_of_u32(w.big)) + \" \" + text_of_f64(w.f) + \" \" + flag + \" \" + text_of_f64(far) + \" \" + text_of_int(w.inner.n) + \";\"
}

function fields(n: I64) -> Text {
  var w = wide(1)
  var based = Wide { ..w, i: 7 }
  var pair = Pair<F64> { first: 1.5, second: 2.5, count: 0 }
  var ints_pair = Pair<I64> { first: 1, second: 2, count: 0 }
  var ws = [wide(2), wide(3)]
  var by_name = map_set<Text, Wide>(map_empty<Text, Wide>(), \"a\", wide(4))
  const c = channel<Wide>(1)
  var i = 0
  while i < n {
    w = Wide { ..w, i: w.i + 1, small: w.small + 1, byte: w.byte + 1, big: w.big + 1, f: w.f + 1.0, flag: !w.flag, none: (), far: Meters(w.far.value + 1.0) }
    based = Wide { ..based, f: based.f * 2.0, i: based.i - 1 }
    pair = swap<F64>(pair)
    pair = Pair<F64> { ..pair, first: pair.first + 1.0, count: pair.count + 1 }
    ints_pair = swap<I64>(ints_pair)
    ints_pair = Pair<I64> { ..ints_pair, second: ints_pair.second * 3 }
    const add = w.f
    const more = i
    ws = list_update<Wide>(ws, i % 2, fn(v: Wide) -> Wide { return Wide { ..v, f: v.f + add, i: v.i + more } })
    by_name = map_update<Text, Wide>(by_name, \"a\", wide(0), fn(v: Wide) -> Wide { return Wide { ..v, big: v.big + 1, f: v.f / 2.0 } })
    send<Wide>(c, w)
    match receive<Wide>(c) {
      Some(back) => {
        w = Wide { ..back, f: back.f + 0.25, inner: P { ..back.inner, x: back.inner.x + 1.0, n: i } }
      }
      None => {
        w = wide(0)
      }
    }
    i = i + 1
  }
  var out = show(w) + show(based)
  for v in ws {
    out = out + show(v)
  }
  out = out + show(map_get_or<Text, Wide>(by_name, \"a\", wide(0)))
  return out + text_of_f64(pair.first) + text_of_f64(pair.second) + text_of_int(pair.count) + text_of_int(ints_pair.first) + text_of_int(ints_pair.second)
}
";

#[test]
fn number_fields_made_by_each_constructor_are_updated_the_same_in_every_mode() {
    let ws = workspace(&format!("{SHOW}{FIELDS}"));
    for n in [0, 1, 3] {
        let text = check(&ws, "fields", &[int(n)], true).result.unwrap();
        assert!(text.contains(';') && !text.contains('!'), "{text}");
    }
}

/// The nesting limit inside the function value of a `list_update`, whose body is
/// written in place of its call: the body counts as one call, with and without a call
/// in it. `deep(n)` calls itself `n` times and then updates a list; the run stops at the
/// same depth with the same message and frames in the three modes, whether the body
/// calls nothing (machine code then does not count the call, since nothing reads the
/// count before the body ends) or calls a function.
const DEPTH: &str = "function leaf(q: P) -> P {
  return P { ..q, n: q.n + 1 }
}

function deep(n: I64, calls: I64) -> I64 {
  if n > 0 {
    return deep(n - 1, calls) + 1
  }
  var xs = [p(1), p(2)]
  if calls == 0 {
    xs = list_update<P>(xs, 0, fn(q: P) -> P { return P { ..q, n: q.n + 1 } })
  }
  if calls == 1 {
    xs = list_update<P>(xs, 0, fn(q: P) -> P { return leaf(q) })
  }
  if calls == 2 {
    xs = list_update<P>(xs, 0, fn(q: P) -> P {
      var ys = [q, q]
      ys = list_update<P>(ys, 1, fn(r: P) -> P { return P { ..r, n: r.n + 1 } })
      return ys[1]
    })
  }
  return xs[0].n
}
";

/// The depth at which a run of `deep(n, calls)` stops for the nesting limit, in the
/// three modes, or `None` when no depth up to `most` does.
fn first_stop(ws: &Workspace, calls: i64, most: i64) -> Option<i64> {
    let stops = |n: i64| {
        let entry = ws.lookup("t", "deep").unwrap();
        let args = vec![int(n), int(calls)];
        let (o, _) = modes::run_entry(ws, entry, args, Native::Typed, Some(STEP_CAP));
        o.result.is_err()
    };
    if !stops(most) {
        return None;
    }
    let (mut low, mut high) = (0, most);
    while low < high {
        let mid = (low + high) / 2;
        if stops(mid) {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    Some(low)
}

#[test]
fn the_nesting_limit_inside_a_function_value_written_in_place_is_the_same_in_every_mode() {
    let ws = workspace(&format!("{SHOW}{DEPTH}"));
    common::on_main_stack(|| {
        let mut at = Vec::new();
        for calls in 0..3 {
            let first = first_stop(&ws, calls, 200_000).expect("the nesting limit is reached");
            at.push(first);
            // The three modes agree at every depth around the limit: on the result
            // below it, and on the message and the frames at it and past it.
            for n in first - 3..=first + 2 {
                let o = agree(&ws, "deep", &[int(n), int(calls)], None);
                assert_eq!(o.result.is_err(), n >= first, "{n} with {calls}");
                if n >= first {
                    assert!(message(&o).contains("nested calls"), "{}", message(&o));
                }
            }
        }
        // A body counts as one call: with a call in it, or a body in it, the limit is
        // reached one call earlier.
        assert_eq!(at[1], at[0] - 1, "{at:?}");
        assert_eq!(at[2], at[0] - 1, "{at:?}");
    });
}

// Only an instruction in a loop relies on a fact, so the programs of one block above
// make every test in machine code. Each has a form here whose statements are the body
// of a loop of one pass: the same result, from code that relies on the facts.

/// `block` of `shared(how)`, with the updates and the holder in a loop of one pass.
fn shared_in_a_loop(how: usize) -> String {
    let (declare, hold, show) = HOLDERS[how];
    format!(
        "function block_loop() -> Text {{
  var xs = [p(1), p(2), p(3)]
  {declare}
  var once = 0
  while once < 1 {{
    xs = list_update<P>(xs, 1, fn(q: P) -> P {{ return bump(q) }})
    {hold}
    xs = list_update<P>(xs, 1, fn(q: P) -> P {{ return bump(q) }})
    xs = list_set<P>(xs, 0, p(9))
    xs = list_update<P>(xs, 2, fn(q: P) -> P {{ return bump(q) }})
    once = once + 1
  }}
  return ps(xs) + \"|\" + {show}
}}
"
    )
}

#[test]
fn a_list_shared_in_a_loop_of_one_pass_is_copied_as_in_one_block() {
    for how in 0..HOLDERS.len() {
        let ws = workspace(&format!("{SHOW}{}{}", shared(how), shared_in_a_loop(how)));
        let block = agree(&ws, "block", &[], None).result.unwrap();
        let looped = check(&ws, "block_loop", &[], true).result.unwrap();
        assert_eq!(looped, block, "holder {how}");
        let expected = "[9:0.5:9 4:2.5:2 4:1.5:3 ]|[1:0.5:1 3:1.5:2 3:0.5:3 ]";
        assert!(looped.contains(expected), "holder {how}: {looped}");
    }
}

/// `join` and `shrink` of `LENGTHS` in a loop of one pass.
const LENGTH_LOOPS: &str = "function join_loop(c: I64, i: I64) -> Text {
  var xs = [10, 20, 30]
  var out = 0
  var kept: List<I64> = []
  var once = 0
  while once < 1 {
    xs = list_set<I64>(xs, 0, 11)
    if c == 1 {
      if i < 3 {
        out = xs[i]
      }
    }
    if c == 2 {
      kept = xs
    }
    out = out + xs[i]
    xs = list_set<I64>(xs, i, out)
    once = once + 1
  }
  return text_of_int(out) + ints(xs) + ints(kept)
}

function shrink_once(drop: I64, i: I64) -> Text {
  var xs = [10, 20, 30, 40]
  var out = \"\"
  var once = 0
  while once < 1 {
    xs = list_set<I64>(xs, 0, 11)
    out = text_of_int(xs[i])
    if drop == 1 {
      xs = list_remove<I64>(xs, 3)
    }
    if drop == 2 {
      xs = list_slice<I64>(xs, 0, 2)
    }
    if drop == 3 {
      xs = [7]
    }
    if drop == 4 {
      xs = list_reverse<I64>(xs)
    }
    out = out + text_of_int(xs[i])
    xs = list_set<I64>(xs, i, 5)
    once = once + 1
  }
  return out + ints(xs)
}
";

#[test]
fn a_join_and_a_shorter_list_in_a_loop_of_one_pass_test_what_one_side_did_not() {
    let ws = workspace(&format!("{SHOW}{LENGTHS}{LENGTH_LOOPS}"));
    for c in 0..3 {
        for i in 0..4 {
            let args = [int(c), int(i)];
            let block = agree(&ws, "join", &args, None);
            let looped = check(&ws, "join_loop", &args, i < 3);
            assert_eq!(looped.result.is_ok(), block.result.is_ok(), "{c} {i}");
            match (&looped.result, &block.result) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "{c} {i}"),
                _ => assert_eq!(message(&looped), message(&block), "{c} {i}"),
            }
        }
    }
    for drop in 0..=4 {
        for i in 0..4 {
            let args = [int(drop), int(i)];
            let block = agree(&ws, "shrink", &args, None);
            let looped = check(&ws, "shrink_once", &args, block.result.is_ok());
            match (&looped.result, &block.result) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "{drop} {i}"),
                _ => assert_eq!(message(&looped), message(&block), "{drop} {i}"),
            }
        }
    }
}

/// `twice` and `mixed` of `GENERIC` in a loop of one pass, and the callers of both.
const GENERIC_LOOPS: &str = "function twice_loop<T>(xs: List<T>, i: I64, j: I64, x: T) -> List<T> {
  var ys = list_push<T>(xs, x)
  var once = 0
  while once < 1 {
    const a = ys[i]
    const b = ys[j]
    ys = list_set<T>(ys, i, b)
    ys = list_set<T>(ys, j, a)
    ys = list_update<T>(ys, i, fn(v: T) -> T { return v })
    once = once + 1
  }
  return list_push<T>(ys, ys[i])
}

function mixed_loop<T>(xs: List<T>, i: I64) -> List<T> {
  var ys = xs
  const first = ys[0]
  var once = 0
  while once < 1 {
    ys = list_update<T>(ys, i, fn(v: T) -> T { return first })
    const a = ys[i]
    ys = list_update<T>(ys, 0, fn(v: T) -> T { return a })
    once = once + 1
  }
  return list_push<T>(ys, ys[i])
}

function twice_numbers(i: I64, j: I64, looped: Bool) -> Text {
  const xs = [1, 2, 3]
  const fs = [0.5, 1.5]
  const got = if looped { twice_loop<I64>(xs, i, j, 9) } else { twice<I64>(xs, i, j, 9) }
  const halves = if looped { twice_loop<F64>(fs, i, j, 2.5) } else { twice<F64>(fs, i, j, 2.5) }
  var out = ints(got)
  for f in halves {
    out = out + text_of_f64(f)
  }
  return out + ints(xs)
}

function twice_texts(i: I64, j: I64, looped: Bool) -> Text {
  const ts = [\"a\", \"b\", \"c\"]
  const got = if looped { twice_loop<Text>(ts, i, j, \"z\") } else { twice<Text>(ts, i, j, \"z\") }
  return texts(got) + texts(ts)
}

function mixed_numbers(i: I64, looped: Bool) -> Text {
  const xs = [1, 2, 3]
  const got = if looped { mixed_loop<I64>(xs, i) } else { mixed<I64>(xs, i) }
  return ints(got) + ints(xs)
}

function mixed_texts(i: I64, looped: Bool) -> Text {
  const ts = [\"a\", \"b\", \"c\"]
  const got = if looped { mixed_loop<Text>(ts, i) } else { mixed<Text>(ts, i) }
  return texts(got) + texts(ts)
}
";

/// Checks `t.name` with `args` and then `true`, the form in a loop, at every step limit,
/// against the same with `false`, the form of one block.
fn same_in_a_loop(ws: &Workspace, name: &str, args: &[Value]) {
    let with = |looped: bool| {
        let mut all = args.to_vec();
        all.push(Value::Bool(looped));
        all
    };
    let block = agree(ws, name, &with(false), None);
    let looped = check(ws, name, &with(true), block.result.is_ok());
    match (&looped.result, &block.result) {
        (Ok(a), Ok(b)) => assert_eq!(a, b, "{name}({args:?})"),
        _ => assert_eq!(message(&looped), message(&block), "{name}({args:?})"),
    }
}

#[test]
fn twice_in_a_loop_of_one_pass_runs_the_code_made_with_no_facts_on_a_flat_list() {
    let ws = workspace(&format!("{SHOW}{GENERIC}{GENERIC_LOOPS}"));
    for (i, j) in [(0, 1), (1, 1), (2, 0), (0, 4), (-1, 0)] {
        same_in_a_loop(&ws, "twice_numbers", &[int(i), int(j)]);
        same_in_a_loop(&ws, "twice_texts", &[int(i), int(j)]);
    }
}

#[test]
fn mixed_in_a_loop_of_one_pass_runs_the_code_made_with_no_facts_on_a_flat_list() {
    let ws = workspace(&format!("{SHOW}{GENERIC}{GENERIC_LOOPS}"));
    for i in [0, 1, 2, 3] {
        same_in_a_loop(&ws, "mixed_numbers", &[int(i)]);
        same_in_a_loop(&ws, "mixed_texts", &[int(i)]);
    }
}

/// A list instruction in the test of a loop, which machine code writes at the top of
/// the loop and again at the bottom of each pass (plan 099): `drain` reads a list of
/// numbers there, and `fill` a list of lists. With `touched`, the list of `drain` went
/// through a generic function that takes an element out and puts it back, so it may be
/// a list of values that holds numbers, for which the read in the test takes its runtime
/// call in every pass. At `bad`, the index of the next test is outside the list. `spin`
/// is generic and reads its list in the test of its loop, so on a list of numbers that
/// read takes its runtime call at the top and at the bottom, finds the list flat, and
/// goes on in the second copy of the code.
const IN_THE_TEST: &str = "function touch<T>(xs: List<T>) -> List<T> {
  return list_update<T>(xs, 0, fn(v: T) -> T { return v })
}

function drain(n: I64, touched: Bool, bad: I64) -> Text {
  var ys = [3, 2, 4]
  if touched {
    ys = touch<I64>(ys)
  }
  ys = list_set<I64>(ys, 0, n)
  var t = 0
  var i = 0
  while ys[i] > 0 {
    ys = list_set<I64>(ys, i, ys[i] - 1)
    t = t + ys[i] + 1
    i = (i + 1) % 3
    if t == bad {
      i = 7
    }
  }
  return ints(ys) + text_of_int(t)
}

function keep<T>(v: T, left: I64) -> Bool {
  return left > 0 && list_length<T>([v]) == 1
}

function spin<T>(xs: List<T>, n: I64, bad: I64) -> List<T> {
  var ys = list_push<T>(xs, xs[0])
  var left = n
  var i = 0
  while keep<T>(ys[i], left) {
    ys = list_set<T>(ys, i, ys[(i + 1) % 3])
    left = left - 1
    i = (i + 1) % 3
    if left == bad {
      i = 9
    }
  }
  return ys
}

function spun(n: I64, bad: I64) -> Text {
  return ints(spin<I64>([1, 2, 3], n, bad)) + texts(spin<Text>([\"a\", \"b\", \"c\"], n, bad))
}

function fill(n: I64) -> Text {
  var rows: List<List<I64>> = [[], [1]]
  var i = 0
  while list_length<I64>(rows[i]) < n {
    const at = i
    rows = list_update<List<I64>>(rows, at, fn(r: List<I64>) -> List<I64> { return list_push<I64>(r, at) })
    i = (i + 1) % 2
  }
  var out = \"\"
  for r in rows {
    out = out + ints(r)
  }
  return out
}
";

#[test]
fn a_list_read_in_the_test_of_a_loop_agrees_at_the_top_and_at_the_bottom_of_a_pass() {
    let ws = workspace(&format!("{SHOW}{IN_THE_TEST}"));
    for touched in [false, true] {
        for n in [0, 1, 3] {
            check(&ws, "drain", &[int(n), Value::Bool(touched), int(-1)], true);
        }
        for bad in [3, 9] {
            let o = check(
                &ws,
                "drain",
                &[int(3), Value::Bool(touched), int(bad)],
                false,
            );
            assert_eq!(message(&o), "index 7 is outside the list (length 3)");
        }
    }
    for n in 0..4 {
        check(&ws, "fill", &[int(n)], true);
    }
    for n in [0, 1, 4] {
        check(&ws, "spun", &[int(n), int(-1)], true);
    }
    for bad in [3, 1] {
        let o = check(&ws, "spun", &[int(4), int(bad)], false);
        assert_eq!(message(&o), "index 9 is outside the list (length 4)");
    }
}

/// A function with proved sites and facts about a list: `scale` divides by `d`, which
/// its `requires` makes positive, so the division has no check of zero, and a call with a
/// constant enters it after the `requires` (plan 097); its loop sets an element it read,
/// so the set relies on the kind and the index of the read. `n` passes; the list has
/// four elements. `pick` is the same in a generic function, which on a list of numbers
/// goes on in the second copy of its code.
const PROVED: &str = "function touch<T>(xs: List<T>) -> List<T> {
  return list_update<T>(xs, 0, fn(v: T) -> T { return v })
}

function scale(xs: List<I64>, d: I64, n: I64) -> List<I64>
requires d > 0
{
  var ys = list_push<I64>(xs, 7)
  var i = 0
  while i < n {
    ys = list_set<I64>(ys, i, ys[i] / d + ys[i] % d)
    i = i + 1
  }
  return ys
}

function pick<T>(xs: List<T>, d: I64, n: I64) -> List<T>
requires d > 0
{
  var ys = list_push<T>(xs, xs[0])
  var i = 0
  while i < n {
    ys = list_set<T>(ys, i, ys[(i + 6 / d) % 4])
    i = i + 1
  }
  return ys
}

function picked(n: I64) -> Text {
  return ints(pick<I64>([8, 9, 10], 2, n)) + texts(pick<Text>([\"a\", \"b\", \"c\"], 3, n))
}

function scaled(d: I64, n: I64, touched: Bool) -> Text {
  var xs = [8, 9, 10]
  if touched {
    xs = touch<I64>(xs)
  }
  if d > 0 {
    return ints(scale(xs, d, n)) + ints(scale([20, 30, 40], 2, n))
  }
  return ints(scale(xs, d, n))
}
";

#[test]
fn a_function_with_proved_sites_and_list_facts_agrees_with_and_without_the_audit() {
    for audited in [false, true] {
        let mut ws = workspace(&format!("{SHOW}{PROVED}"));
        if audited {
            ws.audit_proofs();
        }
        for touched in [false, true] {
            for n in [0, 2, 4] {
                check(&ws, "scaled", &[int(3), int(n), Value::Bool(touched)], true);
            }
            let o = check(
                &ws,
                "scaled",
                &[int(3), int(5), Value::Bool(touched)],
                false,
            );
            assert_eq!(message(&o), "index 4 is outside the list (length 4)");
            let o = check(
                &ws,
                "scaled",
                &[int(0), int(2), Value::Bool(touched)],
                false,
            );
            assert!(message(&o).contains("requires"), "{}", message(&o));
        }
        for n in [0, 1, 4] {
            check(&ws, "picked", &[int(n)], true);
        }
        let o = check(&ws, "picked", &[int(5)], false);
        assert_eq!(message(&o), "index 4 is outside the list (length 4)");
    }
}

#[test]
fn the_programs_of_the_second_copy_agree_in_a_workspace_that_audits_proofs() {
    let mut ws = workspace(&format!("{SHOW}{GENERIC}{GENERIC_LOOPS}"));
    ws.audit_proofs();
    for (i, j) in [(0, 1), (2, 0), (0, 4)] {
        same_in_a_loop(&ws, "twice_numbers", &[int(i), int(j)]);
        same_in_a_loop(&ws, "twice_texts", &[int(i), int(j)]);
        let ok = j < 4;
        check(&ws, "numbers", &[int(i), int(j)], ok);
        check(&ws, "owned", &[int(i), int(j)], ok);
    }
    let mut ws = workspace(&format!("{SHOW}{IN_THE_TEST}"));
    ws.audit_proofs();
    for touched in [false, true] {
        check(&ws, "drain", &[int(3), Value::Bool(touched), int(-1)], true);
    }
    let mut ws = workspace(&format!("{SHOW}{}", shared(0)));
    ws.audit_proofs();
    check(&ws, "loop", &[int(1)], true);
}

/// A program with effects whose loop takes the second copy of its code in every pass:
/// `round` of `GENERIC` on a list of numbers, as many passes as `random_below` says.
const RECORDED: &str = "function main() -> Unit
effects { io, random }
{
  var xs = [1, 2, 3]
  var ts = [\"a\", \"b\", \"c\"]
  var i = 0
  while i < 5 {
    const passes = random_below(3)
    xs = round<I64>(xs, passes)
    ts = round<Text>(ts, passes)
    print(ints(xs) + texts(ts))
    i = i + 1
  }
}
";

#[test]
fn a_run_that_takes_the_second_copy_is_recorded_and_replayed_the_same_in_every_mode() {
    use common::owned::{record, replay};
    let ws = workspace(&format!("{SHOW}{GENERIC}{RECORDED}"));
    let modes = [Native::Off, Native::Tir, Native::Typed];
    for from in modes {
        let (trace, out, status) = record(&ws, from);
        assert_eq!(status, 0);
        assert_eq!(trace.matches("random_below").count(), 5, "{trace}");
        let text = String::from_utf8(out.clone()).unwrap();
        assert_eq!(text.lines().count(), 5, "{text}");
        for to in modes {
            assert_eq!(replay(&ws, to, &trace), out, "{from:?} replayed in {to:?}");
        }
    }
}
