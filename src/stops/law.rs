//! The verdict of a law (plan 098): whether the law holds for every input, from the
//! sites the workspace keeps (`Workspace::prove_stops`).
//!
//! - `proved`: every `law` site of the body is proved (each `return` gives `true` under
//!   the law's `requires`), every other site of the law is proved, and so is every site
//!   of every function the law can reach. So no input makes the law false, and no input
//!   stops it with an error of an analysed kind (`Kind`).
//! - `fails`: a `law` site fails (the value is `false` on every run that reaches that
//!   `return`) and the run on generated inputs found an input for which the law is
//!   false. The site alone is not enough: a `return false` behind a test the engine
//!   cannot decide (`if t + "" != t { return false }`) fails as a site and is reached
//!   by no run.
//! - `tried`: neither. The law is known only by the inputs it ran on.
//!
//! The verdict is read from the sites of the last `prove_stops`, and there is none
//! while a definition changed since (`Workspace::stops_current`).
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
use crate::store::{FileKind, Found, LawFailure, Location, Workspace};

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
        _ if site.kind == Kind::Law => format!(
            "{what} at {place} is false on every run that reaches it, and no input tried was false"
        ),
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

/// How the run of a law on generated inputs ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    /// True for every input tried.
    Passed,
    /// False for an input (`LAW001`).
    False,
    /// Stopped by a run-time error a site stands for (`LAW002`).
    Stopped,
    /// Ended at the step limit, the nesting of calls, or another error no site stands
    /// for (`LAW002`).
    Limit,
    /// The `requires` let too few inputs through (`LAW006`).
    Rejected,
}

impl Run {
    pub fn name(self) -> &'static str {
        match self {
            Run::Passed => "passed",
            Run::False => "false",
            Run::Stopped => "stopped",
            Run::Limit => "limit",
            Run::Rejected => "rejected",
        }
    }
}

/// How the last run of law `id` ended, or `None` when it has not run.
pub fn run_of(ws: &Workspace, id: SymbolId) -> Option<Run> {
    let e = ws.defs.get(id as usize)?.as_ref()?;
    match &e.results.as_ref()?.found {
        Found::Law(None) => Some(Run::Passed),
        Found::Law(Some(LawFailure::False(_))) => Some(Run::False),
        Found::Law(Some(LawFailure::Stopped(_, message, _))) => {
            Some(match super::audit::kind_of(message) {
                Some(_) => Run::Stopped,
                None => Run::Limit,
            })
        }
        Found::Law(Some(LawFailure::Rejected { .. })) => Some(Run::Rejected),
        Found::Examples { .. } => None,
    }
}

/// The verdict of law `id`, or `None` for a definition that is not a law or whose sites
/// are not decided: it or a definition it names has an error, or a definition changed
/// since the sites were decided.
pub fn verdict(ws: &Workspace, id: SymbolId) -> Option<LawVerdict> {
    if !ws.stops_current() {
        return None;
    }
    let e = ws.defs.get(id as usize)?.as_ref()?;
    if !matches!(e.parsed.as_ref()?.kind, DefKind::Law(_)) {
        return None;
    }
    let results = e.stops.as_ref()?;
    let fails = |s: &Site| s.kind == Kind::Law && s.verdict == Verdict::Fails;
    if results.sites.iter().any(fails) && run_of(ws, id) == Some(Run::False) {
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
                Some(DefKind::Law(_)) => {
                    if let Some(why) = unproved(ws, at) {
                        return Some(LawVerdict::Tried(why));
                    }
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
    /// How the law's run on generated inputs ended, when it ran.
    pub run: Option<Run>,
}

impl Row {
    /// The law is proved and its run gave no diagnostic. A proved law can still end at
    /// the step limit for every input; `rift check` does not count that one.
    pub fn proved_and_passed(&self) -> bool {
        self.verdict == LawVerdict::Proved && self.run == Some(Run::Passed)
    }
}

/// Qualified names of declared user laws whose verdict could not be decided
/// (for example because the law has a syntax error, or it or a callee has a check error).
pub fn undecided(ws: &Workspace) -> Vec<String> {
    let mut out = Vec::new();
    for f in &ws.files {
        if f.kind != FileKind::User {
            continue;
        }
        for &id in &f.chunks {
            let is_law = ws
                .headers
                .get(id as usize)
                .and_then(Option::as_ref)
                .is_some_and(|h| h.shape == crate::ast::Shape::Law)
                || ws
                    .defs
                    .get(id as usize)
                    .and_then(Option::as_ref)
                    .and_then(|e| e.parsed.as_ref())
                    .is_some_and(|d| matches!(d.kind, DefKind::Law(_)));
            if is_law && verdict(ws, id).is_none() {
                out.push(ws.qualified_name(id));
            }
        }
    }
    out
}

/// The verdict of every law of the user's files whose sites are decided, in file order.
pub fn rows(ws: &Workspace) -> Vec<Row> {
    let mut out = Vec::new();
    for f in &ws.files {
        if f.kind != FileKind::User {
            continue;
        }
        let mut base = ws.file_first_chunk_line(f);
        for &id in &f.chunks {
            let chunk_lines = ws.def_newlines(id);
            let Some(verdict) = verdict(ws, id) else {
                base += chunk_lines;
                continue;
            };
            let name = (ws.defs[id as usize].as_ref())
                .and_then(|e| e.parsed.as_ref())
                .map(|d| d.name.span);
            let Some(at) = name.and_then(|span| ws.locate_span_at(id, span, base)) else {
                base += chunk_lines;
                continue;
            };
            out.push(Row {
                law: ws.qualified_name(id),
                at,
                verdict,
                run: run_of(ws, id),
            });
            base += chunk_lines;
        }
    }
    out
}

/// The rows as JSON: for each law its name, the position of its name, the verdict, for
/// a law that is `tried` what is missing (`why`), and how its run ended (`run`).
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
                if let Some(run) = r.run {
                    fields.push(("run".to_string(), Json::Str(run.name().into())));
                }
                Json::Object(fields)
            })
            .collect(),
    )
}
