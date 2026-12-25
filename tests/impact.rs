//! `rift_impact` and the `impact` of a `rift_edit` result: what a change to a definition
//! can reach.

mod common;

use std::collections::BTreeSet;

use common::TestDir;
use rift::json::{self, Json};
use rift::project::Project;
use rift::store::Workspace;

const PRICE: &str = "module price

type Item = record {
  cents: I64
}

function rate() -> I64 {
  return 3
}

function tax(cents: I64) -> I64
example tax(100) == 3
example tax(0) == 0
{
  return cents / 100 * rate()
}

function item() -> Item {
  return Item { cents: 200 }
}

function alone() -> I64 {
  return 7
}

law tax_of_nothing(x: I64) {
  return tax(0) == 0
}
";

const SHOP: &str = "module shop
import price

function total(all: List<I64>) -> I64 {
  return list_fold(list_map(all, price.tax), 0, fn(a: I64, b: I64) -> I64 { return a + b })
}

function cents() -> I64 {
  const i = price.item()
  return i.cents
}

function even(n: I64) -> Bool {
  if n <= 0 {
    return true
  }
  return odd(n - price.rate())
}

function odd(n: I64) -> Bool {
  return even(n - 1)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(total([100, 200])))
}

function other() -> Result<Unit, Text>
effects { io }
{
  print(text_of_int(cents()))
  return Ok(())
}
";

fn shop() -> (TestDir, Project) {
    let dir = TestDir::with_files("impact", &[("price.rift", PRICE), ("shop.rift", SHOP)]);
    let p = Project::load(&dir, 1).unwrap();
    assert!(p.errors().is_empty(), "{:?}", p.errors());
    (dir, p)
}

fn tool(p: &mut Project, name: &str, args: &str) -> Json {
    rift::tools::call(p, name, &json::parse(args).unwrap(), "test")
        .unwrap_or_else(|e| panic!("{name} {args}: {e}"))
}

fn impact(p: &mut Project, symbol: &str) -> Json {
    tool(p, "rift_impact", &format!(r#"{{"symbol":"{symbol}"}}"#))
}

fn items<'a>(j: &'a Json, key: &str) -> &'a [Json] {
    match j.get(key) {
        Some(Json::Array(all)) => all,
        other => panic!("`{key}` is {other:?} in {j}"),
    }
}

fn text(j: &Json, key: &str) -> String {
    match j.get(key) {
        Some(Json::Str(t)) => t.clone(),
        other => panic!("`{key}` is {other:?} in {j}"),
    }
}

fn number(j: &Json, key: &str) -> usize {
    match j.get(key) {
        Some(Json::Num(v)) => v.parse().unwrap(),
        other => panic!("`{key}` is {other:?} in {j}"),
    }
}

fn symbols(j: &Json, key: &str) -> Vec<String> {
    items(j, key).iter().map(|i| text(i, "symbol")).collect()
}

fn names(j: &Json, key: &str) -> Vec<String> {
    (items(j, key).iter())
        .map(|i| match i {
            Json::Str(t) => t.clone(),
            other => panic!("{other} in {j}"),
        })
        .collect()
}

#[test]
fn it_finds_what_depends_on_a_definition_through_others_with_the_path() {
    let (_dir, mut p) = shop();
    let r = impact(&mut p, "price.rate");
    let affected: Vec<_> = (items(&r, "affected").iter())
        .map(|a| {
            (
                text(a, "symbol"),
                text(a, "kind"),
                number(a, "depth"),
                text(a, "via"),
            )
        })
        .collect();
    let row = |s: &str, k: &str, d, v: &str| (s.to_string(), k.to_string(), d, v.to_string());
    // `shop.total` passes `price.tax` as a value and never calls it. `shop.even` and
    // `shop.odd` call each other, and each is listed once.
    assert_eq!(
        affected,
        [
            row("price.tax", "function", 1, "price.rate"),
            row("shop.even", "function", 1, "price.rate"),
            row("price.tax_of_nothing", "law", 2, "price.tax"),
            row("shop.total", "function", 2, "price.tax"),
            row("shop.odd", "function", 2, "shop.even"),
            row("shop.main", "function", 3, "shop.total"),
        ]
    );
    assert_eq!(number(&r, "affected_count"), 6);

    assert_eq!(symbols(&r, "laws"), ["price.tax_of_nothing"]);
    assert_eq!(symbols(&r, "example_functions"), ["price.tax"]);
    assert_eq!(number(&items(&r, "example_functions")[0], "examples"), 2);
    assert_eq!(symbols(&r, "entries"), ["shop.main"]);
    assert_eq!(
        names(&items(&r, "entries")[0], "path"),
        ["shop.main", "shop.total", "price.tax", "price.rate"]
    );
}

