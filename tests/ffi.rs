//! Tests for `extern "C"` C FFI: checking, execution across all 3 modes (`off`, `tir`,
//! `typed`), custom shared libraries, and deterministic record & replay.

mod common;

use std::path::PathBuf;
use std::process::Command;

use rift::host::{LiveHost, ReplayHost, Trace};
use rift::store::Workspace;
use rift::vm::{Limits, Native};

fn run_all_modes(src: &str) -> String {
    let (ws, _) = Workspace::build(vec![("app.rift".into(), src.into())], 1);
    let errors: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "check errors: {errors:#?}");
    let entry = rift::vm::find_entry(&ws, None).expect("entry");
    let mut first: Option<String> = None;
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: Some(1_000_000),
            native,
            tasks: 1,
        };
        let r = rift::vm::run(&ws, entry, Vec::new(), &mut host, limits);
        assert!(r.is_ok(), "{native:?}: {:?}", r.err());
        drop(host);
        let text = String::from_utf8(out).unwrap();
        if let Some(prev) = &first {
            assert_eq!(prev, &text, "mode {native:?} differed");
        } else {
            first = Some(text);
        }
    }
    first.unwrap()
}

#[test]
fn libc_and_libm_calls_work_in_every_mode_including_first_class_values() {
    let src = r#"module app

extern "C" "libm" function sin(x: F64) -> F64
effects { ffi }

extern "C" "libc" "abs" function c_abs(x: I32) -> I32
effects { ffi }

extern "C" "libc" function strlen(s: Text) -> I64
effects { ffi }

extern "C" "libc" function memcmp(a: Bytes, b: Bytes, n: I64) -> I32
effects { ffi }

extern "C" "libc" function getenv(name: Text) -> Option<Text>
effects { ffi }

function apply_i32(f: fn(I32) -> I32 effects { ffi }, v: I32) -> I32
effects { ffi }
{
  return f(v)
}

function main() -> Unit
effects { io, ffi }
{
  const s = sin(0.0)
  const a = c_abs(i32_wrap(-42))
  const a2 = apply_i32(c_abs, i32_wrap(-7))
  const len = strlen("hello rift")
  const eq = memcmp(b"abc", b"abc", 3)
  const lt = memcmp(b"abc", b"abd", 3)
  const missing = match getenv("RIFT_FFI_TEST_DEFINITELY_UNSET_VAR_999") {
    Some(_) => "some"
    None => "none"
  }
  print(text_of_f64_fixed(s, 1))
  print(text_of_int(int_of_i32(a)))
  print(text_of_int(int_of_i32(a2)))
  print(text_of_int(len))
  print(text_of_int(int_of_i32(eq)))
  print(if int_of_i32(lt) < 0 { "lt" } else { "not-lt" })
  print(missing)
}
"#;
    let out = run_all_modes(src);
    assert_eq!(out, "0.0\n42\n7\n10\n0\nlt\nnone\n");
}

