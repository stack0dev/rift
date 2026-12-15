//! JSON Lines driver for repeated runs. Keep one checked workspace in this
//! process. Never save executable memory or reuse a previous run's host.

use std::io::{self, BufRead, Write};
use std::process::ExitCode;

use rift::check::SymbolId;
use rift::json::{self, Json};
use rift::sandbox::Sandbox;
use rift::store::Workspace;
use rift::tools::{CapturedRun, SharedOutput, run_checked};
use rift::vm::{self, Limits};

use super::{Args, RunSources, check_sources, output_error, program_hash};

#[derive(Default)]
struct Request {
    args: Vec<String>,
    stdin: String,
    record: bool,
    replay: Option<String>,
}

fn request(line: &str) -> Result<Request, String> {
    let Json::Object(fields) = json::parse(line)? else {
        return Err("expected a JSON object".into());
    };
    let mut req = Request::default();
    let mut seen = Vec::new();
    for (key, value) in fields {
        if seen.contains(&key) {
            return Err(format!("duplicate field `{key}`"));
        }
        match (key.as_str(), value) {
            ("args", Json::Array(items)) => {
                for item in items {
                    let Json::Str(arg) = item else {
                        return Err("args must be an array of strings".into());
                    };
                    req.args.push(arg);
                }
            }
            ("stdin", Json::Str(text)) => req.stdin = text,
            ("record", Json::Bool(record)) => req.record = record,
            ("replay", Json::Str(text)) => req.replay = Some(text),
            _ => return Err(format!("unknown field or invalid value for `{key}`")),
        }
        seen.push(key);
    }
    if req.replay.is_some() && (req.record || !req.args.is_empty() || !req.stdin.is_empty()) {
        return Err("replay uses the recorded arguments and input".into());
    }
    Ok(req)
}

struct Program {
    sources: RunSources,
    ws: Workspace,
    entry: SymbolId,
    hash: Option<String>,
}

fn failure(error: String) -> Json {
    Json::Object(vec![
        ("ok".into(), Json::Bool(false)),
        ("error".into(), Json::Str(error)),
    ])
}

impl Program {
    fn load(sources: RunSources, args: &Args, threads: usize) -> Result<Self, Json> {
        let ws = check_sources(sources.clone(), threads, args.has("audit-proofs")).map_err(
            |errors| {
                let diagnostics = errors
                    .iter()
                    .map(|e| rift::report::located(e, None))
                    .collect();
                Json::Object(vec![
                    ("ok".into(), Json::Bool(false)),
                    (
                        "error".into(),
                        Json::Str(format!("{} error(s) before running", errors.len())),
                    ),
                    ("diagnostics".into(), Json::Array(diagnostics)),
                ])
            },
        )?;
        let entry = vm::find_entry(&ws, args.value("entry")).map_err(failure)?;
        Ok(Self {
            sources,
            ws,
            entry,
            hash: None,
        })
    }

    fn execute(&mut self, req: Request, sandbox: &Sandbox, limits: Limits, reused: bool) -> Json {
        let hash = if req.record || req.replay.is_some() {
            Some(
                self.hash
                    .get_or_insert_with(|| program_hash(&self.sources.files))
                    .as_str(),
            )
        } else {
            None
        };
        let run = CapturedRun {
            args: req.args,
            stdin: req.stdin,
            limits,
            sandbox: Some(sandbox),
            record: req.record,
            replay: req.replay.as_deref().map(|text| ("replay", text)),
            program_hash: hash,
        };
        let before = self.ws.functions_compiled();
        let mut result = run_checked(&self.ws, self.entry, run, &SharedOutput::default());
        if let Json::Object(fields) = &mut result {
            fields.push(("reused".into(), Json::Bool(reused)));
            let compiled = self.ws.functions_compiled() - before;
            fields.push(("compiled_functions".into(), Json::Num(compiled.to_string())));
        }
        result
    }
}

pub(super) fn run(
    args: &Args,
    threads: usize,
    sandbox: Sandbox,
    limits: Limits,
) -> Result<ExitCode, String> {
    RunSources::validate(args)?;
    if args.positional.iter().any(|p| p == "-") || args.value("script") == Some("-") {
        return Err("--batch reads requests from stdin. Give source with -e or a path".into());
    }
    if args.has("record") || args.has("replay") || !args.rest.is_empty() {
        return Err("--batch takes args, record and replay in each request".into());
    }
    let mut program: Option<Program> = None;
    let mut failed = false;
    for line in io::stdin().lock().lines() {
        let line = line.map_err(|e| format!("cannot read batch request: {e}"))?;
        let result = request(&line)
            .map_err(failure)
            .and_then(|req| {
                // CLI options and inline source cannot change. For files compare
                // exact contents and paths, including every locked package source.
                let mut reused = true;
                if program.is_none() || !args.has("eval") {
                    let sources = RunSources::read(args).map_err(failure)?;
                    if program.as_ref().is_none_or(|p| p.sources != sources) {
                        program = Some(Program::load(sources, args, threads)?);
                        reused = false;
                    }
                }
                let mut limits = limits;
                if req.replay.is_some() && !args.has("tasks") {
                    limits.tasks = 1;
                }
                Ok(program
                    .as_mut()
                    .expect("loaded program")
                    .execute(req, &sandbox, limits, reused))
            })
            .unwrap_or_else(|error| error);
        failed |=
            result.get("ok") != Some(&Json::Bool(true)) || result.get("exit_status").is_some();
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{result}").map_err(output_error)?;
        stdout.flush().map_err(output_error)?;
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
