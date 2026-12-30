//! Integration tests for Phase 7 `profile system`, `repr(C)` layout, `SYS001`–`SYS004`,
//! `examples/system/`, and freestanding C11 AOT compilation (`--freestanding`).

mod common;

use std::path::PathBuf;
use std::process::Command;

use rift::aot_c_freestanding::{compile_c_freestanding, emit_c_freestanding};
use rift::ast::Profile;
use rift::check::{Iface, c_layout};
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

fn check_codes(files: Vec<(&str, &str)>) -> Vec<&'static str> {
    let inputs: Vec<(String, String)> = files
        .into_iter()
        .map(|(p, s)| (p.to_string(), s.to_string()))
        .collect();
    let (ws, _) = Workspace::build(inputs, 1);
    ws.diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .map(|d| d.code)
        .collect()
}

/// `types`, and a function that never consumes a parameter of type `last`: `SYS005` when
/// that type has a linear value inside.
fn unused_parameter(types: &str, last: &str) -> Vec<&'static str> {
    let src = format!(
        "module t\n\ntype Handle = linear nominal U64\n\n{types}\nfunction unused(t: {last}) -> I64 {{\n  return 1\n}}\n"
    );
    check_codes(vec![("t.rift", &src)])
}

#[test]
fn a_type_that_types_reach_by_many_ways_is_searched_for_a_linear_type_once() {
    // Each type holds the one before it twice, so there are 2^60 ways to the first.
    let chain = |first: &str| {
        let mut types = format!("type T0 = record {{ a: {first} }}\n");
        for i in 1..=60 {
            let p = i - 1;
            types += &format!("type T{i} = record {{ l: List<T{p}>, r: Option<T{p}> }}\n");
        }
        common::bounded("the check of a chain of types", || {
            unused_parameter(&types, "T60")
        })
    };
    assert_eq!(chain("I64"), Vec::<&str>::new());
    assert_eq!(chain("Handle"), ["SYS005"]);
}

#[test]
fn a_linear_type_is_found_behind_types_that_name_each_other() {
    // `A` and `B` name each other, and only the last field of `B` leads to the handle.
    let types = |end: &str| {
        format!(
            "type A = record {{ b: List<B>, self_: List<A> }}\n\
             type B = union {{ Back(List<A>), Both(List<A>, List<B>), End({end}) }}\n\
             type Pair<T> = record {{ l: T, r: Option<A> }}\n\
             type Plain<T> = record {{ l: T, r: List<Plain<T>> }}\n"
        )
    };
    for last in ["A", "B", "Map<Text, A>", "Result<I64, B>", "Pair<I64>"] {
        assert_eq!(
            unused_parameter(&types("Handle"), last),
            ["SYS005"],
            "{last}"
        );
        assert_eq!(
            unused_parameter(&types("I64"), last),
            Vec::<&str>::new(),
            "{last}"
        );
    }
    // The handle is an argument of a type already walked.
    let twice = "Result<Plain<I64>, Plain<Handle>>";
    assert_eq!(unused_parameter(&types("I64"), twice), ["SYS005"]);
}

#[test]
fn sys001_forbids_gc_types_and_closures() {
    let codes = check_codes(vec![(
        "sys.rift",
        r#"module sys
profile system

type BadRec = record {
  name: Text
  items: List<I64>
  table: Map<I64, I64>
}

function bad_fn(cb: fn(I64) -> I64) -> Text {
  const s = "hello"
  const xs: List<I64> = [1, 2]
  const f = fn(x: I64) -> I64 { return x + 1 }
  return s
}
"#,
    )]);
    let sys001_count = codes.iter().filter(|&&c| c == "SYS001").count();
    assert!(
        sys001_count >= 7,
        "expected >= 7 SYS001 diagnostics, got: {codes:?}"
    );
}

