//! Proved sites (plan 096) where they show: `rift check`, `rift stops`, the tool
//! `rift_stops`, the `proved` line of a module, and the sites the workspace keeps. The
//! engine's own tests are in `src/stops/tests`.

mod common;

use std::process::Command;

use common::TestDir;
use rift::host::LiveHost;
use rift::json::{self, Json};
use rift::project::{Op, Project, TxOptions};
use rift::stops::{Kind, Verdict};
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native};

const APP: &str = "module app

function get(xs: List<I64>, i: I64) -> I64 {
  return xs[i]
}

function safe(xs: List<I64>, i: I64) -> I64 {
  if i >= 0 && i < list_length<I64>(xs) {
    return xs[i]
  }
  return 0
}
";

const BAD: &str = "module bad

function zero() -> I64 {
  return 1 / 0
}
";

fn rift(args: &[&str], dir: &TestDir) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(args)
        .arg(dir)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn rift_check_ends_with_the_count_of_sites_and_the_kinds_not_analysed() {
    let dir = TestDir::with_files("stops-check", &[("app.rift", APP)]);
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(ok, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[lines.len() - 2],
        "stops: 2 sites, 1 proved, 1 open, 0 fail"
    );
    let last = lines[lines.len() - 1];
    assert!(last.starts_with("stops: not analysed: "), "{last}");
    for kind in [
        "nested calls",
        "step limit",
        "closed channel",
        "every task waiting",
    ] {
        assert!(last.contains(kind), "{last}");
    }
    assert_eq!(out.matches("not analysed").count(), 1);
    let (ok, out, _) = rift(&["check", "--json"], &dir);
    assert!(ok);
    let j = json::parse(out.trim()).unwrap();
    assert_eq!(
        j.get("stops").map(Json::to_string).as_deref(),
        Some(r#"{"sites":2,"proved":1,"open":1,"fail":0}"#)
    );
}

#[test]
fn an_open_site_is_a_diagnostic_only_with_deny_open_or_a_proved_line() {
    let dir = TestDir::with_files("stops-deny", &[("app.rift", APP)]);
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(ok && !out.contains("STP001"), "{out}");
    let (ok, out, _) = rift(&["check", "--deny-open"], &dir);
    assert!(!ok, "{out}");
    assert!(
        out.contains("app.rift:4:10: stop[STP001] `[]` is not proved: the index may be outside the list or the bytes"),
        "{out}"
    );
    assert!(
        out.contains("  note: proved when: i >= 0 && i < list_length<I64>(xs)"),
        "{out}"
    );
    assert_eq!(out.matches("STP001").count(), 1, "{out}");
    assert!(out.contains("0 error(s)"), "{out}");

    // The line `proved` does the same for its module, and for no other.
    let other = "module other\n\nfunction head(xs: List<I64>) -> I64 {\n  return xs[0]\n}\n";
    let dir = TestDir::with_files(
        "stops-proved",
        &[
            (
                "app.rift",
                &APP.replace("module app\n", "module app\nproved\n"),
            ),
            ("other.rift", other),
        ],
    );
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(!ok, "{out}");
    assert_eq!(out.matches("STP001").count(), 1, "{out}");
    assert!(out.contains("app.rift:5:10: stop[STP001]"), "{out}");
    // The condition the note gives proves the site when it is written as a `requires`.
    let fixed = APP.replace("module app\n", "module app\nproved\n").replace(
        "function get(xs: List<I64>, i: I64) -> I64 {",
        "function get(xs: List<I64>, i: I64) -> I64\nrequires i >= 0 && i < list_length<I64>(xs)\n{",
    );
    let dir = TestDir::with_files("stops-fixed", &[("app.rift", &fixed)]);
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(ok, "{out}");
    assert!(
        out.contains("stops: 2 sites, 2 proved, 0 open, 0 fail"),
        "{out}"
    );
    // A file is formatted with its `proved` line kept.
    let (ok, out, _) = rift(&["fmt", "--check"], &dir);
    assert!(ok, "{out}");
    // `proved` is a word only after the module name: it is still a name elsewhere.
    let named = "module m\n\nfunction proved(proved: I64) -> I64 {\n  return proved\n}\n";
    let dir = TestDir::with_files("stops-name", &[("m.rift", named)]);
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(ok, "{out}");
}

#[test]
fn a_site_that_stops_every_run_is_always_a_diagnostic() {
    let dir = TestDir::with_files("stops-fails", &[("bad.rift", BAD)]);
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(!ok, "{out}");
    assert!(
        out.contains(
            "bad.rift:4:10: stop[STP002] `/` stops every run that reaches it: the divisor is zero"
        ),
        "{out}"
    );
    assert!(out.contains("0 error(s)"), "{out}");
    assert!(
        out.contains("stops: 2 sites, 1 proved, 0 open, 1 fail"),
        "{out}"
    );
}

#[test]
fn rift_stops_prints_one_line_per_site_and_takes_its_filters() {
    let dir = TestDir::with_files("stops-cmd", &[("app.rift", APP), ("bad.rift", BAD)]);
    let (ok, out, _) = rift(&["stops"], &dir);
    assert!(!ok, "a site that fails makes the command fail");
    let name = |file: &str| format!("{}/{file}", dir.display());
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines[..4],
        [
            format!(
                "app.get {}:4:10 index `[]` open: i >= 0 && i < list_length<I64>(xs)",
                name("app.rift")
            ),
            format!("app.safe {}:9:12 index `[]` proved", name("app.rift")),
            format!("bad.zero {}:4:10 overflow `/` proved", name("bad.rift")),
            format!("bad.zero {}:4:10 zero_division `/` fails", name("bad.rift")),
        ]
    );
    assert!(
        out.contains("index: 2 sites, 1 proved, 1 open, 0 fail\n"),
        "{out}"
    );
    assert!(
        out.contains("stops: 4 sites, 2 proved, 1 open, 1 fail\n"),
        "{out}"
    );

    let (_, out, _) = rift(&["stops", "--open"], &dir);
    assert_eq!(
        out.lines().filter(|l| l.contains(".rift:")).count(),
        2,
        "{out}"
    );
    let (ok, out, _) = rift(&["stops", "--kind", "index"], &dir);
    assert!(ok);
    assert_eq!(
        out.lines().filter(|l| l.contains(".rift:")).count(),
        2,
        "{out}"
    );
    let (_, out, _) = rift(&["stops", "--fn", "safe"], &dir);
    assert_eq!(
        out.lines().filter(|l| l.contains(".rift:")).count(),
        1,
        "{out}"
    );
    let (_, out, _) = rift(&["stops", "--fn", "bad.zero", "--kind", "overflow"], &dir);
    assert_eq!(
        out.lines().filter(|l| l.contains(".rift:")).count(),
        1,
        "{out}"
    );
    let (_, out, _) = rift(&["stops", "--prelude", "--fn", "list_sort_by"], &dir);
    assert!(out.contains("prelude.list_sort_by <prelude>:"), "{out}");
    let (_, out, _) = rift(&["stops", "--format", "json", "--open"], &dir);
    let j = json::parse(out.trim()).unwrap();
    let Some(Json::Array(sites)) = j.get("sites") else {
        panic!("{out}");
    };
    assert_eq!(sites.len(), 2);
    assert_eq!(sites[0].get("function"), Some(&Json::Str("app.get".into())));
    assert_eq!(sites[0].get("kind"), Some(&Json::Str("index".into())));
    assert_eq!(sites[0].get("verdict"), Some(&Json::Str("open".into())));
    assert_eq!(
        sites[0].get("condition"),
        Some(&Json::Str("i >= 0 && i < list_length<I64>(xs)".into()))
    );
    assert_eq!(sites[1].get("verdict"), Some(&Json::Str("fails".into())));
    assert_eq!(sites[1].get("condition"), None);
    assert_eq!(
        j.get("counts").map(Json::to_string).as_deref(),
        Some(r#"{"sites":2,"proved":0,"open":1,"fail":1}"#)
    );

    let (ok, _, err) = rift(&["stops", "--kind", "nothing"], &dir);
    assert!(!ok && err.contains("--kind needs one of overflow"), "{err}");
    let (ok, _, err) = rift(&["stops", "--format", "xml"], &dir);
    assert!(!ok && err.contains("--format needs json or text"), "{err}");
    // A program with an error has no sites.
    let broken = TestDir::with_files(
        "stops-broken",
        &[(
            "m.rift",
            "module m\n\nfunction f() -> I64 {\n  return x\n}\n",
        )],
    );
    let (ok, out, err) = rift(&["stops"], &broken);
    assert!(!ok && out.is_empty(), "{out}");
    assert!(
        err.contains("NAM001") && err.contains("sites are decided for a program without errors"),
        "{err}"
    );
}

fn tool(p: &mut Project, name: &str, args: &str) -> Json {
    rift::tools::call(p, name, &json::parse(args).unwrap(), "t").unwrap()
}

#[test]
fn the_tool_rift_stops_gives_what_the_command_gives() {
    let dir = TestDir::with_files("stops-tool", &[("app.rift", APP), ("bad.rift", BAD)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let all = tool(&mut p, "rift_stops", "{}");
    assert_eq!(
        all.get("counts").map(Json::to_string).as_deref(),
        Some(r#"{"sites":4,"proved":2,"open":1,"fail":1}"#)
    );
    let open = tool(&mut p, "rift_stops", r#"{"open":true,"kind":"index"}"#);
    let Some(Json::Array(sites)) = open.get("sites") else {
        panic!("{open}");
    };
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].get("function"), Some(&Json::Str("app.get".into())));
    assert_eq!(sites[0].get("file"), Some(&Json::Str("app.rift".into())));
    assert_eq!(
        sites[0].get("condition"),
        Some(&Json::Str("i >= 0 && i < list_length<I64>(xs)".into()))
    );
    let one = tool(&mut p, "rift_stops", r#"{"limit":1}"#);
    let Some(Json::Array(sites)) = one.get("sites") else {
        panic!("{one}");
    };
    assert_eq!(sites.len(), 1);
    assert_eq!(one.get("more").map(Json::to_string).as_deref(), Some("3"));
    let err = rift::tools::call(
        &mut p,
        "rift_stops",
        &json::parse(r#"{"kind":"x"}"#).unwrap(),
        "t",
    );
    assert_eq!(err, Err("there is no kind `x`".to_string()));
    // The status has the counts, and the diagnostics the site that fails.
    let status = tool(&mut p, "rift_status", "{}");
    assert_eq!(
        status.get("stops").map(Json::to_string).as_deref(),
        Some(r#"{"sites":4,"proved":2,"open":1,"fail":1}"#)
    );
    assert_eq!(
        status.get("errors").map(Json::to_string).as_deref(),
        Some("0")
    );
    let diags = tool(&mut p, "rift_diagnostics", "{}").to_string();
    assert!(
        diags.contains("\"code\":\"STP002\"") && diags.contains("\"severity\":\"stop\""),
        "{diags}"
    );
    // The tool is listed.
    let Json::Array(tools) = rift::tools::definitions() else {
        panic!();
    };
    assert!(
        tools
            .iter()
            .any(|t| t.get("name") == Some(&Json::Str("rift_stops".into())))
    );
}

const CHAIN: &str = "module chain

function at(xs: List<I64>, i: I64) -> I64
requires i >= 0
requires i < list_length<I64>(xs)
{
  return xs[i]
}

function first(xs: List<I64>) -> I64 {
  if list_length<I64>(xs) > 0 {
    return at(xs, 0)
  }
  return 0
}

function twice(xs: List<I64>) -> I64 {
  return first(xs) + first(xs)
}

function alone(n: I64) -> I64 {
  return n / 2
}
";

fn verdicts(ws: &Workspace, name: &str) -> Vec<String> {
    let id = ws.lookup("chain", name).unwrap();
    ws.stop_sites(id)
        .unwrap_or_default()
        .iter()
        .map(|s| format!("{} {}", s.kind.name(), s.verdict.name()))
        .collect()
}

#[test]
fn the_sites_of_a_definition_are_decided_again_only_when_it_or_a_definition_it_uses_changes() {
    let dir = TestDir::with_files("stops-kept", &[("chain.rift", CHAIN)]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(
        verdicts(&p.ws, "first"),
        ["requires proved", "requires proved"]
    );
    let before = p.ws.stops_decided();
    // Nothing changed: nothing is decided.
    p.ws.prove_stops();
    assert_eq!(p.ws.stops_decided(), before);

    let replace = |p: &mut Project, symbol: &str, from: &str, to: &str| {
        let id = p.resolve(symbol).unwrap();
        let text = p.ws.def_text(id).replace(from, to);
        let op = Op::Replace {
            symbol: symbol.into(),
            text,
            expected: p.revision(symbol).unwrap(),
        };
        let r = p.transact(vec![op], &TxOptions::default()).unwrap();
        assert!(r.committed, "{:?}", r.reason);
    };
    // A change to `alone` decides `alone` and nothing else.
    replace(&mut p, "chain.alone", "n / 2", "n / 3");
    assert_eq!(p.ws.stops_decided(), before + 1);
    // A change to the `requires` of `at` decides `at`, its caller `first`, and the
    // caller of that, whose key holds what `first` names; and the verdict of the call
    // changes.
    let before = p.ws.stops_decided();
    replace(&mut p, "chain.at", "requires i >= 0\n", "requires i >= 1\n");
    assert_eq!(p.ws.stops_decided(), before + 3);
    assert_eq!(
        verdicts(&p.ws, "first"),
        ["requires fails", "requires proved"]
    );
    assert_eq!(
        verdicts(&p.ws, "alone"),
        ["overflow proved", "zero_division proved"]
    );
    assert!(p.diagnostics().iter().any(|d| d.code == "STP002"));
    // Changing it back takes the sites kept from before and decides nothing.
    let before = p.ws.stops_decided();
    replace(&mut p, "chain.at", "requires i >= 1\n", "requires i >= 0\n");
    assert_eq!(p.ws.stops_decided(), before);
    assert_eq!(
        verdicts(&p.ws, "first"),
        ["requires proved", "requires proved"]
    );
    assert!(p.diagnostics().iter().all(|d| d.code != "STP002"));
    // A definition with an error has no sites, and neither has its caller.
    replace(
        &mut p,
        "chain.first",
        "return at(xs, 0)",
        "return at(xs, nothing)",
    );
    assert!(verdicts(&p.ws, "first").is_empty());
    assert!(verdicts(&p.ws, "twice").is_empty());
    assert_eq!(verdicts(&p.ws, "at"), ["index proved"]);
}

#[test]
fn a_dry_run_leaves_the_sites_as_they_were() {
    let dir = TestDir::with_files("stops-dry", &[("chain.rift", CHAIN)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let id = p.resolve("chain.alone").unwrap();
    let op = Op::Replace {
        symbol: "chain.alone".into(),
        text: p.ws.def_text(id).replace("n / 2", "n / 0"),
        expected: p.revision("chain.alone").unwrap(),
    };
    let opts = TxOptions {
        dry_run: true,
        ..TxOptions::default()
    };
    let r = p.transact(vec![op], &opts).unwrap();
    assert!(!r.committed);
    assert_eq!(
        verdicts(&p.ws, "alone"),
        ["overflow proved", "zero_division proved"]
    );
    assert!(p.diagnostics().iter().all(|d| d.code != "STP002"));
}

#[test]
fn the_kinds_have_names_that_the_filters_read_back() {
    for kind in Kind::ALL {
        assert_eq!(Kind::from_name(kind.name()), Some(kind));
    }
    assert_eq!(Kind::from_name("nothing"), None);
    assert_eq!(Verdict::Proved.name(), "proved");
    assert_eq!(Verdict::Open(String::new()).name(), "open");
    assert_eq!(Verdict::Fails.name(), "fails");
}

/// The numbers of the plan's check-time bar, printed:
///   RIFT_STOPS_DIRS=examples/kv:examples/kv_load cargo test --release --test stops print_the_check_times -- --ignored --nocapture
/// For each folder: the least time over 200 rounds of a cold check without the sites
/// (build, examples, laws), of deciding every site, and then, after an edit of one
/// function's body, of the check of that edit and of deciding the sites it changed.
#[test]
#[ignore = "prints times; set RIFT_STOPS_DIRS"]
fn print_the_check_times() {
    use std::time::{Duration, Instant};
    let dirs = std::env::var("RIFT_STOPS_DIRS").unwrap_or_else(|_| "examples/kv".into());
    for dir in dirs.split(':') {
        let mut files = Vec::new();
        let mut todo = vec![std::path::PathBuf::from(dir)];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let path = e.unwrap().path();
                if path.is_dir() {
                    todo.push(path);
                } else if path.extension().is_some_and(|x| x == "rift") {
                    files.push((
                        path.display().to_string(),
                        std::fs::read_to_string(&path).unwrap(),
                    ));
                }
            }
        }
        files.sort();
        let least = |times: &[Duration]| times.iter().min().unwrap().as_secs_f64() * 1000.0;
        let (mut cold, mut cold_stops, mut warm, mut warm_stops) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut decided = (0, 0);
        for _ in 0..200 {
            let t = Instant::now();
            let (mut ws, _) = Workspace::build(files.clone(), 1);
            ws.stops_of_prelude = false;
            ws.run_examples();
            cold.push(t.elapsed());
            let t = Instant::now();
            ws.prove_stops();
            cold_stops.push(t.elapsed());
            decided.0 = ws.stops_decided();
            // The edit: a comment at the end of the body of the last function with one.
            let id = (0..ws.defs.len() as u32)
                .rev()
                .find(|&id| ws.stop_sites(id).is_some())
                .unwrap();
            let text = ws.def_text(id).to_string();
            let cut = text.rfind('}').unwrap();
            let edited = format!("{}  // edited\n{}", &text[..cut], &text[cut..]);
            let t = Instant::now();
            ws.replace_def(id, edited);
            ws.run_examples();
            warm.push(t.elapsed());
            let t = Instant::now();
            ws.prove_stops();
            warm_stops.push(t.elapsed());
            decided.1 = ws.stops_decided() - decided.0;
        }
        println!(
            "{dir}: cold {:.3} ms + sites {:.3} ms ({} definitions); after an edit {:.3} ms + sites {:.3} ms ({} definitions)",
            least(&cold),
            least(&cold_stops),
            decided.0,
            least(&warm),
            least(&warm_stops),
            decided.1
        );
    }
}

const SPAWNS: &str = "module sp

function third(i: I64) -> I64
requires i >= 0
requires i < 3
{
  return [1, 2, 3][i]
}

function main() -> Unit
effects { io }
{
  const t = spawn third(7)
  print(\"done\")
}
";

#[test]
fn a_spawned_call_that_always_stops_is_reported_as_the_task_stopping() {
    let dir = TestDir::with_files("stops-spawn", &[("sp.rift", SPAWNS)]);
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(!ok, "{out}");
    assert!(
        out.contains(
            "sp.rift:13:13: stop[STP002] the task spawned here stops every time it runs: a `requires` of the function called is false"
        ),
        "{out}"
    );
    assert!(
        out.contains("note: the function that spawns the task goes on; a `wait` for the task stops with this error"),
        "{out}"
    );
    assert!(!out.contains("stops every run that reaches it"), "{out}");
    let (_, out, _) = rift(&["stops"], &dir);
    assert!(
        out.contains(":13:13 requires `third` fails in the spawned task\n"),
        "{out}"
    );
    let (_, out, _) = rift(&["stops", "--format", "json", "--open"], &dir);
    let j = json::parse(out.trim()).unwrap();
    let Some(Json::Array(sites)) = j.get("sites") else {
        panic!("{out}");
    };
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].get("task"), Some(&Json::Bool(true)));
    assert_eq!(sites[0].get("verdict"), Some(&Json::Str("fails".into())));
    // The run that never waits for the task ends well.
    let run = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run", "--tasks", "1"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "done\n");
}

#[test]
fn a_change_two_calls_away_decides_the_kept_sites_again_also_over_a_rebuild() {
    let dir = TestDir::with_files("stops-two-away", &[("chain.rift", CHAIN)]);
    let mut p = Project::load(&dir, 1).unwrap();
    // 4 functions of the program and the prelude's own.
    let all = p.ws.stops_decided();
    let prelude_functions = all - 4;
    assert!(prelude_functions > 5, "{all}");
    let site_text = |ws: &Workspace, name: &str| -> Vec<String> {
        let id = ws.lookup("chain", name).unwrap();
        ws.stop_sites(id)
            .unwrap_or_default()
            .iter()
            .map(|s| format!("{} {:?}", s.kind.name(), s.verdict))
            .collect()
    };
    let before = site_text(&p.ws, "twice");
    // `twice` calls `first`, which calls `at`. The key of `twice` holds the text of
    // `at` (what `first` names), so a change of `at` decides `twice` again. The sites
    // kept for it are replaced, not read: the count goes up by the three.
    let id = p.resolve("chain.at").unwrap();
    let text =
        p.ws.def_text(id)
            .replace("requires i >= 0\n", "requires i >= 0 && i < 100\n");
    let op = Op::Replace {
        symbol: "chain.at".into(),
        text,
        expected: p.revision("chain.at").unwrap(),
    };
    assert!(
        p.transact(vec![op], &TxOptions::default())
            .unwrap()
            .committed
    );
    assert_eq!(p.ws.stops_decided(), all + 3);
    assert_eq!(site_text(&p.ws, "twice"), before);

    // A whole file written again rebuilds the workspace. The new workspace takes the
    // kept sites of the definitions whose keys are the same (`alone`, the prelude) and
    // decides the others: with `at` changed, `at`, `first`, and `twice`.
    let file = CHAIN.replace("requires i >= 0\n", "requires i >= 1\n");
    let op = Op::WriteFile {
        file: "chain.rift".into(),
        text: file,
        expected: p.file_revision("chain.rift"),
    };
    assert!(
        p.transact(vec![op], &TxOptions::default())
            .unwrap()
            .committed
    );
    assert_eq!(p.ws.stops_decided(), 3, "a rebuilt workspace counts from 0");
    assert_eq!(
        verdicts(&p.ws, "first"),
        ["requires fails", "requires proved"]
    );
    assert_eq!(
        verdicts(&p.ws, "alone"),
        ["overflow proved", "zero_division proved"]
    );
    // The same file again: every key is the same, nothing is decided.
    let op = Op::WriteFile {
        file: "chain.rift".into(),
        text: CHAIN.replace("requires i >= 0\n", "requires i >= 1\n") + "\n",
        expected: p.file_revision("chain.rift"),
    };
    assert!(
        p.transact(vec![op], &TxOptions::default())
            .unwrap()
            .committed
    );
    assert_eq!(p.ws.stops_decided(), 0);
    assert_eq!(
        verdicts(&p.ws, "first"),
        ["requires fails", "requires proved"]
    );
}

#[test]
fn kept_sites_do_not_outlive_the_process_so_a_new_table_of_the_prelude_decides_all_again() {
    // The facts of the prelude (`src/stops/facts.rs`) and the prelude's text are part
    // of the binary. The sites are kept in memory only: nothing of them is in
    // `.rift/`, so a new binary, with another table or another prelude, starts with
    // none and decides every definition.
    let dir = TestDir::with_files("stops-process", &[("chain.rift", CHAIN)]);
    let first = {
        let mut p = Project::load(&dir, 1).unwrap();
        let n = p.ws.stops_decided();
        p.save().unwrap();
        p.close().unwrap();
        n
    };
    // The second load is of a copy of the folder, saved state included and the lock
    // file left out: the lock of the first can still be held for a moment by a child
    // that another test of this file started (a child between fork and exec has a
    // copy of the descriptor).
    let copy = TestDir::with_files("stops-process-copy", &[("chain.rift", CHAIN)]);
    std::fs::create_dir_all(copy.join(".rift")).unwrap();
    for entry in std::fs::read_dir(dir.join(".rift")).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() && path.file_name().is_some_and(|n| n != "lock") {
            std::fs::copy(&path, copy.join(".rift").join(path.file_name().unwrap())).unwrap();
        }
    }
    let p = Project::load(&copy, 1).unwrap();
    assert_eq!(p.ws.stops_decided(), first);
    assert!(first > 4);
    for entry in std::fs::read_dir(dir.join(".rift")).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
            assert!(!text.contains("zero_division"), "{}", path.display());
        }
    }
    // Within a process the key of a definition holds the text of each prelude
    // function it names: `stops_key` reads the prelude's definitions as any other.
    let ws = &p.ws;
    let id = ws.lookup("chain", "first").unwrap();
    let names_prelude = ws.defs[id as usize]
        .as_ref()
        .unwrap()
        .body_deps
        .syms
        .iter()
        .any(|&d| ws.qualified_name(d) == "prelude.list_length");
    assert!(names_prelude);
}

const RUNS: &str = "module app

function at(xs: List<I64>, i: I64) -> I64
requires i >= 0 && i < list_length<I64>(xs)
{
  return xs[i]
}

function main() -> Unit
effects { io }
{
  const xs = [4, 5, 6]
  var total = 0
  for i in list_range(0, 3) {
    total = (total + at(xs, i) * 2) % 1000
  }
  print(text_of_int(total))
  print(text_of_int(at(xs, total)))
}
";

#[test]
fn rift_run_audit_proofs_gives_what_a_run_gives_in_every_mode() {
    // The loop's call of `at` is proved and the last one is not: it fails its
    // `requires`. A run that audits proofs keeps every check and reports only a check
    // that fails at a proved site, so here it prints and stops as any run does.
    let dir = TestDir::with_files("stops-audit", &[("app.rift", RUNS)]);
    let (_, sites, _) = rift(&["stops"], &dir);
    assert!(
        sites.contains("requires: 2 sites, 1 proved, 1 open, 0 fail"),
        "{sites}"
    );
    let mut seen = Vec::new();
    for mode in ["off", "tir", "typed"] {
        for audit in [&[][..], &["--audit-proofs"]] {
            let args = [&["run", "--native", mode], audit].concat();
            let (ok, out, err) = rift(&args, &dir);
            assert!(!ok, "{mode} {audit:?}");
            assert_eq!(out, "30\n", "{mode} {audit:?}");
            assert!(
                err.starts_with(
                    "rift: run-time error: `requires i >= 0 && i < list_length<I64>(xs)` failed\n  at app.at ("
                ),
                "{mode} {audit:?}: {err}"
            );
            assert_eq!(err.lines().count(), 3, "{mode} {audit:?}: {err}");
            seen.push(err);
        }
    }
    assert!(seen.iter().all(|e| *e == seen[0]), "{seen:#?}");
    // The variable does what the flag does, for every workspace of the process.
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run"])
        .arg(&dir)
        .env("RIFT_AUDIT_PROOFS", "1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "30\n");
    assert_eq!(String::from_utf8(out.stderr).unwrap(), seen[0]);
    // Any other value is no audit, and the run is the same.
    let out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run"])
        .arg(&dir)
        .env("RIFT_AUDIT_PROOFS", "0")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8(out.stderr).unwrap(), seen[0]);
}

/// The guide's law of `clamp`, with the `ensures` lines that make it a law the checker
/// proves, a law it only tries, and a law that is false.
const LAWS: &str = "module laws

function clamp(value: I64, low: I64, high: I64) -> I64
requires low <= high
ensures result >= low
ensures result <= high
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

law upper_of_lower_is_upper(t: Text) {
  return text_upper_ascii(text_lower_ascii(t)) == text_upper_ascii(t)
}
";

#[test]
fn the_verdict_of_each_law_is_in_the_check_the_status_and_the_sites() {
    let dir = TestDir::with_files("stops-laws", &[("laws.rift", LAWS)]);
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(ok, "{out}");
    // A proved law has no diagnostic; the count of proved laws is in the last line of
    // the check, and the `return` of each law is a site.
    assert!(
        out.contains(", 0 of 2 law(s) failed, 1 law(s) proved for every input in "),
        "{out}"
    );
    assert!(
        out.contains("stops: 5 sites, 4 proved, 1 open, 0 fail"),
        "{out}"
    );
    let (ok, out, _) = rift(&["check", "--json"], &dir);
    assert!(ok);
    let j = json::parse(out.trim()).unwrap();
    assert_eq!(
        j.get("laws").map(Json::to_string).as_deref(),
        Some(r#"{"run":2,"failed":0}"#)
    );
    let Some(Json::Array(verdicts)) = j.get("law_verdicts") else {
        panic!("{out}");
    };
    assert_eq!(verdicts.len(), 2, "{out}");
    let field = |v: &Json, name: &str| match v.get(name) {
        Some(Json::Str(s)) => s.clone(),
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(field(&verdicts[0], "law"), "laws.clamp_stays_in_range");
    assert_eq!(field(&verdicts[0], "verdict"), "proved");
    assert_eq!(verdicts[0].get("why"), None);
    assert_eq!(
        verdicts[0].get("line").map(Json::to_string).as_deref(),
        Some("17")
    );
    assert_eq!(field(&verdicts[1], "law"), "laws.upper_of_lower_is_upper");
    assert_eq!(field(&verdicts[1], "verdict"), "tried");
    let why = field(&verdicts[1], "why");
    assert!(
        why.starts_with("the value returned at ") && why.contains("laws.rift:25:10"),
        "{why}"
    );
    assert!(
        why.ends_with(
            "is not proved to be true: text_upper_ascii(text_lower_ascii(t)) == text_upper_ascii(t)"
        ),
        "{why}"
    );
    // `rift stops` lists the sites of kind `law` and counts them.
    let (ok, out, _) = rift(&["stops", "--kind", "law"], &dir);
    assert!(ok, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].starts_with("laws.clamp_stays_in_range ")
            && lines[0].ends_with(":21:10 law `return` proved"),
        "{out}"
    );
    assert!(
        lines[1].starts_with("laws.upper_of_lower_is_upper ")
            && lines[1].contains(":25:10 law `return` open: text_upper_ascii("),
        "{out}"
    );
    assert_eq!(lines[2], "law: 2 sites, 1 proved, 1 open, 0 fail");
    // A law that is tried is no `STP001`, also where every site must be proved.
    let (ok, out, _) = rift(&["check", "--deny-open"], &dir);
    assert!(ok, "{out}");
    assert!(!out.contains("STP001"), "{out}");
    // The status of a project has the verdicts too.
    let mut p = Project::load(&dir, 1).unwrap();
    let status = tool(&mut p, "rift_status", "{}");
    let Some(Json::Array(verdicts)) = status.get("law_verdicts") else {
        panic!("{status}");
    };
    assert_eq!(field(&verdicts[0], "verdict"), "proved");
    assert_eq!(field(&verdicts[0], "run"), "passed");
    assert_eq!(field(&verdicts[1], "verdict"), "tried");
}

/// A law that is true and has a `return false` no run reaches, and a law that is proved
/// wherever it returns and ends at the step limit for a large input.
const LIMITS: &str = "module laws

law concat_keeps(t: Text) {
  if t + \"\" != t {
    return false
  }
  return true
}

law counts(n: I64)
requires n >= 0
{
  var i = 0
  while i < n {
    i = i + 1
  }
  return i >= 0
}
";

#[test]
fn a_return_no_run_reaches_and_a_law_that_ends_at_a_limit_are_not_counted_wrong() {
    let dir = TestDir::with_files("stops-law-limits", &[("laws.rift", LIMITS)]);
    // The `return false` of `concat_keeps` fails as a site. No input reaches it: the
    // law is tried, it has no diagnostic, and `rift stops` does not fail for it.
    let (ok, out, _) = rift(&["stops"], &dir);
    assert!(ok, "{out}");
    assert!(out.contains(":5:12 law `return` fails"), "{out}");
    let (ok, out, _) = rift(&["check", "--json"], &dir);
    assert!(!ok, "{out}");
    let j = json::parse(out.trim()).unwrap();
    let Some(Json::Array(verdicts)) = j.get("law_verdicts") else {
        panic!("{out}");
    };
    let field = |v: &Json, name: &str| match v.get(name) {
        Some(Json::Str(s)) => s.clone(),
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(field(&verdicts[0], "law"), "laws.concat_keeps");
    assert_eq!(field(&verdicts[0], "verdict"), "tried");
    assert_eq!(field(&verdicts[0], "run"), "passed");
    assert!(
        field(&verdicts[0], "why").ends_with("and no input tried was false"),
        "{out}"
    );
    // `counts` is proved and its run ended at the step limit: the verdict says both,
    // the only diagnostic is its `LAW002`, and the check does not count it as proved.
    assert_eq!(field(&verdicts[1], "law"), "laws.counts");
    assert_eq!(field(&verdicts[1], "verdict"), "proved");
    assert_eq!(field(&verdicts[1], "run"), "limit");
    assert!(
        out.contains("\"code\":\"LAW002\"") && !out.contains("LAW001"),
        "{out}"
    );
    assert!(!out.contains("internal"), "{out}");
    let (ok, out, _) = rift(&["check"], &dir);
    assert!(!ok, "{out}");
    assert!(out.contains(", 1 of 2 law(s) failed in "), "{out}");
    assert!(!out.contains("proved for every input"), "{out}");
}

/// `a` calls `g(p)` at a `requires` site that is proved only because `count` is a
/// `U8`. `a` names `g` and `source`, and nothing that names `Inner`.
const FAR: &str = "module far

type Inner = record { count: U8 }

type Outer = record { inner: Inner }

function g(p: Outer) -> I64
requires p.inner.count >= 0
{
  return 1
}

function make() -> Outer {
  return Outer { inner: Inner { count: 5 } }
}

function middle() -> Outer {
  return make()
}

function source() -> Outer {
  return middle()
}

function a() -> I64 {
  const p = source()
  return g(p)
}
";

/// `far.a` in one mode: its result, or the message of its run-time error.
fn run_far(ws: &Workspace, native: Native) -> Result<Value, String> {
    let id = ws.lookup("far", "a").unwrap();
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let limits = Limits {
        max_steps: Some(10_000),
        native,
        tasks: 1,
    };
    vm::run(ws, id, Vec::new(), &mut host, limits).map_err(|t| t.message)
}

#[test]
fn a_rebuilt_workspace_keeps_no_flag_of_a_call_whose_proof_an_edit_far_away_took() {
    // The sites a rebuilt workspace takes over (`adopt_stops`) are the ones the typed
    // interpreter and machine code leave checks out for (plan 097). `count` becomes an
    // `I32` that `make` sets to -1, in a file written again through a transaction and
    // in a file changed on the disk; the texts of `a`, of `g`, and of what `a` names
    // stay the same. The call in `a` must run its check in the new workspace.
    let changed = FAR
        .replace("count: U8", "count: I32")
        .replace("count: 5", "count: -1");
    assert_ne!(changed, FAR);
    for how in ["a transaction", "the disk"] {
        let dir = TestDir::with_files("stops-far", &[("far.rift", FAR)]);
        let mut p = Project::load(&dir, 1).unwrap();
        let call = |ws: &Workspace| {
            let a = ws.lookup("far", "a").unwrap();
            let sites = ws.stop_sites(a).unwrap();
            assert_eq!(sites.len(), 1, "{how}: {sites:?}");
            let form = ws.typed(a).unwrap().to_string();
            let line = form.lines().find(|l| l.contains("call far.g(")).unwrap();
            (sites[0].verdict.clone(), line.contains("proved"))
        };
        assert_eq!(call(&p.ws), (Verdict::Proved, true), "{how}");
        for native in [Native::Off, Native::Tir, Native::Typed] {
            assert_eq!(
                run_far(&p.ws, native),
                Ok(Value::Int(1)),
                "{how}, {native:?}"
            );
        }
        if how == "the disk" {
            std::fs::write(dir.join("far.rift"), &changed).unwrap();
            assert!(p.sync().unwrap());
        } else {
            let op = Op::WriteFile {
                file: "far.rift".into(),
                text: changed.clone(),
                expected: p.file_revision("far.rift"),
            };
            let done = p.transact(vec![op], &TxOptions::default()).unwrap();
            assert!(done.committed, "{how}");
        }
        assert!(p.ws.errors().is_empty(), "{how}: {:?}", p.ws.errors());
        let (verdict, flag) = call(&p.ws);
        assert!(verdict != Verdict::Proved && !flag, "{how}: {verdict:?}");
        for native in [Native::Off, Native::Tir, Native::Typed] {
            assert_eq!(
                run_far(&p.ws, native),
                Err("`requires p.inner.count >= 0` failed".to_string()),
                "{how}, {native:?}"
            );
        }
    }
}

#[test]
fn record_fields_are_tracked_through_construction_update_and_field_reads() {
    let src = r#"module rec_proof
proved

type Span2 = record {
  lo: I64
  hi: I64
}

type Boxed = record {
  span: Span2
  tag: I64
}

function make_and_index(items: List<I64>, n: I64) -> I64
requires n >= 0
requires n < list_length<I64>(items)
ensures result >= 0
{
  const s = Span2 { lo: n, hi: list_length<I64>(items) }
  const b = Boxed { span: s, tag: 1 }
  const s2 = Span2 { ..b.span, hi: n }
  const _ = items[s2.lo]
  return b.tag + s2.lo
}
"#;
    let (mut ws, _) = Workspace::build(vec![("rec_proof.rift".into(), src.into())], 1);
    ws.prove_stops();
    let diags: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(
        diags.is_empty(),
        "expected 0 open stops with record field tracking, got: {diags:?}"
    );

    // Negative check: an out-of-bounds record field must stay open.
    let bad = r#"module rec_bad

type Pair = record {
  idx: I64
  val: I64
}

function bad_index(items: List<I64>, i: I64) -> I64 {
  const p = Pair { idx: i, val: 0 }
  return items[p.idx]
}
"#;
    let (mut ws_bad, _) = Workspace::build(vec![("rec_bad.rift".into(), bad.into())], 1);
    ws_bad.prove_stops();
    let f = ws_bad.lookup("rec_bad", "bad_index").unwrap();
    let sites = ws_bad.stop_sites(f).unwrap();
    assert!(
        sites.iter().any(|s| matches!(s.verdict, Verdict::Open(_))),
        "expected open index site for unbounded record field, got: {sites:?}"
    );
}

#[test]
fn laws_prove_pure_callees_by_unfolding_and_recursive_functions_by_induction() {
    let src = r#"module ind_laws

function clamp(x: I64, lo: I64, hi: I64) -> I64
requires lo <= hi
{
  if x < lo {
    return lo
  }
  if x > hi {
    return hi
  }
  return x
}

function abs_safe(x: I64) -> I64
requires x > -9223372036854775807
{
  if x < 0 {
    return -x
  }
  return x
}

function sum_to(n: I64) -> I64
requires n >= 0
requires n <= 200
{
  if n == 0 {
    return 0
  }
  return n + sum_to(n - 1)
}

function fib(n: I64) -> I64
requires n >= 0
requires n <= 20
{
  if n <= 1 {
    return n
  }
  return fib(n - 1) + fib(n - 2)
}

function pow2(n: I64) -> I64
requires n >= 0
requires n <= 20
{
  if n == 0 {
    return 1
  }
  return pow2(n - 1) + pow2(n - 1)
}

function loop_bad(n: I64) -> I64
requires n >= 0
{
  return loop_bad(n)
}

law clamp_in_bounds(x: I64, lo: I64, hi: I64)
requires lo <= hi
{
  const c = clamp(x, lo, hi)
  return c >= lo && c <= hi
}

law clamp_idempotent(x: I64, lo: I64, hi: I64)
requires lo <= hi
{
  const c = clamp(x, lo, hi)
  return clamp(c, lo, hi) == c
}

law abs_nonneg(x: I64)
requires x > -9223372036854775807
{
  return abs_safe(x) >= 0
}

law sum_to_nonneg(n: I64)
requires n >= 0
requires n <= 200
{
  return sum_to(n) >= 0
}

law sum_to_ge_n(n: I64)
requires n >= 0
requires n <= 200
{
  const r = sum_to(n)
  return r >= 0 && r >= n
}

law fib_nonneg(n: I64)
requires n >= 0
requires n <= 20
{
  return fib(n) >= 0
}

law pow2_pos(n: I64)
requires n >= 0
requires n <= 20
{
  return pow2(n) >= 1
}

law bad_fib_pos(n: I64)
requires n >= 0
requires n <= 20
{
  return fib(n) >= 1
}

law bad_nondecreasing(n: I64)
requires n >= 0
{
  return loop_bad(n) >= 1
}

law bad_req_shift(n: I64)
requires n >= 5
requires n <= 200
{
  return sum_to(n) >= 100
}
"#;
    let (mut ws, _) = Workspace::build(vec![("ind_laws.rift".into(), src.into())], 1);
    ws.prove_stops();
    let errs: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != rift::store::PRELUDE_PATH && !rift::diag::is_lint(d.code))
        .collect();
    assert!(errs.is_empty(), "unexpected diagnostics: {errs:?}");

    let law_proved = |name: &str| {
        let id = ws.lookup("ind_laws", name).expect(name);
        let sites = ws.stop_sites(id).expect("sites");
        let law_sites: Vec<_> = sites
            .iter()
            .filter(|s| s.kind == rift::stops::Kind::Law)
            .collect();
        assert!(!law_sites.is_empty(), "{name} has no law site: {sites:?}");
        (
            law_sites.iter().all(|s| s.verdict == Verdict::Proved),
            sites.to_vec(),
        )
    };

    for must_prove in [
        "clamp_in_bounds",
        "clamp_idempotent",
        "abs_nonneg",
        "sum_to_nonneg",
        "sum_to_ge_n",
        "fib_nonneg",
        "pow2_pos",
    ] {
        let (proved, sites) = law_proved(must_prove);
        assert!(
            proved,
            "expected `{must_prove}` to be PROVED, got: {sites:?}"
        );
    }

    for must_not_prove in ["bad_fib_pos", "bad_nondecreasing", "bad_req_shift"] {
        let (proved, sites) = law_proved(must_not_prove);
        assert!(
            !proved,
            "soundness failure: `{must_not_prove}` must NOT be proved, got: {sites:?}"
        );
    }
}

#[test]
fn explicit_lemmas_prove_sites_in_functions_and_chain_in_laws() {
    let src = r#"module lem_ok
proved

function step_up(n: I64) -> I64
requires n >= 0
requires n <= 20
ensures result <= 100
{
  if n == 0 {
    return 1
  }
  const prev = step_up(n - 1)
  if prev < 100 {
    return prev + 1
  }
  return 100
}

function double_step(n: I64) -> I64
requires n >= 0
requires n <= 20
{
  lemma step_up_pos(n)
  return step_up(n) + step_up(n)
}

law step_up_pos(n: I64)
requires n >= 0
requires n <= 20
{
  return step_up(n) >= 1
}

law step_up_nonzero(n: I64)
requires n >= 0
requires n <= 20
{
  lemma step_up_pos(n)
  const r = step_up(n)
  return r != 0
}

law double_step_ge_2(n: I64)
requires n >= 0
requires n <= 20
{
  lemma step_up_pos(n)
  return double_step(n) >= 2
}

law sum_ge_two(a: U8, b: U8)
requires a >= 1
requires b >= 1
{
  return int_of_u8(a) + int_of_u8(b) >= 2
}

function div_before(x: I64, n: I64) -> I64
requires x >= 0
requires x <= 100
requires n >= 0
requires n <= 20
ensures result >= 0
ensures result <= 100
{
  lemma step_up_pos(n)
  return x / step_up(n)
}

function div_after(x: I64, n: I64) -> I64
requires x >= 0
requires x <= 100
requires n >= 0
requires n <= 20
ensures result >= -100
ensures result <= 100
{
  const d = step_up(n)
  lemma step_up_nonzero(n)
  return x / d
}

function div_chained(x: I64, n: I64) -> I64
requires x >= 0
requires x <= 100
requires n >= 0
requires n <= 20
ensures result >= 0
ensures result <= 100
{
  lemma double_step_ge_2(n)
  return x / double_step(n)
}

function div_pure_pred(a: U8, b: U8) -> I64
requires a >= 1
requires b >= 1
ensures result >= 0
ensures result <= 100
{
  lemma sum_ge_two(a, b)
  return 100 / (int_of_u8(a) + int_of_u8(b))
}

function lemma(lemma: I64) -> I64
requires lemma >= 0
requires lemma <= 100
ensures result >= 1
ensures result <= 101
{
  return lemma + 1
}

function run_all() -> I64 {
  const a = div_before(100, 3)
  const b = div_after(100, 3)
  const c = div_chained(100, 3)
  const d = div_pure_pred(2, 3)
  const e = lemma(5)
  return a + b + c + d + e
}

function main() -> Unit {
  const _ = run_all()
}
"#;
    let dir = TestDir::with_files("stops-lemma-ok", &[("lem_ok.rift", src)]);
    let (ok, out, err) = rift(&["check"], &dir);
    assert!(
        ok,
        "expected clean check for proved module with lemmas:\n{out}\n{err}"
    );

    // Formatter round-trip keeps `lemma` statements intact.
    let fmt_out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["fmt", "--check"])
        .arg(dir.join("lem_ok.rift"))
        .output()
        .unwrap();
    assert!(
        fmt_out.status.success(),
        "expected clean fmt:\n{}\n{}",
        String::from_utf8_lossy(&fmt_out.stdout),
        String::from_utf8_lossy(&fmt_out.stderr)
    );

    // Audit-proofs run verifies soundness and zero runtime cost.
    let run_out = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run", "--audit-proofs"])
        .arg(dir.join("lem_ok.rift"))
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "audit-proofs failed:\n{}\n{}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );

    let p = Project::load(&dir, 1).unwrap();
    let run_id = p.ws.lookup("lem_ok", "run_all").unwrap();
    // step_up(3)=4, double_step(3)=8: 100/4=25, 100/4=25, 100/8=12, 100/5=20, 5+1=6 => 88
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let val = vm::run(
            &p.ws,
            run_id,
            Vec::new(),
            &mut host,
            Limits {
                max_steps: Some(50_000),
                native,
                tasks: 1,
            },
        )
        .unwrap();
        assert_eq!(val, Value::Int(88), "mode {native:?}");
    }
}

#[test]
fn unproved_cyclic_and_invalid_lemmas_are_rejected() {
    let src = r#"module lem_bad

function id(n: I64) -> I64 {
  return n
}

function f_cyc(n: I64) -> I64 {
  lemma ind_cyc(n)
  return 100 / n
}

law bad_pos(n: I64) {
  return id(n) >= 1
}

law self_cyc(n: I64) {
  lemma self_cyc(n)
  return id(n) >= 1
}

law mut_a(n: I64) {
  lemma mut_b(n)
  return id(n) >= 1
}

law mut_b(n: I64) {
  lemma mut_a(n)
  return id(n) >= 1
}

law ind_cyc(n: I64) {
  return f_cyc(n) >= 0
}

law req_pos(n: I64)
requires n >= 1
{
  return id(n) >= 1
}

function use_unproved(n: I64) -> I64 {
  lemma bad_pos(n)
  return 100 / id(n)
}

function use_self_cyc(n: I64) -> I64 {
  lemma self_cyc(n)
  return 100 / id(n)
}

function use_mut_cyc(n: I64) -> I64 {
  lemma mut_a(n)
  return 100 / id(n)
}

function use_bad_req(n: I64) -> I64 {
  lemma req_pos(n)
  return 100 / id(n)
}
"#;
    let (mut ws, _) = Workspace::build(vec![("lem_bad.rift".into(), src.into())], 1);
    ws.prove_stops();
    for fname in ["use_unproved", "use_self_cyc", "use_mut_cyc", "use_bad_req"] {
        let id = ws.lookup("lem_bad", fname).unwrap();
        let sites = ws.stop_sites(id).unwrap();
        let div_site = sites
            .iter()
            .find(|s| s.kind == rift::stops::Kind::ZeroDivision)
            .unwrap();
        assert!(
            matches!(div_site.verdict, Verdict::Open(_)),
            "soundness failure: `{fname}` division must stay open, got: {sites:?}"
        );
        let req_open = sites.iter().any(|s| {
            s.kind == rift::stops::Kind::Requires && matches!(s.verdict, Verdict::Open(_))
        });
        assert!(
            req_open,
            "expected open lemma site in `{fname}`, got: {sites:?}"
        );
    }
    for lname in ["self_cyc", "mut_a", "mut_b", "ind_cyc"] {
        let id = ws.lookup("lem_bad", lname).unwrap();
        assert_ne!(
            rift::stops::law::verdict(&ws, id),
            Some(rift::stops::law::LawVerdict::Proved),
            "soundness failure: cyclic law `{lname}` must not be proved"
        );
    }

    // Checker diagnostics: LAW007 (non-law target), TYP002 (arity), EFF001 (effectful arg).
    let bad_chk = r#"module lem_chk

function helper(n: I64) -> I64 {
  return n
}

function noisy() -> I64
effects { io }
{
  print("hi")
  return 1
}

law ok_law(n: I64) {
  return n == n
}

function check_diags() -> I64
effects { io }
{
  lemma helper(1)
  lemma ok_law(1, 2)
  lemma ok_law(noisy())
  return 0
}
"#;
    let (ws_chk, _) = Workspace::build(vec![("lem_chk.rift".into(), bad_chk.into())], 1);
    let codes: Vec<&str> = ws_chk.diagnostics().iter().map(|d| d.code).collect();
    assert!(codes.contains(&"LAW007"), "expected LAW007 in {codes:?}");
    assert!(codes.contains(&"TYP002"), "expected TYP002 in {codes:?}");
    assert!(codes.contains(&"EFF001"), "expected EFF001 in {codes:?}");
}

#[test]
fn lemma_invalidation_tracks_deep_edits_transitively() {
    let base = r#"module lem_deep

function leaf() -> I64 {
  return 1
}

function mid() -> I64 {
  return leaf()
}

function top(n: I64) -> I64 {
  return mid()
}

law l0(n: I64) {
  return leaf() >= 1
}

law l1(n: I64) {
  lemma l0(n)
  return mid() >= 1
}

law l2(n: I64) {
  lemma l1(n)
  return top(n) >= 1
}

function run_div(n: I64) -> I64 {
  lemma l2(n)
  return 100 / top(n)
}
"#;
    let dir = TestDir::with_files("stops-lemma-deep", &[("lem_deep.rift", base)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let run_id = p.ws.lookup("lem_deep", "run_div").unwrap();
    let div_proved = |ws: &Workspace| {
        let sites = ws.stop_sites(run_id).unwrap();
        sites
            .iter()
            .find(|s| s.kind == rift::stops::Kind::ZeroDivision)
            .unwrap()
            .verdict
            == Verdict::Proved
    };
    assert!(
        div_proved(&p.ws),
        "expected initial deep lemma proof to pass"
    );

    // Mutate `leaf()` 4 hops away from `run_div` so `l1` and `l2` become false!
    let broken = base.replace("return 1", "return 0");
    let op = Op::WriteFile {
        file: "lem_deep.rift".into(),
        text: broken,
        expected: p.file_revision("lem_deep.rift"),
    };
    let done = p.transact(vec![op], &TxOptions::default()).unwrap();
    assert!(done.committed);
    assert!(
        !div_proved(&p.ws),
        "soundness failure: editing `leaf()` 4 hops below `lemma l2` must invalidate `run_div`'s division proof"
    );
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let err = vm::run(
            &p.ws,
            run_id,
            vec![Value::Int(5)],
            &mut host,
            Limits {
                max_steps: Some(10_000),
                native,
                tasks: 1,
            },
        )
        .unwrap_err();
        assert!(
            err.message.contains("zero"),
            "expected divide-by-zero in {native:?}, got: {}",
            err.message
        );
    }
}

#[test]
fn lemma_is_zero_cost_in_freestanding_and_aot_c() {
    let src = r#"module lem_sys
profile system
proved

function inc_pos(n: I64) -> I64
requires n >= 0
requires n <= 100
{
  return n + 1
}

law inc_pos_ge_1(n: I64)
requires n >= 0
requires n <= 100
{
  return inc_pos(n) >= 1
}

function compute(n: I64) -> I64
requires n >= 0
requires n <= 100
{
  lemma inc_pos_ge_1(n)
  return 100 / inc_pos(n)
}

function main() -> Unit {
  const _ = compute(3)
}
"#;
    let dir = TestDir::with_files("stops-lemma-sys", &[("lem_sys.rift", src)]);
    let c_path = dir.join("lem_sys.c");
    let res = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["build", "--freestanding", "--emit-c"])
        .arg(&c_path)
        .arg(dir.join("lem_sys.rift"))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&res.stdout);
    let err = String::from_utf8_lossy(&res.stderr);
    assert!(
        res.status.success(),
        "freestanding emit-c failed:\n{out}\n{err}"
    );
    let c_src = std::fs::read_to_string(&c_path).unwrap();
    assert!(
        c_src.contains("compute"),
        "expected emitted compute function in freestanding C:\n{c_src}"
    );
    assert!(
        !c_src.contains("inc_pos_ge_1"),
        "lemma must be erased in freestanding C:\n{c_src}"
    );
}

