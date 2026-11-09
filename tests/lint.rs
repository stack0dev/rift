//! Lints: code that works but should change. They never block a commit or a run.

mod common;

use common::*;
use rift::store::{Located, Workspace};

fn module(body: &str) -> String {
    format!("module t\n\n{body}")
}

/// Applies the first repair of the only diagnostic with `code` and returns the text.
fn fixed(src: &str, code: &str) -> String {
    let found: Vec<_> = diags(src).into_iter().filter(|d| d.code == code).collect();
    assert_eq!(found.len(), 1, "{found:#?}");
    let mut files = vec![("test.rift".to_string(), src.to_string())];
    apply(&mut files, &found[0].repairs[0]);
    files.pop().unwrap().1
}

#[test]
fn an_unused_constant_becomes_underscore() {
    let src = module("function f() -> I64\n{\n  const extra = 2\n  return 1\n}\n");
    assert_eq!(codes(&src), vec!["LNT001"]);
    let out = fixed(&src, "LNT001");
    assert!(out.contains("const _ = 2"), "{out}");
    assert!(codes(&out).is_empty(), "{:?}", codes(&out));
}

#[test]
fn an_unused_var_becomes_a_constant_underscore() {
    let src = module("function f() -> I64\n{\n  var extra = 2\n  return 1\n}\n");
    let out = fixed(&src, "LNT001");
    assert!(out.contains("const _ = 2"), "{out}");
}

#[test]
fn a_var_that_is_assigned_but_never_read_has_no_repair() {
    let src = module("function f() -> I64\n{\n  var extra = 2\n  extra = 3\n  return 1\n}\n");
    let d = diags(&src);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code, "LNT001");
    assert!(d[0].repairs.is_empty());
}

#[test]
fn an_unused_pattern_binding_becomes_underscore() {
    let src = module(
        "function f(x: Option<I64>) -> I64\n{\n  match x {\n    Some(v) => {\n      return 1\n    }\n    None => {\n      return 0\n    }\n  }\n}\n",
    );
    let out = fixed(&src, "LNT001");
    assert!(out.contains("Some(_) =>"), "{out}");
}

#[test]
fn names_starting_with_underscore_and_parameters_are_not_linted() {
    let src = module("function f(unused: I64) -> I64\n{\n  const _skip = 2\n  return 1\n}\n");
    assert!(codes(&src).is_empty(), "{:?}", codes(&src));
}

#[test]
fn a_var_that_never_changes_becomes_const() {
    let src = module("function f() -> I64\n{\n  var n = 2\n  return n\n}\n");
    assert_eq!(codes(&src), vec!["LNT002"]);
    let out = fixed(&src, "LNT002");
    assert!(out.contains("const n = 2"), "{out}");
    assert!(codes(&out).is_empty());
}

#[test]
fn an_unused_effect_is_removed() {
    let src = module("function f() -> Unit\neffects { io, clock }\n{\n  print(\"hi\")\n}\n");
    assert_eq!(codes(&src), vec!["LNT003"]);
    let out = fixed(&src, "LNT003");
    assert!(out.contains("effects { io }"), "{out}");
    assert!(codes(&out).is_empty());
}

#[test]
fn a_clause_of_only_unused_effects_is_removed() {
    let src = module("function f() -> I64\neffects { io, net }\n{\n  return 1\n}\n");
    let out = fixed(&src, "LNT003");
    assert_eq!(out, module("function f() -> I64\n{\n  return 1\n}\n"));
}

#[test]
fn effects_used_through_another_function_count() {
    let src = module(
        "function g() -> Unit\neffects { io }\n{\n  print(\"x\")\n}\n\nfunction f() -> Unit\neffects { io }\n{\n  g()\n}\n",
    );
    assert!(codes(&src).is_empty(), "{:?}", codes(&src));
}

#[test]
fn comparing_with_a_bool_literal_is_simplified() {
    for (expr, want) in [
        ("ok == true", "return ok"),
        ("ok != true", "return !ok"),
        ("false == ok", "return !ok"),
        ("ok != false", "return ok"),
        ("(1 < 2) == false", "return !(1 < 2)"),
    ] {
        let src = module(&format!(
            "function f(ok: Bool) -> Bool\n{{\n  return {expr}\n}}\n"
        ));
        let out = fixed(&src, "LNT004");
        assert!(out.contains(want), "{expr}: {out}");
    }
}

#[test]
fn a_body_with_errors_gets_no_lints() {
    let src = module("function f() -> I64\n{\n  const extra = 2\n  return missing()\n}\n");
    assert_eq!(codes(&src), vec!["NAM001"]);
}

#[test]
fn lints_do_not_count_as_errors() {
    let ws = build(&[(
        "t.rift",
        &module("function f() -> I64\n{\n  const extra = 2\n  return 1\n}\n"),
    )]);
    assert_eq!(ws.error_count(), 0);
    assert_eq!(diags_of(&ws).len(), 1);
}

