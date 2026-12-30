//! The network effect (plan 087): TCP listeners and connections on loopback, port 0
//! in every test. A task that waits on a socket costs no thread: the run gives its
//! descriptor to one poller thread and runs other tasks meanwhile. A replay opens no
//! socket and replays byte-equal on 1 and 8 threads. A stop while tasks wait on sockets
//! ends the run at once and closes every socket of the run.
//!
//! Each program runs in the `off`, `tir`, and `typed` modes on 1 and 8 threads. The tests
//! count the threads, descriptors, and sockets of the whole process, so each takes
//! `serial()` for its whole run.

mod common;

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use common::modes::*;
use common::{TestDir, connect};

use rift::host::{Begun, Host, LiveHost, ReplayHost, Sockets, Trace, read_trace, write_trace};
use rift::store::Workspace;
use rift::tasks::TaskId;
use rift::value::Value;
use rift::vm::{self, Limits, Native, Trap};

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];
const TASKS: [usize; 2] = [1, 8];

static SERIAL: Mutex<()> = Mutex::new(());

/// Holds the other tests of this file back while it lives. Every test of the file takes
/// it: the tests count the threads, descriptors, and sockets of the whole process, which a
/// test that runs meanwhile moves. When it is dropped at the end of a test that passed,
/// every call the test left on a thread for blocking calls has ended, and no thread for
/// blocking calls and no poller thread panicked: a panic there reaches no task, so only
/// these counts show it.
struct Serial(
    #[allow(dead_code)] MutexGuard<'static, ()>,
    #[allow(dead_code)] common::Bound,
);

fn serial() -> Serial {
    let s = Serial(
        SERIAL.lock().unwrap_or_else(PoisonError::into_inner),
        common::Bound::new("the end of the test", common::TEST_BOUND),
    );
    enough_descriptors();
    // The poller and its descriptor live as long as the process: started before any
    // test counts descriptors or threads.
    rift::poller::start().unwrap();
    s
}

impl Drop for Serial {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        for _ in 0..2000 {
            if rift::blocking::unfinished() == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(rift::blocking::unfinished(), 0, "calls still run");
        assert_eq!(
            rift::blocking::panics(),
            0,
            "a thread for blocking calls panicked"
        );
        assert_eq!(rift::net::poller_panics(), 0, "the poller thread panicked");
    }
}

/// Lets the process open the descriptors of the tests with thousands of connections:
/// both ends of each are in this process.
fn enough_descriptors() {
    // SAFETY: `rlimit` is two integers, which `getrlimit` writes.
    let mut r: libc::rlimit = unsafe { std::mem::zeroed() };
    // SAFETY: `r` is a valid place for `getrlimit` to write.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) }, 0);
    let want: libc::rlim_t = 16384;
    if r.rlim_cur < want {
        r.rlim_cur = want.min(r.rlim_max);
        // SAFETY: `r` is a valid limit to read.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &r) };
    }
}

fn limits(native: Native, max_steps: Option<u64>, tasks: usize) -> Limits {
    Limits {
        max_steps,
        native,
        tasks,
    }
}

/// How many threads the process has, and how many of them are named `name` (all of them
/// for `None`).
fn threads(name: Option<&str>) -> i32 {
    common::threads(name)
}

