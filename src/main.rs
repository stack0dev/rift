mod batch;
#[cfg(unix)]
mod run_cache;

use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use rift::host::{Host, LiveHost, ReplayHost, Returned, Trace, read_trace, write_trace};
use rift::json;
use rift::law_lock::LawLock;
use rift::par::default_threads;
use rift::store::{FileKind, Located, Workspace};
use rift::vm::{self, ErrorPath, Limits, Native, Trap};

/// Small blocks come from pages that Rift keeps (`rift::pool`).
#[global_allocator]
static ALLOCATOR: rift::pool::Pool = rift::pool::Pool;

/// Writes a line to standard output, or returns from the enclosing function with an
/// error when standard output is closed.
macro_rules! say {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        writeln!(std::io::stdout(), $($arg)*).map_err(output_error)?;
    }};
}

/// `say!` without the newline.
macro_rules! say_raw {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        write!(std::io::stdout(), $($arg)*).map_err(output_error)?;
    }};
}

fn print_text(text: &str) -> Result<ExitCode, String> {
    say_raw!("{text}");
    Ok(ExitCode::SUCCESS)
}

fn output_error(e: std::io::Error) -> String {
    format!("cannot write output: {e}")
}

/// Writes a line to standard error. When standard error is closed there is nowhere left
/// to report to, so a failed write is ignored; the exit status still shows the failure.
macro_rules! report {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

/// `report!` without the newline.
macro_rules! report_raw {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = write!(std::io::stderr(), $($arg)*);
    }};
}

const USAGE: &str = "\
Usage: rift <command> [options]

