//! The table of the prelude (`facts.rs`) against the interpreter. For each row, the
//! function is called with every combination of a few small arguments:
//!
//! - a call that stops must stop at a site that is not proved;
//! - a call that returns must return what the row says. The test reads the result the
//!   interpreter gave and writes a function that reads past the end of a list exactly
//!   when the call gives that result again. If the row says the result cannot be that,
//!   the engine takes the read for code that is never reached, proves it, and the run
//!   stops there.
//!
//! Then each row is made wrong in each way `facts::mutants` lists, and the same calls
//! must show it.

use std::collections::HashMap;

use super::*;
use crate::check::{Iface, IntKind, Ty, subst};
use crate::stops::facts::{self, Check, Row};

/// Rows this test cannot call, each with the reason.
const NOT_CALLED: &[(&str, &str)] = &[
    (
        "net_read",
        "it needs a connection; `edges.rs` checks its site without a run",
    ),
    (
        "net_read_within",
        "it needs a connection; the replay test below runs its check",
    ),
    (
        "udp_recv",
        "it needs a UDP socket; the replay test below runs its check",
    ),
    (
        "udp_recv_within",
        "it needs a UDP socket; the replay test below runs its check",
    ),
];

/// The arguments tried for a parameter of type `t`, as source.
fn candidates(t: &Ty, ints: &[i64]) -> Vec<String> {
    let list = |items: &[&str]| items.iter().map(|s| s.to_string()).collect();
    match t {
        Ty::Int(IntKind::I64) => ints.iter().map(|i| i.to_string()).collect(),
        Ty::Int(IntKind::U8) => list(&["b'a'", "b'z'", "255"]),
        Ty::Int(IntKind::I32) => list(&["-1", "7", "-2147483648", "2147483647"]),
        Ty::Int(IntKind::U32) => list(&["0", "7", "4294967295"]),
        Ty::Int(IntKind::U64) => list(&["0", "7", "9223372036854775808", "18446744073709551615"]),
        Ty::F64 => list(&["1.5", "-2.0"]),
        Ty::Bool => list(&["true", "false"]),
        Ty::Text => list(&[
            "\"\"",
            "\"a\"",
            "\"abc\"",
            "\"\u{e9} b\"",
            "\" 12 \"",
            "\"\\0\u{10ffff}\"",
        ]),
        Ty::Bytes => list(&[
            "b\"\"",
            "b\"a\"",
            "b\"abca\"",
            "b\"%41 \"",
            "b\"\\xff\\xff\\x00\\x00\"",
            "b\"0123456789\"",
        ]),
        Ty::List(e) => match &**e {
            Ty::Int(IntKind::I64) => list(&["[]", "[5]", "[5, 6, 7]", "[7, 5, 5, 9]"]),
            Ty::Int(IntKind::U8) => list(&["[]", "[b'a', b'b']"]),
            Ty::Text => list(&["[]", "[\"a\", \"bc\"]"]),
            _ => Vec::new(),
        },
        Ty::Map(..) => list(&[
            "map_empty<I64, I64>()",
            "map_set<I64, I64>(map_empty<I64, I64>(), 1, 2)",
            "map_set<I64, I64>(map_set<I64, I64>(map_empty<I64, I64>(), 1, 2), 3, 4)",
        ]),
        Ty::Fn(f) => match (f.params.len(), f.params.first(), &f.ret) {
            (1, _, Ty::Bool) => list(&[
                "fn(x: I64) -> Bool { return x > 5 }",
                "fn(x: I64) -> Bool { return x > 0 }",
            ]),
            (1, Some(Ty::F64), Ty::F64) => list(&["fn(x: F64) -> F64 { return x + 1.0 }"]),
            (1, _, Ty::List(_)) => list(&["fn(x: I64) -> List<I64> { return [x] }"]),
            (2, _, Ty::Bool) => list(&["fn(a: I64, b: I64) -> Bool { return a < b }"]),
            (2, Some(Ty::F64), Ty::F64) => list(&["fn(a: F64, b: F64) -> F64 { return a + b }"]),
            (2, _, _) => list(&["fn(a: I64, b: I64) -> I64 { return int_max(a, b) }"]),
            _ => list(&["fn(x: I64) -> I64 { return x + 1 }"]),
        },
        Ty::Named(..) => list(&[
            "array_zeros([0])",
            "array_of_list([1.0, 2.0])",
            "array_zeros([2, 3])",
        ]),
        _ => Vec::new(),
    }
}

