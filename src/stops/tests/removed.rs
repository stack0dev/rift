//! No check at a proved site (plan 097). The typed interpreter and machine code leave
//! out the check of a site the engine proved, so these tests hold the rule that makes
//! that safe: with the flags on, `tir` and `typed` give the output, the run-time error
//! with its call stack, the step count, and the trace that `off` gives, which keeps
//! every check; live and in a replay, also of a trace edited by hand.
//!
//! - The forms: which instructions get a flag, and what goes with a proved check.
//! - The modes against each other, at every step limit, and a recording of each mode
//!   replayed in the others.
//! - A trace edited to break what an effect's check gave the engine: the replay stops
//!   at the effect, before an instruction without its check runs.
//! - The audit: a wrong flag, forced where lowering reads the proved sites
//!   (`tir::prove::FORCED`), on a site of each kind that does stop. A run that audits
//!   proofs reports it in `tir` and in `typed`; a run that does not goes on past the
//!   site, which is what the audit is there to find.
//! - A proved call from one batch of machine code into another, and the flags after an
//!   edit of a definition they were decided from.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::*;
use crate::check::IntKind;
use crate::host::{Host, ReplayHost, Trace, TraceArg, TraceEntry};
use crate::tasks::TaskId;

const MODES: [Native; 3] = [Native::Off, Native::Tir, Native::Typed];

/// A host with the answers of the live one that do not differ from run to run: it
/// keeps what `print` writes, answers `random_below` from a fixed sequence, and keeps
/// each call as a trace line.
struct Fixed {
    out: String,
    next: u64,
    entries: Vec<TraceEntry>,
}

impl Fixed {
    fn new() -> Fixed {
        Fixed {
            out: String::new(),
            next: 7,
            entries: Vec::new(),
        }
    }
}

impl Host for Fixed {
    fn effect(&mut self, task: &TaskId, name: &str, args: &[Value]) -> Result<Value, String> {
        let result = match name {
            "print" => {
                self.out.push_str(args[0].as_text());
                self.out.push('\n');
                Ok(Value::Unit)
            }
            "random_below" => match args[0].as_int() {
                limit if limit <= 0 => Err(format!(
                    "`random_below` needs a limit above 0, but got {limit}"
                )),
                limit => {
                    self.next = self.next.wrapping_mul(6_364_136_223_846_793_005) + 11;
                    Ok(Value::Int(((self.next >> 33) % limit as u64) as i64))
                }
            },
            "set_exit_status" => match args[0].as_int() {
                status if !(0..=255).contains(&status) => Err(format!(
                    "`set_exit_status` needs a status from 0 to 255, but got {status}"
                )),
                _ => Ok(Value::Unit),
            },
            other => Err(format!("these tests do not call `{other}`")),
        };
        self.entries.push(TraceEntry {
            task: task.clone(),
            effect: name.to_string(),
            args: args.iter().map(TraceArg::from).collect(),
            result: result.clone(),
            channel: None,
        });
        result
    }
}

/// What a run gave.
#[derive(Clone, Debug, PartialEq)]
struct Ran {
    out: String,
    /// The value returned, or the error's message and call stack.
    result: Result<Value, (String, Vec<(SymbolId, Span)>)>,
    steps: u64,
    trace: Vec<TraceEntry>,
}

fn build(src: &str) -> Workspace {
    Program::new(src).ws
}

fn limits(native: Native, max_steps: u64) -> Limits {
    Limits {
        max_steps: Some(max_steps),
        native,
        tasks: 1,
    }
}

fn ended(result: Result<Value, Trap>, steps: u64, out: String, trace: Vec<TraceEntry>) -> Ran {
    Ran {
        out,
        result: result.map_err(|t| (t.message, t.frames)),
        steps,
        trace,
    }
}

/// Runs `t.name` with the host of these tests.
fn run_in(ws: &Workspace, name: &str, native: Native, max_steps: u64) -> Ran {
    let id = ws.lookup("t", name).unwrap();
    let mut host = Fixed::new();
    let (result, stats) =
        vm::run_with_stats(ws, id, Vec::new(), &mut host, limits(native, max_steps));
    ended(result, stats.steps, host.out, host.entries)
}

/// Runs `t.name` as a replay of `entries`.
fn replay_in(ws: &Workspace, name: &str, native: Native, entries: &[TraceEntry]) -> Ran {
    let id = ws.lookup("t", name).unwrap();
    let trace = Trace {
        entry: String::new(),
        program: String::new(),
        entries: entries.to_vec(),
        returned: None,
        waiting: false,
        stopped: None,
    };
    let mut out = Vec::new();
    let mut host = ReplayHost::new(&mut out, trace);
    let (result, stats) =
        vm::run_with_stats(ws, id, Vec::new(), &mut host, limits(native, 1_000_000));
    let _ = host.flush();
    drop(host);
    let out = String::from_utf8(out).unwrap();
    ended(result, stats.steps, out, Vec::new())
}

/// The run of `t.name` in `off`, after checking that `tir` and `typed` give the same.
fn agree(ws: &Workspace, name: &str, max_steps: u64) -> Ran {
    let off = run_in(ws, name, Native::Off, max_steps);
    for native in [Native::Tir, Native::Typed] {
        let other = run_in(ws, name, native, max_steps);
        assert_eq!(off, other, "`{name}` in {native:?} at {max_steps} steps");
    }
    off
}

/// The typed form of `t.name`, printed.
fn form(ws: &Workspace, name: &str) -> String {
    ws.typed(ws.lookup("t", name).unwrap()).unwrap().to_string()
}

/// The lines of a printed form that hold `part`.
fn lines<'a>(form: &'a str, part: &str) -> Vec<&'a str> {
    form.lines().filter(|l| l.contains(part)).collect()
}

const SHAPES: &str = r#"module t

function half(n: I64) -> I64
requires n >= 0
ensures result >= 0 && result <= n
{
  return n / 2
}

function at(items: List<I64>, i: I64) -> I64
requires i >= 0 && i < list_length<I64>(items)
{
  return items[i]
}

function arith(x: I64, n: I64) -> I64 {
  if x >= 0 && x < 1000 && n >= 0 && n < 40 {
    const a = x + 1
    const b = a * 3
    const c = b - 7
    const d = -c
    const e = a << n
    const f = c % 5 + c / 3
    return a + b + d + e + f + half(x)
  }
  return x + n
}

function open_call(items: List<I64>, i: I64) -> I64 {
  return at(items, i)
}

function sum(items: List<I64>) -> I64 {
  var total = 0
  var i = 0
  while i < list_length<I64>(items) {
    total = (total + at(items, i) % 1000) % 1000000
    i = i + 1
  }
  return total
}

