mod common;

#[test]
fn changing_bounds_and_handlers_invalidates_examples() {
    let mut ws = common::modes::workspace(&[(
        "t.rift",
        r#"module t

type Port = refined I64(1, 65535)

function fixed() -> I64 { return 1 }
function zero() -> I64 { return 0 }

function available() -> Bool
handle now_ms = fixed
example available()
{ return Port(now_ms()) != None }
"#,
    )]);
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 0));
    let port = ws.lookup("t", "Port").unwrap();
    ws.replace_def(port, "type Port = refined I64(0, 0)".into());
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 1));
    let available = ws.lookup("t", "available").unwrap();
    ws.replace_def(available, "function available() -> Bool\nhandle now_ms = zero\nexample available()\n{ return Port(now_ms()) != None }".into());
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 0));
    let zero = ws.lookup("t", "zero").unwrap();
    ws.replace_def(zero, "function zero() -> Bool { return true }".into());
    assert!(ws.errors().iter().any(|d| d.code == "EFF005"));
}

#[test]
fn malformed_ranges_and_invalid_handlers_fail_at_check_time() {
    for (code, body) in [
        ("SYN007", "type Bad = refined I64(2, 1)"),
        ("SYN007", "type Bad = refined U8(-1, 1)"),
        ("SYN007", "type Bad = refined U8(1, 256)"),
        ("SYN007", "type Bad = refined U32(1, 4294967296)"),
        ("SYN007", "type Bad = refined I32(-2147483649, 1)"),
        ("SYN007", "type Bad = refined U64(0, 1)"),
        ("SYN004", "type Bad = refined I64(0, 9223372036854775808)"),
        (
            "EFF005",
            "function bad() -> I64 handle now_ms = bad { return now_ms() }",
        ),
        (
            "EFF005",
            "function bad() -> I64 handle now_ms = fixed handle now_ms = fixed { return now_ms() }",
        ),
        (
            "EFF005",
            "function bad() -> I64 handle text_length = fixed { return 1 }",
        ),
        (
            "EFF005",
            "function bad() -> I64 handle print = fixed { return 1 }",
        ),
        (
            "EFF001",
            "function bad() -> I64 handle now_ms = real { return now_ms() }",
        ),
        (
            "EFF001",
            "function bad() -> I64 handle now_ms = fixed { return real() }",
        ),
    ] {
        let text = format!(
            "module t\nfunction fixed() -> I64 {{ return 0 }}\nfunction real() -> I64 effects {{ clock }} {{ return now_ms() }}\n{body}\n"
        );
        let ws = common::build(&[("t.rift", &text)]);
        let errors = ws.errors();
        assert!(errors.iter().any(|d| d.code == code), "{body}: {errors:?}");
    }
}

#[test]
fn a_handler_can_be_imported_and_a_range_can_span_all_of_i64() {
    let mut ws = common::modes::workspace(&[
        (
            "clock.rift",
            "module clock\nfunction frozen() -> I64 { return 123 }",
        ),
        (
            "t.rift",
            r#"module t
import clock

type Full = refined I64(-9223372036854775808, 9223372036854775807)
function current() -> Option<Full>
handle now_ms = clock.frozen
example current() == Full(123)
example current() != None && Full(-9223372036854775808) != None && Full(9223372036854775807) != None
{ return Full(now_ms()) }
"#,
        ),
    ]);
    ws.run_examples();
    assert_eq!(ws.example_counts(), (2, 0));
}