#[test]
fn sys002_one_way_call_boundary() {
    // 1. system calling app function -> SYS002
    // 2. system calling heap-allocating prelude function (`bytes_push`, `print`) -> SYS002
    let codes = check_codes(vec![
        (
            "app_mod.rift",
            r#"module app_mod

function helper(x: I64) -> I64 {
  return x + 1
}
"#,
        ),
        (
            "sys_mod.rift",
            r#"module sys_mod
profile system
import app_mod

function bad_call(b: Bytes) -> I64 {
  const _ = bytes_push(b, 0)
  return app_mod.helper(1)
}
"#,
        ),
    ]);
    let sys002_count = codes.iter().filter(|&&c| c == "SYS002").count();
    assert_eq!(
        sys002_count, 2,
        "expected 2 SYS002 diagnostics (bytes_push + app_mod.helper), got: {codes:?}"
    );

    // 3. app calling system function -> allowed (0 errors)
    let ok_codes = check_codes(vec![
        (
            "sys_ok.rift",
            r#"module sys_ok
profile system

function double(x: I64) -> I64 {
  return x + x
}
"#,
        ),
        (
            "app_ok.rift",
            r#"module app_ok
import sys_ok

function main() -> I64 {
  return sys_ok.double(21)
}
"#,
        ),
    ]);
    assert!(ok_codes.is_empty(), "expected 0 errors, got: {ok_codes:?}");
}

#[test]
fn sys003_forbids_spawn_select_and_runtime_effects() {
    let codes = check_codes(vec![(
        "sys_eff.rift",
        r#"module sys_eff
profile system

function worker(x: I64) -> I64 {
  return x + 1
}

function bad_effects() -> Unit
effects { io }
{
  const t = spawn worker(1)
  return ()
}

function ok_ffi(ptr: U64) -> U64
effects { ffi }
{
  return c_read_u64(ptr, 0)
}
"#,
    )]);
    let sys003_count = codes.iter().filter(|&&c| c == "SYS003").count();
    assert!(
        sys003_count >= 2,
        "expected >= 2 SYS003 diagnostics (io effect + spawn), got: {codes:?}"
    );
}

#[test]
fn sys004_repr_c_rules_and_layout() {
    // Reject generic, non-C-ABI field, non-repr(C) nested record, and cycle.
    let bad_codes = check_codes(vec![(
        "bad_c.rift",
        r#"module bad_c
profile system

type NormalRec = record {
  x: I64
}

type GenC<T> = repr(C) record {
  v: T
}

type BadField = repr(C) record {
  raw: Bytes
  nested: NormalRec
}

type CycleA = repr(C) record {
  b: CycleB
}

type CycleB = repr(C) record {
  a: CycleA
}
"#,
    )]);
    let sys004_count = bad_codes.iter().filter(|&&c| c == "SYS004").count();
    assert!(
        sys004_count >= 5,
        "expected >= 5 SYS004 diagnostics, got: {bad_codes:?}"
    );

    // Verify exact C99/LP64 size, alignment, and offsets including struct padding.
    let src = r#"module layout_ok
profile system

type Port = nominal U32

type Inner = repr(C) record {
  tag: U8
  port: Port
}

type Outer = repr(C) record {
  flag: Bool
  inner: Inner
  ts: U64
  tail: U8
}
"#;
    let (ws, _) = Workspace::build(vec![("layout_ok.rift".into(), src.into())], 1);
    let errs: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");

    let inner_id = ws.lookup("layout_ok", "Inner").expect("Inner symbol");
    let inner_layout = c_layout(&ws.ifaces, inner_id).expect("Inner CLayout");
    // U8 (off 0) + 3 pad + U32 (off 4) => size 8, align 4
    assert_eq!(inner_layout.size, 8);
    assert_eq!(inner_layout.align, 4);
    assert_eq!(inner_layout.offsets, vec![0, 4]);

    let outer_id = ws.lookup("layout_ok", "Outer").expect("Outer symbol");
    let outer_layout = c_layout(&ws.ifaces, outer_id).expect("Outer CLayout");
    // Bool (off 0) + 3 pad + Inner (off 4, size 8, align 4) + 4 pad + U64 (off 16) + U8 (off 24) + 7 pad => size 32, align 8
    assert_eq!(outer_layout.size, 32);
    assert_eq!(outer_layout.align, 8);
    assert_eq!(outer_layout.offsets, vec![0, 4, 16, 24]);
}

