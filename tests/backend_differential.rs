//! Cross-backend differential verification suite: compiles and runs identical programs
//! across all five execution backends (`typed` JIT, `tir` typed interpreter, `off`
//! bytecode oracle, `--aot-c` C99 native binary, and `--wasm` WebAssembly/WASI on Node)
//! and asserts byte-identical stdout on normal programs and matching non-zero traps on
//! overflow/bounds/contract violations.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

fn rift_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rift"))
}

fn have_cmd(cmd: &str, arg: &str) -> bool {
    Command::new(cmd)
        .arg(arg)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn run_vm(src: &Path, native: &str) -> (bool, String, String) {
    let out = Command::new(rift_bin())
        .args(["run", src.to_str().unwrap()])
        .env("RIFT_NATIVE", native)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn run_aot_c(src: &Path) -> Option<(bool, String, String)> {
    let bin = src.with_extension(if cfg!(windows) { "exe" } else { "aot_bin" });
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--aot-c",
            src.to_str().unwrap(),
            "-o",
            bin.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    if !build.status.success() {
        let stderr = String::from_utf8_lossy(&build.stderr);
        if stderr.contains("C compiler") && !have_cmd("cc", "--version") {
            return None;
        }
        panic!("--aot-c build failed for {}:\n{stderr}", src.display());
    }
    let out = Command::new(&bin).output().unwrap();
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn run_wasm(src: &Path) -> Option<(bool, String, String)> {
    let wasm = src.with_extension("wasm");
    let build = Command::new(rift_bin())
        .args([
            "build",
            "--wasm",
            src.to_str().unwrap(),
            "-o",
            wasm.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "--wasm build failed for {}:\n{}",
        src.display(),
        String::from_utf8_lossy(&build.stderr)
    );
    let bytes = std::fs::read(&wasm).unwrap();
    assert_eq!(&bytes[..8], b"\0asm\x01\x00\x00\x00");
    if !have_cmd("node", "-v") {
        return None;
    }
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
        wasm.to_str().unwrap()
    );
    let out = Command::new("node").args(["-e", &js]).output().unwrap();
    Some((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn assert_all_backends_agree(name: &str, source: &str) -> String {
    let dir = common::TestDir::new(&format!("diff-{name}"));
    let src = dir.join("main.rift");
    std::fs::write(&src, source).unwrap();

    let (ok_off, out_off, err_off) = run_vm(&src, "off");
    assert!(ok_off, "{name}: bytecode (`off`) failed:\n{err_off}");

    for mode in ["tir", "typed"] {
        let (ok, out, err) = run_vm(&src, mode);
        assert!(ok, "{name}: `{mode}` failed:\n{err}");
        assert_eq!(
            out, out_off,
            "{name}: `{mode}` stdout diverged from bytecode (`off`)"
        );
    }

    if let Some((ok, out, err)) = run_aot_c(&src) {
        assert!(ok, "{name}: `--aot-c` failed:\n{err}");
        assert_eq!(
            out, out_off,
            "{name}: `--aot-c` stdout diverged from bytecode (`off`)"
        );
    }

    if let Some((ok, out, err)) = run_wasm(&src) {
        assert!(ok, "{name}: `--wasm` failed:\n{err}");
        assert_eq!(
            out, out_off,
            "{name}: `--wasm` stdout diverged from bytecode (`off`)"
        );
    }

    out_off
}

fn assert_all_backends_trap(name: &str, source: &str) {
    let dir = common::TestDir::new(&format!("diff-trap-{name}"));
    let src = dir.join("main.rift");
    std::fs::write(&src, source).unwrap();

    for mode in ["off", "tir", "typed"] {
        let (ok, out, _) = run_vm(&src, mode);
        assert!(
            !ok,
            "{name}: expected `{mode}` to trap, but it succeeded with stdout:\n{out}"
        );
    }

    if let Some((ok, out, _)) = run_aot_c(&src) {
        assert!(
            !ok,
            "{name}: expected `--aot-c` to trap, but it succeeded with stdout:\n{out}"
        );
    }

    if let Some((ok, out, _)) = run_wasm(&src) {
        assert!(
            !ok,
            "{name}: expected `--wasm` to trap, but it succeeded with stdout:\n{out}"
        );
    }
}

#[test]
fn five_backends_agree_on_float_rounding_and_precision_roundtrip() {
    let src = r#"module diff_floats

function show_round(x: F64) -> Text {
  return text_of_f64(f64_round(x))
}

function main() -> Unit
effects { io }
{
  // Ties must round half away from zero on every backend (including WASM).
  const rounds = [
    show_round(0.5),
    show_round(-0.5),
    show_round(1.5),
    show_round(-1.5),
    show_round(2.5),
    show_round(-2.5),
    show_round(3.5),
    show_round(-3.5),
    show_round(0.0),
    show_round(1000000.5)
  ]
  print("round=" + text_join(rounds, ","))

  // Full IEEE-754 double round-trip formatting (including C backend).
  const exact = [
    text_of_f64(1.0000000000000002),
    text_of_f64(1234567890123456.0),
    text_of_f64(0.1 + 0.2),
    text_of_f64(3.141592653589793),
    text_of_f64(1.0 / 3.0)
  ]
  print("exact=" + text_join(exact, ","))

  // Parse back and verify exact bit-level equality.
  const rt1 = match f64_of_text(text_of_f64(1.0000000000000002)) {
    Some(v) => v == 1.0000000000000002
    None => false
  }
  const rt2 = match f64_of_text(text_of_f64(1234567890123456.0)) {
    Some(v) => v == 1234567890123456.0
    None => false
  }
  print("rt=" + (if rt1 { "1" } else { "0" }) + "," + (if rt2 { "1" } else { "0" }))
}
"#;
    let out = assert_all_backends_agree("floats", src);
    assert!(out.contains("round=1.0,-1.0,2.0,-2.0,3.0,-3.0,4.0,-4.0,0.0,1000001.0\n"));
    assert!(out.contains("1.0000000000000002,1234567890123456.0"));
    assert!(out.contains("rt=1,1\n"));
}

#[test]
fn five_backends_agree_on_integers_widths_unicode_collections_and_std() {
    let src = r#"module diff_core
import std_time
import std_json

type Pair = record {
  k: Text
  v: I64
}

type Op = union {
  Add(I64)
  Mul(I64)
  Neg
}

function apply_op(x: I64, op: Op) -> I64 {
  return match op {
    Op.Add(n) => x + n
    Op.Mul(n) => x * n
    Op.Neg => -x
  }
}

function main() -> Unit
effects { io }
{
  // Signed division / remainder truncation toward zero.
  print(f"div={-7 / 2},{7 / -2},{-7 / -2};rem={-7 % 2},{7 % -2},{-7 % -2}")

  // Narrow integer widths and bit operations.
  const a32 = i32_wrap(-123456)
  const b32 = i32_wrap(7)
  const u8v = u8_wrap(250) + u8_wrap(5)
  const u32v = u32_wrap(1000000) * u32_wrap(3)
  print(f"widths={int_of_i32(a32 / b32)},{int_of_i32(a32 % b32)},{int_of_u8(u8v)},{int_of_u32(u32v)}")

  // Unicode text length/slice/find/replace.
  const s = "héllo🌍rift"
  print(f"uni={text_length(s)}|{text_slice(s, 1, 6)}|{text_replace(s, "🌍", "!")}")

  // Insertion-ordered map + closures + records + unions.
  var m = map_empty<Text, I64>()
  m = map_set(m, "beta", 2)
  m = map_set(m, "alpha", 1)
  m = map_set(m, "gamma", 3)
  const keys = text_join(map_keys(m), ",")
  const scale = 3
  const nums = list_map([1, 2, 3, 4], fn(n: I64) -> I64 { return n * scale })
  const total = list_fold(nums, 0, fn(acc: I64, n: I64) -> I64 { return acc + n })
  const ops = [Op.Add(10), Op.Mul(2), Op.Neg]
  var acc = 5
  for op in ops {
    acc = apply_op(acc, op)
  }
  const p = Pair { k: keys, v: total + acc }
  print(f"col={p.k}:{p.v}")

  // Embedded std_time & std_json parity.
  const day_ms = std_time.ms_of_days(3)
  const dur = std_time.format_duration(day_ms + 3661000)
  const parsed = match std_json.parse("{\"n\":42,\"ok\":true}") {
    Ok(j) => std_json.stringify(j)
    Err(e) => e
  }
  print(f"std={day_ms}|{dur}|{parsed}")
}
"#;
    let out = assert_all_backends_agree("core", src);
    assert!(out.contains("div=-3,-3,3;rem=-1,1,-1\n"));
    assert!(out.contains("uni=10|éllo🌍|héllo!rift\n"));
    assert!(out.contains("col=beta,alpha,gamma:0\n"));
}

#[test]
fn five_backends_agree_on_arithmetic_bounds_and_std_contract_traps() {
    // 1. I32_MIN % -1 must trap on every backend (including WASM).
    assert_all_backends_trap(
        "i32-min-rem",
        r#"module trap_i32_rem

function rem_pair(a: I32, b: I32) -> I32 {
  return a % b
}

function main() -> Unit
effects { io }
{
  const lo = i32_wrap(-2147483647) - i32_wrap(1)
  const neg = i32_wrap(-1)
  print(text_of_int(int_of_i32(rem_pair(lo, neg))))
}
"#,
    );

    // 2. I64_MIN % -1 must trap on every backend.
    assert_all_backends_trap(
        "i64-min-rem",
        r#"module trap_i64_rem

function rem_i64(a: I64, b: I64) -> I64 {
  return a % b
}

function main() -> Unit
effects { io }
{
  const lo = -9223372036854775807 - 1
  print(text_of_int(rem_i64(lo, -1)))
}
"#,
    );

    // 3. U8 underflow must trap on every backend.
    assert_all_backends_trap(
        "u8-underflow",
        r#"module trap_u8

function sub_u8(a: U8, b: U8) -> U8 {
  return a - b
}

function main() -> Unit
effects { io }
{
  print(text_of_int(int_of_u8(sub_u8(u8_wrap(0), u8_wrap(1)))))
}
"#,
    );

    // 4. Out-of-bounds list index must trap on every backend.
    assert_all_backends_trap(
        "list-oob",
        r#"module trap_oob

function pick(xs: List<I64>, i: I64) -> I64 {
  return xs[i]
}

function main() -> Unit
effects { io }
{
  print(text_of_int(pick([10, 20, 30], 5)))
}
"#,
    );

    // 5. std_time.ms_of_days overflow must both fail strict verification AND trap at runtime.
    let std_overflow_src = r#"module trap_std_time
proved

import std_time

function main() -> Unit
effects { io }
{
  print(text_of_int(std_time.ms_of_days(200000000000)))
}
"#;
    let dir = common::TestDir::new("diff-strict-std");
    let src = dir.join("main.rift");
    std::fs::write(&src, std_overflow_src).unwrap();
    let check = Command::new(rift_bin())
        .args(["check", "--deny-open", src.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        !check.status.success(),
        "expected `rift check --deny-open` to reject unproved std_time.ms_of_days(200000000000)"
    );
    assert_all_backends_trap("std-time-overflow", std_overflow_src);
}
