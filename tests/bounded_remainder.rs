//! A positive divisor and a bound on the dividend must hold at every visit.
use rift::host::LiveHost;
use rift::stops::{self, Kind, Site, Verdict};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native};

fn build(src: &str) -> Workspace {
    let (mut ws, _) =
        Workspace::build(vec![("ring.rift".into(), format!("module ring\n{src}"))], 1);
    ws.prove_stops();
    for d in ws.diagnostics() {
        assert!(!rift::diag::is_error(d.code), "{} {}", d.code, d.message);
    }
    ws
}

fn sites(ws: &Workspace, name: &str) -> Vec<Site> {
    stops::analyse(ws, ws.lookup("ring", name).unwrap()).unwrap()
}

fn check(ws: &Workspace, name: &str, a: i64, b: i64, expected: Option<i64>) {
    let id = ws.lookup("ring", name).unwrap();
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let value = vm::run(
            ws,
            id,
            vec![Value::Int(a), Value::Int(b)],
            &mut LiveHost::new(std::io::sink(), false),
            Limits {
                native,
                ..Limits::default()
            },
        );
        assert_eq!(
            value.ok().map(|v| v.as_int()),
            expected,
            "{name}({a}, {b}) in {native:?}"
        );
    }
}

#[test]
fn wrap_and_advance_are_both_proved_and_run_at_the_unsigned_limits() {
    for (ty, max) in [("U8", 255u64), ("U32", u32::MAX.into()), ("U64", u64::MAX)] {
        let ws = build(&format!(
            "function next(i: {ty}, n: {ty}) -> {ty}
requires i < n
ensures result < n
ensures i + 1 != n || result == 0
ensures i + 1 >= n || result == i + 1
{{
  return (i + 1) % n
}}\n"
        ));
        let report = sites(&ws, "next");
        assert_eq!(report.iter().filter(|s| s.kind == Kind::Ensures).count(), 3);
        assert!(
            report.iter().all(|s| s.verdict == Verdict::Proved),
            "{ty} {report:?}"
        );
        assert!(report.iter().any(|s| s.what == "%" && s.bounded_remainder));
        for n in [1, 2, 3, max / 2 + 1, max] {
            for i in [0, n / 2, n - 1] {
                check(&ws, "next", i as i64, n as i64, Some(((i + 1) % n) as i64));
            }
        }
        check(&ws, "next", 0, 0, None);
        check(&ws, "next", max as i64, max as i64, None);
    }
}

#[test]
fn do_not_use_a_bound_that_is_signed_missing_or_lost_in_a_loop() {
    let ws = build(
        "function signed(a: I64, b: I64) -> I64
requires b > 0
requires a <= b
{ return a % b }

function wide(a: U64, b: U64) -> U64
requires b > 0
{ return a % b }

function maybezero(a: U64, b: U64) -> U64
requires a <= b
{ return a % b }

function later(a: U64, b: U64) -> U64
requires b > 0
requires a <= b
{
  var i = a
  var count = 0
  var r = a
  while count < 2 {
    r = i % b
    i = i + 1
    count = count + 1
  }
  return r
}
",
    );
    for name in ["signed", "wide", "maybezero", "later"] {
        let report = sites(&ws, name);
        assert!(
            report.iter().any(|s| s.what == "%" && !s.bounded_remainder),
            "{name} {report:?}"
        );
    }
    check(&ws, "signed", -11, 3, Some(-2));
    check(&ws, "wide", 11, 3, Some(2));
    check(&ws, "maybezero", 0, 0, None);
    check(&ws, "later", 3, 3, Some(1));
}

#[test]
fn false_postconditions_remain_open_on_either_path() {
    for (claim, input) in [("result == 0", 1), ("result == a", 3)] {
        let ws = build(&format!(
            "function bad(a: U64, b: U64) -> U64
requires b > 0
requires a <= b
ensures {claim}
{{ return a % b }}
"
        ));
        let report = sites(&ws, "bad");
        assert!(
            report
                .iter()
                .any(|s| s.kind == Kind::Ensures && s.verdict != Verdict::Proved),
            "{claim} {report:?}"
        );
        check(&ws, "bad", input, 3, None);
    }
}
