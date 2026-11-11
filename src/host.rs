//! Effects. Every effectful prelude call goes through a `Host`, so a run can be
//! recorded to a trace and replayed exactly.
//!
//! A trace is JSON Lines: one header object, then one object per effect call. A call
//! that failed has `error` instead of `result`, so replay reproduces the failure:
//! `{"effect":"random_below","args":[10],"result":7}`
//! `{"effect":"random_below","args":[0],"error":"..."}`
//!
//! When the run ended normally, the header also has `returned`: what the entry
//! returned, as `{"ok":true}` or `{"error":"text"}`. An older trace has no `returned`.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{self, Json};
use crate::value::{Items, Key, Map, Value};

pub trait Host {
    /// Performs one effect. An `Err` stops the program with that message.
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String>;

    /// The exit status the program set with `set_exit_status`, or 0.
    fn exit_status(&self) -> u8 {
        0
    }

    /// Writes the program's buffered output.
    fn flush(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Called when the program ends normally. Replay reports unused trace entries here.
    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Whether the run is over because the host can perform no more effects: a replay
    /// whose program no longer matches its trace, or a host that refused an effect. The
    /// error of the effect then stops the run, also inside a task: a task does not hold it.
    fn ended(&self) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TraceEntry {
    pub effect: String,
    pub args: Vec<Value>,
    /// The value the effect returned, or the error that stopped the program.
    pub result: Result<Value, String>,
}

/// What an entry returned: `Unit` or `Ok`, or `Err` with its text.
#[derive(Clone, Debug, PartialEq)]
pub enum Returned {
    Ok,
    Err(String),
}

impl Returned {
    /// The result of an entry that returns `Unit` or `Result<Unit, Text>`.
    pub fn of_value(value: &Value) -> Returned {
        match value {
            Value::Variant(1, Some(fields)) => Returned::Err(fields[0].as_text().to_string()),
            _ => Returned::Ok,
        }
    }

    /// The text for the `returned_error` field, or `None` for `Ok`.
    pub fn error(&self) -> Option<&str> {
        match self {
            Returned::Ok => None,
            Returned::Err(text) => Some(text),
        }
    }

    pub fn to_json(&self) -> Json {
        match self {
            Returned::Ok => Json::Object(vec![("ok".into(), Json::Bool(true))]),
            Returned::Err(text) => Json::Object(vec![("error".into(), Json::Str(text.clone()))]),
        }
    }

    fn from_json(j: &Json) -> Result<Returned, String> {
        match j {
            Json::Object(f) => match f.as_slice() {
                [(k, Json::Bool(true))] if k == "ok" => Ok(Returned::Ok),
                [(k, Json::Str(text))] if k == "error" => Ok(Returned::Err(text.clone())),
                _ => Err(format!("the trace header has a bad `returned`: {j}")),
            },
            _ => Err(format!("the trace header has a bad `returned`: {j}")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trace {
    pub entry: String,
    /// Hash of the program source at record time.
    pub program: String,
    pub entries: Vec<TraceEntry>,
    /// What the entry returned, when the run ended normally. `None` for a run that
    /// stopped with a run-time error, and for a trace recorded before this was kept.
    pub returned: Option<Returned>,
}

/// Performs real effects. Optionally records each one.
pub struct LiveHost<W: Write> {
    out: W,
    rng: u64,
    /// What `program_args` returns.
    args: Vec<String>,
    /// What `read_line` reads. When it is `None`, `read_line` reads the process's
    /// standard input.
    input: Option<std::io::Cursor<String>>,
    exit_status: u8,
    pub recorded: Option<Vec<TraceEntry>>,
}

impl<W: Write> LiveHost<W> {
    pub fn new(out: W, record: bool) -> LiveHost<W> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let seed = nanos ^ (std::process::id() as u64).rotate_left(32);
        LiveHost {
            out,
            rng: seed | 1,
            args: Vec::new(),
            input: None,
            exit_status: 0,
            recorded: record.then(Vec::new),
        }
    }

    /// Makes `read_line` read this text instead of the process's standard input.
    pub fn with_input(mut self, text: String) -> LiveHost<W> {
        self.input = Some(std::io::Cursor::new(text));
        self
    }

    /// Sets the arguments that `program_args` returns.
    pub fn with_args(mut self, args: Vec<String>) -> LiveHost<W> {
        self.args = args;
        self
    }

    fn next_random(&mut self) -> u64 {
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

impl<W: Write> LiveHost<W> {
    fn perform(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        Ok(match name {
            "print" => {
                writeln!(self.out, "{}", args[0].as_text())
                    .map_err(|e| format!("cannot write output: {e}"))?;
                Value::Unit
            }
            "now_ms" => {
                let ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                Value::Int(ms)
            }
            "random_below" => {
                let limit = args[0].as_int();
                if limit <= 0 {
                    return Err(format!(
                        "`random_below` needs a limit above 0, but got {limit}"
                    ));
                }
                Value::Int((self.next_random() % limit as u64) as i64)
            }
            "eprint" => {
                write_stderr(&mut self.out, args[0].as_text())?;
                Value::Unit
            }
            "read_line" => {
                self.out
                    .flush()
                    .map_err(|e| format!("cannot write output: {e}"))?;
                let mut line = String::new();
                let read = match &mut self.input {
                    Some(input) => std::io::BufRead::read_line(input, &mut line),
                    None => std::io::stdin().read_line(&mut line),
                };
                let n = read.map_err(|e| format!("cannot read standard input: {e}"))?;
                if n == 0 {
                    none()
                } else {
                    // Remove one line ending, `\n` or `\r\n`, and nothing else.
                    if line.ends_with('\n') {
                        line.pop();
                        if line.ends_with('\r') {
                            line.pop();
                        }
                    }
                    some(Value::text(&line))
                }
            }
            "set_exit_status" => {
                let status = args[0].as_int();
                self.exit_status = exit_status(status)?;
                Value::Unit
            }
            "program_args" => Value::List(self.args.iter().map(|a| Value::text(a)).collect()),
            "env_get" => match std::env::var(args[0].as_text()) {
                Ok(v) => some(Value::text(&v)),
                Err(_) => none(),
            },
            "file_read" => {
                let path = args[0].as_text();
                io_result(match std::fs::read(path) {
                    Err(e) => Err(failed("read", path, e)),
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(t) => Ok(Value::text(&t)),
                        Err(_) => Err(format!("cannot read `{path}`: the file is not UTF-8 text")),
                    },
                })
            }
            "file_write" => {
                let path = args[0].as_text();
                fs_unit(std::fs::write(path, args[1].as_text()), "write", path)
            }
            "file_append" => {
                let path = args[0].as_text();
                let appended = std::fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(path)
                    .and_then(|mut f| f.write_all(args[1].as_text().as_bytes()));
                fs_unit(appended, "append to", path)
            }
            "file_exists" => Value::Bool(std::path::Path::new(args[0].as_text()).exists()),
            "file_remove" => {
                let path = args[0].as_text();
                fs_unit(std::fs::remove_file(path), "remove", path)
            }
            "dir_list" => {
                let path = args[0].as_text();
                io_result(list_dir(path).map_err(|e| failed("list", path, e)))
            }
            "dir_create" => {
                let path = args[0].as_text();
                fs_unit(std::fs::create_dir_all(path), "create", path)
            }
            "process_run" => {
                let program = args[0].as_text();
                io_result(run_process(program, args[1].as_list().values(), None))
            }
            "process_run_in" => {
                let dir = args[0].as_text();
                let program = args[1].as_text();
                io_result(run_process(program, args[2].as_list().values(), Some(dir)))
            }
            other => return Err(format!("the runtime has no effect `{other}`")),
        })
    }
}

/// Writes a line to standard error after flushing `out`, so the two streams keep
/// program order.
fn write_stderr(out: &mut impl Write, text: &str) -> Result<(), String> {
    out.flush()
        .map_err(|e| format!("cannot write output: {e}"))?;
    writeln!(std::io::stderr(), "{text}")
        .map_err(|e| format!("cannot write to standard error: {e}"))
}

fn some(v: Value) -> Value {
    Value::variant(0, vec![v])
}

fn none() -> Value {
    Value::variant(1, Vec::new())
}

/// An effect's `Result` value: `Ok(v)` or `Err(message)`. The program handles it; it does
/// not stop the program.
fn io_result(r: Result<Value, String>) -> Value {
    match r {
        Ok(v) => Value::variant(0, vec![v]),
        Err(m) => Value::variant(1, vec![Value::text(&m)]),
    }
}

/// `Ok(())` or the failure of a file operation, as a `Result<Unit, Text>` value.
fn fs_unit(r: std::io::Result<()>, action: &str, path: &str) -> Value {
    io_result(r.map(|()| Value::Unit).map_err(|e| failed(action, path, e)))
}

fn failed(action: &str, path: &str, e: std::io::Error) -> String {
    format!("cannot {action} `{path}`: {}", io_message(&e))
}

/// The system's message without the trailing `(os error N)`.
fn io_message(e: &std::io::Error) -> String {
    let full = e.to_string();
    match full.rfind(" (os error ") {
        Some(i) => full[..i].to_string(),
        None => full,
    }
}

fn exit_status(status: i64) -> Result<u8, String> {
    u8::try_from(status)
        .map_err(|_| format!("`set_exit_status` needs a status from 0 to 255, but got {status}"))
}

/// The names in a directory, sorted, so the result does not depend on the file system.
fn list_dir(path: &str) -> std::io::Result<Value> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let name = entry?.file_name();
        let Some(name) = name.to_str() else {
            return Err(std::io::Error::other(format!(
                "the name `{}` is not UTF-8 text",
                name.to_string_lossy()
            )));
        };
        names.push(name.to_string());
    }
    names.sort();
    Ok(Value::List(names.iter().map(|n| Value::text(n)).collect()))
}

/// Runs a program to completion with no standard input and returns a `ProcessOutput`
/// record: status, then standard output and standard error as text. Bytes that are not
/// UTF-8 become U+FFFD.
fn run_process(program: &str, args: &[Value], dir: Option<&str>) -> Result<Value, String> {
    let mut command = match dir {
        Some(d) => {
            if !std::path::Path::new(d).is_dir() {
                return Err(format!(
                    "cannot run `{program}` in `{d}`: no such directory"
                ));
            }
            // A relative path like `./tool` names a file from this process's directory,
            // not the child's; resolve it here so the meaning does not depend on the
            // platform.
            let resolved = if program.contains('/') && !program.starts_with('/') {
                std::env::current_dir()
                    .map(|c| c.join(program))
                    .map_err(|e| format!("cannot run `{program}`: {}", io_message(&e)))?
            } else {
                std::path::PathBuf::from(program)
            };
            let mut c = std::process::Command::new(resolved);
            c.current_dir(d);
            c
        }
        None => std::process::Command::new(program),
    };
    let out = command
        .args(args.iter().map(Value::as_text))
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| match dir {
            Some(d) => format!("cannot run `{program}` in `{d}`: {}", io_message(&e)),
            None => format!("cannot run `{program}`: {}", io_message(&e)),
        })?;
    let status = match out.status.code() {
        Some(c) => c as i64,
        None => {
            // Killed by a signal: report it the way a shell does.
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                128 + out.status.signal().unwrap_or(0) as i64
            }
            #[cfg(not(unix))]
            {
                -1
            }
        }
    };
    Ok(Value::Record(
        vec![
            Value::Int(status),
            Value::text(&String::from_utf8_lossy(&out.stdout)),
            Value::text(&String::from_utf8_lossy(&out.stderr)),
        ]
        .into(),
    ))
}

impl<W: Write> Host for LiveHost<W> {
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        let result = self.perform(name, args);
        if let Some(rec) = &mut self.recorded {
            rec.push(TraceEntry {
                effect: name.to_string(),
                args: args.to_vec(),
                result: result.clone(),
            });
        }
        result
    }

    fn exit_status(&self) -> u8 {
        self.exit_status
    }

    fn flush(&mut self) -> Result<(), String> {
        self.out
            .flush()
            .map_err(|e| format!("cannot write output: {e}"))
    }

    fn finish(&mut self) -> Result<(), String> {
        Host::flush(self)
    }
}

/// Where a replay stopped matching its trace.
#[derive(Clone, Debug, PartialEq)]
pub struct Divergence {
    /// The 1-based number of the effect call.
    pub at: usize,
    /// The recorded call as text, or `None` when the trace had ended.
    pub recorded: Option<String>,
    /// The call the program made, or `None` when the program ended early.
    pub called: Option<String>,
}

/// Returns recorded results instead of performing effects. `print` and `eprint` write the
/// recorded text so the replay shows the same output; nothing else touches the world.
pub struct ReplayHost<W: Write> {
    out: W,
    entries: Vec<TraceEntry>,
    pos: usize,
    exit_status: u8,
    /// Set when the replay stops because the program and the trace differ.
    pub divergence: Option<Divergence>,
}

impl<W: Write> ReplayHost<W> {
    pub fn new(out: W, trace: Trace) -> ReplayHost<W> {
        ReplayHost {
            out,
            entries: trace.entries,
            pos: 0,
            exit_status: 0,
            divergence: None,
        }
    }

