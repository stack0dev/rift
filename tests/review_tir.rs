//! Number functions run in the typed interpreter (plan 040): each program runs in the
//! bytecode interpreter only (`off`) and with number functions in the typed interpreter
//! (`tir`). The two runs must print the same output, end the same way with the same
//! error message and frames, and count the same steps. The programs are in
//! `common::modes`, which `tests/review_typed_code.rs` also runs.

mod common;

use common::modes::{self, *};
use rift::check::SymbolId;
use rift::store::Workspace;
use rift::vm::Native;

const M: Modes = Modes {
    base: Native::Off,
    new: Native::Tir,
};

#[test]
fn fib_agrees() {
    modes::fib_agrees(M);
}

#[test]
fn mutual_recursion_agrees() {
    modes::mutual_recursion_agrees(M);
}

#[test]
fn a_loop_with_break_and_continue_and_nested_loops_agrees() {
    modes::a_loop_with_break_and_continue_and_nested_loops_agrees(M);
}

#[test]
fn if_expressions_agree() {
    modes::if_expressions_agree(M);
}

#[test]
fn and_and_or_skip_a_right_side_that_would_stop_the_program() {
    modes::and_and_or_skip_a_right_side_that_would_stop_the_program(M);
}

#[test]
fn every_integer_kind_agrees_on_every_operator_at_its_limits() {
    modes::every_integer_kind_agrees_on_every_operator_at_its_limits(M);
}

#[test]
fn f64_agrees_on_nan_infinities_and_negative_zero() {
    modes::f64_agrees_on_nan_infinities_and_negative_zero(M);
}

#[test]
fn bool_and_unit_values_agree() {
    modes::bool_and_unit_values_agree(M);
}

#[test]
fn requires_and_ensures_agree() {
    modes::requires_and_ensures_agree(M);
}

#[test]
fn an_error_five_number_calls_deep_under_three_bytecode_frames_has_the_whole_call_stack() {
    modes::an_error_five_number_calls_deep_under_three_bytecode_frames_has_the_whole_call_stack(M);
}

#[test]
fn recursion_99_000_deep_agrees() {
    modes::recursion_99_000_deep_agrees(M);
}

#[test]
fn recursion_200_000_deep_stops_with_the_same_forty_frames() {
    modes::recursion_200_000_deep_stops_with_the_same_forty_frames(M);
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_mixed_code() {
    modes::every_step_limit_from_1_to_300_agrees_on_mixed_code(M);
}

#[test]
fn a_number_function_passed_as_a_function_value_to_list_map_agrees() {
    modes::a_number_function_passed_as_a_function_value_to_list_map_agrees(M);
}

#[test]
fn generated_number_functions_agree() {
    modes::generated_number_functions_agree(M);
}

#[test]
fn holding_back_and_editing_a_callee_keeps_the_next_run_right() {
    modes::holding_back_and_editing_a_callee_keeps_the_next_run_right(M);
}

#[test]
fn an_overflow_in_x_equals_x_plus_a_negative_literal_reports_x() {
    modes::an_overflow_in_x_equals_x_plus_a_negative_literal_reports_x(M);
}

#[test]
fn every_benchmark_program_agrees() {
    modes::every_benchmark_program_agrees(M);
}

/// The typed form of `t.name`, printed.
fn printed(ws: &Workspace, name: &str) -> String {
    let id = ws
        .lookup("t", name)
        .expect("the program defines the function");
    ws.typed(id)
        .expect("the function is a number function")
        .to_string()
}

const COUNT: &str = "function count(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    if i % 3 == 0 {
      i = i + 1
      continue
    }
    total = total + i
    i = i + 1
  }
  return total
}
";