/// The integers tried for an `I64` parameter of a row: small ones, and the ends of
/// each range the row checks, with the numbers next to them.
fn ints_of(row: &Row) -> Vec<i64> {
    let mut ints = vec![i64::MIN, -1, 0, 1, 2, 3, 4, 5, 9, 10, i64::MAX];
    for c in &row.checks {
        if let Check::Within { lo, hi, .. } = *c {
            ints.extend([lo - 1, lo, lo + 1]);
            if hi < i64::MAX {
                ints.extend([hi - 1, hi, hi + 1]);
            }
        }
    }
    ints.sort_unstable();
    ints.dedup();
    ints
}

fn len_call(ws: &Workspace, t: &Ty, expr: &str) -> Option<String> {
    let src = |t: &Ty| ws.type_source(t, 0);
    Some(match t {
        Ty::List(e) => format!("list_length<{}>({expr})", src(e)),
        Ty::Bytes => format!("bytes_length({expr})"),
        Ty::Text => format!("text_length({expr})"),
        Ty::Map(k, v) => format!("map_size<{}, {}>({expr})", src(k), src(v)),
        _ => return None,
    })
}

/// The length of a container value.
fn len_of(v: &Value) -> Option<usize> {
    Some(match v {
        Value::List(l) => l.len(),
        Value::Bytes(b) => b.len(),
        Value::Text(_) => v.as_text().chars().count(),
        Value::Map(m) => m.len(),
        _ => return None,
    })
}

/// An integer of type `t` as source.
fn int_text(v: &Value, t: &Ty) -> String {
    match t {
        Ty::Int(IntKind::U64) => (v.as_int() as u64).to_string(),
        _ => v.as_int().to_string(),
    }
}

/// One call of a row's function: the arguments as source, and the length of each
/// container argument once the interpreter has given it.
struct Call {
    name: &'static str,
    targs: String,
    args: Vec<String>,
    types: Vec<Ty>,
    /// Each type as source.
    written: Vec<String>,
    lens: Vec<Option<i64>>,
}

impl Call {
    /// The call with every argument written out.
    fn plain(&self) -> String {
        format!("{}{}({})", self.name, self.targs, self.args.join(", "))
    }

    /// `const a0 = ...` for each container argument, and the call that reads them.
    fn bound(&self) -> (String, String) {
        let mut lines = String::new();
        let mut args = Vec::new();
        for (i, a) in self.args.iter().enumerate() {
            if self.lens[i].is_some() {
                lines.push_str(&format!("const a{i}: {} = {a}\n", self.written[i]));
                args.push(format!("a{i}"));
            } else {
                args.push(a.clone());
            }
        }
        (
            lines,
            format!("{}{}({})", self.name, self.targs, args.join(", ")),
        )
    }
}