    /// How many effect calls have matched the trace so far.
    pub fn matched(&self) -> usize {
        self.pos
    }
}

fn show_call(effect: &str, args: &[Value]) -> String {
    let shown: Vec<String> = args.iter().map(|a| encode_value(a).to_string()).collect();
    format!("{effect}({})", shown.join(", "))
}

impl<W: Write> Host for ReplayHost<W> {
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        let n = self.pos + 1;
        let Some(e) = self.entries.get(self.pos) else {
            self.divergence = Some(Divergence {
                at: n,
                recorded: None,
                called: Some(show_call(name, args)),
            });
            return Err(format!(
                "replay diverged at effect #{n}: the trace ended, but the program called {}",
                show_call(name, args)
            ));
        };
        if e.effect != name || e.args != args {
            self.divergence = Some(Divergence {
                at: n,
                recorded: Some(show_call(&e.effect, &e.args)),
                called: Some(show_call(name, args)),
            });
            return Err(format!(
                "replay diverged at effect #{n}: the trace has {}, but the program called {}",
                show_call(&e.effect, &e.args),
                show_call(name, args)
            ));
        }
        self.pos += 1;
        if e.result.is_ok() {
            match name {
                "print" => writeln!(self.out, "{}", args[0].as_text())
                    .map_err(|e| format!("cannot write output: {e}"))?,
                "eprint" => write_stderr(&mut self.out, args[0].as_text())?,
                // The live run flushes a prompt before reading; so does the replay.
                "read_line" => self
                    .out
                    .flush()
                    .map_err(|e| format!("cannot write output: {e}"))?,
                "set_exit_status" => self.exit_status = exit_status(args[0].as_int())?,
                _ => {}
            }
        }
        e.result.clone()
    }

