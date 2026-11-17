//! A second generator for the differential fuzz (`fuzz.rs`), aimed at the shapes where
//! a check that plan 097 leaves out is one step from being needed:
//!
//! - a loop whose counter reaches the end of its range exactly: up to the largest
//!   `I64`, `I32`, or `U8`, down to the smallest `I64`, in steps of 1 to 3, with `<`,
//!   `<=`, or `!=`, from a start that lands on the end or one past it;
//! - `requires` chains across three functions (`h1` calls `h2` calls `h3`), each with
//!   offsets that make the inner call proved, or open by one;
//! - function values written at `list_update`, whose bodies are lowered in place of the
//!   call, and at `list_map`, which have forms of their own, each with captured names,
//!   one of them a list a `requires` reads;
//! - the same function called from a site that is proved and from one that is not.
//!
//! The programs run through the driver of `fuzz.rs` (`fuzz_with`): every function on
//! generated inputs in the bytecode interpreter, judged against the engine's sites, and
//! again in `tir` and `typed` without the proved checks and in a workspace that audits
//! proofs.
//!
//! The long form:
//!   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::removed_fuzz::the_long -- --ignored --nocapture

use super::fuzz::{PARAMS, Rng, fuzz_with, report};

const LEN: &str = "list_length<I64>(xs)";

struct Gen {
    rng: Rng,
    out: String,
    names: usize,
    /// The offsets of the `requires` lines of `h1`: `i >= d`, `i < len - e`, `k > f`.
    h1: (usize, usize, i64),
}

impl Gen {
    fn line(&mut self, text: &str) {
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn name(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.rng.below(of.len())]
    }

    /// `h3`, `h2`, and `h1`: each calls the one before with an index moved by a
    /// constant, under a `requires` that allows the move or misses it by one.
    fn helpers(&mut self) {
        self.line("function h3(xs: List<I64>, i: I64) -> I64");
        self.line("requires i >= 0");
        self.line(&format!("requires i < {LEN}"));
        if self.rng.chance(60) {
            // The remainder is between -999 and 999: proved, or wrong by one.
            let bound = self.pick(&[1000, 1000, 999]);
            self.line(&format!("ensures result > -1000 && result < {bound}"));
        }
        self.line("{\nreturn xs[i] % 1000\n}");
        let (a, b, c) = (self.rng.below(2), self.rng.below(3), self.rng.below(3));
        self.line("function h2(xs: List<I64>, i: I64) -> I64");
        self.line(&format!("requires i >= {a} && i + {b} < {LEN}"));
        self.line(&format!("{{\nreturn h3(xs, i + {c}) + 1\n}}"));
        let (d, e, g) = (self.rng.below(3), self.rng.below(3), self.rng.below(3));
        let f = self.rng.below(3) as i64 - 1;
        self.h1 = (d, e, f);
        self.line("function h1(xs: List<I64>, i: I64, k: I64) -> I64");
        self.line(&format!("requires i >= {d}"));
        self.line(&format!("requires i < {LEN} - {e}"));
        self.line(&format!("requires k > {f}"));
        if self.rng.chance(60) {
            let bound = self.pick(&[1000, 1001, 999]);
            self.line(&format!("ensures result <= {bound}"));
        }
        self.line(&format!("{{\nreturn h2(xs, i - {g}) / k\n}}"));
    }