#[test]
fn custom_shared_library_mixed_args_and_deterministic_replay_after_delete() {
    let dir = common::TestDir::new("ffi-dylib");
    let c_path = dir.join("sample.c");
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let lib_path: PathBuf = dir.join(format!("libsample.{ext}"));
    let c_src = r#"
#include <stdint.h>
#include <stdbool.h>
#include <string.h>

static int64_t counter = 0;

int64_t next_tick(int64_t step) {
    counter += step;
    return counter;
}

double weighted_sum(int64_t a, double x, int32_t b, double y, uint8_t c, double z, uint32_t d, uint64_t e, bool flag) {
    double base = (double)a * x + (double)b * y + (double)c * z + (double)d + (double)e;
    return flag ? base : -base;
}

const char* greet_label(bool want_null) {
    return want_null ? NULL : "hello-from-c";
}

uint8_t xor_bytes(const uint8_t* ptr, int64_t len) {
    uint8_t acc = 0;
    for (int64_t i = 0; i < len; i++) {
        acc ^= ptr[i];
    }
    return acc;
}
"#;
    std::fs::write(&c_path, c_src).unwrap();
    let mut cc = Command::new("cc");
    cc.arg("-shared");
    if cfg!(not(target_os = "macos")) {
        cc.arg("-fPIC");
    }
    let status = cc.arg(&c_path).arg("-o").arg(&lib_path).status().unwrap();
    assert!(status.success(), "cc -shared failed");

    let lib_str = lib_path.to_str().unwrap().replace('\\', "/");
    let src = format!(
        r#"module app

extern "C" "{lib_str}" function next_tick(step: I64) -> I64
effects {{ ffi }}

extern "C" "{lib_str}" function weighted_sum(a: I64, x: F64, b: I32, y: F64, c: U8, z: F64, d: U32, e: U64, flag: Bool) -> F64
effects {{ ffi }}

extern "C" "{lib_str}" function greet_label(want_null: Bool) -> Option<Text>
effects {{ ffi }}

extern "C" "{lib_str}" function xor_bytes(data: Bytes, len: I64) -> U8
effects {{ ffi }}

function main() -> Unit
effects {{ io, ffi }}
{{
  const t1 = next_tick(5)
  const t2 = next_tick(7)
  const w = weighted_sum(2, 1.5, i32_wrap(-3), 2.0, u8_wrap(4), 0.5, u32_wrap(10), u64_bits(20), true)
  const g1 = match greet_label(false) {{
    Some(s) => s
    None => "none"
  }}
  const g2 = match greet_label(true) {{
    Some(s) => s
    None => "none"
  }}
  const xb = xor_bytes(b"ABC", 3)
  print(text_of_int(t1) + "," + text_of_int(t2))
  print(text_of_f64_fixed(w, 1))
  print(g1 + ":" + g2)
  print(text_of_int(int_of_u8(xb)))
}}
"#
    );

    // Record live run in `typed` mode.
    let (ws, _) = Workspace::build(vec![("app.rift".into(), src.clone())], 1);
    let errors: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    let entry = rift::vm::find_entry(&ws, None).unwrap();

    let mut live_out = Vec::new();
    let mut live_host = LiveHost::new(&mut live_out, true);
    let r = rift::vm::run(
        &ws,
        entry,
        Vec::new(),
        &mut live_host,
        Limits {
            max_steps: Some(1_000_000),
            native: Native::Typed,
            tasks: 1,
        },
    );
    assert!(r.is_ok(), "{:?}", r.err());
    let entries = live_host.recorded.take().unwrap();
    drop(live_host);
    let trace = Trace {
        entry: "app.main".into(),
        program: "hash".into(),
        entries,
        returned: Some(rift::host::Returned::Ok),
        waiting: false,
        stopped: None,
    };
    // Verify JSONL trace round-trip.
    let trace_text = rift::host::write_trace(&trace);
    assert!(trace_text.contains("ffi:"), "{trace_text}");
    let trace = rift::host::read_trace(&trace_text).unwrap();
    let live_text = String::from_utf8(live_out).unwrap();
    // 2*1.5 + (-3)*2.0 + 4*0.5 + 10 + 20 = 3 - 6 + 2 + 30 = 29.0
    // 'A' (65) ^ 'B' (66) ^ 'C' (67) = 64
    assert_eq!(live_text, "5,12\n29.0\nhello-from-c:none\n64\n");

    // Delete the shared library on disk, then replay in ALL THREE modes!
    // Replay must reproduce the exact stateful C results (`5,12`) without touching the deleted dylib.
    std::fs::remove_file(&lib_path).unwrap();
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut rep_out = Vec::new();
        let mut rep_host = ReplayHost::new(&mut rep_out, trace.clone());
        let r = rift::vm::run(
            &ws,
            entry,
            Vec::new(),
            &mut rep_host,
            Limits {
                max_steps: Some(1_000_000),
                native,
                tasks: 1,
            },
        );
        assert!(r.is_ok(), "replay {native:?}: {:?}", r.err());
        drop(rep_host);
        assert_eq!(
            String::from_utf8(rep_out).unwrap(),
            live_text,
            "replay {native:?}"
        );
    }
}

