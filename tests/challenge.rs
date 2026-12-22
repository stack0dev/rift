mod common;

use common::TestDir;
use rift::json::{self, Json};
use std::process::{Command, Output};

const NEXT: &str = "module ring

function next(i: U64, n: U64) -> U64
requires i < n
ensures result < n
{
  return (i + 1) % n
}
";

const LAWS: &str = "module laws
import ring

law wraps(n: U64)
requires n > 0
{
  return ring.next(n - 1, n) == 0
}

law advances(i: U64, n: U64)
requires i < n
requires i + 1 < n
{
  return ring.next(i, n) == i + 1
}
";

fn challenge(dir: &TestDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rift"))
        .arg("challenge")
        .arg(&**dir)
        .args(["--fn", "ring.next"])
        .args(args)
        .output()
        .unwrap()
}

fn report(output: &Output, code: i32) -> Json {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    json::parse(std::str::from_utf8(&output.stdout).unwrap()).unwrap()
}

#[test]
fn weak_contract_has_a_reproducible_counterexample() {
    let dir = TestDir::with_files("challenge-weak", &[("ring.rift", NEXT)]);
    let args = ["--json", "--limit", "1"];
    let result = report(&challenge(&dir, &args), 1);
    assert_eq!(result, report(&challenge(&dir, &args), 1));
    assert_eq!(result.get("missed"), Some(&Json::Num("1".into())));
    assert_eq!(result.get("remaining"), Some(&Json::Num("4".into())));
    let Some(Json::Array(rows)) = result.get("trials") else {
        panic!("{result}")
    };
    let witness = rows[0].get("witness").unwrap();
    assert_eq!(
        witness.get("args"),
        Some(&Json::Array(vec![
            Json::Str("0".into()),
            Json::Str("2".into())
        ]))
    );
    assert_eq!(witness.get("original"), Some(&Json::Str("1".into())));
    assert_eq!(witness.get("changed"), Some(&Json::Str("0".into())));
    assert_eq!(rows[0].get("line"), Some(&Json::Num("6".into())));
    assert_eq!(
        rows[0].get("replacement"),
        Some(&Json::Str("{ return 0 }".into()))
    );
    assert_eq!(
        rows[0].get("detail"),
        Some(&Json::Str("ring.next(0, 2) returned 0 instead of 1".into()))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("ring.rift")).unwrap(),
        NEXT
    );
}

#[test]
fn caller_laws_run_again_for_each_edit() {
    let dir = TestDir::with_files(
        "challenge-laws",
        &[("ring.rift", NEXT), ("laws.rift", LAWS)],
    );
    let result = report(&challenge(&dir, &["--json"]), 0);
    let Some(Json::Array(rows)) = result.get("trials") else {
        panic!("{result}")
    };
    assert_eq!(rows.len(), 5);
    assert!(
        rows.iter()
            .all(|r| r.get("outcome") == Some(&Json::Str("caught".into()))),
        "{result}"
    );
    assert!(rows[0].to_string().contains("LAW001"));
    let broken = NEXT.replace("(i + 1) % n", "0");
    std::fs::write(dir.join("ring.rift"), broken).unwrap();
    let result = report(&challenge(&dir, &["--json"]), 2);
    assert!(
        result
            .get("baseline")
            .unwrap()
            .to_string()
            .contains("LAW001")
    );
    assert!(result.get("trials").is_none());
}

#[test]
fn boolean_operators_are_located_in_the_original_body() {
    let src = "module ring\nfunction next(a: Bool, b: Bool) -> Bool\n{\n  return a && b\n}\n";
    let dir = TestDir::with_files("challenge-bool", &[("ring.rift", src)]);
    let result = report(&challenge(&dir, &["--json"]), 1);
    let Some(Json::Array(rows)) = result.get("trials") else {
        panic!("{result}")
    };
    let op = rows.last().unwrap();
    assert_eq!(op.get("replacement"), Some(&Json::Str("||".into())));
    assert_eq!(op.get("line"), Some(&Json::Num("4".into())));
    assert_eq!(op.get("column"), Some(&Json::Num("12".into())));
    assert_eq!(op.get("outcome"), Some(&Json::Str("missed".into())));
}

#[test]
fn no_samples_and_unsupported_targets_are_errors() {
    let dir = TestDir::with_files(
        "challenge-empty",
        &[(
            "ring.rift",
            "module ring\nfunction next(a: U64) -> U64\nrequires a < a\n{ return a }\n",
        )],
    );
    let result = report(&challenge(&dir, &["--json"]), 2);
    assert_eq!(
        result.get("probes"),
        Some(&Json::Num("0".into())),
        "{result}"
    );
    std::fs::write(
        dir.join("ring.rift"),
        "module ring\nfunction next(a: Text) -> Text { return a }\n",
    )
    .unwrap();
    let output = challenge(&dir, &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("integer or Bool"));
}