/// Checks that the process has no more threads named `name` than `before`, waiting up to
/// 20 seconds for threads that ended to leave the system's list.
fn no_thread_left(name: &str, before: i32, what: &str) {
    for _ in 0..2000 {
        if threads(Some(name)) <= before {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!(
        "{what}: {} threads named {name} remain of {before}",
        threads(Some(name))
    );
}

/// Checks that every stack the process mapped is unmapped but for the spares this thread
/// keeps.
fn every_stack_unmapped(what: &str) {
    let live = || rift::native::Stack::mapped() - rift::native::Stack::unmapped();
    for _ in 0..2000 {
        if live() == rift::native::spare_stacks() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what}: {} stacks mapped", live());
}

/// How many descriptors the process has open.
fn descriptors() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

/// Checks that the process has `before` descriptors open, waiting up to 10 seconds for
/// the ends of connections that the system closes after the run.
fn descriptors_back(before: usize, what: &str) {
    for _ in 0..1000 {
        if descriptors() == before {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(descriptors(), before, "{what}: descriptors left");
}

/// Output that sends each line it gets, as it gets it, and keeps all of it.
#[derive(Clone)]
struct Lines {
    sent: mpsc::Sender<String>,
    all: std::sync::Arc<Mutex<(Vec<u8>, String)>>,
}

impl Lines {
    fn new() -> (Lines, mpsc::Receiver<String>) {
        let (sent, got) = mpsc::channel();
        let lines = Lines {
            sent,
            all: Default::default(),
        };
        (lines, got)
    }

    fn text(&self) -> String {
        self.all.lock().unwrap().1.clone()
    }
}

impl Write for Lines {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut a = self.all.lock().unwrap();
        for &b in buf {
            a.0.push(b);
            if b == b'\n' {
                let line = String::from_utf8(std::mem::take(&mut a.0)).unwrap();
                a.1.push_str(&line);
                let _ = self.sent.send(line.trim_end().to_string());
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The trace of a run of `t.main` that ended with `r`, made of `entries`.
fn trace_of(entries: Vec<rift::host::TraceEntry>, r: &Result<Value, Trap>) -> String {
    let trace = Trace {
        entry: "t.main".into(),
        program: "p".into(),
        entries,
        returned: r.as_ref().ok().map(rift::host::Returned::of_value),
        waiting: r.as_ref().is_err_and(|t| !t.waiting.is_empty()),
        stopped: None,
    };
    write_trace(&trace)
}

/// Runs `main` of `ws` in `mode` on `tasks` threads with a recording host whose output
/// is `out`: how it ended and the trace.
fn record_with<W: Write + Send>(
    ws: &Workspace,
    out: W,
    mode: Native,
    max_steps: Option<u64>,
    tasks: usize,
) -> (Result<Value, Trap>, String) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut host = LiveHost::new(out, true);
    let r = vm::run(
        ws,
        main,
        Vec::new(),
        &mut host,
        limits(mode, max_steps, tasks),
    );
    let trace = trace_of(host.recorded.take().unwrap(), &r);
    (r, trace)
}

/// `record_with` into a buffer: the output, how the run ended, and the trace.
fn record(
    ws: &Workspace,
    mode: Native,
    max_steps: Option<u64>,
    tasks: usize,
) -> (String, Result<Value, Trap>, String) {
    let mut out = Vec::new();
    let (r, trace) = record_with(ws, &mut out, mode, max_steps, tasks);
    (String::from_utf8(out).unwrap(), r, trace)
}

/// Replays `trace` of `ws` in `mode` on `tasks` threads: the output and the error, or
/// that it diverged. The replay opens no socket.
fn replay_on(
    ws: &Workspace,
    mode: Native,
    max_steps: Option<u64>,
    tasks: usize,
    trace: &str,
) -> Result<(String, Option<String>), String> {
    let main = vm::find_entry(ws, None).unwrap();
    let trace = read_trace(trace).unwrap();
    let mut out = Vec::new();
    let opened = rift::net::opened();
    let mut host = ReplayHost::new(&mut out, trace);
    let r = vm::run(
        ws,
        main,
        Vec::new(),
        &mut host,
        limits(mode, max_steps, tasks),
    );
    let diverged = host.divergence.is_some();
    drop(host);
    assert_eq!(rift::net::opened(), opened, "the replay opened a socket");
    if diverged {
        return Err(format!(
            "the replay diverged: {:?}",
            r.err().map(|t| t.message)
        ));
    }
    Ok((String::from_utf8(out).unwrap(), r.err().map(|t| t.message)))
}

/// A server task and `clients` client tasks in one program: each client sends `rounds`
/// messages and checks each answer, and `main` prints how many answers were right.
fn echo(clients: i64, rounds: i64) -> String {
    program(&format!(
        "function serve(c: Conn) -> Unit
effects {{ net }}
{{
  var going = true
  while going {{
    match net_read(c, 4096) {{
      Ok(b) => {{
        if bytes_length(b) == 0 {{
          going = false
        }} else {{
          match net_write(c, b) {{
            Ok(_) => {{}}
            Err(_) => {{
              going = false
            }}
          }}
        }}
      }}
      Err(_) => {{
        going = false
      }}
    }}
  }}
  net_close(c)
}}

function server(l: Listener, n: I64) -> Unit
effects {{ net }}
{{
  var ts: List<Task<Unit>> = []
  var k = 0
  while k < n {{
    match net_accept(l) {{
      Ok(c) => {{
        ts = list_push<Task<Unit>>(ts, spawn serve(c))
        k = k + 1
      }}
      Err(_) => {{
        k = n
      }}
    }}
  }}
  for t in ts {{
    wait<Unit>(t)
  }}
}}

function client(address: Text, k: I64, rounds: I64) -> I64
effects {{ net }}
{{
  match net_connect(address) {{
    Ok(c) => {{
      var good = 0
      for i in list_range(0, rounds) {{
        const m = bytes_of_text(\"m \" + text_of_int(k) + \" \" + text_of_int(i))
        match net_write(c, m) {{
          Ok(_) => {{}}
          Err(_) => {{}}
        }}
        var got = bytes_empty()
        while bytes_length(got) < bytes_length(m) {{
          match net_read(c, 4096) {{
            Ok(b) => {{
              if bytes_length(b) == 0 {{
                return good
              }}
              got = bytes_concat(got, b)
            }}
            Err(_) => {{
              return good
            }}
          }}
        }}
        if got == m {{
          good = good + 1
        }}
      }}
      net_close(c)
      return good
    }}
    Err(_) => {{
      return -1
    }}
  }}
}}

function main() -> Unit
effects {{ io, net }}
{{
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      const address = net_listener_address(l)
      const s = spawn server(l, {clients})
      var cs: List<Task<I64>> = []
      for k in list_range(0, {clients}) {{
        cs = list_push<Task<I64>>(cs, spawn client(address, k, {rounds}))
      }}
      var total = 0
      for t in cs {{
        total = total + wait<I64>(t)
      }}
      // A client that could not connect leaves the server waiting in `net_accept`:
      // the close ends it.
      net_close_listener(l)
      wait<Unit>(s)
      print(text_of_int(total))
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}
"
    ))
}

#[test]
fn fifty_rift_clients_of_a_rift_server_each_get_a_hundred_right_answers() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &echo(50, 100))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let before = descriptors();
            let (out, r, _) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, "5000\n", "{what}");
            descriptors_back(before, &what);
        }
    }
}

/// A server that prints its address, then echoes each connection it accepts, `n` of
/// them, one task each.
fn echo_server(n: i64) -> String {
    program(&format!(
        "function serve(c: Conn) -> I64
effects {{ net }}
{{
  var total = 0
  var going = true
  while going {{
    match net_read(c, 4096) {{
      Ok(b) => {{
        if bytes_length(b) == 0 {{
          going = false
        }} else {{
          total = total + bytes_length(b)
          match net_write(c, b) {{
            Ok(_) => {{}}
            Err(_) => {{
              going = false
            }}
          }}
        }}
      }}
      Err(_) => {{
        going = false
      }}
    }}
  }}
  net_close(c)
  return total
}}

function main() -> Unit
effects {{ io, net }}
{{
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      print(net_listener_address(l))
      var ts: List<Task<I64>> = []
      for _ in list_range(0, {n}) {{
        match net_accept(l) {{
          Ok(c) => {{
            ts = list_push<Task<I64>>(ts, spawn serve(c))
          }}
          Err(e) => {{
            print(e)
          }}
        }}
      }}
      var total = 0
      for t in ts {{
        total = total + wait<I64>(t)
      }}
      print(text_of_int(total))
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}
"
    ))
}

/// A small generator of numbers for the pieces and pauses of the client.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

#[test]
fn a_client_that_sends_a_megabyte_in_pieces_with_pauses_and_reads_slowly_gets_every_byte_back() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &echo_server(1))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let data: Vec<u8> = (0..1 << 20).map(|i: u32| (i * 7 + i / 251) as u8).collect();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, lines) = Lines::new();
            let got = std::thread::scope(|s| {
                let run = s.spawn(|| {
                    let mut host = LiveHost::new(out.clone(), false);
                    vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
                });
                let address = lines.recv_timeout(Duration::from_secs(120)).unwrap();
                let conn = connect(&address);
                let mut reader = conn.try_clone().unwrap();
                let back = s.spawn(move || {
                    // Reads slowly: small reads, with a pause after each 64 KB.
                    let mut got = Vec::new();
                    let mut buf = [0u8; 1000];
                    loop {
                        let n =
                            common::bounded("bytes of the echo", || reader.read(&mut buf)).unwrap();
                        if n == 0 {
                            return got;
                        }
                        got.extend_from_slice(&buf[..n]);
                        if got.len() % (64 << 10) < n {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                    }
                });
                let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
                let mut w = conn;
                let mut at = 0;
                while at < data.len() {
                    let n = (1 + rng.below(4096) as usize).min(data.len() - at);
                    w.write_all(&data[at..at + n]).unwrap();
                    at += n;
                    if rng.below(64) == 0 {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                w.shutdown(Shutdown::Write).unwrap();
                let got =
                    common::bounded("the thread that reads the echo", || back.join()).unwrap();
                let r = common::bounded("the end of the run", || run.join()).unwrap();
                assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
                got
            });
            assert!(got == data, "{what}: {} bytes came back", got.len());
            assert!(
                out.text().ends_with(&format!("\n{}\n", data.len())),
                "{what}: {}",
                out.text()
            );
        }
    }
}

/// A server that accepts `n` connections, each in a task that reads until the end, and
/// answers `ping` with `pong`.
fn idle_server(n: i64) -> String {
    program(&format!(
        "function serve(c: Conn) -> I64
effects {{ net }}
{{
  var pings = 0
  var going = true
  while going {{
    match net_read(c, 16) {{
      Ok(b) => {{
        if bytes_length(b) == 0 {{
          going = false
        }} else {{
          pings = pings + 1
          match net_write(c, bytes_of_text(\"pong\")) {{
            Ok(_) => {{}}
            Err(_) => {{
              going = false
            }}
          }}
        }}
      }}
      Err(_) => {{
        going = false
      }}
    }}
  }}
  return pings
}}

function main() -> Unit
effects {{ io, net }}
{{
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      print(net_listener_address(l))
      var ts: List<Task<I64>> = []
      for _ in list_range(0, {n}) {{
        match net_accept(l) {{
          Ok(c) => {{
            ts = list_push<Task<I64>>(ts, spawn serve(c))
          }}
          Err(e) => {{
            print(e)
          }}
        }}
      }}
      var pings = 0
      for t in ts {{
        pings = pings + wait<I64>(t)
      }}
      print(text_of_int(pings))
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}
"
    ))
}

/// `c`, which its close resets (`SO_LINGER` of 0), so that it leaves no port of this
/// machine in `TIME_WAIT`: the tests of this file make about 20,000 connections, more
/// than the system has ports for in the time `TIME_WAIT` keeps one.
fn reset_on_close(c: TcpStream) -> TcpStream {
    assert_eq!(set_linger_zero(&c), 0, "SO_LINGER");
    c
}

/// Sets `SO_LINGER` to 0 on `c`: the result of `setsockopt`, which fails on a connection
/// the other side reset already.
fn set_linger_zero(c: &TcpStream) -> i32 {
    use std::os::fd::AsRawFd;
    let linger = libc::linger {
        l_onoff: 1,
        l_linger: 0,
    };
    // SAFETY: `linger` lives for the call, and the length says its size.
    unsafe {
        libc::setsockopt(
            c.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_LINGER,
            (&raw const linger).cast(),
            std::mem::size_of::<libc::linger>() as libc::socklen_t,
        )
    }
}

/// 900 connections, not the 2,000 of plan 087: the count is held under 1,000 live tasks
/// (the 900 idle ones, the one that is served, and `main`) until plan 090, because each
/// task that waits holds a mapping of its own, and 10,000 of them made the kernel of
/// macOS panic on 2026-11-15.
#[test]
fn nine_hundred_idle_connections_cost_no_thread_while_one_more_is_served() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &idle_server(901))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            // Start one timeout thread before the baseline. A separate guard
            // per read can leave helper threads alive during the second count.
            let _exchange = common::Bound::new("the ten pongs of the server", common::WAIT_BOUND);
            let all = threads(None);
            let effect_threads = threads(Some(rift::blocking::NAME));
            let (out, lines) = Lines::new();
            let r = std::thread::scope(|s| {
                let run = s.spawn(|| {
                    let mut host = LiveHost::new(out.clone(), false);
                    vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
                });
                let address = lines.recv_timeout(Duration::from_secs(120)).unwrap();
                let idle: Vec<TcpStream> = (0..900)
                    .map(|_| reset_on_close(connect(&address)))
                    .collect();
                let mut busy = connect(&address);
                for _ in 0..10 {
                    busy.write_all(b"ping").unwrap();
                    let mut pong = [0u8; 4];
                    busy.read_exact(&mut pong).unwrap();
                    assert_eq!(&pong, b"pong", "{what}");
                }
                // The run's threads: the pool's (the test's thread that runs it is one of
                // them), and the poller. No thread for blocking calls: the address is a
                // literal, so nothing was resolved.
                let pool = threads(Some("rift-task"));
                assert!(pool < tasks as i32, "{what}: {pool} threads of the pool");
                assert!(threads(Some(rift::net::POLLER)) <= 1, "{what}");
                assert_eq!(
                    threads(Some(rift::blocking::NAME)),
                    effect_threads,
                    "{what}"
                );
                // The test's own threads: this one, the run's caller, and at most one
                // poller started by an earlier test.
                let now = threads(None);
                assert!(
                    now <= all + tasks as i32 + 1,
                    "{what}: {now} threads, {all} before"
                );
                drop(busy);
                drop(idle);
                common::bounded("the end of the run", || run.join()).unwrap()
            });
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert!(out.text().ends_with("\n10\n"), "{what}: {}", out.text());
        }
    }
}