#[test]
fn erased_lemma_arguments_cannot_narrow_or_mutate_caller_state() {
    let src = r#"module lem_arg_sound

law refl(n: I64) {
  return n == n
}

function liar(x: I64) -> I64
ensures result == x && result > 0
{
  return 1 / 0
}

function div_arg(x: I64) -> I64
requires x >= 0
{
  lemma refl(1 / x)
  return 2 / x
}

function assign_arg() -> I64 {
  var x = 0
  lemma refl(if true { x = 1; 2 } else { 3 })
  return 5 / x
}

function call_arg(x: I64) -> I64
requires x >= 0
{
  lemma refl(liar(x))
  return 2 / x
}
function range_arg(n: I64) -> I64 {
  lemma refl(list_length<I64>(list_range(-9223372036854775808, n)))
  return 1 / n
}

law range_size(n: I64) {
  return list_length<I64>(list_range(-9223372036854775808, n)) <= 9223372036854775807
}

function range_conclusion(n: I64) -> I64 {
  lemma range_size(n)
  return 1 / n
}

law nz_of_ge1(k: I64)
requires k >= 1
{
  return k != 0
}

function safe_arith_and_prelude_args(x: I64, xs: List<I64>) -> I64
requires x >= 0
requires x <= 10
requires list_length<I64>(xs) >= 1
{
  lemma nz_of_ge1(x + 1)
  lemma nz_of_ge1(list_length<I64>(xs))
  return (10 / (x + 1)) + (10 / list_length<I64>(xs))
}
"#;
    let (mut ws, _) = Workspace::build(vec![("lem_arg_sound.rift".into(), src.into())], 1);
    assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
    ws.prove_stops();

    for (fname, args) in [
        ("div_arg", vec![Value::Int(0)]),
        ("assign_arg", vec![]),
        ("call_arg", vec![Value::Int(0)]),
        ("range_arg", vec![Value::Int(0)]),
        ("range_conclusion", vec![Value::Int(0)]),
    ] {
        let id = ws.lookup("lem_arg_sound", fname).unwrap();
        let sites = ws.stop_sites(id).unwrap();
        if fname != "range_conclusion" {
            assert!(
                sites
                    .iter()
                    .any(|s| s.kind == rift::stops::Kind::Requires && s.verdict != Verdict::Proved),
                "expected open lemma argument site in `{fname}`, got: {sites:?}"
            );
        }
        let div_site = sites
            .iter()
            .find(|s| s.kind == rift::stops::Kind::ZeroDivision)
            .unwrap_or_else(|| panic!("missing ZeroDivision site in `{fname}`: {sites:?}"));
        assert_ne!(
            div_site.verdict,
            Verdict::Proved,
            "soundness failure: `{fname}` must not prove division via erased lemma"
        );
        for audit in [false, true] {
            let (mut run_ws, _) =
                Workspace::build(vec![("lem_arg_sound.rift".into(), src.into())], 1);
            if audit {
                run_ws.audit_proofs();
            }
            let run_id = run_ws.lookup("lem_arg_sound", fname).unwrap();
            for native in [Native::Off, Native::Tir, Native::Typed] {
                let mut buf = Vec::new();
                let mut host = LiveHost::new(&mut buf, false);
                let err = vm::run(
                    &run_ws,
                    run_id,
                    args.clone(),
                    &mut host,
                    Limits {
                        max_steps: Some(10_000),
                        native,
                        tasks: 1,
                    },
                )
                .unwrap_err();
                assert!(
                    err.message.contains("zero"),
                    "expected divide-by-zero in `{fname}` ({native:?}, audit={audit}), got: {}",
                    err.message
                );
            }
        }
    }

    // Positive control: total arithmetic and non-allocating prelude calls still work.
    let ok_id = ws
        .lookup("lem_arg_sound", "safe_arith_and_prelude_args")
        .unwrap();
    let ok_sites = ws.stop_sites(ok_id).unwrap();
    assert!(
        ok_sites.iter().all(|s| s.verdict == Verdict::Proved),
        "expected all sites proved in `safe_arith_and_prelude_args`, got: {ok_sites:?}"
    );
}

