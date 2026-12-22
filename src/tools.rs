//! The tools agents call through MCP. Each tool takes JSON arguments and returns JSON.
//! The daemon runs them one at a time against one `Project`.

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use crate::ast::Shape;
use crate::check::{EFFECT_NAMES, Effects, Iface, SymbolId, Ty};
use crate::diag::{is_error, is_lint};
use crate::host::{Host, LiveHost, ReplayHost, Returned, Trace, read_trace, write_trace};
use crate::json::{self, Json};
use crate::observe;
use crate::par::default_threads;
use crate::project::{ImpactSummary, Op, Project, TxOptions, TxResult, safe_join};
use crate::report;
use crate::sandbox::Sandbox;
use crate::store::{FileKind, Located, Location, Workspace};
use crate::vm::{self, Limits};

/// Tool names, descriptions, and input schemas, as MCP lists them.
const DEFINITIONS: &str = r#"[
{"name":"rift_guide","description":"Return the brief Rift language quick reference. Pass `section` (e.g. `channels`, `laws`, `prelude`, `diagnostics`, `record and replay`, or any built-in module such as `web_http`, `web_webhook`, `std_time`) to read one full section or built-in module API.","inputSchema":{"type":"object","properties":{"section":{"type":"string","description":"Optional guide section name (case-insensitive, e.g. `channels`, `laws`, `prelude`) or built-in module name (`web_http`, `web_webhook`, `std_time`, `std_json`). Omit for the brief quick reference."}},"additionalProperties":false}},
{"name":"rift_status","description":"Return the project root, the snapshot number, and the counts of files, definitions, and errors.","inputSchema":{"type":"object","properties":{},"additionalProperties":false}},
{"name":"rift_diagnostics","description":"Return the current errors. Each error has an id for rift_fix and repairs that you can apply.","inputSchema":{"type":"object","properties":{"file":{"type":"string","description":"Only errors in this file."},"symbol":{"type":"string","description":"Only errors in this definition, as module.name."},"limit":{"type":"integer","description":"The most errors to return. The default is 50."}},"additionalProperties":false}},
{"name":"rift_read","description":"Return the text and revision of definitions, one file, or multiple files in one call. Pass the revision to rift_edit.","inputSchema":{"type":"object","properties":{"symbols":{"type":"array","items":{"type":"string"},"description":"Definitions as module.name."},"file":{"type":"string","description":"A file path relative to the project root."},"files":{"type":"array","items":{"type":"string"},"description":"Multiple file paths relative to the project root to read in one call."}},"additionalProperties":false}},
{"name":"rift_context","description":"Return a definition, the signatures of everything it uses, and the names of the definitions that use it.","inputSchema":{"type":"object","properties":{"symbol":{"type":"string","description":"The definition as module.name."}},"required":["symbol"],"additionalProperties":false}},
{"name":"rift_search","description":"Find definitions by name, kind, parameter type, return type, or effect.","inputSchema":{"type":"object","properties":{"query":{"type":"string","description":"Part of the name, or a name with a typing error."},"kind":{"type":"string","enum":["function","type","law"]},"returns":{"type":"string","description":"The return type as written, for example Option<I64>."},"takes":{"type":"string","description":"A parameter type as written."},"effect":{"type":"string","enum":["io","net","fs","clock","random","env","process","ffi"]},"limit":{"type":"integer","description":"The most results to return. The default is 20."}},"additionalProperties":false}},
{"name":"rift_references","description":"Return every place that names a definition.","inputSchema":{"type":"object","properties":{"symbol":{"type":"string","description":"The definition as module.name."}},"required":["symbol"],"additionalProperties":false}},
{"name":"rift_impact","description":"Return what a change to a definition can reach, directly or through other definitions: the definitions that depend on it, the laws and examples that check them, and the entry points that reach it, each with its path. Use it before you change shared code.","inputSchema":{"type":"object","properties":{"symbol":{"type":"string","description":"The definition as module.name."},"limit":{"type":"integer","description":"The most items in each list. The counts are always complete. The default is 50."}},"required":["symbol"],"additionalProperties":false}},
{"name":"rift_edit","description":"Apply changes as one transaction: all of them or none. Each change to an existing definition or file names the revision you read. If a revision is out of date, nothing changes and the result has the current text. Use change_signature to change a function's parameters or return type without breaking its callers.","inputSchema":{"type":"object","properties":{"changes":{"type":"array","items":{"type":"object","properties":{"op":{"type":"string","enum":["replace","add","remove","rename","write_file","change_signature"]},"symbol":{"type":"string","description":"The definition as module.name. For replace, remove, rename, and change_signature."},"text":{"type":"string","description":"The full new text (one or more definitions for replace and add). For replace, add, write_file, and change_signature."},"expected_revision":{"type":"integer","description":"The revision you read. For replace, remove, rename, change_signature, and write_file on an existing file."},"keep_old":{"type":"boolean","description":"For change_signature. Keep the current function as an old version for its existing callers. The default is true."},"new_name":{"type":"string","description":"For rename. Every reference changes too."},"file":{"type":"string","description":"A file path relative to the project root. For add and write_file."},"module":{"type":"string","description":"For add: add to the first file of this module."},"after":{"type":"string","description":"For add: add after this definition, as module.name."}},"required":["op"]}},"dry_run":{"type":"boolean","description":"Check the changes, report the errors they cause, and roll them back."},"behavior":{"type":"boolean","description":"With dry_run. Replay the recorded runs in .rift/traces against the changes and report how each run differs."},"include_stale":{"type":"boolean","description":"With behavior. Also replay runs recorded on older code. The default is false."},"reject_new_errors":{"type":"boolean","description":"Commit only if the changes add no errors."},"reject_failed_laws":{"type":"boolean","description":"Commit only if no law in the project fails."},"reject_unproved_laws":{"type":"boolean","description":"Commit only if every law in the project is statically proved."},"reject_open_stops":{"type":"boolean","description":"Commit only if every stop site in the project is proved."},"allow_old_versions":{"type":"boolean","description":"Allow new references to old versions of functions. The default is false."},"author":{"type":"string","description":"Who made the change. The journal records it."}},"required":["changes"],"additionalProperties":false}},
{"name":"rift_fix","description":"Apply one repair of an error from rift_diagnostics, or pass `all: true` to apply every unambiguous repair across the project (optionally scoped to `file`).","inputSchema":{"type":"object","properties":{"diagnostic":{"type":"string","description":"The error id from rift_diagnostics (omit when `all: true`)."},"repair":{"type":"integer","description":"The index of the repair. The default is 0."},"all":{"type":"boolean","description":"Apply all unambiguous (single-repair) fixes across user files in one call."},"file":{"type":"string","description":"With `all: true`: only fix diagnostics in this file."},"dry_run":{"type":"boolean"}},"additionalProperties":false}},
{"name":"rift_migrations","description":"List old versions and callers. With plan, preview an atomic rift_edit for the callers of one old version. Optionally append a literal argument to every direct call. This tool never commits.","inputSchema":{"type":"object","properties":{"plan":{"type":"string","description":"Old version as module.name_v1."},"append":{"type":["integer","boolean","string"],"description":"Literal value for a new final parameter."}},"additionalProperties":false}},
{"name":"rift_run","description":"Run a function that takes no parameters and returns Unit or Result<Unit, Text>. Return its output, or the run-time error and the call stack. An Err the function returns is in returned_error.","inputSchema":{"type":"object","properties":{"entry":{"type":"string","description":"The function as module.name. The default is the only main."},"args":{"type":"array","items":{"type":"string"},"description":"Command-line arguments passed to program_args(). The default is an empty list."},"max_steps":{"type":"integer","description":"Stop after this many loop passes and calls. The default is 10000000."},"record":{"type":"boolean","description":"Write every effect to a trace file."},"replay":{"type":"string","description":"A trace file to replay, relative to the project root."},"stdin":{"type":"string","description":"Text the program reads with read_line. The default is no input."},"tasks":{"type":"integer","description":"Run tasks on up to this many threads. The default is the number of cores. A replay uses 1."},"timeout_ms":{"type":"integer","description":"Stop the program after this many milliseconds. The default is 60000 and the most is 600000."},"sandbox":{"type":"object","description":"More limits for this run (deny_effects, fs_root, net_allow, net_deny_private, deny_listen, env_allow). Every run is refused changes to .rift, .rift files, rift.json and rift.lock, and process and ffi unless the owner sets allow_run_process or allow_run_ffi in .rift/policy.json. With a limit on files, network or environment, process and ffi need allow_effects too.","properties":{"allow_effects":{"type":"array","items":{"type":"string","enum":["process","ffi"]}},"deny_effects":{"type":"array","items":{"type":"string","enum":["io","net","fs","clock","random","env","process","ffi"]}},"fs_root":{"type":"string"},"net_allow":{"type":"array","items":{"type":"string"}},"net_deny_private":{"type":"boolean"},"deny_listen":{"type":"boolean"},"env_allow":{"type":"array","items":{"type":"string"}}},"additionalProperties":false}},"additionalProperties":false}},
{"name":"rift_stops","description":"Return each place where a run-time error can start (an overflow, a division by zero, an index outside a list, a false requires, and the rest) and whether it is proved that the error cannot happen. A site is proved, open, or fails. An open site has the condition that would prove it, as Rift source.","inputSchema":{"type":"object","properties":{"fn":{"type":"string","description":"Only the sites of this function, as name or module.name."},"kind":{"type":"string","enum":["overflow","zero_division","shift","index","range","separator","requires","ensures","argument"]},"open":{"type":"boolean","description":"Only the sites that are not proved."},"prelude":{"type":"boolean","description":"The sites of the prelude's own code too."},"limit":{"type":"integer","description":"The most sites to return. The default is 200."}},"additionalProperties":false}},
{"name":"rift_trace_events","description":"Replay a trace file and return what each task did, one event per item: effects, channel operations with their values, spawns, waits, the end of each task, and the error that ended the run. Each event has seq, task, fn, kind, and at. The filters narrow the events. An event must match every filter given.","inputSchema":{"type":"object","properties":{"replay":{"type":"string","description":"The trace file, relative to the project root."},"entry":{"type":"string","description":"The function the trace was recorded for, as module.name. The default is the only main."},"tasks":{"type":"integer","description":"Replay on up to this many threads. The default is 1. The events are the same on any number."},"task":{"type":"array","items":{"type":"string"},"description":"Only the events of these tasks. The entry's id is the empty text."},"fn":{"type":"string","description":"Only the tasks spawned with this function, as module.name or name."},"channel":{"type":"string","description":"Only the operations on this channel, such as #2."},"effect":{"type":"string","description":"Only the calls of this effect, such as print."},"from":{"type":"integer","description":"Only the events from this seq."},"to":{"type":"integer","description":"Only the events up to this seq."},"grep":{"type":"string","description":"Only the events whose JSON text holds this text."},"around":{"type":"integer","description":"Only the events near the event with this seq, of the tasks that took part in it."},"context":{"type":"integer","description":"How many events before and after around. The default is 5."},"message":{"type":"string","description":"Only the send and the receive of one message, as CHANNEL:N, such as #2:5."},"summary":{"type":"boolean","description":"Return counts per task and per channel instead of events."},"limit":{"type":"integer","description":"The most events to return. The default is 100 and the most is 10000."},"value_bytes":{"type":"integer","description":"Cut each value to this many bytes. The default is 200."},"timeout_ms":{"type":"integer","description":"Stop the replay after this many milliseconds. The default is 60000 and the most is 600000."}},"required":["replay"],"additionalProperties":false}},
{"name":"rift_verify","description":"Run a complete project verification gate in one call: static checks, examples, laws, stop proofs, .rift/policy.json gates, unambiguous repair counts, optional formatting check, optional package authority audit, and optional recorded-trace behavior replay. Returns one ok verdict and next_actions.","inputSchema":{"type":"object","properties":{"strict":{"type":"boolean","description":"Enforce all proof gates (no failed laws, no unproved laws, no open stop sites) even if .rift/policy.json leaves them off."},"check_fmt":{"type":"boolean","description":"Also check whether every .rift file matches `rift fmt` without modifying files."},"audit_deps":{"type":"boolean","description":"Also verify rift.json/rift.lock integrity and dependency authorities (read-only). Defaults to true when rift.json or rift.lock exists."},"behavior":{"type":"boolean","description":"Also replay recorded runs in .rift/traces and fail on behavioral regressions."},"include_stale":{"type":"boolean","description":"With behavior. Also replay runs recorded on older code. The default is false."},"limit":{"type":"integer","description":"The most diagnostics to include. The default is 50."}},"additionalProperties":false}}
]"#;

pub fn definitions() -> Json {
    static PARSED: OnceLock<Json> = OnceLock::new();
    PARSED
        .get_or_init(|| json::parse(DEFINITIONS).expect("the tool definitions are valid JSON"))
        .clone()
}