/// A client of a listener at the address of `program_args()`: reads until the end of the
/// stream, then writes until a write fails.
const CLOSED_BY_PEER: &str = "function main() -> Unit
effects { io, env, net }
{
  match net_connect(program_args()[0]) {
    Ok(c) => {
      match net_read(c, 100) {
        Ok(b) => {
          print(\"read \" + text_of_int(bytes_length(b)))
        }
        Err(e) => {
          print(\"read failed: \" + e)
        }
      }
      var failed = false
      while !failed {
        match net_write(c, bytes_of_text(\"after the end\")) {
          Ok(_) => {}
          Err(e) => {
            print(\"write failed\")
            failed = true
          }
        }
      }
      net_close(c)
      net_close(c)
      match net_read(c, 100) {
        Ok(_) => {
          print(\"read after close\")
        }
        Err(e) => {
          print(e)
        }
      }
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn when_the_other_side_closes_a_read_gives_the_end_and_a_write_fails_with_no_signal() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(CLOSED_BY_PEER))]);
    let main = vm::find_entry(&ws, None).unwrap();
    // A `SIGPIPE` that a write raised would end this process.
    // SAFETY: setting a signal's action to the default has no memory precondition.
    let old = unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let peer = std::thread::spawn(move || {
                let (c, _) =
                    common::bounded("the connection of the program", || listener.accept()).unwrap();
                drop(c);
            });
            let (ended, end) = mpsc::channel();
            let (out, r) = std::thread::scope(|s| {
                let run = s.spawn(|| {
                    let mut out = Vec::new();
                    let mut host = LiveHost::new(&mut out, false).with_args(vec![address]);
                    let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
                    drop(host);
                    let _ = ended.send(());
                    (out, r)
                });
                // The program writes until a write fails, which happens once the reset
                // that the peer's system sends for the first write arrives: on a loaded
                // machine after more than 1,000 writes (plan 093). A program whose
                // writes never fail would never end.
                if end.recv_timeout(Duration::from_secs(120)).is_err() {
                    eprintln!("{what}: no write failed in 120 seconds");
                    std::process::exit(101);
                }
                common::bounded("the end of the run", || run.join()).unwrap()
            });
            common::bounded("the thread of the other side", || peer.join()).unwrap();
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(
                String::from_utf8(out).unwrap(),
                "read 0\nwrite failed\nthe connection is closed\n",
                "{what}"
            );
        }
    }
    // SAFETY: as above, back to the action the process had.
    unsafe { libc::signal(libc::SIGPIPE, old) };
}

#[test]
fn a_connection_to_a_port_nobody_listens_on_and_a_listener_on_a_port_in_use_fail() {
    let _s = serial();
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let in_use = held.local_addr().unwrap().to_string();
    let free = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().to_string()
    };
    let src = program(&format!(
        "function main() -> Unit
effects {{ io, net }}
{{
  match net_connect(\"{free}\") {{
    Ok(_) => {{
      print(\"connected\")
    }}
    Err(e) => {{
      print(e)
    }}
  }}
  match net_listen(\"{in_use}\") {{
    Ok(_) => {{
      print(\"listening\")
    }}
    Err(e) => {{
      print(e)
    }}
  }}
  match net_listen(\"nowhere\") {{
    Ok(_) => {{
      print(\"listening\")
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}
"
    ));
    let ws = workspace(&[("t.rift", &src)]);
    for mode in MODES {
        for tasks in TASKS {
            let (out, r, _) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{mode:?} on {tasks}");
            assert_eq!(
                out,
                format!(
                    "cannot connect to `{free}`: Connection refused\ncannot listen on `{in_use}`: Address already in use\n`nowhere` is not an address of the form host:port\n"
                ),
                "{mode:?} on {tasks}"
            );
        }
    }
    drop(held);
}

/// A task reads a connection that nobody writes to; `main` closes it meanwhile.
const CLOSED_WHILE_READ: &str = "function reader(c: Conn, ready: Channel<I64>) -> Text
effects { net }
{
  send<I64>(ready, 1)
  match net_read(c, 100) {
    Ok(b) => {
      return \"read \" + text_of_int(bytes_length(b))
    }
    Err(e) => {
      return e
    }
  }
}

function spin(n: I64) -> I64 {
  var i = 0
  var s = 0
  while i < n {
    s = s + i
    i = i + 1
  }
  return s
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      match net_connect(net_listener_address(l)) {
        Ok(c) => {
          match net_accept(l) {
            Ok(other) => {
              const ready = channel<I64>(1)
              const r = spawn reader(c, ready)
              const _ = receive<I64>(ready)
              const _ = spin(100000)
              net_close(c)
              print(wait<Text>(r))
              net_close(other)
            }
            Err(e) => {
              print(e)
            }
          }
        }
        Err(e) => {
          print(e)
        }
      }
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn a_close_by_another_task_while_a_task_waits_in_a_read_makes_the_read_fail() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(CLOSED_WHILE_READ))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let before = descriptors();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, "the connection is closed\n", "{what}");
            descriptors_back(before, &what);
            for on in TASKS {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((out.clone(), None)),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

/// A server that accepts one connection, writes `hi` to it, and drops it without
/// `net_close`.
const DROPPED: &str = "function greet(l: Listener) -> Unit
effects { net }
{
  match net_accept(l) {
    Ok(c) => {
      match net_write(c, bytes_of_text(\"hi\")) {
        Ok(_) => {}
        Err(_) => {}
      }
    }
    Err(_) => {}
  }
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      print(net_listener_address(l))
      greet(l)
      print(\"greeted\")
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn a_connection_that_no_value_refers_to_is_closed_and_no_descriptor_is_left() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(DROPPED))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let before = descriptors();
            let (out, lines) = Lines::new();
            let (got, r) = std::thread::scope(|s| {
                let run = s.spawn(|| {
                    let mut host = LiveHost::new(out.clone(), false);
                    vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
                });
                let address = lines.recv_timeout(Duration::from_secs(120)).unwrap();
                let mut c = connect(&address);
                let mut got = Vec::new();
                // The end of the stream comes when the server dropped the connection.
                common::bounded("the end of the stream", || c.read_to_end(&mut got)).unwrap();
                (
                    got,
                    common::bounded("the end of the run", || run.join()).unwrap(),
                )
            });
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(got, b"hi", "{what}");
            assert!(out.text().ends_with("greeted\n"), "{what}");
            descriptors_back(before, &what);
        }
    }
}

/// `main` makes 100 connections to its own listener, spawns a reader on the server's end
/// of each, which waits, and a task that waits in `net_accept`, then `last`.
fn waiting(last: &str) -> String {
    program(&format!(
        "function reader(c: Conn) -> I64
effects {{ net }}
{{
  match net_read(c, 100) {{
    Ok(b) => {{
      return bytes_length(b)
    }}
    Err(_) => {{
      return -1
    }}
  }}
}}

function acceptor(l: Listener) -> I64
effects {{ net }}
{{
  match net_accept(l) {{
    Ok(_) => {{
      return 1
    }}
    Err(_) => {{
      return -1
    }}
  }}
}}

function spin() -> I64 {{
  var i = 0
  while i >= 0 {{
    i = i + 1
  }}
  return i
}}

function main() -> Unit
effects {{ io, net }}
{{
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      const address = net_listener_address(l)
      var clients: List<Conn> = []
      var ts: List<Task<I64>> = []
      for _ in list_range(0, 100) {{
        match net_connect(address) {{
          Ok(c) => {{
            clients = list_push<Conn>(clients, c)
            match net_accept(l) {{
              Ok(s) => {{
                ts = list_push<Task<I64>>(ts, spawn reader(s))
              }}
              Err(e) => {{
                print(e)
              }}
            }}
          }}
          Err(e) => {{
            print(e)
          }}
        }}
      }}
      const a = spawn acceptor(l)
      {last}
      var sum = wait<I64>(a)
      for t in ts {{
        sum = sum + wait<I64>(t)
      }}
      print(text_of_int(sum + list_length<Conn>(clients)))
    }}
    Err(e) => {{
      print(e)
    }}
  }}
}}
"
    ))
}

#[test]
fn the_step_limit_while_a_hundred_tasks_wait_in_reads_and_one_in_accept_ends_the_run_at_once() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &waiting("print(text_of_int(spin()))"))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (pool, before) = (threads(Some("rift-task")), descriptors());
            let start = Instant::now();
            let (o, _) = run_entry_tasks(&ws, main, Vec::new(), mode, Some(20_000_000), tasks);
            assert!(by_step_limit(&o), "{what}: {:?}", o.result);
            let took = start.elapsed();
            // The tasks would wait on the network for good: any bound shows that the stop
            // did not wait for them. Counting 20 million steps took 22 seconds in `off`
            // under ThreadSanitizer, and so long without the network too (plan 093).
            assert!(took < Duration::from_secs(60), "{what}: {took:?}");
            descriptors_back(before, &what);
            no_thread_left("rift-task", pool, &what);
            every_stack_unmapped(&what);
        }
    }
}

/// A host that performs effects as `LiveHost` does, sockets included, and panics at
/// `print("boom")`.
struct PanicsAtBoom<'a>(LiveHost<&'a mut Vec<u8>>);

impl Host for PanicsAtBoom<'_> {
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        self.0.effect(task, name, args)
    }

    fn begin(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Begun {
        if name == "print" && args[0].as_text() == "boom" {
            panic!("boom");
        }
        self.0.begin(task, name, args)
    }

    fn end(&mut self, task: &TaskId, name: &str, args: &[Value], result: &Result<Value, String>) {
        self.0.end(task, name, args, result)
    }

    fn sockets(&self) -> Sockets {
        self.0.sockets()
    }
}

#[test]
fn a_panic_while_a_hundred_tasks_wait_in_reads_and_one_in_accept_reaches_the_caller_at_once() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &waiting("print(\"boom\")"))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (pool, before) = (threads(Some("rift-task")), descriptors());
            let start = Instant::now();
            let mut out = Vec::new();
            let r = catch_unwind(AssertUnwindSafe(|| {
                let mut host = PanicsAtBoom(LiveHost::new(&mut out, false));
                vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
            }));
            let payload = r.expect_err("the run panics");
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom"), "{what}");
            let took = start.elapsed();
            assert!(took < Duration::from_secs(60), "{what}: {took:?}");
            descriptors_back(before, &what);
            no_thread_left("rift-task", pool, &what);
            every_stack_unmapped(&what);
        }
    }
}

/// A task waits for a connection; two others wait on a channel that nobody sends to, and
/// `main` waits for them.
const ACCEPT_AND_WAITERS: &str = "function acceptor(l: Listener) -> Unit
effects { io, net }
{
  match net_accept(l) {
    Ok(_) => {
      print(\"accepted\")
    }
    Err(e) => {
      print(e)
    }
  }
}

function waiter(c: Channel<I64>) -> I64 {
  match receive<I64>(c) {
    Some(v) => {
      return v
    }
    None => {
      return 0
    }
  }
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      print(net_listener_address(l))
      const c = channel<I64>(1)
      const a = spawn acceptor(l)
      const w1 = spawn waiter(c)
      const w2 = spawn waiter(c)
      print(text_of_int(wait<I64>(w1) + wait<I64>(w2)))
      wait<Unit>(a)
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn every_task_waiting_is_not_reported_while_a_task_waits_on_a_socket_but_is_after() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(ACCEPT_AND_WAITERS))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, lines) = Lines::new();
            let start = Instant::now();
            let r = std::thread::scope(|s| {
                let run = s.spawn(|| {
                    let mut host = LiveHost::new(out.clone(), false);
                    vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
                });
                let address = lines.recv_timeout(Duration::from_secs(120)).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                let c = connect(&address);
                let r = common::bounded("the end of the run", || run.join()).unwrap();
                drop(c);
                r
            });
            assert!(start.elapsed() >= Duration::from_millis(300), "{what}");
            let trap = r.expect_err("every task waits once the connection came");
            assert_eq!(trap.message, "every task is waiting", "{what}");
            assert!(out.text().ends_with("accepted\n"), "{what}: {}", out.text());
            let waiting: Vec<String> = trap.waiting.iter().map(|w| w.task.to_string()).collect();
            assert!(
                waiting.contains(&"2".to_string())
                    && waiting.contains(&"3".to_string())
                    && !waiting.contains(&"1".to_string()),
                "{what}: {waiting:?}"
            );
        }
    }
}

