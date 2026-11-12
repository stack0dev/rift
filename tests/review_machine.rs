//! The interpreter's run state and its instructions as methods (plan 032): every chunk
//! has its operand depths, and a program driven one instruction at a time through the
//! `Machine` methods ends the same way as `vm::run`.

mod common;

use common::*;
use rift::compile::{Chunk, Op};
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::tasks::Run;
use rift::value::Value;
use rift::vm::{self, Limits, Machine, Trap};

/// Every `.rift` file under `dir`, at any depth.
fn rift_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rift_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rift") {
            out.push(path);
        }
    }
}

/// Checks the depths of `chunk`, of every function value in it, and of the chunks of
/// its examples, and keeps the largest `max` seen in `largest`. Counts the example
/// chunks in `examples`.
fn check_depths(chunk: &Chunk, name: &str, largest: &mut (u16, String), examples: &mut usize) {
    let d = &chunk.depths;
    assert_eq!(
        d.before.len(),
        chunk.code.len(),
        "{name} has no depth for some instruction"
    );
    assert_eq!(
        d.before[0], 0,
        "{name} does not start with an empty operand stack"
    );
    if d.max > largest.0 {
        *largest = (d.max, name.to_string());
    }
    for (i, lambda) in chunk.lambdas.iter().enumerate() {
        check_depths(
            lambda,
            &format!("{name}, function value {i}"),
            largest,
            examples,
        );
    }
    for (i, e) in chunk.examples.iter().enumerate() {
        let name = format!("{name}, example {i}");
        check_depths(&e.test, &name, largest, examples);
        *examples += 1;
        if let Some((left, right, _)) = &e.sides {
            check_depths(left, &format!("{name}, left side"), largest, examples);
            check_depths(right, &format!("{name}, right side"), largest, examples);
            *examples += 2;
        }
    }
}

#[test]
fn every_chunk_in_the_repository_programs_has_operand_depths() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // Each program: its name and its files. A benchmark is one file. An example is one
    // file or a directory, whose files check together as `rift check DIR` does.
    let mut programs: Vec<(String, Vec<std::path::PathBuf>)> = Vec::new();
    let mut files = Vec::new();
    rift_files(&root.join("bench/lang/rift"), &mut files);
    for f in files {
        let name = f.file_name().unwrap().to_str().unwrap().to_string();
        programs.push((name, vec![f]));
    }
    let mut entries: Vec<_> = std::fs::read_dir(root.join("examples"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        if path.is_dir() {
            let mut files = Vec::new();
            rift_files(&path, &mut files);
            programs.push((name, files));
        } else if path.extension().is_some_and(|e| e == "rift") {
            programs.push((name, vec![path]));
        }
    }
    assert!(
        programs.len() >= 10,
        "found only {} programs",
        programs.len()
    );
    let mut largest = (0, String::new());
    let mut chunks = 0;
    let mut examples = 0;
    // A law's chunk holds its `requires` lines where a function holds its examples.
    let mut laws = 0;
    let mut law_requires = 0;
    // Each program is its own workspace, and every workspace has the prelude.
    for (name, paths) in &programs {
        let texts: Vec<(String, String)> = paths
            .iter()
            .map(|p| {
                let file = p.file_name().unwrap().to_str().unwrap().to_string();
                (file, std::fs::read_to_string(p).unwrap())
            })
            .collect();
        let refs: Vec<(&str, &str)> = texts
            .iter()
            .map(|(f, t)| (f.as_str(), t.as_str()))
            .collect();
        let ws = build(&refs);
        let errors: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(errors.is_empty(), "{name} has errors: {errors:#?}");
        for id in 0..ws.headers.len() as u32 {
            if let Some(chunk) = ws.chunk_ref(id) {
                let is_law = ws.headers[id as usize]
                    .as_ref()
                    .is_some_and(|h| h.shape == rift::ast::Shape::Law);
                let counter = if is_law {
                    laws += 1;
                    &mut law_requires
                } else {
                    &mut examples
                };
                check_depths(chunk, &ws.qualified_name(id), &mut largest, counter);
                chunks += 1;
            }
        }
    }
    assert!(chunks > 100, "checked only {chunks} chunks");
    // `examples/calc` has five examples.
    assert!(examples >= 5, "checked only {examples} example chunks");
    // `examples/calc/laws.rift` has two laws with two `requires` lines in all.
    assert!(laws >= 2, "checked only {laws} laws");
    assert!(
        law_requires >= 2,
        "checked only {law_requires} requires chunks"
    );
    println!(
        "checked {chunks} chunks, {examples} example chunks, {laws} laws, and {law_requires} law requires chunks in {} programs; the largest operand depth is {} in {}",
        programs.len(),
        largest.0,
        largest.1
    );
}

