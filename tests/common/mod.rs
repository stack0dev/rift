//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rift::store::{Located, LocatedRepair, PRELUDE_PATH, Workspace};

/// A directory for one test, under Cargo's test directory. It is removed when the value
/// is dropped, also when the test fails. If the project has a daemon record, the daemon
/// is stopped first.
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    /// A new empty directory named `<label>-<process id>-<counter>`. Anything already at
    /// that path is removed first.
    pub fn new(label: &str) -> TestDir {
        static N: AtomicUsize = AtomicUsize::new(0);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "{label}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TestDir { path }
    }

    /// Like `new`, with these files written. Parent directories are created.
    pub fn with_files(label: &str, files: &[(&str, &str)]) -> TestDir {
        let dir = TestDir::new(label);
        for (rel, text) in files {
            let file = dir.path.join(rel);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(file, text).unwrap();
        }
        dir
    }

    /// Returns the path and leaves the directory in place.
    pub fn keep(self) -> PathBuf {
        let path = self.path.clone();
        std::mem::forget(self);
        path
    }
}

impl Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<std::ffi::OsStr> for TestDir {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.path.as_os_str()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if self.path.join(".rift/daemon.json").exists() {
            let _ = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
                .args(["daemon", "--stop"])
                .arg(&self.path)
                .output();
        }
        // A daemon that was stopped can still be writing its state files. Try again until
        // the directory is gone.
        for _ in 0..100 {
            let _ = std::fs::remove_dir_all(&self.path);
            if !self.path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

pub fn build(files: &[(&str, &str)]) -> Workspace {
    let inputs = files
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    Workspace::build(inputs, 1).0
}

pub fn diags_of(ws: &Workspace) -> Vec<Located> {
    ws.diagnostics()
        .into_iter()
        .filter(|d| d.at.file != PRELUDE_PATH)
        .collect()
}

pub fn diags(src: &str) -> Vec<Located> {
    diags_of(&build(&[("test.rift", src)]))
}

pub fn codes(src: &str) -> Vec<&'static str> {
    diags(src).iter().map(|d| d.code).collect()
}

/// Converts a 1-based line and character column to a byte offset.
pub fn offset(text: &str, line: u32, col: u32) -> usize {
    let mut line_start = 0;
    for _ in 1..line {
        line_start += text[line_start..].find('\n').expect("line exists") + 1;
    }
    text[line_start..]
        .char_indices()
        .nth(col as usize - 1)
        .map_or(text.len(), |(i, _)| line_start + i)
}

/// Applies one repair to the files it edits.
pub fn apply(files: &mut [(String, String)], repair: &LocatedRepair) {
    let mut edits = repair.edits.clone();
    edits.sort_by_key(|e| std::cmp::Reverse((e.at.line, e.at.col)));
    for e in edits {
        let (_, text) = files
            .iter_mut()
            .find(|(p, _)| *p == e.at.file)
            .expect("edited file exists");
        let start = offset(text, e.at.line, e.at.col);
        let end = offset(text, e.at.end_line, e.at.end_col);
        text.replace_range(start..end, &e.text);
    }
}

/// Checks `files`, expects exactly one diagnostic with `code` (lints with other codes
/// aside), applies its first repair, and expects the result to have no errors.
pub fn repair_fixes(files: &[(&str, &str)], code: &str) -> Vec<(String, String)> {
    let found: Vec<_> = diags_of(&build(files))
        .into_iter()
        .filter(|d| d.code == code || !rift::diag::is_lint(d.code))
        .collect();
    assert_eq!(found.len(), 1, "expected one diagnostic, got {found:#?}");
    assert_eq!(found[0].code, code);
    let repair = found[0]
        .repairs
        .first()
        .unwrap_or_else(|| panic!("{code} has no repair"));
    let mut owned: Vec<(String, String)> = files
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    apply(&mut owned, repair);
    let refs: Vec<(&str, &str)> = owned
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    // Lints may remain; errors may not.
    let after: Vec<_> = diags_of(&build(&refs))
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(
        after.is_empty(),
        "after applying `{}`:\n{}\n{after:#?}",
        repair.title,
        owned[0].1
    );
    owned
}

pub fn normalized(ws: &Workspace) -> Vec<String> {
    let mut out: Vec<String> = diags_of(ws)
        .iter()
        .map(|d| {
            format!(
                "{}:{}:{} {} {}",
                d.at.file, d.at.line, d.at.col, d.code, d.message
            )
        })
        .collect();
    out.sort();
    out
}

/// Like `normalized`, with each diagnostic's repair titles and notes.
pub fn normalized_with_repairs(ws: &Workspace) -> Vec<String> {
    let mut out: Vec<String> = diags_of(ws)
        .iter()
        .map(|d| {
            let repairs: Vec<&str> = d.repairs.iter().map(|r| r.title.as_str()).collect();
            format!(
                "{}:{}:{} {} {} | repairs: {} | notes: {}",
                d.at.file,
                d.at.line,
                d.at.col,
                d.code,
                d.message,
                repairs.join("; "),
                d.notes.join("; ")
            )
        })
        .collect();
    out.sort();
    out
}

pub fn cold_rebuild(ws: &Workspace) -> Workspace {
    let files = (0..ws.files.len() as u32)
        .filter(|&f| ws.files[f as usize].path != PRELUDE_PATH)
        .map(|f| (ws.files[f as usize].path.clone(), ws.file_text(f)))
        .collect();
    Workspace::build(files, 1).0
}

/// Generated number programs: nested `while` loops over `I64` and `F64` locals that
/// print every local at the end. `tests/review_native.rs` and
/// `tests/review_functions.rs` run the same programs.
pub mod numbers {
    /// The seed the tests start from.
    pub const SEED: u64 = 0x2545_F491_4F6C_DD1D;

