//! Checks from the second function-value review.
mod common;

use common::*;

fn errors(src: &str) -> Vec<rift::store::Located> {
    diags(src)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect()
}

#[test]
fn effects_cannot_be_removed_through_value_paths() {
    let effects = [
        ("io", "print(\"unexpected\")"),
        ("fs", "const _ = file_exists(\".\")"),
        ("process", "const _ = process_run(\"true\", [])"),
        ("clock", "const _ = now_ms()"),
        ("random", "const _ = random_below(10)"),
        ("env", "const _ = env_get(\"PATH\")"),
    ];
    let paths = [
        "const f: fn() -> Unit = bad\nf()",
        "const xs: List<fn() -> Unit> = [bad]\nconst f = xs[0]\nf()",
        "const x: Option<fn() -> Unit> = Some(bad)\nmatch x {\nSome(f) => f()\nNone => {}\n}",
        "const x: Result<fn() -> Unit, Text> = Ok(bad)\nmatch x {\nOk(f) => f()\nErr(_) => {}\n}",
        "const x: Result<Text, fn() -> Unit> = Err(bad)\nmatch x {\nOk(_) => {}\nErr(f) => f()\n}",
        "const m = map_set<Text, fn() -> Unit>(map_empty<Text, fn() -> Unit>(), \"k\", bad)\nmatch map_get<Text, fn() -> Unit>(m, \"k\") {\nSome(f) => f()\nNone => {}\n}",
        "const r = Box<fn() -> Unit> { item: bad }\nconst f = r.item\nf()",
        "const u: Choice<fn() -> Unit> = Choice.One(bad)\nmatch u {\nChoice.One(f) => f()\n}",
        "const n = Pure(bad)\nconst f = n.value\nf()",
        "const f = identity<fn() -> Unit>(bad)\nf()",
        "const make: fn() -> fn() -> Unit = fn() -> fn() -> Unit effects { EFFECT } { return bad }\nconst f = make()\nf()",
        "const accept: fn(fn() -> Unit effects { EFFECT }) -> Unit = fn(f: fn() -> Unit) -> Unit { f() }\naccept(bad)",
        "const f = fn() -> Unit { bad() }\nf()",
        "const xs = list_map<I64, fn() -> Unit>([1], fn(n: I64) -> fn() -> Unit effects { EFFECT } { return bad })\nconst f = xs[0]\nf()",
        "const xs = list_map<fn() -> Unit, Unit>([bad], fn(f: fn() -> Unit) -> Unit { f() })\nconst _ = xs",
        "const xs = list_sort_by_keys<fn() -> Unit, I64>([bad], [1])\nconst f = xs[0]\nf()",
        "const _ = list_filter<fn() -> Unit>([bad], fn(f: fn() -> Unit) -> Bool { f()\nreturn true })",
        "const _ = list_any<fn() -> Unit>([bad], fn(f: fn() -> Unit) -> Bool { f()\nreturn true })",
        "const _ = list_all<fn() -> Unit>([bad], fn(f: fn() -> Unit) -> Bool { f()\nreturn true })",
        "const _ = list_find<fn() -> Unit>([bad], fn(f: fn() -> Unit) -> Bool { f()\nreturn true })",
        "const f = list_fold<I64, fn() -> Unit>([1], bad, fn(acc: fn() -> Unit, n: I64) -> fn() -> Unit { return acc })\nf()",
        "const _ = json_text(bad)",
    ];
    for (effect, operation) in effects {
        for path in paths {
            let src = format!(
                "module t\ntype Box<T> = record {{ item: T }}\ntype Choice<T> = union {{ One(T) }}\ntype Pure = nominal fn() -> Unit\nfunction identity<T>(x: T) -> T {{ return x }}\nfunction main() -> Unit {{\nconst bad = fn() -> Unit effects {{ {effect} }} {{ {operation} }}\n{}\n}}\n",
                path.replace("EFFECT", effect)
            );
            let found = errors(&src);
            assert!(
                found.iter().any(|d| matches!(d.code, "TYP001" | "EFF001")),
                "effect {effect}, path {path}: {found:#?}"
            );
            assert!(
                found.iter().all(|d| matches!(d.code, "TYP001" | "EFF001")),
                "invalid probe: {src}\n{found:#?}"
            );
        }
    }
}

#[test]
fn lambda_locals_keep_unused_lints() {
    let src = "module t\nfunction make() -> fn(I64) -> Unit {\nreturn fn(unused: I64) -> Unit {\nconst local = 1\nconst nested = fn(_: I64) -> Unit {}\n}\n}\n";
    let found = diags(src);
    assert_eq!(found.len(), 2, "{found:#?}");
    assert!(found.iter().all(|d| d.code == "LNT001"), "{found:#?}");
    assert!(found.iter().any(|d| d.message.contains("`local`")));
    assert!(found.iter().any(|d| d.message.contains("`nested`")));
}