fn compact_tool_description(name: &str, fallback: &str) -> String {
    match name {
        "rift_guide" => "Read one Rift guide section or built-in module API (pass section like json, bytes, channels, laws, prelude, web_http, std_time; omit only if you need the full brief guide).".into(),
        "rift_status" => "Project root, snapshot, and file/definition/error/law/stop counts.".into(),
        "rift_diagnostics" => "Current errors with ids and repairs (optional file, symbol, limit).".into(),
        "rift_read" => "Read text and revision of symbols (module.name), one file, or `files` array in one call. Pass revision to rift_edit.".into(),
        "rift_context" => "Read one symbol (module.name), signatures it uses, and its callers.".into(),
        "rift_search" => "Find workspace, prelude, and built-in std/web module definitions by query, kind, returns, takes, or effect.".into(),
        "rift_references" => "Find every place that names a symbol (module.name).".into(),
        "rift_impact" => "Everything a change to a symbol (module.name) can reach, directly or not: definitions, laws, examples, entry points.".into(),
        "rift_edit" => "Atomic multi-file transaction (replace|add|remove|rename|write_file|change_signature); existing files/symbols require expected_revision from rift_read. Supports dry_run and behavior.".into(),
        "rift_fix" => "Apply one repair by diagnostic id, or pass `all: true` (optional `file`) to apply all unambiguous repairs in one call.".into(),
        "rift_migrations" => "List old function versions and definitions still calling them; plan previews a rift_edit for callers of one old version (optional append).".into(),
        "rift_run" => "Run zero-arg main (or entry); returns output or stop error. Supports args, stdin, record, replay, sandbox.".into(),
        "rift_stops" => "List static stop proof sites (proved, open, fails); filter by fn, kind, or open.".into(),
        "rift_trace_events" => "Replay a trace file and filter events (task, fn, channel, effect, from/to, grep, around, message, summary).".into(),
        "rift_verify" => "Full verification gate (checks, examples, laws, stops, policy; optional strict, check_fmt, audit_deps, behavior).".into(),
        _ => fallback.split(". ").next().unwrap_or(fallback).into(),
    }
}

fn strip_schema_descriptions(value: &Json) -> Json {
    match value {
        Json::Object(fields) => Json::Object(
            fields
                .iter()
                .filter(|(k, _)| k != "description")
                .map(|(k, v)| (k.clone(), strip_schema_descriptions(v)))
                .collect(),
        ),
        Json::Array(items) => Json::Array(items.iter().map(strip_schema_descriptions).collect()),
        other => other.clone(),
    }
}

/// Compact MCP tool definitions derived directly from `DEFINITIONS` (zero schema drift):
/// keeps every tool name, property, type, enum, and `required` list while cutting verbose
/// per-field prose (>50% smaller per turn for local/small-context models).
pub fn compact_definitions() -> Json {
    static COMPACT: OnceLock<Json> = OnceLock::new();
    COMPACT
        .get_or_init(|| {
            let Json::Array(list) = definitions() else {
                unreachable!("tool definitions must be a JSON array");
            };
            Json::Array(
                list.into_iter()
                    .map(|tool| {
                        let Json::Object(fields) = tool else {
                            return tool;
                        };
                        let name = fields
                            .iter()
                            .find_map(|(k, v)| {
                                (k == "name").then_some(v).and_then(|v| match v {
                                    Json::Str(s) => Some(s.as_str()),
                                    _ => None,
                                })
                            })
                            .unwrap_or("");
                        let mut out = Vec::with_capacity(fields.len());
                        for (k, v) in &fields {
                            let new_v = match k.as_str() {
                                "description" => {
                                    let fb = match v {
                                        Json::Str(s) => s.as_str(),
                                        _ => "",
                                    };
                                    Json::Str(compact_tool_description(name, fb))
                                }
                                "inputSchema" => strip_schema_descriptions(v),
                                _ => v.clone(),
                            };
                            out.push((k.clone(), new_v));
                        }
                        Json::Object(out)
                    })
                    .collect(),
            )
        })
        .clone()
}

const MAX_OUTPUT: usize = 64 * 1024;
const DEFAULT_STEPS: u64 = 10_000_000;
const MAX_STEPS: u64 = 1_000_000_000;
const DEFAULT_TIMEOUT_MS: u64 = 60_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
const MAX_STDIN: usize = 1024 * 1024;
/// The most threads `rift_run` lets a program's tasks run on.
const MAX_TASKS: u64 = 256;

fn obj(fields: Vec<(&str, Json)>) -> Json {
    Json::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn s(v: impl Into<String>) -> Json {
    Json::Str(v.into())
}

fn n(v: impl ToString) -> Json {
    Json::Num(v.to_string())
}

fn opt_num(v: Option<u64>) -> Json {
    v.map_or(Json::Null, n)
}

fn arg_str<'a>(args: &'a Json, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Str(v)) => Ok(Some(v)),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

fn need_str<'a>(args: &'a Json, key: &str) -> Result<&'a str, String> {
    arg_str(args, key)?.ok_or(format!("`{key}` is required"))
}

fn arg_u64(args: &Json, key: &str) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Num(v)) => v
            .parse()
            .map(Some)
            .map_err(|_| format!("`{key}` must be a whole number from 0")),
        Some(_) => Err(format!("`{key}` must be a number")),
    }
}

fn arg_bool(args: &Json, key: &str) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(false),
        Some(Json::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("`{key}` must be true or false")),
    }
}

/// Runs one tool. An `Err` is a tool error; a rejected edit is a normal result.
pub fn call(p: &mut Project, tool: &str, args: &Json, client: &str) -> Result<Json, String> {
    if !matches!(args, Json::Object(_) | Json::Null) {
        return Err("the arguments must be a JSON object".into());
    }
    if tool != "rift_guide" {
        p.sync()?;
    }
    match tool {
        "rift_guide" => guide(args),
        "rift_status" => Ok(status(p)),
        "rift_diagnostics" => diagnostics(p, args),
        "rift_read" => read(p, args),
        "rift_context" => context(p, args),
        "rift_search" => search(p, args),
        "rift_references" => references(p, args),
        "rift_impact" => impact(p, args),
        "rift_edit" => edit(p, args, client),
        "rift_fix" => fix(p, args, client),
        "rift_migrations" => migration_request(p, args, client),
        "rift_run" => run(p, args),
        "rift_trace_events" => trace_events(p, args),
        "rift_stops" => stops(p, args),
        "rift_verify" => verify_tool(p, args),
        other => Err(format!("there is no tool `{other}`")),
    }
}

fn guide(args: &Json) -> Result<Json, String> {
    let Some(section) = arg_str(args, "section")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(s(crate::GUIDE_BRIEF));
    };
    crate::guide_section(section).map(s)
}

fn status(p: &Project) -> Json {
    obj(vec![
        ("root", s(p.root.display().to_string())),
        ("snapshot", n(p.snapshot)),
        ("files", n(p.ws.files.len().saturating_sub(1))),
        ("definitions", n(p.ws.definition_count())),
        ("errors", n(p.errors().len())),
        (
            "lints",
            n(p.diagnostics().iter().filter(|d| is_lint(d.code)).count()),
        ),
        ("examples", examples_json(p)),
        ("laws", laws_json(p)),
        ("stops", stops_json(p)),
        (
            "law_verdicts",
            crate::stops::law::json(&crate::stops::law::rows(&p.ws)),
        ),
        ("policy", policy_json(p)),
        ("packages", packages_json(p)),
        ("migrations", n(p.migrations().len())),
    ])
}

/// Locked packages pinned in `rift.lock` (if present), with signature-derived authority.
fn packages_json(p: &Project) -> Json {
    if !p.root.join(crate::pkg::LOCK_FILE).exists() {
        return Json::Array(Vec::new());
    }
    match crate::pkg::read_lockfile(&p.root) {
        Ok(lock) => Json::Array(
            lock.packages
                .into_iter()
                .map(|pkg| {
                    let mut fields = vec![
                        ("name", s(pkg.name)),
                        ("hash", s(pkg.hash)),
                        ("files", n(pkg.files)),
                        (
                            "effects",
                            Json::Array(pkg.effects.into_iter().map(Json::Str).collect()),
                        ),
                        (
                            "extern_c",
                            Json::Array(pkg.extern_c.into_iter().map(Json::Str).collect()),
                        ),
                    ];
                    if let Some(rev) = pkg.rev {
                        fields.push(("rev", s(rev)));
                    }
                    obj(fields)
                })
                .collect(),
        ),
        Err(e) => obj(vec![("error", s(e))]),
    }
}

/// Active `.rift/policy.json` commit gates, or an error string if the file is invalid.
fn policy_json(p: &Project) -> Json {
    match p.policy() {
        Ok(pol) => obj(pol
            .settings()
            .map(|(name, on)| (name, Json::Bool(on)))
            .into()),
        Err(e) => obj(vec![("error", s(e))]),
    }
}

/// How many examples ran and how many of those failed.
fn examples_json(p: &Project) -> Json {
    let (run, failed) = p.ws.example_counts();
    obj(vec![("run", n(run)), ("failed", n(failed))])
}

/// How many laws ran and how many of those failed.
fn laws_json(p: &Project) -> Json {
    let (run, failed) = p.ws.law_counts();
    obj(vec![("run", n(run)), ("failed", n(failed))])
}

/// How many sites the program has, by verdict.
fn stops_json(p: &Project) -> Json {
    let c = crate::stops::report::counts(&p.ws);
    obj(vec![
        ("sites", n(c.sites)),
        ("proved", n(c.proved)),
        ("open", n(c.open)),
        ("fail", n(c.fails)),
    ])
}

/// `rift_stops`: the sites of the program, as `rift stops --format json` prints them.
/// The counts are of every site that passes the filters; `sites` holds the first
/// `limit` of them, and `more` how many were left out.
fn stops(p: &Project, args: &Json) -> Result<Json, String> {
    let kind = match arg_str(args, "kind")? {
        Some(k) => Some(
            crate::stops::Kind::from_name(k).ok_or_else(|| format!("there is no kind `{k}`"))?,
        ),
        None => None,
    };
    let filter = crate::stops::report::Filter {
        function: arg_str(args, "fn")?.map(str::to_string),
        kind,
        open: arg_bool(args, "open")?,
        prelude: arg_bool(args, "prelude")?,
    };
    let limit = arg_u64(args, "limit")?.unwrap_or(200) as usize;
    let (report, total) = crate::stops::report::json_page(&p.ws, &filter, limit);
    let Json::Object(mut fields) = report else {
        unreachable!("the report is an object");
    };
    fields.push(("more".into(), n(total.saturating_sub(limit))));
    fields.insert(0, ("snapshot".into(), n(p.snapshot)));
    Ok(Json::Object(fields))
}

fn migration_request(p: &mut Project, args: &Json, client: &str) -> Result<Json, String> {
    let Some(old) = arg_str(args, "plan")? else {
        if args.get("append").is_some() {
            return Err("`append` requires `plan`".into());
        }
        return Ok(migrations(p));
    };
    let literal = match args.get("append") {
        None => None,
        Some(v @ (Json::Bool(_) | Json::Str(_))) => Some(v.to_string()),
        Some(Json::Num(n)) if n.parse::<i64>().is_ok() => Some(n.clone()),
        _ => return Err("`append` must be an integer, boolean or string".into()),
    };
    let ops = p.migration_edits(old, literal.as_deref())?;
    if ops.is_empty() {
        return Err(format!("`{old}` has no callers to migrate"));
    }
    let changes = ops
        .iter()
        .map(|op| {
            let Op::Replace {
                symbol,
                text,
                expected,
            } = op
            else {
                unreachable!()
            };
            obj(vec![
                ("op", s("replace")),
                ("symbol", s(symbol)),
                ("text", s(text)),
                ("expected_revision", n(expected)),
            ])
        })
        .collect();
    let result = p.transact_preview(
        ops,
        &TxOptions {
            dry_run: true,
            reject_new_errors: true,
            reject_failed_laws: true,
            author: client.into(),
            ..TxOptions::default()
        },
    )?;
    let edit = if result.errors == 0
        && result.preview.is_some()
        && result.failed_examples.is_empty()
        && result.failed_laws.is_empty()
    {
        obj(vec![
            ("changes", Json::Array(changes)),
            ("reject_new_errors", Json::Bool(true)),
            ("reject_failed_laws", Json::Bool(true)),
        ])
    } else {
        Json::Null
    };
    Ok(obj(vec![
        ("old", s(old)),
        ("preview", tx_json(&result)),
        ("edit", edit),
    ]))
}

fn migrations(p: &Project) -> Json {
    let list = p
        .migrations()
        .into_iter()
        .map(|m| {
            obj(vec![
                ("old", s(m.old)),
                ("new", s(m.new)),
                ("old_signature", s(m.old_signature)),
                ("new_signature", s(m.new_signature)),
                ("callers_count", n(m.callers.len())),
                (
                    "callers",
                    Json::Array(m.callers.into_iter().map(Json::Str).collect()),
                ),
                ("owner", m.owner.map_or(Json::Null, Json::Str)),
                ("since_snapshot", opt_num(m.since)),
            ])
        })
        .collect();
    obj(vec![("migrations", Json::Array(list))])
}

fn diagnostic_id(snapshot: u64, index: usize) -> String {
    format!("{snapshot}-{index}")
}

fn diagnostics(p: &Project, args: &Json) -> Result<Json, String> {
    let file = arg_str(args, "file")?;
    let symbol = arg_str(args, "symbol")?;
    let limit = arg_u64(args, "limit")?.unwrap_or(50) as usize;
    let all = p.diagnostics();
    let symbol_name = symbol.map(|sym| sym.split_once('.').map_or(sym, |(_, name)| name));
    let picked: Vec<Json> = all
        .iter()
        .enumerate()
        .filter(|(_, d)| file.is_none_or(|f| d.at.file == f))
        .filter(|(_, d)| symbol_name.is_none_or(|name| d.symbol.as_deref() == Some(name)))
        .take(limit)
        .map(|(i, d)| report::located(d, Some(&diagnostic_id(p.snapshot, i))))
        .collect();
    Ok(obj(vec![
        ("snapshot", n(p.snapshot)),
        ("errors", n(all.iter().filter(|d| is_error(d.code)).count())),
        ("lints", n(all.iter().filter(|d| is_lint(d.code)).count())),
        ("examples", examples_json(p)),
        ("laws", laws_json(p)),
        ("diagnostics", Json::Array(picked)),
    ]))
}

