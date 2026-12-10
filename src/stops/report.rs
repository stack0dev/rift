//! The report of proved sites: what `rift stops`, the tool `rift_stops`, and the last
//! line of `rift check` print, from the sites the workspace keeps
//! (`Workspace::prove_stops`).

use std::collections::BTreeMap;

use super::{Counts, Kind, NOT_ANALYSED, Site, Verdict};
use crate::json::Json;
use crate::store::{Location, Workspace, is_builtin_path};

/// Which sites a report shows. A site must pass every filter given.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// Only the sites of the function with this name, or `module.name`.
    pub function: Option<String>,
    pub kind: Option<Kind>,
    /// Only the sites that are not proved.
    pub open: bool,
    /// The sites of the prelude's own code too.
    pub prelude: bool,
}

/// One site of the report.
#[derive(Clone, Debug)]
pub struct Row {
    /// The function, as `module.name`.
    pub function: String,
    pub at: Location,
    pub site: Site,
}

/// The sites that pass `filter`, in file order.
pub fn rows(ws: &Workspace, filter: &Filter) -> Vec<Row> {
    let mut out = Vec::new();
    for f in &ws.files {
        if is_builtin_path(&f.path) && !filter.prelude {
            continue;
        }
        for &id in &f.chunks {
            let Some(sites) = ws.stop_sites(id) else {
                continue;
            };
            let function = ws.qualified_name(id);
            if let Some(want) = &filter.function {
                let bare = function.split_once('.').map_or(&*function, |(_, n)| n);
                if *want != function && want != bare {
                    continue;
                }
            }
            for site in sites {
                if filter.kind.is_some_and(|k| k != site.kind)
                    || (filter.open && site.verdict == Verdict::Proved)
                {
                    continue;
                }
                let Some(at) = ws.locate_span(id, site.span) else {
                    continue;
                };
                out.push(Row {
                    function: function.clone(),
                    at,
                    site: site.clone(),
                });
            }
        }
    }
    out
}

/// The counts of every site of the user's files.
pub fn counts(ws: &Workspace) -> Counts {
    let mut c = Counts::default();
    for f in &ws.files {
        if is_builtin_path(&f.path) {
            continue;
        }
        for &id in &f.chunks {
            for site in ws.stop_sites(id).unwrap_or_default() {
                c.add(site);
            }
        }
    }
    c
}

/// The counts per kind, for the kinds that have a site.
pub fn by_kind(rows: &[Row]) -> BTreeMap<Kind, Counts> {
    let mut out: BTreeMap<Kind, Counts> = BTreeMap::new();
    for r in rows {
        out.entry(r.site.kind).or_default().add(&r.site);
    }
    out
}

/// `stops: N sites, P proved, O open, F fail`.
pub fn summary(c: &Counts) -> String {
    format!(
        "stops: {} sites, {} proved, {} open, {} fail",
        c.sites, c.proved, c.open, c.fails
    )
}

/// The line that names the kinds of run-time error no site stands for.
pub fn not_analysed() -> String {
    format!("stops: not analysed: {}", NOT_ANALYSED.join("; "))
}

/// One line per site: function, position, kind, what, verdict, and for an open site
/// the condition that would prove it. Then the counts per kind and the two lines of
/// `rift check`.
pub fn text(rows: &[Row]) -> String {
    let mut out = String::new();
    for r in rows {
        let s = &r.site;
        out.push_str(&format!(
            "{} {}:{}:{} {} `{}` {}",
            r.function,
            r.at.file,
            r.at.line,
            r.at.col,
            s.kind.name(),
            s.what,
            s.verdict.name()
        ));
        if s.in_task {
            out.push_str(" in the spawned task");
        }
        if let Verdict::Open(condition) = &s.verdict {
            out.push_str(&format!(": {condition}"));
            if s.gave_up {
                out.push_str(" (the engine reached its bound on work)");
            }
        }
        out.push('\n');
    }
    for (kind, c) in by_kind(rows) {
        out.push_str(&format!(
            "{}: {} sites, {} proved, {} open, {} fail\n",
            kind.name(),
            c.sites,
            c.proved,
            c.open,
            c.fails
        ));
    }
    out.push_str(&summary(&Counts::of(rows.iter().map(|r| &r.site))));
    out.push('\n');
    out.push_str(&not_analysed());
    out.push('\n');
    out
}

fn num(v: impl ToString) -> Json {
    Json::Num(v.to_string())
}

fn counts_json(c: &Counts) -> Json {
    Json::Object(vec![
        ("sites".into(), num(c.sites)),
        ("proved".into(), num(c.proved)),
        ("open".into(), num(c.open)),
        ("fail".into(), num(c.fails)),
    ])
}

/// The report as JSON: `sites`, the counts, the counts per kind, and `not_analysed`.
pub fn json(rows: &[Row]) -> Json {
    let sites = rows
        .iter()
        .map(|r| {
            let s = &r.site;
            let mut fields = vec![
                ("function".into(), Json::Str(r.function.clone())),
                ("file".into(), Json::Str(r.at.file.clone())),
                ("line".into(), num(r.at.line)),
                ("column".into(), num(r.at.col)),
                ("end_line".into(), num(r.at.end_line)),
                ("end_column".into(), num(r.at.end_col)),
                ("kind".into(), Json::Str(s.kind.name().into())),
                ("what".into(), Json::Str(s.what.clone())),
                ("verdict".into(), Json::Str(s.verdict.name().into())),
            ];
            if s.in_task {
                fields.push(("task".into(), Json::Bool(true)));
            }
            if let Verdict::Open(condition) = &s.verdict {
                fields.push(("condition".into(), Json::Str(condition.clone())));
                if s.gave_up {
                    fields.push(("gave_up".into(), Json::Bool(true)));
                }
            }
            Json::Object(fields)
        })
        .collect();
    let kinds = by_kind(rows)
        .into_iter()
        .map(|(k, c)| (k.name().to_string(), counts_json(&c)))
        .collect();
    Json::Object(vec![
        ("sites".into(), Json::Array(sites)),
        (
            "counts".into(),
            counts_json(&Counts::of(rows.iter().map(|r| &r.site))),
        ),
        ("kinds".into(), Json::Object(kinds)),
        (
            "not_analysed".into(),
            Json::Array(
                NOT_ANALYSED
                    .iter()
                    .map(|s| Json::Str(s.to_string()))
                    .collect(),
            ),
        ),
    ])
}