#[test]
fn large_literal_limits_are_sampled_without_losing_precision() {
    for (ty, bound) in [
        ("I64", "1000000000"),
        ("I32", "-1000000000"),
        ("U64", "18446744073709551614"),
    ] {
        let source =
            format!("module ring\nfunction next(n: {ty}) -> Bool {{ return n <= {bound} }}\n");
        let dir = TestDir::with_files("challenge-boundary", &[("ring.rift", &source)]);
        let result = report(&challenge(&dir, &["--json"]), 1);
        let Some(Json::Array(rows)) = result.get("trials") else {
            panic!("{result}")
        };
        let op = rows
            .iter()
            .find(|r| r.get("replacement") == Some(&Json::Str("<".into())))
            .unwrap();
        assert_eq!(
            op.get("witness").unwrap().get("args"),
            Some(&Json::Array(vec![Json::Str(bound.into())])),
            "{result}"
        );
    }
}

#[test]
fn uniqueness_checks_the_contract_even_when_laws_cover_the_example() {
    let dir = TestDir::with_files("unique-weak", &[("ring.rift", NEXT), ("laws.rift", LAWS)]);
    let result = report(&challenge(&dir, &["--unique", "--json"]), 1);
    assert_eq!(result.get("status"), Some(&Json::Str("ambiguous".into())));
    let witness = result.get("witness").unwrap();
    assert_eq!(
        witness.get("args"),
        Some(&Json::Array(vec![
            Json::Str("0".into()),
            Json::Str("2".into())
        ]))
    );
    assert_eq!(
        witness.get("answers"),
        Some(&Json::Array(vec![
            Json::Str("1".into()),
            Json::Str("0".into())
        ]))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("ring.rift")).unwrap(),
        NEXT
    );
}

#[test]
fn uniqueness_handles_equal_bounds_equations_and_piecewise_contracts() {
    let ring = NEXT.replace("ensures result < n", "ensures result < n\nensures i + 1 != n || result == 0\nensures i + 1 >= n || result == i + 1");
    for src in [
        ring.as_str(),
        "module ring\nfunction next(a: I64) -> I64\nensures result >= a && result <= a\n{ return a }\n",
        "module ring\nfunction next(a: Bool) -> Bool\nensures result == !a\n{ return !a }\n",
        "module ring\nfunction next(rift_challenge_first: I64, b: I64) -> I64\nrequires rift_challenge_first >= b && b >= 0\nensures rift_challenge_first - b == result\n{ return rift_challenge_first - b }\n",
        "module ring\nfunction next(x: I64) -> I64\nensures x >= 0 || result == 0\nensures x < 0 || x > 100 || result == x\nensures x <= 100 || result == 100\n{ if x < 0 { return 0 } if x > 100 { return 100 } return x }\n",
    ] {
        let dir = TestDir::with_files("unique-strong", &[("ring.rift", src)]);
        let result = report(&challenge(&dir, &["--unique", "--json"]), 0);
        assert_eq!(result.get("status"), Some(&Json::Str("unique".into())));
        assert_eq!(result.get("witness"), Some(&Json::Null));
    }
}

#[test]
fn a_search_without_an_alternative_does_not_prove_uniqueness() {
    let src = "module ring\nfunction next() -> U64\nensures result == 0 || result == 18446744073709551615\n{ return 0 }\n";
    let dir = TestDir::with_files("unique-inconclusive", &[("ring.rift", src)]);
    let limited = report(&challenge(&dir, &["--unique", "--json", "--limit", "1"]), 2);
    assert_eq!(
        limited.get("status"),
        Some(&Json::Str("inconclusive".into()))
    );
    assert_eq!(limited.get("attempts"), Some(&Json::Num("1".into())));
    let result = report(&challenge(&dir, &["--unique", "--json"]), 1);
    assert!(
        result
            .get("witness")
            .unwrap()
            .to_string()
            .contains("18446744073709551615")
    );
}

#[test]
fn a_boolean_tautology_still_permits_both_answers() {
    let dir = TestDir::with_files(
        "unique-bool",
        &[(
            "ring.rift",
            "module ring\nfunction next(b: Bool) -> Bool\nensures result == result\n{ return b }\n",
        )],
    );
    let result = report(&challenge(&dir, &["--unique", "--json"]), 1);
    assert_eq!(result.get("status"), Some(&Json::Str("ambiguous".into())));
}
