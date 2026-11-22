//! Recordings made before plan 103 replay after it. Each program here has tasks and
//! loops over lists that plan 103 changed the machine code of (checks before the loop,
//! a list in registers, steps counted together). Its trace was recorded with the
//! binary of commit 9fa4a6c, the head of plan 102, by
//! `rift run --tasks 1 --record run.trace t.rift`, and is kept here as text with what
//! that run printed. A replay in each mode must read the whole trace without a
//! divergence and print the same: a step counted in another place, or a task that
//! gave way at another point, would make an effect or a channel operation come in
//! another order than the trace has.

mod common;

use common::modes;
use rift::host::{ReplayHost, read_trace};
use rift::vm::{self, Limits, Native};

/// Replays `trace` of the program `text` in `mode` on one thread and returns what the
/// run printed, after checking that it ended well and read the trace as recorded.
fn replay(text: &str, trace: &str, mode: Native) -> String {
    let ws = modes::workspace(&[("t.rift", text)]);
    let main = vm::find_entry(&ws, None).unwrap();
    let trace = read_trace(trace).expect("the trace is one that this version reads");
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, trace);
    let limits = Limits {
        max_steps: Some(3_000_000),
        native: mode,
        tasks: 1,
    };
    let r = vm::run(&ws, main, Vec::new(), &mut host, limits);
    let diverged = host.divergence.is_some();
    drop(host);
    assert!(r.is_ok(), "{mode:?}: {:?}", r.err().map(|t| t.message));
    assert!(!diverged, "{mode:?}: the replay diverged");
    String::from_utf8(out).unwrap()
}

/// Two tasks that write lists in loops and send on channels of one place, which the entry
/// reads in turn.
const TWO_WRITERS: &str = r##"module t

