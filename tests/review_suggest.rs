//! Name suggestions after incremental edits match a cold rebuild.

mod common;

use common::{build, cold_rebuild, diags_of, normalized_with_repairs};
use rift::store::Workspace;

fn same_as_cold(ws: &Workspace, label: &str) {
    assert_eq!(
        normalized_with_repairs(ws),
        normalized_with_repairs(&cold_rebuild(ws)),
        "after: {label}"
    );
}

fn repair_titles(ws: &Workspace, code: &str) -> Vec<String> {
    diags_of(ws)
        .iter()
        .filter(|d| d.code == code)
        .flat_map(|d| d.repairs.iter().map(|r| r.title.clone()))
        .collect()
}

const TOTAL: &str = "function total() -> I64\n{\n  return 1\n}\n";
const USER: &str = "function user() -> I64\n{\n  return totl()\n}\n";

#[test]
fn a_suggestion_follows_a_rename() {
    let src = format!("module a\n\n{TOTAL}\n{USER}");
    let mut ws = build(&[("a.rift", &src)]);
    assert_eq!(repair_titles(&ws, "NAM001"), vec!["Replace with `total`"]);
    same_as_cold(&ws, "initial");
    let id = ws.lookup("a", "total").unwrap();
    ws.replace_def(id, TOTAL.replace("total", "amount"));
    same_as_cold(&ws, "rename");
}

#[test]
fn a_suggestion_goes_when_its_target_is_removed() {
    let src = format!("module a\n\n{TOTAL}\n{USER}");
    let mut ws = build(&[("a.rift", &src)]);
    let id = ws.lookup("a", "total").unwrap();
    ws.remove_def(id);
    same_as_cold(&ws, "remove");
}

#[test]
fn a_closer_name_added_later_becomes_the_suggestion() {
    let user = USER.replace("totl()", "totlx()");
    let src = format!("module a\n\n{TOTAL}\n{user}");
    let mut ws = build(&[("a.rift", &src)]);
    assert_eq!(repair_titles(&ws, "NAM001"), vec!["Replace with `total`"]);
    let file = ws.file_id("a.rift").unwrap();
    ws.add_def(file, TOTAL.replace("total", "totl"));
    same_as_cold(&ws, "add a closer name");
    assert_eq!(repair_titles(&ws, "NAM001"), vec!["Replace with `totl`"]);
}

#[test]
fn a_type_suggestion_follows_a_rename() {
    let amount = "type Amount = nominal I64\n";
    let user = "function user(x: Amont) -> I64\n{\n  return 1\n}\n";
    let src = format!("module a\n\n{amount}\n{user}");
    let mut ws = build(&[("a.rift", &src)]);
    assert_eq!(repair_titles(&ws, "NAM003"), vec!["Replace with `Amount`"]);
    same_as_cold(&ws, "initial");
    let id = ws.lookup("a", "Amount").unwrap();
    ws.replace_def(id, amount.replace("Amount", "Money"));
    same_as_cold(&ws, "rename");
}

#[test]
fn the_other_module_note_follows_a_removal() {
    let a = "module a\n\nfunction user() -> I64\n{\n  return helper()\n}\n";
    let b = "module b\n\nfunction helper() -> I64\n{\n  return 1\n}\n";
    let mut ws = build(&[("a.rift", a), ("b.rift", b)]);
    assert!(
        diags_of(&ws).iter().any(|d| d
            .notes
            .iter()
            .any(|n| n.contains("module `b` defines `helper`"))),
        "{:#?}",
        normalized_with_repairs(&ws)
    );
    same_as_cold(&ws, "initial");
    let id = ws.lookup("b", "helper").unwrap();
    ws.remove_def(id);
    same_as_cold(&ws, "remove");
}

#[test]
fn a_type_suggestion_follows_a_change_of_kind() {
    let user = "function user(x: Amont) -> I64\n{\n  return 1\n}\n";
    let src = format!("module a\n\ntype Amount = nominal I64\n\n{user}");
    let mut ws = build(&[("a.rift", &src)]);
    assert_eq!(repair_titles(&ws, "NAM003"), vec!["Replace with `Amount`"]);
    let id = ws.lookup("a", "Amount").unwrap();
    ws.replace_def(id, "function Amount() -> I64\n{\n  return 1\n}\n".into());
    same_as_cold(&ws, "type replaced by a function of the same name");
    assert!(repair_titles(&ws, "NAM003").is_empty());
    ws.replace_def(id, "type Amount = nominal I64\n".into());
    same_as_cold(&ws, "function replaced by the type again");
    assert_eq!(repair_titles(&ws, "NAM003"), vec!["Replace with `Amount`"]);
    ws.remove_def(id);
    same_as_cold(&ws, "remove");
}

