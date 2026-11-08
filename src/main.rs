use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use rift::json;
use rift::par::default_threads;
use rift::store::{Located, PRELUDE_PATH, Workspace};

const USAGE: &str = "\
Usage: rift <command> [options]

Commands:
  check [PATH...]     Check .rift files (default: the current directory)
      --json          Print diagnostics as JSON
      --timing        Print phase timings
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

fn cmd_check(raw: &[String]) -> Result<ExitCode, String> {
    let args = Args::parse(raw, &["threads"])?;
    let threads = args.num("threads", default_threads())?;
    let roots = if args.positional.is_empty() {
        vec![".".to_string()]
    } else {
        args.positional.clone()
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
    let start = Instant::now();
    let (ws, t) = Workspace::build(inputs, threads);
    let elapsed = start.elapsed();
    let diags: Vec<Located> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| d.at.file != PRELUDE_PATH)
        .collect();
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
            paths.len(),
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