#[test]
fn formatter_keeps_nested_function_types_and_comparison_spaces() {
    for ty in [
        "List<fn() -> Unit>",
        "Option<fn(List<I64>) -> Result<fn() -> Unit effects { io }, Text>>",
        "Map<Text, fn(fn() -> Unit effects { io }) -> fn() -> Unit>",
        "List<fn() -> Unit effects { io, fs }>",
        "Result<fn() -> Unit, List<fn(I64) -> Bool>>",
    ] {
        let src = format!("function f(x: {ty}) -> {ty} {{\n  return x\n}}\n");
        assert_eq!(rift::format::format_def(&src), src);
    }
    let src = "function f(a: I64, b: I64, xs: List<fn() -> Unit>) -> Bool {\n  return a < list_length<fn() -> Unit>(xs) && b > list_length<fn() -> Unit>(xs)\n}\n";
    assert_eq!(rift::format::format_def(src), src);
    assert!(errors(&format!("module t\n{src}")).is_empty());
}

#[test]
fn user_type_arguments_cannot_widen_callback_inputs() {
    for effect in ["io", "fs", "process", "clock", "random", "env"] {
        for (ty, make, extract) in [
            (
                "Consumer",
                "Consumer<fn() -> Unit> { accept: invoke }",
                "const f = wide.accept\nf(bad)",
            ),
            (
                "ConsumerUnion",
                "ConsumerUnion.Accept(invoke)",
                "match wide {\nConsumerUnion.Accept(f) => f(bad)\n}",
            ),
        ] {
            for (wrap, init, unwrap) in [
                ("X", "narrow", "const wide = widened"),
                ("List<X>", "[narrow]", "const wide = widened[0]"),
                (
                    "Option<X>",
                    "Some(narrow)",
                    "match widened {\nSome(wide) => { BODY }\nNone => {}\n}",
                ),
                (
                    "Result<X, Text>",
                    "Ok(narrow)",
                    "match widened {\nOk(wide) => { BODY }\nErr(_) => {}\n}",
                ),
                (
                    "Map<Text, X>",
                    "map_set<Text, NARROW>(map_empty<Text, NARROW>(), \"k\", narrow)",
                    "match map_get<Text, WIDE>(widened, \"k\") {\nSome(wide) => { BODY }\nNone => {}\n}",
                ),
            ] {
                let narrow_ty = format!("{ty}<fn() -> Unit>");
                let wide_ty = format!("{ty}<fn() -> Unit effects {{ {effect} }}>");
                let end = if unwrap.contains("BODY") {
                    unwrap.replace("BODY", extract)
                } else {
                    format!("{unwrap}\n{extract}")
                }
                .replace("WIDE", &wide_ty);
                let src = format!(
                    "module t\ntype Consumer<T> = record {{ accept: fn(T) -> Unit }}\ntype ConsumerUnion<T> = union {{ Accept(fn(T) -> Unit) }}\nfunction main(bad: fn() -> Unit effects {{ {effect} }}) -> Unit {{\nconst invoke = fn(callback: fn() -> Unit) -> Unit {{ callback() }}\nconst narrow: {narrow_ty} = {make}\nconst widened: {} = {}\n{end}\n}}\n",
                    wrap.replace('X', &wide_ty),
                    init.replace("NARROW", &narrow_ty)
                );
                let found = errors(&src);
                assert!(!found.is_empty(), "unsafe conversion accepted: {src}");
                assert!(
                    found.iter().all(|d| d.code == "TYP001"),
                    "{src}\n{found:#?}"
                );
            }
        }
    }
}

#[test]
fn widening_immutable_containers_does_not_change_pure_aliases() {
    let src = r#"module t
function main() -> Unit {
  const pure = fn() -> Unit {}
  const bad = fn() -> Unit effects { io } { print("unexpected") }
  const xs = [pure]
  const wide: List<fn() -> Unit effects { io }> = xs
  const changed = list_set<fn() -> Unit effects { io }>(wide, 0, bad)
  const _ = changed
  const f = xs[0]
  f()
  const m = map_set<Text, fn() -> Unit>(map_empty<Text, fn() -> Unit>(), "k", pure)
  const wide_map: Map<Text, fn() -> Unit effects { io }> = m
  const changed_map = map_set<Text, fn() -> Unit effects { io }>(wide_map, "k", bad)
  const _ = changed_map
  match map_get<Text, fn() -> Unit>(m, "k") {
    Some(g) => g()
    None => {}
  }
}
"#;
    let ws = build(&[("t.rift", src)]);
    assert!(errors(src).is_empty(), "{:#?}", errors(src));
    let mut out = Vec::new();
    let mut host = rift::host::LiveHost::new(&mut out, false);
    rift::vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        rift::vm::Limits::default(),
    )
    .unwrap();
    drop(host);
    assert!(out.is_empty(), "a pure alias performed I/O: {out:?}");
}