function main() -> Unit
effects { io }
{
  const items = [3, 5, 8, 13]
  print(text_of_int(arith(7, 3)))
  print(text_of_int(arith(-7, 3)))
  print(text_of_int(sum(items)))
  print(text_of_int(open_call(items, 2)))
  print(text_of_int(half(9)))
  print(text_of_int(open_call(items, 4)))
}

function overflows() -> Unit
effects { io }
{
  print(text_of_int(arith(9223372036854775807, 1)))
}
"#;

#[test]
fn the_form_of_a_function_has_a_flag_at_each_proved_site_and_no_proved_check() {
    let ws = build(SHAPES);
    let arith = form(&ws, "arith");
    for op in [
        "add.I64", "mul.I64", "sub.I64", "neg.I64", "shl.I64", "rem.I64", "div.I64",
    ] {
        let all = lines(&arith, op);
        let proved = all.iter().filter(|l| l.contains(" proved")).count();
        // `x + n` after the `if` is the one site that is not proved.
        let open = usize::from(op == "add.I64");
        assert!(
            !all.is_empty() && proved == all.len() - open,
            "{op}:\n{arith}"
        );
    }
    assert_eq!(lines(&arith, "call t.half(").len(), 1, "{arith}");
    assert!(
        lines(&arith, "call t.half(")[0].contains(") proved"),
        "{arith}"
    );
    // The callee: both sides of the entry, the `requires` check on one of them only,
    // and no `ensures` check, with the compare that only it read.
    let half = form(&ws, "half");
    assert!(half.contains("entry b1(), proved b2()"), "{half}");
    let checks = lines(&half, "check ");
    assert_eq!(checks.len(), 1, "{half}");
    assert!(checks[0].contains("`requires n >= 0` failed"), "{half}");
    assert!(!checks[0].contains("proved"), "{half}");
    // The two compares of the `ensures` line are gone, and the branch of its `&&`
    // with them.
    assert_eq!(lines(&half, "le.I64").len(), 0, "{half}");
    assert_eq!(lines(&half, "ge.I64").len(), 1, "{half}");
    assert_eq!(lines(&half, "branch").len(), 0, "{half}");
    assert!(lines(&half, "div.I64")[0].contains(" proved"), "{half}");
    // A call the engine did not prove, and a call of a loop it did.
    assert!(!form(&ws, "open_call").contains("proved"));
    assert!(lines(&form(&ws, "sum"), "call t.at(")[0].contains(") proved"));
    // The proved side of `at` still counts the step of `list_length`, and reads the
    // length no more.
    let at = form(&ws, "at");
    assert_eq!(lines(&at, "= len ").len(), 1, "{at}");
    assert_eq!(lines(&at, "  step").len(), 2, "{at}");
    // A workspace that audits proofs keeps every check and marks the proved ones: the
    // `requires` on the side of proved calls and the `ensures`.
    let mut audited = build(SHAPES);
    audited.audit_proofs();
    let half = form(&audited, "half");
    assert_eq!(lines(&half, "check ").len(), 3, "{half}");
    assert_eq!(lines(&half, "failed\" proved").len(), 2, "{half}");
    assert_eq!(lines(&half, "le.I64").len(), 1, "{half}");
    assert_eq!(form(&audited, "arith"), arith);
}

#[test]
fn the_three_modes_agree_on_output_errors_steps_and_trace_at_every_step_limit() {
    let ws = build(SHAPES);
    let whole = agree(&ws, "main", 1_000_000);
    assert_eq!(whole.out, "89\n-4\n29\n8\n4\n");
    let (message, frames) = whole.result.clone().unwrap_err();
    assert_eq!(
        message,
        "`requires i >= 0 && i < list_length<I64>(items)` failed"
    );
    // The check that failed is the callee's, reached from a call that is not proved.
    assert_eq!(frames.len(), 3);
    for max in 0..=whole.steps + 1 {
        agree(&ws, "main", max);
    }
    // A stop at the one site of `arith` that is not proved.
    let stopped = agree(&ws, "overflows", 1_000);
    assert_eq!(
        stopped.result.unwrap_err().0,
        "integer overflow: the result of `+` does not fit in I64"
    );
}

/// Each integer type in each operator at proved sites, and the contracts whose own
/// lines can stop.
const KINDS: &str = r#"module t

function narrow(a: I32, b: I32, c: U8, d: U8, e: U32, f: U32, g: U64, h: U64) -> I64 {
  var out = 0
  if a >= -1000 && a <= 1000 && b >= 1 && b <= 1000 {
    const s = a + b
    const p = a * b
    const q = a / b
    const r = a % b
    const m = -a
    out = out + int_of_i32(s) + int_of_i32(p) + int_of_i32(q) + int_of_i32(r) + int_of_i32(m)
  }
  if c <= b'd' && d >= b'\x01' && d <= b'd' {
    const s = c + d
    const q = c / d
    const r = c % d
    const t = d - b'\x01'
    out = out + int_of_u8(s) + int_of_u8(q) + int_of_u8(r) + int_of_u8(t)
  }
  if e <= u32_wrap(70000) && f >= u32_wrap(1) && f <= u32_wrap(60000) {
    const s = e + f
    const p = e * f
    const q = e / f
    const r = e % f
    out = out + int_of_u32(s) + int_of_u32(p) + int_of_u32(q) + int_of_u32(r)
  }
  if g <= u64_bits(1000000) && h >= u64_bits(1) && h <= u64_bits(1000000) {
    const s = g + h
    const p = g * h
    const q = g / h
    const r = g % h
    out = out + int_bits(s) + int_bits(p) + int_bits(q) + int_bits(r)
  }
  return out
}

function shifted(x: I64, a: I32, c: U8, n: I64) -> I64 {
  var out = 0
  if n >= 0 && n < 8 {
    out = (x >> n) + int_of_i32(a >> n) + int_of_u8(c >> n) + int_of_u8(c << n)
  }
  return out
}

function sum_below(a: I64, b: I64) -> I64
requires a + b < 100
ensures result - 1 < 100
{
  return a + b
}

function calls_sum_below(a: I64, b: I64) -> I64 {
  if a < 10 && b < 10 {
    return sum_below(a, b)
  }
  return 0
}

function main() -> Unit
effects { io }
{
  print(text_of_int(narrow(i32_wrap(-999), i32_wrap(7), b'c', b'\x07', u32_wrap(65536), u32_wrap(59999), u64_bits(999999), u64_bits(1000000))))
  print(text_of_int(narrow(i32_wrap(1000), i32_wrap(1000), b'd', b'd', u32_wrap(70000), u32_wrap(60000), u64_bits(1000000), u64_bits(1))))
  print(text_of_int(narrow(i32_wrap(5000), i32_wrap(0), b'\xff', b'\x00', u32_wrap(-1), u32_wrap(0), u64_bits(-1), u64_bits(0))))
  print(text_of_int(shifted(-1024, i32_wrap(-4096), b'\xf0', 7)))
  print(text_of_int(shifted(1099511627776, i32_wrap(2147483647), b'\x01', 0)))
  print(text_of_int(calls_sum_below(4, 5)))
  print(text_of_int(calls_sum_below(-9223372036854775807, -9223372036854775807)))
}
"#;