    fn exit_status(&self) -> u8 {
        self.exit_status
    }

    fn ended(&self) -> bool {
        self.divergence.is_some()
    }

    fn finish(&mut self) -> Result<(), String> {
        let left = self.entries.len() - self.pos;
        if left > 0 {
            let next = &self.entries[self.pos];
            self.divergence = Some(Divergence {
                at: self.pos + 1,
                recorded: Some(show_call(&next.effect, &next.args)),
                called: None,
            });
            return Err(format!(
                "replay diverged: the program ended with {left} recorded effect(s) unused"
            ));
        }
        Host::flush(self)
    }

    fn flush(&mut self) -> Result<(), String> {
        self.out
            .flush()
            .map_err(|e| format!("cannot write output: {e}"))
    }
}

pub fn encode_value(v: &Value) -> Json {
    match v {
        Value::Unit => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) => Json::Num(i.to_string()),
        Value::F64(f) => Json::Object(vec![("f64".into(), Json::Str(f.to_string()))]),
        Value::Text(t) => Json::Str(t.as_str().to_string()),
        Value::Record(fields) => Json::Object(vec![(
            "record".into(),
            Json::Array(fields.iter().map(encode_value).collect()),
        )]),
        Value::List(items) => Json::Object(vec![(
            "list".into(),
            Json::Array(items.iter().map(|v| encode_value(&v)).collect()),
        )]),
        // No effect takes or returns a function value; this keeps the encoder total.
        Value::Func(_) => Json::Object(vec![("function".into(), Json::Null)]),
        // A task is never an argument or a result of an effect: its type cannot be one.
        Value::Task(_) => {
            panic!("a task cannot be written to a trace; the checker should prevent this")
        }
        Value::Map(m) => Json::Object(vec![(
            "map".into(),
            Json::Array(
                m.iter()
                    .map(|(k, v)| Json::Array(vec![encode_value(k), encode_value(v)]))
                    .collect(),
            ),
        )]),
        Value::Variant(tag, values) => Json::Object(vec![
            ("tag".into(), Json::Num(tag.to_string())),
            (
                "values".into(),
                Json::Array(
                    values
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .map(encode_value)
                        .collect(),
                ),
            ),
        ]),
    }
}