    /// A loop whose counter reaches the end of its range exactly, or passes it by one
    /// step.
    fn end_loop(&mut self) {
        let step = self.rng.below(3) as i64 + 1;
        let count = self.rng.below(5) as i64 + 1;
        // `<=` at the end of a type's range always overflows; most loops stop before.
        let cmp = self.pick(&["<", "<", "<", "<", "!=", "!=", "<="]);
        // A start that is not on the path to the end, now and then.
        let off = if self.rng.chance(10) { 1 } else { 0 };
        let i = self.name("i");
        let add = "acc = (acc + x % 7) % 1000";
        match self.rng.below(5) {
            0 => {
                let end = i64::MAX;
                let start = end - step * count - off;
                self.line(&format!("var {i} = {start}"));
                self.line(&format!("while {i} {cmp} {end} {{"));
                self.line(&add.replace('x', &i));
                self.line(&format!("{i} = {i} + {step}\n}}"));
            }
            1 => {
                let end = i64::MIN;
                let start = end + step * count + off;
                let cmp = self.pick(&[">", ">", ">", ">", "!=", "!=", ">="]);
                self.line(&format!("var {i} = {start}"));
                self.line(&format!("while {i} {cmp} {end} {{"));
                self.line(&add.replace('x', &i));
                self.line(&format!("{i} = {i} - {step}\n}}"));
            }
            2 => {
                let end = i64::from(i32::MAX);
                let start = end - step * count - off;
                self.line(&format!("var {i} = i32_wrap({start})"));
                self.line(&format!("while {i} {cmp} i32_wrap({end}) {{"));
                self.line(&add.replace('x', &format!("int_of_i32({i})")));
                self.line(&format!("{i} = {i} + i32_wrap({step})\n}}"));
            }
            3 => {
                let end = 255;
                let start = end - step * count - off;
                self.line(&format!("var {i} = u8_wrap({start})"));
                self.line(&format!("while {i} {cmp} u8_wrap({end}) {{"));
                self.line(&add.replace('x', &format!("int_of_u8({i})")));
                self.line(&format!("{i} = {i} + u8_wrap({step})\n}}"));
            }
            _ => {
                // To the length of the list, with an index on the way.
                let d = self.pick(&[0, 0, 0, -1, 1]);
                self.line(&format!("var {i} = 0"));
                self.line(&format!("while {i} {cmp} {LEN} + {d} {{"));
                self.line(&format!("acc = (acc + xs[{i}] % 7) % 1000"));
                self.line(&format!("{i} = {i} + {step}\n}}"));
            }
        }
    }

    /// A `for` over a range next to the list's indexes, with a read, or a call of one
    /// of the chain.
    fn range_loop(&mut self) {
        let lo = self.pick(&[0, 0, 0, 0, 1, -1]);
        let d = self.pick(&[0, 0, 0, -1, -1, 1]);
        let j = self.name("j");
        self.line(&format!("for {j} in list_range({lo}, {LEN} + {d}) {{"));
        let read = match self.rng.below(4) {
            0 => format!("xs[{j}] % 100"),
            1 => format!("h3(xs, {j})"),
            2 => format!("h2(xs, {j})"),
            _ => format!("h1(xs, {j}, {})", self.pick(&["1", "2", "2", "m"])),
        };
        self.line(&format!("acc = (acc + {read}) % 1000\n}}"));
    }

    /// `h1` from a site that its guard proves, or misses by one, and from one with no
    /// guard.
    fn two_sites(&mut self) {
        let (d, e, f) = self.h1;
        let near = |rng: &mut Rng, x: i64| x + if rng.chance(25) { -1 } else { 0 };
        let (d, e, f) = (
            near(&mut self.rng, d as i64),
            near(&mut self.rng, e as i64),
            near(&mut self.rng, f),
        );
        self.line(&format!("if n >= {d} && n < {LEN} - {e} && m > {f} {{"));
        self.line("acc = (acc + h1(xs, n, m) % 100) % 1000\n}");
        // The second site lacks one of the three conditions, or all of them.
        let guard = match self.rng.below(4) {
            0 => format!("n < {LEN} - {e} && m > {f}"),
            1 => format!("n >= {d} && m > {f}"),
            2 => format!("n >= {d} && n < {LEN} - {e}"),
            _ => format!("n {} m", self.pick(&["<", "<=", "!=", ">"])),
        };
        self.line(&format!("if {guard} {{"));
        self.line("acc = (acc + h1(xs, n, m) % 100) % 1000\n}");
    }