#[test]
fn a_change_to_a_type_reaches_a_body_that_never_names_it() {
    let (_dir, mut p) = shop();
    let r = impact(&mut p, "price.Item");
    // `shop.cents` reads a field of the result of `price.item`.
    assert_eq!(
        symbols(&r, "affected"),
        ["price.item", "shop.cents", "shop.other"]
    );
    assert_eq!(symbols(&r, "entries"), ["shop.other"]);
    assert_eq!(number(&r, "law_count"), 0);
}

#[test]
fn the_definition_itself_is_an_entry_a_law_or_has_examples_and_is_not_affected() {
    let (_dir, mut p) = shop();
    let alone = impact(&mut p, "price.alone");
    for key in ["affected", "laws", "example_functions", "entries"] {
        assert!(items(&alone, key).is_empty(), "{alone}");
    }
    let main = impact(&mut p, "shop.main");
    assert!(items(&main, "affected").is_empty());
    assert_eq!(names(&items(&main, "entries")[0], "path"), ["shop.main"]);
    let law = impact(&mut p, "price.tax_of_nothing");
    assert_eq!(symbols(&law, "laws"), ["price.tax_of_nothing"]);
    assert_eq!(
        symbols(&impact(&mut p, "price.tax"), "example_functions"),
        ["price.tax"]
    );
}

#[test]
fn a_prelude_function_lists_the_definitions_of_the_project_only() {
    let (_dir, mut p) = shop();
    let r = impact(&mut p, "prelude.list_map");
    assert_eq!(symbols(&r, "affected"), ["shop.total", "shop.main"]);
}

#[test]
fn an_old_version_is_not_reached_by_a_change_to_the_new_one() {
    let (_dir, mut p) = shop();
    let revision = p.revision("price.tax").unwrap();
    let edit = format!(
        r#"{{"changes":[{{"op":"change_signature","symbol":"price.tax","expected_revision":{revision},"text":"function tax(cents: I64, more: I64) -> I64 {{\n  return cents + more\n}}"}}]}}"#
    );
    let done = tool(&mut p, "rift_edit", &edit);
    assert_eq!(done.get("committed"), Some(&Json::Bool(true)), "{done}");
    // Every caller has moved to `tax_v1`.
    assert_eq!(number(&impact(&mut p, "price.tax"), "affected_count"), 0);
    let old = symbols(&impact(&mut p, "price.tax_v1"), "affected");
    assert!(old.contains(&"shop.main".to_string()), "{old:?}");
}

#[test]
fn the_limit_cuts_the_lists_and_not_the_counts_and_a_long_path_keeps_its_ends() {
    let mut src = "module chain\n\nfunction f0() -> Unit {\n}\n".to_string();
    for i in 1..=30 {
        src += &format!("\nfunction f{i}() -> Unit {{\n  f{}()\n}}\n", i - 1);
    }
    let dir = TestDir::with_files("impact-chain", &[("chain.rift", &src)]);
    let mut p = Project::load(&dir, 1).unwrap();
    let args = r#"{"symbol":"chain.f0","limit":2}"#;
    let r = tool(&mut p, "rift_impact", args);
    assert_eq!(symbols(&r, "affected"), ["chain.f1", "chain.f2"]);
    assert_eq!(symbols(&r, "entries"), ["chain.f0", "chain.f1"]);
    assert_eq!(number(&r, "affected_count"), 30);
    assert_eq!(number(&r, "entry_count"), 31);

    let r = impact(&mut p, "chain.f0");
    let last = items(&r, "entries").last().unwrap();
    let path = names(last, "path");
    assert_eq!(path.len(), 13, "{path:?}");
    assert_eq!(path[..2], ["chain.f30", "chain.f29"]);
    assert_eq!(path[5..8], ["chain.f25", "...", "chain.f5"]);
    assert_eq!(path[12], "chain.f0");
    assert_eq!(number(last, "path_omitted"), 19);
}

