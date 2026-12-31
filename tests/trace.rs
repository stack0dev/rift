//! `rift trace` (plan 091): a replay with an observer lists what each task did, with the
//! values of channel messages, the function of each task, and the place of each
//! operation, in every mode and on any number of threads.

mod common;

use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use common::modes::*;
use common::{TestDir, connect};

use rift::host::{LiveHost, ReplayHost, Returned, Trace, read_trace, write_trace};
use rift::json::{self, Json};
use rift::observe::{self, Format, Query};
use rift::store::Workspace;
use rift::tasks::TaskId;
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Holds the other tests of this file back while it lives: a replay checks that it opened
/// no socket, and the recordings of servers open sockets.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn limits(native: Native, tasks: usize) -> Limits {
    Limits {
        max_steps: None,
        native,
        tasks,
    }
}

/// The text of a trace of the run `r` of `ws`'s `main`, whose host recorded `entries`.
fn trace_text(
    ws: &Workspace,
    entries: Vec<rift::host::TraceEntry>,
    r: &Result<Value, Trap>,
) -> String {
    write_trace(&Trace {
        entry: "t.main".into(),
        program: ws.program_hash(),
        entries,
        returned: r.as_ref().ok().map(Returned::of_value),
        waiting: r.as_ref().is_err_and(|t| !t.waiting.is_empty()),
        stopped: None,
    })
}

/// Records a run of `main` in `mode` on `tasks` threads: its result and its trace.
fn record(ws: &Workspace, mode: Native, tasks: usize) -> (Result<Value, Trap>, String) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, true);
    let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, tasks));
    let entries = host.recorded.take().unwrap();
    drop(host);
    let text = trace_text(ws, entries, &r);
    (r, text)
}

/// Which events of a whole listing a query should choose.
type Keep = Box<dyn Fn(&Json) -> bool>;

fn query() -> Query {
    Query {
        context: observe::CONTEXT,
        ..Query::default()
    }
}

/// The events `q` chooses of a replay of `trace` in `mode` on `tasks` threads, one JSON
/// line each.
fn events(ws: &Workspace, trace: &str, mode: Native, tasks: usize, q: &Query) -> Vec<String> {
    let main = vm::find_entry(ws, None).unwrap();
    let trace = read_trace(trace).unwrap();
    let opened = rift::net::opened();
    let listing = observe::replay(ws, main, trace, limits(mode, tasks), observe::VALUE_BYTES);
    assert_eq!(rift::net::opened(), opened, "the replay opened a socket");
    observe::lines(&listing, q, Format::Json)
}

fn parsed(lines: &[String]) -> Vec<Json> {
    lines.iter().map(|l| json::parse(l).unwrap()).collect()
}

