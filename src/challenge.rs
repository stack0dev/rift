//! Try alternative implementations in a disposable workspace. A surviving change
//! needs a concrete input where both programs return and the answers differ.
use super::{RunSources, output_error, parse_args, user_diagnostics};
use rift::ast::{DefKind, ExprKind, FnDef, UnOp};
use rift::check::{FnSig, Iface, SymbolId, Ty};
use rift::host::Host;
use rift::json::Json;
use rift::span::Span;
use rift::store::{Located, Workspace};
use rift::tasks::TaskId;
use rift::value::{Value, equal};
use rift::vm::{self, Limits, Native};
use std::process::ExitCode;

mod unique;

struct ProbeHost;
impl Host for ProbeHost {
    fn effect(&mut self, _: &TaskId, name: &str, _: &[Value]) -> Result<Value, String> {
        Err(format!("challenge cannot use effect `{name}`"))
    }
}

struct Change {
    span: Span,
    replacement: String,
}

fn edits(f: &FnDef, sig: &FnSig, text: &str) -> Vec<Change> {
    let body = f.body.as_ref().unwrap().span;
    let mut edits = Vec::new();
    let constants = match sig.ret {
        Ty::Bool => ["false", "true"],
        Ty::Int(_) => ["0", "1"],
        _ => unreachable!(),
    };
    let params = sig
        .params
        .iter()
        .filter(|(_, ty)| ty == &sig.ret)
        .map(|(n, _)| n.as_ref());
    for expr in constants.into_iter().chain(params) {
        let replacement = format!("{{ return {expr} }}");
        if text[body.start as usize..body.end as usize]
            .split_whitespace()
            .ne(replacement.split_whitespace())
        {
            edits.push(Change {
                span: body,
                replacement,
            });
        }
    }
    // Only change operators of parsed expressions in the body. Look up the
    // actual token between children so comments and strings stay untouched.
    let (tokens, _) = rift::lexer::lex(text);
    for e in &f.exprs {
        if e.span.start < body.start || e.span.end > body.end {
            continue;
        }
        let ExprKind::Binary(op, left, right) = e.kind else {
            continue;
        };
        let replacement = match op.symbol() {
            "<" => "<=",
            "<=" => "<",
            ">" => ">=",
            ">=" => ">",
            "==" => "!=",
            "!=" => "==",
            "&&" => "||",
            "||" => "&&",
            "+" => "-",
            "-" => "+",
            _ => continue,
        };
        let start = f.exprs[left.0 as usize].span.end;
        let end = f.exprs[right.0 as usize].span.start;
        let at = tokens.partition_point(|t| t.span.start < start);
        if let Some(tok) = tokens[at..]
            .iter()
            .take_while(|t| t.span.end <= end)
            .find(|t| &text[t.span.start as usize..t.span.end as usize] == op.symbol())
        {
            edits.push(Change {
                span: tok.span,
                replacement: replacement.into(),
            });
        }
    }
    edits
}

fn check(ws: &mut Workspace) -> Option<Located> {
    ws.prove_stops();
    ws.run_examples();
    user_diagnostics(ws)
        .into_iter()
        .find(|d| !rift::diag::is_lint(d.code))
}

fn run(ws: &Workspace, id: SymbolId, args: Vec<Value>) -> Result<Value, vm::Trap> {
    vm::run(
        ws,
        id,
        args,
        &mut ProbeHost,
        Limits {
            native: Native::Off,
            max_steps: Some(100_000),
            tasks: 1,
        },
    )
}

struct Probe {
    args: Vec<Value>,
    answer: Value,
}

// Sample literal boundaries and both neighbors. Keep space for generated inputs.
// Use i128 until we know the target type. A U64 limit can exceed i64::MAX.
fn boundaries(f: &FnDef) -> Vec<i128> {
    let mut values = Vec::new();
    for e in &f.exprs {
        let n = match e.kind {
            ExprKind::Int(n) => i128::from(n),
            ExprKind::Byte(n) => i128::from(n),
            ExprKind::Unary(UnOp::Neg, x) => match f.exprs[x.0 as usize].kind {
                ExprKind::Int(n) => -i128::from(n),
                _ => continue,
            },
            _ => continue,
        };
        for value in [n, n - 1, n + 1] {
            if !values.contains(&value) {
                values.push(value);
                if values.len() == 24 {
                    return values;
                }
            }
        }
    }
    values
}

