//! The verdict of a law (plan 098): whether the law holds for every input, from the
//! sites the workspace keeps (`Workspace::prove_stops`).
//!
//! - `proved`: every `law` site of the body is proved (each `return` gives `true` under
//!   the law's `requires`), every other site of the law is proved, and so is every site
//!   of every function the law can reach. So no input makes the law false, and no input
//!   stops it with an error of an analysed kind (`Kind`).
//! - `fails`: a `law` site fails: the value is `false` on every run that reaches that
//!   `return`.
//! - `tried`: neither. The law is known only by the inputs it ran on.
//!
//! `proved` says nothing about the errors no site stands for (`NOT_ANALYSED`): a proved
//! law can still end at the step limit or at 100,000 nested calls, which is `LAW002`.
//!
//! The functions a law can reach are the definitions it names, the ones those name, and
//! so on. A prelude function is not followed: what it stops on is a site of each call
//! (`facts.rs`). A function that the law names but never calls counts too, which can
//! only turn `proved` into `tried`.
//!
//! A proved law still runs on its generated inputs. A run that is false, or that stops
//! with an error of an analysed kind, is a defect of Rift: `failed_proof` makes its
//! report.

use std::collections::HashSet;

use super::{Kind, Site, Verdict, mutant};
use crate::ast::DefKind;
use crate::check::SymbolId;
use crate::json::Json;
use crate::store::{Location, PRELUDE_PATH, Workspace};

/// How the report of a proved law that failed starts.
pub const REPORT: &str = "internal: a proved law failed";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LawVerdict {
    /// The law is true for every input.
    Proved,
    /// The law is not proved. The text says what is missing.
    Tried(String),
    /// The law is false on every run that reaches one of its `return`s.
    Fails,
}

impl LawVerdict {
    pub fn name(&self) -> &'static str {
        match self {
            LawVerdict::Proved => "proved",
            LawVerdict::Tried(_) => "tried",
            LawVerdict::Fails => "fails",
        }
    }
}

/// A site that is not proved, as the reason a law is not: `kind `what` at file:line:col
/// in `module.name` is open: condition`.
fn missing(ws: &Workspace, id: SymbolId, site: &Site) -> String {
    let place = match ws.locate_span(id, site.span) {
        Some(at) => format!("{}:{}:{}", at.file, at.line, at.col),
        None => ws.qualified_name(id),
    };
    let what = match site.kind {
        Kind::Law => "the value returned".to_string(),
        kind => format!("{} `{}`", kind.name(), site.what),
    };
    match &site.verdict {
        Verdict::Open(condition) if site.kind == Kind::Law => {
            format!("{what} at {place} is not proved to be true: {condition}")
        }
        Verdict::Open(condition) => format!("{what} at {place} is open: {condition}"),
        _ => format!("{what} at {place} fails"),
    }
}

/// The first reason the sites of definition `id` leave a law unproved, or `None` when
/// every site is proved.
fn unproved(ws: &Workspace, id: SymbolId) -> Option<String> {
    let name = || ws.qualified_name(id);
    let Some(results) = ws.defs.get(id as usize)?.as_ref()?.stops.as_ref() else {
        return Some(format!("the sites of `{}` are not decided", name()));
    };
    if results.gave_up || results.sites.iter().any(|s| s.gave_up) {
        return Some(format!(
            "the checker reached its bound on work in `{}`",
            name()
        ));
    }
    (results.sites.iter())
        .find(|s| s.verdict != Verdict::Proved)
        .map(|s| missing(ws, id, s))
}