#[test]
fn the_other_module_note_appears_when_the_name_is_added() {
    let a = "module a\n\nfunction user() -> I64\n{\n  return helper()\n}\n";
    let b = "module b\n\nfunction other() -> I64\n{\n  return 1\n}\n";
    let mut ws = build(&[("a.rift", a), ("b.rift", b)]);
    same_as_cold(&ws, "initial");
    let file = ws.file_id("b.rift").unwrap();
    ws.add_def(file, "function helper() -> I64\n{\n  return 1\n}\n".into());
    same_as_cold(&ws, "add");
    assert!(
        diags_of(&ws).iter().any(|d| d
            .notes
            .iter()
            .any(|n| n.contains("module `b` defines `helper`"))),
        "{:#?}",
        normalized_with_repairs(&ws)
    );
}

#[test]
fn an_unrelated_edit_does_not_re_check_bodies_with_unknown_names() {
    let files: Vec<(String, String)> = (0..20)
        .map(|i| {
            let src =
                format!("module m{i}\n\nfunction f() -> I64\n{{\n  return vanished_thing()\n}}\n");
            (format!("m{i}.rift"), src)
        })
        .collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (&**p, &**t)).collect();
    let mut ws = build(&refs);
    let found = diags_of(&ws);
    assert_eq!(found.len(), 20);
    assert!(
        found
            .iter()
            .all(|d| d.code == "NAM001" && d.repairs.is_empty())
    );

    let file = ws.file_id("m0.rift").unwrap();
    let text = "function zebra_stripes() -> I64\n{\n  return 1\n}\n";
    let (id, stats) = ws.add_def(file, text.into());
    assert!(
        stats.bodies_checked <= 2,
        "add re-checked {}",
        stats.bodies_checked
    );
    same_as_cold(&ws, "add");
    let stats = ws.remove_def(id);
    assert!(
        stats.bodies_checked <= 2,
        "remove re-checked {}",
        stats.bodies_checked
    );
    same_as_cold(&ws, "remove");
}

// Plan 112: a suggestion is the same after an edit as after a fresh build.

/// Four names are as close to the unknown name. `check::suggest` took the one a
/// `HashMap` of the module's names gave first, which differs between two builds of one
/// text. The rule is the smallest distance, then the name that sorts first.
#[test]
fn of_names_that_are_as_close_the_suggestion_is_the_one_that_sorts_first() {
    let def = |name: &str| format!("function {name}() -> I64\n{{\n  return 1\n}}\n");
    let user = "function user() -> I64\n{\n  return ax()\n}\n";
    let other = "module o\nimport a\n\nfunction far() -> I64\n{\n  return a.ax()\n}\n";
    let parts = [def("ad"), def("ab"), def("ae"), def("ac"), user.to_string()];
    let src = format!("module a\n\n{}", parts.join("\n"));
    let expected = vec!["Replace with `ab`", "Replace with `ab`"];
    for _ in 0..50 {
        let ws = build(&[("a.rift", &src), ("o.rift", other)]);
        assert_eq!(repair_titles(&ws, "NAM001"), expected);
    }
    // The same definitions put into the workspace in another order.
    let mut ws = build(&[("a.rift", &src), ("o.rift", other)]);
    let file = ws.file_id("a.rift").unwrap();
    for name in ["ab", "ad", "ac", "ae"] {
        let id = ws.lookup("a", name).unwrap();
        let (_, at) = ws.position_in_file(id).unwrap();
        let text = ws.def_text(id).to_string();
        ws.remove_def(id);
        ws.insert_def(file, at, text);
        assert_eq!(repair_titles(&ws, "NAM001"), expected, "after {name}");
        same_as_cold(&ws, name);
    }
}