#[test]
fn erased_lambda_inside_lemma_argument_does_not_crash_tir_or_shift_indices() {
    let src = r#"module lem_lambda

law refl(n: I64) {
  return n == n
}

function run_with_lambdas() -> I64 {
  lemma refl(
    list_length<I64>(
      list_map<I64, I64>(
        [1],
        fn(x: I64) -> I64 { return x }
      )
    )
  )
  const add_one = fn(y: I64) -> I64 { return y + 41 }
  return add_one(1)
}
"#;
    for audit in [false, true] {
        let (mut ws, _) = Workspace::build(vec![("lem_lambda.rift".into(), src.into())], 1);
        assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
        if audit {
            ws.audit_proofs();
        }
        ws.prove_stops();
        let id = ws.lookup("lem_lambda", "run_with_lambdas").unwrap();
        common::assert_lambdas_numbered_as_bytecode(&ws, id);
        for native in [Native::Off, Native::Tir, Native::Typed] {
            let mut buf = Vec::new();
            let mut host = LiveHost::new(&mut buf, false);
            let val = vm::run(
                &ws,
                id,
                vec![],
                &mut host,
                Limits {
                    max_steps: Some(10_000),
                    native,
                    tasks: 1,
                },
            )
            .unwrap_or_else(|e| panic!("failed ({native:?}, audit={audit}): {e:?}"));
            assert_eq!(val, Value::Int(42));
        }
    }
}

