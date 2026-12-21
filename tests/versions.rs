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

#[test]
fn change_type_add_rename_and_remove_record_fields_across_modules() {
    let models = "module models

type Order = record {
  id: I64
  total: I64
}

function make(id: I64, total: I64) -> Order
{
  return Order { id: id, total: total }
}

function bump(o: Order, extra: I64) -> Order
{
  return Order { ..o, total: o.total + extra }
}
";
    // Notice `summarize` never writes the name `Order`: its receiver type is inferred!
    let app = "module app
import models

function summarize(id: I64) -> I64
{
  const o = models.bump(models.make(id, 10), 5)
  return o.id + o.total
}

function main() -> Unit
effects { io }
{
  const direct = models.Order { id: 1, total: 20 }
  print(text_of_int(summarize(2) + direct.total))
}
";
    let dir = project_dir(&[("models.rift", models), ("app.rift", app)]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(run(&mut p), "37\n");

    // 1. Add field `priority: I64` with default `1` via MCP `rift_edit`: updates both
    //    `models.make` and `app.main` full literals while leaving `models.bump`'s `..o`
    //    update untouched!
    let rev = p.revision("models.Order").unwrap();
    let add_args = json::parse(&format!(
        r#"{{"changes":[{{"op":"change_type","symbol":"models.Order","expected_revision":{rev},"action":"add_field","field":"priority","field_type":"I64","default":"1"}}]}}"#
    ))
    .unwrap();
    let res = rift::tools::call(&mut p, "rift_edit", &add_args, "agent-a").unwrap();
    assert_eq!(res.get("committed"), Some(&Json::Bool(true)), "{res}");
    assert_eq!(res.get("errors"), Some(&Json::Num("0".into())), "{res}");
    assert_eq!(run(&mut p), "37\n");
    let models_disk = fs::read_to_string(dir.join("models.rift")).unwrap();
    assert!(models_disk.contains("priority: I64"), "{models_disk}");
    assert!(
        models_disk.contains("Order { id: id, total: total, priority: 1 }"),
        "{models_disk}"
    );
    assert!(
        models_disk.contains("Order { ..o, total: o.total + extra }"),
        "record update should inherit new field from base: {models_disk}"
    );

    // 2. Rename field `total` -> `amount_cents`: updates declaration, literals, `..o`
    //    update, AND the inferred-type `o.total` in `app.summarize`!
    let rev = p.revision("models.Order").unwrap();
    let rename_args = json::parse(&format!(
        r#"{{"changes":[{{"op":"change_type","symbol":"models.Order","expected_revision":{rev},"action":"rename_field","field":"total","new_name":"amount_cents"}}]}}"#
    ))
    .unwrap();
    let res = rift::tools::call(&mut p, "rift_edit", &rename_args, "agent-a").unwrap();
    assert_eq!(res.get("committed"), Some(&Json::Bool(true)), "{res}");
    assert_eq!(res.get("errors"), Some(&Json::Num("0".into())), "{res}");
    assert_eq!(run(&mut p), "37\n");
    let app_disk = fs::read_to_string(dir.join("app.rift")).unwrap();
    assert!(app_disk.contains("o.amount_cents"), "{app_disk}");
    assert!(app_disk.contains("direct.amount_cents"), "{app_disk}");
    assert!(!app_disk.contains(".total"), "{app_disk}");

    // 3. Attempting to remove `amount_cents` while still read MUST be refused with locations.
    let rev = p.revision("models.Order").unwrap();
    let bad_remove = json::parse(&format!(
        r#"{{"changes":[{{"op":"change_type","symbol":"models.Order","expected_revision":{rev},"action":"remove_field","field":"amount_cents"}}]}}"#
    ))
    .unwrap();
    let res = rift::tools::call(&mut p, "rift_edit", &bad_remove, "agent-a").unwrap();
    assert_eq!(res.get("committed"), Some(&Json::Bool(false)), "{res}");
    assert!(
        res.to_string().contains("still read at"),
        "expected reader refusal: {res}"
    );

    // 4. Remove unused field `priority`: succeeds atomically and leaves 0 errors.
    let rev = p.revision("models.Order").unwrap();
    let ok_remove = json::parse(&format!(
        r#"{{"changes":[{{"op":"change_type","symbol":"models.Order","expected_revision":{rev},"action":"remove_field","field":"priority"}}]}}"#
    ))
    .unwrap();
    let res = rift::tools::call(&mut p, "rift_edit", &ok_remove, "agent-a").unwrap();
    assert_eq!(res.get("committed"), Some(&Json::Bool(true)), "{res}");
    assert_eq!(res.get("errors"), Some(&Json::Num("0".into())), "{res}");
    assert_eq!(run(&mut p), "37\n");
    let models_disk = fs::read_to_string(dir.join("models.rift")).unwrap();
    assert!(!models_disk.contains("priority"), "{models_disk}");
}

#[test]
fn change_type_rename_variant_updates_constructors_and_nested_matches_and_dry_run_rolls_back() {
    let status = "module status

type State = union {
  Pending(I64)
  Done
}

function start(n: I64) -> State
{
  return State.Pending(n)
}
";
    let main_src = "module app
import status

function describe(opt: Option<status.State>) -> I64
{
  return match opt {
    Some(status.State.Pending(n)) => n + 10
    Some(status.State.Done) => 0
    None => -1
  }
}

function main() -> Unit
effects { io }
{
  const a = describe(Some(status.start(5)))
  const b = describe(Some(status.State.Done))
  print(text_of_int(a + b))
}
";
    let dir = project_dir(&[("status.rift", status), ("app.rift", main_src)]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(run(&mut p), "15\n");

    // Dry run first: verifies 0 errors and rolls back completely.
    let rev = p.revision("status.State").unwrap();
    let dry_args = json::parse(&format!(
        r#"{{"dry_run":true,"changes":[{{"op":"change_type","symbol":"status.State","expected_revision":{rev},"action":"rename_variant","variant":"Pending","new_name":"Queued"}}]}}"#
    ))
    .unwrap();
    let dry = rift::tools::call(&mut p, "rift_edit", &dry_args, "agent-a").unwrap();
    assert_eq!(dry.get("committed"), Some(&Json::Bool(false)), "{dry}");
    assert_eq!(dry.get("errors"), Some(&Json::Num("0".into())), "{dry}");
    assert!(
        fs::read_to_string(dir.join("app.rift"))
            .unwrap()
            .contains("Pending"),
        "dry_run must not mutate disk"
    );

    // Commit rename_variant for both payload (`Pending` -> `Queued`) and nullary (`Done` -> `Finished`).
    let commit1 = json::parse(&format!(
        r#"{{"changes":[{{"op":"change_type","symbol":"status.State","expected_revision":{rev},"action":"rename_variant","variant":"Pending","new_name":"Queued"}}]}}"#
    ))
    .unwrap();
    let res1 = rift::tools::call(&mut p, "rift_edit", &commit1, "agent-a").unwrap();
    assert_eq!(res1.get("committed"), Some(&Json::Bool(true)), "{res1}");
    assert_eq!(res1.get("errors"), Some(&Json::Num("0".into())), "{res1}");

    let rev2 = p.revision("status.State").unwrap();
    let commit2 = json::parse(&format!(
        r#"{{"changes":[{{"op":"change_type","symbol":"status.State","expected_revision":{rev2},"action":"rename_variant","variant":"Done","new_name":"Finished"}}]}}"#
    ))
    .unwrap();
    let res2 = rift::tools::call(&mut p, "rift_edit", &commit2, "agent-a").unwrap();
    assert_eq!(res2.get("committed"), Some(&Json::Bool(true)), "{res2}");
    assert_eq!(res2.get("errors"), Some(&Json::Num("0".into())), "{res2}");

    assert_eq!(run(&mut p), "15\n");
    let app_disk = fs::read_to_string(dir.join("app.rift")).unwrap();
    assert!(app_disk.contains("Queued(n)"), "{app_disk}");
    assert!(app_disk.contains("Finished"), "{app_disk}");
    assert!(
        !app_disk.contains("Pending") && !app_disk.contains("Done"),
        "{app_disk}"
    );
}

#[test]
fn change_type_remove_field_refuses_live_readers_and_handles_single_line_and_nested_updates() {
    let model = "module model

type Tag = record { id: I64, label: Text }

function make(id: I64) -> Tag
{
  const base = Tag { id: id, label: \"init\" }
  return Tag { ..Tag { ..base, label: \"mid\" }, label: \"end\" }
}

function read_label(t: Tag) -> Text
{
  return t.label
}
";
    let app = "module app
import model

function main() -> Unit
effects { io }
{
  const t = model.make(42)
  print(text_of_int(t.id))
}
";
    let dir = project_dir(&[("model.rift", model), ("app.rift", app)]);
    let mut p = Project::load(&dir, 1).unwrap();
    assert_eq!(run(&mut p), "42\n");

    // Removing `label` while `read_label` still reads `t.label` must fail cleanly.
    let rev = p.revision("model.Tag").unwrap();
    let refused = p
        .transact(
            vec![Op::ChangeType {
                symbol: "model.Tag".into(),
                expected: rev,
                change: rift::project::TypeChange::RemoveField {
                    field: "label".into(),
                },
            }],
            &opts(),
        )
        .unwrap();
    assert!(!refused.committed, "{refused:?}");
    let reason = refused.reason.as_deref().unwrap_or("");
    assert!(reason.contains("still read"), "{reason}");

    // Remove the reader, then remove `label` from single-line record + nested updates.
    let rrev = p.revision("model.read_label").unwrap();
    let remove_reader = p
        .transact(
            vec![Op::Remove {
                symbol: "model.read_label".into(),
                expected: rrev,
            }],
            &opts(),
        )
        .unwrap();
    assert!(remove_reader.committed);

    let rev2 = p.revision("model.Tag").unwrap();
    let res = p
        .transact(
            vec![Op::ChangeType {
                symbol: "model.Tag".into(),
                expected: rev2,
                change: rift::project::TypeChange::RemoveField {
                    field: "label".into(),
                },
            }],
            &opts(),
        )
        .unwrap();
    assert!(res.committed, "{:?}", res.reason);
    assert_eq!(res.errors, 0, "{:#?}", res.new_errors);
    assert_eq!(run(&mut p), "42\n");

    // Project reloads cleanly from disk after WAL + file writes.
    drop(p);
    let mut reloaded = Project::load(&dir, 1).unwrap();
    assert_eq!(run(&mut reloaded), "42\n");
}

#[test]
fn change_type_rejects_keywords_handles_commented_literals_and_combines_with_unterminated_add() {
    let model = "module model

type Item = record {
  id: I64
}

function build() -> Item
{
  const a = (Item { id: 1 } // }\n)
  const b = Item {
    id: a.id, // note
  }
  return b
}
";
    let app = "module app";
    let dir = project_dir(&[("model.rift", model), ("app.rift", app)]);
    let mut p = Project::load(&dir, 1).unwrap();

    // Keywords like `if` must be rejected by both `add_field` and `rename_field`.
    let rev = p.revision("model.Item").unwrap();
    let bad_add = p
        .transact(
            vec![Op::ChangeType {
                symbol: "model.Item".into(),
                expected: rev,
                change: rift::project::TypeChange::AddField {
                    field: "if".into(),
                    field_type: "I64".into(),
                    default: "0".into(),
                },
            }],
            &opts(),
        )
        .unwrap();
    assert!(!bad_add.committed, "{bad_add:?}");

    let bad_ren = p
        .transact(
            vec![Op::ChangeType {
                symbol: "model.Item".into(),
                expected: rev,
                change: rift::project::TypeChange::RenameField {
                    field: "id".into(),
                    new_name: "return".into(),
                },
            }],
            &opts(),
        )
        .unwrap();
    assert!(!bad_ren.committed, "{bad_ren:?}");

    // Combine `change_type` (with commented record literals & trailing comma before comment)
    // and `add` into a file whose `module app` preamble has no trailing newline.
    let res = p
        .transact(
            vec![
                Op::ChangeType {
                    symbol: "model.Item".into(),
                    expected: rev,
                    change: rift::project::TypeChange::AddField {
                        field: "qty".into(),
                        field_type: "I64".into(),
                        default: "7".into(),
                    },
                },
                Op::Add {
                    file: Some("app.rift".into()),
                    module: None,
                    after: None,
                    text: "function main() -> Unit\neffects { io }\n{\n  print(\"ok\")\n}\n".into(),
                },
            ],
            &opts(),
        )
        .unwrap();
    assert!(res.committed, "{:?}", res.reason);
    assert_eq!(res.errors, 0, "{:#?}", res.new_errors);
    assert_eq!(run(&mut p), "ok\n");
}