    /// Function values with captured names: one written at `list_update`, whose body
    /// is lowered in place of the call, and one given to `list_map`.
    fn captures(&mut self) {
        let k = self.pick(&[10, 1000, 4_000_000_000i64]);
        let c = self.name("c");
        let ys = self.name("ys");
        let at = self.rng.below(3);
        let need = at + self.rng.below(2);
        self.line(&format!("const {c} = n % {k}"));
        self.line(&format!("var {ys} = xs"));
        self.line(&format!("if list_length<I64>({ys}) > {need} {{"));
        let mul = self.pick(&[3, 1_000_000, 4_000_000_000i64]);
        let body = match self.rng.below(4) {
            0 => format!("v % 1000 + {c} * {mul}"),
            1 => format!("v % 1000 + {c} + m"),
            2 => format!("h3(xs, {at}) + v % 10 + {c}"),
            _ => format!("h3(xs, {}) + {c}", at + 1),
        };
        self.line(&format!(
            "{ys} = list_update<I64>({ys}, {at}, fn(v: I64) -> I64 {{ return {body} }})\n}}"
        ));
        let y = self.name("y");
        let mapped = format!(
            "list_map<I64, I64>({ys}, fn({y}: I64) -> I64 {{ return {y} % 100 + {c} % 100 }})"
        );
        self.line(&format!(
            "acc = (acc + list_fold<I64, I64>({mapped}, 0, fn(a: I64, x: I64) -> I64 {{ return (a + x) % 1000 }})) % 1000"
        ));
    }

    fn function(&mut self, name: &str) {
        self.line(&format!("function {name}({PARAMS}) -> I64 {{"));
        self.line("var acc = 0");
        for _ in 0..2 + self.rng.below(2) {
            match self.rng.below(4) {
                0 => self.end_loop(),
                1 => self.range_loop(),
                2 => self.two_sites(),
                _ => self.captures(),
            }
        }
        self.line("return acc\n}");
    }
}

/// One generated program: its source and the names of its functions.
fn program(seed: u64) -> (String, Vec<String>) {
    let mut g = Gen {
        rng: Rng(seed.wrapping_mul(0x9e6c_63d0_676a_9a99) ^ 0x097),
        out: String::from("module t\n"),
        names: 0,
        h1: (0, 0, 0),
    };
    g.helpers();
    let mut names = Vec::new();
    for k in 0..3 {
        let name = format!("f{k}");
        g.function(&name);
        names.push(name);
    }
    names.extend(["h1", "h2", "h3"].map(String::from));
    (g.out, names)
}

#[test]
fn no_program_of_the_shapes_of_plan_097_differs_between_the_modes() {
    let t = fuzz_with(program, 1, 200, 10).unwrap_or_else(|e| panic!("{e}"));
    report(&t);
    // Each shape must be in the programs, with flags to leave out and runs that stop.
    let all: String = (1..=200).map(|seed| program(seed).0).collect();
    for shape in [
        "while i",
        "list_range(",
        "list_update<I64>(",
        "h1(xs, n, m)",
    ] {
        assert!(all.contains(shape), "no program has `{shape}`");
    }
    assert!(
        t.flagged * 4 > t.flaggable,
        "under 25% of the instructions have a flag"
    );
    assert!(t.flagged < t.flaggable, "every instruction has a flag");
    assert!(t.proved_calls > 100, "{} proved calls", t.proved_calls);
    assert!(t.stops * 20 > t.runs, "under 5% of the runs stopped");
    assert!(t.stops < t.runs, "every run stopped");
}

/// The long form: `RIFT_STOPS_FUZZ` programs, from seed `RIFT_STOPS_FUZZ_FROM`.
#[test]
#[ignore = "the long form of the fuzz; set RIFT_STOPS_FUZZ to the number of programs"]
fn the_long_fuzz_of_the_shapes_of_plan_097_finds_no_difference() {
    let count = std::env::var("RIFT_STOPS_FUZZ")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let from = std::env::var("RIFT_STOPS_FUZZ_FROM")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000);
    let t = fuzz_with(program, from, count, 16).unwrap_or_else(|e| panic!("{e}"));
    report(&t);
}