#[test]
fn the_cli_reports_lints_and_succeeds() {
    let dir = std::env::temp_dir().join(format!("rift-lint-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("t.rift"),
        module("function f() -> I64\n{\n  var n = 2\n  return n\n}\n"),
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["check", "--json"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("\"ok\":true"), "{text}");
    assert!(text.contains("\"lints\":1"), "{text}");
    assert!(text.contains("\"severity\":\"lint\""), "{text}");
}

const LIB: &str =
    "module lib\n\nfunction one() -> I64\n{\n  return 1\n}\n\ntype Size = nominal I64\n";

fn with_lib(src: &str) -> Workspace {
    build(&[("lib.rift", LIB), ("t.rift", src)])
}

fn import_lints(ws: &Workspace) -> Vec<Located> {
    diags_of(ws)
        .into_iter()
        .filter(|d| d.code == "LNT005")
        .collect()
}

#[test]
fn an_unused_import_is_removed_with_its_line() {
    let src = "module t\nimport lib\n\nfunction f() -> I64\n{\n  return 2\n}\n";
    let ws = with_lib(src);
    let found = import_lints(&ws);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].message, "module `lib` is imported but never used");
    assert_eq!((found[0].at.line, found[0].at.col), (2, 8));
    assert_eq!(ws.error_count(), 0);
    let mut files = vec![
        ("lib.rift".to_string(), LIB.to_string()),
        ("t.rift".to_string(), src.to_string()),
    ];
    apply(&mut files, &found[0].repairs[0]);
    assert_eq!(
        files[1].1,
        "module t\n\nfunction f() -> I64\n{\n  return 2\n}\n"
    );
    let fixed: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    assert!(diags_of(&build(&fixed)).is_empty());
}

#[test]
fn imports_used_in_a_body_or_a_signature_are_not_linted() {
    let body = "module t\nimport lib\n\nfunction f() -> I64\n{\n  return lib.one()\n}\n";
    assert!(import_lints(&with_lib(body)).is_empty());
    let sig = "module t\nimport lib\n\nfunction f(n: lib.Size) -> I64\n{\n  return 2\n}\n";
    assert!(import_lints(&with_lib(sig)).is_empty());
}

#[test]
fn only_the_unused_import_of_several_is_linted() {
    let other = "module other\n\nfunction two() -> I64\n{\n  return 2\n}\n";
    let src =
        "module t\nimport lib\nimport other\n\nfunction f() -> I64\n{\n  return other.two()\n}\n";
    let ws = build(&[("lib.rift", LIB), ("other.rift", other), ("t.rift", src)]);
    let found = import_lints(&ws);
    assert_eq!(found.len(), 1);
    assert!(found[0].message.contains("`lib`"));
    let mut files = vec![("t.rift".to_string(), src.to_string())];
    apply(&mut files, &found[0].repairs[0]);
    assert!(
        files[0].1.starts_with("module t\nimport other\n\n"),
        "{}",
        files[0].1
    );
}

#[test]
fn an_import_on_a_shared_line_loses_only_its_statement() {
    let src = "module t import lib\n\nfunction f() -> I64\n{\n  return 2\n}\n";
    let found = import_lints(&with_lib(src));
    assert_eq!(found.len(), 1);
    let mut files = vec![("t.rift".to_string(), src.to_string())];
    apply(&mut files, &found[0].repairs[0]);
    assert!(
        files[0].1.starts_with("module t \n\nfunction"),
        "{}",
        files[0].1
    );
}

#[test]
fn a_comment_beside_an_unused_import_is_kept() {
    let src = "module t\n// shared helpers\nimport lib\n\nfunction f() -> I64\n{\n  return 2\n}\n";
    let found = import_lints(&with_lib(src));
    let mut files = vec![("t.rift".to_string(), src.to_string())];
    apply(&mut files, &found[0].repairs[0]);
    assert!(
        files[0]
            .1
            .starts_with("module t\n// shared helpers\n\nfunction"),
        "{}",
        files[0].1
    );
}

#[test]
fn a_file_with_errors_gets_no_import_lints() {
    let broken = "module t\nimport lib\n\nfunction f() -> I64\n{\n  return lib.one(\n}\n";
    let ws = with_lib(broken);
    assert!(import_lints(&ws).is_empty());
    assert!(ws.error_count() > 0);
    let unresolved = "module t\nimport lib\n\nfunction f() -> I64\n{\n  return lib.none()\n}\n";
    assert!(import_lints(&with_lib(unresolved)).is_empty());
}

#[test]
fn import_lints_follow_edits() {
    let src = "module t\nimport lib\n\nfunction f() -> I64\n{\n  return lib.one()\n}\n";
    let mut ws = with_lib(src);
    assert!(import_lints(&ws).is_empty());
    let f = ws.lookup("t", "f").unwrap();
    ws.replace_def(f, "function f() -> I64\n{\n  return 2\n}\n".to_string());
    assert_eq!(import_lints(&ws).len(), 1);
    assert!(ws.errors().is_empty());
    let file = ws.file_id("t.rift").unwrap();
    let (g, _) = ws.add_def(
        file,
        "\nfunction g(n: lib.Size) -> I64\n{\n  return n.value\n}\n".to_string(),
    );
    assert!(import_lints(&ws).is_empty());
    ws.remove_def(g);
    assert_eq!(import_lints(&ws).len(), 1);
}