pub fn decode_value(j: &Json) -> Result<Value, String> {
    Ok(match j {
        Json::Null => Value::Unit,
        Json::Bool(b) => Value::Bool(*b),
        Json::Num(n) => Value::Int(n.parse().map_err(|_| format!("bad integer `{n}`"))?),
        Json::Str(s) => Value::text(s),
        Json::Object(fields) => match fields.as_slice() {
            [(k, Json::Str(f))] if k == "f64" => {
                Value::F64(f.parse().map_err(|_| format!("bad F64 `{f}`"))?)
            }
            [(k, Json::Array(items))] if k == "record" => Value::Record(
                items
                    .iter()
                    .map(decode_value)
                    .collect::<Result<Vec<_>, _>>()?
                    .into(),
            ),
            [(k, Json::Array(items))] if k == "list" => Value::List(
                items
                    .iter()
                    .map(decode_value)
                    .collect::<Result<Items, _>>()?,
            ),
            [(k, Json::Array(pairs))] if k == "map" => {
                let mut map = Map::with_capacity(pairs.len());
                let data = map.make_mut();
                for pair in pairs {
                    let Json::Array(kv) = pair else {
                        return Err(format!("bad map entry in trace: {pair}"));
                    };
                    let [k, v] = kv.as_slice() else {
                        return Err(format!("bad map entry in trace: {pair}"));
                    };
                    let key = decode_value(k)?;
                    if !Key::allowed(&key) {
                        return Err(format!("bad map key in trace: {k}"));
                    }
                    let key = Key(key);
                    if data.get(&key).is_some() {
                        return Err(format!("repeated map key in trace: {k}"));
                    }
                    data.insert(key, decode_value(v)?);
                }
                Value::Map(map)
            }
            [(t, Json::Num(tag)), (v, Json::Array(items))] if t == "tag" && v == "values" => {
                let tag = tag.parse().map_err(|_| format!("bad tag `{tag}`"))?;
                let values = items
                    .iter()
                    .map(decode_value)
                    .collect::<Result<Vec<_>, _>>()?;
                Value::variant(tag, values)
            }
            _ => return Err(format!("unknown value in trace: {j}")),
        },
        Json::Array(_) => return Err(format!("unknown value in trace: {j}")),
    })
}

