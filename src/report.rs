//! JSON forms of diagnostics, shared by `rift check --json` and the agent tools.

use crate::check::SymbolId;
use crate::json::Json;
use crate::span::Span;
use crate::store::{Located, Location, Workspace};
use crate::vm::{ErrorPath, Trap};

fn num(n: u32) -> Json {
    Json::Num(n.to_string())
}

fn location_fields(at: &Location) -> Vec<(String, Json)> {
    vec![
        ("file".into(), Json::Str(at.file.clone())),
        ("line".into(), num(at.line)),
        ("column".into(), num(at.col)),
        ("end_line".into(), num(at.end_line)),
        ("end_column".into(), num(at.end_col)),
    ]
}

/// One diagnostic. `id` is set when an agent can refer to it later (`rift_fix`).
pub fn located(d: &Located, id: Option<&str>) -> Json {
    let mut fields = Vec::new();
    if let Some(id) = id {
        fields.push(("id".into(), Json::Str(id.to_string())));
    }
    fields.push(("code".into(), Json::Str(d.code.into())));
    let severity = crate::diag::severity(d.code);
    fields.push(("severity".into(), Json::Str(severity.into())));
    fields.push(("message".into(), Json::Str(d.message.clone())));
    fields.extend(location_fields(&d.at));
    fields.push((
        "symbol".into(),
        d.symbol.clone().map_or(Json::Null, Json::Str),
    ));
    fields.push((
        "notes".into(),
        Json::Array(d.notes.iter().cloned().map(Json::Str).collect()),
    ));
    let repairs = d
        .repairs
        .iter()
        .map(|r| {
            let edits = r
                .edits
                .iter()
                .map(|e| {
                    let mut f = location_fields(&e.at);
                    f.push(("text".into(), Json::Str(e.text.clone())));
                    Json::Object(f)
                })
                .collect();
            Json::Object(vec![
                ("kind".into(), Json::Str(r.kind.into())),
                ("title".into(), Json::Str(r.title.clone())),
                ("edits".into(), Json::Array(edits)),
            ])
        })
        .collect();
    fields.push(("repairs".into(), Json::Array(repairs)));
    Json::Object(fields)
}

/// A position in a function: its name, and the file, line, and column when they are known.
pub fn place(ws: &Workspace, id: SymbolId, span: Span) -> Json {
    let mut fields = vec![("function".to_string(), Json::Str(ws.qualified_name(id)))];
    if let Some(at) = ws.locate_span(id, span) {
        fields.push(("file".into(), Json::Str(at.file)));
        fields.push(("line".into(), num(at.line)));
        fields.push(("column".into(), num(at.col)));
    }
    Json::Object(fields)
}

/// The `trace` of a run-time error: a `place` for each frame of the call stack, innermost
/// first. The line of a spawn, where a task whose frames come before it was spawned, has
/// `"spawn":true`.
pub fn trace(ws: &Workspace, trap: &Trap) -> Json {
    let frames = (trap.frames.iter().enumerate())
        .map(|(i, &(id, span))| {
            let mut place = place(ws, id, span);
            if let (true, Json::Object(fields)) = (trap.spawns.contains(&i), &mut place) {
                fields.push(("spawn".into(), Json::Bool(true)));
            }
            place
        })
        .collect();
    Json::Array(frames)
}

/// The `last_error` field of a failed run: where the last `Err` was made (`null` when a
/// built-in function made it) and the `?` it passed.
pub fn last_error(ws: &Workspace, path: &ErrorPath) -> Json {
    let made = path
        .made
        .map_or(Json::Null, |(id, span)| place(ws, id, span));
    let passed = path
        .passed
        .iter()
        .map(|&(id, span)| place(ws, id, span))
        .collect();
    Json::Object(vec![
        ("made".into(), made),
        ("passed".into(), Json::Array(passed)),
        ("passed_omitted".into(), Json::Num(path.omitted.to_string())),
    ])
}

/// `last_error` as the lines `rift run` prints.
pub fn last_error_lines(ws: &Workspace, path: &ErrorPath) -> Vec<String> {
    let at = |id: SymbolId, span: Span| match ws.locate_span(id, span) {
        Some(at) => format!(
            "{}:{}:{} in {}",
            at.file,
            at.line,
            at.col,
            ws.qualified_name(id)
        ),
        None => format!("in {}", ws.qualified_name(id)),
    };
    let mut lines = vec![match path.made {
        Some((id, span)) => format!("last Err made at {}", at(id, span)),
        None => "last Err made by a built-in function".to_string(),
    }];
    for (i, &(id, span)) in path.passed.iter().enumerate() {
        if path.omitted > 0 && i == crate::vm::PATH_FIRST {
            lines.push(format!("  ... {} more `?` ...", path.omitted));
        }
        lines.push(format!("  passed `?` at {}", at(id, span)));
    }
    lines
}
