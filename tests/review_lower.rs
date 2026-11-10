//! The typed form without bytecode (plan 052): every checked function with a body has a
//! typed form, which lowering builds from the source alone, and a run whose entry runs
//! in the typed form compiles no bytecode.

mod common;

use common::modes::*;
use common::numbers::{self, Rng};
use common::{assert_every_function_of_t_lowers, codes};
use rift::vm::{self, Native};

const TIR: Modes = Modes {
    base: Native::Off,
    new: Native::Tir,
};

const TYPED: Modes = Modes {
    base: Native::Off,
    new: Native::Typed,
};

/// `count` programs from `generate`, starting at `seed`.
fn programs(count: usize, seed: u64, generate: fn(Rng) -> (String, Rng)) -> Vec<String> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let (src, next) = generate(rng);
        rng = next;
        out.push(src);
    }
    out
}

#[test]
fn every_function_of_the_generated_programs_lowers_and_numbers_its_function_values_as_bytecode() {
    let seed = numbers::SEED;
    let sets = [
        ("numbers", programs(300, seed, numbers::generated_program)),
        (
            "number functions",
            programs(300, seed ^ 0x41, |r| {
                let (src, _, next) = numbers::generated_function_program(r);
                (src, next)
            }),
        ),
        (
            "lists and text",
            programs(300, seed ^ 0x42, numbers::generated_owned_program),
        ),
        (
            "shapes",
            programs(300, seed ^ 0x44, |r| {
                let (src, _, next) = common::shapes::generated_program(r);
                (src, next)
            }),
        ),
        (
            "values",
            programs(300, seed ^ 0x47, |r| {
                let (src, _, next) = common::values::generated_program(r);
                (src, next)
            }),
        ),
        (
            "kinds",
            programs(300, seed ^ 0x48, |r| {
                let (src, _, next) = common::kinds::generated_program(r);
                (src, next)
            }),
        ),
    ];
    for (set, srcs) in &sets {
        for (n, src) in srcs.iter().enumerate() {
            let ws = workspace(&[("t.rift", src)]);
            assert_every_function_of_t_lowers(&ws, &format!("{set} program {n}:\n{src}"));
        }
    }
}

#[test]
fn a_function_value_after_a_return_is_an_error_so_lowering_never_meets_one() {
    // Lowering does not walk code after a `return`, so a function value there would get
    // no typed form. The checker rejects such code; an arm after one that matches every
    // value is rejected the same way.
    let after_return = program(
        "function f(n: I64) -> I64 {
  return n
  const g = fn(x: I64) -> I64 { return x + n }
}
",
    );
    assert!(codes(&after_return).contains(&"RET002"));
    let after_wildcard = program(
        "function f(n: I64) -> I64 {
  match n {
    _ => {
      return n
    }
    0 => {
      const g = fn(x: I64) -> I64 { return x }
      return g(n)
    }
  }
}
",
    );
    assert!(codes(&after_wildcard).contains(&"MAT003"));
}

const NEVER_RUNS: &str = "function pick(n: I64, o: Option<I64>) -> I64 {
  if n > n {
    const g = fn(x: I64) -> I64 { return x + n }
    return g(1)
  }
  match o {
    Some(v) => {
      return v + n
    }
    None => {
      const h = fn(x: I64) -> I64 { return x * n }
      return h(2)
    }
  }
}

function main() -> Unit
effects { io }
{
  const later = fn(x: I64) -> I64 { return x - 1 }
  print(text_of_int(pick(3, Some(4))))
  print(text_of_int(later(pick(5, Some(6)))))
}
";

#[test]
fn function_values_in_branches_that_cannot_run_lower_and_agree() {
    let src = program(NEVER_RUNS);
    let ws = workspace(&[("t.rift", &src)]);
    assert_every_function_of_t_lowers(&ws, &src);
    let pick = ws.lookup("t", "pick").unwrap();
    assert_eq!(ws.typed(pick).unwrap().lambdas.len(), 2);
    for m in [TIR, TYPED] {
        let (o, stats) = agree_main(m, &ws, None, "never runs");
        assert_eq!(o.output, "7\n10\n", "{m:?}");
        assert!(stats.entry_typed, "{m:?}");
    }
}

