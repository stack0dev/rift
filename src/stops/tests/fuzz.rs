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
//! The short form runs in `cargo test`. The long form:
//!   RIFT_STOPS_FUZZ=20000 cargo test --release --lib stops::tests::fuzz -- --nocapture

use super::*;
use crate::items::{Bytes, Items};

/// How many steps one run of a generated function may take.
const STEPS: u64 = 5_000;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// True `percent` times in a hundred.
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

/// The parameters every generated function has.
const PARAMS: &str = "xs: List<I64>, b: Bytes, t: Text, n: I64, m: I64";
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
    /// The general functions made so far.
    functions: Vec<String>,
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
            _ => format!("{h}(b, {})", self.index()),
        }
    }

    /// Adds a number to `acc`, which every function returns.
    fn sink(&mut self, e: &str) {
        if self.rng.chance(8) {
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
        let choice = if depth == 0 {
            self.rng.below(9)
        } else {
            self.rng.below(22)
        };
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
                let cmp = self.rng.pick(&["<", "<", "<", "<="]);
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
                    0 => format!("int_max({}, -2)", self.int_name()),
                    _ if from < 0 => "(-1)".to_string(),
                    _ => from.to_string(),
                };
                let end = match self.rng.below(4) {
                    0 => format!("int_min({}, 40)", self.int_name()),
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
                    let at = self.rng.pick(&["0", "0", "1"]);
                    self.sink(&format!("{s}[{at}]"));
                    self.line("}");
                }
                self.line("}");
            }
            // A search in the bytes and a read at what it found.
            15 => {
                let start = match self.rng.below(3) {
                    0 => "0".to_string(),
                    1 => self.int_name(),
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
                    _ => {
                        self.line("if true {");
                        self.sink(&format!("{h}({v}, xs)"));
                    }
                }
                self.line("}");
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
        self.functions.push(f);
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
    };
    for kind in 0..4 {
        if g.rng.chance(70) {
            g.helper(kind);
        }
    }
    for _ in 0..3 {
        g.function();
    }
    let mut all: Vec<String> = g.functions.clone();
    all.extend(g.helpers.iter().map(|h| h.0.clone()));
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

#[derive(Default)]
pub(super) struct Totals {
    programs: usize,
    runs: usize,
    stops: usize,
    by_kind: std::collections::BTreeMap<&'static str, Counts>,
    all: Counts,
}

/// Generates `count` programs from `first`, runs each function of each on `runs`
/// inputs. `Err` with the program and the inputs at the first stop that shows the engine
/// wrong.
pub(super) fn fuzz(first: u64, count: u64, runs: usize) -> Result<Totals, String> {
    let mut totals = Totals::default();
    for seed in first..first + count {
        let (src, names) = program(seed);
        let p = Program::new(&src);
        totals.programs += 1;
        let mut rng = Rng(seed ^ 0xfeed_f00d);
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
            for _ in 0..runs {
                let args = if name.starts_with('f') {
                    inputs(&mut rng)
                } else {
                    helper_inputs(&p, id, &mut rng)
                };
                totals.runs += 1;
                let shown = format!("{args:?}");
                match p.run(id, args, STEPS) {
                    Ok(_) => {}
                    Err(trap) => {
                        totals.stops += 1;
                        let judged = p.judge(&trap);
                        if judged != Judged::Fine {
                            return Err(format!(
                                "seed {seed}, function {name}, inputs {shown}: {judged:?}\n{src}"
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(totals)
}

fn report(t: &Totals) {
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