fn probes(ws: &Workspace, id: SymbolId, sig: &FnSig, f: &FnDef) -> Vec<Probe> {
    let limits = boundaries(f);
    let mut rng = rift::synth::Rng::new(1);
    let mut gen_inputs = rift::r#gen::Generator::new(ws);
    let mut cases = Vec::new();
    for i in 0..if sig.params.is_empty() { 1 } else { 64 } {
        let args: Vec<_> = sig
            .params
            .iter()
            .enumerate()
            .map(|(j, (_, ty))| {
                let grid = if sig.params.len() > 1 { 16 } else { 0 };
                if i < grid {
                    let n = if j % 2 == 0 { i / 4 } else { i % 4 };
                    if *ty == Ty::Bool {
                        Value::Bool(n % 2 != 0)
                    } else {
                        Value::Int(n.into())
                    }
                } else if let Ty::Int(kind) = ty
                    && let Some(&n) = limits.get((i - grid) as usize)
                    && let (lo, hi) = rift::r#gen::int_bounds(*kind)
                    && (lo..=hi).contains(&n)
                {
                    Value::Int(n as i64)
                } else {
                    gen_inputs.value(ty, i, &mut rng)
                }
            })
            .collect();
        if let Ok(answer) = run(ws, id, args.clone()) {
            cases.push(Probe { args, answer });
        }
    }
    cases
}

struct Outcome {
    kind: &'static str,
    detail: String,
    witness: Option<Json>,
}

impl Outcome {
    fn new(kind: &'static str, detail: String) -> Self {
        Self {
            kind,
            detail,
            witness: None,
        }
    }
}

fn compare(ws: &Workspace, id: SymbolId, sig: &FnSig, cases: &[Probe]) -> Outcome {
    let module = ws.files[ws.defs[id as usize].as_ref().unwrap().file as usize]
        .module
        .unwrap();
    let show = |v: &Value, t: &Ty| ws.value_text(v, t, module, 100).0;
    let mut difference = None;
    for case in cases {
        let answer = match run(ws, id, case.args.clone()) {
            Ok(answer) => answer,
            Err(trap) => return Outcome::new("stopped", trap.message),
        };
        if difference.is_none() && !equal(&answer, &case.answer) {
            let args = case
                .args
                .iter()
                .zip(&sig.params)
                .map(|(v, (_, t))| show(v, t))
                .collect::<Vec<_>>();
            let before = show(&case.answer, &sig.ret);
            let after = show(&answer, &sig.ret);
            let call = format!("{}({})", ws.qualified_name(id), args.join(", "));
            difference = Some(Outcome {
                kind: "missed",
                detail: format!("{call} returned {after} instead of {before}"),
                witness: Some(Json::Object(vec![
                    (
                        "args".into(),
                        Json::Array(args.into_iter().map(Json::Str).collect()),
                    ),
                    ("original".into(), Json::Str(before)),
                    ("changed".into(), Json::Str(after)),
                ])),
            });
        }
    }
    difference
        .unwrap_or_else(|| Outcome::new("inconclusive", "no different answer observed".into()))
}

fn target<'a>(ws: &'a Workspace, name: &str) -> Result<(SymbolId, &'a FnSig, &'a FnDef), String> {
    let id = name
        .split_once('.')
        .and_then(|(m, n)| ws.lookup(m, n))
        .ok_or_else(|| format!("unknown function `{name}`, expected MODULE.FUNCTION"))?;
    let def = ws.defs[id as usize].as_ref().unwrap();
    let Some(DefKind::Function(f)) = def.parsed.as_ref().map(|d| &d.kind) else {
        return Err(format!("`{name}` is not a function"));
    };
    let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
        return Err(format!("no signature for `{name}`"));
    };
    let scalar = |ty: &Ty| matches!(ty, Ty::Int(_) | Ty::Bool);
    if ws.is_builtin_def(id)
        || f.body.is_none()
        || !sig.tparams.is_empty()
        || !sig.inout.is_empty()
        || sig.effects.0 != 0
        || !sig.spread.is_empty()
        || !scalar(&sig.ret)
        || !sig.params.iter().all(|(_, ty)| scalar(ty))
    {
        return Err("challenge needs a pure, non-generic user function with integer or Bool inputs and result and no inout parameters".into());
    }
    Ok((id, sig, f))
}