/// A lookup in another module, `util.duble`, did not record that its repair read the
/// names of `util`: the repair stayed when the name it suggests was removed, appeared
/// late when a close name was added, and did not follow a rename.
#[test]
fn a_suggestion_from_another_module_follows_the_names_of_that_module() {
    let double = "function double(n: I64) -> I64\n{\n  return n * 2\n}\n";
    let keep = "function keep(n: I64) -> I64\n{\n  return n\n}\n";
    let util = format!("module util\n\n{double}\n{keep}");
    let user = "module user\nimport util\n\nfunction four() -> I64\n{\n  return util.duble(2)\n}\n";
    let mut ws = build(&[("util.rift", &util), ("user.rift", user)]);
    assert_eq!(repair_titles(&ws, "NAM001"), vec!["Replace with `double`"]);
    let id = ws.lookup("util", "double").unwrap();
    ws.remove_def(id);
    same_as_cold(&ws, "the suggested name removed");
    assert_eq!(repair_titles(&ws, "NAM001"), Vec::<String>::new());
    let file = ws.file_id("util.rift").unwrap();
    let (added, _) = ws.add_def(file, double.replace("double", "doubl"));
    same_as_cold(&ws, "a close name added");
    assert_eq!(repair_titles(&ws, "NAM001"), vec!["Replace with `doubl`"]);
    ws.replace_def(added, double.replace("double", "dubble"));
    same_as_cold(&ws, "the suggested name renamed");
    assert_eq!(repair_titles(&ws, "NAM001"), vec!["Replace with `dubble`"]);
}

/// A function and a type have one name, which the first of them owns. A suggestion is
/// only of the kind that fits, so it depends on which of the two owns the name.
#[test]
fn a_suggestion_follows_the_kind_of_the_definition_that_owns_a_name() {
    let function = "function Foo(a: I64) -> I64\n{\n  return a\n}\n";
    let union = "type Foo = union {\n  A\n}\n";
    let user = "function user(a: Fooo) -> I64\n{\n  const b: Fooo = a\n  return 1\n}\n";
    let src = format!("module m\n\n{function}\n{union}\n{user}");
    let mut ws = build(&[("a.rift", &src)]);
    same_as_cold(&ws, "initial");
    let first = ws.lookup("m", "Foo").unwrap();
    ws.remove_def(first);
    same_as_cold(&ws, "the function removed: the type owns the name");
    let file = ws.file_id("a.rift").unwrap();
    ws.insert_def(file, 1, format!("{function}\n"));
    same_as_cold(&ws, "the function after the type");
    let second = ws.lookup("m", "Foo").unwrap();
    ws.remove_def(second);
    ws.insert_def(file, 0, format!("{union}\n"));
    same_as_cold(&ws, "the type before the function");
}

/// What the dependency of plan 112 costs. A definition with a failed lookup in another
/// module is checked again when a name is added to that module, removed from it, or
/// changes kind there, and at no other edit. With 10,000 such definitions, a definition
/// added to the module checks 10,001 bodies; an edit of a body there checks one, and
/// so does a definition added to a module nothing failed to look a name up in.
#[test]
fn a_failed_lookup_in_another_module_is_checked_again_only_when_its_names_change() {
    let util = "module util\n\nfunction double(n: I64) -> I64\n{\n  return n * 2\n}\n";
    let mut users = String::from("module users\nimport util\n\n");
    for i in 0..10_000 {
        users.push_str(&format!(
            "function user_{i}() -> I64\n{{\n  return util.missing_{i}(1)\n}}\n\n"
        ));
    }
    let quiet = "module quiet\n\nfunction one() -> I64\n{\n  return 1\n}\n";
    let mut ws = build(&[
        ("quiet.rift", quiet),
        ("users.rift", &users),
        ("util.rift", util),
    ]);
    let added = "function triple(n: I64) -> I64\n{\n  return n * 3\n}\n";
    let file = ws.file_id("util.rift").unwrap();
    let start = std::time::Instant::now();
    let (id, stats) = ws.add_def(file, added.to_string());
    eprintln!(
        "a definition added to a module with 10,000 failed lookups into it: {:?}",
        start.elapsed()
    );
    assert_eq!((stats.bodies_checked, stats.ifaces_resolved), (10_001, 1));
    let stats = ws.replace_def(id, added.replace("n * 3", "3 * n"));
    assert_eq!((stats.bodies_checked, stats.ifaces_resolved), (1, 1));
    let start = std::time::Instant::now();
    let stats = ws.remove_def(id);
    eprintln!("the definition removed again: {:?}", start.elapsed());
    assert_eq!(stats.bodies_checked, 10_000);
    let file = ws.file_id("quiet.rift").unwrap();
    let (_, stats) = ws.add_def(file, added.to_string());
    assert_eq!((stats.bodies_checked, stats.ifaces_resolved), (1, 1));
    let file = ws.file_id("users.rift").unwrap();
    let (_, stats) = ws.add_def(file, added.to_string());
    assert_eq!((stats.bodies_checked, stats.ifaces_resolved), (1, 1));
}
