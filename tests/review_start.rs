//! The cost of starting a run in the typed modes (plan 051): what a run decides from the
//! typed forms alone is kept in the workspace and shared by every run and thread, and
//! machine code runs on a stack kept per thread. These tests check that an edit makes
//! the next run decide again, that many runs decide once, that runs on many threads
//! agree with one thread, and that a run started inside another run on the same thread
//! gets a stack of its own.

mod common;

use common::modes::*;
use rift::host::Host;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native};

/// The modes that use the typed form.
const TYPED_MODES: [Native; 2] = [Native::Tir, Native::Typed];

/// A body of `n` local variables. A function with 8,200 locals has no typed form, so a
/// function with this body runs as bytecode.
fn locals(n: usize) -> String {
    let mut out = "var v0 = 0".to_string();
    for i in 1..n {
        out.push_str(&format!("\n  var v{i} = {i}"));
    }
    out
}

/// `probe` runs in the typed form from its start. `wide` runs as bytecode and calls
/// `caller` and `step`; `step` calls a function value, so in a run whose entry is
/// bytecode it runs as bytecode too.
fn edit_program() -> String {
    program(&format!(
        "function helper(n: I64) -> I64 {{
  return n + 1
}}

function caller(n: I64) -> I64 {{
  return helper(n) * 2
}}

function step(n: I64) -> I64 {{
  const f = fn(x: I64) -> I64 {{ return x + 3 }}
  return f(n)
}}

function probe(n: I64) -> I64 {{
  return caller(n) + step(n)
}}

function wide(n: I64) -> I64 {{
  {}
  return caller(n) + step(n) + v0
}}
",
        locals(8200)
    ))
}

/// Runs `t.name(n)` in `mode`, checks that it agrees with bytecode, and returns the
/// result.
fn result(ws: &Workspace, mode: Native, name: &str, n: i64) -> String {
    let m = Modes {
        base: Native::Off,
        new: mode,
    };
    let entry = ws.lookup("t", name).unwrap();
    let (o, _) = agree_counted(m, ws, entry, &[Value::Int(n)], None, name);
    o.result.expect("the run ends normally")
}

fn replace(ws: &mut Workspace, name: &str, from: &str, to: &str) {
    let id = ws.lookup("t", name).unwrap();
    let text = ws.def_text(id).replace(from, to);
    assert_ne!(text, ws.def_text(id), "the edit changes `{name}`");
    ws.replace_def(id, text);
}

