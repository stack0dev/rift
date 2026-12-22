//! The differential fuzz: generated programs over integers, lists, bytes, and text,
//! with `if`, `while`, `for`, `match`, and calls with `requires` and `ensures`. The
//! engine decides the sites of each function; each function then runs on generated
//! inputs in the bytecode interpreter, and a run that stops at a proved site, or at a
//! place without a site, fails the test with the program and the input.
//!
//! The generator writes the shapes real code has (a guard and then an index, a counting
//! loop, a range, a slice, a search, a call whose `requires` the caller checked), and
//! makes each wrong by one now and then, so a program has sites that are proved, sites
//! that stop on some input, and sites the engine cannot decide. A program spawns no
//! task, each run has a step limit, and no loop grows a value faster than one element
//! per pass.
//!
//! The programs also use function values (a helper with a `requires` and a prelude
//! function, each bound to a name and called through it, and each passed to a prelude
//! function written in Rift), function values written in place, `spawn` with and
//! without a `wait`, and `random_below`. A function that spawns is called by no other
//! function, so a run has a handful of tasks at most. `sleep_ms` with any time is
//! there too; the host of the test answers it at once. The calls with a time limit are
//! not: `receive_within` and the `net_*_within` calls are answered by the host unless
//! the host is the live one, which would make real waits and use the network. Each run that made an effect is
//! run again as a replay of its trace with the recorded results changed: a result may
//! be any number, and a call that the live run refused has a result.
//!
//! The rule the runs are held to (`Program::judge`): a stop of an analysed kind starts
//! at a site that is not proved, and when it is raised inside the prelude, the call
//! that led there from the program's own code is a site that is not proved too. So a
//! program whose every site is proved does not stop with such an error at all.
//!
//! Since plan 097 the typed interpreter and machine code leave out the checks of proved
//! sites, so each run is made again in the `tir` and `typed` modes and must give what
//! the bytecode interpreter gave with every check: the result or the error with its
//! call stack, the step count, and the trace (`modes_agree`). It is made a third time
//! in a workspace that audits proofs, in the three modes, where a stop at a proved site
//! ends the run with a report. The replays of edited traces are held to the same.
//! `removed_fuzz.rs` has a second generator, aimed at the shapes of that plan.
//!
//! The short form runs in `cargo test`. The long form:
//!   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::fuzz -- --nocapture

use super::*;
use crate::host::{Host, ReplayHost, Trace, TraceArg, TraceEntry};
use crate::items::{Bytes, Items};
use crate::tasks::TaskId;

/// How many steps one run of a generated function may take.
const STEPS: u64 = 5_000;

pub(super) struct Rng(pub u64);

