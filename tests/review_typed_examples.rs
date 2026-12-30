//! `example` lines and the `requires` lines of laws in the typed form (plan 053): they
//! give the same results in the `off`, `tir`, and `typed` modes, a check in `typed` mode
//! builds no bytecode and each graph's machine code once, an edit changes the next
//! results, and checks do not leak.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use common::{TestDir, build};
use rift::store::Workspace;
use rift::vm::Native;

thread_local! {
    /// Allocations made on this thread and not freed yet. Memory freed on another thread
    /// counts there.
    static LIVE: Cell<i64> = const { Cell::new(0) };
}

fn count(change: i64) {
    // During the thread's teardown the counter is gone; nothing is measured then.
    let _ = LIVE.try_with(|live| live.set(live.get() + change));
}

/// The system allocator, with a count of live allocations per thread.
struct Counting;

// SAFETY: every method passes its arguments to `System` unchanged and returns its result,
// so `System`'s guarantees hold; the count is a thread-local `Cell` that needs no
// allocation.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps `GlobalAlloc::alloc`'s contract, which is `System`'s.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            count(1);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            count(1);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller passes memory this allocator gave, which `System` gave.
        unsafe { System.dealloc(ptr, layout) };
        count(-1);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as in `dealloc`; a reallocation keeps the count.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn live() -> i64 {
    LIVE.with(Cell::get)
}

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// What a check found: every diagnostic with its notes, and the counts of examples and
/// laws run and failed.
fn results(ws: &Workspace) -> String {
    let mut out = common::normalized_with_repairs(ws).join("\n");
    out.push_str(&format!(
        "\nexamples {:?} laws {:?}",
        ws.example_counts(),
        ws.law_counts()
    ));
    out
}

/// Checks `files` and runs their examples and laws in mode `native`, or with `None` the
/// quick way: as bytecode first, and then what is left in the `typed` mode.
fn checked_in(files: &[(String, String)], native: Option<Native>) -> Workspace {
    let mut ws = Workspace::build(files.to_vec(), 1).0;
    assert!(ws.errors().is_empty(), "{:#?}", ws.errors());
    ws.examples_native = native;
    ws.run_examples();
    ws
}

/// Asserts that `files` give the same results in every mode and the quick way, and
/// returns them.
fn same_in_every_mode(files: &[(String, String)], what: &str) -> String {
    let off = results(&checked_in(files, Some(Native::Off)));
    for native in MODES.map(Some).into_iter().chain([None]) {
        let r = results(&checked_in(files, native));
        assert_eq!(r, off, "{what}: {native:?} and Off differ");
    }
    off
}

fn one(src: &str) -> Vec<(String, String)> {
    vec![("test.rift".to_string(), src.to_string())]
}