#[test]
fn stopping_lemma_requires_cannot_prove_subsequent_sites() {
    let src = r#"module lem_req_stop

law tricky(n: I64)
requires 1 / n >= -1
{
  return n == n
}

function call_zero() -> I64 {
  lemma tricky(0)
  return 1 / 0
}

function call_nonneg(n: I64) -> I64
requires n >= 0
{
  lemma tricky(n)
  return 2 / n
}

law diverging_req(n: I64)
requires (if n > 0 { 1 } else { while true { continue } 1 }) == 1
{
  return n > 0
}

function call_diverging(n: I64) -> I64 {
  lemma diverging_req(n)
  return 7 / n
}

law cyclic_req(n: I64)
requires (if true { lemma cyclic_req(n); 1 } else { 1 }) == 1
{
  return true
}

function call_cyclic() -> I64 {
  lemma cyclic_req(0)
  return 0
}

law safe_tricky(n: I64)
requires n >= 1
requires 1 / n >= -1
{
  return n == n
}

function call_pos(n: I64) -> I64
requires n >= 1
{
  lemma safe_tricky(n)
  return 2 / n
}
"#;
    let (mut ws, _) = Workspace::build(vec![("lem_req_stop.rift".into(), src.into())], 1);
    ws.prove_stops();

    for (fname, args) in [
        ("call_zero", vec![]),
        ("call_nonneg", vec![Value::Int(0)]),
        ("call_diverging", vec![Value::Int(0)]),
    ] {
        let id = ws.lookup("lem_req_stop", fname).unwrap();
        let sites = ws.stop_sites(id).unwrap();
        assert!(
            sites
                .iter()
                .any(|s| s.kind == rift::stops::Kind::Requires && s.verdict != Verdict::Proved),
            "expected unproved lemma requires in `{fname}`, got: {sites:?}"
        );
        let div_site = sites
            .iter()
            .find(|s| s.kind == rift::stops::Kind::ZeroDivision)
            .unwrap();
        assert_ne!(
            div_site.verdict,
            Verdict::Proved,
            "soundness failure: stopping lemma requires proved division in `{fname}`"
        );
        for audit in [false, true] {
            let (mut run_ws, _) =
                Workspace::build(vec![("lem_req_stop.rift".into(), src.into())], 1);
            if audit {
                run_ws.audit_proofs();
            }
            let run_id = run_ws.lookup("lem_req_stop", fname).unwrap();
            for native in [Native::Off, Native::Tir, Native::Typed] {
                let mut buf = Vec::new();
                let mut host = LiveHost::new(&mut buf, false);
                let err = vm::run(
                    &run_ws,
                    run_id,
                    args.clone(),
                    &mut host,
                    Limits {
                        max_steps: Some(10_000),
                        native,
                        tasks: 1,
                    },
                )
                .unwrap_err();
                assert!(
                    err.message.contains("zero"),
                    "expected divide-by-zero in `{fname}` ({native:?}, audit={audit}), got: {}",
                    err.message
                );
            }
        }
    }

    // Recursive lemma in precondition must be rejected without overflowing the stack.
    let cyc_id = ws.lookup("lem_req_stop", "call_cyclic").unwrap();
    let cyc_sites = ws.stop_sites(cyc_id).unwrap();
    assert!(
        cyc_sites
            .iter()
            .any(|s| s.kind == rift::stops::Kind::Requires && s.verdict != Verdict::Proved),
        "expected cyclic lemma precondition to stay open, got: {cyc_sites:?}"
    );

    // Positive control: when `n >= 1`, `1 / n >= -1` is proved safe and true.
    let pos_id = ws.lookup("lem_req_stop", "call_pos").unwrap();
    let pos_sites = ws.stop_sites(pos_id).unwrap();
    assert!(
        pos_sites.iter().all(|s| s.verdict == Verdict::Proved),
        "expected all sites proved in `call_pos`, got: {pos_sites:?}"
    );
}

