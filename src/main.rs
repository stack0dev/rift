use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use rift::check::{Iface, SymbolId, Ty};
use rift::host::{LiveHost, ReplayHost, Trace, read_trace, write_trace};
use rift::json;
use rift::par::default_threads;
use rift::store::{Located, PRELUDE_PATH, Workspace};
use rift::vm::{self, Limits, Trap};

const USAGE: &str = "\
Usage: rift <command> [options]

Commands:
  check [PATH...]     Check .rift files (default: the current directory)
      --json          Print diagnostics as JSON
      --timing        Print phase timings
  run [PATH...]       Check, then run the program's `main` function
      --entry M.F     Run function F in module M instead of `main`
      --record FILE   Write every effect to a trace file
      --replay FILE   Replay a trace: effects return recorded results
      --max-steps N   Stop after N instructions
      --json          Print a run-time error as JSON on stderr
  gen --defs N --out DIR
                      Write a generated program with about N definitions
  bench [--defs N] [--edits K]
                      Measure cold and incremental check latency
  guide               Print the agent guide for this version
  version             Print the version

Common options:
  --threads N         Number of checking threads (default: all cores)
";

struct Args {
    positional: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(raw: &[String], with_value: &[&str]) -> Result<Args, String> {
        let mut positional = Vec::new();
        let mut flags = Vec::new();
        let mut it = raw.iter();
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                if with_value.contains(&name) {
                    let v = it.next().ok_or(format!("--{name} needs a value"))?;
                    flags.push((name.to_string(), Some(v.clone())));
                } else {
                    flags.push((name.to_string(), None));
                }
            } else {
                positional.push(a.clone());
            }
        }
        Ok(Args { positional, flags })
    }

    fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(n, _)| n == name)
    }

    fn num(&self, name: &str, default: usize) -> Result<usize, String> {
        match self
            .flags
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_ref())
        {
            Some(v) => v
                .parse()
                .map_err(|_| format!("--{name} needs a number, found `{v}`")),
            None => Ok(default),
        }
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.as_deref())
    }
}

fn collect_files(path: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if path.is_file() {
        out.push(path.to_path_buf());
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let p = entry?.path();
        let hidden = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.') || n == "target");
        if hidden {
            continue;
        }
        if p.is_dir() {
            collect_files(&p, out)?;
        } else if p.extension().is_some_and(|e| e == "rift") {
            out.push(p);
        }
    }
    Ok(())
}

fn human(d: &Located) -> String {
    let mut s = format!(
        "{}:{}:{}: error[{}] {}\n",
        d.at.file, d.at.line, d.at.col, d.code, d.message
    );
    if let Some(sym) = &d.symbol {
        s.push_str(&format!("  in: {sym}\n"));
    }
    for n in &d.notes {
        s.push_str(&format!("  note: {n}\n"));
    }
    for r in &d.repairs {
        s.push_str(&format!("  fix: {}\n", r.title));
    }
    s
}

fn located_json(out: &mut String, d: &Located) {
    let mut first = true;
    out.push('{');
    json::field_str(out, &mut first, "code", d.code);
    json::field_str(out, &mut first, "severity", "error");
    json::field_str(out, &mut first, "message", &d.message);
    json::field_str(out, &mut first, "file", &d.at.file);
    json::field_num(out, &mut first, "line", d.at.line);
    json::field_num(out, &mut first, "column", d.at.col);
    json::field_num(out, &mut first, "end_line", d.at.end_line);
    json::field_num(out, &mut first, "end_column", d.at.end_col);
    json::key(out, &mut first, "symbol");
    match &d.symbol {
        Some(s) => json::string(out, s),
        None => out.push_str("null"),
    }
    json::key(out, &mut first, "notes");
    out.push('[');
    for (i, n) in d.notes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json::string(out, n);
    }
    out.push(']');
    json::key(out, &mut first, "repairs");
    out.push('[');
    for (i, r) in d.repairs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let mut rf = true;
        out.push('{');
        json::field_str(out, &mut rf, "kind", r.kind);
        json::field_str(out, &mut rf, "title", &r.title);
        json::key(out, &mut rf, "edits");
        out.push('[');
        for (j, e) in r.edits.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            let mut ef = true;
            out.push('{');
            json::field_str(out, &mut ef, "file", &e.at.file);
            json::field_num(out, &mut ef, "line", e.at.line);
            json::field_num(out, &mut ef, "column", e.at.col);
            json::field_num(out, &mut ef, "end_line", e.at.end_line);
            json::field_num(out, &mut ef, "end_column", e.at.end_col);
            json::field_str(out, &mut ef, "text", &e.text);
            out.push('}');
        }
        out.push_str("]}");
    }
    out.push_str("]}");
}

