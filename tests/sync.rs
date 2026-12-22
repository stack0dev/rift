//! Saves made outside Rift (plan 106). `Project::sync` takes a save that changes
//! definitions inside the project's files in place, and every other change by a rebuild
//! from the disk. Each test here makes the same saves in two copies of a project, syncs
//! one as `sync` does and the other by a rebuild, as before plan 106, and compares the
//! two after every save: what the workspace answers, the snapshot, every revision, and
//! the answers of the tools.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use common::TestDir;
use rift::json::{self, Json};
use rift::project::{Op, Project, SyncStats, TxOptions};
use rift::synth::Rng;

/// Two copies of one project. `p[0]` syncs in place and `p[1]` by a rebuild.
struct Twins {
    p: Vec<Project>,
    dirs: [TestDir; 2],
    /// Every name a definition had at some comparison, so that the revisions of names
    /// that are gone are compared too.
    seen: BTreeSet<String>,
}

/// The names of the project's definitions, as `module.name`.
fn names(p: &Project) -> Vec<String> {
    (0..p.ws.headers.len() as u32)
        .filter(|&id| {
            p.ws.headers[id as usize]
                .as_ref()
                .is_some_and(|h| Some(h.module) != p.ws.prelude)
        })
        .map(|id| p.ws.qualified_name(id))
        .collect()
}

fn tool(p: &mut Project, name: &str, args: &str) -> String {
    match rift::tools::call(p, name, &json::parse(args).unwrap(), "test") {
        Ok(answer) => answer.to_string(),
        Err(e) => format!("error: {e}"),
    }
}

impl Twins {
    fn new(files: &[(&str, &str)]) -> Twins {
        let dirs = [
            TestDir::with_files("sync-in-place", files),
            TestDir::with_files("sync-rebuild", files),
        ];
        let p = dirs.iter().map(|d| Project::load(d, 2).unwrap()).collect();
        let mut twins = Twins {
            p,
            dirs,
            seen: BTreeSet::new(),
        };
        twins.compare("the start");
        twins
    }