fn location_json(at: &Location) -> Vec<(&'static str, Json)> {
    vec![
        ("file", s(at.file.clone())),
        ("line", n(at.line)),
        ("column", n(at.col)),
    ]
}

/// The `kind` of a definition in tool results.
fn kind_name(shape: Shape) -> &'static str {
    match shape {
        Shape::Function => "function",
        Shape::Type(_) => "type",
        Shape::Law => "law",
    }
}

fn def_json(p: &Project, symbol: &str, id: SymbolId) -> Json {
    let kind = p.ws.headers[id as usize]
        .as_ref()
        .map_or("type", |h| kind_name(h.shape));
    let mut f = vec![
        ("symbol", s(symbol)),
        ("kind", s(kind)),
        ("revision", opt_num(p.revision(symbol))),
    ];
    if let Some(at) = p.ws.locate_span(id, crate::span::Span::default()) {
        f.extend(location_json(&at));
    }
    f.push(("text", s(p.ws.def_text(id))));
    obj(f)
}

fn read_file_json(p: &Project, path: &str) -> Result<Json, String> {
    let fid =
        p.ws.file_id(path)
            .ok_or_else(|| format!("there is no file `{path}`"))?;
    let defs = p.ws.files[fid as usize]
        .chunks
        .iter()
        .filter(|&&c| p.ws.headers[c as usize].is_some())
        .map(|&c| {
            let sym = p.ws.qualified_name(c);
            let line =
                p.ws.locate_span(c, crate::span::Span::default())
                    .map_or(0, |l| l.line);
            obj(vec![
                ("symbol", s(sym.clone())),
                ("line", n(line)),
                ("revision", opt_num(p.revision(&sym))),
            ])
        })
        .collect();
    Ok(obj(vec![
        ("path", s(path)),
        ("revision", opt_num(p.file_revision(path))),
        ("definitions", Json::Array(defs)),
        ("text", s(p.ws.file_text(fid))),
    ]))
}

fn read(p: &Project, args: &Json) -> Result<Json, String> {
    let file = arg_str(args, "file")?;
    let files: Vec<&str> = match args.get("files") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(items)) => items
            .iter()
            .map(|i| match i {
                Json::Str(v) => Ok(v.as_str()),
                _ => Err("`files` must be a list of strings".to_string()),
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("`files` must be a list of strings".into()),
    };
    let symbols: Vec<&str> = match args.get("symbols") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(items)) => items
            .iter()
            .map(|i| match i {
                Json::Str(v) => Ok(v.as_str()),
                _ => Err("`symbols` must be a list of strings".to_string()),
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("`symbols` must be a list of strings".into()),
    };
    if file.is_none() && files.is_empty() && symbols.is_empty() {
        return Err("pass `symbols`, `file`, or `files`".into());
    }
    let mut out = Vec::new();
    if !symbols.is_empty() {
        let defs = symbols
            .iter()
            .map(|sym| match p.resolve(sym) {
                Some(id) => def_json(p, sym, id),
                None => obj(vec![
                    ("symbol", s(*sym)),
                    ("error", s("there is no such definition")),
                ]),
            })
            .collect();
        out.push(("definitions", Json::Array(defs)));
    }
    if let Some(path) = file {
        out.push(("file", read_file_json(p, path)?));
    }
    if !files.is_empty() {
        let items = files
            .iter()
            .map(|path| match read_file_json(p, path) {
                Ok(v) => v,
                Err(e) => obj(vec![("path", s(*path)), ("error", s(e))]),
            })
            .collect();
        out.push(("files", Json::Array(items)));
    }
    Ok(obj(out))
}

fn context(p: &Project, args: &Json) -> Result<Json, String> {
    let symbol = need_str(args, "symbol")?;
    let id = p
        .resolve(symbol)
        .ok_or(format!("there is no definition `{symbol}`"))?;
    let e = p.ws.defs[id as usize]
        .as_ref()
        .ok_or("the definition was removed")?;
    let mut uses: Vec<SymbolId> = e
        .iface_deps
        .syms
        .iter()
        .chain(&e.body_deps.syms)
        .copied()
        .filter(|&d| d != id)
        .collect();
    uses.sort_unstable();
    uses.dedup();
    p.ws.sort_in_program_order(&mut uses, |d| *d);
    let uses = uses
        .into_iter()
        .map(|d| {
            obj(vec![
                ("symbol", s(p.ws.qualified_name(d))),
                ("signature", s(p.signature_text(d))),
            ])
        })
        .collect();
    let mut used_by: Vec<String> =
        p.ws.references_to(id)
            .into_iter()
            .map(|(holder, _)| holder)
            .filter(|&h| h != id)
            .map(|h| p.ws.qualified_name(h))
            .collect();
    used_by.sort();
    used_by.dedup();
    let total = used_by.len();
    used_by.truncate(100);
    Ok(obj(vec![
        ("definition", def_json(p, symbol, id)),
        ("uses", Json::Array(uses)),
        (
            "used_by",
            Json::Array(used_by.into_iter().map(Json::Str).collect()),
        ),
        ("used_by_count", n(total)),
    ]))
}

/// A type as Rift source writes it.
pub fn type_text(ws: &Workspace, t: &Ty, tparams: &[Box<str>]) -> String {
    let name = |id: SymbolId| {
        ws.headers[id as usize]
            .as_ref()
            .map_or("?".to_string(), |h| h.name.to_string())
    };
    match t {
        Ty::Unit => "Unit".into(),
        Ty::Bool => "Bool".into(),
        Ty::Text => "Text".into(),
        Ty::Bytes => "Bytes".into(),
        Ty::F64 => "F64".into(),
        Ty::Int(k) => k.name().into(),
        Ty::Named(id, args) if args.is_empty() => name(*id),
        Ty::Named(id, args) => {
            let a: Vec<String> = args.iter().map(|x| type_text(ws, x, tparams)).collect();
            format!("{}<{}>", name(*id), a.join(", "))
        }
        Ty::Option(x) => format!("Option<{}>", type_text(ws, x, tparams)),
        Ty::Result(a, b) => format!(
            "Result<{}, {}>",
            type_text(ws, a, tparams),
            type_text(ws, b, tparams)
        ),
        Ty::List(x) => format!("List<{}>", type_text(ws, x, tparams)),
        Ty::Task(x) => format!("Task<{}>", type_text(ws, x, tparams)),
        Ty::Channel(x) => format!("Channel<{}>", type_text(ws, x, tparams)),
        Ty::Listener => "Listener".into(),
        Ty::Conn => "Conn".into(),
        Ty::UdpSocket => "UdpSocket".into(),
        Ty::Fn(f) => {
            let params: Vec<String> = f.params.iter().map(|p| type_text(ws, p, tparams)).collect();
            let mut out = format!(
                "fn({}) -> {}",
                params.join(", "),
                type_text(ws, &f.ret, tparams)
            );
            if f.effects.0 != 0 {
                out.push_str(&format!(" effects {{ {} }}", f.effects.names().join(", ")));
            }
            out
        }
        Ty::Map(k, v) => format!(
            "Map<{}, {}>",
            type_text(ws, k, tparams),
            type_text(ws, v, tparams)
        ),
        Ty::Param(i) => tparams
            .get(*i as usize)
            .map_or("?".into(), |p| p.to_string()),
        Ty::Error => "?".into(),
    }
}

fn normalize_type(t: &str) -> String {
    t.chars().filter(|c| !c.is_whitespace()).collect()
}

struct StdSymbol {
    module: &'static str,
    name: String,
    qualified: String,
    kind: &'static str,
    signature: String,
}

fn std_symbol_index() -> &'static [StdSymbol] {
    static INDEX: OnceLock<Vec<StdSymbol>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut out = Vec::new();
        for &(module, src) in crate::STD_MODULES {
            let lines: Vec<&str> = src.lines().collect();
            let mut i = 0;
            while i < lines.len() {
                let line = lines[i];
                let col0 = !line.starts_with(' ') && !line.starts_with('\t');
                let trimmed = line.trim();
                if col0 && let Some(rest) = trimmed.strip_prefix("type ") {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() {
                        out.push(StdSymbol {
                            module,
                            qualified: format!("{module}.{name}"),
                            name,
                            kind: "type",
                            signature: trimmed.trim_end_matches('{').trim_end().to_string(),
                        });
                    }
                } else if col0 && let Some(rest) = trimmed.strip_prefix("function ") {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() {
                        let mut sig = match trimmed.find(" {") {
                            Some(pos) => trimmed[..pos].trim_end().to_string(),
                            None => trimmed.to_string(),
                        };
                        let mut j = i + 1;
                        while j < lines.len() {
                            let next = lines[j].trim();
                            if next == "{" || next.is_empty() {
                                break;
                            }
                            if next.starts_with("effects ") {
                                sig.push(' ');
                                sig.push_str(next.trim_end_matches('{').trim_end());
                            }
                            if next.ends_with('{') {
                                break;
                            }
                            j += 1;
                        }
                        out.push(StdSymbol {
                            module,
                            qualified: format!("{module}.{name}"),
                            name,
                            kind: "function",
                            signature: sig,
                        });
                    }
                }
                i += 1;
            }
        }
        out
    })
}

fn search(p: &Project, args: &Json) -> Result<Json, String> {
    let query = arg_str(args, "query")?.map(str::to_lowercase);
    let kind = arg_str(args, "kind")?;
    let returns = arg_str(args, "returns")?.map(normalize_type);
    let takes = arg_str(args, "takes")?.map(normalize_type);
    let effect = match arg_str(args, "effect")? {
        Some(e) => Some(
            Effects::from_name(e).ok_or(format!("the effects are: {}", EFFECT_NAMES.join(", ")))?,
        ),
        None => None,
    };
    let limit = arg_u64(args, "limit")?.unwrap_or(20) as usize;
    let mut hits: Vec<(usize, String, SymbolId)> = Vec::new();
    let mut loaded_modules: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for id in 0..p.ws.headers.len() as SymbolId {
        let Some(h) = &p.ws.headers[id as usize] else {
            continue;
        };
        loaded_modules.insert(&*p.ws.modules.names[h.module as usize]);
        if p.ws.is_builtin_def(id)
            && query.is_none()
            && returns.is_none()
            && takes.is_none()
            && effect.is_none()
        {
            continue;
        }
        if kind.is_some_and(|k| k != kind_name(h.shape)) {
            continue;
        }
        let sig = match &p.ws.ifaces[id as usize] {
            Some(Iface::Function(sig)) => Some(sig),
            _ => None,
        };
        if returns.is_some() || takes.is_some() || effect.is_some() {
            let Some(sig) = sig else { continue };
            if let Some(r) = &returns
                && normalize_type(&type_text(&p.ws, &sig.ret, &sig.tparams)) != *r
            {
                continue;
            }
            if let Some(t) = &takes
                && !sig
                    .params
                    .iter()
                    .any(|(_, pt)| normalize_type(&type_text(&p.ws, pt, &sig.tparams)) == *t)
            {
                continue;
            }
            if let Some(e) = effect
                && !sig.effects.contains(e)
            {
                continue;
            }
        }
        // Rank: exact name, then name contains the query, then a close spelling.
        let qualified = p.ws.qualified_name(id);
        let rank = match &query {
            None => 0,
            Some(q) => {
                let name = h.name.to_lowercase();
                let qual_low = qualified.to_lowercase();
                if name == *q || qual_low == *q {
                    0
                } else if name.contains(q.as_str())
                    || (q.contains('.') && qual_low.contains(q.as_str()))
                {
                    1
                } else if crate::check::edit_distance(&name, q) <= 2 {
                    2
                } else {
                    continue;
                }
            }
        };
        hits.push((rank, qualified, id));
    }
    // Definitions with one name (all but the first have `NAM002`) are listed in program
    // order.
    p.ws.sort_in_program_order(&mut hits, |hit| hit.2);
    hits.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));

    // Also search unloaded built-in standard modules when a query is given so agents can
    // discover `std_*` / `web_*` APIs before writing `import <module>`.
    let mut std_hits: Vec<(usize, &StdSymbol)> = Vec::new();
    if let Some(q) = &query
        && returns.is_none()
        && takes.is_none()
        && effect.is_none()
    {
        for sym in std_symbol_index() {
            if loaded_modules.contains(sym.module) {
                continue;
            }
            if kind.is_some_and(|k| k != sym.kind) {
                continue;
            }
            let name_low = sym.name.to_ascii_lowercase();
            let qual_low = sym.qualified.to_ascii_lowercase();
            let rank = if name_low == *q || qual_low == *q {
                0
            } else if name_low.contains(q.as_str()) || qual_low.contains(q.as_str()) {
                1
            } else if crate::check::edit_distance(&name_low, q) <= 2 {
                2
            } else {
                continue;
            };
            std_hits.push((rank, sym));
        }
        std_hits.sort_by(|a, b| (a.0, &a.1.qualified).cmp(&(b.0, &b.1.qualified)));
    }

    let total = hits.len() + std_hits.len();
    let mut results: Vec<Json> = hits
        .into_iter()
        .take(limit)
        .map(|(_, sym, id)| {
            obj(vec![
                ("symbol", s(sym.clone())),
                ("revision", opt_num(p.revision(&sym))),
                ("signature", s(p.signature_text(id))),
            ])
        })
        .collect();
    if results.len() < limit {
        for (_, sym) in std_hits.into_iter().take(limit - results.len()) {
            results.push(obj(vec![
                ("symbol", s(&sym.qualified)),
                ("revision", Json::Null),
                ("signature", s(&sym.signature)),
                ("import", s(format!("import {}", sym.module))),
            ]));
        }
    }
    Ok(obj(vec![
        ("total", n(total)),
        ("results", Json::Array(results)),
    ]))
}

