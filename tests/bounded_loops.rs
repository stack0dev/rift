//! Loops that a compiled program runs in a copy without the checks that one test
//! before the loop settles (`src/aot_c/opt/bounded.rs`). Each result and each stop
//! must be that of the bytecode interpreter.
mod common;

use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Output};

const RIFT: &str = env!("CARGO_BIN_EXE_rift");

fn output(cmd: &mut Command) -> Output {
    common::bounded("a command of the loop tests", || cmd.output().unwrap())
}

fn succeed(cmd: &mut Command) {
    let out = output(cmd);
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{cmd:?}: {errors}");
}

fn has_cc() -> bool {
    Command::new("cc")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Writes the C of a program and compiles it with the sanitizer for signed
/// overflow, which reports arithmetic whose check the copy left out by mistake.
fn compile(dir: &Path, source: &str) -> String {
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

/// Runs the cases of a program from the first to the last. A case that stops ends
/// its process, and the next process starts after it. Returns the number of stops.
fn agree(dir: &Path, source: &str, cases: usize) -> usize {
    let mut first = 0;
    let mut stops = 0;
    while first < cases {
        let bytecode = output(
            Command::new(RIFT)
                .env("RIFT_NATIVE", "off")
                .args(["run", "t.rift", "--", &first.to_string()])
                .current_dir(dir),
        );
        let compiled = output(
            Command::new(dir.join("t"))
                .arg(first.to_string())
                .env("ASAN_OPTIONS", "detect_leaks=0"),
        );
        let expected = String::from_utf8(bytecode.stdout).unwrap();
        let errors = String::from_utf8_lossy(&compiled.stderr);
        // The reports of the sanitizers.
        assert!(
            !errors.contains(": runtime error: ") && !errors.contains("Sanitizer"),
            "from case {first}: {errors}\n{source}"
        );
        assert_eq!(
            String::from_utf8(compiled.stdout).unwrap(),
            expected,
            "from case {first}: {errors}\n{source}"
        );
        assert_eq!(
            compiled.status.success(),
            bytecode.status.success(),
            "from case {first}: {errors}\n{source}"
        );
        if bytecode.status.success() {
            return stops;
        }
        let reason = String::from_utf8_lossy(&bytecode.stderr);
        // Compiled programs have one text for every index error.
        let same = [
            ("integer overflow", "integer overflow"),
            ("division by zero", "division by zero"),
            ("is outside the", "index out of range"),
        ]
        .iter()
        .any(|(one, other)| reason.contains(one) && errors.contains(other));
        assert!(same, "from case {first}: {reason}\nand {errors}\n{source}");
        let last = expected
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix("case "))
            .expect("a case prints its number first");
        first = last.parse::<usize>().unwrap() + 1;
        stops += 1;
    }
    stops
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

const NUMBERS: [&str; 14] = [
    "0",
    "1",
    "2",
    "3",
    "7",
    "31",
    "255",
    "1000",
    "1000003",
    "2147483648",
    "4611686018427387904",
    "(-1)",
    "(-7)",
    "(-1000003)",
];

/// Numbers around the limits that the test before a loop uses.
const EDGES: [i64; 16] = [
    0,
    1,
    -1,
    5,
    1_000_002,
    (1 << 31) - 1,
    1 << 31,
    (1 << 31) + 1,
    -(1 << 31) - 1,
    1 << 61,
    (1 << 61) + 1,
    -(1 << 61) - 1,
    i64::MAX - 300,
    i64::MAX,
    i64::MIN + 300,
    i64::MIN,
];

fn expression(r: &mut Random, depth: usize) -> String {
    if depth == 0 || r.below(4) == 0 {
        return match r.below(12) {
            0..=2 => "a".into(),
            3 => "c".into(),
            4 => "i".into(),
            5 => "k".into(),
            6 | 7 => "xs[i]".into(),
            8 => r
                .pick(&["xs[i + 1]", "xs[i - 1]", "xs[i + 2]", "ys[i - 1]", "ys[i]"])
                .into(),
            9 => "int_of_u8(b[i])".into(),
            _ => r.pick(&NUMBERS).into(),
        };
    }
    let a = expression(r, depth - 1);
    let b = expression(r, depth - 1);
    match r.below(10) {
        0..=3 => format!("({a} + {b})"),
        4 => format!("({a} - {b})"),
        5 => format!("({a} * {b})"),
        6 => format!("({a} % {})", r.pick(&NUMBERS[2..])),
        7 => format!("({a} / {})", r.pick(&NUMBERS[1..])),
        8 => format!("({a} & {})", r.pick(&NUMBERS)),
        _ => format!("({a} >> {})", r.pick(&["1", "8", "33", "63"])),
    }
}

/// Mostly the shapes that keep a sum in range, so that the copy is used.
fn change(r: &mut Random) -> String {
    let to = r.pick(&["a", "a", "c"]);
    let value = match r.below(6) {
        0 => format!("{to} + int_of_u8(b[i])"),
        1 => format!("{to} + 1"),
        2 => format!("({to} * 31 + xs[i] % 1000) % 1000003"),
        3 => format!("{to} - (i & 15)"),
        _ => {
            let depth = 1 + r.below(2);
            expression(r, depth)
        }
    };
    format!("{to} = {value}")
}

/// Sets an element of one of the lists that the function owns.
fn set(r: &mut Random) -> String {
    let at = r.pick(&[
        "i", "i", "i", "i", "i", "i", "i", "i - 1", "i - 1", "i + 1", "i % 3", "a",
    ]);
    // The element that a pass before set, an element that no pass set yet, and others.
    let from = r.pick(&[
        "i", "i - 1", "i - 1", "i - 2", "i - 3", "i - 5", "i + 1", "2",
    ]);
    match r.below(8) {
        0 => format!("ys = list_set(ys, {at}, i * 3 + 1)"),
        1 => format!("ys = list_set(ys, {at}, (ys[{from}] % 1000 + ys[i]) % 1000003)"),
        2 => format!("ys = list_set(ys, {at}, ys[{from}] % 100 + ys[i - 1] % 100)"),
        3 => format!("ys = list_set(ys, {at}, {})", expression(r, 1)),
        4 => format!("fs = list_set(fs, {at}, fs[{from}] * 0.5 + fs[i])"),
        5 => format!("fs = list_set(fs, {at}, fs[i] * 1.5 + 1.0)"),
        6 => format!("us = list_set(us, {at}, u8_wrap(int_of_u8(us[{from}]) + i + 200))"),
        _ => format!("ts = list_set(ts, {at}, ts[{from}] != (a % 2 == 0))"),
    }
}

/// Sets each element from elements that the passes before set, which the copy keeps
/// in locals.
fn follow(r: &mut Random) -> String {
    let at = r.pick(&["i", "i", "i - 1"]);
    let near = r.pick(&["i - 1", "i - 2"]);
    let far = r.pick(&["i - 2", "i - 3", "i - 1", "i", "i - 5"]);
    let set = match r.below(4) {
        0 => format!("ys = list_set(ys, {at}, (ys[{near}] % 1000 + ys[{far}] % 1000) % 1000003)"),
        1 => format!("fs = list_set(fs, {at}, fs[{near}] * 0.5 + fs[{far}])"),
        2 => format!(
            "us = list_set(us, {at}, u8_wrap(int_of_u8(us[{near}]) + int_of_u8(us[{far}]) + 9))"
        ),
        _ => format!("ts = list_set(ts, {at}, ts[{near}] == ts[{far}])"),
    };
    let after = r.pick(&[
        "",
        "",
        "    if a > 40 {\n      break\n    }\n",
        "    if i % 3 == 0 {\n      c = i\n    }\n",
    ]);
    // A list that only some passes set is not copied before the loop.
    let set = match r.below(3) {
        0 => format!("    if i % 4 != 3 {{\n      {set}\n    }}\n"),
        _ => format!("    {set}\n"),
    };
    format!("{set}    a = i\n{after}")
}

fn statements(r: &mut Random) -> String {
    let mut body = String::new();
    for _ in 0..1 + r.below(3) {
        let test = format!(
            "{} {} {}",
            expression(r, 1),
            r.pick(&["<", ">", "==", "!="]),
            expression(r, 0)
        );
        let (x, y) = (change(r), change(r));
        let (x, y) = match r.below(6) {
            0 | 1 => (set(r), y),
            2 => (x, set(r)),
            _ => (x, y),
        };
        let _ = match r.below(6) {
            0 => writeln!(body, "    if {test} {{\n      {x}\n    }}"),
            1 => writeln!(
                body,
                "    if {test} {{\n      {x}\n    }} else {{\n      {y}\n    }}"
            ),
            2 if r.below(3) == 0 => writeln!(body, "    if {test} {{\n      break\n    }}"),
            _ => writeln!(body, "    {x}"),
        };
    }
    body
}

fn function(r: &mut Random, name: usize) -> String {
    let start = r.pick(&["s", "s", "0", "1"]);
    let other = r.pick(&["t", "0", "7"]);
    let bound = r.pick(&[
        "list_length<I64>(xs)",
        "list_length<I64>(ys)",
        "list_length<F64>(fs)",
        "bytes_length(b)",
        "n",
        "n",
        "12",
    ]);
    let less = r.pick(&["<", "<", "<", "<="]);
    let (body, first, step) = if r.below(3) == 0 {
        (
            follow(r),
            r.pick(&["3", "5", "5", "j"]),
            r.pick(&["1", "1", "2"]),
        )
    } else {
        (
            statements(r),
            r.pick(&["0", "0", "1", "2", "3", "3", "3", "j"]),
            r.pick(&["1", "1", "1", "2", "3"]),
        )
    };
    // A list with one owner is set in place. A list that another name, or the caller,
    // holds is copied, and the other holder must see no change.
    let ys = r.pick(&["xs", "list_push(xs, 77)", "list_push(xs, 77)"]);
    let held = r.pick(&["xs", "xs", "ys"]);
    let fs = r.pick(&["floats", "list_push(floats, 0.25)"]);
    format!(
        "function f{name}(xs: List<I64>, b: Bytes, s: I64, t: I64, n: I64, k: I64, j: I64, floats: List<F64>) -> List<Text> {{\n  \
         var ys = {ys}\n  var fs = {fs}\n  \
         var us: List<U8> = [1, 2, 3, 4, 5, 6, 7, 8, 9, 250, 251, 252]\n  \
         var ts = [true, false, false, true, true, true, false, false, true, false, true, true]\n  \
         const held = {held}\n  \
         var a = {start}\n  var c = {other}\n  var i = {first}\n  while i {less} {bound} {{\n{body}    i = i + {step}\n  }}\n  \
         var out = numbers([a, c, i, s, t, n, k, j], [])\n  \
         out = numbers(held, numbers(ys, numbers(xs, out)))\n  \
         for x in us {{\n    out = list_push(out, text_of_int(int_of_u8(x)))\n  }}\n  \
         for x in ts {{\n    out = list_push(out, if x {{ \"yes\" }} else {{ \"no\" }})\n  }}\n  \
         for x in fs {{\n    out = list_push(out, text_of_f64(x))\n  }}\n  \
         for x in floats {{\n    out = list_push(out, text_of_f64(x))\n  }}\n  \
         return out\n}}\n\n"
    )
}

/// A program of `functions` loops, each run on `inputs` inputs, and its number of cases.
fn program(seed: u64, functions: usize, inputs: usize) -> (String, usize) {
    let mut r = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut text = String::from(
        "module t\n\nfunction numbers(items: List<I64>, before: List<Text>) -> List<Text> {\n  \
         var out = before\n  for x in items {\n    out = list_push(out, text_of_int(x))\n  }\n  \
         return out\n}\n\n",
    );
    for i in 0..functions {
        text.push_str(&function(&mut r, i));
    }
    let edge = |n: i64| match n {
        i64::MIN => "(-9223372036854775807 - 1)".to_string(),
        _ => format!("({n})"),
    };
    let mut columns = [const { String::new() }; 6];
    for _ in 0..inputs {
        let mut extreme = |calm: usize| {
            if r.below(3) < 2 {
                r.below(calm) as i64
            } else {
                EDGES[r.below(EDGES.len())]
            }
        };
        let (s, t, k) = (extreme(100), extreme(2_000_000), extreme(9));
        let row = [
            edge(s),
            edge(t),
            edge([-1, 0, 1, 5, 11, 12, 13, 14][r.below(8)]),
            edge(k),
            edge([0, 0, 1, 3, 20, -1][r.below(6)]),
            r.below(3).to_string(),
        ];
        for (column, value) in columns.iter_mut().zip(row) {
            let _ = write!(column, "{value}, ");
        }
    }
    text.push_str("function pick(f: I64, xs: List<I64>, b: Bytes, s: I64, t: I64, n: I64, k: I64, j: I64, floats: List<F64>) -> List<Text> {\n");
    for i in 0..functions {
        let _ = writeln!(
            text,
            "  if f == {i} {{\n    return f{i}(xs, b, s, t, n, k, j, floats)\n  }}"
        );
    }
    text.push_str("  return []\n}\n\nfunction main() -> Unit effects { env, io } {\n");
    for (name, column) in ["s", "t", "n", "k", "j", "l"].iter().zip(&columns) {
        let _ = writeln!(
            text,
            "  const {name}s: List<I64> = [{}]",
            column.trim_end_matches(", ")
        );
    }
    let _ = write!(
        text,
        "  const lists: List<List<I64>> = [
    [3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8],
    [100, -100, 65536, -1, 0, 255, 7, 7, 1000003, -5, 12, 13],
    [9223372036854775807, 1, -9223372036854775807, 4611686018427387904, 2, 3, 0, -1, 9, 9, 9, 9],
  ]
  const floats = [0.5, 1.5, -2.25, 100000000000000000000000000000000.0, 3.0, 0.1, 7.0, -0.0, 9.5, 10.0, 11.0, 12.75]
  var b = bytes_empty()
  for i in list_range(0, 13) {{
    b = bytes_push(b, u8_wrap(i * 97 + 200))
  }}
  var i = match int_of_text(program_args()[0]) {{
    Some(n) => n
    None => 0
  }}
  while i < {cases} {{
    print(\"case \" + text_of_int(i))
    const at = i % {inputs}
    const out = pick(i / {inputs}, lists[ls[at]], b, ss[at], ts[at], ns[at], ks[at], js[at], floats)
    for x in out {{
      print(x)
    }}
    i = i + 1
  }}
}}
",
        cases = functions * inputs,
    );
    (text, functions * inputs)
}

