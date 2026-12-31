//! Tests for `rift build`:
//! 1. Standalone full-runtime executables (deleted sources, CLI args, C FFI, record/replay, --deny-open).
//! 2. True TIR -> C99 AOT binaries (`--aot-c` / `--emit-c`) including benchmarks and direct `extern "C"` calls.

mod common;

use std::path::PathBuf;
use std::process::Command;

fn rift_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rift"))
}

#[test]
fn standalone_bundle_runs_without_source_files_with_args_ffi_and_replay() {
    let dir = common::TestDir::new("build-bundle");
    let src_dir = dir.join("src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(
        src_dir.join("math.rift"),
        r#"module math

extern "C" "libc" "abs" function c_abs(x: I32) -> I32
effects { ffi }

function abs_i64(n: I64) -> I64
effects { ffi }
{
  return int_of_i32(c_abs(i32_wrap(n)))
}
"#,
    )
    .unwrap();
    std::fs::write(
        src_dir.join("main.rift"),
        r#"module main
import math

function main() -> Unit
effects { io, env, ffi }
{
  const args = program_args()
  const joined = text_join(args, ",")
  const v = math.abs_i64(-123)
  print("args=" + joined + ";abs=" + text_of_int(v))
}
"#,
    )
    .unwrap();

    let out_bin = dir.join("my_app");
    let build = Command::new(rift_bin())
        .arg("build")
        .arg(&src_dir)
        .arg("-o")
        .arg(&out_bin)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    // Delete the entire source tree so the standalone binary cannot read any .rift file.
    std::fs::remove_dir_all(&src_dir).unwrap();
    assert!(!src_dir.exists());

    // Run standalone binary directly with CLI args and record a trace.
    let trace_file = dir.join("run.trace");
    let run = Command::new(&out_bin)
        .args(["alpha", "beta"])
        .env("RIFT_RECORD", &trace_file)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "standalone binary failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(
        String::from_utf8(run.stdout).unwrap(),
        "args=alpha,beta;abs=123\n"
    );
    assert!(trace_file.exists());

    // Replay using RIFT_REPLAY (ignoring different CLI args).
    let replay = Command::new(&out_bin)
        .args(["ignored"])
        .env("RIFT_REPLAY", &trace_file)
        .output()
        .unwrap();
    assert!(
        replay.status.success(),
        "replay failed: {}",
        String::from_utf8_lossy(&replay.stderr)
    );
    assert_eq!(
        String::from_utf8(replay.stdout).unwrap(),
        "args=alpha,beta;abs=123\n"
    );
}

#[test]
fn build_deny_open_rejects_unproved_stop_site() {
    let dir = common::TestDir::new("build-deny-open");
    let src = dir.join("app.rift");
    std::fs::write(
        &src,
        r#"module app

function divide(a: I64, b: I64) -> I64
{
  return a / b
}

function main() -> Unit
effects { io }
{
  print(text_of_int(divide(10, 2)))
}
"#,
    )
    .unwrap();
    let out_bin = dir.join("app");
    let res = Command::new(rift_bin())
        .args([
            "build",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
            "--deny-open",
        ])
        .output()
        .unwrap();
    assert!(!res.status.success());
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert!(stderr.contains("open stop site"), "{stderr}");
    assert!(!out_bin.exists());
}

#[test]
fn aot_c_compiles_numeric_list_and_extern_c_programs_to_tiny_native_binaries() {
    let dir = common::TestDir::new("build-aot-c");
    let src = dir.join("compute.rift");
    std::fs::write(
        &src,
        r#"module compute

extern "C" "libm" function sin(x: F64) -> F64
effects { ffi }

extern "C" "libc" "abs" function c_abs(x: I32) -> I32
effects { ffi }

function fib(n: I64) -> I64
{
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}

function sum_squares(limit: I64) -> I64
{
  var xs: List<I64> = []
  var i = 0
  while i < limit {
    xs = list_push<I64>(xs, i * i)
    i = i + 1
  }
  var total = 0
  var j = 0
  while j < list_length<I64>(xs) {
    total = total + xs[j]
    j = j + 1
  }
  return total
}

function main() -> Unit
effects { io, ffi }
{
  const f = fib(15)
  const s = sum_squares(10)
  const a = int_of_i32(c_abs(i32_wrap(-99)))
  const trig = sin(0.0)
  print("fib=" + text_of_int(f) + ";sum=" + text_of_int(s) + ";abs=" + text_of_int(a) + ";sin=" + text_of_f64_fixed(trig, 1))
}
"#,
    )
    .unwrap();

    let out_bin = dir.join("compute_bin");
    let out_c = dir.join("compute.c");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
            "--emit-c",
            out_c.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let c_text = std::fs::read_to_string(&out_c).unwrap();
    assert!(
        c_text.contains("__asm__(\"_sin\")") || c_text.contains("__asm__(\"sin\")"),
        "{c_text}"
    );
    assert!(
        c_text.contains("__asm__(\"_abs\")") || c_text.contains("__asm__(\"abs\")"),
        "{c_text}"
    );

    // Tiny native binary (< 512 KB, unlike full bundled runtime).
    let bin_size = std::fs::metadata(&out_bin).unwrap().len();
    assert!(
        bin_size < 512 * 1024,
        "aot-c binary unexpectedly large: {bin_size} bytes"
    );

    // Output matches `rift run` identically.
    let run_aot = Command::new(&out_bin).output().unwrap();
    assert!(
        run_aot.status.success(),
        "aot binary failed: {}",
        String::from_utf8_lossy(&run_aot.stderr)
    );
    let aot_out = String::from_utf8(run_aot.stdout).unwrap();
    assert_eq!(aot_out, "fib=610;sum=285;abs=99;sin=0.0\n");

    let run_jit = Command::new(rift_bin())
        .args(["run", src.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run_jit.status.success());
    assert_eq!(String::from_utf8(run_jit.stdout).unwrap(), aot_out);
}

#[test]
fn aot_c_supports_records_unions_packed_bool_lists_and_bytes_ffi() {
    let dir = common::TestDir::new("build-aot-c-rich");
    let src = dir.join("rich.rift");
    std::fs::write(
        &src,
        r#"module rich

extern "C" "libc" function memcmp(a: Bytes, b: Bytes, n: I64) -> I32
effects { ffi }

type Point = record {
  x: F64
  y: F64
}

type Tree = union {
  Leaf
  Node(Tree, Tree)
}

function make_tree(d: I64) -> Tree {
  if d == 0 {
    return Tree.Leaf
  }
  return Tree.Node(make_tree(d - 1), make_tree(d - 1))
}

function count_tree(t: Tree) -> I64 {
  match t {
    Tree.Leaf => return 1
    Tree.Node(l, r) => return 1 + count_tree(l) + count_tree(r)
  }
}

function main() -> Unit
effects { io, ffi }
{
  var pts = [Point { x: 1.0, y: 2.0 }, Point { x: 3.0, y: 4.0 }]
  pts = list_update<Point>(pts, 0, fn(p: Point) -> Point {
    return Point { ..p, x: p.x + 10.0 }
  })
  const t = make_tree(6)
  var flags: List<Bool> = [false, true, false]
  flags = list_set<Bool>(flags, 2, true)
  var buf = bytes_empty()
  buf = bytes_push(buf, u8_wrap(65))
  buf = bytes_push(buf, u8_wrap(66))
  const cmp = memcmp(buf, b"AB", 2)
  const same = pts[0] == Point { x: 11.0, y: 2.0 }
  print(
    text_of_f64_fixed(pts[0].x, 1) + "," +
      text_of_int(count_tree(t)) + "," +
      (if flags[2] && same { "yes" } else { "no" }) + "," +
      text_of_int(int_of_i32(cmp))
  )
}
"#,
    )
    .unwrap();

    let out_bin = dir.join("rich_bin");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c rich build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run_aot = Command::new(&out_bin).output().unwrap();
    assert!(
        run_aot.status.success(),
        "aot-c rich run failed: {}",
        String::from_utf8_lossy(&run_aot.stderr)
    );
    assert_eq!(
        String::from_utf8(run_aot.stdout).unwrap(),
        "11.0,127,yes,0\n"
    );
}

#[test]
fn aot_c_supports_closures_funcref_maps_sort_and_text_ops() {
    let dir = common::TestDir::new("build-aot-c-closures-maps");
    let src = dir.join("closures_maps.rift");
    std::fs::write(
        &src,
        r#"module closures_maps

function add_ten(x: I64) -> I64 {
  return x + 10
}

function main() -> Unit
effects { io }
{
  // Closures + FuncRef + generic prelude list_map / list_fold / list_sort_by
  const factor = 3
  const scale = fn(x: I64) -> I64 { return x * factor }
  const xs = list_map<I64, I64>([4, 1, 3, 2], scale)
  const ys = list_map<I64, I64>(xs, add_ten)
  const sorted = list_sort<I64>(ys)
  const sum = list_fold<I64, I64>(sorted, 0, fn(acc: I64, v: I64) -> I64 { return acc + v })

  // Text split/join + Map<Text, I64> + map_update
  const words = text_split("beta alpha beta gamma alpha beta", " ")
  var counts = map_empty<Text, I64>()
  for w in words {
    counts = map_set<Text, I64>(counts, w, map_get_or<Text, I64>(counts, w, 0) + 1)
  }
  counts = map_update<Text, I64>(counts, "gamma", 0, fn(v: I64) -> I64 { return v + 5 })
  const keys = text_join(map_keys<Text, I64>(counts), ",")
  const vals = map_values<Text, I64>(counts)
  var vsum = 0
  for v in vals {
    vsum = vsum + v
  }
  const flags =
    (if text_contains(keys, "alpha") && text_starts_with(keys, "beta") && text_ends_with(keys, "gamma") {
      "ok"
    } else {
      "bad"
    })
  print(
    text_of_int(sorted[0]) + "," +
      text_of_int(sorted[3]) + "," +
      text_of_int(sum) + "," +
      text_of_int(map_size<Text, I64>(counts)) + "," +
      text_of_int(vsum) + "," +
      text_of_int(text_length(keys)) + "," +
      flags
  )
}
"#,
    )
    .unwrap();

    let out_bin = dir.join("closures_maps_bin");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run_aot = Command::new(&out_bin).output().unwrap();
    assert!(
        run_aot.status.success(),
        "aot-c run failed: {}",
        String::from_utf8_lossy(&run_aot.stderr)
    );
    let aot_out = String::from_utf8(run_aot.stdout).unwrap();
    let run_jit = Command::new(rift_bin())
        .args(["run", src.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run_jit.status.success());
    let jit_out = String::from_utf8(run_jit.stdout).unwrap();
    assert_eq!(aot_out, jit_out);
    assert_eq!(aot_out, "13,22,70,3,11,16,ok\n");
}

#[cfg(target_os = "macos")]
#[test]
fn aot_c_compiles_real_libsqlite3_program_to_tiny_native_binary() {
    let dir = common::TestDir::new("build-aot-c-sqlite");
    let src = dir.join("sqlite_app.rift");
    std::fs::write(
        &src,
        r#"module sqlite_app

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
  const _r1 = sqlite3_open(":memory:", db_slot)
  const db = c_read_u64(db_slot, 0)
  const _r2 = sqlite3_exec(db, "CREATE TABLE t(k TEXT, v INT); INSERT INTO t VALUES ('aot', 777);", null, null, null)
  const stmt_slot = c_alloc(8)
  const _r3 = sqlite3_prepare_v2(db, "SELECT k, v FROM t;", i32_wrap(-1), stmt_slot, null)
  const stmt = c_read_u64(stmt_slot, 0)
  while int_of_i32(sqlite3_step(stmt)) == 100 {
    const k = match sqlite3_column_text(stmt, i32_wrap(0)) {
      Some(s) => s
      None => ""
    }
    const v = sqlite3_column_int64(stmt, i32_wrap(1))
    print(k + ":" + text_of_int(v))
  }
  const _r4 = sqlite3_finalize(stmt)
  const _r5 = sqlite3_close(db)
  c_free(stmt_slot)
  c_free(db_slot)
}
"#,
    )
    .unwrap();
    let out_bin = dir.join("sqlite_app_bin");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c sqlite build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&out_bin).output().unwrap();
    assert!(
        run.status.success(),
        "aot-c sqlite run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8(run.stdout).unwrap(), "aot:777\n");
}

#[test]
fn aot_c_supports_json_parse_and_json_text_round_trip() {
    let dir = common::TestDir::new("build-aot-c-json");
    let src = dir.join("json_app.rift");
    std::fs::write(
        &src,
        r#"module json_app

function main() -> Unit
effects { io }
{
  var obj = map_empty<Text, Json>()
  obj = map_set<Text, Json>(obj, "id", Json.Int(42))
  obj = map_set<Text, Json>(obj, "msg", Json.Text("hi\n\"rift\""))
  obj = map_set<Text, Json>(obj, "ok", Json.Bool(true))
  obj = map_set<Text, Json>(obj, "pi", Json.Float(3.5))
  obj = map_set<Text, Json>(obj, "arr", Json.Array([Json.Null, Json.Int(7)]))
  const encoded = json_text(Json.Object(obj))
  const parsed = match json_parse(encoded) {
    Ok(v) => json_text(v)
    Err(e) => "ERR:" + e
  }
  const bad = match json_parse("{bad") {
    Ok(_) => "unexpected-ok"
    Err(_) => "err-ok"
  }
  print(if encoded == parsed { "match:" + bad + ":" + encoded } else { "mismatch" })
}
"#,
    )
    .unwrap();
    let out_bin = dir.join("json_app_bin");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c json build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run_aot = Command::new(&out_bin).output().unwrap();
    assert!(run_aot.status.success());
    let aot_out = String::from_utf8(run_aot.stdout).unwrap();
    let run_jit = Command::new(rift_bin())
        .args(["run", src.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(run_jit.status.success());
    assert_eq!(aot_out, String::from_utf8(run_jit.stdout).unwrap());
    assert!(aot_out.starts_with("match:err-ok:{"), "{aot_out}");
}

#[test]
fn wasm_emits_valid_binary_and_executes_pure_exports_and_wasi_in_node() {
    let dir = common::TestDir::new("build-wasm");

    // 1. Pure library compiled with `--wasm`: ZERO host imports, callable directly from JS!
    let lib_src = dir.join("math.rift");
    std::fs::write(
        &lib_src,
        r#"module math

function fib(n: I64) -> I64 {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}

function sum_squares(limit: I64) -> I64 {
  var xs: List<I64> = []
  var i = 0
  while i < limit {
    xs = list_push<I64>(xs, i * i)
    i = i + 1
  }
  var total = 0
  for x in xs {
    total = total + x
  }
  return total
}
"#,
    )
    .unwrap();
    let lib_wasm = dir.join("math.wasm");
    let build_lib = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            lib_src.to_str().unwrap(),
            "--entry",
            "math.sum_squares",
            "-o",
            lib_wasm.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build_lib.status.success(),
        "wasm lib build failed: {}",
        String::from_utf8_lossy(&build_lib.stderr)
    );
    let wasm_bytes = std::fs::read(&lib_wasm).unwrap();
    assert_eq!(&wasm_bytes[0..8], b"\0asm\x01\x00\x00\x00");

    // 2. Full WASI program with records, unions, lists, floats, and `print(...)`.
    let app_src = dir.join("app.rift");
    std::fs::write(
        &app_src,
        r#"module app

type Point = record {
  x: F64
  y: F64
}

type Tree = union {
  Leaf
  Node(Tree, Tree)
}

function make_tree(d: I64) -> Tree {
  if d == 0 {
    return Tree.Leaf
  }
  return Tree.Node(make_tree(d - 1), make_tree(d - 1))
}

function count_tree(t: Tree) -> I64 {
  match t {
    Tree.Leaf => return 1
    Tree.Node(l, r) => return 1 + count_tree(l) + count_tree(r)
  }
}

function fib(n: I64) -> I64 {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}

function main() -> Unit
effects { io }
{
  var pts = [Point { x: 1.5, y: 2.5 }]
  pts = list_update<Point>(pts, 0, fn(p: Point) -> Point {
    return Point { ..p, x: p.x + 10.0 }
  })
  var flags: List<Bool> = [false, true, false]
  flags = list_set<Bool>(flags, 2, true)
  const total = count_tree(make_tree(6))
  print("fib=" + text_of_int(fib(15)) + ",tree=" + text_of_int(total) + ",x=" + text_of_f64_fixed(pts[0].x, 2) + ",ok=" + (if flags[2] { "yes" } else { "no" }))
}
"#,
    )
    .unwrap();
    let app_wasm = dir.join("app.wasm");
    let build_app = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            app_src.to_str().unwrap(),
            "-o",
            app_wasm.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build_app.status.success(),
        "wasm app build failed: {}",
        String::from_utf8_lossy(&build_app.stderr)
    );

    // If Node.js is available, instantiate and execute BOTH `.wasm` modules for real!
    if Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let js = format!(
            r#"
const fs = require('fs');
const {{ WASI }} = require('node:wasi');
(async () => {{
  const libMod = await WebAssembly.instantiate(fs.readFileSync({:?}));
  const sum = libMod.instance.exports.sum_squares(10n);
  if (sum !== 285n) throw new Error('expected 285, got ' + sum);

  const wasi = new WASI({{ version: 'preview1' }});
  const appMod = await WebAssembly.instantiate(fs.readFileSync({:?}), wasi.getImportObject());
  if (appMod.instance.exports.fib(15n) !== 610n) throw new Error('bad fib');
  wasi.start(appMod.instance);
}})().catch(e => {{ console.error(e); process.exit(1); }});
"#,
            lib_wasm.to_str().unwrap(),
            app_wasm.to_str().unwrap()
        );
        let run_node = Command::new("node").args(["-e", &js]).output().unwrap();
        assert!(
            run_node.status.success(),
            "node wasm execution failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        let node_out = String::from_utf8(run_node.stdout).unwrap();
        let run_jit = Command::new(rift_bin())
            .args(["run", app_src.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(run_jit.status.success());
        assert_eq!(node_out, String::from_utf8(run_jit.stdout).unwrap());
        assert_eq!(node_out, "fib=610,tree=127,x=11.50,ok=yes\n");
    }
}

#[test]
fn wasm_supports_closures_maps_sort_text_and_bytes_in_node() {
    let dir = common::TestDir::new("build-wasm-rich");
    let src = dir.join("rich.rift");
    std::fs::write(
        &src,
        r#"module rich

function double(x: I64) -> I64 {
  return x * 2
}

function apply(x: I64, f: fn(I64) -> I64) -> I64 {
  return f(x)
}

function main() -> Unit
effects { io }
{
  const offset = 5
  const mapped = list_map<I64, I64>([3, -1, 4, 1, 5, -9], fn(x: I64) -> I64 { return x + offset })
  const sorted = list_sort<I64>(mapped)
  const folded = list_fold<I64, I64>(sorted, 0, fn(acc: I64, x: I64) -> I64 { return acc * 10 + x })

  const ref_val = apply(21, double)

  const words = text_split("alpha beta alpha gamma beta alpha", " ")
  var counts = map_empty<Text, I64>()
  for w in words {
    counts = map_set<Text, I64>(counts, w, map_get_or<Text, I64>(counts, w, 0) + 1)
  }
  counts = map_update<Text, I64>(counts, "gamma", 0, fn(v: I64) -> I64 { return v + 9 })
  const has_beta = map_has<Text, I64>(counts, "beta")
  const joined = text_upper(text_join(map_keys<Text, I64>(counts), "-"))
  const found = text_contains(joined, "BETA-GAMMA")

  var b = bytes_empty()
  b = bytes_push_u32_be(b, 305419896)
  b = bytes_push(b, 171)
  const word = bytes_u32_be(b, 0)
  const hex = hex_of_bytes(bytes_slice(b, 0, 5))

  const ok = if has_beta && found && word == 305419896 { "ok" } else { "bad" }
  print(text_of_int(sorted[0]) + "," + text_of_int(folded) + "," + text_of_int(ref_val) + "," + text_of_int(map_size<Text, I64>(counts)) + "," + text_of_int(map_get_or<Text, I64>(counts, "alpha", 0)) + "," + text_of_int(map_get_or<Text, I64>(counts, "gamma", 0)) + "," + text_slice(joined, 0, 10) + "," + hex + "," + ok)
}
"#,
    )
    .unwrap();

    check_wasm_output(&src, "-4,-353100,42,3,3,10,ALPHA-BETA,12345678ab,ok\n");
}

#[test]
fn matrix_products_match_scalar_sums_in_c_wasm_and_rift() {
    let source = include_str!("common/matmul.rift");
    compare_aot_with_bytecode("matmul", source);
    let dir = common::TestDir::new("build-wasm-matmul");
    let src = dir.join("matmul.rift");
    std::fs::write(&src, source).unwrap();
    check_wasm_output(&src, "ok\n");
}

#[test]
fn list_slices_match_in_c_wasm_and_rift() {
    let source = include_str!("common/list_slices.rift");
    compare_aot_with_bytecode("list_slices", source);
    let dir = common::TestDir::new("build-wasm-list-slices");
    let src = dir.join("list_slices.rift");
    std::fs::write(&src, source).unwrap();
    check_wasm_output(
        &src,
        "548423\n872400\n66296\n928084\n923755\n646196\n[row 0:0 row 1:1 row 2:2]27 30\n",
    );
}

#[test]
fn float32_bytes_match_in_c_wasm_and_rift() {
    let source = include_str!("common/f32_bytes.rift");
    compare_aot_with_bytecode("f32_bytes", source);
    let dir = common::TestDir::new("build-wasm-f32-bytes");
    let src = dir.join("f32_bytes.rift");
    std::fs::write(&src, source).unwrap();
    check_wasm_output(
        &src,
        "0000803f000020c00000804b\n00000080010000000000807f0000c07f\n",
    );
}

#[test]
fn sha256_and_hmac_sha256_match_in_c_wasm_and_rift() {
    let source = include_str!("common/sha256.rift");
    compare_aot_with_bytecode("sha256", source);
    let dir = common::TestDir::new("build-wasm-sha256");
    let src = dir.join("sha256.rift");
    std::fs::write(&src, source).unwrap();
    // The two digests over every length are those that Python's `hashlib` and `hmac` give.
    check_wasm_output(
        &src,
        concat!(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\n",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1\n",
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0\n",
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7\n",
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843\n",
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54\n",
            "b5490820784f8d6eff3a6fe80dac693ed5c99dcf2ef3578e33f57acda574cd06\n",
            "63e4a23b01bd0a5018548884143911c750939b7c7603497f2365dff807adc566\n",
        ),
    );
}

/// A compiled program hashes with the library of the system, with the one that `RIFT_LIBCRYPTO`
/// names, and, when it is linked without shared libraries, with its own code on Linux.
#[cfg(unix)]
#[test]
fn a_compiled_program_has_the_same_digests_from_every_library() {
    let dir = common::TestDir::new("build-sha256-libraries");
    let src = dir.join("sha256.rift");
    std::fs::write(&src, include_str!("common/sha256.rift")).unwrap();
    let c = dir.join("sha256.c");
    let built = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["build", "--emit-c"])
        .args([&c, &src])
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    let digests = |name: &str, flags: &[&str], library: &str| {
        let program = dir.join(name);
        let compiled = Command::new("cc")
            .args(["-O1", "-w", "-o"])
            .args([&program, &c])
            .args(["-lm", "-pthread"])
            .args(if cfg!(target_os = "linux") {
                &["-ldl"][..]
            } else {
                &[]
            })
            .args(flags)
            .output()
            .unwrap();
        assert!(compiled.status.success(), "{compiled:?}");
        let ran = Command::new(&program)
            .env("RIFT_LIBCRYPTO", library)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    };
    let system = digests("system", &[], "");
    assert_eq!(system.lines().count(), 9);
    assert_eq!(system, digests("libcrypto", &[], "/no/such/library"));
    assert_eq!(system, digests("own", &["-DRIFT_STATIC"], ""));
}

#[test]
fn byte_literals_and_bytes_map_keys_match_in_c_wasm_and_rift() {
    let source = include_str!("common/byte_literals.rift");
    compare_aot_with_bytecode("byte_literals", source);
    let dir = common::TestDir::new("build-wasm-byte-literals");
    let src = dir.join("byte_literals.rift");
    std::fs::write(&src, source).unwrap();
    check_wasm_output(
        &src,
        concat!(
            "0062210102\n",
            "25797a\n",
            "61620d0a6162\n",
            "21\n",
            "0062210102\n",
            "78257a\n",
            "61620d0a6162\n",
            "21\n",
            "0062210102\n",
            "787925\n",
            "61620d0a6162\n",
            "21\n",
            "61626162 ff00 2\n",
            "get empty other 69\n",
            "101 2 321\n",
        ),
    );
}

#[test]
fn specialized_generic_returns_match_on_payload_and_default_paths() {
    let source = r#"module ret
function choose(x: Option<I64>) -> I64 {
  return option_unwrap_or<I64>(x, -7)
}
function value(x: Option<F64>) -> F64 {
  return option_unwrap_or<F64>(x, 2.5)
}
function main() -> Unit effects { io } {
  print(text_of_int(choose(Some(13))) + "," + text_of_int(choose(None)))
  if value(None) == 2.5 && value(Some(1.5)) == 1.5 { print("ok") }
}
"#;
    compare_aot_with_bytecode("ret", source);
    let dir = common::TestDir::new("build-wasm-default");
    let src = dir.join("ret.rift");
    std::fs::write(&src, source).unwrap();
    check_wasm_output(&src, "13,-7\nok\n");
}

fn check_wasm_output(src: &std::path::Path, expected: &str) {
    let wasm_out = src.with_extension("wasm");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            src.to_str().unwrap(),
            "-o",
            wasm_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "wasm build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let wasm_bytes = std::fs::read(&wasm_out).unwrap();
    assert_eq!(&wasm_bytes[..8], b"\0asm\x01\x00\x00\x00");

    if Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let js = format!(
            r#"
const fs = require('fs');
const {{ WASI }} = require('node:wasi');
(async () => {{
  const wasi = new WASI({{ version: 'preview1' }});
  const mod = await WebAssembly.instantiate(fs.readFileSync({:?}), wasi.getImportObject());
  wasi.start(mod.instance);
}})().catch(e => {{ console.error(e); process.exit(1); }});
"#,
            wasm_out.to_str().unwrap()
        );
        let run_node = Command::new("node").args(["-e", &js]).output().unwrap();
        assert!(
            run_node.status.success(),
            "node wasm execution failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        let node_out = String::from_utf8(run_node.stdout).unwrap();
        let run_jit = Command::new(rift_bin())
            .args(["run", src.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(run_jit.status.success());
        let jit_out = String::from_utf8(run_jit.stdout).unwrap();
        assert_eq!(node_out, jit_out);
        assert_eq!(node_out, expected);
    }
}

#[test]
fn wasm_supports_json_parse_and_json_text_round_trip_in_node() {
    let dir = common::TestDir::new("build-wasm-json");
    let src = dir.join("jtest.rift");
    std::fs::write(
        &src,
        r#"module jtest

function main() -> Unit
effects { io }
{
  var obj = map_empty<Text, Json>()
  obj = map_set<Text, Json>(obj, "n", Json.Int(-42))
  obj = map_set<Text, Json>(obj, "f", Json.Float(12.25))
  obj = map_set<Text, Json>(obj, "ok", Json.Bool(true))
  obj = map_set<Text, Json>(obj, "nil", Json.Null)
  obj = map_set<Text, Json>(obj, "s", Json.Text("hi\n\"\\"))
  obj = map_set<Text, Json>(obj, "arr", Json.Array([Json.Int(1), Json.Float(0.5), Json.Bool(false)]))
  const encoded = json_text(Json.Object(obj))
  const rt = match json_parse(encoded) {
    Ok(v) => json_text(v)
    Err(e) => "ERR:" + e
  }
  const uni = match json_parse("{\"a\":\"\\u0041\\nB\",\"e\":1.5e2}") {
    Ok(Json.Object(m)) => {
      const a = match map_get<Text, Json>(m, "a") {
        Some(Json.Text(s)) => text_of_int(text_length(s))
        _ => "bad"
      }
      const e = match map_get<Text, Json>(m, "e") {
        Some(Json.Float(x)) => text_of_f64_fixed(x, 1)
        _ => "bad"
      }
      a + "," + e
    }
    _ => "bad"
  }
  const bad1 = match json_parse("{broken") {
    Err(_) => "err"
    Ok(_) => "ok"
  }
  const bad2 = match json_parse("123 trailing") {
    Err(_) => "err"
    Ok(_) => "ok"
  }
  const flt = text_of_f64(3.25)
  print(rt + "|" + uni + "|" + bad1 + "," + bad2 + "|" + flt)
}
"#,
    )
    .unwrap();

    let wasm_out = dir.join("jtest.wasm");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            src.to_str().unwrap(),
            "-o",
            wasm_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "wasm json build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let wasm_bytes = std::fs::read(&wasm_out).unwrap();
    assert_eq!(&wasm_bytes[..8], b"\0asm\x01\x00\x00\x00");

    if Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let js = format!(
            r#"
const fs = require('fs');
const {{ WASI }} = require('node:wasi');
(async () => {{
  const wasi = new WASI({{ version: 'preview1' }});
  const mod = await WebAssembly.instantiate(fs.readFileSync({:?}), wasi.getImportObject());
  wasi.start(mod.instance);
}})().catch(e => {{ console.error(e); process.exit(1); }});
"#,
            wasm_out.to_str().unwrap()
        );
        let run_node = Command::new("node").args(["-e", &js]).output().unwrap();
        assert!(
            run_node.status.success(),
            "node wasm json execution failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        let node_out = String::from_utf8(run_node.stdout).unwrap();
        let run_jit = Command::new(rift_bin())
            .args(["run", src.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(run_jit.status.success());
        let jit_out = String::from_utf8(run_jit.stdout).unwrap();
        assert_eq!(node_out, jit_out);
    }
}

#[test]
fn wasm_js_emits_esm_and_dts_with_full_type_marshaling_in_node() {
    let dir = common::TestDir::new("build-wasm-js");
    let src = dir.join("sdk.rift");
    std::fs::write(
        &src,
        r#"module sdk

type Point = record {
  x: F64
  y: F64
  label: Text
}

function greet(name: Text) -> Text {
  return "Hello, " + text_upper(name) + "!"
}

function translate(p: Point, dx: F64, dy: F64) -> Point {
  return Point { ..p, x: p.x + dx, y: p.y + dy }
}

function sort_and_sum(xs: List<I64>) -> List<I64> {
  const s = list_sort<I64>(xs)
  var total = 0
  for x in s {
    total = total + x
  }
  return list_push<I64>(s, total)
}

function hex_prefix(data: Bytes, n: I64) -> Text {
  return hex_of_bytes(bytes_slice(data, 0, n))
}

function safe_div(a: I64, b: I64) -> Result<I64, Text> {
  if b == 0 {
    return Err("division by zero")
  }
  return Ok(a / b)
}

function find_pos(xs: List<Text>, needle: Text) -> Option<I64> {
  var i = 0
  while i < list_length<Text>(xs) {
    if xs[i] == needle {
      return Some(i)
    }
    i = i + 1
  }
  return None
}

type Octet = refined U8(1, 254)
function octet(x: Octet) -> U8 { return x.value }
function octets(xs: List<Octet>) -> I64 { return int_of_u8(xs[0].value) }
type Grade = refined I64(-5, 5)
function grade(x: Grade) -> I64 { return x.value }
function grades(xs: List<Grade>) -> I64 { return list_length<Grade>(xs) }

function log_line(msg: Text) -> Unit
effects { io }
{
  print("[rift] " + msg)
}
"#,
    )
    .unwrap();

    let wasm_out = dir.join("sdk.wasm");
    let js_out = dir.join("sdk.mjs");
    let dts_out = dir.join("sdk.d.ts");

    let build = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            "--js",
            src.to_str().unwrap(),
            "-o",
            wasm_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "wasm --js build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(wasm_out.exists(), "sdk.wasm missing");
    assert!(js_out.exists(), "sdk.mjs missing");
    assert!(dts_out.exists(), "sdk.d.ts missing");

    let dts = std::fs::read_to_string(&dts_out).unwrap();
    assert!(
        dts.contains("export interface Point {"),
        "missing Point in dts:\n{dts}"
    );
    assert!(
        dts.contains("\"greet\"(name: string): string;"),
        "missing greet in dts:\n{dts}"
    );
    assert!(
        dts.contains("\"translate\"(p: Point, dx: number, dy: number): Point;"),
        "missing translate in dts:\n{dts}"
    );
    assert!(
        dts.contains("\"safe_div\"(a: bigint, b: bigint): { ok: true; value: bigint } | { ok: false; error: string };"),
        "missing safe_div in dts:\n{dts}"
    );
    assert!(
        dts.contains("\"find_pos\"(xs: Array<string>, needle: string): bigint | null;"),
        "missing find_pos in dts:\n{dts}"
    );

    if Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const mod = await import(pathToFileURL({:?}).href);
let captured = "";
const sdk = await mod.instantiate(undefined, {{ onStdout: (s) => {{ captured += s; }} }});

const assertEq = (a, b, label) => {{
  const ja = JSON.stringify(a, (_, v) => typeof v === "bigint" ? v.toString() + "n" : v);
  const jb = JSON.stringify(b, (_, v) => typeof v === "bigint" ? v.toString() + "n" : v);
  if (ja !== jb) throw new Error(`${{label}}: expected ${{jb}}, got ${{ja}}`);
}};

assertEq(sdk.greet("Rift"), "Hello, RIFT!", "greet");
assertEq(sdk.translate({{ x: 1.5, y: 2.0, label: "origin" }}, 10.0, -0.5), {{ x: 11.5, y: 1.5, label: "origin" }}, "translate");
assertEq(sdk.sort_and_sum([5n, -2n, 3n, 1n]), [-2n, 1n, 3n, 5n, 7n], "sort_and_sum");
assertEq(sdk.hex_prefix(new Uint8Array([0xde, 0xad, 0xbe, 0xef]), 3n), "deadbe", "hex_prefix");
assertEq(sdk.safe_div(42n, 6n), {{ ok: true, value: 7n }}, "safe_div ok");
assertEq(sdk.safe_div(42n, 0n), {{ ok: false, error: "division by zero" }}, "safe_div err");
assertEq(sdk.find_pos(["a", "b", "c"], "b"), 1n, "find_pos some");
assertEq(sdk.find_pos(["a", "b", "c"], "z"), null, "find_pos none");
assertEq(sdk.grade(-5n), -5n, "grade");
assertEq(sdk.grades([5n]), 1n, "grades");
assertEq(sdk.octet(254), 254, "octet");
assertEq(sdk.octets([254]), 254n, "octets");
for (const call of [() => sdk.octet(257), () => sdk.octets([1, -2]), () => sdk.grade(-6n), () => sdk.grades([1n, 6n])]) {{
  try {{ call(); throw new Error("invalid grade accepted"); }}
  catch (err) {{ if (!(err instanceof RangeError)) throw err; }}
}}
sdk.log_line("hello browser");
assertEq(captured, "[rift] hello browser\n", "onStdout");
console.log("ALL_JS_BINDINGS_OK");
"#,
            js_out.to_str().unwrap()
        );
        let run_node = Command::new("node")
            .args(["--input-type=module", "-e", &runner])
            .output()
            .unwrap();
        assert!(
            run_node.status.success(),
            "node --js ESM execution failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&run_node.stdout),
            String::from_utf8_lossy(&run_node.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run_node.stdout).trim(),
            "ALL_JS_BINDINGS_OK"
        );
    }
}

#[test]
fn examples_wasm_demo_builds_and_runs_in_node() {
    let dir = common::TestDir::new("examples-wasm");
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/wasm/demo.rift");
    let wasm_out = dir.join("demo.wasm");
    let js_out = dir.join("demo.mjs");
    let dts_out = dir.join("demo.d.ts");

    let build = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            "--js",
            src.to_str().unwrap(),
            "-o",
            wasm_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "examples/wasm build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(dts_out.exists());

    if Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const {{ instantiate }} = await import(pathToFileURL({:?}).href);
const mod = await instantiate();
if (mod.fib(10n) !== 55n) throw new Error("fib");
if (mod.format_greeting("Rift") !== "Hello, RIFT!") throw new Error("greet");
const s = mod.summarize([9n, -2n, 4n, 1n]);
if (!s || s.count !== 4n || s.sum !== 12n || s.min !== -2n || s.max !== 9n) throw new Error("summarize");
if (mod.summarize([]) !== null) throw new Error("summarize empty");
if (mod.bytes_hex(new Uint8Array([0xde, 0xad, 0xbe, 0xef])) !== "deadbeef") throw new Error("hex");
const p = mod.parse_total('[{{"amount":10}},{{"amount":32}}]');
if (!p.ok || p.value !== 42n) throw new Error("parse_total");
console.log("EXAMPLES_WASM_OK");
"#,
            js_out.to_str().unwrap()
        );
        let run_node = Command::new("node")
            .args(["--input-type=module", "-e", &runner])
            .output()
            .unwrap();
        assert!(
            run_node.status.success(),
            "examples/wasm node run failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run_node.stdout).trim(),
            "EXAMPLES_WASM_OK"
        );
    }
}

#[test]
fn wasm_js_marshals_maps_tagged_unions_and_wasi_builtins_in_node() {
    let dir = common::TestDir::new("build-wasm-maps-unions-wasi");
    let src = dir.join("rich_sdk.rift");
    std::fs::write(
        &src,
        r#"module rich_sdk

type Shape = union {
  Point
  Circle(F64)
  Rect(F64, F64)
}

type Expr = union {
  Lit(I64)
  Add(Expr, Expr)
}

function area(s: Shape) -> F64 {
  match s {
    Shape.Point => return 0.0
    Shape.Circle(r) => return 3.0 * r * r
    Shape.Rect(w, h) => return w * h
  }
}

function make_shape(kind: I64) -> Shape {
  if kind == 0 {
    return Shape.Point
  }
  if kind == 1 {
    return Shape.Circle(4.0)
  }
  return Shape.Rect(3.0, 5.0)
}

function eval_expr(e: Expr) -> I64 {
  match e {
    Expr.Lit(n) => return n
    Expr.Add(a, b) => return eval_expr(a) + eval_expr(b)
  }
}

function bump_scores(scores: Map<Text, I64>, delta: I64) -> Map<Text, I64> {
  var out = map_empty<Text, I64>()
  for k in map_keys<Text, I64>(scores) {
    const v = map_get_or<Text, I64>(scores, k, 0)
    out = map_set<Text, I64>(out, k, v + delta)
  }
  out = map_set<Text, I64>(out, "added", delta)
  return out
}

function get_args_csv() -> Text
effects { env }
{
  return text_join(program_args(), ",")
}

function clock_and_rand() -> Bool
effects { clock, random }
{
  const t = now_ms()
  const r = random_below(100)
  return t > 0 && r >= 0 && r < 100
}
"#,
    )
    .unwrap();

    let wasm_out = dir.join("rich_sdk.wasm");
    let js_out = dir.join("rich_sdk.mjs");
    let dts_out = dir.join("rich_sdk.d.ts");

    let build = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            "--js",
            src.to_str().unwrap(),
            "-o",
            wasm_out.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "wasm build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let dts = std::fs::read_to_string(&dts_out).unwrap();
    assert!(dts.contains("export type Shape ="), "dts:\n{dts}");
    assert!(dts.contains("| { tag: \"Point\" }"), "dts:\n{dts}");
    assert!(
        dts.contains("| { tag: \"Circle\"; value: number }"),
        "dts:\n{dts}"
    );
    assert!(
        dts.contains("| { tag: \"Rect\"; values: [number, number] }"),
        "dts:\n{dts}"
    );
    assert!(dts.contains("export type Expr ="), "dts:\n{dts}");
    assert!(
        dts.contains(
            "bump_scores\"(scores: Map<string, bigint>, delta: bigint): Map<string, bigint>"
        ),
        "dts:\n{dts}"
    );

    // Also build a WASI CLI binary with `main` using `set_exit_status`, `program_args`, `now_ms`, `random_below`.
    let cli_src = dir.join("wasi_cli.rift");
    std::fs::write(
        &cli_src,
        r#"module wasi_cli

function main() -> Unit
effects { io, clock, random, process, env }
{
  const args = program_args()
  const t = now_ms()
  const r = random_below(100)
  if t <= 0 || r < 0 || r >= 100 {
    set_exit_status(9)
    return
  }
  print("args=" + text_join(args, ","))
  set_exit_status(7)
}
"#,
    )
    .unwrap();
    let cli_wasm = dir.join("wasi_cli.wasm");
    let cli_js = dir.join("wasi_cli.mjs");
    let build_cli = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            "--js",
            cli_src.to_str().unwrap(),
            "-o",
            cli_wasm.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build_cli.status.success(),
        "wasm cli build failed: {}",
        String::from_utf8_lossy(&build_cli.stderr)
    );

    if Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const {{ instantiate }} = await import(pathToFileURL({:?}).href);
const mod = await instantiate(undefined, {{
  args: ["alpha", "beta"],
}});

if (mod.area({{ tag: "Point" }}) !== 0) throw new Error("Point area");
if (mod.area({{ tag: "Circle", value: 2 }}) !== 12) throw new Error("Circle area");
if (mod.area({{ tag: "Rect", values: [4, 5] }}) !== 20) throw new Error("Rect area");

const s0 = mod.make_shape(0n);
const s1 = mod.make_shape(1n);
const s2 = mod.make_shape(2n);
if (s0.tag !== "Point") throw new Error("make_shape 0");
if (s1.tag !== "Circle" || s1.value !== 4) throw new Error("make_shape 1");
if (s2.tag !== "Rect" || s2.values[0] !== 3 || s2.values[1] !== 5) throw new Error("make_shape 2");

const expr = {{ tag: "Add", values: [{{ tag: "Lit", value: 19n }}, {{ tag: "Add", values: [{{ tag: "Lit", value: 20n }}, {{ tag: "Lit", value: 3n }}] }}] }};
if (mod.eval_expr(expr) !== 42n) throw new Error("eval_expr");

const input = new Map([["alice", 10n], ["bob", 25n]]);
const bumped = mod.bump_scores(input, 5n);
if (!(bumped instanceof Map)) throw new Error("expected Map");
const keys = [...bumped.keys()];
if (keys.join(",") !== "alice,bob,added") throw new Error("map order: " + keys.join(","));
if (bumped.get("alice") !== 15n || bumped.get("bob") !== 30n || bumped.get("added") !== 5n) {{
  throw new Error("map values");
}}

if (mod.get_args_csv() !== "alpha,beta") throw new Error("args csv: " + mod.get_args_csv());
if (mod.clock_and_rand() !== true) throw new Error("clock_and_rand");

const cliMod = await import(pathToFileURL({:?}).href);
let stdout = "";
let exitCode = -1;
const cli = await cliMod.instantiate(undefined, {{
  args: ["hello", "wasm"],
  onStdout: (s) => {{ stdout += s; }},
  onExit: (code) => {{ exitCode = code; }},
}});
cli._start();
if (stdout !== "args=hello,wasm\n") throw new Error("stdout: " + JSON.stringify(stdout));
if (exitCode !== 7) throw new Error("exitCode: " + exitCode);
console.log("RICH_WASM_JS_OK");
"#,
            js_out.to_str().unwrap(),
            cli_js.to_str().unwrap()
        );
        let run_node = Command::new("node")
            .args(["--input-type=module", "-e", &runner])
            .output()
            .unwrap();
        assert!(
            run_node.status.success(),
            "node rich wasm js run failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run_node.stdout).trim(),
            "RICH_WASM_JS_OK"
        );
    }
}