#[test]
fn record_update_preserves_left_to_right_order_when_field_mutates_base() {
    let src = r#"module rec_order

type Pair = record {
  x: I64,
  y: I64,
}

function zero_pair(inout p: Pair) -> I64 {
  p = Pair { x: 0, y: 4 }
  return 5
}

function block_mutate() -> I64 {
  var p = Pair { x: 1, y: 2 }
  const q = Pair { ..p, y: if true { p = Pair { x: 0, y: 4 }; 5 } else { 6 } }
  return 10 / q.x
}

function inout_mutate() -> I64 {
  var p = Pair { x: 1, y: 2 }
  const q = Pair { ..p, y: zero_pair(inout p) }
  return 10 / q.x
}

law block_mutate_positive() {
  return block_mutate() > 0
}
"#;
    for audit in [false, true] {
        let (mut ws, _) = Workspace::build(vec![("rec_order.rift".into(), src.into())], 1);
        assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
        if audit {
            ws.audit_proofs();
        }
        ws.prove_stops();
        let law_id = ws.lookup("rec_order", "block_mutate_positive").unwrap();
        assert_eq!(
            rift::stops::law::verdict(&ws, law_id),
            Some(rift::stops::law::LawVerdict::Proved),
            "expected `block_mutate_positive` law to be proved"
        );
        for fname in ["block_mutate", "inout_mutate"] {
            let id = ws.lookup("rec_order", fname).unwrap();
            for native in [Native::Off, Native::Tir, Native::Typed] {
                let mut buf = Vec::new();
                let mut host = LiveHost::new(&mut buf, false);
                let val = vm::run(
                    &ws,
                    id,
                    vec![],
                    &mut host,
                    Limits {
                        max_steps: Some(10_000),
                        native,
                        tasks: 1,
                    },
                )
                .unwrap_or_else(|e| panic!("`{fname}` failed ({native:?}, audit={audit}): {e:?}"));
                assert_eq!(
                    val,
                    Value::Int(10),
                    "expected base read before field mutation in `{fname}` ({native:?}, audit={audit})"
                );
            }
        }
    }
}