/// The functions that probe one call whose result was `v`: each reads past the end of
/// a list when the call gives that result again. One compares the result with the
/// number it was; one more per container argument compares it with that argument's
/// length, so a bound the row states against a length is tried too.
fn probes(ws: &Workspace, name: &str, call: &Call, ret: &Ty, v: &Value, effects: &str) -> String {
    let stop = "return [1][5]";
    let (lets, bound) = call.bound();
    let mut out = String::new();
    let mut count = 0;
    let mut function = |body: &str| {
        count += 1;
        out.push_str(&format!(
            "function {name}n{count}() -> I64{effects}\n{{\n{lets}{body}\n}}\n"
        ));
    };
    // The tests of an integer `x` of type `t` that was `got`.
    let int_tests = |x: &str, t: &Ty, got: &Value| -> Vec<String> {
        let mut tests = vec![format!("{x} == {}", int_text(got, t))];
        if *t == Ty::Int(IntKind::I64) {
            for (i, len) in call.lens.iter().enumerate() {
                if let (Some(n), Some(l)) = (len, len_call(ws, &call.types[i], &format!("a{i}"))) {
                    tests.push(format!("{x} - {l} == {}", got.as_int() - n));
                }
            }
        }
        tests
    };
    // The tests of a container `x` of type `t` that had `n` elements.
    let len_tests = |x: &str, t: &Ty, n: usize| -> Vec<String> {
        let Some(mine) = len_call(ws, t, x) else {
            return Vec::new();
        };
        let mut tests = vec![format!("{mine} == {n}")];
        for (i, len) in call.lens.iter().enumerate() {
            if let (Some(a), Some(l)) = (len, len_call(ws, &call.types[i], &format!("a{i}"))) {
                tests.push(format!("{mine} - {l} == {}", n as i64 - a));
            }
        }
        tests
    };
    match (ret, v) {
        (Ty::Int(_), _) => {
            for test in int_tests("r", ret, v) {
                function(&format!(
                    "const r = {bound}\nif {test} {{\n{stop}\n}}\nreturn 0"
                ));
            }
        }
        (Ty::Bool, Value::Bool(true)) => {
            function(&format!("if {bound} {{\n{stop}\n}}\nreturn 0"));
        }
        (Ty::Option(inner), Value::Variant(0, Some(fields))) => {
            let got = &fields[0];
            let tests = match (&**inner, len_of(got)) {
                (Ty::Int(_), _) => int_tests("x", inner, got),
                (_, Some(n)) => len_tests("x", inner, n),
                _ => Vec::new(),
            };
            for test in tests {
                function(&format!(
                    "match {bound} {{\nSome(x) => {{\nif {test} {{\n{stop}\n}}\nreturn 0\n}}\nNone => {{\nreturn 0\n}}\n}}"
                ));
            }
        }
        _ => {
            let Some(n) = len_of(v) else {
                return out;
            };
            for test in len_tests("r", ret, n) {
                function(&format!(
                    "const r = {bound}\nif {test} {{\n{stop}\n}}\nreturn 0"
                ));
            }
            if let (Ty::List(e), Value::List(items)) = (ret, v)
                && matches!(**e, Ty::Int(_))
            {
                for (j, item) in items.iter().take(4).enumerate() {
                    function(&format!(
                        "const r = {bound}\nconst e = r[{j}]\nif e == {} {{\n{stop}\n}}\nreturn 0",
                        int_text(&item, e)
                    ));
                }
            }
        }
    }
    out
}

/// What the calls of one row showed.
struct Shown {
    /// The stops of the program, each with the function that ran.
    traps: Vec<(String, Trap)>,
    program: Program,
    calls: usize,
}

