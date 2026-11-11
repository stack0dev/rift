//! Tests for the exhaustiveness budget that all matches of one definition share.
mod common;
use common::*;

const FIELDS: usize = 12;

/// Source for a match over `P` with `arms` arms. Each field of an arm is `true`,
/// `false`, `_`, or `true | false`, chosen from a fixed random sequence.
fn heavy_match(seed: &mut u64, arms: usize) -> String {
    let mut out = String::from("  match p {\n");
    for _ in 0..arms {
        let args: Vec<&str> = (0..FIELDS)
            .map(|_| {
                *seed ^= *seed << 13;
                *seed ^= *seed >> 7;
                *seed ^= *seed << 17;
                match *seed % 6 {
                    0 => "true",
                    1 => "false",
                    2 | 3 => "true | false",
                    _ => "_",
                }
            })
            .collect();
        out.push_str(&format!("    P.P({}) => {{\n    }}\n", args.join(", ")));
    }
    out.push_str("    _ => {\n    }\n  }\n");
    out
}

fn heavy_type() -> String {
    let fields = ["Bool"; FIELDS].join(", ");
    format!("type P = union {{\n  P({fields})\n}}\n\n")
}

/// One function with `matches` heavy matches.
fn heavy_function(name: &str, matches: usize, arms: usize) -> String {
    let mut seed = 7;
    let mut src = format!("function {name}(p: P) -> Unit {{\n");
    for _ in 0..matches {
        src.push_str(&heavy_match(&mut seed, arms));
    }
    src.push_str("}\n");
    src
}

fn errors_of(src: &str) -> Vec<(&'static str, String)> {
    diags(src)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| (d.code, d.message))
        .collect()
}

const NESTED: &str = "Option<Option<Option<Text>>>";

/// A 6,000-arm dispatch on nested literals over `o`. The arms do not return, so
/// more than one of these fit in a function.
fn literal_dispatch(prefix: &str) -> String {
    let mut out = String::from("  match o {\n");
    for i in 0..6000 {
        out.push_str(&format!("    Some(Some(Some(\"{prefix}{i}\"))) => {{}}\n"));
    }
    out.push_str("    _ => {}\n  }\n");
    out
}

#[test]
fn ten_heavy_matches_in_one_function_stop_early() {
    let src = format!(
        "module t\n{}{}",
        heavy_type(),
        heavy_function("f", 10, 2000)
    );
    let ws = build(&[("t.rift", &src)]);
    let errors: Vec<_> = diags_of(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .map(|d| (d.code, d.message))
        .collect();
    assert!(!errors.is_empty());
    assert!(errors.iter().all(|(c, _)| *c == "MAT006"), "{errors:#?}");
    let work = ws.match_work(ws.lookup("t", "f").unwrap());
    let (cells, compares) = (work.cells(), work.compares());
    eprintln!("{cells} cells, {compares} comparisons");
    // The matches of one definition may visit 40 million cells and make 400 million
    // comparisons together (`DEF_TOTAL_LIMIT` and `DEF_COMPARE_LIMIT` in
    // `src/exhaust.rs`). Ten matches that each use the budget of one `match` visit 200
    // million cells. The count reaching the limit shows that the matches share it.
    assert!(
        cells > 40_000_000,
        "{cells} cells: the matches did not share a budget"
    );
    assert!(cells < 41_000_000, "{cells} cells");
    assert!(compares < 401_000_000, "{compares} comparisons");
}

#[test]
fn one_heavy_match_is_judged_as_before() {
    let src = format!("module t\n{}{}", heavy_type(), heavy_function("f", 1, 2000));
    let errors = errors_of(&src);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(errors[0].0, "MAT006");
    assert_eq!(
        errors[0].1,
        "this `match` is too complex to check for missing cases; split it into smaller matches"
    );
}

#[test]
fn many_small_matches_are_unaffected() {
    let mut src = String::from(
        "module t\ntype U = union {\n  A\n  B\n  C\n  D\n}\n\nfunction f(u: U) -> Unit {\n",
    );
    for _ in 0..500 {
        src.push_str(
            "  match u {\n    U.A => {}\n    U.B => {}\n    U.C => {}\n    U.D => {}\n  }\n",
        );
    }
    src.push_str("}\n");
    assert_eq!(errors_of(&src), []);
}

#[test]
fn the_big_literal_dispatch_still_checks() {
    let src = format!(
        "module t\nfunction f(o: {NESTED}) -> Unit {{\n{}}}\n",
        literal_dispatch("a")
    );
    assert_eq!(errors_of(&src), []);
}

#[test]
fn two_big_dispatches_in_one_function_still_check() {
    let src = format!(
        "module t\nfunction f(o: {NESTED}) -> Unit {{\n{}{}}}\n",
        literal_dispatch("a"),
        literal_dispatch("b")
    );
    assert_eq!(errors_of(&src), []);
}

#[test]
fn matches_in_separate_functions_have_separate_budgets() {
    let mut src = format!("module t\n{}", heavy_type());
    for i in 0..10 {
        src.push_str(&heavy_function(&format!("f{i}"), 1, 2000));
    }
    let errors = errors_of(&src);
    assert_eq!(errors.len(), 10, "{errors:#?}");
    assert!(errors.iter().all(|(c, _)| *c == "MAT006"));
    assert!(
        errors
            .iter()
            .all(|(_, m)| m.starts_with("this `match` is too complex"))
    );
}