Commands:
  new DIR             Scaffold a new Rift project in an empty or new directory
      --template T    Starter template: basic (default), web, fullstack, worker, or ui
      --name PKG      Package name for rift.json (default: DIR name)
      --json          Print scaffold result as JSON
  check [PATH...]     Check .rift files (default: the current directory)
      --json          Print diagnostics as JSON
      --timing        Print phase timings
      --deny-open     Report each site that is not proved as STP001
      --policy        Enforce active gates from .rift/policy.json (fails closed)
  challenge [PATH...] --fn MODULE.FUNCTION
                      Try changes in memory and show missed differences in behavior
      --unique        Check if the contract permits two results for one input
      --limit N       Limit changes or alternative answers per input (default 32)
      --json          Print the trials and observed differences as JSON
  verify [PATH...]    Run complete verification gate (check, proofs, policy, fmt, deps, traces)
      --json          Print unified verification verdict and next_actions as JSON
      --strict        Enforce all proof gates (no failed/unproved laws, no open stops)
      --check-fmt     Also fail if any .rift file differs from `rift fmt`
      --audit-deps    Verify rift.json/rift.lock hashes & authorities (auto when manifest exists)
      --behavior      Also replay recorded runs in .rift/traces and fail on regressions
      --include-stale With --behavior, also replay traces recorded on older code
      --limit N       Limit diagnostics included in JSON output (default: 50)
  stops [PATH...]     Print each place where a run-time error can start, and
                      whether it is proved that the error cannot happen
      --fn NAME       Only the sites of this function (NAME or MODULE.NAME)
      --kind KIND     Only the sites of this kind: overflow, zero_division,
                      shift, index, range, separator, requires, ensures,
                      argument
      --open          Only the sites that are not proved
      --prelude       The sites of the prelude's own code too
      --format F      text (the default) or json
  run [PATH...] [-- ARG...]
                      Check and run a module or standalone statements.
                      Use - to read the source from stdin.
                      `program_args()` returns the ARGs.
  -e, --eval CODE     Run inline Rift source. Also works with check, stops and trace.
      --script FILE   Run FILE and pass all remaining arguments to the program.
      --cached-aot    Reuse a native C build between launches (Unix only).
      --batch         Read JSON requests from stdin. Reuse unchanged code.
                      Each line can supply args, stdin, record or replay.
      --entry M.F     Run function F in module M instead of `main`
      --record FILE   Write every effect to a trace file
      --replay FILE   Replay a trace: effects return recorded results
      --max-steps N   Stop after N loop passes and calls
      --tasks N       Run tasks on up to N threads (the default is the number
                      of cores; a replay uses 1 unless --tasks is given)
      --native MODE   Pick the code that runs the program: typed (the
                      default; every function as machine code), tir
                      (every function in the typed interpreter), or off
                      (the bytecode interpreter)
      --audit-proofs  Keep every check, and report a check that fails at a
                      site that is proved not to stop
      --fs-root DIR   Confine `fs`, TLS PEM, Unix socket, and `process_run_in` paths to DIR
      --net-allow R   Allow outbound `net`/`tls`/`udp` only to rule R (host, *.domain, IP,
                      or CIDR, optional :port; repeatable or comma-separated)
      --net-deny-private
                      Block outbound connections/sends to private, loopback, link-local,
                      or cloud metadata IPs after DNS resolution
      --deny-listen   Block `net_listen`, `udp_bind`, and `unix_listen`
      --env-allow V   Allow `env_get` only for variable(s) V (repeatable or comma-separated)
      --deny-effect E Deny effect category E (`io`, `net`, `fs`, `clock`, `random`, `env`,
                      `process`, `ffi`; repeatable or comma-separated)
      --allow-effect E
                      Allow `process` or `ffi` together with a limit on files, network,
                      or environment. The limit does not hold for them.
      --timeout-ms N  Stop the run after N milliseconds wall-clock time
      --sandbox-json F Load runtime sandbox configuration from JSON file F
      --json          Print a run-time error as JSON on stderr
  build [PATH...] --out FILE
                      Check and build a standalone native executable.
      -o, --out FILE  Output binary path (required unless --emit-c is given)
      --entry M.F     Entry function (default: the only `main`). With `--wasm`, a module name
                      exports the functions of that module and no others
      --deny-open     Refuse to build if any open stop site remains
      --aot-c         Compile reachable TIR to standalone C99 via `cc -O3`
      --static        Request static linking for an AOT C executable (`cc -static`)
      --emit-c FILE   Write generated C99 source to FILE
      --freestanding  Emit/compile zero-libc, zero-heap freestanding C11 from `profile system` modules
      --wasm          Compile reachable TIR directly to a standalone `.wasm` binary (no external toolchain)
      --js            With `--wasm`, also emit typed ESM (`.mjs`) and TypeScript (`.d.ts`) bindings
  ts-types DIR [-o FILE] [--json]
                      Write TypeScript declarations to stdout or FILE.
      --json          Use HTTP/JSON wire types.
  trace [PATH...] --replay FILE
                      Replay a trace and print what each task did, one event
                      per line: effects, channel operations with their values,
                      spawns, waits, the end of each task, and the error that
                      ended the run
      --entry M.F     The function the trace was recorded for
      --tasks N       Replay on up to N threads (default 1)
      --native MODE   As for run
      --task ID       Only the events of this task (repeat for more; the
                      entry's id is empty)
      --fn NAME       Only the tasks spawned with this function
      --channel ID    Only the operations on this channel
      --effect NAME   Only the calls of this effect
      --from SEQ      Only the events from this number
      --to SEQ        Only the events up to this number
      --grep TEXT     Only the events whose printed line holds TEXT
      --around SEQ    Only the events near event SEQ of the tasks in it
      --context N     How many events before and after --around (default 5)
      --message C:N   Only the send and the receive of message N of channel C
      --summary       Per task and per channel, counts instead of events
      --limit N       Print at most N events
      --value-bytes N Cut each value to N bytes (default 200)
      --format F      json (the default when stdout is not a terminal) or text
  lsp [DIR]           Serve editor requests over LSP on stdin and stdout
  mcp [DIR]           Serve the agent tools over MCP on stdin and stdout
                      (starts the project's daemon if needed)
      --compact       Send the ~1.2k-token mini guide and compact tool schemas
                      (for local/small-context models; full sections via rift_guide)
  daemon [DIR]        Run the project's daemon in the foreground
      --stop          Stop the running daemon
      --idle-minutes N
                      Stop after N minutes without a client (default 60)
  gen --defs N --out DIR [--seed S]
                      Write a generated program with about N definitions
  bench [--defs N] [--edits K]
                      Measure cold and incremental check latency
  fmt [PATH...]       Format .rift files in place. A path you name is opened as
                      given; links found inside a directory are skipped.
      --check         Change nothing; list files that are not formatted
  fix [DIR]           Apply unambiguous compiler repairs in DIR (default: .)
      --dry-run       Report repairs that would apply without changing files
      --json          Print the result as JSON
  skill [DIR]         Print a version-matched agent SKILL.md for this compiler
      --install       Write it to DIR/.agents/skills/rift/SKILL.md (default: .)
  pkg <subcommand>    Manage content-addressed packages (rift.json / rift.lock)
      init [DIR]      Create rift.json (--name NAME)
      add NAME SOURCE [DIR] [--rev REF] [--key PUB_OR_FILE]
                      Pin a local path, git+URL, or .rift/.tar.gz URL (and transitive deps)
                      into .rift/store/ (~/.rift/store/ cache) and rift.lock
      remove NAME [DIR] [--gc]
                      Remove a dependency from rift.json and rift.lock (with --gc, prune store)
      list [DIR]      List declared and locked packages with hashes and authority (--json)
      sync [DIR]      Verify and populate .rift/store/ from ~/.rift/store/ or source
      audit [DIR]     Print signature-derived authority (effects, extern \"C\")
      upgrade|update [NAME] [DIR]
                      Upgrade dependencies; blocks new authority unless
                      --allow-new-authority is passed (--dry-run and --json supported)
      gc [DIR] [--global]
                      Remove unreferenced entries from .rift/store/ (or corrupt global cache entries)
      keygen [DIR]    Generate an Ed25519 keypair (rift-signing.key / rift-signing.pub)
      sign DIR --key KEY_FILE
                      Sign a package directory with Ed25519 (writes rift.sig)
      verify DIR [--key PUB_OR_FILE]
                      Verify a package directory's Ed25519 signature (rift.sig)
  policy <subcommand> Configure or inspect .rift/policy.json commit gates
      init [DIR]      Write .rift/policy.json (--strict, --lock-laws, --block-failed-laws,
                      --block-unproved-laws, --block-open-stops, --allow-run-process,
                      --allow-run-ffi, --force), and record the laws
      lock [DIR]      Record the laws as they are now in .rift/laws.json
      show [DIR]      Print active .rift/policy.json gates (--json)
  guide               Print the agent guide for this version
      --brief         Print the brief quick-reference guide (~5k tokens)
      --mini          Print the ultra-compact cheat sheet (~1.2k tokens)
      --section NAME  Print matching section(s) from the full guide
  version             Print the version

Common options:
  --threads N         Number of checking threads (default: all cores)
";

struct Args {
    positional: Vec<String>,
    flags: Vec<(String, Option<String>)>,
    /// Everything after a bare `--`, unparsed.
    rest: Vec<String>,
}

/// Why option parsing stopped.
enum ArgError {
    /// The user passed `--help`.
    Help,
    Bad(String),
}

impl Args {
    /// Parses options. Everything after a bare `--` is a path, even if it starts with `--`.
    fn parse(raw: &[String], with_value: &[&str], switches: &[&str]) -> Result<Args, ArgError> {
        let mut args = Args::parse_with_rest(raw, with_value, switches)?;
        let rest = std::mem::take(&mut args.rest);
        args.positional.extend(rest);
        Ok(args)
    }

    /// Like `parse`, but keeps everything after a bare `--` in `rest`.
    /// `with_value` lists the options that take a value, `switches` the ones that do not.
    fn parse_with_rest(
        raw: &[String],
        with_value: &[&str],
        switches: &[&str],
    ) -> Result<Args, ArgError> {
        let mut positional = Vec::new();
        let mut flags = Vec::new();
        let mut it = raw.iter();
        while let Some(a) = it.next() {
            if a == "--" {
                let rest = it.cloned().collect();
                return Ok(Args {
                    positional,
                    flags,
                    rest,
                });
            }
            if let Some(name) = a.strip_prefix("--") {
                if name == "help" {
                    return Err(ArgError::Help);
                } else if with_value.contains(&name) {
                    let v = it
                        .next()
                        .ok_or_else(|| ArgError::Bad(format!("--{name} needs a value")))?;
                    flags.push((name.to_string(), Some(v.clone())));
                    // A shebang passes the file before the script's arguments.
                    if name == "script" {
                        return Ok(Args {
                            positional,
                            flags,
                            rest: it.cloned().collect(),
                        });
                    }
                } else if switches.contains(&name) {
                    flags.push((name.to_string(), None));
                } else {
                    let known = with_value.iter().chain(switches).copied();
                    let mut message = format!("unknown option `--{name}`");
                    if let Some(closest) = rift::check::suggest(name, known) {
                        message.push_str(&format!("; did you mean `--{closest}`?"));
                    }
                    return Err(ArgError::Bad(message));
                }
            } else if a == "-e" && with_value.contains(&"eval") {
                let code = it
                    .next()
                    .ok_or_else(|| ArgError::Bad("-e needs source code".into()))?;
                flags.push(("eval".into(), Some(code.clone())));
            } else if a == "-o" && with_value.contains(&"out") {
                let v = it
                    .next()
                    .ok_or_else(|| ArgError::Bad("-o needs a value".into()))?;
                flags.push(("out".to_string(), Some(v.clone())));
            } else {
                positional.push(a.clone());
            }
        }
        Ok(Args {
            positional,
            flags,
            rest: Vec::new(),
        })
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

/// Parses a command's options. `--help` prints the usage text instead of running.
fn parse_args(
    raw: &[String],
    with_value: &[&str],
    switches: &[&str],
    keep_rest: bool,
) -> Result<Option<Args>, String> {
    let parsed = if keep_rest {
        Args::parse_with_rest(raw, with_value, switches)
    } else {
        Args::parse(raw, with_value, switches)
    };
    match parsed {
        Ok(args) => Ok(Some(args)),
        Err(ArgError::Help) => print_text(USAGE).map(|_| None),
        Err(ArgError::Bad(message)) => Err(message),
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
        let kind = std::fs::symlink_metadata(&p)?.file_type();
        if kind.is_dir() {
            collect_files(&p, out)?;
        } else if kind.is_file() && p.extension().is_some_and(|e| e == "rift") {
            out.push(p);
        }
    }
    Ok(())
}

fn human(d: &Located) -> String {
    let kind = rift::diag::severity(d.code);
    let mut s = format!(
        "{}:{}:{}: {kind}[{}] {}\n",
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

/// A source file read from the command line.
#[derive(Clone, PartialEq)]
struct Input {
    /// The path as the command line spelled it. Diagnostics print this name.
    name: String,
    /// The path below the root it was found under, with `/` separators. For a file
    /// given as a root, the file's name. The program hash uses this name.
    relative: String,
    text: String,
}

/// Reads every `.rift` file under the given paths (default: the current directory).
fn read_sources(positional: &[String]) -> Result<Vec<Input>, String> {
    let roots = if positional.is_empty() {
        vec![".".to_string()]
    } else {
        positional.to_vec()
    };
    let mut paths: Vec<(PathBuf, String)> = Vec::new();
    for r in &roots {
        let root = Path::new(r);
        let mut found = Vec::new();
        collect_files(root, &mut found).map_err(|e| format!("cannot read `{r}`: {e}"))?;
        for p in found {
            let below = if root.is_file() {
                p.file_name().map(PathBuf::from)
            } else {
                p.strip_prefix(root).ok().map(Path::to_path_buf)
            };
            let relative = below
                .ok_or_else(|| format!("`{}` is not under `{r}`", p.display()))?
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            paths.push((p, relative));
        }
    }
    paths.sort();
    let mut inputs = Vec::with_capacity(paths.len());
    for (p, relative) in paths {
        let text = std::fs::read_to_string(&p)
            .map_err(|e| format!("cannot read `{}`: {e}", p.display()))?;
        inputs.push(Input {
            name: p.display().to_string(),
            relative,
            text,
        });
    }
    for r in &roots {
        let root = Path::new(r);
        if root.is_dir() {
            for (name, relative, text) in rift::pkg::load_locked_sources(root)? {
                inputs.push(Input {
                    name,
                    relative,
                    text,
                });
            }
        }
    }
    Ok(inputs)
}

/// Only an explicitly named single file, inline source or stdin can be
/// a script. A directory with one file still follows the project rules.
#[derive(Clone, PartialEq)]
struct RunSources {
    files: Vec<Input>,
    standalone: bool,
}

impl RunSources {
    fn validate(args: &Args) -> Result<(), String> {
        let eval = args.values("eval");
        if eval.len() > 1 {
            return Err("give -e or --eval only once".into());
        }
        let script = args.value("script");
        let source_count =
            eval.len() + usize::from(script.is_some()) + usize::from(!args.positional.is_empty());
        if source_count > 1 {
            return Err("choose one source: -e CODE, --script FILE, or a path".into());
        }
        Ok(())
    }

    fn read(args: &Args) -> Result<Self, String> {
        Self::validate(args)?;
        let virtual_input = |name: &str, text| Self {
            files: vec![Input {
                name: name.into(),
                relative: name.into(),
                text,
            }],
            standalone: true,
        };
        if let Some(code) = args.value("eval") {
            return Ok(virtual_input("<eval>", code.to_string()));
        }
        let paths = if let Some(path) = args.value("script") {
            if Path::new(path).is_dir() {
                return Err("--script needs a file".into());
            }
            &[path.to_string()][..]
        } else {
            &args.positional[..]
        };
        if paths.iter().any(|path| path == "-") {
            if paths.len() != 1 {
                return Err("stdin (-) must be the only source".into());
            }
            let text = std::io::read_to_string(std::io::stdin().lock())
                .map_err(|e| format!("cannot read source from stdin: {e}"))?;
            return Ok(virtual_input("<stdin>", text));
        }
        Ok(Self {
            standalone: matches!(paths, [path] if Path::new(path).is_file()),
            files: read_sources(paths)?,
        })
    }

    fn build(self, threads: usize) -> (Workspace, rift::store::BuildTimings) {
        let mut inputs = self.files.into_iter();
        if self.standalone {
            let file = inputs.next().expect("one source");
            Workspace::build_standalone(file.name, file.text, threads)
        } else {
            Workspace::build(inputs.map(|s| (s.name, s.text)).collect(), threads)
        }
    }
}

/// The workspace of a command that ends the process: it is never dropped, because the
/// system takes the memory back in less time than freeing each part takes.
fn until_exit(ws: Workspace) -> ManuallyDrop<Workspace> {
    ManuallyDrop::new(ws)
}

/// The files as `Workspace::build` takes them.
fn named_texts(inputs: &[Input]) -> Vec<(String, String)> {
    inputs
        .iter()
        .map(|i| (i.name.clone(), i.text.clone()))
        .collect()
}

/// The program hash a project computes for the same files: the relative names and
/// texts of the user files. The built-in prelude is not part of it.
fn program_hash(inputs: &[Input]) -> String {
    rift::store::hash_program(
        inputs
            .iter()
            .map(|i| (i.relative.as_str(), i.text.as_str())),
    )
}

fn user_diagnostics(ws: &Workspace) -> Vec<Located> {
    ws.diagnostics()
        .into_iter()
        .filter(Located::visible_to_user)
        .collect()
}

fn print_trap(ws: &Workspace, trap: &Trap, path: Option<&ErrorPath>, as_json: bool) {
    if as_json {
        let mut out = String::from("{");
        let mut first = true;
        json::key(&mut out, &mut first, "ok");
        out.push_str("false");
        json::field_str(&mut out, &mut first, "error", &trap.message);
        json::key(&mut out, &mut first, "trace");
        out.push_str(&rift::report::trace(ws, trap).to_string());
        if trap.omitted > 0 {
            json::field_num(&mut out, &mut first, "trace_omitted", trap.omitted);
        }
        if !trap.waiting.is_empty() {
            json::key(&mut out, &mut first, "waiting");
            out.push_str(&rift::report::waiting(ws, trap).to_string());
        }
        if let Some(path) = path {
            json::key(&mut out, &mut first, "last_error");
            out.push_str(&rift::report::last_error(ws, path).to_string());
        }
        out.push('}');
        report!("{out}");
    } else {
        report!("rift: run-time error: {}", trap.message);
        for line in rift::report::frame_lines(ws, trap) {
            report!("{line}");
        }
        for line in rift::report::waiting_lines(ws, trap) {
            report!("{line}");
        }
        if let Some(path) = path {
            print_last_error(ws, path);
        }
    }
}

fn print_last_error(ws: &Workspace, path: &ErrorPath) {
    for line in rift::report::last_error_lines(ws, path) {
        report!("{line}");
    }
}

/// Reports a run that ended normally with a nonzero exit status, or with an entry that
/// returned `Err`, as the `--json` object. Without `--json` the program decides what its
/// stderr says.
fn print_exit(ws: &Workspace, status: u8, returned_error: Option<&str>, path: Option<&ErrorPath>) {
    let mut out = String::from("{");
    let mut first = true;
    json::key(&mut out, &mut first, "ok");
    out.push_str("true");
    json::field_num(&mut out, &mut first, "exit_status", status);
    if let Some(text) = returned_error {
        json::field_str(&mut out, &mut first, "returned_error", text);
    }
    if let Some(path) = path {
        json::key(&mut out, &mut first, "last_error");
        out.push_str(&rift::report::last_error(ws, path).to_string());
    }
    out.push('}');
    report!("{out}");
}

fn check_sources(
    sources: RunSources,
    threads: usize,
    args: &Args,
) -> Result<Workspace, Vec<Located>> {
    let mut ws = if sources.standalone && args.value("entry").is_none() {
        let input = sources.files.into_iter().next().expect("one source");
        Workspace::standalone_run(input.name, input.text, threads)
    } else {
        sources.build(threads).0
    };
    if args.has("audit-proofs") {
        ws.audit_proofs();
    }
    let errors: Vec<Located> = ws
        .errors()
        .into_iter()
        .filter(Located::visible_to_user)
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    if errors.is_empty() {
        Ok(ws)
    } else {
        Err(errors)
    }
}

fn run_limits(args: &Args) -> Result<Limits, String> {
    Ok(Limits {
        max_steps: match args.value("max-steps") {
            Some(_) => Some(args.num("max-steps", 0)? as u64),
            None => None,
        },
        native: match args.value("native") {
            Some(name) => Native::parse(name)
                .ok_or_else(|| format!("--native takes off, tir, or typed, not `{name}`"))?,
            None => Native::from_env(),
        },
        // A replay runs on one thread unless `--tasks` says otherwise.
        tasks: match (args.value("replay"), args.value("tasks")) {
            (Some(_), None) => 1,
            _ => match args.num("tasks", default_threads())? {
                0 => return Err("--tasks needs at least 1 thread".into()),
                n => n,
            },
        },
    })
}

fn checked_run(sources: RunSources, threads: usize, args: &Args) -> Result<Workspace, String> {
    check_sources(sources, threads, args).map_err(|errors| {
        for d in &errors {
            report_raw!("{}", human(d));
        }
        format!("{} error(s); fix them before running", errors.len())
    })
}

fn cmd_run(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(
        raw,
        &[
            "eval",
            "script",
            "threads",
            "entry",
            "record",
            "replay",
            "max-steps",
            "native",
            "tasks",
            "fs-root",
            "net-allow",
            "env-allow",
            "deny-effect",
            "allow-effect",
            "timeout-ms",
            "sandbox-json",
        ],
        &[
            "json",
            "audit-proofs",
            "net-deny-private",
            "deny-listen",
            "batch",
            "cached-aot",
        ],
        true,
    )?
    else {
        return Ok(ExitCode::SUCCESS);
    };
    if args.has("cached-aot") {
        #[cfg(unix)]
        return run_cache::run(&args);
        #[cfg(not(unix))]
        return Err("--cached-aot requires Unix".into());
    }
    let mut sandbox = match args.value("sandbox-json") {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read sandbox config `{path}`: {e}"))?;
            let base = Path::new(path).parent();
            rift::sandbox::Sandbox::parse_json_str(&text, base)?
        }
        None => rift::sandbox::Sandbox::default(),
    };
    if let Some(root) = args.value("fs-root") {
        sandbox.set_fs_root(Path::new(root))?;
    }
    if args.has("net-deny-private") {
        sandbox.net_deny_private = true;
    }
    if args.has("deny-listen") {
        sandbox.deny_listen = true;
    }
    for raw_rule in args.values("net-allow") {
        let rules = sandbox.net_allow.get_or_insert_with(Vec::new);
        for part in raw_rule.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                rules.push(rift::sandbox::NetRule::parse(trimmed)?);
            }
        }
    }
    for raw_env in args.values("env-allow") {
        let vars = sandbox.env_allow.get_or_insert_with(Vec::new);
        for part in raw_env.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                vars.push(trimmed.to_string());
            }
        }
    }
    for raw_eff in args.values("deny-effect") {
        for part in raw_eff.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                sandbox.deny_effect_name(trimmed)?;
            }
        }
    }
    for raw_eff in args.values("allow-effect") {
        for part in raw_eff.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                sandbox.allow_effect_name(trimmed)?;
            }
        }
    }
    if let Some(ms) = args.opt_num("timeout-ms")? {
        if ms == 0 {
            return Err("--timeout-ms must be at least 1".into());
        }
        sandbox.timeout_ms = Some(ms);
    }
    let threads = args.num("threads", default_threads())?;
    if args.has("batch") {
        return batch::run(&args, threads, sandbox, run_limits(&args)?);
    }
    let sources = RunSources::read(&args)?;
    // Only traces need a program hash. A run can transfer the source
    // buffers to the checker because no other stage reads them.
    let hash = if args.value("record").is_some() || args.value("replay").is_some() {
        program_hash(&sources.files)
    } else {
        String::new()
    };
    let mut ws = until_exit(checked_run(sources, threads, &args)?);
    let entry = vm::find_entry(&ws, args.value("entry"))?;
    ws.process_ends_with(entry);
    let limits = run_limits(&args)?;
    let stdout = std::io::BufWriter::new(std::io::stdout());
    // `flushed` is the result of writing the program's buffered output after a trap.
    // A normal end flushes in `Host::finish`.
    let (result, error_path, recorded, flushed) = match args.value("replay") {
        Some(path) => {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("cannot read `{path}`: {e}"))?;
            let trace = read_trace(&text).map_err(|e| format!("`{path}`: {e}"))?;
            if trace.entry != ws.qualified_name(entry) {
                return Err(format!(
                    "`{path}` was recorded for `{}`, not `{}`",
                    trace.entry,
                    ws.qualified_name(entry)
                ));
            }
            if trace.program != hash {
                report!("rift: note: the program changed since `{path}` was recorded");
            }
            let mut host = ReplayHost::new(stdout, trace).with_timeout(sandbox.timeout_ms);
            let (result, error_path) =
                vm::run_with_error_path(&ws, entry, Vec::new(), &mut host, limits);
            let flushed = if result.is_err() {
                host.flush()
            } else {
                Ok(())
            };
            (
                result.map(|value| (host.exit_status(), Returned::of_value(&value))),
                error_path,
                None,
                flushed,
            )
        }
        None => {
            let mut host = LiveHost::new(stdout, args.value("record").is_some())
                .with_args(args.rest.clone())
                .with_sandbox(sandbox);
            let (result, error_path) =
                vm::run_with_error_path(&ws, entry, Vec::new(), &mut host, limits);
            let flushed = if result.is_err() {
                host.flush()
            } else {
                Ok(())
            };
            (
                result.map(|value| (host.exit_status(), Returned::of_value(&value))),
                error_path,
                host.recorded
                    .take()
                    .map(|entries| (entries, host.stop.take())),
                flushed,
            )
        }
    };
    if let (Some(path), Some((entries, stop))) = (args.value("record"), recorded) {
        let trace = Trace {
            stopped: rift::report::stopped(&ws, result.as_ref().err(), stop, &entries),
            entry: ws.qualified_name(entry),
            program: hash,
            entries,
            returned: result.as_ref().ok().map(|(_, returned)| returned.clone()),
            waiting: result.as_ref().is_err_and(|t| !t.waiting.is_empty()),
        };
        std::fs::write(path, write_trace(&trace))
            .map_err(|e| format!("cannot write `{path}`: {e}"))?;
    }
    match result {
        Ok((status, returned)) => {
            // An entry that returns `Err` ends with status 1 unless the program set one.
            let status = match (&returned, status) {
                (Returned::Err(_), 0) => 1,
                _ => status,
            };
            let as_json = args.has("json");
            match returned.error() {
                Some(text) if as_json => print_exit(&ws, status, Some(text), error_path.as_ref()),
                // A person running the program sees its message and nothing more.
                Some(text) => report!("{text}"),
                None if as_json && status != 0 => {
                    if let Some(path) = &error_path {
                        print_exit(&ws, status, None, Some(path));
                    }
                }
                None => {}
            }
            Ok(ExitCode::from(status))
        }
        Err(trap) => {
            print_trap(&ws, &trap, error_path.as_ref(), args.has("json"));
            if let Err(e) = flushed {
                report!("rift: {e}");
            }
            Ok(ExitCode::FAILURE)
        }
    }
}