/// The `.rift` files of each program under `examples/`: a directory, or one file.
fn example_programs() -> Vec<(String, Vec<(String, String)>)> {
    let root = env!("CARGO_MANIFEST_DIR");
    let mut paths: Vec<std::path::PathBuf> = std::fs::read_dir(format!("{root}/examples"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    let read = |p: &std::path::Path| {
        (
            p.to_string_lossy()[root.len() + 1..].to_string(),
            std::fs::read_to_string(p).unwrap(),
        )
    };
    let mut out = Vec::new();
    for p in paths {
        let files = if p.is_dir() {
            let mut files: Vec<_> = std::fs::read_dir(&p)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|f| f.extension().is_some_and(|x| x == "rift"))
                .map(|f| read(&f))
                .collect();
            files.sort();
            files
        } else if p.extension().is_some_and(|x| x == "rift") {
            vec![read(&p)]
        } else {
            continue;
        };
        out.push((p.to_string_lossy().into_owned(), files));
    }
    out
}

/// Example lines that pass, fail with both sides shown, fail without them, stop with an
/// error three calls deep, run out of steps, and use function values.
const EXAMPLES: &str = "module m

type Pt = record {
  x: I64
  name: Text
}

function apply(f: fn(I64) -> I64, x: I64) -> I64
example apply(fn(a: I64) -> I64 { return a + 1 }, 2) == 3
example apply(fn(a: I64) -> I64 { return a * 10 }, 2) == 21
example list_map<I64, I64>([1, 2], fn(a: I64) -> I64 { return apply(fn(b: I64) -> I64 { return b - a }, a) }) == [0, 0]
example apply(double, 4) == 8
{
  return f(x)
}

function double(x: I64) -> I64
example double(2) == 4
example double(2) == 5
example text_of_int(double(3)) == \"7\"
example (double(1) > 0) == false
example f64_of_int(double(1)) == 2.5
example [double(1)] == [3]
example label(Pt { x: double(1), name: \"a\" }) == \"a:2\"
{
  return x * 2
}

function a(n: I64) -> I64
example a(1) == 0
example a(2) == 10
{
  return b(n)
}

function b(n: I64) -> I64
{
  return c(n)
}

function c(n: I64) -> I64
{
  return 10 / (n - 1)
}

function spin(n: I64) -> I64
example spin(1) == 0
{
  var i = n
  while i > 0 {
    i = i + 1
  }
  return i
}

function down(n: I64) -> I64
example down(50) == 0
{
  if n == 0 {
    return 1 / n
  }
  return down(n - 1)
}

function label(p: Pt) -> Text
example label(Pt { x: 1, name: \"one\" }) == \"one:1\"
example label(Pt { x: 1, name: \"one\" }) == \"one\"
example text_length(label(Pt { x: 12, name: \"n\" })) == 4
{
  return p.name + \":\" + text_of_int(p.x)
}

function first(xs: List<I64>) -> Option<I64>
example match first([4, 5]) { Some(n) => n == 4, None => false }
example match first([]) { Some(n) => n == 0, None => false }
example match first([7]) { Some(n) => n == 7, None => false }
{
  if list_length<I64>(xs) == 0 {
    return None
  }
  return Some(xs[0])
}
";

/// Laws whose `requires` lines pass, reject inputs, and stop with an error, and bodies
/// that hold, are false, and stop.
const LAWS: &str = "module m

function clamp(value: I64, low: I64, high: I64) -> I64
{
  if value < low {
    return low
  }
  if value > high {
    return high
  }
  return value
}

law clamp_stays_in_range(value: I64, low: I64, high: I64)
requires low <= high
{
  const r = clamp(value, low, high)
  return r >= low && r <= high
}

law clamp_is_low(value: I64, low: I64, high: I64)
requires low <= high
requires value > 3
{
  return clamp(value, low, high) == low
}

law rare(n: I64)
requires n == 12345
{
  return n == 12345
}

law divides(a: I64, b: I64)
requires 100 / b > a
{
  return true
}

law ratio_is_small(a: I64, b: I64)
requires a >= 0
{
  return a / b <= a
}

law spins(n: I64)
requires n >= 0
{
  var i = 0
  while i >= 0 {
    i = i + 1
  }
  return n == i
}

law slow(n: I64)
{
  var i = 0
  while i < 30000 {
    i = i + 1
  }
  return i == 30000
}

law sums()
{
  return 1 + 1 == 3
}

law lists_have_a_length(xs: List<I64>, t: Text)
requires list_length<I64>(xs) < 5 || text_length(t) > 1
requires list_all<I64>(xs, fn(x: I64) -> Bool { return x > -1000000 })
{
  return list_length<I64>(list_map<I64, I64>(xs, fn(x: I64) -> I64 { return clamp(x, 0, 1) })) == list_length<I64>(xs)
}
";

#[test]
fn every_example_and_law_in_the_examples_directory_gives_the_same_results_in_every_mode() {
    for (name, files) in example_programs() {
        same_in_every_mode(&files, &name);
    }
}

#[test]
fn example_lines_of_every_outcome_give_the_same_results_in_every_mode() {
    let r = same_in_every_mode(&one(EXAMPLES), "EXAMPLES");
    // Each outcome is there.
    for code in ["EXA001", "EXA002"] {
        assert!(r.contains(code), "{r}");
    }
    assert!(r.contains("division by zero"), "{r}");
    assert!(r.contains("more than 1000000 steps"), "{r}");
    assert!(r.contains("m.c (test.rift"), "{r}");
}

#[test]
fn law_requires_lines_of_every_outcome_give_the_same_results_in_every_mode() {
    let r = same_in_every_mode(&one(LAWS), "LAWS");
    for code in ["LAW001", "LAW002", "LAW006"] {
        assert!(r.contains(code), "{r}");
    }
}

/// A small generator of numbers, the same on every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

/// A program of `n` functions, each with examples of several outcomes, and laws over
/// some of them.
fn generated_program(n: usize, rng: &mut Rng) -> String {
    let mut out = String::from("module g\n\n");
    out.push_str("type Pt = record {\n  x: I64\n  tag: Text\n}\n\n");
    out.push_str("function helper_div(n: I64) -> I64\n{\n  return helper_mid(n)\n}\n\n");
    out.push_str("function helper_mid(n: I64) -> I64\n{\n  return helper_low(n)\n}\n\n");
    out.push_str("function helper_low(n: I64) -> I64\n{\n  return 100 / n\n}\n\n");
    out.push_str("function apply(f: fn(I64) -> I64, x: I64) -> I64\n{\n  return f(x)\n}\n\n");
    for k in 0..n {
        let body = match k % 5 {
            0 => format!(
                "  var s = {k}\n  for i in list_range(0, 4) {{\n    s = (s + i * x) % 1009\n  }}\n  return s"
            ),
            1 => format!(
                "  const p = Pt {{ x: x, tag: \"t{k}\" }}\n  return p.x + text_length(p.tag)"
            ),
            2 => "  return helper_div(x) + 1".to_string(),
            3 => format!(
                "  var xs: List<I64> = []\n  for i in list_range(0, 3) {{\n    xs = list_push<I64>(xs, i + x)\n  }}\n  return list_fold<I64, I64>(xs, {k}, fn(a: I64, b: I64) -> I64 {{ return (a + b) % 10007 }})"
            ),
            _ => "  var i = x\n  while i != 0 {\n    i = i + 1\n  }\n  return i".to_string(),
        };
        let arg = rng.below(7) as i64;
        let mut examples = Vec::new();
        for _ in 0..1 + rng.below(3) {
            let line = match rng.below(8) {
                // Passes.
                0 => format!("f{k}({arg}) == f{k}({arg})"),
                // Fails with both sides shown, of each type.
                1 => format!("f{k}({arg}) == -1"),
                2 => format!("text_of_int(f{k}({arg})) == \"no\""),
                3 => format!("(f{k}({arg}) < -5) == true"),
                // Fails without the sides.
                4 => format!("[f{k}({arg})] == [-1]"),
                // A function value in the line.
                5 => format!("apply(fn(a: I64) -> I64 {{ return f{k}(a) + {k} }}, {arg}) == {k}"),
                6 => format!(
                    "list_map<I64, I64>([{arg}], fn(a: I64) -> I64 {{ return f{k}(a) }}) == [f{k}({arg})]"
                ),
                // Stops with an error three calls deep when `f` reaches the helpers, or
                // runs out of steps when it spins.
                _ => format!("f{k}(0) == 0"),
            };
            examples.push(format!("example {line}\n"));
        }
        out.push_str(&format!(
            "function f{k}(x: I64) -> I64\n{}{{\n{body}\n}}\n\n",
            examples.concat()
        ));
        if k % 25 == 0 && k % 5 != 4 {
            let req = match rng.below(3) {
                0 => "a >= 0 && a < 1000".to_string(),
                1 => "a == 777".to_string(),
                _ => "100 / a > 0".to_string(),
            };
            out.push_str(&format!(
                "law l{k}(a: I64)\nrequires {req}\n{{\n  return f{k}(a) >= 0\n}}\n\n"
            ));
        }
    }
    out
}

#[test]
fn three_hundred_generated_functions_with_examples_give_the_same_results_in_every_mode() {
    let mut rng = Rng(53);
    let src = generated_program(300, &mut rng);
    let r = same_in_every_mode(&one(&src), "the generated program");
    for code in ["EXA001", "EXA002"] {
        assert!(r.contains(code), "{r}");
    }
}

/// Count the definitions whose tests run during a project check.
fn tested(ws: &Workspace) -> u64 {
    (0..ws.headers.len() as rift::check::SymbolId)
        .filter(|&id| !ws.is_std_def(id) && has_tests(ws, id))
        .count() as u64
}

#[test]
fn a_check_of_each_example_program_in_typed_mode_builds_no_bytecode_and_one_batch_of_code() {
    let mut programs = example_programs();
    programs.push(("EXAMPLES".into(), one(EXAMPLES)));
    programs.push(("LAWS".into(), one(LAWS)));
    for (name, files) in programs {
        for native in [Native::Tir, Native::Typed] {
            let ws = checked_in(&files, Some(native));
            assert_eq!(ws.chunk_builds(), 0, "{name} in {native:?}");
            let machine = native == Native::Typed
                && cfg!(all(
                    any(target_arch = "aarch64", target_arch = "x86_64"),
                    any(target_os = "macos", target_os = "linux")
                ));
            // The check generates the code of every test it runs in one batch.
            let builds = u64::from(machine && tested(&ws) > 0);
            assert_eq!(ws.code_batches(), builds, "{name} in {native:?}");
            if machine {
                // Each line of each definition's tests, and each law's body, has machine
                // code, which the check generated.
                let numbers = rift::tir::Qualified::new(&ws);
                for id in 0..ws.headers.len() as rift::check::SymbolId {
                    if !has_tests(&ws, id) {
                        continue;
                    }
                    // A check skips examples in bundled modules. Asking for
                    // their machine code here would compile additional batches.
                    if ws.is_std_def(id) {
                        assert!(ws.defs[id as usize].as_ref().unwrap().results.is_none());
                        continue;
                    }
                    let parts = ws.tests(id).unwrap().parts().count() as u32;
                    let law = !matches!(
                        ws.defs[id as usize]
                            .as_ref()
                            .and_then(|d| d.parsed.as_ref())
                            .map(|d| &d.kind),
                        Some(rift::ast::DefKind::Function(_))
                    );
                    let lines = (0..parts).map(Some).chain(law.then_some(None));
                    for line in lines {
                        let start = numbers.tests_entry(id, line).unwrap();
                        assert!(ws.machine_code(&start).is_some(), "{name}");
                    }
                }
                assert_eq!(ws.code_batches(), builds, "{name}");
            }
        }
    }
}

#[test]
fn the_rift_check_command_in_typed_mode_builds_no_bytecode_for_examples_and_laws() {
    // `rift check` prints the same text in each mode.
    let dir = TestDir::with_files("typed_examples_check", &[("m.rift", EXAMPLES)]);
    let check = |mode: &str| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["check", "--json"])
            .arg(&dir)
            .env("RIFT_NATIVE", mode)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        // Everything but the time the check took.
        let at = text.find("\"elapsed_ms\":").unwrap();
        let end = at + text[at..].find(',').unwrap();
        format!("{}{}", &text[..at], &text[end..])
    };
    let off = check("off");
    assert!(off.contains("EXA001"), "{off}");
    for mode in ["tir", "typed"] {
        assert_eq!(check(mode), off, "{mode}");
    }
    let ws = checked_in(&one(EXAMPLES), Some(Native::Typed));
    assert_eq!(ws.chunk_builds(), 0);
}

/// Whether this platform has machine code.
const MACHINE: bool = cfg!(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
));

/// A function whose example counts to `last`, which `count_from` gives a start.
const COUNTS: &str = "module m

function count_from(start: I64, last: I64) -> I64
example count_from(0, 10) == 10
{
  var i = start
  while i < last {
    i = i + 1
  }
  return i
}

law counts_up(n: I64)
requires n >= 0 && n < 20
{
  return count_from(0, n) == n
}
";

#[test]
fn a_quick_check_makes_typed_code_only_for_tests_that_fail_or_run_long() {
    // Every test passes in a few steps: bytecode runs them all.
    let ws = checked_in(&one(COUNTS), None);
    if ws.audits_proofs() {
        // The audit watches typed code, so every test runs there.
        assert_eq!(ws.chunk_builds(), 0);
        return;
    }
    assert_eq!(results(&ws), "\nexamples (1, 0) laws (1, 0)");
    assert!(ws.chunk_builds() > 0);
    let made = |ws: &Workspace| (ws.code_batches(), ws.functions_translated());
    assert_eq!(made(&ws), (0, 0));
    // The steps of a law are those of the run whose result is kept.
    let typed = checked_in(&one(COUNTS), Some(Native::Typed));
    assert_eq!(ws.law_steps(), typed.law_steps());

    // A long example, a false one, and one that stops: one batch of code for the three,
    // and none for the function whose examples pass.
    let long = "\nfunction long(n: I64) -> I64\nexample long(100000) == 100000\n{\n  return count_from(0, n)\n}\n";
    let wrong = "\nfunction wrong(n: I64) -> I64\nexample wrong(1) == 1\nexample wrong(1) == 3\n{\n  return n\n}\n";
    let stops = "\nfunction stops(n: I64) -> I64\nexample stops(0) == 1\n{\n  return 10 / n\n}\n";
    let src = one(&format!("{COUNTS}{long}{wrong}{stops}"));
    let ws = checked_in(&src, None);
    let typed = checked_in(&src, Some(Native::Typed));
    assert_eq!(results(&ws), results(&typed));
    assert_eq!(ws.example_counts(), (5, 2));
    if MACHINE {
        assert_eq!(ws.code_batches(), 1);
        assert!(ws.functions_compiled() < typed.functions_compiled());
    }

    // A slow law counts the steps of its run as machine code alone.
    let slow = "\nlaw slow(n: I64)\n{\n  return count_from(0, 200) == 200\n}\n";
    let src = one(&format!("{COUNTS}{slow}"));
    let ws = checked_in(&src, None);
    let typed = checked_in(&src, Some(Native::Typed));
    assert_eq!(results(&ws), "\nexamples (1, 0) laws (2, 0)");
    assert_eq!(ws.law_steps(), typed.law_steps());
}

#[test]
fn examples_that_take_all_the_steps_of_the_quick_way_pass_and_the_next_one_does_too() {
    // A pass of the loop counts a few steps, so the loops end around the 10,000 steps that
    // bytecode may take: the last step of one example is the last of them, or one before,
    // or the example after it has none left.
    let mut src = COUNTS.to_string();
    for last in (3000..=10_100).step_by(7) {
        src.push_str(&format!(
            "\nfunction to_{last}() -> I64\nexample to_{last}() == {last}\nexample to_{last}() > 0\n{{\n  return count_from(0, {last})\n}}\n"
        ));
    }
    let ws = checked_in(&one(&src), None);
    let functions = (3000..=10_100).step_by(7).count();
    let wanted = format!("\nexamples ({}, 0) laws (1, 0)", 2 * functions + 1);
    assert_eq!(results(&ws), wanted);
    if MACHINE && !ws.audits_proofs() {
        let compiled = ws.functions_compiled() as usize;
        assert!(compiled > 1 && compiled < functions, "{compiled}");
    }
}

#[test]
fn an_edit_changes_the_next_results_of_examples_and_laws_in_typed_mode() {
    let src = "module m

function f(x: I64) -> I64
example f(1) == 2
example apply(fn(a: I64) -> I64 { return f(a) }, 1) == 2
{
  return g(x) + 1
}

function g(x: I64) -> I64
{
  return x
}

function apply(h: fn(I64) -> I64, x: I64) -> I64
{
  return h(x)
}

law f_grows(n: I64)
requires n > 0 && n < 1000
{
  return f(n) == n + 1
}
";
    let mut ws = build(&[("test.rift", src)]);
    ws.examples_native = Some(Native::Typed);
    ws.run_examples();
    assert_eq!(results(&ws), "\nexamples (2, 0) laws (1, 0)");
    let g = ws.lookup("m", "g").unwrap();
    ws.replace_def(
        g,
        "function g(x: I64) -> I64\n{\n  return x * 3\n}\n".into(),
    );
    ws.run_examples();
    let after = results(&ws);
    assert!(
        after.contains("EXA001 example 1 of `f` is false"),
        "{after}"
    );
    assert!(after.contains("examples (2, 2) laws (1, 1)"), "{after}");
    let mut off = build(&[("test.rift", src)]);
    off.examples_native = Some(Native::Off);
    off.run_examples();
    let g = off.lookup("m", "g").unwrap();
    off.replace_def(
        g,
        "function g(x: I64) -> I64\n{\n  return x * 3\n}\n".into(),
    );
    off.run_examples();
    assert_eq!(results(&off), after);
    let f = ws.lookup("m", "f").unwrap();
    ws.replace_def(
        f,
        "function f(x: I64) -> I64\nexample f(1) == 4\nexample apply(fn(a: I64) -> I64 { return f(a) }, 1) == 4\n{\n  return g(x) + 1\n}\n".into(),
    );
    ws.run_examples();
    assert_eq!(
        results(&ws),
        "test.rift:18:5 LAW001 law `f_grows` is false | repairs:  | notes: n: 1; case 1 of 200\nexamples (2, 0) laws (1, 1)"
    );
    assert_eq!(ws.chunk_builds(), 0);
}

#[test]
fn a_thousand_checks_of_one_workspace_leave_the_allocation_count_flat() {
    for native in [Some(Native::Typed), None] {
        a_thousand_checks_leave_the_allocation_count_flat(native);
    }
}

fn a_thousand_checks_leave_the_allocation_count_flat(native: Option<Native>) {
    // Three versions of `f`, in turn: each edit gives a text whose results are not kept,
    // so every check runs the examples and the law again.
    let versions = [
        "function f(x: I64) -> I64\nexample f(1) == 1\nexample label(f(2)) == \"n:4\"\nexample apply(fn(a: I64) -> I64 { return f(a) }, 3) == 0\n{\n  return x * x\n}\n",
        "function f(x: I64) -> I64\nexample f(1) == 1\nexample label(f(2)) == \"n:4\"\nexample apply(fn(a: I64) -> I64 { return f(a) }, 3) == 0\n{\n  return 10 / (x - 1)\n}\n",
        "function f(x: I64) -> I64\nexample f(1) == 1\nexample label(f(2)) == \"n:4\"\nexample apply(fn(a: I64) -> I64 { return f(a) }, 3) == 0\n{\n  var i = x\n  while i > 0 {\n    i = i + 1\n  }\n  return i\n}\n",
    ];
    let src = format!(
        "module m

{}
function label(n: I64) -> Text
{{
  return \"n:\" + text_of_int(n)
}}

function apply(h: fn(I64) -> I64, x: I64) -> I64
{{
  return h(x)
}}

law f_is_small(n: I64, t: Text)
requires text_length(t) < 3
requires n > 0 && n < 5
{{
  return f(n) < 100
}}
",
        versions[0]
    );
    let mut ws = build(&[("test.rift", &src)]);
    ws.examples_native = native;
    ws.run_examples();
    let f = ws.lookup("m", "f").unwrap();
    let mut next = 1;
    let mut check = |ws: &mut Workspace| {
        ws.replace_def(f, versions[next % 3].into());
        next += 1;
        ws.run_examples();
    };
    for _ in 0..100 {
        check(&mut ws);
    }
    let after_100 = live();
    for _ in 0..900 {
        check(&mut ws);
    }
    let after_1000 = live();
    println!(
        "{native:?}: {after_100} live allocations after check 100, {after_1000} after check 1000"
    );
    assert_eq!(after_100, after_1000, "{native:?}: checks leak");
    assert_eq!(
        ws.chunk_builds() == 0,
        native.is_some() || ws.audits_proofs()
    );
}

/// Whether definition `id` has `example` lines or is a law.
fn has_tests(ws: &Workspace, id: rift::check::SymbolId) -> bool {
    match ws.defs[id as usize]
        .as_ref()
        .and_then(|d| d.parsed.as_ref())
        .map(|d| &d.kind)
    {
        Some(rift::ast::DefKind::Function(f)) => !f.is_extern && !f.examples.is_empty(),
        Some(rift::ast::DefKind::Law(_)) => true,
        _ => false,
    }
}

#[test]
fn function_values_in_examples_and_law_conditions_are_numbered_as_their_bytecode() {
    let mut rng = Rng(53);
    let generated = generated_program(300, &mut rng);
    for src in [EXAMPLES, LAWS, &generated] {
        let ws = build(&[("test.rift", src)]);
        let mut in_lines = 0;
        for id in 0..ws.headers.len() as rift::check::SymbolId {
            if has_tests(&ws, id) {
                common::assert_lambdas_numbered_as_bytecode(&ws, id);
                let tests = ws.tests(id).unwrap();
                in_lines += tests.owner.lambdas.len() - tests.first_line_lambda;
            }
        }
        assert!(in_lines > 0, "the lines of {src} make function values");
    }
}

#[test]
fn the_forms_made_from_one_definition_share_one_copy_of_its_text() {
    let lines: String = (0..50)
        .map(|i| format!("example mapped([{i}], fn(x: I64) -> I64 {{ return x }}) == [{i}]\n"))
        .collect();
    let src = format!(
        "module t\n\nfunction mapped(xs: List<I64>, f: fn(I64) -> I64) -> List<I64>\n{lines}{{\n  \
         return list_map<I64, I64>(list_filter<I64>(xs, fn(x: I64) -> Bool {{ return x > -1 }}), f)\n}}\n"
    );
    let ws = build(&[("t.rift", &src)]);
    assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
    let id = ws.lookup("t", "mapped").unwrap();
    // A copy of the text in each form took memory with the square of the lines.
    let own = ws.typed(id).unwrap();
    let mut shared: Vec<_> = own.lambdas.iter().map(|f| (f, own)).collect();
    let tests = ws.tests(id).unwrap();
    let line_lambdas = &tests.owner.lambdas[tests.first_line_lambda..];
    let first = tests.parts().next().unwrap();
    shared.extend(tests.parts().chain(line_lambdas).map(|f| (f, first)));
    assert!(shared.len() >= 101, "{} forms", shared.len());
    for (form, with) in shared {
        assert!(
            std::sync::Arc::ptr_eq(&form.text, &with.text),
            "{}",
            form.name
        );
    }
}