#[test]
fn examples_system_checks_proves_and_runs_across_all_modes() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ex_dir = manifest_dir.join("examples/system");
    let files = ["packet.rift", "arena.rift", "app_demo.rift"]
        .into_iter()
        .map(|name| {
            let p = ex_dir.join(name);
            let txt =
                std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()));
            (name.to_string(), txt)
        })
        .collect();

    let (mut ws, _) = Workspace::build(files, 1);
    ws.prove_stops();
    ws.run_examples();

    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(
        diags.is_empty(),
        "examples/system should have 0 errors and 0 open stops in proved system modules, got: {diags:?}"
    );

    let entry = ws.lookup("app_demo", "main").expect("app_demo.main");
    let expected = "seq=7 len=4\npayload=ping\nalloc1=0 alloc2=16 rem=36\n";
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let limits = Limits {
            native: mode,
            ..Limits::default()
        };
        let out = vm::run(&ws, entry, Vec::new(), &mut host, limits);
        assert!(
            out.is_ok(),
            "app_demo.main failed in mode {mode:?}: {out:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&buf),
            expected,
            "stdout mismatch in mode {mode:?}"
        );
    }
}

#[test]
fn freestanding_c11_emits_compiles_and_executes_with_c_driver() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ex_dir = manifest_dir.join("examples/system");
    let files = ["packet.rift", "arena.rift"]
        .into_iter()
        .map(|name| {
            let p = ex_dir.join(name);
            let txt = std::fs::read_to_string(&p).expect("read example");
            (name.to_string(), txt)
        })
        .collect();

    let (mut ws, _) = Workspace::build(files, 1);
    ws.prove_stops();

    let mut roots = Vec::new();
    for (id, iface) in ws.ifaces.iter().enumerate() {
        if let (Some(h), Some(Iface::Function(sig))) = (&ws.headers[id], iface)
            && Some(h.module) != ws.prelude
            && h.profile == Profile::System
            && sig.tparams.is_empty()
            && sig.extern_c.is_none()
        {
            roots.push(id as rift::check::SymbolId);
        }
    }
    assert!(roots.len() >= 5, "expected system functions as roots");

    let c_src = emit_c_freestanding(&ws, &roots).expect("emit freestanding C11");

    // Verify strictly freestanding: zero libc I/O or heap headers/calls.
    for forbidden in ["<stdio.h>", "<stdlib.h>", "malloc(", "free(", "RiftVal"] {
        assert!(
            !c_src.contains(forbidden),
            "freestanding C must not contain `{forbidden}`"
        );
    }
    // Verify `_Static_assert` layout checks are emitted for `repr(C)` structs.
    assert!(c_src.contains("_Static_assert(sizeof(PacketHeader) == 24"));
    assert!(c_src.contains("_Static_assert(offsetof(PacketHeader, seq) == 16"));
    assert!(c_src.contains("_Static_assert(sizeof(ArenaState) == 16"));
    assert!(c_src.contains("_Static_assert(sizeof(ArenaAlloc) == 24"));

    // Compile strictly as `-std=c11 -O3 -ffreestanding -Wall -Wextra -Werror -c`.
    let tmp_dir =
        std::env::temp_dir().join(format!("rift_freestanding_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let obj_path = tmp_dir.join("system_lib.o");
    compile_c_freestanding(&c_src, &obj_path).expect("compile freestanding .o");
    assert!(obj_path.exists());

    // Now write a small C test driver that includes the generated source (or links the .o)
    // and calls the exported freestanding functions directly!
    let driver_c = tmp_dir.join("driver.c");
    let driver_bin = tmp_dir.join("driver");
    let driver_src = format!(
        r#"{c_src}
#include <stdio.h>

int main(void) {{
  static const uint8_t frame[22] = {{
    0x52, 0x49, 0x46, 0x54,
    0x01, 0x03,
    0x00, 0x00, 0x00, 0x04,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07,
    'p', 'i', 'n', 'g'
  }};
  RiftSlice slice = {{ frame, 22 }};
  RiftOpt_PacketHeader hdr_opt = packet_parse_header(slice);
  if (hdr_opt.tag != 0) {{ fprintf(stderr, "parse failed\n"); return 1; }}
  PacketHeader hdr = hdr_opt.val;
  if (hdr.magic != 0x52494654U || hdr.version != 1 || hdr.flags != 3 || hdr.payload_len != 4 || hdr.seq != 7ULL) {{
    fprintf(stderr, "header mismatch\n");
    return 2;
  }}
  RiftOpt_RiftSlice body_opt = packet_payload_slice(slice, hdr);
  if (body_opt.tag != 0 || body_opt.val.len != 4 || body_opt.val.ptr != frame + 18) {{
    fprintf(stderr, "zero-copy slice mismatch\n");
    return 3;
  }}
  ArenaState a0 = arena_arena_new(64);
  RiftOpt_ArenaAlloc r1 = arena_arena_alloc(a0, 13, 8);
  if (r1.tag != 0 || r1.val.offset != 0 || r1.val.next.used != 13) {{
    fprintf(stderr, "alloc1 mismatch\n");
    return 4;
  }}
  RiftOpt_ArenaAlloc r2 = arena_arena_alloc(r1.val.next, 12, 8);
  if (r2.tag != 0 || r2.val.offset != 16 || r2.val.next.used != 28) {{
    fprintf(stderr, "alloc2 mismatch\n");
    return 5;
  }}
  if (arena_arena_remaining(r2.val.next) != 36) {{
    fprintf(stderr, "remaining mismatch\n");
    return 6;
  }}
  printf("freestanding-ok:%zu\n", sizeof(PacketHeader));
  return 0;
}}
"#
    );
    std::fs::write(&driver_c, driver_src).expect("write driver.c");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let build = Command::new(&cc)
        .args(["-std=c11", "-O3", "-Wall", "-Wextra", "-Werror"])
        .arg(&driver_c)
        .arg("-o")
        .arg(&driver_bin)
        .output()
        .expect("run cc");
    assert!(
        build.status.success(),
        "driver C compile failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&driver_bin).output().expect("run driver");
    assert!(
        run.status.success(),
        "driver failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "freestanding-ok:24"
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cli_build_freestanding_emits_c_and_object_file() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let packet = manifest_dir.join("examples/system/packet.rift");
    let arena = manifest_dir.join("examples/system/arena.rift");
    let tmp_dir =
        std::env::temp_dir().join(format!("rift_cli_freestanding_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let out_c = tmp_dir.join("sys.c");
    let out_o = tmp_dir.join("sys.o");

    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("build")
        .arg(&packet)
        .arg(&arena)
        .arg("--freestanding")
        .arg("--deny-open")
        .arg("--emit-c")
        .arg(&out_c)
        .arg("-o")
        .arg(&out_o)
        .output()
        .expect("run rift build --freestanding");
    assert!(
        out.status.success(),
        "rift build --freestanding failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out_c.exists());
    assert!(out_o.exists());
    let c_text = std::fs::read_to_string(&out_c).expect("read sys.c");
    assert!(c_text.contains("PacketHeader"));
    assert!(c_text.contains("ArenaState"));
    assert!(!c_text.contains("<stdlib.h>"));
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn sys005_linear_resource_rules() {
    // Reject: unconsumed local, double move, branch mismatch, loop consumption,
    // early return leak with `?`, closure capture, discarding via `_`, and `consume`
    // outside the type's defining module.
    let bad = check_codes(vec![
        (
            "res.rift",
            r#"module res

type Handle = linear nominal U64

function open(id: U64) -> Handle {
  return Handle(id)
}

function close(h: Handle) -> U64 {
  const id = h.value
  consume h
  return id
}

function leak() -> U64 {
  const h = open(1)
  return h.value
}

function double_use() -> U64 {
  const h = open(2)
  const a = close(h)
  const b = close(h)
  return a + b
}

function branch_mismatch(flag: Bool) -> U64 {
  const h = open(3)
  if flag {
    const _ = close(h)
  }
  return 0
}

function loop_consume() -> U64 {
  const h = open(4)
  var i: I64 = 0
  while i < 2 {
    const _ = close(h)
    i = i + 1
  }
  return 0
}

function discard_wild() -> Unit {
  const _ = open(5)
  return ()
}

function try_leak(opt: Option<I64>) -> Option<U64> {
  const h = open(6)
  const _ = opt?
  return Some(close(h))
}

function capture_linear() -> U64 {
  const h = open(7)
  const f = fn() -> U64 { return close(h) }
  return f()
}
"#,
        ),
        (
            "caller.rift",
            r#"module caller
import res

function illegal_consume() -> Unit {
  const h = res.open(9)
  consume h
  return ()
}
"#,
        ),
    ]);
    let sys005 = bad.iter().filter(|&&c| c == "SYS005").count();
    assert!(
        sys005 >= 8,
        "expected >= 8 SYS005 diagnostics across all linear violations, got {sys005}: {bad:?}"
    );

    // Valid: field borrow + consume in defining module, ownership transfer across module,
    // both branches consuming, and match consuming on every arm.
    let ok = check_codes(vec![
        (
            "res.rift",
            r#"module res
profile system

type Buf = linear repr(C) record {
  ptr: U64
  len: U64
}

function make(ptr: U64, len: U64) -> Buf {
  return Buf { ptr: ptr, len: len }
}

function free_buf(b: Buf) -> U64 {
  const n = b.len
  consume b
  return n
}
"#,
        ),
        (
            "user.rift",
            r#"module user
profile system
import res

function use_buf(flag: Bool) -> U64 {
  const b = res.make(100, 64)
  const p = b.ptr
  if flag {
    return p + res.free_buf(b)
  } else {
    return res.free_buf(b)
  }
}
"#,
        ),
    ]);
    assert!(
        ok.is_empty(),
        "expected 0 errors for valid linear usage, got: {ok:?}"
    );
}

#[test]
fn sys006_inout_reference_rules() {
    let bad = check_codes(vec![(
        "bad_inout.rift",
        r#"module bad_inout

type Token = linear nominal U64

function inc(inout x: I64) -> Unit {
  x = x + 1
  return ()
}

function swap_i64(inout a: I64, inout b: I64) -> Unit {
  const t = a
  a = b
  b = t
  return ()
}

function normal(x: I64) -> I64 {
  return x
}

function consume_tok(t: Token) -> Unit {
  consume t
  return ()
}

function bad_consume_inout(inout t: Token) -> Unit {
  consume_tok(t)
  return ()
}

function callers() -> I64 {
  const c: I64 = 10
  var v: I64 = 1
  inc(v)
  inc(inout c)
  swap_i64(inout v, inout v)
  const _ = normal(inout v)
  const f = inc
  const _ = f
  return v
}

function bad_spawn() -> I64 {
  var v: I64 = 1
  const t = spawn inc(inout v)
  wait<Unit>(t)
  return v
}
"#,
    )]);
    let sys006 = bad.iter().filter(|&&c| c == "SYS006").count();
    assert!(
        sys006 >= 7,
        "expected >= 7 SYS006 diagnostics (missing inout, const arg, alias, extra inout, fn val, spawn, consumed inout linear), got {sys006}: {bad:?}"
    );
}

#[test]
fn linear_and_inout_execute_identically_across_all_modes() {
    let src = r#"module inout_demo

type Counter = linear repr(C) record {
  val: I64
  steps: I64
}

function counter_new(start: I64) -> Counter {
  return Counter { val: start, steps: 0 }
}

function counter_add(inout c: Counter, delta: I64) -> I64 {
  const next = c.val + delta
  const s = c.steps + 1
  consume c
  c = Counter { val: next, steps: s }
  return next
}

function counter_close(c: Counter) -> I64 {
  const out = c.val * 100 + c.steps
  consume c
  return out
}

function add_into(inout acc: I64, delta: I64) -> I64
ensures result == acc
{
  acc = acc + delta
  return acc
}

function forward_add(inout x: I64, inout y: I64) -> Unit {
  const _ = add_into(inout x, y)
  y = y + 1
  return ()
}

function main() -> I64 {
  var c = counter_new(10)
  var total: I64 = 0
  var step: I64 = 1
  var i: I64 = 0
  while i < 4 {
    const v = counter_add(inout c, step)
    forward_add(inout total, inout step)
    total = total + v
    i = i + 1
  }
  const closed = counter_close(c)
  return closed * 1000 + total
}
"#;
    let (mut ws, _) = Workspace::build(vec![("inout_demo.rift".into(), src.into())], 1);
    ws.prove_stops();
    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");

    let entry = ws.lookup("inout_demo", "main").expect("inout_demo.main");
    // Trace:
    // i=0: c=(11,1), v=11, total=0+1+11=12, step=2
    // i=1: c=(13,2), v=13, total=12+2+13=27, step=3
    // i=2: c=(16,3), v=16, total=27+3+16=46, step=4
    // i=3: c=(20,4), v=20, total=46+4+20=70, step=5
    // closed = 20*100 + 4 = 2004; result = 2004*1000 + 70 = 2004070
    let mut results = Vec::new();
    for mode in [Native::Typed, Native::Tir, Native::Off] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let limits = Limits {
            native: mode,
            ..Limits::default()
        };
        let out = vm::run(&ws, entry, Vec::new(), &mut host, limits)
            .unwrap_or_else(|e| panic!("inout_demo.main failed in mode {mode:?}: {e:?}"));
        results.push(format!("{out:?}"));
        assert_eq!(out, rift::value::Value::Int(2_004_070), "mode {mode:?}");
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[1], results[2]);
}

#[test]
fn freestanding_c11_compiles_inout_as_zero_copy_pointers_and_linear_handles() {
    let src = r#"module bump
profile system

type Cursor = linear repr(C) record {
  pos: U64
  cap: U64
}

function cursor_new(cap: U64) -> Cursor {
  return Cursor { pos: 0, cap: cap }
}

function cursor_advance(inout cur: Cursor, n: U64) -> Bool {
  if cur.pos > cur.cap {
    return false
  }
  const rem = cur.cap - cur.pos
  if n > rem {
    return false
  }
  const next = cur.pos + n
  const cap = cur.cap
  consume cur
  cur = Cursor { pos: next, cap: cap }
  return true
}

function cursor_finish(cur: Cursor) -> U64 {
  const used = cur.pos
  consume cur
  return used
}

function run_cursor(cap: U64) -> U64 {
  var c = cursor_new(cap)
  const _ = cursor_advance(inout c, 12)
  const _ = cursor_advance(inout c, 20)
  return cursor_finish(c)
}
"#;
    let (mut ws, _) = Workspace::build(vec![("bump.rift".into(), src.into())], 1);
    ws.prove_stops();
    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");

    let roots: Vec<_> = [
        "cursor_new",
        "cursor_advance",
        "cursor_finish",
        "run_cursor",
    ]
    .into_iter()
    .map(|n| ws.lookup("bump", n).unwrap())
    .collect();
    let c_src = emit_c_freestanding(&ws, &roots).expect("emit freestanding C11");

    // Verify `inout cur: Cursor` lowered to a true zero-copy C pointer `Cursor *p_cur_0`.
    assert!(
        c_src.contains("Cursor *p_cur_0"),
        "expected `Cursor *p_cur_0` pointer param in freestanding C:\n{c_src}"
    );
    assert!(
        c_src.contains("bump_cursor_advance(&("),
        "expected address-of call in freestanding C:\n{c_src}"
    );

    let tmp_dir =
        std::env::temp_dir().join(format!("rift_inout_freestanding_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let obj = tmp_dir.join("bump.o");
    compile_c_freestanding(&c_src, &obj).expect("compile freestanding .o");
    assert!(obj.exists());

    let driver_c = tmp_dir.join("driver.c");
    let driver_bin = tmp_dir.join("driver");
    let driver_src = format!(
        r#"{c_src}
#include <stdio.h>
#include <inttypes.h>

int main(void) {{
  uint64_t r = bump_run_cursor(64);
  Cursor c = bump_cursor_new(100);
  if (!bump_cursor_advance(&c, 40)) return 1;
  if (!bump_cursor_advance(&c, 60)) return 2;
  if (bump_cursor_advance(&c, 1)) return 3;
  uint64_t u = bump_cursor_finish(c);
  printf("%" PRIu64 ":%" PRIu64 "\n", r, u);
  return 0;
}}
"#
    );
    std::fs::write(&driver_c, driver_src).expect("write driver.c");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let build = Command::new(&cc)
        .args(["-std=c11", "-O3", "-Wall", "-Wextra", "-Werror"])
        .arg(&driver_c)
        .arg("-o")
        .arg(&driver_bin)
        .output()
        .expect("run cc");
    assert!(
        build.status.success(),
        "driver C compile failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&driver_bin).output().expect("run driver");
    assert!(run.status.success());
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "32:100");
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn freestanding_c11_preserves_ensures_implicit_unit_eval_order_and_bytes_index_proof() {
    let src = r#"module fs_contracts
profile system

function bump(inout x: I64) -> I64 {
  x = 10
  return 2
}

function add2(a: I64, b: I64) -> I64 {
  return a + b
}

function bin_eval_order() -> I64 {
  var x = 1
  return x + bump(inout x)
}

function call_eval_order() -> I64 {
  var x = 1
  return add2(x, bump(inout x))
}

function index_eval_order(a: Bytes, b: Bytes) -> U8
requires bytes_length(a) >= 1
requires bytes_length(b) >= 1
{
  var cur = a
  return cur[if true { cur = b; 0 } else { 0 }]
}

function proved_ensures_with_stop(x: I64) -> I64
ensures (if x == 0 { 1 / x } else { 1 }) == 1
{
  return 1
}

function unit_ensures_fallthrough(inout x: I64) -> Unit
ensures x > 0
{
  x = x - 1
}

function proved_bytes_u16(b: Bytes) -> I64
requires bytes_length(b) >= 2
{
  return bytes_u16_le(b, 0)
}

extern "C" "c" function call_0() -> I64
effects { ffi }

function call_shadow_ok() -> I64
effects { ffi }
{
  return call_0()
}

function proved_ensures_short_circuit(x: I64) -> I64
ensures true || (2.0 % 1.0 == 0.0)
{
  return x
}
"#;
    let (mut ws, _) = Workspace::build(vec![("fs_contracts.rift".into(), src.into())], 1);
    ws.prove_stops();
    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| {
            d.at.file != rift::store::PRELUDE_PATH
                && !rift::diag::is_lint(d.code)
                && d.code != "STP002"
        })
        .collect();
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");

    // Confirm `proved_ensures_with_stop` has its Ensures verdict proved (yet its expression
    // still divides by zero at x == 0), and `proved_bytes_u16` has its Index site proved.
    let ens_id = ws
        .lookup("fs_contracts", "proved_ensures_with_stop")
        .unwrap();
    let ens_sites = ws.stop_sites(ens_id).unwrap();
    assert!(
        ens_sites
            .iter()
            .any(|s| s.kind == rift::stops::Kind::Ensures
                && s.verdict == rift::stops::Verdict::Proved),
        "expected Ensures site to be proved in `proved_ensures_with_stop`: {ens_sites:?}"
    );
    let u16_id = ws.lookup("fs_contracts", "proved_bytes_u16").unwrap();
    let u16_sites = ws.stop_sites(u16_id).unwrap();
    assert!(
        u16_sites
            .iter()
            .all(|s| s.verdict == rift::stops::Verdict::Proved),
        "expected all sites proved in `proved_bytes_u16`: {u16_sites:?}"
    );

    let roots: Vec<_> = [
        "bump",
        "add2",
        "bin_eval_order",
        "call_eval_order",
        "index_eval_order",
        "proved_ensures_with_stop",
        "unit_ensures_fallthrough",
        "proved_bytes_u16",
        "call_shadow_ok",
        "proved_ensures_short_circuit",
    ]
    .into_iter()
    .map(|n| ws.lookup("fs_contracts", n).unwrap())
    .collect();
    let c_src = emit_c_freestanding(&ws, &roots).expect("emit freestanding C11");

    // Verify `proved_bytes_u16` eliminated the redundant `bytes_u16_le` bounds check via `StopKind::Index`
    // (match the function definition ending in `) {`, not the forward declaration ending in `);`).
    let u16_fn_start = c_src
        .match_indices("int64_t fs_contracts_proved_bytes_u16(")
        .find_map(|(pos, _)| {
            let line_end = c_src[pos..].find('\n').map(|o| pos + o)?;
            c_src[pos..line_end].ends_with('{').then_some(pos)
        })
        .expect("missing proved_bytes_u16 definition");
    let u16_fn_end = c_src[u16_fn_start..]
        .find("\n}\n")
        .map(|off| u16_fn_start + off)
        .expect("missing closing brace");
    let u16_fn = &c_src[u16_fn_start..u16_fn_end];
    assert!(
        !u16_fn.contains(".len < 2"),
        "expected proved `bytes_u16_le` to omit bounds check:\n{u16_fn}"
    );

    let tmp_dir = common::TestDir::new("rift_fs_contracts");
    let obj = tmp_dir.join("fs_contracts.o");
    common::bounded("compile freestanding .o", || {
        compile_c_freestanding(&c_src, &obj)
    })
    .expect("compile freestanding .o");
    assert!(obj.exists());

    let driver_c = tmp_dir.join("driver.c");
    let driver_bin = tmp_dir.join("driver");
    let driver_src = format!(
        r#"#include <setjmp.h>
#include <stdio.h>
#include <stdlib.h>
static jmp_buf g_trap_env;
static int g_trap_armed = 0;
#define RIFT_TRAP() do {{ if (!g_trap_armed) {{ fprintf(stderr, "unexpected trap\n"); abort(); }} g_trap_armed = 0; longjmp(g_trap_env, 1); }} while (0)
{c_src}

int64_t call_0(void) {{ return 42; }}

int main(void) {{
  if (fs_contracts_bin_eval_order() != 3) {{ fprintf(stderr, "bin order\n"); return 1; }}
  if (fs_contracts_call_eval_order() != 3) {{ fprintf(stderr, "call order\n"); return 2; }}
  static const uint8_t a_bytes[1] = {{ 0x11 }};
  static const uint8_t b_bytes[1] = {{ 0x22 }};
  RiftSlice sa = {{ a_bytes, 1 }};
  RiftSlice sb = {{ b_bytes, 1 }};
  if (fs_contracts_index_eval_order(sa, sb) != 0x11) {{ fprintf(stderr, "index order\n"); return 3; }}

  // Proved `ensures` whose expression itself divides by zero at x == 0 must still trap.
  if (fs_contracts_proved_ensures_with_stop(1) != 1) {{ fprintf(stderr, "ensures ok\n"); return 4; }}
  g_trap_armed = 1;
  if (setjmp(g_trap_env) == 0) {{
    (void)fs_contracts_proved_ensures_with_stop(0);
    g_trap_armed = 0;
    fprintf(stderr, "expected trap on stopping proved ensures\n");
    return 5;
  }}

  // Implicit `Unit` return must still enforce `ensures`.
  int64_t u_ok = 2;
  fs_contracts_unit_ensures_fallthrough(&u_ok);
  if (u_ok != 1) {{ fprintf(stderr, "unit ensures ok\n"); return 6; }}
  int64_t u_bad = 1;
  g_trap_armed = 1;
  if (setjmp(g_trap_env) == 0) {{
    fs_contracts_unit_ensures_fallthrough(&u_bad);
    g_trap_armed = 0;
    fprintf(stderr, "expected trap on implicit unit ensures\n");
    return 7;
  }}

  static const uint8_t u16_bytes[2] = {{ 0x34, 0x12 }};
  RiftSlice su16 = {{ u16_bytes, 2 }};
  if (fs_contracts_proved_bytes_u16(su16) != 0x1234) {{ fprintf(stderr, "u16 mismatch\n"); return 8; }}
  if (fs_contracts_call_shadow_ok() != 42) {{ fprintf(stderr, "call_0 shadow\n"); return 9; }}
  if (fs_contracts_proved_ensures_short_circuit(7) != 7) {{ fprintf(stderr, "short circuit\n"); return 10; }}

  printf("fs-contracts-ok\n");
  return 0;
}}
"#
    );
    std::fs::write(&driver_c, driver_src).expect("write driver.c");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let build = common::bounded("cc freestanding contracts driver", || {
        Command::new(&cc)
            .args(["-std=c11", "-O3", "-Wall", "-Wextra", "-Werror"])
            .arg(&driver_c)
            .arg("-o")
            .arg(&driver_bin)
            .output()
            .expect("run cc")
    });
    assert!(
        build.status.success(),
        "driver C compile failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = common::bounded("run freestanding contracts driver", || {
        Command::new(&driver_bin).output().expect("run driver")
    });
    assert!(
        run.status.success(),
        "driver failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run.stdout).trim(),
        "fs-contracts-ok"
    );
}

#[test]
fn a_later_argument_cannot_change_a_variable_the_call_has_as_inout() {
    let head = "module t\n\nfunction next(inout x: I64) -> I64 {\n  x += 1\n  return x * 10\n}\n\nfunction put(inout x: I64, v: I64) -> Unit { x += v }\n\nfunction both(v: I64, inout x: I64) -> Unit { x += v }\n\nfunction id(v: I64) -> I64 => v\n\n";
    let codes = |body: &str| {
        let src = format!(
            "{head}function main() -> I64 {{\n  var a = 1\n  var b = 2\n  {body}\n  return a + b\n}}\n"
        );
        check_codes(vec![("t.rift", &src)])
    };
    for body in [
        "put(inout a, next(inout a))",
        "put(inout a, id(1 + next(inout a)))",
        "put(inout a, if b > 1 { a = 5; 1 } else { 2 })",
    ] {
        assert_eq!(codes(body), ["SYS006"], "{body}");
    }
    // The change is made before the call reads the variable, or it is of another variable.
    for body in [
        "both(next(inout a), inout a)",
        "put(inout a, next(inout b))",
        "put(inout a, a)",
        "put(inout a, id(a))\n  a = next(inout a)",
        "const n = next(inout a)\n  put(inout a, n)",
    ] {
        assert_eq!(codes(body), [""; 0], "{body}");
    }
}