#[test]
fn call_origin_tracks_pre_mutation_argument_version() {
    let src = r#"module call_origin_order

type Id = nominal I64

function first(a: I64, b: I64) -> I64 {
  return a
}

law good(a: I64, b: I64)
requires a > 0
{
  return first(a, b) > 0
}

function one() -> I64 {
  return 1
}

law one_pos() {
  return one() > 0
}

function bad() -> I64 {
  var x = 0
  const r = first(x, if true { x = 1; 2 } else { 3 })
  lemma good(x, 2)
  return 10 / r
}

function nominal_after() -> I64 {
  const x = Id(one() & 0)
  lemma one_pos()
  return 10 / x.value
}

function nominal_before() -> I64 {
  lemma one_pos()
  const x = Id(one() & 0)
  return 10 / x.value
}

function assign_nested() -> I64 {
  var x = 1
  x = one() & 0
  lemma one_pos()
  return 10 / x
}

function variant_nested() -> I64 {
  const opt = Some(one() & 0)
  lemma one_pos()
  match opt {
    Some(v) => { return 10 / v }
    None => { return 0 }
  }
}
"#;
    let (mut ws, _) = Workspace::build(vec![("call_origin_order.rift".into(), src.into())], 1);
    assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
    ws.prove_stops();
    for fname in [
        "bad",
        "nominal_after",
        "nominal_before",
        "assign_nested",
        "variant_nested",
    ] {
        let id = ws.lookup("call_origin_order", fname).unwrap();
        let sites = ws.stop_sites(id).unwrap();
        let div_site = sites
            .iter()
            .find(|s| s.kind == rift::stops::Kind::ZeroDivision)
            .unwrap();
        assert_ne!(
            div_site.verdict,
            Verdict::Proved,
            "soundness failure in `{fname}`: CallOrigin leaked or mis-versioned: {sites:?}"
        );
        for audit in [false, true] {
            let (mut run_ws, _) =
                Workspace::build(vec![("call_origin_order.rift".into(), src.into())], 1);
            if audit {
                run_ws.audit_proofs();
            }
            let run_id = run_ws.lookup("call_origin_order", fname).unwrap();
            for native in [Native::Off, Native::Tir, Native::Typed] {
                let mut buf = Vec::new();
                let mut host = LiveHost::new(&mut buf, false);
                let err = vm::run(
                    &run_ws,
                    run_id,
                    vec![],
                    &mut host,
                    Limits {
                        max_steps: Some(10_000),
                        native,
                        tasks: 1,
                    },
                )
                .unwrap_err();
                assert!(
                    err.message.contains("zero"),
                    "expected divide-by-zero in `{fname}` ({native:?}, audit={audit}), got: {}",
                    err.message
                );
            }
        }
    }
}