fn text(j: &Json, key: &str) -> String {
    match j.get(key) {
        Some(Json::Str(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// `main` spawns a worker that prints and sends two messages, receives them, closes the
/// channel, receives from it closed, and waits for the worker.
const EVERY_KIND: &str = "type Msg = union {
  Count(Text)
  Add(Text, I64)
}

function worker(id: I64, name: Text, out: Channel<Msg>) -> I64
effects { io }
{
  print(\"worker \" + name)
  send<Msg>(out, Msg.Count(name))
  send<Msg>(out, Msg.Add(name, id))
  return id * 10
}

function main() -> Unit
effects { io }
{
  const c = channel<Msg>(4)
  const a = spawn worker(7, \"a\", c)
  var n = 0
  while n < 2 {
    match receive<Msg>(c) {
      Some(_) => {
        n = n + 1
      }
      None => {
        n = 2
      }
    }
  }
  close<Msg>(c)
  const last = receive<Msg>(c)
  match last {
    Some(_) => {
      print(\"more\")
    }
    None => {
      print(\"closed\")
    }
  }
  print(text_of_int(wait<I64>(a)))
}
";

/// The place `at` of an event: the first line of `t.rift` that holds `needle`, at the
/// column where `needle` starts.
fn at(src: &str, function: &str, needle: &str) -> String {
    at_in(src, function, needle, needle)
}

/// The place `at` of an event: the first line of `t.rift` that holds `line_needle`, at the
/// column where `token` starts in it.
fn at_in(src: &str, function: &str, line_needle: &str, token: &str) -> String {
    let (k, line) = (src.lines().enumerate())
        .find(|(_, l)| l.contains(line_needle))
        .unwrap_or_else(|| panic!("no line holds {line_needle:?}"));
    let column = line.find(token).unwrap() + 1;
    format!(
        "\"at\":{{\"function\":\"t.{function}\",\"file\":\"t.rift\",\"line\":{},\"column\":{column}}}",
        k + 1
    )
}

#[test]
fn every_kind_of_event_has_its_fields_in_every_mode() {
    let _s = serial();
    let src = program(EVERY_KIND);
    let ws = workspace(&[("t.rift", &src)]);
    let worker = r##""task":"1","fn":"t.worker","fn_args":["7","\"a\"",null]"##;
    let main = r##""task":"","fn":"t.main""##;
    let expected = [
        format!(
            r##"{{"seq":1,{main},"kind":"spawn",{},"child":"1","child_fn":"t.worker(7, \"a\", _)"}}"##,
            at(&src, "main", "spawn worker")
        ),
        format!(
            r##"{{"seq":2,{worker},"kind":"effect",{},"effect":"print","args":["worker a"],"result":null,"trace_line":2}}"##,
            at(&src, "worker", "print(\"worker")
        ),
        format!(
            r##"{{"seq":3,{worker},"kind":"send",{},"channel":"#1","n":1,"value":"Msg.Count(\"a\")","to":"","trace_line":3}}"##,
            at(&src, "worker", "send<Msg>(out, Msg.Count")
        ),
        format!(
            r##"{{"seq":4,{worker},"kind":"send",{},"channel":"#1","n":2,"value":"Msg.Add(\"a\", 7)","to":"","trace_line":4}}"##,
            at(&src, "worker", "send<Msg>(out, Msg.Add")
        ),
        format!(r##"{{"seq":5,{worker},"kind":"return","result":"70"}}"##),
        format!(
            r##"{{"seq":6,{main},"kind":"receive",{},"channel":"#1","n":1,"value":"Msg.Count(\"a\")","from":"1","trace_line":5}}"##,
            at(&src, "main", "receive<Msg>(c) {")
        ),
        format!(
            r##"{{"seq":7,{main},"kind":"receive",{},"channel":"#1","n":2,"value":"Msg.Add(\"a\", 7)","from":"1","trace_line":6}}"##,
            at(&src, "main", "receive<Msg>(c) {")
        ),
        format!(
            r##"{{"seq":8,{main},"kind":"close",{},"channel":"#1","n":3,"trace_line":7}}"##,
            at(&src, "main", "close<Msg>")
        ),
        format!(
            r##"{{"seq":9,{main},"kind":"receive",{},"channel":"#1","n":3,"trace_line":8}}"##,
            at_in(&src, "main", "const last", "receive")
        ),
        format!(
            r##"{{"seq":10,{main},"kind":"effect",{},"effect":"print","args":["closed"],"result":null,"trace_line":9}}"##,
            at(&src, "main", "print(\"closed")
        ),
        format!(
            r##"{{"seq":11,{main},"kind":"wait",{},"waited":"1"}}"##,
            at(&src, "main", "wait<I64>(a)")
        ),
        format!(
            r##"{{"seq":12,{main},"kind":"effect",{},"effect":"print","args":["70"],"result":null,"trace_line":10}}"##,
            at(&src, "main", "print(text_of_int(wait")
        ),
        format!(r##"{{"seq":13,{main},"kind":"return","result":"()"}}"##),
    ];
    for mode in MODES {
        let (r, trace) = record(&ws, mode, 1);
        assert!(r.is_ok(), "{mode:?}: {:?}", r.err().map(|t| t.message));
        for tasks in [1, 8] {
            let got = events(&ws, &trace, mode, tasks, &query());
            assert_eq!(got, expected, "{mode:?} on {tasks}");
        }
    }
}

/// Four workers each send three messages on one channel and the entry receives the
/// twelve; each worker then sends its sum on a channel of its own.
const WORKERS: &str = "function worker(k: I64, out: Channel<I64>, back: Channel<I64>) -> Unit
effects { io }
{
  var sum = 0
  for i in list_range(0, 3) {
    send<I64>(out, k * 10 + i)
    sum = sum + i
  }
  print(\"worker \" + text_of_int(k))
  send<I64>(back, sum)
}

function main() -> Unit
effects { io }
{
  const out = channel<I64>(2)
  var backs: List<Channel<I64>> = []
  var tasks: List<Task<Unit>> = []
  for k in list_range(0, 4) {
    const back = channel<I64>(1)
    backs = list_push<Channel<I64>>(backs, back)
    tasks = list_push<Task<Unit>>(tasks, spawn worker(k, out, back))
  }
  var total = 0
  for _ in list_range(0, 12) {
    match receive<I64>(out) {
      Some(v) => {
        total = total + v
      }
      None => {}
    }
  }
  for b in backs {
    match receive<I64>(b) {
      Some(v) => {
        total = total + v
      }
      None => {}
    }
  }
  for t in tasks {
    wait<Unit>(t)
  }
  print(text_of_int(total))
}
";

#[test]
fn the_events_are_the_same_on_one_and_eight_threads_and_on_twenty_runs() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(WORKERS))]);
    let (r, trace) = record(&ws, Native::from_env(), 8);
    assert!(r.is_ok(), "{:?}", r.err().map(|t| t.message));
    let first = events(&ws, &trace, Native::from_env(), 1, &query());
    let kinds: Vec<String> = parsed(&first).iter().map(|j| text(j, "kind")).collect();
    for kind in ["spawn", "send", "receive", "effect", "wait", "return"] {
        assert!(kinds.iter().any(|k| k == kind), "no {kind}: {first:#?}");
    }
    for mode in MODES {
        for tasks in [1, 8] {
            for k in 0..20 {
                let got = events(&ws, &trace, mode, tasks, &query());
                assert_eq!(got, first, "{mode:?} on {tasks}, run {k}");
            }
        }
    }
}

#[test]
fn each_filter_and_pairs_of_filters_choose_their_events() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(WORKERS))]);
    let (r, trace) = record(&ws, Native::from_env(), 8);
    assert!(r.is_ok());
    let mode = Native::from_env();
    let all = parsed(&events(&ws, &trace, mode, 1, &query()));
    let pick = |q: Query| parsed(&events(&ws, &trace, mode, 1, &q));
    let seqs =
        |js: &[Json]| -> Vec<u64> { js.iter().map(|j| text(j, "seq").parse().unwrap()).collect() };
    let with = |f: &dyn Fn(&Json) -> bool| -> Vec<u64> {
        let kept: Vec<Json> = all.iter().filter(|j| f(j)).cloned().collect();
        seqs(&kept)
    };
    let task2 = TaskId::parse("2").unwrap();

    let only_2 = pick(Query {
        tasks: vec![task2.clone()],
        ..query()
    });
    assert_eq!(seqs(&only_2), with(&|j| text(j, "task") == "2"));
    assert!(!only_2.is_empty());

    let workers = pick(Query {
        func: Some("worker".into()),
        ..query()
    });
    assert_eq!(seqs(&workers), with(&|j| text(j, "fn") == "t.worker"));
    let qualified = pick(Query {
        func: Some("t.worker".into()),
        ..query()
    });
    assert_eq!(seqs(&qualified), seqs(&workers));

    let on_1 = pick(Query {
        channel: rift::channel::ChannelId::parse("#1"),
        ..query()
    });
    assert_eq!(seqs(&on_1), with(&|j| text(j, "channel") == "#1"));
    assert_eq!(on_1.len(), 24, "12 sends and 12 receives");

    let prints = pick(Query {
        effect: Some("print".into()),
        ..query()
    });
    assert_eq!(seqs(&prints), with(&|j| text(j, "effect") == "print"));
    assert_eq!(prints.len(), 5);

    let window = pick(Query {
        from: Some(5),
        to: Some(9),
        ..query()
    });
    assert_eq!(seqs(&window), [5, 6, 7, 8, 9]);

    let grep = pick(Query {
        grep: Some("worker 3".into()),
        ..query()
    });
    assert_eq!(seqs(&grep), with(&|j| j.to_string().contains("worker 3")));
    assert_eq!(grep.len(), 1);

    let limit = pick(Query {
        limit: Some(3),
        ..query()
    });
    assert_eq!(seqs(&limit), [1, 2, 3]);

    // One message: its send and its receive, which name each other.
    let receive = (all.iter())
        .find(|j| text(j, "kind") == "receive" && text(j, "from") == "3")
        .unwrap();
    let n: u64 = text(receive, "n").parse().unwrap();
    let message = (rift::channel::ChannelId::parse("#1").unwrap(), n);
    let one = pick(Query {
        message: Some(message.clone()),
        ..query()
    });
    // On 8 threads the receive's line can come before the send's: each end writes its line
    // after the operation, and the listing keeps the trace's order.
    let mut one = one;
    one.sort_by_key(|j| text(j, "kind") != "send");
    let ends: Vec<(String, String)> = one
        .iter()
        .map(|j| (text(j, "kind"), text(j, "task")))
        .collect();
    assert_eq!(
        ends,
        [
            ("send".to_string(), "3".to_string()),
            ("receive".into(), String::new())
        ]
    );
    assert_eq!(text(&one[0], "to"), "");
    assert_eq!(text(&one[1], "from"), "3");

    // Around a receive: the events of the receiver and of the sender.
    let center: u64 = text(receive, "seq").parse().unwrap();
    let around = pick(Query {
        around: Some(center),
        context: 3,
        ..query()
    });
    let tasks: std::collections::BTreeSet<String> =
        around.iter().map(|j| text(j, "task")).collect();
    assert_eq!(tasks, ["".to_string(), "3".to_string()].into());
    let theirs = with(&|j| ["", "3"].contains(&text(j, "task").as_str()));
    let i = theirs.iter().position(|&s| s == center).unwrap();
    assert_eq!(
        seqs(&around),
        theirs[i.saturating_sub(3)..(i + 4).min(theirs.len())]
    );

    // Pairs of filters: each event passes both.
    let pairs: Vec<(Query, Keep)> = vec![
        (
            Query {
                tasks: vec![task2.clone()],
                effect: Some("print".into()),
                ..query()
            },
            Box::new(|j: &Json| text(j, "task") == "2" && text(j, "effect") == "print"),
        ),
        (
            Query {
                channel: rift::channel::ChannelId::parse("#1"),
                to: Some(20),
                ..query()
            },
            Box::new(|j: &Json| {
                text(j, "channel") == "#1" && text(j, "seq").parse::<u64>().unwrap() <= 20
            }),
        ),
        (
            Query {
                func: Some("main".into()),
                from: Some(10),
                ..query()
            },
            Box::new(|j: &Json| {
                text(j, "fn") == "t.main" && text(j, "seq").parse::<u64>().unwrap() >= 10
            }),
        ),
        (
            Query {
                grep: Some("\"kind\":\"send\"".into()),
                tasks: vec![task2.clone()],
                ..query()
            },
            Box::new(|j: &Json| text(j, "kind") == "send" && text(j, "task") == "2"),
        ),
        (
            Query {
                message: Some(message.clone()),
                tasks: vec![TaskId::root()],
                ..query()
            },
            Box::new(move |j: &Json| {
                text(j, "kind") == "receive"
                    && text(j, "channel") == "#1"
                    && text(j, "n") == n.to_string()
            }),
        ),
    ];
    for (q, keep) in pairs {
        let got = pick(q.clone());
        assert!(!got.is_empty(), "{q:?}");
        assert_eq!(seqs(&got), with(&*keep), "{q:?}");
    }
    let around_on_1 = pick(Query {
        around: Some(center),
        context: 3,
        channel: rift::channel::ChannelId::parse("#1"),
        ..query()
    });
    let expected: Vec<u64> = (seqs(&around).into_iter())
        .filter(|s| text(&all[*s as usize - 1], "channel") == "#1")
        .collect();
    assert_eq!(seqs(&around_on_1), expected);

    // The summary: each task, and each channel with its element type.
    let summary = parsed(&observe::lines(
        &observe::replay(
            &ws,
            vm::find_entry(&ws, None).unwrap(),
            read_trace(&trace).unwrap(),
            limits(mode, 1),
            200,
        ),
        &Query {
            summary: true,
            ..query()
        },
        Format::Json,
    ));
    let worker_2 = summary.iter().find(|j| text(j, "task") == "2").unwrap();
    assert_eq!(text(worker_2, "fn"), "t.worker");
    assert_eq!(
        worker_2.get("events").unwrap().to_string(),
        r##"{"effect":1,"send":4,"return":1}"##
    );
    let out = summary.iter().find(|j| text(j, "channel") == "#1").unwrap();
    assert_eq!(
        out.to_string(),
        r##"{"channel":"#1","element":"I64","sends":12,"receives":12,"closed":false}"##
    );
}

/// A worker stops with an index outside a list; `main` waits for it.
const TASK_FAILS: &str = "function worker(k: I64, out: Channel<I64>) -> I64
effects { io }
{
  send<I64>(out, k)
  print(\"sent\")
  const xs = [1]
  return xs[k]
}

function main() -> Unit
effects { io }
{
  const c = channel<I64>(1)
  const t = spawn worker(5, c)
  match receive<I64>(c) {
    Some(v) => {
      print(text_of_int(v))
    }
    None => {}
  }
  print(text_of_int(wait<I64>(t)))
}
";

#[test]
fn a_run_time_error_of_a_task_gives_every_event_and_then_the_error() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(TASK_FAILS))]);
    for mode in MODES {
        let (r, trace) = record(&ws, mode, 1);
        let message = r.expect_err("the run stops").message;
        assert_eq!(message, "index 5 is outside the list (length 1)");
        for tasks in [1, 8] {
            let got = parsed(&events(&ws, &trace, mode, tasks, &query()));
            let kinds: Vec<(String, String)> = got
                .iter()
                .map(|j| (text(j, "task"), text(j, "kind")))
                .collect();
            let expected: Vec<(String, String)> = [
                ("", "spawn"),
                ("1", "send"),
                ("1", "effect"),
                ("1", "return"),
                ("", "receive"),
                ("", "effect"),
                ("", "error"),
            ]
            .iter()
            .map(|(t, k)| (t.to_string(), k.to_string()))
            .collect();
            assert_eq!(kinds, expected, "{mode:?} on {tasks}");
            assert_eq!(text(&got[3], "failed"), message);
            assert_eq!(text(&got[6], "message"), message);
        }
    }
}