#[test]
fn fifty_recordings_of_the_echo_program_on_one_and_on_eight_threads_replay_byte_equal() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &echo(50, 100))]);
    for tasks in TASKS {
        for i in 0..50 {
            let mode = MODES[i % 3];
            let what = format!("recording {i}, {mode:?} on {tasks}");
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}");
            assert_eq!(out, "5000\n", "{what}");
            for on in TASKS {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((out.clone(), None)),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

/// Plan 092: a function returns a `Conn`, another a `List<Conn>`, and a record holds a
/// `Conn`. `main` serves `n` connections that one function opened and returned, and
/// prints how many of the answers were right.
fn returned_conns(n: i64) -> String {
    program(&format!(
        "type Peer = record {{
  name: Text
  conn: Conn
}}

function serve(c: Conn) -> Unit
effects {{ net }}
{{
  match net_read(c, 4096) {{
    Ok(b) => {{
      match net_write(c, b) {{
        Ok(_) => {{}}
        Err(_) => {{}}
      }}
    }}
    Err(_) => {{}}
  }}
  net_close(c)
}}

function server(l: Listener, n: I64) -> Unit
effects {{ net }}
{{
  var ts: List<Task<Unit>> = []
  for _ in list_range(0, n) {{
    match net_accept(l) {{
      Ok(c) => {{
        ts = list_push<Task<Unit>>(ts, spawn serve(c))
      }}
      Err(_) => {{}}
    }}
  }}
  for t in ts {{
    wait<Unit>(t)
  }}
}}

function connect(address: Text) -> Result<Conn, Text>
effects {{ net }}
{{
  return net_connect(address)
}}

function open(address: Text, n: I64) -> Result<List<Peer>, Text>
effects {{ net }}
{{
  var peers: List<Peer> = []
  for i in list_range(0, n) {{
    const c = connect(address)?
    peers = list_push<Peer>(peers, Peer {{ name: \"p\" + text_of_int(i), conn: c }})
  }}
  return Ok(peers)
}}

function conns(peers: List<Peer>) -> List<Conn> {{
  return list_map<Peer, Conn>(peers, fn(p: Peer) -> Conn {{ return p.conn }})
}}

function main() -> Result<Unit, Text>
effects {{ io, net }}
{{
  const l = net_listen(\"127.0.0.1:0\")?
  const s = spawn server(l, {n})
  const peers = open(net_listener_address(l), {n})?
  var right = 0
  var i = 0
  for c in conns(peers) {{
    const m = bytes_of_text(peers[i].name)
    net_write(c, m)?
    var got = bytes_empty()
    var going = true
    while going && bytes_length(got) < bytes_length(m) {{
      const b = net_read(c, 4096)?
      going = bytes_length(b) > 0
      got = bytes_concat(got, b)
    }}
    if got == m {{
      right = right + 1
    }}
    net_close(c)
    i = i + 1
  }}
  wait<Unit>(s)
  print(text_of_int(right))
  return Ok(())
}}
"
    ))
}

#[test]
fn a_list_of_connections_returned_from_a_function_serves_and_replays_byte_equal() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &returned_conns(20))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let before = descriptors();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, "20\n", "{what}");
            descriptors_back(before, &what);
            for on in TASKS {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((out.clone(), None)),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

#[test]
fn a_trace_writes_a_socket_inside_a_record_a_list_or_a_map_by_its_id() {
    use rift::host::{decode_value, detached, encode_value};
    use rift::net::{Kind, Socket, SocketId};
    let conn = Value::handle(Socket::recorded(
        SocketId::parse("2#1").unwrap(),
        Kind::Conn,
    ));
    let mut map = rift::value::Map::with_capacity(1);
    map.make_mut()
        .insert(rift::value::Key(Value::text("k")), conn.clone());
    let value = Value::Record(
        vec![
            Value::List([conn.clone(), Value::Int(3)].into_iter().collect()),
            Value::Map(map),
            Value::variant(0, [conn]),
        ]
        .into(),
    );
    let kept = detached(&value);
    let json = encode_value(&kept).to_string();
    assert_eq!(json.matches(r#"{"conn":"2#1"}"#).count(), 3, "{json}");
    let back = decode_value(&rift::json::parse(&json).unwrap()).unwrap();
    assert_eq!(encode_value(&back).to_string(), json);
}

/// Two tasks read one connection at once, which the test writes 2,000 numbered messages
/// of 8 bytes to; each prints what it read, read by read.
const TWO_READERS: &str = "function reader(c: Conn, who: Text) -> I64
effects { io, net }
{
  var n = 0
  var going = true
  while going {
    match net_read(c, 8) {
      Ok(b) => {
        if bytes_length(b) == 0 {
          going = false
        } else {
          n = n + bytes_length(b)
          print(who + \" \" + text_of_bytes_lossy(b))
        }
      }
      Err(_) => {
        going = false
      }
    }
  }
  return n
}

function main() -> Unit
effects { io, env, net }
{
  match net_connect(program_args()[0]) {
    Ok(c) => {
      const a = spawn reader(c, \"a\")
      const b = spawn reader(c, \"b\")
      print(text_of_int(wait<I64>(a) + wait<I64>(b)))
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn two_tasks_that_read_one_connection_at_once_replay_with_no_order_of_their_reads_in_the_trace() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(TWO_READERS))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let mut orders = BTreeSet::new();
    for i in 0..12 {
        let mode = MODES[i % 3];
        let what = format!("recording {i}, {mode:?} on 8");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let peer = std::thread::spawn(move || {
            let (mut c, _) =
                common::bounded("the connection of the program", || listener.accept()).unwrap();
            for k in 0..2000u32 {
                c.write_all(format!("{k:07}.").as_bytes()).unwrap();
            }
        });
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, true).with_args(vec![address]);
        let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, 8));
        let trace = trace_of(host.recorded.take().unwrap(), &r);
        drop(host);
        common::bounded("the thread of the other side", || peer.join()).unwrap();
        assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
        let out = String::from_utf8(out).unwrap();
        assert!(out.ends_with("\n16000\n"), "{what}");
        // Each read got whole messages of one write or parts of them, in order between
        // the two tasks: every byte once.
        let mut read: Vec<String> = out
            .lines()
            .filter_map(|l| l.split_once(' ').map(|(_, m)| m.to_string()))
            .collect();
        read.sort();
        assert_eq!(read.concat().len(), 16000, "{what}");
        // The trace has no order of the two tasks' reads: each replays its own results.
        for on in TASKS {
            assert_eq!(
                replay_on(&ws, mode, None, on, &trace),
                Ok((out.clone(), None)),
                "{what}, replayed on {on}"
            );
        }
        let who: String = out.lines().filter_map(|l| l.get(..1)).collect();
        orders.insert(who);
    }
    assert!(
        orders.len() >= 2,
        "twelve recordings gave one order of the reads, so replay was not tested"
    );
}

#[test]
fn rift_run_writes_a_workers_line_to_a_pipe_while_the_entry_waits_in_accept() {
    use std::io::{BufRead, BufReader};
    let _s = serial();
    let dir = TestDir::new("p087-accept-log");
    let src = program(
        "function worker() -> Unit
effects { io }
{
  print(\"worker ready\")
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      print(net_listener_address(l))
      const w = spawn worker()
      match net_accept(l) {
        Ok(_) => {
          print(\"accepted\")
        }
        Err(e) => {
          print(e)
        }
      }
      wait<Unit>(w)
    }
    Err(e) => {
      print(e)
    }
  }
}
",
    )
    .replace("module t", "module srv");
    std::fs::write(dir.join("srv.rift"), src).unwrap();
    for mode in ["off", "tir", "typed"] {
        for tasks in ["1", "8"] {
            let what = format!("{mode} on {tasks}");
            let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
                .args(["run", "srv.rift", "--tasks", tasks])
                .current_dir(&*dir)
                .env("RIFT_NATIVE", mode)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let output = BufReader::new(child.stdout.take().unwrap());
            let (lines, read) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                for line in output.lines() {
                    if lines.send(line.unwrap()).is_err() {
                        return;
                    }
                }
            });
            // The address and the worker's line come while `main` waits in `net_accept`,
            // before any connection: the run writes its output before it sleeps.
            let address = read.recv_timeout(Duration::from_secs(120));
            let ready = read.recv_timeout(Duration::from_secs(120));
            let connected = address.as_ref().ok().map(TcpStream::connect);
            if ready.is_err() || connected.is_none() {
                let _ = child.kill();
            }
            let out = common::bounded("the end of the `rift` process", || child.wait_with_output())
                .unwrap();
            common::bounded("the thread that reads the output", || reader.join()).unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(ready.as_deref(), Ok("worker ready"), "{what}: {stderr}");
            let rest: Vec<String> = read.try_iter().collect();
            assert_eq!(rest, ["accepted"], "{what}: {stderr}");
            assert!(out.status.success(), "{what}: {stderr}");
        }
    }
}

/// `main` spawns a task that waits in `net_accept` on a listener nobody connects to, and
/// returns.
const RETURNS_WHILE_ACCEPTING: &str = "function acceptor(l: Listener) -> Unit
effects { io, net }
{
  match net_accept(l) {
    Ok(_) => {
      print(\"accepted\")
    }
    Err(e) => {
      print(e)
    }
  }
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const a = spawn acceptor(l)
      print(\"main returns\")
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn the_end_of_main_while_a_task_waits_in_accept_stops_the_run_with_the_waiting_task() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(RETURNS_WHILE_ACCEPTING))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let before = descriptors();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert_eq!(out, "main returns\n", "{what}");
            let trap = r.expect_err("the run stops");
            assert_eq!(
                trap.message, "the entry returned while tasks waited on the network",
                "{what}"
            );
            let waiting: Vec<(String, &str)> = (trap.waiting.iter())
                .map(|w| (w.task.to_string(), w.waits.name()))
                .collect();
            assert_eq!(waiting, [("1".to_string(), "net_accept")], "{what}");
            descriptors_back(before, &what);
            for on in TASKS {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((out.clone(), Some(trap.message.clone()))),
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

#[test]
fn rift_run_of_a_program_with_the_network_serves_itself_and_replays_its_recording() {
    let _s = serial();
    let dir = TestDir::with_files(
        "p087-rift-run",
        &[("app.rift", &echo(4, 10).replace("module t", "module app"))],
    );
    let mut p = rift::project::Project::load(&dir, 2).unwrap();
    let call = |p: &mut rift::project::Project, args: &str| {
        rift::tools::call(p, "rift_run", &rift::json::parse(args).unwrap(), "test").unwrap()
    };
    let run = call(&mut p, r#"{"record":true}"#);
    let output = rift::json::Json::Str("40\n".into());
    assert_eq!(run.get("output"), Some(&output), "{run}");
    let Some(rift::json::Json::Str(trace)) = run.get("trace_file") else {
        panic!("{run}")
    };
    let opened = rift::net::opened();
    let replay = call(&mut p, &format!("{{\"replay\":\"{trace}\"}}"));
    assert_eq!(replay.get("output"), Some(&output), "{replay}");
    assert_eq!(rift::net::opened(), opened, "the replay opened a socket");
}

/// The code of each diagnostic of `body` in module `t`, with the lints.
fn all_codes(body: &str) -> Vec<&'static str> {
    common::codes(&program(body))
}

#[test]
fn a_listener_or_a_connection_is_allowed_wherever_a_value_may_be() {
    let _s = serial();
    // Plan 092: these were `NET001` before.
    let allowed = [
        "function f(l: Listener) -> Listener {\n  return l\n}\n",
        "function f(c: Conn) -> Result<Conn, Text> {\n  return Ok(c)\n}\n",
        "type R = record {\n  c: Conn\n}\n",
        "type U = union {\n  Has(Listener)\n}\n",
        "function f(m: Map<Text, Conn>) -> I64 {\n  return 0\n}\n",
        "function f(o: Option<Conn>) -> I64 {\n  return 0\n}\n",
        "function f(l: List<List<Conn>>) -> I64 {\n  return 0\n}\n",
        "function f(c: Conn) -> I64 {\n  const g = fn() -> I64 {\n    const _ = c\n    return 1\n  }\n  return g()\n}\n",
    ];
    for body in allowed {
        assert_eq!(all_codes(body), Vec::<&str>::new(), "{body}");
    }
    let allowed = "function use(c: Conn, cs: List<Conn>, l: Listener, ch: Channel<Conn>) -> I64
effects { net }
{
  const all: List<Conn> = list_push<Conn>(cs, c)
  send<Conn>(ch, all[0])
  net_close_listener(l)
  return list_length<Conn>(all)
}

function f(c: Conn, cs: List<Conn>, l: Listener, ch: Channel<Conn>) -> I64
effects { net }
{
  const t = spawn use(c, cs, l, ch)
  return wait<I64>(t)
}
";
    assert_eq!(all_codes(allowed), Vec::<&str>::new());
    let compared = "function f(a: Conn, b: Conn) -> Bool {\n  return a == b\n}\n";
    assert_eq!(all_codes(compared), ["TYP008"]);
    let key = "function f(m: Map<Listener, I64>) -> I64 {\n  return 0\n}\n";
    assert!(all_codes(key).contains(&"TYP013"));
    let law = "law l(c: Conn) {\n  return true\n}\n";
    assert!(all_codes(law).contains(&"LAW004"), "{:?}", all_codes(law));
    // A module's own type named `Conn` hides the built-in one.
    let own =
        "type Conn = record {\n  n: I64\n}\n\nfunction f() -> Conn {\n  return Conn { n: 1 }\n}\n";
    assert_eq!(all_codes(own), Vec::<&str>::new());
}

/// `record`, with `args` for `program_args`.
fn record_args(
    ws: &Workspace,
    mode: Native,
    tasks: usize,
    args: &[&str],
) -> (String, Result<Value, Trap>, String) {
    let main = vm::find_entry(ws, None).unwrap();
    let mut out = Vec::new();
    let args = args.iter().map(|a| a.to_string()).collect();
    let mut host = LiveHost::new(&mut out, true).with_args(args);
    let r = vm::run(ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
    let trace = trace_of(host.recorded.take().unwrap(), &r);
    drop(host);
    (String::from_utf8(out).unwrap(), r, trace)
}

/// `main` spawns a task that waits in `net_accept` and then, by its argument, stops with
/// an index outside a list, returns `Err`, or returns.
const ENDS_WHILE_ACCEPTING: &str = "function acceptor(l: Listener) -> Unit
effects { net }
{
  match net_accept(l) {
    Ok(_) => {}
    Err(_) => {}
  }
}

function boom(xs: List<I64>) -> I64 {
  return xs[5]
}

function main() -> Result<Unit, Text>
effects { io, env, net }
{
  const l = net_listen(\"127.0.0.1:0\")?
  const a = spawn acceptor(l)
  const how = program_args()[0]
  if how == \"index\" {
    print(text_of_int(boom([1])))
  }
  if how == \"err\" {
    return Err(\"the entry failed\")
  }
  return Ok(())
}
";

#[test]
fn an_error_of_the_entry_while_a_task_waits_on_the_network_is_the_runs_error() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(ENDS_WHILE_ACCEPTING))]);
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            // A run-time error of the entry: its own message and frames.
            let (_, r, trace) = record_args(&ws, mode, tasks, &["index"]);
            let trap = r.expect_err("the entry stops");
            assert_eq!(
                trap.message, "index 5 is outside the list (length 1)",
                "{what}"
            );
            let frames = failure(&ws, trap.clone()).frames;
            let names: Vec<&str> = frames.iter().map(|f| f.0.as_str()).collect();
            assert_eq!(names, ["t.boom", "t.main"], "{what}");
            for on in TASKS {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((String::new(), Some(trap.message.clone()))),
                    "{what}, replayed on {on}"
                );
            }
            // A returned `Err`: the run's result, as for any run.
            let (_, r, trace) = record_args(&ws, mode, tasks, &["err"]);
            let v = r.unwrap_or_else(|t| panic!("{what}: {}", t.message));
            assert_eq!(
                rift::host::Returned::of_value(&v),
                rift::host::Returned::Err("the entry failed".into()),
                "{what}"
            );
            for on in TASKS {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((String::new(), None)),
                    "{what}, replayed on {on}"
                );
            }
            // An entry that ended well: the run does not wait for the task.
            let (_, r, _) = record_args(&ws, mode, tasks, &["ok"]);
            let trap = r.expect_err("the run stops");
            assert_eq!(trap.message, rift::tasks::STRANDED, "{what}");
        }
    }
}