#[test]
fn aot_c_matches_vm_on_all_array_kernels_and_f64_math() {
    let dir = common::TestDir::new("build-aot-c-arrays");
    let src = dir.join("arrays_aot.rift");
    std::fs::write(
        &src,
        r#"module arrays_aot

function fmt_opt_f64(v: Option<F64>) -> Text {
  match v {
    Some(x) => return "Some(" + text_of_f64_fixed(x, 6) + ")"
    None => return "None"
  }
}

function fmt_opt_i64(v: Option<I64>) -> Text {
  match v {
    Some(x) => return "Some(" + text_of_int(x) + ")"
    None => return "None"
  }
}

function main() -> Unit
effects { io }
{
  // Scalar f64 transcendentals & f64_of_text
  print("exp=" + text_of_f64_fixed(f64_exp(1.0), 6))
  print("log=" + text_of_f64_fixed(f64_log(f64_exp(2.5)), 6))
  print("sin=" + text_of_f64_fixed(f64_sin(0.5), 6))
  print("cos=" + text_of_f64_fixed(f64_cos(0.5), 6))
  print("tanh=" + text_of_f64_fixed(f64_tanh(0.5), 6))
  print("pow=" + text_of_f64_fixed(f64_pow(2.0, 10.0), 1))
  print("parse=" + fmt_opt_f64(f64_of_text("-3.25e1")) + "," +
    fmt_opt_f64(f64_of_text(" 1.0")) + "," +
    fmt_opt_f64(f64_of_text("1.0 ")) + "," +
    fmt_opt_f64(f64_of_text("0x1p4")) + "," +
    fmt_opt_f64(f64_of_text("")))

  // Constructors & metadata
  const z = array_zeros([2, 3])
  const full = array_full([2, 3], 2.5)
  const from_map = array_of_list(list_map<I64, F64>([1, 2, 3, 4], fn(i: I64) -> F64 {
    return f64_of_int(i) * 1.5
  }))
  const empty_arr = array_of_list([])
  const mat = array_of_rows([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]])
  const empty_mat = array_of_rows([])
  const rng = array_range(0.0, 2.0, 0.5)
  const rng_neg = array_range(5.0, 1.0, -1.5)
  const rng_empty = array_range(5.0, 1.0, 1.0)
  const lin = array_linspace(0.0, 1.0, 5)
  const lin1 = array_linspace(7.0, 9.0, 1)
  const lin0 = array_linspace(0.0, 1.0, 0)
  const eye = array_identity(3)

  print("meta=" + text_of_int(array_rank(mat)) + "," + text_of_int(array_size(mat)) + "," +
    text_of_int(array_size(empty_arr)) + "," + text_of_int(list_length<I64>(array_shape(empty_mat))))
  print("rng=" + text_of_array(rng) + "|" + text_of_array(rng_neg) + "|" + text_of_array(rng_empty))
  print("lin=" + text_of_array(lin) + "|" + text_of_array(lin1) + "|" + text_of_array(lin0))
  print("eye=" + text_of_array(eye))

  // Reshape (shared + unique), transpose, rows, indexing, COW puts, row/column/slice
  const mat_keep = mat
  const flat = array_reshape(mat, [6])
  const reshaped = array_reshape(array_of_list([1.0, 2.0, 3.0, 4.0]), [2, 2])
  const tr = array_transpose(mat_keep)
  const rs = array_rows(mat_keep)
  print("idx=" + text_of_f64_fixed(array_at1(flat, 4), 1) + "," +
    text_of_f64_fixed(array_at2(tr, 2, 1), 1) + "," +
    text_of_f64_fixed(array_get(reshaped, [1, 0]), 1) + "," +
    text_of_int(list_length<List<F64>>(rs)))

  const base1 = array_of_list([10.0, 20.0, 30.0])
  const shared1 = base1
  const updated1 = array_put1(base1, 1, 99.0)
  const unique1 = array_put1(array_of_list([1.0, 2.0]), 0, 8.0)
  const updated2 = array_put2(mat_keep, 0, 2, 77.0)
  const updatedn = array_put(reshaped, [0, 1], 42.0)
  print("cow=" + text_of_f64_fixed(array_at1(shared1, 1), 1) + "," +
    text_of_f64_fixed(array_at1(updated1, 1), 1) + "," +
    text_of_f64_fixed(array_at1(unique1, 0), 1) + "," +
    text_of_f64_fixed(array_at2(mat_keep, 0, 2), 1) + "," +
    text_of_f64_fixed(array_at2(updated2, 0, 2), 1) + "," +
    text_of_f64_fixed(array_at2(updatedn, 0, 1), 1))

  print("rc=" + text_of_array(array_row(mat_keep, 1)) + "|" +
    text_of_array(array_column(mat_keep, 1)) + "|" +
    text_of_array(array_slice(mat_keep, 1, 1, 3)))

  // Binary (including COW + NaN/-0.0 min/max), scalar, unary, map/zip/mean
  const add_res = array_add(full, mat_keep)
  const sub_res = array_sub(add_res, z)
  const mul_res = array_mul(sub_res, full)
  const div_res = array_div(mul_res, full)
  const zeros_a = array_of_list([0.0, -0.0, 2.0, 0.0 / 0.0])
  const zeros_b = array_of_list([-0.0, 0.0, 1.0, 5.0])
  const min_ab = array_min_of(zeros_a, zeros_b)
  const max_ab = array_max_of(zeros_a, zeros_b)
  print("minmax=" + text_of_array(min_ab) + "|" + text_of_array(max_ab))

  const sc = array_power(array_div_number(array_scale(array_add_number(from_map, 0.5), 2.0), 4.0), 2.0)
  const un = array_round(array_ceil(array_floor(array_abs(array_neg(array_of_list([-1.2, 2.7]))))))
  const trigs = array_tanh(array_cos(array_sin(array_log(array_exp(array_sqrt(array_of_list([1.0, 4.0])))))))
  const mapped = array_map(array_of_list([1.0, 2.0, 3.0]), fn(x: F64) -> F64 { return x * 10.0 })
  const zipped = array_zip(array_of_list([1.0, 2.0]), array_of_list([10.0, 20.0]), fn(x: F64, y: F64) -> F64 { return x + y })
  print("ops=" + text_of_array(div_res) + "|" + text_of_array(sc) + "|" + text_of_array(un) + "|" +
    text_of_f64_fixed(array_sum(trigs), 6) + "|" + text_of_array(mapped) + "|" + text_of_array(zipped) + "|" +
    fmt_opt_f64(array_mean(mapped)))

  // Reductions, argmin/argmax with NaN & empty, dot, norm, axis reductions
  const nan_arr = array_of_list([3.0, 1.0, 0.0 / 0.0, -5.0])
  print("red=" + text_of_f64_fixed(array_sum(mat_keep), 1) + "," +
    text_of_f64_fixed(array_product(mat_keep), 1) + "," +
    fmt_opt_f64(array_min(mat_keep)) + "," +
    fmt_opt_f64(array_max(mat_keep)) + "," +
    fmt_opt_f64(array_min(empty_arr)) + "," +
    fmt_opt_i64(array_argmin(mat_keep)) + "," +
    fmt_opt_i64(array_argmax(mat_keep)) + "," +
    fmt_opt_i64(array_argmin(nan_arr)) + "," +
    fmt_opt_i64(array_argmax(nan_arr)) + "," +
    fmt_opt_i64(array_argmin(empty_arr)))

  print("axis=" + text_of_array(array_sum_axis(mat_keep, 0)) + "|" +
    text_of_array(array_mean_axis(mat_keep, 1)) + "|" +
    text_of_array(array_sum_axis(array_of_list([2.0, 4.0, 6.0]), 0)))

  // Bit-exact non-FMA dot, norm, matmul (2D x 2D and 2D x 1D)
  // Using values where FMA (fmadd) differs from separate mul + add by 1 ULP.
  const fma_a = array_of_list([1.0000000000000002, -1.0000000000000004])
  const fma_b = array_of_list([1.0000000000000002, 1.0])
  const dot_val = array_dot(fma_a, fma_b)
  const norm_val = array_norm(array_of_list([3.0, 4.0]))
  const mm2 = array_matmul(mat_keep, tr)
  const mm1 = array_matmul(mat_keep, array_of_list([1.0, 2.0, 3.0]))
  const fma_m1 = array_of_rows([[1.0000000000000002, -1.0000000000000004]])
  const fma_m2 = array_of_rows([[1.0000000000000002], [1.0]])
  const fma_mm = array_matmul(fma_m1, fma_m2)
  print("la=" + text_of_f64(dot_val) + "|" + text_of_f64_fixed(norm_val, 4) + "|" +
    text_of_array(mm2) + "|" + text_of_array(mm1) + "|" + text_of_f64(array_at2(fma_mm, 0, 0)))

  // Equal, close, to_list
  const eq1 = array_equal(mm1, array_of_list([14.0, 32.0]))
  const eq2 = array_equal(nan_arr, nan_arr)
  const cl1 = array_close(array_of_list([1.0, 2.0]), array_of_list([1.0001, 1.9999]), 0.001)
  const cl2 = array_close(array_of_list([1.0, 2.0]), array_of_list([1.1, 2.0]), 0.001)
  print("cmp=" + (if eq1 { "T" } else { "F" }) +
    (if eq2 { "T" } else { "F" }) +
    (if cl1 { "T" } else { "F" }) +
    (if cl2 { "T" } else { "F" }) + "," +
    text_of_int(list_length<F64>(array_to_list(mm2))))
}
"#,
    )
    .unwrap();

    let out_bin = dir.join("arrays_aot_bin");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c arrays build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run_aot = Command::new(&out_bin).output().unwrap();
    assert!(
        run_aot.status.success(),
        "aot-c arrays binary failed: {}",
        String::from_utf8_lossy(&run_aot.stderr)
    );
    let aot_out = String::from_utf8(run_aot.stdout).unwrap();

    let run_vm = Command::new(rift_bin())
        .args(["run", src.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        run_vm.status.success(),
        "vm arrays run failed: {}",
        String::from_utf8_lossy(&run_vm.stderr)
    );
    let vm_out = String::from_utf8(run_vm.stdout).unwrap();

    assert_eq!(aot_out, vm_out);
}