#[test]
fn the_printed_form_of_fib_stays_the_same() {
    let ws = workspace(&[("t.rift", &program(FIB))]);
    assert_eq!(
        printed(&ws, "fib"),
        "func t.fib(v0: I64) -> I64
b0:
  v1 = const 2                  ; 2:10
  v2 = lt.I64 v0, v1            ; 2:6
  branch v2, b1(), b2()
b1:
  return v0
b2:
  v3 = const 1                  ; 5:18
  v4 = sub.I64 v0, v3           ; 5:14
  step                          ; 5:10
  v5 = call t.fib(v4)           ; 5:10
  v6 = const 2                  ; 5:31
  v7 = sub.I64 v0, v6           ; 5:27
  step                          ; 5:23
  v8 = call t.fib(v7)           ; 5:23
  v9 = add.I64 v5, v8           ; 5:10
  return v9
"
    );
}

#[test]
fn the_printed_form_of_a_loop_with_a_var_stays_the_same() {
    let ws = workspace(&[("t.rift", &program(COUNT))]);
    assert_eq!(
        printed(&ws, "count"),
        "func t.count(v0: I64) -> I64
b0:
  v1 = const 0                  ; 2:15
  v2 = const 0                  ; 3:11
  jump b1(v1, v2)
b1(v3: I64, v4: I64):
  v5 = lt.I64 v4, v0            ; 4:9
  branch v5, b2(), b5()
b2:
  v6 = const 3                  ; 5:12
  v7 = rem.I64 v4, v6           ; 5:8
  v8 = const 0                  ; 5:17
  v9 = eq.I64 v7, v8            ; 5:8
  branch v9, b3(), b4()
b3:
  v10 = const 1                 ; 6:15
  v11 = add.I64 v4, v10         ; 6:11
  step                          ; 7:7
  jump b1(v3, v11)
b4:
  v12 = add.I64 v3, v4          ; 9:13
  v13 = const 1                 ; 10:13
  v14 = add.I64 v4, v13         ; 10:9
  step                          ; 4:9
  jump b1(v12, v14)
b5:
  return v3
"
    );
}

#[test]
fn the_printed_form_shows_contracts_and_their_messages() {
    let ws = workspace(&[("t.rift", &program(CONTRACTS))]);
    let root = printed(&ws, "root");
    assert!(
        root.contains("check v2, \"`requires n >= 0` failed\" ; 2:10\n"),
        "{root}"
    );
    let sign = printed(&ws, "sign");
    // Every return of `sign` goes to one block that runs the `ensures` checks.
    assert_eq!(sign.matches("return").count(), 1, "{sign}");
    assert!(
        sign.contains("check v29, \"`ensures n != 13` failed\" ; 3:9\n"),
        "{sign}"
    );
}

/// The `.rift` files of a directory, or the one file, as workspace inputs.
fn sources(path: &str) -> Vec<(String, String)> {
    let p = std::path::Path::new(path);
    let mut files: Vec<_> = if p.is_dir() {
        std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|f| f.extension().is_some_and(|x| x == "rift"))
            .collect()
    } else {
        vec![p.to_path_buf()]
    };
    files.sort();
    files
        .into_iter()
        .map(|f| {
            let name = f.file_name().unwrap().to_str().unwrap().to_string();
            (name, std::fs::read_to_string(&f).unwrap())
        })
        .collect()
}

