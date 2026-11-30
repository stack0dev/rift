//! JSON forms of diagnostics, shared by `rift check --json` and the agent tools.

use crate::check::SymbolId;
use crate::host::{Stop, Stopped, TraceEntry};
use crate::json::Json;
use crate::span::Span;
use crate::store::{Located, Location, Workspace};
use crate::tasks::TaskId;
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
    if let Some(recorded) = trap.recorded() {
        return recorded.clone();
    }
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

/// The `waiting` field of a run in which every task waited: for each waiting task its
/// id (`""` for the entry), what it waits for, and its call stack as `trace` shows it.
/// A task that waits in a `select` has `"waits":"select"` and `arms`: what each arm
/// waits for, in order.
pub fn waiting(ws: &Workspace, trap: &Trap) -> Json {
    let tasks = (trap.waiting.iter())
        .map(|w| {
            let mut fields = vec![
                ("task".into(), Json::Str(w.task.to_string())),
                ("waits".into(), Json::Str(w.waits.name().into())),
            ];
            if let crate::vm::Waits::Select(arms) = w.waits {
                let names = arms.names().map(|n| Json::Str(n.into())).collect();
                fields.push(("arms".into(), Json::Array(names)));
                if arms.more() > 0 {
                    fields.push(("arms_omitted".into(), Json::Num(arms.more().to_string())));
                }
            }
            fields.push(("trace".into(), trace(ws, &w.trap)));
            Json::Object(fields)
        })
        .collect();
    Json::Array(tasks)
}

/// The lines `rift run` prints for each task of a run in which every task waited: who
/// waits for what, then its call stack, as the frames of an error are printed.
pub fn waiting_lines(ws: &Workspace, trap: &Trap) -> Vec<String> {
    let mut lines = Vec::new();
    for w in trap.waiting.iter() {
        let who = match w.task.is_root() {
            true => "the entry".to_string(),
            false => format!("task {}", w.task),
        };
        let what = match w.waits {
            crate::vm::Waits::Send => "waits to send".to_string(),
            crate::vm::Waits::Receive => "waits to receive".to_string(),
            crate::vm::Waits::Wait => "waits for a task".to_string(),
            crate::vm::Waits::Net(call) => format!("waits on the network in `{call}`"),
            crate::vm::Waits::Time(call) => format!("waits for a time in `{call}`"),
            crate::vm::Waits::Effect(call) => format!("waits in `{call}`"),
            crate::vm::Waits::Past => {
                "is past the place where the recorded run stopped".to_string()
            }
            crate::vm::Waits::Select(arms) => {
                let mut names: Vec<String> = arms.names().map(str::to_string).collect();
                if arms.more() > 0 {
                    names.push(format!("{} more", arms.more()));
                }
                format!("waits in a `select` ({})", names.join(", "))
            }
        };
        lines.push(format!("  {who} {what}"));
        lines.extend(
            frame_lines(ws, &w.trap)
                .into_iter()
                .map(|l| format!("  {l}")),
        );
    }
    lines
}

/// The lines of the call stack of `trap`, innermost first, as `rift run` prints them:
/// `at` a frame, `task spawned at` the line of a spawn.
pub fn frame_lines(ws: &Workspace, trap: &Trap) -> Vec<String> {
    if let Some(recorded) = trap.recorded() {
        return recorded_frame_lines(recorded, trap.omitted);
    }
    let mut lines = Vec::new();
    for (i, &(id, span)) in trap.frames.iter().enumerate() {
        if trap.omitted > 0 && i == crate::vm::TRAP_INNER_FRAMES {
            lines.push(format!("  ... {} more calls ...", trap.omitted));
        }
        let what = if trap.spawns.contains(&i) {
            "task spawned at"
        } else {
            "at"
        };
        let name = ws.qualified_name(id);
        lines.push(match ws.locate_span(id, span) {
            Some(at) => format!("  {what} {name} ({}:{}:{})", at.file, at.line, at.col),
            None => format!("  {what} {name}"),
        });
    }
    lines
}

/// `frame_lines` for the frames of a recorded error, which a trace keeps as `trace`
/// gives them.
fn recorded_frame_lines(frames: &Json, omitted: usize) -> Vec<String> {
    let Json::Array(frames) = frames else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for (i, frame) in frames.iter().enumerate() {
        if omitted > 0 && i == crate::vm::TRAP_INNER_FRAMES {
            lines.push(format!("  ... {omitted} more calls ..."));
        }
        let what = match frame.get("spawn") {
            Some(Json::Bool(true)) => "task spawned at",
            _ => "at",
        };
        let text = |k: &str| match frame.get(k) {
            Some(Json::Str(s)) | Some(Json::Num(s)) => Some(s.as_str()),
            _ => None,
        };
        let name = text("function").unwrap_or("");
        lines.push(match (text("file"), text("line"), text("column")) {
            (Some(file), Some(line), Some(col)) => format!("  {what} {name} ({file}:{line}:{col})"),
            _ => format!("  {what} {name}"),
        });
    }
    lines
}

/// The last line of the trace of a run of `ws` whose
/// recording host got `stop` (`Host::stopped`): how the run stopped, with `trap`, its
/// error (`None` when the entry returned `Err`), as
/// `rift run` prints it and, for each task that had not ended, how many of `entries`
/// are its lines. `None` for a run that ended well.
pub fn stopped(
    ws: &Workspace,
    trap: Option<&Trap>,
    stop: Option<Stop>,
    entries: &[TraceEntry],
) -> Option<Stopped> {
    let mut stop = stop?;
    // One pass over the lines: an id is compared by walking its chain of parents.
    let mut lines: std::collections::HashMap<&TaskId, u64> = Default::default();
    for e in entries {
        *lines.entry(&e.task).or_default() += 1;
    }
    for t in &mut stop.tasks {
        t.lines = lines.get(&t.task).copied().unwrap_or(0);
    }
    Some(Stopped {
        error: trap.map(|t| t.message.clone()),
        frames: trap.map_or(Json::Array(Vec::new()), |t| trace(ws, t)),
        frames_omitted: trap.map_or(0, |t| t.omitted),
        stop,
    })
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