#[test]
fn extern_c_checker_rejects_missing_ffi_effect_generics_bad_types_and_too_many_args() {
    let src = r#"module bad

extern function bare_not_allowed() -> Unit

extern "C" "libc" function missing_effect(x: I32) -> I32

extern "C" "libc" function generic_not_allowed<T>(x: T) -> T
effects { ffi }

extern "C" "libc" function bad_param(xs: List<I64>) -> Unit
effects { ffi }

extern "C" "libc" function bad_ret() -> List<I64>
effects { ffi }

extern "C" "libc" function too_many_ints(a: I64, b: I64, c: I64, d: I64, e: I64, f: I64, g: I64) -> I64
effects { ffi }

extern "C" "libm" function sin(x: F64) -> F64
effects { ffi }

function pure_caller(x: F64) -> F64
{
  return sin(x)
}

law law_cannot_call_ffi(x: F64)
{
  return sin(x) == sin(x)
}
"#;
    let (ws, _) = Workspace::build(vec![("bad.rift".into(), src.into())], 1);
    let codes: Vec<&str> = ws.diagnostics().into_iter().map(|d| d.code).collect();
    assert!(codes.contains(&"EXT001"), "{codes:?}");
    assert!(
        codes.iter().filter(|&&c| c == "EXT002").count() >= 5,
        "{codes:?}"
    );
    assert!(codes.contains(&"EFF001"), "{codes:?}");
}

#[test]
fn formatter_preserves_extern_c_declarations() {
    let src = "module m\n\nextern \"C\" \"libc\" \"abs\" function c_abs(x: I32) -> I32\neffects { ffi }\n";
    let formatted = rift::format::format_file(src);
    assert_eq!(formatted, src);
}

#[test]
fn c_memory_helpers_round_trip_words_bytes_and_text_across_all_modes() {
    let src = r#"module app

function main() -> Unit
effects { io, ffi }
{
  const buf = c_alloc(32)
  c_write_u64(buf, 0, u64_bits(9876543210))
  const w = int_bits(c_read_u64(buf, 0))
  c_write_bytes(buf, 8, b"hello\0")
  const raw = c_read_bytes(buf + 8, 5)
  const txt = match c_read_text(buf + 8) {
    Some(s) => s
    None => "none"
  }
  const nil = match c_read_text(0) {
    Some(s) => s
    None => "null"
  }
  c_free(buf)
  c_free(0)
  print(text_of_int(w) + ":" + text_of_int(bytes_length(raw)) + ":" + txt + ":" + nil)
}
"#;
    let out = run_all_modes(src);
    assert_eq!(out, "9876543210:5:hello:null\n");
}