#[test]
fn aot_c_array_error_traps_exit_nonzero() {
    let dir = common::TestDir::new("build-aot-c-arrays-trap");
    let src = dir.join("trap.rift");
    std::fs::write(
        &src,
        r#"module trap

function main() -> Unit
effects { io }
{
  const a = array_zeros([2, 3])
  const b = array_zeros([3, 2])
  const c = array_add(a, b)
  print(text_of_array(c))
}
"#,
    )
    .unwrap();

    let out_bin = dir.join("trap_bin");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run_aot = Command::new(&out_bin).output().unwrap();
    assert!(!run_aot.status.success(), "expected shape mismatch trap");
    let stderr = String::from_utf8_lossy(&run_aot.stderr);
    assert!(stderr.contains("shapes do not match"), "stderr: {stderr}");
}

#[test]
fn aot_c_array_expressions_run_in_one_loop_and_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "array_expressions",
        r#"module array_expressions

function show(a: Array) -> Unit
effects { io }
{
  print(text_join(list_map<F64, Text>(array_to_list(a), text_of_f64), " "))
}

/// The caller keeps `x` and `y`, so the result needs an array of its own.
function mix(x: Array, y: Array, k: F64) -> Array {
  return array_sub(array_scale(x, k), array_mul(y, array_add_number(x, 1.0)))
}

/// The last read of `b` is inside the expression, and `x` is read twice.
function given_up(x: Array) -> Array {
  const b = array_neg(array_abs(x))
  const product = array_mul(array_scale(x, 0.5), b)
  return array_max_of(array_add(product, x), array_min_of(array_sqrt(array_abs(x)), x))
}

function length(x: Array, y: Array) -> F64 {
  const d = array_sub(x, y)
  return f64_sqrt(array_sum(array_mul(array_scale(d, 1.0), d)))
}

/// The print stays before the operations that follow it.
function told(x: Array) -> Array
effects { io }
{
  const twice = array_scale(x, 2.0)
  print("told")
  return array_add_number(array_power(twice, 2.0), 0.5)
}

function main() -> Unit
effects { io }
{
  const x = array_linspace(-1.5, 3.0, 7)
  var y = array_linspace(0.1, 0.9, 7)
  const kept = y
  for i in list_range(0, 5) {
    y = array_add(y, array_scale(x, 0.25))
    if i == 2 { show(y) }
  }
  show(y)
  show(kept)
  show(mix(x, y, 0.3))
  show(given_up(x))
  show(told(x))
  print(text_of_f64(length(x, y)) + " " + text_of_f64(array_product(array_div_number(array_exp(x), 2.0))))
  show(array_add(array_neg(array_zeros([0])), array_zeros([0])))
  show(x)
}
"#,
    );
    let expressions = code.matches("RiftArrayLeaf _leaf[]").count();
    assert_eq!(expressions, 6, "every expression of two or more parts");
}

#[test]
fn aot_c_powers_match_bytecode_for_the_exponents_that_a_c_compiler_rewrites() {
    compare_aot_with_bytecode(
        "powers",
        r#"module powers

function main() -> Unit
effects { io }
{
  for i in list_range(0, 4000) {
    const x = 0.1 + f64_of_int(i) * 0.00685
    const powers = [f64_pow(x, 2.0), f64_pow(x, 0.5), f64_pow(x, -1.0), f64_pow(2.0, x), f64_pow(10.0, x)]
    print(text_join(list_map<F64, Text>(powers, text_of_f64), " "))
  }
  print(text_of_array(array_power(array_linspace(0.1, 27.5, 400), 2.0)))
}
"#,
    );
}

#[test]
fn aot_c_an_array_expression_stops_at_shapes_that_do_not_match_after_the_prints_before_it() {
    let dir = common::TestDir::new("build-aot-c-expression-trap");
    let src = dir.join("trap.rift");
    std::fs::write(
        &src,
        r#"module trap

function main() -> Unit
effects { io }
{
  const a = array_linspace(0.0, 1.0, 4)
  const b = array_linspace(0.0, 1.0, 5)
  print("before")
  print(text_of_f64(array_sum(array_mul(array_scale(a, 2.0), b))))
  print("after")
}
"#,
    )
    .unwrap();
    let exe = dir.join("trap");
    let build = Command::new(rift_bin())
        .args(["build", "--aot-c"])
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = common::bounded("run the program", || Command::new(&exe).output().unwrap());
    assert!(!run.status.success());
    assert_eq!(String::from_utf8_lossy(&run.stdout), "before\n");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("shapes do not match"), "stderr: {stderr}");
}

/// Characters at each end of each length in UTF-8, at every distance from the end of a text,
/// patterns that repeat closely and far apart, and more matches than the C stack keeps.
#[test]
fn aot_c_replaces_searches_and_decodes_text_as_bytecode_does() {
    compare_aot_with_bytecode(
        "decoded",
        r#"module decoded

function told(text: Text, from: Text, to: Text) -> Text {
  const out = text_replace(text, from, to)
  var hash = 7
  var count = 0
  for c in text_codes(out) {
    hash = (hash * 31 + c) % 1000000007
    count = count + 1
  }
  const at = match text_find(text, from) { Some(i) => i None => -1 }
  return f"{count} {hash} {at} {list_length(text_split(text, from))} {list_length(text_codes(out))}"
}

function repeated(text: Text, n: I64) -> Text {
  return text_join(list_map<I64, Text>(list_range(0, n), fn(_: I64) -> Text { return text }), "")
}

function main() -> Unit
effects { io }
{
  const ends = text_of_codes([1, 127, 128, 2047, 2048, 4095, 4096, 53247, 53248, 55295, 57344, 65533, 65535, 65536, 262144, 1114111])
  for i in list_range(0, 17) {
    const text = text_slice(ends, 0, i) + "東京"
    print(told(text, "東", "x") + " " + told(text, "京", "東京駅"))
  }
  for n in [1, 3, 63, 64, 65, 300] {
    print(told(repeated("東京 a", n), "東京", "東京駅") + " " + told(repeated("東京 a", n), "京 a東", ""))
    print(told(repeated("aab", n), "aab", "b") + " " + told(repeated("a", n), "aa", "bcd"))
  }
  for gap in list_range(0, 200) {
    const text = repeated("ab", gap) + "needle;" + repeated("-dle", gap) + "needle"
    print(told(text, "needle", "é") + " " + told(text, "needle;", "") + " " + told(text, "needles", ""))
  }
}
"#,
    );
}

#[test]
fn aot_c_matches_vm_on_cli_stdlib_text_bytes_lists_and_fs() {
    let dir = common::TestDir::new("build-aot-c-cli-stdlib");
    let src = dir.join("cli_stdlib.rift");
    std::fs::write(
        &src,
        r#"module cli_stdlib

function opt_i(v: Option<I64>) -> Text {
  match v {
    Some(x) => return text_of_int(x)
    None => return "None"
  }
}

function opt_t(v: Option<Text>) -> Text {
  match v {
    Some(x) => return x
    None => return "None"
  }
}

function main() -> Result<Unit, Text>
effects { io, env, fs, clock, random }
{
  // Checked ints & narrow conversions
  const max_i64 = 9223372036854775807
  print("chk=" + opt_i(int_add_checked(max_i64, 1)) + "," +
    opt_i(int_sub_checked(10, 3)) + "," +
    opt_i(int_mul_checked(max_i64, 2)) + "," +
    opt_i(int_div_checked(20, 0)) + "," +
    opt_i(int_rem_checked(20, 6)))
  const narrow = (match u8_of_int(255) { Some(_) => "T" None => "F" }) +
    (match u8_of_int(256) { Some(_) => "T" None => "F" }) +
    (match i32_of_int(-1) { Some(_) => "T" None => "F" }) +
    (match u32_of_int(-1) { Some(_) => "T" None => "F" }) +
    (match u64_of_int(7) { Some(_) => "T" None => "F" }) +
    (match int_of_u64(u64_bits(-1)) { Some(_) => "T" None => "F" })
  print("narrow=" + narrow)

  // Text ops
  print("txt=" + opt_i(int_of_text("+42")) + "," +
    opt_i(int_of_text("-9223372036854775808")) + "," +
    opt_i(int_of_text(" 42")) + "," +
    opt_i(text_find("héllo world", "world")) + "," +
    opt_i(text_find_last("éababa", "aba")) + "," +
    opt_i(text_find_last("é🍎", "")) + "," +
    opt_i(text_find_last("", "")) + "," +
    opt_i(text_find_last("a", "b")) + "," +
    opt_i(text_find_last("a", "abc")) + "," +
    opt_i(text_find_from("ababa", "ba", 2)) + "," +
    text_replace("a-b-c", "-", "::") + "," +
    text_trim_set("..héllo!!", ".!") + "," +
    (if text_equal_ignore_ascii_case("Content-Type", "content-type") { "T" } else { "F" }))
  const scalars = [0, 65, 127, 128, 2047, 2048, 55295, 57344, 65535, 65536, 1114111]
  const ascii = list_range(0, 128)
  if text_codes(text_of_codes(scalars)) != scalars ||
     text_codes(text_of_codes(ascii)) != ascii ||
     text_of_codes(text_codes("")) != "" ||
     text_codes("abc") != [97, 98, 99] {
    return Err("Unicode scalar round trip failed")
  }
  const cs = text_chars("aé😀")
  const codes = text_codes("aé😀")
  print("utf8=" + text_join(cs, "|") + "," + text_of_codes(codes) + "," +
    text_of_bytes_lossy(bytes_of_list([u8_wrap(65), u8_wrap(255), u8_wrap(66)])) + "," +
    opt_t(text_of_bytes(bytes_of_text("ok"))) + "," +
    opt_t(text_of_bytes(bytes_of_list([u8_wrap(255)]))))

  // Bytes & percent encoding
  const b0 = bytes_concat(bytes_of_text("  Hi "), bytes_of_text("World\t"))
  const b1 = bytes_set(bytes_lower_ascii(bytes_trim(b0)), 0, u8_wrap(72))
  const b2 = bytes_upper_ascii(bytes_trim_set(bytes_of_text("__abc__"), bytes_of_text("_")))
  const parts = bytes_split(bytes_of_text("x,,y"), bytes_of_text(","))
  const hex_ok = match bytes_of_hex("4869") { Some(b) => text_of_bytes_lossy(b) None => "bad" }
  const hex_bad = match bytes_of_hex("zz") { Some(_) => "ok" None => "bad" }
  const enc = percent_encode(bytes_of_text("a b/c~1"))
  const dec = match percent_decode(bytes_of_text(enc)) { Some(b) => text_of_bytes_lossy(b) None => "bad" }
  print("bytes=" + text_of_bytes_lossy(b1) + "," + text_of_bytes_lossy(b2) + "," +
    text_of_int(list_length<Bytes>(parts)) + "," +
    opt_i(bytes_find(b1, bytes_of_text("wor"), 0)) + "," +
    opt_i(bytes_find_byte(b1, u8_wrap(100), 0)) + "," +
    (if bytes_starts_with(b1, bytes_of_text("Hi")) && bytes_ends_with(b1, bytes_of_text("world")) && bytes_equal_ignore_ascii_case(b1, bytes_of_text("HI WORLD")) { "T" } else { "F" }) + "," +
    opt_i(int_of_bytes(bytes_of_text("-123"))) + "," +
    opt_i(int_of_bytes(bytes_of_text("+123"))) + "," +
    hex_ok + "," + hex_bad + "," + enc + "," + dec + "," +
    text_of_int(list_length<U8>(list_of_bytes(b2))))

  // Lists
  var xs = [10, 20, 30]
  xs = list_insert<I64>(xs, 1, 15)
  xs = list_remove<I64>(xs, 2)
  const words = ["cherry", "fig", "apple", "date"]
  const keys = list_map<Text, I64>(words, fn(w: Text) -> I64 { return text_length(w) })
  const sorted = list_sort_by_keys<Text, I64>(words, keys)
  print("list=" + opt_i(list_index_of<I64>(xs, 15)) + "," +
    opt_i(list_index_of<I64>(xs, 20)) + "," +
    text_join(sorted, ","))

  // IO / Env / Clock / Random / FS
  const line = opt_t(read_line())
  const envv = opt_t(env_get("RIFT_AOT_TEST_VAR"))
  const t0 = now_ms()
  sleep_ms(1)
  const t1 = now_ms()
  const r = random_below(100)
  const clock_rand_ok = t0 > 1000000000000 && t1 >= t0 && r >= 0 && r < 100

  const args = program_args()
  const work = args[0]
  const sub = work + "/nested/dir"
  const _ = dir_create(sub)?
  const f1 = sub + "/a.txt"
  const f2 = sub + "/b.bin"
  const _ = file_write(f1, "hello")?
  const _ = file_append(f1, "-rift")?
  const content = file_read(f1)?
  const _ = file_write_bytes(f2, bytes_of_text("xy"))?
  const _ = file_append_bytes(f2, bytes_of_text("z"))?
  const raw = file_read_bytes(f2)?
  const names = dir_list(sub)?
  const ex_before = file_exists(f1)
  const _ = file_remove(f1)?
  const ex_after = file_exists(f1)
  print("sys=" + line + "," + envv + "," + (if clock_rand_ok { "T" } else { "F" }) + "," +
    content + "," + text_of_bytes_lossy(raw) + "," + text_join(names, "|") + "," +
    (if ex_before && !ex_after { "T" } else { "F" }))

  set_exit_status(7)
  return Ok(())
}
"#,
    )
    .unwrap();

    let out_bin = dir.join("cli_stdlib_bin");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            out_bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "aot-c cli_stdlib build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let aot_work = dir.join("aot_work");
    let vm_work = dir.join("vm_work");
    let run_one = |cmd: &mut Command| -> (i32, String) {
        use std::io::Write as _;
        let mut child = cmd
            .env("RIFT_AOT_TEST_VAR", "hello-env")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"stdin-line\r\n")
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "",
            "unexpected stderr"
        );
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8(out.stdout).unwrap(),
        )
    };

    let (aot_code, aot_out) = run_one(Command::new(&out_bin).arg(aot_work.to_str().unwrap()));
    let (vm_code, vm_out) = run_one(Command::new(rift_bin()).args([
        "run",
        src.to_str().unwrap(),
        "--",
        vm_work.to_str().unwrap(),
    ]));

    assert_eq!(aot_code, 7);
    assert_eq!(vm_code, 7);
    assert_eq!(aot_out, vm_out);
}

#[test]
fn wasm_and_js_match_vm_on_all_array_kernels_and_f64_math() {
    let dir = common::TestDir::new("build-wasm-arrays");
    let src = dir.join("arrays_wasm.rift");
    std::fs::write(
        &src,
        r#"module arrays_wasm

function fmt_opt_f64(v: Option<F64>) -> Text {
  match v {
    Some(x) => return "Some(" + text_of_f64_fixed(x, 6) + ")"
    None => return "None"
  }
}

function fmt_opt_i64(v: Option<I64>) -> Text {
  match v {
    Some(x) => return "Some(" + text_of_int(x) + ")"
    None => return "None"
  }
}

function main() -> Unit
effects { io }
{
  // Scalar f64 transcendentals & f64_of_text (pure Wasm, zero math host imports)
  print("exp=" + text_of_f64_fixed(f64_exp(1.0), 6))
  print("log=" + text_of_f64_fixed(f64_log(f64_exp(2.5)), 6))
  print("sin=" + text_of_f64_fixed(f64_sin(0.5), 6))
  print("cos=" + text_of_f64_fixed(f64_cos(0.5), 6))
  print("tanh=" + text_of_f64_fixed(f64_tanh(0.5), 6))
  print("pow=" + text_of_f64_fixed(f64_pow(2.0, 10.0), 1))
  print("parse=" + fmt_opt_f64(f64_of_text("-3.25e1")) + "," +
    fmt_opt_f64(f64_of_text(" 1.0")) + "," +
    fmt_opt_f64(f64_of_text("1.0 ")) + "," +
    fmt_opt_f64(f64_of_text("")))

  // Constructors & metadata
  const z = array_zeros([2, 3])
  const full = array_full([2, 3], 2.5)
  const from_map = array_of_list(list_map<I64, F64>([1, 2, 3, 4], fn(i: I64) -> F64 {
    return f64_of_int(i) * 1.5
  }))
  const empty_arr = array_of_list([])
  const mat = array_of_rows([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]])
  const empty_mat = array_of_rows([])
  const rng = array_range(0.0, 2.0, 0.5)
  const rng_neg = array_range(5.0, 1.0, -1.5)
  const rng_empty = array_range(5.0, 1.0, 1.0)
  const lin = array_linspace(0.0, 1.0, 5)
  const lin1 = array_linspace(7.0, 9.0, 1)
  const lin0 = array_linspace(0.0, 1.0, 0)
  const eye = array_identity(3)

  print("meta=" + text_of_int(array_rank(mat)) + "," + text_of_int(array_size(mat)) + "," +
    text_of_int(array_size(empty_arr)) + "," + text_of_int(list_length<I64>(array_shape(empty_mat))))
  print("rng=" + text_of_array(rng) + "|" + text_of_array(rng_neg) + "|" + text_of_array(rng_empty))
  print("lin=" + text_of_array(lin) + "|" + text_of_array(lin1) + "|" + text_of_array(lin0))
  print("eye=" + text_of_array(eye))

  // Reshape (shared + unique), transpose, rows, indexing, COW puts, row/column/slice
  const mat_keep = mat
  const flat = array_reshape(mat, [6])
  const reshaped = array_reshape(array_of_list([1.0, 2.0, 3.0, 4.0]), [2, 2])
  const tr = array_transpose(mat_keep)
  const rs = array_rows(mat_keep)
  print("idx=" + text_of_f64_fixed(array_at1(flat, 4), 1) + "," +
    text_of_f64_fixed(array_at2(tr, 2, 1), 1) + "," +
    text_of_f64_fixed(array_get(reshaped, [1, 0]), 1) + "," +
    text_of_int(list_length<List<F64>>(rs)))

  const base1 = array_of_list([10.0, 20.0, 30.0])
  const shared1 = base1
  const updated1 = array_put1(base1, 1, 99.0)
  const unique1 = array_put1(array_of_list([1.0, 2.0]), 0, 8.0)
  const updated2 = array_put2(mat_keep, 0, 2, 77.0)
  const updatedn = array_put(reshaped, [0, 1], 42.0)
  print("cow=" + text_of_f64_fixed(array_at1(shared1, 1), 1) + "," +
    text_of_f64_fixed(array_at1(updated1, 1), 1) + "," +
    text_of_f64_fixed(array_at1(unique1, 0), 1) + "," +
    text_of_f64_fixed(array_at2(mat_keep, 0, 2), 1) + "," +
    text_of_f64_fixed(array_at2(updated2, 0, 2), 1) + "," +
    text_of_f64_fixed(array_at2(updatedn, 0, 1), 1))

  print("rc=" + text_of_array(array_row(mat_keep, 1)) + "|" +
    text_of_array(array_column(mat_keep, 1)) + "|" +
    text_of_array(array_slice(mat_keep, 1, 1, 3)))

  // Binary, scalar, unary, map/zip/mean
  const add_res = array_add(full, mat_keep)
  const sub_res = array_sub(add_res, z)
  const mul_res = array_mul(sub_res, full)
  const div_res = array_div(mul_res, full)
  const zeros_a = array_of_list([0.0, -0.0, 2.0, 0.0 / 0.0])
  const zeros_b = array_of_list([-0.0, 0.0, 1.0, 5.0])
  const min_ab = array_min_of(zeros_a, zeros_b)
  const max_ab = array_max_of(zeros_a, zeros_b)
  print("minmax=" + text_of_array(min_ab) + "|" + text_of_array(max_ab))

  const sc = array_power(array_div_number(array_scale(array_add_number(from_map, 0.5), 2.0), 4.0), 2.0)
  const un = array_round(array_ceil(array_floor(array_abs(array_neg(array_of_list([-1.2, 2.7]))))))
  const trigs = array_tanh(array_cos(array_sin(array_log(array_exp(array_sqrt(array_of_list([1.0, 4.0])))))))
  const mapped = array_map(array_of_list([1.0, 2.0, 3.0]), fn(x: F64) -> F64 { return x * 10.0 })
  const zipped = array_zip(array_of_list([1.0, 2.0]), array_of_list([10.0, 20.0]), fn(x: F64, y: F64) -> F64 { return x + y })
  print("ops=" + text_of_array(div_res) + "|" + text_of_array(sc) + "|" + text_of_array(un) + "|" +
    text_of_f64_fixed(array_sum(trigs), 6) + "|" + text_of_array(mapped) + "|" + text_of_array(zipped) + "|" +
    fmt_opt_f64(array_mean(mapped)))

  // Reductions, argmin/argmax, dot, norm, axis reductions, matmul, equal/close
  const nan_arr = array_of_list([3.0, 1.0, 0.0 / 0.0, -5.0])
  print("red=" + text_of_f64_fixed(array_sum(mat_keep), 1) + "," +
    text_of_f64_fixed(array_product(mat_keep), 1) + "," +
    fmt_opt_f64(array_min(mat_keep)) + "," +
    fmt_opt_f64(array_max(mat_keep)) + "," +
    fmt_opt_f64(array_min(empty_arr)) + "," +
    fmt_opt_i64(array_argmin(mat_keep)) + "," +
    fmt_opt_i64(array_argmax(mat_keep)) + "," +
    fmt_opt_i64(array_argmin(nan_arr)) + "," +
    fmt_opt_i64(array_argmax(nan_arr)) + "," +
    fmt_opt_i64(array_argmin(empty_arr)))

  print("axis=" + text_of_array(array_sum_axis(mat_keep, 0)) + "|" +
    text_of_array(array_mean_axis(mat_keep, 1)) + "|" +
    text_of_array(array_sum_axis(array_of_list([2.0, 4.0, 6.0]), 0)))

  const fma_a = array_of_list([1.0000000000000002, -1.0000000000000004])
  const fma_b = array_of_list([1.0000000000000002, 1.0])
  const dot_val = array_dot(fma_a, fma_b)
  const norm_val = array_norm(array_of_list([3.0, 4.0]))
  const mm2 = array_matmul(mat_keep, tr)
  const mm1 = array_matmul(mat_keep, array_of_list([1.0, 2.0, 3.0]))
  print("la=" + text_of_f64(dot_val) + "|" + text_of_f64_fixed(norm_val, 4) + "|" +
    text_of_array(mm2) + "|" + text_of_array(mm1))

  const eq1 = array_equal(mm1, array_of_list([14.0, 32.0]))
  const eq2 = array_equal(nan_arr, nan_arr)
  const cl1 = array_close(array_of_list([1.0, 2.0]), array_of_list([1.0001, 1.9999]), 0.001)
  const cl2 = array_close(array_of_list([1.0, 2.0]), array_of_list([1.1, 2.0]), 0.001)
  print("cmp=" + (if eq1 { "T" } else { "F" }) +
    (if eq2 { "T" } else { "F" }) +
    (if cl1 { "T" } else { "F" }) +
    (if cl2 { "T" } else { "F" }) + "," +
    text_of_int(list_length<F64>(array_to_list(mm2))))
}
"#,
    )
    .unwrap();

    let out_wasm = dir.join("arrays_wasm.wasm");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            "--js",
            src.to_str().unwrap(),
            "-o",
            out_wasm.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "wasm arrays build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run_vm = Command::new(rift_bin())
        .args(["run", src.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        run_vm.status.success(),
        "vm arrays run failed: {}",
        String::from_utf8_lossy(&run_vm.stderr)
    );
    let vm_out = String::from_utf8(run_vm.stdout).unwrap();

    if Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let js_out = out_wasm.with_extension("mjs");
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const {{ instantiate }} = await import(pathToFileURL({:?}).href);
let stdout = "";
const mod = await instantiate(undefined, {{
  onStdout: (s) => {{ stdout += s; }},
}});
mod._start();
process.stdout.write(stdout);
"#,
            js_out.to_str().unwrap()
        );
        let run_node = Command::new("node")
            .args(["--input-type=module", "-e", &runner])
            .output()
            .unwrap();
        assert!(
            run_node.status.success(),
            "node wasm arrays run failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        let wasm_out = String::from_utf8(run_node.stdout).unwrap();
        assert_eq!(wasm_out, vm_out);
    }
}