#[test]
fn every_integer_type_agrees_in_the_three_modes_at_proved_sites() {
    let ws = build(KINDS);
    let narrow = form(&ws, "narrow");
    // Every operator of the four guarded blocks is proved; the sums into `out` are not.
    for kind in ["I32", "U8", "U32", "U64"] {
        for op in ["add", "mul", "div", "rem", "neg", "sub"] {
            let all = lines(&narrow, &format!("{op}.{kind} "));
            assert!(
                all.iter().all(|l| l.contains(" proved")),
                "{op}.{kind}:\n{narrow}"
            );
        }
        assert!(!lines(&narrow, &format!(".{kind} ")).is_empty(), "{narrow}");
    }
    let shifted = form(&ws, "shifted");
    for op in ["shr.I64", "shr.I32", "shr.U8", "shl.U8"] {
        assert!(
            lines(&shifted, op)[0].contains(" proved"),
            "{op}:\n{shifted}"
        );
    }
    let whole = agree(&ws, "main", 1_000_000);
    // The call of `sum_below` is proved from `a < 10 && b < 10`, and the sum in its
    // `requires` line still overflows for the last call: the proved side of the entry
    // runs the line, without the check of the condition only.
    assert!(lines(&form(&ws, "calls_sum_below"), "call t.sum_below(")[0].contains(") proved"));
    let (message, frames) = whole.result.clone().unwrap_err();
    assert_eq!(
        message,
        "integer overflow: the result of `+` does not fit in I64"
    );
    assert_eq!(frames.len(), 3);
    assert_eq!(whole.out.lines().count(), 6, "{}", whole.out);
    for max in 0..=whole.steps + 1 {
        agree(&ws, "main", max);
    }
}

const EFFECTS: &str = r#"module t

function pick(items: List<I64>) -> I64
effects { random }
{
  const n = list_length<I64>(items)
  if n == 0 {
    return 0
  }
  const i = random_below(n)
  if i >= 0 && i < n {
    return items[i] % 100 + 100 / n
  }
  return -1
}

function main() -> Unit
effects { io, random }
{
  var total = 0
  for k in list_range(0, 20) {
    total = (total + pick([k, k + 1, k + 2])) % 1000
  }
  print(text_of_int(total))
}
"#;

#[test]
fn a_recording_of_each_mode_replays_the_same_in_the_others() {
    let ws = build(EFFECTS);
    let live = agree(&ws, "main", 1_000_000);
    assert!(live.result.is_ok(), "{live:?}");
    assert_eq!(live.trace.len(), 21);
    for recorded_in in MODES {
        let recording = run_in(&ws, "main", recorded_in, 1_000_000);
        for native in MODES {
            let replay = replay_in(&ws, "main", native, &recording.trace);
            assert_eq!(replay.out, live.out, "{recorded_in:?} in {native:?}");
            assert_eq!(replay.result, live.result, "{recorded_in:?} in {native:?}");
            assert_eq!(replay.steps, live.steps, "{recorded_in:?} in {native:?}");
        }
    }
    // A trace whose results were changed by hand: any number for each `random_below`.
    for change in [-1i64, 3, 1 << 40, i64::MIN, i64::MAX] {
        let mut edited = live.trace.clone();
        for e in edited.iter_mut().filter(|e| e.effect == "random_below") {
            e.result = Ok(Value::Int(change));
        }
        let off = replay_in(&ws, "main", Native::Off, &edited);
        for native in [Native::Tir, Native::Typed] {
            assert_eq!(
                off,
                replay_in(&ws, "main", native, &edited),
                "{change} in {native:?}"
            );
        }
    }
}

#[test]
fn no_row_of_a_function_with_effects_states_a_fact_about_its_result() {
    // In a replay the result of an effect comes from the trace, which may hold any
    // value of the type, so the engine may know nothing about it: a fact there would
    // be a check left out on the word of a file.
    let base = Workspace::build(Vec::new(), 1).0;
    for row in facts::rows() {
        let id = base.lookup("prelude", row.name).unwrap();
        let Some(crate::check::Iface::Function(sig)) = &base.ifaces[id as usize] else {
            continue;
        };
        if sig.effects.0 != 0 {
            assert!(
                matches!(row.gives, facts::Gives::Top),
                "`{}` has effects and a fact about its result",
                row.name
            );
        }
    }
}

#[test]
fn a_trace_edited_to_break_the_fact_of_an_effects_check_stops_at_the_effect() {
    // The check of an effect's argument is a fact after the call: the division after
    // `random_below(n)` has no check, because the call stops for `n` below 1. In a
    // replay the argument can come from a result edited by hand. The replay then
    // stops at the effect, as a live run does, before the division runs.
    // Each case: the effect, the program, the instruction without a check, the first
    // result as edited, the argument the second call then gets, and the error.
    let cases: &[(&str, &str, &str, i64, i64, &str)] = &[
        (
            "random_below",
            "const n = random_below(10) + 1\nconst _ = random_below(n)\nprint(text_of_int(100 / n))",
            "div.I64",
            -1,
            0,
            "`random_below` needs a limit above 0, but got 0",
        ),
        (
            "set_exit_status",
            "const n = random_below(10) + 1\nset_exit_status(n)\nprint(text_of_int(1000 / (n + 1)))",
            "div.I64",
            -2,
            -1,
            "`set_exit_status` needs a status from 0 to 255, but got -1",
        ),
    ];
    for (name, body, op, result, bad, error) in cases {
        let ws = build(&format!(
            "module t\nfunction main() -> Unit\neffects {{ io, random, net, clock }}\n{{\n{body}\n}}\n"
        ));
        let main = form(&ws, "main");
        assert!(lines(&main, op)[0].contains(" proved"), "{name}:\n{main}");
        let live = agree(&ws, "main", 10_000);
        assert!(live.result.is_ok(), "{name}: {live:?}");
        // The first result changed, and the line of the second call with it, as a
        // run with that result would have recorded it, with a result the live call
        // never gives for it.
        let mut edited = live.trace.clone();
        edited[0].result = Ok(Value::Int(*result));
        edited[1].args = vec![TraceArg::Value(Value::Int(*bad))];
        edited[1].result = Ok(match *name {
            "random_below" => Value::Int(0),
            _ => Value::Unit,
        });
        for native in MODES {
            let replay = replay_in(&ws, "main", native, &edited);
            let (message, frames) = replay.result.unwrap_err();
            assert_eq!(message, *error, "{name} in {native:?}");
            assert_eq!(frames.len(), 1, "{name} in {native:?}");
            assert_eq!(replay.out, "", "{name} in {native:?}");
        }
    }
}