pub fn write_trace(trace: &Trace) -> String {
    let mut header = vec![
        ("rift_trace".into(), Json::Num("1".into())),
        ("version".into(), Json::Str(crate::VERSION.into())),
        ("entry".into(), Json::Str(trace.entry.clone())),
        ("program".into(), Json::Str(trace.program.clone())),
    ];
    if let Some(returned) = &trace.returned {
        header.push(("returned".into(), returned.to_json()));
    }
    let header = Json::Object(header);
    let mut out = format!("{header}\n");
    for e in &trace.entries {
        let line = Json::Object(vec![
            ("effect".into(), Json::Str(e.effect.clone())),
            (
                "args".into(),
                Json::Array(e.args.iter().map(encode_value).collect()),
            ),
            match &e.result {
                Ok(v) => ("result".into(), encode_value(v)),
                Err(m) => ("error".into(), Json::Str(m.clone())),
            },
        ]);
        out.push_str(&format!("{line}\n"));
    }
    out
}

pub fn read_trace(text: &str) -> Result<Trace, String> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let header = json::parse(lines.next().ok_or("the trace is empty")?)?;
    if header.get("rift_trace").is_none() {
        return Err("the first line is not a Rift trace header".into());
    }
    let field = |j: &Json, k: &str| -> Result<String, String> {
        match j.get(k) {
            Some(Json::Str(s)) => Ok(s.clone()),
            _ => Err(format!("the trace header has no `{k}`")),
        }
    };
    let mut trace = Trace {
        entry: field(&header, "entry")?,
        program: field(&header, "program")?,
        entries: Vec::new(),
        returned: header
            .get("returned")
            .map(Returned::from_json)
            .transpose()?,
    };
    for (i, line) in lines.enumerate() {
        let j = json::parse(line).map_err(|e| format!("trace line {}: {e}", i + 2))?;
        let effect = match j.get("effect") {
            Some(Json::Str(s)) => s.clone(),
            _ => return Err(format!("trace line {}: no `effect`", i + 2)),
        };
        let args = match j.get("args") {
            Some(Json::Array(a)) => a.iter().map(decode_value).collect::<Result<_, _>>()?,
            _ => return Err(format!("trace line {}: no `args`", i + 2)),
        };
        let result = match (j.get("result"), j.get("error")) {
            (Some(v), None) => Ok(decode_value(v)?),
            (None, Some(Json::Str(m))) => Err(m.clone()),
            _ => {
                return Err(format!(
                    "trace line {}: needs exactly one of `result` and `error`",
                    i + 2
                ));
            }
        };
        trace.entries.push(TraceEntry {
            effect,
            args,
            result,
        });
    }
    Ok(trace)
}
