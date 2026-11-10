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

/// Number programs that `tests/review_tir.rs` and `tests/review_typed_code.rs` run in two
/// modes. Each check runs a program in `Modes::base` and in `Modes::new`; the two runs
/// must print the same output, end the same way with the same error message and frames,
/// and count the same steps.
pub mod modes {
    use super::{build, diags_of, numbers};
    use rift::check::SymbolId;
    use rift::host::LiveHost;
    use rift::store::Workspace;
    use rift::value::Value;
    use rift::vm::{self, Limits, Native, Stats, Trap};

    /// Where a run stopped: the message and each frame's function, line, and column.
    #[derive(Debug, PartialEq)]
    pub struct Failure {
        pub message: String,
        pub frames: Vec<(String, Option<(u32, u32)>)>,
        pub omitted: usize,
    }

    /// What a program printed, how it ended, and how many steps it counted.
    #[derive(Debug, PartialEq)]
    pub struct Outcome {
        pub output: String,
        pub result: Result<String, Failure>,
        pub steps: u64,
    }

    /// The two modes a check compares. `new` is the mode under test.
    #[derive(Clone, Copy, Debug)]
    pub struct Modes {
        pub base: Native,
        pub new: Native,
    }

    pub fn program(body: &str) -> String {
        format!("module t\n\n{body}")
    }

    pub fn workspace(files: &[(&str, &str)]) -> Workspace {
        let ws = build(files);
        let found: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(found.is_empty(), "the program has errors: {found:#?}");
        ws
    }

    pub fn failure(ws: &Workspace, trap: Trap) -> Failure {
        Failure {
            message: trap.message,
            frames: trap
                .frames
                .iter()
                .map(|&(id, span)| {
                    let at = ws.locate_span(id, span).map(|at| (at.line, at.col));
                    (ws.qualified_name(id), at)
                })
                .collect(),
            omitted: trap.omitted,
        }
    }

    /// Runs `entry` with `args` once with printed output collected. Also returns what the
    /// run counted.
    pub fn run_entry(
        ws: &Workspace,
        entry: SymbolId,
        args: Vec<Value>,
        native: Native,
        max_steps: Option<u64>,
    ) -> (Outcome, Stats) {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits { max_steps, native };
        let (result, stats) = vm::run_with_stats(ws, entry, args, &mut host, limits);
        drop(host);
        let result = match result {
            Ok(v) => Ok(format!("{v:?}")),
            Err(trap) => Err(failure(ws, trap)),
        };
        let outcome = Outcome {
            output: String::from_utf8(out).unwrap(),
            result,
            steps: stats.steps,
        };
        (outcome, stats)
    }

    /// Runs `entry` with `args` in both modes and checks that the runs agree. Returns the
    /// outcome and what the run in the new mode counted.
    pub fn agree_counted(
        m: Modes,
        ws: &Workspace,
        entry: SymbolId,
        args: &[Value],
        max_steps: Option<u64>,
        what: &str,
    ) -> (Outcome, Stats) {
        let (base, base_stats) = run_entry(ws, entry, args.to_vec(), m.base, max_steps);
        if m.base == Native::Off {
            assert_eq!(
                base_stats.typed_entries, 0,
                "the bytecode run entered the typed interpreter"
            );
        }
        let (new, stats) = run_entry(ws, entry, args.to_vec(), m.new, max_steps);
        assert_eq!(base, new, "the runs differ: {what}");
        (base, stats)
    }

    /// Runs `t.name` with `args` in both modes, checks that the runs agree and that a
    /// number function ran, and returns the outcome and what the new run counted.
    pub fn agree_entry_counted(
        m: Modes,
        ws: &Workspace,
        name: &str,
        args: &[Value],
        max_steps: Option<u64>,
    ) -> (Outcome, Stats) {
        let entry = ws.lookup("t", name).expect("the program defines the entry");
        let what = format!("t.{name}({args:?})");
        let (o, stats) = agree_counted(m, ws, entry, args, max_steps, &what);
        assert!(
            stats.typed_entries > 0,
            "no call went to a number function: {what}"
        );
        (o, stats)
    }

    /// Like `agree_entry_counted`, without the counts.
    pub fn agree_entry(
        m: Modes,
        ws: &Workspace,
        name: &str,
        args: &[Value],
        max_steps: Option<u64>,
    ) -> Outcome {
        agree_entry_counted(m, ws, name, args, max_steps).0
    }

    /// Runs the program's `main` in both modes and checks that the runs agree.
    pub fn agree_ws(m: Modes, ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
        agree_main(m, ws, max_steps, what).0
    }

    /// Like `agree_ws`, and also returns what the new run counted.
    pub fn agree_main(
        m: Modes,
        ws: &Workspace,
        max_steps: Option<u64>,
        what: &str,
    ) -> (Outcome, Stats) {
        let entry = vm::find_entry(ws, None).expect("the program has a main");
        agree_counted(m, ws, entry, &[], max_steps, what)
    }

    /// Runs `src` in both modes and checks that the runs agree and that a number
    /// function ran. Also returns what the new run counted.
    pub fn agree_counted_src(m: Modes, src: &str, max_steps: Option<u64>) -> (Outcome, Stats) {
        let (o, stats) = agree_main(m, &workspace(&[("t.rift", src)]), max_steps, src);
        assert!(
            stats.typed_entries > 0,
            "no call went to a number function: {src}"
        );
        (o, stats)
    }

    /// Like `agree_counted_src`, without the counts.
    pub fn agree(m: Modes, src: &str, max_steps: Option<u64>) -> Outcome {
        agree_counted_src(m, src, max_steps).0
    }

    pub fn message(o: &Outcome) -> &str {
        &o.result
            .as_ref()
            .expect_err("the run stops with an error")
            .message
    }

    pub fn frame_names(o: &Outcome) -> Vec<&str> {
        o.result
            .as_ref()
            .expect_err("the run stops with an error")
            .frames
            .iter()
            .map(|f| f.0.as_str())
            .collect()
    }

    pub fn manifest(rel: &str) -> String {
        format!("{}/{rel}", env!("CARGO_MANIFEST_DIR"))
    }

    pub const FIB: &str = "function fib(n: I64) -> I64 {
  if n < 2 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}