#[test]
fn while_condition_writes_and_inout_persist_in_tir_and_jit() {
    let src = r#"module while_cond_writes

function more(inout x: I64) -> Bool {
  if x <= 0 {
    return false
  }
  x = x - 1
  return true
}

function count_down_inout(n: I64) -> I64 {
  var x = n
  var steps = 0
  while more(inout x) {
    steps = steps + 1
    continue
  }
  return steps
}

function cond_block_write() -> I64 {
  var x = 0
  while (if true { x = x + 1; x < 3 } else { false }) {
    continue
  }
  return x
}

function cond_write_stops_safely() -> I64 {
  var x = 0
  while (if x == 0 { x = 1; true } else { false }) {
    if x == 0 {
      return 1 / 0
    }
    continue
  }
  return x
}

function gate_req_while_cond(inout x: I64) -> Unit
requires (if true {
  while (if true { x = 2; false } else { x = 3; false }) {}
  true
} else { x = 4; true })
{}

function run_gate_req_while_cond() -> I64 {
  var x = 0
  gate_req_while_cond(inout x)
  return x
}
"#;
    for audit in [false, true] {
        let (mut ws, _) = Workspace::build(vec![("while_cond_writes.rift".into(), src.into())], 1);
        assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
        if audit {
            ws.audit_proofs();
        }
        ws.prove_stops();
        let safe_id = ws
            .lookup("while_cond_writes", "cond_write_stops_safely")
            .unwrap();
        let safe_sites = ws.stop_sites(safe_id).unwrap();
        let safe_div = safe_sites
            .iter()
            .find(|s| s.kind == rift::stops::Kind::ZeroDivision)
            .unwrap();
        assert_eq!(
            safe_div.verdict,
            Verdict::Proved,
            "expected unreachable division in `cond_write_stops_safely` to be proved: {safe_sites:?}"
        );
        for (fname, args, expected) in [
            ("count_down_inout", vec![Value::Int(3)], Value::Int(3)),
            ("cond_block_write", vec![], Value::Int(3)),
            ("cond_write_stops_safely", vec![], Value::Int(1)),
            ("run_gate_req_while_cond", vec![], Value::Int(2)),
        ] {
            let id = ws.lookup("while_cond_writes", fname).unwrap();
            for native in [Native::Off, Native::Tir, Native::Typed] {
                let mut buf = Vec::new();
                let mut host = LiveHost::new(&mut buf, false);
                let val = vm::run(
                    &ws,
                    id,
                    args.clone(),
                    &mut host,
                    Limits {
                        max_steps: Some(10_000),
                        native,
                        tasks: 1,
                    },
                )
                .unwrap_or_else(|e| panic!("`{fname}` failed ({native:?}, audit={audit}): {e:?}"));
                assert_eq!(
                    val, expected,
                    "wrong result in `{fname}` ({native:?}, audit={audit})"
                );
            }
        }
    }
}

#[test]
fn spawn_evaluates_arguments_once_before_checking_task_requires() {
    let src = r#"module spawn_eval_once

function need(a: I64, b: I64) -> I64
requires a > 0
{
  return a + b
}

function bad() -> I64 {
  var x = 0
  const t = spawn need(x, if true { x = 1; 2 } else { 3 })
  return wait<I64>(t)
}
"#;
    let (mut ws, _) = Workspace::build(vec![("spawn_eval_once.rift".into(), src.into())], 1);
    assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
    ws.prove_stops();
    let id = ws.lookup("spawn_eval_once", "bad").unwrap();
    let sites = ws.stop_sites(id).unwrap();
    let req_site = sites
        .iter()
        .find(|s| s.kind == rift::stops::Kind::Requires)
        .unwrap_or_else(|| panic!("expected Requires site in `bad`, got: {sites:?}"));
    assert!(
        req_site.in_task,
        "expected spawn Requires site to be marked in_task: {req_site:?}"
    );
    assert_ne!(
        req_site.verdict,
        Verdict::Proved,
        "soundness failure: spawn re-evaluated arguments instead of checking task requires on pre-mutation value: {sites:?}"
    );
    ws.audit_proofs();
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let err = vm::run(
            &ws,
            id,
            vec![],
            &mut host,
            Limits {
                max_steps: Some(10_000),
                native,
                tasks: 2,
            },
        )
        .unwrap_err();
        assert!(
            err.message.contains("requires"),
            "expected task requires failure ({native:?}), got: {}",
            err.message
        );
    }
}

#[test]
fn select_evaluates_all_head_arguments_before_socket_count_assumptions() {
    let src = r#"module select_head_order

function bad(c: Conn, n: I64) -> I64
effects { net, clock }
requires n >= 0
requires n <= 10
{
  select {
    net_read(c, n) as _ => { return 0 }
    after (10 / n) => { return 1 }
  }
}

function bad_udp(u: UdpSocket, n: I64) -> I64
effects { net, clock }
requires n >= 0
requires n <= 10
{
  select {
    udp_recv(u, n) as _ => { return 0 }
    after (10 / n) => { return 1 }
  }
}

function good_after_body(c: Conn, n: I64) -> I64
effects { net, clock }
requires n >= 0
requires n <= 10
{
  select {
    net_read(c, n) as _ => { return 10 / n }
    after 1 => { return 10 / n }
  }
}
"#;
    let (mut ws, _) = Workspace::build(vec![("select_head_order.rift".into(), src.into())], 1);
    assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
    ws.prove_stops();
    for fname in ["bad", "bad_udp"] {
        let id = ws.lookup("select_head_order", fname).unwrap();
        let sites = ws.stop_sites(id).unwrap();
        let div_site = sites
            .iter()
            .find(|s| s.kind == rift::stops::Kind::ZeroDivision)
            .unwrap_or_else(|| panic!("expected ZeroDivision site in `{fname}`, got: {sites:?}"));
        assert_ne!(
            div_site.verdict,
            Verdict::Proved,
            "soundness failure: select assumed socket count >= 1 before evaluating later `after` head in `{fname}`: {sites:?}"
        );
    }
    // Once all heads are validated, arm bodies may rely on the socket count >= 1 fact.
    let good_id = ws.lookup("select_head_order", "good_after_body").unwrap();
    let good_sites = ws.stop_sites(good_id).unwrap();
    let div_sites: Vec<_> = good_sites
        .iter()
        .filter(|s| s.kind == rift::stops::Kind::ZeroDivision)
        .collect();
    assert_eq!(
        div_sites.len(),
        2,
        "expected both select-arm ZeroDivision sites in `good_after_body`: {good_sites:?}"
    );
    assert!(
        div_sites.iter().all(|s| s.verdict == Verdict::Proved),
        "expected arm-body divisions to remain proved after head validation: {good_sites:?}"
    );
}

