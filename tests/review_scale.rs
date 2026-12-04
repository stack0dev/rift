//! Checking time grows in proportion to program size.

mod common;

use common::{build, cold_rebuild, diags_of, least_cpu_time, normalized};
use rift::store::Workspace;
use std::time::Duration;

fn functions(n: usize) -> String {
    let mut src = String::from("module a\n\n");
    for k in 0..n {
        src.push_str(&format!(
            "function f{k}(x: I64) -> Text\n{{\n  return text_of_int(int_max(x, {k}))\n}}\n\n"
        ));
    }
    src
}

fn constants(n: usize) -> String {
    let mut src = String::from("module a\n\nfunction f() -> I64\n{\n  const a0 = 0\n");
    for k in 1..n {
        src.push_str(&format!("  const a{k} = a{} + 1\n", k - 1));
    }
    src.push_str(&format!("  return a{}\n}}\n", n - 1));
    src
}

/// The least CPU time of this thread that a build takes over three builds. The build
/// runs on one thread, this one; time spent waiting for a CPU does not count, so a busy
/// machine changes the result little.
fn best_build_time(src: &str) -> Duration {
    least_cpu_time(|| {
        let files = vec![("a.rift".to_string(), src.to_string())];
        let (ws, _) = Workspace::build(files, 1);
        assert_eq!(normalized(&ws), Vec::<String>::new());
    })
}

fn assert_in_proportion(small: &str, large: &str) {
    let mut last = (Duration::ZERO, Duration::ZERO);
    for _ in 0..3 {
        let a = best_build_time(small);
        let b = best_build_time(large);
        eprintln!("small {a:?}, large {b:?}");
        if b < a * 3 {
            return;
        }
        last = (a, b);
    }
    panic!(
        "doubling the size more than tripled the time across 3 rounds: {:?} then {:?}",
        last.0, last.1
    );
}

#[test]
fn many_functions_in_one_module_check_in_proportion_to_their_number() {
    assert_in_proportion(&functions(80_000), &functions(160_000));
}

#[test]
fn many_constants_in_one_function_check_in_proportion_to_their_number() {
    assert_in_proportion(&constants(20_000), &constants(40_000));
}

#[test]
fn a_duplicate_local_is_still_an_error_at_scale() {
    let mut src = String::from("module a\n\nfunction f() -> I64\n{\n");
    for k in 0..5_000 {
        src.push_str(&format!("  const a{k} = {k}\n"));
    }
    src.push_str("  const a2500 = 1\n  return a4999\n}\n");
    let ws = build(&[("a.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| d.code)
        .collect();
    assert_eq!(errors, ["NAM006"]);
}

#[test]
fn scopes_still_end() {
    let mut src = String::from("module a\n\nfunction f(x: I64) -> I64\n{\n");
    for k in 0..2_000 {
        src.push_str(&format!(
            "  if x == {k} {{\n    const t = x + {k}\n    return t\n  }}\n"
        ));
    }
    src.push_str("  return 0\n}\n");
    let ws = build(&[("a.rift", &src)]);
    assert_eq!(normalized(&ws), Vec::<String>::new());
}

#[test]
fn an_edit_in_a_large_module_re_checks_one_body() {
    let src = functions(20_000);
    let mut ws = build(&[("a.rift", &src)]);
    let id = ws.lookup("a", "f100").unwrap();
    let text = "function f100(x: I64) -> Text\n{\n  return text_of_int(int_max(x, 7))\n}\n";
    let stats = ws.replace_def(id, text.to_string());
    assert_eq!(stats.bodies_checked, 1);
    assert_eq!(normalized(&ws), normalized(&cold_rebuild(&ws)));
}