/// `main` accepts two connections, printing after each.
const ACCEPTS_TWO: &str = "function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      print(net_listener_address(l))
      for k in list_range(0, 2) {
        match net_accept(l) {
          Ok(_) => {
            print(\"accepted \" + text_of_int(k))
          }
          Err(e) => {
            print(e)
          }
        }
      }
    }
    Err(e) => {
      print(e)
    }
  }
}
";

/// `main` spawns a task that waits in `net_accept`, and returns.
const RETURNS_WHILE_ACCEPTING: &str = "function acceptor(l: Listener) -> Unit
effects { net }
{
  match net_accept(l) {
    Ok(_) => {}
    Err(_) => {}
  }
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const t = spawn acceptor(l)
      print(\"listening\")
    }
    Err(e) => {
      print(e)
    }
  }
}
";

/// Where the output of a run goes, line by line, to a channel, so a test can read the
/// address a server prints while it runs.
#[derive(Clone)]
struct Lines(std::sync::Arc<std::sync::Mutex<(Vec<u8>, mpsc::Sender<String>)>>);

impl std::io::Write for Lines {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut g = self.0.lock().unwrap();
        g.0.extend_from_slice(buf);
        while let Some(i) = g.0.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = g.0.drain(..=i).collect();
            let _ = g.1.send(String::from_utf8_lossy(&line[..i]).into_owned());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_recording_ended_from_outside_gives_its_events_and_the_trace_ended_error() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(ACCEPTS_TWO))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        let (tx, rx) = mpsc::channel();
        let out = Lines(std::sync::Arc::new(std::sync::Mutex::new((Vec::new(), tx))));
        let entries = std::thread::scope(|s| {
            let run = s.spawn(|| {
                let mut host = LiveHost::new(out.clone(), true);
                let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, 1));
                (r, host.recorded.take().unwrap())
            });
            let address = rx.recv_timeout(Duration::from_secs(120)).unwrap();
            let a = connect(&address);
            let b = connect(&address);
            let (r, entries) = common::bounded("the end of the run", || run.join()).unwrap();
            drop((a, b));
            assert!(r.is_ok(), "{mode:?}");
            entries
        });
        // As a recording that Ctrl-C ended in the second `net_accept` has it.
        let second = (entries.iter().enumerate())
            .filter(|(_, e)| e.effect == "net_accept")
            .nth(1)
            .map(|(i, _)| i)
            .unwrap();
        let trace = write_trace(&Trace {
            entry: "t.main".into(),
            program: ws.program_hash(),
            entries: entries[..second].to_vec(),
            returned: None,
            waiting: false,
            stopped: None,
        });
        for tasks in [1, 8] {
            let got = parsed(&events(&ws, &trace, mode, tasks, &query()));
            let effects: Vec<String> = (got.iter())
                .filter(|j| text(j, "kind") == "effect")
                .map(|j| text(j, "effect"))
                .collect();
            assert_eq!(
                effects,
                [
                    "net_listen",
                    "net_listener_address",
                    "print",
                    "net_accept",
                    "print"
                ],
                "{mode:?} on {tasks}"
            );
            let last = got.last().unwrap();
            assert_eq!(text(last, "kind"), "error");
            assert_eq!(text(last, "message"), rift::tasks::TRACE_ENDED);
            assert_eq!(
                last.get("waiting").unwrap().to_string(),
                r##"[{"task":"","waits":"net_accept"}]"##
            );
        }
    }
}

