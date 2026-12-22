//! Versioned interfaces: change_signature keeps old callers working on an old version,
//! code may not move toward old versions, and migrations are tracked.

mod common;

use std::fs;
use std::path::Path;

use common::{TestDir, codes, normalized};
use rift::json::{self, Json};
use rift::project::{Op, Project, TxOptions};
use rift::store::Workspace;

fn project_dir(files: &[(&str, &str)]) -> TestDir {
    TestDir::with_files("rift-versions", files)
}

const UTIL: &str = "module util\n\nfunction double(n: I64) -> I64\n{\n  return n * 2\n}\n\nfunction quad(n: I64) -> I64\n{\n  return double(double(n))\n}\n\nfunction count(n: I64) -> I64\n{\n  if n <= 0 {\n    return 0\n  }\n  return 1 + count(n - 1)\n}\n";
const SHOP: &str = "module shop\nimport util\n\nfunction main() -> Unit\neffects { io }\n{\n  print(text_of_int(util.double(21)) + \" \" + text_of_int(util.quad(1)) + \" \" + text_of_int(util.count(3)))\n}\n";

const NEW_DOUBLE: &str =
    "function double(n: I64, times: I64) -> I64\n{\n  return n * 2 * times\n}\n";

fn opts() -> TxOptions {
    TxOptions {
        author: "agent-a".into(),
        ..TxOptions::default()
    }
}

fn change(p: &Project, symbol: &str, text: &str) -> Op {
    Op::ChangeSignature {
        symbol: symbol.into(),
        text: text.into(),
        expected: p.revision(symbol).unwrap(),
        keep_old: true,
    }
}

fn run(p: &mut Project) -> String {
    let out = rift::tools::call(p, "rift_run", &json::parse("{}").unwrap(), "t").unwrap();
    match out.get("output") {
        Some(Json::Str(s)) => s.clone(),
        _ => panic!("{out}"),
    }
}

fn disk(dir: &Path) -> Workspace {
    let inputs = ["util.rift", "shop.rift"]
        .iter()
        .map(|f| (f.to_string(), fs::read_to_string(dir.join(f)).unwrap()))
        .collect();
    Workspace::build(inputs, 1).0
}

fn setup() -> (TestDir, Project) {
    let dir = project_dir(&[("util.rift", UTIL), ("shop.rift", SHOP)]);
    let p = Project::load(&dir, 1).unwrap();
    (dir, p)
}

#[test]
fn changing_a_signature_keeps_every_caller_working() {
    let (dir, mut p) = setup();
    assert_eq!(run(&mut p), "42 4 3\n");
    let r = p
        .transact(vec![change(&p, "util.double", NEW_DOUBLE)], &opts())
        .unwrap();
    assert!(r.committed, "{:?}", r.reason);
    assert_eq!(r.errors, 0, "{:#?}", r.new_errors);
    assert_eq!(r.migrations.len(), 1);
    assert_eq!(r.migrations[0].old, "util.double_v1");
    assert_eq!(r.migrations[0].new, "util.double");
    assert_eq!(r.migrations[0].callers, 3);

    let util = fs::read_to_string(dir.join("util.rift")).unwrap();
    assert!(
        util.contains("function double(n: I64, times: I64) -> I64"),
        "{util}"
    );
    assert!(
        util.contains("function double_v1(n: I64) -> I64\nreplaced_by double\n{"),
        "{util}"
    );
    assert!(util.contains("return double_v1(double_v1(n))"), "{util}");
    assert!(
        fs::read_to_string(dir.join("shop.rift"))
            .unwrap()
            .contains("util.double_v1(21)")
    );
    // Old callers run the old code.
    assert_eq!(run(&mut p), "42 4 3\n");
    assert_eq!(normalized(&p.ws), normalized(&disk(&dir)));

    // The new version is there for new code.
    let user = Op::Add {
        file: Some("util.rift".into()),
        module: None,
        after: None,
        text: "function sextuple(n: I64) -> I64\n{\n  return double(n, 3)\n}\n".into(),
    };
    let r = p.transact(vec![user], &opts()).unwrap();
    assert!(
        r.committed && r.errors == 0,
        "{:?} {:#?}",
        r.reason,
        r.new_errors
    );
}