impl Rng {
    pub(super) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub(super) fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// True `percent` times in a hundred.
    pub(super) fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// The parameters every generated function has.
pub(super) const PARAMS: &str = "xs: List<I64>, b: Bytes, t: Text, n: I64, m: I64";
const LEN: &str = "list_length<I64>(xs)";

struct Gen {
    rng: Rng,
    out: String,
    /// Integer names in scope, and those of them that are `var`.
    ints: Vec<String>,
    vars: Vec<String>,
    /// How many names were made, so that no two are the same.
    names: usize,
    loops: usize,
    /// The helper functions made so far, by their kind.
    helpers: Vec<(String, usize)>,
    /// The general functions made so far that spawn no task: another function may
    /// call these.
    functions: Vec<String>,
    /// Every general function made so far.
    made: Vec<String>,
    /// The function being written has a `spawn`.
    spawns: bool,
    /// Write only shapes whose every site the engine proves: each index, range,
    /// division, and call behind the test it needs, nothing wrong by one. One program
    /// in five is written so; such a program must not stop with an analysed error.
    careful: bool,
}

impl Gen {
    fn name(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    fn line(&mut self, text: &str) {
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// 0 most of the time, else 1 or -1: the place where a shape is made wrong by one.
    fn off(&mut self) -> i64 {
        if self.careful {
            return 0;
        }
        match self.rng.below(8) {
            0 => 1,
            1 => -1,
            _ => 0,
        }
    }

    fn plus(e: &str, d: i64) -> String {
        match d {
            0 => e.to_string(),
            d if d > 0 => format!("{e} + {d}"),
            d => format!("{e} - {}", -d),
        }
    }

    fn int_name(&mut self) -> String {
        let i = self.rng.below(self.ints.len());
        self.ints[i].clone()
    }

    fn atom(&mut self) -> String {
        match self.rng.below(10) {
            0..=4 => self.int_name(),
            5..=7 => (self.rng.below(14) as i64 - 3).to_string(),
            8 => self
                .rng
                .pick(&[
                    "9223372036854775807",
                    "(-9223372036854775807 - 1)",
                    "1000000007",
                    "4294967296",
                    "(-1)",
                    "255",
                ])
                .to_string(),
            _ => self
                .rng
                .pick(&[LEN, "bytes_length(b)", "text_length(t)"])
                .to_string(),
        }
    }

    fn int(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.atom();
        }
        if self.careful {
            return match self.rng.below(4) {
                0 => self.atom(),
                1 => format!("({} % 1000)", self.atom()),
                2 => format!("int_min({}, {})", self.atom(), self.atom()),
                _ => format!("({} & 255)", self.atom()),
            };
        }
        let d = depth - 1;
        match self.rng.below(30) {
            0..=4 | 22..=25 => self.atom(),
            26..=29 => format!(
                "({} % {})",
                self.int(d),
                self.rng.pick(&["1000", "7", "256"])
            ),
            5 => format!("({} + {})", self.int(d), self.int(d)),
            6 => format!("({} - {})", self.int(d), self.int(d)),
            7 => format!("({} * {})", self.int(d), self.int(d)),
            8 => format!("({} / {})", self.int(d), self.int(d)),
            9 => format!("({} % {})", self.int(d), self.int(d)),
            10 => format!("(-{})", self.atom()),
            11 => format!("int_min({}, {})", self.int(d), self.int(d)),
            12 => format!("int_max({}, {})", self.int(d), self.int(d)),
            13 => format!("int_abs({})", self.int(d)),
            14 if self.rng.chance(40) => format!("xs[{}]", self.index()),
            15 if self.rng.chance(40) => format!("int_of_u8(b[{}])", self.index()),
            14 | 15 => format!("({} - {})", self.atom(), self.atom()),
            16 => format!(
                "({} & {})",
                self.int(d),
                self.rng.pick(&["255", "7", "1023"])
            ),
            17 => format!(
                "({} >> {})",
                self.int(d),
                self.rng.pick(&["1", "3", "63", "n"])
            ),
            18 => format!("({} << {})", self.int(d), self.rng.pick(&["1", "2", "m"])),
            19 => format!(
                "(if {} {{ {} }} else {{ {} }})",
                self.cond(d),
                self.int(d),
                self.int(d)
            ),
            20 => format!(
                "({} % {})",
                self.int(d),
                self.rng.pick(&["1000", "7", "256"])
            ),
            _ => self.call(d),
        }
    }

    /// An index: a name, a name moved by one, or a small number.
    fn index(&mut self) -> String {
        match self.rng.below(6) {
            0 => self.rng.below(4).to_string(),
            1 => format!("{} + 1", self.int_name()),
            2 => format!("{} - 1", self.int_name()),
            _ => self.int_name(),
        }
    }

    fn cond(&mut self, depth: usize) -> String {
        let d = depth.saturating_sub(1);
        match self.rng.below(if depth == 0 { 6 } else { 11 }) {
            0..=5 => {
                let op = self.rng.pick(&["<", "<=", ">", ">=", "==", "!="]);
                format!("{} {op} {}", self.int(d), self.int(d))
            }
            6 => format!("({} && {})", self.cond(d), self.cond(d)),
            7 => format!("({} || {})", self.cond(d), self.cond(d)),
            8 => format!("!({})", self.cond(d)),
            9 => format!("list_contains<I64>(xs, {})", self.int(d)),
            _ => self
                .rng
                .pick(&[
                    "bytes_starts_with(b, b\"GET\")",
                    "text_contains(t, \"ab\")",
                    "bytes_ends_with(b, b\"\\r\\n\")",
                ])
                .to_string(),
        }
    }

    /// A call of a function made before: a helper with a `requires`, or a general
    /// function.
    fn call(&mut self, depth: usize) -> String {
        if !self.functions.is_empty() && self.rng.chance(30) {
            let i = self.rng.below(self.functions.len());
            let f = self.functions[i].clone();
            return format!("{f}(xs, b, t, {}, {})", self.int(depth), self.int(depth));
        }
        if self.helpers.is_empty() {
            return self.atom();
        }
        let i = self.rng.below(self.helpers.len());
        let (h, kind) = self.helpers[i].clone();
        match kind {
            0 => format!("{h}(xs, {})", self.index()),
            1 => format!("{h}({}, xs)", self.int(depth)),
            2 => format!("{h}({}, {})", self.int(depth), self.int(depth)),
            4 => format!("{h}({})", self.index()),
            _ => format!("{h}(b, {})", self.index()),
        }
    }

    /// A helper of kind 4: one number in, a `requires` on it.
    fn small(&mut self) -> Option<String> {
        let all: Vec<String> = self
            .helpers
            .iter()
            .filter(|h| h.1 == 4)
            .map(|h| h.0.clone())
            .collect();
        if all.is_empty() {
            return None;
        }
        Some(all[self.rng.below(all.len())].clone())
    }

    /// A function value written in place, from `I64` to `I64`. It reads no `var`.
    fn lambda(&mut self) -> String {
        let body = if self.careful {
            self.rng.pick(&[
                "x % 7 + n % 5",
                "100 / (int_abs(x % 9) + 1)",
                "[1, 2, 3][int_abs(x % 3)]",
            ])
        } else {
            self.rng.pick(&[
                "x % 7 + n % 5",
                "100 / (x + 1)",
                "100 / (int_abs(x % 9) + 1)",
                "x + 1",
                "int_min(x, 50) * 2",
                "[1, 2, 3][x]",
                "[1, 2, 3][int_abs(x % 3)]",
            ])
        };
        format!("fn(x: I64) -> I64 {{ return {body} }}")
    }

    /// Adds a number to `acc`, which every function returns.
    fn sink(&mut self, e: &str) {
        if !self.careful && self.rng.chance(8) {
            self.line(&format!("acc = acc + {e}"));
        } else {
            self.line(&format!(
                "acc = int_min(int_max(acc, -1000000), 1000000) + ({e}) % 1000"
            ));
        }
    }

    fn block(&mut self, depth: usize, most: usize) {
        let (ints, vars) = (self.ints.len(), self.vars.len());
        for _ in 0..1 + self.rng.below(most) {
            self.stmt(depth);
        }
        self.ints.truncate(ints);
        self.vars.truncate(vars);
    }

    fn stmt(&mut self, depth: usize) {
        let d = depth.saturating_sub(1);
        let mut choice = if depth == 0 {
            self.rng.below(9)
        } else {
            self.rng.below(32)
        };
        // The shapes a careful program leaves out: a division by a name that may be
        // -1, a product, a call without the test its `requires` asks for, and a
        // function that stops on some arguments used as a value (always an open site).
        if self.careful && matches!(choice, 6 | 7 | 8 | 23) {
            choice = 3;
        }
        match choice {
            0 => {
                let v = self.name("c");
                let e = self.int(2);
                self.line(&format!("const {v} = {e}"));
                self.ints.push(v);
            }
            1 => {
                let v = self.name("v");
                let e = self.int(1);
                self.line(&format!("var {v} = {e}"));
                self.ints.push(v.clone());
                self.vars.push(v);
            }
            2 if !self.vars.is_empty() => {
                let i = self.rng.below(self.vars.len());
                let v = self.vars[i].clone();
                let e = self.int(2);
                self.line(&format!("{v} = {e}"));
            }
            3 => {
                let e = self.int(2);
                self.sink(&e);
            }
            // A guard and then an index.
            4 | 5 => {
                let v = self.int_name();
                let (lo, hi, at) = (self.off(), self.off(), self.off());
                let low = if lo == 0 {
                    "0".to_string()
                } else {
                    lo.to_string()
                };
                let end = Gen::plus(LEN, hi);
                let cmp = if self.careful {
                    "<"
                } else {
                    self.rng.pick(&["<", "<", "<", "<="])
                };
                self.line(&format!("if {v} >= {low} && {v} {cmp} {end} {{"));
                let e = format!("xs[{}]", Gen::plus(&v, at));
                self.sink(&e);
                self.line("}");
            }
            // A division behind a test of the divisor.
            6 => {
                let v = self.int_name();
                let test = self.rng.pick(&["!= 0", "> 0", "< 0", ">= 0", "> 1"]);
                let op = self.rng.pick(&["/", "%"]);
                let e = self.int(1);
                self.line(&format!("if {v} {test} {{"));
                self.sink(&format!("({e} {op} {v})"));
                self.line("}");
            }
            // A product of two clamped numbers.
            7 => {
                let c = self.name("c");
                let e = self.int(1);
                let bound = self
                    .rng
                    .pick(&["1000", "3000000000", "4000000000", "100000"]);
                self.line(&format!(
                    "const {c} = int_min(int_max({e}, -{bound}), {bound})"
                ));
                self.ints.push(c.clone());
                self.sink(&format!("({c} * {c})"));
            }
            8 => {
                let e = self.call(1);
                self.sink(&e);
            }
            9 => {
                let c = self.cond(2);
                self.line(&format!("if {c} {{"));
                self.block(d, 3);
                if self.rng.chance(50) {
                    self.line("} else {");
                    self.block(d, 3);
                }
                self.line("}");
            }
            // A counting loop over the list.
            10 | 11 => {
                let i = self.name("i");
                let (from, to, at) = (self.off(), self.off(), self.off());
                let step = self.rng.pick(&["1", "1", "1", "2"]);
                let start = if from < 0 {
                    "(-1)".to_string()
                } else {
                    from.to_string()
                };
                self.line(&format!("var {i} = {start}"));
                self.line(&format!("while {i} < {} {{", Gen::plus(LEN, to)));
                self.ints.push(i.clone());
                let e = format!("xs[{}]", Gen::plus(&i, at));
                self.sink(&e);
                self.loops += 1;
                if self.rng.chance(40) {
                    self.block(d, 2);
                }
                self.loops -= 1;
                self.line(&format!("{i} = {i} + {step}"));
                self.line("}");
            }
            // A loop over a range.
            12 | 13 => {
                let i = self.name("i");
                let (from, to, at) = (self.off(), self.off(), self.off());
                // Both ends are bounded, so no range is longer than the inputs or 42.
                let start = match self.rng.below(4) {
                    _ if self.careful => "0".to_string(),
                    0 => format!("int_max({}, -2)", self.int_name()),
                    _ if from < 0 => "(-1)".to_string(),
                    _ => from.to_string(),
                };
                let end = match self.rng.below(4) {
                    0 if !self.careful => format!("int_min({}, 40)", self.int_name()),
                    1 => Gen::plus("bytes_length(b)", to),
                    _ => Gen::plus(LEN, to),
                };
                let of_bytes = end.starts_with("bytes_length");
                self.line(&format!("for {i} in list_range({start}, {end}) {{"));
                let (ints, vars) = (self.ints.len(), self.vars.len());
                self.ints.push(i.clone());
                let at = Gen::plus(&i, at);
                let e = if of_bytes {
                    format!("int_of_u8(b[{at}])")
                } else {
                    format!("xs[{at}]")
                };
                self.sink(&e);
                self.loops += 1;
                if self.rng.chance(40) {
                    self.block(d, 2);
                }
                self.loops -= 1;
                self.ints.truncate(ints);
                self.vars.truncate(vars);
                self.line("}");
            }
            // A slice behind a test of its bounds.
            14 => {
                let (a, z) = (self.int_name(), self.int_name());
                let (lo, mid, hi) = (self.off(), self.off(), self.off());
                let s = self.name("s");
                let low = if lo == 0 {
                    "0".to_string()
                } else {
                    lo.to_string()
                };
                let (what, len) = match self.rng.below(3) {
                    0 => ("list_slice<I64>(xs", LEN),
                    1 => ("bytes_slice(b", "bytes_length(b)"),
                    _ => ("text_slice(t", "text_length(t)"),
                };
                self.line(&format!(
                    "if {a} >= {low} && {a} <= {} && {z} <= {} {{",
                    Gen::plus(&z, mid),
                    Gen::plus(len, hi)
                ));
                self.line(&format!("const {s} = {what}, {a}, {z})"));
                let length = match what {
                    "list_slice<I64>(xs" => format!("list_length<I64>({s})"),
                    "bytes_slice(b" => format!("bytes_length({s})"),
                    _ => format!("text_length({s})"),
                };
                self.sink(&length);
                if what.starts_with("list") && self.rng.chance(50) {
                    self.line(&format!("if {z} > {a} {{"));
                    let at = if self.careful {
                        "0"
                    } else {
                        self.rng.pick(&["0", "0", "1"])
                    };
                    self.sink(&format!("{s}[{at}]"));
                    self.line("}");
                }
                self.line("}");
            }
            // A search in the bytes and a read at what it found.
            15 => {
                let start = match self.rng.below(3) {
                    0 => "0".to_string(),
                    1 if !self.careful => self.int_name(),
                    _ => format!("int_max(0, int_min({}, bytes_length(b)))", self.int_name()),
                };
                let at = self.off();
                let f = self
                    .rng
                    .pick(&["bytes_find(b, b\"\\r\\n\"", "bytes_find_byte(b, b'a'"]);
                let i = self.name("k");
                self.line(&format!("match {f}, {start}) {{"));
                self.line(&format!("Some({i}) => {{"));
                self.sink(&format!("int_of_u8(b[{}])", Gen::plus(&i, at)));
                self.line("}");
                self.line("None => {");
                self.sink("1");
                self.line("}");
                self.line("}");
            }
            // A match on a number.
            16 => {
                let e = self.int(1);
                self.line(&format!("match {e} {{"));
                for arm in ["0", "1", "-1", "_"] {
                    self.line(&format!("{arm} => {{"));
                    self.block(d, 2);
                    self.line("}");
                }
                self.line("}");
            }
            // A list that grows by one element per pass.
            17 => {
                let l = self.name("l");
                let i = self.name("i");
                let at = self.off();
                self.line(&format!("var {l}: List<I64> = []"));
                let count = self.int_name();
                self.line(&format!(
                    "for {i} in list_range(0, int_min({count}, 30)) {{"
                ));
                self.line(&format!("{l} = list_push<I64>({l}, {i})"));
                self.line("}");
                let v = self.int_name();
                self.line(&format!(
                    "if {v} >= 0 && {v} < {} {{",
                    Gen::plus(&format!("list_length<I64>({l})"), at)
                ));
                self.sink(&format!("{l}[{v}]"));
                self.line("}");
                // Half the time the list is then updated twice at every index, with
                // `list_set` or `list_update`, as numbers or as a list of texts made from
                // it, and half of those times another name takes the list between the two
                // updates of one pass, so the update after it copies the list and the
                // name keeps it as it was (plan 102: machine code keeps what it tested
                // of a list from one instruction to the next through a loop, and a list
                // that gets a second holder must be tested again).
                if self.rng.chance(50) {
                    let shared = self.rng.chance(50);
                    let texts = self.rng.chance(50);
                    let update = self.rng.chance(50);
                    let pass = self.rng.below(3);
                    let (kept, j) = (self.name("kept"), self.name("j"));
                    let (list, ty, one) = if texts {
                        let ts = self.name("ts");
                        self.line(&format!("var {ts}: List<Text> = []"));
                        self.line(&format!("for {j} in {l} {{"));
                        self.line(&format!("{ts} = list_push<Text>({ts}, text_of_int({j}))"));
                        self.line("}");
                        (ts, "Text", "\"!\"")
                    } else {
                        (l.clone(), "I64", "1")
                    };
                    self.line(&format!("var {kept}: List<{ty}> = []"));
                    let k = self.name("k");
                    let change = if update {
                        format!(
                            "{list} = list_update<{ty}>({list}, {k}, fn(v: {ty}) -> {ty} {{ return v + {one} }})"
                        )
                    } else {
                        format!("{list} = list_set<{ty}>({list}, {k}, {list}[{k}] + {one})")
                    };
                    self.line(&format!(
                        "for {k} in list_range(0, list_length<{ty}>({list})) {{"
                    ));
                    self.line(&change);
                    if shared {
                        self.line(&format!("if {k} == {pass} {{"));
                        self.line(&format!("{kept} = {list}"));
                        self.line("}");
                    }
                    self.line(&change);
                    self.line("}");
                    // The first element of each list goes to the result, so a write
                    // that reached the other holder shows.
                    let first = |name: &str| match texts {
                        true => format!("text_length({name}[0])"),
                        false => format!("{name}[0]"),
                    };
                    for name in [&kept, &list] {
                        self.line(&format!("if list_length<{ty}>({name}) > 0 {{"));
                        self.sink(&first(name));
                        self.line("}");
                    }
                }
            }
            18 if self.loops > 0 => {
                let c = self.cond(1);
                let how = self.rng.pick(&["break", "continue"]);
                self.line(&format!("if {c} {{"));
                self.line(how);
                self.line("}");
            }
            // A helper's result used as a bound.
            19 if self.helpers.iter().any(|h| h.1 == 1) => {
                let h = self
                    .helpers
                    .iter()
                    .find(|h| h.1 == 1)
                    .map(|h| h.0.clone())
                    .unwrap_or_default();
                let k = self.name("k");
                let e = self.int(1);
                self.line(&format!("const {k} = {h}({e}, xs)"));
                self.ints.push(k.clone());
                if self.rng.chance(50) {
                    self.sink(&format!("list_length<I64>(list_slice<I64>(xs, 0, {k}))"));
                } else {
                    self.line(&format!("if {k} < {LEN} {{"));
                    self.sink(&format!("xs[{k}]"));
                    self.line("}");
                }
            }
            // A call of a helper behind the test its `requires` asks for.
            20 if !self.helpers.is_empty() => {
                let i = self.rng.below(self.helpers.len());
                let (h, kind) = self.helpers[i].clone();
                let v = self.int_name();
                let d = self.off();
                match kind {
                    0 => {
                        self.line(&format!("if {v} >= 0 && {v} < {} {{", Gen::plus(LEN, d)));
                        self.sink(&format!("{h}(xs, {v})"));
                    }
                    2 => {
                        self.line(&format!("if {v} > {d} {{"));
                        self.sink(&format!("{h}(acc, {v})"));
                    }
                    3 => {
                        self.line(&format!(
                            "if {v} >= 0 && {v} <= {} {{",
                            Gen::plus("bytes_length(b)", d)
                        ));
                        self.sink(&format!("{h}(b, {v})"));
                    }
                    4 => {
                        self.line(&format!("if {v} >= 0 && {v} < {} {{", 3 + d));
                        self.sink(&format!("{h}({v})"));
                    }
                    _ => {
                        self.line("if true {");
                        self.sink(&format!("{h}({v}, xs)"));
                    }
                }
                self.line("}");
            }
            // A prelude function bound to a name and called through it.
            22 => {
                let g = self.name("g");
                let d = self.off();
                match self.rng.below(3) {
                    0 if !self.careful => {
                        let e = self.int(1);
                        self.line(&format!("const {g} = int_abs"));
                        self.sink(&format!("{g}({e})"));
                    }
                    0 | 1 => {
                        let (a, z) = (self.int_name(), self.int_name());
                        self.line(&format!("const {g} = text_slice"));
                        self.line(&format!(
                            "if {a} >= 0 && {a} <= {z} && {z} <= {} {{",
                            Gen::plus("text_length(t)", d)
                        ));
                        self.sink(&format!("text_length({g}(t, {a}, {z}))"));
                        self.line("}");
                    }
                    _ => {
                        let v = self.int_name();
                        self.line(&format!("const {g} = bytes_u16_le"));
                        self.line(&format!(
                            "if {v} >= 0 && {v} + 2 <= {} {{",
                            Gen::plus("bytes_length(b)", d)
                        ));
                        self.sink(&format!("{g}(b, {v})"));
                        self.line("}");
                    }
                }
            }
            // A helper with a `requires` bound to a name and called through it.
            23 => match self.small() {
                Some(h) => {
                    let g = self.name("g");
                    let v = self.int_name();
                    let d = self.off();
                    self.line(&format!("const {g} = {h}"));
                    self.line(&format!("if {v} >= 0 && {v} < {} {{", 3 + d));
                    self.sink(&format!("{g}({v})"));
                    self.line("}");
                }
                None => self.sink("1"),
            },
            // A function value passed to a prelude function written in Rift.
            24 | 25 => {
                let f = match (self.rng.below(4), self.small()) {
                    _ if self.careful => self.lambda(),
                    (0, Some(h)) => h,
                    (1, _) => "int_abs".to_string(),
                    _ => self.lambda(),
                };
                // `list_index_by` is an open site at every call (its row says why).
                match self.rng.below(if self.careful { 3 } else { 4 }) {
                    0 => self.sink(&format!(
                        "list_length<I64>(list_map<I64, I64>(xs, {f}))"
                    )),
                    1 => {
                        let l = self.name("l");
                        let at = self.off();
                        self.line(&format!("const {l} = list_map<I64, I64>(xs, {f})"));
                        self.line(&format!("if {LEN} > 0 {{"));
                        self.sink(&format!("{l}[{}]", Gen::plus(LEN, at - 1)));
                        self.line("}");
                    }
                    2 => self.sink(&format!(
                        "list_fold<I64, I64>(list_map<I64, I64>(xs, {f}), 0, fn(a: I64, x: I64) -> I64 {{ return int_min(a, 1000) + x % 10 }})"
                    )),
                    _ => {
                        let k = self.name("k");
                        let at = self.off();
                        self.line("match list_index_by<I64>(xs, fn(x: I64) -> Bool { return x > n }) {");
                        self.line(&format!("Some({k}) => {{"));
                        self.sink(&format!("xs[{}]", Gen::plus(&k, at)));
                        self.line("}");
                        self.line("None => {");
                        self.sink("1");
                        self.line("}");
                        self.line("}");
                    }
                }
            }
            // A task, waited for or not. Never in a loop, and a function that spawns is
            // called by no other, so a run has few tasks.
            26 | 27 if self.loops == 0 => match self.small() {
                Some(h) => {
                    let t = self.name("t");
                    let v = self.int_name();
                    let d = self.off();
                    self.spawns = true;
                    match if self.careful { 2 } else { self.rng.below(3) } {
                        0 => {
                            self.line(&format!("const {t} = spawn {h}({v})"));
                            self.sink(&format!("wait<I64>({t})"));
                        }
                        1 => {
                            // The task may stop; the function goes on and must not
                            // take the `requires` of the call for a fact.
                            self.line(&format!("const {t} = spawn {h}({v})"));
                            self.line(&format!("if {v} >= {d} {{"));
                            self.sink(&format!("[10, 20, 30][{v}]"));
                            self.line("}");
                        }
                        _ => {
                            self.line(&format!("if {v} >= 0 && {v} < {} {{", 3 + d));
                            self.line(&format!("const {t} = spawn {h}({v})"));
                            self.sink(&format!("wait<I64>({t})"));
                            self.line("}");
                        }
                    }
                }
                None => self.sink("1"),
            },
            // An effect: its argument is a site, and its result may be any number.
            28..=30 => {
                let v = self.int_name();
                let d = self.off();
                match if self.careful {
                    self.rng.below(2) * 2
                } else {
                    self.rng.below(4)
                } {
                    0 => {
                        self.line(&format!("if {v} > {d} {{"));
                        self.sink(&format!("random_below({v})"));
                        self.line("}");
                    }
                    1 => {
                        // After the call the limit was above 0: the division is safe.
                        self.sink(&format!("random_below({v})"));
                        self.sink(&format!("(100 / {v})"));
                    }
                    2 => {
                        let r = self.name("r");
                        self.line(&format!("const {r} = random_below(int_max({v}, 1))"));
                        self.ints.push(r.clone());
                        self.line(&format!("if {r} >= 0 && {r} < {} {{", Gen::plus(LEN, d)));
                        self.sink(&format!("xs[{r}]"));
                        self.line("}");
                    }
                    _ => self.sink("[10, 20, 30][random_below(3)]"),
                }
            }
            // A sleep of any length: the host of the test answers it at once, and no
            // value of `ms` stops a run.
            31 => {
                let v = self.int_name();
                self.line(&format!("sleep_ms({v})"));
            }
            _ => {
                let e = self.int(2);
                self.sink(&e);
            }
        }
    }

    /// A helper function with a `requires` or an `ensures`, now and then wrong by one.
    fn helper(&mut self, kind: usize) {
        let h = self.name("h");
        let d = self.off();
        match kind {
            0 => {
                self.line(&format!("function {h}(xs: List<I64>, i: I64) -> I64"));
                self.line("requires i >= 0");
                self.line(&format!("requires i < {LEN}"));
                self.line("{");
                self.line(&format!("return xs[{}]", Gen::plus("i", d)));
            }
            1 => {
                let e = self.off();
                self.line(&format!("function {h}(n: I64, xs: List<I64>) -> I64"));
                self.line("ensures result >= 0");
                self.line(&format!("ensures result <= {}", Gen::plus(LEN, e)));
                self.line("{");
                self.line(&format!(
                    "return int_min(int_max(n, {}), {LEN})",
                    if d < 0 {
                        "(-1)".to_string()
                    } else {
                        d.to_string()
                    }
                ));
            }
            2 => {
                let test = if d == 0 { "b > 0" } else { "b >= 0" };
                self.line(&format!("function {h}(a: I64, b: I64) -> I64"));
                self.line(&format!("requires {test}"));
                self.line("ensures result >= 0 && result < b");
                self.line("{");
                self.line("return int_abs(a % b)");
            }
            4 => {
                self.line(&format!("function {h}(i: I64) -> I64"));
                self.line("requires i >= 0");
                self.line("requires i < 3");
                self.line("{");
                self.line(&format!("return [10, 20, 30][{}]", Gen::plus("i", d)));
            }
            _ => {
                self.line(&format!("function {h}(b: Bytes, from: I64) -> I64"));
                self.line(&format!(
                    "requires from >= 0 && from <= {}",
                    Gen::plus("bytes_length(b)", d)
                ));
                self.line("ensures result >= -1 && result < bytes_length(b)");
                self.line("{");
                self.line("return match bytes_find_byte(b, b'a', from) {");
                self.line("Some(i) => i");
                self.line("None => -1");
                self.line("}");
            }
        }
        self.line("}");
        self.helpers.push((h, kind));
    }

    /// A general function over the five parameters.
    fn function(&mut self) {
        let f = self.name("f");
        self.line(&format!("function {f}({PARAMS}) -> I64"));
        self.line("effects { random, clock }");
        self.spawns = false;
        if self.rng.chance(35) {
            let r = self.rng.pick(&[
                "requires n >= 0",
                "requires n < list_length<I64>(xs)",
                "requires n >= 0 && n < list_length<I64>(xs)",
                "requires m != 0",
                "requires n <= m",
                "requires bytes_length(b) > 0",
            ]);
            self.line(r);
        }
        let clamp = self.rng.chance(60);
        if clamp && self.rng.chance(60) {
            let e = self.rng.pick(&[
                "ensures result >= -5",
                "ensures result <= 5000",
                "ensures result >= -4",
                "ensures result < 5000",
                "ensures result >= -5 && result <= 5000",
            ]);
            self.line(e);
        }
        self.line("{");
        self.line("var acc = 0");
        self.ints = vec!["n".into(), "m".into(), "acc".into()];
        self.vars = vec!["acc".into()];
        self.loops = 0;
        for _ in 0..2 + self.rng.below(5) {
            self.stmt(2);
        }
        if clamp {
            self.line("return int_min(int_max(acc, -5), 5000)");
        } else {
            self.line("return acc");
        }
        self.line("}");
        if !self.spawns {
            self.functions.push(f.clone());
        }
        self.made.push(f);
    }
}

/// One generated program.
fn program(seed: u64) -> (String, Vec<String>) {
    let mut g = Gen {
        rng: Rng(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) ^ 0x5eed),
        out: String::from("module t\n"),
        ints: Vec::new(),
        vars: Vec::new(),
        names: 0,
        loops: 0,
        helpers: Vec::new(),
        functions: Vec::new(),
        made: Vec::new(),
        spawns: false,
        careful: false,
    };
    g.careful = g.rng.chance(20);
    for kind in 0..5 {
        // The `ensures` of kind 2 needs a fact about a remainder that the engine does
        // not have.
        if g.rng.chance(70) && !(g.careful && kind == 2) {
            g.helper(kind);
        }
    }
    for _ in 0..3 {
        g.function();
    }
    let mut all: Vec<String> = g.made.clone();
    all.extend(g.helpers.iter().map(|h| h.0.clone()));
    // Exercise both the equality and the checks inside it. Change one
    // operator in some contracts, keeping the operands and types identical.
    if g.rng.chance(40) {
        let ops = ["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>"];
        let actual = g.rng.pick(&ops);
        let expected = if g.rng.chance(50) {
            actual
        } else {
            g.rng.pick(&ops)
        };
        let left = g.rng.pick(&["n", "(n + 1)", "(n ^ m)"]);
        let right = g.rng.pick(&["m", "(m - 1)", "n"]);
        let expression = format!("{left} {expected} {right}");
        g.line("function equation(n: I64, m: I64) -> I64");
        if g.rng.chance(50) {
            g.line(&format!("ensures result == {expression}"));
        } else {
            g.line(&format!("ensures {expression} == result"));
        }
        g.line(&format!("{{ return {left} {actual} {right} }}"));
        all.push("equation".into());
    }
    (g.out, all)
}

/// The inputs of one run of a general function.
fn inputs(rng: &mut Rng) -> Vec<Value> {
    let int = |rng: &mut Rng| -> i64 {
        match rng.below(12) {
            0 => i64::MAX,
            1 => i64::MIN,
            2 => 1 << 40,
            3 => -(1 << 33),
            _ => rng.below(12) as i64 - 3,
        }
    };
    let len = rng.below(7);
    let xs: Vec<i64> = (0..len).map(|_| int(rng)).collect();
    let bytes: &[u8] = [
        &b""[..],
        b"a",
        b"GET / HTTP/1.1\r\n\r\n",
        b"\r\n",
        b"xxa\r",
        b"abcabc\r\nabc",
    ][rng.below(6)];
    let text = ["", "a", "ab", "h\u{e9}llo ab", "abcdefgh"][rng.below(5)];
    vec![
        Value::List(Items::from_ints(&xs)),
        Value::Bytes(Bytes::from_slice(bytes)),
        Value::text(text),
        Value::Int(int(rng)),
        Value::Int(int(rng)),
    ]
}

/// The inputs of one run of a helper, by the helper's parameter types.
fn helper_inputs(p: &Program, id: SymbolId, rng: &mut Rng) -> Vec<Value> {
    let all = inputs(rng);
    let Some(crate::check::Iface::Function(sig)) = &p.ws.ifaces[id as usize] else {
        return Vec::new();
    };
    sig.params
        .iter()
        .map(|(_, t)| match t {
            crate::check::Ty::List(_) => all[0].clone(),
            crate::check::Ty::Bytes => all[1].clone(),
            crate::check::Ty::Text => all[2].clone(),
            _ => {
                if rng.chance(50) {
                    all[3].clone()
                } else {
                    all[4].clone()
                }
            }
        })
        .collect()
}

/// A host that answers `random_below` from a fixed sequence, as the live host does
/// (with its error for a limit of 0 or less), and keeps each call as a trace line.
struct Recording {
    rng: Rng,
    entries: Vec<TraceEntry>,
}

impl Host for Recording {
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        let result = match name {
            "random_below" => match args[0].as_int() {
                limit if limit <= 0 => Err(format!(
                    "`random_below` needs a limit above 0, but got {limit}"
                )),
                limit => Ok(Value::Int((self.rng.next() % limit as u64) as i64)),
            },
            "sleep_ms" => Ok(Value::Unit),
            other => Err(format!("the generated programs do not call `{other}`")),
        };
        self.entries.push(TraceEntry {
            task: task.clone(),
            effect: name.to_string(),
            args: args.iter().map(TraceArg::from).collect(),
            result: result.clone(),
            channel: None,
        });
        result
    }
}

