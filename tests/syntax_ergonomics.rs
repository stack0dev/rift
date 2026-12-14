//! Tests for compound assignment (`+=`, `-=`, `*=`) and `f"..."` string interpolation
//! across checking, formatting, `rift stops`, step-exact VM parity (`off`/`tir`/`typed`),
//! freestanding C11, `--aot-c`, and `--wasm`.

mod common;

use std::process::Command;

use rift::aot_c_freestanding::{compile_c_freestanding, emit_c_freestanding};
use rift::format::format_file;
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

fn rift_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rift")
}

fn check_codes(src: &str) -> Vec<&'static str> {
    let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    ws.diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .map(|d| d.code)
        .collect()
}

fn run_all_modes(src: &str) -> String {
    let (mut ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    ws.prove_stops();
    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:#?}");
    let entry = ws.lookup("t", "main").expect("missing t.main");
    let mut expected: Option<String> = None;
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let limits = Limits {
            native,
            ..Limits::default()
        };
        let val = vm::run(&ws, entry, Vec::new(), &mut host, limits)
            .unwrap_or_else(|e| panic!("mode {native:?} failed: {e:?}"));
        let got = format!("{val:?}");
        if let Some(prev) = &expected {
            assert_eq!(prev, &got, "mode {native:?} disagreed with earlier mode");
        } else {
            expected = Some(got);
        }
    }
    expected.unwrap()
}

#[test]
fn compound_assignment_and_fstrings_agree_across_all_vm_modes_and_step_limits() {
    let src = r#"module t

type Point = record {
  x: I64
  y: I64
}

function main() -> Text {
  var total = 10
  total += 5
  total -= 3
  total *= 4

  var f = 1.5
  f += 2.0
  f -= 0.5
  f *= 2.0

  var b: U8 = 4
  b += 6
  b -= 2
  b *= 3

  var i32v: I32 = -7
  i32v += 10

  var u32v: U32 = 100
  u32v -= 58

  var msg = "hi"
  msg += "!"

  const p = Point { x: 2, y: 9 }
  const flag = total == 48
  const nested = f"inner({if flag { "yes" } else { "no" }})"
  const plain = f"braces {{ok}}"
  const empty = f""

  return f"{msg} total={total} f={f} b={b} i32={i32v} u32={u32v} flag={flag} pt={p.x + p.y} {nested} {plain}{empty}"
}
"#;
    let out = run_all_modes(src);
    assert!(
        out.contains("hi! total=48 f=6.0 b=24 i32=3 u32=42 flag=true pt=11 inner(yes) braces {ok}"),
        "unexpected output: {out}"
    );

    // Verify step-limit parity across off, tir, and typed at every small step budget.
    let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    let entry = ws.lookup("t", "main").unwrap();
    for steps in 1..=25 {
        let mut results = Vec::new();
        for native in [Native::Off, Native::Tir, Native::Typed] {
            let mut buf = Vec::new();
            let mut host = LiveHost::new(&mut buf, false);
            let limits = Limits {
                max_steps: Some(steps),
                native,
                ..Limits::default()
            };
            let res = vm::run(&ws, entry, Vec::new(), &mut host, limits)
                .map(|v| format!("{v:?}"))
                .map_err(|e| e.message);
            results.push((native, res));
        }
        assert_eq!(
            results[0].1, results[1].1,
            "off vs tir diverged at step limit {steps}"
        );
        assert_eq!(
            results[0].1, results[2].1,
            "off vs typed diverged at step limit {steps}"
        );
    }
}