fn references(p: &Project, args: &Json) -> Result<Json, String> {
    let symbol = need_str(args, "symbol")?;
    let id = p
        .resolve(symbol)
        .ok_or(format!("there is no definition `{symbol}`"))?;
    // By holder in program order; the places inside one holder stay in text order.
    let mut found = p.ws.references_to(id);
    p.ws.sort_in_program_order(&mut found, |(holder, _)| *holder);
    let refs = found
        .into_iter()
        .map(|(holder, span)| {
            let mut f = vec![("in", s(p.ws.qualified_name(holder)))];
            if let Some(at) = p.ws.locate_span(holder, span) {
                f.extend(location_json(&at));
            }
            obj(f)
        })
        .collect();
    Ok(obj(vec![
        ("symbol", s(symbol)),
        ("references", Json::Array(refs)),
    ]))
}

/// The most names in a path of `rift_impact`. A longer one keeps both of its ends.
const MOST_IN_A_PATH: usize = 12;

fn impact(p: &Project, args: &Json) -> Result<Json, String> {
    let symbol = need_str(args, "symbol")?;
    let id = p
        .resolve(symbol)
        .ok_or(format!("there is no definition `{symbol}`"))?;
    let limit = arg_u64(args, "limit")?.unwrap_or(50) as usize;
    let found = crate::impact::of(&p.ws, &[id]);
    let name = |id: SymbolId| s(p.ws.qualified_name(id));
    let with_path = |id: SymbolId| {
        let mut path: Vec<Json> = found.path(id).into_iter().map(name).collect();
        let omitted = path.len().saturating_sub(MOST_IN_A_PATH);
        if omitted > 0 {
            let half = MOST_IN_A_PATH / 2;
            path.splice(half..half + omitted, [s("...")]);
        }
        let mut fields = vec![("symbol", name(id)), ("path", Json::Array(path))];
        if omitted > 0 {
            fields.push(("path_omitted", n(omitted)));
        }
        fields
    };
    let affected = found.reached.iter().take(limit).map(|r| {
        let kind = (p.ws.headers[r.id as usize].as_ref()).map_or("?", |h| kind_name(h.shape));
        obj(vec![
            ("symbol", name(r.id)),
            ("kind", s(kind)),
            ("depth", n(r.depth)),
            ("via", name(r.via)),
        ])
    });
    let laws = found.laws.iter().take(limit).map(|&id| obj(with_path(id)));
    let examples = found.examples.iter().take(limit).map(|&(id, count)| {
        let mut fields = with_path(id);
        fields.push(("examples", n(count)));
        obj(fields)
    });
    let entries = found.entries.iter().take(limit);
    let mut fields = vec![
        ("symbol", s(symbol)),
        ("affected_count", n(found.reached.len())),
        ("affected", Json::Array(affected.collect())),
        ("law_count", n(found.laws.len())),
        ("laws", Json::Array(laws.collect())),
        ("example_function_count", n(found.examples.len())),
        ("example_functions", Json::Array(examples.collect())),
        ("entry_count", n(found.entries.len())),
        (
            "entries",
            Json::Array(entries.map(|&id| obj(with_path(id))).collect()),
        ),
    ];
    // What a definition that does not parse depends on is not known.
    let unread = (p.ws.defs.iter().flatten())
        .filter(|def| def.parsed.is_none())
        .count();
    if unread > 0 {
        fields.push(("definitions_that_do_not_parse", n(unread)));
    }
    Ok(obj(fields))
}

/// The most names in each list of the `impact` of a `rift_edit` result.
const MOST_IN_A_SUMMARY: usize = 10;

fn impact_summary_json(i: &ImpactSummary) -> Json {
    let names = |all: &[String]| {
        Json::Array(
            all.iter()
                .take(MOST_IN_A_SUMMARY)
                .cloned()
                .map(Json::Str)
                .collect(),
        )
    };
    obj(vec![
        ("affected_count", n(i.affected.len())),
        ("affected", names(&i.affected)),
        ("law_count", n(i.laws)),
        ("example_function_count", n(i.functions_with_examples)),
        ("entry_count", n(i.entries.len())),
        ("entries", names(&i.entries)),
    ])
}

fn parse_op(j: &Json) -> Result<Op, String> {
    let op = need_str(j, "op")?;
    let expected =
        || arg_u64(j, "expected_revision")?.ok_or(format!("`{op}` needs `expected_revision`"));
    Ok(match op {
        "replace" => Op::Replace {
            symbol: need_str(j, "symbol")?.to_string(),
            text: need_str(j, "text")?.to_string(),
            expected: expected()?,
        },
        "add" => Op::Add {
            file: arg_str(j, "file")?.map(str::to_string),
            module: arg_str(j, "module")?.map(str::to_string),
            after: arg_str(j, "after")?.map(str::to_string),
            text: need_str(j, "text")?.to_string(),
        },
        "remove" => {
            if j.get("symbol").is_none() && j.get("file").is_some() {
                return Err(
                    "`remove` removes a definition by `symbol` (module.name), not a whole file"
                        .into(),
                );
            }
            Op::Remove {
                symbol: need_str(j, "symbol")?.to_string(),
                expected: expected()?,
            }
        }
        "rename" => Op::Rename {
            symbol: need_str(j, "symbol")?.to_string(),
            new_name: need_str(j, "new_name")?.to_string(),
            expected: expected()?,
        },
        "change_signature" => Op::ChangeSignature {
            symbol: need_str(j, "symbol")?.to_string(),
            text: need_str(j, "text")?.to_string(),
            expected: expected()?,
            keep_old: match j.get("keep_old") {
                None | Some(Json::Null) => true,
                Some(Json::Bool(b)) => *b,
                Some(_) => return Err("`keep_old` must be true or false".into()),
            },
        },
        "write_file" => Op::WriteFile {
            file: need_str(j, "file")?.to_string(),
            text: need_str(j, "text")?.to_string(),
            expected: arg_u64(j, "expected_revision")?,
        },
        other => {
            return Err(format!(
                "unknown change `{other}`; use replace, add, remove, rename, change_signature, or write_file"
            ));
        }
    })
}