/// The trace of a run with its results changed: a call the live run refused gets a
/// result, and a result becomes another number, in the range the live host gives or
/// far outside it.
fn edited(entries: &[TraceEntry], rng: &mut Rng) -> Trace {
    let entries = entries
        .iter()
        .map(|e| {
            if e.effect != "random_below" {
                return e.clone();
            }
            let limit = (e.args.first().and_then(TraceArg::value)).map_or(1, Value::as_int);
            let result = match (&e.result, rng.below(6)) {
                (Err(_), _) => 0,
                (Ok(v), 0) => v.as_int(),
                (Ok(_), 1) => 0,
                (Ok(_), 2) => limit.saturating_sub(1),
                (Ok(_), 3) => -1,
                (Ok(_), 4) => i64::MAX,
                (Ok(_), _) => limit,
            };
            TraceEntry {
                result: Ok(Value::Int(result)),
                ..e.clone()
            }
        })
        .collect();
    Trace {
        entry: String::new(),
        program: String::new(),
        entries,
        returned: None,
        waiting: false,
        stopped: None,
    }
}

fn limits() -> Limits {
    Limits {
        max_steps: Some(STEPS),
        native: Native::Off,
        tasks: 1,
    }
}

/// What a run gave, as far as the modes must agree on it.
#[derive(Debug, PartialEq)]
struct Seen {
    /// The value returned, or the error's message and call stack.
    result: Result<Value, (String, Vec<(SymbolId, Span)>)>,
    steps: u64,
    /// The effects of a live run, in order.
    entries: Vec<TraceEntry>,
}

