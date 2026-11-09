//! Tests for the third match coverage review.
mod common;

use common::*;
use rift::check::Ty;
use rift::exhaust::{Case, Coverage, Pat, Witness};

fn cases(ty: &Ty) -> Option<Vec<Case>> {
    let specs = match ty {
        Ty::Bool => vec![("false", vec![]), ("true", vec![])],
        Ty::Option(t) => vec![("None", vec![]), ("Some", vec![(**t).clone()])],
        Ty::Result(a, b) => vec![("Ok", vec![(**a).clone()]), ("Err", vec![(**b).clone()])],
        // Param is a distinct key for each test union in this cases provider.
        Ty::Param(0) => vec![
            ("Choice.A", vec![]),
            ("Choice.B", vec![Ty::Bool]),
            ("Choice.C", vec![Ty::Bool, Ty::Bool]),
        ],
        _ => panic!("unexpected type {ty:?}"),
    };
    Some(
        specs
            .into_iter()
            .map(|(name, fields)| Case {
                name: name.into(),
                fields,
            })
            .collect(),
    )
}

fn product(parts: &[Vec<Pat>]) -> Vec<Vec<Pat>> {
    let mut out = vec![vec![]];
    for part in parts {
        out = out
            .into_iter()
            .flat_map(|prefix| {
                part.iter().map(move |p| {
                    let mut row = prefix.clone();
                    row.push(p.clone());
                    row
                })
            })
            .collect();
    }
    out
}

fn patterns(ty: &Ty, wildcards: bool) -> Vec<Pat> {
    let mut out = if wildcards { vec![Pat::Any] } else { vec![] };
    for (c, case) in cases(ty).unwrap().iter().enumerate() {
        let fields: Vec<_> = case.fields.iter().map(|t| patterns(t, wildcards)).collect();
        out.extend(product(&fields).into_iter().map(|args| Pat::Ctor(c, args)));
    }
    out
}

fn matches(p: &Pat, v: &Pat) -> bool {
    match (p, v) {
        (Pat::Any, _) => true,
        (Pat::Ctor(a, xs), Pat::Ctor(b, ys)) => {
            a == b && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| matches(x, y))
        }
        _ => false,
    }
}

fn row_matches(row: &[Pat], value: &[Pat]) -> bool {
    row.len() == value.len() && row.iter().zip(value).all(|(p, v)| matches(p, v))
}

fn from_witness(w: &Witness, ty: &Ty) -> Pat {
    match w {
        Witness::Any => Pat::Any,
        Witness::Ctor(name, args) => {
            let all = cases(ty).unwrap();
            let (c, case) = all
                .iter()
                .enumerate()
                .find(|(_, c)| &c.name == name)
                .expect("known witness constructor");
            assert_eq!(args.len(), case.fields.len());
            Pat::Ctor(
                c,
                args.iter()
                    .zip(&case.fields)
                    .map(|(w, t)| from_witness(w, t))
                    .collect(),
            )
        }
    }
}

fn check_oracle(rows: &[Vec<Pat>], tys: &[Ty], values: &[Vec<Pat>]) {
    let mut provider = cases;
    let mut cov = Coverage::new(&mut provider);
    let missing = cov
        .missing(rows, tys, values.len() + 1)
        .ok()
        .expect("small finite match fits budget");
    let generated: Vec<Vec<Pat>> = missing
        .iter()
        .map(|r| {
            assert_eq!(r.len(), tys.len());
            r.iter().zip(tys).map(|(w, t)| from_witness(w, t)).collect()
        })
        .collect();
    for value in values {
        assert_eq!(
            generated.iter().any(|r| row_matches(r, value)),
            !rows.iter().any(|r| row_matches(r, value)),
            "types={tys:?}, rows={rows:?}, missing={missing:?}, value={value:?}"
        );
    }
    let mut repaired = rows.to_vec();
    repaired.extend(generated);
    assert!(
        cov.missing(&repaired, tys, values.len() + 1)
            .ok()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn missing_values_match_finite_enumeration() {
    let option = |t| Ty::Option(Box::new(t));
    let result = |a, b| Ty::Result(Box::new(a), Box::new(b));
    let types = vec![
        vec![Ty::Bool],
        vec![option(Ty::Bool)],
        vec![result(Ty::Bool, Ty::Bool)],
        vec![Ty::Param(0)],
        vec![option(option(Ty::Bool))],
        vec![result(option(Ty::Bool), option(Ty::Param(0)))],
        vec![option(result(Ty::Param(0), Ty::Bool))],
        vec![option(Ty::Bool), result(Ty::Bool, Ty::Bool)],
        vec![Ty::Param(0), option(Ty::Bool)],
    ];
    let mut seed = 0x713abc_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    for tys in types {
        let choices = product(&tys.iter().map(|t| patterns(t, true)).collect::<Vec<_>>());
        let values = product(&tys.iter().map(|t| patterns(t, false)).collect::<Vec<_>>());
        if choices.len() <= 12 {
            for mask in 0..1usize << choices.len() {
                let rows: Vec<_> = choices
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| mask & (1 << i) != 0)
                    .map(|(_, r)| r.clone())
                    .collect();
                check_oracle(&rows, &tys, &values);
            }
        }
        for _ in 0..4000 {
            let rows: Vec<_> = (0..next() % 24)
                .map(|_| choices[next() % choices.len()].clone())
                .collect();
            check_oracle(&rows, &tys, &values);
        }
    }
}

#[test]
fn nested_finite_mat001_repairs_complete_matches() {
    let defs = "type Choice = union {\n  A\n  B(Bool)\n  C(Bool, Bool)\n}\n";
    for (ty, arm) in [
        ("Bool", "true"),
        ("Option<Bool>", "Some(false)"),
        ("Result<Bool, Bool>", "Err(true)"),
        ("Choice", "Choice.C(true, _)"),
        (
            "Option<Result<Choice, Bool>>",
            "Some(Ok(Choice.C(_, true)))",
        ),
        (
            "Result<Option<Bool>, Option<Choice>>",
            "Err(Some(Choice.B(false)))",
        ),
    ] {
        let src = format!(
            "module t\n\n{defs}\nfunction f(x: {ty}) -> Unit {{\n  match x {{\n    {arm} => {{}}\n  }}\n}}\n"
        );
        repair_fixes(&[("t.rift", &src)], "MAT001");
    }
}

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
fn realistic_matches_and_repairs_fit_the_budget() {
    for width in [20, 32] {
        repair_fixes(&[("t.rift", &boolean_fields(width, false))], "MAT001");
        let found: Vec<_> = diags(&boolean_fields(width, true))
            .into_iter()
            .filter(|d| !rift::diag::is_lint(d.code))
            .collect();
        assert!(found.is_empty(), "{found:#?}");
    }
    let mut src = String::from(
        "module t\n\nfunction f(x: Option<Result<Text, Bool>>) -> Unit {\n  match x {\n",
    );
    for i in 0..1000 {
        src.push_str(&format!("    Some(Ok(\"command{i}\")) => {{}}\n"));
    }
    src.push_str("  }\n}\n");
    repair_fixes(&[("t.rift", &src)], "MAT001");
}