pub(super) fn command(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["fn", "limit", "threads"], &["json", "unique"], false)?
    else {
        return Ok(ExitCode::SUCCESS);
    };
    let name = args
        .value("fn")
        .ok_or("challenge needs --fn MODULE.FUNCTION")?;
    let limit = args.num("limit", 32)?;
    if limit == 0 {
        return Err("--limit must be positive".into());
    }
    let json = args.has("json");
    let (mut ws, _) =
        RunSources::read(&args)?.build(args.num("threads", rift::par::default_threads())?);
    if let Some(d) = check(&mut ws) {
        if json {
            say!(
                "{}",
                Json::Object(vec![
                    ("ok".into(), Json::Bool(false)),
                    ("baseline".into(), rift::report::located(&d, None))
                ])
            );
        } else {
            say!("Fix the original program first.\n{}", super::human(&d));
        }
        return Ok(ExitCode::from(2));
    }
    let (id, signature, f) = target(&ws, name)?;
    let sig = signature.clone();
    let original = ws.def_text(id).to_owned();

    let cases = probes(&ws, id, &sig, f);
    if cases.is_empty() {
        let error = "no sample input completed in the original function";
        if json {
            say!(
                "{}",
                Json::Object(vec![
                    ("ok".into(), Json::Bool(false)),
                    ("function".into(), Json::Str(name.into())),
                    ("probes".into(), Json::Num("0".into())),
                    ("error".into(), Json::Str(error.into())),
                ])
            );
        } else {
            say!("{name}  {error}");
        }
        return Ok(ExitCode::from(2));
    }
    if args.has("unique") {
        let contract = unique::Contract::new(&ws, id, f, &sig);
        let report = unique::check(&mut ws, id, &sig, contract, &cases, limit);
        if json {
            say!(
                "{}",
                Json::Object(vec![
                    ("ok".into(), Json::Bool(report.code == 0)),
                    ("function".into(), Json::Str(name.into())),
                    ("status".into(), Json::Str(report.status.into())),
                    ("detail".into(), Json::Str(report.detail)),
                    ("witness".into(), report.witness),
                    ("probes".into(), Json::Num(cases.len().to_string())),
                    ("attempts".into(), Json::Num(report.attempts.to_string())),
                ])
            );
        } else {
            say!("{name}  {}  {}", report.status, report.detail);
        }
        return Ok(ExitCode::from(report.code));
    }
    let changes = edits(f, &sig, &original);
    let total = changes.len();
    // Resolve file coordinates before any replacement changes the line count.
    let trials = changes
        .into_iter()
        .take(limit)
        .map(|change| {
            let at = ws.locate_span(id, change.span).expect("user function");
            (change, at)
        })
        .collect::<Vec<_>>();
    let mut missed = 0;
    let mut rows = Vec::new();
    for (change, at) in trials {
        let mut trial = original.clone();
        trial.replace_range(
            change.span.start as usize..change.span.end as usize,
            &change.replacement,
        );
        ws.replace_def(id, trial);
        let Outcome {
            kind: outcome,
            detail,
            witness,
        } = if let Some(d) = check(&mut ws) {
            let kind = match d.code {
                "STP001" | "LAW006" => "inconclusive",
                _ if rift::diag::is_error(d.code) => "invalid",
                _ => "caught",
            };
            Outcome::new(kind, format!("{} {}", d.code, d.message))
        } else {
            compare(&ws, id, &sig, &cases)
        };
        missed += usize::from(outcome == "missed");
        if !json {
            say!(
                "{outcome}  {}:{}:{}  {}  {detail}",
                at.file,
                at.line,
                at.col,
                change.replacement
            );
        }
        rows.push(Json::Object(vec![
            ("file".into(), Json::Str(at.file)),
            ("line".into(), Json::Num(at.line.to_string())),
            ("column".into(), Json::Num(at.col.to_string())),
            ("end_line".into(), Json::Num(at.end_line.to_string())),
            ("end_column".into(), Json::Num(at.end_col.to_string())),
            ("replacement".into(), Json::Str(change.replacement)),
            ("outcome".into(), Json::Str(outcome.into())),
            ("detail".into(), Json::Str(detail)),
            ("witness".into(), witness.unwrap_or(Json::Null)),
        ]));
    }
    if json {
        say!(
            "{}",
            Json::Object(vec![
                ("ok".into(), Json::Bool(missed == 0)),
                ("function".into(), Json::Str(name.into())),
                ("probes".into(), Json::Num(cases.len().to_string())),
                ("missed".into(), Json::Num(missed.to_string())),
                (
                    "remaining".into(),
                    Json::Num((total - rows.len()).to_string())
                ),
                ("trials".into(), Json::Array(rows)),
            ])
        );
    } else {
        say!(
            "{name}  {} trials, {missed} missed, {} remaining, {} successful baseline calls",
            rows.len(),
            total - rows.len(),
            cases.len()
        );
    }
    Ok(ExitCode::from(u8::from(missed > 0)))
}