#[test]
fn editing_a_helper_or_its_range_restores_the_callers_division_check() {
    use rift::stops::{Kind, Verdict};
    use rift::value::Value;
    use rift::vm::Native;

    let mut ws = common::modes::workspace(&[(
        "t.rift",
        r#"module t
type Size = refined I64(1, 64)
function parse(n: I64, other: Size) -> Option<Size> { return Size(n) }
function divide(n: I64, other: Size) -> Option<I64> {
  const size = parse(n, other)?
  return Some(100 / size.value)
}
"#,
    )]);
    let divide = ws.lookup("t", "divide").unwrap();
    let parse = ws.lookup("t", "parse").unwrap();
    let size = ws.lookup("t", "Size").unwrap();
    let check = |ws: &mut rift::store::Workspace, proved: bool| {
        ws.prove_stops();
        assert!(ws.errors().is_empty(), "{:?}", ws.errors());
        let site = ws
            .stop_sites(divide)
            .unwrap()
            .iter()
            .find(|site| site.kind == Kind::ZeroDivision)
            .unwrap();
        assert_eq!(site.verdict == Verdict::Proved, proved);
        for mode in [Native::Off, Native::Tir, Native::Typed] {
            let (out, _) = common::modes::run_entry(
                ws,
                divide,
                vec![Value::Int(0), Value::Int(0)],
                mode,
                None,
            );
            assert_eq!(out.result.is_ok(), proved, "{mode:?}: {out:?}");
        }
    };
    check(&mut ws, true);
    ws.replace_def(size, "type Size = refined I64(0, 64)".into());
    check(&mut ws, false);
    ws.replace_def(size, "type Size = refined I64(1, 64)".into());
    check(&mut ws, true);
    ws.replace_def(
        parse,
        "function parse(n: I64, other: Size) -> Option<Size> { return Some(other) }".into(),
    );
    check(&mut ws, false);
}

#[test]
fn generic_index_checks_belong_to_the_original_list() {
    use rift::stops::{Kind, Verdict};
    let mut ws = common::modes::workspace(&[(
        "t.rift",
        r#"module t
type Index = refined I64(0, 100000)
function index_for<T>(xs: List<T>, n: I64) -> Option<Index> {
  if n >= list_length<T>(xs) { return None }
  return Index(n)
}
function read(xs: List<I64>, n: I64) -> Option<I64> {
  const i = index_for<I64>(xs, n)?
  return Some(xs[i.value])
}
function wrong(xs: List<Text>, ys: List<Text>, n: I64) -> Option<Text> {
  const i = index_for<Text>(xs, n)?
  return Some(ys[i.value])
}
"#,
    )]);
    let check = |ws: &mut rift::store::Workspace, safe: bool| {
        ws.prove_stops();
        for (name, proved) in [("read", safe), ("wrong", false)] {
            let id = ws.lookup("t", name).unwrap();
            let site = ws
                .stop_sites(id)
                .unwrap()
                .iter()
                .find(|site| site.kind == Kind::Index)
                .unwrap();
            assert_eq!(site.verdict == Verdict::Proved, proved, "{name}");
        }
    };
    check(&mut ws, true);
    let helper = ws.lookup("t", "index_for").unwrap();
    ws.replace_def(
        helper,
        "function index_for<T>(xs: List<T>, n: I64) -> Option<Index> { return Index(n) }".into(),
    );
    check(&mut ws, false);
}

#[test]
fn handled_effectful_functions_can_pass_through_an_imported_service() {
    let mut ws = common::modes::workspace(&[
        (
            "service.rift",
            r#"module service
function live() -> I64 effects { clock } { return now_ms() }
function read(clock: fn() -> I64) -> I64 effects { ..clock } { return clock() }
function serve(clock: fn() -> I64) -> I64 effects { ..clock } { return read(clock) }
"#,
        ),
        (
            "t.rift",
            r#"module t
import service
function fixed() -> I64 { return 17 }
function test() -> I64
handle service.live = fixed
handle now_ms = fixed
example test() == 51
{ return service.serve(service.live) + service.serve(now_ms) + service.live() }
"#,
        ),
    ]);
    ws.run_examples();
    assert_eq!(ws.example_counts(), (1, 0));
    let fixed = ws.lookup("t", "fixed").unwrap();
    ws.replace_def(
        fixed,
        "function fixed() -> I64 effects { clock } { return now_ms() }".into(),
    );
    assert!(ws.errors().iter().any(|d| d.code == "EFF001"));
}