#[test]
fn new_code_cannot_call_an_old_version() {
    let (_dir, mut p) = setup();
    assert!(
        p.transact(vec![change(&p, "util.double", NEW_DOUBLE)], &opts())
            .unwrap()
            .committed
    );
    let calls_old = Op::Add {
        file: Some("util.rift".into()),
        module: None,
        after: None,
        text: "function triple(n: I64) -> I64\n{\n  return double_v1(n) + n\n}\n".into(),
    };
    let r = p.transact(vec![calls_old.clone()], &opts()).unwrap();
    assert!(!r.committed);
    let reason = r.reason.unwrap();
    assert!(
        reason.contains(
            "`util.triple` adds calls to `util.double_v1`, an old version of `util.double`"
        ),
        "{reason}"
    );
    assert!(p.resolve("util.triple").is_none());

    // An existing caller may not add another call to the old version either.
    let more = Op::Replace {
        symbol: "util.quad".into(),
        text: "function quad(n: I64) -> I64\n{\n  return double_v1(double_v1(double_v1(n)))\n}\n"
            .into(),
        expected: p.revision("util.quad").unwrap(),
    };
    assert!(!p.transact(vec![more], &opts()).unwrap().committed);

    let allowed = TxOptions {
        allow_old_versions: true,
        ..opts()
    };
    assert!(p.transact(vec![calls_old], &allowed).unwrap().committed);
}

#[test]
fn callers_migrate_and_the_old_version_is_removed() {
    let (dir, mut p) = setup();
    assert!(
        p.transact(vec![change(&p, "util.double", NEW_DOUBLE)], &opts())
            .unwrap()
            .committed
    );
    let m = p.migrations();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].callers, vec!["shop.main", "util.quad"]);
    assert_eq!(m[0].owner.as_deref(), Some("agent-a"));
    assert_eq!(m[0].since, Some(1));
    assert!(
        m[0].old_signature
            .contains("function double_v1(n: I64) -> I64")
    );
    assert!(m[0].new_signature.contains("times: I64"));

    let quad = Op::Replace {
        symbol: "util.quad".into(),
        text: "function quad(n: I64) -> I64\n{\n  return double(n, 2)\n}\n".into(),
        expected: p.revision("util.quad").unwrap(),
    };
    let main_id = p.resolve("shop.main").unwrap();
    let main = Op::Replace {
        symbol: "shop.main".into(),
        text: p
            .ws
            .def_text(main_id)
            .replace("util.double_v1(21)", "util.double(21, 1)"),
        expected: p.revision("shop.main").unwrap(),
    };
    let r = p.transact(vec![quad, main], &opts()).unwrap();
    assert!(
        r.committed && r.errors == 0,
        "{:?} {:#?}",
        r.reason,
        r.new_errors
    );
    assert!(p.migrations()[0].callers.is_empty());
    let status =
        rift::tools::call(&mut p, "rift_migrations", &json::parse("{}").unwrap(), "t").unwrap();
    assert!(
        status.to_string().contains("\"callers_count\":0"),
        "{status}"
    );

    let remove = Op::Remove {
        symbol: "util.double_v1".into(),
        expected: p.revision("util.double_v1").unwrap(),
    };
    let r = p.transact(vec![remove], &opts()).unwrap();
    assert!(
        r.committed && r.errors == 0,
        "{:?} {:#?}",
        r.reason,
        r.new_errors
    );
    assert!(p.migrations().is_empty());
    assert_eq!(run(&mut p), "42 4 3\n");
    assert_eq!(normalized(&p.ws), normalized(&disk(&dir)));
}

#[test]
fn an_old_version_keeps_calling_itself() {
    let (dir, mut p) = setup();
    let new_count = "function count(n: I64, step: I64) -> I64\n{\n  if n <= 0 {\n    return 0\n  }\n  return 1 + count(n - step, step)\n}\n";
    let r = p
        .transact(vec![change(&p, "util.count", new_count)], &opts())
        .unwrap();
    assert!(
        r.committed && r.errors == 0,
        "{:?} {:#?}",
        r.reason,
        r.new_errors
    );
    let util = fs::read_to_string(dir.join("util.rift")).unwrap();
    assert!(util.contains("return 1 + count_v1(n - 1)"), "{util}");
    assert!(util.contains("return 1 + count(n - step, step)"), "{util}");
    assert_eq!(run(&mut p), "42 4 3\n");
}