fn fuzz(seeds: std::ops::Range<u64>) {
    let (mut copies, mut sets, mut stops, mut cases) = (0, 0, 0, 0);
    for seed in seeds {
        let dir = common::TestDir::new("bounded_loops");
        let (source, n) = program(seed, 24, 12);
        let c = compile(&dir, &source);
        copies += c.matches("_bounded; } }").count();
        sets += c.lines().filter(|l| l.contains("_1 = 0;")).count();
        stops += agree(&dir, &source, n);
        cases += n;
    }
    println!("{copies} copies, {sets} with set elements in locals, {cases} cases, {stops} stops");
    assert!(sets > 0, "no loop kept the elements it set in locals");
    assert!(
        copies * 48 > cases,
        "few loops got a copy: {copies} in {cases} cases"
    );
    assert!(stops > 0 && stops < cases);
}

#[test]
fn generated_loops_give_the_results_and_the_stops_of_bytecode() {
    if has_cc() {
        fuzz(1..3);
    }
}

/// `RIFT_LOOP_FUZZ=100 RIFT_LOOP_FUZZ_FROM=1` runs that many more programs.
#[test]
#[ignore = "runs for minutes"]
fn many_generated_loops_give_the_results_and_the_stops_of_bytecode() {
    let read =
        |name: &str, or: u64| std::env::var(name).map_or(or, |v| v.parse().expect("a number"));
    let from = read("RIFT_LOOP_FUZZ_FROM", 1000);
    fuzz(from..from + read("RIFT_LOOP_FUZZ", 40));
}