#[cfg(target_os = "macos")]
#[test]
fn real_libsqlite3_queries_and_deterministic_replay_work_in_every_mode() {
    let src = r#"module sqlite_demo

extern "C" "libsqlite3" function sqlite3_open(filename: Text, pp_db: U64) -> I32
effects { ffi }

extern "C" "libsqlite3" function sqlite3_exec(db: U64, sql: Text, cb: U64, arg: U64, errmsg: U64) -> I32
effects { ffi }

extern "C" "libsqlite3" function sqlite3_prepare_v2(db: U64, sql: Text, n_byte: I32, pp_stmt: U64, pz_tail: U64) -> I32
effects { ffi }

extern "C" "libsqlite3" function sqlite3_step(stmt: U64) -> I32
effects { ffi }

extern "C" "libsqlite3" function sqlite3_column_int64(stmt: U64, col: I32) -> I64
effects { ffi }

extern "C" "libsqlite3" function sqlite3_column_text(stmt: U64, col: I32) -> Option<Text>
effects { ffi }

extern "C" "libsqlite3" function sqlite3_finalize(stmt: U64) -> I32
effects { ffi }

extern "C" "libsqlite3" function sqlite3_close(db: U64) -> I32
effects { ffi }

function main() -> Unit
effects { io, ffi }
{
  const null: U64 = 0
  const db_slot = c_alloc(8)
  const rc1 = sqlite3_open(":memory:", db_slot)
  const db = c_read_u64(db_slot, 0)
  const rc2 = sqlite3_exec(
    db,
    "CREATE TABLE items(name TEXT, qty INTEGER); INSERT INTO items VALUES ('rift', 42), ('sqlite', 100);",
    null,
    null,
    null
  )
  const stmt_slot = c_alloc(8)
  const rc3 = sqlite3_prepare_v2(db, "SELECT name, qty FROM items ORDER BY qty;", i32_wrap(-1), stmt_slot, null)
  const stmt = c_read_u64(stmt_slot, 0)
  while int_of_i32(sqlite3_step(stmt)) == 100 {
    const name = match sqlite3_column_text(stmt, i32_wrap(0)) {
      Some(t) => t
      None => ""
    }
    const qty = sqlite3_column_int64(stmt, i32_wrap(1))
    print(name + "=" + text_of_int(qty))
  }
  const _f = sqlite3_finalize(stmt)
  const _c = sqlite3_close(db)
  c_free(stmt_slot)
  c_free(db_slot)
  print("rc=" + text_of_int(int_of_i32(rc1)) + "," + text_of_int(int_of_i32(rc2)) + "," + text_of_int(int_of_i32(rc3)))
}
"#;
    let out = run_all_modes(src);
    assert_eq!(out, "rift=42\nsqlite=100\nrc=0,0,0\n");

    // Record and replay the entire SQLite session deterministically across all 3 modes.
    let (ws, _) = Workspace::build(vec![("app.rift".into(), src.into())], 1);
    let entry = rift::vm::find_entry(&ws, None).unwrap();
    let mut rec_out = Vec::new();
    let mut live_host = LiveHost::new(&mut rec_out, true);
    rift::vm::run(
        &ws,
        entry,
        Vec::new(),
        &mut live_host,
        Limits {
            max_steps: Some(1_000_000),
            native: Native::Typed,
            tasks: 1,
        },
    )
    .unwrap();
    let entries = live_host.recorded.take().unwrap();
    drop(live_host);
    let trace = Trace {
        entry: "sqlite_demo.main".into(),
        program: "hash".into(),
        entries,
        returned: Some(rift::host::Returned::Ok),
        waiting: false,
        stopped: None,
    };
    let trace = rift::host::read_trace(&rift::host::write_trace(&trace)).unwrap();
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut rep_out = Vec::new();
        let mut rep_host = ReplayHost::new(&mut rep_out, trace.clone());
        rift::vm::run(
            &ws,
            entry,
            Vec::new(),
            &mut rep_host,
            Limits {
                max_steps: Some(1_000_000),
                native,
                tasks: 1,
            },
        )
        .unwrap();
        drop(rep_host);
        assert_eq!(
            String::from_utf8(rep_out).unwrap(),
            out,
            "replay {native:?}"
        );
    }
}