/// Reads every `.rift` file under the given paths (default: the current directory).
fn read_inputs(positional: &[String]) -> Result<Vec<(String, String)>, String> {
    let roots = if positional.is_empty() {
        vec![".".to_string()]
    } else {
        positional.to_vec()
    };
    let mut paths = Vec::new();
    for r in &roots {
        collect_files(Path::new(r), &mut paths).map_err(|e| format!("cannot read `{r}`: {e}"))?;
    }
    paths.sort();
    let mut inputs = Vec::with_capacity(paths.len());
    for p in &paths {
        let text = std::fs::read_to_string(p)
            .map_err(|e| format!("cannot read `{}`: {e}", p.display()))?;
        inputs.push((p.display().to_string(), text));
    }
    Ok(inputs)
}

fn user_diagnostics(ws: &Workspace) -> Vec<Located> {
    ws.diagnostics()
        .into_iter()
        .filter(|d| d.at.file != PRELUDE_PATH)
        .collect()
}

fn find_entry(ws: &Workspace, spec: Option<&str>) -> Result<SymbolId, String> {
    let id = match spec {
        Some(spec) => {
            let (m, n) = spec
                .split_once('.')
                .ok_or("--entry needs the form module.function")?;
            ws.lookup(m, n)
                .ok_or(format!("there is no function `{n}` in module `{m}`"))?
        }
        None => {
            let mains: Vec<SymbolId> = ws
                .functions_named("main")
                .into_iter()
                .filter(|&id| {
                    Some(
                        ws.headers[id as usize]
                            .as_ref()
                            .map_or(u32::MAX, |h| h.module),
                    ) != ws.prelude
                })
                .collect();
            match mains.as_slice() {
                [] => {
                    return Err(
                        "there is no function named `main`; pass --entry module.function".into(),
                    );
                }
                [one] => *one,
                many => {
                    let names: Vec<String> = many.iter().map(|&id| ws.qualified_name(id)).collect();
                    return Err(format!(
                        "more than one module has `main` ({}); pass --entry module.function",
                        names.join(", ")
                    ));
                }
            }
        }
    };
    match &ws.ifaces[id as usize] {
        Some(Iface::Function(sig)) if sig.params.is_empty() && sig.ret == Ty::Unit => Ok(id),
        Some(Iface::Function(_)) => Err(format!(
            "the entry `{}` must take no parameters and return Unit",
            ws.qualified_name(id)
        )),
        _ => Err(format!("`{}` is not a function", ws.qualified_name(id))),
    }
}

fn print_trap(ws: &Workspace, trap: &Trap, as_json: bool) {
    let frames: Vec<(String, Option<rift::store::Location>)> = trap
        .frames
        .iter()
        .map(|(id, span)| (ws.qualified_name(*id), ws.locate_span(*id, *span)))
        .collect();
    if as_json {
        let mut out = String::from("{");
        let mut first = true;
        json::key(&mut out, &mut first, "ok");
        out.push_str("false");
        json::field_str(&mut out, &mut first, "error", &trap.message);
        json::key(&mut out, &mut first, "trace");
        out.push('[');
        for (i, (name, at)) in frames.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let mut f = true;
            out.push('{');
            json::field_str(&mut out, &mut f, "function", name);
            if let Some(at) = at {
                json::field_str(&mut out, &mut f, "file", &at.file);
                json::field_num(&mut out, &mut f, "line", at.line);
                json::field_num(&mut out, &mut f, "column", at.col);
            }
            out.push('}');
        }
        out.push_str("]}");
        eprintln!("{out}");
    } else {
        eprintln!("rift: run-time error: {}", trap.message);
        for (name, at) in &frames {
            match at {
                Some(at) => eprintln!("  at {name} ({}:{}:{})", at.file, at.line, at.col),
                None => eprintln!("  at {name}"),
            }
        }
    }
}