fn workspace(src: &str) -> Workspace {
    let ws = build(&[("t.rift", src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(
        errors.is_empty(),
        "the program has errors: {errors:#?}\n{src}"
    );
    ws
}

/// Runs `t.main` with `vm::run`.
fn run_main(ws: &Workspace) -> Result<Value, Trap> {
    let entry = ws.lookup("t", "main").expect("test programs define t.main");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    vm::run(ws, entry, Vec::new(), &mut host, Limits::default())
}

/// A `?` that fails inside `list_push(xs, ...)` leaves the list on the operand stack.
/// `DropOperands` drops it before the `ensures` checks, which then read `xs`.
fn try_under_ensures(ensures: &str) -> String {
    format!(
        "module t

function stop() -> Option<I64> {{
  return None
}}

function f(xs: List<I64>) -> Option<I64>
ensures {ensures}
{{
  return Some(list_length<I64>(list_push<I64>(xs, stop()?)))
}}

function main() -> Option<I64> {{
  return f([1, 2, 3])
}}
"
    )
}

#[test]
fn a_failed_try_with_a_pending_list_runs_the_ensures_checks_with_no_operands() {
    let ws = workspace(&try_under_ensures("list_length<I64>(xs) == 3"));
    let chunk = ws.chunk_ref(ws.lookup("t", "f").unwrap()).unwrap();
    let drop = chunk
        .code
        .iter()
        .position(|&op| op == Op::DropOperands)
        .expect("the failed `?` drops the operands");
    assert!(
        chunk.depths.before[drop] >= 1,
        "the list is on the stack before DropOperands"
    );
    assert_eq!(run_main(&ws).unwrap(), Value::variant(1, Vec::new()));
    let ws = workspace(&try_under_ensures("list_length<I64>(xs) == 0"));
    assert_eq!(
        run_main(&ws).unwrap_err().message,
        "`ensures list_length<I64>(xs) == 0` failed"
    );
}

/// Runs `t.main` the way plan 033's machine code will: the test fetches each instruction,
/// follows jumps itself, and calls `do_op` or a control-flow method of `Machine`.
/// Returns the result and every instruction that ran.
fn drive(ws: &Workspace) -> (Result<Value, Trap>, Vec<Op>) {
    let entry = ws.lookup("t", "main").expect("test programs define t.main");
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let run = Run::new(&mut host, Limits::default().max_steps, 1);
    let mut here = run.root();
    let mut ran = Vec::new();
    let mut m = match Machine::new_bytecode(ws, entry, Vec::new(), &mut here) {
        Ok(m) => m,
        Err(trap) => return (Err(trap), ran),
    };
    loop {
        let op = m.chunk().code[m.pc()];
        ran.push(op);
        m.set_pc(m.pc() + 1);
        let done = match op {
            Op::Jump(t) => m.jump(t),
            Op::JumpIfFalse(t)
            | Op::JumpIfTrue(t)
            | Op::JumpUnlessI64 { target: t, .. }
            | Op::JumpUnlessTag { target: t, .. }
            | Op::JumpUnlessI64L { target: t, .. }
            | Op::JumpUnlessF64L { target: t, .. } => {
                if m.branch(op) {
                    m.set_pc(t as usize);
                }
                Ok(())
            }
            Op::Call { func, argc } => m.call(func, argc),
            Op::CallValue(argc) => m.call_value(argc),
            Op::Return => match m.ret() {
                Ok(Some(v)) => return (Ok(v), ran),
                Ok(None) => Ok(()),
                Err(message) => Err(message),
            },
            _ => m.do_op(op),
        };
        if let Err(message) = done {
            return (Err(m.trap(message)), ran);
        }
    }
}

const MIXED: &str = "module t

type Point = record {
  x: I64
  y: I64
}

function add(a: I64, b: I64) -> I64 {
  return a + b
}

function main() -> I64 {
  var p = Point { x: 0, y: 5 }
  var items: List<I64> = []
  const scale = 3
  const times = fn(v: I64) -> I64 {
    return v * scale
  }
  for i in list_range(0, 10) {
    p = Point { ..p, x: add(p.x, times(i)) }
    items = list_push<I64>(items, p.x)
  }
  var total = 0
  var k = 0
  while k < list_length<I64>(items) {
    total = total + items[k]
    k = k + 1
  }
  return total + p.y
}
";

#[test]
fn a_program_driven_one_instruction_at_a_time_matches_run() {
    let ws = workspace(MIXED);
    let (driven, ran) = drive(&ws);
    // x after pass i is 3 * (0 + ... + i); the ten items sum to 3 * 165, plus y.
    assert_eq!(driven, Ok(Value::Int(500)));
    assert_eq!(driven, run_main(&ws));
    for (what, seen) in [
        ("a call", ran.iter().any(|o| matches!(o, Op::Call { .. }))),
        (
            "a call of a function value",
            ran.iter().any(|o| matches!(o, Op::CallValue(_))),
        ),
        (
            "a function value",
            ran.iter().any(|o| matches!(o, Op::MakeClosure { .. })),
        ),
        (
            "a record update",
            ran.iter().any(|o| matches!(o, Op::UpdateRecord { .. })),
        ),
        (
            "a list",
            ran.iter().any(|o| matches!(o, Op::MakeList(_) | Op::Index)),
        ),
        (
            "a backward jump",
            ran.iter().any(|o| matches!(o, Op::Jump(_))),
        ),
    ] {
        assert!(seen, "the program ran no instruction for {what}");
    }
}

#[test]
fn a_run_time_error_three_calls_deep_gives_the_same_trap_as_run() {
    let ws = workspace(
        "module t

function c(xs: List<I64>, i: I64) -> I64 {
  return xs[i]
}

function b(xs: List<I64>, i: I64) -> I64 {
  return c(xs, i + 1) + 1
}

function a(xs: List<I64>) -> I64 {
  return b(xs, 5) * 2
}

function main() -> I64 {
  return a([1, 2, 3])
}
",
    );
    let (driven, _) = drive(&ws);
    let trap = driven.unwrap_err();
    assert_eq!(trap.message, "index 6 is outside the list (length 3)");
    assert_eq!(trap.frames.len(), 4);
    assert_eq!(Err(trap), run_main(&ws));
}

#[test]
fn a_try_inside_an_argument_list_returns_and_drops_the_pending_list() {
    let ws = workspace(
        "module t

function g(x: I64) -> Result<I64, Text> {
  if x > 2 {
    return Err(\"too big: \" + text_of_int(x))
  }
  return Ok(x)
}

function f(xs: List<I64>, n: I64) -> I64 {
  return list_length<I64>(xs) + n
}

function h(x: I64) -> Result<I64, Text> {
  const xs = [x, x, x]
  return Ok(f(xs, g(x)?))
}

function main() -> Result<I64, Text> {
  const a = h(1)?
  return h(a + 3)
}
",
    );
    let h = ws.chunk_ref(ws.lookup("t", "h").unwrap()).unwrap();
    let returns: Vec<u16> = h
        .code
        .iter()
        .zip(h.depths.before.iter())
        .filter(|(op, _)| **op == Op::Return)
        .map(|(_, &d)| d)
        .collect();
    assert!(
        returns.iter().any(|&d| d >= 2),
        "a Return in h sees the pending list below the error: {returns:?}"
    );
    let (driven, _) = drive(&ws);
    let expected = Value::variant(1, vec![Value::text("too big: 7")]);
    assert_eq!(driven, Ok(expected));
    assert_eq!(driven, run_main(&ws));
}