/// A C function that waits for as long as another task needs. Before `Host::begin_ffi`, the
/// host's lock was held during the call, so the other task could not print or call C.
#[cfg(unix)]
#[test]
fn other_tasks_make_effects_and_call_c_while_a_c_function_waits() {
    let dir = common::TestDir::new("ffi_waits");
    let c_path = dir.join("waits.c");
    let lib_path = dir.join("libwaits.so");
    std::fs::write(
        &c_path,
        r#"
#include <stdatomic.h>
#include <stdbool.h>
#include <unistd.h>

static atomic_bool opened;

void open_gate(void) { atomic_store(&opened, true); }

// Whether the gate opened within 20 seconds. Closes it again.
bool pass_gate(void) {
    for (int i = 0; i < 20000; i++) {
        if (atomic_exchange(&opened, false)) return true;
        usleep(1000);
    }
    return false;
}

// Waits for a line of the standard input.
bool wait_for_line(void) {
    char c = 0;
    while (read(0, &c, 1) == 1)
        if (c == '\n') return true;
    return false;
}
"#,
    )
    .unwrap();
    let status = Command::new("cc")
        .args(["-shared", "-fPIC"])
        .arg(&c_path)
        .arg("-o")
        .arg(&lib_path)
        .status()
        .unwrap();
    assert!(status.success(), "cc -shared failed");
    let lib = lib_path.to_str().unwrap();
    let src = format!(
        r#"module app

extern "C" "{lib}" function open_gate() -> Unit
effects {{ ffi }}

extern "C" "{lib}" function pass_gate() -> Bool
effects {{ ffi }}

extern "C" "{lib}" function wait_for_line() -> Bool
effects {{ ffi }}

function helper(text: Text) -> Unit
effects {{ io, ffi }}
{{
  print(text)
  open_gate()
}}

function main() -> Unit
effects {{ io, ffi }}
{{
  const task = spawn helper("from the task")
  print(if pass_gate() {{ "passed" }} else {{ "stuck" }})
  wait<Unit>(task)
}}

function lines() -> Unit
effects {{ io, ffi }}
{{
  const task = spawn helper("ready")
  print(if wait_for_line() {{ "read" }} else {{ "no line" }})
  wait<Unit>(task)
}}

/// The task ends, and its thread sleeps, long before the C function is called.
function lines_later() -> Unit
effects {{ io, ffi }}
{{
  const task = spawn helper("ready")
  var x = 1
  for i in list_range(0, 100000000) {{ x = (x * 31 + i) % 1000003 }}
  print(if wait_for_line() && x >= 0 {{ "read" }} else {{ "no line" }})
  wait<Unit>(task)
}}
"#
    );
    let (ws, _) = Workspace::build(vec![("app.rift".into(), src.clone())], 1);
    let entry = rift::vm::find_entry(&ws, Some("app.main")).unwrap();
    let limits = |native, tasks| Limits {
        max_steps: Some(1_000_000),
        native,
        tasks,
    };
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, true);
        let r = common::bounded("a run that waits in C", || {
            rift::vm::run(&ws, entry, Vec::new(), &mut host, limits(native, 2))
        });
        assert!(r.is_ok(), "{native:?}: {:?}", r.err());
        let entries = host.recorded.take().unwrap();
        drop(host);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "from the task\npassed\n",
            "{native:?}"
        );
        // The call has its line in the trace when it ends, so a replay on any number of threads
        // gives the same output.
        for tasks in [1, 8] {
            let trace = Trace {
                entry: "app.main".into(),
                program: "hash".into(),
                entries: entries.clone(),
                returned: Some(rift::host::Returned::Ok),
                waiting: false,
                stopped: None,
            };
            let mut again = Vec::new();
            let mut host = ReplayHost::new(&mut again, trace);
            let r = rift::vm::run(&ws, entry, Vec::new(), &mut host, limits(native, tasks));
            assert!(r.is_ok(), "replay {native:?} {tasks}: {:?}", r.err());
            drop(host);
            assert_eq!(
                String::from_utf8(again).unwrap(),
                "from the task\npassed\n",
                "replay {native:?} {tasks}"
            );
        }
    }

    // What the task prints reaches a pipe while the C function still waits.
    let app = dir.join("app.rift");
    std::fs::write(&app, src).unwrap();
    for entry in ["app.lines", "app.lines_later"] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", "--tasks", "4", "--entry", entry])
            .arg(&app)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        common::bounded("the line of the task", || {
            std::io::BufRead::read_line(&mut stdout, &mut line).unwrap()
        });
        assert_eq!(line, "ready\n", "{entry}");
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"go\n").unwrap();
        line.clear();
        common::bounded("the end of the run", || {
            std::io::BufRead::read_line(&mut stdout, &mut line).unwrap();
            assert!(child.wait().unwrap().success());
        });
        assert_eq!(line, "read\n", "{entry}");
    }
}