fn cmd_run(raw: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(raw, &["threads", "entry", "record", "replay", "max-steps"])?;
    let threads = args.num("threads", default_threads())?;
    let (ws, _) = Workspace::build(read_inputs(&args.positional)?, threads);
    let diags = user_diagnostics(&ws);
    if !diags.is_empty() {
        for d in &diags {
            eprint!("{}", human(d));
        }
        return Err(format!("{} error(s); fix them before running", diags.len()));
    }
    let entry = find_entry(&ws, args.value("entry"))?;
    let limits = Limits {
        max_steps: match args.value("max-steps") {
            Some(_) => Some(args.num("max-steps", 0)? as u64),
            None => None,
        },
    };
    let stdout = std::io::BufWriter::new(std::io::stdout());
    let (result, recorded) = match args.value("replay") {
        Some(path) => {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("cannot read `{path}`: {e}"))?;
            let trace = read_trace(&text).map_err(|e| format!("`{path}`: {e}"))?;
            if trace.program != ws.program_hash() {
                eprintln!("rift: note: the program changed since `{path}` was recorded");
            }
            let mut host = ReplayHost::new(stdout, trace);
            (vm::run(&ws, entry, Vec::new(), &mut host, limits), None)
        }
        None => {
            let mut host = LiveHost::new(stdout, args.value("record").is_some());
            let result = vm::run(&ws, entry, Vec::new(), &mut host, limits);
            (result, host.recorded.take())
        }
    };
    if let (Some(path), Some(entries)) = (args.value("record"), recorded) {
        let trace = Trace {
            entry: ws.qualified_name(entry),
            program: ws.program_hash(),
            entries,
        };
        std::fs::write(path, write_trace(&trace))
            .map_err(|e| format!("cannot write `{path}`: {e}"))?;
    }
    match result {
        Ok(_) => Ok(ExitCode::SUCCESS),
        Err(trap) => {
            print_trap(&ws, &trap, args.has("json"));
            Ok(ExitCode::FAILURE)
        }
    }
}

fn cmd_check(raw: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(raw, &["threads"])?;
    let threads = args.num("threads", default_threads())?;
    let inputs = read_inputs(&args.positional)?;
    let file_count = inputs.len();
    let start = Instant::now();
    let (ws, t) = Workspace::build(inputs, threads);
    let elapsed = start.elapsed();
    let diags = user_diagnostics(&ws);
    let defs = ws.definition_count();
    if args.has("json") {
        let mut out = String::from("{");
        let mut first = true;
        json::field_num(&mut out, &mut first, "version", 1);
        json::key(&mut out, &mut first, "ok");
        out.push_str(if diags.is_empty() { "true" } else { "false" });
        json::field_num(&mut out, &mut first, "errors", diags.len());
        json::field_num(&mut out, &mut first, "definitions", defs);
        json::field_num(
            &mut out,
            &mut first,
            "elapsed_ms",
            format!("{:.3}", elapsed.as_secs_f64() * 1000.0),
        );
        json::key(&mut out, &mut first, "diagnostics");
        out.push('[');
        for (i, d) in diags.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            located_json(&mut out, d);
        }
        out.push_str("]}");
        println!("{out}");
    } else {
        for d in &diags {
            print!("{}", human(d));
        }
        println!(
            "{} error(s) in {} definition(s), {} file(s), {:.1} ms",
            diags.len(),
            defs,
            file_count,
            elapsed.as_secs_f64() * 1000.0
        );
        if args.has("timing") {
            println!(
                "  split+parse {:.1} ms, names {:.1} ms, signatures {:.1} ms, bodies {:.1} ms, index {:.1} ms",
                t.split_parse.as_secs_f64() * 1000.0,
                t.register.as_secs_f64() * 1000.0,
                t.ifaces.as_secs_f64() * 1000.0,
                t.bodies.as_secs_f64() * 1000.0,
                t.index.as_secs_f64() * 1000.0
            );
        }
    }
    Ok(if diags.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn cmd_gen(raw: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(raw, &["defs", "out", "seed"])?;
    let defs = args.num("defs", 10_000)?;
    let seed = args.num("seed", 1)? as u64;
    let out = args.value("out").ok_or("gen needs --out DIR")?;
    std::fs::create_dir_all(out).map_err(|e| format!("cannot create `{out}`: {e}"))?;
    let files = rift::synth::generate(defs, seed);
    for (name, text) in &files {
        let p = Path::new(out).join(name);
        std::fs::write(&p, text).map_err(|e| format!("cannot write `{}`: {e}", p.display()))?;
    }
    println!("wrote {} files to {out}", files.len());
    Ok(ExitCode::SUCCESS)
}

fn cmd_bench(raw: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(raw, &["defs", "edits", "threads"])?;
    let report = rift::bench::run(
        args.num("defs", 100_000)?,
        args.num("edits", 200)?,
        args.num("threads", default_threads())?,
    );
    print!("{}", report.text);
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let rest = raw.get(1..).unwrap_or(&[]);
    let result = match raw.first().map(String::as_str) {
        Some("check") => cmd_check(rest),
        Some("run") => cmd_run(rest),
        Some("gen") => cmd_gen(rest),
        Some("bench") => cmd_bench(rest),
        Some("guide") => {
            print!("{}", rift::GUIDE);
            Ok(ExitCode::SUCCESS)
        }
        Some("version" | "--version") => {
            println!("rift {}", rift::VERSION);
            Ok(ExitCode::SUCCESS)
        }
        Some("help" | "--help" | "-h") | None => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        Some(other) => Err(format!("unknown command `{other}`\n\n{USAGE}")),
    };
    result.unwrap_or_else(|e| {
        eprintln!("rift: {e}");
        ExitCode::from(2)
    })
}
