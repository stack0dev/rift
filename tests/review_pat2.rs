//! Tests for the second match coverage review.
mod common;

use common::*;

fn boolean_fields(width: usize, fallback: bool) -> String {
    let mut src = format!(
        "module t\n\ntype Flags = union {{\n  Values({})\n}}\n\nfunction f(x: Flags) -> Unit {{\n  match x {{\n",
        vec!["Bool"; width].join(", ")
    );
    for i in 0..width {
        let mut args = vec!["_"; width];
        args[i] = "true";
        src.push_str(&format!("    Flags.Values({}) => {{}}\n", args.join(", ")));
    }
    if fallback {
        src.push_str("    _ => {}\n");
    }
    src.push_str("  }\n}\n");
    src
}

#[test]
fn broad_boolean_arms_with_fallback_fit_the_budget() {
    let found: Vec<_> = diags(&boolean_fields(20, true))
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn broad_boolean_arms_without_fallback_have_a_repair() {
    repair_fixes(&[("t.rift", &boolean_fields(20, false))], "MAT001");
}

#[test]
fn repairs_cover_nested_cases_literals_and_large_unions() {
    for (ty, arm) in [
        ("Option<Bool>", "Some(true)"),
        ("Option<Option<Bool>>", "Some(Some(true))"),
        ("Result<Option<Bool>, Text>", "Ok(Some(true))"),
        ("Result<Text, I64>", "Ok(\"a\")"),
        ("Result<Text, I64>", "Err(-1)"),
        ("Text", "\"a\\n\\\"\""),
        ("I64", "-1"),
    ] {
        let src = format!(
            "module t\n\nfunction f(x: {ty}) -> Unit {{\n  match x {{\n    {arm} => {{}}\n  }}\n}}\n"
        );
        repair_fixes(&[("t.rift", &src)], "MAT001");
    }
    let depth = 32;
    let ty = format!("{}Bool{}", "Option<".repeat(depth), ">".repeat(depth));
    let arm = format!("{}true{}", "Some(".repeat(depth), ")".repeat(depth));
    let src = format!(
        "module t\n\nfunction f(x: {ty}) -> Unit {{\n  match x {{\n    {arm} => {{}}\n  }}\n}}\n"
    );
    repair_fixes(&[("t.rift", &src)], "MAT001");
    for count in [16, 17, 64, 65, 100] {
        let mut src = String::from("module t\n\ntype Choice = union {\n");
        for i in 0..=count {
            src.push_str(&format!("  C{i}\n"));
        }
        src.push_str("}\n\nfunction f(x: Option<Choice>) -> Unit {\n  match x {\n    None => {}\n    Some(Choice.C0) => {}\n  }\n}\n");
        let found = diags(&src);
        let d = found.iter().find(|d| d.code == "MAT001").unwrap();
        let suffix = if count > 64 {
            ", and more".to_string()
        } else if count > 16 {
            format!(", and {} more", count - 16)
        } else {
            "Some(Choice.C16)".to_string()
        };
        assert!(d.message.ends_with(&suffix), "{}", d.message);
        repair_fixes(&[("t.rift", &src)], "MAT001");
    }
}

#[test]
fn coverage_matches_a_finite_oracle() {
    use rift::check::Ty;
    use rift::exhaust::{Case, Coverage, Pat, Witness};

    fn matches(p: &Pat, value: &Pat) -> bool {
        match (p, value) {
            (Pat::Any, _) => true,
            (Pat::Ctor(a, xs), Pat::Ctor(b, ys)) => {
                a == b && xs.iter().zip(ys).all(|(x, y)| matches(x, y))
            }
            (Pat::Lit(a), Pat::Lit(b)) => a == b,
            _ => false,
        }
    }
    fn row_matches(row: &[Pat], value: &[Pat]) -> bool {
        row.iter().zip(value).all(|(p, v)| matches(p, v))
    }
    fn pattern(w: &Witness) -> Pat {
        match w {
            Witness::Any => Pat::Any,
            Witness::Ctor(name, xs) => Pat::Ctor(
                match name.as_str() {
                    "false" | "None" => 0,
                    "true" | "Some" => 1,
                    _ => panic!("unexpected witness {name}"),
                },
                xs.iter().map(pattern).collect(),
            ),
        }
    }
    let f = Pat::Ctor(0, vec![]);
    let t = Pat::Ctor(1, vec![]);
    let none = Pat::Ctor(0, vec![]);
    let some_f = Pat::Ctor(1, vec![f]);
    let some_t = Pat::Ctor(1, vec![t]);
    let choices = [
        Pat::Any,
        none.clone(),
        some_f.clone(),
        some_t.clone(),
        Pat::Ctor(1, vec![Pat::Any]),
    ];
    let values: Vec<Vec<Pat>> = [none, some_f, some_t]
        .iter()
        .flat_map(|a| {
            [
                Pat::Ctor(0, vec![]),
                Pat::Ctor(1, vec![Pat::Ctor(0, vec![])]),
                Pat::Ctor(1, vec![Pat::Ctor(1, vec![])]),
            ]
            .into_iter()
            .map(move |b| vec![a.clone(), b])
        })
        .collect();
    let ty = Ty::Option(Box::new(Ty::Bool));
    let tys = [ty.clone(), ty];
    let mut seed = 713_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    for _ in 0..2000 {
        let rows: Vec<Vec<Pat>> = (0..next() % 12)
            .map(|_| vec![choices[next() % 5].clone(), choices[next() % 5].clone()])
            .collect();
        let mut cases = |ty: &Ty| match ty {
            Ty::Bool => Some(vec![
                Case {
                    name: "false".into(),
                    fields: vec![],
                },
                Case {
                    name: "true".into(),
                    fields: vec![],
                },
            ]),
            Ty::Option(t) => Some(vec![
                Case {
                    name: "None".into(),
                    fields: vec![],
                },
                Case {
                    name: "Some".into(),
                    fields: vec![(**t).clone()],
                },
            ]),
            _ => None,
        };
        let mut cov = Coverage::new(&mut cases);
        for a in &choices {
            for b in &choices {
                let q = [a.clone(), b.clone()];
                let expected = values
                    .iter()
                    .any(|v| row_matches(&q, v) && !rows.iter().any(|r| row_matches(r, v)));
                assert_eq!(
                    cov.useful(&rows, &q, &tys).ok(),
                    Some(expected),
                    "rows={rows:?}, q={q:?}"
                );
            }
        }
        let missing = cov.missing(&rows, &tys, 64).ok().unwrap();
        let generated: Vec<Vec<Pat>> = missing
            .iter()
            .map(|r| r.iter().map(pattern).collect())
            .collect();
        for v in &values {
            assert_eq!(
                generated.iter().any(|r| row_matches(r, v)),
                !rows.iter().any(|r| row_matches(r, v)),
                "rows={rows:?}, missing={missing:?}, value={v:?}"
            );
        }
        let mut repaired = rows.clone();
        for row in generated {
            assert!(
                values
                    .iter()
                    .any(|v| row_matches(&row, v) && !repaired.iter().any(|r| row_matches(r, v)))
            );
            repaired.push(row);
        }
    }
}

#[test]
fn disjoint_literal_rows_preserve_usefulness() {
    use rift::check::{IntKind, Ty};
    use rift::exhaust::{Case, Coverage, Lit, Pat};

    fn matches(p: &Pat, v: &Pat) -> bool {
        match (p, v) {
            (Pat::Any, _) => true,
            (Pat::Lit(a), Pat::Lit(b)) => a == b,
            (Pat::Ctor(a, xs), Pat::Ctor(b, ys)) => {
                a == b && xs.iter().zip(ys).all(|(x, y)| matches(x, y))
            }
            _ => false,
        }
    }
    let mut choices = vec![Pat::Any];
    let mut values = Vec::new();
    for (case, literals) in [
        (
            0,
            vec![
                Lit::Text("a".into()),
                Lit::Text("b\n\"".into()),
                Lit::Text("other".into()),
            ],
        ),
        (1, vec![Lit::Int(i64::MIN), Lit::Int(i64::MAX), Lit::Int(0)]),
    ] {
        choices.push(Pat::Ctor(case, vec![Pat::Any]));
        for (i, literal) in literals.into_iter().enumerate() {
            let value = Pat::Ctor(case, vec![Pat::Lit(literal)]);
            if i < 2 {
                choices.push(value.clone());
            }
            values.push(value);
        }
    }
    let tys = [Ty::Result(
        Box::new(Ty::Text),
        Box::new(Ty::Int(IntKind::I64)),
    )];
    let mut seed = 891_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    for _ in 0..2000 {
        let rows: Vec<Vec<Pat>> = (0..next() % 12)
            .map(|_| vec![choices[next() % choices.len()].clone()])
            .collect();
        let mut cases = |t: &Ty| match t {
            Ty::Result(a, b) => Some(vec![
                Case {
                    name: "Ok".into(),
                    fields: vec![(**a).clone()],
                },
                Case {
                    name: "Err".into(),
                    fields: vec![(**b).clone()],
                },
            ]),
            _ => None,
        };
        let mut cov = Coverage::new(&mut cases);
        for q in &choices {
            let expected = values
                .iter()
                .any(|v| matches(q, v) && !rows.iter().any(|r| matches(&r[0], v)));
            assert_eq!(
                cov.useful(&rows, std::slice::from_ref(q), &tys).ok(),
                Some(expected),
                "rows={rows:?}, q={q:?}"
            );
        }
    }
}
