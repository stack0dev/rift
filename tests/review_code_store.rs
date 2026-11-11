//! Machine code compiled once per function and shared across entries (plan 056): a
//! function that many tested definitions call is generated once, an edit generates the
//! edited function and its callers again and nothing else, runs on several threads share
//! code while another thread adds a batch, and code compiled for one request is called
//! from the code of a later one.

mod common;

use common::modes::*;
use common::numbers::{self, Rng};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{Native, Stats};

/// Whether this platform has machine code: elsewhere every typed function runs in the
/// typed interpreter, and nothing is compiled.
const MACHINE: bool = cfg!(all(target_arch = "aarch64", target_os = "macos"));

const TYPED: Modes = Modes {
    base: Native::Off,
    new: Native::Typed,
};

/// `helper` and fifty functions `c0` to `c49` that call it, each with one example.
fn fifty_callers() -> String {
    let mut src = String::from("function helper(n: I64) -> I64 {\n  return n * 3 + 1\n}\n\n");
    for k in 0..50 {
        src.push_str(&format!(
            "function c{k}(n: I64) -> I64\nexample c{k}(1) == {}\n{{\n  return helper(n) + {k}\n}}\n\n",
            4 + k
        ));
    }
    program(&src)
}

fn checked(src: &str) -> Workspace {
    let mut ws = workspace(&[("t.rift", src)]);
    ws.examples_native = Native::Typed;
    ws.run_examples();
    ws
}

fn replace(ws: &mut Workspace, name: &str, from: &str, to: &str) {
    let id = ws.lookup("t", name).unwrap();
    let text = ws.def_text(id).replace(from, to);
    assert_ne!(text, ws.def_text(id), "the edit changes `{name}`");
    ws.replace_def(id, text);
}

/// What `ws`'s code store has done: the functions it generated and the batches.
fn generated(ws: &Workspace) -> (u64, u64) {
    (ws.functions_compiled(), ws.code_batches())
}

#[test]
#[ignore = "plan 056 step 2: code is compiled per graph until the store exists"]
fn a_check_where_fifty_tested_functions_call_one_helper_generates_it_once_in_one_batch() {
    let ws = checked(&fifty_callers());
    assert_eq!(ws.example_counts(), (50, 0));
    if !MACHINE {
        assert_eq!(generated(&ws), (0, 0));
        return;
    }
    // `helper` and the fifty callers, in the one batch of the check.
    assert_eq!(generated(&ws), (51, 1));
}

#[test]
#[ignore = "plan 056 step 2: code is compiled per graph until the store exists"]
fn a_second_check_and_runs_of_the_tested_functions_generate_nothing() {
    let mut ws = checked(&fifty_callers());
    let before = generated(&ws);
    // Nothing changed, so the check keeps every result and runs nothing.
    ws.run_examples();
    assert_eq!(generated(&ws), before);
    // A run of each tested function finds its code, which the check made.
    for k in 0..50 {
        let entry = ws.lookup("t", &format!("c{k}")).unwrap();
        let (o, _) = run_entry(&ws, entry, vec![Value::Int(2)], Native::Typed, None);
        assert_eq!(o.result, Ok(format!("Int({})", 7 + k)));
    }
    assert_eq!(generated(&ws), before);
}

#[test]
#[ignore = "plan 056 step 3: an edit drops the code of every graph until the store exists"]
fn an_edit_generates_the_edited_function_and_its_callers_again_and_nothing_else() {
    let mut ws = checked(&fifty_callers());
    let first = generated(&ws);
    // Every example is false after this edit.
    replace(&mut ws, "helper", "n * 3 + 1", "n * 3 + 2");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (50, 50));
    let after_helper = generated(&ws);
    if MACHINE {
        assert_eq!(after_helper, (first.0 + 51, first.1 + 1));
    }
    // One caller: its own code, and nothing that calls it.
    replace(&mut ws, "c7", "helper(n) + 7", "helper(n) + 6");
    ws.run_examples();
    assert_eq!(ws.example_counts(), (50, 49));
    if MACHINE {
        assert_eq!(generated(&ws), (after_helper.0 + 1, after_helper.1 + 1));
    }
    // The runs see the new code.
    let c7 = ws.lookup("t", "c7").unwrap();
    let (o, _) = run_entry(&ws, c7, vec![Value::Int(1)], Native::Typed, None);
    assert_eq!(o.result, Ok("Int(11)".into()));
}

/// `left` and `right` share `text_of` and `shared`; `late` calls `right` and `extra`,
/// which nothing else calls.
const SHARED: &str = "function shared(n: I64) -> I64 {
  var s = 0
  var i = 0
  while i < n {
    s = s + i * 3 % 7
    i = i + 1
  }
  return s
}