/// A program for each kind of stage 1 that stops at a site that is not proved, and the
/// kind to take as proved.
const WRONG: &[(&str, Kind, &str, &str)] = &[
    (
        "overflow of `+`",
        Kind::Overflow,
        "function f(x: I64) -> I64 {\nreturn x + 1\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(9223372036854775807)))\n}",
        "integer overflow: the result of `+` does not fit in I64",
    ),
    (
        "overflow of `*` on I32",
        Kind::Overflow,
        "function f(x: I32) -> I32 {\nreturn x * x\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(int_of_i32(f(i32_wrap(65536)))))\n}",
        "integer overflow: the result of `*` does not fit in I32",
    ),
    (
        "overflow of `-x`",
        Kind::Overflow,
        "function f(x: I64) -> I64 {\nreturn -x\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(-9223372036854775807 - 1)))\n}",
        "integer overflow: the result of `-` does not fit in I64",
    ),
    (
        "overflow of `/`",
        Kind::Overflow,
        "function f(x: I64, y: I64) -> I64 {\nreturn x / y\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(-9223372036854775807 - 1, -1)))\n}",
        "integer overflow: the result of `/` does not fit in I64",
    ),
    (
        "division by zero",
        Kind::ZeroDivision,
        "function f(x: I64, y: I64) -> I64 {\nreturn x / y\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(7, 0)))\n}",
        "division by zero",
    ),
    (
        "remainder by zero on U8",
        Kind::ZeroDivision,
        "function f(x: U8, y: U8) -> U8 {\nreturn x % y\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(int_of_u8(f(b'a', b'\\x00'))))\n}",
        "division by zero",
    ),
    (
        "shift count",
        Kind::Shift,
        "function f(x: I64, n: I64) -> I64 {\nreturn x << n\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(1, 64)))\n}",
        "the count of `<<` is 64; it must be 0 to 63 for I64",
    ),
    (
        "requires",
        Kind::Requires,
        "function g(x: I64) -> I64\nrequires x > 0\n{\nreturn x\n}\nfunction f(x: I64) -> I64 {\nreturn g(x)\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(0)))\n}",
        "`requires x > 0` failed",
    ),
    (
        "ensures",
        Kind::Ensures,
        "function f(x: I64) -> I64\nensures result > 0\n{\nreturn x\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(0)))\n}",
        "`ensures result > 0` failed",
    ),
];

/// Runs `f` with every site of `kind` taken as proved by the forms finished on this
/// thread.
fn forced<T>(kind: Kind, f: impl FnOnce() -> T) -> T {
    crate::tir::prove::FORCED.with(|c| c.set(Some(kind)));
    let out = catch_unwind(AssertUnwindSafe(f));
    crate::tir::prove::FORCED.with(|c| c.set(None));
    out.unwrap_or_else(|payload| std::panic::resume_unwind(payload))
}

/// The message of the panic of `f`, or `None` when it does not panic.
fn panic_of(f: impl FnOnce()) -> Option<String> {
    let payload = catch_unwind(AssertUnwindSafe(f)).err()?;
    let text = payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()));
    Some(text.unwrap_or_default())
}

#[test]
fn a_run_that_audits_proofs_reports_a_wrong_flag_of_each_kind_and_any_other_run_goes_on() {
    for (what, kind, body, error) in WRONG {
        let src = format!("module t\n{body}\n");
        // With the engine's own verdicts the site is not proved, and every mode stops
        // there.
        let honest = build(&src);
        let stop = agree(&honest, "main", 10_000);
        assert_eq!(stop.result.unwrap_err().0, *error, "{what}");
        for native in [Native::Tir, Native::Typed] {
            // The wrong flag in a workspace that audits proofs: the check runs, fails,
            // and the run ends with the report.
            let report = forced(*kind, || {
                let mut ws = build(&src);
                ws.audit_proofs();
                panic_of(|| {
                    run_in(&ws, "main", native, 10_000);
                })
            });
            let report = report.unwrap_or_else(|| panic!("{what} in {native:?}: no report"));
            assert!(
                report.starts_with(audit::REPORT)
                    && report.contains(&format!(": {} in `t.", kind.name()))
                    && report.ends_with(error),
                "{what} in {native:?}: {report}"
            );
            // The report of a `requires` names the line that failed and the call.
            if *kind == Kind::Requires {
                assert!(
                    report.contains(
                        "requires in `t.g` at 2:10 (`x > 0`), called from `t.f` at 2:8 (`g(x)`): "
                    ),
                    "{native:?}: {report}"
                );
            }
            // The same flag without the audit: the check is gone, and the run goes on
            // with a number or past a contract that the program does not allow.
            let ran = forced(*kind, || run_in(&build(&src), "main", native, 10_000));
            assert!(ran.result.is_ok(), "{what} in {native:?}: {ran:?}");
            assert_eq!(ran.out.lines().count(), 1, "{what} in {native:?}");
        }
    }
}

/// The five integer types as a wrong flag's tests write them: the type, the function
/// that makes a value of it from an `I64` word, and the one that gives the word back.
const INTS: [(IntKind, &str, &str); 5] = [
    (IntKind::I64, "", ""),
    (IntKind::I32, "i32_wrap", "int_of_i32"),
    (IntKind::U8, "u8_wrap", "int_of_u8"),
    (IntKind::U32, "u32_wrap", "int_of_u32"),
    (IntKind::U64, "u64_bits", "int_bits"),
];

/// A literal for any `I64`: the smallest has no literal of its own.
fn literal(n: i64) -> String {
    match n {
        i64::MIN => "(-9223372036854775807 - 1)".to_string(),
        n => format!("({n})"),
    }
}

/// A program that prints `x op y` for each pair of `pairs` on each integer type, one
/// line each, in the order of `INTS` and then of `pairs`. The count of a shift is an
/// `I64`; any other right operand has the type of the left. `guard` is a condition on
/// `y` that the function tests first (it returns `x` when it is false), so that the
/// engine itself proves one of the two sites of a division.
fn binary_program(op: &str, guard: Option<&str>, pairs: &[(i64, i64)]) -> String {
    let shift = matches!(op, "<<" | ">>");
    let mut src = String::from("module t\n");
    let mut main = String::new();
    for (kind, make, word) in INTS {
        let name = kind.name();
        let f = format!("f_{}", name.to_lowercase());
        let right = if shift { "I64" } else { name };
        let guard = guard.map_or(String::new(), |g| format!("if !({g}) {{\nreturn x\n}}\n"));
        src.push_str(&format!(
            "function {f}(x: {name}, y: {right}) -> {name} {{\n{guard}return x {op} y\n}}\n"
        ));
        for &(x, y) in pairs {
            let y = match shift {
                true => literal(y),
                false => format!("{make}({})", literal(y)),
            };
            main.push_str(&format!(
                "print(text_of_int({word}({f}({make}({}), {y}))))\n",
                literal(x)
            ));
        }
    }
    src.push_str(&format!(
        "function main() -> Unit\neffects {{ io }}\n{{\n{main}}}\n"
    ));
    src
}