/// A task spins and then prints `boom`, which the host panics at, after `main` returned
/// while another task waits in `net_accept`.
const PANICS_AFTER_RETURN: &str = "function acceptor(l: Listener) -> Unit
effects { net }
{
  match net_accept(l) {
    Ok(_) => {}
    Err(_) => {}
  }
}

function late() -> Unit
effects { io }
{
  var i = 0
  while i < 200000 {
    i = i + 1
  }
  print(\"boom\")
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const a = spawn acceptor(l)
      const b = spawn late()
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn a_panic_of_a_task_after_the_entry_returned_while_a_task_waits_on_the_network_reaches_the_caller()
{
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(PANICS_AFTER_RETURN))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let mut out = Vec::new();
            let r = catch_unwind(AssertUnwindSafe(|| {
                let mut host = PanicsAtBoom(LiveHost::new(&mut out, false));
                vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
            }));
            let payload = r.expect_err("the run panics");
            assert_eq!(payload.downcast_ref::<&str>(), Some(&"boom"), "{what}");
        }
    }
}

/// `main` makes 100 connections to its own listener. A task accepts them and one more,
/// and spawns a reader on the server's end of each, which tells `main` it started, then
/// reads. `main` gets one note for each connection it made and then, by its argument,
/// returns, which closes its ends, or first passes its ends to a task that holds them
/// while it waits in `net_accept` on a second listener.
///
/// A connection the system refuses (no free port, no descriptor left) gets no note: it
/// has no reader. So `main` waits for one note per connection it made, and an accept that
/// fails sends a note in place of its reader's. With a fixed count of 100 notes, a refused
/// connection made `main` wait for good, and the test hang (plan 093).
const READERS: &str = "function reader(c: Conn, up: Channel<I64>) -> Unit
effects { net }
{
  send<I64>(up, 1)
  match net_read(c, 10) {
    Ok(_) => {}
    Err(_) => {}
  }
}

function acceptor(l: Listener, n: I64, up: Channel<I64>) -> Unit
effects { net }
{
  var tasks: List<Task<Unit>> = []
  for _ in list_range(0, n + 1) {
    match net_accept(l) {
      Ok(c) => {
        tasks = list_push<Task<Unit>>(tasks, spawn reader(c, up))
      }
      Err(_) => {
        send<I64>(up, 0)
      }
    }
  }
  for t in tasks {
    wait<Unit>(t)
  }
}

function keeper(held: List<Conn>, l: Listener) -> I64
effects { net }
{
  match net_accept(l) {
    Ok(_) => {}
    Err(_) => {}
  }
  return list_length<Conn>(held)
}

function main() -> Unit
effects { io, env, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const up = channel<I64>(4)
      const a = spawn acceptor(l, 100, up)
      var held: List<Conn> = []
      for _ in list_range(0, 100) {
        match net_connect(net_listener_address(l)) {
          Ok(c) => {
            held = list_push<Conn>(held, c)
          }
          Err(e) => {
            print(e)
          }
        }
      }
      for _ in list_range(0, list_length<Conn>(held)) {
        match receive<I64>(up) {
          Some(_) => {}
          None => {}
        }
      }
      print(\"connected \" + text_of_int(list_length<Conn>(held)))
      if program_args()[0] == \"keep\" {
        match net_listen(\"127.0.0.1:0\") {
          Ok(l2) => {
            const k = spawn keeper(held, l2)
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

#[test]
fn the_end_of_main_lists_every_task_that_waits_on_the_network_in_one_order() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(READERS))]);
    let main = vm::find_entry(&ws, None).unwrap();
    // The acceptor is task 1, the readers 1.1 to 1.100, and the keeper task 2.
    let readers: Vec<String> = (1..=100).map(|k| format!("1.{k}")).collect();
    let mut kept = vec!["1".to_string()];
    kept.extend(readers.iter().cloned());
    kept.push("2".to_string());
    for how in ["return", "keep"] {
        for mode in MODES {
            for tasks in TASKS {
                let what = format!("{how}, {mode:?} on {tasks}");
                for _ in 0..3 {
                    let before = descriptors();
                    let (out, r, trace) = record_args(&ws, mode, tasks, &[how]);
                    assert_eq!(out, "connected 100\n", "{what}");
                    let trap = r.expect_err("the run stops");
                    assert_eq!(trap.message, rift::tasks::STRANDED, "{what}");
                    let waiting: Vec<String> =
                        trap.waiting.iter().map(|w| w.task.to_string()).collect();
                    let ordered = trap.waiting.windows(2).all(|w| w[0].task < w[1].task);
                    assert!(ordered, "{what}: {waiting:?}");
                    if how == "keep" {
                        // Kept by a task, the readers' streams stay open: every task waits.
                        assert_eq!(waiting, kept, "{what}");
                    } else {
                        // Returning closes `main`'s ends, and the system reports each end
                        // of stream to its reader a moment later: a reader whose end the
                        // system had not reported when the run stopped is listed too
                        // (`Run::strand_unless_ready`). The acceptor always waits.
                        assert_eq!(waiting.first().map(String::as_str), Some("1"), "{what}");
                        let rest = waiting[1..].iter().all(|t| readers.contains(t));
                        assert!(rest, "{what}: {waiting:?}");
                    }
                    descriptors_back(before, &what);
                    for on in TASKS {
                        let mut out = Vec::new();
                        let mut host = ReplayHost::new(&mut out, read_trace(&trace).unwrap());
                        let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, on));
                        assert!(host.divergence.is_none(), "{what}, replayed on {on}");
                        drop(host);
                        let replayed = r.expect_err("the replay stops");
                        assert_eq!(replayed.message, trap.message, "{what}, replayed on {on}");
                        let listed: Vec<String> = replayed
                            .waiting
                            .iter()
                            .map(|w| w.task.to_string())
                            .collect();
                        // The trace fixes the list.
                        assert_eq!(listed, waiting, "{what}, replayed on {on}");
                    }
                }
            }
        }
    }
}