/// Calls the function of `row` with every combination of arguments and builds the
/// program of its probes. `None` when the function cannot be called here.
fn show(row: &Row, base: &Workspace) -> Option<Shown> {
    let id = base.lookup("prelude", row.name)?;
    let Some(Iface::Function(sig)) = &base.ifaces[id as usize] else {
        return None;
    };
    let args = vec![Ty::Int(IntKind::I64); sig.tparams.len()];
    let ints = ints_of(row);
    let types: Vec<Ty> = sig.params.iter().map(|(_, t)| subst(t, &args)).collect();
    let mut choices: Vec<Vec<String>> = Vec::new();
    for t in &types {
        let mut c = candidates(t, &ints);
        if c.is_empty() {
            return None;
        }
        if row.name == "channel" {
            // The checker refuses a capacity below 1 that is written as a number
            // (`CHN002`), so the number is the result of an operation here.
            c = c.iter().map(|n| format!("({n} + 0)")).collect();
        }
        choices.push(c);
    }
    let ret = subst(&sig.ret, &args);
    let targs = if args.is_empty() {
        String::new()
    } else {
        format!("<{}>", vec!["I64"; args.len()].join(", "))
    };
    let names = sig.effects.names();
    let effects = if names.is_empty() {
        String::new()
    } else {
        format!("\neffects {{ {} }}", names.join(", "))
    };
    // Every combination, or 1,000 of them spread over all.
    let total: usize = choices.iter().map(Vec::len).product();
    let step = total.div_ceil(1000).max(1);
    let mut calls = Vec::new();
    for n in (0..total).step_by(step) {
        let mut rest = n;
        let mut picked = Vec::new();
        for c in &choices {
            picked.push(c[rest % c.len()].clone());
            rest /= c.len();
        }
        calls.push(Call {
            name: row.name,
            targs: targs.clone(),
            lens: vec![None; picked.len()],
            args: picked,
            types: types.clone(),
            written: types.iter().map(|t| base.type_source(t, 0)).collect(),
        });
    }
    let ret_src = base.type_source(&ret, 0);
    let plain = |k: usize, call: &Call| {
        if ret == Ty::Unit {
            format!(
                "function v{k}() -> Unit{effects}\n{{\n{}\n}}\n",
                call.plain()
            )
        } else {
            format!(
                "function v{k}() -> {ret_src}{effects}\n{{\nreturn {}\n}}\n",
                call.plain()
            )
        }
    };
    // The first program gives each call's result and each container argument's length.
    let mut first = String::from("module t\n");
    for (k, call) in calls.iter().enumerate() {
        first.push_str(&plain(k, call));
        for (i, a) in call.args.iter().enumerate() {
            if let Some(len) = len_call(base, &call.types[i], a) {
                first.push_str(&format!(
                    "function l{k}x{i}() -> I64\n{{\nreturn {len}\n}}\n"
                ));
            }
        }
    }
    let p = Program::new(&first);
    let run_row = |prog: &Program, id: SymbolId| {
        if row.name == "read_stdin_within" {
            prog.run_with_input(id, Vec::new(), 100_000, "abc")
        } else {
            prog.run(id, Vec::new(), 100_000)
        }
    };
    let mut second = String::from("module t\n");
    for (k, call) in calls.iter_mut().enumerate() {
        for i in 0..call.args.len() {
            if let Some(id) = p.ws.lookup("t", &format!("l{k}x{i}")) {
                call.lens[i] = p.run(id, Vec::new(), 100_000).ok().map(|v| v.as_int());
            }
        }
        second.push_str(&plain(k, call));
        if let Ok(v) = run_row(&p, p.id(&format!("v{k}"))) {
            second.push_str(&probes(&p.ws, &format!("p{k}"), call, &ret, &v, &effects));
        }
    }
    let program = Program::new(&second);
    let mut traps = Vec::new();
    for id in 0..program.ws.defs.len() as SymbolId {
        let name = program.ws.qualified_name(id);
        if !name.starts_with("t.") {
            continue;
        }
        if let Err(trap) = run_row(&program, id) {
            traps.push((name, trap));
        }
    }
    Some(Shown {
        traps,
        program,
        calls: calls.len(),
    })
}

/// The first stop that shows the engine wrong, with the row as it is now.
fn wrong(shown: &Shown) -> Option<String> {
    shown.program.forget();
    shown
        .traps
        .iter()
        .find_map(|(name, trap)| match shown.program.judge(trap) {
            Judged::Fine => None,
            other => Some(format!("{name}: {other:?}")),
        })
}