/// The word of an integer of `kind` whose low bits are those of `n`.
fn word(kind: IntKind, n: i64) -> i64 {
    match kind {
        IntKind::I64 | IntKind::U64 => n,
        IntKind::I32 => i64::from(n as i32),
        IntKind::U32 => i64::from(n as u32),
        IntKind::U8 => i64::from(n as u8),
    }
}

/// Checks that the division of `f_i64` in `src`, with every site of `kind` taken as
/// proved, has both of its checks proved when the engine proves the other one (`whole`),
/// and else only the one of `kind`.
fn assert_division_flags(kind: Kind, src: &str, whole: bool) {
    let form = forced(kind, || form(&build(src), "f_i64"));
    let flags = lines(&form, " proved");
    assert_eq!(flags.len(), 1, "{form}");
    assert_eq!(flags[0].contains(" proved("), !whole, "{form}");
}

/// Runs `main` of `src` in `tir` and in `typed` with every site of `kind` taken as
/// proved and no audit, checks that the two print the same, and returns the numbers
/// printed, one row for each type of `INTS`.
fn wrongly_proved(kind: Kind, src: &str, what: &str) -> Vec<Vec<i64>> {
    let run = |native| forced(kind, || run_in(&build(src), "main", native, 1_000_000));
    let (tir, typed) = (run(Native::Tir), run(Native::Typed));
    assert!(tir.result.is_ok(), "{what}: {tir:?}");
    assert_eq!(tir, typed, "{what}: `tir` and `typed` differ");
    let numbers: Vec<i64> = (tir.out.lines())
        .map(|l| l.parse().unwrap_or_else(|_| panic!("{what}: {l}")))
        .collect();
    assert_eq!(numbers.len() % INTS.len(), 0, "{what}");
    numbers
        .chunks(numbers.len() / INTS.len())
        .map(<[i64]>::to_vec)
        .collect()
}

#[test]
fn a_wrong_flag_gives_the_same_number_in_the_typed_interpreter_and_in_machine_code() {
    // The audit is what finds a wrong proof. Until it does, the two modes that leave
    // the check out must at least give one answer, an integer of the type, or a
    // comparison of the two would blame the wrong part. Each result is written out here
    // as the rule of `int_shift_proved` and `int_arith_proved` has it.
    let values = [0, 1, 5, -1, 0x1234_5678_9abc_def0, i64::MIN, i64::MAX];
    // A shift: the count modulo 32 for `<<` of a `U32`, and modulo 64 for every other.
    let counts = [-65, -1, 8, 31, 32, 33, 40, 63, 64, 65, 127, 4_294_967_297];
    let pairs: Vec<(i64, i64)> = (values.iter())
        .flat_map(|&x| counts.iter().map(move |&n| (x, n)))
        .collect();
    for op in ["<<", ">>"] {
        let got = wrongly_proved(Kind::Shift, &binary_program(op, None, &pairs), op);
        for ((kind, ..), row) in INTS.iter().zip(got) {
            for (&(x, n), got) in pairs.iter().zip(row) {
                let x = word(*kind, x);
                let n = n as u32;
                let expected = match (op, kind) {
                    ("<<", IntKind::U32) => i64::from((x as u32).wrapping_shl(n)),
                    ("<<", _) => word(*kind, x.wrapping_shl(n)),
                    (_, IntKind::I64 | IntKind::I32) => x.wrapping_shr(n),
                    _ => (x as u64).wrapping_shr(n) as i64,
                };
                assert_eq!(got, expected, "{x} {op} {n} on {}", kind.name());
            }
        }
    }
    // A sum, a difference, and a product: the low bits of the result.
    let pairs: Vec<(i64, i64)> = (values.iter())
        .flat_map(|&x| values.iter().map(move |&y| (x, y)))
        .collect();
    for op in ["+", "-", "*"] {
        let got = wrongly_proved(Kind::Overflow, &binary_program(op, None, &pairs), op);
        for ((kind, ..), row) in INTS.iter().zip(got) {
            for (&(x, y), got) in pairs.iter().zip(row) {
                let (x, y) = (word(*kind, x), word(*kind, y));
                let expected = match op {
                    "+" => x.wrapping_add(y),
                    "-" => x.wrapping_sub(y),
                    _ => x.wrapping_mul(y),
                };
                let expected = word(*kind, expected);
                assert_eq!(got, expected, "{x} {op} {y} on {}", kind.name());
            }
        }
    }
    // A division by zero: 0, and the dividend for `%`. With the quotient's check kept
    // (no guard: only the divisor's flag is forced), and with it proved by the engine
    // (`y >= 0`), where the instruction has no check left.
    let pairs: Vec<(i64, i64)> = values.iter().map(|&x| (x, 0)).collect();
    for op in ["/", "%"] {
        for guard in [None, Some("y >= 0")] {
            let src = binary_program(op, guard, &pairs);
            assert_division_flags(Kind::ZeroDivision, &src, guard.is_some());
            let got = wrongly_proved(Kind::ZeroDivision, &src, op);
            for ((kind, ..), row) in INTS.iter().zip(got) {
                for (&(x, _), got) in pairs.iter().zip(row) {
                    let expected = if op == "/" { 0 } else { word(*kind, x) };
                    assert_eq!(got, expected, "{x} {op} 0 on {}, {guard:?}", kind.name());
                }
            }
        }
    }
    // The smallest number of a signed type by -1: the low bits of the quotient, which
    // is the smallest number again, and 0 for `%`. With the divisor's check kept, and
    // with it proved by the engine (`y < 0`). An unsigned type has no such site; its
    // rows are the plain quotients.
    let pairs = [(i64::MIN, -1), (-2_147_483_648, -1), (7, -1), (-7, 2)];
    for op in ["/", "%"] {
        for guard in [None, Some("y < 0")] {
            let src = binary_program(op, guard, &pairs);
            assert_division_flags(Kind::Overflow, &src, guard.is_some());
            let got = wrongly_proved(Kind::Overflow, &src, op);
            for ((kind, ..), row) in INTS.iter().zip(got) {
                for (&(x, y), got) in pairs.iter().zip(row) {
                    let (x, y) = (word(*kind, x), word(*kind, y));
                    // The guard `y < 0` returns `x` for any other `y`.
                    let returned = guard.is_some() && !(kind.signed() && y < 0);
                    let expected = match (op, kind.signed()) {
                        _ if returned => x,
                        ("/", true) => word(*kind, x.wrapping_div(y)),
                        ("/", false) => ((x as u64) / (y as u64)) as i64,
                        (_, true) => x.wrapping_rem(y),
                        (_, false) => ((x as u64) % (y as u64)) as i64,
                    };
                    assert_eq!(got, expected, "{x} {op} {y} on {}, {guard:?}", kind.name());
                }
            }
        }
    }
}