function work(c: Channel<I64>, id: I64, rounds: I64, n: I64) -> I64 {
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
"##;

/// The trace of `TWO_WRITERS` at commit 9fa4a6c.
const TWO_WRITERS_TRACE: &str = r##"{"rift_trace":1,"version":"0.0.1","entry":"t.main","program":"9f24e350d63108cb","returned":{"ok":true}}
{"channel":"#1","op":"send","n":1,"task":"1"}
{"channel":"#1","op":"receive","n":1}
{"channel":"#1","op":"send","n":2,"task":"1"}
{"channel":"#2","op":"send","n":1,"task":"2"}
{"channel":"#2","op":"receive","n":1}
{"effect":"print","args":["3003"],"result":null}
{"channel":"#1","op":"receive","n":2}
{"channel":"#2","op":"send","n":2,"task":"2"}
{"channel":"#1","op":"send","n":3,"task":"1"}
{"channel":"#2","op":"receive","n":2}
{"effect":"print","args":["6011"],"result":null}
{"channel":"#1","op":"receive","n":3}
{"channel":"#2","op":"send","n":3,"task":"2"}
{"channel":"#1","op":"send","n":4,"task":"1"}
{"channel":"#2","op":"receive","n":3}
{"effect":"print","args":["9026"],"result":null}
{"channel":"#1","op":"receive","n":4}
{"channel":"#2","op":"send","n":4,"task":"2"}
{"channel":"#1","op":"send","n":5,"task":"1"}
{"channel":"#2","op":"receive","n":4}
{"effect":"print","args":["12050"],"result":null}
{"channel":"#1","op":"receive","n":5}
{"channel":"#2","op":"send","n":5,"task":"2"}
{"channel":"#1","op":"send","n":6,"task":"1"}
{"channel":"#2","op":"receive","n":5}
{"effect":"print","args":["15085"],"result":null}
{"channel":"#1","op":"receive","n":6}
{"channel":"#2","op":"send","n":6,"task":"2"}
{"channel":"#2","op":"receive","n":6}
{"effect":"print","args":["18133"],"result":null}
{"effect":"print","args":["48"],"result":null}
"##;

/// What that run printed.
const TWO_WRITERS_PRINTED: &str = r##"3003
6011
9026
12050
15085
18133
48
"##;

/// Eight tasks that each push to a list and set its elements in loops, print, and return,
/// and an entry that waits for each.
const SQUARES: &str = r##"module t

function squares(n: I64) -> I64
effects { io }
{
  var xs: List<I64> = []
  var i = 0
  while i < n {
    xs = list_push<I64>(xs, i)
    i = i + 1
  }
  i = 0
  while i < n {
    xs = list_set<I64>(xs, i, i * i)
    i = i + 1
  }
  print(text_of_int(xs[n - 1]))
  return xs[n - 1]
}

function main() -> Unit
effects { io }
{
  var tasks: List<Task<I64>> = []
  for k in list_range(1, 9) {
    tasks = list_push<Task<I64>>(tasks, spawn squares(k * 50))
  }
  var s = 0
  for t in tasks {
    s = s + wait<I64>(t)
  }
  print(text_of_int(s))
}
"##;

/// The trace of `SQUARES` at commit 9fa4a6c.
const SQUARES_TRACE: &str = r##"{"rift_trace":1,"version":"0.0.1","entry":"t.main","program":"e4f3077b5c8f0860","returned":{"ok":true}}
{"effect":"print","args":["2401"],"result":null,"task":"1"}
{"effect":"print","args":["9801"],"result":null,"task":"2"}
{"effect":"print","args":["22201"],"result":null,"task":"3"}
{"effect":"print","args":["39601"],"result":null,"task":"4"}
{"effect":"print","args":["62001"],"result":null,"task":"5"}
{"effect":"print","args":["89401"],"result":null,"task":"6"}
{"effect":"print","args":["121801"],"result":null,"task":"7"}
{"effect":"print","args":["159201"],"result":null,"task":"8"}
{"effect":"print","args":["506408"],"result":null}
"##;

/// What that run printed.
const SQUARES_PRINTED: &str = r##"2401
9801
22201
39601
62001
89401
121801
159201
506408
"##;

/// Five producers that set a list of `Bool` in a loop and send on one channel of two
/// places in some passes, and five consumers that receive and print.
const PRODUCERS: &str = r##"module t

function produce(c: Channel<I64>, k: I64) -> I64 {
  var marks: List<Bool> = []
  var i = 0
  while i < 40 {
    marks = list_push<Bool>(marks, false)
    i = i + 1
  }
  i = 0
  while i < 40 {
    marks = list_set<Bool>(marks, i, true)
    if i % 10 == 0 {
      send<I64>(c, k * 100 + i)
    }
    i = i + 1
  }
  return list_length<Bool>(marks)
}

function consume(c: Channel<I64>) -> I64
effects { io }
{
  var sum = 0
  for _ in list_range(0, 4) {
    match receive<I64>(c) {
      Some(v) => {
        sum = sum + v
      }
      None => {
        sum = sum - 1000000
      }
    }
  }
  print(text_of_int(sum))
  return sum
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(2)
  var tasks: List<Task<I64>> = []
  for k in list_range(0, 5) {
    tasks = list_push<Task<I64>>(tasks, spawn produce(c, k))
    tasks = list_push<Task<I64>>(tasks, spawn consume(c))
  }
  var total = 0
  for t in tasks {
    total = total + wait<I64>(t)
  }
  print(text_of_int(total))
}
"##;

/// The trace of `PRODUCERS` at commit 9fa4a6c.
const PRODUCERS_TRACE: &str = r##"{"rift_trace":1,"version":"0.0.1","entry":"t.main","program":"b91440ca1b40e918","returned":{"ok":true}}
{"channel":"#1","op":"send","n":1,"task":"1"}
{"channel":"#1","op":"send","n":2,"task":"1"}
{"channel":"#1","op":"receive","n":1,"task":"2"}
{"channel":"#1","op":"receive","n":2,"task":"2"}
{"channel":"#1","op":"send","n":3,"task":"1"}
{"channel":"#1","op":"send","n":4,"task":"1"}
{"channel":"#1","op":"receive","n":3,"task":"2"}
{"channel":"#1","op":"receive","n":4,"task":"2"}
{"effect":"print","args":["60"],"result":null,"task":"2"}
{"channel":"#1","op":"send","n":5,"task":"3"}
{"channel":"#1","op":"send","n":6,"task":"3"}
{"channel":"#1","op":"receive","n":5,"task":"4"}
{"channel":"#1","op":"receive","n":6,"task":"4"}
{"channel":"#1","op":"send","n":7,"task":"3"}
{"channel":"#1","op":"send","n":8,"task":"3"}
{"channel":"#1","op":"receive","n":7,"task":"4"}
{"channel":"#1","op":"receive","n":8,"task":"4"}
{"effect":"print","args":["460"],"result":null,"task":"4"}
{"channel":"#1","op":"send","n":9,"task":"5"}
{"channel":"#1","op":"send","n":10,"task":"5"}
{"channel":"#1","op":"receive","n":9,"task":"6"}
{"channel":"#1","op":"receive","n":10,"task":"6"}
{"channel":"#1","op":"send","n":11,"task":"5"}
{"channel":"#1","op":"send","n":12,"task":"5"}
{"channel":"#1","op":"receive","n":11,"task":"6"}
{"channel":"#1","op":"receive","n":12,"task":"6"}
{"effect":"print","args":["860"],"result":null,"task":"6"}
{"channel":"#1","op":"send","n":13,"task":"7"}
{"channel":"#1","op":"send","n":14,"task":"7"}
{"channel":"#1","op":"receive","n":13,"task":"8"}
{"channel":"#1","op":"receive","n":14,"task":"8"}
{"channel":"#1","op":"send","n":15,"task":"7"}
{"channel":"#1","op":"send","n":16,"task":"7"}
{"channel":"#1","op":"receive","n":15,"task":"8"}
{"channel":"#1","op":"receive","n":16,"task":"8"}
{"effect":"print","args":["1260"],"result":null,"task":"8"}
{"channel":"#1","op":"send","n":17,"task":"9"}
{"channel":"#1","op":"send","n":18,"task":"9"}
{"channel":"#1","op":"receive","n":17,"task":"10"}
{"channel":"#1","op":"receive","n":18,"task":"10"}
{"channel":"#1","op":"send","n":19,"task":"9"}
{"channel":"#1","op":"send","n":20,"task":"9"}
{"channel":"#1","op":"receive","n":19,"task":"10"}
{"channel":"#1","op":"receive","n":20,"task":"10"}
{"effect":"print","args":["1660"],"result":null,"task":"10"}
{"effect":"print","args":["4500"],"result":null}
"##;

/// What that run printed.
const PRODUCERS_PRINTED: &str = r##"60
460
860
1260
1660
4500
"##;

#[test]
fn three_programs_with_tasks_replay_the_traces_recorded_before_plan_103() {
    let recorded = [
        (TWO_WRITERS, TWO_WRITERS_TRACE, TWO_WRITERS_PRINTED),
        (SQUARES, SQUARES_TRACE, SQUARES_PRINTED),
        (PRODUCERS, PRODUCERS_TRACE, PRODUCERS_PRINTED),
    ];
    for (k, (text, trace, printed)) in recorded.into_iter().enumerate() {
        for mode in [Native::Typed, Native::Tir, Native::Off] {
            assert_eq!(
                replay(text, trace, mode),
                printed,
                "program {k} in {mode:?}"
            );
        }
    }
}
