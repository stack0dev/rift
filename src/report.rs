//! JSON forms of diagnostics, shared by `rift check --json` and the agent tools.

use crate::json::Json;
use crate::store::{Located, Location};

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
    let severity = if crate::diag::is_lint(d.code) {
        "lint"
    } else {
        "error"
    };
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
