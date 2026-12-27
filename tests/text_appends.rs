//! A text that is dropped after a `+` grows in its own allocation (`rt_append` in
//! `src/native/typed_rt.rs`, `rift_append` in `src/aot_c.rs`). These tests compare the
//! `off`, `tir`, and `typed` modes, at every step limit, on texts of each length around
//! the sizes at which an allocation grows, on texts that something else holds, and on
//! generated programs, and compiled programs with bytecode. They count live allocations,
//! and the bytes a loop of appends allocates.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::numbers::Rng;
use rift::store::Workspace;
use rift::vm::Native;
use std::process::Command;

fn build(src: &str) -> Workspace {
    let ws = common::build(&[("t.rift", src)]);
    let found: Vec<_> = common::diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{found:#?}\n{src}");
    ws
}

/// Runs `t.main` in the three modes with `max_steps`, checks that they agree and that
/// machine code leaves no allocation behind, and returns the outcome.
fn agree_at(ws: &Workspace, max_steps: Option<u64>, what: &str) -> Outcome {
    let entry = ws.lookup("t", "main").expect("the program has a main");
    let run = |mode| run_entry(ws, entry, Vec::new(), mode, max_steps).0;
    let off = run(Native::Off);
    for mode in [Native::Tir, Native::Typed] {
        assert_eq!(off, run(mode), "{mode:?} differs from off: {what}");
    }
    let before = counting::live();
    run(Native::Typed);
    assert_eq!(
        counting::live(),
        before,
        "limit {max_steps:?} leaks: {what}"
    );
    off
}

/// The outcome of `src`, which every mode has, also at each step limit it reaches.
fn agree(src: &str) -> Outcome {
    let ws = build(src);
    let out = agree_at(&ws, None, src);
    for limit in 1..=out.steps {
        agree_at(&ws, Some(limit), src);
    }
    out
}

/// The parts every program starts with: a function that borrows its text and returns it,
/// and a record.
const START: &str = "module t

type R = record { t: Text, n: I64 }

function show(t: Text) -> Text {
  return text_of_int(text_length(t)) + \":\" + t + \";\"
}

function same(t: Text) -> Text {
  return t
}
";

/// A function `name` that runs `body` for `i` from 0 with the texts `t` and `u`, `t` of
/// `len` characters at the start, a list `ts` and a map `m` of texts, and prints them and
/// what `kept` holds.
fn function(name: &str, len: u64, passes: u64, body: &str) -> String {
    format!(
        "
function {name}() -> Unit
effects {{ io }}
{{
  var t = \"{}\"
  var u = \"\"
  var kept: List<Text> = []
  var r = R {{ t: t + \"r\", n: 0 }}
  var ts = [t, \"b\", t + \"l\"]
  var m = map_set<Text, Text>(map_empty<Text, Text>(), \"a\", t)
  for i in list_range(0, {passes}) {{
    {body}
  }}
  print(show(t) + show(u) + show(r.t))
  for k in kept {{ print(show(k)) }}
  for k in ts {{ print(show(k)) }}
  for k in map_values<Text, Text>(m) {{ print(show(k)) }}
}}
",
        "q".repeat(len as usize)
    )
}

fn program(len: u64, passes: u64, body: &str) -> String {
    START.to_string() + &function("main", len, passes, body)
}

/// Ways to add to a text that is dropped next, or that something else holds.
/// The last one stops in its second pass.
const APPENDS: &[&str] = &[
    "t = t + \"x\"",
    "t = t + text_of_int(i)",
    "t = t + \"\"",
    "t = t + \"a\" + text_of_int(i) + \"b\"",
    "t = t + \"é\"\n    u = u + \"日本\" + t",
    "t = t + t",
    "t = same(t) + same(t)",
    "t = t + u\n    u = t + \"z\"",
    "kept = list_push<Text>(kept, t)\n    t = t + \"x\"",
    "const before = t\n    t = t + \"x\"\n    u = before + \"y\"",
    "const old = t\n    const f = fn(x: Text) -> Text { return old + x }\n    u = u + f(\"w\")\n    t = t + \"v\"",
    "r = R { ..r, t: r.t + \"n\" + text_of_int(i), n: r.n + 1 }",
    "const x = r.t + \"p\"\n    r = R { t: x + r.t, n: 1 }",
    "u = \"constant\"\n    u = u + t\n    t = u + \"c\"",
    "t = if i % 2 == 0 { t + \"e\" } else { \"o\" + t }",
    "t = t + text_slice(t, i, i + 2)",
    "if i == 1 { t = t + text_slice(\"abc\", 0, i + 3) }",
];

/// Ways to add to a text that a list, a map, or a record holds (`src/tir/moves.rs` moves
/// it out), also where something else holds the text or its holder, or reads the text
/// between. The last two stop in their third pass, before and after the text was read.
const HELD: &[&str] = &[
    "ts = list_set<Text>(ts, i % 2, ts[i % 2] + \"ab\")",
    "ts = list_set<Text>(ts, 0, ts[0] + t + text_of_int(i))",
    "ts = list_set<Text>(ts, 0, ts[0] + ts[0])",
    "ts = list_set<Text>(ts, 0, ts[0] + ts[1])\n    ts = list_set<Text>(ts, 1, ts[1] + ts[0])",
    "ts = list_set<Text>(ts, 0, ts[0] + text_of_int(text_length(ts[0])))",
    "ts = list_set<Text>(ts, 1, ts[0] + \"x\")",
    "ts = list_set<Text>(ts, i, \"x\" + ts[i])",
    "const before = ts\n    ts = list_set<Text>(ts, 0, ts[0] + \"x\")\n    kept = list_push<Text>(kept, before[0])",
    "kept = list_push<Text>(kept, ts[0])\n    ts = list_set<Text>(ts, 0, ts[0] + \"x\")",
    "const old = ts[2]\n    ts = list_set<Text>(ts, 2, ts[2] + \"x\")\n    u = old + u",
    "const longer = ts[1] + \"y\"\n    ts = list_set<Text>(ts, 1, longer)\n    u = longer",
    "m = map_set<Text, Text>(m, \"a\", map_get_or<Text, Text>(m, \"a\", \"\") + \"xy\")",
    "const k = text_of_int(i % 2)\n    m = map_set<Text, Text>(m, k, map_get_or<Text, Text>(m, k, t) + k)",
    "const was = map_get_or<Text, Text>(m, \"a\", \"\")\n    m = map_set<Text, Text>(m, \"a\", was + \"x\")\n    u = was",
    "match map_get<Text, Text>(m, \"a\") { Some(v) => { m = map_set<Text, Text>(m, \"a\", v + \"z\") } None => {} }",
    "const old = m\n    m = map_set<Text, Text>(m, \"a\", map_get_or<Text, Text>(m, \"a\", \"\") + \"xy\")\n    u = map_get_or<Text, Text>(old, \"a\", \"\")",
    "r = R { ..r, t: r.t + \"ab\" }",
    "const old = r\n    r = R { ..r, t: r.t + r.t }\n    u = old.t",
    "ts = list_set<Text>(ts, i + 1, ts[i + 1] + \"ab\")",
    "ts = list_set<Text>(ts, 0, ts[0] + text_slice(\"abc\", 0, i + 2))",
];

#[test]
fn each_append_to_a_text_in_a_holder_agrees_at_every_step_limit() {
    for len in [0, 600] {
        for body in HELD {
            agree(&program(len, 3, body));
        }
    }
}

#[test]
fn each_append_agrees_at_every_step_limit() {
    for len in [0, 3, 600] {
        for body in APPENDS {
            agree(&program(len, 3, body));
        }
    }
}

#[test]
fn an_append_agrees_at_every_length_where_an_allocation_grows() {
    // A text above 512 bytes with its header has room for a sixteenth to an eighth more.
    for len in (440..=600).step_by(7).chain(1000..1016).chain(2030..2040) {
        for body in [APPENDS[0], APPENDS[4], APPENDS[8], APPENDS[9]] {
            let src = program(len, 3, body);
            agree_at(&build(&src), None, &src);
        }
    }
    // Each length is reached one character at a time.
    let src = program(490, 2000, "t = t + \"x\"\n    u = show(t)");
    agree_at(&build(&src), None, &src);
}

#[test]
fn a_loop_of_appends_allocates_bytes_in_proportion_to_its_passes() {
    for body in [
        "t = t + \"x\"",
        "t = t + text_of_int(i % 10) + \"é\"",
        HELD[0],
        HELD[11],
        HELD[16],
    ] {
        common::assert_linear(body, 20_000, |n| {
            let ws = build(&program(0, n, body));
            let entry = ws.lookup("t", "main").unwrap();
            let run = || run_entry(&ws, entry, Vec::new(), Native::Typed, None).0;
            run();
            counting::allocated_by(run).1
        });
    }
}

#[test]
fn a_text_that_tasks_share_is_the_same_after_each_adds_to_it() {
    let src = format!(
        "{START}
function add(t: Text, k: I64) -> Text {{
  var mine = t
  for i in list_range(0, 200) {{
    mine = mine + text_of_int(k)
  }}
  return mine
}}

function main() -> Unit
effects {{ io }}
{{
  const t = \"{}\"
  var tasks: List<Task<Text>> = []
  for k in list_range(0, 8) {{
    tasks = list_push<Task<Text>>(tasks, spawn add(t, k))
  }}
  for task in tasks {{
    print(show(wait<Text>(task)))
  }}
  print(show(t))
}}
",
        "s".repeat(700)
    );
    let ws = build(&src);
    let one = agree_at(&ws, None, &src);
    let entry = ws.lookup("t", "main").unwrap();
    for mode in [Native::Off, Native::Tir, Native::Typed] {
        for threads in [2, 8] {
            let run = || run_entry_tasks(&ws, entry, Vec::new(), mode, None, threads).0;
            let many = common::bounded("tasks that add to one text", run);
            assert_parallel_agrees(&one, &many, &format!("{mode:?} on {threads} threads"));
        }
    }
}

/// A program of random appends to three texts that hold each other's values at times.
fn generated(name: &str, rng: &mut Rng) -> String {
    let mut body = String::new();
    for _ in 0..4 + rng.below(6) {
        let names = [
            "t",
            "u",
            "r.t",
            "ts[0]",
            "ts[i % 3]",
            "ts[2]",
            "map_get_or<Text, Text>(m, \"a\", u)",
        ];
        let read = |rng: &mut Rng| match rng.below(7) {
            0 => "\"é\"".to_string(),
            1 => "text_of_int(i)".to_string(),
            2 => format!("same({})", rng.pick(&names)),
            3 => format!("\"{}\"", "k".repeat(rng.below(90) as usize)),
            _ => rng.pick(&names).to_string(),
        };
        let mut sum = read(rng);
        for _ in 0..1 + rng.below(3) {
            sum = format!("{sum} + {}", read(rng));
        }
        // Texts may double, so each is cut before it is stored.
        let value = format!("cut({sum})");
        body.push_str(&match rng.below(8) {
            5 | 6 => {
                let at = rng.pick(&["0", "i % 3", "2"]).to_string();
                let first = if rng.below(4) == 0 { "u".into() } else { format!("ts[{at}]") };
                format!("ts = list_set<Text>(ts, {at}, {first} + {sum})\n    ts = list_set<Text>(ts, {at}, cut(ts[{at}]))\n    ")
            }
            7 => format!("m = map_set<Text, Text>(m, \"a\", cut(map_get_or<Text, Text>(m, \"a\", t) + {sum}))\n    "),
            0 | 1 => format!("t = {value}\n    "),
            2 => format!("u = {value}\n    "),
            3 => format!("r = R {{ ..r, t: {value} }}\n    "),
            _ => format!("kept = list_push<Text>(kept, {})\n    ", rng.pick(&names)),
        });
    }
    function(name, rng.below(1200), 4, &body)
}

const CUT: &str = "
function cut(t: Text) -> Text {
  return if text_length(t) > 1500 { text_slice(t, 0, 520) } else { t }
}
";

#[test]
fn generated_appends_agree() {
    let mut rng = Rng(7);
    for _ in 0..400 {
        let src = format!("{START}{CUT}{}", generated("main", &mut rng));
        agree_at(&build(&src), None, &src);
    }
}

/// Runs the functions compiled, one after another, and in bytecode, and compares what they
/// print.
fn compiled_agrees(functions: &[(String, String)]) {
    let mut src = format!("{START}{CUT}\nfunction main() -> Unit\neffects {{ io }}\n{{\n");
    for (name, _) in functions {
        src.push_str(&format!("  {name}()\n"));
    }
    src.push_str("}\n");
    for (_, text) in functions {
        src.push_str(text);
    }
    let dir = common::TestDir::with_files("text-appends", &[("t.rift", &src)]);
    let (file, exe) = (dir.join("t.rift"), dir.join("t"));
    let run = |command: &mut Command| {
        let out = common::bounded("a run", || command.output().unwrap());
        let errors = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "{command:?}: {}\n{errors}\n{}\n{src}",
            out.status,
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let rift = env!("CARGO_BIN_EXE_rift");
    run((Command::new(rift).args(["build", "--aot-c"]).arg(&file))
        .arg("-o")
        .arg(&exe));
    let off = run(Command::new(rift)
        .env("RIFT_NATIVE", "off")
        .arg("run")
        .arg(&file));
    assert!(run(&mut Command::new(&exe)) == off, "{src}");
}

#[test]
fn compiled_appends_match_bytecode() {
    let mut functions = Vec::new();
    for (n, body) in APPENDS[..APPENDS.len() - 1].iter().enumerate() {
        for len in [5, 497, 1009] {
            let name = format!("append_{n}_{len}");
            let text = function(&name, len, 4, body);
            functions.push((name, text));
        }
    }
    for (n, body) in HELD[..HELD.len() - 2].iter().enumerate() {
        for len in [5, 497] {
            let name = format!("held_{n}_{len}");
            let text = function(&name, len, 3, body);
            functions.push((name, text));
        }
    }
    // Each length from 0 on is reached one character at a time.
    let grow = "t = t + \"x\"\n    if i % 16 == 0 { kept = list_push<Text>(kept, t) }";
    functions.push(("grow".into(), function("grow", 0, 1200, grow)));
    compiled_agrees(&functions);
}

#[test]
fn compiled_generated_appends_match_bytecode() {
    let mut rng = Rng(11);
    let functions: Vec<_> = (0..200)
        .map(|n| format!("case_{n}"))
        .map(|name| (name.clone(), generated(&name, &mut rng)))
        .collect();
    compiled_agrees(&functions);
}