#[test]
fn every_row_holds_on_small_arguments_and_every_wrong_row_is_caught() {
    let base = Workspace::build(Vec::new(), 1).0;
    let mut failures = Vec::new();
    let mut calls = 0;
    let mut mutants = 0;
    let mut listed = Vec::new();
    for row in facts::rows() {
        if NOT_CALLED.iter().any(|(n, _)| *n == row.name) {
            continue;
        }
        let Some(shown) = show(&row, &base) else {
            panic!("the test has no arguments for `{}`", row.name);
        };
        calls += shown.calls;
        if let Some(w) = wrong(&shown) {
            failures.push(format!("{}: the row is wrong: {w}", row.name));
            continue;
        }
        for (what, mutant) in facts::mutants(&row) {
            mutants += 1;
            facts::REPLACED.with(|r| {
                *r.borrow_mut() = Some(HashMap::from([(row.name, mutant)]));
            });
            let caught = wrong(&shown);
            facts::REPLACED.with(|r| *r.borrow_mut() = None);
            match caught {
                Some(w) if w.contains("Proved(") => listed.push(what),
                other => failures.push(format!("not caught: {what}: {other:?}")),
            }
        }
    }
    println!("{calls} calls, {mutants} wrong rows, all caught:");
    for l in &listed {
        println!("  {l}");
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn every_prelude_function_has_a_row_or_a_reason_to_have_none() {
    let ws = Workspace::build(Vec::new(), 1).0;
    let prelude = ws.prelude.expect("the prelude is a module");
    let rows = facts::rows();
    let mut names: Vec<&str> = Vec::new();
    for (id, h) in ws.headers.iter().enumerate() {
        let (Some(h), Some(Iface::Function(sig))) = (h, &ws.ifaces[id]) else {
            continue;
        };
        if h.module != prelude {
            continue;
        }
        names.push(&h.name);
        let row = rows.iter().find(|r| r.name == &*h.name);
        let none = facts::NO_ROW.contains(&&*h.name);
        assert!(
            row.is_some() != none,
            "`{}` must be in the table or in `NO_ROW`, and not in both",
            h.name
        );
        let Some(row) = row else {
            continue;
        };
        // A function with effects gets its result from the host: no fact about it.
        if sig.effects.0 != 0 {
            assert_eq!(row.gives, facts::Gives::Top, "`{}` has effects", h.name);
        }
        let n = sig.params.len() as u8;
        for c in &row.checks {
            let inside = match *c {
                Check::At { seq, at, .. } => seq < n && at < n,
                Check::Slice {
                    seq, start, end, ..
                } => seq < n && start < n && end < n,
                Check::NotEmpty { seq, .. } => seq < n,
                Check::Within { arg, .. } => arg < n,
                Check::SameLength { a, b, .. } => a < n && b < n,
                Check::Unproved { .. } => true,
                Check::Calls { f } => f < n,
            };
            assert!(
                inside,
                "`{}`: {c:?} names a parameter it does not have",
                h.name
            );
        }
    }
    for r in &rows {
        assert!(
            names.contains(&r.name),
            "`{}` is not in the prelude",
            r.name
        );
    }
    for n in facts::NO_ROW {
        assert!(names.contains(n), "`{n}` is not in the prelude");
    }
}

/// The open sites inside a prelude function written in Rift that a check of its row
/// stands for at each call, with the check: the caller gets a site, and the calls of
/// `every_row_holds_on_small_arguments_and_every_wrong_row_is_caught` at the ends of
/// each type show that the function stops only where that site is not proved.
const COVERED_BY_A_CHECK: &[(&str, Kind, &str)] = &[(
    "int_abs",
    Kind::Overflow,
    "the argument is above the smallest I64",
)];

#[test]
fn every_open_site_inside_a_prelude_function_is_a_site_of_its_callers() {
    // A stop inside the prelude's own Rift code must have a site in the code that
    // called it, or a program without an open site could stop. So for each prelude
    // function with a body, each site of the body that is not proved is covered by
    // its row: a call of a function value by `Check::Calls` for that parameter, a
    // site listed in `COVERED_BY_A_CHECK` by a check on an argument, and any other
    // only by `Check::Unproved`, which makes every call an open site.
    let p = Program::files(Vec::new());
    let prelude = p.ws.prelude.expect("the prelude is a module");
    let mut with_open = Vec::new();
    for id in 0..p.ws.defs.len() as SymbolId {
        let Some(h) = p.ws.headers[id as usize].as_ref() else {
            continue;
        };
        let Some(Iface::Function(sig)) = &p.ws.ifaces[id as usize] else {
            continue;
        };
        if h.module != prelude {
            continue;
        }
        let open: Vec<Site> = p
            .sites(id)
            .into_iter()
            .filter(|s| s.verdict != Verdict::Proved)
            .collect();
        if open.is_empty() {
            continue;
        }
        with_open.push(h.name.to_string());
        let row = facts::find(&h.name)
            .unwrap_or_else(|| panic!("`{}` has an open site and no row", h.name));
        let unproved = row
            .checks
            .iter()
            .any(|c| matches!(c, Check::Unproved { .. }));
        for site in open {
            let covered = if site.kind == Kind::Requires && site.part == ANY_REQUIRES {
                // The call of a parameter: every function parameter has its check.
                sig.params.iter().enumerate().all(|(i, (_, t))| {
                    !matches!(t, Ty::Fn(_))
                        || row
                            .checks
                            .iter()
                            .any(|c| matches!(c, Check::Calls { f } if *f as usize == i))
                })
            } else {
                unproved
                    || (COVERED_BY_A_CHECK
                        .iter()
                        .any(|(n, k, _)| *n == &*h.name && *k == site.kind)
                        && row.checks.iter().any(|c| matches!(c, Check::Within { .. })))
            };
            assert!(
                covered,
                "`{}` has an open site its row does not cover: {} `{}` {:?}",
                h.name,
                site.kind.name(),
                site.what,
                site.verdict
            );
        }
    }
    // The functions this was written for; a new one must be looked at.
    assert_eq!(
        with_open,
        [
            "int_abs",
            "list_map",
            "list_filter",
            "list_fold",
            "list_any",
            "list_all",
            "list_find",
            "list_flat_map",
            "list_sort_by",
            "list_index_by",
            "list_min_by",
            "list_max_by",
            "array_map",
            "array_zip"
        ]
    );
}

#[test]
fn a_replay_stops_on_a_bad_argument_of_every_function_with_effects_that_has_a_check() {
    // The engine takes the check of an argument for a fact after the call. A live run
    // makes the check; a replay must make it too, whatever result the trace holds for
    // the call. Each case: the call with a bad argument, the trace lines that give the
    // call a result, and the error of a live run.
    let cases: &[(&str, &str, &str, &str)] = &[
        (
            "random_below",
            "const _ = random_below(k(0))",
            r#"{"effect":"random_below","args":[0],"result":0}"#,
            "`random_below` needs a limit above 0, but got 0",
        ),
        (
            "random_bytes",
            "const _ = random_bytes(k(-1))",
            r#"{"effect":"random_bytes","args":[-1],"result":{"bytes":""}}"#,
            "`random_bytes` needs a count from 0 to 1048576, but got -1",
        ),
        (
            "set_exit_status",
            "set_exit_status(k(256))",
            r#"{"effect":"set_exit_status","args":[256],"result":null}"#,
            "`set_exit_status` needs a status from 0 to 255, but got 256",
        ),
        (
            "read_stdin_within",
            "const _ = read_stdin_within(k(0), k(5))",
            "{\"effect\":\"read_stdin_within\",\"args\":[0,5],\"result\":{\"tag\":0,\"values\":[{\"bytes\":\"ab\"}]}}",
            "`read_stdin_within` needs a `max` of at least 1, but got 0",
        ),
        (
            "net_read",
            "match net_connect(\"x\") {\nOk(c) => {\nconst _ = net_read(c, k(0))\n}\nErr(e) => {\nprint(e)\n}\n}",
            "{\"effect\":\"net_connect\",\"args\":[\"x\"],\"result\":{\"tag\":0,\"values\":[{\"conn\":\"#1\"}]}}\n{\"effect\":\"net_read\",\"args\":[{\"conn\":\"#1\"},0],\"result\":{\"tag\":0,\"values\":[{\"bytes\":\"ab\"}]}}",
            "`net_read` needs a `max` of at least 1, but got 0",
        ),
        (
            "net_read_within",
            "match net_connect(\"x\") {\nOk(c) => {\nconst _ = net_read_within(c, k(0), k(5))\n}\nErr(e) => {\nprint(e)\n}\n}",
            "{\"effect\":\"net_connect\",\"args\":[\"x\"],\"result\":{\"tag\":0,\"values\":[{\"conn\":\"#1\"}]}}\n{\"effect\":\"net_read_within\",\"args\":[{\"conn\":\"#1\"},0,5],\"result\":{\"tag\":0,\"values\":[{\"bytes\":\"ab\"}]}}",
            "`net_read_within` needs a `max` of at least 1, but got 0",
        ),
        (
            "udp_recv",
            "match udp_bind(\"x\") {\nOk(s) => {\nconst _ = udp_recv(s, k(0))\n}\nErr(e) => {\nprint(e)\n}\n}",
            "{\"effect\":\"udp_bind\",\"args\":[\"x\"],\"result\":{\"tag\":0,\"values\":[{\"udp\":\"#1\"}]}}\n{\"effect\":\"udp_recv\",\"args\":[{\"udp\":\"#1\"},0],\"result\":{\"tag\":0,\"values\":[{\"record\":[{\"bytes\":\"ab\"},\"127.0.0.1:9\"]}]}}",
            "`udp_recv` needs a `max` of at least 1, but got 0",
        ),
        (
            "udp_recv_within",
            "match udp_bind(\"x\") {\nOk(s) => {\nconst _ = udp_recv_within(s, k(0), k(5))\n}\nErr(e) => {\nprint(e)\n}\n}",
            "{\"effect\":\"udp_bind\",\"args\":[\"x\"],\"result\":{\"tag\":0,\"values\":[{\"udp\":\"#1\"}]}}\n{\"effect\":\"udp_recv_within\",\"args\":[{\"udp\":\"#1\"},0,5],\"result\":{\"tag\":0,\"values\":[{\"record\":[{\"bytes\":\"ab\"},\"127.0.0.1:9\"]}]}}",
            "`udp_recv_within` needs a `max` of at least 1, but got 0",
        ),
    ];
    let base = Workspace::build(Vec::new(), 1).0;
    for row in facts::rows() {
        let id = base.lookup("prelude", row.name).unwrap();
        let Some(Iface::Function(sig)) = &base.ifaces[id as usize] else {
            continue;
        };
        let checked = row
            .checks
            .iter()
            .any(|c| !matches!(c, Check::Calls { .. } | Check::Unproved { .. }));
        if sig.effects.0 != 0 && checked {
            assert!(
                cases.iter().any(|c| c.0 == row.name),
                "`{}` has effects and a check, and no case here",
                row.name
            );
        }
    }
    for (name, body, lines, error) in cases {
        let p = Program::new(&format!(
            "module t\nfunction k(n: I64) -> I64 {{\nreturn n\n}}\nfunction main() -> Unit\neffects {{ io, random, net, clock }}\n{{\n{body}\n}}\n"
        ));
        // The call is a site that is not proved, so the stop is allowed.
        assert!(
            p.sites_of("main")
                .iter()
                .any(|s| s.what == *name && s.verdict != Verdict::Proved),
            "{name}"
        );
        for native in [Native::Off, Native::Tir, Native::Typed] {
            let text = format!(
                "{{\"rift_trace\":1,\"version\":\"0.0.1\",\"entry\":\"t.main\",\"program\":\"0\"}}\n{lines}\n"
            );
            let trace = crate::host::read_trace(&text).unwrap();
            let mut host = crate::host::ReplayHost::new(Vec::new(), trace);
            let limits = Limits {
                max_steps: Some(10_000),
                native,
                tasks: 1,
            };
            let trap = vm::run(&p.ws, p.id("main"), Vec::new(), &mut host, limits)
                .expect_err("the replay must stop");
            assert_eq!(trap.message, *error, "{name} in {native:?}");
            assert_eq!(p.judge(&trap), Judged::Fine, "{name} in {native:?}");
        }
    }
}