/// Plan 093: after the entry returned, the run found only socket waiters left and looked
/// at the sockets they wait on; meanwhile the poller woke the readers, whose streams
/// `main`'s return had ended, and put them on a queue. The look saw only the acceptor
/// waiting, found nothing ready, and stopped the run, so the readers on the queue left
/// through their stop path and were listed. Here the poller tells its events 20 ms late
/// and each look sleeps 60 ms before it reads the waited sockets, so the readers are
/// made ready during the look.
#[test]
fn a_task_made_ready_while_the_run_looks_at_the_waited_sockets_is_not_listed() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(&READERS.replace("100", "10")))]);
    struct Pauses;
    impl Drop for Pauses {
        fn drop(&mut self) {
            rift::poller::pause_before_ready(0);
            rift::tasks::pause_before_look(0);
        }
    }
    rift::poller::pause_before_ready(20);
    rift::tasks::pause_before_look(60);
    let _pauses = Pauses;
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            for _ in 0..3 {
                let (out, r, _) = record_args(&ws, mode, tasks, &["return"]);
                assert_eq!(out, "connected 10\n", "{what}");
                let trap = r.expect_err("the run stops");
                assert_eq!(trap.message, rift::tasks::STRANDED, "{what}");
                let waiting: Vec<String> =
                    trap.waiting.iter().map(|w| w.task.to_string()).collect();
                assert_eq!(waiting, ["1"], "{what}");
            }
        }
    }
}

/// Lowers the process's limit of open descriptors until it is dropped.
struct DescriptorLimit(libc::rlimit);

impl DescriptorLimit {
    fn set(most: usize) -> DescriptorLimit {
        // SAFETY: `rlimit` is two integers, which `getrlimit` writes.
        let mut was: libc::rlimit = unsafe { std::mem::zeroed() };
        // SAFETY: `was` is a valid place for `getrlimit` to write.
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut was) }, 0);
        let now = libc::rlimit {
            rlim_cur: most as libc::rlim_t,
            rlim_max: was.rlim_max,
        };
        // SAFETY: `now` is a valid limit to read.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &now) }, 0);
        DescriptorLimit(was)
    }
}

impl Drop for DescriptorLimit {
    fn drop(&mut self) {
        // SAFETY: the limit read in `set` is a valid limit to read.
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &self.0) };
    }
}

/// Plan 093: the test above hung, with every thread of the pool asleep, when the system
/// refused some of `main`'s connections (repeated runs of the test had used every
/// ephemeral port, each held 30 seconds after its close). Each refused connection had no
/// reader, and `main` waited for 100 notes. Here the process has descriptors for about
/// 30 connections, so the system refuses the rest, and the run must end.
#[test]
fn the_program_of_the_end_of_main_ends_when_the_system_refuses_connections() {
    let _s = serial();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (sent, got) = mpsc::channel();
            let (limited, go) = mpsc::channel();
            std::thread::spawn(move || {
                let ws = workspace(&[("t.rift", &program(READERS))]);
                let main = vm::find_entry(&ws, None).unwrap();
                let _ = sent.send(None);
                let _ = go.recv();
                let mut out = Vec::new();
                let mut host = LiveHost::new(&mut out, false).with_args(vec!["return".into()]);
                let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
                drop(host);
                let message = r.err().map(|t| t.message);
                let _ = sent.send(Some((String::from_utf8(out).unwrap(), message)));
            });
            // The workspace is built before the limit is lowered.
            assert!(
                common::bounded("the thread that builds the run", || got.recv())
                    .unwrap()
                    .is_none()
            );
            let before = descriptors();
            let limit = DescriptorLimit::set(before + 64);
            limited.send(()).unwrap();
            let ended = got.recv_timeout(Duration::from_secs(60));
            drop(limit);
            let ended = ended.ok().flatten();
            let (out, message) = ended.unwrap_or_else(|| panic!("{what}: the run did not end"));
            // The system refuses with its limit of descriptors, or, when the machine has
            // no loopback port left (each closed connection holds one for 30 seconds),
            // with that: either way the program's connections are refused and it ends.
            let refused = out.contains("Too many open files")
                || out.contains("Can't assign requested address");
            assert!(refused, "{what}: {out}");
            assert!(message.is_some(), "{what}: {out}");
            descriptors_back(before, &what);
        }
    }
}

/// Rounds of a listener whose task accepts until the listener is closed, which `main`
/// does after it connected to the listener itself and some steps, while the test connects
/// to it without pause.
const CLOSED_WHILE_ACCEPTING: &str = "function acceptor(l: Listener) -> I64
effects { net }
{
  var n = 0
  var going = true
  while going {
    match net_accept(l) {
      Ok(_) => {
        n = n + 1
      }
      Err(_) => {
        going = false
      }
    }
  }
  return n
}

function main() -> Unit
effects { io, net }
{
  for _ in list_range(0, 10) {
    match net_listen(\"127.0.0.1:0\") {
      Ok(l) => {
        print(net_listener_address(l))
        const a = spawn acceptor(l)
        match net_connect(net_listener_address(l)) {
          Ok(c) => {
            var i = 0
            while i < 200000 {
              i = i + 1
            }
            net_close_listener(l)
            const _ = wait<I64>(a)
            net_close(c)
          }
          Err(e) => {
            print(e)
          }
        }
      }
      Err(e) => {
        print(e)
      }
    }
  }
  print(\"done\")
}
";

#[test]
fn a_listener_closed_while_its_task_accepts_leaves_no_descriptor_open() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(CLOSED_WHILE_ACCEPTING))]);
    let main = vm::find_entry(&ws, None).unwrap();
    // Each accept sleeps after the system gave it its descriptor, so the close of the
    // listener, which `main` makes meanwhile on another thread, comes while the call is
    // in the system. The pause ends with the test, also when it fails.
    struct Pause;
    impl Drop for Pause {
        fn drop(&mut self) {
            rift::net::pause_after_accept(0);
        }
    }
    rift::net::pause_after_accept(50);
    let _pause = Pause;
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let before = descriptors();
            let (out, lines) = Lines::new();
            let address = Mutex::new(String::new());
            let r = std::thread::scope(|s| {
                let run = s.spawn(|| {
                    let mut host = LiveHost::new(out.clone(), false);
                    vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks))
                });
                // Four threads connect to the latest address without pause until the
                // run is done; each connection resets as it is dropped.
                let first = lines.recv_timeout(Duration::from_secs(120)).unwrap();
                *address.lock().unwrap() = first;
                let address = &address;
                for _ in 0..4 {
                    s.spawn(move || {
                        loop {
                            let a = address.lock().unwrap().clone();
                            if a == "done" {
                                return;
                            }
                            if let Ok(c) = TcpStream::connect(&a) {
                                // The server may have reset it already.
                                set_linger_zero(&c);
                                drop(c);
                            }
                        }
                    });
                }
                loop {
                    let next = lines.recv_timeout(Duration::from_secs(60)).unwrap();
                    let done = next == "done";
                    *address.lock().unwrap() = next;
                    if done {
                        break;
                    }
                }
                common::bounded("the end of the run", || run.join()).unwrap()
            });
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            descriptors_back(before, &what);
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

#[test]
fn a_replay_of_a_recording_ended_from_outside_while_the_entry_accepts_says_the_trace_ended() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(ACCEPTS_TWO))]);
    let main = vm::find_entry(&ws, None).unwrap();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let (out, lines) = Lines::new();
            let entries = std::thread::scope(|s| {
                let run = s.spawn(|| {
                    let mut host = LiveHost::new(out.clone(), true);
                    let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
                    (r, host.recorded.take().unwrap())
                });
                let address = lines.recv_timeout(Duration::from_secs(120)).unwrap();
                let a = connect(&address);
                let b = connect(&address);
                let (r, entries) = common::bounded("the end of the run", || run.join()).unwrap();
                drop((a, b));
                assert!(r.is_ok(), "{what}");
                entries
            });
            // The trace as a recording that Ctrl-C ended in the second `net_accept` has
            // it: no line of that call or after, and no `returned`.
            let second = (entries.iter())
                .enumerate()
                .filter(|(_, e)| e.effect == "net_accept")
                .nth(1)
                .map(|(i, _)| i)
                .unwrap();
            let trace = Trace {
                entry: "t.main".into(),
                program: "p".into(),
                entries: entries[..second].to_vec(),
                returned: None,
                waiting: false,
                stopped: None,
            };
            let trace = write_trace(&trace);
            for on in TASKS {
                let mut out = Vec::new();
                let mut host = ReplayHost::new(&mut out, read_trace(&trace).unwrap());
                let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, on));
                assert!(host.divergence.is_none(), "{what}, replayed on {on}");
                drop(host);
                let text = String::from_utf8(out).unwrap();
                assert!(
                    text.ends_with("\naccepted 0\n"),
                    "{what}, replayed on {on}: {text}"
                );
                let trap = r.expect_err("the replay stops where the trace ended");
                assert_eq!(
                    trap.message,
                    rift::tasks::TRACE_ENDED,
                    "{what}, replayed on {on}"
                );
                let waiting: Vec<(String, &str)> = (trap.waiting.iter())
                    .map(|w| (w.task.to_string(), w.waits.name()))
                    .collect();
                assert_eq!(
                    waiting,
                    [(String::new(), "net_accept")],
                    "{what}, replayed on {on}"
                );
            }
        }
    }
}

/// Plan 092: a connection in a message that holds the channel it was sent on, a cycle of
/// counted values that is never freed. `ENDING` picks how `main` ends after it made the
/// cycle: it returns, it stops with an index outside a list, or it loops into the step
/// limit.
fn socket_in_a_cycle(ending: &str) -> String {
    program(&format!(
        "type Msg = record {{
  conn: Conn
  back: Channel<Msg>
}}

function accept(l: Listener) -> Unit
effects {{ net }}
{{
  match net_accept(l) {{
    Ok(c) => {{
      const ch = channel<Msg>(1)
      send<Msg>(ch, Msg {{ conn: c, back: ch }})
    }}
    Err(_) => {{}}
  }}
}}

function main() -> Unit
effects {{ io, net }}
{{
  match net_listen(\"127.0.0.1:0\") {{
    Ok(l) => {{
      const a = spawn accept(l)
      match net_connect(net_listener_address(l)) {{
        Ok(c) => {{
          const ch = channel<Msg>(1)
          send<Msg>(ch, Msg {{ conn: c, back: ch }})
        }}
        Err(e) => {{
          // A refused connection leaves `accept` in `net_accept`: the close ends it, so
          // the test fails on the output and does not hang (plan 093).
          print(e)
          net_close_listener(l)
        }}
      }}
      wait<Unit>(a)
      print(\"made\")
{ending}    }}
    Err(e) => print(e)
  }}
}}
"
    ))
}