impl Seen {
    fn of(result: &Result<Value, Trap>, steps: u64, entries: &[TraceEntry]) -> Seen {
        Seen {
            result: match result {
                Ok(v) => Ok(v.clone()),
                Err(t) => Err((t.message.clone(), t.frames.clone())),
            },
            steps,
            entries: entries.to_vec(),
        }
    }
}

/// How a run gets the results of its effects: from a `Recording` host with this seed,
/// or from these trace lines.
enum Play<'a> {
    Live(u64),
    Replay(&'a [TraceEntry]),
}

fn play(ws: &Workspace, id: SymbolId, args: &[Value], native: Native, how: &Play) -> Seen {
    let limits = Limits { native, ..limits() };
    match how {
        Play::Live(seed) => {
            let mut host = Recording {
                rng: Rng(*seed),
                entries: Vec::new(),
            };
            let (result, stats) = vm::run_with_stats(ws, id, args.to_vec(), &mut host, limits);
            Seen::of(&result, stats.steps, &host.entries)
        }
        Play::Replay(entries) => {
            let trace = Trace {
                entry: String::new(),
                program: String::new(),
                entries: entries.to_vec(),
                returned: None,
                waiting: false,
                stopped: None,
            };
            let mut host = ReplayHost::new(Vec::new(), trace);
            let (result, stats) = vm::run_with_stats(ws, id, args.to_vec(), &mut host, limits);
            Seen::of(&result, stats.steps, &[])
        }
    }
}

