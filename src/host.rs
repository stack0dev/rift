//! Effects. Every effectful prelude call goes through a `Host`, so a run can be
//! recorded to a trace and replayed exactly.
//!
//! A trace is JSON Lines: one header object, then one object per effect call. A call
//! that failed has `error` instead of `result`, so replay reproduces the failure:
//! `{"effect":"random_below","args":[10],"result":7}`
//! `{"effect":"random_below","args":[0],"error":"..."}`

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{self, Json};
use crate::value::{Key, Map, Value};

pub trait Host {
    /// Performs one effect. An `Err` stops the program with that message.
    fn effect(&mut self, name: &str, args: &[Value]) -> Result<Value, String>;

    /// Called when the program ends normally. Replay reports unused trace entries here.
    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TraceEntry {
    pub effect: String,
    pub args: Vec<Value>,
    /// The value the effect returned, or the error that stopped the program.
    pub result: Result<Value, String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trace {
    pub entry: String,
    /// Hash of the program source at record time.
    pub program: String,
    pub entries: Vec<TraceEntry>,
}

/// Performs real effects. Optionally records each one.
pub struct LiveHost<W: Write> {
    out: W,
    rng: u64,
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
            recorded: record.then(Vec::new),
        }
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
            other => return Err(format!("the runtime has no effect `{other}`")),
        })
    }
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
}

/// Returns recorded results instead of performing effects. `print` writes the recorded
/// text to `out` so the replay shows the same output; nothing else touches the world.
pub struct ReplayHost<W: Write> {
    out: W,
    entries: Vec<TraceEntry>,
    pos: usize,
}

impl<W: Write> ReplayHost<W> {
    pub fn new(out: W, trace: Trace) -> ReplayHost<W> {
        ReplayHost {
            out,
            entries: trace.entries,
            pos: 0,
        }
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
            return Err(format!(
                "replay diverged at effect #{n}: the trace ended, but the program called {}",
                show_call(name, args)
            ));
        };
        if e.effect != name || e.args != args {
            return Err(format!(
                "replay diverged at effect #{n}: the trace has {}, but the program called {}",
                show_call(&e.effect, &e.args),
                show_call(name, args)
            ));
        }
        self.pos += 1;
        if name == "print" && e.result.is_ok() {
            writeln!(self.out, "{}", args[0].as_text())
                .map_err(|e| format!("cannot write output: {e}"))?;
        }
        e.result.clone()
    }

    fn finish(&mut self) -> Result<(), String> {
        let left = self.entries.len() - self.pos;
        if left > 0 {
            return Err(format!(
                "replay diverged: the program ended with {left} recorded effect(s) unused"
            ));
        }
        Ok(())
    }
}

pub fn encode_value(v: &Value) -> Json {
    match v {
        Value::Unit => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) => Json::Num(i.to_string()),
        Value::F64(f) => Json::Object(vec![("f64".into(), Json::Str(f.to_string()))]),
        Value::Text { s, .. } => Json::Str(s.to_string()),
        Value::Record(fields) => Json::Object(vec![(
            "record".into(),
            Json::Array(fields.iter().map(encode_value).collect()),
        )]),
        Value::List(items) => Json::Object(vec![(
            "list".into(),
            Json::Array(items.iter().map(encode_value).collect()),
        )]),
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
                    .collect::<Result<Vec<_>, _>>()?
                    .into(),
            ),
            [(k, Json::Array(pairs))] if k == "map" => {
                let mut map = Map::default();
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
                let values = items.iter().map(decode_value).collect::<Result<_, _>>()?;
                Value::variant(tag, values)
            }
            _ => return Err(format!("unknown value in trace: {j}")),
        },
        Json::Array(_) => return Err(format!("unknown value in trace: {j}")),
    })
}

pub fn write_trace(trace: &Trace) -> String {
    let header = Json::Object(vec![
        ("rift_trace".into(), Json::Num("1".into())),
        ("version".into(), Json::Str(crate::VERSION.into())),
        ("entry".into(), Json::Str(trace.entry.clone())),
        ("program".into(), Json::Str(trace.program.clone())),
    ]);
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