#[test]
fn wasm_supports_spawn_wait_and_bytes_set_in_node() {
    let dir = common::TestDir::new("wasm-spawn-wait");
    let src = dir.join("spawn_wait.rift");
    std::fs::write(
        &src,
        r#"module spawn_wait

function fib(n: I64) -> I64 {
  if n <= 1 { return n }
  return fib(n - 1) + fib(n - 2)
}

function scale_f64(x: F64, k: F64) -> F64 {
  return x * k + 0.5
}

function make_banner(prefix: Text, n: I64) -> Bytes {
  var b = bytes_of_text(prefix)
  b = bytes_push(b, u8_wrap(65 + n))
  return b
}

function is_even(n: I64) -> Bool {
  return n % 2 == 0
}

function noop(x: I64) -> Unit {
  const _y = x + 1
  return
}

function say(msg: Text) -> Unit effects { io } {
  print("say:" + msg)
}

function measure_bytes(b: Bytes) -> I64 {
  return bytes_length(b)
}

function divide_by(n: I64) -> I64 {
  return 100 / n
}

function await_generic<T>(t: Task<T>) -> T {
  return wait<T>(t)
}

function main() -> Unit effects { io } {
  const _t_bg = spawn say("C")
  const t_i = spawn fib(10)
  const t_f = spawn scale_f64(3.0, 2.5)
  const t_b = spawn make_banner("hi:", 2)
  const t_bool = spawn is_even(42)
  const t_unit = spawn noop(7)

  print("before-wait")
  const v_i1 = wait<I64>(t_i)
  const v_i2 = await_generic<I64>(t_i)
  const v_f = wait<F64>(t_f)
  const v_b1 = wait<Bytes>(t_b)
  const v_b2 = wait<Bytes>(t_b)
  const v_b3 = bytes_set(v_b2, 0, u8_wrap(72))
  const t_len = spawn measure_bytes(v_b3)
  const blen = wait<I64>(t_len)
  const v_b4 = bytes_set(v_b3, 1, u8_wrap(73))
  const v_bool = wait<Bool>(t_bool)
  wait<Unit>(t_unit)

  print("i=" + text_of_int(v_i1) + "," + text_of_int(v_i2))
  print("f=" + text_of_f64_fixed(v_f, 1))
  print("b=" + hex_of_bytes(v_b1) + "|" + hex_of_bytes(v_b4) + "|" + text_of_int(blen))
  print("bool=" + (if v_bool { "true" } else { "false" }))
}

function deferred_trap() -> I64 effects { io } {
  const t = spawn divide_by(0)
  print("before-trap")
  return wait<I64>(t)
}
"#,
    )
    .unwrap();

    let out_wasm = dir.join("spawn_wait.wasm");
    let build = common::bounded("rift build --wasm spawn_wait", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--wasm",
                "--js",
                src.to_str().unwrap(),
                "-o",
                out_wasm.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "wasm spawn/wait build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let run_vm = common::bounded("rift run spawn_wait", || {
        Command::new(rift_bin())
            .args(["run", "--tasks", "1", src.to_str().unwrap()])
            .output()
            .unwrap()
    });
    assert!(
        run_vm.status.success(),
        "vm spawn/wait run failed: {}",
        String::from_utf8_lossy(&run_vm.stderr)
    );
    let vm_out = String::from_utf8(run_vm.stdout).unwrap();

    if common::bounded("node --version", || {
        Command::new("node").arg("--version").output()
    })
    .is_ok_and(|o| o.status.success())
    {
        let js_out = out_wasm.with_extension("mjs");
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const {{ instantiate }} = await import(pathToFileURL({:?}).href);
let stdout = "";
const mod = await instantiate(undefined, {{
  onStdout: (s) => {{ stdout += s; }},
}});
mod._start();
process.stdout.write(stdout);
"#,
            js_out.to_str().unwrap()
        );
        let run_node = common::bounded("node wasm spawn_wait", || {
            Command::new("node")
                .args(["--input-type=module", "-e", &runner])
                .output()
                .unwrap()
        });
        assert!(
            run_node.status.success(),
            "node wasm spawn/wait run failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        let wasm_out = String::from_utf8(run_node.stdout).unwrap();
        assert_eq!(wasm_out, vm_out);

        // Verify a failing spawned task does not trap until `wait` is called.
        let trap_wasm = dir.join("deferred_trap.wasm");
        let build_trap = common::bounded("rift build --wasm deferred_trap", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--wasm",
                    "--js",
                    "--entry",
                    "spawn_wait.deferred_trap",
                    src.to_str().unwrap(),
                    "-o",
                    trap_wasm.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(
            build_trap.status.success(),
            "wasm deferred_trap build failed: {}",
            String::from_utf8_lossy(&build_trap.stderr)
        );
        let trap_js = trap_wasm.with_extension("mjs");
        let trap_runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const {{ instantiate }} = await import(pathToFileURL({:?}).href);
let stdout = "";
const mod = await instantiate(undefined, {{
  onStdout: (s) => {{ stdout += s; }},
}});
let trapped = false;
try {{
  mod.deferred_trap();
}} catch (_) {{
  trapped = true;
}}
if (!trapped) throw new Error("expected wait on failing task to trap");
if (stdout !== "before-trap\n") throw new Error("expected print before wait trap, got: " + JSON.stringify(stdout));
"#,
            trap_js.to_str().unwrap()
        );
        let run_trap = common::bounded("node wasm deferred task trap", || {
            Command::new("node")
                .args(["--input-type=module", "-e", &trap_runner])
                .output()
                .unwrap()
        });
        assert!(
            run_trap.status.success(),
            "deferred task trap check failed: {}",
            String::from_utf8_lossy(&run_trap.stderr)
        );
    }
}

#[test]
fn wasm_compiles_and_runs_rift_3d_and_rift_vision_in_node() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = common::TestDir::new("wasm-3d-vision");

    let cad_wasm = dir.join("rift3d.wasm");
    let build_cad = common::bounded("rift build --wasm rift-3d", || {
        Command::new(rift_bin())
            .args([
                "build",
                manifest_dir.join("packages/rift-3d").to_str().unwrap(),
                "--entry",
                "demo.main",
                "--wasm",
                "--js",
                "-o",
                cad_wasm.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build_cad.status.success(),
        "rift-3d wasm build failed: {}",
        String::from_utf8_lossy(&build_cad.stderr)
    );

    let vis_wasm = dir.join("rift_vision.wasm");
    let build_vis = common::bounded("rift build --wasm rift-vision", || {
        Command::new(rift_bin())
            .args([
                "build",
                manifest_dir.join("packages/rift-vision").to_str().unwrap(),
                "--entry",
                "demo.main",
                "--wasm",
                "--js",
                "-o",
                vis_wasm.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build_vis.status.success(),
        "rift-vision wasm build failed: {}",
        String::from_utf8_lossy(&build_vis.stderr)
    );

    if common::bounded("node --version", || {
        Command::new("node").arg("--version").output()
    })
    .is_ok_and(|o| o.status.success())
    {
        let cad_js = cad_wasm.with_extension("mjs");
        let vis_js = vis_wasm.with_extension("mjs");
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const cad = await (await import(pathToFileURL({:?}).href)).instantiate();
const flange = cad.mounting_flange(1.0, 0.32, 0.22, 6n);
const png = cad.render_hero_png(flange, 64n, 48n);
if (!(png instanceof Uint8Array) || png.length < 100 || png[0] !== 137 || png[1] !== 80 || png[2] !== 78 || png[3] !== 71) {{
  throw new Error("bad rift-3d PNG output: " + png?.length);
}}

const vis = await (await import(pathToFileURL({:?}).href)).instantiate();
const scene = vis.make_synthetic_scene(120n, 90n, 22.0);
const edges = vis.canny_edges(scene, 0.08, 0.18);
const ang = vis.dominant_manhattan_angle(scene);
if (!Number.isFinite(ang) || Math.abs(ang - 22.0) > 2.5) {{
  throw new Error("bad rift-vision angle: " + ang);
}}
const thresh = vis.otsu_threshold(scene);
const mask = vis.erode_3x3(vis.dilate_3x3(vis.threshold_binary(scene, thresh)));
const blobs = vis.connected_components(mask, 20n);
if (blobs.length < 2) {{
  throw new Error("expected >=2 blobs, got " + blobs.length);
}}
const ann = vis.draw_rect(vis.gray_to_rgb(scene), 2n, 2n, 20n, 20n, 52n, 211n, 153n);
const vpng = vis.encode_png(ann);
if (!(vpng instanceof Uint8Array) || vpng.length < 100 || vpng[0] !== 137 || vpng[1] !== 80) {{
  throw new Error("bad rift-vision PNG output");
}}
console.log("OK", png.length, ang.toFixed(2), blobs.length, vpng.length);
"#,
            cad_js.to_str().unwrap(),
            vis_js.to_str().unwrap()
        );
        let run_node = common::bounded("node rift-3d/rift-vision wasm", || {
            Command::new("node")
                .args(["--input-type=module", "-e", &runner])
                .output()
                .unwrap()
        });
        assert!(
            run_node.status.success(),
            "node rift-3d/rift-vision wasm check failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
    }
}

#[test]
fn wasm_js_snapshots_same_memory_bytes_before_growth() {
    let dir = common::TestDir::new("build-wasm-snapshot-bytes");
    let src = dir.join("snap.rift");
    std::fs::write(
        &src,
        r#"module snap

type BufRec = record {
  w: I64
  h: I64
  data: Bytes
}

function echo_bytes(b: Bytes) -> Bytes {
  return b
}

function sum_rec(r: BufRec) -> I64 {
  return r.w + r.h + bytes_length(r.data) + int_of_u8(r.data[0])
}

function collide(_b0: Bytes, raw: I64) -> I64 {
  return bytes_length(_b0) + raw
}

function collide_renamed(raw: I64, _raw_0: I64) -> I64 {
  return raw * 10 + _raw_0
}

function total_bytes_len(xs: List<Bytes>) -> I64 {
  var total = 0
  for b in xs {
    total = total + bytes_length(b)
  }
  return total
}

function main() -> I64 {
  const b = bytes_of_text("abc")
  return bytes_length(echo_bytes(b)) + sum_rec(BufRec { w: 1, h: 2, data: b }) + collide(b, 5) + collide_renamed(3, 4) + total_bytes_len([b])
}
"#,
    )
    .unwrap();
    let wasm_out = dir.join("snap.wasm");
    let js_out = dir.join("snap.mjs");
    let build = common::bounded("rift build --wasm --js snap", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--wasm",
                "--js",
                src.to_str().unwrap(),
                "-o",
                wasm_out.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "snap wasm build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    if common::bounded("node --version", || {
        Command::new("node").arg("--version").output()
    })
    .is_ok_and(|o| o.status.success())
    {
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const sdk = await (await import(pathToFileURL({:?}).href)).instantiate();
// Create a view spanning the entire Wasm memory buffer so allocating a copy forces memory.grow.
const fullView = new Uint8Array(sdk.memory.buffer);
const origLen = fullView.length;
fullView[origLen - 1] = 0x5a;
const echoed = sdk.echo_bytes(fullView);
if (echoed.length !== origLen || echoed[origLen - 1] !== 0x5a) {{
  throw new Error("direct same-memory Bytes corrupted across memory.grow: got len=" + echoed.length);
}}
// Pass a same-memory view inside a record whose earlier fields allocate (__rift_box_i64).
const view2 = new Uint8Array(sdk.memory.buffer);
const origLen2 = view2.length;
view2[0] = 42;
const expected = 3n + 4n + BigInt(origLen2) + 42n;
const got = sdk.sum_rec({{ w: 3n, h: 4n, data: view2 }});
if (got !== expected) {{
  throw new Error("record same-memory Bytes corrupted: expected " + expected + ", got " + got);
}}
// Also verify Node Buffer over Wasm memory (whose .slice() shares memory) and colliding param names.
const nodeBuf = Buffer.from(sdk.memory.buffer);
const origLen3 = nodeBuf.length;
const gotCollide = sdk.collide(nodeBuf, 7n);
if (gotCollide !== BigInt(origLen3) + 7n) {{
  throw new Error("Buffer/collision check failed: got " + gotCollide);
}}
if (sdk.collide_renamed(3n, 4n) !== 34n) {{
  throw new Error("renamed parameter collision check failed");
}}
// Verify List<Bytes> snapshots same-memory views before allocating the list or earlier elements.
const listView1 = new Uint8Array(sdk.memory.buffer);
const listView2 = new Uint8Array(sdk.memory.buffer);
const expectedListTotal = BigInt(listView1.length + listView2.length);
const gotListTotal = sdk.total_bytes_len([listView1, listView2]);
if (gotListTotal !== expectedListTotal) {{
  throw new Error("List<Bytes> same-memory snapshot failed: expected " + expectedListTotal + ", got " + gotListTotal);
}}
// Verify class instance with non-enumerable declared field and cyclic extra property.
class BufHolder {{
  constructor(w, h, data) {{
    this.w = w;
    Object.defineProperty(this, "h", {{ value: h, enumerable: false }});
    this.data = data;
    this.owner = this;
  }}
}}
const view3 = new Uint8Array(sdk.memory.buffer);
const origLen4 = view3.length;
view3[0] = 9;
const gotClass = sdk.sum_rec(new BufHolder(5n, 6n, view3));
if (gotClass !== 5n + 6n + BigInt(origLen4) + 9n) {{
  throw new Error("class/cyclic/non-enumerable record snapshot failed: got " + gotClass);
}}
console.log("SNAPSHOT_OK");
"#,
            js_out.to_str().unwrap()
        );
        let run_node = common::bounded("node wasm snapshot bytes", || {
            Command::new("node")
                .args(["--input-type=module", "-e", &runner])
                .output()
                .unwrap()
        });
        assert!(
            run_node.status.success(),
            "node wasm snapshot check failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run_node.stdout).trim(),
            "SNAPSHOT_OK"
        );
    }
}

#[test]
fn wasm_rc_freelist_reclaims_memory_in_constant_space() {
    let dir = common::TestDir::new("wasm-rc-freelist");
    let src = dir.join("mem.rift");
    std::fs::write(
        &src,
        r#"module mem

type Boxed = record {
  label: Text
  nums: List<I64>
  meta: Map<Text, I64>
}

type Msg = union {
  Empty
  Payload(Text, Bytes)
}

function worker(x: I64, tag: Text) -> I64 {
  return x + text_length(tag)
}

function churn_once(n: I64, seed: Text) -> I64 {
  // Exercise Text, flat List, LK_VAL List, Record COW, Map COW/update/remove,
  // Bytes growth/set, Variant, Closure, JSON roundtrip, and spawn/wait.
  var xs: List<I64> = []
  var i = 0
  while i < 64 {
    xs = list_push<I64>(xs, (i * 17 + n) % 97)
    i = i + 1
  }
  const sorted = list_sort<I64>(xs)
  var words: List<Text> = []
  var j = 0
  while j < 16 {
    words = list_push<Text>(words, seed + "-" + text_of_int(j))
    j = j + 1
  }
  const rev = list_reverse<Text>(words)
  var m = map_empty<Text, I64>()
  m = map_set<Text, I64>(m, "a", n)
  m = map_set<Text, I64>(m, "b", n + 1)
  m = map_set<Text, I64>(m, "a", n + 2)
  const m2 = map_remove<Text, I64>(m, "b")
  const rec = Boxed { label: rev[0], nums: sorted, meta: m2 }
  const rec2 = Boxed { ..rec, label: "updated-" + seed }

  var buf = bytes_empty()
  var k = 0
  while k < 128 {
    buf = bytes_push(buf, u8_wrap((k + n) % 256))
    k = k + 1
  }
  buf = bytes_set(buf, 0, u8_wrap(42))
  const msg = Msg.Payload(rec2.label, buf)
  const blen = match msg {
    Msg.Empty => 0
    Msg.Payload(lbl, b) => text_length(lbl) + bytes_length(b)
  }

  const add = fn(v: I64) -> I64 { return v + text_length(seed) }
  const t = spawn worker(n, seed)
  const wres = wait<I64>(t)

  const jt = json_text(Json.Array([Json.Int(n), Json.Text(seed), Json.Bool(true)]))
  const jlen = match json_parse(jt) {
    Ok(v) => text_length(json_text(v))
    Err(_) => 0
  }

  return rec2.nums[0] + map_get_or<Text, I64>(rec2.meta, "a", 0) + blen + add(wres) + jlen
}

function echo_frame(w: I64, h: I64, seed: I64) -> Bytes {
  var out = bytes_empty()
  var i = 0
  const total = w * h * 3
  while i < total {
    out = bytes_push(out, u8_wrap((i + seed) % 256))
    i = i + 1
  }
  return out
}

function make_adder(k: I64) -> fn(I64) -> I64 {
  return fn(x: I64) -> I64 { return x + k }
}

function apply_adder(f: fn(I64) -> I64, x: I64) -> I64 {
  return f(x)
}
"#,
    )
    .unwrap();

    let wasm_out = dir.join("mem.wasm");
    let js_out = dir.join("mem.mjs");
    let build = common::bounded("rift build --wasm --js mem", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--wasm",
                "--js",
                src.to_str().unwrap(),
                "-o",
                wasm_out.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "freelist wasm build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    if common::bounded("node --version", || {
        Command::new("node").arg("--version").output()
    })
    .is_ok_and(|o| o.status.success())
    {
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const sdk = await (await import(pathToFileURL({:?}).href)).instantiate();
// Warm up size classes across 20 rounds.
const expected = sdk.churn_once(7n, "rift");
for (let i = 0; i < 20; i++) {{
  if (sdk.churn_once(7n, "rift") !== expected) {{
    throw new Error("warmup mismatch at " + i);
  }}
}}
const memAfterWarmup = sdk.memory.buffer.byteLength;
// Run 1,000 full allocating rounds (~200K+ heap allocations total).
for (let i = 0; i < 1000; i++) {{
  const got = sdk.churn_once(7n, "rift");
  if (got !== expected) {{
    throw new Error("churn mismatch at " + i + ": got " + got + " expected " + expected);
  }}
}}
const memAfterChurn = sdk.memory.buffer.byteLength;
if (memAfterChurn !== memAfterWarmup) {{
  throw new Error(
    "Wasm memory grew during 1,000 allocating rounds: warmup=" +
      memAfterWarmup +
      " after=" +
      memAfterChurn
  );
}}
// Also verify persistent multi-frame Bytes exports reclaim across 30 frames.
const f0 = sdk.echo_frame(64n, 64n, 1n);
if (f0.length !== 64 * 64 * 3 || f0[0] !== 1) {{
  throw new Error("unexpected initial frame");
}}
const memAfterFrameWarmup = sdk.memory.buffer.byteLength;
for (let f = 0; f < 30; f++) {{
  const frame = sdk.echo_frame(64n, 64n, BigInt(f));
  if (frame.length !== 64 * 64 * 3 || frame[0] !== f % 256) {{
    throw new Error("frame corrupted at " + f);
  }}
}}
const memAfterFrames = sdk.memory.buffer.byteLength;
if (memAfterFrames !== memAfterFrameWarmup) {{
  throw new Error(
    "Wasm memory grew across 30 frames: warmup=" +
      memAfterFrameWarmup +
      " after=" +
      memAfterFrames
  );
}}
if (memAfterFrames > 1024 * 1024) {{
  throw new Error("Wasm heap exceeded initial 1 MiB page budget: " + memAfterFrames);
}}
// Verify opaque closure handles returned to JS are NOT prematurely freed by finally.
const adder = sdk.make_adder(42n);
for (let i = 0; i < 50; i++) {{
  sdk.churn_once(7n, "rift");
}}
if (sdk.apply_adder(adder, 8n) !== 50n) {{
  throw new Error("opaque closure handle was corrupted/freed prematurely");
}}
console.log("FREELIST_OK:" + memAfterFrames);
"#,
            js_out.to_str().unwrap()
        );
        let run_node = common::bounded("node wasm rc freelist", || {
            Command::new("node")
                .args(["--input-type=module", "-e", &runner])
                .output()
                .unwrap()
        });
        assert!(
            run_node.status.success(),
            "node wasm rc freelist failed: {}\nstdout: {}",
            String::from_utf8_lossy(&run_node.stderr),
            String::from_utf8_lossy(&run_node.stdout)
        );
        let stdout = String::from_utf8_lossy(&run_node.stdout);
        assert!(
            stdout.trim().starts_with("FREELIST_OK:"),
            "unexpected stdout: {stdout}"
        );
    }
}

#[test]
fn aot_c_and_wasm_enforce_bytes_text_and_range_bounds_traps() {
    let dir = common::TestDir::new("aot-bounds-traps");
    let src = dir.join("traps.rift");
    std::fs::write(
        &src,
        r#"module traps

function empty_product(n: I64, k: I64, m: I64) -> I64 {
  return array_size(array_matmul(array_zeros([n, k]), array_zeros([0, m])))
}

function push_u16_le_wrap(v: I64) -> I64 {
  return bytes_length(bytes_push_u16_le(bytes_empty(), v))
}

function push_u16_be_wrap(v: I64) -> I64 {
  return bytes_length(bytes_push_u16_be(bytes_empty(), v))
}

function read_u16_overflow(at: I64) -> I64 {
  return bytes_u16_le(bytes_of_text("abcd"), at)
}

function read_u64_overflow(at: I64) -> U64 {
  return bytes_u64_be(bytes_of_text("abcdefgh"), at)
}

function slice_huge_end(end: I64) -> I64 {
  return text_length(text_slice("abc", 0, end))
}

function range_huge(start: I64, end: I64) -> I64 {
  return list_length<I64>(list_range(start, end))
}

function main() -> Unit
effects { io, env }
{
  const args = program_args()
  const case = if list_length<Text>(args) > 0 { args[0] } else { "ok" }
  if case == "ok" {
    const a = push_u16_le_wrap(65535)
    const b = push_u16_be_wrap(0)
    const c = range_huge(5, 2)
    const d = range_huge(2, 5)
    print(text_of_int(a) + "," + text_of_int(b) + "," + text_of_int(c) + "," + text_of_int(d))
  } else if case == "u16_neg" {
    print(text_of_int(push_u16_le_wrap(-1)))
  } else if case == "u16_hi" {
    print(text_of_int(push_u16_be_wrap(65536)))
  } else if case == "read_u16_max" {
    print(text_of_int(read_u16_overflow(9223372036854775807)))
  } else if case == "read_u64_max" {
    const _ = read_u64_overflow(9223372036854775805)
    print("bad")
  } else if case == "slice_2p32" {
    print(text_of_int(slice_huge_end(4294967296)))
  } else if case == "range_min_zero" {
    print(text_of_int(range_huge(-9223372036854775808, 0)))
  } else if case == "range_2p32" {
    print(text_of_int(range_huge(0, 4294967296)))
  }
}
"#,
    )
    .unwrap();

    // 1. AOT-C checks
    let out_bin = dir.join("traps_bin");
    let build = common::bounded("rift build --aot-c bounds traps", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--aot-c",
                src.to_str().unwrap(),
                "-o",
                out_bin.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "aot-c build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let ok_run = common::bounded("aot-c bounds traps ok", || {
        Command::new(&out_bin).arg("ok").output().unwrap()
    });
    assert!(ok_run.status.success());
    assert_eq!(String::from_utf8_lossy(&ok_run.stdout).trim(), "2,2,0,3");

    for case in [
        "u16_neg",
        "u16_hi",
        "read_u16_max",
        "read_u64_max",
        "slice_2p32",
        "range_min_zero",
    ] {
        let run = common::bounded(&format!("aot-c bounds trap {case}"), || {
            Command::new(&out_bin).arg(case).output().unwrap()
        });
        assert!(
            !run.status.success(),
            "aot-c case `{case}` should have trapped, got stdout={}",
            String::from_utf8_lossy(&run.stdout)
        );
    }

    // 2. WASM checks (when Node is installed)
    let has_node = common::bounded("node --version", || {
        Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if has_node {
        let wasm_out = dir.join("traps.wasm");
        let js_out = dir.join("traps.mjs");
        let wasm_build = common::bounded("rift build --wasm --js bounds traps", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--wasm",
                    "--js",
                    src.to_str().unwrap(),
                    "-o",
                    wasm_out.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(
            wasm_build.status.success(),
            "wasm-js build failed: {}",
            String::from_utf8_lossy(&wasm_build.stderr)
        );
        let runner = format!(
            r#"
import {{ pathToFileURL }} from "node:url";
const sdk = await (await import(pathToFileURL({:?}).href)).instantiate();
if (sdk.push_u16_le_wrap(65535n) !== 2n) throw new Error("u16 le ok");
if (sdk.push_u16_be_wrap(0n) !== 2n) throw new Error("u16 be ok");
if (sdk.range_huge(5n, 2n) !== 0n) throw new Error("empty range");
if (sdk.range_huge(2n, 5n) !== 3n) throw new Error("small range");

const cases = [
  ["u16_neg", () => sdk.push_u16_le_wrap(-1n)],
  ["u16_hi", () => sdk.push_u16_be_wrap(65536n)],
  ["read_u16_max", () => sdk.read_u16_overflow(9223372036854775807n)],
  ["read_u64_max", () => sdk.read_u64_overflow(9223372036854775805n)],
  ["slice_2p32", () => sdk.slice_huge_end(4294967296n)],
  ["range_min_zero", () => sdk.range_huge(-9223372036854775808n, 0n)],
  ["range_2p32", () => sdk.range_huge(0n, 4294967296n)],
  ["matmul_inner_mismatch", () => sdk.empty_product(0n, 4294967296n, 0n)],
  ["matmul_output_too_large", () => sdk.empty_product(65536n, 0n, 65536n)],
];
for (const [name, fn] of cases) {{
  let trapped = false;
  try {{
    fn();
  }} catch (_e) {{
    trapped = true;
  }}
  if (!trapped) throw new Error("wasm case did not trap: " + name);
}}
console.log("WASM_TRAPS_OK");
"#,
            js_out.to_str().unwrap()
        );
        let run_node = common::bounded("node wasm bounds traps", || {
            Command::new("node")
                .args(["--input-type=module", "-e", &runner])
                .output()
                .unwrap()
        });
        assert!(
            run_node.status.success(),
            "node wasm bounds traps failed: {}\nstdout: {}",
            String::from_utf8_lossy(&run_node.stderr),
            String::from_utf8_lossy(&run_node.stdout)
        );
        assert_eq!(
            String::from_utf8_lossy(&run_node.stdout).trim(),
            "WASM_TRAPS_OK"
        );
    }
}

fn compare_aot_with_bytecode(name: &str, source: &str) -> String {
    let dir = common::TestDir::new(name);
    let src = dir.join(format!("{name}.rift"));
    let exe = dir.join(name);
    let c = dir.join(format!("{name}.c"));
    std::fs::write(&src, source).unwrap();
    let run = |cmd: &mut Command| {
        let output = common::bounded("run AOT comparison", || cmd.output().unwrap());
        assert!(
            output.status.success(),
            "{cmd:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let expected = run(Command::new(rift_bin())
        .env("RIFT_NATIVE", "off")
        .arg("run")
        .arg(&src));
    run(Command::new(rift_bin())
        .args(["build", "--aot-c"])
        .arg(&src)
        .arg("--emit-c")
        .arg(&c)
        .arg("-o")
        .arg(&exe));
    let actual = run(&mut Command::new(&exe));
    assert_eq!(
        String::from_utf8(actual).unwrap(),
        String::from_utf8(expected).unwrap()
    );
    std::fs::read_to_string(c).unwrap()
}

#[test]
fn aot_c_repeated_search_invalidates_the_index_on_a_new_text() {
    let code = compare_aot_with_bytecode(
        "repeated_search",
        r#"module repeated_search

function main() -> Unit
effects { io }
{
  var prefix = "abcd"
  var n = 0
  while n < 16 {
    prefix = prefix + prefix
    n = n + 1
  }
  for marker in ["x", "yy", "zzz", "wwww"] {
    const text = prefix + marker + "é東京/target!" + marker
    var misses = 0
    var i = 0
    while i < 32 {
      if !text_contains(text, "absent string") { misses = misses + 1 }
      i = i + 1
    }
    const needle = marker + "é東京/target!"
    print(if text_contains(text, needle) { "hit" } else { "miss" })
    print(if text_contains(text, "xé東京/target!") { "x" } else { "other" })
    print(text_of_int(misses))
    match text_find(text, needle) {
      Some(at) => print(text_of_int(at))
      None => print("missing")
    }
    match text_find_from(text, needle, 262145) {
      Some(_) => print("unexpected")
      None => print("past")
    }
  }
}
"#,
    );
    assert!(code.contains("rift_search_lookup(&_search"));
}

#[test]
fn aot_c_join_formats_only_single_use_texts_in_place() {
    let code = compare_aot_with_bytecode(
        "streamed_format",
        r#"module streamed_format

function rows(n: I64) -> Text {
  var parts: List<Text> = []
  var i = 0
  while i < n {
    parts = list_push<Text>(parts, "é" + text_of_int(i - 1) + "/" + text_of_int(i * 7))
    i = i + 1
  }
  return text_join(parts, " | ")
}

function main() -> Unit
effects { io }
{
  print(rows(0))
  print(rows(5))
  var texts: List<Text> = []
  var i = 0
  while i < 3 {
    const shared = "shared" + text_of_int(i)
    texts = list_push<Text>(texts, shared + shared)
    i = i + 1
  }
  print(text_join(texts, " "))
}
"#,
    );
    assert!(code.contains("rift_sb_put_i64(&_buf_"));
}

#[test]
fn aot_c_keeps_zero_bytes_in_text_and_separators() {
    let code = compare_aot_with_bytecode(
        "zero_bytes",
        r#"module zero_bytes

function joined(n: I64) -> Text {
  var parts: List<Text> = []
  var i = 0
  while i < n {
    parts = list_push<Text>(parts, text_of_int(i))
    i = i + 1
  }
  return text_join(parts, "\0|")
}

function main() -> Unit effects { io } {
  const z = text_of_codes([0])
  print("a\07b")
  print("abc" + z + "def")
  print(joined(4))
  for input in ["", "\0", "\0|", "a\0b::c::::", z + "|a\0|b\0|", "a::b\0c::d", "á\0🙂é🙂é", "ab\0abx"] {
    for sep in ["::", z, "\0|", "b\0a", "🙂é", "longer than input"] {
      const parts = text_split(input, sep)
      print(text_of_int(list_length<Text>(parts)) + ":" + text_join(parts, "/"))
    }
  }
}
"#,
    );
    assert!(code.contains("rift_sb_putn(&_buf_"));
}

#[test]
fn aot_c_binary_and_text_search_match_bytecode_with_shared_fields() {
    compare_aot_with_bytecode(
        "binary_search",
        r#"module binary_search

function show(position: Option<I64>) -> Unit effects { io } {
  match position {
    Some(at) => print(text_of_int(at))
    None => print("none")
  }
}

function doubled(piece: Text, times: I64) -> Text {
  var s = piece
  var i = 0
  while i < times {
    s = s + s
    i = i + 1
  }
  return s
}

function main() -> Unit effects { io } {
  for input in [b"", b"\xff\x00\xff\x00\xff", b"ababababaxabababa", b"::a::::"] {
    for sep in [b"", b"\xff", b"\x00\xff", b"\xff\x00\xff", b"aba", b"ababax", b"::"] {
      var start = 0
      while start <= bytes_length(input) {
        show(bytes_find(input, sep, start))
        start = start + 1
      }
      const parts = bytes_split(input, sep)
      print(text_of_int(list_length<Bytes>(parts)))
      for part in parts { print(hex_of_bytes(part)) }
    }
  }

  // Force a long search with many false matches before each separator.
  const run = doubled("ab", 8)
  const half = doubled("ab", 5)
  const sep = half + half + "aa" + half
  for s in ["é" + run, "é" + run + sep + run + sep, sep + sep, sep + "🙂" + sep] {
    print(if text_contains(s, sep) { "yes" } else { "no" })
    show(text_find(s, sep))
    print(text_replace(s, sep, "🙂"))
    print(text_join(text_split(s, sep), "|"))
    const data = bytes_of_text(s)
    const marker = bytes_of_text(sep)
    show(bytes_find(data, marker, 0))
    for piece in bytes_split(data, marker) { print(hex_of_bytes(piece)) }
  }

  // The fields have equal first and last four bytes. Their middles differ.
  const data = bytes_of_text(doubled("abcd0wxyz|abcd0wxyz|abcd1wxyz|", 12))
  const fields = bytes_split(data, b"|")
  const whole = bytes_split(data, b"missing")[0]
  print(hex_of_bytes(bytes_set(fields[0], 0, b'!')))
  print(hex_of_bytes(bytes_push(fields[1], b'?')))
  print(hex_of_bytes(fields[0]) + hex_of_bytes(fields[1]) + hex_of_bytes(fields[2]))
  print(hex_of_bytes(bytes_slice(bytes_set(whole, 0, b'!'), 0, 9)))
  print(hex_of_bytes(bytes_slice(data, 0, 9)))
}
"#,
    );
}

#[test]
fn aot_c_split_fields_keep_their_input_and_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "split_tests",
        r#"module split_tests

function field(input: Text, at: I64) -> Text {
  return text_split(input, "|")[at]
}

function saved(input: Text) -> List<Text> {
  return text_split(input, "|")
}

function count(m: Map<Text, I64>, input: Text) -> Map<Text, I64> {
  var out = m
  for key in text_split(input, "|") {
    out = map_set<Text, I64>(out, key, map_get_or<Text, I64>(out, key, 0) + 1)
  }
  return out
}

function parse_rows(input: Text) -> Map<Text, I64> {
  var out = map_empty<Text, I64>()
  for row in text_split(input, "|") {
    if row != "" {
      const fields = text_split(row, ";")
      match int_of_text(text_replace(fields[1], ".", "")) {
        Some(n) => {
          const key = fields[0]
          out = map_set<Text, I64>(out, key, map_get_or<Text, I64>(out, key, 0) + n)
        }
        None => return out
      }
    }
  }
  return out
}

function main() -> Unit
effects { io }
{
  for input in ["", "a|b||", "|é||尾|", "0|1|2|3|4|5|6|7|8|"] {
    const parts = saved(input)
    print(text_join(parts, "/"))
    var i = list_length<Text>(parts)
    while i > 0 {
      i = i - 1
      print("[" + field(input, i) + "]")
    }
  }
  const original = count(map_empty<Text, I64>(), "drop|é|a|尾|a")
  const first = map_remove<Text, I64>(original, "drop")
  const second = count(first, "尾|a|b|é||a|")
  for key in map_keys<Text, I64>(second) {
    print(key + text_of_int(map_get_or<Text, I64>(first, key, -1)) + text_of_int(map_get_or<Text, I64>(second, key, -1)))
  }
  const rows = parse_rows("|a;1.3|東京;-.3;rest|a;.+.4.|;7||b;-|c;5")
  for key in map_keys<Text, I64>(rows) {
    print(key + text_of_int(map_get_or<Text, I64>(rows, key, 0)))
  }
  for raw in ["", ".", "..", ".+.", "-.", ".-1.", ".+1.2", "1.+3", "x", "٣", "0", ".922337203685477580.7", "9223372036854775808", "-922337203685477580.8", "-922337203685477580.9"] {
    match int_of_text(text_replace(raw, ".", "")) {
      Some(n) => print(text_of_int(n))
      None => print("none")
    }
  }
  for part in text_split("4:2:-1:8:", ":") {
    match int_of_text(part) {
      Some(n) => print(text_of_int(n))
      None => print("missing")
    }
  }
}
"#,
    );
    for marker in [
        "rift_split_init(&_split_",
        "rift_split_free(&_split_",
        "rift_map_span_key(v",
        "true, 46, &_number_",
        "true, -1, &_number_",
        " = rift_text_split(v",
    ] {
        assert!(code.contains(marker), "missing {marker}");
    }
}

#[test]
fn aot_c_temporary_trees_and_modular_sums_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "temporary_values",
        r#"module temporary_values

type Branch = union {
  Fork(Branch, Branch, Branch)
  End
}

function make(n: I64) -> Branch {
  if n == 0 { return Branch.End }
  return Branch.Fork(make(n - 1), Branch.End, make(n - 1))
}

function count(t: Branch) -> I64 {
  match t {
    Branch.End => return 3
    Branch.Fork(left, mid, right) => return count(left) + count(mid) + count(right)
  }
}

type Chain = union {
  Empty
  Link(Chain, I64)
}

function chain(n: I64) -> Chain {
  if n == 0 { return Chain.Empty }
  return Chain.Link(chain(n - 1), n)
}

function sum(c: Chain) -> I64 {
  match c {
    Chain.Empty => return 0
    Chain.Link(tail, n) => return n + sum(tail)
  }
}

function fold(xs: List<I64>, start: I64) -> I64 {
  return list_fold<I64, I64>(xs, start, fn(a: I64, b: I64) -> I64 { return (a + b) % 17 })
}

function main() -> Unit
effects { io }
{
  const retained = make(4)
  for i in list_range(0, 13) {
    print(text_of_int(count(make(i))))
  }
  print(text_of_int(count(retained)))
  print(text_of_int(count(make(2))))
  print(text_of_int(sum(chain(12))))
  print(text_of_int(fold([], 99)))
  print(text_of_int(fold([0, 1, 4294967295], 4294967295)))
  print(text_of_int(fold([7, -19, 8], 5)))
  print(text_of_int(fold([4294967296, 3], 1)))
  print(text_of_int(fold([1, 3], -19)))
  const k = 11
  print(text_of_int(list_fold<I64, I64>(list_range(0, 51), 3, fn(a: I64, b: I64) -> I64 { return (b + a) % k })))
  print(text_of_int(list_fold<I64, I64>([2, 3], 7, fn(a: I64, b: I64) -> I64 { return (a + a) % k })))
  print(text_of_int(-9223372036854775807 - 1))
  print(text_of_int(9223372036854775807))
}
"#,
    );
    assert!(code.contains("_tree_1_0("));
    assert!(code.contains("3 * sizeof(void *)"));
    assert!(code.contains("rift_fold_sum_mod(v"));
    assert!(code.contains(", 17LL, &"));
    assert!(code.contains(", 11LL, &"));
}

