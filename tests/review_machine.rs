//! The interpreter's run state and its instructions as methods (plan 032): every chunk
//! has its operand depths.

mod common;

use common::*;
use rift::compile::{Chunk, Op};
use rift::host::LiveHost;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Trap};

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

/// Checks the depths of `chunk` and of every function value in it, and keeps the
/// largest `max` seen in `largest`.
fn check_depths(chunk: &Chunk, name: &str, largest: &mut (u16, String)) {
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
        check_depths(lambda, &format!("{name}, function value {i}"), largest);
    }
}

#[test]
fn every_chunk_in_the_repository_programs_has_operand_depths() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rift_files(&root.join("bench/lang/rift"), &mut files);
    rift_files(&root.join("examples"), &mut files);
    assert!(files.len() >= 10, "found only {} programs", files.len());
    let mut largest = (0, String::new());
    let mut chunks = 0;
    // Each program is its own workspace, and every workspace has the prelude.
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        let ws = build(&[(name, &text)]);
        let errors: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(errors.is_empty(), "{name} has errors: {errors:#?}");
        for id in 0..ws.headers.len() as u32 {
            if let Some(chunk) = ws.chunk_ref(id) {
                check_depths(chunk, &ws.qualified_name(id), &mut largest);
                chunks += 1;
            }
        }
    }
    assert!(chunks > 100, "checked only {chunks} chunks");
    println!(
        "checked {chunks} chunks in {} programs; the largest operand depth is {} in {}",
        files.len(),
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