#[test]
fn a_connection_in_a_cycle_of_values_is_closed_when_the_run_ends_in_any_way() {
    let _s = serial();
    let endings = [
        ("returns", ""),
        (
            "stops",
            "      const xs: List<I64> = []\n      print(text_of_int(xs[1]))\n",
        ),
        (
            "loops",
            "      var i = 0\n      while i >= 0 {\n        i = i + 1\n      }\n",
        ),
    ];
    for (what, ending) in endings {
        let ws = workspace(&[("t.rift", &socket_in_a_cycle(ending))]);
        for mode in MODES {
            for tasks in TASKS {
                let before = descriptors();
                let (out, r, _) = record(&ws, mode, Some(200_000), tasks);
                let what = format!("main {what}, {mode:?} on {tasks}");
                assert!(out.starts_with("made\n"), "{what}: {out}");
                assert_eq!(
                    r.is_ok(),
                    ending.is_empty(),
                    "{what}: {:?}",
                    r.err().map(|t| t.message)
                );
                descriptors_back(before, &what);
            }
        }
    }
}

/// `main` returns while 100 tasks sleep, 100 wait for a message with a time limit, and
/// 100 for a connection with one (the case `timed` of the stress harness).
const RETURNS_WHILE_TIMED: &str = "function sleeper(ms: I64) -> Unit
effects { io, clock }
{
  sleep_ms(ms)
  print(\"slept\")
}

function on_channel(c: Channel<I64>, ms: I64) -> Unit
effects { io, clock }
{
  match receive_within<I64>(c, ms) {
    Ok(_) => print(\"a message\")
    Err(e) => print(e)
  }
}

function on_listener(l: Listener, ms: I64) -> Unit
effects { io, net, clock }
{
  match net_accept_within(l, ms) {
    Ok(_) => print(\"a connection\")
    Err(e) => print(e)
  }
}

function main() -> Unit
effects { io, net, clock }
{
  const c = channel<I64>(1)
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      var i = 0
      while i < 100 {
        const a = spawn sleeper(1 + i % 5)
        const b = spawn on_channel(c, 1 + i % 5)
        const d = spawn on_listener(l, 1 + i % 5)
        i = i + 1
      }
    }
    Err(e) => {
      print(e)
    }
  }
}
";

/// The stress harness of plan 093, which `scripts/stress-end-of-entry.sh` runs: the
/// program of `the_end_of_main_lists_every_task_that_waits_on_the_network_in_one_order`,
/// with `RIFT_STRESS_READERS` readers (100 in the test), `RIFT_STRESS_RUNS` times in one
/// row (`RIFT_STRESS_MODE`: `off`, `tir`, or `typed`; `RIFT_STRESS_TASKS` threads;
/// `RIFT_STRESS_RECORD` 1 for a recording host; `RIFT_STRESS_CASE` `return` or `keep`).
/// With the case `timed` (plan 094) the program is `RETURNS_WHILE_TIMED`: the entry
/// returns while `RIFT_STRESS_READERS` tasks sleep, as many wait for a message with a
/// time limit, and as many for a connection with one. The run must end well when their
/// times ended, with a line of each task; any other end is a wrong run. It makes no
/// connection.
/// It prints one line with the runs, the wrong lists (a list the rule of
/// `Run::strand_unless_ready` does not allow), the late ones (allowed, but with readers
/// whose end of stream the system had not reported when the run stopped), the runs in
/// which a connection could not be made, and the hangs.
///
/// A run longer than `RIFT_STRESS_BOUND_S` seconds is a hang: the process samples itself
/// into the directory `RIFT_STRESS_OUT` and exits with status 3. A run whose program
/// printed that it could not connect is not a hang of the runtime: its `main` waits for
/// readers that were never made, as the program says.
///
/// Each connection leaves a port of the system's ephemeral range in `TIME_WAIT` for 30
/// seconds (on macOS), and the range has 16,384 ports for the whole machine. So the runs
/// are paced: at most `RIFT_STRESS_PORTS` connections (3,000) in any 30 seconds.
#[test]
#[ignore]
fn stress_the_end_of_the_entry_while_tasks_wait_on_the_network() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static AT: AtomicU64 = AtomicU64::new(0);
    static SINCE: AtomicU64 = AtomicU64::new(0);
    static WRONG: AtomicU64 = AtomicU64::new(0);
    static LATE: AtomicU64 = AtomicU64::new(0);
    static PRINTED: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    /// The output of the run, which the watch reads when a run hangs.
    struct Printed;
    impl Write for Printed {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            PRINTED.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let var = |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());
    let runs: u64 = var("RIFT_STRESS_RUNS", "100").parse().unwrap();
    let readers: usize = var("RIFT_STRESS_READERS", "100").parse().unwrap();
    let ports: usize = var("RIFT_STRESS_PORTS", "3000").parse().unwrap();
    let mode_name = var("RIFT_STRESS_MODE", "typed");
    let mode = match mode_name.as_str() {
        "off" => Native::Off,
        "tir" => Native::Tir,
        "typed" => Native::Typed,
        other => panic!("no mode `{other}`"),
    };
    let tasks: usize = var("RIFT_STRESS_TASKS", "8").parse().unwrap();
    let record = var("RIFT_STRESS_RECORD", "1") == "1";
    let case = var("RIFT_STRESS_CASE", "return");
    let bound_ms: u64 = 1000 * var("RIFT_STRESS_BOUND_S", "30").parse::<u64>().unwrap();
    let dir = var("RIFT_STRESS_OUT", ".");
    let row = format!(
        "{mode_name} tasks={tasks} record={} case={case} readers={readers}",
        record as u8
    );
    let expected: Vec<String> = match case.as_str() {
        "return" => vec!["1".into()],
        "keep" => {
            let mut kept = vec!["1".to_string()];
            kept.extend((1..=readers).map(|k| format!("1.{k}")));
            kept.push("2".into());
            kept
        }
        "timed" => Vec::new(),
        other => panic!("no case `{other}`"),
    };
    let timed = case == "timed";
    // No more than 1,000 live tasks on this machine (the limit of plan 094): the timed
    // case has three tasks for each reader.
    assert!(
        !timed || 3 * readers < 1000,
        "the timed case takes at most 333 readers"
    );
    assert!(readers < 1000, "at most 999 readers");
    let connected = format!("connected {readers}\n");
    let reader_ids: Vec<String> = (1..=readers).map(|k| format!("1.{k}")).collect();
    enough_descriptors();
    rift::poller::start().unwrap();
    let source = match timed {
        true => RETURNS_WHILE_TIMED.replace("100", &readers.to_string()),
        false => READERS.replace("100", &readers.to_string()),
    };
    let mut timed_lines = vec!["slept"; readers];
    timed_lines.extend(vec!["timed out"; 2 * readers]);
    let ws = workspace(&[("t.rift", &program(&source))]);
    let main = vm::find_entry(&ws, None).unwrap();
    let start = Instant::now();
    let watched = row.clone();
    // The watch: a run that started more than the bound ago hangs.
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let now = start.elapsed().as_millis() as u64;
            if now.saturating_sub(SINCE.load(Ordering::SeqCst)) < bound_ms {
                continue;
            }
            let at = AT.load(Ordering::SeqCst);
            let wrong = WRONG.load(Ordering::SeqCst);
            let late = LATE.load(Ordering::SeqCst);
            let printed = String::from_utf8_lossy(&PRINTED.lock().unwrap()).to_string();
            if printed.contains("cannot connect") {
                let first = printed.lines().find(|l| l.contains("cannot connect"));
                println!("stress: {watched}: runs {at} wrong {wrong} late {late} failed 1 hangs 0");
                println!("stress: {watched}: run {at} could not connect: {first:?}");
            } else {
                let file = format!("{dir}/hang-{}-{at}.txt", watched.replace([' ', '='], "-"));
                let _ = std::process::Command::new("sample")
                    .args([&std::process::id().to_string(), "1", "-file", &file])
                    .output();
                println!(
                    "stress: {watched}: runs {at} wrong {wrong} late {late} failed 0 hangs 1 {file}"
                );
            }
            let _ = std::io::stdout().flush();
            std::process::exit(3);
        }
    });
    // The connections made in the last 30 seconds, each run's with its start.
    let mut made: std::collections::VecDeque<(Instant, usize)> = Default::default();
    let window = Duration::from_secs(32);
    for k in 0..runs {
        // No run is watched while the next one waits for ports.
        SINCE.store(u64::MAX, Ordering::SeqCst);
        loop {
            while made.front().is_some_and(|m| m.0.elapsed() >= window) {
                made.pop_front();
            }
            let used: usize = made.iter().map(|m| m.1).sum();
            match made.front() {
                Some(&(at, _)) if !timed && used + readers > ports => {
                    std::thread::sleep(window.saturating_sub(at.elapsed()));
                }
                _ => break,
            }
        }
        if !timed {
            made.push_back((Instant::now(), readers));
        }
        AT.store(k, Ordering::SeqCst);
        SINCE.store(start.elapsed().as_millis() as u64, Ordering::SeqCst);
        PRINTED.lock().unwrap().clear();
        let mut host = LiveHost::new(Printed, record).with_args(vec![case.clone()]);
        let r = vm::run(&ws, main, Vec::new(), &mut host, limits(mode, None, tasks));
        drop(host);
        let out = String::from_utf8(PRINTED.lock().unwrap().clone()).unwrap();
        if timed {
            let mut lines: Vec<&str> = out.lines().collect();
            lines.sort_unstable();
            if r.is_err() || lines != timed_lines {
                WRONG.fetch_add(1, Ordering::SeqCst);
                let ended = r.as_ref().map(|_| ()).map_err(|t| &t.message);
                println!(
                    "stress: {row}: run {k} ended with {ended:?} and {} lines",
                    lines.len()
                );
            }
            continue;
        }
        let (listed, ordered) = match &r {
            Err(t) if t.message == rift::tasks::STRANDED => (
                t.waiting.iter().map(|w| w.task.to_string()).collect(),
                t.waiting.windows(2).all(|w| w[0].task < w[1].task),
            ),
            _ => (
                vec![format!("{:?}", r.as_ref().map_err(|t| &t.message))],
                false,
            ),
        };
        // The rule of `Run::strand_unless_ready`: after `return`, the acceptor and, in the
        // order of task ids, the readers whose end of stream the system had not reported.
        let by_rule = match case.as_str() {
            "return" => {
                listed.first().map(String::as_str) == Some("1")
                    && listed[1..].iter().all(|t| reader_ids.contains(t))
                    && ordered
            }
            _ => listed == expected,
        };
        let exact = listed == expected;
        if out != connected || !by_rule {
            WRONG.fetch_add(1, Ordering::SeqCst);
        } else if !exact {
            LATE.fetch_add(1, Ordering::SeqCst);
        }
        if out != connected || !exact {
            let shown = match listed.len() {
                0..=4 => listed.join(" "),
                n => format!("{} {} ... {} ({n})", listed[0], listed[1], listed[n - 1]),
            };
            println!("stress: {row}: run {k} printed {out:?} and listed {shown}");
        }
    }
    let wrong = WRONG.load(Ordering::SeqCst);
    let late = LATE.load(Ordering::SeqCst);
    println!("stress: {row}: runs {runs} wrong {wrong} late {late} failed 0 hangs 0");
}