/// `wide(x)`: `n` locals, each `x + i`, so `n` constants too, then `y = y + 1`, which
/// overflows for `x = I64::MAX`.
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
"
    )
}

/// `wide(x)`: two locals and `2 * n` constants, from `y = y - i` and `y = y + i`, then
/// `y = y + 1`, which overflows for `x = I64::MAX`.
fn many_constants(n: usize) -> String {
    let mut body = String::new();
    for i in 1..=n {
        body.push_str(&format!("  y = y - {i}\n  y = y + {i}\n"));
    }
    format!(
        "function wide(x: I64) -> I64 {{
  var y = x
{body}  y = y + 1
  return y
}}
"
    )
}

#[test]
fn functions_with_9_000_locals_or_9_000_constants_lower_and_agree_with_bytecode() {
    // Until plan 052 a function with 0x2000 locals or constants had no typed form: the
    // bytecode compiler stops using its typed instructions there.
    for (what, wide, first) in [
        ("locals", many_locals(9000), "11\n"),
        ("constants", many_constants(4500), "6\n"),
    ] {
        let src = program(&format!(
            "{wide}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(wide(5)))
  print(text_of_int(wide(9223372036854775807)))
}}
"
        ));
        let ws = workspace(&[("t.rift", &src)]);
        assert_every_function_of_t_lowers(&ws, what);
        for m in [TIR, TYPED] {
            let (o, stats) = agree_main(m, &ws, None, what);
            assert_eq!(o.output, first, "{what}, {m:?}");
            assert!(o.result.is_err(), "{what}, {m:?}");
            assert!(stats.entry_typed, "{what}, {m:?}");
        }
    }
}

#[test]
fn the_typed_form_does_not_depend_on_the_typed_instructions_of_bytecode() {
    let src = program(&many_locals(3));
    let mut ws = workspace(&[("t.rift", &src)]);
    ws.compile_options.typed_arith = false;
    let wide = ws.lookup("t", "wide").unwrap();
    assert_eq!(rift::tir::qualifies(&ws, wide), Ok(()));
}

/// The text of benchmark `name`, from `bench/lang/rift`.
fn benchmark(name: &str) -> String {
    std::fs::read_to_string(manifest(&format!("bench/lang/rift/{name}.rift"))).unwrap()
}

#[test]
fn a_typed_run_of_each_benchmark_builds_no_bytecode() {
    for name in BENCHMARKS {
        let text = benchmark(name);
        let file = format!("{name}.rift");
        let expected = {
            let ws = workspace(&[(&file, &text)]);
            let main = vm::find_entry(&ws, None).unwrap();
            run_entry(&ws, main, Vec::new(), Native::Off, None).0
        };
        for mode in [Native::Tir, Native::Typed] {
            let ws = workspace(&[(&file, &text)]);
            let main = vm::find_entry(&ws, None).unwrap();
            let (o, stats) = run_entry(&ws, main, Vec::new(), mode, None);
            assert_eq!(o, expected, "{name}, {mode:?}");
            assert!(stats.entry_typed, "{name}, {mode:?}");
            assert_eq!(ws.chunk_builds(), 0, "{name}, {mode:?}");
        }
    }
}

#[test]
fn a_run_whose_entry_is_held_back_builds_the_bytecode_it_runs() {
    let src = program(
        "function double(n: I64) -> I64 {
  return n * 2
}

function main() -> Unit
effects { io }
{
  print(text_of_int(double(21)))
}
",
    );
    for mode in [Native::Tir, Native::Typed] {
        let mut ws = workspace(&[("t.rift", &src)]);
        let main = ws.lookup("t", "main").unwrap();
        ws.hold_back(main);
        let (o, stats) = run_entry(&ws, main, Vec::new(), mode, None);
        assert_eq!(o.output, "42\n");
        assert!(!stats.entry_typed, "{mode:?}");
        // `double` runs in the typed form, called from the bytecode of `main`.
        assert_eq!(stats.typed_entries, 1, "{mode:?}");
        assert_eq!(ws.chunk_builds(), 1, "{mode:?}");
    }
}