    /// A small xorshift generator, so the test needs no dependency.
    pub struct Rng(pub u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.below(100) < percent
        }

        fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
            items[self.below(items.len() as u64) as usize]
        }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Int,
        Float,
    }

    /// A constant of this kind: small values, and values at the edges of the range.
    /// Negative values are mostly written as a subtraction, because the compiler does not
    /// give a negated literal the typed instructions, and a loop with other instructions
    /// stays in the interpreter.
    fn constant(rng: &mut Rng, kind: Kind) -> String {
        if rng.chance(3) {
            let negated = match kind {
                Kind::Int => &["(-1)", "(-9223372036854775808)"],
                Kind::Float => &["(-1.0)", "(-0.0)"],
            };
            return rng.pick(negated).to_string();
        }
        let (small, extreme): (&[&str], &[&str]) = match kind {
            Kind::Int => (
                &["0", "1", "2", "3", "7", "(0 - 1)", "(0 - 2)"],
                &[
                    "9223372036854775807",
                    "(0 - 9223372036854775807 - 1)",
                    "0",
                    "1",
                    "(0 - 1)",
                    "3037000500",
                ],
            ),
            Kind::Float => (
                &[
                    "0.0",
                    "1.0",
                    "2.0",
                    "0.5",
                    "(0.0 - 1.0)",
                    "(0.0 / (0.0 - 1.0))",
                    "3.0",
                ],
                &[
                    "(0.0 / 0.0)",
                    "(1.0 / 0.0)",
                    "((0.0 - 1.0) / 0.0)",
                    "0.0",
                    "100000000000000000000.0",
                ],
            ),
        };
        if rng.chance(10) {
            rng.pick(extreme).to_string()
        } else {
            rng.pick(small).to_string()
        }
    }

    /// The generator's state: the variables in scope with their kinds, and the loop depth.
    struct Gen {
        rng: Rng,
        vars: Vec<(String, Kind)>,
        counters: usize,
    }

    impl Gen {
        fn names(&self, kind: Kind) -> Vec<String> {
            self.vars
                .iter()
                .filter(|(_, k)| *k == kind)
                .map(|(n, _)| n.clone())
                .collect()
        }

        /// A random expression of `kind`, fully parenthesized.
        fn tree(&mut self, kind: Kind, depth: u32) -> String {
            let names = self.names(kind);
            if depth == 0 || self.rng.chance(30) {
                if !names.is_empty() && self.rng.chance(60) {
                    return names[self.rng.below(names.len() as u64) as usize].clone();
                }
                return constant(&mut self.rng, kind);
            }
            if self.rng.chance(10) {
                let inner = self.tree(kind, depth - 1);
                // A negated literal stays in the interpreter, as with `constant`.
                if inner.starts_with(|c: char| c.is_ascii_digit()) && !self.rng.chance(10) {
                    let zero = match kind {
                        Kind::Int => "0",
                        Kind::Float => "0.0",
                    };
                    return format!("({zero} - {inner})");
                }
                return format!("(-({inner}))");
            }
            let op = match kind {
                Kind::Int => self.rng.pick(&["+", "+", "-", "-", "*", "*", "/", "%"]),
                // `%` on `F64` keeps a loop in the interpreter; keep it rare.
                Kind::Float => {
                    if self.rng.below(200) == 0 {
                        "%"
                    } else {
                        self.rng.pick(&["+", "-", "*", "/"])
                    }
                }
            };
            let l = self.tree(kind, depth - 1);
            let r = self.tree(kind, depth - 1);
            format!("({l} {op} {r})")
        }

        fn condition(&mut self) -> String {
            let kind = self.vars[self.rng.below(self.vars.len() as u64) as usize].1;
            let rel = self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
            let l = self.tree(kind, 1);
            let r = self.tree(kind, 1);
            format!("{l} {rel} {r}")
        }

        fn assign(&mut self, indent: &str) -> String {
            let (name, kind) = self.vars[self.rng.below(self.vars.len() as u64) as usize].clone();
            let depth = 1 + self.rng.below(2) as u32;
            format!("{indent}{name} = {}\n", self.tree(kind, depth))
        }

        /// A `while` loop with its counter, at nesting level `level` (1 is outermost).
        fn while_loop(&mut self, indent: &str, level: u32) -> String {
            let n = format!("n{}", self.counters);
            self.counters += 1;
            // A large bound runs into the step limit.
            let bound = self.rng.pick(&["2", "3", "4", "6", "9", "1000000"]);
            let inner = format!("{indent}  ");
            let mut out = format!("{indent}var {n} = 0\n{indent}while {n} < {bound} {{\n");
            let count = 3 + self.rng.below(10);
            for _ in 0..count {
                out.push_str(&self.statement(&inner, level));
            }
            out.push_str(&format!("{inner}{n} = {n} + 1\n{indent}}}\n"));
            out
        }

        fn statement(&mut self, indent: &str, level: u32) -> String {
            let inner = format!("{indent}  ");
            match self.rng.below(100) {
                0..=54 => self.assign(indent),
                55..=69 => {
                    let c = self.condition();
                    let mut s = format!("{indent}if {c} {{\n{}", self.assign(&inner));
                    if self.rng.chance(50) {
                        s.push_str(&format!("{indent}}} else {{\n{}", self.assign(&inner)));
                    }
                    s.push_str(&format!("{indent}}}\n"));
                    s
                }
                70..=79 => {
                    let c = self.condition();
                    format!("{indent}if {c} {{\n{inner}break\n{indent}}}\n")
                }
                80..=81 => {
                    let c = self.condition();
                    format!("{indent}if {c} {{\n{inner}continue\n{indent}}}\n")
                }
                _ if level < 3 => self.while_loop(indent, level + 1),
                _ => self.assign(indent),
            }
        }
    }

    /// A program `t.main` with one to three nested `while` loops over two to six `I64` and `F64` locals.
    pub fn generated_program(rng: Rng) -> (String, Rng) {
        let (mut body, vars, rng) = generated_body(rng);
        for (name, kind) in &vars {
            let show = match kind {
                Kind::Int => "text_of_int",
                Kind::Float => "text_of_f64",
            };
            body.push_str(&format!("  print({show}({name}))\n"));
        }
        let src = format!("module t\n\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}}}\n");
        (src, rng)
    }

    /// The program `generated_program` makes from the same generator state, with the
    /// locals and the loops in functions: one function for each local, which returns that
    /// local. `t.main` calls each function in turn and prints the result. Also returns the
    /// number of functions.
    pub fn generated_function_program(rng: Rng) -> (String, usize, Rng) {
        let (body, vars, rng) = generated_body(rng);
        let mut functions = String::new();
        let mut prints = String::new();
        for (name, kind) in &vars {
            let (ty, show) = match kind {
                Kind::Int => ("I64", "text_of_int"),
                Kind::Float => ("F64", "text_of_f64"),
            };
            functions.push_str(&format!(
                "function final_{name}() -> {ty} {{\n{body}  return {name}\n}}\n\n"
            ));
            prints.push_str(&format!("  print({show}(final_{name}()))\n"));
        }
        let src = format!(
            "module t\n\n{functions}function main() -> Unit\neffects {{ io }}\n{{\n{prints}}}\n"
        );
        (src, vars.len(), rng)
    }

    /// The locals and the loops of a generated program, the locals with their kinds, and
    /// the generator's next state.
    fn generated_body(rng: Rng) -> (String, Vec<(String, Kind)>, Rng) {
        let mut g = Gen {
            rng,
            vars: Vec::new(),
            counters: 0,
        };
        // A third of the programs use only `I64` locals and a third only `F64` locals, so
        // their loops have no temporary slot that holds both kinds.
        let mode = g.rng.below(3);
        let nvars = 2 + g.rng.below(5);
        let mut body = String::new();
        for v in 0..nvars {
            let kind = match mode {
                0 => Kind::Int,
                1 => Kind::Float,
                _ if g.rng.chance(50) => Kind::Int,
                _ => Kind::Float,
            };
            let value = constant(&mut g.rng, kind);
            body.push_str(&format!("  var v{v} = {value}\n"));
            g.vars.push((format!("v{v}"), kind));
        }
        body.push_str(&g.while_loop("  ", 1));
        (body, g.vars, g.rng)
    }
}
