//! The report of proved sites: what `rift stops`, the tool `rift_stops`, and the last
//! line of `rift check` print, from the sites the workspace keeps
//! (`Workspace::prove_stops`).

use std::collections::BTreeMap;

use super::{Counts, Kind, NOT_ANALYSED, Site, Verdict};
use crate::json::Json;
use crate::store::{FileKind, Location, Workspace};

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

/// Work counters recorded during stop-report generation so tests can verify linear work
/// and pagination bounds directly without wall-clock assertions.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReportWork {
    pub scanned_bytes: u64,
    pub located_sites: u64,
}

/// The sites that pass `filter`, in file order.
pub fn rows(ws: &Workspace, filter: &Filter) -> Vec<Row> {
    rows_with_work(ws, filter).0
}

/// Like [`rows`], also returning the work counters (`scanned_bytes` and `located_sites`).
pub fn rows_with_work(ws: &Workspace, filter: &Filter) -> (Vec<Row>, ReportWork) {
    let mut out = Vec::new();
    let mut work = ReportWork::default();
    for f in &ws.files {
        let include_all = f.kind == FileKind::User || filter.prelude;
        let check_strict_std = !include_all && f.kind == FileKind::Std;
        if !include_all && !check_strict_std {
            continue;
        }
        let mut base = ws.file_first_chunk_line(f);
        work.scanned_bytes += f.preamble_text.len() as u64;
        for &id in &f.chunks {
            let chunk_lines = ws.def_newlines(id);
            work.scanned_bytes += ws.def_text(id).len() as u64;
            if check_strict_std && !ws.is_strict_std_def(id) {
                base += chunk_lines;
                continue;
            }
            let Some(sites) = ws.stop_sites(id) else {
                base += chunk_lines;
                continue;
            };
            let function = ws.qualified_name(id);
            if let Some(want) = &filter.function {
                let bare = function.split_once('.').map_or(&*function, |(_, n)| n);
                if *want != function && want != bare {
                    base += chunk_lines;
                    continue;
                }
            }
            for site in sites {
                if filter.kind.is_some_and(|k| k != site.kind)
                    || (filter.open && site.verdict == Verdict::Proved)
                {
                    continue;
                }
                work.located_sites += 1;
                work.scanned_bytes += ws.def_text(id).len() as u64;
                let Some(at) = ws.locate_span_at(id, site.span, base) else {
                    continue;
                };
                out.push(Row {
                    function: function.clone(),
                    at,
                    site: site.clone(),
                });
            }
            base += chunk_lines;
        }
    }
    (out, work)
}

/// The counts of every site of the user's files, plus any embedded standard-library
/// definitions reachable from strict verification (`deny_open` or a `proved` file).
pub fn counts(ws: &Workspace) -> Counts {
    let mut c = Counts::default();
    for f in &ws.files {
        let is_user = f.kind == FileKind::User;
        let is_std = f.kind == FileKind::Std;
        if !is_user && !is_std {
            continue;
        }
        for &id in &f.chunks {
            if is_std && !ws.is_strict_std_def(id) {
                continue;
            }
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

fn site_json(function: &str, at: &Location, s: &Site) -> Json {
    let mut fields = vec![
        ("function".into(), Json::Str(function.to_string())),
        ("file".into(), Json::Str(at.file.clone())),
        ("line".into(), num(at.line)),
        ("column".into(), num(at.col)),
        ("end_line".into(), num(at.end_line)),
        ("end_column".into(), num(at.end_col)),
        ("kind".into(), Json::Str(s.kind.name().into())),
        ("part".into(), num(s.part as u64)),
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
}

/// The report as JSON: `sites`, the counts, the counts per kind, and `not_analysed`.
pub fn json(rows: &[Row]) -> Json {
    let sites = rows
        .iter()
        .map(|r| site_json(&r.function, &r.at, &r.site))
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

/// Paginated JSON report in a single linear pass over the workspace: computes exact
/// `counts` and per-kind `kinds` across all matching sites, while computing source
/// locations and building JSON objects only for the first `limit` matching sites.
/// Returns `(report_json, total_matching)`.
pub fn json_page(ws: &Workspace, filter: &Filter, limit: usize) -> (Json, usize) {
    let (report, total, _) = json_page_with_work(ws, filter, limit);
    (report, total)
}

/// Like [`json_page`], also returning work counters (`scanned_bytes` and `located_sites`).
pub fn json_page_with_work(
    ws: &Workspace,
    filter: &Filter,
    limit: usize,
) -> (Json, usize, ReportWork) {
    let mut sites_json: Vec<Json> = Vec::with_capacity(limit.min(256));
    let mut total_counts = Counts::default();
    let mut kinds: BTreeMap<Kind, Counts> = BTreeMap::new();
    let mut total_matching = 0usize;
    let mut work = ReportWork::default();

    for f in &ws.files {
        let include_all = f.kind == FileKind::User || filter.prelude;
        let check_strict_std = !include_all && f.kind == FileKind::Std;
        if !include_all && !check_strict_std {
            continue;
        }
        let mut base = if sites_json.len() < limit {
            work.scanned_bytes += f.preamble_text.len() as u64;
            ws.file_first_chunk_line(f)
        } else {
            0
        };
        for &id in &f.chunks {
            let need_loc = sites_json.len() < limit;
            let chunk_lines = if need_loc {
                work.scanned_bytes += ws.def_text(id).len() as u64;
                ws.def_newlines(id)
            } else {
                0
            };
            if check_strict_std && !ws.is_strict_std_def(id) {
                base += chunk_lines;
                continue;
            }
            let Some(sites) = ws.stop_sites(id) else {
                base += chunk_lines;
                continue;
            };
            if sites.is_empty() {
                base += chunk_lines;
                continue;
            }
            let mut function_opt: Option<String> = None;
            if let Some(want) = &filter.function {
                let function = ws.qualified_name(id);
                let bare = function.split_once('.').map_or(&*function, |(_, n)| n);
                if *want != function && want != bare {
                    base += chunk_lines;
                    continue;
                }
                function_opt = Some(function);
            }
            for site in sites {
                if filter.kind.is_some_and(|k| k != site.kind)
                    || (filter.open && site.verdict == Verdict::Proved)
                {
                    continue;
                }
                if sites_json.len() < limit {
                    work.located_sites += 1;
                    work.scanned_bytes += ws.def_text(id).len() as u64;
                    let Some(at) = ws.locate_span_at(id, site.span, base) else {
                        continue;
                    };
                    let function = function_opt.get_or_insert_with(|| ws.qualified_name(id));
                    sites_json.push(site_json(function, &at, site));
                }
                total_counts.add(site);
                kinds.entry(site.kind).or_default().add(site);
                total_matching += 1;
            }
            base += chunk_lines;
        }
    }

    let kinds_json = kinds
        .into_iter()
        .map(|(k, c)| (k.name().to_string(), counts_json(&c)))
        .collect();
    let report = Json::Object(vec![
        ("sites".into(), Json::Array(sites_json)),
        ("counts".into(), counts_json(&total_counts)),
        ("kinds".into(), Json::Object(kinds_json)),
        (
            "not_analysed".into(),
            Json::Array(
                NOT_ANALYSED
                    .iter()
                    .map(|s| Json::Str(s.to_string()))
                    .collect(),
            ),
        ),
    ]);
    (report, total_matching, work)
}
