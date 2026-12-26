//! The allocator of compiled programs (`src/aot_c/blocks.c`), through `tests/blocks.c`.
#![cfg(all(
    target_pointer_width = "64",
    any(target_os = "macos", target_os = "linux")
))]
mod common;

use std::path::PathBuf;
use std::process::{Command, Output};

fn output(cmd: &mut Command) -> Output {
    common::bounded("a command of the allocator tests", || cmd.output().unwrap())
}

/// Compiles the checks, or gives `None` when the compiler does not have `flags`.
fn compile(dir: &common::TestDir, flags: &[&str]) -> Option<PathBuf> {
    let program = dir.join("blocks");
    let out = output(
        Command::new("cc")
            .args(["-std=gnu99", "-O2", "-Wall", "-Wextra", "-Werror"])
            // A program with one thread does not use every function.
            .args(["-Wno-unused-function", "-pthread"])
            .args(flags)
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/blocks.c"))
            .arg("-o")
            .arg(&program),
    );
    if out.status.success() {
        return Some(program);
    }
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(
        flags.iter().any(|f| f.starts_with("-fsanitize")) && !errors.contains("blocks.c:"),
        "{errors}"
    );
    None
}

fn run(program: &PathBuf, part: &str) -> (bool, String) {
    // The checks ask for more memory than there is, which the sanitizers report otherwise.
    let out = output(
        Command::new(program)
            .arg(part)
            .env("TSAN_OPTIONS", "allocator_may_return_null=1"),
    );
    let errors = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.success(), errors)
}

fn passes(program: &PathBuf, parts: &[&str]) {
    for part in parts {
        let (ok, errors) = run(program, part);
        assert!(ok && errors.is_empty(), "{part}: {errors}");
    }
}

fn stops(program: &PathBuf, part: &str, message: &str) {
    let (ok, errors) = run(program, part);
    assert!(!ok && errors.contains(message), "{part}: {errors}");
}

#[test]
fn blocks_keep_their_bytes_and_go_back_to_the_allocator_that_gave_them() {
    for flags in [&["-DRIFT_SINGLE_THREADED"][..], &[]] {
        let dir = common::TestDir::new("blocks");
        let program = compile(&dir, flags).unwrap();
        passes(&program, &["one", "refused"]);
        stops(&program, "twice", "memory was freed twice");
        stops(&program, "written", "freed memory was written");
    }
}

#[test]
fn threads_trade_blocks_and_leave_their_pages_to_the_threads_after_them() {
    let dir = common::TestDir::new("blocks_threads");
    let program = compile(&dir, &[]).unwrap();
    passes(&program, &["threads"]);
    stops(&program, "twice-elsewhere", "memory was freed twice");
    stops(&program, "written-elsewhere", "freed memory was written");
}

#[test]
fn the_sanitizers_find_no_race_and_no_undefined_step_in_the_allocator() {
    for flag in ["-fsanitize=thread", "-fsanitize=undefined"] {
        let dir = common::TestDir::new("blocks_sanitized");
        if let Some(program) = compile(&dir, &[flag]) {
            passes(&program, &["one", "threads"]);
        }
    }
}
