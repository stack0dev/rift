//! Regression tests for the checker recursion review: nesting through function
//! values and through inferred types.
mod common;

use common::codes;
use std::fs;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// Checks `src` with `rift check --json` in a child process, so a stack overflow is a
/// test failure and not a crash of the test binary.
fn check_in_child(name: &str, src: &str) -> (Output, Duration) {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("test.rift"), src).unwrap();
    let start = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["check", "--json"])
        .arg(&dir)
        .output()
        .unwrap();
    let took = start.elapsed();
    fs::remove_file(dir.join("test.rift")).unwrap();
    fs::remove_dir(&dir).unwrap();
    (out, took)
}

fn assert_syn008(out: &Output) {
    assert!(
        out.status.code().is_some(),
        "the checker crashed: {:?}",
        out.status
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("\"code\":\"SYN008\""),
        "no SYN008 in: {stdout:.300}"
    );
}

/// A function that nests `levels` function values, each holding a `terms`-term `+` chain.
fn nested_function_values(levels: usize, terms: usize) -> String {
    let chain = " + x".repeat(terms);
    let mut body = String::from("return y0");
    for k in (0..levels).rev() {
        body = format!("return ap(fn(y{k}: I64) -> I64 {{ {body} }}){chain}");
    }
    format!(
        "module t\n\nfunction ap(f: fn(I64) -> I64) -> I64\n{{\n  return f(1)\n}}\n\nfunction f(x: I64) -> I64\n{{\n  {body}\n}}\n"
    )
}

#[test]
fn nested_function_values_hit_the_height_limit() {
    let mut src = nested_function_values(5, 450);
    for n in 0..300 {
        src.push_str(&format!("\nfunction p{n}() -> I64\n{{\n  return {n}\n}}\n"));
    }
    let (out, _) = check_in_child("depth_fn_values_5", &src);
    assert_syn008(&out);
}

#[test]
fn twenty_nested_function_values_hit_the_height_limit() {
    let src = nested_function_values(20, 450);
    let (out, _) = check_in_child("depth_fn_values_20", &src);
    assert_syn008(&out);
}

#[test]
fn function_values_below_the_height_limit_still_check() {
    let src = nested_function_values(2, 200);
    assert!(codes(&src).is_empty());
}

#[test]
fn chained_inferred_types_are_an_error_not_a_crash() {
    let mut src = String::from("module t\n\nfunction f() -> I64\n{\n  const a0 = Some(1)\n");
    for k in 1..400 {
        src.push_str(&format!(
            "  const a{k} = {}a{}{}\n",
            "Some(".repeat(150),
            k - 1,
            ")".repeat(150)
        ));
    }
    src.push_str("  return 0\n}\n");
    let (out, took) = check_in_child("depth_chained_types", &src);
    assert_syn008(&out);
    assert!(took < Duration::from_secs(5), "the check took {took:?}");
}

#[test]
fn a_type_256_levels_deep_is_allowed() {
    // One expression can nest at most 200 levels, so the type is built over three constants.
    let wrap = |inner: &str| format!("{}{inner}{}", "Some(".repeat(85), ")".repeat(85));
    let src = format!(
        "module t\n\nfunction f() -> I64\n{{\n  const a = {}\n  const b = {}\n  const _c = {}\n  return 0\n}}\n",
        wrap("1"),
        wrap("a"),
        wrap("b")
    );
    assert!(codes(&src).is_empty());
}
