//! Tests for direct record-field narrowing in `rift stops` and constraint-aware
//! `law` input sampling.

use rift::host::LiveHost;
use rift::stops::Verdict;
use rift::store::Workspace;
use rift::vm::{self, Limits, Native};

fn stops_of(src: &str, func: &str) -> Vec<(String, Verdict)> {
    let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    let errs: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(errs.is_empty(), "unexpected diagnostics: {errs:#?}");
    let id = ws.lookup("t", func).expect("missing function");
    rift::stops::analyse(&ws, id)
        .expect("missing analysis")
        .into_iter()
        .map(|s| (format!("{:?}:{}", s.kind, s.what), s.verdict))
        .collect()
}

fn non_lint_diags(src: &str) -> Vec<(&'static str, String)> {
    let (mut ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    ws.run_examples();
    ws.diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .map(|d| (d.code, d.message))
        .collect()
}

#[test]
fn prover_narrows_record_fields_directly_and_stays_sound_on_reassignment() {
    let src = r#"module t

type Order = record {
  qty: I64
  price: I64
}

type Span = record {
  lo: I64
  hi: I64
}

type Bag = record {
  items: List<I64>
}

type Wrap<T> = record {
  val: T
  tag: I64
}

function div_after_gt(o: Order) -> I64 {
  if o.qty > 0 {
    return 100 / o.qty
  }
  return 0
}

function div_after_ne(o: Order) -> I64 {
  if o.qty != 0 {
    return 100 / o.qty
  }
  return 0
}

function span_width(s: Span) -> I64 {
  if s.lo >= 0 && s.hi >= s.lo && s.hi <= 1000000 {
    return s.hi - s.lo
  }
  return 0
}

function bag_get(b: Bag, i: I64) -> I64 {
  if i >= 0 && i < list_length<I64>(b.items) {
    return b.items[i]
  }
  return 0
}

function swap_sound() -> I64 {
  var s = Span { lo: 2, hi: 10 }
  s = Span { lo: s.hi, hi: s.lo }
  // After simultaneous swap: s.lo == 10, s.hi == 2
  return 100 / s.lo + 100 / s.hi
}

function swap_open_after_unknown(x: I64) -> I64 {
  var s = Span { lo: 1, hi: 2 }
  s = Span { lo: x, hi: 2 }
  return 100 / s.lo
}

function need_pos_order(o: Order) -> I64
requires o.qty > 0
{
  return 100 / o.qty
}

function call_pos_order(o: Order) -> I64 {
  if o.qty > 0 {
    return need_pos_order(o)
  }
  return 0
}

function make_pos_order(x: I64) -> Order
ensures result.qty > 0
{
  if x > 0 {
    return Order { qty: x, price: 10 }
  }
  return Order { qty: 1, price: 10 }
}

function use_ensures_order(x: I64) -> I64 {
  const o = make_pos_order(x)
  return 100 / o.qty
}

function generic_wrap_div(w: Wrap<I64>) -> I64 {
  if w.val > 0 {
    return 100 / w.val
  }
  return 0
}

type Cursor = record {
  i: I64
  n: I64
}

function loop_record_index(xs: List<I64>) -> I64 {
  var c = Cursor { i: 0, n: list_length<I64>(xs) }
  var last = 0
  while c.i < c.n {
    last = xs[c.i]
    c = Cursor { ..c, i: c.i + 1 }
  }
  return last
}

function main() -> I64 {
  const o = Order { qty: 4, price: 5 }
  const s = Span { lo: 3, hi: 15 }
  const b = Bag { items: [10, 20, 30] }
  const w = Wrap<I64> { val: 5, tag: 1 }
  const a = div_after_gt(o) + div_after_ne(o) + span_width(s) + bag_get(b, 1)
  const c = swap_sound() + call_pos_order(o) + use_ensures_order(0)
  return a + c + generic_wrap_div(w) + loop_record_index([7, 8, 9])
}
"#;

    for func in [
        "div_after_gt",
        "div_after_ne",
        "span_width",
        "bag_get",
        "swap_sound",
        "need_pos_order",
        "call_pos_order",
        "make_pos_order",
        "use_ensures_order",
        "generic_wrap_div",
        "loop_record_index",
    ] {
        let sites = stops_of(src, func);
        assert!(
            !sites.is_empty(),
            "expected at least one stop site in `{func}`"
        );
        for (what, verdict) in &sites {
            assert_eq!(
                *verdict,
                Verdict::Proved,
                "expected `{func}` site `{what}` to be proved, got {verdict:?}"
            );
        }
    }

    // Reassigning a record field to an unconstrained value MUST leave the division open.
    let open_sites = stops_of(src, "swap_open_after_unknown");
    assert!(
        open_sites
            .iter()
            .any(|(_, v)| matches!(v, Verdict::Open(_))),
        "expected open site after reassigning record field to unknown x, got {open_sites:?}"
    );

    // Execute all proved functions under audited proofs across Off, Tir, and Typed.
    let (mut ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    ws.audit_proofs();
    ws.prove_stops();
    let entry = ws.lookup("t", "main").unwrap();
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let val = vm::run(
            &ws,
            entry,
            Vec::new(),
            &mut host,
            Limits {
                native,
                ..Limits::default()
            },
        )
        .unwrap_or_else(|e| panic!("mode {native:?} stopped unexpectedly: {e:?}"));
        assert_eq!(format!("{val:?}"), "Int(296)");
    }
}

#[test]
fn law_input_sampling_handles_coupled_inequalities_without_false_law006() {
    let ok_laws = r#"module t

law ordered_chain(a: I64, b: I64, c: I64, d: I64)
requires a >= 10 && a <= 100 && b >= a + 5 && b <= 100 && c >= b + 5 && c <= 100 && d >= c + 5 && d <= 100
{
  return d - a >= 15 && a >= 10 && d <= 100
}

law pure_order_chain(a: I64, b: I64, c: I64, d: I64)
requires a >= 10 && a <= b && b <= c && c <= d && d <= 100
{
  return a <= d && a >= 10 && d <= 100
}

law coupled_sum(a: I64, b: I64)
requires a >= 0 && a <= 1000
requires b >= 0 && b <= 1000
requires a + b >= 500
requires a + b <= 1000
{
  return a + b >= 500 && a + b <= 1000
}

law shifted_window(n: I64)
requires n >= 10000
requires n <= 10100
{
  return n - 10000 >= 0 && n - 10000 <= 100
}

law unsigned_range(x: U8, y: U32, z: U64)
requires x >= 200 && x <= 250
requires y >= 1000000 && y <= 2000000
requires z >= 100 && z <= 500
{
  return x >= 200 && y >= 1000000 && z >= 100
}
"#;
    let diags = non_lint_diags(ok_laws);
    assert!(
        diags.is_empty(),
        "expected all coupled laws to pass, got {diags:#?}"
    );

    // False law inside a narrow shifted range is still caught (LAW001, not LAW006).
    let false_in_window = r#"module t

law fails_at_boundary(n: I64)
requires n >= 10000 && n <= 10100
{
  return n > 10000
}
"#;
    let diags = non_lint_diags(false_in_window);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].0, "LAW001");

    // Unsatisfiable inequality constraints still report LAW006.
    let unsat = r#"module t

law impossible(a: I64)
requires a >= 20 && a <= 10
{
  return true
}
"#;
    let diags = non_lint_diags(unsat);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].0, "LAW006");

    // Exact equality predicate still reports LAW006.
    let exact_eq = r#"module t

law exact(n: I64)
requires n == 12345
{
  return n == 12345
}
"#;
    let diags = non_lint_diags(exact_eq);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].0, "LAW006");

    // Overflowing arithmetic in `requires` is NOT narrowed away: LAW002 is preserved.
    let traps_in_requires = r#"module t

law grows(n: I64)
requires n + 1 <= 9223372036854775807
{
  return true
}
"#;
    let diags = non_lint_diags(traps_in_requires);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].0, "LAW002");

    // A later safe clause cannot narrow away a trap in an earlier `requires` clause.
    let traps_before_bound = r#"module t

law grows_then_bound(n: I64)
requires n + 1 <= 9223372036854775807
requires n <= 100
{
  return true
}
"#;
    let diags = non_lint_diags(traps_before_bound);
    assert_eq!(diags.len(), 1, "{diags:#?}");
    assert_eq!(diags[0].0, "LAW002");
}