impl Args {
    /// Every value given for option `name`, in order.
    fn values(&self, name: &str) -> Vec<&str> {
        (self.flags.iter())
            .filter(|(n, _)| n == name)
            .filter_map(|(_, v)| v.as_deref())
            .collect()
    }

    fn opt_num(&self, name: &str) -> Result<Option<u64>, String> {
        match self.value(name) {
            Some(_) => Ok(Some(self.num(name, 0)? as u64)),
            None => Ok(None),
        }
    }
}

/// The filters of `rift trace`.
fn trace_query(args: &Args) -> Result<rift::observe::Query, String> {
    use rift::channel::ChannelId;
    use rift::tasks::TaskId;
    let tasks = (args.values("task").into_iter())
        .map(|t| {
            TaskId::parse(t)
                .ok_or_else(|| format!("--task takes a task id such as `2.1`, not `{t}`"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let channel = match args.value("channel") {
        Some(c) => Some(
            ChannelId::parse(c)
                .ok_or_else(|| format!("--channel takes a channel id such as `#2`, not `{c}`"))?,
        ),
        None => None,
    };
    let message = match args.value("message") {
        Some(m) => Some(
            rift::observe::parse_message(m)
                .ok_or_else(|| format!("--message takes CHANNEL:N, such as `#2:5`, not `{m}`"))?,
        ),
        None => None,
    };
    Ok(rift::observe::Query {
        tasks,
        func: args.value("fn").map(str::to_string),
        channel,
        effect: args.value("effect").map(str::to_string),
        from: args.opt_num("from")?,
        to: args.opt_num("to")?,
        grep: args.value("grep").map(str::to_string),
        around: args.opt_num("around")?,
        context: args.num("context", rift::observe::CONTEXT)?,
        message,
        summary: args.has("summary"),
        limit: args.opt_num("limit")?.map(|n| n as usize),
    })
}

fn cmd_trace(raw: &[String]) -> Result<ExitCode, String> {
    use rift::observe::Format;
    use std::io::IsTerminal as _;
    let Some(args) = parse_args(
        raw,
        &[
            "eval",
            "threads",
            "entry",
            "replay",
            "max-steps",
            "native",
            "tasks",
            "task",
            "fn",
            "channel",
            "effect",
            "from",
            "to",
            "grep",
            "around",
            "context",
            "message",
            "limit",
            "value-bytes",
            "format",
        ],
        &["summary"],
        false,
    )?
    else {
        return Ok(ExitCode::SUCCESS);
    };
    let path = args.value("replay").ok_or("trace needs --replay FILE")?;
    let query = trace_query(&args)?;
    let format = match args.value("format") {
        Some("json") => Format::Json,
        Some("text") => Format::Text,
        Some(other) => return Err(format!("--format takes json or text, not `{other}`")),
        None if std::io::stdout().is_terminal() => Format::Text,
        None => Format::Json,
    };
    let value_bytes = args.num("value-bytes", rift::observe::VALUE_BYTES)?;
    if value_bytes == 0 {
        return Err("--value-bytes needs at least 1".into());
    }
    let threads = args.num("threads", default_threads())?;
    let sources = RunSources::read(&args)?;
    let hash = program_hash(&sources.files);
    let (ws, _) = sources.build(threads);
    let errors: Vec<Located> = user_diagnostics(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    if !errors.is_empty() {
        for d in &errors {
            report_raw!("{}", human(d));
        }
        return Err(format!(
            "{} error(s); fix them before replaying",
            errors.len()
        ));
    }
    let entry = vm::find_entry(&ws, args.value("entry"))?;
    let limits = Limits {
        max_steps: args.opt_num("max-steps")?,
        native: match args.value("native") {
            Some(name) => Native::parse(name)
                .ok_or_else(|| format!("--native takes off, tir, or typed, not `{name}`"))?,
            None => Native::from_env(),
        },
        tasks: match args.num("tasks", 1)? {
            0 => return Err("--tasks needs at least 1 thread".into()),
            n => n,
        },
    };
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read `{path}`: {e}"))?;
    let trace = read_trace(&text).map_err(|e| format!("`{path}`: {e}"))?;
    drop(text);
    if trace.entry != ws.qualified_name(entry) {
        return Err(format!(
            "`{path}` was recorded for `{}`, not `{}`",
            trace.entry,
            ws.qualified_name(entry)
        ));
    }
    if trace.program != hash {
        report!("rift: note: the program changed since `{path}` was recorded");
    }
    let listing = rift::observe::replay(&ws, entry, trace, limits, value_bytes);
    if let Some(seq) = query.around
        && (seq == 0 || seq > listing.items.len() as u64)
    {
        return Err(format!(
            "--around {seq}: the run has events 1 to {}",
            listing.items.len()
        ));
    }
    let mut out = std::io::BufWriter::new(std::io::stdout());
    for line in rift::observe::lines(&listing, &query, format) {
        use std::io::Write as _;
        writeln!(out, "{line}").map_err(output_error)?;
    }
    std::io::Write::flush(&mut out).map_err(output_error)?;
    Ok(ExitCode::SUCCESS)
}

/// Returns `true` when `rift_dir` is a cache-only `.rift/` directory (containing only
/// `store`, such as `~/.rift/store`), so ancestor discovery never mistakes a shared
/// package cache for a project root regardless of `HOME` or `RIFT_STORE_DIR`.
fn is_store_only_rift_dir(rift_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(rift_dir) else {
        return false;
    };
    let mut saw_store = false;
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        if entry.file_name() == "store" {
            saw_store = true;
        } else {
            return false;
        }
    }
    saw_store
}

fn policy_root_for(positional: &[String]) -> PathBuf {
    let start = if let Some(first) = positional.first() {
        let p = Path::new(first);
        if p.is_dir() {
            p.to_path_buf()
        } else if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            parent.to_path_buf()
        } else {
            PathBuf::from(".")
        }
    } else {
        PathBuf::from(".")
    };
    let canon = start.canonicalize().unwrap_or_else(|_| start.clone());
    // Walk up ancestors to the nearest enclosing Rift project boundary (`rift.json`,
    // `rift.lock`, or a non-cache-only `.rift` directory), stopping at the first boundary
    // so an inner project without a policy never inherits an outer one.
    let mut cur: Option<&Path> = Some(canon.as_path());
    while let Some(dir) = cur {
        if dir.join(rift::pkg::MANIFEST_FILE).is_file() || dir.join(rift::pkg::LOCK_FILE).is_file()
        {
            return dir.to_path_buf();
        }
        let rift_dir = dir.join(".rift");
        if rift_dir.join("policy.json").exists() {
            return dir.to_path_buf();
        }
        if rift_dir.is_dir() && !is_store_only_rift_dir(&rift_dir) {
            return dir.to_path_buf();
        }
        cur = dir.parent();
    }
    start
}

/// The laws of the project at `dir`, for its record. A project with errors has none: a law
/// that does not parse would be left out.
fn laws_of(dir: &Path) -> Result<LawLock, String> {
    let mut found = Vec::new();
    collect_files(dir, &mut found).map_err(|e| format!("cannot read `{}`: {e}", dir.display()))?;
    if found.is_empty() {
        return Ok(LawLock::default());
    }
    let inputs = named_texts(&read_sources(&[dir.display().to_string()])?);
    let (ws, _) = Workspace::build(inputs, default_threads());
    let errors = user_diagnostics(&ws)
        .iter()
        .filter(|d| rift::diag::is_error(d.code))
        .count();
    if errors > 0 {
        return Err(format!(
            "`{}` has {errors} error(s); fix them before its laws are recorded",
            dir.display()
        ));
    }
    Ok(LawLock::of(&ws))
}

/// How the laws of the project at `root` differ from its record. `ws` is built from
/// `positional`, which can be a part of the project; the record is about all of it.
fn locked_law_violation(root: &Path, positional: &[String], ws: &Workspace) -> Option<String> {
    let lock = match LawLock::load(root) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Some(rift::law_lock::NO_RECORD.into()),
        Err(e) => return Some(e),
    };
    let checked = positional.first().map_or(".", String::as_str);
    let whole = positional.len() <= 1
        && matches!((Path::new(checked).canonicalize(), root.canonicalize()), (Ok(a), Ok(b)) if a == b);
    if whole {
        return lock.violation(ws);
    }
    match read_sources(&[root.display().to_string()]) {
        Ok(sources) => {
            let (all, _) = Workspace::build(named_texts(&sources), default_threads());
            lock.violation(&all)
        }
        Err(e) => Some(e),
    }
}

fn single_policy_root(cmd: &str, positional: &[String]) -> Result<PathBuf, String> {
    let root = policy_root_for(positional);
    if positional.len() > 1 {
        let canonical_first = root.canonicalize().unwrap_or_else(|_| root.clone());
        for p in &positional[1..] {
            let other = policy_root_for(std::slice::from_ref(p));
            let canonical_other = other.canonicalize().unwrap_or_else(|_| other.clone());
            if canonical_other != canonical_first {
                return Err(format!(
                    "`{cmd}` paths span multiple project roots (`{}` and `{}`); run `rift {cmd}` separately per project",
                    root.display(),
                    other.display()
                ));
            }
        }
    }
    Ok(root)
}

fn cmd_ts_types(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["out"], &["json"], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let [dir] = args.positional.as_slice() else {
        return Err("ts-types needs one project directory".into());
    };
    if !Path::new(dir).is_dir() {
        return Err(format!("expected a project directory at `{dir}`"));
    }
    let inputs = named_texts(&read_sources(&args.positional)?);
    let (ws, _) = Workspace::build(inputs, default_threads());
    let errors: Vec<_> = user_diagnostics(&ws)
        .into_iter()
        .filter(|d| rift::diag::is_error(d.code))
        .collect();
    if !errors.is_empty() {
        for d in errors {
            report_raw!("{}", human(&d));
        }
        return Ok(ExitCode::FAILURE);
    }
    let text = rift::ts_types::generate(&ws, args.has("json"));
    if let Some(path) = args.value("out") {
        std::fs::write(path, text).map_err(|e| format!("cannot write `{path}`: {e}"))?;
        Ok(ExitCode::SUCCESS)
    } else {
        print_text(&text)
    }
}

fn cmd_check(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(
        raw,
        &["eval", "threads"],
        &["json", "timing", "deny-open", "policy"],
        false,
    )?
    else {
        return Ok(ExitCode::SUCCESS);
    };
    let use_policy = args.has("policy");
    if use_policy && (args.has("eval") || args.positional.iter().any(|p| p == "-")) {
        return Err("check --policy needs project files".into());
    }
    let active_policy = if use_policy {
        let root = single_policy_root("check --policy", &args.positional)?;
        let (pol, present) = rift::project::Policy::load(&root)?;
        if !present {
            return Err(format!(
                "`{}` has no .rift/policy.json to check; the owner runs `rift policy init`",
                root.display()
            ));
        }
        Some((pol, root))
    } else {
        None
    };
    let threads = args.num("threads", default_threads())?;
    let sources = RunSources::read(&args)?;
    let file_count = sources.files.len();
    let start = Instant::now();
    let (ws, t) = sources.build(threads);
    let mut ws = until_exit(ws);
    ws.deny_open = args.has("deny-open")
        || active_policy
            .as_ref()
            .is_some_and(|(pol, _)| pol.block_open_stops);
    ws.stops_of_prelude = false;
    let before_tests = Instant::now();
    ws.prove_and_test();
    let tests_time = before_tests.elapsed();
    let elapsed = start.elapsed();
    let diags = user_diagnostics(&ws);
    let errors = diags
        .iter()
        .filter(|d| rift::diag::is_error(d.code))
        .count();
    let lints = diags.iter().filter(|d| rift::diag::is_lint(d.code)).count();
    let (examples_run, examples_failed) = ws.example_counts();
    let (laws_run, laws_failed) = ws.law_counts();
    let stop_diags = diags.iter().filter(|d| rift::diag::is_stop(d.code)).count();
    let stops = rift::stops::report::counts(&ws);
    let law_verdicts = rift::stops::law::rows(&ws);
    let mut policy_violations: Vec<String> = Vec::new();
    if let Some((pol, root)) = active_policy {
        if pol.lock_laws {
            policy_violations.extend(locked_law_violation(&root, &args.positional, &ws));
        }
        if pol.block_failed_laws && laws_failed > 0 {
            policy_violations.push(format!("{laws_failed} law(s) failed (`block_failed_laws`)"));
        }
        if pol.block_unproved_laws {
            let undecided = rift::stops::law::undecided(&ws);
            if let Some(first) = undecided.first() {
                policy_violations.push(format!(
                    "{} law(s) could not be proved due to errors (first: `{first}`) (`block_unproved_laws`)",
                    undecided.len()
                ));
            }
            let unproved: Vec<_> = law_verdicts
                .iter()
                .filter(|r| r.verdict != rift::stops::law::LawVerdict::Proved)
                .collect();
            if let Some(first) = unproved.first() {
                let why = match &first.verdict {
                    rift::stops::law::LawVerdict::Tried(s) => s.as_str(),
                    rift::stops::law::LawVerdict::Fails => "law fails",
                    rift::stops::law::LawVerdict::Proved => unreachable!(),
                };
                policy_violations.push(format!(
                    "{} law(s) are not proved (first: `{}`: {why}) (`block_unproved_laws`)",
                    unproved.len(),
                    first.law
                ));
            }
        }
        if pol.block_open_stops {
            if errors > 0 {
                policy_violations.push(format!(
                    "cannot verify stop proofs while the project has {errors} error(s) (`block_open_stops`)"
                ));
            } else if stops.open > 0 || stops.fails > 0 {
                policy_violations.push(format!(
                    "{} stop site(s) are not proved (`block_open_stops`)",
                    stops.open + stops.fails
                ));
            }
        }
    }
    let ok = errors == 0
        && examples_failed == 0
        && laws_failed == 0
        && stop_diags == 0
        && policy_violations.is_empty();
    let defs = ws.definition_count();
    if args.has("json") {
        let mut out = String::from("{");
        let mut first = true;
        json::field_num(&mut out, &mut first, "version", 1);
        json::key(&mut out, &mut first, "ok");
        out.push_str(if ok { "true" } else { "false" });
        json::field_num(&mut out, &mut first, "errors", errors);
        json::field_num(&mut out, &mut first, "lints", lints);
        for (name, run, failed) in [
            ("examples", examples_run, examples_failed),
            ("laws", laws_run, laws_failed),
        ] {
            json::key(&mut out, &mut first, name);
            out.push('{');
            let mut f = true;
            json::field_num(&mut out, &mut f, "run", run);
            json::field_num(&mut out, &mut f, "failed", failed);
            out.push('}');
        }
        json::key(&mut out, &mut first, "stops");
        out.push('{');
        let mut f = true;
        json::field_num(&mut out, &mut f, "sites", stops.sites);
        json::field_num(&mut out, &mut f, "proved", stops.proved);
        json::field_num(&mut out, &mut f, "open", stops.open);
        json::field_num(&mut out, &mut f, "fail", stops.fails);
        out.push('}');
        json::key(&mut out, &mut first, "law_verdicts");
        out.push_str(&rift::stops::law::json(&law_verdicts).to_string());
        if use_policy {
            json::key(&mut out, &mut first, "policy_violations");
            let arr = json::Json::Array(
                policy_violations
                    .iter()
                    .map(|v| json::Json::Str(v.clone()))
                    .collect(),
            );
            out.push_str(&arr.to_string());
        }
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
            out.push_str(&rift::report::located(d, None).to_string());
        }
        out.push_str("]}");
        say!("{out}");
    } else {
        for d in &diags {
            say_raw!("{}", human(d));
        }
        for v in &policy_violations {
            say!("policy: {v}");
        }
        let mut tests = String::new();
        if examples_run > 0 {
            tests.push_str(&format!(
                ", {examples_failed} of {examples_run} example(s) failed"
            ));
        }
        if laws_run > 0 {
            tests.push_str(&format!(", {laws_failed} of {laws_run} law(s) failed"));
        }
        let laws_proved = (law_verdicts.iter())
            .filter(|r| r.proved_and_passed())
            .count();
        if laws_proved > 0 {
            tests.push_str(&format!(", {laws_proved} law(s) proved for every input"));
        }
        say!(
            "{} error(s), {} lint(s){} in {} definition(s), {} file(s), {:.1} ms",
            errors,
            lints,
            tests,
            defs,
            file_count,
            elapsed.as_secs_f64() * 1000.0
        );
        if args.has("timing") {
            say!(
                "  split+parse {:.1} ms, names {:.1} ms, signatures {:.1} ms, bodies {:.1} ms, index {:.1} ms",
                t.split_parse.as_secs_f64() * 1000.0,
                t.register.as_secs_f64() * 1000.0,
                t.ifaces.as_secs_f64() * 1000.0,
                t.bodies.as_secs_f64() * 1000.0,
                t.index.as_secs_f64() * 1000.0
            );
            say!(
                "  stops and tests {:.1} ms",
                tests_time.as_secs_f64() * 1000.0
            );
        }
        say!("{}", rift::stops::report::summary(&stops));
        say!("{}", rift::stops::report::not_analysed());
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

struct CliTraceSet {
    traces: Vec<(String, String)>,
    stale_replayed: Vec<String>,
    stale_skipped: usize,
    skipped: usize,
}

/// Collects recorded traces from `<root>/.rift/traces` (newest first, read-only,
/// skipping symlinks and capping reads before loading into memory) for
/// `rift verify --behavior`.
fn collect_cli_traces(
    root: &Path,
    program: &str,
    include_stale: bool,
) -> Result<CliTraceSet, String> {
    let empty = || {
        Ok(CliTraceSet {
            traces: Vec::new(),
            stale_replayed: Vec::new(),
            stale_skipped: 0,
            skipped: 0,
        })
    };
    let root_dir = match rift::fsafe::Dir::open(root) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty(),
        Err(e) => return Err(format!("cannot open `{}`: {e}", root.display())),
    };
    let rift_dir = match root_dir.child(".rift", false) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty(),
        Err(e) => {
            return Err(format!(
                "cannot open `.rift` under `{}`: {e}",
                root.display()
            ));
        }
    };
    let safe_dir = match rift_dir.child("traces", false) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty(),
        Err(e) => {
            return Err(format!(
                "cannot open `.rift/traces` under `{}`: {e}",
                root.display()
            ));
        }
    };
    let dir = root.join(".rift").join("traces");
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty(),
        Err(e) => return Err(format!("cannot read `{}`: {e}", dir.display())),
    };
    let mut names: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read `{}`: {e}", dir.display()))?;
        let ft = entry
            .file_type()
            .map_err(|e| format!("cannot inspect `{}`: {e}", entry.path().display()))?;
        if !ft.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".trace") {
            names.push(name);
        }
    }
    names.sort_by(|a, b| b.cmp(a));

    const MAX_TRACES: usize = 20;
    const MAX_FILES: usize = 100;
    const MAX_BYTES: usize = 50 << 20;
    const HEADER_CAP: usize = 64 * 1024;
    let mut traces = Vec::new();
    let mut stale_replayed = Vec::new();
    let mut stale_skipped = 0usize;
    let mut skipped = 0usize;
    let mut bytes = 0usize;
    let mut full = false;
    for (i, name) in names.into_iter().enumerate() {
        if full || i >= MAX_FILES || traces.len() == MAX_TRACES {
            skipped += 1;
            continue;
        }
        let rel = format!(".rift/traces/{name}");
        let header_line = safe_dir
            .read_first_line_capped(&name, HEADER_CAP)
            .map_err(|e| format!("cannot read `{rel}`: {e}"))?;
        let recorded_on =
            json::parse(&header_line)
                .ok()
                .and_then(|header| match header.get("program") {
                    Some(json::Json::Str(h)) => Some(h.clone()),
                    _ => None,
                });
        let stale = recorded_on.is_some_and(|h| h != program);
        if stale && !include_stale {
            stale_skipped += 1;
            continue;
        }
        let remaining = MAX_BYTES.saturating_sub(bytes);
        let text = match safe_dir.read_text_capped(&name, remaining) {
            Ok(Some(t)) => t,
            Ok(None) => {
                full = true;
                skipped += 1;
                continue;
            }
            Err(e) => return Err(format!("cannot read `{rel}`: {e}")),
        };
        bytes += text.len();
        if stale {
            stale_replayed.push(rel.clone());
        }
        traces.push((rel, text));
    }
    Ok(CliTraceSet {
        traces,
        stale_replayed,
        stale_skipped,
        skipped,
    })
}