#[test]
fn aot_c_specializations_match_the_interpreter_and_keep_shared_values() {
    let code = compare_aot_with_bytecode(
        "fast_paths",
        r#"module fast_paths

type Tree = union {
  Tip
  Fork(Tree, Tree)
}

function grow(n: I64) -> Tree {
  if n == 0 { return Tree.Tip }
  return Tree.Fork(grow(n - 1), grow(n - 1))
}

function size(t: Tree) -> I64 {
  match t {
    Tree.Tip => return 1
    Tree.Fork(a, b) => return size(a) + size(b)
  }
}

function sum(n: I64) -> I64 {
  if n <= 3 { return n }
  return sum(n - 3) + sum(n - 4)
}

function signed(n: I64) -> I64 {
  if n < 1 { return n }
  return signed(n - 1) + signed(n - 2)
}

type Batch = record { total: I64, items: List<I64> }

function accumulated() -> I64 {
  var batch = Batch { total: 0, items: [] }
  for i in list_range(3, 17) {
    batch = Batch { ..batch, total: (batch.total + i) % 19, items: list_push<I64>(batch.items, i) }
  }
  const k = 29
  const scaled = list_map<I64, I64>(batch.items, fn(n: I64) -> I64 { return (n * 5) % k })
  const folded = list_fold<I64, I64>(scaled, 7, fn(x: I64, n: I64) -> I64 { return (x * 3 + n) % k })
  return batch.total + batch.items[13] + folded
}

type Pair = record { x: F64, y: F64 }

function packed() -> F64 {
  var rows = [Pair { x: 1.25, y: 2.0 }, Pair { x: 3.0, y: 4.25 }]
  var i = 0
  while i < 9 {
    rows = list_update<Pair>(rows, i % 2, fn(p: Pair) -> Pair {
      return Pair { ..p, x: p.x + p.y }
    })
    i = i + 1
  }
  return rows[0].x + rows[1].x
}

function words(n: I64) -> Text {
  var parts: List<Text> = []
  var i = 0
  while i < n {
    parts = list_push<Text>(parts, "a" + "é" + "c")
    i = i + 1
  }
  return text_join(parts, "|")
}

function data(n: I64) -> Text {
  var items: List<Json> = []
  var i = 0
  while i < n {
    items = list_push<Json>(items, Json.Float(f64_of_int(i) / 256.0))
    i = i + 1
  }
  return json_text(Json.Array(items))
}

function objects() -> Text {
  var rows: List<Json> = []
  var i = 0
  while i < 3 {
    var obj = map_empty<Text, Json>()
    obj = map_set<Text, Json>(obj, "id", Json.Int(i))
    obj = map_set<Text, Json>(obj, "values", Json.Array([Json.Bool(i == 1), Json.Text(text_of_int(i))]))
    rows = list_push<Json>(rows, Json.Object(obj))
    i = i + 1
  }
  return json_text(Json.Array(rows))
}

function replacements() -> Text {
  var rows: List<Json> = []
  var i = 0
  while i < 3 {
    var obj = map_empty<Text, Json>()
    obj = map_set<Text, Json>(obj, "id", Json.Int(i))
    obj = map_set<Text, Json>(obj, "id", Json.Int(i + 1))
    rows = list_push<Json>(rows, Json.Object(obj))
    i = i + 1
  }
  return json_text(Json.Array(rows))
}

function count() -> I64 { return 513 }

function generated() -> Bytes {
  var b = bytes_empty()
  var i = 0
  const n = count()
  while i < n {
    b = bytes_push(b, u8_wrap(i * 7))
    i = i + 1
  }
  return b
}

function snapshots() -> List<Bytes> {
  var b = bytes_empty()
  var saved: List<Bytes> = []
  var i = 0
  while i <= 4 {
    saved = list_push<Bytes>(saved, b)
    b = bytes_push(b, u8_wrap(i + 1))
    i = i + 1
  }
  return saved
}

function table_words(n: I64) -> Text {
  const symbols = ["éa", "??/"]
  const mixed = ["x", "尾"]
  var parts: List<Text> = []
  var i = 0
  while i < n {
    const a = symbols[i % 2]
    const b = mixed[i % 2]
    const c = symbols[(i + 1) % 2]
    parts = list_push<Text>(parts, a + b + c)
    i = i + 1
  }
  return text_join(parts, "|")
}

type Stats = record { count: I64, high: I64 }

function increment(m: Map<Text, Stats>, k: Text, n: I64) -> Map<Text, Stats> {
  const last = map_get_or<Text, Stats>(m, k, Stats { count: 0, high: 0 })
  return map_set<Text, Stats>(m, k, Stats { count: last.count + 1, high: int_max(last.high, n) })
}

function read_json(text: Text) -> I64 {
  var total = 0
  match json_parse(text) {
    Ok(Json.Array(items)) => {
      for item in items {
        match item {
          Json.Object(obj) => {
            match map_get<Text, Json>(obj, "id") {
              Some(Json.Int(n)) => total = total + n
              _ => {}
            }
          }
          _ => {}
        }
      }
    }
    _ => return -1
  }
  return total
}

function main() -> Unit
effects { io }
{
  const b = generated()
  print(text_of_int(bytes_length(b)) + " " + text_of_int(int_of_u8(b[511])))
  for saved_bytes in snapshots() { print(text_of_int(bytes_length(saved_bytes))) }
  const ints: List<U32> = [4294967295, 100, 7]
  const newer = list_set<U32>(ints, 0, 123)
  print(text_of_int(int_of_u32(ints[0])) + " " + text_of_int(int_of_u32(newer[0])))
  const octets: List<U8> = [0, 255]
  print(text_of_int(int_of_u8(list_push<U8>(octets, 17)[1])))
  print(table_words(7))
  print(text_join(text_split("|é||a|", "|"), "/"))
  print(text_replace("é..三.", ".", ""))
  print(text_replace("é..三.", ".", "+"))
  print(text_replace("...", ".", ""))
  const first = increment(map_empty<Text, Stats>(), "a", 4)
  const second = increment(first, "a", 5)
  const zero = Stats { count: 0, high: 0 }
  const saved_stats = map_get_or<Text, Stats>(second, "a", zero)
  const third = increment(second, "a", 3)
  print(text_of_int(saved_stats.count) + " " + text_of_int(saved_stats.high))
  print(text_of_int(map_get_or<Text, Stats>(first, "a", zero).high))
  print(text_of_int(map_get_or<Text, Stats>(third, "a", zero).count))
  print(text_of_int(map_get_or<Text, Stats>(third, "a", zero).high))
  print(text_of_int(read_json("[{\"id\":1,\"ix\":3,\"id\":4},{\"id\":8,\"\":0,\"ids\":0,\"tail\":[],\"a\":{},\"b\":1,\"c\":2,\"d\":3,\"e\":4},{}]")))
  print(text_of_int(read_json("[{\"id\":10,\"i\\u0064\":2},{\"id\":3}]")))
  print(text_of_int(read_json("[{\"id\":12,\"id\":4},{},{\"id\":9,\"a\":0,\"b\":false,\"c\":3,\"d\":2,\"e\":null},1,2,3]")))
  print(text_of_int(read_json("[{\"id\":1},")))
  print(text_of_int(read_json("[null]x")))
  print(objects())
  print(replacements())
  const repeated = words(20000)
  const split = text_split(repeated, "|")
  print(text_of_int(list_length<Text>(split)) + split[0] + split[19999])
  const saved = grow(4)
  print(text_of_int(size(grow(13))))
  print(text_of_int(size(saved)))
  print(text_of_int(sum(18)) + " " + text_of_int(sum(-3)))
  print(text_of_int(signed(6)))
  var flags: List<Bool> = []
  var i = 0
  while i <= 9 {
    flags = list_push<Bool>(flags, true)
    i = i + 1
  }
  flags = list_set<Bool>(flags, 2, false)
  if flags[1] && !flags[2] { print(text_of_int(i)) }
  var j = 0
  var total = 3
  while j < 10 {
    total = (total + j * 3) % 27
    j = j + 1
  }
  print(text_of_int(total))
  print(text_of_int(accumulated()))
  print(text_of_f64(packed()))
  print(words(0) + words(4))
  print(data(0) + data(7))
  var vals = map_empty<Text, I64>()
  vals = map_set<Text, I64>(vals, "x", 12)
  const old = vals
  for k in ["x", "y", "x"] {
    vals = map_set<Text, I64>(vals, k, map_get_or<Text, I64>(vals, k, 1) + 1)
  }
  print(text_of_int(map_get_or<Text, I64>(old, "x", 0)))
  print(text_of_int(map_get_or<Text, I64>(vals, "x", 0)))
  const saved_rows = [Pair { x: 9.0, y: 2.0 }]
  const changed = list_update<Pair>(saved_rows, 0, fn(p: Pair) -> Pair {
    return Pair { ..p, x: 4.0 }
  })
  print(text_of_f64(saved_rows[0].x + changed[0].x))
  const table = [4, 9]
  const lookup = fn(n: I64) -> I64 { return table[n % 2] }
  for x in list_range(-2, 3) { print(text_of_int(lookup(x + 2))) }
}
"#,
    );
    for marker in [
        "_tree_0_1(",
        "rift_region_free(_pool_v",
        "rift_json_parse_in(&_json_pool",
        "double _rows_v",
        "memset(_fill->data",
        "rift_bytes_alloc(513LL)",
        "rift_list_alloc(LK_INT, 3)",
        "rift_list_alloc(LK_U8, 2)",
        "rift_map_replace(v",
        "rift_map_set_fields(v",
        "RiftStrBuf _buf_v",
        "rift_json_scalar(&_buf_v",
        "int64_t _mapped = rift_fn_",
        "__builtin_add_overflow(acc, part",
    ] {
        assert!(code.contains(marker), "missing {marker}");
    }
}

#[test]
fn aot_c_private_words_and_repeated_bytes_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "private_buffers",
        r#"module private_buffers

function change(xs: List<I64>, at: I64) -> List<I64> {
  const ys = list_set<I64>(xs, at, xs[0] + 7)
  return list_set<I64>(ys, 0, ys[at] + 1)
}

function fill(input: Bytes, data: Bytes, n: I64, at: I64) -> Bytes {
  var out = input
  var count = n
  while count > 0 {
    out = bytes_push(out, data[at + 1])
    count = count - 1
  }
  return out
}

function main() -> Unit
effects { io }
{
  var values = list_range(-3, 9)
  var i = 1
  while i < 12 {
    if i % 2 == 0 {
      values = list_set<I64>(values, i, values[i - 1])
    }
    i = i + 1
  }
  print(text_of_int(values[10]))
  const xs = list_range(40, 45)
  const ys = change(xs, 2)
  print(text_of_int(xs[0]) + " " + text_of_int(xs[2]) + " " + text_of_int(ys[0]) + " " + text_of_int(ys[2]))
  print(text_of_int(change([2, 3], 1)[0]))
  const original = bytes_of_text("prefix")
  const data = bytes_of_text("xyz")
  for n in [-3, 0, 1, 4, 255] {
    const at = if n > 0 { 1 } else { 9 }
    const result = fill(original, data, n, at)
    print(hex_of_bytes(result) + " " + hex_of_bytes(original))
  }
  var out = bytes_empty()
  var count = 3
  while count > 0 {
    out = bytes_push(out, data[count - 1])
    count = count - 1
  }
  print(hex_of_bytes(out))
}
"#,
    );
    for marker in [
        "*rift_private_at(v",
        " = rift_param_words(v",
        " = rift_words_set(",
        " = rift_bytes_repeat(v",
        " = rift_bytes_push(v",
    ] {
        assert!(code.contains(marker), "missing {marker}");
    }
}

#[test]
fn aot_c_streamed_codes_and_utf8_boundaries_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "unicode_stream",
        r#"module unicode_stream

function total(text: Text) -> Text {
  const codes = text_codes(text)
  var sum = 0
  for code in codes {
    sum = sum + code
  }
  return text_of_int(sum) + " " + text_of_int(list_length<I64>(codes))
}

function main() -> Unit
effects { io }
{
  for text in ["", "a", "aaaaa", "東京東京", "東東東京🧭東京", text_of_codes([0, 128, 0, 65536])] {
    print(total(text))
    print(total(text_replace(text, "東京", "東京駅")))
    print(total(text_replace(text, "aa", "b")))
    print(total(text_replace(text, "東京", "")))
    print(total(text_replace(text, text_of_codes([0]), "abc")))
  }
  const many = text_codes("猫🍏!")
  print(text_of_int(many[2]) + text_of_int(many[0]))
  print(text_of_codes(many))
  const pad = bytes_of_text("0123456789abcdef0123456789abcdef01234567")
  for raw in ["00", "80", "c080", "c1bf", "c280", "dfbf", "e09fbf", "e0a080", "ed9fbf", "eda080", "efbfbf", "f08fbfbf", "f0908080", "f48fbfbf", "f4908080", "f5808080", "ff", "e2", "e282", "f09080", "c2c280", "e1c280"] {
    match bytes_of_hex(raw) {
      Some(b) => {
        var k = 28
        while k <= 36 {
          const part = bytes_concat(bytes_slice(pad, 0, k), b)
          for input in [part, bytes_concat(part, pad)] {
            match text_of_bytes(input) {
              None => print("invalid")
              Some(text) => print(total(text))
            }
          }
          k = k + 1
        }
      }
      None => print("bad hex")
    }
  }
}
"#,
    );
    assert!(code.contains(" = rift_next_code(_text_"));
    assert!(code.contains(" = rift_text_codes(v"));
}

