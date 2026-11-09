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