";

    pub fn fib_agrees(m: Modes) {
        let src = program(&format!(
            "{FIB}
function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(fib(20)))
}}
"
        ));
        let o = agree(m, &src, None);
        assert_eq!(o.output, "6765\n");
    }

    pub fn mutual_recursion_agrees(m: Modes) {
        let src = program(
            "function is_even(n: I64) -> Bool {
  if n == 0 {
    return true
  }
  return is_odd(n - 1)
}

function is_odd(n: I64) -> Bool {
  if n == 0 {
    return false
  }
  return is_even(n - 1)
}

function main() -> Unit
effects { io }
{
  var i = 0
  while i < 12 {
    if is_even(i) {
      print(\"even\")
    } else {
      print(\"odd\")
    }
    i = i + 1
  }
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output.lines().count(), 12);
        assert!(o.output.starts_with("even\nodd\n"));
    }

    pub fn a_loop_with_break_and_continue_and_nested_loops_agrees(m: Modes) {
        let src = program(
            "function walk(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    i = i + 1
    if i % 3 == 0 {
      continue
    }
    if total > 1000 {
      break
    }
    var j = 0
    var inner = 0.5
    while j < i {
      j = j + 1
      if j == 4 {
        continue
      }
      if j > 6 {
        break
      }
      inner = inner * 1.5
      total = total + j
    }
    if inner > 2.0 {
      total = total + 1
    }
  }
  return total * 10 + i
}

function main() -> Unit
effects { io }
{
  print(text_of_int(walk(0)))
  print(text_of_int(walk(5)))
  print(text_of_int(walk(40)))
  print(text_of_int(walk(1000)))
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output.lines().count(), 4);
    }

    pub fn if_expressions_agree(m: Modes) {
        let src = program(
            "function pick(a: I64, b: I64, f: F64) -> I64 {
  const m = if a < b { a } else { b }
  const g = if f > 0.5 { f * 2.0 } else { 0.0 - f }
  const nested = if a > 0 { if b > 0 { 1 } else { 2 } } else { 3 }
  if g > 1.0 {
    return m + nested
  }
  return m - nested
}

function main() -> Unit
effects { io }
{
  print(text_of_int(pick(1, 2, 0.75)))
  print(text_of_int(pick(5, -2, 0.25)))
  print(text_of_int(pick(-5, 2, 3.0)))
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "2\n-4\n-2\n");
    }

    pub fn and_and_or_skip_a_right_side_that_would_stop_the_program(m: Modes) {
        let src = program(
            "function safe(a: I64, b: I64) -> Bool {
  return b != 0 && a / b > 1
}

function either(a: I64, b: I64) -> Bool {
  return b == 0 || a / b > 1
}

function both(a: I64, b: I64) -> I64 {
  if (b != 0 && a % b == 0) || a == 7 {
    return 1
  }
  return 0
}

function main() -> Unit
effects { io }
{
  if safe(6, 0) {
    print(\"a\")
  }
  if safe(6, 2) {
    print(\"b\")
  }
  if either(6, 0) {
    print(\"c\")
  }
  if either(6, 6) {
    print(\"d\")
  }
  print(text_of_int(both(7, 0) + both(8, 4) + both(9, 0)))
  if either(6, 1) && safe(1, 0) {
    print(\"e\")
  }
  if safe(5, 0) || either(5, 0) {
    print(\"f\")
  }
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "b\nc\n2\nf\n");
    }

    /// The integer kinds, how a test passes a value of each, and interesting values.
    pub fn int_kinds() -> Vec<(&'static str, Vec<i64>)> {
        vec![
            (
                "I32",
                vec![
                    0,
                    1,
                    -1,
                    2,
                    7,
                    i32::MAX as i64,
                    i32::MAX as i64 - 1,
                    i32::MIN as i64,
                    i32::MIN as i64 + 1,
                    46341,
                ],
            ),
            (
                "I64",
                vec![
                    0,
                    1,
                    -1,
                    2,
                    7,
                    i64::MAX,
                    i64::MAX - 1,
                    i64::MIN,
                    i64::MIN + 1,
                    3_037_000_500,
                ],
            ),
            ("U8", vec![0, 1, 2, 7, 15, 16, 127, 128, 254, 255]),
            (
                "U32",
                vec![
                    0,
                    1,
                    2,
                    7,
                    65_535,
                    65_536,
                    u32::MAX as i64,
                    u32::MAX as i64 - 1,
                ],
            ),
            // A `U64` is passed as its bit pattern.
            (
                "U64",
                vec![
                    0,
                    1,
                    2,
                    7,
                    1 << 32,
                    i64::MAX,
                    i64::MIN,
                    -1,
                    -2,
                    4_294_967_296,
                ],
            ),
        ]
    }

    /// A program with one function per operator for each integer kind, and an entry for
    /// each that calls it, so the entry runs as bytecode and the operator in a number
    /// function.
    pub fn int_program() -> String {
        let mut src = String::new();
        for (k, _) in int_kinds() {
            let n = k.to_lowercase();
            for (name, op) in [
                ("add", "+"),
                ("sub", "-"),
                ("mul", "*"),
                ("div", "/"),
                ("rem", "%"),
            ] {
                src.push_str(&format!(
                    "function {name}_{n}(a: {k}, b: {k}) -> {k} {{\n  return a {op} b\n}}\n\n\
                     function probe_{name}_{n}(a: {k}, b: {k}) -> {k} {{\n  return {name}_{n}(a, b)\n}}\n\n"
                ));
            }
            for (name, op) in [
                ("lt", "<"),
                ("le", "<="),
                ("gt", ">"),
                ("ge", ">="),
                ("eq", "=="),
                ("ne", "!="),
            ] {
                src.push_str(&format!(
                    "function {name}_{n}(a: {k}, b: {k}) -> Bool {{\n  return a {op} b\n}}\n\n\
                     function probe_{name}_{n}(a: {k}, b: {k}) -> Bool {{\n  return {name}_{n}(a, b)\n}}\n\n"
                ));
            }
            // Unary `-` applies to the signed kinds only.
            if k.starts_with('I') {
                src.push_str(&format!(
                    "function neg_{n}(a: {k}) -> {k} {{\n  return -a\n}}\n\n\
                     function probe_neg_{n}(a: {k}) -> {k} {{\n  return neg_{n}(a)\n}}\n\n"
                ));
            }
        }
        program(&src)
    }

    pub fn every_integer_kind_agrees_on_every_operator_at_its_limits(m: Modes) {
        let ws = workspace(&[("t.rift", &int_program())]);
        let mut errors = std::collections::BTreeSet::new();
        for (k, values) in int_kinds() {
            for &a in &values {
                for name in [
                    "add", "sub", "mul", "div", "rem", "lt", "le", "gt", "ge", "eq", "ne",
                ] {
                    for &b in &values {
                        let args = [Value::Int(a), Value::Int(b)];
                        let o = agree_entry(
                            m,
                            &ws,
                            &format!("probe_{name}_{}", k.to_lowercase()),
                            &args,
                            None,
                        );
                        if let Err(f) = &o.result {
                            assert_eq!(f.frames.len(), 2, "{name} {k} ({a}, {b})");
                            errors.insert(f.message.clone());
                        }
                    }
                }
                if k.starts_with('I') {
                    let o = agree_entry(
                        m,
                        &ws,
                        &format!("probe_neg_{}", k.to_lowercase()),
                        &[Value::Int(a)],
                        None,
                    );
                    if let Err(f) = &o.result {
                        errors.insert(f.message.clone());
                    }
                }
            }
        }
        // Each kind overflows on each operator, and every kind divides by zero.
        assert!(errors.contains("division by zero"), "{errors:#?}");
        for k in ["I32", "I64", "U8", "U32", "U64"] {
            for sym in ["+", "-", "*"] {
                let msg = format!("integer overflow: the result of `{sym}` does not fit in {k}");
                assert!(errors.contains(&msg), "{msg}: {errors:#?}");
            }
        }
        for k in ["I32", "I64"] {
            for sym in ["/", "%"] {
                let msg = format!("integer overflow: the result of `{sym}` does not fit in {k}");
                assert!(errors.contains(&msg), "{msg}: {errors:#?}");
            }
        }
    }

    pub const F64_PROGRAM: &str = "function add(a: F64, b: F64) -> F64 {
  return a + b
}

function sub(a: F64, b: F64) -> F64 {
  return a - b
}

function mul(a: F64, b: F64) -> F64 {
  return a * b
}

function div(a: F64, b: F64) -> F64 {
  return a / b
}

function rem(a: F64, b: F64) -> F64 {
  return a % b
}

function neg(a: F64) -> F64 {
  return -a
}

function relations(x: F64, y: F64) -> I64 {
  var n = 0
  if x < y {
    n = n + 1
  }
  if x <= y {
    n = n + 2
  }
  if x > y {
    n = n + 4
  }
  if x >= y {
    n = n + 8
  }
  if x == y {
    n = n + 16
  }
  if x != y {
    n = n + 32
  }
  const lt = x < y
  const eq = x == y
  const ne = x != y
  if lt == eq {
    n = n + 64
  }
  if !ne {
    n = n + 128
  }
  return n
}

function builtins(x: F64) -> F64 {
  return f64_round(x) + f64_floor(x) * 2.0 + f64_ceil(x) * 4.0 + f64_abs(x) * 8.0 + f64_sqrt(x) * 16.0
}

function to_int(x: F64) -> I64 {
  return int_of_f64(x)
}

function of_int(n: I64) -> F64 {
  return f64_of_int(n)
}

function probe2(which: I64, a: F64, b: F64) -> F64 {
  if which == 0 {
    return add(a, b)
  }
  if which == 1 {
    return sub(a, b)
  }
  if which == 2 {
    return mul(a, b)
  }
  if which == 3 {
    return div(a, b)
  }
  return rem(a, b)
}

function probe_neg(a: F64) -> F64 {
  return neg(a)
}

function probe_relations(a: F64, b: F64) -> I64 {
  return relations(a, b)
}

function probe_builtins(a: F64) -> F64 {
  return builtins(a)
}

function probe_to_int(a: F64) -> I64 {
  return to_int(a)
}

function probe_of_int(n: I64) -> F64 {
  return of_int(n)
}
";

    /// `F64` values at the edges: NaN, both infinities, both zeros, halves, and the
    /// largest values.
    pub const F64_EDGES: [f64; 13] = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0,
        -0.0,
        1.0,
        -1.5,
        2.5,
        9.223_372_036_854_775e18,
        i64::MIN as f64,
        i64::MAX as f64,
        f64::MAX,
        f64::MIN_POSITIVE,
    ];

    pub fn f64_agrees_on_nan_infinities_and_negative_zero(m: Modes) {
        let ws = workspace(&[("t.rift", &program(F64_PROGRAM))]);
        let mut relations = Vec::new();
        for &a in &F64_EDGES {
            for &b in &F64_EDGES {
                for which in 0..5 {
                    let args = [Value::Int(which), Value::F64(a), Value::F64(b)];
                    agree_entry(m, &ws, "probe2", &args, None);
                }
                let o = agree_entry(
                    m,
                    &ws,
                    "probe_relations",
                    &[Value::F64(a), Value::F64(b)],
                    None,
                );
                relations.push(o.result.unwrap());
            }
            agree_entry(m, &ws, "probe_neg", &[Value::F64(a)], None);
            agree_entry(m, &ws, "probe_builtins", &[Value::F64(a)], None);
            agree_entry(m, &ws, "probe_to_int", &[Value::F64(a)], None);
        }
        // NaN against anything: every relation is false except `!=`.
        assert_eq!(relations[0], "Int(96)");
        for n in [0, 1, -1, i64::MAX, i64::MIN, 1 << 53] {
            agree_entry(m, &ws, "probe_of_int", &[Value::Int(n)], None);
        }
        let o = agree_entry(m, &ws, "probe_to_int", &[Value::F64(f64::NAN)], None);
        assert_eq!(message(&o), "int_of_f64: NaN does not fit in I64");
        assert_eq!(frame_names(&o), ["t.to_int", "t.probe_to_int"]);
    }

    pub fn bool_and_unit_values_agree(m: Modes) {
        let src = program(
            "function same(a: Bool, b: Bool) -> Bool {
  return a == b && !(a != b)
}

function units(u: Unit) -> Unit {
  const v = ()
  if u == v {
    return ()
  }
  return u
}

function nothing() -> Unit {
  const x = 1
}

function main() -> Unit
effects { io }
{
  if same(true, true) && !same(true, false) {
    print(\"same\")
  }
  units(())
  nothing()
  print(\"done\")
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "same\ndone\n");
    }

    pub const CONTRACTS: &str = "function root(n: I64) -> I64
requires n >= 0
requires n < 1000000
{
  var r = 0
  while (r + 1) * (r + 1) <= n {
    r = r + 1
  }
  return r
}

function sign(n: I64) -> I64
ensures result >= 0 - 1 && result <= 1
ensures n != 13
{
  if n > 0 {
    if n == 7 {
      return 2
    }
    return 1
  }
  if n == 0 - 7 {
    return 0 - 2
  }
  if n == 0 {
    return 0
  }
  return 0 - 1
}

function step(x: F64) -> F64
ensures result > x
{
  return x + 1.0
}

function probe_root(n: I64) -> I64 {
  return root(n)
}

function probe_sign(n: I64) -> I64 {
  return sign(n)
}

function probe_step(x: F64) -> F64 {
  return step(x)
}
";

    pub fn requires_and_ensures_agree(m: Modes) {
        let ws = workspace(&[("t.rift", &program(CONTRACTS))]);
        let o = agree_entry(m, &ws, "probe_root", &[Value::Int(17)], None);
        assert_eq!(o.result, Ok("Int(4)".into()));
        let o = agree_entry(m, &ws, "probe_root", &[Value::Int(-1)], None);
        assert_eq!(message(&o), "`requires n >= 0` failed");
        assert_eq!(frame_names(&o), ["t.root", "t.probe_root"]);
        let o = agree_entry(m, &ws, "probe_root", &[Value::Int(1_000_000)], None);
        assert_eq!(message(&o), "`requires n < 1000000` failed");
        // `ensures` fails at each of several returns.
        for n in [7, -7] {
            let o = agree_entry(m, &ws, "probe_sign", &[Value::Int(n)], None);
            assert_eq!(
                message(&o),
                "`ensures result >= 0 - 1 && result <= 1` failed",
                "{n}"
            );
        }
        let o = agree_entry(m, &ws, "probe_sign", &[Value::Int(13)], None);
        assert_eq!(message(&o), "`ensures n != 13` failed");
        for n in [5, 0, -5] {
            let o = agree_entry(m, &ws, "probe_sign", &[Value::Int(n)], None);
            assert!(o.result.is_ok(), "{n}");
        }
        let o = agree_entry(m, &ws, "probe_step", &[Value::F64(1.5)], None);
        assert_eq!(o.result, Ok("F64(2.5)".into()));
        let o = agree_entry(m, &ws, "probe_step", &[Value::F64(f64::NAN)], None);
        assert_eq!(message(&o), "`ensures result > x` failed");
        let o = agree_entry(m, &ws, "probe_step", &[Value::F64(f64::INFINITY)], None);
        assert_eq!(message(&o), "`ensures result > x` failed");
    }

    /// `main`, `first`, and `second` run as bytecode (`first` uses text). `n1` to `n5` are
    /// number functions; `n5` divides by zero.
    pub const FIVE_DEEP: &str = "function n5(x: I64) -> I64 {
  return 100 / (x - 5)
}

function n4(x: I64) -> I64 {
  return n5(x + 1) + 1
}

function n3(x: I64) -> I64 {
  const y = n4(x + 1)
  return y
}

function n2(x: I64) -> I64 {
  var i = 0
  var s = 0
  while i < 2 {
    s = s + n3(x + 1)
    i = i + 1
  }
  return s
}

function n1(x: I64) -> I64 {
  return n2(x + 1) * 2
}

function second(x: I64) -> I64 {
  const label = \"second\"
  return n1(x) + text_length(label)
}

function first(x: I64) -> I64 {
  return second(x)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(first(0)))
  print(text_of_int(first(1)))
}
";

    pub fn an_error_five_number_calls_deep_under_three_bytecode_frames_has_the_whole_call_stack(
        m: Modes,
    ) {
        let o = agree(m, &program(FIVE_DEEP), None);
        assert_eq!(o.output.lines().count(), 1);
        assert_eq!(message(&o), "division by zero");
        assert_eq!(
            frame_names(&o),
            [
                "t.n5", "t.n4", "t.n3", "t.n2", "t.n1", "t.second", "t.first", "t.main"
            ]
        );
    }

    /// `down(depth)` recurses `depth` calls deep from `main`.
    pub fn recursion(depth: u32) -> String {
        program(&format!(
            "function down(n: I64) -> I64
{{
  if n == 0 {{
    return 0
  }}
  return down(n - 1) + 1
}}

function main() -> Unit
effects {{ io }}
{{
  print(text_of_int(down({depth})))
}}
"
        ))
    }

    pub fn recursion_99_000_deep_agrees(m: Modes) {
        let o = agree(m, &recursion(99_000), None);
        assert_eq!(o.output, "99000\n");
        assert_eq!(o.steps, 99_003);
    }

    pub fn recursion_200_000_deep_stops_with_the_same_forty_frames(m: Modes) {
        let o = agree(m, &recursion(200_000), None);
        assert_eq!(message(&o), "stack overflow: more than 100000 nested calls");
        let f = o.result.as_ref().unwrap_err();
        assert_eq!(f.frames.len(), 40);
        assert_eq!(f.omitted, 100_000 - 40);
        assert_eq!(f.frames[39].0, "t.main");
    }

    /// Bytecode and number functions call each other: loops, recursion, a prelude
    /// function written in Rift, a built-in, and function values.
    pub const MIXED: &str = "function sum_to(x: I64) -> I64
{
  var s = 0
  var i = 0
  while i < x {
    s = s + i
    i = i + 1
  }
  return s
}

function tri(n: I64) -> I64 {
  if n <= 0 {
    return 0
  }
  return n + tri(n - 1)
}

function norm(x: F64, y: F64) -> F64 {
  return f64_sqrt(x * x + y * y)
}

function twice(f: fn(I64) -> I64, x: I64) -> I64
{
  return f(f(x))
}

function main() -> Unit
effects { io }
{
  var t = 0
  var j = 0
  while j < 6 {
    const k = j
    t = t + sum_to(j) + twice(fn(y: I64) -> I64 { return y + k }, j) + twice(tri, j % 3)
    t = t + int_max(int_abs(0 - j), 3)
    j = j + 1
  }
  const doubled = list_map<I64, I64>([t, j], tri)
  print(text_of_int(doubled[0] + doubled[1]))
  print(text_of_f64(norm(3.0, 4.0)))
}
";

    pub fn every_step_limit_from_1_to_300_agrees_on_mixed_code(m: Modes) {
        let ws = workspace(&[("t.rift", &program(MIXED))]);
        let o = agree_ws(m, &ws, None, "no step limit");
        assert_eq!(o.result, Ok("Unit".into()));
        let mut stopped = 0;
        for limit in 1..=300 {
            let o = agree_ws(m, &ws, Some(limit), &format!("step limit {limit}"));
            if o.result.is_err() {
                stopped += 1;
            }
        }
        assert!(o.steps > 200 && o.steps < 300, "{} steps", o.steps);
        // A limit stops the run when the run counts more steps than the limit.
        assert_eq!(stopped, o.steps - 1);
    }

    pub fn a_number_function_passed_as_a_function_value_to_list_map_agrees(m: Modes) {
        let src = program(
            "function inverse(x: I64) -> I64 {
  return 100 / x
}

function main() -> Unit
effects { io }
{
  const a = list_map<I64, I64>([1, 2, 4], inverse)
  print(text_of_int(a[0] + a[1] + a[2]))
  const b = list_map<I64, I64>([5, 0, 3], inverse)
  print(text_of_int(b[0]))
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "175\n");
        assert_eq!(message(&o), "division by zero");
        let names = frame_names(&o);
        assert_eq!(names.len(), 3, "{names:?}");
        assert_eq!(names[0], "t.inverse");
        assert!(names[1].ends_with("list_map"), "{names:?}");
        assert_eq!(names[2], "t.main");
    }

    /// Runs the 2,000 generated function programs. Returns what the runs in the new mode
    /// counted, added up.
    pub fn generated_number_functions_agree(m: Modes) -> Stats {
        let mut rng = numbers::Rng(numbers::SEED);
        let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
        let (mut functions, mut qualify, mut called) = (0, 0, 0);
        let mut total = Stats::default();
        for n in 0..2000 {
            let (src, count, next) = numbers::generated_function_program(rng);
            rng = next;
            let ws = workspace(&[("t.rift", &src)]);
            functions += count;
            for id in 0..ws.headers.len() as SymbolId {
                if ws.qualified_name(id).starts_with("t.final_")
                    && rift::tir::qualifies(&ws, id).is_ok()
                {
                    qualify += 1;
                }
            }
            let (o, stats) = agree_main(m, &ws, Some(5000), &format!("program {n}:\n{src}"));
            total.typed_entries += stats.typed_entries;
            total.machine_entries += stats.machine_entries;
            // `main` calls the functions in order and stops at the first error.
            called += match &o.result {
                Ok(_) => count,
                Err(_) => o.output.lines().count() + 1,
            } as u64;
            match &o.result {
                Ok(_) => normal += 1,
                Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
                Err(_) => by_error += 1,
            }
        }
        println!(
            "functions: {functions}, number functions: {qualify}; calls: {called}, to number functions: {}, as machine code: {}",
            total.typed_entries, total.machine_entries
        );
        println!(
            "ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}"
        );
        assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
        // Every generated function is a number function, and every call runs it typed.
        assert_eq!(qualify, functions);
        assert_eq!(total.typed_entries, called);
        total
    }

    pub fn editing_a_callee_so_that_a_caller_stops_qualifying_keeps_the_next_run_right(m: Modes) {
        let src = program(
            "function helper(n: I64) -> I64 {
  return n + 1
}

function caller(n: I64) -> I64 {
  return helper(n) * 2
}

function main() -> Unit
effects { io }
{
  print(text_of_int(caller(41)))
}
",
        );
        let mut ws = workspace(&[("t.rift", &src)]);
        let (o, stats) = agree_main(m, &ws, None, "before the edit");
        assert_eq!(o.output, "84\n");
        assert_eq!(stats.typed_entries, 1);
        let helper = ws.lookup("t", "helper").unwrap();
        // The signature stays, so the caller's bytecode stays; the body now makes a function
        // value, which the typed form does not hold.
        let text = ws.def_text(helper).replace(
            "return n + 1",
            "const s = text_of_int(n)\n  return text_length(s) + list_length<I64>(list_map<I64, I64>([n], fn(x: I64) -> I64 { return x })) - 1",
        );
        ws.replace_def(helper, text);
        let errors: Vec<_> = diags_of(&ws)
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(errors.is_empty(), "{errors:#?}");
        let (o, stats) = agree_main(m, &ws, None, "after the edit");
        assert_eq!(o.output, "4\n");
        // `caller` calls a function without a typed form, so it runs as bytecode.
        assert_eq!(stats.typed_entries, 0);
        let caller = ws.lookup("t", "caller").unwrap();
        let reason = rift::tir::qualifies(&ws, caller).unwrap_err();
        assert!(reason.contains("t.helper"), "{reason}");
        let text = ws.def_text(helper).replace(
            "const s = text_of_int(n)\n  return text_length(s) + list_length<I64>(list_map<I64, I64>([n], fn(x: I64) -> I64 { return x })) - 1",
            "return n - 1",
        );
        ws.replace_def(helper, text);
        let (o, stats) = agree_main(m, &ws, None, "after the second edit");
        assert_eq!(o.output, "80\n");
        assert_eq!(stats.typed_entries, 1);
    }

    pub fn an_overflow_in_x_equals_x_plus_a_negative_literal_reports_x(m: Modes) {
        // The bytecode runs `x = x + -k` as one instruction whose error points at `x`.
        let src = program(
            "function down(n: I64) -> I64 {
  var x = n
  x = x + -1
  x = (x + (-9223372036854775807))
  var y = x + -1
  return y
}

function main() -> Unit
effects { io }
{
  print(text_of_int(down(5)))
  print(text_of_int(down(0 - 9223372036854775807 + 10)))
}
",
        );
        let o = agree(m, &src, None);
        assert_eq!(o.output, "-9223372036854775804\n");
        let f = o.result.as_ref().unwrap_err();
        assert_eq!(f.frames[0], ("t.down".to_string(), Some((6, 8))));
    }

    pub const BENCHMARKS: [&str; 10] = [
        "fib", "json", "loop", "nbody", "records", "sieve", "sort", "strings", "trees", "wordfreq",
    ];

    pub fn every_benchmark_program_agrees(m: Modes) {
        for name in BENCHMARKS {
            let path = manifest(&format!("bench/lang/rift/{name}.rift"));
            let text = std::fs::read_to_string(&path).unwrap();
            let ws = workspace(&[(&format!("{name}.rift"), &text)]);
            let o = agree_ws(m, &ws, None, &path);
            assert_eq!(o.result, Ok("Unit".into()), "{name}");
            assert!(!o.output.is_empty(), "{name} printed nothing");
        }
    }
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
        /// Whether statements may use the list `xs`, its alias `ys`, and the text `s`.
        owned: bool,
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
            if self.owned && self.rng.chance(40) {
                return self.owned_statement(indent);
            }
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

    impl Gen {
        /// A statement on the list `xs`, its alias `ys`, or the text `s`: a push, a set,
        /// an index, a concatenation, a compare, a copy of the list, or a `for` loop.
        fn owned_statement(&mut self, indent: &str) -> String {
            let inner = format!("{indent}  ");
            let ints = self.names(Kind::Int);
            let int_var = (!ints.is_empty())
                .then(|| ints[self.rng.below(ints.len() as u64) as usize].clone());
            match self.rng.below(9) {
                0 => format!(
                    "{indent}xs = list_push<I64>(xs, {})\n",
                    self.tree(Kind::Int, 1)
                ),
                1 => {
                    let k = self.rng.below(5);
                    format!(
                        "{indent}if list_length<I64>(xs) > {k} {{\n{inner}xs = list_set<I64>(xs, {k}, {})\n{indent}}}\n",
                        self.tree(Kind::Int, 1)
                    )
                }
                2 => {
                    // Index 3 is outside the list until something is pushed.
                    let k = self.rng.below(4);
                    match int_var {
                        Some(v) => format!("{indent}{v} = xs[{k}]\n"),
                        None => format!("{indent}s = s + text_of_int(xs[{k}])\n"),
                    }
                }
                3 => {
                    let piece = match self.rng.below(3) {
                        0 => format!("text_of_int({})", self.tree(Kind::Int, 1)),
                        1 => format!("text_of_f64({})", self.tree(Kind::Float, 1)),
                        _ => "\"x\"".to_string(),
                    };
                    format!("{indent}s = s + {piece}\n")
                }
                4 => {
                    let rel = self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
                    let other = self
                        .rng
                        .pick(&["\"s\"", "\"s1\"", "\"sx\"", "s + \"\"", "\"\""]);
                    format!(
                        "{indent}if s {rel} {other} {{\n{}{indent}}}\n",
                        self.owned_or_assign(&inner)
                    )
                }
                5 => format!("{indent}ys = xs\n"),
                6 => format!(
                    "{indent}ys = list_push<I64>(ys, {})\n",
                    self.tree(Kind::Int, 1)
                ),
                7 => {
                    let e = format!("e{}", self.counters);
                    self.counters += 1;
                    let body = match int_var {
                        Some(v) => format!("{inner}{v} = {v} + {e}\n"),
                        None => format!("{inner}s = s + text_of_int({e})\n"),
                    };
                    let stop = if self.rng.chance(30) {
                        format!("{inner}if {e} > 2 {{\n{inner}  break\n{inner}}}\n")
                    } else {
                        String::new()
                    };
                    format!("{indent}for {e} in xs {{\n{stop}{body}{indent}}}\n")
                }
                _ => match int_var {
                    Some(v) => format!("{indent}{v} = list_length<I64>(xs) + text_length(s)\n"),
                    None => format!("{indent}s = text_slice(s, 0, text_length(s) / 2)\n"),
                },
            }
        }

        fn owned_or_assign(&mut self, indent: &str) -> String {
            if self.rng.chance(50) {
                self.owned_statement(indent)
            } else {
                self.assign(indent)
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

    /// Like `generated_function_program`, with a list of numbers `xs`, a second name
    /// `ys` for it, and a text `s` among the locals: pushes, sets, indexes,
    /// concatenations, compares, and `for` loops on them. Each function takes the list
    /// and the text, and `t.main` uses its list after each call.
    pub fn generated_owned_program(rng: Rng) -> (String, Rng) {
        let (body, vars, rng) = generated_body_with(rng, true);
        let start = "  var xs = start\n  var ys = start\n  var s = label\n";
        let params = "start: List<I64>, label: Text";
        let mut functions = String::new();
        let mut prints = String::new();
        for (name, kind) in &vars {
            let (ty, show) = match kind {
                Kind::Int => ("I64", "text_of_int"),
                Kind::Float => ("F64", "text_of_f64"),
            };
            functions.push_str(&format!(
                "function final_{name}({params}) -> {ty} {{\n{start}{body}  return {name}\n}}\n\n"
            ));
            prints.push_str(&format!("  print({show}(final_{name}(seed, \"s\")))\n"));
        }
        functions.push_str(&format!(
            "function final_list({params}) -> List<I64> {{\n{start}{body}  return list_concat<I64>(xs, ys)\n}}\n\n"
        ));
        functions.push_str(&format!(
            "function final_text({params}) -> Text {{\n{start}{body}  return s\n}}\n\n"
        ));
        prints.push_str("  const out = final_list(seed, \"s\")\n");
        prints.push_str(
            "  print(text_of_int(list_length<I64>(out)) + \" \" + text_of_int(list_length<I64>(seed)))\n",
        );
        prints.push_str("  print(final_text(seed, \"s\"))\n");
        let src = format!(
            "module t\n\n{functions}function main() -> Unit\neffects {{ io }}\n{{\n  const seed = [1, 2, 3]\n{prints}}}\n"
        );
        (src, rng)
    }

    /// The locals and the loops of a generated program, the locals with their kinds, and
    /// the generator's next state.
    fn generated_body(rng: Rng) -> (String, Vec<(String, Kind)>, Rng) {
        generated_body_with(rng, false)
    }

    /// `generated_body`, with statements on `xs`, `ys`, and `s` when `owned`.
    fn generated_body_with(rng: Rng, owned: bool) -> (String, Vec<(String, Kind)>, Rng) {
        let mut g = Gen {
            rng,
            vars: Vec::new(),
            counters: 0,
            owned,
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

/// Programs with owned values (plan 042), and the checks that run them in two modes.
/// `tests/review_owned.rs` compares `off` with `tir`, and `tests/review_owned_code.rs`
/// compares `tir` with `typed`. A check of a program whose `main` has a typed form returns
/// what the run in the new mode counted.
pub mod owned {
    use super::TestDir;
    use super::modes::*;
    use super::numbers;
    use rift::check::SymbolId;
    use rift::host::{Host, LiveHost, ReplayHost, Trace, write_trace};
    use rift::store::Workspace;
    use rift::vm::{self, Limits, Native, Stats};

    /// Runs the program's `main` in both modes and checks that the runs agree, and that
    /// the run in the new mode ran in the typed form from its start exactly when `main`
    /// has a typed form. Also returns what the new run counted.
    pub fn agree_typed(
        m: Modes,
        ws: &Workspace,
        max_steps: Option<u64>,
        what: &str,
    ) -> (Outcome, Stats) {
        let (o, stats) = agree_main(m, ws, max_steps, what);
        let main = vm::find_entry(ws, None).unwrap();
        let typed = rift::tir::qualifies(ws, main).is_ok();
        assert_eq!(stats.entry_typed, typed, "{what}");
        (o, stats)
    }

    /// Like `agree_typed`, for a program whose `main` has a typed form.
    pub fn agree_owned(m: Modes, src: &str, max_steps: Option<u64>) -> (Outcome, Stats) {
        let ws = workspace(&[("t.rift", src)]);
        if let Err(reason) = qualifies(&ws, "main") {
            panic!("`main` has no typed form: {reason}");
        }
        agree_typed(m, &ws, max_steps, src)
    }

    /// Like `agree_typed`, for a program whose `main` has no typed form.
    pub fn agree_bytecode(m: Modes, src: &str) -> Outcome {
        let ws = workspace(&[("t.rift", src)]);
        assert!(qualifies(&ws, "main").is_err());
        agree_typed(m, &ws, None, src).0
    }

    /// Whether `t.name` runs in the typed form, with every function it can call.
    pub fn qualifies(ws: &Workspace, name: &str) -> Result<(), String> {
        let id = ws
            .lookup("t", name)
            .expect("the program defines the function");
        rift::tir::qualifies(ws, id)
    }

    pub const TEXT: &str = "function shout(s: Text) -> Text {
  return text_upper(s) + \"!\"
}

function relations(a: Text, b: Text) -> Text {
  var out = \"\"
  if a < b {
    out = out + \"<\"
  }
  if a <= b {
    out = out + \"<=\"
  }
  if a > b {
    out = out + \">\"
  }
  if a >= b {
    out = out + \">=\"
  }
  if a == b {
    out = out + \"==\"
  }
  if a != b {
    out = out + \"!=\"
  }
  return out
}

function main() -> Unit
effects { io }
{
  const greeting = \"hello\" + \", \" + \"world\"
  print(greeting)
  print(shout(greeting))
  print(relations(\"abc\", \"abd\"))
  print(relations(\"abc\", \"abc\"))
  print(relations(\"b\", \"abc\"))
  print(relations(\"\", \"a\"))
  print(relations(\"z\", \"\u{e9}\"))
  print(text_of_int(text_length(\"\u{e9}t\u{e9}\")))
  print(text_slice(\"\u{e9}t\u{e9} long\", 1, 4))
  print(text_of_f64(2.5))
  print(text_of_f64_fixed(2.25, 1))
  print(text_trim(\"  padded  \") + \"|\")
  print(text_replace(\"a-b-c\", \"-\", \"+\"))
  print(text_lower(\"MiXeD\"))
  if text_contains(greeting, \"world\") && text_starts_with(greeting, \"he\") && text_ends_with(greeting, \"ld\") {
    print(\"found\")
  }
  print(text_join(text_split(\"a,b,c\", \",\"), \";\"))
  print(text_join(text_chars(\"xyz\"), \".\"))
  print(text_of_codes(text_codes(\"code\")))
  print(text_of_int(0 - 17))
}
";

    pub fn text_literals_concatenation_compares_and_built_ins_agree(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(TEXT), None);
        assert_eq!(o.result, Ok("Unit".into()));
        assert_eq!(
            o.output,
            "hello, world\nHELLO, WORLD!\n<<=!=\n<=>===\n>>=!=\n<<=!=\n<<=!=\n3\nt\u{e9} \n2.5\n2.2\npadded|\na+b+c\nmixed\nfound\na;b;c\nx.y.z\ncode\n-17\n"
        );
        stats
    }

    pub const OPTION: &str = "function position(s: Text, part: Text) -> I64 {
  match text_find(s, part) {
    Some(i) => {
      return i
    }
    None => {
      return 0 - 1
    }
  }
}

function main() -> Unit
effects { io }
{
  print(text_of_int(position(\"hello\", \"ll\")))
  print(text_of_int(position(\"hello\", \"z\")))
}
";

    /// `text_find` returns an `Option`, so the function that calls it stays in bytecode.
    pub fn a_text_built_in_that_returns_an_option_keeps_its_caller_in_bytecode(m: Modes) {
        let src = program(OPTION);
        let o = agree_bytecode(m, &src);
        assert_eq!(o.output, "2\n-1\n");
        let ws = workspace(&[("t.rift", &src)]);
        assert!(qualifies(&ws, "position").is_err());
    }

    pub const THREE_DEEP: &str = "function cut(s: Text, n: I64) -> Text {
  return text_slice(s, 0, n)
}

function middle(s: Text, n: I64) -> Text {
  return cut(s + \"!\", n)
}

function outer(s: Text, n: I64) -> Text {
  return middle(s, n + 1)
}

function main() -> Unit
effects { io }
{
  print(outer(\"abc\", 2))
  print(outer(\"abc\", 10))
}
";

    pub fn a_bad_text_slice_three_calls_deep_reports_every_frame(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(THREE_DEEP), None);
        assert_eq!(o.output, "abc\n");
        assert_eq!(frame_names(&o), ["t.cut", "t.middle", "t.outer", "t.main"]);
        assert!(message(&o).contains("text_slice"), "{}", message(&o));
        stats
    }

    pub const LISTS: &str = "function sum(xs: List<I64>) -> I64 {
  var total = 0
  for x in xs {
    total = total + x
  }
  return total
}

function sum_odd_below(xs: List<I64>, limit: I64) -> I64 {
  var total = 0
  for x in xs {
    if x % 2 == 0 {
      continue
    }
    if x > limit {
      break
    }
    total = total + x
  }
  return total
}

function first_above(xs: List<I64>, limit: I64) -> I64 {
  for x in xs {
    if x > limit {
      return x
    }
  }
  return 0 - 1
}

function floats(xs: List<F64>) -> F64 {
  var total = 0.0
  for x in xs {
    total = total + x * 0.5
  }
  return total
}

function main() -> Unit
effects { io }
{
  var xs = [3, 1, 4, 1, 5, 9, 2, 6]
  print(text_of_int(sum(xs)))
  print(text_of_int(sum_odd_below(xs, 6)))
  print(text_of_int(first_above(xs, 4)))
  print(text_of_int(first_above(xs, 40)))
  xs = list_push<I64>(xs, 7)
  xs = list_set<I64>(xs, 0, 30)
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(xs[0]) + \" \" + text_of_int(xs[8]))
  const part = list_slice<I64>(xs, 2, 5)
  print(text_of_int(sum(part)) + \" \" + text_of_int(list_length<I64>(part)))
  const sorted = list_sort<I64>(xs)
  print(text_of_int(sorted[0]) + \" \" + text_of_int(sorted[8]))
  print(text_of_int(sum(list_reverse<I64>(list_range(0, 5)))))
  print(text_of_int(sum(list_concat<I64>([1, 2], [3]))))
  print(text_of_int(sum(list_insert<I64>(list_remove<I64>(xs, 0), 0, 100))))
  if list_contains<I64>(xs, 9) {
    print(\"has 9\")
  }
  const grid = [[1, 2], [3, 4, 5], []]
  var cells = 0
  for row in grid {
    for cell in row {
      cells = cells + cell
    }
  }
  print(text_of_int(cells) + \" \" + text_of_int(grid[1][2]) + \" \" + text_of_int(list_length<List<I64>>(list_push<List<I64>>(grid, [6]))))
  const names = [\"ada\", \"bob\", \"cy\"]
  var joined = \"\"
  for n in names {
    joined = joined + n + \"/\"
  }
  print(joined + text_join(names, \",\"))
  print(text_of_f64(floats([1.5, 2.25, 0.0 - 4.0])))
  const flags = [true, false, true]
  if flags[0] && !flags[1] {
    print(\"flags\")
  }
  print(text_of_int(xs[20]))
}
";

    pub fn list_literals_indexing_built_ins_and_for_loops_agree(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(LISTS), None);
        assert_eq!(
            o.output,
            "31\n10\n5\n-1\n9 30 7\n10 3\n1 30\n10\n6\n135\nhas 9\n15 5 4\nada/bob/cy/ada,bob,cy\n-0.125\nflags\n"
        );
        assert_eq!(message(&o), "index 20 is outside the list (length 9)");
        assert_eq!(frame_names(&o), ["t.main"]);
        stats
    }

    pub const MAPS: &str = "function count_words(words: List<Text>) -> Map<Text, I64> {
  var counts = map_empty<Text, I64>()
  var seen: List<Text> = []
  for w in words {
    if map_has<Text, I64>(counts, w) {
      seen = list_push<Text>(seen, w)
    }
    counts = map_set<Text, I64>(counts, w, text_length(w))
  }
  return counts
}

function main() -> Unit
effects { io }
{
  var counts = count_words(text_split(\"the cat and the hat and the end\", \" \"))
  print(text_of_int(map_size<Text, I64>(counts)))
  print(text_join(map_keys<Text, I64>(counts), \",\"))
  var total = 0
  for v in map_values<Text, I64>(counts) {
    total = total + v
  }
  print(text_of_int(total))
  counts = map_remove<Text, I64>(counts, \"cat\")
  counts = map_remove<Text, I64>(counts, \"dog\")
  print(text_of_int(map_size<Text, I64>(counts)))
  var squares = map_empty<I64, F64>()
  var i = 0
  while i < 5 {
    squares = map_set<I64, F64>(squares, i * i, f64_of_int(i) / 2.0)
    i = i + 1
  }
  if map_has<I64, F64>(squares, 16) && !map_has<I64, F64>(squares, 15) {
    print(\"squares\")
  }
  print(text_of_int(list_length<I64>(map_keys<I64, F64>(squares))))
}
";

    pub fn maps_through_their_built_ins_agree(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(MAPS), None);
        assert_eq!(o.result, Ok("Unit".into()));
        assert_eq!(o.output, "5\nthe,cat,and,hat,end\n15\n4\nsquares\n5\n");
        stats
    }

    pub const SHAPES: &str = "function grow(xs: List<I64>, x: I64) -> List<I64> {
  return list_push<I64>(xs, x)
}

function find_name(names: List<Text>, start: Text) -> Text {
  var i = 0
  while i < list_length<Text>(names) {
    const name = names[i]
    if text_starts_with(name, start) {
      return name
    }
    i = i + 1
  }
  return \"none\"
}

function pick(flag: Bool, n: I64) -> Text {
  const label = \"n\" + text_of_int(n)
  if flag {
    return label + \"?\"
  }
  return \"skipped\"
}

function main() -> Unit
effects { io }
{
  const a = [1, 2]
  const b = list_push<I64>(a, 3)
  print(text_of_int(list_length<I64>(a)) + \" \" + text_of_int(list_length<I64>(b)))
  const c = grow(b, 4)
  print(text_of_int(list_length<I64>(b)) + \" \" + text_of_int(list_length<I64>(c)))
  print(pick(true, 1) + \" \" + pick(false, 2))
  var s = \"\"
  var i = 0
  while i < 5 {
    s = s + text_of_int(i)
    i = i + 1
  }
  print(s)
  print(find_name([\"apple\", \"banana\", \"cherry\"], \"b\") + \" \" + find_name([\"apple\"], \"z\"))
  var xs = [1]
  xs = [2, 3]
  xs = list_push<I64>(xs, 4)
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(xs[0]))
  var doubled: List<I64> = []
  for x in xs {
    doubled = list_push<I64>(doubled, x * 2)
  }
  print(text_of_int(doubled[2]))
  var again = xs
  for x in xs {
    again = list_push<I64>(again, x)
  }
  print(text_of_int(list_length<I64>(xs)) + \" \" + text_of_int(list_length<I64>(again)))
  const twice = s + s
  if twice == \"0123401234\" {
    print(twice)
  }
}
";

    pub fn every_ownership_shape_agrees(m: Modes) -> Stats {
        let (o, stats) = agree_owned(m, &program(SHAPES), None);
        assert_eq!(o.result, Ok("Unit".into()));
        assert_eq!(
            o.output,
            "2 3\n3 4\nn1? skipped\n01234\nbanana none\n3 2\n8\n3 6\n0123401234\n"
        );
        stats
    }

    pub const MILLION: &str = "function main() -> Unit
effects { io }
{
  var items: List<I64> = []
  var i = 0
  while i < 1000000 {
    items = list_push<I64>(items, i)
    i = i + 1
  }
  print(text_of_int(list_length<I64>(items)) + \" \" + text_of_int(items[999999]))
}
";

    /// Runs one million pushes in `native` mode alone, and checks the time.
    pub fn one_million_pushes_change_the_list_in_place(native: Native) -> Stats {
        let ws = workspace(&[("t.rift", &program(MILLION))]);
        let start = std::time::Instant::now();
        let (o, stats) = run_entry(
            &ws,
            vm::find_entry(&ws, None).unwrap(),
            Vec::new(),
            native,
            None,
        );
        let took = start.elapsed();
        assert!(stats.entry_typed);
        assert_eq!(o.output, "1000000 999999\n");
        // A copy on each push would take hours. A debug build runs the interpreter about
        // twenty times slower.
        let limit = if cfg!(debug_assertions) { 30.0 } else { 1.0 };
        assert!(
            took.as_secs_f64() < limit,
            "one million pushes took {took:?}"
        );
        stats
    }

    pub fn sieve_at_its_real_size_counts_the_primes(m: Modes) -> Stats {
        let path = manifest("bench/lang/rift/sieve.rift");
        let text = std::fs::read_to_string(&path).unwrap();
        let ws = workspace(&[("sieve.rift", &text)]);
        let (o, stats) = agree_typed(m, &ws, None, &path);
        assert!(stats.entry_typed);
        assert_eq!(o.output, "348513\n");
        stats
    }

    /// Runs `main` of `ws` in `native` mode with `host`, and returns the result.
    pub fn run_with(ws: &Workspace, native: Native, host: &mut dyn Host) -> String {
        let entry = vm::find_entry(ws, None).unwrap();
        let limits = Limits {
            max_steps: None,
            native,
        };
        match vm::run(ws, entry, Vec::new(), host, limits) {
            Ok(v) => format!("{v:?}"),
            Err(t) => format!("{:?}", failure(ws, t)),
        }
    }

    pub const EFFECTS: &str = "function noisy(label: Text, n: I64) -> I64
effects { io }
{
  print(label + text_of_int(n))
  return n
}

function main() -> Unit
effects { io, env, fs }
{
  print(\"start\")
  eprint(\"to stderr\")
  const args = program_args()
  for a in args {
    print(\"arg \" + a)
  }
  print(text_of_int(noisy(\"a\", 1) + noisy(\"b\", 2)))
  if !file_exists(\"/no/such/file/for/rift\") {
    print(\"missing\")
  }
  set_exit_status(3)
  print(\"end\")
}
";

    /// Records a run of `EFFECTS` in `mode`, and returns the trace text and the output.
    pub fn record(ws: &Workspace, mode: Native) -> (String, Vec<u8>, u8) {
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, true).with_args(vec!["x".into(), "y z".into()]);
        let result = run_with(ws, mode, &mut host);
        assert_eq!(result, "Unit");
        let status = host.exit_status();
        let trace = Trace {
            entry: "t.main".into(),
            program: "p".into(),
            entries: host.recorded.take().unwrap(),
            returned: None,
        };
        drop(host);
        (write_trace(&trace), out, status)
    }

    /// Replays `trace` in `mode`, and returns the output.
    pub fn replay(ws: &Workspace, mode: Native, trace: &str) -> Vec<u8> {
        let trace = rift::host::read_trace(trace).unwrap();
        let n = trace.entries.len();
        let mut out = Vec::new();
        let mut host = ReplayHost::new(&mut out, trace);
        assert_eq!(run_with(ws, mode, &mut host), "Unit");
        assert_eq!(host.divergence, None);
        assert_eq!(host.matched(), n);
        drop(host);
        out
    }

    /// Records `EFFECTS` in modes `a` and `b`, checks that the two traces are the same
    /// bytes, and replays each trace in the other mode.
    pub fn effects_run_in_the_same_order_and_record_the_same_trace(a: Native, b: Native) {
        let ws = workspace(&[("t.rift", &program(EFFECTS))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()));
        let (a_trace, a_out, a_status) = record(&ws, a);
        let (b_trace, b_out, b_status) = record(&ws, b);
        assert_eq!(a_trace, b_trace);
        assert_eq!(a_out, b_out);
        assert_eq!((a_status, b_status), (3, 3));
        assert_eq!(
            String::from_utf8(a_out.clone()).unwrap(),
            "start\narg x\narg y z\na1\nb2\n3\nmissing\nend\n"
        );
        assert_eq!(replay(&ws, b, &a_trace), a_out);
        assert_eq!(replay(&ws, a, &b_trace), a_out);
    }

    pub const RANDOM: &str = "function main() -> Unit
effects { io, clock, random }
{
  const start = now_ms()
  var rolls = \"\"
  var i = 0
  while i < 20 {
    rolls = rolls + text_of_int(random_below(6))
    i = i + 1
  }
  print(rolls)
  if now_ms() >= start {
    print(\"time moves on\")
  }
  print(text_of_int(random_below(0)))
}
";

    /// Records `RANDOM` in each of `a` and `b`, and replays it in the other.
    pub fn a_recording_in_one_mode_replays_in_the_other(a: Native, b: Native) {
        let ws = workspace(&[("t.rift", &program(RANDOM))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()));
        for (from, to) in [(a, b), (b, a)] {
            let mut out = Vec::new();
            let mut host = LiveHost::new(&mut out, true);
            let recorded = run_with(&ws, from, &mut host);
            assert!(recorded.contains("random_below"), "{recorded}");
            let trace = Trace {
                entry: "t.main".into(),
                program: "p".into(),
                entries: host.recorded.take().unwrap(),
                returned: None,
            };
            drop(host);
            let n = trace.entries.len();
            assert_eq!(n, 25);
            let mut again = Vec::new();
            let mut replay = ReplayHost::new(&mut again, trace.clone());
            let replayed = run_with(&ws, to, &mut replay);
            assert_eq!(replayed, recorded);
            assert_eq!(replay.divergence, None);
            assert_eq!(replay.matched(), n);
            drop(replay);
            assert_eq!(again, out);
            // Replaying the trace's text gives the same text back.
            let text = write_trace(&trace);
            assert_eq!(write_trace(&rift::host::read_trace(&text).unwrap()), text);
        }
    }

    pub fn file_effects_agree(m: Modes) {
        let dir = TestDir::new("rift-review-owned-files");
        let path = dir.join("note.txt");
        let src = program(&format!(
            "function save(path: Text, text: Text) -> Unit
effects {{ fs }}
{{
  match file_write(path, text) {{
    Ok(_) => {{
      return
    }}
    Err(e) => {{
      return
    }}
  }}
}}

function load(path: Text) -> Text
effects {{ fs }}
{{
  match file_read(path) {{
    Ok(t) => {{
      return t
    }}
    Err(e) => {{
      return \"error\"
    }}
  }}
}}

function main() -> Unit
effects {{ io, fs }}
{{
  const path = \"{}\"
  save(path, \"first\")
  print(load(path))
  save(path, load(path) + \" second\")
  print(load(path))
}}
",
            path.display()
        ));
        // `file_read` and `file_write` return a `Result`, so their callers stay in bytecode.
        let o = agree_bytecode(m, &src);
        assert_eq!(o.output, "first\nfirst second\n");
    }

    pub const STEPS: &str = "function label(n: I64) -> Text {
  return \"n\" + text_of_int(n)
}

function main() -> Unit
effects { io }
{
  var names: List<Text> = []
  var i = 0
  while i < 20 {
    names = list_push<Text>(names, label(i))
    i = i + 1
  }
  var long = 0
  for n in names {
    if text_length(n) > 2 {
      long = long + 1
      continue
    }
    if n == \"n5\" {
      break
    }
  }
  print(text_of_int(long))
}
";

    /// Returns what the run without a step limit counted in the new mode.
    pub fn every_step_limit_from_1_to_300_agrees_on_a_for_loop_with_text_and_calls(
        m: Modes,
    ) -> Stats {
        let ws = workspace(&[("t.rift", &program(STEPS))]);
        assert_eq!(qualifies(&ws, "main"), Ok(()));
        let (o, stats) = agree_typed(m, &ws, None, "no step limit");
        assert_eq!(o.output, "0\n");
        let mut stopped = 0;
        for limit in 1..=300 {
            let (o, _) = agree_typed(m, &ws, Some(limit), &format!("step limit {limit}"));
            if o.result.is_err() {
                stopped += 1;
            }
        }
        assert!(o.steps > 80 && o.steps < 300, "{} steps", o.steps);
        assert_eq!(stopped, o.steps - 1);
        stats
    }

    pub const RESULT: &str = "function main() -> Result<Unit, Text>
effects { io }
{
  print(\"before\")
  return Err(\"failed\")
}
";

    pub fn a_main_that_returns_a_result_does_not_qualify_and_runs_as_before(m: Modes) {
        let o = agree_bytecode(m, &program(RESULT));
        assert_eq!(o.output, "before\n");
        assert_eq!(
            o.result,
            Ok("Variant(1, Some(Fields([Text(\"failed\")])))".into())
        );
    }

    /// Checks that each benchmark program agrees, and that `main` runs in the typed form
    /// for `fib`, `loop`, `sieve`, `sort`, and `strings`. Returns those five with what
    /// their runs in the new mode counted.
    pub fn the_benchmark_programs_agree(m: Modes) -> Vec<(&'static str, Stats)> {
        let mut typed = Vec::new();
        for name in BENCHMARKS {
            let path = manifest(&format!("bench/lang/rift/{name}.rift"));
            let text = std::fs::read_to_string(&path).unwrap();
            let ws = workspace(&[(&format!("{name}.rift"), &text)]);
            let (o, stats) = agree_typed(m, &ws, None, &path);
            assert_eq!(o.result, Ok("Unit".into()), "{name}");
            assert!(!o.output.is_empty(), "{name} printed nothing");
            if stats.entry_typed {
                typed.push((name, stats));
            }
        }
        let names: Vec<&str> = typed.iter().map(|t| t.0).collect();
        assert_eq!(names, ["fib", "loop", "sieve", "sort", "strings"]);
        typed
    }

    /// Runs the 2,000 generated programs with lists and text. Returns what the runs in
    /// the new mode counted, added up.
    pub fn generated_programs_with_lists_and_text_agree(m: Modes) -> Stats {
        let mut rng = numbers::Rng(numbers::SEED ^ 0x42);
        let (mut normal, mut by_limit, mut by_error) = (0, 0, 0);
        let (mut functions, mut qualify, mut mains) = (0, 0, 0);
        let mut total = Stats::default();
        for n in 0..2000 {
            let (src, next) = numbers::generated_owned_program(rng);
            rng = next;
            let ws = workspace(&[("t.rift", &src)]);
            for id in 0..ws.headers.len() as SymbolId {
                if ws.qualified_name(id).starts_with("t.") {
                    functions += 1;
                    if rift::tir::qualifies(&ws, id).is_ok() {
                        qualify += 1;
                    }
                }
            }
            let (o, stats) = agree_typed(m, &ws, Some(5000), &format!("program {n}:\n{src}"));
            mains += stats.entry_typed as u64;
            total.owned_entries += stats.owned_entries;
            total.owned_machine_entries += stats.owned_machine_entries;
            match &o.result {
                Ok(_) => normal += 1,
                Err(f) if f.message.starts_with("the program ran more than") => by_limit += 1,
                Err(_) => by_error += 1,
            }
        }
        println!("functions: {functions}, in the typed form: {qualify}, `main` in it: {mains}");
        println!(
            "ended normally: {normal}, by the step limit: {by_limit}, by an error: {by_error}"
        );
        assert!(normal >= 100 && by_limit >= 100 && by_error >= 100);
        total
    }
}
