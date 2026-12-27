//! What the tests of compiled programs share: a program is written as C, compiled with
//! the sanitizers, and compared with the bytecode interpreter.
#![allow(dead_code)]

use super::common::bounded;
use std::path::Path;
use std::process::{Command, Output};

pub const RIFT: &str = env!("CARGO_BIN_EXE_rift");

pub fn output(cmd: &mut Command) -> Output {
    bounded("a command of a compiled program test", || {
        cmd.output().unwrap()
    })
}

fn succeed(cmd: &mut Command) {
    let out = output(cmd);
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{cmd:?}: {errors}");
}

pub fn has_cc() -> bool {
    bounded("cc --version", || {
        Command::new("cc").arg("--version").output()
    })
    .is_ok_and(|o| o.status.success())
}

/// Writes the C of a program and compiles it with the sanitizer for signed
/// overflow, which reports arithmetic whose check the copy left out by mistake.
pub fn compile(dir: &Path, source: &str) -> String {
    std::fs::write(dir.join("t.rift"), source).unwrap();
    succeed(
        Command::new(RIFT)
            .args(["build", "--emit-c", "t.c", "t.rift"])
            .current_dir(dir),
    );
    let mut cc = Command::new("cc");
    cc.args(["-O1", "-w"]);
    if cfg!(unix) {
        cc.args([
            "-fsanitize=address,signed-integer-overflow",
            "-fno-sanitize-recover=all",
        ]);
    }
    succeed(cc.args(["t.c", "-o", "t", "-lm"]).current_dir(dir));
    std::fs::read_to_string(dir.join("t.c")).unwrap()
}

pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }

    pub fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

/// Fails unless the program that `compile` made in `dir` prints what bytecode prints.
pub fn agree_with_bytecode(dir: &Path, source: &str) {
    let mut bytecode = Command::new(RIFT);
    bytecode.env("RIFT_NATIVE", "off").args(["run", "t.rift"]);
    let mut compiled = Command::new(dir.join("t"));
    compiled.env("ASAN_OPTIONS", "detect_leaks=0");
    let [expected, printed] = [bytecode, compiled].map(|mut cmd| {
        let out = output(cmd.current_dir(dir));
        let errors = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{cmd:?}: {errors}\n{source}");
        String::from_utf8(out.stdout).unwrap()
    });
    assert_eq!(printed, expected, "{source}");
}