#[test]
fn an_audited_run_of_a_right_program_gives_what_every_mode_gives() {
    for (src, entries) in [
        (SHAPES, &["main", "overflows"][..]),
        (KINDS, &["main"]),
        (EFFECTS, &["main"]),
    ] {
        let plain = build(src);
        let mut audited = build(src);
        audited.audit_proofs();
        for name in entries {
            let expected = run_in(&plain, name, Native::Off, 1_000_000);
            for native in MODES {
                assert_eq!(
                    expected,
                    run_in(&audited, name, native, 1_000_000),
                    "{name} in {native:?}"
                );
            }
        }
    }
}

#[test]
fn the_judge_of_an_audited_run_reports_an_error_at_a_proved_site_in_bytecode_too() {
    // Bytecode has no flags. Its errors are judged by their message and call stack
    // against the sites of the definition. A rule of the engine made wrong
    // (`mutant(3)`: an overflow of `+` is dropped) proves the site, and the audited
    // run of each mode ends with the report.
    let src = "module t\nfunction f(x: I64) -> I64 {\nreturn x + 1\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(9223372036854775807)))\n}\n";
    for native in MODES {
        let report = with_mutant(3, || {
            let mut ws = build(src);
            ws.audit_proofs();
            panic_of(|| {
                run_in(&ws, "main", native, 10_000);
            })
        });
        let report = report.unwrap_or_else(|| panic!("{native:?}: no report"));
        assert!(
            report.starts_with(audit::REPORT)
                && report.contains(": overflow in `t.f` at 2:8 (`x + 1`)"),
            "{native:?}: {report}"
        );
    }
}

/// `count` loops, one inside the other, with `lines` lines in the innermost.
fn nested_loops(count: usize, lines: usize) -> String {
    let mut src = String::from("module t\nfunction f(n: I64) -> I64 {\nvar total = 0\n");
    for k in 0..count {
        src.push_str(&format!("var i{k} = 0\nwhile i{k} < 2 {{\n"));
    }
    src.push_str("if n >= 0 && n < 10 {\n");
    src.push_str(&"total = (total + n + 1) % 1000\n".repeat(lines));
    src.push_str("}\n");
    for k in (0..count).rev() {
        src.push_str(&format!("i{k} = i{k} + 1\n}}\n"));
    }
    src.push_str("return total\n}\n");
    src
}

#[test]
fn a_definition_whose_analysis_gave_up_gets_no_flag() {
    let deep = build(&nested_loops(2, 3_000));
    let id = deep.lookup("t", "f").unwrap();
    let whole = analyse_whole(&deep, id).unwrap();
    assert!(whole.gave_up, "the engine did not reach its bound");
    assert!(deep.proofs(id).is_empty());
    assert!(!form(&deep, "f").contains("proved"));
    // The same shape within the bound has its flags.
    let shallow = build(&nested_loops(2, 1));
    assert!(
        !analyse_whole(&shallow, shallow.lookup("t", "f").unwrap())
            .unwrap()
            .gave_up
    );
    assert!(form(&shallow, "f").contains("proved"));
}

#[test]
fn a_deep_definition_is_decided_on_a_stack_of_its_own() {
    // The engine follows a definition by recursion, and a run decides the sites of a
    // definition on the thread that first makes its form. A chain of 199 additions
    // took the 2 MB of a test's thread in a debug build.
    let sum: String = (0..199).map(|k| format!(" + (n % 7 - {k})")).collect();
    let src = format!(
        "module t\nfunction f(n: I64) -> I64 {{\nreturn n % 7{sum}\n}}\nfunction main() -> Unit\neffects {{ io }}\n{{\nprint(text_of_int(f(3)))\n}}\n"
    );
    let ws = build(&src);
    let small = std::thread::Builder::new().stack_size(1 << 20);
    std::thread::scope(|s| {
        let run = || {
            assert!(
                lines(&form(&ws, "f"), "add.I64")
                    .iter()
                    .all(|l| l.contains(" proved"))
            );
            assert!(agree(&ws, "main", 10_000).result.is_ok());
        };
        small.spawn_scoped(s, run).unwrap().join().unwrap();
    });
}

#[test]
fn the_addition_of_a_for_loops_index_has_its_flag_from_lowering_and_from_no_site() {
    // The index of a `for` loop is not in the source, so the engine has no site for
    // its addition, and lowering gives it an empty span, a key no site has. The header
    // found the index below another number, so lowering sets the flag itself, whatever
    // the engine says of the sum in the body.
    let src = "module t\nfunction f(xs: List<I64>) -> I64 {\nvar n = 0\nfor x in xs {\nn = n + x\n}\nreturn n\n}\n";
    let plain = form(&build(src), "f");
    let all = forced(Kind::Overflow, || form(&build(src), "f"));
    for (form, wanted) in [(plain, [false, true]), (all, [true, true])] {
        let sums = lines(&form, "add.I64");
        assert_eq!(sums.len(), 2, "{form}");
        let flagged: Vec<bool> = sums.iter().map(|l| l.contains(" proved")).collect();
        assert_eq!(flagged, wanted, "{form}");
    }
}

#[test]
fn the_depth_of_a_definition_counts_no_brace_of_a_literal_or_a_comment() {
    // `is_deep` sends a deeply nested definition to a thread with a larger stack. A
    // `}` in a text, in bytes, or in a comment closes nothing: 60 blocks, each with
    // such braces, are 60 deep. `#` in a line is the block's number.
    let deep = |inside: &str| {
        let mut src = String::from("module t\nfunction f(n: I64) -> I64 {\nvar total = 0\n");
        for k in 0..60 {
            let inside = inside.replace('#', &k.to_string());
            src.push_str(&format!("if n > 0 {{\n{inside}\n"));
        }
        src.push_str("total = total + n % 7\n");
        src.push_str(&"}\n".repeat(60));
        src.push_str("return total\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(3)))\n}\n");
        src
    };
    for inside in [
        "",
        "const t# = \"}\"",
        "const t# = \"}}}\"",
        "const b# = b\"}}\"",
        "const c# = b'}'",
        "// } }",
    ] {
        let ws = build(&deep(inside));
        assert!(is_deep(&ws, ws.lookup("t", "f").unwrap()), "{inside}");
        assert_eq!(agree(&ws, "main", 10_000).out, "3\n", "{inside}");
    }
    // And a `{` in one opens nothing: this function is one block deep.
    let open = "{".repeat(200);
    let src = format!(
        "module t\nfunction f(n: I64) -> I64 {{\n// {open}\nconst t = \"{open}\"\nconst b = b\"{open}\"\nreturn n % 7\n}}\n"
    );
    let ws = build(&src);
    assert!(!is_deep(&ws, ws.lookup("t", "f").unwrap()));
}