#[test]
fn an_unknown_name_is_an_error_and_a_definition_that_does_not_parse_is_counted() {
    let (dir, mut p) = shop();
    let args = json::parse(r#"{"symbol":"shop.nothing"}"#).unwrap();
    let err = rift::tools::call(&mut p, "rift_impact", &args, "test").unwrap_err();
    assert!(
        err.contains("there is no definition `shop.nothing`"),
        "{err}"
    );
    assert_eq!(
        impact(&mut p, "price.rate").get("definitions_that_do_not_parse"),
        None
    );
    std::fs::write(
        dir.join("shop.rift"),
        SHOP.replace("return even(n - 1)", "return even(n -"),
    )
    .unwrap();
    let r = impact(&mut p, "price.rate");
    assert!(number(&r, "definitions_that_do_not_parse") >= 1, "{r}");
}

#[test]
fn an_edit_says_what_it_reaches_when_it_commits_and_in_a_dry_run() {
    let (_dir, mut p) = shop();
    let edit = |p: &Project, more: &str| {
        let revision = p.revision("price.rate").unwrap();
        format!(
            r#"{{"changes":[{{"op":"replace","symbol":"price.rate","expected_revision":{revision},"text":"function rate() -> I64 {{\n  return 1 + 2\n}}"}}]{more}}}"#
        )
    };
    let stale = edit(&p, "");
    for more in [r#","dry_run":true"#, ""] {
        let args = edit(&p, more);
        let result = tool(&mut p, "rift_edit", &args);
        assert_eq!(
            result.get("committed"),
            Some(&Json::Bool(more.is_empty())),
            "{result}"
        );
        let i = result.get("impact").unwrap();
        assert_eq!(number(i, "affected_count"), 6);
        assert_eq!(names(i, "affected").len(), 6);
        assert_eq!(number(i, "law_count"), 1);
        assert_eq!(number(i, "example_function_count"), 1);
        assert_eq!(names(i, "entries"), ["shop.main"]);
    }
    // A change that was not applied reaches nothing that is known.
    let conflict = tool(&mut p, "rift_edit", &stale);
    assert!(!items(&conflict, "conflicts").is_empty(), "{conflict}");
    assert_eq!(conflict.get("impact"), Some(&Json::Null));
}

#[test]
fn a_written_file_counts_only_the_definitions_whose_text_changed() {
    let (_dir, mut p) = shop();
    let revision = p.file_revision("price.rift").unwrap();
    let changed = PRICE.replace("cents: 200", "cents: 300");
    let args = Json::Object(vec![(
        "changes".into(),
        Json::Array(vec![Json::Object(vec![
            ("op".into(), Json::Str("write_file".into())),
            ("file".into(), Json::Str("price.rift".into())),
            ("expected_revision".into(), Json::Num(revision.to_string())),
            ("text".into(), Json::Str(changed)),
        ])]),
    )]);
    let result = tool(&mut p, "rift_edit", &args.to_string());
    assert_eq!(result.get("committed"), Some(&Json::Bool(true)), "{result}");
    let i = result.get("impact").unwrap();
    assert_eq!(names(i, "affected"), ["shop.cents", "shop.other"]);
}

/// Every definition that `id` reaches by the names in the source, found the slow way.
fn by_names(ws: &Workspace, id: u32) -> BTreeSet<u32> {
    let mut found = BTreeSet::from([id]);
    let mut todo = vec![id];
    while let Some(at) = todo.pop() {
        for (holder, _) in ws.references_to(at) {
            if found.insert(holder) {
                todo.push(holder);
            }
        }
    }
    found.remove(&id);
    found
}

#[test]
fn it_reaches_everything_that_the_names_in_a_large_program_reach() {
    let (ws, _) = Workspace::build(rift::synth::generate(1_000, 7), 1);
    let mut most = 0;
    for id in (0..ws.defs.len() as u32).filter(|&id| !ws.is_builtin_def(id)) {
        let impact = rift::impact::of(&ws, &[id]);
        let found: BTreeSet<u32> = impact.reached.iter().map(|r| r.id).collect();
        assert_eq!(found.len(), impact.reached.len(), "each once");
        let named = by_names(&ws, id);
        assert!(named.is_subset(&found), "{}", ws.qualified_name(id));
        // What it adds are bodies that use a type without its name; each depends on
        // the definition before it in its path.
        for r in &impact.reached {
            let path = impact.path(r.id);
            assert_eq!((path.len(), path[1]), (r.depth + 1, r.via));
            assert_eq!(path.last(), Some(&id));
        }
        for level in impact.reached.chunk_by(|a, b| a.depth == b.depth) {
            let mut sorted: Vec<u32> = level.iter().map(|r| r.id).collect();
            ws.sort_in_program_order(&mut sorted, |id| *id);
            assert!(level.iter().map(|r| r.id).eq(sorted), "program order");
        }
        // The result of an edit has the same counts, and the first names.
        let names = |ids: &mut dyn Iterator<Item = u32>| -> Vec<String> {
            ids.take(3).map(|id| ws.qualified_name(id)).collect()
        };
        let summary = rift::impact::summary(&ws, &[id], 3);
        assert_eq!(
            summary,
            rift::impact::Summary {
                affected: impact.reached.len(),
                first_affected: names(&mut impact.reached.iter().map(|r| r.id)),
                laws: impact.laws.len(),
                functions_with_examples: impact.examples.len(),
                entries: impact.entries.len(),
                first_entries: names(&mut impact.entries.iter().copied()),
            }
        );
        most = most.max(found.len());
    }
    assert!(most > 20, "the program has chains: {most}");
}