    /// Writes a file in both copies, as an editor does.
    fn save(&self, rel: &str, text: &str) {
        for d in &self.dirs {
            let path = d.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    fn remove(&self, rel: &str) {
        for d in &self.dirs {
            fs::remove_file(d.join(rel)).unwrap();
        }
    }

    /// Syncs both copies and compares them. Returns what the sync in place did.
    fn sync(&mut self, what: &str) -> SyncStats {
        match self.try_sync() {
            Ok(did) => did,
            Err(e) => panic!("{what}: {e}"),
        }
    }

    /// `sync`, with the difference as an error.
    fn try_sync(&mut self) -> Result<SyncStats, String> {
        let before = self.p[0].sync_stats();
        let a = self.p[0].sync()?;
        let b = self.p[1].sync_by_rebuild()?;
        if a != b {
            return Err(format!("whether anything changed: {a} against {b}"));
        }
        self.check()?;
        let after = self.p[0].sync_stats();
        Ok(SyncStats {
            rebuilds: after.rebuilds - before.rebuilds,
            in_place: after.in_place - before.in_place,
            definitions: after.definitions - before.definitions,
            signatures: after.signatures - before.signatures,
            bodies: after.bodies - before.bodies,
        })
    }

    fn compare(&mut self, what: &str) {
        if let Err(e) = self.check() {
            panic!("{what}: {e}");
        }
    }

    /// The first difference between the two copies, and between the first and a
    /// workspace built now from its files on disk.
    fn check(&mut self) -> Result<(), String> {
        let (a, b) = self.p.split_at_mut(1);
        let (a, b) = (&mut a[0], &mut b[0]);
        if let Some(d) = a.differs_from_rebuild()? {
            return Err(format!("against a build from the disk: {d}"));
        }
        if let Some(d) = a.ws.differs_from(&b.ws) {
            return Err(format!("against the copy that rebuilds: {d}"));
        }
        if a.snapshot != b.snapshot {
            return Err(format!("snapshot {} against {}", a.snapshot, b.snapshot));
        }
        let now = names(b);
        self.seen.extend(now.iter().cloned());
        for name in &self.seen {
            if a.revision(name) != b.revision(name) {
                return Err(format!(
                    "the revision of `{name}`: {:?} against {:?}",
                    a.revision(name),
                    b.revision(name)
                ));
            }
        }
        let files = b.file_texts();
        if a.file_texts() != files {
            return Err("the texts of the files".into());
        }
        for (path, _) in &files {
            if a.file_revision(path) != b.file_revision(path) {
                return Err(format!(
                    "the revision of `{path}`: {:?} against {:?}",
                    a.file_revision(path),
                    b.file_revision(path)
                ));
            }
        }
        let all = r#"{"limit":100000}"#;
        let mut asked = vec![
            ("rift_diagnostics", all.to_string()),
            ("rift_search", all.to_string()),
            ("rift_status", "{}".to_string()),
            ("rift_stops", all.to_string()),
            (
                "rift_stops",
                r#"{"limit":100000,"prelude":true}"#.to_string(),
            ),
            ("rift_migrations", "{}".to_string()),
        ];
        for (path, _) in &files {
            asked.push(("rift_read", format!(r#"{{"file":"{path}"}}"#)));
        }
        for name in &now {
            asked.push(("rift_read", format!(r#"{{"symbols":["{name}"]}}"#)));
            asked.push(("rift_context", format!(r#"{{"symbol":"{name}"}}"#)));
            asked.push(("rift_references", format!(r#"{{"symbol":"{name}"}}"#)));
            asked.push(("rift_impact", format!(r#"{{"symbol":"{name}"}}"#)));
        }
        for (name, args) in asked {
            // `rift_status` has the project's folder, which is another for each copy.
            let (ra, rb) = (a.root.display().to_string(), b.root.display().to_string());
            let x = tool(a, name, &args).replace(&ra, "");
            let y = tool(b, name, &args).replace(&rb, "");
            if x != y {
                return Err(format!("{name} {args}: {x} against {y}"));
            }
        }
        Ok(())
    }

    fn codes(&self) -> Vec<&'static str> {
        self.p[0].diagnostics().iter().map(|d| d.code).collect()
    }
}

/// A file from its lines before the first definition and its definitions, with one
/// blank line between them.
fn file(preamble: &str, defs: &[&str]) -> String {
    format!("{preamble}\n{}", defs.join("\n"))
}

const SHAPE: &str = "type Shape = union {\n  Dot\n  Box(I64)\n}\n";
const DOUBLE: &str =
    "function double(n: I64) -> I64\nexample double(2) == 4\n{\n  return n * 2\n}\n";
const AREA: &str = "function area(s: Shape) -> I64\n{\n  match s {\n    Shape.Dot => {\n      return 0\n    }\n    Shape.Box(n) => {\n      return double(n)\n    }\n  }\n}\n";
const LAW: &str =
    "law double_adds(n: I64)\nrequires n > -1000 && n < 1000\n{\n  return double(n) == n + n\n}\n";
const TRIPLE: &str = "function triple(n: I64) -> I64\n{\n  return n * 3\n}\n";
const SIZE: &str = "function size(n: I64) -> I64\nexample size(2) == 4\n{\n  return util.area(util.Shape.Box(n))\n}\n";
const TOTAL: &str =
    "function total(a: I64, b: I64) -> I64\n{\n  return util.double(a) + util.triple(b)\n}\n";
const MAIN: &str =
    "function main() -> Unit\neffects { io }\n{\n  print(text_of_int(total(1, 2)))\n}\n";
const FIRST: &str = "function first() -> I64\n{\n  return 1\n}\n";

fn util() -> String {
    file("module util\n", &[SHAPE, DOUBLE, AREA, LAW])
}

fn more() -> String {
    file("module util\n", &[TRIPLE])
}

fn shop() -> String {
    file("module shop\nimport util\n", &[SIZE, TOTAL, MAIN])
}

/// The project of most tests here: a module in two files and a module that uses it.
fn twins() -> Twins {
    let t = Twins::new(&[
        ("util.rift", &util()),
        ("more.rift", &more()),
        ("shop.rift", &shop()),
    ]);
    assert_eq!(t.codes(), Vec::<&str>::new(), "{:#?}", t.p[0].diagnostics());
    t
}

/// Asserts that the sync changed `definitions` definitions in place.
#[track_caller]
fn in_place(did: SyncStats, definitions: u64) {
    assert_eq!(
        (did.rebuilds, did.in_place, did.definitions),
        (0, 1, definitions),
        "{did:?}"
    );
}

/// Asserts that the sync built the workspace again.
#[track_caller]
fn rebuilt(did: SyncStats) {
    assert_eq!((did.rebuilds, did.in_place), (1, 0), "{did:?}");
}

#[test]
fn a_body_change_checks_one_body_again() {
    let mut t = twins();
    let stops = t.p[0].ws.stops_decided();
    t.save("util.rift", &util().replace("n * 2", "n + n"));
    let did = t.sync("a body change");
    in_place(did, 1);
    assert_eq!((did.signatures, did.bodies), (1, 1));
    assert_eq!(t.codes(), Vec::<&str>::new());
    // The sites of `double` and of what names it, and nothing else.
    let decided = t.p[0].ws.stops_decided() - stops;
    assert!((1..=6).contains(&decided), "{decided}");
    assert_eq!(t.p[0].revision("util.double"), Some(1));
    assert_eq!(t.p[0].revision("util.area"), Some(0));
    assert_eq!(t.p[0].file_revision("util.rift"), Some(1));
    assert_eq!(t.p[0].file_revision("shop.rift"), Some(0));
}

#[test]
fn a_signature_change_checks_the_callers_in_other_files_again() {
    let mut t = twins();
    t.save(
        "util.rift",
        &util().replace("double(n: I64)", "double(n: I64, k: I64)"),
    );
    let did = t.sync("a signature change");
    in_place(did, 1);
    // `double`, and `area`, the law, and `shop.total`, which call it.
    assert!(did.bodies >= 4, "{did:?}");
    assert!(t.codes().contains(&"TYP004") || !t.codes().is_empty());
    let broken = t.codes().len();

    // The callers follow, in three files, in one save.
    let fixed = util()
        .replace("double(n: I64)", "double(n: I64, k: I64)")
        .replace("example double(2) == 4", "example double(2, 0) == 4")
        .replace("return double(n)\n", "return double(n, 0)\n")
        .replace("double(n) == n + n", "double(n, 0) == n + n");
    t.save("util.rift", &fixed);
    t.save(
        "shop.rift",
        &shop().replace("util.double(a)", "util.double(a, 0)"),
    );
    let did = t.sync("the callers follow");
    assert_eq!((did.rebuilds, did.in_place), (0, 1));
    assert!(broken > 0);
    assert_eq!(t.codes(), Vec::<&str>::new(), "{:#?}", t.p[0].diagnostics());
}

#[test]
fn a_definition_added_at_the_start_the_middle_and_the_end_is_inserted_there() {
    let mut t = twins();
    t.save(
        "util.rift",
        &file("module util\n", &[FIRST, SHAPE, DOUBLE, AREA, LAW]),
    );
    in_place(t.sync("added at the start"), 1);
    let second = FIRST.replace("first", "second");
    t.save(
        "util.rift",
        &file("module util\n", &[FIRST, SHAPE, &second, DOUBLE, AREA, LAW]),
    );
    in_place(t.sync("added in the middle"), 1);
    let last = FIRST.replace("first", "last");
    t.save(
        "util.rift",
        &file(
            "module util\n",
            &[FIRST, SHAPE, &second, DOUBLE, AREA, LAW, &last],
        ),
    );
    // The definition before it gets a blank line after it, so its text changes too.
    in_place(t.sync("added at the end"), 2);
    assert_eq!(t.codes(), Vec::<&str>::new());
    let text = t.p[0].ws.file_text(t.p[0].ws.file_id("util.rift").unwrap());
    assert!(text.ends_with(&last) && text.starts_with("module util\n\nfunction first"));
}

#[test]
fn a_definition_removed_leaves_its_callers_with_an_error() {
    let mut t = twins();
    t.save("more.rift", "module util\n\n");
    in_place(t.sync("removed"), 1);
    assert_eq!(t.p[0].resolve("util.triple"), None);
    assert_eq!(t.p[0].revision("util.triple"), None);
    assert!(!t.codes().is_empty());
    t.save("more.rift", &more());
    in_place(t.sync("back"), 1);
    assert_eq!(t.codes(), Vec::<&str>::new());
}

#[test]
fn two_definitions_swapped_keep_their_ids() {
    let mut t = twins();
    let (double, area) = (t.p[0].resolve("util.double"), t.p[0].resolve("util.area"));
    t.save(
        "util.rift",
        &file("module util\n", &[SHAPE, AREA, DOUBLE, LAW]),
    );
    // One of the two stays and the other moves around it.
    in_place(t.sync("swapped"), 1);
    assert_eq!(
        (t.p[0].resolve("util.double"), t.p[0].resolve("util.area")),
        (double, area)
    );
    // The text did not change, so the revisions did not.
    assert_eq!(t.p[0].revision("util.double"), Some(0));
    assert_eq!(t.p[0].revision("util.area"), Some(0));
    assert_eq!(t.p[0].file_revision("util.rift"), Some(1));
    assert_eq!(t.codes(), Vec::<&str>::new());
}

#[test]
fn of_two_definitions_with_one_name_the_first_in_the_file_owns_it_after_a_swap() {
    let mut t = twins();
    let other = DOUBLE.replace("n * 2", "n + n");
    t.save(
        "util.rift",
        &file("module util\n", &[SHAPE, DOUBLE, &other, AREA, LAW]),
    );
    in_place(t.sync("a second definition of the name"), 1);
    assert!(t.codes().contains(&"NAM002"), "{:?}", t.codes());
    let owner = t.p[0].resolve("util.double").unwrap();
    assert!(t.p[0].ws.def_text(owner).contains("n * 2"));
    t.save(
        "util.rift",
        &file("module util\n", &[SHAPE, &other, DOUBLE, AREA, LAW]),
    );
    in_place(t.sync("the two swapped"), 1);
    assert!(t.codes().contains(&"NAM002"), "{:?}", t.codes());
    let owner = t.p[0].resolve("util.double").unwrap();
    assert!(t.p[0].ws.def_text(owner).contains("n + n"));
    assert_eq!(t.p[0].revision("util.double"), Some(2));
}

#[test]
fn a_renamed_definition_is_a_new_one_and_the_old_name_is_gone() {
    let mut t = twins();
    t.save(
        "util.rift",
        &util().replace("function double(", "function twice("),
    );
    in_place(t.sync("renamed"), 2);
    assert_eq!(t.p[0].revision("util.double"), None);
    assert_eq!(t.p[0].revision("util.twice"), Some(1));
    assert!(!t.codes().is_empty());
    t.save("util.rift", &util());
    in_place(t.sync("renamed back"), 2);
    assert_eq!(t.p[0].revision("util.double"), Some(2));
    assert_eq!(t.codes(), Vec::<&str>::new());
}

#[test]
fn a_definition_moved_to_another_file_in_one_save_is_taken_in_place() {
    let mut t = twins();
    // To the other file of its module: nothing breaks.
    t.save(
        "util.rift",
        &file("module util\n", &[SHAPE, DOUBLE, TRIPLE, AREA, LAW]),
    );
    t.save("more.rift", "module util\n\n");
    in_place(t.sync("moved inside the module"), 2);
    assert_eq!(t.codes(), Vec::<&str>::new());
    // The text is the same, so the revision is.
    assert_eq!(t.p[0].revision("util.triple"), Some(0));

    // To a file of another module: the callers that name it by its module break.
    t.save("util.rift", &util());
    t.save(
        "shop.rift",
        &file("module shop\nimport util\n", &[SIZE, TRIPLE, TOTAL, MAIN]),
    );
    in_place(t.sync("moved to another module"), 2);
    assert_eq!(t.p[0].revision("util.triple"), None);
    assert_eq!(t.p[0].revision("shop.triple"), Some(2));
    assert!(!t.codes().is_empty());
}

#[test]
fn a_type_that_other_files_use_changes_in_place() {
    let mut t = twins();
    t.save(
        "util.rift",
        &util().replace("Box(I64)", "Box(I64)\n  Line(I64)"),
    );
    in_place(t.sync("a case added"), 1);
    assert!(!t.codes().is_empty(), "the match of `area` misses a case");
    t.save("util.rift", &util().replace("Box(I64)", "Box(Text)"));
    in_place(t.sync("a case's type changed"), 1);
    let files: BTreeSet<String> = (t.p[0].diagnostics().iter())
        .map(|d| d.at.file.clone())
        .collect();
    assert!(
        files.contains("util.rift") && files.contains("shop.rift"),
        "{files:?}"
    );
    t.save("util.rift", &util());
    in_place(t.sync("the type as it was"), 1);
    assert_eq!(t.codes(), Vec::<&str>::new());
}

#[test]
fn a_changed_example_and_a_changed_law_run_again() {
    let mut t = twins();
    let examples = t.p[0].ws.examples_executed();
    t.save(
        "util.rift",
        &util().replace("double(2) == 4", "double(2) == 5"),
    );
    in_place(t.sync("an example made false"), 1);
    assert_eq!(t.codes(), vec!["EXA001"]);
    // The example of `double`, and that of `shop.size`, which reaches `double`: its
    // results were kept for other texts.
    let ran = t.p[0].ws.examples_executed() - examples;
    assert!((1..=2).contains(&ran), "{ran}");

    let laws = t.p[0].ws.laws_executed();
    t.save("util.rift", &util().replace("== n + n", "== n + n + 1"));
    in_place(t.sync("a law made false"), 2);
    assert_eq!(t.codes(), vec!["LAW001"]);
    assert_eq!(t.p[0].ws.laws_executed() - laws, 1);
}

#[test]
fn a_comment_or_a_blank_line_changes_the_text_and_only_a_comment_the_revision() {
    let mut t = twins();
    t.save(
        "util.rift",
        &file("module util\n", &[SHAPE, &format!("{DOUBLE}\n"), AREA, LAW]),
    );
    in_place(t.sync("a blank line"), 1);
    assert_eq!(t.p[0].revision("util.double"), Some(0));
    assert_eq!(t.p[0].file_revision("util.rift"), Some(1));

    t.save(
        "util.rift",
        &util().replace("  return n * 2", "  // twice\n  return n * 2"),
    );
    let did = t.sync("a comment");
    in_place(did, 1);
    assert_eq!(did.bodies, 1);
    assert_eq!(t.p[0].revision("util.double"), Some(2));
    assert_eq!(t.codes(), Vec::<&str>::new());
}

#[test]
fn a_file_made_empty_and_a_change_before_the_first_definition_rebuild() {
    let mut t = twins();
    t.save("more.rift", "");
    rebuilt(t.sync("made empty"));
    assert!(!t.codes().is_empty());
    t.save("more.rift", &more());
    rebuilt(t.sync("filled again"));
    assert_eq!(t.codes(), Vec::<&str>::new());

    t.save("shop.rift", &shop().replace("import util\n", ""));
    rebuilt(t.sync("an import removed"));
    assert!(!t.codes().is_empty());
    t.save(
        "shop.rift",
        &shop().replace("module shop\n", "module shop\n// the shop\n"),
    );
    rebuilt(t.sync("a comment before the first definition"));
    assert_eq!(t.codes(), Vec::<&str>::new());
}

#[test]
fn a_syntax_error_rebuilds_and_its_fix_is_taken_in_place() {
    let mut t = twins();
    t.save(
        "util.rift",
        &util().replace("return n * 2", "return (n * 2"),
    );
    rebuilt(t.sync("a syntax error"));
    assert_eq!(t.codes()[0], "SYN001");
    // Another definition of the file changes while the error is there.
    t.save(
        "util.rift",
        &util()
            .replace("return n * 2", "return (n * 2")
            .replace("return 0", "return 1 - 1"),
    );
    in_place(t.sync("another definition, with the error still there"), 1);
    t.save("util.rift", &util());
    in_place(t.sync("the fix"), 2);
    assert_eq!(t.codes(), Vec::<&str>::new());

    // A text that never ends takes the definitions after it with it.
    t.save(
        "util.rift",
        &util().replace("return n * 2", "return text_length(\"n * 2)"),
    );
    rebuilt(t.sync("an unfinished text"));
    t.save("util.rift", &util());
    in_place(t.sync("the text finished"), 1);
    assert_eq!(t.codes(), Vec::<&str>::new());
}

#[test]
fn a_file_added_and_a_file_removed_rebuild() {
    let mut t = twins();
    t.save("new.rift", &file("module new\n", &[FIRST]));
    rebuilt(t.sync("a file added"));
    assert_eq!(t.p[0].revision("new.first"), Some(1));
    t.save("deep/er.rift", &file("module er\n", &[FIRST]));
    rebuilt(t.sync("a file added in a new folder"));
    t.remove("new.rift");
    rebuilt(t.sync("a file removed"));
    assert_eq!(t.p[0].revision("new.first"), None);
    t.remove("more.rift");
    t.save("other.rift", &more());
    rebuilt(t.sync("a file renamed"));
    assert_eq!(t.codes(), Vec::<&str>::new());
    // After the rebuilds, a save is taken in place again.
    t.save("other.rift", &more().replace("n * 3", "3 * n"));
    in_place(t.sync("a body change after the rebuilds"), 1);
}

fn numbered(i: usize, value: usize) -> String {
    format!("module g{i}\n\nfunction v() -> I64\n{{\n  return {value}\n}}\n")
}

#[test]
fn fifty_files_changed_at_once_are_taken_in_place() {
    let texts: Vec<(String, String)> = (0..60)
        .map(|i| (format!("g{i}.rift"), numbered(i, i)))
        .collect();
    let files: Vec<(&str, &str)> = texts.iter().map(|(p, t)| (&**p, &**t)).collect();
    let mut t = Twins::new(&files);
    for i in 0..50 {
        t.save(&format!("g{i}.rift"), &numbered(i, i + 100));
    }
    let did = t.sync("50 files");
    in_place(did, 50);
    assert_eq!((did.signatures, did.bodies), (50, 50));
    assert_eq!(t.p[0].revision("g49.v"), Some(1));
    assert_eq!(t.p[0].revision("g50.v"), Some(0));
}

#[test]
fn a_save_that_changes_most_of_a_large_project_rebuilds() {
    let many = |value: usize| {
        let mut text = String::from("module big\n\n");
        for i in 0..4000 {
            text.push_str(&format!(
                "function f{i}() -> I64\n{{\n  return {value}\n}}\n\n"
            ));
        }
        text
    };
    let mut t = Twins::new(&[("big.rift", &many(1))]);
    t.save("big.rift", &many(2));
    rebuilt(t.sync("every definition changed"));
    // A few of them changed: in place.
    t.save("big.rift", &many(2).replacen("return 2", "return 3", 5));
    in_place(t.sync("five definitions changed"), 5);
}

#[test]
fn a_file_saved_back_to_its_old_text_gets_new_revisions() {
    let mut t = twins();
    t.save("util.rift", &util().replace("n * 2", "n + n"));
    in_place(t.sync("changed"), 1);
    t.save("util.rift", &util());
    in_place(t.sync("back"), 1);
    assert_eq!(t.p[0].revision("util.double"), Some(2));
    assert_eq!(t.p[0].file_revision("util.rift"), Some(2));
    assert_eq!(t.codes(), Vec::<&str>::new());
}

fn journal(p: &Project) -> Vec<String> {
    let text = fs::read_to_string(p.root.join(".rift/journal.jsonl")).unwrap();
    text.lines().map(str::to_string).collect()
}

/// A stamp that changes over the same text. The sync says that something changed and
/// writes the journal entry with a new snapshot, as it did before plan 106: the snapshot
/// is taken before the files are compared with what the journal entry is for. No
/// definition and no file gets a new revision, and nothing is checked, run, or decided
/// again.
#[test]
fn a_stamp_that_changes_over_the_same_text_checks_nothing_again() {
    let mut t = twins();
    let ws = &t.p[0].ws;
    let work = (
        ws.examples_executed(),
        ws.laws_executed(),
        ws.stops_decided(),
    );
    let lines = journal(&t.p[0]).len();
    t.save("util.rift", &util());
    let did = t.sync("the same text");
    in_place(did, 0);
    assert_eq!((did.signatures, did.bodies), (0, 0));
    let ws = &t.p[0].ws;
    assert_eq!(
        (
            ws.examples_executed(),
            ws.laws_executed(),
            ws.stops_decided()
        ),
        work
    );
    assert_eq!(t.p[0].snapshot, 1);
    for name in names(&t.p[0]) {
        assert_eq!(t.p[0].revision(&name), Some(0), "{name}");
    }
    assert_eq!(t.p[0].file_revision("util.rift"), Some(0));
    let journal = journal(&t.p[0]);
    assert_eq!(journal.len(), lines + 1);
    let entry = json::parse(journal.last().unwrap()).unwrap();
    assert_eq!(entry.get("author"), Some(&Json::Str("disk".into())));
    assert_eq!(entry.get("snapshot"), Some(&Json::Num("1".into())));
    assert_eq!(
        entry.get("files"),
        Some(&Json::Array(vec![Json::Str("util.rift".into())]))
    );
    // With nothing changed on disk, a sync does nothing.
    assert!(!t.p[0].sync().unwrap());
    assert_eq!(t.p[0].snapshot, 1);
}

#[test]
fn a_file_that_cannot_be_read_fails_the_sync_and_uses_no_snapshot() {
    let dir = TestDir::with_files("sync-unreadable", &[("util.rift", &util())]);
    let mut p = Project::load(&dir, 2).unwrap();
    let lines = journal(&p).len();
    fs::write(dir.join("util.rift"), [0xff, 0xfe, b'\n']).unwrap();
    assert!(p.sync().is_err());
    assert!(p.sync().is_err());
    assert_eq!(p.snapshot, 0);
    assert_eq!(journal(&p).len(), lines);
    assert_eq!(p.revision("util.double"), Some(0));
    fs::write(dir.join("util.rift"), util().replace("n * 2", "n + n")).unwrap();
    assert!(p.sync().unwrap());
    assert_eq!(p.snapshot, 1);
    assert_eq!(p.revision("util.double"), Some(1));
    assert_eq!(p.differs_from_rebuild().unwrap(), None);
}

#[test]
fn an_edit_after_a_sync_in_place_sees_the_new_revisions() {
    let mut t = twins();
    let stale = Op::Replace {
        symbol: "util.double".into(),
        text: DOUBLE.replace("n * 2", "2 * n"),
        expected: t.p[0].revision("util.double").unwrap(),
    };
    t.save("util.rift", &util().replace("n * 2", "n + n"));
    let opts = TxOptions {
        author: "test".into(),
        ..TxOptions::default()
    };
    // The transaction syncs first, in place, and then finds its revision out of date.
    for p in &mut t.p {
        let r = p.transact(vec![stale.clone()], &opts).unwrap();
        assert!(!r.committed);
        assert_eq!(r.conflicts[0].current, Some(1));
    }
    assert_eq!(t.p[0].sync_stats().in_place, 1);
    t.compare("after the refused edit");
    for p in &mut t.p {
        let op = Op::Replace {
            symbol: "util.double".into(),
            text: DOUBLE.replace("n * 2", "2 * n"),
            expected: 1,
        };
        assert!(p.transact(vec![op], &opts).unwrap().committed);
    }
    t.compare("after the edit");
    assert!(
        fs::read_to_string(t.dirs[0].join("util.rift"))
            .unwrap()
            .contains("2 * n")
    );
    // A save over the file Rift wrote is taken in place too.
    t.save("util.rift", &util());
    in_place(t.sync("a save over the edit"), 1);
}

/// `rift_run`, a recorded run, and its replay give after a sync in place what they give
/// after a rebuild: the child gets the same files, and the code made before the save
/// is not run.
#[test]
fn a_run_a_record_and_a_replay_after_a_sync_in_place_are_those_of_a_rebuild() {
    let mut t = twins();
    let output = |p: &mut Project, args: &str| {
        let answer = rift::tools::call(p, "rift_run", &json::parse(args).unwrap(), "test").unwrap();
        (
            answer.get("output").cloned(),
            answer.get("trace_file").cloned(),
        )
    };
    let triple = |p: &Project| -> Vec<Option<rift::value::Value>> {
        let id = p.ws.lookup("util", "triple").unwrap();
        [
            rift::vm::Native::Off,
            rift::vm::Native::Tir,
            rift::vm::Native::Typed,
        ]
        .into_iter()
        .map(|native| {
            let limits = rift::vm::Limits {
                max_steps: Some(10_000),
                native,
                tasks: 1,
            };
            let mut out = Vec::new();
            let mut host = rift::host::LiveHost::new(&mut out, false);
            let args = vec![rift::value::Value::Int(2)];
            rift::vm::run(&p.ws, id, args, &mut host, limits).ok()
        })
        .collect()
    };
    let all = |n: i64| vec![Some(rift::value::Value::Int(n)); 3];
    for p in &mut t.p {
        assert_eq!(output(p, "{}").0, Some(Json::Str("8\n".into())));
        // The code of `triple` is made in this process, in every mode.
        assert_eq!(triple(p), all(6));
    }
    t.save("more.rift", &more().replace("n * 3", "n * 30"));
    in_place(t.sync("a body change"), 1);
    assert_eq!(t.codes(), Vec::<&str>::new(), "{:#?}", t.p[0].diagnostics());
    let mut traces = Vec::new();
    for p in &mut t.p {
        let (out, trace) = output(p, r#"{"record":true}"#);
        assert_eq!(out, Some(Json::Str("62\n".into())));
        let Some(Json::Str(trace)) = trace else {
            panic!("no trace file")
        };
        let replay = output(p, &format!(r#"{{"replay":"{trace}"}}"#));
        assert_eq!(replay.0, Some(Json::Str("62\n".into())));
        traces.push(fs::read_to_string(p.root.join(&trace)).unwrap());
        // The code made before the save is not run.
        assert_eq!(triple(p), all(60));
    }
    // The header of a trace has the program hash: both runs were of the same files.
    let header = |t: &str| t.lines().next().unwrap().to_string();
    assert_eq!(header(&traces[0]), header(&traces[1]));
    assert_eq!(t.p[0].ws.program_hash(), t.p[1].ws.program_hash());
}

/// A file is saved again and again while the project syncs. Whatever a sync read, the
/// sync after the last save leaves the project as a build from the disk.
#[test]
fn saves_while_a_sync_runs_on_another_thread_are_taken_by_a_later_sync() {
    let dir = TestDir::with_files(
        "sync-while-saving",
        &[
            ("util.rift", &util()),
            ("more.rift", &more()),
            ("shop.rift", &shop()),
        ],
    );
    let mut p = Project::load(&dir, 2).unwrap();
    let done = std::sync::atomic::AtomicBool::new(false);
    let path = dir.join("util.rift");
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            for k in 0..300 {
                let text = match k % 4 {
                    0 => util().replace("n * 2", &format!("n * 2 + {k} - {k}")),
                    1 => file("module util\n", &[SHAPE, AREA, DOUBLE, LAW]),
                    2 => file("module util\n", &[FIRST, SHAPE, DOUBLE, AREA, LAW]),
                    _ => util().replace("double(2) == 4", "double(2) == 5"),
                };
                fs::write(&path, text).unwrap();
            }
            fs::write(&path, util().replace("n * 2", "n + n")).unwrap();
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        // A sync can read a file that is half written; it must not fail for good.
        while !done.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = p.sync();
        }
        common::bounded("the thread that saves", || writer.join()).unwrap();
    });
    p.sync().unwrap();
    assert_eq!(p.differs_from_rebuild().unwrap(), None);
    let double = p.resolve("util.double").unwrap();
    assert!(p.ws.def_text(double).contains("n + n"));
    assert_eq!(p.diagnostics().len(), 0, "{:#?}", p.diagnostics());
    assert!(!p.sync().unwrap());
}

/// A commit whose file could not be put in place is placed by the checkpoint at the
/// start of the next sync. The sync took the stamps before that checkpoint, so the
/// placed file looked changed to the sync after it, which spent a snapshot and a
/// journal entry on text Rift wrote itself.
#[test]
fn a_file_the_checkpoint_of_a_sync_puts_in_place_is_not_a_change_for_the_next_sync() {
    let dir = TestDir::with_files(
        "sync-placed",
        &[("util.rift", &util()), ("more.rift", &more())],
    );
    let mut p = Project::load(&dir, 2).unwrap();
    // A directory stands where the new file goes, so the commit cannot place it.
    fs::create_dir(dir.join("late.rift")).unwrap();
    let op = Op::WriteFile {
        file: "late.rift".into(),
        text: file("module late\n", &[FIRST]),
        expected: None,
    };
    let r = p.transact(vec![op], &TxOptions::default()).unwrap();
    assert!(r.committed && r.warnings.len() == 1, "{:?}", r.warnings);
    fs::remove_dir(dir.join("late.rift")).unwrap();
    fs::write(dir.join("more.rift"), more().replace("n * 3", "3 * n")).unwrap();
    assert!(p.sync().unwrap());
    assert_eq!(p.sync_stats().in_place, 1, "{:?}", p.sync_stats());
    assert!(dir.join("late.rift").is_file());
    let (snapshot, lines) = (p.snapshot, journal(&p).len());
    assert!(!p.sync().unwrap());
    assert_eq!((p.snapshot, journal(&p).len()), (snapshot, lines));
    assert_eq!(p.differs_from_rebuild().unwrap(), None);

    // The same when a checkpoint outside a sync places the file.
    fs::create_dir(dir.join("later.rift")).unwrap();
    let op = Op::WriteFile {
        file: "later.rift".into(),
        text: file("module later\n", &[FIRST]),
        expected: None,
    };
    let r = p.transact(vec![op], &TxOptions::default()).unwrap();
    assert!(r.committed && r.warnings.len() == 1, "{:?}", r.warnings);
    fs::remove_dir(dir.join("later.rift")).unwrap();
    p.checkpoint().unwrap();
    assert!(dir.join("later.rift").is_file());
    let (snapshot, lines) = (p.snapshot, journal(&p).len());
    assert!(!p.sync().unwrap());
    assert_eq!((p.snapshot, journal(&p).len()), (snapshot, lines));
}

// Faults the comparison of the two copies found outside the sync in place.

/// A rebuild takes the results of examples from the workspace before it. Before plan
/// 106 it did not note that such a definition has a diagnostic, and a failed example
/// was no longer reported when no other definition of its file had a diagnostic.
#[test]
fn a_failed_example_is_still_reported_after_a_rebuild() {
    let wrong = util().replace("double(2) == 4", "double(2) == 5");
    let dir = TestDir::with_files(
        "sync-kept-results",
        &[
            ("util.rift", &wrong),
            ("more.rift", &more()),
            ("shop.rift", &shop()),
        ],
    );
    let mut p = Project::load(&dir, 2).unwrap();
    let codes = |p: &Project| -> Vec<&str> { p.diagnostics().iter().map(|d| d.code).collect() };
    assert_eq!(codes(&p), vec!["EXA001"]);
    fs::write(dir.join("more.rift"), more().replace("n * 3", "3 * n")).unwrap();
    assert!(p.sync_by_rebuild().unwrap());
    assert_eq!(codes(&p), vec!["EXA001"]);
    // A transaction that writes a whole file rebuilds too.
    let op = Op::WriteFile {
        file: "more.rift".into(),
        text: more(),
        expected: p.file_revision("more.rift"),
    };
    assert!(
        p.transact(vec![op], &TxOptions::default())
            .unwrap()
            .committed
    );
    assert_eq!(codes(&p), vec!["EXA001"]);
    assert_eq!(p.differs_from_rebuild().unwrap(), None);
}

/// `rift_references`, the `uses` of `rift_context`, and definitions with one name in
/// `rift_search` were listed by id. An id says when a definition was added, so the
/// answers after an edit differed from those of the same files opened again.
#[test]
fn the_tools_list_definitions_in_program_order_whatever_their_ids() {
    let dir = TestDir::with_files(
        "sync-tool-order",
        &[
            ("util.rift", &util()),
            ("more.rift", &more()),
            ("shop.rift", &shop()),
        ],
    );
    let mut p = Project::load(&dir, 2).unwrap();
    let options = TxOptions {
        author: "test".into(),
        ..TxOptions::default()
    };
    let edit = |p: &mut Project, ops: Vec<Op>| {
        assert!(p.transact(ops, &options).unwrap().committed);
    };
    let remove = |p: &Project, symbol: &str| Op::Remove {
        symbol: symbol.into(),
        expected: p.revision(symbol).unwrap(),
    };
    let add = |file: Option<&str>, after: Option<&str>, text: &str| Op::Add {
        file: file.map(str::to_string),
        module: None,
        after: after.map(str::to_string),
        text: text.to_string(),
    };
    // Each definition that is removed and added again gets the highest id so far, and
    // is before definitions with lower ids: `triple` in the first file, `total` before
    // `main`, and a second `size` before the first.
    let op = remove(&p, "util.triple");
    edit(&mut p, vec![op, add(Some("more.rift"), None, TRIPLE)]);
    let op = remove(&p, "shop.total");
    edit(&mut p, vec![op, add(None, Some("shop.size"), TOTAL)]);
    edit(
        &mut p,
        vec![add(Some("shop.rift"), None, &SIZE.replace("== 4", "== 5"))],
    );
    let op = remove(&p, "shop.size");
    edit(&mut p, vec![op]);
    edit(&mut p, vec![add(None, Some("shop.total"), SIZE)]);
    let asked = [
        ("rift_references", r#"{"symbol":"util.double"}"#),
        ("rift_references", r#"{"symbol":"util.area"}"#),
        ("rift_context", r#"{"symbol":"shop.total"}"#),
        ("rift_context", r#"{"symbol":"util.area"}"#),
        ("rift_search", r#"{"query":"size"}"#),
        ("rift_search", r#"{"limit":100}"#),
        ("rift_impact", r#"{"symbol":"util.double"}"#),
        ("rift_impact", r#"{"symbol":"util.area"}"#),
    ];
    let before: Vec<String> = asked.iter().map(|(t, a)| tool(&mut p, t, a)).collect();
    // `total` is the first to name `double`, and the `size` added last is listed first.
    let at = |text: &str, part: &str| text.find(part).unwrap_or_else(|| panic!("{part}: {text}"));
    assert!(at(&before[0], "shop.total") < at(&before[0], "util.area"));
    let uses = &before[2][at(&before[2], "\"uses\"")..];
    assert!(at(uses, "util.triple") < at(uses, "util.double"));
    assert!(at(&before[4], "== 4") < at(&before[4], "== 5"));
    p.reopen().unwrap();
    let after: Vec<String> = asked.iter().map(|(t, a)| tool(&mut p, t, a)).collect();
    // Opening the project gives every definition a new revision.
    let plain = |answers: &[String]| -> Vec<String> {
        answers
            .iter()
            .map(|a| {
                let mut out = String::new();
                let mut rest = a.as_str();
                while let Some(at) = rest.find("\"revision\":") {
                    out.push_str(&rest[..at]);
                    rest = rest[at..].trim_start_matches(|c: char| c != ',' && c != '}');
                }
                out + rest
            })
            .collect()
    };
    assert_eq!(plain(&before), plain(&after));
}

/// A name looked up in another module, `util.duble`, gets a repair that names the
/// closest name of that module. The lookup did not record that it read the module's
/// names, so the repair stayed when the definition it names was removed (plan 112).
#[test]
fn a_repair_that_names_a_definition_of_another_module_follows_its_removal() {
    let user = "module user\nimport util\n\nfunction four() -> I64\n{\n  return util.duble(2)\n}\n";
    let mut ws = common::build(&[("util.rift", &util()), ("user.rift", user)]);
    let titles = |ws: &rift::store::Workspace| -> Vec<String> {
        common::diags_of(ws)
            .iter()
            .flat_map(|d| d.repairs.iter().map(|r| r.title.clone()))
            .collect()
    };
    assert_eq!(titles(&ws), vec!["Replace with `double`"]);
    for name in ["double_adds", "area", "double"] {
        ws.remove_def(ws.lookup("util", name).unwrap());
    }
    let cold = common::cold_rebuild(&ws);
    assert_eq!(titles(&cold), Vec::<String>::new());
    assert_eq!(titles(&ws), titles(&cold));
}

/// The results of an example or a law are kept while the texts they were found from are
/// the same, and a definition in their call stack can be removed and written again in
/// that time. It then has a new id. The stack named the definition by its id, and the
/// diagnostic said `at #179` where a fresh check says `at m.g (a.rift:11:10)`.
#[test]
fn the_call_stack_of_a_kept_result_names_a_definition_that_was_written_again() {
    let f = "function f(n: I64) -> I64\nexample f(0) == 1\n{\n  return g(n)\n}\n";
    let g = "function g(n: I64) -> I64\n{\n  return 10 / n\n}\n";
    let law = "law holds(n: I64)\nrequires n == 0\n{\n  return g(n) == g(n)\n}\n";
    let with_g = file("module m\n", &[f, law, g]);
    let without_g = file("module m\n", &[f, law]);
    let notes = |p: &Project| -> Vec<(&str, Vec<String>)> {
        let all = p.diagnostics();
        all.iter().map(|d| (d.code, d.notes.clone())).collect()
    };
    let stack = |line: u32| {
        vec![
            (
                "EXA002",
                vec![
                    format!("at m.g (a.rift:{line}:10)"),
                    "at m.f (a.rift:6:10)".to_string(),
                ],
            ),
            (
                "LAW002",
                vec![
                    "n: 0".to_string(),
                    format!("at m.g (a.rift:{line}:10)"),
                    "at m.holds (a.rift:12:10)".to_string(),
                    "case 1 of 200".to_string(),
                ],
            ),
        ]
    };
    let mut t = Twins::new(&[("a.rift", &with_g), ("b.rift", "module m\n\n")]);
    assert_eq!(notes(&t.p[0]), stack(17));

    // Removed and written again by two saves.
    t.save("a.rift", &without_g);
    in_place(t.sync("the callee removed"), 2);
    t.save("a.rift", &with_g);
    in_place(t.sync("the callee written again"), 2);
    assert_eq!(notes(&t.p[0]), stack(17));

    // To another file of the module and back.
    t.save("a.rift", &without_g);
    t.save("b.rift", &file("module m\n", &[g]));
    t.sync("the callee in another file");
    t.save("a.rift", &with_g);
    t.save("b.rift", "module m\n\n");
    t.sync("the callee back");
    assert_eq!(notes(&t.p[0]), stack(17));

    // Removed and added again through `rift_edit`.
    let options = TxOptions {
        author: "test".into(),
        ..TxOptions::default()
    };
    for p in &mut t.p {
        let op = Op::Remove {
            symbol: "m.g".into(),
            expected: p.revision("m.g").unwrap(),
        };
        assert!(p.transact(vec![op], &options).unwrap().committed);
        let op = Op::Add {
            file: Some("a.rift".into()),
            module: None,
            after: None,
            text: g.into(),
        };
        assert!(p.transact(vec![op], &options).unwrap().committed);
    }
    t.compare("after the edits");
    assert_eq!(notes(&t.p[0]), stack(17));

    // The callee moves down in its file: the same results, and the line follows.
    t.save("a.rift", &file("module m\n", &[f, law, FIRST, g]));
    t.sync("a definition before the callee");
    assert_eq!(notes(&t.p[0]), stack(22));
}

/// `rift_migrations` listed old versions by name, and those with one name by id. Two
/// old versions of one name came in another order after an edit than after the same
/// files were opened again.
#[test]
fn old_versions_with_one_name_are_listed_in_program_order() {
    let new = "function f(n: I64) -> I64\n{\n  return n\n}\n";
    let first = "function f_old() -> I64\nreplaced_by f\n{\n  return 0\n}\n";
    let second = "function f_old(a: I64) -> I64\nreplaced_by f\n{\n  return a\n}\n";
    let dir = TestDir::with_files(
        "sync-migrations",
        &[("a.rift", &file("module m\n", &[new, first, second]))],
    );
    let mut p = Project::load(&dir, 2).unwrap();
    let options = TxOptions {
        author: "test".into(),
        ..TxOptions::default()
    };
    // The first of the two is removed and added again where it was: it has the
    // highest id now, and is still before the other.
    let ops = vec![
        Op::Remove {
            symbol: "m.f_old".into(),
            expected: p.revision("m.f_old").unwrap(),
        },
        Op::Add {
            file: None,
            module: None,
            after: Some("m.f".into()),
            text: first.into(),
        },
    ];
    let r = p.transact(ops, &options).unwrap();
    assert!(r.committed, "{:?}", r.reason);
    let before = tool(&mut p, "rift_migrations", "{}");
    let at = |part: &str| {
        before
            .find(part)
            .unwrap_or_else(|| panic!("{part}: {before}"))
    };
    assert!(at("function f_old() -> I64") < at("function f_old(a: I64) -> I64"));
    p.reopen().unwrap();
    assert_eq!(tool(&mut p, "rift_migrations", "{}"), before);
}

// Generated sequences of saves.

/// One file of a generated project.
#[derive(Clone)]
struct Draft {
    path: String,
    module: &'static str,
    imports: Vec<&'static str>,
    defs: Vec<String>,
    /// Whether the file is on disk.
    there: bool,
    /// Whether its lines end with a carriage return and a line feed.
    crlf: bool,
    /// Whether it has a `proved` line, which makes each open site a diagnostic.
    proved: bool,
    /// Whether its last line has no end.
    ragged: bool,
}

impl Draft {
    fn text(&self) -> String {
        let mut text = format!("module {}\n", self.module);
        if self.proved {
            text.push_str("proved\n");
        }
        for i in &self.imports {
            text.push_str(&format!("import {i}\n"));
        }
        text.push('\n');
        for d in &self.defs {
            text.push_str(d);
        }
        if self.ragged {
            text.truncate(text.trim_end_matches('\n').len());
        }
        if self.crlf {
            text = text.replace('\n', "\r\n");
        }
        text
    }
}

/// A generated project and what a sequence of saves does to it.
struct Model {
    files: Vec<Draft>,
    start: Vec<Draft>,
    /// The files as they were after each save, to go back to.
    history: Vec<Vec<Draft>>,
    /// Definitions that were removed, to add again.
    spare: Vec<String>,
    /// The number for the next new name.
    next: usize,
    rng: Rng,
}

const MODULES: [&str; 3] = ["ma", "mb", "mc"];

fn pick(rng: &mut Rng, n: usize) -> usize {
    rng.range(0, n as u64) as usize
}

impl Model {
    fn new(seed: u64) -> Model {
        let mut rng = Rng::new(seed);
        let mut files: Vec<Draft> = ["a.rift", "b.rift", "a2.rift", "c.rift"]
            .iter()
            .zip(["ma", "mb", "ma", "mc"])
            .map(|(path, module)| Draft {
                path: path.to_string(),
                module,
                imports: MODULES.iter().copied().filter(|m| *m != module).collect(),
                defs: Vec::new(),
                there: true,
                crlf: false,
                proved: module == "mc",
                ragged: false,
            })
            .collect();
        // Functions made so far, to call: the name and the module.
        let mut functions: Vec<(String, &str)> = Vec::new();
        let mut types: Vec<(String, &str)> = Vec::new();
        let mut next = 0;
        for _ in 0..(14 + pick(&mut rng, 8)) {
            let f = pick(&mut rng, files.len());
            let module = files[f].module;
            let named = |(name, m): &(String, &str)| {
                if *m == module {
                    name.clone()
                } else {
                    format!("{m}.{name}")
                }
            };
            let n = next;
            next += 1;
            let def = match pick(&mut rng, 17) {
                0 => {
                    types.push((format!("T{n}"), module));
                    union_def(n)
                }
                1 if !types.is_empty() => {
                    let t = named(&types[pick(&mut rng, types.len())]);
                    functions.push((format!("f{n}"), module));
                    matcher_def(n, &t)
                }
                2 if !functions.is_empty() => {
                    law_def(n, &named(&functions[pick(&mut rng, functions.len())]))
                }
                3 | 4 => {
                    functions.push((format!("f{n}"), module));
                    divider_def(n, pick(&mut rng, 3) == 0)
                }
                5 | 6 if !functions.is_empty() => {
                    let callee = named(&functions[pick(&mut rng, functions.len())]);
                    functions.push((format!("f{n}"), module));
                    stopper_def(n, &callee, pick(&mut rng, 2))
                }
                7 if !functions.is_empty() => {
                    small_law_def(n, &named(&functions[pick(&mut rng, functions.len())]))
                }
                8 if functions.iter().any(|f| f.1 == module) => {
                    let own: Vec<&(String, &str)> =
                        functions.iter().filter(|f| f.1 == module).collect();
                    let newer = own[pick(&mut rng, own.len())].0.clone();
                    functions.push((format!("f{n}"), module));
                    old_def(n, &newer)
                }
                9 if !functions.is_empty() => {
                    let callee = named(&functions[pick(&mut rng, functions.len())]);
                    functions.push((format!("f{n}"), module));
                    ensures_def(n, &callee)
                }
                10 if !functions.is_empty() => {
                    let callee = named(&functions[pick(&mut rng, functions.len())]);
                    functions.push((format!("f{n}"), module));
                    missing_def(n, &callee)
                }
                11 if !functions.is_empty() => {
                    let callee = named(&functions[pick(&mut rng, functions.len())]);
                    functions.push((format!("f{n}"), module));
                    contract_def(n, &callee)
                }
                12 if !types.is_empty() => {
                    passer_def(n, &named(&types[pick(&mut rng, types.len())]))
                }
                13 if !types.is_empty() => {
                    let t = format!("{}x", named(&types[pick(&mut rng, types.len())]));
                    passer_def(n, &t)
                }
                _ => {
                    let callee = (!functions.is_empty() && pick(&mut rng, 4) > 0)
                        .then(|| named(&functions[pick(&mut rng, functions.len())]));
                    functions.push((format!("f{n}"), module));
                    function_def(n, callee.as_deref(), 1 + pick(&mut rng, 4))
                }
            };
            files[f].defs.push(def);
        }
        Model {
            start: files.clone(),
            files,
            history: Vec::new(),
            spare: Vec::new(),
            next,
            rng,
        }
    }

    /// Changes the model once and says how.
    fn change(&mut self) -> String {
        let f = pick(&mut self.rng, self.files.len());
        let kind = pick(&mut self.rng, 54);
        let path = self.files[f].path.clone();
        if !self.files[f].there {
            self.files[f].there = true;
            return format!("{path}: the file is back");
        }
        let count = self.files[f].defs.len();
        if count == 0 || kind == 0 {
            let n = self.next;
            self.next += 1;
            let at = pick(&mut self.rng, count + 1);
            let def = match self.spare.pop() {
                Some(def) => def,
                None => function_def(n, None, 2),
            };
            self.files[f].defs.insert(at, def);
            return format!("{path}: a definition added at {at}");
        }
        let d = pick(&mut self.rng, count);
        let rng = &mut self.rng;
        let def = &mut self.files[f].defs[d];
        let swap = |def: &mut String, a: &str, b: &str| -> bool {
            if def.contains(a) {
                *def = def.replacen(a, b, 1);
                true
            } else if def.contains(b) {
                *def = def.replacen(b, a, 1);
                true
            } else {
                false
            }
        };
        let did = match kind {
            1..=6 => {
                let n = 1 + pick(rng, 9);
                match def.find("a * ") {
                    Some(at) => {
                        def.replace_range(at + 4..at + 5, &n.to_string());
                        "a body changed"
                    }
                    None => "nothing",
                }
            }
            7..=9 => {
                swap(def, "(a: I64) -> I64", "(a: I64, b: I64) -> I64");
                "a parameter added or removed"
            }
            10 | 11 => {
                swap(def, "(a: I64", "x(a: I64");
                "a function renamed"
            }
            12 | 13 => {
                let def = self.files[f].defs.remove(d);
                self.spare.push(def);
                "a definition removed"
            }
            14 | 15 => {
                let copy = def.clone();
                let at = pick(rng, count + 1);
                self.files[f].defs.insert(at, copy);
                "a definition written twice"
            }
            16..=18 => {
                let def = self.files[f].defs.remove(d);
                let at = pick(rng, count);
                self.files[f].defs.insert(at, def);
                "a definition moved in its file"
            }
            19..=21 => {
                let def = self.files[f].defs.remove(d);
                let to = pick(rng, self.files.len());
                let at = pick(rng, self.files[to].defs.len() + 1);
                self.files[to].defs.insert(at, def);
                "a definition moved to another file"
            }
            22 | 23 => {
                if !swap(def, "  B(I64)\n}", "  B(I64)\n  C\n}") {
                    swap(def, ".B(v) =>", ".C(v) =>");
                }
                "a case added or removed"
            }
            24 => {
                swap(def, "  B(I64)\n", "  B(Text)\n");
                "the type of a case changed"
            }
            25..=27 => {
                if !swap(def, "(1) == ", "(1) == 1 + ") {
                    swap(def, ") == ", ") > ");
                }
                "an example or a law changed"
            }
            28 | 29 => {
                swap(def, "  return ", "  return ((");
                "a syntax error made or fixed"
            }
            30 => {
                swap(def, "  return ", "  return text_length(\"");
                "a text left open or closed"
            }
            31 | 32 => {
                swap(def, "}\n\n\n", "}\n\n");
                "a blank line added or removed"
            }
            33 | 34 => {
                swap(def, "{\n  // a note\n", "{\n");
                "a comment added or removed"
            }
            35 => {
                self.files[f] = self.start[f].clone();
                "the file as it was at the start"
            }
            36 => {
                let file = &mut self.files[f];
                if file.imports.is_empty() {
                    file.imports = MODULES
                        .iter()
                        .copied()
                        .filter(|m| *m != file.module)
                        .collect();
                } else {
                    file.imports.remove(0);
                }
                "an import added or removed"
            }
            37 => {
                self.files[f].there = false;
                "the file removed"
            }
            38 => {
                def.insert_str(0, "/// What it is.\n");
                "a line of documentation added"
            }
            39 | 40 => {
                self.files[f].crlf = !self.files[f].crlf;
                "the ends of its lines changed"
            }
            41 | 42 => match self.history.len() {
                0 => "nothing",
                n => {
                    self.files = self.history[pick(rng, n)].clone();
                    "every file as it was after an earlier save"
                }
            },
            43 => {
                swap(
                    def,
                    "\n{\n  return 10 / a",
                    "\nrequires a != 0\n{\n  return 10 / a",
                );
                "a `requires` added or removed"
            }
            44 => {
                swap(def, "ensures result > a\n", "ensures result >= a\n");
                "an `ensures` changed"
            }
            45 | 46 => {
                swap(def, "(0) == 1\n", "(1) == 1\n");
                "the argument of an example changed"
            }
            47 => {
                swap(def, "10 / a", "20 / a");
                "a division changed"
            }
            48 => {
                swap(def, "\nreplaced_by ", "\n// replaced_by ");
                "a `replaced_by` added or removed"
            }
            49 => {
                swap(def, "function f", "type f");
                "a function made a type or a type a function"
            }
            50 => {
                self.files[f].proved = !self.files[f].proved;
                "a `proved` line added or removed"
            }
            51 => {
                self.files[f].ragged = !self.files[f].ragged;
                "the end of the last line added or removed"
            }
            _ => "the same text saved again",
        };
        format!("{path}: {did} (definition {d})")
    }
}

fn union_def(n: usize) -> String {
    format!("type T{n} = union {{\n  A\n  B(I64)\n}}\n\n")
}

fn matcher_def(n: usize, t: &str) -> String {
    format!(
        "function f{n}(a: I64) -> I64\n{{\n  match {t}.B(a) {{\n    {t}.A => {{\n      return 0\n    }}\n    {t}.B(v) => {{\n      return v\n    }}\n  }}\n}}\n\n"
    )
}

fn law_def(n: usize, callee: &str) -> String {
    format!(
        "law l{n}(a: I64)\nrequires a > -100 && a < 100\n{{\n  return {callee}(a) == {callee}(a)\n}}\n\n"
    )
}

/// A function that stops when it is called with 0.
fn divider_def(n: usize, requires: bool) -> String {
    let requires = if requires { "requires a != 0\n" } else { "" };
    format!("function f{n}(a: I64) -> I64\n{requires}{{\n  return 10 / a\n}}\n\n")
}

/// A function with an example that stops inside `callee` when that one divides by its
/// argument.
fn stopper_def(n: usize, callee: &str, argument: usize) -> String {
    format!(
        "function f{n}(a: I64) -> I64\nexample f{n}({argument}) == 1\n{{\n  return {callee}(a) + 1\n}}\n\n"
    )
}

/// A law whose cases include 0.
fn small_law_def(n: usize, callee: &str) -> String {
    format!(
        "law l{n}(a: I64)\nrequires a > -3 && a < 3\n{{\n  return {callee}(a) == {callee}(a)\n}}\n\n"
    )
}

/// An old version of `newer`, a function of its module.
fn old_def(n: usize, newer: &str) -> String {
    format!("function f{n}(a: I64) -> I64\nreplaced_by {newer}\n{{\n  return a\n}}\n\n")
}

fn ensures_def(n: usize, callee: &str) -> String {
    format!(
        "function f{n}(a: I64) -> I64\nensures result > a\n{{\n  return {callee}(a) + 1\n}}\n\n"
    )
}

/// A function whose `requires` calls `callee`.
fn contract_def(n: usize, callee: &str) -> String {
    format!("function f{n}(a: I64) -> I64\nrequires {callee}(a) > 0\n{{\n  return a\n}}\n\n")
}

/// A function that takes and returns a type of the project.
fn passer_def(n: usize, t: &str) -> String {
    format!("function g{n}(t: {t}) -> {t}\n{{\n  return t\n}}\n\n")
}

/// A function that calls a name close to `callee`, which may be in another module.
fn missing_def(n: usize, callee: &str) -> String {
    format!("function f{n}(a: I64) -> I64\n{{\n  return {callee}x(a)\n}}\n\n")
}

fn function_def(n: usize, callee: Option<&str>, times: usize) -> String {
    let (call, expected) = match callee {
        Some(c) => (format!("{c}(a)"), "1 + 1".to_string()),
        None => ("0".to_string(), times.to_string()),
    };
    format!(
        "function f{n}(a: I64) -> I64\nexample f{n}(1) == {expected}\n{{\n  return a * {times} + {call}\n}}\n\n"
    )
}

/// The seed of the first generated sequence: `RIFT_SYNC_SEED`, or the one the suite
/// runs with.
fn first_seed() -> u64 {
    std::env::var("RIFT_SYNC_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_060_000)
}

/// Runs one generated sequence of saves and compares the two copies after each.
fn sequence(seed: u64) -> Result<SyncStats, String> {
    let mut model = Model::new(seed);
    let texts: Vec<(String, String)> = model
        .files
        .iter()
        .map(|f| (f.path.clone(), f.text()))
        .collect();
    let files: Vec<(&str, &str)> = texts.iter().map(|(p, t)| (&**p, &**t)).collect();
    let mut t = Twins::new(&files);
    let mut on_disk: Vec<Option<String>> = texts.iter().map(|(_, t)| Some(t.clone())).collect();
    let mut log = Vec::new();
    let mut total = SyncStats::default();
    for save in 0..6 {
        for _ in 0..1 + pick(&mut model.rng, 3) {
            log.push(format!("save {save}: {}", model.change()));
        }
        let touch = pick(&mut model.rng, 12) == 0;
        for (i, f) in model.files.iter().enumerate() {
            let now = f.there.then(|| f.text());
            if now == on_disk[i] && !(touch && i == 0 && f.there) {
                continue;
            }
            match &now {
                Some(text) => t.save(&f.path, text),
                None => t.remove(&f.path),
            }
            on_disk[i] = now;
        }
        model.history.push(model.files.clone());
        match t.try_sync() {
            Ok(did) => {
                total.rebuilds += did.rebuilds;
                total.in_place += did.in_place;
                total.definitions += did.definitions;
            }
            Err(e) => {
                let texts: Vec<String> = model
                    .files
                    .iter()
                    .filter(|f| f.there)
                    .map(|f| format!("--- {}\n{}", f.path, f.text()))
                    .collect();
                return Err(format!(
                    "seed {seed}: {e}\nthe saves:\n{}\nthe files:\n{}",
                    log.join("\n"),
                    texts.join("\n")
                ));
            }
        }
    }
    Ok(total)
}

/// Runs `count` generated sequences from the seed `first_seed() + from`. A debug build
/// runs a tenth of them: there every sync in place also compares itself with a rebuild.
fn sequences(from: u64, count: u64) {
    let count = if cfg!(debug_assertions) {
        count / 10
    } else {
        count
    };
    let mut total = SyncStats::default();
    for seed in first_seed() + from..first_seed() + from + count {
        let run = std::panic::catch_unwind(|| sequence(seed));
        let did = match run {
            Ok(Ok(did)) => did,
            Ok(Err(e)) => panic!("{e}"),
            Err(_) => panic!("seed {seed}: a sync panicked; its message is above"),
        };
        total.rebuilds += did.rebuilds;
        total.in_place += did.in_place;
        total.definitions += did.definitions;
    }
    eprintln!(
        "seeds {}..{}: {} syncs in place changed {} definitions, {} syncs rebuilt",
        first_seed() + from,
        first_seed() + from + count,
        total.in_place,
        total.definitions,
        total.rebuilds
    );
    // Most generated saves are of the kind that is taken in place.
    assert!(total.in_place > total.rebuilds, "{total:?}");
}

#[test]
fn generated_sequences_of_saves_agree_with_a_rebuild_1() {
    sequences(0, 500);
}

#[test]
fn generated_sequences_of_saves_agree_with_a_rebuild_2() {
    sequences(500, 500);
}

#[test]
fn generated_sequences_of_saves_agree_with_a_rebuild_3() {
    sequences(1000, 500);
}

#[test]
fn generated_sequences_of_saves_agree_with_a_rebuild_4() {
    sequences(1500, 500);
}

// A crash between two steps of a sync in place (`tests/fault/crash_sync.c`).

const A1: &str = "module a\n\nfunction x() -> I64\n{\n  return 1\n}\n";
const B1: &str = "module b\n\nfunction y() -> I64\n{\n  return 1\n}\n\nfunction z() -> I64\n{\n  return y()\n}\n";

/// The child of the test below: it commits an edit, so the log holds a file, then a
/// save outside Rift changes another file, and the sync that takes it in place is cut
/// short by `crash_sync.c` before one of its changes to `.rift`.
#[test]
#[ignore = "run by the crash test, in a child process"]
fn the_child_of_the_crash_test_syncs_in_place() {
    let Some(dir) = std::env::var_os("RIFT_SYNC_CRASH_DIR") else {
        return;
    };
    let dir = Path::new(&dir);
    let marker = std::env::var("RIFT_FAULT_MARKER").unwrap();
    let mut p = Project::load(dir, 1).unwrap();
    let op = Op::Replace {
        symbol: "a.x".into(),
        text: "function x() -> I64\n{\n  return 2\n}\n".into(),
        expected: p.revision("a.x").unwrap(),
    };
    let r = p.transact(vec![op], &TxOptions::default()).unwrap();
    assert!(r.committed && r.snapshot == 1);
    fs::write(dir.join("b.rift"), B1.replace("return 1", "return 3")).unwrap();
    fs::write(&marker, b"armed").unwrap();
    assert!(p.sync().unwrap());
    fs::remove_file(&marker).unwrap();
    assert_eq!(p.sync_stats().in_place, 1);
    assert_eq!(p.revision("b.y"), Some(2));
    p.abandon();
}

/// The steps of a sync in place that change `.rift`: the checkpoint of earlier commits
/// (the journal and the log flushed, the log emptied), the log record of the new
/// snapshot, and the journal entry. The process ends before each of them in turn.
/// Opening the project again must give the committed edit, the text saved outside Rift,
/// and a revision for it that no session saw before.
#[test]
#[ignore = "needs tests/fault/crash_sync.c"]
fn a_crash_before_any_step_of_a_sync_in_place_loses_no_text_and_reuses_no_snapshot() {
    let marker = std::env::var("RIFT_FAULT_MARKER").unwrap();
    let mut crashes = 0;
    for at in 1..100 {
        let dir = TestDir::with_files("sync-crash", &[("a.rift", A1), ("b.rift", B1)]);
        let _ = fs::remove_file(&marker);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "the_child_of_the_crash_test_syncs_in_place",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env("RIFT_SYNC_CRASH_DIR", &*dir)
            .env("RIFT_FAULT_CRASH_AT", at.to_string());
        let status = common::bounded("the child that syncs", || child.status()).unwrap();
        let _ = fs::remove_file(&marker);
        match status.code() {
            Some(77) => crashes += 1,
            Some(0) => break,
            other => panic!("the child ended with {other:?} at step {at}"),
        }
        let p = Project::load(&dir, 1).unwrap();
        assert!(
            fs::read_to_string(dir.join("a.rift"))
                .unwrap()
                .contains("return 2"),
            "step {at}: the committed edit"
        );
        assert!(
            fs::read_to_string(dir.join("b.rift"))
                .unwrap()
                .contains("return 3"),
            "step {at}: the text saved outside Rift"
        );
        assert!(!dir.join(".rift/recovered").exists(), "step {at}");
        assert_eq!(p.differs_from_rebuild().unwrap(), None, "step {at}");
        let y = p.ws.def_text(p.resolve("b.y").unwrap());
        assert!(y.contains("return 3"), "step {at}");
        // The child saw `b.y` at revision 2 at most; a session that read it there
        // must not find another text under the same number.
        let revision = p.revision("b.y").unwrap();
        assert!(revision >= 2, "step {at}: revision {revision}");
        assert!(p.snapshot >= revision, "step {at}");
        drop(p);
        // And the project opens again after that.
        let p = Project::load(&dir, 1).unwrap();
        assert_eq!(p.revision("b.y"), Some(revision), "step {at}");
    }
    eprintln!("the sync was cut short before each of {crashes} changes to `.rift`");
    assert!(crashes >= 4, "only {crashes} steps were cut short");
}