fn tx_json(r: &TxResult) -> Json {
    let conflicts = r
        .conflicts
        .iter()
        .map(|c| {
            obj(vec![
                ("target", s(c.target.clone())),
                ("expected_revision", opt_num(c.expected)),
                ("current_revision", opt_num(c.current)),
                (
                    "current_text",
                    c.current_text.clone().map_or(Json::Null, Json::Str),
                ),
            ])
        })
        .collect();
    let revisions = r
        .revisions
        .iter()
        .map(|(sym, rev)| {
            obj(vec![
                ("symbol", s(sym.clone())),
                ("revision", opt_num(*rev)),
            ])
        })
        .collect();
    obj(vec![
        ("committed", Json::Bool(r.committed)),
        ("snapshot", n(r.snapshot)),
        ("reason", r.reason.clone().map_or(Json::Null, Json::Str)),
        ("conflicts", Json::Array(conflicts)),
        ("errors", n(r.errors)),
        ("fixed", n(r.fixed)),
        (
            "new_errors",
            Json::Array(
                r.new_errors
                    .iter()
                    .map(|d| report::located(d, None))
                    .collect(),
            ),
        ),
        (
            "failed_examples",
            Json::Array(
                r.failed_examples
                    .iter()
                    .map(|d| report::located(d, None))
                    .collect(),
            ),
        ),
        (
            "failed_laws",
            Json::Array(
                r.failed_laws
                    .iter()
                    .map(|d| report::located(d, None))
                    .collect(),
            ),
        ),
        (
            "impact",
            r.impact.as_ref().map_or(Json::Null, impact_summary_json),
        ),
        ("revisions", Json::Array(revisions)),
        (
            "warnings",
            Json::Array(r.warnings.iter().cloned().map(Json::Str).collect()),
        ),
        (
            "migrations",
            Json::Array(
                r.migrations
                    .iter()
                    .map(|m| {
                        obj(vec![
                            ("old", s(m.old.clone())),
                            ("new", s(m.new.clone())),
                            ("callers_moved", n(m.callers)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

/// Runs `rift_edit`. With `behavior`, it replays the traces in this process, under the
/// caller's hold on the project, and with no time limit. The daemon must not call
/// this for `behavior`; it uses `behavior_preview` and a child process instead.
fn edit(p: &mut Project, args: &Json, client: &str) -> Result<Json, String> {
    if !wants_behavior(args)? {
        let (changes, opts) = edit_input(args, client)?;
        return Ok(tx_json(&p.transact_synced(changes, &opts)?));
    }
    let preview = behavior_preview(p, args, client)?;
    let report = preview
        .request
        .as_ref()
        .map(|req| behavior(&req.files, &req.replays, default_threads(), req.max_steps));
    Ok(behavior_answer(preview, report))
}

fn edit_input(args: &Json, client: &str) -> Result<(Vec<Op>, TxOptions), String> {
    let changes = match args.get("changes") {
        Some(Json::Array(items)) => items.iter().map(parse_op).collect::<Result<Vec<_>, _>>()?,
        _ => return Err("`changes` must be a list".into()),
    };
    let opts = TxOptions {
        dry_run: arg_bool(args, "dry_run")?,
        reject_new_errors: arg_bool(args, "reject_new_errors")?,
        reject_failed_laws: arg_bool(args, "reject_failed_laws")?,
        reject_unproved_laws: arg_bool(args, "reject_unproved_laws")?,
        reject_open_stops: arg_bool(args, "reject_open_stops")?,
        author: arg_str(args, "author")?.unwrap_or(client).to_string(),
        allow_old_versions: arg_bool(args, "allow_old_versions")?,
    };
    Ok((changes, opts))
}

/// Whether the arguments of `rift_edit` ask for a behavior report.
pub fn wants_behavior(args: &Json) -> Result<bool, String> {
    arg_bool(args, "behavior")
}

/// A dry run of `rift_edit` with `behavior`, before the replays. It holds the dry-run
/// result and, when the changes reached a preview, the request that replays the
/// recorded runs against it. Nothing in it refers to the project.
pub struct BehaviorPreview {
    dry_run: Vec<(String, Json)>,
    /// `None` when the dry run did not reach a preview (conflicts, for example).
    pub request: Option<RunRequest>,
    stale_replayed: Vec<String>,
    stale_skipped: usize,
    skipped: usize,
}

/// Dry-runs the changes of a `rift_edit` call with `behavior` and picks the traces to
/// replay. The caller has called `p.sync()`. The project is left as it was.
pub fn behavior_preview(
    p: &mut Project,
    args: &Json,
    client: &str,
) -> Result<BehaviorPreview, String> {
    let (changes, opts) = edit_input(args, client)?;
    if !opts.dry_run {
        return Err("`behavior` needs `dry_run: true`".into());
    }
    let include_stale = arg_bool(args, "include_stale")?;
    let result = p.transact_preview_synced(changes, &opts)?;
    let Json::Object(dry_run) = tx_json(&result) else {
        unreachable!("tx_json returns an object");
    };
    let mut preview = BehaviorPreview {
        dry_run,
        request: None,
        stale_replayed: Vec::new(),
        stale_skipped: 0,
        skipped: 0,
    };
    if let Some(files) = result.preview {
        let set = collect_traces(p, include_stale)?;
        preview.request = Some(RunRequest {
            files,
            entry: None,
            args: Vec::new(),
            max_steps: BEHAVIOR_STEPS,
            record: false,
            replay: None,
            stdin: None,
            timeout_ms: BEHAVIOR_TIMEOUT_MS,
            tasks: 1,
            replays: set.traces,
            behavior: true,
            sandbox: None,
        });
        preview.stale_replayed = set.stale_replayed;
        preview.stale_skipped = set.stale_skipped;
        preview.skipped = set.skipped;
    }
    Ok(preview)
}

/// The result of `rift_edit` with `behavior`: the dry-run result with the report
/// beside it. `report` is `None` when the dry run did not reach a preview.
pub fn behavior_answer(preview: BehaviorPreview, report: Option<Json>) -> Json {
    let mut fields = preview.dry_run;
    match report {
        Some(report) => {
            fields.push((
                "behavior".into(),
                mark_stale_runs(report, &preview.stale_replayed),
            ));
            fields.push(("stale_traces".into(), n(preview.stale_skipped)));
            fields.push(("skipped_traces".into(), n(preview.skipped)));
        }
        None => fields.push(("behavior".into(), Json::Null)),
    }
    Json::Object(fields)
}

/// The most traces `rift_edit` replays for one dry run.
const BEHAVIOR_TRACES: usize = 20;
/// The most trace files `rift_edit` looks at for one dry run.
const BEHAVIOR_TRACE_FILES: usize = 100;
/// The most trace text, in bytes, `rift_edit` replays for one dry run.
const BEHAVIOR_TRACE_BYTES: usize = 50 << 20;
/// The steps a replay of one trace may take.
const BEHAVIOR_STEPS: u64 = 10_000_000;
/// The time, in milliseconds, one `rift_edit` behavior request may take.
const BEHAVIOR_TIMEOUT_MS: u64 = 60_000;
/// The longest a `recorded` or `called` text is, in characters.
const BEHAVIOR_TEXT: usize = 200;

/// The names in `.rift/traces`, newest first. A name is `<ms>-<n>.trace`.
fn trace_names(p: &Project) -> Result<Vec<String>, String> {
    let dir = safe_join(&p.root, ".rift/traces", true);
    let Ok(dir) = dir else { return Ok(Vec::new()) };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut names: Vec<((u128, u64), String)> = Vec::new();
    for entry in entries {
        let name = entry.map_err(|e| e.to_string())?.file_name();
        let Some(name) = name.to_str() else { continue };
        let key = name
            .strip_suffix(".trace")
            .and_then(|stem| stem.split_once('-'))
            .and_then(|(ms, count)| Some((ms.parse().ok()?, count.parse().ok()?)));
        if let Some(key) = key {
            names.push((key, name.to_string()));
        }
    }
    names.sort_by_key(|a| std::cmp::Reverse(a.0));
    Ok(names.into_iter().map(|(_, name)| name).collect())
}

/// The recorded runs that `rift_edit` replays.
#[derive(Default)]
struct TraceSet {
    /// The traces to replay, as `(path, text)`, newest first.
    traces: Vec<(String, String)>,
    /// The paths in `traces` that were recorded on older code than the committed
    /// program. Only `include_stale` puts them there.
    stale_replayed: Vec<String>,
    /// Stale traces that were left out.
    stale_skipped: usize,
    /// Traces that were left out because of the limits.
    skipped: usize,
}

/// Picks the recorded runs to replay, newest first, within the limits.
fn collect_traces(p: &Project, include_stale: bool) -> Result<TraceSet, String> {
    let program = p.ws.program_hash();
    let mut set = TraceSet::default();
    let mut bytes = 0;
    let mut full = false;
    for (i, name) in trace_names(p)?.into_iter().enumerate() {
        if full || i >= BEHAVIOR_TRACE_FILES || set.traces.len() == BEHAVIOR_TRACES {
            set.skipped += 1;
            continue;
        }
        let path = format!(".rift/traces/{name}");
        // Check staleness from a bounded header before capping/reading the full body so an
        // oversized excluded stale trace never halts collection of smaller current traces.
        const HEADER_CAP: usize = 64 * 1024;
        let header_line = p.read_file_first_line_capped(&path, true, HEADER_CAP)?;
        let recorded_on =
            json::parse(&header_line)
                .ok()
                .and_then(|header| match header.get("program") {
                    Some(Json::Str(h)) => Some(h.clone()),
                    _ => None,
                });
        // A trace whose header cannot be read is replayed, and reported as not runnable.
        let stale = recorded_on.is_some_and(|h| h != program);
        if stale && !include_stale {
            set.stale_skipped += 1;
            continue;
        }
        let remaining = BEHAVIOR_TRACE_BYTES.saturating_sub(bytes);
        let Some(text) = p.read_file_capped(&path, true, remaining)? else {
            full = true;
            set.skipped += 1;
            continue;
        };
        bytes += text.len();
        if stale {
            set.stale_replayed.push(path.clone());
        }
        set.traces.push((path, text));
    }
    Ok(set)
}

/// Adds `"stale": true` to the runs of the traces in `stale`.
fn mark_stale_runs(report: Json, stale: &[String]) -> Json {
    let Json::Object(mut fields) = report else {
        return report;
    };
    for (key, value) in fields.iter_mut() {
        let (Json::Array(runs), "runs") = (value, key.as_str()) else {
            continue;
        };
        for run in runs.iter_mut() {
            let Json::Object(run_fields) = run else {
                continue;
            };
            let is_stale = run_fields
                .iter()
                .any(|(k, v)| k == "trace" && matches!(v, Json::Str(t) if stale.contains(t)));
            if is_stale {
                run_fields.push(("stale".into(), Json::Bool(true)));
            }
        }
    }
    Json::Object(fields)
}

/// Cuts a recorded or called effect to `BEHAVIOR_TEXT` characters.
fn cut_text(text: String) -> String {
    if text.chars().count() <= BEHAVIOR_TEXT {
        return text;
    }
    let mut cut: String = text.chars().take(BEHAVIOR_TEXT).collect();
    cut.push_str("...");
    cut
}

fn fix(p: &mut Project, args: &Json, client: &str) -> Result<Json, String> {
    let apply_all = arg_bool(args, "all")?;
    let dry_run = arg_bool(args, "dry_run")?;
    let file_filter = arg_str(args, "file")?;
    if apply_all {
        if arg_str(args, "diagnostic")?.is_some() {
            return Err("pass either `diagnostic` or `all: true`, not both".into());
        }
        let mut applied: Vec<Json> = Vec::new();
        let mut skipped: Vec<Json> = Vec::new();
        let mut warnings: Vec<Json> = Vec::new();
        let mut truncated = false;
        if dry_run {
            for d in p.diagnostics() {
                if d.file_kind == FileKind::User
                    && d.repairs.len() == 1
                    && file_filter.is_none_or(|f| d.at.file == f)
                {
                    applied.push(obj(vec![
                        ("file", s(d.at.file)),
                        ("line", n(d.at.line)),
                        ("column", n(d.at.col)),
                        ("code", s(d.code)),
                        ("title", s(&d.repairs[0].title)),
                    ]));
                }
            }
        } else {
            type RepairKey = (String, u32, u32, Option<String>, &'static str, String);
            let mut seen: std::collections::HashSet<RepairKey> = std::collections::HashSet::new();
            let mut steps = 0usize;
            let mut last_applied_key: Option<RepairKey> = None;
            loop {
                let next = p.diagnostics().into_iter().find(|d| {
                    d.file_kind == FileKind::User
                        && d.repairs.len() == 1
                        && file_filter.is_none_or(|f| d.at.file == f)
                        && !seen.contains(&(
                            d.at.file.clone(),
                            d.at.line,
                            d.at.col,
                            d.symbol.clone(),
                            d.code,
                            d.repairs[0].title.clone(),
                        ))
                });
                let Some(d) = next else {
                    break;
                };
                if steps >= 1024 {
                    truncated = true;
                    break;
                }
                steps += 1;
                let title = d.repairs[0].title.clone();
                let key = (
                    d.at.file.clone(),
                    d.at.line,
                    d.at.col,
                    d.symbol.clone(),
                    d.code,
                    title.clone(),
                );
                if last_applied_key.as_ref() == Some(&key) {
                    seen.insert(key);
                    skipped.push(obj(vec![
                        ("file", s(d.at.file)),
                        ("line", n(d.at.line)),
                        ("column", n(d.at.col)),
                        ("code", s(d.code)),
                        ("reason", s("repair repeated without resolving diagnostic")),
                    ]));
                    continue;
                }
                let ops = match p.repair_ops(&d.repairs[0].edits) {
                    Ok(ops) => ops,
                    Err(reason) => {
                        seen.insert(key);
                        skipped.push(obj(vec![
                            ("file", s(d.at.file)),
                            ("line", n(d.at.line)),
                            ("column", n(d.at.col)),
                            ("code", s(d.code)),
                            ("reason", s(reason)),
                        ]));
                        continue;
                    }
                };
                let opts = TxOptions {
                    author: client.to_string(),
                    ..TxOptions::default()
                };
                let tx = match p.transact_synced(ops, &opts) {
                    Ok(tx) => tx,
                    Err(err) => {
                        skipped.push(obj(vec![
                            ("file", s(d.at.file)),
                            ("line", n(d.at.line)),
                            ("column", n(d.at.col)),
                            ("code", s(d.code)),
                            ("reason", s(err)),
                        ]));
                        break;
                    }
                };
                if tx.committed {
                    last_applied_key = Some(key);
                    for w in tx.warnings {
                        warnings.push(s(w));
                    }
                    applied.push(obj(vec![
                        ("file", s(d.at.file)),
                        ("line", n(d.at.line)),
                        ("column", n(d.at.col)),
                        ("code", s(d.code)),
                        ("title", s(title)),
                    ]));
                } else {
                    seen.insert(key);
                    skipped.push(obj(vec![
                        ("file", s(d.at.file)),
                        ("line", n(d.at.line)),
                        ("column", n(d.at.col)),
                        ("code", s(d.code)),
                        (
                            "reason",
                            s(tx.reason.unwrap_or_else(|| "transaction rejected".into())),
                        ),
                    ]));
                }
            }
        }
        let all_diags = p.diagnostics();
        let mut fields = vec![
            ("snapshot", n(p.snapshot)),
            ("dry_run", Json::Bool(dry_run)),
            ("applied", Json::Array(applied)),
            ("skipped", Json::Array(skipped)),
            (
                "errors",
                n(all_diags.iter().filter(|d| is_error(d.code)).count()),
            ),
            (
                "lints",
                n(all_diags.iter().filter(|d| is_lint(d.code)).count()),
            ),
        ];
        if !warnings.is_empty() {
            fields.push(("warnings", Json::Array(warnings)));
        }
        if truncated {
            fields.push(("truncated", Json::Bool(true)));
        }
        return Ok(obj(fields));
    }

    let id = arg_str(args, "diagnostic")?.ok_or("pass `diagnostic` or `all: true`")?;
    let index = arg_u64(args, "repair")?.unwrap_or(0) as usize;
    let (snap, i) = id
        .split_once('-')
        .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<usize>().ok()?)))
        .ok_or(format!("`{id}` is not a diagnostic id"))?;
    if snap != p.snapshot {
        return Err(format!(
            "the project changed since `{id}` was reported (now at snapshot {}); call rift_diagnostics again",
            p.snapshot
        ));
    }
    let all = p.diagnostics();
    let d = all.get(i).ok_or(format!("there is no diagnostic `{id}`"))?;
    let repair = d
        .repairs
        .get(index)
        .ok_or(format!("`{id}` has no repair {index}"))?;
    let ops = p.repair_ops(&repair.edits)?;
    let opts = TxOptions {
        dry_run,
        author: client.to_string(),
        ..TxOptions::default()
    };
    Ok(tx_json(&p.transact_synced(ops, &opts)?))
}

/// Everything a run needs, taken from the project under its lock: the checked
/// files as text, and the options. A run from this is independent of the project.
pub struct RunRequest {
    pub files: Vec<(String, String)>,
    pub entry: Option<String>,
    /// Command-line arguments passed to `program_args()`.
    pub args: Vec<String>,
    pub max_steps: u64,
    pub record: bool,
    /// The trace to replay: its path as the caller gave it, and its text.
    pub replay: Option<(String, String)>,
    /// What the program reads with `read_line`. A replay ignores it.
    pub stdin: Option<String>,
    pub timeout_ms: u64,
    /// The most threads the run's tasks run on. A replay and a behavior request use 1.
    pub tasks: usize,
    /// For a behavior request: the path and text of each trace to replay.
    pub replays: Vec<(String, String)>,
    /// A behavior request replays `replays` against `files` and ignores `entry`,
    /// `record`, `replay`, and `stdin`. See `behavior_with_progress`.
    pub behavior: bool,
    /// Optional runtime capability sandbox enforced on live runs.
    pub sandbox: Option<crate::sandbox::Sandbox>,
}

fn pair_json(path: &str, text: &str) -> Json {
    Json::Array(vec![s(path), s(text)])
}

fn pair_of_json(v: &Json) -> Result<(String, String), String> {
    match v {
        Json::Array(items) => match items.as_slice() {
            [Json::Str(a), Json::Str(b)] => Ok((a.clone(), b.clone())),
            _ => Err("a pair must be two strings".into()),
        },
        _ => Err("a pair must be an array".into()),
    }
}

impl RunRequest {
    pub fn to_json(&self) -> Json {
        let files = self.files.iter().map(|(a, b)| pair_json(a, b)).collect();
        let replay = self
            .replay
            .as_ref()
            .map_or(Json::Null, |(a, b)| pair_json(a, b));
        obj(vec![
            ("files", Json::Array(files)),
            ("entry", self.entry.clone().map_or(Json::Null, s)),
            (
                "args",
                Json::Array(self.args.iter().cloned().map(Json::Str).collect()),
            ),
            ("max_steps", n(self.max_steps)),
            ("record", Json::Bool(self.record)),
            ("replay", replay),
            ("stdin", self.stdin.clone().map_or(Json::Null, s)),
            ("timeout_ms", n(self.timeout_ms)),
            ("tasks", n(self.tasks as u64)),
            (
                "replays",
                Json::Array(self.replays.iter().map(|(a, b)| pair_json(a, b)).collect()),
            ),
            ("behavior", Json::Bool(self.behavior)),
            (
                "sandbox",
                self.sandbox
                    .as_ref()
                    .map_or(Json::Null, crate::sandbox::Sandbox::to_json),
            ),
        ])
    }

    pub fn from_json(j: &Json) -> Result<RunRequest, String> {
        let Some(Json::Array(files)) = j.get("files") else {
            return Err("`files` must be an array".into());
        };
        let files = files
            .iter()
            .map(pair_of_json)
            .collect::<Result<Vec<_>, _>>()?;
        let replay = match j.get("replay") {
            None | Some(Json::Null) => None,
            Some(v) => Some(pair_of_json(v)?),
        };
        let replays = match j.get("replays") {
            None | Some(Json::Null) => Vec::new(),
            Some(Json::Array(items)) => items
                .iter()
                .map(pair_of_json)
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err("`replays` must be an array".into()),
        };
        let sandbox = match j.get("sandbox") {
            None | Some(Json::Null) => None,
            Some(v) => Some(crate::sandbox::Sandbox::from_json(v, None)?),
        };
        let args = match j.get("args") {
            None | Some(Json::Null) => Vec::new(),
            Some(Json::Array(items)) => items
                .iter()
                .map(|item| match item {
                    Json::Str(v) => Ok(v.clone()),
                    _ => Err("`args` must be a list of strings".to_string()),
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err("`args` must be a list of strings".into()),
        };
        Ok(RunRequest {
            files,
            entry: arg_str(j, "entry")?.map(str::to_string),
            args,
            max_steps: arg_u64(j, "max_steps")?.ok_or("`max_steps` is required")?,
            record: arg_bool(j, "record")?,
            replay,
            stdin: arg_str(j, "stdin")?.map(str::to_string),
            timeout_ms: arg_u64(j, "timeout_ms")?.ok_or("`timeout_ms` is required")?,
            tasks: arg_u64(j, "tasks")?.ok_or("`tasks` is required")? as usize,
            replays,
            behavior: arg_bool(j, "behavior")?,
            sandbox,
        })
    }
}

#[derive(Default)]
struct Capped {
    bytes: Vec<u8>,
    truncated: bool,
}

/// A program's output so far, kept up to `MAX_OUTPUT` bytes. The run's thread
/// writes to it; a watchdog can read it when the time limit is reached.
#[derive(Clone, Default)]
pub struct SharedOutput(Arc<Mutex<Capped>>);

impl SharedOutput {
    /// The output so far, and whether any of it was dropped.
    pub fn snapshot(&self) -> (String, bool) {
        let c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (String::from_utf8_lossy(&c.bytes).into_owned(), c.truncated)
    }
}

impl Write for SharedOutput {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let keep = (MAX_OUTPUT - c.bytes.len()).min(buf.len());
        c.bytes.extend_from_slice(&buf[..keep]);
        if keep < buf.len() {
            c.truncated = true;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The runs a behavior request has finished so far. The replaying thread pushes
/// each run; a watchdog can read them when the time limit is reached.
#[derive(Clone, Default)]
pub struct SharedRuns(Arc<Mutex<Vec<Json>>>);

impl SharedRuns {
    pub fn push(&self, run: Json) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(run);
    }

    pub fn snapshot(&self) -> Vec<Json> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Checks the arguments of `rift_run` and takes a snapshot of the project. The caller
/// has called `p.sync()`.
pub fn run_request(p: &mut Project, args: &Json) -> Result<RunRequest, String> {
    let errors = p.errors().len();
    if errors > 0 {
        return Err(format!(
            "the project has {errors} error(s); fix them before running"
        ));
    }
    let entry = arg_str(args, "entry")?;
    vm::find_entry(&p.ws, entry)?;
    let prog_args: Vec<String> = match args.get("args") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| match item {
                Json::Str(v) => Ok(v.clone()),
                _ => Err("`args` must be a list of strings".to_string()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err("`args` must be a list of strings".into()),
    };
    let max_steps = arg_u64(args, "max_steps")?
        .unwrap_or(DEFAULT_STEPS)
        .min(MAX_STEPS);
    let timeout_ms = arg_u64(args, "timeout_ms")?
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .min(MAX_TIMEOUT_MS);
    let record = arg_bool(args, "record")?;
    let replay = match arg_str(args, "replay")? {
        Some(path) => Some((path.to_string(), p.read_file(path, true)?)),
        None => None,
    };
    let stdin = arg_str(args, "stdin")?;
    if stdin.is_some_and(|text| text.len() > MAX_STDIN) {
        return Err(format!("`stdin` is longer than {MAX_STDIN} bytes"));
    }
    let tasks = match arg_u64(args, "tasks")? {
        Some(0) => return Err("`tasks` needs at least 1 thread".into()),
        Some(n) => n.min(MAX_TASKS) as usize,
        None => default_threads(),
    };
    let (sandbox, timeout_ms) = run_sandbox(p, args.get("sandbox"), timeout_ms)?;
    Ok(RunRequest {
        files: p.all_source_texts(),
        entry: entry.map(str::to_string),
        args: prog_args,
        max_steps,
        record,
        replay,
        stdin: stdin.map(str::to_string),
        timeout_ms,
        tasks,
        replays: Vec::new(),
        behavior: false,
        sandbox: Some(sandbox),
    })
}

/// The sandbox of a `rift_run`, and its time limit. A program gets no more than the
/// project's owner allows: it cannot change the policy, the source files, or the package
/// files, and starts a process or calls C only when `.rift/policy.json` allows that, since
/// neither would be held to the first rule.
fn run_sandbox(
    p: &Project,
    asked: Option<&Json>,
    timeout_ms: u64,
) -> Result<(Sandbox, u64), String> {
    let policy = p.policy()?;
    let mut sandbox = match asked {
        None | Some(Json::Null) => Sandbox::default(),
        Some(v) => Sandbox::from_json(v, Some(&p.root))?,
    };
    // One limit, which ends the whole process: a child under a limit of the sandbox's own
    // would lead a group that the end of this one does not reach.
    let timeout_ms = sandbox
        .timeout_ms
        .take()
        .map_or(timeout_ms, |ms| ms.min(timeout_ms));
    let own_limit = sandbox.limit_on_runtime().is_some();
    for (name, allowed) in [
        ("process", policy.allow_run_process),
        ("ffi", policy.allow_run_ffi),
    ] {
        if !allowed && sandbox.allows(name) {
            return Err(format!(
                "`sandbox.allow_effects` names `{name}`, which `.rift/policy.json` does not allow; only the project's owner can set `allow_run_{name}` there"
            ));
        }
        // A limit that this call asked for still needs its own `allow_effects`.
        if allowed && !own_limit {
            sandbox.allow_effect_name(name)?;
        }
    }
    sandbox.set_protect_project(&p.root)?;
    Ok((sandbox, timeout_ms))
}

/// The most events `rift_trace_events` returns by default, and at most.
const TRACE_EVENTS: usize = 100;
const MAX_TRACE_EVENTS: usize = 10_000;

/// The filters of `rift_trace_events`, and the most bytes of a value.
fn trace_query(args: &Json) -> Result<(observe::Query, usize), String> {
    use crate::channel::ChannelId;
    use crate::tasks::TaskId;
    let not_tasks = || "`task` must be an array of task ids such as `2.1`".to_string();
    let tasks = match args.get("task") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(items)) => (items.iter())
            .map(|t| match t {
                Json::Str(t) => TaskId::parse(t).ok_or_else(not_tasks),
                _ => Err(not_tasks()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(not_tasks()),
    };
    let channel = match arg_str(args, "channel")? {
        Some(c) => Some(
            ChannelId::parse(c)
                .ok_or_else(|| format!("`channel` takes a channel id such as `#2`, not `{c}`"))?,
        ),
        None => None,
    };
    let message = match arg_str(args, "message")? {
        Some(m) => Some(
            observe::parse_message(m)
                .ok_or_else(|| format!("`message` takes CHANNEL:N, such as `#2:5`, not `{m}`"))?,
        ),
        None => None,
    };
    let limit = arg_u64(args, "limit")?.map_or(TRACE_EVENTS, |n| n as usize);
    let value_bytes = match arg_u64(args, "value_bytes")? {
        Some(0) => return Err("`value_bytes` needs at least 1".into()),
        Some(n) => n as usize,
        None => observe::VALUE_BYTES,
    };
    let query = observe::Query {
        tasks,
        func: arg_str(args, "fn")?.map(str::to_string),
        channel,
        effect: arg_str(args, "effect")?.map(str::to_string),
        from: arg_u64(args, "from")?,
        to: arg_u64(args, "to")?,
        grep: arg_str(args, "grep")?.map(str::to_string),
        around: arg_u64(args, "around")?,
        context: arg_u64(args, "context")?.map_or(observe::CONTEXT, |n| n as usize),
        message,
        summary: arg_bool(args, "summary")?,
        limit: Some(limit.min(MAX_TRACE_EVENTS)),
    };
    Ok((query, value_bytes))
}

/// A `rift_trace_events` request: the replay, as for `rift_run`, and the tool's
/// arguments, which choose the events to return.
pub struct TraceRequest {
    pub run: RunRequest,
    pub args: Json,
}

impl TraceRequest {
    /// The request as `RunRequest::to_json` writes it, with the arguments in `events`.
    pub fn to_json(&self) -> Json {
        let Json::Object(mut fields) = self.run.to_json() else {
            unreachable!("a request is an object")
        };
        fields.push(("events".into(), self.args.clone()));
        Json::Object(fields)
    }

    /// The request in `j`, or `None` when `j` has no `events`: it is a `RunRequest`.
    pub fn from_json(j: &Json) -> Result<Option<TraceRequest>, String> {
        match j.get("events") {
            None | Some(Json::Null) => Ok(None),
            Some(args) => Ok(Some(TraceRequest {
                run: RunRequest::from_json(j)?,
                args: args.clone(),
            })),
        }
    }
}

/// Checks the arguments of `rift_trace_events` and takes a snapshot of the project. The
/// caller has called `p.sync()`.
pub fn trace_request(p: &mut Project, args: &Json) -> Result<TraceRequest, String> {
    let errors = p.errors().len();
    if errors > 0 {
        return Err(format!(
            "the project has {errors} error(s); fix them before replaying"
        ));
    }
    let entry = arg_str(args, "entry")?;
    vm::find_entry(&p.ws, entry)?;
    trace_query(args)?;
    let path = need_str(args, "replay")?;
    let replay = Some((path.to_string(), p.read_file(path, true)?));
    let tasks = match arg_u64(args, "tasks")? {
        Some(0) => return Err("`tasks` needs at least 1 thread".into()),
        Some(n) => n.min(MAX_TASKS) as usize,
        None => 1,
    };
    let timeout_ms = arg_u64(args, "timeout_ms")?
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .min(MAX_TIMEOUT_MS);
    let run = RunRequest {
        files: p.all_source_texts(),
        entry: entry.map(str::to_string),
        args: Vec::new(),
        max_steps: MAX_STEPS,
        record: false,
        replay,
        stdin: None,
        timeout_ms,
        tasks,
        replays: Vec::new(),
        behavior: false,
        sandbox: None,
    };
    Ok(TraceRequest {
        run,
        args: args.clone(),
    })
}

/// Replays the trace of a `rift_trace_events` request with an observer and returns the
/// events its arguments choose. It builds its own workspace from the request's files, as
/// `run_snapshot` does.
pub fn trace_snapshot(trace_req: &TraceRequest, threads: usize) -> Json {
    let req = &trace_req.run;
    let (ws, entry) = match snapshot_workspace(req, threads) {
        Ok(found) => found,
        Err(failure) => return failure,
    };
    let ws = &ws;
    let (query, value_bytes) = match trace_query(&trace_req.args) {
        Ok(q) => q,
        Err(e) => return run_failure(e),
    };
    let Some((path, text)) = &req.replay else {
        return run_failure("`replay` is required".into());
    };
    let trace = match read_trace(text) {
        Ok(t) => t,
        Err(e) => return run_failure(format!("`{path}`: {e}")),
    };
    if trace.entry != ws.qualified_name(entry) {
        return run_failure(format!(
            "`{path}` was recorded for `{}`, not `{}`",
            trace.entry,
            ws.qualified_name(entry)
        ));
    }
    let program_changed = trace.program != ws.program_hash();
    let limits = Limits {
        max_steps: Some(req.max_steps),
        tasks: req.tasks.max(1),
        ..Limits::default()
    };
    let listing = observe::replay(ws, entry, trace, limits, value_bytes);
    let mut f = vec![("ok", Json::Bool(true))];
    if program_changed {
        f.push(("program_changed", Json::Bool(true)));
    }
    if query.summary {
        let parsed = (observe::lines(&listing, &query, observe::Format::Json).iter())
            .filter_map(|l| json::parse(l).ok())
            .collect();
        f.push(("summary", Json::Array(parsed)));
        return obj(f);
    }
    let chosen = listing.select(&query, observe::Format::Json);
    let limit = query.limit.unwrap_or(TRACE_EVENTS);
    let events = chosen
        .iter()
        .take(limit)
        .map(|it| listing.json(it))
        .collect();
    f.push(("events", Json::Array(events)));
    f.push(("matched", n(chosen.len())));
    if chosen.len() > limit {
        f.push(("omitted", n(chosen.len() - limit)));
    }
    obj(f)
}

fn trace_events(p: &mut Project, args: &Json) -> Result<Json, String> {
    let req = trace_request(p, args)?;
    Ok(trace_snapshot(&req, default_threads()))
}

fn run_failure(message: String) -> Json {
    obj(vec![("ok", Json::Bool(false)), ("error", s(message))])
}

/// Runs the program in a request. It builds its own workspace from the request's
/// files and does not touch any project. A recorded trace comes back as `recorded`.
pub fn run_snapshot(req: &RunRequest, threads: usize, output: &SharedOutput) -> Json {
    let (ws, entry) = match snapshot_workspace(req, threads) {
        Ok(found) => found,
        Err(failure) => return failure,
    };
    // A replay runs on one thread, in the order the program fixes there (`ReplayHost`).
    let limits = Limits {
        max_steps: Some(req.max_steps),
        tasks: match req.replay {
            Some(_) => 1,
            None => req.tasks.max(1),
        },
        ..Limits::default()
    };
    run_checked(
        &ws,
        entry,
        CapturedRun {
            limits,
            args: req.args.clone(),
            stdin: req.stdin.clone().unwrap_or_default(),
            sandbox: req.sandbox.as_ref(),
            record: req.record,
            replay: req
                .replay
                .as_ref()
                .map(|(path, text)| (path.as_str(), text.as_str())),
            program_hash: None,
        },
        output,
    )
}

/// One run with its own input, effects and output. Only the checked workspace
/// and its compiled code can be shared across calls.
pub struct CapturedRun<'a> {
    pub limits: Limits,
    pub args: Vec<String>,
    pub stdin: String,
    pub sandbox: Option<&'a crate::sandbox::Sandbox>,
    pub record: bool,
    /// The trace label and contents.
    pub replay: Option<(&'a str, &'a str)>,
    /// The CLI hashes original source bytes and root-relative paths.
    /// A tool snapshot uses the workspace paths.
    pub program_hash: Option<&'a str>,
}

/// Run an entry selected by `vm::find_entry` in a checked workspace.
pub fn run_checked(
    ws: &Workspace,
    entry: SymbolId,
    run: CapturedRun<'_>,
    output: &SharedOutput,
) -> Json {
    let CapturedRun {
        limits,
        args,
        stdin,
        sandbox,
        record,
        replay,
        program_hash,
    } = run;
    let hash = || program_hash.map_or_else(|| ws.program_hash(), str::to_owned);
    let mut recorded = None;
    let mut program_changed = false;
    let (result, error_path, exit_status) = match replay {
        Some((path, text)) => {
            let trace = match read_trace(text) {
                Ok(t) => t,
                Err(e) => return run_failure(format!("`{path}`: {e}")),
            };
            if trace.entry != ws.qualified_name(entry) {
                return run_failure(format!(
                    "`{path}` was recorded for `{}`, not `{}`",
                    trace.entry,
                    ws.qualified_name(entry)
                ));
            }
            program_changed = trace.program != hash();
            let mut host = ReplayHost::new(output.clone(), trace)
                .with_timeout(sandbox.and_then(|s| s.timeout_ms));
            let (result, error_path) =
                vm::run_with_error_path(ws, entry, Vec::new(), &mut host, limits);
            (result, error_path, host.exit_status())
        }
        None => {
            // A tool run never reads the real standard input of this process.
            let mut host = LiveHost::new(output.clone(), record)
                .with_args(args)
                .with_input(stdin);
            if let Some(sb) = sandbox {
                host = host.with_sandbox(sb.clone());
            }
            let (result, error_path) =
                vm::run_with_error_path(ws, entry, Vec::new(), &mut host, limits);
            if let Some(entries) = host.recorded.take() {
                let stop = host.stop.take();
                let trace = Trace {
                    stopped: crate::report::stopped(ws, result.as_ref().err(), stop, &entries),
                    entry: ws.qualified_name(entry),
                    program: hash(),
                    entries,
                    returned: result.as_ref().ok().map(Returned::of_value),
                    waiting: result.as_ref().is_err_and(|t| !t.waiting.is_empty()),
                };
                recorded = Some(write_trace(&trace));
            }
            (result, error_path, host.exit_status())
        }
    };
    let (text, truncated) = output.snapshot();
    let mut f = vec![
        ("ok", Json::Bool(result.is_ok())),
        ("output", s(text)),
        ("output_truncated", Json::Bool(truncated)),
    ];
    if program_changed {
        f.push(("program_changed", Json::Bool(true)));
    }
    if let Err(trap) = &result {
        f.push(("error", s(trap.message.clone())));
        f.push(("trace", report::trace(ws, trap)));
        if trap.omitted > 0 {
            f.push(("trace_omitted", n(trap.omitted)));
        }
        if !trap.waiting.is_empty() {
            f.push(("waiting", report::waiting(ws, trap)));
        }
    }
    // An entry that returns `Err` ends with status 1 unless the program set one.
    let returned_error = result
        .as_ref()
        .ok()
        .map(Returned::of_value)
        .and_then(|r| r.error().map(str::to_string));
    let exit_status = if returned_error.is_some() && exit_status == 0 {
        1
    } else {
        exit_status
    };
    if result.is_ok() && exit_status != 0 {
        f.push(("exit_status", n(exit_status)));
    }
    if let Some(text) = returned_error {
        f.push(("returned_error", s(text)));
    }
    if let Some(path) = error_path.filter(|_| result.is_err() || exit_status != 0) {
        f.push(("last_error", report::last_error(ws, &path)));
    }
    if let Some(text) = recorded {
        f.push(("recorded", s(text)));
    }
    obj(f)
}

/// The workspace of a request's files and its entry, or the failure to answer when the
/// files have errors or no such entry.
fn snapshot_workspace(req: &RunRequest, threads: usize) -> Result<(Workspace, SymbolId), Json> {
    let ws = Workspace::build(req.files.clone(), threads).0;
    let errors = ws
        .errors()
        .into_iter()
        .filter(Located::visible_to_user)
        .count();
    if errors > 0 {
        return Err(run_failure(format!(
            "the project has {errors} error(s); fix them before running"
        )));
    }
    match vm::find_entry(&ws, req.entry.as_deref()) {
        Ok(entry) => Ok((ws, entry)),
        Err(e) => Err(run_failure(e)),
    }
}

/// How many stack frames a `behavior` error reports.
const BEHAVIOR_FRAMES: usize = 3;

/// Replays each trace against the program in `files` and says how its behavior
/// compares with the recording.
pub fn behavior(
    files: &[(String, String)],
    traces: &[(String, String)],
    threads: usize,
    max_steps: u64,
) -> Json {
    behavior_with_progress(files, traces, threads, max_steps, &SharedRuns::default())
}

/// Like `behavior`, and pushes each finished run to `finished` as it goes.
pub fn behavior_with_progress(
    files: &[(String, String)],
    traces: &[(String, String)],
    threads: usize,
    max_steps: u64,
    finished: &SharedRuns,
) -> Json {
    let ws = Workspace::build(files.to_vec(), threads).0;
    let errors = ws
        .errors()
        .into_iter()
        .filter(Located::visible_to_user)
        .count();
    if errors > 0 {
        return obj(vec![("runnable", Json::Bool(false)), ("errors", n(errors))]);
    }
    for (path, text) in traces {
        finished.push(behavior_of_trace(&ws, path, text, max_steps).1);
    }
    behavior_report(finished.snapshot(), false)
}

/// The result of a behavior request from the runs that finished. `timed_out` says
/// that the time limit stopped the request before the rest finished.
pub fn behavior_report(runs: Vec<Json>, timed_out: bool) -> Json {
    let count = |outcome: Outcome| {
        let is =
            |run: &Json| matches!(run.get("outcome"), Some(Json::Str(o)) if o == outcome.name());
        runs.iter().filter(|run| is(run)).count()
    };
    let mut fields = vec![("runnable", Json::Bool(true))];
    if timed_out {
        fields.push(("timed_out", Json::Bool(true)));
    }
    fields.push(("same", n(count(Outcome::Same))));
    fields.push(("different", n(count(Outcome::Different))));
    fields.push(("error", n(count(Outcome::Error))));
    fields.push(("not_runnable", n(count(Outcome::NotRunnable))));
    fields.push(("runs", Json::Array(runs)));
    obj(fields)
}

#[derive(Clone, Copy)]
enum Outcome {
    Same,
    Different,
    Error,
    NotRunnable,
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Outcome::Same => "same",
            Outcome::Different => "different",
            Outcome::Error => "error",
            Outcome::NotRunnable => "not_runnable",
        }
    }
}

/// Replays one trace. Returns the outcome and the result object.
fn behavior_of_trace(ws: &Workspace, path: &str, text: &str, max_steps: u64) -> (Outcome, Json) {
    let not_runnable = |entry: Option<&str>, reason: String| {
        let mut f = vec![("trace", s(path))];
        if let Some(e) = entry {
            f.push(("entry", s(e)));
        }
        f.push(("outcome", s(Outcome::NotRunnable.name())));
        f.push(("reason", s(reason)));
        f.push(("effects", n(0)));
        (Outcome::NotRunnable, obj(f))
    };
    let trace = match read_trace(text) {
        Ok(t) => t,
        Err(e) => return not_runnable(None, e),
    };
    let entry_name = trace.entry.clone();
    let entry = match vm::find_entry(ws, Some(&entry_name)) {
        Ok(id) => id,
        Err(e) => return not_runnable(Some(&entry_name), e),
    };
    // A recorded effect error also stops the replay, with the same message.
    let recorded_stop = trace.entries.last().and_then(|e| e.result.clone().err());
    let total = trace.entries.len();
    let recorded_returned = trace.returned.clone();
    let mut host = ReplayHost::new(std::io::sink(), trace);
    let limits = Limits {
        max_steps: Some(max_steps),
        ..Limits::default()
    };
    let result = vm::run(ws, entry, Vec::new(), &mut host, limits);
    let mut f = vec![("trace", s(path)), ("entry", s(entry_name))];
    let outcome = match (&result, &host.divergence) {
        (_, Some(d)) => {
            f.push(("outcome", s(Outcome::Different.name())));
            f.push(("at", n(d.at)));
            let shown = |text: &Option<String>| text.clone().map_or(Json::Null, |t| s(cut_text(t)));
            f.push(("recorded", shown(&d.recorded)));
            f.push(("called", shown(&d.called)));
            Outcome::Different
        }
        (Ok(value), None) => {
            let returned = Returned::of_value(value);
            match recorded_returned {
                Some(recorded) if recorded != returned => {
                    f.push(("outcome", s(Outcome::Different.name())));
                    f.push(("recorded_returned", recorded.to_json()));
                    f.push(("returned", returned.to_json()));
                    Outcome::Different
                }
                _ => Outcome::Same,
            }
        }
        (Err(trap), None)
            if host.matched() == total && recorded_stop.as_ref() == Some(&trap.message) =>
        {
            Outcome::Same
        }
        (Err(trap), None) => {
            f.push(("outcome", s(Outcome::Error.name())));
            f.push(("error", s(trap.message.clone())));
            // The frames of a recorded error that the replay ended with are in the trap
            // as the trace has them.
            let frames = match report::trace(ws, trap) {
                Json::Array(frames) => frames.into_iter().take(BEHAVIOR_FRAMES).collect(),
                _ => Vec::new(),
            };
            f.push(("trace_frames", Json::Array(frames)));
            Outcome::Error
        }
    };
    if matches!(outcome, Outcome::Same) {
        f.push(("outcome", s(Outcome::Same.name())));
    }
    let effects = match &host.divergence {
        Some(d) => d.at - 1,
        None => host.matched(),
    };
    f.push(("effects", n(effects)));
    (outcome, obj(f))
}

/// Writes the recorded trace of a finished run to `.rift/traces/` and names the file
/// in the result.
pub fn finish_run(p: &Project, result: Json) -> Result<Json, String> {
    let Json::Object(mut fields) = result else {
        return Ok(result);
    };
    let Some(at) = fields.iter().position(|(k, _)| k == "recorded") else {
        return Ok(Json::Object(fields));
    };
    let (_, recorded) = fields.remove(at);
    if let Json::Str(text) = recorded {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let name = format!("traces/{ms}-{}.trace", trace_counter());
        p.write_rift_file(&name, text.as_bytes())?;
        fields.push(("trace_file".to_string(), s(format!(".rift/{name}"))));
    }
    Ok(Json::Object(fields))
}

fn run(p: &mut Project, args: &Json) -> Result<Json, String> {
    let req = run_request(p, args)?;
    let result = run_snapshot(&req, default_threads(), &SharedOutput::default());
    finish_run(p, result)
}

/// Evaluates `.rift/policy.json` (plus optional `strict` override) against a checked
/// workspace's counts and verdicts, returning human-readable violation strings.
pub fn policy_violations_for(
    pol: crate::project::Policy,
    strict: bool,
    errors: usize,
    laws_failed: usize,
    stops: &crate::stops::Counts,
    law_verdicts: &[crate::stops::law::Row],
    undecided_laws: &[String],
) -> Vec<String> {
    let mut violations = Vec::new();
    let block_failed = pol.block_failed_laws || strict;
    let block_unproved = pol.block_unproved_laws || strict;
    let block_open = pol.block_open_stops || strict;
    if block_failed && laws_failed > 0 {
        violations.push(format!("{laws_failed} law(s) failed (`block_failed_laws`)"));
    }
    if block_unproved {
        if let Some(first) = undecided_laws.first() {
            violations.push(format!(
                "{} law(s) could not be proved due to errors (first: `{first}`) (`block_unproved_laws`)",
                undecided_laws.len()
            ));
        }
        let unproved: Vec<_> = law_verdicts
            .iter()
            .filter(|r| r.verdict != crate::stops::law::LawVerdict::Proved)
            .collect();
        if let Some(first) = unproved.first() {
            let why = match &first.verdict {
                crate::stops::law::LawVerdict::Tried(s) => s.as_str(),
                crate::stops::law::LawVerdict::Fails => "law fails",
                crate::stops::law::LawVerdict::Proved => unreachable!(),
            };
            violations.push(format!(
                "{} law(s) are not proved (first: `{}`: {why}) (`block_unproved_laws`)",
                unproved.len(),
                first.law
            ));
        }
    }
    if block_open {
        if errors > 0 {
            violations.push(format!(
                "cannot verify stop proofs while the project has {errors} error(s) (`block_open_stops`)"
            ));
        } else if stops.open > 0 || stops.fails > 0 {
            violations.push(format!(
                "{} stop site(s) are not proved (`block_open_stops`)",
                stops.open + stops.fails
            ));
        }
    }
    violations
}

/// Counts non-passing behavior runs in a `behavior_report` JSON object, including an
/// explicit `runnable: false` replay-workspace failure.
pub fn behavior_failures(report: &Json) -> usize {
    let num = |k: &str| match report.get(k) {
        Some(Json::Num(v)) => v.parse::<usize>().unwrap_or(0),
        _ => 0,
    };
    let timed_out = matches!(report.get("timed_out"), Some(Json::Bool(true)));
    let not_runnable_ws = matches!(report.get("runnable"), Some(Json::Bool(false)));
    let count = num("different") + num("error") + num("not_runnable") + usize::from(timed_out);
    if not_runnable_ws { count.max(1) } else { count }
}

/// Snapshot of a `rift_verify` run before optional out-of-lock behavior replay.
pub struct VerifyPreview {
    base_ok: bool,
    fields: Vec<(String, Json)>,
    next_actions: Vec<String>,
    pub request: Option<RunRequest>,
    stale_replayed: Vec<String>,
    stale_skipped: usize,
    skipped: usize,
    behavior_requested: bool,
}

fn arg_opt_bool(args: &Json, key: &str) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("`{key}` must be true or false")),
    }
}

/// Collects all static, policy, formatting, and dependency verification signals under the
/// project lock, and optionally builds a `RunRequest` for trace behavior replay.
pub fn verify_preview(p: &mut Project, args: &Json) -> Result<VerifyPreview, String> {
    let strict = arg_bool(args, "strict")?;
    let check_fmt = arg_bool(args, "check_fmt")?;
    let behavior_req = arg_bool(args, "behavior")?;
    let include_stale = arg_bool(args, "include_stale")?;
    let limit = arg_u64(args, "limit")?.unwrap_or(50) as usize;
    let has_pkg_files = p.root.join(crate::pkg::MANIFEST_FILE).exists()
        || p.root.join(crate::pkg::LOCK_FILE).exists();
    let audit_deps = arg_opt_bool(args, "audit_deps")?.unwrap_or(has_pkg_files);

    let (policy_val, policy_present, policy_err) = match p.policy_status() {
        Ok((pol, present)) => (pol, present, None),
        Err(e) => (crate::project::Policy::default(), true, Some(e)),
    };
    let need_strict_std = strict || policy_val.block_open_stops;
    let prev_deny_open = p.ws.deny_open;
    let toggled_deny = need_strict_std && !prev_deny_open;
    if toggled_deny {
        p.ws.set_deny_open(true);
    }

    let all_diags = p.diagnostics();
    let user_diags: Vec<(usize, &crate::store::Located)> = all_diags
        .iter()
        .enumerate()
        .filter(|(_, d)| d.visible_to_user())
        .collect();
    let errors = user_diags.iter().filter(|(_, d)| is_error(d.code)).count();
    let lints = user_diags.iter().filter(|(_, d)| is_lint(d.code)).count();
    let stop_diags = user_diags
        .iter()
        .filter(|(_, d)| crate::diag::is_stop(d.code))
        .count();
    let fixable_repairs = user_diags
        .iter()
        .filter(|(_, d)| d.file_kind == FileKind::User && d.repairs.len() == 1)
        .count();

    let (examples_run, examples_failed) = p.ws.example_counts();
    let (laws_run, laws_failed) = p.ws.law_counts();
    let stops = crate::stops::report::counts(&p.ws);
    let law_verdicts = crate::stops::law::rows(&p.ws);
    let undecided_laws = crate::stops::law::undecided(&p.ws);
    let mut policy_violations = match policy_err {
        Some(ref e) => vec![e.clone()],
        None => policy_violations_for(
            policy_val,
            strict,
            errors,
            laws_failed,
            &stops,
            &law_verdicts,
            &undecided_laws,
        ),
    };
    if policy_val.lock_laws {
        match p.law_lock() {
            Ok(Some(lock)) => policy_violations.extend(lock.violation(&p.ws)),
            Ok(None) => policy_violations.push(crate::law_lock::NO_RECORD.into()),
            Err(e) => policy_violations.push(e),
        }
    }

    let mut unformatted: Vec<String> = Vec::new();
    if check_fmt {
        for (path, text) in p.file_texts() {
            let formatted = crate::format::format_file_on(&text, 1);
            if formatted != text {
                unformatted.push(path);
            }
        }
        unformatted.sort();
    }

    let dep_report = if audit_deps {
        Some(crate::pkg::audit_readonly(&p.root))
    } else {
        None
    };
    let dep_issues_count = dep_report.as_ref().map_or(0, |r| r.issues.len());

    let mut next_actions: Vec<String> = Vec::new();
    if fixable_repairs > 0 {
        next_actions.push(format!(
            "apply {fixable_repairs} unambiguous compiler repair(s) via `rift fix` or `rift_fix`"
        ));
    }
    if errors > 0 {
        next_actions.push(format!("fix {errors} error(s) listed in `diagnostics`"));
    }
    if examples_failed > 0 {
        next_actions.push(format!("fix {examples_failed} failing example(s)"));
    }
    if laws_failed > 0 {
        next_actions.push(format!("fix {laws_failed} failing law(s)"));
    }
    if !policy_violations.is_empty() {
        next_actions.push(format!(
            "resolve {} policy/proof gate violation(s)",
            policy_violations.len()
        ));
    }
    if !unformatted.is_empty() {
        next_actions.push(format!(
            "run `rift fmt` to format {} file(s)",
            unformatted.len()
        ));
    }
    if dep_issues_count > 0 {
        next_actions.push(format!(
            "resolve {dep_issues_count} dependency issue(s) (run `rift pkg sync` / `rift pkg audit`)"
        ));
    }

    let base_ok = errors == 0
        && examples_failed == 0
        && laws_failed == 0
        && stop_diags == 0
        && policy_violations.is_empty()
        && unformatted.is_empty()
        && dep_issues_count == 0;

    let shown_slice: Vec<(usize, crate::store::Located)> = user_diags
        .iter()
        .take(limit)
        .map(|(idx, d)| (*idx, (*d).clone()))
        .collect();
    let more_diags = user_diags.len().saturating_sub(shown_slice.len());
    drop(user_diags);
    drop(all_diags);
    let shown_diags: Vec<Json> = if toggled_deny {
        p.ws.set_deny_open(prev_deny_open);
        let restored = p.diagnostics();
        let mut by_key: std::collections::HashMap<
            (&'static str, String, u32, u32, String),
            std::collections::VecDeque<usize>,
        > = std::collections::HashMap::new();
        for (idx, d) in restored.iter().enumerate() {
            by_key
                .entry((
                    d.code,
                    d.at.file.clone(),
                    d.at.line,
                    d.at.col,
                    d.message.clone(),
                ))
                .or_default()
                .push_back(idx);
        }
        shown_slice
            .iter()
            .map(|(_, d)| {
                let key = (
                    d.code,
                    d.at.file.clone(),
                    d.at.line,
                    d.at.col,
                    d.message.clone(),
                );
                let id = by_key
                    .get_mut(&key)
                    .and_then(|q| q.pop_front())
                    .map(|idx| format!("{}-{idx}", p.snapshot));
                report::located(d, id.as_deref())
            })
            .collect()
    } else {
        shown_slice
            .iter()
            .map(|(idx, d)| {
                let id = format!("{}-{idx}", p.snapshot);
                report::located(d, Some(&id))
            })
            .collect()
    };

    let policy_obj = match policy_err {
        Some(e) => obj(vec![
            ("present", Json::Bool(true)),
            ("strict", Json::Bool(strict)),
            ("error", s(e)),
        ]),
        None => obj(vec![
            ("present", Json::Bool(policy_present)),
            ("strict", Json::Bool(strict)),
            ("lock_laws", Json::Bool(policy_val.lock_laws)),
            (
                "block_failed_laws",
                Json::Bool(policy_val.block_failed_laws || strict),
            ),
            (
                "block_unproved_laws",
                Json::Bool(policy_val.block_unproved_laws || strict),
            ),
            (
                "block_open_stops",
                Json::Bool(policy_val.block_open_stops || strict),
            ),
        ]),
    };

    let fmt_obj = obj(vec![
        ("checked", Json::Bool(check_fmt)),
        (
            "unformatted",
            Json::Array(unformatted.into_iter().map(Json::Str).collect()),
        ),
    ]);

    let deps_obj = match dep_report {
        Some(r) => obj(vec![
            ("checked", Json::Bool(true)),
            ("manifest_present", Json::Bool(r.manifest_present)),
            ("lockfile_present", Json::Bool(r.lockfile_present)),
            (
                "packages",
                Json::Array(
                    r.packages
                        .into_iter()
                        .map(|(pkg, auth)| {
                            obj(vec![
                                ("name", s(pkg.name)),
                                ("hash", s(pkg.hash)),
                                (
                                    "effects",
                                    Json::Array(auth.effects.into_iter().map(Json::Str).collect()),
                                ),
                                (
                                    "extern_c",
                                    Json::Array(auth.extern_c.into_iter().map(Json::Str).collect()),
                                ),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "issues",
                Json::Array(r.issues.into_iter().map(Json::Str).collect()),
            ),
        ]),
        None => obj(vec![
            ("checked", Json::Bool(false)),
            ("issues", Json::Array(Vec::new())),
        ]),
    };

    let fields = vec![
        ("version".into(), n(1)),
        ("root".into(), s(p.root.display().to_string())),
        ("snapshot".into(), n(p.snapshot)),
        ("definitions".into(), n(p.ws.definition_count())),
        ("errors".into(), n(errors)),
        ("lints".into(), n(lints)),
        ("fixable_repairs".into(), n(fixable_repairs)),
        (
            "examples".into(),
            obj(vec![
                ("run", n(examples_run)),
                ("failed", n(examples_failed)),
            ]),
        ),
        (
            "laws".into(),
            obj(vec![("run", n(laws_run)), ("failed", n(laws_failed))]),
        ),
        (
            "stops".into(),
            obj(vec![
                ("sites", n(stops.sites)),
                ("proved", n(stops.proved)),
                ("open", n(stops.open)),
                ("fail", n(stops.fails)),
            ]),
        ),
        (
            "law_verdicts".into(),
            crate::stops::law::json(&law_verdicts),
        ),
        ("policy".into(), policy_obj),
        (
            "policy_violations".into(),
            Json::Array(policy_violations.into_iter().map(Json::Str).collect()),
        ),
        ("fmt".into(), fmt_obj),
        ("deps".into(), deps_obj),
        ("diagnostics".into(), Json::Array(shown_diags)),
        ("more_diagnostics".into(), n(more_diags)),
    ];

    let mut preview = VerifyPreview {
        base_ok,
        fields,
        next_actions,
        request: None,
        stale_replayed: Vec::new(),
        stale_skipped: 0,
        skipped: 0,
        behavior_requested: behavior_req,
    };

    if behavior_req && errors == 0 {
        let set = collect_traces(p, include_stale)?;
        preview.stale_replayed = set.stale_replayed;
        preview.stale_skipped = set.stale_skipped;
        preview.skipped = set.skipped;
        if !set.traces.is_empty() {
            preview.request = Some(RunRequest {
                files: p.all_source_texts(),
                entry: None,
                args: Vec::new(),
                max_steps: BEHAVIOR_STEPS,
                record: false,
                replay: None,
                stdin: None,
                timeout_ms: BEHAVIOR_TIMEOUT_MS,
                tasks: 1,
                replays: set.traces,
                behavior: true,
                sandbox: None,
            });
        }
    }

    Ok(preview)
}

/// Finalizes a `rift_verify` result after optional behavior replay completes.
pub fn verify_answer(mut preview: VerifyPreview, report: Option<Json>) -> Json {
    let mut behavior_ok = true;
    let behavior_val = match report {
        Some(rep) => {
            let fails = behavior_failures(&rep);
            if fails > 0 {
                behavior_ok = false;
                preview.next_actions.push(format!(
                    "investigate {fails} behavioral trace regression(s) in `behavior.runs`"
                ));
            }
            let mut marked = mark_stale_runs(rep, &preview.stale_replayed);
            if let Json::Object(ref mut f) = marked {
                f.push(("stale_traces".into(), n(preview.stale_skipped)));
                f.push(("skipped_traces".into(), n(preview.skipped)));
            }
            marked
        }
        None if preview.behavior_requested => obj(vec![
            ("runnable", Json::Bool(preview.base_ok)),
            ("same", n(0)),
            ("different", n(0)),
            ("error", n(0)),
            ("not_runnable", n(0)),
            ("runs", Json::Array(Vec::new())),
            ("stale_traces", n(preview.stale_skipped)),
            ("skipped_traces", n(preview.skipped)),
        ]),
        None => Json::Null,
    };

    let ok = preview.base_ok && behavior_ok;
    let mut out = Vec::with_capacity(preview.fields.len() + 3);
    // Put `version` and `ok` first for readability.
    for (k, v) in preview.fields {
        let is_version = k == "version";
        out.push((k, v));
        if is_version {
            out.push(("ok".into(), Json::Bool(ok)));
        }
    }
    out.push(("behavior".into(), behavior_val));
    out.push((
        "next_actions".into(),
        Json::Array(preview.next_actions.into_iter().map(Json::Str).collect()),
    ));
    Json::Object(out)
}

fn verify_tool(p: &mut Project, args: &Json) -> Result<Json, String> {
    let preview = verify_preview(p, args)?;
    let report = preview
        .request
        .as_ref()
        .map(|req| behavior(&req.files, &req.replays, default_threads(), req.max_steps));
    Ok(verify_answer(preview, report))
}

/// A number that changes on every call, to keep trace file names unique.
fn trace_counter() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}