/// The verdict of law `id`, or `None` for a definition that is not a law or whose sites
/// are not decided (it or a definition it names has an error).
pub fn verdict(ws: &Workspace, id: SymbolId) -> Option<LawVerdict> {
    let e = ws.defs.get(id as usize)?.as_ref()?;
    if !matches!(e.parsed.as_ref()?.kind, DefKind::Law(_)) {
        return None;
    }
    let results = e.stops.as_ref()?;
    let fails = |s: &Site| s.kind == Kind::Law && s.verdict == Verdict::Fails;
    if results.sites.iter().any(fails) {
        return Some(LawVerdict::Fails);
    }
    if let Some(why) = unproved(ws, id) {
        return Some(LawVerdict::Tried(why));
    }
    if mutant(86) {
        return Some(LawVerdict::Proved);
    }
    // Every function the law can reach, outside the prelude.
    let in_prelude = |d: SymbolId| {
        let module = (ws.headers.get(d as usize))
            .and_then(Option::as_ref)
            .map(|h| h.module);
        module.is_some() && module == ws.prelude
    };
    let mut seen: HashSet<SymbolId> = HashSet::from([id]);
    let mut todo = vec![id];
    while let Some(at) = todo.pop() {
        let Some(e) = ws.defs.get(at as usize).and_then(Option::as_ref) else {
            continue;
        };
        if at != id {
            match e.parsed.as_ref().map(|d| &d.kind) {
                Some(DefKind::Function(f)) if f.body.is_some() => {
                    if let Some(why) = unproved(ws, at) {
                        return Some(LawVerdict::Tried(why));
                    }
                }
                Some(DefKind::Function(_)) => {
                    return Some(LawVerdict::Tried(format!(
                        "`{}` has no body to decide",
                        ws.qualified_name(at)
                    )));
                }
                // A type, or a definition that does not parse (then the law has no
                // sites either).
                _ => {}
            }
        }
        for &d in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
            if !in_prelude(d) && seen.insert(d) {
                todo.push(d);
            }
        }
    }
    Some(LawVerdict::Proved)
}

/// The report of a proved law that ran and was false or stopped: the law, what
/// happened, and the input. `None` when the failure says nothing against the proof: the
/// law is not proved, or it stopped with an error no site stands for (the step limit,
/// the nesting of calls).
pub fn failed_proof(
    ws: &Workspace,
    id: SymbolId,
    stopped: Option<&str>,
    inputs: &[String],
) -> Option<String> {
    if stopped.is_some_and(|message| super::audit::kind_of(message).is_none()) {
        return None;
    }
    if verdict(ws, id) != Some(LawVerdict::Proved) {
        return None;
    }
    let what = match stopped {
        Some(message) => format!("stopped: {message}"),
        None => "is false".to_string(),
    };
    let input = if inputs.is_empty() {
        "no input".to_string()
    } else {
        inputs.join(", ")
    };
    Some(format!(
        "{REPORT}: law `{}` {what}, for {input}",
        ws.qualified_name(id)
    ))
}

/// One law of the report.
#[derive(Clone, Debug)]
pub struct Row {
    /// The law, as `module.name`.
    pub law: String,
    pub at: Location,
    pub verdict: LawVerdict,
}

/// The verdict of every law of the user's files whose sites are decided, in file order.
pub fn rows(ws: &Workspace) -> Vec<Row> {
    let mut out = Vec::new();
    for f in &ws.files {
        if f.path == PRELUDE_PATH {
            continue;
        }
        for &id in &f.chunks {
            let Some(verdict) = verdict(ws, id) else {
                continue;
            };
            let name = (ws.defs[id as usize].as_ref())
                .and_then(|e| e.parsed.as_ref())
                .map(|d| d.name.span);
            let Some(at) = name.and_then(|span| ws.locate_span(id, span)) else {
                continue;
            };
            out.push(Row {
                law: ws.qualified_name(id),
                at,
                verdict,
            });
        }
    }
    out
}

/// The rows as JSON: for each law its name, the position of its name, the verdict, and
/// for a law that is `tried` what is missing (`why`).
pub fn json(rows: &[Row]) -> Json {
    let num = |v: u32| Json::Num(v.to_string());
    Json::Array(
        rows.iter()
            .map(|r| {
                let mut fields = vec![
                    ("law".to_string(), Json::Str(r.law.clone())),
                    ("file".to_string(), Json::Str(r.at.file.clone())),
                    ("line".to_string(), num(r.at.line)),
                    ("column".to_string(), num(r.at.col)),
                    ("verdict".to_string(), Json::Str(r.verdict.name().into())),
                ];
                if let LawVerdict::Tried(why) = &r.verdict {
                    fields.push(("why".to_string(), Json::Str(why.clone())));
                }
                Json::Object(fields)
            })
            .collect(),
    )
}