#[test]
fn a_proved_call_from_a_later_batch_of_machine_code_enters_past_the_checks() {
    let src = r#"module t
function g(x: I64) -> I64
requires x > 0
{
  return x * 2
}
function first() -> Unit
effects { io }
{
  print(text_of_int(g(4)))
}
function second() -> Unit
effects { io }
{
  var total = 0
  for k in list_range(1, 50) {
    total = total + g(k)
  }
  print(text_of_int(total))
}
function third(x: I64) -> I64 {
  return g(x)
}
function fourth() -> Unit
effects { io }
{
  print(text_of_int(third(-3)))
}
"#;
    let ws = build(src);
    assert!(lines(&form(&ws, "second"), "call t.g(")[0].contains(") proved"));
    assert!(!lines(&form(&ws, "third"), "call t.g(")[0].contains("proved"));
    // Each entry is a request of its own: `g` is made in the batch of `first`, and
    // `second` and `fourth` call it from theirs.
    for name in ["first", "second", "fourth", "second", "first"] {
        let ran = agree(&ws, name, 100_000);
        if name == "fourth" {
            assert_eq!(ran.result.unwrap_err().0, "`requires x > 0` failed");
        } else {
            assert!(ran.result.is_ok(), "{name}: {ran:?}");
        }
    }
}

#[test]
fn an_edit_of_a_contract_decides_the_flags_of_its_callers_again() {
    let src = "module t\nfunction g(x: I64) -> I64\nrequires x > 0\n{\nreturn x\n}\nfunction f(x: I64) -> I64 {\nif x > 0 {\nreturn g(x)\n}\nreturn 0\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(1)))\n}\n";
    let mut ws = build(src);
    assert!(lines(&form(&ws, "f"), "call t.g(")[0].contains(") proved"));
    assert_eq!(agree(&ws, "main", 1_000).out, "1\n");
    // A stronger `requires`: the call is not proved any more, and it fails.
    let g = ws.lookup("t", "g").unwrap();
    let text = ws.def_text(g).replace("x > 0", "x > 1");
    ws.replace_def(g, text);
    assert!(ws.errors().is_empty());
    assert!(!lines(&form(&ws, "f"), "call t.g(")[0].contains("proved"));
    let ran = agree(&ws, "main", 1_000);
    assert_eq!(ran.result.unwrap_err().0, "`requires x > 1` failed");
    // And back: proved again.
    let text = ws.def_text(g).replace("x > 1", "x > 0");
    ws.replace_def(g, text);
    assert!(lines(&form(&ws, "f"), "call t.g(")[0].contains(") proved"));
    assert_eq!(agree(&ws, "main", 1_000).out, "1\n");
    // A function that loses its `requires` has no entry for proved calls, and its
    // callers have no proved call.
    let text = ws.def_text(g).replace("requires x > 0\n", "");
    ws.replace_def(g, text);
    assert!(!form(&ws, "g").contains("entry"));
    assert!(!form(&ws, "f").contains("proved"));
    assert_eq!(agree(&ws, "main", 1_000).out, "1\n");
}

#[test]
fn a_trace_edited_to_break_the_fact_of_a_read_from_the_network_stops_at_the_read() {
    // As the test above, for the two calls of the network with a check. No live run
    // here: the trace is written by hand, with a result of `random_below` that no live
    // call gives, and a result for the read that follows.
    for name in ["net_read", "net_read_within"] {
        let more = if name == "net_read" { "" } else { ", 5" };
        let ws = build(&format!(
            "module t\nfunction main() -> Unit\neffects {{ io, random, net, clock }}\n{{\nmatch net_connect(\"x\") {{\nOk(c) => {{\nconst n = random_below(10) + 1\nconst _ = {name}(c, n{more})\nprint(text_of_int(100 / n))\n}}\nErr(e) => {{\nprint(e)\n}}\n}}\n}}\n"
        ));
        let main = form(&ws, "main");
        assert!(
            lines(&main, "div.I64")[0].contains(" proved"),
            "{name}:\n{main}"
        );
        let text = format!(
            "{{\"rift_trace\":1,\"version\":\"0.0.1\",\"entry\":\"t.main\",\"program\":\"0\"}}\n{{\"effect\":\"net_connect\",\"args\":[\"x\"],\"result\":{{\"tag\":0,\"values\":[{{\"conn\":\"#1\"}}]}}}}\n{{\"effect\":\"random_below\",\"args\":[10],\"result\":-1}}\n{{\"effect\":\"{name}\",\"args\":[{{\"conn\":\"#1\"}},0{more}],\"result\":{{\"tag\":0,\"values\":[{{\"bytes\":\"ab\"}}]}}}}\n"
        );
        let trace = crate::host::read_trace(&text).unwrap();
        for native in MODES {
            let replay = replay_in(&ws, "main", native, &trace.entries);
            let (message, frames) = replay.result.unwrap_err();
            assert_eq!(
                message,
                format!("`{name}` needs a `max` of at least 1, but got 0"),
                "{name} in {native:?}"
            );
            assert_eq!(frames.len(), 1, "{name} in {native:?}");
            assert_eq!(replay.out, "", "{name} in {native:?}");
        }
    }
}

/// `a` calls `g(p)` at a `requires` site that is proved only because `count` is a
/// `U8`. `a` names `g` and `source`, and nothing that names `Inner`: the record is
/// named by `Outer`, which `g` names, and by `make`, three calls from `a`.
const FAR: &str = r#"module t

type Inner = record { count: U8 }

type Outer = record { inner: Inner }

function g(p: Outer) -> I64
requires p.inner.count >= 0
{
  return 1
}

function make() -> Outer {
  return Outer { inner: Inner { count: 5 } }
}

function middle() -> Outer {
  return make()
}

function source() -> Outer {
  return middle()
}

function a() -> I64 {
  const p = source()
  return g(p)
}

function main() -> Unit
effects { io }
{
  print(text_of_int(a()))
}
"#;

/// Makes `count` of `FAR` an `I32` that `make` sets below 0: the `requires` of `g` is
/// then false at the call in `a`. The texts of `a`, of `g`, and of everything `a`
/// names stay as they were.
fn count_becomes_a_negative_i32(ws: &mut Workspace) {
    for (name, from, to) in [
        ("Inner", "count: U8", "count: I32"),
        ("make", "count: 5", "count: -1"),
    ] {
        let id = ws.lookup("t", name).unwrap();
        let text = ws.def_text(id).replace(from, to);
        assert_ne!(text, ws.def_text(id), "{name}");
        ws.replace_def(id, text);
    }
    assert!(ws.errors().is_empty(), "{:?}", ws.errors());
}

