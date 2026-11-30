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