/// Plan 094, `net_close_write`. The client sends a request and shuts its writing side;
/// the server reads to the end of the stream and then answers, and the client still
/// reads the answer. A write after the half close fails, a second half close and one on
/// a closed connection do nothing.
const HALF_CLOSE: &str = "function server(l: Listener) -> Unit
effects { io, net }
{
  match net_accept(l) {
    Ok(c) => {
      var all = b\"\"
      var going = true
      while going {
        match net_read(c, 100) {
          Ok(b) => {
            all = bytes_concat(all, b)
            going = bytes_length(b) > 0
          }
          Err(e) => {
            print(e)
            going = false
          }
        }
      }
      print(\"the server read \" + text_of_bytes_lossy(all) + \" and the end\")
      match net_write(c, bytes_concat(b\"answer to \", all)) {
        Ok(_) => {}
        Err(e) => {
          print(e)
        }
      }
      net_close(c)
    }
    Err(e) => {
      print(e)
    }
  }
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const s = spawn server(l)
      match net_connect(net_listener_address(l)) {
        Ok(c) => {
          match net_write(c, b\"request\") {
            Ok(_) => {}
            Err(e) => {
              print(e)
            }
          }
          net_close_write(c)
          net_close_write(c)
          match net_write(c, b\"more\") {
            Ok(_) => {
              print(\"written\")
            }
            Err(e) => {
              print(e)
            }
          }
          var all = b\"\"
          var going = true
          while going {
            match net_read(c, 100) {
              Ok(b) => {
                all = bytes_concat(all, b)
                going = bytes_length(b) > 0
              }
              Err(e) => {
                print(e)
                going = false
              }
            }
          }
          print(\"the client read \" + text_of_bytes_lossy(all))
          net_close(c)
          net_close_write(c)
          match net_write(c, b\"more\") {
            Ok(_) => {
              print(\"written\")
            }
            Err(e) => {
              print(e)
            }
          }
        }
        Err(e) => {
          print(e)
        }
      }
      wait<Unit>(s)
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn after_a_half_close_the_other_side_reads_the_end_and_its_answer_is_still_read() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(HALF_CLOSE))]);
    // The client's first line comes before or after the server's.
    let want: BTreeSet<&str> = [
        "the connection is closed for writing",
        "the server read request and the end",
        "the client read answer to request",
        "the connection is closed",
    ]
    .into();
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let before = descriptors();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            let lines: Vec<&str> = out.lines().collect();
            assert_eq!(lines.len(), 4, "{what}: {out}");
            assert_eq!(
                lines.iter().copied().collect::<BTreeSet<_>>(),
                want,
                "{what}"
            );
            assert_eq!(lines[3], "the connection is closed", "{what}: {out}");
            // The half close is a line of its task, as a close is.
            assert!(
                trace.contains(
                    r##"{"effect":"net_close_write","args":[{"conn":"#2"}],"result":null}"##
                ),
                "{what}: {trace}"
            );
            for on in TASKS {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((out.clone(), None)),
                    "{what}, replayed on {on}"
                );
            }
            descriptors_back(before, &what);
        }
    }
}

/// Two tasks write 64 MB each to a connection whose other side does not read, so one
/// waits for the descriptor and the other for its turn; `main` then shuts the writing
/// side.
const HALF_CLOSE_WHILE_WRITING: &str = "function holder(l: Listener, done: Channel<I64>) -> Unit
effects { net }
{
  match net_accept(l) {
    Ok(c) => {
      const _ = receive<I64>(done)
      net_close(c)
    }
    Err(_) => {}
  }
}

function big() -> Bytes {
  var b = b\"0123456789abcdef\"
  var i = 0
  while i < 21 {
    b = bytes_concat(b, b)
    i = i + 1
  }
  return b
}

function writer(c: Conn, started: Channel<I64>) -> Text
effects { net }
{
  const data = big()
  send<I64>(started, 1)
  match net_write(c, data) {
    Ok(_) => {
      return \"written\"
    }
    Err(e) => {
      return e
    }
  }
}

function main() -> Unit
effects { io, net, clock }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const done = channel<I64>(1)
      const h = spawn holder(l, done)
      match net_connect(net_listener_address(l)) {
        Ok(c) => {
          const started = channel<I64>(2)
          const a = spawn writer(c, started)
          const b = spawn writer(c, started)
          const _ = receive<I64>(started)
          const _ = receive<I64>(started)
          sleep_ms(50)
          net_close_write(c)
          print(wait<Text>(a))
          print(wait<Text>(b))
          net_close(c)
        }
        Err(e) => {
          print(e)
        }
      }
      send<I64>(done, 0)
      wait<Unit>(h)
    }
    Err(e) => {
      print(e)
    }
  }
}
";

#[test]
fn a_half_close_wakes_the_tasks_that_wait_in_a_write_and_they_get_err() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(HALF_CLOSE_WHILE_WRITING))]);
    let want = "the connection is closed for writing\nthe connection is closed for writing\n";
    for mode in MODES {
        for tasks in TASKS {
            let what = format!("{mode:?} on {tasks}");
            let before = descriptors();
            let start = Instant::now();
            let (out, r, trace) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, want, "{what}");
            // The writers would wait for good: any bound shows that they were woken.
            assert!(start.elapsed() < Duration::from_secs(60), "{what}");
            for on in TASKS {
                assert_eq!(
                    replay_on(&ws, mode, None, on, &trace),
                    Ok((want.to_string(), None)),
                    "{what}, replayed on {on}"
                );
            }
            descriptors_back(before, &what);
        }
    }
}

/// Four tasks copy a record that holds a connection, again and again, and nobody closes the
/// connection: it closes when its last copy is gone. The client sees that while the entry
/// still waits for it.
const SHARED_CONNECTION: &str = "type Held = record {
  conn: Conn
  name: Text
}

function copies(h: Held, n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    const k = [h]
    total = total + text_length(k[0].name)
    i = i + 1
  }
  return total
}

function serve(l: Listener) -> I64
effects { net }
{
  match net_accept(l) {
    Ok(c) => {
      const h = Held { conn: c, name: \"name\" }
      var tasks: List<Task<I64>> = []
      for k in list_range(0, 4) {
        tasks = list_push<Task<I64>>(tasks, spawn copies(h, 20000))
      }
      var total = 0
      for t in tasks {
        total = total + wait<I64>(t)
      }
      return total
    }
    Err(_) => return -1
  }
}

function client(address: Text) -> Text
effects { net }
{
  return match net_connect(address) {
    Ok(c) => match net_read(c, 10) {
      Ok(b) => \"read \" + text_of_int(bytes_length(b))
      Err(e) => e
    }
    Err(e) => e
  }
}

function main() -> Unit
effects { io, net }
{
  match net_listen(\"127.0.0.1:0\") {
    Ok(l) => {
      const t = spawn client(net_listener_address(l))
      print(text_of_int(serve(l)))
      print(wait<Text>(t))
    }
    Err(e) => print(e)
  }
}
";

#[test]
fn a_connection_in_a_record_that_tasks_copied_closes_when_the_last_copy_is_gone() {
    let _s = serial();
    let ws = workspace(&[("t.rift", &program(SHARED_CONNECTION))]);
    for mode in MODES {
        for tasks in TASKS {
            for _ in 0..10 {
                let what = format!("{mode:?} on {tasks}");
                let before = descriptors();
                let (out, r, _) = record(&ws, mode, None, tasks);
                assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
                assert_eq!(out, "320000\nread 0\n", "{what}");
                descriptors_back(before, &what);
            }
        }
    }
}

/// Seven connections talk for a while, so the run knows that their tasks take a short
/// time between two waits. Then the task of an eighth computes, and the seven go on.
fn long_answer(burn: i64) -> String {
    program(&format!(
        r#"
function burn(n: I64) -> I64 {{
  var x = 1
  for i in list_range(0, n) {{ x = (x * 48271 + i) % 2147483647 }}
  return x
}}

function answer(c: Conn, order: Channel<Text>) -> Result<Unit, Text>
effects {{ net }}
{{
  while true {{
    const part = net_read(c, 16)?
    if bytes_length(part) == 0 {{ return Ok(()) }}
    if part[0] == b'l' && burn({burn}) > 0 {{ send<Text>(order, "long") }}
    const _ = net_write(c, part)?
  }}
  return Ok(())
}}

function talk(conns: List<Conn>, rounds: I64) -> Result<Unit, Text>
effects {{ net }}
{{
  for i in list_range(0, rounds) {{
    const c = conns[1 + i % 7]
    const _ = net_write(c, b"s")?
    const _ = net_read(c, 16)?
  }}
  return Ok(())
}}

function main() -> Result<Unit, Text>
effects {{ io, net }}
{{
  const l = net_listen("127.0.0.1:0")?
  const order = channel<Text>(2)
  var conns: List<Conn> = []
  for _ in list_range(0, 8) {{
    const c = net_connect(net_listener_address(l))?
    const _ = spawn answer(net_accept(l)?, order)
    conns = list_push<Conn>(conns, c)
  }}
  talk(conns, 700)?
  const _ = net_write(conns[0], b"l")?
  talk(conns, 350)?
  send<Text>(order, "short")
  for _ in list_range(0, 2) {{
    match receive<Text>(order) {{ Some(name) => {{ print(name) }} None => {{}} }}
  }}
  for c in conns {{ net_close(c) }}
  return Ok(())
}}
"#
    ))
}

#[test]
fn a_long_computation_does_not_keep_the_tasks_that_were_left_to_its_thread() {
    let _s = serial();
    for (mode, burn) in [
        (Native::Off, 40_000_000),
        (Native::Tir, 40_000_000),
        (Native::Typed, 600_000_000),
    ] {
        let ws = workspace(&[("t.rift", &long_answer(burn))]);
        for tasks in [2, 8] {
            let what = format!("{mode:?} on {tasks}");
            let (out, r, _) = record(&ws, mode, None, tasks);
            assert!(r.is_ok(), "{what}: {:?}", r.err().map(|t| t.message));
            assert_eq!(out, "short\nlong\n", "{what}");
        }
    }
}