fn assert_no_errors(ws: &Workspace) {
    let errors: Vec<_> = common::diags_of(ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

#[test]
fn each_edit_of_a_callee_changes_the_next_run_in_the_typed_modes() {
    for mode in TYPED_MODES {
        let mut ws = workspace(&[("t.rift", &edit_program())]);
        let both = |ws: &Workspace| {
            assert_no_errors(ws);
            (result(ws, mode, "probe", 10), result(ws, mode, "wide", 10))
        };
        // caller(10) = 22, step(10) = 13.
        assert_eq!(both(&ws), ("Int(35)".into(), "Int(35)".into()), "{mode:?}");
        // Twice, so a second run uses what the first one kept.
        assert_eq!(both(&ws), ("Int(35)".into(), "Int(35)".into()), "{mode:?}");

        // The body of a callee's callee.
        replace(&mut ws, "helper", "return n + 1", "return n + 5");
        assert_eq!(both(&ws), ("Int(43)".into(), "Int(43)".into()), "{mode:?}");

        // The signature of a callee's callee; its caller changes with it.
        replace(
            &mut ws,
            "helper",
            "helper(n: I64) -> I64 {\n  return n + 5",
            "helper(n: I64, k: I64) -> I64 {\n  return n + k",
        );
        replace(&mut ws, "caller", "helper(n)", "helper(n, 7)");
        assert_eq!(both(&ws), ("Int(47)".into(), "Int(47)".into()), "{mode:?}");

        // A function value inside a callee.
        replace(&mut ws, "step", "return x + 3", "return x * 3");
        assert_eq!(both(&ws), ("Int(64)".into(), "Int(64)".into()), "{mode:?}");

        // An edit that the graph of `probe` does not hold keeps the results.
        let wide = ws.lookup("t", "wide").unwrap();
        let text = ws.def_text(wide).replace("var v0 = 0", "var v0 = 1");
        ws.replace_def(wide, text);
        assert_eq!(both(&ws), ("Int(64)".into(), "Int(65)".into()), "{mode:?}");
    }
}

#[test]
fn removing_and_adding_a_callee_changes_the_next_run_in_the_typed_modes() {
    for mode in TYPED_MODES {
        let mut ws = workspace(&[("t.rift", &edit_program())]);
        assert_eq!(result(&ws, mode, "probe", 1), "Int(8)", "{mode:?}");
        let helper = ws.lookup("t", "helper").unwrap();
        let text = ws.def_text(helper).to_string();
        let file = ws.defs[helper as usize].as_ref().unwrap().file;
        ws.remove_def(helper);
        // `caller` now names a missing function, so it has an error and does not run.
        assert!(!common::diags_of(&ws).is_empty());
        ws.add_def(file, text.replace("return n + 1", "return n + 100"));
        assert_eq!(result(&ws, mode, "probe", 1), "Int(206)", "{mode:?}");
    }
}

#[test]
fn runs_on_8_threads_at_once_agree_with_one_thread() {
    for mode in TYPED_MODES {
        let one = workspace(&[("t.rift", &edit_program())]);
        let expected: Vec<(String, String)> = (0..40)
            .map(|n| {
                (
                    result(&one, mode, "probe", n),
                    result(&one, mode, "wide", n),
                )
            })
            .collect();
        // A new workspace, so the threads race to decide the graphs and build the code.
        let ws = workspace(&[("t.rift", &edit_program())]);
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|t| {
                    let ws = &ws;
                    s.spawn(move || {
                        (0..40)
                            .map(|i| {
                                // Each thread starts at another point.
                                let n = (i + 5 * t) % 40;
                                let pair =
                                    (result(ws, mode, "probe", n), result(ws, mode, "wide", n));
                                (n, pair)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            for h in handles {
                for (n, pair) in h.join().unwrap() {
                    assert_eq!(pair, expected[n as usize], "{mode:?}, n = {n}");
                }
            }
        });
    }
}

/// A host whose `print` runs `t.deep(n)` in `typed` mode on the same thread, inside the
/// run that printed, and keeps the results.
struct NestedHost<'w> {
    ws: &'w Workspace,
    results: Vec<Result<Value, String>>,
}

impl Host for NestedHost<'_> {
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        assert_eq!(name, "print");
        let n: i64 = args[0].as_text().parse().unwrap();
        let deep = self.ws.lookup("t", "deep").unwrap();
        let limits = Limits {
            max_steps: None,
            native: Native::Typed,
        };
        let mut host = NoHost;
        let r = vm::run(self.ws, deep, vec![Value::Int(n)], &mut host, limits);
        self.results.push(r.map_err(|t| t.message));
        Ok(Value::Unit)
    }
}

struct NoHost;

impl Host for NoHost {
    fn effect(&mut self, name: &str, _: &[Value]) -> Result<Value, String> {
        Err(format!("no effects here; the program called `{name}`"))
    }
}

#[test]
fn a_run_started_inside_a_run_on_the_same_thread_gets_a_stack_of_its_own() {
    let src = program(
        "function deep(n: I64) -> I64 {
  if n == 0 {
    return 0
  }
  return deep(n - 1) + 1
}

function outer(n: I64) -> I64
effects { io }
{
  const before = deep(n)
  print(text_of_int(n))
  const after = deep(n + 1)
  print(text_of_int(n + 2))
  return before + after + deep(n + 3)
}
",
    );
    let ws = workspace(&[("t.rift", &src)]);
    let outer = ws.lookup("t", "outer").unwrap();
    for _ in 0..3 {
        let mut host = NestedHost {
            ws: &ws,
            results: Vec::new(),
        };
        let limits = Limits {
            max_steps: None,
            native: Native::Typed,
        };
        let (r, stats) = vm::run_with_stats(&ws, outer, vec![Value::Int(5000)], &mut host, limits);
        assert_eq!(r.map_err(|t| t.message), Ok(Value::Int(5000 + 5001 + 5003)));
        // `outer` holds text, so it is an owned graph; its three calls of `deep` enter a
        // graph of number functions.
        assert_eq!((stats.owned_machine_entries, stats.machine_entries), (1, 3));
        assert_eq!(host.results, [Ok(Value::Int(5000)), Ok(Value::Int(5002))]);
    }
}

#[test]
fn a_thousand_runs_of_one_entry_decide_its_graph_once() {
    for mode in TYPED_MODES {
        let mut ws = workspace(&[("t.rift", &edit_program())]);
        let probe = ws.lookup("t", "probe").unwrap();
        let wide = ws.lookup("t", "wide").unwrap();
        let run = |ws: &Workspace, entry, n: i64| {
            let (o, _) = run_entry(ws, entry, vec![Value::Int(n)], mode, None);
            o.result.expect("the run ends normally")
        };
        assert_eq!(ws.typed_decisions(), 0);
        assert_eq!(run(&ws, probe, 10), "Int(35)");
        // One decision for `probe` sets the answers of its whole graph.
        assert_eq!(ws.typed_decisions(), 1, "{mode:?}");
        assert_eq!(run(&ws, wide, 10), "Int(35)");
        // `wide` has no typed form; `caller` and `step` were decided with `probe`.
        assert_eq!(ws.typed_decisions(), 2, "{mode:?}");
        let builds = ws.typed_code_builds();
        // In `typed` mode: the code of the graph of `probe`, and of `caller`, which `wide`
        // calls.
        assert_eq!(builds, 2 * u64::from(mode == Native::Typed), "{mode:?}");
        for n in 0..1000 {
            assert_eq!(run(&ws, probe, n), format!("Int({})", 3 * n + 5));
        }
        for n in 0..1000 {
            assert_eq!(run(&ws, wide, n), format!("Int({})", 3 * n + 5));
        }
        assert_eq!(ws.typed_decisions(), 2, "{mode:?}");
        assert_eq!(ws.typed_code_builds(), builds, "{mode:?}");

        // An edit of `helper` drops every answer decided from it, once.
        replace(&mut ws, "helper", "return n + 1", "return n + 2");
        assert_eq!(run(&ws, probe, 10), "Int(37)");
        assert_eq!(run(&ws, wide, 10), "Int(37)");
        for n in 0..100 {
            assert_eq!(run(&ws, probe, n), format!("Int({})", 3 * n + 7));
        }
        // `probe` is decided again; the answer for `wide` read only its own typed form,
        // which the edit keeps.
        assert_eq!(ws.typed_decisions(), 3, "{mode:?}");
        assert_eq!(ws.typed_code_builds(), 2 * builds, "{mode:?}");
    }
}