#[test]
fn a_stranded_run_gives_its_events_and_the_waiting_task() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(RETURNS_WHILE_ACCEPTING))]);
    for mode in MODES {
        let (r, trace) = record(&ws, mode, 1);
        assert_eq!(
            r.expect_err("the run strands").message,
            rift::tasks::STRANDED
        );
        for tasks in [1, 8] {
            let got = parsed(&events(&ws, &trace, mode, tasks, &query()));
            let kinds: Vec<(String, String)> = got
                .iter()
                .map(|j| (text(j, "task"), text(j, "kind")))
                .collect();
            // The entry returned, but the run's result is the error, so the replay has
            // no value of the entry to show.
            let expected: Vec<(String, String)> =
                [("", "effect"), ("", "spawn"), ("", "effect"), ("", "error")]
                    .iter()
                    .map(|(t, k)| (t.to_string(), k.to_string()))
                    .collect();
            assert_eq!(kinds, expected, "{mode:?} on {tasks}: {got:#?}");
            let last = got.last().unwrap();
            assert_eq!(text(last, "message"), rift::tasks::STRANDED);
            assert_eq!(
                last.get("waiting").unwrap().to_string(),
                r##"[{"task":"1","waits":"net_accept"}]"##
            );
        }
    }
}

/// The error a plain replay of `trace` stops with, and the line of the trace it diverged
/// at, counted among the effect lines from 1.
fn replay_error(ws: &Workspace, trace: &str) -> (String, usize) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, read_trace(trace).unwrap());
    let r = vm::run(
        ws,
        main,
        Vec::new(),
        &mut host,
        limits(Native::from_env(), 1),
    );
    let at = host.divergence.as_ref().expect("the replay diverges").at;
    (r.expect_err("the replay stops").message, at)
}

