//! Regression tests for the findings of the independent review of phase 1.

mod common;

use common::*;
use rift::store::Workspace;

fn assert_matches_cold(ws: &Workspace, label: &str) {
    assert_eq!(
        normalized(ws),
        normalized(&cold_rebuild(ws)),
        "after: {label}"
    );
}

#[test]
fn a_missing_name_stays_tracked_for_the_signature_after_the_body_stops_using_it() {
    let src =
        "module t\n\nfunction f(x: Missing) -> I64\n{\n  const y: Missing = x\n  return x\n}\n";
    let mut ws = build(&[("t.rift", src)]);
    let f = ws.lookup("t", "f").unwrap();
    ws.replace_def(
        f,
        "function f(x: Missing) -> I64\n{\n  return x\n}\n".into(),
    );
    assert_matches_cold(&ws, "body stops using the missing type");
    ws.add_def(
        ws.file_id("t.rift").unwrap(),
        "\ntype Missing = nominal Text\n".into(),
    );
    assert_matches_cold(&ws, "missing type added");
    assert_eq!(codes_of(&ws), vec!["TYP001"]);
}

#[test]
fn renaming_an_earlier_definition_onto_an_existing_name_follows_program_order() {
    let src = "module t\n\nfunction a() -> I64\n{\n  return 1\n}\n\nfunction b() -> Text\n{\n  return \"x\"\n}\n\nfunction use_b() -> Text\n{\n  return b()\n}\n";
    let mut ws = build(&[("t.rift", src)]);
    let a = ws.lookup("t", "a").unwrap();
    ws.replace_def(a, "function b() -> I64\n{\n  return 1\n}\n\n".into());
    assert_matches_cold(&ws, "a renamed to b");
    let mut found = codes_of(&ws);
    found.sort();
    assert_eq!(found, vec!["NAM002", "TYP001"]);
}

#[test]
fn removing_the_first_of_two_duplicates_lets_the_second_take_over_even_with_another_arity() {
    let src = "module t\n\ntype A = nominal I64\n\ntype A<T> = record {\n  value: T\n}\n\nfunction f(x: A<I64>) -> I64\n{\n  return x.value\n}\n";
    let mut ws = build(&[("t.rift", src)]);
    let first = ws.lookup("t", "A").unwrap();
    ws.remove_def(first);
    assert_matches_cold(&ws, "first A removed");
    assert!(codes_of(&ws).is_empty(), "{:#?}", normalized(&ws));
}

#[test]
fn nominal_types_that_wrap_themselves_do_not_hang_the_checker() {
    let direct = "module t\n\ntype Loop = nominal Loop\n\nfunction equal(a: Loop, b: Loop) -> Bool\n{\n  return a == b\n}\n";
    assert_eq!(codes(direct), vec!["TYP013"]);
    let mutual = "module t\n\ntype A = nominal B\n\ntype B = nominal A\n\nfunction equal(a: A, b: A) -> Bool\n{\n  return a == b\n}\n";
    assert_eq!(codes(mutual), vec!["TYP008"]);
}

#[test]
fn a_comment_edit_keeps_error_positions_and_repairs_right() {
    let src = "module t\n\nfunction f() -> Unit\neffects { nett }\n{\n}\n";
    let mut ws = build(&[("t.rift", src)]);
    let f = ws.lookup("t", "f").unwrap();
    let doc = format!(
        "/// {}\nfunction f() -> Unit\neffects {{ nett }}\n{{\n}}\n",
        "é".repeat(22)
    );
    ws.replace_def(f, doc);
    assert_matches_cold(&ws, "doc comment added");
    let located = diags_of(&ws);
    assert_eq!((located[0].at.line, located[0].at.col), (5, 11));
}

#[test]
fn constructors_reject_type_arguments() {
    let src = "module t\n\ntype Id = nominal I64\n\nfunction f() -> Option<I64>\n{\n  return Some<DoesNotExist>(1)\n}\n\nfunction g() -> Id\n{\n  return Id<DoesNotExist>(1)\n}\n";
    assert_eq!(codes(src), vec!["TYP003", "TYP003"]);
}

#[test]
fn a_bad_character_does_not_make_callers_report_an_unknown_name() {
    let src = "module t\n\nfunction broken() -> I64\n{\n  return @\n}\n\nfunction caller() -> I64\n{\n  return broken()\n}\n";
    assert_eq!(codes(src), vec!["SYN003"]);
}

/// Integers can be matched since literal patterns were added; `F64` still cannot.
#[test]
fn a_wildcard_only_match_on_a_float_is_rejected() {
    let src = "module t\n\nfunction f(x: F64) -> I64\n{\n  match x {\n    _ => return 1\n  }\n}\n";
    assert_eq!(codes(src), vec!["MAT002"]);
    let src = "module t\n\nfunction f(x: I64) -> I64\n{\n  match x {\n    _ => return 1\n  }\n}\n";
    assert_eq!(codes(src), Vec::<&str>::new());
}

#[test]
fn the_repair_for_a_misspelled_module_also_adds_the_import() {
    let alpha = "module alpha\n\nfunction one() -> I64\n{\n  return 1\n}\n";
    let beta = "module beta\n\nfunction f() -> I64\n{\n  return alhpa.one()\n}\n";
    let fixed = repair_fixes(&[("alpha.rift", alpha), ("beta.rift", beta)], "NAM004");
    assert!(
        fixed[1].1.starts_with("module beta\nimport alpha\n"),
        "{}",
        fixed[1].1
    );
}

#[test]
fn a_module_can_name_its_own_items() {
    let src = "module t\n\nfunction one() -> I64\n{\n  return 1\n}\n\nfunction two() -> I64\n{\n  return t.one() + 1\n}\n";
    assert!(codes(src).is_empty());
}

#[test]
fn suggestions_still_work_in_a_module_with_many_names() {
    let mut src = String::from("module t\n\n");
    for i in 0..2000 {
        src.push_str(&format!(
            "function function_{i}() -> I64\n{{\n  return 1\n}}\n\n"
        ));
    }
    src.push_str("function user() -> I64\n{\n  return text_lenght(\"a\")\n}\n");
    let found = diags(&src);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].repairs[0].edits[0].text, "text_length");
}

fn codes_of(ws: &Workspace) -> Vec<&'static str> {
    diags_of(ws).iter().map(|d| d.code).collect()
}