/// The rule of plan 097 for one run: `tir` and `typed`, which leave out the checks of
/// proved sites, give what `off` gave with every check (`off`), and so do the three
/// modes in the workspace of `audited`, which keeps every check and ends a run that
/// stops at a proved site with a panic. `Err` with the first difference or report.
fn modes_agree(
    p: &Program,
    audited: &Program,
    id: SymbolId,
    args: &[Value],
    how: &Play,
    off: &Seen,
) -> Result<(), String> {
    for native in [Native::Tir, Native::Typed] {
        let seen = play(&p.ws, id, args, native, how);
        if seen != *off {
            return Err(format!(
                "{native:?} without the proved checks differs from off:\n  off: {off:?}\n  {native:?}: {seen:?}"
            ));
        }
    }
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let run = || play(&audited.ws, id, args, native, how);
        let seen = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).map_err(|p| {
            let text = (p.downcast_ref::<String>().map(String::as_str))
                .or_else(|| p.downcast_ref::<&str>().copied())
                .unwrap_or("a panic that is not text");
            format!("the audited run in {native:?} ended with: {text}")
        })?;
        if seen != *off {
            return Err(format!(
                "the audited run in {native:?} differs from off:\n  off: {off:?}\n  audited: {seen:?}"
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Totals {
    programs: usize,
    pub(super) runs: usize,
    pub(super) stops: usize,
    /// Replays of a trace with changed results, and how many of them stopped.
    replays: usize,
    replay_stops: usize,
    /// Programs whose every site is proved, their runs, and the runs of those that
    /// stopped (each for a reason that is not of an analysed kind, or the test fails).
    clean: usize,
    clean_runs: usize,
    clean_stops: usize,
    by_kind: std::collections::BTreeMap<&'static str, Counts>,
    all: Counts,
    /// The runs, live and replayed, made again in the other modes and audited
    /// (`modes_agree`): five more runs each.
    compared: usize,
    /// The instructions of integer arithmetic and the shifts of the typed forms of the
    /// programs' functions, how many of them have a flag, and how many calls are
    /// proved (`flags`).
    pub(super) flaggable: usize,
    pub(super) flagged: usize,
    pub(super) proved_calls: usize,
}

/// How many instructions of integer arithmetic and shifts the typed form of `id` and
/// of its function values has, how many of them have a flag of plan 097, and how many
/// of its calls are proved: the printed form marks them.
fn flags(ws: &Workspace, id: SymbolId) -> (usize, usize, usize) {
    let form = ws.typed(id).map(|f| f.to_string()).unwrap_or_default();
    let op = |l: &str| l.split(" = ").nth(1).unwrap_or("").to_string();
    let stops = [
        "add.", "sub.", "mul.", "div.", "rem.", "neg.", "shl.", "shr.",
    ];
    let can = |l: &&str| stops.iter().any(|s| op(l).starts_with(s)) && !op(l).contains(".F64 ");
    let lines: Vec<&str> = form.lines().filter(can).collect();
    let flagged = lines.iter().filter(|l| l.contains(" proved")).count();
    let calls = (form.lines())
        .filter(|l| op(l).starts_with("call ") && l.contains(") proved"))
        .count();
    (lines.len(), flagged, calls)
}

/// Generates `count` programs from `first` with the generator of this file, and runs
/// each function of each on `runs` inputs (`fuzz_with`).
pub(super) fn fuzz(first: u64, count: u64, runs: usize) -> Result<Totals, String> {
    fuzz_with(program, first, count, runs)
}

/// Generates `count` programs from `first` with `program`, which gives the source and
/// the names of its functions (one whose name starts with `f` takes `PARAMS`), and runs
/// each function of each on `runs` inputs. `Err` with the program and the inputs at the
/// first stop that shows the engine wrong, and at the first run that the modes do not
/// agree on.
pub(super) fn fuzz_with(
    program: fn(u64) -> (String, Vec<String>),
    first: u64,
    count: u64,
    runs: usize,
) -> Result<Totals, String> {
    let mut totals = Totals::default();
    for seed in first..first + count {
        let (src, names) = program(seed);
        let p = Program::new(&src);
        let mut audited = Program::new(&src);
        audited.ws.audit_proofs();
        totals.programs += 1;
        let mut rng = Rng(seed ^ 0xfeed_f00d);
        let clean = names.iter().all(|name| {
            p.sites_of(name)
                .iter()
                .all(|s| s.verdict == Verdict::Proved)
        });
        totals.clean += usize::from(clean);
        for name in &names {
            let id = p.id(name);
            for site in p.sites(id) {
                totals.all.add(&site);
                totals
                    .by_kind
                    .entry(site.kind.name())
                    .or_default()
                    .add(&site);
            }
            let (flaggable, flagged, calls) = flags(&p.ws, id);
            totals.flaggable += flaggable;
            totals.flagged += flagged;
            totals.proved_calls += calls;
            for _ in 0..runs {
                let args = if name.starts_with('f') {
                    inputs(&mut rng)
                } else {
                    helper_inputs(&p, id, &mut rng)
                };
                totals.runs += 1;
                totals.clean_runs += usize::from(clean);
                let shown = format!("{args:?}");
                let host_seed = rng.next();
                let mut host = Recording {
                    rng: Rng(host_seed),
                    entries: Vec::new(),
                };
                let (result, stats) =
                    vm::run_with_stats(&p.ws, id, args.clone(), &mut host, limits());
                let off = Seen::of(&result, stats.steps, &host.entries);
                totals.compared += 1;
                modes_agree(&p, &audited, id, &args, &Play::Live(host_seed), &off).map_err(
                    |e| format!("seed {seed}, function {name}, inputs {shown}: {e}\n{src}"),
                )?;
                if let Err(trap) = result {
                    totals.stops += 1;
                    totals.clean_stops += usize::from(clean);
                    // With every site proved, a run stops only because the inputs
                    // the test gave fail the `requires` of the function it ran, or
                    // for an error of a kind that is not analysed (the step limit).
                    let own_requires =
                        kind_of(&trap.message) == Some(Kind::Requires) && trap.frames.len() == 1;
                    if clean && kind_of(&trap.message).is_some() && !own_requires {
                        return Err(format!(
                            "seed {seed}, function {name}, inputs {shown}: every site is proved, and the run stopped: {}\n{src}",
                            trap.message
                        ));
                    }
                    let judged = p.judge(&trap);
                    if judged != Judged::Fine {
                        return Err(format!(
                            "seed {seed}, function {name}, inputs {shown}: {judged:?}\n{src}"
                        ));
                    }
                }
                if host.entries.is_empty() {
                    continue;
                }
                totals.replays += 1;
                let trace = edited(&host.entries, &mut rng);
                let lines = format!("{:?}", trace.entries);
                let changed = trace.entries.clone();
                let mut replay = ReplayHost::new(Vec::new(), trace);
                let (result, stats) =
                    vm::run_with_stats(&p.ws, id, args.clone(), &mut replay, limits());
                let off = Seen::of(&result, stats.steps, &[]);
                totals.compared += 1;
                modes_agree(&p, &audited, id, &args, &Play::Replay(&changed), &off).map_err(
                    |e| {
                        format!(
                            "seed {seed}, function {name}, inputs {shown}, a replay of {lines}: {e}\n{src}"
                        )
                    },
                )?;
                if let Err(trap) = result {
                    totals.replay_stops += 1;
                    let own_requires =
                        kind_of(&trap.message) == Some(Kind::Requires) && trap.frames.len() == 1;
                    if clean && kind_of(&trap.message).is_some() && !own_requires {
                        return Err(format!(
                            "seed {seed}, function {name}, inputs {shown}, a replay of {lines}: every site is proved, and the run stopped: {}\n{src}",
                            trap.message
                        ));
                    }
                    let judged = p.judge(&trap);
                    if judged != Judged::Fine {
                        return Err(format!(
                            "seed {seed}, function {name}, inputs {shown}, a replay of {lines}: {judged:?}\n{src}"
                        ));
                    }
                }
            }
        }
    }
    Ok(totals)
}

pub(super) fn report(t: &Totals) {
    println!(
        "  {} runs made again in tir and typed without the proved checks, and audited in the three modes: 0 differences, 0 reports; {} of {} instructions of integer arithmetic have a flag ({:.1}%), and {} calls are proved",
        t.compared,
        t.flagged,
        t.flaggable,
        100.0 * t.flagged as f64 / t.flaggable.max(1) as f64,
        t.proved_calls
    );
    println!(
        "fuzz: {} programs, {} runs, {} stopped; {} sites, {} proved ({:.1}%), {} open, {} fail",
        t.programs,
        t.runs,
        t.stops,
        t.all.sites,
        t.all.proved,
        100.0 * t.all.proved as f64 / t.all.sites.max(1) as f64,
        t.all.open,
        t.all.fails
    );
    println!(
        "  {} replays of an edited trace, {} stopped; {} programs with every site proved, {} of their {} runs stopped",
        t.replays, t.replay_stops, t.clean, t.clean_stops, t.clean_runs
    );
    for (kind, c) in &t.by_kind {
        println!(
            "  {kind}: {} sites, {} proved, {} open, {} fail",
            c.sites, c.proved, c.open, c.fails
        );
    }
}

#[test]
fn no_generated_program_stops_at_a_proved_site() {
    let t = fuzz(1, 300, 10).unwrap_or_else(|e| panic!("{e}"));
    report(&t);
    // The programs must give the engine something to prove and the runs something to
    // stop at, or the test shows nothing.
    assert!(t.all.proved * 100 > t.all.sites * 30, "under 30% proved");
    assert!(t.stops * 20 > t.runs, "under 5% of the runs stopped");
    assert!(t.replays > 500, "{} replays", t.replays);
    assert!(t.clean >= 10, "{} programs with every site proved", t.clean);
    // The comparison of the modes shows nothing unless checks were left out.
    assert!(
        t.flagged * 5 > t.flaggable,
        "under 20% of the instructions have a flag"
    );
    assert!(t.proved_calls > 100, "{} proved calls", t.proved_calls);
}

/// The long form: `RIFT_STOPS_FUZZ` programs, from seed `RIFT_STOPS_FUZZ_FROM`.
#[test]
#[ignore = "the long form of the fuzz; set RIFT_STOPS_FUZZ to the number of programs"]
fn the_long_fuzz_finds_no_stop_at_a_proved_site() {
    let count = std::env::var("RIFT_STOPS_FUZZ")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let from = std::env::var("RIFT_STOPS_FUZZ_FROM")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000);
    let t = fuzz(from, count, 16).unwrap_or_else(|e| panic!("{e}"));
    report(&t);
    assert!(t.all.proved * 100 > t.all.sites * 30, "under 30% proved");
}