#[test]
fn another_program_and_a_truncated_trace_give_the_replays_error_and_no_event_past_it() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(EVERY_KIND))]);
    let (r, trace) = record(&ws, Native::from_env(), 1);
    assert!(r.is_ok());
    let changed = program(&EVERY_KIND.replace("print(\"closed\")", "print(\"shut\")"));
    assert_ne!(changed, program(EVERY_KIND));
    let other = workspace(&[("t.rift", &changed)]);
    let lines: Vec<&str> = trace.lines().collect();
    let truncated = format!("{}\n", lines[..5].join("\n"));
    for (ws, trace, what) in [
        (&other, trace.as_str(), "another program"),
        (&ws, truncated.as_str(), "a truncated trace"),
    ] {
        let (message, at) = replay_error(ws, trace);
        for mode in MODES {
            for tasks in [1, 8] {
                let got = parsed(&events(ws, trace, mode, tasks, &query()));
                let last = got.last().unwrap();
                assert_eq!(text(last, "kind"), "error", "{what}, {mode:?} on {tasks}");
                assert_eq!(
                    text(last, "message"),
                    message,
                    "{what}, {mode:?} on {tasks}"
                );
                for j in &got {
                    if let Some(Json::Num(line)) = j.get("trace_line") {
                        let line: usize = line.parse().unwrap();
                        assert!(
                            line < at + 1,
                            "{what}, {mode:?} on {tasks}: {j} is past line {at}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_damaged_trace_gives_the_error_of_a_replay_and_no_event() {
    let _s = serial();
    let src = program(EVERY_KIND);
    let dir = TestDir::with_files("p091-damaged", &[("t.rift", &src)]);
    let ws = workspace(&[("t.rift", &src)]);
    let (_, trace) = record(&ws, Native::from_env(), 1);
    let mut lines: Vec<String> = trace.lines().map(str::to_string).collect();
    lines[4] = "{\"channel\":\"#1\",\"op\":\"receive\",\"n\":".into();
    let damaged = dir.join("damaged.trace");
    std::fs::write(&damaged, format!("{}\n", lines.join("\n"))).unwrap();
    let rift = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(args)
            .arg(dir.join("t.rift"))
            .arg("--replay")
            .arg(&damaged)
            .output()
            .unwrap()
    };
    let replay = rift(&["run"]);
    let traced = rift(&["trace"]);
    assert_eq!(replay.status.code(), Some(2));
    assert_eq!(traced.status.code(), Some(2));
    let error = String::from_utf8(replay.stderr).unwrap();
    assert!(error.contains("trace line 5"), "{error}");
    assert_eq!(String::from_utf8(traced.stderr).unwrap(), error);
    assert!(traced.stdout.is_empty());
}

#[test]
fn rift_trace_prints_json_lines_to_a_pipe_and_text_on_request() {
    let _s = serial();
    let src = program(EVERY_KIND);
    let dir = TestDir::with_files("p091-cli", &[("t.rift", &src)]);
    let ws = workspace(&[("t.rift", &src)]);
    let (_, trace) = record(&ws, Native::from_env(), 1);
    let path = dir.join("t.trace");
    std::fs::write(&path, &trace).unwrap();
    // From the project's directory, so that each `at` names the file as `t.rift`.
    let rift = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_rift"))
            .current_dir(&*dir)
            .args(["trace", "t.rift", "--replay"])
            .arg(&path)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let json_lines = rift(&[]);
    let expected = events(&ws, &trace, Native::from_env(), 1, &query());
    assert_eq!(json_lines, format!("{}\n", expected.join("\n")));
    let text = rift(&["--format", "text", "--message", "#1:2"]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].contains("send    #1 n=2 to -: Msg.Add(\"a\", 7)"),
        "{text}"
    );
    assert!(
        lines[1].contains("receive #1 n=2 from 1: Msg.Add(\"a\", 7)"),
        "{text}"
    );
    let cut = rift(&["--value-bytes", "5", "--effect", "print", "--limit", "1"]);
    assert_eq!(
        cut,
        format!(
            "{{\"seq\":2,\"task\":\"1\",\"fn\":\"t.worker\",\"fn_args\":[\"7\",\"\\\"a\\\"\",null],\"kind\":\"effect\",{},\"effect\":\"print\",\"args\":[\"\\\"work\"],\"result\":null,\"cut\":true,\"trace_line\":2}}\n",
            at(&src, "worker", "print(\"worker")
        )
    );
}

#[test]
fn the_tool_returns_the_events_its_filters_choose() {
    let _s = serial();
    let dir = TestDir::with_files("p091-tool", &[("t.rift", &program(WORKERS))]);
    let mut p = rift::project::Project::load(&dir, 2).unwrap();
    let call = |p: &mut rift::project::Project, args: &str| {
        rift::tools::call(p, "rift_trace_events", &json::parse(args).unwrap(), "test")
    };
    let run = rift::tools::call(
        &mut p,
        "rift_run",
        &json::parse(r##"{"record":true}"##).unwrap(),
        "test",
    )
    .unwrap();
    let Some(Json::Str(trace)) = run.get("trace_file") else {
        panic!("{run}")
    };
    let all = call(
        &mut p,
        &format!(r##"{{"replay":"{trace}","limit":10000}}"##),
    )
    .unwrap();
    assert_eq!(all.get("ok"), Some(&Json::Bool(true)), "{all}");
    let Some(Json::Array(events)) = all.get("events") else {
        panic!("{all}")
    };
    let text_trace = std::fs::read_to_string(dir.join(trace)).unwrap();
    let ws = workspace(&[("t.rift", &program(WORKERS))]);
    let expected = parsed(&events_of(&ws, &text_trace));
    assert_eq!(events, &expected);
    assert_eq!(
        all.get("matched"),
        Some(&Json::Num(expected.len().to_string()))
    );

    let some = call(
        &mut p,
        &format!(r##"{{"replay":"{trace}","task":["2"],"effect":"print"}}"##),
    )
    .unwrap();
    let Some(Json::Array(prints)) = some.get("events") else {
        panic!("{some}")
    };
    assert_eq!(prints.len(), 1);
    assert_eq!(text(&prints[0], "task"), "2");

    let few = call(
        &mut p,
        &format!(r##"{{"replay":"{trace}","channel":"#1","limit":4}}"##),
    )
    .unwrap();
    assert_eq!(few.get("matched"), Some(&Json::Num("24".into())), "{few}");
    assert_eq!(few.get("omitted"), Some(&Json::Num("20".into())), "{few}");

    let summary = call(
        &mut p,
        &format!(r##"{{"replay":"{trace}","summary":true}}"##),
    )
    .unwrap();
    let Some(Json::Array(rows)) = summary.get("summary") else {
        panic!("{summary}")
    };
    assert_eq!(
        rows.len(),
        5 + 5,
        "the entry, four workers, and five channels: {summary}"
    );

    let bad = call(
        &mut p,
        &format!(r##"{{"replay":"{trace}","message":"#1"}}"##),
    );
    assert!(bad.unwrap_err().contains("CHANNEL:N"));
}

/// Every event of a replay of `trace` on one thread, as JSON lines.
fn events_of(ws: &Workspace, trace: &str) -> Vec<String> {
    events(ws, trace, Native::from_env(), 1, &query())
}

/// Plan 092: requests that carry their reply channel and a task, sent by 4 clients to a
/// store.
const HANDLES_IN_MESSAGES: &str = "type Ask = record {
  n: I64
  reply: Channel<I64>
  job: Task<I64>
}

function double(n: I64) -> I64 {
  return n * 2
}

function store(asks: Channel<Ask>) -> I64 {
  var count = 0
  var going = true
  while going {
    match receive<Ask>(asks) {
      Some(a) => {
        send<I64>(a.reply, wait<I64>(a.job) + count)
        count = count + 1
      }
      None => {
        going = false
      }
    }
  }
  return count
}

function client(asks: Channel<Ask>, k: I64) -> I64 {
  const reply = channel<I64>(1)
  var sum = 0
  for i in list_range(0, 5) {
    send<Ask>(asks, Ask { n: i, reply: reply, job: spawn double(k * 10 + i) })
    sum = sum + match receive<I64>(reply) {
      Some(v) => v
      None => 0
    }
  }
  return sum
}

function main() -> Unit
effects { io }
{
  const asks = channel<Ask>(2)
  const s = spawn store(asks)
  var cs: List<Task<I64>> = []
  for k in list_range(0, 4) {
    cs = list_push<Task<I64>>(cs, spawn client(asks, k))
  }
  var total = 0
  for c in cs {
    total = total + wait<I64>(c)
  }
  close<Ask>(asks)
  print(text_of_int(total) + \" \" + text_of_int(wait<I64>(s)))
}
";

#[test]
fn a_message_that_holds_a_channel_and_a_task_prints_the_same_in_every_mode_and_on_any_threads() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(HANDLES_IN_MESSAGES))]);
    let (r, trace) = record(&ws, Native::from_env(), 8);
    assert!(r.is_ok(), "{:?}", r.err().map(|t| t.message));
    let first = events(&ws, &trace, Native::Off, 1, &query());
    let received: Vec<String> = (parsed(&first).iter())
        .filter(|j| text(j, "kind") == "receive" && text(j, "value").starts_with("Ask {"))
        .map(|j| text(j, "value"))
        .collect();
    assert_eq!(received.len(), 20, "{first:#?}");
    for v in &received {
        // The reply channel is the client's own: made by task 2 to 5, its first.
        assert!(v.contains("reply: Channel ") && v.contains("#1"), "{v}");
        assert!(v.contains("job: Task"), "{v}");
    }
    for mode in MODES {
        for tasks in [1, 8] {
            assert_eq!(
                events(&ws, &trace, mode, tasks, &query()),
                first,
                "{mode:?} on {tasks}"
            );
        }
    }
}

/// A program that writes two files of `length` bytes and one more: byte `k` is `k`, and
/// the last byte of the second is `last`.
fn writes_long_files(dir: &std::path::Path, length: usize, last: u8) -> String {
    let path = dir.join("out.bin");
    format!(
        "module t

function filled(n: I64, last: I64) -> Bytes {{
  var b = bytes_empty()
  for i in list_range(0, n - 1) {{
    b = bytes_push(b, u8_wrap(i))
  }}
  return bytes_push(b, u8_wrap(last))
}}

function main() -> Result<Unit, Text>
effects {{ io, fs }}
{{
  file_write_bytes({path:?}, filled({length}, 0))?
  file_append_bytes({path:?}, filled({}, {last}))?
  print(text_of_int(bytes_length(file_read_bytes({path:?})?)))
  return Ok(())
}}
",
        length + 1
    )
}

/// The bytes that `filled(n, last)` of `writes_long_files` makes.
fn filled(n: usize, last: u8) -> Vec<u8> {
    (0..n - 1).map(|i| i as u8).chain([last]).collect()
}

#[test]
fn a_long_byte_argument_is_a_digest_in_the_trace_and_a_replay_checks_every_byte() {
    let _s = serial();
    const MOST: usize = rift::host::MOST_ARGUMENT_BYTES;
    let dir = TestDir::new("trace-digests");
    let ws = workspace(&[("t.rift", &writes_long_files(&dir, MOST, 7))]);
    let digest = |b: &[u8]| {
        format!(
            r#"{{"bytes_sha256":"{}","length":{}}}"#,
            rift::crypto::sha256_hex(b),
            b.len()
        )
    };
    let whole = |b: &[u8]| {
        let b = Value::Bytes(rift::value::Bytes::from_slice(b));
        rift::host::encode_value(&b).to_string()
    };
    let long = filled(MOST + 1, 7);
    for mode in MODES {
        let (r, trace) = record(&ws, mode, 1);
        assert!(r.is_ok(), "{r:?}");
        let lines: Vec<&str> = trace.lines().collect();
        assert!(lines[1].contains(&whole(&filled(MOST, 0))), "{}", lines[1]);
        assert!(lines[2].contains(&digest(&long)), "{}", lines[2]);
        assert!(lines[2].len() < 400, "{}", lines[2]);
        // The program gets a result back, so a result is whole at any length.
        let read = [filled(MOST, 0), long.clone()].concat();
        assert!(lines[3].contains(&whole(&read)), "{}", lines[3]);
        assert_eq!(write_trace(&read_trace(&trace).unwrap()), trace);

        // A trace from before digests has the argument whole.
        let older = trace.replace(&digest(&long), &whole(&long));
        assert_ne!(older, trace);
        for again in MODES {
            for text in [&trace, &older] {
                let last = events(&ws, text, again, 1, &query()).pop().unwrap();
                assert!(last.contains(r#""kind":"return""#), "{last}");
            }
            // One byte changed, and one byte fewer.
            for (length, last) in [(MOST, 8), (MOST - 1, 7)] {
                let other = workspace(&[("t.rift", &writes_long_files(&dir, length, last))]);
                let (error, _) = replay_error(&other, &trace);
                assert!(error.contains("replay diverged at effect #"), "{error}");
                if length == MOST {
                    assert!(error.contains(&digest(&long)), "{error}");
                    assert!(error.contains(&digest(&filled(MOST + 1, 8))), "{error}");
                }
            }
        }
    }
}

#[test]
fn rift_trace_shows_the_bytes_of_an_argument_that_the_trace_has_a_digest_of() {
    let _s = serial();
    let length = rift::host::MOST_ARGUMENT_BYTES;
    let dir = TestDir::new("trace-digest-events");
    let ws = workspace(&[("t.rift", &writes_long_files(&dir, length, 7))]);
    let (r, trace) = record(&ws, Native::from_env(), 1);
    assert!(r.is_ok(), "{r:?}");
    let long = Value::Bytes(rift::value::Bytes::from_slice(&filled(length + 1, 7)));
    let json = rift::host::encode_value(&long);
    let main = vm::find_entry(&ws, None).unwrap();
    for bytes in [
        1,
        40,
        length,
        length + 1,
        json.to_string().len() - 1,
        1 << 20,
    ] {
        let trace = read_trace(&trace).unwrap();
        let listing = observe::replay(&ws, main, trace, limits(Native::from_env(), 1), bytes);
        let line = |format| observe::lines(&listing, &query(), format).swap_remove(1);
        let event = json::parse(&line(Format::Json)).unwrap();
        let Some(Json::Array(args)) = event.get("args") else {
            panic!("no args: {event}");
        };
        let mut cut = json.to_string();
        match cut.len() > bytes {
            true => {
                let end = (0..=bytes).rev().find(|&i| cut.is_char_boundary(i));
                cut.truncate(end.unwrap());
                assert_eq!(args[1], Json::Str(cut.clone()), "{bytes}");
                assert!(
                    line(Format::Text).contains(&format!(", {cut}...)")),
                    "{bytes}"
                );
            }
            false => {
                assert_eq!(args[1], json, "{bytes}");
                assert!(line(Format::Text).contains(&format!(", {cut})")), "{bytes}");
            }
        }
    }
}

#[test]
fn a_bad_digest_in_a_trace_is_an_error() {
    let hex = "0123456789abcdef".repeat(4);
    let trace = |arg: &str| {
        read_trace(&format!(
            "{{\"rift_trace\":1,\"entry\":\"t.main\",\"program\":\"p\"}}\n{{\"effect\":\"e\",\"args\":[{arg}],\"result\":null}}\n"
        ))
    };
    let good = format!(r#"{{"bytes_sha256":"{hex}","length":2000}}"#);
    assert!(trace(&good).is_ok());
    for bad in [
        good.replace("0123", "012"),
        good.replace("abc", "ABC"),
        good.replace("0123", "012g"),
        good.replace("2000", "-1"),
        good.replace("2000", "2.5"),
    ] {
        assert!(
            trace(&bad).unwrap_err().contains("bad digest in trace"),
            "{bad}"
        );
    }
    // Only an argument can be a digest: a replay has to give the program a whole result.
    let result = format!(
        "{{\"rift_trace\":1,\"entry\":\"t.main\",\"program\":\"p\"}}\n{{\"effect\":\"e\",\"args\":[],\"result\":{good}}}\n"
    );
    assert!(
        read_trace(&result)
            .unwrap_err()
            .contains("unknown value in trace")
    );
}
