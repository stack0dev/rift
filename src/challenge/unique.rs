//! Ask whether one input admits two different results. Keep the temporary
//! definitions in the original file so that imports have their normal meaning.
use super::{Probe, run};
use rift::ast::{BinOp, ExprId, ExprKind, FnDef};
use rift::check::{FnSig, SymbolId, Ty};
use rift::json::Json;
use rift::stops::{self, Kind, Verdict};
use rift::store::Workspace;
use rift::value::{Value, equal};
use std::fmt::Write;

fn ty(t: &Ty) -> &'static str {
    match t {
        Ty::Int(k) => k.name(),
        Ty::Bool => "Bool",
        _ => unreachable!(),
    }
}

enum Proof {
    // A scalar expression over the inputs fixes the result directly.
    Determined,
    // Other contracts need the prover to compare two hypothetical answers.
    Compare(String),
}

pub(super) struct Contract {
    accept: String,
    proof: Option<Proof>,
    limits: Vec<i128>,
}

// For a scalar formula, collect only actual references to the result. Do not
// substitute in comments, field names, or expressions with their own bindings.
fn references(f: &FnDef, root: ExprId) -> Option<Vec<rift::span::Span>> {
    let mut todo = vec![root];
    let mut refs = Vec::new();
    while let Some(id) = todo.pop() {
        match &f.exprs[id.0 as usize].kind {
            ExprKind::Int(_) | ExprKind::Byte(_) | ExprKind::Bool(_) => {}
            ExprKind::Name(n) if &*n.text == "result" => refs.push(n.span),
            ExprKind::Name(n) if f.params.iter().any(|(p, _)| p.text == n.text) => {}
            ExprKind::Unary(_, a) => todo.push(*a),
            ExprKind::Binary(_, a, b) => todo.extend([*a, *b]),
            ExprKind::If(c, a, b) => todo.extend([*c, *a, *b]),
            _ => return None,
        }
    }
    Some(refs)
}

impl Contract {
    pub(super) fn new(ws: &Workspace, id: SymbolId, f: &FnDef, sig: &FnSig) -> Self {
        let src = ws.def_text(id);
        let module = ws.qualified_name(id);
        let module = module.split_once('.').unwrap().0;
        let fresh = |stem: &str| {
            let mut name = format!("rift_challenge_{stem}");
            while src.contains(&name) || ws.lookup(module, &name).is_some() {
                name.push('x');
            }
            name
        };
        let a = fresh("first");
        let b = fresh("second");
        let ret = ty(&sig.ret);
        let mut params = String::new();
        for (name, t) in &sig.params {
            write!(params, "{name}: {}, ", ty(t)).unwrap();
        }
        let text = |e: ExprId| {
            let span = f.exprs[e.0 as usize].span;
            &src[span.start as usize..span.end as usize]
        };
        let mut reqs = String::new();
        for &e in &f.requires {
            writeln!(reqs, "requires {}", text(e)).unwrap();
        }
        let mut accept = format!(
            "function {}({params}{a}: {ret}) -> {ret}\n{reqs}",
            fresh("accept")
        );
        for &e in &f.ensures {
            writeln!(accept, "ensures {}", text(e)).unwrap();
        }
        writeln!(accept, "{{ return {a} }}").unwrap();

        // Prove equality with two independent outputs. A disjunction of the
        // form G || result == E, with G and E input-only, forces both answers
        // to E whenever G is false. A disagreement must therefore satisfy G.
        // This preserves the separate cases of a piecewise specification.
        let proof = (|| {
            let mut law = format!(
                "law {}({params}{a}: {ret}, {b}: {ret})\n{reqs}",
                fresh("unique")
            );
            for &e in &f.requires {
                references(f, e)?;
            }
            for &e in &f.ensures {
                let refs = references(f, e)?;
                let start = f.exprs[e.0 as usize].span.start;
                for name in [&a, &b] {
                    let mut formula = text(e).to_owned();
                    // The stack in references visits the right operand first.
                    for span in &refs {
                        formula.replace_range(
                            (span.start - start) as usize..(span.end - start) as usize,
                            name,
                        );
                    }
                    writeln!(law, "requires {formula}").unwrap();
                }
                let mut guards = Vec::new();
                let mut tail = e;
                while let ExprKind::Binary(BinOp::Or, left, right) = f.exprs[tail.0 as usize].kind {
                    if !references(f, left)?.is_empty() {
                        break;
                    }
                    guards.push(text(left));
                    tail = right;
                }
                if let ExprKind::Binary(BinOp::Eq, l, r) = f.exprs[tail.0 as usize].kind {
                    let result = |x: ExprId| matches!(&f.exprs[x.0 as usize].kind, ExprKind::Name(n) if &*n.text == "result");
                    if (result(l) && references(f, r)?.is_empty())
                        || (result(r) && references(f, l)?.is_empty())
                    {
                        if guards.is_empty() {
                            return Some(Proof::Determined);
                        } else {
                            writeln!(law, "requires ({})", guards.join(") || (")).unwrap();
                        }
                    }
                }
            }
            writeln!(law, "{{ return {a} == {b} }}").unwrap();
            Some(Proof::Compare(law))
        })();
        Self {
            accept,
            proof,
            limits: super::boundaries(f),
        }
    }
}