#[test]
fn a_second_change_makes_a_second_version() {
    let (dir, mut p) = setup();
    assert!(
        p.transact(vec![change(&p, "util.double", NEW_DOUBLE)], &opts())
            .unwrap()
            .committed
    );
    let newer = "function double(n: I64, times: I64, plus: I64) -> I64\n{\n  return n * 2 * times + plus\n}\n";
    let add = Op::Add {
        file: Some("util.rift".into()),
        module: None,
        after: None,
        text: "function six(n: I64) -> I64\n{\n  return double(n, 3)\n}\n".into(),
    };
    assert!(p.transact(vec![add], &opts()).unwrap().committed);
    let r = p
        .transact(vec![change(&p, "util.double", newer)], &opts())
        .unwrap();
    assert!(
        r.committed && r.errors == 0,
        "{:?} {:#?}",
        r.reason,
        r.new_errors
    );
    assert_eq!(r.migrations[0].old, "util.double_v2");
    let util = fs::read_to_string(dir.join("util.rift")).unwrap();
    assert!(util.contains("return double_v2(n, 3)"), "{util}");
    let olds: Vec<String> = p.migrations().into_iter().map(|m| m.old).collect();
    assert_eq!(olds, vec!["util.double_v1", "util.double_v2"]);
}

#[test]
fn some_changes_are_plain_replacements() {
    let (_dir, mut p) = setup();
    // The same signature: no version.
    let body_only = "function double(n: I64) -> I64\n{\n  return n + n\n}\n";
    let r = p
        .transact(vec![change(&p, "util.double", body_only)], &opts())
        .unwrap();
    assert!(r.committed && r.migrations.is_empty());
    // No callers: no version.
    let r = p
        .transact(
            vec![change(&p, "shop.main", "function main() -> Unit\n{\n}\n")],
            &opts(),
        )
        .unwrap();
    assert!(r.committed && r.migrations.is_empty());
    // keep_old: false breaks the callers on purpose.
    let op = Op::ChangeSignature {
        symbol: "util.double".into(),
        text: NEW_DOUBLE.into(),
        expected: p.revision("util.double").unwrap(),
        keep_old: false,
    };
    let r = p.transact(vec![op], &opts()).unwrap();
    assert!(r.committed && r.migrations.is_empty());
    assert!(r.errors > 0);
}

#[test]
fn change_signature_refuses_types_and_new_names() {
    let (_dir, mut p) = setup();
    let other_name = "function twice(n: I64, k: I64) -> I64\n{\n  return n * k\n}\n";
    let r = p
        .transact(vec![change(&p, "util.double", other_name)], &opts())
        .unwrap();
    assert_eq!(
        r.reason.as_deref(),
        Some("change_signature keeps the name; use rename to change it")
    );
    let dir = project_dir(&[("t.rift", "module t\n\ntype Box = record {\n  v: I64\n}\n")]);
    let mut q = Project::load(&dir, 1).unwrap();
    let r = q
        .transact(
            vec![change(&q, "t.Box", "type Box = record {\n  v: Text\n}\n")],
            &opts(),
        )
        .unwrap();
    assert_eq!(
        r.reason.as_deref(),
        Some("only functions have versions; change a type with replace")
    );
}

#[test]
fn a_dry_run_of_change_signature_rolls_back() {
    let (dir, mut p) = setup();
    let before = normalized(&p.ws);
    let dry = TxOptions {
        dry_run: true,
        ..opts()
    };
    let r = p
        .transact(vec![change(&p, "util.double", NEW_DOUBLE)], &dry)
        .unwrap();
    assert!(!r.committed);
    assert_eq!(r.migrations.len(), 1);
    assert_eq!(normalized(&p.ws), before);
    assert!(p.resolve("util.double_v1").is_none());
    assert_eq!(fs::read_to_string(dir.join("util.rift")).unwrap(), UTIL);
}