#[test]
fn an_edit_of_a_type_that_only_the_function_called_names_takes_the_flag_of_the_call() {
    // The flag of a call is kept in three places: the typed form of the caller, the
    // sites `prove_stops` kept for it, and the sites a later `prove_stops` keeps when
    // the caller's key is the same. Each is tried with the engine's answer already
    // made, and then the edit, and then a run with no check of the program between.
    for kept in ["form", "sites", "sites of the next check"] {
        let mut ws = build(FAR);
        ws.prove_stops();
        let a = ws.lookup("t", "a").unwrap();
        let sites = ws.stop_sites(a).unwrap();
        assert!(
            sites.len() == 1 && sites[0].verdict == Verdict::Proved,
            "{sites:?}"
        );
        if kept == "form" {
            assert!(
                lines(&form(&ws, "a"), "call t.g(")[0].contains(") proved"),
                "{kept}"
            );
            assert_eq!(agree(&ws, "main", 1_000).out, "1\n", "{kept}");
        }
        count_becomes_a_negative_i32(&mut ws);
        if kept == "sites of the next check" {
            ws.prove_stops();
        }
        assert!(
            !lines(&form(&ws, "a"), "call t.g(")[0].contains("proved"),
            "{kept}: {}",
            form(&ws, "a")
        );
        let ran = agree(&ws, "main", 1_000);
        assert_eq!(
            ran.result.unwrap_err().0,
            "`requires p.inner.count >= 0` failed",
            "{kept}"
        );
    }
}

/// A function value at `list_update` that holds another, six deep, on lists of lists.
/// Lowering puts four bodies one inside another and makes forms of their own for the
/// two inside those (`MAX_INLINED`). The innermost calls `g`, whose `requires` holds
/// by the test of `d` around the whole; `g` divides by `d - 1`.
fn deep_values() -> String {
    let ty = |n: usize| (0..n).fold("I64".to_string(), |t, _| format!("List<{t}>"));
    let mut body = "return a1 + g(d)".to_string();
    for k in 1..=6 {
        let inner = ty(k - 1);
        body = format!(
            "return list_update<{inner}>(a{}, 0, fn(a{k}: {inner}) -> {inner} {{\n{body}\n}})",
            k + 1
        );
    }
    let value = (0..6).fold("5".to_string(), |v, _| format!("[{v}, {v}]"));
    let first = (0..6).fold("ys".to_string(), |v, _| format!("{v}[0]"));
    format!(
        "module t\nfunction g(x: I64) -> I64\nrequires x > 0\n{{\nreturn 100 / (x - 1)\n}}\nfunction nest(a7: {outer}, d: I64) -> {outer} {{\nif d > 0 {{\n{body}\n}}\nreturn a7\n}}\nfunction show(d: I64) -> Unit\neffects {{ io }}\n{{\nconst ys = nest({value}, d)\nprint(text_of_int({first}))\n}}\nfunction main() -> Unit\neffects {{ io }}\n{{\nshow(5)\nshow(0)\n}}\nfunction stops() -> Unit\neffects {{ io }}\n{{\nshow(1)\n}}\n",
        outer = ty(6),
    )
}

#[test]
fn a_proved_call_in_a_function_values_own_form_agrees_in_the_three_modes() {
    let src = deep_values();
    let ws = build(&src);
    // The call of `g` is in the form of the fifth function value, and it is proved.
    let form = form(&ws, "nest");
    let own = form.split("func t.nest/fn4(").nth(1).expect("the form");
    let own = own.split("\nfunc ").next().expect("its text");
    assert_eq!(lines(&form, "call t.g(").len(), 1, "{form}");
    assert!(lines(own, "call t.g(")[0].contains(") proved"), "{form}");
    let mut audited = build(&src);
    audited.audit_proofs();
    // A run that ends well, and one that stops in `g` past the proved call.
    for (entry, out, error) in [
        ("main", "30\n5\n", None),
        ("stops", "", Some("division by zero")),
    ] {
        let whole = agree(&ws, entry, 100_000);
        assert_eq!(whole.out, out, "{entry}");
        let stopped = whole.result.as_ref().err();
        assert_eq!(stopped.map(|e| e.0.as_str()), error, "{entry}");
        // `g`, the function value that calls it, the five around that one, `nest`,
        // `show`, and the entry.
        assert_eq!(stopped.map(|e| e.1.len()), error.map(|_| 10), "{entry}");
        for max in 0..=whole.steps + 1 {
            agree(&ws, entry, max);
        }
        for native in MODES {
            assert_eq!(
                whole,
                run_in(&audited, entry, native, 100_000),
                "{entry}, audited, {native:?}"
            );
        }
    }
}

#[test]
fn a_call_of_a_function_without_an_entry_for_proved_calls_gets_no_flag() {
    // `h` has no `requires`, so its form has one way in. Even with every `requires`
    // site taken as proved, `prove::mark` gives its call no flag
    // (`lower::proved_entry`); `qualify::check_calls` refuses a form that has one.
    let src = "module t\nfunction h(x: I64) -> I64 {\nreturn x\n}\nfunction f(x: I64) -> I64 {\nreturn h(x)\n}\n";
    let form = forced(Kind::Requires, || form(&build(src), "f"));
    assert_eq!(lines(&form, "call t.h(").len(), 1, "{form}");
    assert!(lines(&form, "proved").is_empty(), "{form}");
}

#[test]
fn the_addition_of_a_negated_literal_to_a_local_is_a_proved_site_without_a_flag() {
    // `x = x + -3` is the `overflow` site of the expression `x + -3`, which the engine
    // decides. Bytecode reports its overflow at the name `x`, so lowering gives the
    // instruction that span (`Lowerer::add_local_span`), and `prove::mark` finds no
    // site there: the check stays, in every mode, at a site that is proved.
    let src = "module t\nfunction f(n: I64) -> I64 {\nvar x = n\nif x > 0 {\nx = x + -3\n}\nreturn x\n}\nfunction main() -> Unit\neffects { io }\n{\nprint(text_of_int(f(5)))\n}\n";
    let program = Program::new(src);
    let sites = program.sites_of("f");
    let sums: Vec<&Site> = sites.iter().filter(|s| s.what == "+").collect();
    assert_eq!(sums.len(), 1, "{sites:?}");
    assert_eq!(sums[0].verdict, Verdict::Proved);
    let form = form(&program.ws, "f");
    assert_eq!(lines(&form, "add.I64").len(), 1, "{form}");
    assert!(lines(&form, "proved").is_empty(), "{form}");
    assert_eq!(agree(&program.ws, "main", 1_000).out, "2\n");
}