#[test]
fn aot_c_keeps_stops_on_private_list_reads_and_integer_overflow() {
    let dir = common::TestDir::new("aot-c-local-stops");
    let src = dir.join("stops.rift");
    let exe = dir.join("stops");
    for (body, message) in [
        (
            "var xs: List<I64> = []
  var i = 0
  while i < 3 {
    xs = list_push<I64>(xs, i)
    i = i + 1
  }
  print(text_of_int(xs[3]))",
            "list index out of range",
        ),
        (
            r#"const data = bytes_of_text("abc")
  print(text_of_bytes_lossy(bytes_slice(data, -1, 2)))"#,
            "bytes_slice out of range",
        ),
        (
            r#"const codes = text_codes("abc")
  print(text_of_int(codes[-1]))"#,
            "list index out of range",
        ),
        (
            "const xs = list_set<I64>(list_range(3, 5), -1, 7)
  print(text_of_int(xs[0]))",
            "list index out of range",
        ),
        (
            r#"var out = bytes_empty()
  var n = 2
  const data = bytes_of_text("x")
  while n > 0 {
    out = bytes_push(out, data[1])
    n = n - 1
  }
  print(hex_of_bytes(out))"#,
            "bytes index out of range",
        ),
        (
            r#"const xs = [2, 9223372036854775807]
  const result = list_fold<I64, I64>(xs, 0, fn(a: I64, b: I64) -> I64 { return (a + b) % 17 })
  print(text_of_int(result))"#,
            "integer overflow",
        ),
        (
            r#"const xs = text_split("a|b|c|d|", "|")
  print(xs[5])"#,
            "list index out of range",
        ),
        (
            r#"const xs = text_split("a|b", "|")
  print(xs[-1])"#,
            "list index out of range",
        ),
        (
            "print(text_of_codes([65, -1]))",
            "invalid Unicode code point",
        ),
        (
            "print(text_of_codes([55296]))",
            "invalid Unicode code point",
        ),
        (
            "print(text_of_codes([1114112]))",
            "invalid Unicode code point",
        ),
        (
            "var xs: List<Bool> = []
  var i = 0
  while i < 3 { xs = list_push<Bool>(xs, false)
 i = i + 1 }
  if xs[i] { print(\"bad\") }",
            "list index out of range",
        ),
        (
            "const xs = list_range(8, 4)
  print(text_of_int(xs[0]))",
            "list index out of range",
        ),
        (
            "var i = 0
  var x = 9223372036854775806
  while i < 2 { x = (x + i * 2) % 9223372036854775807
 i = i + 1 }
  print(text_of_int(x))",
            "integer overflow",
        ),
        (
            r#"const xs = [1, 0]
  const ys = list_map<I64, I64>(xs, fn(n: I64) -> I64 { return 1 / n })
  const z = list_fold<I64, I64>(ys, 9223372036854775807, fn(x: I64, n: I64) -> I64 { return x + n })
  print(text_of_int(z))"#,
            "division by zero",
        ),
    ] {
        std::fs::write(
            &src,
            format!(
                "module stops
function main() -> Unit
effects {{ io }}
{{
  {body}
}}
"
            ),
        )
        .unwrap();
        let build = common::bounded("compile AOT stop case", || {
            Command::new(rift_bin())
                .args(["build", "--aot-c"])
                .arg(&src)
                .arg("-o")
                .arg(&exe)
                .output()
                .unwrap()
        });
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let result = common::bounded("run AOT stop case", || Command::new(&exe).output().unwrap());
        assert!(!result.status.success());
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(stderr.contains(message), "{stderr}");
    }
}

#[test]
fn aot_c_file_reads_preserve_bytes_and_validate_text() {
    let dir = common::TestDir::new("aot-file-input");
    let src = dir.join("read_input.rift");
    let exe = dir.join("read_input");
    std::fs::write(
        &src,
        r#"module read_input
function main() -> Result<Unit, Text>
effects { io, env, fs }
{
  const args = program_args()
  const raw = file_read_bytes(args[0])?
  print(hex_of_bytes(raw))
  match file_read(args[1]) {
    Ok(text) => print(hex_of_bytes(bytes_of_text(text)))
    Err(_) => print("invalid")
  }
  return Ok(())
}
"#,
    )
    .unwrap();
    let build = common::bounded("compile AOT file reader", || {
        Command::new(rift_bin())
            .args(["build", "--aot-c"])
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let path = dir.join("data");
    for data in [
        vec![],
        vec![0, 255],
        vec![b'a'; 8192],
        "a\0東京🍏".repeat(3000).into_bytes(),
    ] {
        std::fs::write(&path, &data).unwrap();
        let hex = data.iter().map(|v| format!("{v:02x}")).collect::<String>();
        let text = if std::str::from_utf8(&data).is_ok() {
            &hex
        } else {
            "invalid"
        };
        let expected = format!("{hex}\n{text}\n");
        let run = common::bounded("read AOT file", || {
            Command::new(&exe).arg(&path).arg(&path).output().unwrap()
        });
        assert!(run.status.success());
        assert_eq!(run.stdout, expected.as_bytes());
        #[cfg(unix)]
        {
            // A pipe reports no size. Exercise growth and EOF at a full buffer.
            use std::io::Write;
            use std::process::Stdio;
            let run = common::bounded("read AOT pipe", || {
                let mut child = Command::new(&exe)
                    .arg("/dev/stdin")
                    .arg(&path)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
                child.stdin.take().unwrap().write_all(&data).unwrap();
                child.wait_with_output().unwrap()
            });
            assert!(run.status.success());
            assert_eq!(run.stdout, expected.as_bytes());
        }
    }
}

#[test]
fn aot_c_fixed_appends_and_empty_lists_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "fixed_lists",
        r#"module fixed_lists

function build(big: I64) -> List<I64> {
  var values: List<I64> = []
  var i = 0
  while i < 5 {
    values = list_push<I64>(values, i)
    values = list_push<I64>(values, big)
    i = i + 1
  }
  return values
}

function main() -> Unit
effects { io }
{
  var packed: List<I64> = []
  var flags: List<Bool> = []
  var i = 0
  while i <= 5 {
    const negative = i - 4294967295
    packed = list_push<I64>(packed, negative % 2147483648)
    packed = list_push<I64>(packed, i)
    packed = list_push<I64>(packed, 2147483647)
    flags = list_push<Bool>(flags, i % 2 == 0)
    i = i + 1
  }
  print(text_of_int(list_length<I64>(packed)))
  for x in packed { print(text_of_int(x)) }
  for b in flags { if b { print("true") } else { print("false") } }
  const large = build(9223372036854775807)
  print(text_of_int(large[9]))
  var snapshots: List<List<I64>> = []
  var live: List<I64> = []
  var j = 0
  while j < 5 {
    snapshots = list_push<List<I64>>(snapshots, live)
    live = list_push<I64>(live, j)
    j = j + 1
  }
  for snap in snapshots { print(text_of_int(list_length<I64>(snap))) }
  const empty: List<Text> = []
  const a = list_push<Text>(empty, "a")
  const b = list_insert<Text>(empty, 0, "b")
  print(a[0] + b[0] + text_of_int(list_length<Text>(empty)))
  var q = list_range(5, 1)
  q = list_push<I64>(q, 11)
  print(text_of_int(q[0]))
  var queue = [7]
  var k = 0
  while k < 50 {
    queue = list_push<I64>(queue, queue[k] + 2)
    k = k + 1
  }
  print(text_of_int(queue[50]))
}
"#,
    );
    for marker in [
        "int32_t *_packed_",
        "free(_packed_",
        "rift_list_alloc(LK_INT, 10)",
        " = rift_private_push(v",
    ] {
        assert!(code.contains(marker), "missing {marker}");
    }
}

#[test]
fn aot_c_loops_that_skip_flags_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "skip_flags",
        r#"module skip_flags

function flags(n: I64, every: I64, at: I64) -> List<Bool> {
  var out: List<Bool> = []
  var i = 0
  while i < n {
    out = list_push<Bool>(out, i % every == at)
    i = i + 1
  }
  return out
}

/// The body of a flag that is set calls a function, so the others are skipped.
function places(xs: List<Bool>, from: I64, to: I64) -> Text {
  var out = ""
  var i = from
  while i < to {
    if xs[i] { out = out + " " + text_of_int(i) }
    i = i + 1
  }
  return out
}

function clear(xs: List<Bool>, from: I64, last: I64) -> Text {
  var out = ""
  var i = from
  while i <= last {
    if !xs[i] { out = out + " " + text_of_int(i) }
    i = i + 1
  }
  return out
}

function each(xs: List<Bool>) -> Text {
  var out = ""
  var i = 0
  while i < list_length<Bool>(xs) {
    if xs[i] { out = out + " " + text_of_int(i) }
    i = i + 1
  }
  return out
}

/// Both sides change something, so no element is skipped.
function both(xs: List<Bool>) -> Text {
  var out = ""
  var other = 0
  var i = 0
  while i < list_length<Bool>(xs) {
    if xs[i] { out = out + " " + text_of_int(i) } else { other = other + i }
    i = i + 1
  }
  return out + " / " + text_of_int(other)
}

/// The counter moves by two, so the elements between are not read.
function by_two(xs: List<Bool>) -> Text {
  var out = ""
  var i = 0
  while i < list_length<Bool>(xs) {
    if xs[i] { out = out + " " + text_of_int(i) }
    i = i + 2
  }
  return out
}

function primes(n: I64) -> I64 {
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
  return count
}

function main() -> Unit
effects { io }
{
  var n = 0
  while n < 40 {
    for every in [1, 2, 7, 9, 50] {
      const xs = flags(n, every, every - 1)
      print(places(xs, 0, n) + " |" + clear(xs, 0, n - 1) + " |" + each(xs))
      print(places(xs, n / 3, n) + " |" + clear(xs, n / 2, n - 1))
      print(both(xs) + " |" + by_two(xs))
    }
    print(text_of_int(primes(n)))
    n = n + 1
  }
  print(places(flags(64, 64, 63), 0, 64) + places(flags(9, 9, 8), 5, 3))
  print(text_of_int(primes(20000)))
}
"#,
    );
    let calls = code.matches(" = rift_skip_flags(").count();
    assert_eq!(calls, 4, "places, clear, each and primes skip flags");
}

#[test]
fn aot_c_loops_that_skip_flags_stop_at_an_index_outside_the_list() {
    let dir = common::TestDir::new("skip-flags-stops");
    for (name, from, to, prints) in [
        ("past", 0, 21, "3"),
        ("far", 30, 40, ""),
        ("negative", -1, 4, ""),
        ("huge", 5, i64::MAX, ""),
    ] {
        let src = dir.join(format!("{name}.rift"));
        let exe = dir.join(name);
        std::fs::write(
            &src,
            format!(
                r#"module {name}

function show(xs: List<Bool>, from: I64, to: I64) -> Unit
effects {{ io }}
{{
  var i = from
  while i < to {{
    if xs[i] {{ print(text_of_int(i)) }}
    i = i + 1
  }}
}}

function main() -> Unit
effects {{ io }}
{{
  var xs: List<Bool> = []
  for i in list_range(0, 20) {{ xs = list_push<Bool>(xs, i == 3) }}
  show(xs, {from}, {to})
}}
"#
            ),
        )
        .unwrap();
        let built = common::bounded("build the program", || {
            Command::new(rift_bin())
                .args(["build", "--aot-c"])
                .arg(&src)
                .arg("-o")
                .arg(&exe)
                .output()
                .unwrap()
        });
        assert!(built.status.success(), "{built:?}");
        let ran = common::bounded("run the program", || Command::new(&exe).output().unwrap());
        assert!(!ran.status.success(), "{name} did not stop");
        assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), prints);
        assert!(
            String::from_utf8_lossy(&ran.stderr).contains("list index out of range"),
            "{name}: {ran:?}"
        );
    }
}

#[test]
fn aot_c_function_values_in_any_parameter_pass_their_captures_in_order() {
    compare_aot_with_bytecode(
        "captures-in-order",
        r#"module captures_in_order

function first(f: fn(I64) -> I64, n: I64) -> I64 {
  var total = 0
  for i in list_range(0, n) { total = total + f(i) }
  return total
}

function middle(a: I64, f: fn(I64) -> I64, b: I64) -> I64 {
  return a * 1000 + f(a) * 10 + b
}

function two(f: fn(I64) -> I64, n: I64, g: fn(I64) -> Text, name: Text) -> Text {
  return name + g(f(n)) + text_of_int(n)
}

function pick<T>(f: fn(T) -> Bool, xs: List<T>, other: T) -> T {
  for x in xs {
    if f(x) { return x }
  }
  return other
}

function twice(x: I64) -> I64 {
  return x * 2
}

function main() -> Unit
effects { io }
{
  const xs = [5, 6, 7]
  for k in list_range(1, 4) {
    const j = k * 7
    const word = "w" + text_of_int(k)
    print(text_of_int(first(fn(i: I64) -> I64 { return i * 100 + k }, 5)))
    print(text_of_int(first(fn(i: I64) -> I64 { return xs[i % 3] * j + k }, 4)))
    print(text_of_int(middle(k, fn(i: I64) -> I64 { return i * j - k }, 9)))
    print(two(fn(i: I64) -> I64 { return i + j }, k, fn(i: I64) -> Text { return word + text_of_int(i * k) }, "n"))
    print(two(twice, k, fn(i: I64) -> Text { return word + text_of_int(i) }, word))
    print(text_of_int(pick<I64>(fn(x: I64) -> Bool { return x > k + 4 }, xs, 0 - k)))
    print(pick<Text>(fn(t: Text) -> Bool { return t == word }, ["w2", "w3"], "none"))
  }
}
"#,
    );
}

#[test]
fn aot_c_records_whose_fields_are_only_read_make_no_allocation_and_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "private_records",
        r#"module private_records

type Point = record { x: I64, y: I64 }
type State = record { n: I64, half: F64, odd: Bool, name: Text, seen: List<I64> }

/// Two records trade places in each pass, so a jump moves the fields of both.
function trade(n: I64) -> I64 {
  var a = Point { x: 1, y: 2 }
  var b = Point { x: 30, y: 40 }
  for i in list_range(0, n) {
    const old = a
    a = Point { ..b, x: b.x + i }
    b = Point { ..old, y: old.y - i }
  }
  return a.x * 1000000 + a.y * 10000 + b.x * 100 + b.y
}

/// A new record replaces the one before it on one side of a branch.
function replaced(n: I64) -> I64 {
  var p = Point { x: 0, y: 1 }
  for i in list_range(0, n) {
    if i % 3 == 0 { p = Point { x: p.y, y: p.x + i } } else { p = Point { ..p, y: p.y + 1 } }
  }
  return p.x * 1000 + p.y
}

/// The copy keeps its own text and list when the first record changes.
function copied(n: I64) -> Text {
  var s = State { n: 0, half: 0.5, odd: false, name: "s", seen: [] }
  var kept = s
  for i in list_range(0, n) {
    if i == n / 2 { kept = s }
    s = State { ..s, n: s.n + i, half: s.half * 1.5, odd: !s.odd, name: s.name + text_of_int(i), seen: list_push<I64>(s.seen, i * i) }
  }
  const last = if s.odd { "odd" } else { "even" }
  return f"{s.n} {s.half} {last} {s.name} {list_length(s.seen)} / {kept.n} {kept.half} {kept.name} {list_length(kept.seen)}"
}

function early(n: I64, stop: I64) -> Text {
  var s = State { n: 0, half: 1.0, odd: true, name: "e", seen: [7, 8] }
  while s.n < n {
    if s.n == stop { return s.name + text_of_int(s.seen[0]) }
    s = State { ..s, n: s.n + 1, name: s.name + "." }
  }
  return text_of_int(list_length(s.seen))
}

/// The record leaves the function, whose caller reads one field: it returns in parts.
function escapes(n: I64) -> Point {
  var p = Point { x: n, y: 0 }
  for i in list_range(0, n) { p = Point { ..p, y: p.y + i } }
  return p
}

function main() -> Unit
effects { io }
{
  for n in [0, 1, 2, 7, 10] {
    print(text_of_int(trade(n)) + " " + text_of_int(replaced(n)) + " " + text_of_int(escapes(n).y))
    print(copied(n))
    print(early(n, 3))
  }
}
"#,
    );
    let made = code
        .matches("RiftRecord *_r = (RiftRecord *)malloc")
        .count();
    assert_eq!(made, 0, "{code}");
}

#[test]
fn aot_c_folds_of_powers_match_bytecode_at_the_ends_of_the_ranges() {
    let code = compare_aot_with_bytecode(
        "powers",
        r#"module powers

function plain(xs: List<I64>, start: I64) -> I64 {
  return list_fold<I64, I64>(xs, start, fn(total: I64, x: I64) -> I64 { return (total * 31 + x) % 1000000007 })
}

function swapped(xs: List<I64>, start: I64) -> I64 {
  return list_fold<I64, I64>(xs, start, fn(total: I64, x: I64) -> I64 { return (x + 4000000000 * total) % 97 })
}

function mapped(xs: List<I64>, start: I64) -> I64 {
  const m = 2147483647
  const ys = list_map<I64, I64>(xs, fn(x: I64) -> I64 { return (x * 3 + 1) % m })
  return list_fold<I64, I64>(ys, start, fn(total: I64, x: I64) -> I64 { return (total * 257 + x) % m })
}

/// A mapped value can be negative, so each step is taken alone.
function lowered(xs: List<I64>, start: I64) -> I64 {
  const ys = list_map<I64, I64>(xs, fn(x: I64) -> I64 { return x - 5 })
  return list_fold<I64, I64>(ys, start, fn(total: I64, x: I64) -> I64 { return (total * 31 + x) % 1009 })
}

function main() -> Unit
effects { io }
{
  var lists: List<List<I64>> = [[], [4294967295, 4294967295, 4294967295, 4294967295, 4294967295]]
  for n in list_range(1, 14) {
    var xs: List<I64> = []
    for i in list_range(0, n) { xs = list_push<I64>(xs, i * 987654321 % 4294967296) }
    lists = list_push<List<I64>>(lists, xs)
    lists = list_push<List<I64>>(lists, list_set<I64>(xs, n - 1, -3))
    lists = list_push<List<I64>>(lists, list_set<I64>(xs, n / 2, 4294967296))
    lists = list_push<List<I64>>(lists, list_set<I64>(xs, n / 3, 9007199254740993))
  }
  for xs in lists {
    for start in [0, 7, 96, 97, 1000000006, 1000000007, 2147483646, 2147483647, -1, -2000000000] {
      print(f"{plain(xs, start)} {swapped(xs, start)} {mapped(xs, start)} {lowered(xs, start)}")
    }
  }
}
"#,
    );
    assert_eq!(code.matches("uint64_t _x0 = ").count(), 3, "{code}");
}

#[test]
fn aot_c_folds_of_powers_stop_at_an_overflow() {
    let dir = common::TestDir::new("powers-stop");
    let src = dir.join("stop.rift");
    let exe = dir.join("stop");
    for item in ["9223372036854775807", "3074457345618258603"] {
        std::fs::write(
            &src,
            format!(
                r#"module stop

function main() -> Unit
effects {{ io }}
{{
  var xs = list_range(0, 9)
  xs = list_set<I64>(xs, 6, {item})
  const ys = list_map<I64, I64>(xs, fn(x: I64) -> I64 {{ return (x * 3 + 1) % 1009 }})
  print(text_of_int(list_fold<I64, I64>(ys, 5, fn(total: I64, x: I64) -> I64 {{ return (total * 31 + x) % 1009 }})))
}}
"#
            ),
        )
        .unwrap();
        let built = common::bounded("build the program", || {
            Command::new(rift_bin())
                .args(["build", "--aot-c"])
                .arg(&src)
                .arg("-o")
                .arg(&exe)
                .output()
                .unwrap()
        });
        assert!(built.status.success(), "{built:?}");
        let ran = common::bounded("run the program", || Command::new(&exe).output().unwrap());
        assert!(!ran.status.success(), "{item} did not stop");
        assert!(ran.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&ran.stderr).contains("overflow"),
            "{item}: {ran:?}"
        );
    }
}