function text_of(n: I64) -> Text {
  return \"v\" + text_of_int(shared(n))
}

function left(n: I64) -> Text {
  return text_of(n) + \"/\" + text_of_int(shared(n + 1))
}

function right(n: I64) -> Text {
  return text_of(n + 2) + \"|\" + text_of(n)
}

function extra(n: I64) -> I64 {
  const f = fn(x: I64) -> I64 { return shared(x) * 2 }
  return f(n)
}

function late(n: I64) -> Text {
  return right(n) + text_of_int(extra(n))
}
";

/// The results of `name(n)` for `n` in `0..count`, in `mode`.
fn results_of(ws: &Workspace, name: &str, count: i64, mode: Native) -> Vec<String> {
    let entry = ws.lookup("t", name).unwrap();
    (0..count)
        .map(|n| {
            let (o, _) = run_entry(ws, entry, vec![Value::Int(n)], mode, None);
            o.result.expect("the run ends normally")
        })
        .collect()
}

#[test]
#[ignore = "plan 056 step 2: code is compiled per graph until the store exists"]
fn runs_on_two_threads_share_code_while_a_third_adds_a_batch() {
    let src = program(SHARED);
    // On one thread, and in the bytecode interpreter.
    let one = workspace(&[("t.rift", &src)]);
    let want: Vec<Vec<String>> = ["left", "right", "late"]
        .iter()
        .map(|name| {
            let typed = results_of(&one, name, 200, Native::Typed);
            assert_eq!(typed, results_of(&one, name, 200, Native::Off), "{name}");
            typed
        })
        .collect();
    let ws = workspace(&[("t.rift", &src)]);
    let barrier = std::sync::Barrier::new(3);
    let got: Vec<Vec<String>> = std::thread::scope(|s| {
        let threads: Vec<_> = ["left", "right", "late"]
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let (ws, barrier) = (&ws, &barrier);
                s.spawn(move || {
                    let entry = ws.lookup("t", name).unwrap();
                    let run = |n: i64| {
                        let (o, _) = run_entry(ws, entry, vec![Value::Int(n)], Native::Typed, None);
                        o.result.expect("the run ends normally")
                    };
                    let mut out = Vec::with_capacity(200);
                    // `left` and `right` run once before `late` starts, so `late` adds
                    // its batch while they run.
                    if i < 2 {
                        out.push(run(0));
                    }
                    barrier.wait();
                    for n in out.len() as i64..200 {
                        out.push(run(n));
                    }
                    out
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(got, want);
    if MACHINE {
        // Six functions, each generated once: `left`'s batch or `right`'s holds
        // `text_of` and `shared`, and `late`'s holds `late` and `extra`.
        assert_eq!(generated(&ws), (6, 3));
    }
}

#[test]
#[ignore = "plan 056 step 2: code is compiled per graph until the store exists"]
fn two_hundred_rounds_of_runs_on_two_threads_agree_with_one_thread() {
    let src = program(SHARED);
    let one = workspace(&[("t.rift", &src)]);
    let want = [
        results_of(&one, "left", 20, Native::Typed),
        results_of(&one, "right", 20, Native::Typed),
    ];
    for round in 0..200 {
        let ws = workspace(&[("t.rift", &src)]);
        let got = std::thread::scope(|s| {
            let threads = ["left", "right"].map(|name| {
                let ws = &ws;
                s.spawn(move || results_of(ws, name, 20, Native::Typed))
            });
            threads.map(|t| t.join().unwrap())
        });
        assert_eq!(got, want, "round {round}");
        if MACHINE {
            assert_eq!(generated(&ws), (4, 2), "round {round}");
        }
    }
}

/// Old code: `make_adder` makes a function value, `deep` stops at its innermost call,
/// and `spin` loops. `warm` calls them all; `fresh`, compiled after `warm`, calls them
/// from new code.
const ACROSS: &str = "function make_adder(k: I64) -> fn(I64) -> I64 {
  return fn(x: I64) -> I64 { return x + k }
}

function deep(n: I64) -> I64 {
  if n == 0 {
    return 10 / n
  }
  return deep(n - 1) + 1
}

function spin(n: I64) -> I64 {
  var s = 0
  var i = 0
  while i < n {
    s = s + i
    i = i + 1
  }
  return s
}

function inc(x: I64) -> I64 {
  return x + 1
}

function warm(n: I64) -> I64 {
  const f = make_adder(n)
  if n > 100 {
    return deep(n)
  }
  return f(spin(n)) + inc(n)
}

function fresh(n: I64) -> I64 {
  const add = make_adder(n)
  const g = inc
  const a = add(spin(n)) + g(n)
  if n > 2 {
    return a + deep(n)
  }
  return a
}
";

/// A workspace of `ACROSS` whose `warm` ran in `typed` mode, so its graph has code.
fn warmed() -> Workspace {
    let ws = workspace(&[("t.rift", &program(ACROSS))]);
    let warm = ws.lookup("t", "warm").unwrap();
    let (o, _) = run_entry(&ws, warm, vec![Value::Int(2)], Native::Typed, None);
    assert_eq!(o.result, Ok("Int(6)".into()));
    if MACHINE {
        assert_eq!(generated(&ws), (5, 1));
    }
    ws
}

#[test]
#[ignore = "plan 056 step 2: code is compiled per graph until the store exists"]
fn new_code_calls_old_code_and_its_function_values_and_a_stop_in_it_has_every_frame() {
    let ws = warmed();
    let fresh = ws.lookup("t", "fresh").unwrap();
    // `add` was made by old code; `g` names an old function, whose value entry the new
    // batch holds.
    let (o, _) = agree_counted(TYPED, &ws, fresh, &[Value::Int(2)], None, "fresh(2)");
    assert_eq!(o.result, Ok("Int(6)".into()));
    if MACHINE {
        // Only `fresh` is new.
        assert_eq!(generated(&ws), (6, 2));
    }
    // A stop four calls deep in old code, under new code.
    let (o, _) = agree_counted(TYPED, &ws, fresh, &[Value::Int(3)], None, "fresh(3)");
    assert_eq!(message(&o), "division by zero");
    assert_eq!(
        frame_names(&o),
        ["t.deep", "t.deep", "t.deep", "t.deep", "t.fresh"]
    );
    if MACHINE {
        assert_eq!(generated(&ws), (6, 2));
    }
}

#[test]
#[ignore = "plan 056 step 2: code is compiled per graph until the store exists"]
fn every_step_limit_from_1_to_300_agrees_on_new_code_that_calls_old_code() {
    for limit in 1..=300 {
        let ws = warmed();
        let fresh = ws.lookup("t", "fresh").unwrap();
        let what = format!("fresh(3) with {limit} steps");
        agree_counted(TYPED, &ws, fresh, &[Value::Int(3)], Some(limit), &what);
        if MACHINE {
            assert_eq!(generated(&ws), (6, 2), "{what}");
        }
    }
}

/// Prints what each comparison program counted in the `tir` and `typed` modes, so the
/// output of two builds can be compared:
/// `cargo test --release --test review_code_store stats_of_every -- --ignored --nocapture`.
#[test]
#[ignore]
fn stats_of_every_comparison_program_printed() {
    let print = |name: &str, ws: &Workspace| {
        for mode in [Native::Tir, Native::Typed] {
            let entry = rift::vm::find_entry(ws, None).unwrap();
            let (o, stats): (_, Stats) = run_entry(ws, entry, Vec::new(), mode, Some(1_000_000));
            println!("{name} {mode:?} {stats:?} {:?}", o.result.is_ok());
        }
    };
    for name in BENCHMARKS {
        let path = manifest(&format!("bench/lang/rift/{name}.rift"));
        let text = std::fs::read_to_string(&path).unwrap();
        print(name, &workspace(&[(&format!("{name}.rift"), &text)]));
    }
    let mut rng = Rng(numbers::SEED);
    for n in 0..200 {
        let (src, next) = numbers::generated_program(rng);
        rng = next;
        print(&format!("numbers {n}"), &workspace(&[("t.rift", &src)]));
    }
    for n in 0..200 {
        let (src, _, next) = numbers::generated_function_program(rng);
        rng = next;
        print(&format!("functions {n}"), &workspace(&[("t.rift", &src)]));
    }
    for n in 0..200 {
        let (src, next) = numbers::generated_owned_program(rng);
        rng = next;
        print(&format!("owned {n}"), &workspace(&[("t.rift", &src)]));
    }
    print(
        "shared",
        &workspace(&[(
            "t.rift",
            &program(&format!(
                "{SHARED}\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(late(3) + left(4))\n}}\n"
            )),
        )]),
    );
    print(
        "across",
        &workspace(&[(
            "t.rift",
            &program(&format!(
                "{ACROSS}\nfunction main() -> Unit\neffects {{ io }}\n{{\n  print(text_of_int(warm(2) + fresh(2)))\n}}\n"
            )),
        )]),
    );
}