#[test]
fn warm_cache_lemma_invalidation_drops_stale_typed_and_jit_code() {
    let base = r#"module lem_warm

function leaf() -> I64 {
  return 1
}

function mid() -> I64 {
  return leaf()
}

function top(n: I64) -> I64 {
  return mid()
}

law l0(n: I64) {
  return leaf() >= 1
}

law l1(n: I64) {
  lemma l0(n)
  return mid() >= 1
}

law l2(n: I64) {
  lemma l1(n)
  return top(n) >= 1
}

function run_div(n: I64) -> I64 {
  lemma l2(n)
  return 100 / top(n)
}

function gate(n: I64) -> I64
requires (if true {
  lemma l2(n)
  top(n)
} else { 1 }) >= 1
{
  return n
}

function run_gate(n: I64) -> I64 {
  return gate(n)
}
"#;
    let broken = base.replacen("return 1\n", "return 0\n", 1);
    assert!(
        broken.contains("return 100 / top(n)"),
        "edit must not alter caller source"
    );

    // Case 1: Project::transact after warming Off, Tir, and Typed caches.
    let dir = TestDir::with_files("stops-lemma-warm", &[("lem_warm.rift", base)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let run_id = p.ws.lookup("lem_warm", "run_div").unwrap();
    let gate_caller_id = p.ws.lookup("lem_warm", "run_gate").unwrap();
    assert!(
        p.ws.stop_sites(run_id)
            .unwrap()
            .iter()
            .any(|s| s.kind == rift::stops::Kind::ZeroDivision && s.verdict == Verdict::Proved),
        "expected initial division proof in `run_div`"
    );
    assert!(
        p.ws.stop_sites(gate_caller_id)
            .unwrap()
            .iter()
            .any(|s| s.kind == rift::stops::Kind::Requires && s.verdict == Verdict::Proved),
        "expected initial contract-caller proof in `run_gate`"
    );
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let val = vm::run(
            &p.ws,
            run_id,
            vec![Value::Int(5)],
            &mut host,
            Limits {
                max_steps: Some(10_000),
                native,
                tasks: 1,
            },
        )
        .unwrap();
        assert_eq!(val, Value::Int(100));
        let mut buf2 = Vec::new();
        let mut host2 = LiveHost::new(&mut buf2, false);
        let gval = vm::run(
            &p.ws,
            gate_caller_id,
            vec![Value::Int(5)],
            &mut host2,
            Limits {
                max_steps: Some(10_000),
                native,
                tasks: 1,
            },
        )
        .unwrap();
        assert_eq!(gval, Value::Int(5));
    }
    let op = Op::WriteFile {
        file: "lem_warm.rift".into(),
        text: broken,
        expected: p.file_revision("lem_warm.rift"),
    };
    let done = p.transact(vec![op], &TxOptions::default()).unwrap();
    assert!(done.committed);
    assert!(
        p.ws.stop_sites(run_id)
            .unwrap()
            .iter()
            .any(|s| s.kind == rift::stops::Kind::ZeroDivision && s.verdict != Verdict::Proved),
        "expected division site in `run_div` to reopen after leaf edit"
    );
    assert!(
        p.ws.stop_sites(gate_caller_id)
            .unwrap()
            .iter()
            .any(|s| s.kind == rift::stops::Kind::Requires && s.verdict != Verdict::Proved),
        "expected contract-caller `Requires` site in `run_gate` to reopen after leaf edit"
    );
    for native in [Native::Off, Native::Tir, Native::Typed] {
        let mut buf = Vec::new();
        let mut host = LiveHost::new(&mut buf, false);
        let err = vm::run(
            &p.ws,
            run_id,
            vec![Value::Int(5)],
            &mut host,
            Limits {
                max_steps: Some(10_000),
                native,
                tasks: 1,
            },
        )
        .unwrap_err();
        assert!(
            err.message.contains("zero"),
            "stale warm cache in Project::transact `run_div` ({native:?}), got: {}",
            err.message
        );
        let mut buf2 = Vec::new();
        let mut host2 = LiveHost::new(&mut buf2, false);
        let gerr = vm::run(
            &p.ws,
            gate_caller_id,
            vec![Value::Int(5)],
            &mut host2,
            Limits {
                max_steps: Some(10_000),
                native,
                tasks: 1,
            },
        )
        .unwrap_err();
        assert!(
            gerr.message.contains("requires"),
            "stale warm cache in Project::transact `run_gate` ({native:?}), got: {}",
            gerr.message
        );
    }

    // Case 2: Direct incremental `Workspace::replace_def` on `leaf()` only (caller source
    // untouched), both with and without `audit_proofs`, covering both direct lemma user
    // (`run_div`) and caller of a contract using a lemma (`run_gate`).
    for audit in [false, true] {
        let (mut ws, _) = Workspace::build(vec![("lem_warm.rift".into(), base.into())], 1);
        if audit {
            ws.audit_proofs();
        }
        let leaf_id = ws.lookup("lem_warm", "leaf").unwrap();
        let run_id = ws.lookup("lem_warm", "run_div").unwrap();
        let gate_caller_id = ws.lookup("lem_warm", "run_gate").unwrap();
        assert!(!ws.proofs(run_id).is_empty());
        assert!(!ws.proofs(gate_caller_id).is_empty());
        for native in [Native::Off, Native::Tir, Native::Typed] {
            let mut buf = Vec::new();
            let mut host = LiveHost::new(&mut buf, false);
            assert_eq!(
                vm::run(
                    &ws,
                    run_id,
                    vec![Value::Int(5)],
                    &mut host,
                    Limits {
                        max_steps: Some(10_000),
                        native,
                        tasks: 1,
                    },
                )
                .unwrap(),
                Value::Int(100)
            );
            let mut buf2 = Vec::new();
            let mut host2 = LiveHost::new(&mut buf2, false);
            assert_eq!(
                vm::run(
                    &ws,
                    gate_caller_id,
                    vec![Value::Int(5)],
                    &mut host2,
                    Limits {
                        max_steps: Some(10_000),
                        native,
                        tasks: 1,
                    },
                )
                .unwrap(),
                Value::Int(5)
            );
        }
        ws.replace_def(
            leaf_id,
            "function leaf() -> I64 {\n  return 0\n}".to_string(),
        );
        for native in [Native::Off, Native::Tir, Native::Typed] {
            let mut buf = Vec::new();
            let mut host = LiveHost::new(&mut buf, false);
            let err = vm::run(
                &ws,
                run_id,
                vec![Value::Int(5)],
                &mut host,
                Limits {
                    max_steps: Some(10_000),
                    native,
                    tasks: 1,
                },
            )
            .unwrap_err();
            assert!(
                err.message.contains("zero"),
                "stale warm cache in replace_def `run_div` ({native:?}, audit={audit}), got: {}",
                err.message
            );
            let mut buf2 = Vec::new();
            let mut host2 = LiveHost::new(&mut buf2, false);
            let gerr = vm::run(
                &ws,
                gate_caller_id,
                vec![Value::Int(5)],
                &mut host2,
                Limits {
                    max_steps: Some(10_000),
                    native,
                    tasks: 1,
                },
            )
            .unwrap_err();
            assert!(
                gerr.message.contains("requires"),
                "stale warm cache in replace_def `run_gate` ({native:?}, audit={audit}), got: {}",
                gerr.message
            );
        }
    }
}

#[test]
fn induction_requires_a_single_common_decreasing_measure() {
    let src = r#"module ind_wf

function ping(a: I64, b: I64) -> I64 {
  if a > 0 {
    return ping(0, 1)
  }
  if b > 0 {
    return ping(1, 0)
  }
  return 1
}

law bad_ping(a: I64, b: I64)
requires a >= 0
requires b >= 0
{
  return ping(a, b) > 0
}

function down_first(n: I64, acc: I64) -> I64
requires n >= 0
requires acc >= 0
{
  if n == 0 {
    return acc
  }
  return down_first(n - 1, acc)
}

law ok_first(n: I64, acc: I64)
requires n >= 0
requires acc >= 0
{
  return down_first(n, acc) >= 0
}

function down_second(acc: I64, n: I64) -> I64
requires acc >= 0
requires n >= 0
{
  if n == 0 {
    return acc
  }
  return down_second(acc, n - 1)
}

law ok_second(acc: I64, n: I64)
requires acc >= 0
requires n >= 0
{
  return down_second(acc, n) >= 0
}

function multi_branch(n: I64, a: I64, b: I64) -> I64
requires n >= 0
requires a >= 0
requires b >= 0
{
  if n == 0 {
    return 1
  }
  if a > 0 {
    return multi_branch(n - 1, a - 1, b)
  }
  if b > 0 {
    return multi_branch(n - 1, a, b - 1)
  }
  return 1
}

law ok_multi_branch(n: I64, a: I64, b: I64)
requires n >= 0
requires a >= 0
requires b >= 0
{
  return multi_branch(n, a, b) >= 1
}

function rec_stop(n: I64) -> I64 {
  if n <= 0 {
    return 1
  }
  return rec_stop(n - 1)
}

law bad_req_stop(n: I64)
requires n >= 0
requires 1 / n >= -1
{
  return rec_stop(n) >= 1
}
"#;
    let (mut ws, _) = Workspace::build(vec![("ind_wf.rift".into(), src.into())], 1);
    assert!(ws.diagnostics().is_empty(), "{:?}", ws.diagnostics());
    ws.prove_stops();

    // `ping` has zero arithmetic stop sites, so `bad_ping` fails strictly on its `Kind::Law`
    // return site because no single measure decreases on both recursive edges.
    let ping_fn_id = ws.lookup("ind_wf", "ping").unwrap();
    assert!(
        ws.stop_sites(ping_fn_id)
            .unwrap()
            .iter()
            .all(|s| s.verdict == Verdict::Proved),
        "expected `ping` body itself to have no open sites"
    );
    let ping_id = ws.lookup("ind_wf", "bad_ping").unwrap();
    let ping_sites = ws.stop_sites(ping_id).unwrap();
    assert!(
        ping_sites
            .iter()
            .filter(|s| s.kind != rift::stops::Kind::Law)
            .all(|s| s.verdict == Verdict::Proved),
        "expected only the Law site to fail in `bad_ping`, got: {ping_sites:?}"
    );
    assert!(
        ping_sites
            .iter()
            .any(|s| s.kind == rift::stops::Kind::Law && s.verdict != Verdict::Proved),
        "soundness failure: non-well-founded ping-pong recursion must leave Law site open: {ping_sites:?}"
    );
    assert_ne!(
        rift::stops::law::verdict(&ws, ping_id),
        Some(rift::stops::law::LawVerdict::Proved)
    );

    // Inspect the `Kind::Law` return site directly for the stopping recursive precondition.
    let bad_req_id = ws.lookup("ind_wf", "bad_req_stop").unwrap();
    let bad_req_sites = ws.stop_sites(bad_req_id).unwrap();
    assert!(
        bad_req_sites
            .iter()
            .any(|s| s.kind == rift::stops::Kind::Law && s.verdict != Verdict::Proved),
        "soundness failure: recursive law with stopping requires must leave Law site open: {bad_req_sites:?}"
    );
    assert_ne!(
        rift::stops::law::verdict(&ws, bad_req_id),
        Some(rift::stops::law::LawVerdict::Proved)
    );

    for ok_law in ["ok_first", "ok_second", "ok_multi_branch"] {
        let id = ws.lookup("ind_wf", ok_law).unwrap();
        assert_eq!(
            rift::stops::law::verdict(&ws, id),
            Some(rift::stops::law::LawVerdict::Proved),
            "valid single-measure recursive law `{ok_law}` should still be proved"
        );
    }
}

#[test]
fn prover_p2_precision_and_json_part_field() {
    let src = r#"module p2_prec

function div_twice(x: I64) -> I64 {
  const _ = 10 / x
  return 20 / x
}

function min_div_dead() -> I64 {
  const _ = -9223372036854775808 / -1
  return 1 / 0
}

function rem_checked_min_impossible() -> I64 {
  match int_rem_checked(-9223372036854775808, -1) {
    Some(v) => { return 1 / v }
    None => { return 0 }
  }
}

function or_pattern_refines_both_arm_and_rest(x: I64) -> I64 {
  match x {
    0 | 1 => { return 0 }
    _ => { return 10 / x }
  }
}

function or_pattern_joins_arm_state(x: I64) -> I64 {
  match x {
    1 | 2 => { return 10 / x }
    _ => { return 0 }
  }
}

function try_on_known_ok(inout ok: I64) -> Result<I64, I64>
ensures ok == 1
{
  ok = 0
  const r: Result<I64, I64> = Ok(5)
  const x = r?
  ok = 1
  return Ok(x)
}

function need_two(a: I64, b: I64) -> I64
requires a > 0
requires b > 0
{
  return a + b
}

function call_need_two(a: I64, b: I64) -> I64 {
  return need_two(a, b)
}
"#;
    let dir = TestDir::with_files("stops-p2-prec", &[("p2_prec.rift", src)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let ws = &p.ws;
    let non_stp002: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.code != "STP002")
        .collect();
    assert!(non_stp002.is_empty(), "{non_stp002:?}");

    // P2-17: second division by unconstrained `x` is proved via `assume_ne`.
    let div_twice_id = ws.lookup("p2_prec", "div_twice").unwrap();
    let div_twice_sites: Vec<_> = ws
        .stop_sites(div_twice_id)
        .unwrap()
        .iter()
        .filter(|s| s.kind == rift::stops::Kind::ZeroDivision)
        .collect();
    assert_eq!(div_twice_sites.len(), 2);
    assert_ne!(div_twice_sites[0].verdict, Verdict::Proved);
    assert_eq!(div_twice_sites[1].verdict, Verdict::Proved);

    // P2-18: guaranteed `MIN / -1` kills subsequent path; `int_rem_checked(MIN, -1)` has `Some(Never)`.
    let min_dead_id = ws.lookup("p2_prec", "min_div_dead").unwrap();
    let min_dead_sites = ws.stop_sites(min_dead_id).unwrap();
    let dead_zero_div: Vec<_> = min_dead_sites
        .iter()
        .filter(|s| s.kind == rift::stops::Kind::ZeroDivision)
        .collect();
    assert_eq!(dead_zero_div.len(), 2);
    assert_eq!(dead_zero_div[1].verdict, Verdict::Proved);

    let rem_id = ws.lookup("p2_prec", "rem_checked_min_impossible").unwrap();
    assert!(
        ws.stop_sites(rem_id)
            .unwrap()
            .iter()
            .all(|s| s.verdict == Verdict::Proved),
        "expected dead Some branch of int_rem_checked(MIN, -1) to be proved"
    );

    // P2-19: `PatKind::Or` refines both arm and rest; `Try` skips impossible `Err(Never)` return.
    for fname in [
        "or_pattern_refines_both_arm_and_rest",
        "or_pattern_joins_arm_state",
        "try_on_known_ok",
    ] {
        let id = ws.lookup("p2_prec", fname).unwrap();
        let sites = ws.stop_sites(id).unwrap();
        assert!(
            sites.iter().all(|s| s.verdict == Verdict::Proved),
            "expected all sites proved in `{fname}`, got: {sites:?}"
        );
    }

    // P2-21: `rift_stops` JSON includes `part` distinguishing multiple `requires` clauses.
    let report = tool(&mut p, "rift_stops", r#"{"fn":"call_need_two"}"#);
    let Some(Json::Array(sites)) = report.get("sites") else {
        panic!("expected sites array: {report}");
    };
    let req_parts: Vec<_> = sites
        .iter()
        .filter(|s| s.get("kind") == Some(&Json::Str("requires".into())))
        .map(|s| s.get("part").map(Json::to_string))
        .collect();
    assert_eq!(
        req_parts,
        vec![Some("0".into()), Some("1".into())],
        "expected distinct part indices for multi-clause requires in JSON: {sites:?}"
    );
}

#[test]
fn a_check_decides_the_sites_of_a_function_that_its_examples_run_once() {
    let source = |k: u32| {
        format!(
            "module m\n\nfunction next(n: I64) -> I64\nexample next(1) == {}\n{{\n  return n + {k}\n}}\n\nfunction twice(n: I64) -> I64\nexample twice(1) == {}\n{{\n  return next(next(n))\n}}\n",
            1 + k,
            1 + 2 * k
        )
    };
    let d = TestDir::new("stops-once");
    std::fs::write(d.join("m.rift"), source(1)).unwrap();
    let mut p = Project::load(&d, 1).unwrap();
    assert_eq!(p.ws.example_counts(), (2, 0));
    assert_eq!(p.ws.stops_decided_for_code(), 0);
    // A save made outside Rift, which is applied in place.
    std::fs::write(d.join("m.rift"), source(20)).unwrap();
    p.sync().unwrap();
    assert_eq!(p.ws.example_counts(), (2, 0));
    assert_eq!(p.ws.stops_decided_for_code(), 0);
}