fn cmd_verify(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(
        raw,
        &["threads", "limit"],
        &[
            "json",
            "strict",
            "check-fmt",
            "audit-deps",
            "behavior",
            "include-stale",
        ],
        false,
    )?
    else {
        return Ok(ExitCode::SUCCESS);
    };
    let strict = args.has("strict");
    let check_fmt = args.has("check-fmt");
    let behavior_req = args.has("behavior");
    let include_stale = args.has("include-stale");
    let limit = args.num("limit", 50)?;
    let threads = args.num("threads", default_threads())?;
    let root = single_policy_root("verify", &args.positional)?;

    let (policy_val, policy_present, policy_err) = match rift::project::Policy::load(&root) {
        Ok((pol, present)) => (pol, present, None),
        Err(e) => (rift::project::Policy::default(), true, Some(e)),
    };

    let has_pkg_files =
        root.join(rift::pkg::MANIFEST_FILE).exists() || root.join(rift::pkg::LOCK_FILE).exists();
    let audit_deps = args.has("audit-deps") || has_pkg_files;
    let dep_report = if audit_deps {
        Some(rift::pkg::audit_readonly(&root))
    } else {
        None
    };
    let dep_issues_count = dep_report.as_ref().map_or(0, |r| r.issues.len());

    let start = Instant::now();
    let sources = match read_sources(&args.positional) {
        Ok(s) => s,
        Err(source_err) => {
            if !args.has("json") {
                if let Some(r) = &dep_report {
                    for issue in &r.issues {
                        say!("deps: {issue}");
                    }
                }
                return Err(source_err);
            }
            let elapsed = start.elapsed();
            let mut next_actions: Vec<String> = Vec::new();
            if dep_issues_count > 0 {
                next_actions.push(format!(
                    "resolve {dep_issues_count} dependency issue(s) (run `rift pkg sync` / `rift pkg audit`)"
                ));
            }
            next_actions.push(format!("resolve source loading error: {source_err}"));
            let deps_obj = match &dep_report {
                Some(r) => json::Json::Object(vec![
                    ("checked".into(), json::Json::Bool(true)),
                    (
                        "manifest_present".into(),
                        json::Json::Bool(r.manifest_present),
                    ),
                    (
                        "lockfile_present".into(),
                        json::Json::Bool(r.lockfile_present),
                    ),
                    ("packages".into(), json::Json::Array(Vec::new())),
                    (
                        "issues".into(),
                        json::Json::Array(r.issues.iter().cloned().map(json::Json::Str).collect()),
                    ),
                ]),
                None => json::Json::Object(vec![
                    ("checked".into(), json::Json::Bool(false)),
                    ("issues".into(), json::Json::Array(Vec::new())),
                ]),
            };
            let payload = json::Json::Object(vec![
                ("version".into(), json::Json::Num("1".into())),
                ("ok".into(), json::Json::Bool(false)),
                ("sources_loaded".into(), json::Json::Bool(false)),
                ("source_error".into(), json::Json::Str(source_err)),
                ("root".into(), json::Json::Str(root.display().to_string())),
                ("deps".into(), deps_obj),
                (
                    "elapsed_ms".into(),
                    json::Json::Num(format!("{:.3}", elapsed.as_secs_f64() * 1000.0)),
                ),
                (
                    "next_actions".into(),
                    json::Json::Array(next_actions.into_iter().map(json::Json::Str).collect()),
                ),
            ]);
            say!("{payload}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let file_count = sources.len();
    let program = program_hash(&sources);
    let inputs = named_texts(&sources);

    let (mut ws, _) = Workspace::build(inputs.clone(), threads);
    ws.deny_open = strict || policy_val.block_open_stops;
    ws.stops_of_prelude = false;
    ws.prove_and_test();
    let elapsed = start.elapsed();

    let diags = user_diagnostics(&ws);
    let errors = diags
        .iter()
        .filter(|d| rift::diag::is_error(d.code))
        .count();
    let lints = diags.iter().filter(|d| rift::diag::is_lint(d.code)).count();
    let stop_diags = diags.iter().filter(|d| rift::diag::is_stop(d.code)).count();
    let fixable_repairs = diags.iter().filter(|d| d.repairs.len() == 1).count();
    let (examples_run, examples_failed) = ws.example_counts();
    let (laws_run, laws_failed) = ws.law_counts();
    let stops = rift::stops::report::counts(&ws);
    let law_verdicts = rift::stops::law::rows(&ws);
    let undecided_laws = rift::stops::law::undecided(&ws);

    let mut policy_violations = match &policy_err {
        Some(e) => vec![e.clone()],
        None => rift::tools::policy_violations_for(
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
        policy_violations.extend(locked_law_violation(&root, &args.positional, &ws));
    }

    let mut unformatted: Vec<String> = Vec::new();
    if check_fmt {
        for inp in &sources {
            if inp.name.starts_with(".rift/") || inp.relative.starts_with(".rift/") {
                continue;
            }
            let formatted = rift::format::format_file_on(&inp.text, 1);
            if formatted != inp.text {
                unformatted.push(inp.name.clone());
            }
        }
        unformatted.sort();
    }

    let mut behavior_fails = 0usize;
    let behavior_json = if behavior_req {
        if errors > 0 {
            json::Json::Object(vec![
                ("runnable".into(), json::Json::Bool(false)),
                ("same".into(), json::Json::Num("0".into())),
                ("different".into(), json::Json::Num("0".into())),
                ("error".into(), json::Json::Num("0".into())),
                ("not_runnable".into(), json::Json::Num("0".into())),
                ("runs".into(), json::Json::Array(Vec::new())),
                ("stale_traces".into(), json::Json::Num("0".into())),
                ("skipped_traces".into(), json::Json::Num("0".into())),
            ])
        } else {
            let CliTraceSet {
                traces,
                stale_replayed,
                stale_skipped,
                skipped,
            } = collect_cli_traces(&root, &program, include_stale)?;
            let mut rep = if traces.is_empty() {
                rift::tools::behavior_report(Vec::new(), false)
            } else {
                rift::tools::behavior(&inputs, &traces, threads, 10_000_000)
            };
            behavior_fails = rift::tools::behavior_failures(&rep);
            if let json::Json::Object(ref mut fields) = rep {
                for (k, v) in fields.iter_mut() {
                    if k == "runs"
                        && let json::Json::Array(runs) = v
                    {
                        for run in runs.iter_mut() {
                            if let json::Json::Object(rf) = run {
                                let is_stale = rf.iter().any(|(rk, rv)| {
                                    rk == "trace"
                                        && matches!(rv, json::Json::Str(t) if stale_replayed.contains(t))
                                });
                                if is_stale {
                                    rf.push(("stale".into(), json::Json::Bool(true)));
                                }
                            }
                        }
                    }
                }
                fields.push((
                    "stale_traces".into(),
                    json::Json::Num(stale_skipped.to_string()),
                ));
                fields.push((
                    "skipped_traces".into(),
                    json::Json::Num(skipped.to_string()),
                ));
            }
            rep
        }
    } else {
        json::Json::Null
    };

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
    if behavior_fails > 0 {
        next_actions.push(format!(
            "investigate {behavior_fails} behavioral trace regression(s) in `behavior.runs`"
        ));
    }

    let ok = errors == 0
        && examples_failed == 0
        && laws_failed == 0
        && stop_diags == 0
        && policy_violations.is_empty()
        && unformatted.is_empty()
        && dep_issues_count == 0
        && behavior_fails == 0;

    let defs = ws.definition_count();
    if args.has("json") {
        let policy_obj = match &policy_err {
            Some(e) => json::Json::Object(vec![
                ("present".into(), json::Json::Bool(true)),
                ("strict".into(), json::Json::Bool(strict)),
                ("error".into(), json::Json::Str(e.clone())),
            ]),
            None => json::Json::Object(vec![
                ("present".into(), json::Json::Bool(policy_present)),
                ("strict".into(), json::Json::Bool(strict)),
                ("lock_laws".into(), json::Json::Bool(policy_val.lock_laws)),
                (
                    "block_failed_laws".into(),
                    json::Json::Bool(policy_val.block_failed_laws || strict),
                ),
                (
                    "block_unproved_laws".into(),
                    json::Json::Bool(policy_val.block_unproved_laws || strict),
                ),
                (
                    "block_open_stops".into(),
                    json::Json::Bool(policy_val.block_open_stops || strict),
                ),
            ]),
        };
        let fmt_obj = json::Json::Object(vec![
            ("checked".into(), json::Json::Bool(check_fmt)),
            (
                "unformatted".into(),
                json::Json::Array(unformatted.iter().cloned().map(json::Json::Str).collect()),
            ),
        ]);
        let deps_obj = match &dep_report {
            Some(r) => json::Json::Object(vec![
                ("checked".into(), json::Json::Bool(true)),
                (
                    "manifest_present".into(),
                    json::Json::Bool(r.manifest_present),
                ),
                (
                    "lockfile_present".into(),
                    json::Json::Bool(r.lockfile_present),
                ),
                (
                    "packages".into(),
                    json::Json::Array(
                        r.packages
                            .iter()
                            .map(|(pkg, auth)| {
                                json::Json::Object(vec![
                                    ("name".into(), json::Json::Str(pkg.name.clone())),
                                    ("hash".into(), json::Json::Str(pkg.hash.clone())),
                                    (
                                        "effects".into(),
                                        json::Json::Array(
                                            auth.effects
                                                .iter()
                                                .cloned()
                                                .map(json::Json::Str)
                                                .collect(),
                                        ),
                                    ),
                                    (
                                        "extern_c".into(),
                                        json::Json::Array(
                                            auth.extern_c
                                                .iter()
                                                .cloned()
                                                .map(json::Json::Str)
                                                .collect(),
                                        ),
                                    ),
                                ])
                            })
                            .collect(),
                    ),
                ),
                (
                    "issues".into(),
                    json::Json::Array(r.issues.iter().cloned().map(json::Json::Str).collect()),
                ),
            ]),
            None => json::Json::Object(vec![
                ("checked".into(), json::Json::Bool(false)),
                ("issues".into(), json::Json::Array(Vec::new())),
            ]),
        };
        let shown_diags: Vec<json::Json> = diags
            .iter()
            .take(limit)
            .map(|d| rift::report::located(d, None))
            .collect();
        let more_diags = diags.len().saturating_sub(shown_diags.len());
        let payload = json::Json::Object(vec![
            ("version".into(), json::Json::Num("1".into())),
            ("ok".into(), json::Json::Bool(ok)),
            ("root".into(), json::Json::Str(root.display().to_string())),
            ("definitions".into(), json::Json::Num(defs.to_string())),
            ("errors".into(), json::Json::Num(errors.to_string())),
            ("lints".into(), json::Json::Num(lints.to_string())),
            (
                "fixable_repairs".into(),
                json::Json::Num(fixable_repairs.to_string()),
            ),
            (
                "examples".into(),
                json::Json::Object(vec![
                    ("run".into(), json::Json::Num(examples_run.to_string())),
                    (
                        "failed".into(),
                        json::Json::Num(examples_failed.to_string()),
                    ),
                ]),
            ),
            (
                "laws".into(),
                json::Json::Object(vec![
                    ("run".into(), json::Json::Num(laws_run.to_string())),
                    ("failed".into(), json::Json::Num(laws_failed.to_string())),
                ]),
            ),
            (
                "stops".into(),
                json::Json::Object(vec![
                    ("sites".into(), json::Json::Num(stops.sites.to_string())),
                    ("proved".into(), json::Json::Num(stops.proved.to_string())),
                    ("open".into(), json::Json::Num(stops.open.to_string())),
                    ("fail".into(), json::Json::Num(stops.fails.to_string())),
                ]),
            ),
            ("law_verdicts".into(), rift::stops::law::json(&law_verdicts)),
            ("policy".into(), policy_obj),
            (
                "policy_violations".into(),
                json::Json::Array(
                    policy_violations
                        .iter()
                        .cloned()
                        .map(json::Json::Str)
                        .collect(),
                ),
            ),
            ("fmt".into(), fmt_obj),
            ("deps".into(), deps_obj),
            ("behavior".into(), behavior_json),
            (
                "elapsed_ms".into(),
                json::Json::Num(format!("{:.3}", elapsed.as_secs_f64() * 1000.0)),
            ),
            ("diagnostics".into(), json::Json::Array(shown_diags)),
            (
                "more_diagnostics".into(),
                json::Json::Num(more_diags.to_string()),
            ),
            (
                "next_actions".into(),
                json::Json::Array(next_actions.iter().cloned().map(json::Json::Str).collect()),
            ),
        ]);
        say!("{payload}");
    } else {
        for d in &diags {
            say_raw!("{}", human(d));
        }
        for v in &policy_violations {
            say!("policy: {v}");
        }
        for f in &unformatted {
            say!("fmt: `{f}` needs formatting");
        }
        if let Some(r) = &dep_report {
            for issue in &r.issues {
                say!("deps: {issue}");
            }
        }
        if behavior_fails > 0 {
            say!("behavior: {behavior_fails} recorded trace(s) regressed");
        }
        let verdict = if ok { "ok" } else { "FAILED" };
        say!(
            "verify {verdict}: {errors} error(s), {lints} lint(s), {examples_failed}/{examples_run} example(s) failed, {laws_failed}/{laws_run} law(s) failed, {}/{} stop(s) proved ({file_count} file(s), {defs} def(s), {:.1} ms)",
            stops.proved,
            stops.sites,
            elapsed.as_secs_f64() * 1000.0
        );
        for action in &next_actions {
            say!("  next: {action}");
        }
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// `rift stops`: the sites of the program, one per line.
fn cmd_stops(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(
        raw,
        &["eval", "threads", "fn", "kind", "format"],
        &["open", "prelude"],
        false,
    )?
    else {
        return Ok(ExitCode::SUCCESS);
    };
    let threads = args.num("threads", default_threads())?;
    let kind = match args.value("kind") {
        Some(k) => Some(rift::stops::Kind::from_name(k).ok_or_else(|| {
            let names: Vec<&str> = rift::stops::Kind::ALL.iter().map(|k| k.name()).collect();
            format!("--kind needs one of {}, found `{k}`", names.join(", "))
        })?),
        None => None,
    };
    let as_json = match args.value("format") {
        None | Some("text") => false,
        Some("json") => true,
        Some(other) => return Err(format!("--format needs json or text, found `{other}`")),
    };
    let mut ws = until_exit(RunSources::read(&args)?.build(threads).0);
    let errors: Vec<Located> = user_diagnostics(&ws)
        .into_iter()
        .filter(|d| rift::diag::is_error(d.code))
        .collect();
    if !errors.is_empty() {
        for d in &errors {
            report!("{}", human(d).trim_end());
        }
        return Err(format!(
            "the program has {} error(s); sites are decided for a program without errors",
            errors.len()
        ));
    }
    ws.stops_of_prelude = args.has("prelude");
    ws.prove_stops();
    let filter = rift::stops::report::Filter {
        function: args.value("fn").map(str::to_string),
        kind,
        open: args.has("open"),
        prelude: args.has("prelude"),
    };
    let rows = rift::stops::report::rows(&ws, &filter);
    if as_json {
        say!("{}", rift::stops::report::json(&rows));
    } else {
        say_raw!("{}", rift::stops::report::text(&rows));
    }
    // A `return` of a law that fails as a site stops no run, and may be reached by
    // none: a law that is false is `LAW001` in `rift check`.
    let fails = rows.iter().any(|r| {
        r.site.verdict == rift::stops::Verdict::Fails && r.site.kind != rift::stops::Kind::Law
    });
    Ok(if fails {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn project_dir(args: &Args) -> &Path {
    Path::new(args.positional.first().map_or(".", String::as_str))
}

fn cmd_lsp(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &[], &[], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let root = project_dir(&args);
    if args.positional.len() > 1 || !root.is_dir() {
        return Err("expected one project directory".into());
    }
    let sources = read_sources(&args.positional)?
        .into_iter()
        .map(|input| {
            let path = Path::new(&input.name);
            let relative = path.strip_prefix(root).unwrap_or(path);
            (
                relative
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/"),
                input.text,
            )
        })
        .collect();
    let clean = rift::lsp::serve_io(
        root,
        sources,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
    .map_err(|e| e.to_string())?;
    Ok(if clean {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn cmd_mcp(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &[], &["compact"], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    rift::mcp::serve_stdio_with_options(project_dir(&args), args.has("compact"))?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_daemon(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["threads", "idle-minutes"], &["stop"], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let dir = project_dir(&args);
    if args.has("stop") {
        let mut client = rift::daemon::Client::connect(dir, false)?;
        client
            .call(
                rift::daemon::SHUTDOWN,
                &json::Json::Object(Vec::new()),
                "cli",
            )
            .map_err(|e| e.message().to_string())??;
        say!("stopped");
        return Ok(ExitCode::SUCCESS);
    }
    let threads = args.num("threads", default_threads())?;
    let minutes = args.num("idle-minutes", 60)? as u64;
    if minutes == 0 {
        return Err("--idle-minutes needs a number from 1".into());
    }
    let idle = std::time::Duration::from_secs(minutes.saturating_mul(60));
    match rift::daemon::serve(dir, threads, idle) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(rift::daemon::ServeError::Another(e)) => {
            report!("rift: {e}");
            Ok(ExitCode::from(rift::daemon::ANOTHER_DAEMON))
        }
        Err(rift::daemon::ServeError::Failed(e)) => Err(e),
    }
}

/// Runs one `rift_run` request from standard input and prints the result as one line.
/// The daemon starts this command, in its own process group; people do not.
fn cmd_run_snapshot() -> Result<ExitCode, String> {
    use std::io::Read as _;
    let mut text = String::new();
    let request = std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| format!("cannot read the request: {e}"))
        .and_then(|_| json::parse(&text));
    // A request of `rift_trace_events` has `events`; one that does not parse as one is
    // reported as a `rift_run` request below.
    if let Ok(Ok(Some(trace))) = request.as_ref().map(rift::tools::TraceRequest::from_json) {
        let limit = trace.run.timeout_ms;
        rift::daemon::stop_group_after(std::time::Duration::from_millis(limit), move || {
            json::Json::Object(vec![
                ("ok".into(), json::Json::Bool(false)),
                (
                    "error".into(),
                    json::Json::Str(format!(
                        "the replay ran longer than {limit} ms and was stopped"
                    )),
                ),
                ("timed_out".into(), json::Json::Bool(true)),
            ])
            .to_string()
        });
        let result = rift::tools::trace_snapshot(&trace, default_threads());
        say!("{result}");
        std::io::Write::flush(&mut std::io::stdout()).map_err(output_error)?;
        return Ok(ExitCode::SUCCESS);
    }
    let request = request.and_then(|j| rift::tools::RunRequest::from_json(&j));
    let req = match request {
        Ok(req) => req,
        Err(e) => {
            let failure = json::Json::Object(vec![
                ("ok".into(), json::Json::Bool(false)),
                ("error".into(), json::Json::Str(format!("bad request: {e}"))),
            ]);
            say!("{failure}");
            return Ok(ExitCode::from(2));
        }
    };
    let limit = req.timeout_ms;
    if req.behavior {
        let finished = rift::tools::SharedRuns::default();
        let so_far = finished.clone();
        rift::daemon::stop_group_after(std::time::Duration::from_millis(limit), move || {
            rift::tools::behavior_report(so_far.snapshot(), true).to_string()
        });
        let result = rift::tools::behavior_with_progress(
            &req.files,
            &req.replays,
            default_threads(),
            req.max_steps,
            &finished,
        );
        say!("{result}");
        std::io::Write::flush(&mut std::io::stdout()).map_err(output_error)?;
        return Ok(ExitCode::SUCCESS);
    }
    let output = rift::tools::SharedOutput::default();
    let so_far = output.clone();
    rift::daemon::stop_group_after(std::time::Duration::from_millis(limit), move || {
        let (text, truncated) = so_far.snapshot();
        json::Json::Object(vec![
            ("ok".into(), json::Json::Bool(false)),
            (
                "error".into(),
                json::Json::Str(format!(
                    "the program ran longer than {limit} ms and was stopped"
                )),
            ),
            ("timed_out".into(), json::Json::Bool(true)),
            ("output".into(), json::Json::Str(text)),
            ("output_truncated".into(), json::Json::Bool(truncated)),
        ])
        .to_string()
    });
    let result = rift::tools::run_snapshot(&req, default_threads(), &output);
    say!("{result}");
    std::io::Write::flush(&mut std::io::stdout()).map_err(output_error)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_gen(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["defs", "out", "seed"], &[], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let defs = args.num("defs", 10_000)?;
    let seed = args.num("seed", 1)? as u64;
    let out = args.value("out").ok_or("gen needs --out DIR")?;
    std::fs::create_dir_all(out).map_err(|e| format!("cannot create `{out}`: {e}"))?;
    let files = rift::synth::generate(defs, seed);
    for (name, text) in &files {
        let p = Path::new(out).join(name);
        std::fs::write(&p, text).map_err(|e| format!("cannot write `{}`: {e}", p.display()))?;
    }
    say!("wrote {} files to {out}", files.len());
    Ok(ExitCode::SUCCESS)
}

fn cmd_bench(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["defs", "edits", "threads"], &[], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let report = rift::bench::run(
        args.num("defs", 100_000)?,
        args.num("edits", 200)?,
        args.num("threads", default_threads())?,
    );
    say_raw!("{}", report.text);
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The files `rift fmt` works on: an open directory for each argument, and each file as
/// (directory, path relative to it, path to show). Links are not followed.
#[allow(clippy::type_complexity)]
fn fmt_files(
    positional: &[String],
) -> Result<(Vec<rift::fsafe::Dir>, Vec<(usize, String, String)>), String> {
    use rift::fsafe::Dir;
    let args = if positional.is_empty() {
        vec![".".to_string()]
    } else {
        positional.to_vec()
    };
    let mut roots = Vec::new();
    let mut files = Vec::new();
    for arg in &args {
        let path = Path::new(arg);
        let meta =
            std::fs::symlink_metadata(path).map_err(|e| format!("cannot read `{arg}`: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "`{arg}` is a symbolic link; Rift does not follow links"
            ));
        }
        if meta.is_dir() {
            let dir = Dir::open(path).map_err(|e| format!("cannot open `{arg}`: {e}"))?;
            let mut rels = Vec::new();
            let mut stack = vec![String::new()];
            while let Some(sub) = stack.pop() {
                let entries = std::fs::read_dir(path.join(&sub))
                    .map_err(|e| format!("cannot read `{arg}/{sub}`: {e}"))?;
                for entry in entries {
                    let entry = entry.map_err(|e| e.to_string())?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || name == "target" {
                        continue;
                    }
                    let kind = entry.file_type().map_err(|e| e.to_string())?;
                    let rel = if sub.is_empty() {
                        name.clone()
                    } else {
                        format!("{sub}/{name}")
                    };
                    if kind.is_dir() {
                        stack.push(rel);
                    } else if kind.is_file() && name.ends_with(".rift") {
                        rels.push(rel);
                    }
                }
            }
            rels.sort();
            let r = roots.len();
            roots.push(dir);
            for rel in rels {
                let shown = path.join(&rel).display().to_string();
                files.push((r, rel, shown));
            }
        } else {
            let parent = match path.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or(format!("`{arg}` is not a file name"))?;
            let dir = Dir::open(parent).map_err(|e| format!("cannot open `{arg}`: {e}"))?;
            roots.push(dir);
            files.push((roots.len() - 1, name.to_string(), arg.clone()));
        }
    }
    Ok((roots, files))
}

fn cmd_fmt(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["threads"], &["check"], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let threads = args.num("threads", default_threads())?;
    let start = Instant::now();
    let (roots, files) = fmt_files(&args.positional)?;
    let mut inputs = Vec::with_capacity(files.len());
    for (root, rel, shown) in &files {
        let text = roots[*root]
            .parent_of(rel, false)
            .and_then(|(dir, name)| dir.read_text(name))
            .map_err(|e| format!("cannot read `{shown}`: {e}"))?;
        inputs.push((shown.clone(), text));
    }
    let read = start.elapsed();
    // Many files: one file per task. One big file: its definitions in parallel.
    let (per_file, per_def) = if inputs.len() >= threads {
        (threads, 1)
    } else {
        (1, threads)
    };
    let formatted = rift::par::par_map(&inputs, per_file, |_, (_, text)| {
        rift::format::format_file_on(text, per_def)
    });
    let format_time = start.elapsed() - read;
    let changed: Vec<(&str, &str)> = inputs
        .iter()
        .zip(&formatted)
        .filter(|((_, before), after)| before != *after)
        .map(|((path, _), after)| (path.as_str(), after.as_str()))
        .collect();
    let lines: usize = inputs.iter().map(|(_, t)| t.lines().count()).sum();
    if args.has("check") {
        for (path, _) in &changed {
            say!("{path}");
        }
    } else {
        for ((root, rel, shown), (before, after)) in files.iter().zip(inputs.iter().zip(&formatted))
        {
            if before.1 == *after {
                continue;
            }
            // Through the directory handle: a link planted on the way or at the temporary
            // name cannot send the write elsewhere.
            let (dir, name) = roots[*root]
                .parent_of(rel, false)
                .map_err(|e| format!("cannot write `{shown}`: {e}"))?;
            let tmp = format!("{name}.fmt-{}", std::process::id());
            let written = dir
                .create_fresh(&tmp)
                .and_then(|mut f| std::io::Write::write_all(&mut f, after.as_bytes()))
                .and_then(|_| dir.rename(&tmp, name));
            if let Err(e) = written {
                let _ = dir.remove(&tmp);
                return Err(format!("cannot write `{shown}`: {e}"));
            }
        }
    }
    report!(
        "{} of {} file(s) {}; {} lines formatted in {:.1} ms",
        changed.len(),
        inputs.len(),
        if args.has("check") {
            "need formatting"
        } else {
            "changed"
        },
        lines,
        format_time.as_secs_f64() * 1000.0
    );
    Ok(if args.has("check") && !changed.is_empty() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_fix(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["threads"], &["dry-run", "json"], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    if args.positional.len() > 1 {
        return Err("fix takes at most one directory".into());
    }
    let dir = args
        .positional
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let threads = args.num("threads", default_threads())?;
    let dry_run = args.has("dry-run");
    let as_json = args.has("json");

    let mut project = rift::project::Project::load(&dir, threads)?;
    let mut applied: Vec<(String, u32, u32, &'static str, String)> = Vec::new();
    let mut rejected: Vec<(String, &'static str, String)> = Vec::new();

    if dry_run {
        for d in project.diagnostics() {
            if d.file_kind == FileKind::User && d.repairs.len() == 1 {
                applied.push((
                    d.at.file.clone(),
                    d.at.line,
                    d.at.col,
                    d.code,
                    d.repairs[0].title.clone(),
                ));
            }
        }
    } else {
        let mut skipped: std::collections::HashSet<(String, Option<String>, &'static str, String)> =
            std::collections::HashSet::new();
        for _ in 0..64 {
            let next = project.diagnostics().into_iter().find(|d| {
                d.file_kind == FileKind::User
                    && d.repairs.len() == 1
                    && !skipped.contains(&(
                        d.at.file.clone(),
                        d.symbol.clone(),
                        d.code,
                        d.repairs[0].title.clone(),
                    ))
            });
            let Some(d) = next else {
                break;
            };
            let title = d.repairs[0].title.clone();
            let key = (d.at.file.clone(), d.symbol.clone(), d.code, title.clone());
            let ops = match project.repair_ops(&d.repairs[0].edits) {
                Ok(ops) => ops,
                Err(reason) => {
                    skipped.insert(key);
                    rejected.push((d.at.file, d.code, reason));
                    continue;
                }
            };
            let opts = rift::project::TxOptions {
                author: "rift-fix".into(),
                ..rift::project::TxOptions::default()
            };
            let tx = project.transact(ops, &opts)?;
            if tx.committed {
                applied.push((d.at.file, d.at.line, d.at.col, d.code, title));
            } else {
                skipped.insert(key);
                rejected.push((
                    d.at.file,
                    d.code,
                    tx.reason.unwrap_or_else(|| "transaction rejected".into()),
                ));
            }
        }
    }

    let remaining_errors = project.errors().len();
    if as_json {
        let fixes = applied
            .iter()
            .map(|(file, line, col, code, title)| {
                json::Json::Object(vec![
                    ("file".into(), json::Json::Str(file.clone())),
                    ("line".into(), json::Json::Num(line.to_string())),
                    ("col".into(), json::Json::Num(col.to_string())),
                    ("code".into(), json::Json::Str((*code).into())),
                    ("title".into(), json::Json::Str(title.clone())),
                ])
            })
            .collect();
        let skipped_json = rejected
            .iter()
            .map(|(file, code, reason)| {
                json::Json::Object(vec![
                    ("file".into(), json::Json::Str(file.clone())),
                    ("code".into(), json::Json::Str((*code).into())),
                    ("reason".into(), json::Json::Str(reason.clone())),
                ])
            })
            .collect();
        let payload = json::Json::Object(vec![
            ("dry_run".into(), json::Json::Bool(dry_run)),
            ("applied".into(), json::Json::Num(applied.len().to_string())),
            ("fixes".into(), json::Json::Array(fixes)),
            ("skipped".into(), json::Json::Array(skipped_json)),
            (
                "remaining_errors".into(),
                json::Json::Num(remaining_errors.to_string()),
            ),
        ]);
        say!("{payload}");
    } else {
        for (file, line, col, code, title) in &applied {
            let verb = if dry_run { "would apply" } else { "applied" };
            say!("{file}:{line}:{col}: {verb} [{code}] {title}");
        }
        for (file, code, reason) in &rejected {
            report!("{file}: skipped [{code}]: {reason}");
        }
        report!(
            "{} repair(s) {}, {} error(s) remaining",
            applied.len(),
            if dry_run { "available" } else { "applied" },
            remaining_errors
        );
    }

    Ok(if remaining_errors > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn skill_markdown() -> String {
    format!(
        "\
---
name: rift
description: Write, check, prove, fix, run, and replay Rift programs using the installed rift {v} CLI and MCP server.
---

# Rift {v} Agent Skill

Always run `rift guide` when you need the complete syntax or prelude reference—the embedded guide always matches this installed compiler (`rift {v}`).

## Core Workflow

1. **Check & prove fast (machine-readable):**
   - `rift check --json [PATH]` — checks types, effects, `example`s, `law`s, and `stops` counts.
   - `rift stops --format json [PATH]` — lists every potential runtime trap (`proved`, `open` with the exact missing condition, or `fails`).
   - `rift fix [DIR]` — applies unambiguous compiler repairs atomically (add `--dry-run` or `--json`).
   - `rift fmt [PATH]` — formats `.rift` files into Rift's canonical layout.
2. **Run, record, and deterministically replay:**
   - `rift run [PATH] -- [ARGS...]` — checks and runs `main`.
   - `rift run --record trace.json [PATH]` — records all effects, tasks, channels, timers, and TCP I/O.
   - `rift trace [PATH] --replay trace.json --format json` — inspects recorded task/channel/effect events.
3. **Prefer MCP for multi-agent or large repos (`rift mcp [DIR]`):**
   - Read revisions with `rift_read` / `rift_context`.
   - Submit atomic symbol edits via `rift_edit` (`dry_run: true`, `behavior: true` to diff against recorded traces).
   - Check `rift_status` for active `.rift/policy.json` commit gates (`lock_laws`, `block_failed_laws`, `block_unproved_laws`, `block_open_stops`).

## High-Signal Language Rules

- Top-level definitions start at column 0 (`type`, `function`, `law`); indent everything inside.
- Generic calls always take explicit type arguments: `list_push<I64>(xs, 1)`, `map_get<Text, I64>(m, \"k\")`.
- Declare all side effects on signatures: `effects {{ io, fs, net, clock, random, env, process }}` (or polymorphic `effects {{ ..f }}`).
- Add `requires`, `ensures`, `example`, and `law` clauses so Rift verifies invariants and proves stop sites statically.
",
        v = rift::VERSION
    )
}

fn cmd_skill(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &[], &["install"], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    if args.positional.len() > 1 {
        return Err("skill takes at most one directory".into());
    }
    let content = skill_markdown();
    if !args.has("install") {
        if !args.positional.is_empty() {
            return Err("pass `--install` to write the skill into a directory".into());
        }
        return print_text(&content);
    }
    let root = args
        .positional
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut cur = root.clone();
    for comp in [".agents", "skills", "rift"] {
        cur.push(comp);
        if let Ok(meta) = std::fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "`{}` is a symbolic link; Rift does not follow them",
                cur.display()
            ));
        }
        std::fs::create_dir_all(&cur)
            .map_err(|e| format!("cannot create `{}`: {e}", cur.display()))?;
    }
    let dest = cur.join("SKILL.md");
    if let Ok(meta) = std::fs::symlink_metadata(&dest)
        && meta.file_type().is_symlink()
    {
        return Err(format!(
            "`{}` is a symbolic link; Rift does not follow them",
            dest.display()
        ));
    }
    std::fs::write(&dest, content)
        .map_err(|e| format!("cannot write `{}`: {e}", dest.display()))?;
    say!("installed {}", dest.display());
    Ok(ExitCode::SUCCESS)
}

fn cmd_pkg(raw: &[String]) -> Result<ExitCode, String> {
    let Some(sub) = raw.first().map(String::as_str) else {
        return Err(
            "`pkg` needs a subcommand: init, add, remove, list, sync, audit, upgrade/update, or gc"
                .into(),
        );
    };
    if sub == "--help" || sub == "-h" || sub == "help" {
        return print_text(USAGE);
    }
    let rest = &raw[1..];
    match sub {
        "init" => {
            let Some(args) = parse_args(rest, &["name"], &[], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = project_dir(&args);
            let m = rift::pkg::init(dir, args.value("name"))?;
            say!(
                "initialized {} (`{}` {})",
                dir.join(rift::pkg::MANIFEST_FILE).display(),
                m.name,
                m.version
            );
            Ok(ExitCode::SUCCESS)
        }
        "add" => {
            let Some(args) = parse_args(rest, &["rev", "key"], &[], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            if args.positional.len() < 2 {
                return Err(
                    "`pkg add` requires `<name> <path|git+url|url> [dir] [--rev REF] [--key PUB]`"
                        .into(),
                );
            }
            let name = &args.positional[0];
            let source_arg = &args.positional[1];
            let dir = Path::new(args.positional.get(2).map_or(".", String::as_str));
            let locked = rift::pkg::add_with_options(
                dir,
                name,
                source_arg,
                args.value("rev"),
                args.value("key"),
            )?;
            let effs = if locked.effects.is_empty() {
                "pure".to_string()
            } else {
                locked.effects.join(", ")
            };
            let rev_note = locked
                .rev
                .as_deref()
                .map(|r| format!(", rev {}", &r[..r.len().min(12)]))
                .unwrap_or_default();
            let sig_note = if locked.signature.is_some() {
                ", signed"
            } else {
                ""
            };
            say!(
                "locked `{}` ({}{rev_note}{sig_note}, {} file(s), authority: {effs})",
                locked.name,
                locked.hash,
                locked.files
            );
            Ok(ExitCode::SUCCESS)
        }
        "remove" | "rm" => {
            let Some(args) = parse_args(rest, &[], &["gc"], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            if args.positional.is_empty() {
                return Err("`pkg remove` requires `<name> [dir] [--gc]`".into());
            }
            let name = &args.positional[0];
            let dir = Path::new(args.positional.get(1).map_or(".", String::as_str));
            let rep = rift::pkg::remove(dir, name, args.has("gc"))?;
            if args.has("gc") {
                say!(
                    "removed `{}` (pruned {} unreferenced store entry(ies))",
                    rep.name,
                    rep.gc_removed.len()
                );
            } else {
                say!("removed `{}`", rep.name);
            }
            Ok(ExitCode::SUCCESS)
        }
        "list" | "ls" => {
            let Some(args) = parse_args(rest, &[], &["json"], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = project_dir(&args);
            let rows = rift::pkg::list(dir)?;
            if args.has("json") {
                let items = rows
                    .into_iter()
                    .map(|p| {
                        let mut fields = vec![
                            ("name".into(), json::Json::Str(p.name)),
                            ("source".into(), json::Json::Str(p.source)),
                        ];
                        if let Some(r) = p.rev {
                            fields.push(("rev".into(), json::Json::Str(r)));
                        }
                        if let Some(h) = p.hash {
                            fields.push(("hash".into(), json::Json::Str(h)));
                        }
                        fields.push(("files".into(), json::Json::Num(p.files.to_string())));
                        fields.push(("direct".into(), json::Json::Bool(p.direct)));
                        if let Some(pk) = p.public_key {
                            fields.push(("public_key".into(), json::Json::Str(pk)));
                        }
                        fields.push(("stored".into(), json::Json::Bool(p.stored)));
                        fields.push((
                            "effects".into(),
                            json::Json::Array(p.effects.into_iter().map(json::Json::Str).collect()),
                        ));
                        fields.push((
                            "extern_c".into(),
                            json::Json::Array(
                                p.extern_c.into_iter().map(json::Json::Str).collect(),
                            ),
                        ));
                        json::Json::Object(fields)
                    })
                    .collect();
                say!(
                    "{}",
                    json::Json::Object(vec![("packages".into(), json::Json::Array(items))])
                );
            } else if rows.is_empty() {
                say!("no packages");
            } else {
                for p in rows {
                    let effs = if p.effects.is_empty() {
                        "pure".to_string()
                    } else {
                        p.effects.join(", ")
                    };
                    let state = match (&p.hash, p.stored) {
                        (Some(h), true) => format!("{h} ({} file(s))", p.files),
                        (Some(h), false) => format!("{h} (missing from store)"),
                        (None, _) => "unlocked".to_string(),
                    };
                    let rev_note = p
                        .rev
                        .as_deref()
                        .map(|r| format!(" @{}", &r[..r.len().min(12)]))
                        .unwrap_or_default();
                    let ext = if p.extern_c.is_empty() {
                        String::new()
                    } else {
                        format!(" | extern \"C\": {}", p.extern_c.join(", "))
                    };
                    let mut tags = String::new();
                    if !p.direct {
                        tags.push_str(" (transitive)");
                    }
                    if p.public_key.is_some() {
                        tags.push_str(" (signed)");
                    }
                    say!(
                        "{}: {}{rev_note} — {state}{tags} [{effs}]{ext}",
                        p.name,
                        p.source
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        "sync" => {
            let Some(args) = parse_args(rest, &[], &[], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = project_dir(&args);
            let lock = rift::pkg::sync(dir)?;
            say!("synced {} package(s)", lock.packages.len());
            Ok(ExitCode::SUCCESS)
        }
        "audit" => {
            let Some(args) = parse_args(rest, &[], &["json"], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = project_dir(&args);
            let rows = rift::pkg::audit(dir)?;
            if args.has("json") {
                let items = rows
                    .into_iter()
                    .map(|(pkg, auth)| {
                        json::Json::Object(vec![
                            ("name".into(), json::Json::Str(pkg.name)),
                            ("hash".into(), json::Json::Str(pkg.hash)),
                            ("files".into(), json::Json::Num(pkg.files.to_string())),
                            (
                                "effects".into(),
                                json::Json::Array(
                                    auth.effects.into_iter().map(json::Json::Str).collect(),
                                ),
                            ),
                            (
                                "extern_c".into(),
                                json::Json::Array(
                                    auth.extern_c.into_iter().map(json::Json::Str).collect(),
                                ),
                            ),
                        ])
                    })
                    .collect();
                say!(
                    "{}",
                    json::Json::Object(vec![("packages".into(), json::Json::Array(items))])
                );
            } else if rows.is_empty() {
                say!("no locked packages");
            } else {
                for (pkg, auth) in rows {
                    let effs = if auth.effects.is_empty() {
                        "pure".to_string()
                    } else {
                        auth.effects.join(", ")
                    };
                    let ext = if auth.extern_c.is_empty() {
                        String::new()
                    } else {
                        format!(" | extern \"C\": {}", auth.extern_c.join(", "))
                    };
                    say!("{} {} [{}]{ext}", pkg.name, pkg.hash, effs);
                    for (fn_name, f_effs, f_ext) in auth.functions {
                        let extra = f_ext
                            .map(|b| format!(" (extern \"C\" {b})"))
                            .unwrap_or_default();
                        say!("  {fn_name}: {}{extra}", f_effs.join(", "));
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        "upgrade" | "update" => {
            let Some(args) = parse_args(
                rest,
                &["dir"],
                &["allow-new-authority", "dry-run", "json"],
                false,
            )?
            else {
                return Ok(ExitCode::SUCCESS);
            };
            let dry_run = args.has("dry-run");
            let (only_name, dir) = match (args.value("dir"), args.positional.as_slice()) {
                (Some(d), []) => (None, Path::new(d)),
                (Some(d), [name, ..]) => (Some(name.as_str()), Path::new(d)),
                (None, []) => (None, Path::new(".")),
                (None, [single]) => {
                    let p = Path::new(single);
                    if p.is_dir() && p.join(rift::pkg::MANIFEST_FILE).exists() {
                        (None, p)
                    } else {
                        (Some(single.as_str()), Path::new("."))
                    }
                }
                (None, [name, d, ..]) => (Some(name.as_str()), Path::new(d)),
            };
            let report = rift::pkg::upgrade_with_options(
                dir,
                only_name,
                args.has("allow-new-authority"),
                dry_run,
            )?;
            let any_blocked = report.entries.iter().any(|e| e.blocked);
            if args.has("json") {
                let items = report
                    .entries
                    .iter()
                    .map(|e| {
                        json::Json::Object(vec![
                            ("name".into(), json::Json::Str(e.name.clone())),
                            ("changed".into(), json::Json::Bool(e.changed)),
                            ("blocked".into(), json::Json::Bool(e.blocked)),
                            ("old_hash".into(), json::Json::Str(e.old_hash.clone())),
                            ("new_hash".into(), json::Json::Str(e.new_hash.clone())),
                            (
                                "added_effects".into(),
                                json::Json::Array(
                                    e.diff
                                        .added_effects
                                        .iter()
                                        .cloned()
                                        .map(json::Json::Str)
                                        .collect(),
                                ),
                            ),
                            (
                                "removed_effects".into(),
                                json::Json::Array(
                                    e.diff
                                        .removed_effects
                                        .iter()
                                        .cloned()
                                        .map(json::Json::Str)
                                        .collect(),
                                ),
                            ),
                            (
                                "added_extern_c".into(),
                                json::Json::Array(
                                    e.diff
                                        .added_extern_c
                                        .iter()
                                        .cloned()
                                        .map(json::Json::Str)
                                        .collect(),
                                ),
                            ),
                            (
                                "removed_extern_c".into(),
                                json::Json::Array(
                                    e.diff
                                        .removed_extern_c
                                        .iter()
                                        .cloned()
                                        .map(json::Json::Str)
                                        .collect(),
                                ),
                            ),
                        ])
                    })
                    .collect();
                say!(
                    "{}",
                    json::Json::Object(vec![
                        ("committed".into(), json::Json::Bool(report.committed)),
                        ("dry_run".into(), json::Json::Bool(dry_run)),
                        ("packages".into(), json::Json::Array(items)),
                    ])
                );
            } else {
                for e in &report.entries {
                    if !e.changed {
                        say!("{}: unchanged ({})", e.name, e.new_hash);
                        continue;
                    }
                    let status = if e.blocked {
                        "BLOCKED"
                    } else if dry_run {
                        "would upgrade"
                    } else {
                        "upgraded"
                    };
                    say!("{}: {status} {} -> {}", e.name, e.old_hash, e.new_hash);
                    if !e.diff.added_effects.is_empty() {
                        say!("  + effects: {}", e.diff.added_effects.join(", "));
                    }
                    if !e.diff.removed_effects.is_empty() {
                        say!("  - effects: {}", e.diff.removed_effects.join(", "));
                    }
                    if !e.diff.added_extern_c.is_empty() {
                        say!("  + extern \"C\": {}", e.diff.added_extern_c.join(", "));
                    }
                    if !e.diff.removed_extern_c.is_empty() {
                        say!("  - extern \"C\": {}", e.diff.removed_extern_c.join(", "));
                    }
                }
                if any_blocked {
                    report!(
                        "rift: upgrade blocked by new package authority; re-run with --allow-new-authority to accept"
                    );
                }
            }
            Ok(if any_blocked {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            })
        }
        "gc" => {
            let Some(args) = parse_args(rest, &[], &["global"], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            if args.has("global") {
                let (kept, removed) = rift::pkg::gc_global()?;
                say!(
                    "global store: kept {kept} entry(ies), removed {} corrupt entry(ies)",
                    removed.len()
                );
            } else {
                let dir = project_dir(&args);
                let removed = rift::pkg::gc(dir)?;
                say!("removed {} unreferenced store entry(ies)", removed.len());
            }
            Ok(ExitCode::SUCCESS)
        }
        "keygen" => {
            let Some(args) = parse_args(rest, &[], &[], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = project_dir(&args);
            let (key_path, pub_path, pk_hex) = rift::pkg::keygen(dir)?;
            say!(
                "wrote {} and {} (public key: {pk_hex})",
                key_path.display(),
                pub_path.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        "sign" => {
            let Some(args) = parse_args(rest, &["key"], &[], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let key_arg = args
                .value("key")
                .ok_or("`pkg sign` requires `--key KEY_FILE`")?;
            let dir = project_dir(&args);
            let sig = rift::pkg::sign_package(dir, Path::new(key_arg))?;
            say!(
                "signed {} ({}, public key {})",
                dir.join(rift::pkg::SIG_FILE).display(),
                sig.hash,
                &sig.public_key[..16]
            );
            Ok(ExitCode::SUCCESS)
        }
        "verify" => {
            let Some(args) = parse_args(rest, &["key"], &[], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = project_dir(&args);
            let sig = rift::pkg::verify_package(dir, args.value("key"))?;
            say!("verified {} (public key {})", sig.hash, sig.public_key);
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "unknown `pkg` subcommand `{other}` (expected init, add, remove, list, sync, audit, upgrade/update, gc, keygen, sign, or verify)"
        )),
    }
}

fn cmd_policy(raw: &[String]) -> Result<ExitCode, String> {
    let Some(sub) = raw.first().map(String::as_str) else {
        return Err("policy needs a subcommand: init, lock, or show".into());
    };
    let rest = &raw[1..];
    match sub {
        "help" | "--help" | "-h" => print_text(USAGE),
        "init" => {
            let Some(args) = parse_args(
                rest,
                &[],
                &[
                    "strict",
                    "lock-laws",
                    "block-failed-laws",
                    "block-unproved-laws",
                    "block-open-stops",
                    "allow-run-process",
                    "allow-run-ffi",
                    "force",
                ],
                false,
            )?
            else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = Path::new(args.positional.first().map(String::as_str).unwrap_or("."));
            let policy_path = dir.join(".rift").join("policy.json");
            if policy_path.exists() && !args.has("force") {
                return Err(format!(
                    "`{}` already exists (pass `--force` to overwrite)",
                    policy_path.display()
                ));
            }
            let explicit = args.has("strict")
                || args.has("lock-laws")
                || args.has("block-failed-laws")
                || args.has("block-unproved-laws")
                || args.has("block-open-stops");
            let strict = args.has("strict");
            let on = |flag: &str, starter: bool| strict || args.has(flag) || (starter && !explicit);
            let policy = rift::project::Policy {
                lock_laws: on("lock-laws", true),
                block_failed_laws: on("block-failed-laws", true),
                block_unproved_laws: on("block-unproved-laws", false),
                block_open_stops: on("block-open-stops", false),
                allow_run_process: args.has("allow-run-process"),
                allow_run_ffi: args.has("allow-run-ffi"),
            };
            let laws = match policy.lock_laws {
                true => Some(laws_of(dir)?),
                false => None,
            };
            let written = policy.save(dir)?;
            say!("wrote {}", written.display());
            if let Some(laws) = laws {
                say!("wrote {}", laws.save(dir)?.display());
            }
            Ok(ExitCode::SUCCESS)
        }
        "lock" => {
            let Some(args) = parse_args(rest, &[], &[], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = Path::new(args.positional.first().map(String::as_str).unwrap_or("."));
            let laws = laws_of(dir)?;
            let written = laws.save(dir)?;
            say!("recorded {} law(s) in {}", laws.len(), written.display());
            Ok(ExitCode::SUCCESS)
        }
        "show" => {
            let Some(args) = parse_args(rest, &[], &["json"], false)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let dir = Path::new(args.positional.first().map(String::as_str).unwrap_or("."));
            let (policy, present) = rift::project::Policy::load(dir)?;
            if args.has("json") {
                let mut out = String::from("{");
                let mut first = true;
                json::key(&mut out, &mut first, "present");
                out.push_str(if present { "true" } else { "false" });
                for (name, on) in policy.settings() {
                    json::key(&mut out, &mut first, name);
                    out.push_str(if on { "true" } else { "false" });
                }
                out.push('}');
                say!("{out}");
            } else {
                if !present {
                    say!("no .rift/policy.json found (all gates off by default)");
                }
                for (name, on) in policy.settings() {
                    say!("{name}: {on}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "unknown `policy` subcommand `{other}` (expected init, lock, or show)"
        )),
    }
}

fn cmd_new(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["template", "name"], &["json"], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    if args.positional.len() != 1 {
        return Err(
            "`new` requires a target directory: `rift new <dir> [--template basic|web|fullstack|worker|ui] [--name <pkg>] [--json]`"
                .into(),
        );
    }
    let dir = Path::new(&args.positional[0]);
    let template = match args.value("template") {
        Some(t) => rift::scaffold::Template::parse(t)?,
        None => rift::scaffold::Template::Basic,
    };
    let report = rift::scaffold::create(dir, template, args.value("name"))?;
    if args.has("json") {
        say!("{}", report.to_json());
    } else {
        say!(
            "created {} project `{}` in {}:",
            report.template.as_str(),
            report.name,
            report.dir.display()
        );
        for file in &report.files {
            say!("  {file}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_guide(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(raw, &["section"], &["brief", "mini"], false)? else {
        return Ok(ExitCode::SUCCESS);
    };
    if !args.positional.is_empty() {
        return Err("guide takes no path arguments".into());
    }
    let brief = args.has("brief");
    let mini = args.has("mini");
    let section = args.value("section");
    let chosen = usize::from(brief) + usize::from(mini) + usize::from(section.is_some());
    if chosen > 1 {
        return Err("`guide`: pass at most one of `--brief`, `--mini`, or `--section`".into());
    }
    if let Some(name) = section {
        let body = rift::guide_section(name)?;
        return print_text(&body);
    }
    print_text(if mini {
        rift::GUIDE_MINI
    } else if brief {
        rift::GUIDE_BRIEF
    } else {
        rift::GUIDE
    })
}

fn cmd_build(raw: &[String]) -> Result<ExitCode, String> {
    let Some(args) = parse_args(
        raw,
        &["threads", "out", "entry", "emit-c"],
        &["deny-open", "aot-c", "static", "freestanding", "wasm", "js"],
        false,
    )?
    else {
        return Ok(ExitCode::SUCCESS);
    };
    let out_path = args.value("out").map(PathBuf::from);
    let emit_c_path = args.value("emit-c").map(PathBuf::from);
    let use_wasm = args.has("wasm");
    let emit_js = args.has("js");
    let freestanding = args.has("freestanding");
    let use_aot_c = args.has("aot-c") || emit_c_path.is_some() || freestanding;
    let static_link = args.has("static");
    if static_link && (!use_aot_c || freestanding || use_wasm || out_path.is_none()) {
        return Err("`build`: `--static` requires an AOT C executable (`--aot-c -o FILE`)".into());
    }
    if emit_js && !use_wasm {
        return Err("`build`: `--js` requires `--wasm`".into());
    }
    if use_wasm && use_aot_c {
        return Err(
            "`build`: `--wasm` cannot be combined with `--aot-c`, `--emit-c`, or `--freestanding`"
                .into(),
        );
    }
    if out_path.is_none() && emit_c_path.is_none() {
        return Err("`build` requires `--out FILE` (or `-o FILE`) or `--emit-c FILE`".into());
    }
    let threads = args.num("threads", default_threads())?;
    let sources = read_sources(&args.positional)?;
    let files = named_texts(&sources);
    let (mut ws, _) = Workspace::build(files.clone(), threads);
    let errors: Vec<Located> = user_diagnostics(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    if !errors.is_empty() {
        for d in &errors {
            report_raw!("{}", human(d));
        }
        return Err(format!(
            "{} error(s); fix them before building",
            errors.len()
        ));
    }
    if args.has("deny-open") {
        ws.set_deny_open(true);
        let filter = rift::stops::report::Filter {
            function: None,
            kind: None,
            open: true,
            prelude: false,
        };
        let open_rows = rift::stops::report::rows(&ws, &filter);
        if !open_rows.is_empty() {
            report_raw!("{}", rift::stops::report::text(&open_rows));
            return Err(format!(
                "{} open stop site(s); refusing to build with --deny-open",
                open_rows.len()
            ));
        }
    }
    if use_wasm {
        ws.prove_stops();
        let mut exports = rift::aot_wasm::Exports::Reachable;
        // A function that JavaScript can call: it has one form, and Rift source.
        let callable = |id: usize| match (&ws.headers[id], &ws.ifaces[id]) {
            (Some(h), Some(rift::check::Iface::Function(sig)))
                if !ws.is_builtin_def(id as rift::check::SymbolId)
                    && sig.tparams.is_empty()
                    && sig.extern_c.is_none() =>
            {
                Some(h.module)
            }
            _ => None,
        };
        let (roots, start_entry, label) = if let Some(req) = args.value("entry")
            && !req.contains('.')
        {
            let module = ws
                .modules
                .get(req)
                .ok_or_else(|| format!("there is no module `{req}`"))?;
            let all: Vec<_> = (0..ws.ifaces.len())
                .filter(|&id| callable(id) == Some(module))
                .map(|id| id as rift::check::SymbolId)
                .collect();
            exports = rift::aot_wasm::Exports::Roots;
            let label = format!("{} function(s) of {req}", all.len());
            (all, None, label)
        } else if let Some(req) = args.value("entry") {
            let (m, n) = req.split_once('.').expect("checked above");
            let sym = ws
                .lookup(m, n)
                .ok_or_else(|| format!("there is no function `{req}`"))?;
            (vec![sym], Some(sym), ws.qualified_name(sym))
        } else if let Ok(entry) = vm::find_entry(&ws, None) {
            (vec![entry], Some(entry), ws.qualified_name(entry))
        } else {
            let all: Vec<_> = (0..ws.ifaces.len())
                .filter(|&id| callable(id).is_some())
                .map(|id| id as rift::check::SymbolId)
                .collect();
            let lbl = format!("{} exported function(s)", all.len());
            (all, None, lbl)
        };
        let wasm_path = out_path.expect("checked above");
        if let Some(parent) = wasm_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        if emit_js {
            let wasm_filename = wasm_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("module.wasm");
            let bundle = rift::aot_wasm::emit_wasm_with_js(
                &ws,
                &roots,
                start_entry,
                wasm_filename,
                exports,
            )?;
            let js_path = wasm_path.with_extension("mjs");
            let dts_path = wasm_path.with_extension("d.ts");
            std::fs::write(&wasm_path, &bundle.wasm)
                .map_err(|e| format!("cannot write {}: {e}", wasm_path.display()))?;
            std::fs::write(&js_path, &bundle.js)
                .map_err(|e| format!("cannot write {}: {e}", js_path.display()))?;
            std::fs::write(&dts_path, &bundle.dts)
                .map_err(|e| format!("cannot write {}: {e}", dts_path.display()))?;
            say!(
                "built {} (+ {}, {}; wasm, {} bytes, {label})",
                wasm_path.display(),
                js_path.display(),
                dts_path.display(),
                bundle.wasm.len()
            );
        } else {
            let wasm_bytes = rift::aot_wasm::emit_wasm_roots(&ws, &roots, start_entry, exports)?;
            std::fs::write(&wasm_path, &wasm_bytes)
                .map_err(|e| format!("cannot write {}: {e}", wasm_path.display()))?;
            say!(
                "built {} (wasm, {} bytes, {label})",
                wasm_path.display(),
                wasm_bytes.len()
            );
        }
        return Ok(ExitCode::SUCCESS);
    }

    if freestanding {
        ws.prove_stops();
        let (roots, label) = if let Some(req) = args.value("entry") {
            let (m, n) = req
                .split_once('.')
                .ok_or_else(|| format!("--entry `{req}` must be `module.function`"))?;
            let sym = ws
                .lookup(m, n)
                .ok_or_else(|| format!("there is no function `{req}`"))?;
            (vec![sym], ws.qualified_name(sym))
        } else {
            let mut all = Vec::new();
            for (id, iface) in ws.ifaces.iter().enumerate() {
                if let (Some(h), Some(rift::check::Iface::Function(sig))) = (&ws.headers[id], iface)
                    && !ws.is_builtin_def(id as rift::check::SymbolId)
                    && h.profile == rift::ast::Profile::System
                    && sig.tparams.is_empty()
                    && sig.extern_c.is_none()
                {
                    all.push(id as rift::check::SymbolId);
                }
            }
            let lbl = format!("{} system function(s)", all.len());
            (all, lbl)
        };
        let c_source = rift::aot_c_freestanding::emit_c_freestanding(&ws, &roots)?;
        if let Some(c_path) = &emit_c_path {
            if let Some(parent) = c_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            std::fs::write(c_path, &c_source)
                .map_err(|e| format!("cannot write {}: {e}", c_path.display()))?;
        }
        if let Some(obj_path) = &out_path {
            rift::aot_c_freestanding::compile_c_freestanding(&c_source, obj_path)?;
            say!("built {} (freestanding C11, {label})", obj_path.display());
        } else if let Some(c_path) = &emit_c_path {
            say!("emitted {} (freestanding C11, {label})", c_path.display());
        }
        return Ok(ExitCode::SUCCESS);
    }

    let entry = vm::find_entry(&ws, args.value("entry"))?;
    let entry_name = ws.qualified_name(entry);

    if use_aot_c {
        ws.prove_stops();
        let emitted = rift::aot_c::emit_c(&ws, entry)?;
        if let Some(c_path) = &emit_c_path {
            if let Some(parent) = c_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            std::fs::write(c_path, &emitted.c_source)
                .map_err(|e| format!("cannot write {}: {e}", c_path.display()))?;
        }
        if let Some(bin_path) = &out_path {
            if static_link {
                rift::aot_c::compile_c_static(&emitted, bin_path)?;
            } else {
                rift::aot_c::compile_c(&emitted, bin_path)?;
            }
            say!("built {} (aot-c, entry {})", bin_path.display(), entry_name);
        } else if let Some(c_path) = &emit_c_path {
            say!("emitted {} (entry {})", c_path.display(), entry_name);
        }
        return Ok(ExitCode::SUCCESS);
    }

    let bin_path = out_path.expect("checked above");
    let exe = std::env::current_exe()
        .map_err(|e| format!("cannot locate current rift executable: {e}"))?;
    let bundle = rift::bundle::Bundle {
        entry: entry_name.clone(),
        files,
    };
    rift::bundle::write_executable(&exe, &bin_path, &bundle)?;
    say!(
        "built {} ({} file(s), entry {})",
        bin_path.display(),
        bundle.files.len(),
        entry_name
    );
    Ok(ExitCode::SUCCESS)
}

/// The most threads for the tasks of a built program, when `RIFT_TASKS` is set. A program
/// built with `--aot-c` reads it by the same rules (`rift_count_threads` in
/// `src/aot_c/tasks.c`).
fn tasks_from_env() -> Result<Option<usize>, String> {
    const MOST_TASKS: usize = 1024;
    let Some(text) = std::env::var_os("RIFT_TASKS").filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    let text = text.to_string_lossy();
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    match text.parse() {
        Ok(tasks) if digits && (1..=MOST_TASKS).contains(&tasks) => Ok(Some(tasks)),
        _ => Err(format!(
            "RIFT_TASKS needs a number from 1 to {MOST_TASKS}, found `{text}`"
        )),
    }
}

fn run_embedded_bundle(
    bundle: rift::bundle::Bundle,
    cli_args: Vec<String>,
) -> Result<ExitCode, String> {
    let hash =
        rift::store::hash_program(bundle.files.iter().map(|(p, t)| (p.as_str(), t.as_str())));
    let (ws, _) = Workspace::build(bundle.files, default_threads());
    let errors: Vec<Located> = user_diagnostics(&ws)
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code))
        .collect();
    if !errors.is_empty() {
        for d in &errors {
            report_raw!("{}", human(d));
        }
        return Err(format!("embedded program has {} error(s)", errors.len()));
    }
    let entry = vm::find_entry(&ws, Some(&bundle.entry))?;
    let replay_path = std::env::var("RIFT_REPLAY").ok().filter(|s| !s.is_empty());
    let record_path = std::env::var("RIFT_RECORD").ok().filter(|s| !s.is_empty());
    let limits = Limits {
        max_steps: None,
        native: Native::from_env(),
        tasks: match (tasks_from_env()?, &replay_path) {
            (Some(tasks), _) => tasks,
            (None, Some(_)) => 1,
            (None, None) => default_threads(),
        },
    };
    let stdout = std::io::BufWriter::new(std::io::stdout());
    let (result, error_path, recorded, flushed) = match &replay_path {
        Some(path) => {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("cannot read `{path}`: {e}"))?;
            let trace = read_trace(&text).map_err(|e| format!("`{path}`: {e}"))?;
            let mut host = ReplayHost::new(stdout, trace);
            let (result, error_path) =
                vm::run_with_error_path(&ws, entry, Vec::new(), &mut host, limits);
            let flushed = if result.is_err() {
                host.flush()
            } else {
                Ok(())
            };
            (
                result.map(|value| (host.exit_status(), Returned::of_value(&value))),
                error_path,
                None,
                flushed,
            )
        }
        None => {
            let mut host = LiveHost::new(stdout, record_path.is_some()).with_args(cli_args);
            let (result, error_path) =
                vm::run_with_error_path(&ws, entry, Vec::new(), &mut host, limits);
            let flushed = if result.is_err() {
                host.flush()
            } else {
                Ok(())
            };
            (
                result.map(|value| (host.exit_status(), Returned::of_value(&value))),
                error_path,
                host.recorded
                    .take()
                    .map(|entries| (entries, host.stop.take())),
                flushed,
            )
        }
    };
    if let (Some(path), Some((entries, stop))) = (&record_path, recorded) {
        let trace = Trace {
            stopped: rift::report::stopped(&ws, result.as_ref().err(), stop, &entries),
            entry: ws.qualified_name(entry),
            program: hash,
            entries,
            returned: result.as_ref().ok().map(|(_, returned)| returned.clone()),
            waiting: result.as_ref().is_err_and(|t| !t.waiting.is_empty()),
        };
        std::fs::write(path, write_trace(&trace))
            .map_err(|e| format!("cannot write `{path}`: {e}"))?;
    }
    match result {
        Ok((status, returned)) => {
            let status = match (&returned, status) {
                (Returned::Err(_), 0) => 1,
                _ => status,
            };
            if let Some(text) = returned.error() {
                report!("error: {text}");
            }
            Ok(ExitCode::from(status))
        }
        Err(trap) => {
            print_trap(&ws, &trap, error_path.as_ref(), false);
            if let Err(e) = flushed {
                report!("rift: {e}");
            }
            Ok(ExitCode::FAILURE)
        }
    }
}

mod challenge;

/// The arguments after the name of the program.
fn command_args() -> Result<Vec<String>, String> {
    std::env::args_os()
        .enumerate()
        .skip(1)
        .map(|(i, arg)| {
            arg.into_string().map_err(|arg| {
                let shown = arg.to_string_lossy();
                format!("argument {i} is not UTF-8 text: `{shown}`")
            })
        })
        .collect()
}

fn main() -> ExitCode {
    if let Ok(exe) = std::env::current_exe() {
        match rift::bundle::read_embedded(&exe) {
            Ok(Some(bundle)) => {
                return command_args()
                    .and_then(|args| run_embedded_bundle(bundle, args))
                    .unwrap_or_else(|e| {
                        report!("rift: {e}");
                        ExitCode::from(2)
                    });
            }
            Ok(None) => {}
            Err(e) => {
                report!("rift: {e}");
                return ExitCode::from(2);
            }
        }
    }
    // The measurement build of stage 2 of plan 097 says what it is, every time.
    #[cfg(rift_stage2)]
    report!(
        "rift: this build leaves out the index checks of proved sites (--cfg rift_stage2). It is for measurement only: memory safety depends on the checker here. Do not ship it."
    );
    let raw = match command_args() {
        Ok(args) => args,
        Err(e) => {
            report!("rift: {e}");
            return ExitCode::from(2);
        }
    };
    let rest = raw.get(1..).unwrap_or(&[]);
    let result = match raw.first().map(String::as_str) {
        Some("new") => cmd_new(rest),
        Some("check") => cmd_check(rest),
        Some("challenge") => challenge::command(rest),
        Some("verify") => cmd_verify(rest),
        Some("ts-types") => cmd_ts_types(rest),
        Some("stops") => cmd_stops(rest),
        Some("run") => cmd_run(rest),
        Some("build") => cmd_build(rest),
        Some("trace") => cmd_trace(rest),
        Some("lsp") => cmd_lsp(rest),
        Some("mcp") => cmd_mcp(rest),
        Some("daemon") => cmd_daemon(rest),
        // Not in USAGE: the daemon starts this command to run a program, and people do not.
        Some("run-snapshot") => cmd_run_snapshot(),
        Some("gen") => cmd_gen(rest),
        Some("bench") => cmd_bench(rest),
        Some("fmt") => cmd_fmt(rest),
        Some("fix") => cmd_fix(rest),
        Some("skill") => cmd_skill(rest),
        Some("pkg") => cmd_pkg(rest),
        Some("policy") => cmd_policy(rest),
        Some("guide") => cmd_guide(rest),
        Some("version" | "--version") => print_text(&format!("rift {}\n", rift::VERSION)),
        Some("help" | "--help" | "-h") | None => print_text(USAGE),
        Some(other) => Err(format!("unknown command `{other}`\n\n{USAGE}")),
    };
    result.unwrap_or_else(|e| {
        report!("rift: {e}");
        ExitCode::from(2)
    })
}