/// Lowers every function of `ws` with a body, and every law; lowering checks each result
/// with `verify`, and each must number its function values, and those of its `example`
/// or `requires` lines, as its bytecode does. Returns the qualified names of the
/// functions and laws that run in the typed interpreter, and how many there are, for the
/// modules `keep` accepts.
fn lower_all(ws: &Workspace, keep: &dyn Fn(&str) -> bool) -> (Vec<String>, usize) {
    let mut qualify = Vec::new();
    let mut total = 0;
    for id in 0..ws.headers.len() as SymbolId {
        let name = ws.qualified_name(id);
        let module = name.split('.').next().unwrap_or("");
        let has_body = matches!(
            ws.defs[id as usize].as_ref().and_then(|d| d.parsed.as_ref()).map(|d| &d.kind),
            Some(rift::ast::DefKind::Function(f)) if !f.is_extern
        ) || matches!(
            ws.defs[id as usize]
                .as_ref()
                .and_then(|d| d.parsed.as_ref())
                .map(|d| &d.kind),
            Some(rift::ast::DefKind::Law(_))
        );
        if !has_body || !keep(module) {
            continue;
        }
        total += 1;
        let own = ws.typed(id).map(|_| ());
        let whole = rift::tir::qualifies(ws, id);
        if own.is_ok() {
            // A function's own form passes `verify`, or lowering panics.
            assert!(rift::tir::verify(ws.typed(id).unwrap()).is_ok());
            common::assert_lambdas_numbered_as_bytecode(ws, id);
        }
        match whole {
            Ok(()) => qualify.push(name),
            Err(reason) => println!("{name}: {reason}"),
        }
    }
    (qualify, total)
}

#[test]
fn every_function_of_the_benchmarks_examples_and_prelude_lowers() {
    let mut bench = Vec::new();
    let mut bench_total = 0;
    for name in [
        "fib", "json", "loop", "nbody", "records", "sieve", "sort", "strings", "trees", "wordfreq",
    ] {
        let files = sources(&manifest(&format!("bench/lang/rift/{name}.rift")));
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        let ws = workspace(&refs);
        let (q, total) = lower_all(&ws, &|m| m != "prelude");
        bench.extend(q);
        bench_total += total;
    }
    let mut examples = Vec::new();
    let mut examples_total = 0;
    for name in ["shop.rift", "calc", "dice", "orders", "todo", "wordcount"] {
        let files = sources(&manifest(&format!("examples/{name}")));
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(n, t)| (n.as_str(), t.as_str()))
            .collect();
        let ws = workspace(&refs);
        let (q, total) = lower_all(&ws, &|m| m != "prelude");
        examples.extend(q);
        examples_total += total;
    }
    let ws = workspace(&[]);
    let (prelude, prelude_total) = lower_all(&ws, &|m| m == "prelude");
    println!("benchmarks: {} of {bench_total}: {bench:?}", bench.len());
    println!(
        "examples: {} of {examples_total}: {examples:?}",
        examples.len()
    );
    println!("prelude: {} of {prelude_total}: {prelude:?}", prelude.len());
    assert_eq!(
        bench,
        [
            "fib.fib",
            "fib.main",
            "json.main",
            "loop.main",
            "nbody.main",
            "records.main",
            "sieve.main",
            "sort.main",
            "strings.main",
            "trees.make",
            "trees.check",
            "trees.main",
            "wordfreq.main"
        ]
    );
    assert_eq!(bench.len(), bench_total, "{bench:?}");
    // Since plan 047 every function of the examples and the prelude lowers too.
    assert_eq!(examples.len(), examples_total, "{examples:?}");
    assert_eq!(prelude.len(), prelude_total, "{prelude:?}");
}

/// A function with `n` number locals that ends with `x = x + 1` on an `I64` local.
fn many_locals(n: usize) -> String {
    let mut body = String::new();
    for i in 0..n {
        body.push_str(&format!("  var v{i} = x + {i}\n"));
    }
    format!(
        "function wide(x: I64) -> I64 {{
{body}  var y = x
  y = y + 1
  return y + v0
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(wide(5)))
  print(text_of_int(wide(9223372036854775807)))
}}
"
    )
}

#[test]
fn a_function_with_8_200_locals_is_a_number_function() {
    // Until plan 052 a function with 0x2000 locals or constants had no typed form.
    for n in [100, 8200] {
        let ws = workspace(&[("t.rift", &program(&many_locals(n)))]);
        let id = ws.lookup("t", "wide").unwrap();
        assert_eq!(rift::tir::qualifies(&ws, id), Ok(()), "{n} locals");
    }
}