#[test]
fn compound_assignment_and_fstring_diagnostics_and_formatter() {
    // 1. Compound assign on const gives TYP009 with make_var repair.
    let on_const = r#"module t
function f() -> I64 {
  const x = 1
  x += 2
  return x
}
"#;
    assert_eq!(check_codes(on_const), vec!["TYP009"]);

    // 2. Compound assign on unknown var gives a single NAM001 (not duplicated).
    let on_unknown = r#"module t
function f() -> Unit {
  missing += 1
}
"#;
    assert_eq!(check_codes(on_unknown), vec!["NAM001"]);

    // 3. Compound assign on outer var inside closure gives CLO001.
    let in_closure = r#"module t
function f() -> fn() -> Unit {
  var x = 0
  return fn() -> Unit {
    x += 1
  }
}
"#;
    assert_eq!(check_codes(in_closure), vec!["CLO001"]);

    // 4. Unsupported type in f"..." gives TYP008.
    let bad_fmt_ty = r#"module t
type P = record { x: I64 }
function f(p: P) -> Text {
  return f"{p}"
}
"#;
    assert_eq!(check_codes(bad_fmt_ty), vec!["TYP008"]);

    // 5. f"..." in profile system gives SYS001.
    let sys_fstr = r#"module t
profile system
function f(x: I64) -> I64 {
  const _ = f"{x}"
  return x
}
"#;
    assert!(check_codes(sys_fstr).contains(&"SYS001"));

    // 6. Syntax errors: empty {}, unmatched }, unterminated {, unknown escape.
    assert_eq!(
        check_codes("module t\nfunction f() -> Text {\n  return f\"{}\"\n}\n"),
        vec!["SYN001"]
    );
    assert_eq!(
        check_codes("module t\nfunction f() -> Text {\n  return f\"a } b\"\n}\n"),
        vec!["SYN001"]
    );
    assert_eq!(
        check_codes("module t\nfunction f(x: I64) -> Text {\n  return f\"a {x\"\n}\n"),
        vec!["SYN002"]
    );
    assert_eq!(
        check_codes("module t\nfunction f() -> Text {\n  return f\"\\q\"\n}\n"),
        vec!["SYN005"]
    );

    // 7. Static prover tracks stop sites inside f"..." and on += overflow.
    let stops_src = r#"module t
function f(x: I64) -> Text {
  return f"q={10 / x}"
}
"#;
    let (mut ws, _) = Workspace::build(vec![("t.rift".into(), stops_src.into())], 1);
    ws.prove_stops();
    let f_id = ws.lookup("t", "f").unwrap();
    let sites = ws.stop_sites(f_id).unwrap();
    assert!(
        sites
            .iter()
            .any(|s| s.kind == rift::stops::Kind::ZeroDivision
                && s.verdict != rift::stops::Verdict::Proved),
        "expected open div-zero site inside f-string: {sites:?}"
    );

    // 8. Formatter preserves +=/-=/*= spacing and f"..." verbatim.
    let unformatted =
        "module t\nfunction f(x: I64) -> Text {\nvar n=x\nn+=1\nn-=2\nn*=3\nreturn f\"v={n}\"\n}\n";
    let formatted = format_file(unformatted);
    assert!(formatted.contains("n += 1"), "{formatted}");
    assert!(formatted.contains("n -= 2"), "{formatted}");
    assert!(formatted.contains("n *= 3"), "{formatted}");
    assert!(formatted.contains("return f\"v={n}\""), "{formatted}");
}

#[test]
fn compound_assign_and_fstrings_work_in_aot_c_wasm_and_freestanding() {
    let dir = common::TestDir::new("rift_syntax_ergonomics");

    // 1. Freestanding C11 compound assignment in profile system.
    let sys_src = r#"module sys_ops
profile system

function accum(n: I64) -> I64
requires n >= 0 && n <= 100
{
  var s: I64 = 1
  var i: I64 = 0
  while i < n {
    s += i
    i += 1
  }
  s -= 1
  s *= 2
  return s
}
"#;
    let (mut ws, _) = Workspace::build(vec![("sys_ops.rift".into(), sys_src.into())], 1);
    ws.prove_stops();
    let accum = ws.lookup("sys_ops", "accum").unwrap();
    let c_src = emit_c_freestanding(&ws, &[accum]).expect("emit freestanding C11");
    let obj = dir.join("sys_ops.o");
    common::bounded("compile freestanding compound assign", || {
        compile_c_freestanding(&c_src, &obj)
    })
    .expect("compile freestanding .o");
    assert!(obj.exists());

    // 2. Hosted AOT-C & WASM for compound assign + f-strings.
    let app_src = dir.join("app.rift");
    std::fs::write(
        &app_src,
        r#"module app

function render(name: Text, n: I64, ok: Bool) -> Text {
  var k = n
  k += 3
  k *= 2
  k -= 1
  var tag = f"{name}:{k}:{ok}"
  tag += "!"
  return tag
}

function main() -> Unit
effects { io }
{
  print(render("rift", 5, true))
}
"#,
    )
    .unwrap();

    let bin = dir
        .join("app_bin")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let build = common::bounded("rift build --aot-c syntax ergonomics", || {
        Command::new(rift_bin())
            .args([
                "build",
                "--aot-c",
                app_src.to_str().unwrap(),
                "-o",
                bin.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "aot-c build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = common::bounded("run aot-c syntax ergonomics", || {
        Command::new(&bin).output().unwrap()
    });
    assert!(run.status.success());
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "rift:15:true!");

    let has_node = common::bounded("node --version", || {
        Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    if has_node {
        let wasm_out = dir.join("app.wasm");
        let js_out = dir.join("app.mjs");
        let wb = common::bounded("rift build --wasm --js syntax ergonomics", || {
            Command::new(rift_bin())
                .args([
                    "build",
                    "--wasm",
                    "--js",
                    app_src.to_str().unwrap(),
                    "-o",
                    wasm_out.to_str().unwrap(),
                ])
                .output()
                .unwrap()
        });
        assert!(
            wb.status.success(),
            "wasm build failed: {}",
            String::from_utf8_lossy(&wb.stderr)
        );
        let script = format!(
            r#"import {{ pathToFileURL }} from "node:url";
const sdk = await (await import(pathToFileURL({:?}).href)).instantiate();
const got = sdk.render("rift", 5n, true);
if (got !== "rift:15:true!") throw new Error("unexpected: " + got);
console.log("WASM_SYNTAX_OK");
"#,
            js_out.to_str().unwrap()
        );
        let run_node = common::bounded("run node wasm syntax ergonomics", || {
            Command::new("node")
                .args(["--input-type=module", "-e", &script])
                .output()
                .unwrap()
        });
        assert!(
            run_node.status.success(),
            "node wasm failed: {}",
            String::from_utf8_lossy(&run_node.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run_node.stdout).trim(),
            "WASM_SYNTAX_OK"
        );
    }
}