fn alternatives(probe: &Probe, ret: &Ty, limits: &[i128]) -> Vec<Value> {
    let Ty::Int(kind) = ret else {
        return vec![Value::Bool(!probe.answer.as_bool())];
    };
    let (lo, hi) = rift::r#gen::int_bounds(*kind);
    let n = if kind.signed() {
        probe.answer.as_int() as i128
    } else {
        probe.answer.as_int() as u64 as i128
    };
    let mut values = Vec::new();
    for value in [0, 1, -1, n - 1, n + 1, lo, hi]
        .into_iter()
        .chain(limits.iter().copied())
    {
        if value != n && (lo..=hi).contains(&value) && !values.contains(&value) {
            values.push(value);
        }
    }
    values.into_iter().map(|n| Value::Int(n as i64)).collect()
}

pub(super) struct Report {
    pub status: &'static str,
    pub detail: String,
    pub witness: Json,
    pub attempts: usize,
    pub code: u8,
}

pub(super) fn check(
    ws: &mut Workspace,
    id: SymbolId,
    sig: &FnSig,
    contract: Contract,
    cases: &[Probe],
    limit: usize,
) -> Report {
    let file = ws.defs[id as usize].as_ref().unwrap().file;
    let module = ws.files[file as usize].module.unwrap();
    let mut attempts = 0;
    let unknown = |attempts| Report {
        status: "inconclusive",
        detail: "No disagreement found. Uniqueness remains unproved.".into(),
        witness: Json::Null,
        attempts,
        code: 2,
    };
    let (accept, _) = ws.add_def(file, contract.accept);
    if ws
        .diagnostics()
        .iter()
        .any(|d| rift::diag::is_error(d.code))
    {
        return unknown(0);
    }
    for case in cases {
        for other in alternatives(case, &sig.ret, &contract.limits)
            .into_iter()
            .take(limit)
        {
            let mut args = case.args.clone();
            args.push(other.clone());
            attempts += 1;
            if !run(ws, accept, args).is_ok_and(|v| equal(&v, &other)) {
                continue;
            }
            let show = |v: &Value, t: &Ty| ws.value_text(v, t, module, 100).0;
            let inputs: Vec<_> = case
                .args
                .iter()
                .zip(&sig.params)
                .map(|(v, (_, t))| show(v, t))
                .collect();
            let first = show(&case.answer, &sig.ret);
            let second = show(&other, &sig.ret);
            return Report {
                status: "ambiguous",
                detail: format!(
                    "{}({}) permits both {first} and {second}",
                    ws.qualified_name(id),
                    inputs.join(", ")
                ),
                witness: Json::Object(vec![
                    (
                        "args".into(),
                        Json::Array(inputs.into_iter().map(Json::Str).collect()),
                    ),
                    (
                        "answers".into(),
                        Json::Array(vec![Json::Str(first), Json::Str(second)]),
                    ),
                ]),
                attempts,
                code: 1,
            };
        }
    }
    let proved = match contract.proof {
        None => false,
        Some(Proof::Determined) => true,
        Some(Proof::Compare(law)) => {
            let (proof, _) = ws.add_def(file, law);
            !ws.diagnostics()
                .iter()
                .any(|d| rift::diag::is_error(d.code))
                && stops::analyse_whole(ws, proof).is_some_and(|analysis| {
                    !analysis.gave_up
                        && analysis
                            .sites
                            .iter()
                            .any(|s| s.kind == Kind::Law && s.verdict == Verdict::Proved)
                })
        }
    };
    if proved {
        return Report {
            status: "unique",
            detail: "The contract permits at most one result per input.".into(),
            witness: Json::Null,
            attempts,
            code: 0,
        };
    }
    unknown(attempts)
}