#[test]
fn aot_c_numbers_of_a_record_in_a_list_change_in_place_and_match_bytecode() {
    let source = "module element_updates

type Row = record {
  n: I64
  x: F64
  odd: Bool
  small: U8
  name: Text
}

function row(i: I64) -> Row {
  return Row { n: i, x: 0.5, odd: false, small: 240, name: \"row\" + text_of_int(i) }
}

function show(rows: List<Row>) -> Unit
effects { io }
{
  for r in rows {
    print(r.name + \" \" + text_of_int(r.n) + \" \" + text_of_f64(r.x) + (if r.odd { \" odd \" } else { \" even \" }) + text_of_int(int_of_u8(r.small)))
  }
}

// Another name holds the list, or another list the record, in some passes.
function mixed(count: I64) -> Unit
effects { io }
{
  var rows = list_map<I64, Row>(list_range(0, 4), row)
  var held: List<Row> = []
  var kept: List<Row> = []
  for i in list_range(0, count) {
    const at = i % 4
    rows = list_update<Row>(rows, at, fn(r: Row) -> Row { return Row { ..r, n: r.n + i, odd: !r.odd, small: r.small + 1 } })
    if i % 5 == 2 { held = rows }
    rows = list_set<Row>(rows, 3 - at, Row { ..rows[3 - at], x: rows[3 - at].x * 1.5 })
    if i % 7 == 3 { kept = list_push<Row>(kept, rows[at]) }
    if i % 11 == 9 { rows = list_set<Row>(rows, 0, rows[1]) }
    const before = rows[at]
    rows = list_set<Row>(rows, at, Row { ..before, n: before.n * 2 % 1009 })
    if i % 13 == 6 { print(text_of_int(before.n) + \" \" + text_of_int(rows[at].n)) }
  }
  show(rows)
  show(held)
  show(kept)
}

function main() -> Unit
effects { io }
{
  mixed(1)
  mixed(40)
  var rows = [row(1), row(2)]
  for i in list_range(0, 4000) {
    rows = list_set<Row>(rows, i % 2, Row { ..rows[i % 2], n: rows[i % 2].n + i })
  }
  show(rows)
}
";
    let code = compare_aot_with_bytecode("element_updates", source);
    let uses = code.matches("= rift_list_own_record(&").count();
    // Not the last update of `mixed`: `before` is read after it.
    assert_eq!(uses, 3);
}

#[test]
fn aot_c_loops_that_append_through_a_pointer_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "appends",
        r#"module appends

type State = record { n: I64, seen: List<I64>, name: Text }

function sum(xs: List<I64>) -> I64 {
  return list_fold<I64, I64>(xs, 0, fn(a: I64, b: I64) -> I64 { return a * 7 % 1000003 + b })
}

/// The caller still holds the list, so the first append copies it.
function given(xs: List<I64>, n: I64) -> List<I64> {
  var out = xs
  var i = 0
  while list_length(out) < n {
    if i % 3 != 1 { out = list_push(out, i) }
    i = i + 1
  }
  return out
}

/// The inner loop leaves by `break`, and the outer one by `return`.
function nested(n: I64) -> List<I64> {
  var out: List<I64> = []
  for i in list_range(0, n) {
    for j in list_range(0, 9) {
      if j > i { break }
      out = list_push(out, i * j)
    }
    if list_length(out) > 30 { return out }
    out = list_push(out, -i)
  }
  return out
}

function in_record(n: I64) -> Text {
  var s = State { n: 0, seen: [], name: "s" }
  for i in list_range(0, n) {
    const before = list_length(s.seen)
    s = State { ..s, n: s.n + before, seen: list_push(s.seen, i * i) }
    if i == 11 { s = State { ..s, name: s.name + "!" } }
  }
  return f"{s.n} {sum(s.seen)} {s.name}"
}

/// The list is given up in the loop, so each append uses the header.
function reset(n: I64) -> Text {
  var s = State { n: 0, seen: [], name: "r" }
  for i in list_range(0, n) {
    s = State { ..s, seen: list_push(s.seen, i) }
    if i % 5 == 4 { s = State { ..s, n: s.n + sum(s.seen), seen: [] } }
  }
  return f"{s.n} {list_length(s.seen)}"
}

function kinds(n: I64) -> Text {
  var flags: List<Bool> = []
  var bytes: List<U8> = []
  var halves: List<F64> = []
  var texts: List<Text> = []
  var rows: List<List<I64>> = []
  for i in list_range(0, n) {
    if i % 2 == 0 {
      flags = list_push(flags, i % 3 == 0)
      halves = list_push(halves, f64_of_int(i) * 0.5)
    }
    bytes = list_push(bytes, u8_wrap(i * 100))
    texts = list_push(texts, "t" + text_of_int(i))
    rows = list_push(rows, [i, i + 1])
  }
  var out = text_join(texts, "")
  for x in flags { out = out + if x { "t" } else { "f" } }
  for x in bytes { out = out + " " + text_of_int(int_of_u8(x)) }
  for x in halves { out = out + " " + text_of_f64(x) }
  for x in rows { out = out + " " + text_of_int(sum(x)) }
  return out
}

function main() -> Unit
effects { io }
{
  const start = [5, 6, 7]
  for n in [0, 1, 2, 4, 5, 17, 40] {
    const more = given(start, n)
    print(f"{sum(more)} {list_length(more)} {sum(start)} {sum(nested(n))} {in_record(n)} {reset(n)}")
    print(kinds(n))
  }
}
"#,
    );
    // One in each of `given`, `nested`, and `in_record`, and five in `kinds`.
    assert_eq!(code.matches("RiftList *_list_").count(), 8, "{code}");
}

#[test]
fn aot_c_repeated_parse_and_code_views_match_bytecode() {
    let code = compare_aot_with_bytecode(
        "temporary_inputs",
        r#"module temporary_inputs

function read(text: Text) -> I64 {
  const codes = text_codes(text)
  const n = list_length<I64>(codes)
  if n == 0 { return 0 }
  return codes[n - 1] + codes[0]
}

function decode(data: Bytes, n: I64) -> Text {
  return text_of_bytes_lossy(bytes_slice(data, 0, n))
}

function keep(lines: List<Text>) -> Json {
  var saved = Json.Null
  for line in lines {
    match json_parse(line) {
      Ok(value) => { saved = value }
      Err(_) => {}
    }
  }
  return saved
}

function main() -> Unit
effects { io }
{
  const big = text_join(list_map<I64, Text>(list_range(0, 9000), fn(i: I64) -> Text { return text_of_int(i) + "abcdefghij" }), "")
  const lines = ["{\"n\":1}", "{\"n\":", "{\"n\":2,\"n\":3}", "{}", "{\"x\":\"" + big + "\",\"n\":4}", "[]", "{\"n\":5}"]
  for line in lines {
    match json_parse(line) {
      Ok(Json.Object(fields)) => {
        match map_get<Text, Json>(fields, "n") {
          Some(Json.Int(value)) => print(text_of_int(value))
          _ => print("missing")
        }
      }
      _ => print("other")
    }
  }
  print(json_text(keep(lines)))
  for text in ["", "first", "abcé", "🍏", text_of_codes([0, 65, 0])] {
    print(text_of_int(read(text)))
  }
  const data = bytes_of_text("aéb🍏")
  for n in list_range(0, bytes_length(data) + 1) {
    print(decode(data, n))
  }
}
"#,
    );
    for marker in [
        "rift_region_reset(&_json_pool)",
        " = rift_json_parse(v",
        " = rift_code_view(v",
        " = rift_decode_slice(v",
    ] {
        assert!(code.contains(marker), "missing {marker}");
    }
}

#[test]
fn aot_c_modular_sums_keep_observed_remainders_and_skip_empty_loops() {
    compare_aot_with_bytecode(
        "bounded_sums",
        r#"module bounded_sums

function main() -> Unit
effects { io }
{
  const bytes = bytes_of_text("étest")
  var sum = 13
  var other = 4
  var i = 0
  while i < 6 {
    sum = (sum + (i + 1) * int_of_u8(bytes[i])) % 17
    other = (i * 7 + other) % 3
    i = i + 1
  }
  print(text_of_int(sum * 10 + other))
  var trace = 0
  var seen = 0
  var j = 0
  while j < 8 {
    seen = (seen + j * 2) % 7
    trace = trace * 10 + seen
    j = j + 1
  }
  print(text_of_int(trace + seen))
  var start = 77
  var k = 0
  while k < 0 {
    start = (start + k) % 3
    k = k + 1
  }
  print(text_of_int(start))
}
"#,
    );
}

#[test]
fn refined_constructors_and_static_handlers_agree_across_targets() {
    let source = r#"module ranges

type Port = refined I64(1, 65535)
type Octet = refined U8(1, 254)
type Offset = refined I32(-2147483648, -1)
type Address = refined U32(2147483648, 4294967295)

function fixed() -> I64 { return 2 }

function divide(n: I64) -> I64 {
  match Port(n) {
    Some(p) => return 100 / p.value
    None => return -1
  }
}

function main() -> Unit
effects { io }
handle now_ms = fixed
{
  match Octet(254) {
    Some(v) => print(text_of_int(int_of_u8(v.value)))
    None => print("invalid")
  }
  match Offset(-2147483648) {
    Some(v) => print(text_of_int(int_of_i32(v.value)))
    None => print("invalid")
  }
  match Address(4294967295) {
    Some(v) => print(text_of_int(int_of_u32(v.value)))
    None => print("invalid")
  }
  if Octet(255) == None && Offset(0) == None && Address(2147483647) == None { print("rejected") }
  print(text_of_int(divide(0)))
  print(text_of_int(divide(1)))
  print(text_of_int(divide(65535)))
  print(text_of_int(divide(65536)))
  print(text_of_int(divide(now_ms())))
  const key = text_of_int(now_ms())
  const m = map_set<Text, I64>(map_empty<Text, I64>(), key, 42)
  print(text_of_int(map_size<Text, I64>(map_remove<Text, I64>(m, key))) + key)
}
"#;
    let expected = "254\n-2147483648\n4294967295\nrejected\n-1\n100\n0\n-1\n50\n02\n";
    let dir = common::TestDir::new("checked-range");
    let src = dir.join("ranges.rift");
    std::fs::write(&src, source).unwrap();
    let checked = Command::new(rift_bin())
        .args(["check", "--deny-open"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let output = Command::new(rift_bin())
        .args(["run", "--deny-effect", "clock"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, expected.as_bytes());
    compare_aot_with_bytecode("ranges", source);
    check_wasm_output(&src, expected);
}

#[test]
fn rlog_filters_and_groups_streams_in_the_vm_and_compiled_binary() {
    let dir = common::TestDir::new("rlog");
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tools/rift-log");
    let exe = dir.join("rlog");
    let built = Command::new(rift_bin())
        .args(["build", "--aot-c", "--deny-open"])
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let input = dir.join("events.jsonl");
    let rows = r#"{"ok":false,"http":{"code":503}}
{"ok":true,"http":{"code":200}}
{"ok":false,"http":{"code":500}}
{"ok":false,"http":{"code":503}}
{"ok":false,"http":{"code":null}}
{"ok":false}"#;
    for compiled in [false, true] {
        let run = |raw: &str, args: &[&str], status: i32, stdout: &str, err: &str| {
            std::fs::write(&input, raw).unwrap();
            let mut cmd = if compiled {
                Command::new(&exe)
            } else {
                let mut cmd = Command::new(rift_bin());
                cmd.arg("run").arg(&source).arg("--");
                cmd
            };
            let output = common::bounded("rlog", || {
                cmd.args(args)
                    .stdin(std::fs::File::open(&input).unwrap())
                    .output()
                    .unwrap()
            });
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(status), "{cmd:?}: {stderr}");
            assert_eq!(output.stdout, stdout.as_bytes(), "{cmd:?}");
            assert!(stderr.contains(err), "{cmd:?}: {stderr}");
        };
        run(
            rows,
            &[
                "--where",
                "ok",
                "false",
                "--count-by",
                "http.code",
                "--limit",
                "2",
            ],
            0,
            "{\"key\":503,\"count\":2}\n{\"key\":500,\"count\":1}\n",
            "",
        );
        run(
            rows,
            &["--select", "http.code"],
            0,
            "503\n200\n500\n503\nnull\n",
            "",
        );
        run("42\r\nbad", &["--limit", "1"], 0, "42\n", "");
        run("\ninvalid", &[], 1, "", "line 2");
        run("", &["--limit", "0"], 2, "", "limit must be");
    }
}

/// Builds `src` with `--wasm --js` and the entry `entry`, and gives the path of the module.
fn build_js(src: &std::path::Path, entry: &str) -> PathBuf {
    let wasm = src.with_extension("wasm");
    let build = common::bounded("rift build --wasm --js", || {
        Command::new(rift_bin())
            .args(["build", "--wasm", "--js", "--entry", entry])
            .arg(src)
            .arg("-o")
            .arg(&wasm)
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "wasm --js build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    src.with_extension("mjs")
}

/// Runs `script` in Node.js with `instantiate` of the module in scope, when Node.js is there.
fn run_js(module: &std::path::Path, script: &str) {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let script = format!(
        "import assert from 'node:assert/strict';\nimport {{ pathToFileURL }} from 'node:url';\nconst {{ instantiate }} = await import(pathToFileURL({:?}).href);\n{script}",
        module.to_str().unwrap()
    );
    let run = common::bounded("node", || {
        Command::new("node")
            .args(["--input-type=module", "-e", &script])
            .output()
            .unwrap()
    });
    assert!(
        run.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn wasm_js_names_no_parameter_with_a_word_of_javascript_or_of_the_wrapper() {
    let dir = common::TestDir::new("build-wasm-words");
    let src = dir.join("words.rift");
    std::fs::write(
        &src,
        r#"module words

function words(arguments: I64, eval: I64, class: I64, new: I64, this: I64, raw: I64, memory: I64, dv: I64) -> I64 {
  return arguments + 2 * eval + 4 * class + 8 * new + 16 * this + 32 * raw + 64 * memory + 128 * dv
}

function similar(raw_0: Text, raw: Text, _raw: Text) -> Text {
  return raw_0 + raw + _raw
}
"#,
    )
    .unwrap();
    let module = build_js(&src, "words");
    run_js(
        &module,
        r#"
const m = await instantiate();
assert.equal(m.words(1n, 1n, 1n, 1n, 1n, 1n, 1n, 1n), 255n);
assert.equal(m.words(0n, 0n, 0n, 0n, 0n, 1n, 0n, 1n), 160n);
assert.equal(m.similar("a", "b", "c"), "abc");
"#,
    );
}

#[test]
fn wasm_with_a_module_as_the_entry_exports_the_functions_of_that_module_alone() {
    let dir = common::TestDir::new("build-wasm-module-entry");
    let api = dir.join("api.rift");
    std::fs::write(
        &api,
        "module api\n\nfunction twice(x: I64) -> I64 {\n  return helper.add(x, x)\n}\n\nfunction same<T>(x: T) -> T {\n  return x\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("helper.rift"),
        "module helper\n\nfunction add(a: I64, b: I64) -> I64 {\n  return a + b\n}\n",
    )
    .unwrap();
    let text = std::fs::read_to_string(&api).unwrap();
    std::fs::write(
        &api,
        text.replace("module api\n", "module api\n\nimport helper\n"),
    )
    .unwrap();
    let wasm = dir.join("api.wasm");
    let build = |entry: &str| {
        Command::new(rift_bin())
            .args(["build", "--wasm", "--js", "--entry", entry])
            .arg(&*dir)
            .arg("-o")
            .arg(&wasm)
            .output()
            .unwrap()
    };
    let done = build("api");
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    run_js(
        &wasm.with_extension("mjs"),
        r#"
const m = await instantiate();
assert.equal(m.twice(21n), 42n);
assert.deepEqual(Object.keys(m).filter((k) => !k.startsWith("$")), ["memory", "raw", "twice"]);
"#,
    );
    let none = build("nothing");
    assert!(!none.status.success());
    assert!(
        String::from_utf8_lossy(&none.stderr).contains("there is no module `nothing`"),
        "{}",
        String::from_utf8_lossy(&none.stderr)
    );
}

#[test]
fn wasm_calls_c_functions_that_the_host_gives() {
    let dir = common::TestDir::new("build-wasm-c-functions");
    let src = dir.join("host.rift");
    std::fs::write(
        &src,
        r#"module host

extern "C" "libhost" "h_sum" function sum(a: I64, b: I32, c: U8, d: U32, e: U64, f: F64, g: Bool) -> F64
effects { ffi }

extern "C" "libhost" function h_i64(x: I64) -> I64
effects { ffi }

extern "C" "libhost" function h_u64(x: U64) -> U64
effects { ffi }

extern "C" "libhost" function h_u8(x: U8) -> U8
effects { ffi }

extern "C" "libhost" function h_not(x: Bool) -> Bool
effects { ffi }

extern "C" "libhost" function h_text(x: Text) -> Text
effects { ffi }

extern "C" "libhost" function h_find(x: Text) -> Option<Text>
effects { ffi }

extern "C" "libhost" function h_bytes(x: Bytes, length: I64) -> I32
effects { ffi }

extern "C" "libother" function o_note(x: Text) -> Unit
effects { ffi }

function all() -> Text
effects { ffi }
{
  const total = sum(-1, -2, 255, 4000000000, 18446744073709551615, 0.5, true)
  const found = match h_find("yes") {
    Some(text) => text
    None => "none"
  }
  const lost = match h_find("no") {
    Some(text) => text
    None => "none"
  }
  return f"{total} {h_i64(-9)} {h_u64(18446744073709551615) == 18446744073709551615} {h_u8(200)} {h_not(true)} {h_text("é😀")} {found} {lost}"
}

/// Uses each value after the call, so that the call must not take it.
function churn(rounds: I64) -> I64
effects { ffi }
{
  var total = 0
  for i in list_range(0, rounds) {
    const text = "note " + text_of_int(i)
    o_note(text)
    var data = bytes_of_text(text)
    data = bytes_push(data, 7)
    total += int_of_i32(h_bytes(data, bytes_length(data)))
    match h_find(text) {
      Some(found) => total += text_length(found) + text_length(text)
      None => total += bytes_length(data)
    }
  }
  return total
}
"#,
    )
    .unwrap();
    let module = build_js(&src, "host");
    let types = std::fs::read_to_string(src.with_extension("d.ts")).unwrap();
    assert!(
        types.contains("h_find\"(x: string): string | null | undefined;"),
        "{types}"
    );
    assert!(types.contains("libraries?: Libraries;"), "{types}");
    run_js(
        &module,
        r#"
await assert.rejects(instantiate(undefined, { libraries: { libhost: {} } }), /h_sum of libhost.*o_note of libother/);
const seen = [];
const notes = [];
let data;
const libhost = {
  h_sum(...args) { seen.push(args); return args.length + args[5]; },
  h_i64: (x) => Number(x) * 2,
  h_u64: (x) => x,
  h_u8: (x) => x + 100,
  h_not: (x) => !x,
  h_text: (x) => x + "!",
  h_find: (x) => (x === "no" ? null : x + "?"),
  h_bytes(x, length) { data = Array.from(x); assert.equal(BigInt(x.length), length); return x[x.length - 1]; },
};
const m = await instantiate(undefined, { libraries: { libhost, libother: { o_note: (x) => { notes.push(x); } } } });
assert.equal(m.all(), "7.5 -18 true 44 false é😀! yes? none");
assert.deepEqual(seen, [[-1n, -2, 255, 4000000000, 18446744073709551615n, 0.5, true]]);
assert.equal(m.churn(3n), 3n * (7n + 7n + 6n));
assert.deepEqual(notes, ["note 0", "note 1", "note 2"]);
assert.deepEqual(data, [110, 111, 116, 101, 32, 50, 7]);
m.churn(1000n);
const before = m.memory.buffer.byteLength;
for (let i = 0; i < 20; i++) m.churn(1000n);
assert.equal(m.memory.buffer.byteLength, before);
"#,
    );
}

#[test]
fn wasm_refuses_two_declarations_of_a_c_function_with_different_types() {
    let dir = common::TestDir::new("build-wasm-c-twice");
    let src = dir.join("twice.rift");
    std::fs::write(
        &src,
        "module twice\n\nextern \"C\" \"libhost\" \"h\" function one(x: I64) -> I64\neffects { ffi }\n\nextern \"C\" \"libhost\" \"h\" function two(x: F64) -> I64\neffects { ffi }\n\nfunction both() -> I64\neffects { ffi }\n{\n  return one(1) + two(1.0)\n}\n",
    )
    .unwrap();
    let build = Command::new(rift_bin())
        .args(["build", "--wasm"])
        .arg(&src)
        .arg("-o")
        .arg(dir.join("twice.wasm"))
        .output()
        .unwrap();
    assert!(!build.status.success());
    let message = String::from_utf8_lossy(&build.stderr);
    assert!(
        message
            .contains("two declarations of the C function `h` of `libhost` with different types"),
        "{message}"
    );
}

/// JavaScript has its own reference to a handle, whether the function it passes the handle to
/// takes the value or reads it.
#[test]
fn wasm_js_keeps_a_handle_until_javascript_gives_it_up() {
    let dir = common::TestDir::new("build-wasm-handles");
    let src = dir.join("handles.rift");
    std::fs::write(
        &src,
        r#"module handles

type Session<S> = record {
  state: S
  seen: Map<I64, S>
}

function start(name: Text) -> Session<Text> {
  var seen: Map<I64, Text> = map_empty()
  for i in list_range(0, 2000) { seen = map_set(seen, i, name) }
  return Session<Text> { state: name, seen: seen }
}

/// Takes the session and changes one entry.
function step(s: Session<Text>, key: I64, text: Text) -> Session<Text> {
  return Session<Text> { state: text, seen: map_set(s.seen, key, text) }
}

/// Only reads the session.
function get(s: Session<Text>, key: I64) -> Text {
  return s.state + ":" + map_get_or(s.seen, key, "")
}

function checked(s: Session<Text>, ok: Bool) -> Result<Session<Text>, Text> {
  return if ok { Ok(s) } else { Err("refused") }
}

function adder(k: I64) -> fn(I64) -> I64 {
  return fn(x: I64) -> I64 { return x + k }
}

function apply(f: fn(I64) -> I64, x: I64) -> I64 {
  return f(x)
}
"#,
    )
    .unwrap();
    let module = build_js(&src, "handles");
    run_js(
        &module,
        r#"
const m = await instantiate();
const count = (h) => new DataView(m.memory.buffer).getInt32(h, true);
const first = m.start("a");
assert.equal(count(first), 1);
// A function that takes the value and one that reads it leave the handle as it was.
const second = m.step(first, 5n, "b");
for (let i = 0; i < 10; i++) {
  assert.equal(m.get(first, 5n), "a:a");
  assert.equal(m.get(second, 5n), "b:b");
}
assert.equal(count(first), 1);
const same = m.checked(first, true);
assert.equal(same.ok, true);
assert.equal(same.value, first);
assert.equal(count(first), 2);
m.$release(same.value);
assert.deepEqual(m.checked(first, false), { ok: false, error: "refused" });
assert.equal(count(first), 1);
m.$release(first);

const add = m.adder(42n);
for (let i = 0n; i < 50n; i++) assert.equal(m.apply(add, i), 42n + i);
assert.equal(count(add), 1);
assert.throws(() => m.apply(undefined, 1n), /expected a handle/);

// A given session changes in place: many steps use the memory of one.
let s = m.$give(second);
for (let i = 0; i < 100; i++) s = m.$give(m.step(s, BigInt(i), "c"));
const before = m.memory.buffer.byteLength;
const start = performance.now();
for (let i = 0; i < 20000; i++) s = m.$give(m.step(s, BigInt(i % 2000), "d" + i));
assert.equal(m.memory.buffer.byteLength, before);
assert.equal(m.get(s, 1999n), "d19999:d19999");
"#,
    );
}

#[test]
fn wasm_that_calls_a_function_value_and_makes_none_is_valid() {
    let dir = common::TestDir::new("build-wasm-empty-table");
    let src = dir.join("calls.rift");
    std::fs::write(
        &src,
        r#"module calls

function twice(x: I64, f: fn(I64) -> I64) -> I64 { return f(f(x)) }

function plain(x: I64) -> I64 { return x + 1 }
"#,
    )
    .unwrap();
    let module = build_js(&src, "calls");
    run_js(
        &module,
        "const m = await instantiate();\nassert.equal(m.plain(1n), 2n);",
    );
}

#[test]
fn wasm_gives_up_the_arguments_of_a_function_value_that_only_reads_them() {
    let dir = common::TestDir::new("build-wasm-reading-callbacks");
    let src = dir.join("reads.rift");
    std::fs::write(
        &src,
        r#"module reads

function rows(n: I64) -> List<List<I64>> {
  var out: List<List<I64>> = []
  for i in list_range(0, n) { out = list_push(out, [i, i]) }
  return out
}

function is_long(row: List<I64>) -> Bool { return list_length(row) > 1 }

function once(row: List<I64>, f: fn(List<I64>) -> I64) -> I64 { return f(row) }

function filtered(n: I64) -> I64 {
  return list_length(list_filter(rows(n), fn(row: List<I64>) -> Bool { return list_length(row) > 0 }))
}

function named(n: I64) -> I64 { return list_length(list_filter(rows(n), is_long)) }

function mapped(n: I64) -> I64 {
  return list_length(list_map(rows(n), fn(row: List<I64>) -> I64 { return list_length(row) }))
}

function captured(n: I64) -> I64 {
  const all = rows(n)
  return list_length(list_filter(rows(n), fn(row: List<I64>) -> Bool { return list_length(row) < list_length(all) }))
}

function searched(n: I64) -> I64 {
  return if list_any(rows(n), fn(row: List<I64>) -> Bool { return list_length(row) > 9 }) { 0 } else { n }
}

function direct(n: I64) -> I64 {
  return once(list_range(0, n), fn(row: List<I64>) -> I64 { return list_length(row) })
}
"#,
    )
    .unwrap();
    let module = build_js(&src, "reads");
    run_js(
        &module,
        r#"
for (const name of ["filtered", "named", "mapped", "captured", "searched", "direct"]) {
  const m = await instantiate();
  for (let i = 0; i < 20; i++) assert.equal(m[name](50n), 50n, name);
  const before = m.memory.buffer.byteLength;
  for (let i = 0; i < 2000; i++) m[name](50n);
  assert.equal(m.memory.buffer.byteLength, before, `${name} keeps memory`);
}
"#,
    );
}

#[test]
fn a_loop_that_takes_its_remainder_late_still_reserves_room_for_its_list() {
    let source = r#"module sums
function fill(xs: List<I64>, m: I64) -> I64 {
  var out: List<I64> = []
  var sum = 0
  for x in xs {
    sum = (sum + x * m) % 1009
    out = list_push(out, x * 3)
  }
  return sum + list_length(out) + out[list_length(out) - 1]
}
function main() -> Unit effects { io } {
  print(text_of_int(fill([5, -7, 11, 900], 41)) + " " + text_of_int(fill([-1, -2], 700)))
}
"#;
    let c = compare_aot_with_bytecode("sums", source);
    if common::audits_proofs() {
        return;
    }
    let room = |l: &str| l.contains("int64_t _n = rift_list_len(v");
    assert!(c.lines().any(room), "{c}");
    // The loop changed: it has the remainder on a side of its own.
    assert!(c.lines().any(|l| l.starts_with("  RIFT_STAY(")), "{c}");
}

#[test]
fn lists_and_sums_after_a_late_remainder_keep_the_code_that_was_theirs() {
    let source = r#"module after
function f(xs: List<I64>, m: I64) -> I64 {
  var sum = 0
  for x in xs { sum = (sum + x * m) % 1009 }
  var other = 3
  for x in xs { other = (other + x) % 77 }
  const k = m * 3 + 1
  const label = text_of_int(k)
  var out: List<I64> = []
  for x in xs { out = list_push(out, x * k) }
  var more: List<F64> = []
  for x in xs { more = list_push(more, f64_of_int(x + sum)) }
  var reduced = 5
  for i in list_range(0, 13) { reduced = (reduced + i) % 13 }
  return sum + other + list_length(out) + out[1] + int_of_f64(more[2]) + text_length(label) + reduced
}
function main() -> Unit effects { io } {
  print(text_of_int(f([5, -7, 11, 900], 41)) + " " + text_of_int(f([1, 2, 3], 0 - 9)))
}
"#;
    let c = compare_aot_with_bytecode("after", source);
    if common::audits_proofs() {
        return;
    }
    for kind in ["LK_INT", "LK_F64"] {
        let room = |l: &str| l.contains("_n = rift_list_len(v") && l.contains(kind);
        assert!(c.lines().any(room), "{kind}: {c}");
    }
    let subtracts = |l: &str| l.starts_with("  v") && l.contains(" >= v") && l.contains(" ? v");
    assert!(c.lines().any(subtracts), "{c}");
    assert!(c.lines().any(|l| l.starts_with("  RIFT_STAY(")), "{c}");
}

#[test]
fn loops_over_ranges_agree_across_targets_and_make_no_list() {
    let source = r#"module ranges
type Account = record { balance: I64, history: List<I64> }
function longest(limit: I64) -> I64 {
  var seen = 0
  for i in list_range(limit, 9223372036854775807) {
    if i > limit + 2 { break }
    seen = i
  }
  return seen
}
function main() -> Unit effects { io } {
  var account = Account { balance: 1, history: [] }
  for i in list_range(2, 14) {
    account = Account { ..account, balance: (account.balance + i) % 13, history: list_push(account.history, i * i) }
  }
  print(text_of_int(account.balance) + " " + text_of_int(list_fold(account.history, 0, fn(a: I64, b: I64) -> I64 { return a + b })))
  var below = 5
  for i in list_range(-4, 3) {
    below = (below + i) % 7
  }
  print(text_of_int(below))
  // The last number added is the divisor, and then one more than it.
  var edge = Account { balance: 8, history: [] }
  for i in list_range(3, 10) { edge = Account { ..edge, balance: (edge.balance + i) % 9 } }
  var past = Account { balance: 8, history: [] }
  for i in list_range(3, 11) { past = Account { ..past, balance: (past.balance + i * 2) % 9 } }
  print(text_of_int(edge.balance) + " " + text_of_int(past.balance))
  for _ in list_range(3, -3) { print("never") }
  print(text_of_int(longest(-9)) + " " + text_of_int(longest(9223372036854775800)))
}
"#;
    let c = compare_aot_with_bytecode("ranges", source);
    let calls = c.matches("rift_list_range(").count();
    assert_eq!(calls, 1, "only the definition of the runtime function: {c}");
    // The loop that pushes once in each pass still reserves the room for its 12 items,
    // and still reduces a balance below 13 with one subtraction.
    assert!(c.contains("int64_t _n = 12;"), "{c}");
    let subtracts = |l: &str| l.starts_with("  v") && l.contains(" >= v") && l.contains(" ? v");
    assert!(c.lines().any(subtracts), "{c}");
    let dir = common::TestDir::new("build-wasm-ranges");
    let src = dir.join("ranges.rift");
    std::fs::write(&src, source).unwrap();
    check_wasm_output(&src, "0 818\n-2\n5 4\n-7 9223372036854775802\n");
}

#[test]
fn a_built_in_function_is_a_function_value_on_all_targets() {
    let source = r#"module refs

function apply<A, B>(f: fn(A) -> B, x: A) -> B { return f(x) }

/// The call goes through a function value that the compiler cannot see.
function choose(short: Bool) -> fn(Text) -> Text {
  return if short { text_trim } else { text_upper_ascii }
}

function each(xs: List<Text>, f: fn(Text) -> Unit effects { io }) -> Unit
effects { io }
{
  for x in xs { f(x) }
}

function show(xs: List<I64>) -> Text {
  return text_join(list_map<I64, Text>(xs, text_of_int), ",")
}

function main() -> Unit
effects { io }
{
  const xs = [3, 1, 2]
  print(show(xs))
  for i in list_range(0, 2) { print("[" + apply(choose(i == 0), "  Ab ") + "]") }
  each(["one", "two"], print)
  print(show(list_map([bytes_of_text("ab"), bytes_empty()], bytes_length)))
  print(show(list_map([u8_wrap(7), u8_wrap(300)], int_of_u8)))
  print(text_of_f64(apply(f64_sqrt, 2.25)) + " " + text_of_int(apply(text_length, "héllo")))
  const data = bytes_of_text("x")
  const push: fn(Bytes, U8) -> Bytes = bytes_push
  print(text_of_int(bytes_length(push(push(data, 65), 66))) + " " + text_of_int(bytes_length(data)))
  const both = [int_max, int_min]
  for f in both { print(text_of_int(f(4, 9))) }
  const read: fn(Bytes, I64) -> I64 = bytes_u16_le
  print(text_of_int(read(bytes_of_text("abc"), 1)))
  match apply(int_of_text, "42") { Some(n) => print(text_of_int(n)) None => print("none") }
  match apply(int_of_text, "x") { Some(n) => print(text_of_int(n)) None => print("none") }
}
"#;
    let expected = "3,1,2\n[Ab]\n[  AB ]\none\ntwo\n2,0\n7,44\n1.5 5\n3 1\n9\n4\n25442\n42\nnone\n";
    assert!(!compare_aot_with_bytecode("refs", source).is_empty());
    let dir = common::TestDir::new("built-in-values");
    let src = dir.join("refs.rift");
    std::fs::write(&src, source).unwrap();
    check_wasm_output(&src, expected);
}

#[test]
fn static_handlers_pass_replacements_to_other_functions_on_all_targets() {
    let source = r#"module handlers
function live() -> I64 effects { clock } { return now_ms() }
function read(clock: fn() -> I64) -> I64 effects { ..clock } { return clock() }
function serve(clock: fn() -> I64) -> I64 effects { ..clock } { return read(clock) }
function fixed() -> I64 { return 17 }

function main() -> Unit
effects { io }
handle live = fixed
handle now_ms = fixed
{ print(text_of_int(serve(live) + serve(now_ms) + live())) }
"#;
    let dir = common::TestDir::new("service-handlers");
    let src = dir.join("handlers.rift");
    std::fs::write(&src, source).unwrap();
    let output = Command::new(rift_bin())
        .args(["run", "--deny-effect", "clock"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"51\n");
    compare_aot_with_bytecode("handlers", source);
    check_wasm_output(&src, "51\n");
}

#[test]
fn static_linking_requires_a_hosted_c_executable() {
    let dir = common::TestDir::new("static-output");
    for flags in [
        &["-o", "bundle"][..],
        &["--wasm", "-o", "app.wasm"],
        &["--freestanding", "-o", "app.o"],
        &["--emit-c", "app.c"],
    ] {
        let out = Command::new(rift_bin())
            .current_dir(&dir)
            .args(["build", "--static"])
            .args(flags)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("`--static` requires"), "{err}");
    }
}

#[cfg(unix)]
#[test]
fn static_linking_is_explicit_and_never_retries_a_failed_link() {
    use std::os::unix::fs::PermissionsExt;
    let dir = common::TestDir::new("static-link");
    let src = dir.join("demo.rift");
    std::fs::write(&src, "module demo\nfunction main() -> Unit { }\n").unwrap();
    let cc = dir.join("cc");
    std::fs::write(&cc, "#!/bin/sh\necho call >> args\nprintf '%s\\n' \"$@\" >> args\necho failed-link >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
    for static_link in [true, false] {
        std::fs::write(dir.join("args"), "").unwrap();
        let mut cmd = Command::new(rift_bin());
        cmd.current_dir(&dir)
            .env("CC", &cc)
            .args(["build", "demo.rift", "--aot-c", "-o", "demo"]);
        if static_link {
            cmd.arg("--static");
        }
        let output = cmd.output().unwrap();
        assert!(!output.status.success());
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains("failed-link"), "{err}");
        let args = std::fs::read_to_string(dir.join("args")).unwrap();
        assert_eq!(args.lines().filter(|&a| a == "call").count(), 1);
        assert_eq!(args.lines().any(|a| a == "-static"), static_link);
    }
}

/// Every text is UTF-8. A compiled program refuses other bytes where the interpreter does.
#[cfg(unix)]
#[test]
fn a_compiled_program_refuses_text_from_outside_that_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let bad = std::ffi::OsStr::from_bytes(b"w\xe9z");
    let dir = common::TestDir::new("outside-text");
    let src = dir.join("outside.rift");
    let exe = dir.join("outside");
    std::fs::write(
        &src,
        r#"module outside

function main() -> Unit
effects { env, fs, io }
{
  match env_get("RIFT_TEST_TEXT") { Some(t) => print("some " + t) None => print("none") }
  match dir_list("names") {
    Ok(names) => print(text_join(names, ","))
    Err(e) => print(if text_ends_with(e, "is not UTF-8 text") { "refused" } else { e })
  }
  match read_line() { Some(t) => print("line " + t) None => print("end") }
  print(text_join(program_args(), ","))
}
"#,
    )
    .unwrap();
    let names = dir.join("names");
    std::fs::create_dir(&names).unwrap();
    // The file system of macOS refuses such a name.
    let _ = std::fs::write(names.join(bad), "");
    let build = Command::new(rift_bin())
        .args(["build", "--aot-c"])
        .args([&src, std::path::Path::new("-o"), &exe])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = |mut command: Command, line: &[u8], env: &std::ffi::OsStr| {
        let mut child = command
            .current_dir(&*dir)
            .env("RIFT_TEST_TEXT", env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // A program that stopped before it read leaves a closed pipe.
        let _ = std::io::Write::write_all(&mut child.stdin.take().unwrap(), line);
        let out = common::bounded("the program", || child.wait_with_output().unwrap());
        (
            out.status.success(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    let interpreted = || {
        let mut c = Command::new(rift_bin());
        c.arg("run").arg(&src);
        c
    };
    let good = std::ffi::OsStr::new("wéz");
    for (line, env) in [
        ("wéz\n".as_bytes(), good),
        (b"ok\r\n", bad),
        (b"w\xe9z\n", good),
        (b"w\xc3", good),
    ] {
        let a = run(interpreted(), line, env);
        let b = run(Command::new(&exe), line, env);
        assert_eq!((a.0, &a.1), (b.0, &b.1), "{line:?}: {} {}", a.2, b.2);
        assert_eq!(a.0, std::str::from_utf8(line).is_ok());
        if !a.0 {
            let message = "cannot read standard input: stream did not contain valid UTF-8";
            assert!(
                a.2.contains(message) && b.2.contains(message),
                "{} {}",
                a.2,
                b.2
            );
        }
    }
    // The interpreter reads its arguments before the program starts, a compiled program when
    // it asks for them.
    let mut with_args = interpreted();
    with_args.args(["--", "ok"]).arg(bad);
    let (ok, _, error) = run(with_args, b"ok\n", good);
    assert!(
        !ok && error.contains("argument 5 is not UTF-8 text"),
        "{error}"
    );
    let mut with_args = Command::new(&exe);
    with_args.arg("ok").arg(bad);
    let (ok, _, error) = run(with_args, b"ok\n", good);
    assert!(
        !ok && error.contains("program argument 2 is not UTF-8 text"),
        "{error}"
    );
}

/// The result of a C function can be a part of its argument.
#[cfg(unix)]
#[test]
fn a_text_that_a_c_function_returns_is_copied_before_its_argument_is_dropped() {
    let source = r#"module returned

extern "C" "libc" function strstr(text: Text, part: Text) -> Option<Text>
effects { ffi }

extern "C" "libc" function strpbrk(text: Text, any: Text) -> Text
effects { ffi }

function main() -> Unit
effects { ffi, io }
{
  for i in list_range(0, 50) {
    const long = "a text that needs memory of its own, number " + text_of_int(i)
    match strstr(long + " and more", "number") { Some(t) => print(t) None => print("none") }
    print(strpbrk(long + "!", "0123456789"))
  }
}
"#;
    let code = compare_aot_with_bytecode("returned", source);
    let calls: Vec<_> = code.match_indices("const char *_s = ").collect();
    assert_eq!(calls.len(), 2);
    for (at, _) in calls {
        let block = code[at..].split_once("\n  }").unwrap().0;
        let copied = block.find("strlen(_s)").or(block.find("rift_val_opt_text"));
        assert!(
            copied.unwrap() < block.find("rift_drop").unwrap(),
            "{block}"
        );
    }
}

/// SipHash-1-3 of `bytes` under the key of two zero words, by Rust's own code.
fn sip_of_zero_key(bytes: &[u8]) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

#[cfg(unix)]
#[test]
fn a_compiled_program_hashes_map_keys_with_siphash_under_a_key_of_its_process() {
    let dir = common::TestDir::new("aot-siphash");
    let src = dir.join("app.rift");
    std::fs::write(
        &src,
        r#"module app

function main() -> Unit
effects { io }
{
  print(text_of_int(map_size<Text, I64>(map_set<Text, I64>(map_empty<Text, I64>(), "a", 1))))
}
"#,
    )
    .unwrap();
    let app = dir.join("app.c");
    let emit = Command::new(rift_bin())
        .args(["build", "--emit-c"])
        .args([&app, &src])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&emit.stderr);
    assert!(emit.status.success(), "{error}");
    let probe = dir.join("probe.c");
    std::fs::write(
        &probe,
        r#"#define main app_main
#include "app.c"
#undef main
int main(int argc, char **argv) {
  app_main(argc, argv);
  printf("%d\n", rift_sip_start.v0 != 0 && rift_sip_start.v1 != 0x646f72616e646f6dULL);
  rift_hash_key(0, 0);
  for (size_t n = 0; n < 40; n++) {
    /* A block of its own, so a sanitizer sees a read past the text. */
    char *text = malloc(n ? n : 1);
    for (size_t i = 0; i < n; i++) text[i] = (char)(200 + i);
    printf("%" PRIu64 "\n", rift_hash_text((RiftSpan){ text, n }));
    free(text);
  }
  printf("%" PRIu64 "\n", rift_hash_val(rift_val_int(-7)));
  return 0;
}
"#,
    )
    .unwrap();
    let exe = dir.join("probe");
    let build = Command::new("cc")
        .args(["-O1", "-w", "-o"])
        .args([&exe, &probe])
        .arg("-lm")
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&build.stderr);
    assert!(build.status.success(), "{error}");
    let run = Command::new(&exe).output().unwrap();
    assert!(run.status.success());
    let mut expected = String::from("1\n1\n");
    for n in 0..40u8 {
        let text: Vec<u8> = (0..n).map(|i| i.wrapping_add(200)).collect();
        expected += &format!("{}\n", sip_of_zero_key(&text));
    }
    expected += &format!("{}\n", sip_of_zero_key(&(-7i64).to_le_bytes()));
    assert_eq!(String::from_utf8(run.stdout).unwrap(), expected);
}

#[test]
fn a_wasm_module_hashes_map_keys_with_siphash_under_a_key_from_its_host() {
    if !Command::new("node")
        .arg("-v")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return;
    }
    let dir = common::TestDir::new("wasm-siphash");
    let compile = |name: &str, body: &str| {
        let src = dir.join(format!("{name}.rift"));
        let out = dir.join(format!("{name}.wasm"));
        std::fs::write(&src, format!("module {name}\n{body}")).unwrap();
        let build = Command::new(rift_bin())
            .args(["build", "--wasm"])
            .args([&src, std::path::Path::new("-o"), &out])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&build.stderr);
        assert!(build.status.success(), "{error}");
        out
    };
    let keyed = compile(
        "keyed",
        r#"
function main() -> Unit
effects { io }
{
  var texts = map_empty<Text, I64>()
  var bytes = map_empty<Bytes, I64>()
  var ints = map_empty<I64, I64>()
  var key = ""
  for i in list_range(0, 26) {
    texts = map_set<Text, I64>(texts, key, i)
    bytes = map_set<Bytes, I64>(bytes, bytes_of_text(key + "."), i)
    ints = map_set<I64, I64>(ints, i - 3, i)
    key = key + text_slice("abcdefghijklmnopqrstuvwxyz", i, i + 1)
  }
  print("made")
  print(text_of_int(map_size<Text, I64>(texts) + map_size<Bytes, I64>(bytes) + map_size<I64, I64>(ints)))
}
"#,
    );
    let plain = compile(
        "plain",
        r#"
function shown(x: F64) -> Text
{
  return text_of_f64(x)
}

function main() -> Unit
effects { io }
{
  print(shown(1.5))
}
"#,
    );
    let mut hashes = Vec::new();
    for i in 0..26u8 {
        let mut key: Vec<u8> = (0..i).map(|c| b'a' + c).collect();
        hashes.push(sip_of_zero_key(&key) as u32);
        key.push(b'.');
        hashes.push(sip_of_zero_key(&key) as u32);
        hashes.push(sip_of_zero_key(&(i64::from(i) - 3).to_le_bytes()) as u32);
    }
    let js = format!(
        r#"
const fs = require('fs');
const module = (path) => new WebAssembly.Module(fs.readFileSync(path));
const imports = (path) => WebAssembly.Module.imports(module(path)).map((i) => i.name);
const keyed = {keyed:?};
if (imports({plain:?}).includes('random_get')) throw new Error('no map key is hashed there');
const hashes = {hashes:?};
let memory, reads = 0, missing = null, status = 0;
const wasi = {{
  random_get(at, length) {{
    if (length !== 16) throw new Error('a key of ' + length);
    reads++;
    new Uint8Array(memory.buffer, at, length).fill(0);
    return status;
  }},
  fd_write() {{
    // The maps are alive at the first line, and hold the hash of each key.
    missing ??= hashes.filter((h) => !new Uint32Array(memory.buffer).includes(h));
    return 0;
  }},
}};
const run = () => {{
  const app = new WebAssembly.Instance(module(keyed), {{ wasi_snapshot_preview1: wasi }});
  memory = app.exports.memory;
  app.exports._start();
}};
run();
if (reads !== 1) throw new Error(reads + ' reads of the key');
if (missing.length) throw new Error('hashes not found: ' + missing);
status = 52;
let stopped = false;
try {{ run(); }} catch (e) {{ stopped = e instanceof WebAssembly.RuntimeError; }}
if (!stopped) throw new Error('ran without a key');
"#
    );
    let run = Command::new("node").args(["-e", &js]).output().unwrap();
    let error = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{error}");
}

#[test]
fn aot_c_maps_and_splits_match_bytecode_over_many_sizes_and_removals() {
    compare_aot_with_bytecode(
        "mapwalk",
        r#"module mapwalk

function text_times(t: Text, n: I64) -> Text
{
  var out = ""
  for i in list_range(0, n) { out = out + t }
  return out
}

function keys_line(m: Map<Text, I64>) -> I64
{
  var sum = 7
  for k in map_keys<Text, I64>(m) {
    sum = (sum * 31 + text_length(k) * 1000 + map_get_or<Text, I64>(m, k, -1)) % 1000000007
  }
  return sum
}

/// Sets, reads, and removes random keys, with a second name for the map at times.
function walk(seed: I64, keys: I64, steps: I64) -> Text
{
  var texts = map_empty<Text, I64>()
  var ints = map_empty<I64, I64>()
  var kept = texts
  var x = seed
  var found = 0
  for i in list_range(0, steps) {
    x = x * 48271 % 2147483647
    const k = x % keys
    const op = x / 1000 % 10
    const name = text_times("k", k % 19) + text_of_int(k)
    if op < 5 {
      texts = map_set<Text, I64>(texts, name, i)
      ints = map_set<I64, I64>(ints, k * 4294967296, map_get_or<I64, I64>(ints, k * 4294967296, 0) + 1)
    } else {
      if op < 9 {
        texts = map_remove<Text, I64>(texts, name)
        ints = map_remove<I64, I64>(ints, k * 4294967296)
      } else {
        match map_get<Text, I64>(kept, name) { Some(v) => { found = found + v } None => { found = found + 1 } }
        if x % 7 == 0 { kept = texts }
      }
    }
    if map_has<Text, I64>(texts, name) { found = found + 3 }
  }
  var counts = 0
  for v in map_values<I64, I64>(ints) { counts = (counts * 31 + v) % 1000000007 }
  return text_join([
    text_of_int(map_size<Text, I64>(texts)), text_of_int(map_size<I64, I64>(ints)),
    text_of_int(keys_line(texts)), text_of_int(keys_line(kept)), text_of_int(counts), text_of_int(found),
  ], " ")
}

/// Reads the fields of a split in order, backwards, and at random places.
function fields(count: I64, wide: I64) -> Text
{
  var parts: List<Text> = []
  for i in list_range(0, count) {
    parts = list_push<Text>(parts, if i % 5 == 3 { "" } else { text_times("x", i * 7 % wide) + text_of_int(i) })
  }
  const text = text_join(parts, ",")
  const row = text_split(text, ",")
  var seen = map_empty<Text, I64>()
  for part in row { seen = map_set<Text, I64>(seen, part, map_get_or<Text, I64>(seen, part, 0) + 1) }
  const again = text_split(text, ",")
  var empty = 0
  var x = 1
  for i in list_range(0, count) {
    x = x * 48271 % 2147483647
    if again[x % count] == "" { empty = empty + 1 }
    if again[count - 1 - i] == "" { empty = empty + 1 }
  }
  return text_join([text_of_int(list_length(row)), text_of_int(keys_line(seen)), text_of_int(empty)], " ")
}

function main() -> Unit
effects { io }
{
  for keys in [1, 5, 8, 9, 12, 16, 17, 33, 100, 700] {
    for seed in list_range(1, 7) { print(walk(seed * 7919 + keys, keys, 600)) }
  }
  for count in [1, 2, 4, 5, 6, 63, 64, 511, 512, 513, 1100, 3000] {
    for wide in [1, 3, 70, 200] { print(fields(count, wide)) }
  }
}
"#,
    );
}

/// The C function that holds a constant text.
fn c_function_with<'a>(c: &'a str, constant: &str) -> &'a str {
    let at = c.find(constant).expect("the program has the constant");
    let start = c[..at].rfind("\nstatic ").unwrap();
    &c[start..at + c[at..].find("\n}\n").unwrap()]
}

#[test]
fn a_compiled_program_gives_up_nothing_right_before_it_ends() {
    let dir = common::TestDir::new("aot_c_exit");
    let emit = |main: &str| {
        let source = format!(
            "module t

function make(n: I64) -> List<Text> {{
  var out: List<Text> = []
  for i in list_range(0, n) {{ out = list_push(out, text_of_int(i)) }}
  return out
}}

function busy(n: I64) -> I64 {{
  if n < 2 {{ return n }}
  return busy(n - 1) + busy(n - 2)
}}

{main}"
        );
        std::fs::write(dir.join("t.rift"), source).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["build", "--emit-c", "t.c", "t.rift"])
            .current_dir(&*dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        std::fs::read_to_string(dir.join("t.c")).unwrap()
    };
    // Each call that prints gives up its text itself.
    let drops = |main: &str| {
        let c = emit(main);
        let f = c_function_with(&c, "the mark");
        f.matches("rift_drop(").count() - f.matches("rift_write_line(").count()
    };
    // The list lives to the end of the entry, or of a function the entry calls last.
    let body = "  const xs = make(argument())\n  print(\"the mark\")\n  print(xs[0])\n";
    let argument = "function argument() -> I64 => 5\n\n";
    let entry =
        |body: &str| format!("{argument}function main() -> Unit effects {{ io }} {{\n{body}}}\n");
    let called = |calls: &str| {
        format!(
            "{argument}function run(n: I64) -> I64 effects {{ io }} {{\n{body}  return n\n}}\n\nfunction main() -> Unit effects {{ io }} {{\n{calls}}}\n"
        )
    };
    assert_eq!(drops(&entry(body)), 0);
    assert_eq!(drops(&called("  print(text_of_int(run(1)))\n")), 0);
    // Work that takes time follows, so the memory is given back first.
    assert!(drops(&entry(&format!("{body}  print(text_of_int(busy(9)))\n"))) > 0);
    assert!(drops(&called("  print(text_of_int(busy(run(9))))\n")) > 0);
    // The function runs more than once.
    assert!(drops(&called("  print(text_of_int(run(1) + run(2)))\n")) > 0);
    assert!(
        drops(&called(
            "  for i in list_range(0, 3) { print(text_of_int(run(i))) }\n"
        )) > 0
    );
}

#[test]
fn aot_c_a_part_that_is_changed_and_put_back_moves_and_matches_bytecode() {
    let mut rng = common::numbers::Rng(0xc0de_2026);
    let mut source = common::parts::START.replace("module t", "module moved_parts");
    let mut calls = String::new();
    let mut kept = 0;
    while kept < 120 {
        let name = format!("run{kept}");
        let function = common::parts::function(&mut rng, &name);
        // A program that stops at an index outside a list has no output to compare.
        let alone = format!("{}{function}", common::parts::START);
        let ws = common::build(&[("t.rift", &alone)]);
        let entry = ws.lookup("t", &name).unwrap();
        let off = rift::vm::Native::Off;
        let (out, _) = common::modes::run_entry(&ws, entry, Vec::new(), off, None);
        if out.result.is_ok() {
            source += &function;
            calls += &format!("  {name}()\n");
            kept += 1;
        }
    }
    source += &format!("\nfunction main() -> Unit\neffects {{ io }}\n{{\n{calls}}}\n");
    let code = compare_aot_with_bytecode("moved_parts", &source);
    assert!(code.matches("= rift_map_take_found(").count() > 20);
}

/// The bits of `F64`s whose shortest decimals are hard to find: the ends of each power of
/// two, decimals of few digits and their neighbours, numbers half way between two decimals,
/// and some of every exponent.
fn hard_f64s() -> Vec<u64> {
    let mut bits = vec![0, 1 << 63];
    for exponent in 0..=2047_u64 {
        let first = exponent << 52;
        bits.extend((0..8).map(|n| first + n));
        bits.extend((1..8).map(|n| first.wrapping_sub(n) & (u64::MAX >> 1)));
    }
    for power in -330..=308 {
        for digits in [1, 2, 5, 9, 17, 123, 9007, 99999] {
            let x: f64 = format!("{digits}e{power}").parse().unwrap();
            bits.extend([x.to_bits(), x.to_bits() + 1, x.to_bits().wrapping_sub(1)]);
        }
    }
    for power in 1..=1074 {
        // 2^-24 is half way between 5.960464477539062e-8 and 5.960464477539063e-8.
        let unit = 2.0_f64.powi(-power / 2) * 2.0_f64.powi(power / 2 - power);
        bits.extend((1..16).step_by(2).map(|n| (f64::from(n) * unit).to_bits()));
    }
    let mut random = 0x9e37_79b9_7f4a_7c15_u64;
    for n in 0..200_000 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        bits.push(match n % 4 {
            0 => random,
            1 => ((random >> 11) as f64 / (1_u64 << 53) as f64).to_bits(),
            2 => ((random % 10_000_000) as f64 / 1000.0).to_bits(),
            _ => ((random >> (random % 64)) as f64).to_bits(),
        });
    }
    bits
}

#[cfg(unix)]
#[test]
fn a_compiled_program_prints_each_f64_as_the_interpreter_does() {
    let dir = common::TestDir::new("aot-decimals");
    let src = dir.join("app.rift");
    std::fs::write(
        &src,
        "module app\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_f64(0.1))\n}\n",
    )
    .unwrap();
    let app = dir.join("app.c");
    let emit = Command::new(rift_bin())
        .args(["build", "--emit-c"])
        .args([&app, &src])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&emit.stderr);
    assert!(emit.status.success(), "{error}");
    let probe = dir.join("probe.c");
    std::fs::write(
        &probe,
        r#"#define main app_main
#include "app.c"
#undef main
int main(void) {
  double x;
  while (fread(&x, sizeof(x), 1, stdin) == 1) {
    /* A block of its own, so a sanitizer sees a write past the text. */
    char *text = malloc(32);
    size_t n = rift_format_f64(x, text, true);
    if (strlen(text) != n) return 1;
    puts(text);
    free(text);
  }
  return 0;
}
"#,
    )
    .unwrap();
    let bits = hard_f64s();
    let input = dir.join("numbers");
    std::fs::write(
        &input,
        bits.iter()
            .flat_map(|b| b.to_ne_bytes())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    // The second build multiplies without a type of 128 bits.
    for (name, flags) in [("wide", "-O2"), ("narrow", "-U__SIZEOF_INT128__")] {
        let exe = dir.join(name);
        let build = Command::new("cc")
            .args([flags, "-w", "-o"])
            .args([&exe, &probe])
            .arg("-lm")
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&build.stderr);
        assert!(build.status.success(), "{error}");
        let run = Command::new(&exe)
            .stdin(std::fs::File::open(&input).unwrap())
            .output()
            .unwrap();
        assert!(run.status.success());
        let texts = String::from_utf8(run.stdout).unwrap();
        assert_eq!(texts.lines().count(), bits.len());
        for (text, &bits) in texts.lines().zip(&bits) {
            let x = f64::from_bits(bits);
            assert_eq!(text, format!("{x:?}"), "{name} {bits:#x}");
        }
    }
}