#[test]
fn replaced_by_is_checked() {
    let base =
        "module t\n\nfunction new_one() -> I64\n{\n  return 1\n}\n\ntype T = nominal I64\n\n";
    let f = |clause: &str| {
        format!("{base}function old_one() -> I64\nreplaced_by {clause}\n{{\n  return 0\n}}\n")
    };
    assert!(codes(&f("new_one")).is_empty());
    assert_eq!(codes(&f("missing")), vec!["VER001"]);
    assert_eq!(codes(&f("T")), vec!["VER002"]);
    assert_eq!(codes(&f("old_one")), vec!["VER003"]);
    assert_eq!(codes(&f("print")), vec!["VER001"]);
}

fn plan(p: &mut Project, args: &str) -> Json {
    rift::tools::call(p, "rift_migrations", &json::parse(args).unwrap(), "agent").unwrap()
}

#[test]
fn preview_nested_and_qualified_calls_then_migrate_in_one_edit() {
    let (dir, mut p) = setup();
    assert!(
        p.transact(vec![change(&p, "util.double", NEW_DOUBLE)], &opts())
            .unwrap()
            .committed
    );
    let snapshot = p.snapshot;
    let before = fs::read_to_string(dir.join("util.rift")).unwrap();
    let invalid = plan(&mut p, r#"{"plan":"util.double_v1","append":true}"#);
    assert_eq!(invalid.get("edit"), Some(&Json::Null));
    let result = plan(&mut p, r#"{"plan":"util.double_v1","append":1}"#);
    assert_eq!(snapshot, p.snapshot);
    assert_eq!(before, fs::read_to_string(dir.join("util.rift")).unwrap());
    let edit = result.get("edit").unwrap();
    assert_ne!(edit, &Json::Null, "{result}");
    let applied = rift::tools::call(&mut p, "rift_edit", edit, "agent").unwrap();
    assert_eq!(
        applied.get("committed"),
        Some(&Json::Bool(true)),
        "{applied}"
    );
    assert!(p.migrations()[0].callers.is_empty());
    assert_eq!(run(&mut p), "42 4 3\n");
    assert_eq!(normalized(&p.ws), normalized(&disk(&dir)));
    let stale = rift::tools::call(&mut p, "rift_edit", edit, "agent").unwrap();
    assert_eq!(stale.get("committed"), Some(&Json::Bool(false)));
}

#[test]
fn migrating_a_function_value_cannot_invent_an_argument() {
    let dir = project_dir(&[(
        "util.rift",
        "module util\nfunction double(n: I64) -> I64 { return 2 * n }\nfunction apply() -> I64 { const f = double\n return f(3) }\n",
    )]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert!(
        p.transact(vec![change(&p, "util.double", NEW_DOUBLE)], &opts())
            .unwrap()
            .committed
    );
    let args = json::parse(r#"{"plan":"util.double_v1","append":2}"#).unwrap();
    let error = rift::tools::call(&mut p, "rift_migrations", &args, "agent").unwrap_err();
    assert!(error.contains("direct call"), "{error}");
}

#[test]
fn arrow_bodies_keep_versions_and_local_shadows_during_migration() {
    let dir = project_dir(&[(
        "math.rift",
        "module math\nfunction scale(n: I64) -> I64 => n * 2\nfunction use_scale(scale: I64) -> I64 => math.scale(scale,)\n",
    )]);
    let mut p = Project::load(&dir, 1).unwrap();
    let op = change(
        &p,
        "math.scale",
        "function scale(n: I64, factor: I64) -> I64 => n * factor\n",
    );
    let tx = p.transact(vec![op], &opts()).unwrap();
    assert!(tx.committed && tx.errors == 0, "{tx:?}");
    let result = plan(&mut p, r#"{"plan":"math.scale_v1","append":2}"#);
    let edit = result.get("edit").unwrap();
    assert_ne!(edit, &Json::Null, "{result}");
    let applied = rift::tools::call(&mut p, "rift_edit", edit, "agent").unwrap();
    assert_eq!(
        applied.get("committed"),
        Some(&Json::Bool(true)),
        "{applied}"
    );
    assert!(p.migrations()[0].callers.is_empty());
}
