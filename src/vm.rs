//! A stack bytecode interpreter. Locals live on the value stack above each frame's
//! base. Integer arithmetic is checked: overflow and division by zero stop the program
//! with a stack trace instead of wrapping.

use std::sync::OnceLock;

use crate::check::{Iface, IntKind, SymbolId, Ty, subst};
use crate::compile::{Arith, Chunk, Num, Op, Rel, Src};
use crate::host::Host;
use crate::items::{View, ViewMut};
use crate::json_value;
use crate::native;
use crate::span::Span;
use crate::store::Workspace;
use crate::text;
use crate::tir;
use crate::value::{Callee, Fields, Func, Items, Key, Map, Value};

/// Calls deeper than this stop the program instead of exhausting memory.
pub const MAX_FRAMES: usize = 100_000;
/// How many of the innermost frames a trap keeps.
pub const TRAP_INNER_FRAMES: usize = 32;
/// How many of the outermost frames a trap keeps.
pub const TRAP_OUTER_FRAMES: usize = 8;

/// A run-time error: the message and the call stack, innermost frame first.
/// A deep stack keeps its innermost `TRAP_INNER_FRAMES` frames and its outermost
/// `TRAP_OUTER_FRAMES`; `omitted` counts the frames left out between them.
#[derive(Clone, Debug, PartialEq)]
pub struct Trap {
    pub message: String,
    pub frames: Vec<(SymbolId, Span)>,
    /// Frames left out after the first `TRAP_INNER_FRAMES` entries of `frames`.
    pub omitted: usize,
}

/// How many of the first `?` positions an error path keeps.
pub const PATH_FIRST: usize = 8;
/// How many of the last `?` positions an error path keeps.
pub const PATH_LAST: usize = 56;

/// The last `Err` a run made and the `?` it returned through, in order. A run that
/// fails or ends with a nonzero exit status reports it.
#[derive(Clone, Debug)]
pub struct ErrorPath {
    /// The `Err` the path describes. Holding it lets a `?` tell that the `Err` it
    /// returns is the same one.
    value: Value,
    /// Where `Err(...)` was written. `None` when a prelude function written in Rust
    /// made the `Err`.
    pub made: Option<(SymbolId, Span)>,
    /// The first `PATH_FIRST` and the last `PATH_LAST` positions of `?` it returned
    /// through.
    pub passed: Vec<(SymbolId, Span)>,
    /// Positions left out between the first and the last.
    pub omitted: usize,
}

impl ErrorPath {
    fn is_for(&self, v: &Value) -> bool {
        matches!(
            (&self.value, v),
            (Value::Variant(_, Some(a)), Value::Variant(_, Some(b))) if a.same_allocation(b)
        )
    }

    fn pass(&mut self, at: (SymbolId, Span)) {
        if self.passed.len() == PATH_FIRST + PATH_LAST {
            self.passed.remove(PATH_FIRST);
            self.omitted += 1;
        }
        self.passed.push(at);
    }
}

/// Which code runs a program. The results are the same in every mode. Where the
/// platform has no native code, every mode runs the interpreter only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Native {
    /// The interpreter only.
    Off,
    /// The interpreter, with number loops as native code.
    Loops,
    /// Every function as native code, with number loops as in `Loops`.
    Functions,
    /// The interpreter as in `Off`, with number functions in the typed interpreter
    /// (`tir::run`). It is the reference for machine code built from the typed form.
    Tir,
    /// As `Tir`, with number functions as machine code built from the typed form
    /// (`native::TypedCode`) where their call graph has it.
    Typed,
}

impl Native {
    /// The mode named `off`, `loops`, `functions`, `tir`, or `typed`.
    pub fn parse(name: &str) -> Option<Native> {
        match name {
            "off" => Some(Native::Off),
            "loops" => Some(Native::Loops),
            "functions" => Some(Native::Functions),
            "tir" => Some(Native::Tir),
            "typed" => Some(Native::Typed),
            _ => None,
        }
    }

    /// The mode a value of `RIFT_NATIVE` names: `Typed` when the variable is not set.
    /// A value that names no mode is reported on stderr, and `Typed` is used.
    fn from_value(value: Option<&std::ffi::OsStr>) -> Native {
        let Some(value) = value else {
            return Native::Typed;
        };
        value.to_str().and_then(Native::parse).unwrap_or_else(|| {
            eprintln!(
                "rift: RIFT_NATIVE is `{}`, which is not off, loops, functions, tir, or typed; using typed",
                value.to_string_lossy()
            );
            Native::Typed
        })
    }

    /// The mode in the environment variable `RIFT_NATIVE`, read once, or `Typed` when
    /// it is not set. A value that names no mode is reported once on stderr, and
    /// `Typed` is used.
    pub fn from_env() -> Native {
        static MODE: std::sync::OnceLock<Native> = std::sync::OnceLock::new();
        *MODE.get_or_init(|| Native::from_value(std::env::var_os("RIFT_NATIVE").as_deref()))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Stop after this many instructions. `None` runs without a limit.
    pub max_steps: Option<u64>,
    /// Which code runs the program. The results are the same in every mode.
    pub native: Native,
}

impl Default for Limits {
    /// No step limit, and the mode from `Native::from_env`.
    fn default() -> Limits {
        Limits {
            max_steps: None,
            native: Native::from_env(),
        }
    }
}

/// What a run counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// How many times the run entered a native number loop.
    pub native_entries: u64,
    /// How many steps the run counted: backward jumps, calls, and prelude calls.
    pub steps: u64,
    /// How many calls entered a graph of number functions (one whose functions hold only
    /// numbers, `Bool`, and `Unit`) from outside it: from the bytecode interpreter, at
    /// the start of the run, or from a function of the typed form whose graph holds
    /// owned values, in the typed interpreter or in machine code.
    pub typed_entries: u64,
    /// How many of those ran as machine code.
    pub machine_entries: u64,
    /// How many calls went from the bytecode interpreter, or the start of the run, to a
    /// function of the typed form whose graph holds owned values.
    pub owned_entries: u64,
    /// How many of those ran as machine code, in `typed` mode.
    pub owned_machine_entries: u64,
    /// Whether the run's entry ran in the typed form, so the bytecode interpreter ran
    /// none of the program.
    pub entry_typed: bool,
}

/// One call's place on the value stack. Its slots start at `base`: the locals, then
/// room for the most operands the chunk holds. `top` is the absolute index of the next
/// operand slot; every slot from `top` up is `Unit`.
struct Frame<'w> {
    chunk: &'w Chunk,
    pc: usize,
    base: usize,
    top: usize,
}

fn wide(n: Num, v: i64) -> i128 {
    if n == Num::U64 {
        v as u64 as i128
    } else {
        v as i128
    }
}

fn fits(n: Num, v: i128) -> bool {
    match n {
        Num::I32 => (i32::MIN as i128..=i32::MAX as i128).contains(&v),
        Num::I64 => (i64::MIN as i128..=i64::MAX as i128).contains(&v),
        Num::U8 => (0..=u8::MAX as i128).contains(&v),
        Num::U32 => (0..=u32::MAX as i128).contains(&v),
        Num::U64 => (0..=u64::MAX as i128).contains(&v),
        Num::F64 => true,
    }
}

fn narrow(n: Num, v: i128) -> i64 {
    if n == Num::U64 {
        v as u64 as i64
    } else {
        v as i64
    }
}

fn arith(op: Op, n: Num, a: &Value, b: &Value) -> Result<Value, String> {
    if n == Num::F64 {
        let (x, y) = (a.as_f64(), b.as_f64());
        return Ok(Value::F64(match op {
            Op::Add(_) => x + y,
            Op::Sub(_) => x - y,
            Op::Mul(_) => x * y,
            Op::Div(_) => x / y,
            Op::Rem(_) => x % y,
            _ => unreachable!("not an arithmetic instruction"),
        }));
    }
    int_arith(arith_of(op), n, a.as_int(), b.as_int()).map(Value::Int)
}

/// Checked arithmetic on two integers of kind `n`, held as `Value::Int` holds them. The
/// stack instructions for the kinds other than `I64` and the typed interpreter use it.
pub(crate) fn int_arith(op: Arith, n: Num, a: i64, b: i64) -> Result<i64, String> {
    let (x, y) = (wide(n, a), wide(n, b));
    let (sym, r) = match op {
        Arith::Add => ("+", x.checked_add(y)),
        Arith::Sub => ("-", x.checked_sub(y)),
        Arith::Mul => ("*", x.checked_mul(y)),
        Arith::Div | Arith::Rem if y == 0 => return Err("division by zero".into()),
        Arith::Div => ("/", x.checked_div(y)),
        // The smallest value of a signed type has no remainder by -1 that the
        // machine operation defines; every signed width treats it as an overflow.
        Arith::Rem if y == -1 && matches!(n, Num::I32 | Num::I64) && !fits(n, -x) => ("%", None),
        Arith::Rem => ("%", x.checked_rem(y)),
    };
    match r {
        Some(v) if fits(n, v) => Ok(narrow(n, v)),
        _ => Err(format!(
            "integer overflow: the result of `{sym}` does not fit in {}",
            n.name()
        )),
    }
}

/// Checked negation of an integer of kind `n`, shared like `int_arith`.
pub(crate) fn int_neg(n: Num, a: i64) -> Result<i64, String> {
    let v = -wide(n, a);
    if !fits(n, v) {
        return Err(format!(
            "integer overflow: the result of `-` does not fit in {}",
            n.name()
        ));
    }
    Ok(narrow(n, v))
}

fn compare(op: Op, n: Num, a: &Value, b: &Value) -> bool {
    let rel = match op {
        Op::Lt(_) => Rel::Lt,
        Op::Le(_) => Rel::Le,
        Op::Gt(_) => Rel::Gt,
        Op::Ge(_) => Rel::Ge,
        _ => unreachable!("not a comparison"),
    };
    if n == Num::F64 {
        return holds(rel, a.as_f64(), b.as_f64());
    }
    int_holds(rel, n, a.as_int(), b.as_int())
}

/// Whether `a rel b` holds on two integers of kind `n`, held as `Value::Int` holds them.
/// A `U64` compares as unsigned.
pub(crate) fn int_holds(rel: Rel, n: Num, a: i64, b: i64) -> bool {
    holds(rel, wide(n, a), wide(n, b))
}

/// Checked `I64` arithmetic. The stack instructions and `Op::I64Bin` both use it, so
/// they stop with the same messages.
#[inline(always)]
pub(crate) fn i64_arith(op: Arith, a: i64, b: i64) -> Result<i64, &'static str> {
    let (r, overflow) = match op {
        Arith::Add => (
            a.checked_add(b),
            "integer overflow: the result of `+` does not fit in I64",
        ),
        Arith::Sub => (
            a.checked_sub(b),
            "integer overflow: the result of `-` does not fit in I64",
        ),
        Arith::Mul => (
            a.checked_mul(b),
            "integer overflow: the result of `*` does not fit in I64",
        ),
        Arith::Div | Arith::Rem if b == 0 => return Err("division by zero"),
        Arith::Div => (
            a.checked_div(b),
            "integer overflow: the result of `/` does not fit in I64",
        ),
        Arith::Rem => (
            a.checked_rem(b),
            "integer overflow: the result of `%` does not fit in I64",
        ),
    };
    r.ok_or(overflow)
}

/// Checked `I64` negation, shared like `i64_arith`.
#[inline(always)]
pub(crate) fn i64_neg(a: i64) -> Result<i64, &'static str> {
    a.checked_neg()
        .ok_or("integer overflow: the result of `-` does not fit in I64")
}

/// The operator of `Op::Add` through `Op::Rem`.
#[inline(always)]
fn arith_of(op: Op) -> Arith {
    match op {
        Op::Add(_) => Arith::Add,
        Op::Sub(_) => Arith::Sub,
        Op::Mul(_) => Arith::Mul,
        Op::Div(_) => Arith::Div,
        Op::Rem(_) => Arith::Rem,
        other => unreachable!("{other:?} is not an arithmetic instruction"),
    }
}

/// `F64` arithmetic follows IEEE rules and never stops the program.
#[inline(always)]
pub(crate) fn f64_arith(op: Arith, a: f64, b: f64) -> f64 {
    match op {
        Arith::Add => a + b,
        Arith::Sub => a - b,
        Arith::Mul => a * b,
        Arith::Div => a / b,
        Arith::Rem => a % b,
    }
}

/// Whether `a rel b` holds. For `F64`, a comparison with NaN is false except `Ne`.
#[inline(always)]
pub(crate) fn holds<T: PartialOrd>(rel: Rel, a: T, b: T) -> bool {
    match rel {
        Rel::Lt => a < b,
        Rel::Le => a <= b,
        Rel::Gt => a > b,
        Rel::Ge => a >= b,
        Rel::Eq => a == b,
        Rel::Ne => a != b,
    }
}

/// The number a typed instruction reads from `s`.
#[inline(always)]
fn num_at<'a>(stack: &'a [Value], base: usize, consts: &'a [Value], s: Src) -> &'a Value {
    if s.is_const() {
        &consts[s.index()]
    } else {
        &stack[base + s.index()]
    }
}

/// Writes a number into a slot that already holds a number, without dropping a value.
#[inline(always)]
fn set_int(slot: &mut Value, v: i64) {
    match slot {
        Value::Int(x) => *x = v,
        other => *other = Value::Int(v),
    }
}

#[inline(always)]
fn set_f64(slot: &mut Value, v: f64) {
    match slot {
        Value::F64(x) => *x = v,
        other => *other = Value::F64(v),
    }
}

/// The prelude functions the runtime implements, found once by name so a call
/// does not compare names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Builtin {
    TextOfInt,
    TextLength,
    TextSlice,
    TextFind,
    TextContains,
    TextStartsWith,
    TextEndsWith,
    TextSplit,
    TextJoin,
    TextTrim,
    TextReplace,
    TextUpper,
    TextLower,
    TextChars,
    TextCodes,
    TextOfCodes,
    IntOfText,
    F64OfText,
    TextOfF64,
    IntAddChecked,
    IntSubChecked,
    IntMulChecked,
    IntDivChecked,
    IntRemChecked,
    F64Round,
    F64Floor,
    F64Ceil,
    F64Abs,
    F64Sqrt,
    TextOfF64Fixed,
    F64OfInt,
    IntOfF64,
    ListLength,
    ListPush,
    ListSet,
    ListSlice,
    ListSort,
    ListSortByKeys,
    ListContains,
    ListIndexOf,
    ListReverse,
    ListInsert,
    ListRemove,
    ListRange,
    JsonParse,
    JsonText,
    MapEmpty,
    MapSize,
    MapGet,
    MapHas,
    MapSet,
    MapRemove,
    MapKeys,
    MapValues,
    ListConcat,
}

impl Builtin {
    fn of(name: &str) -> Option<Builtin> {
        Some(match name {
            "text_of_int" => Builtin::TextOfInt,
            "text_length" => Builtin::TextLength,
            "text_slice" => Builtin::TextSlice,
            "text_find" => Builtin::TextFind,
            "text_contains" => Builtin::TextContains,
            "text_starts_with" => Builtin::TextStartsWith,
            "text_ends_with" => Builtin::TextEndsWith,
            "text_split" => Builtin::TextSplit,
            "text_join" => Builtin::TextJoin,
            "text_trim" => Builtin::TextTrim,
            "text_replace" => Builtin::TextReplace,
            "text_upper" => Builtin::TextUpper,
            "text_lower" => Builtin::TextLower,
            "text_chars" => Builtin::TextChars,
            "text_codes" => Builtin::TextCodes,
            "text_of_codes" => Builtin::TextOfCodes,
            "int_of_text" => Builtin::IntOfText,
            "f64_of_text" => Builtin::F64OfText,
            "text_of_f64" => Builtin::TextOfF64,
            "int_add_checked" => Builtin::IntAddChecked,
            "int_sub_checked" => Builtin::IntSubChecked,
            "int_mul_checked" => Builtin::IntMulChecked,
            "int_div_checked" => Builtin::IntDivChecked,
            "int_rem_checked" => Builtin::IntRemChecked,
            "f64_round" => Builtin::F64Round,
            "f64_floor" => Builtin::F64Floor,
            "f64_ceil" => Builtin::F64Ceil,
            "f64_abs" => Builtin::F64Abs,
            "f64_sqrt" => Builtin::F64Sqrt,
            "text_of_f64_fixed" => Builtin::TextOfF64Fixed,
            "f64_of_int" => Builtin::F64OfInt,
            "int_of_f64" => Builtin::IntOfF64,
            "list_length" => Builtin::ListLength,
            "list_push" => Builtin::ListPush,
            "list_set" => Builtin::ListSet,
            "list_slice" => Builtin::ListSlice,
            "list_sort" => Builtin::ListSort,
            "list_sort_by_keys" => Builtin::ListSortByKeys,
            "list_contains" => Builtin::ListContains,
            "list_index_of" => Builtin::ListIndexOf,
            "list_reverse" => Builtin::ListReverse,
            "list_insert" => Builtin::ListInsert,
            "list_remove" => Builtin::ListRemove,
            "list_range" => Builtin::ListRange,
            "json_parse" => Builtin::JsonParse,
            "json_text" => Builtin::JsonText,
            "map_empty" => Builtin::MapEmpty,
            "map_size" => Builtin::MapSize,
            "map_get" => Builtin::MapGet,
            "map_has" => Builtin::MapHas,
            "map_set" => Builtin::MapSet,
            "map_remove" => Builtin::MapRemove,
            "map_keys" => Builtin::MapKeys,
            "map_values" => Builtin::MapValues,
            "list_concat" => Builtin::ListConcat,
            _ => return None,
        })
    }
}

/// Prelude functions without effects run here. Functions with effects go to the host.
/// How a prelude function runs, found once per run for each function called.
#[derive(Clone, Copy)]
pub(crate) enum Extern {
    /// It has effects: the host performs it.
    Effect,
    Builtin(Builtin),
    /// No implementation; calling it is an error.
    Missing,
}

pub(crate) fn resolve_extern(ws: &Workspace, func: SymbolId) -> Extern {
    let name = ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
    match &ws.ifaces[func as usize] {
        Some(Iface::Function(sig)) if sig.effects.0 != 0 => Extern::Effect,
        Some(Iface::Function(_)) => Builtin::of(name).map_or(Extern::Missing, Extern::Builtin),
        _ => Extern::Missing,
    }
}

/// `args` holds the arguments; the call may take them, and the caller clears it after.
/// The bytecode's `CallExtern` and the typed interpreter's both run here.
pub(crate) fn call_extern(
    ws: &Workspace,
    func: SymbolId,
    kind: Extern,
    args: &mut Vec<Value>,
    types: &[Ty],
    host: &mut dyn Host,
) -> Result<Value, String> {
    let name = || ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
    let builtin = match kind {
        Extern::Builtin(b) => b,
        Extern::Missing => return Err(format!("the runtime has no function `{}`", name())),
        Extern::Effect => {
            let Some(Iface::Function(sig)) = &ws.ifaces[func as usize] else {
                return Err(format!("`{}` is not a function", name()));
            };
            // A replay trace can hold anything, so check the value before the program
            // uses it.
            let v = host.effect(name(), args)?;
            if !has_type(ws, &v, &sig.ret, 0) {
                return Err(format!(
                    "effect `{}` returned a value that does not have its return type",
                    name()
                ));
            }
            return Ok(v);
        }
    };
    match builtin {
        Builtin::TextOfInt => Ok(Value::text(&args[0].as_int().to_string())),
        Builtin::TextLength => {
            let (s, ascii) = args[0].as_text_ascii();
            Ok(Value::Int(text::length(s, ascii) as i64))
        }
        Builtin::TextSlice => {
            let (s, ascii) = args[0].as_text_ascii();
            text::slice(s, ascii, args[1].as_int(), args[2].as_int())
        }
        Builtin::TextFind => {
            let (s, ascii) = args[0].as_text_ascii();
            Ok(text::find(s, ascii, args[1].as_text()))
        }
        Builtin::TextContains => Ok(Value::Bool(args[0].as_text().contains(args[1].as_text()))),
        Builtin::TextStartsWith => Ok(Value::Bool(
            args[0].as_text().starts_with(args[1].as_text()),
        )),
        Builtin::TextEndsWith => Ok(Value::Bool(args[0].as_text().ends_with(args[1].as_text()))),
        Builtin::TextSplit => {
            let (s, ascii) = args[0].as_text_ascii();
            text::split(s, ascii, args[1].as_text())
        }
        Builtin::TextJoin => Ok(text::join(args[0].as_list().values(), args[1].as_text())),
        Builtin::TextTrim => {
            let (s, ascii) = args[0].as_text_ascii();
            Ok(text::part(s.trim(), ascii))
        }
        Builtin::TextReplace => {
            let (s, ascii) = args[0].as_text_ascii();
            text::replace(s, ascii, args[1].as_text(), args[2].as_text())
        }
        Builtin::TextUpper | Builtin::TextLower => {
            let (s, ascii) = args[0].as_text_ascii();
            Ok(text::case(s, ascii, builtin == Builtin::TextUpper))
        }
        Builtin::TextChars => Ok(text::chars(args[0].as_text())),
        Builtin::TextCodes => Ok(text::codes(args[0].as_text())),
        Builtin::TextOfCodes => text::of_codes(args[0].as_list()),
        Builtin::IntOfText => Ok(text::parse_int(args[0].as_text())),
        Builtin::F64OfText => Ok(text::parse_f64(args[0].as_text())),
        Builtin::TextOfF64 => Ok(text::of_f64(args[0].as_f64())),
        Builtin::IntAddChecked
        | Builtin::IntSubChecked
        | Builtin::IntMulChecked
        | Builtin::IntDivChecked
        | Builtin::IntRemChecked => {
            let (a, b) = (args[0].as_int(), args[1].as_int());
            let r = match builtin {
                Builtin::IntAddChecked => a.checked_add(b),
                Builtin::IntSubChecked => a.checked_sub(b),
                Builtin::IntMulChecked => a.checked_mul(b),
                Builtin::IntDivChecked => a.checked_div(b),
                _ => a.checked_rem(b),
            };
            Ok(match r {
                Some(v) => Value::variant(0, vec![Value::Int(v)]),
                None => Value::variant(1, Vec::new()),
            })
        }
        Builtin::F64Round => number_builtin(tir::Builtin::F64Round, &args[0]),
        Builtin::F64Floor => number_builtin(tir::Builtin::F64Floor, &args[0]),
        Builtin::F64Ceil => number_builtin(tir::Builtin::F64Ceil, &args[0]),
        Builtin::F64Abs => number_builtin(tir::Builtin::F64Abs, &args[0]),
        Builtin::F64Sqrt => number_builtin(tir::Builtin::F64Sqrt, &args[0]),
        Builtin::TextOfF64Fixed => {
            let decimals = args[1].as_int();
            if !(0..=17).contains(&decimals) {
                return Err(format!(
                    "text_of_f64_fixed needs 0 to 17 decimals, but got {decimals}"
                ));
            }
            let text = format!("{:.*}", decimals as usize, args[0].as_f64());
            // `-0.4` with no decimals is `0`, not `-0`.
            let all_zero = text.bytes().all(|b| matches!(b, b'-' | b'0' | b'.'));
            Ok(Value::text(if all_zero {
                text.trim_start_matches('-')
            } else {
                &text
            }))
        }
        Builtin::F64OfInt => number_builtin(tir::Builtin::F64OfInt, &args[0]),
        Builtin::IntOfF64 => number_builtin(tir::Builtin::IntOfF64, &args[0]),
        Builtin::ListLength => Ok(Value::Int(args[0].as_list().len() as i64)),
        Builtin::ListPush => {
            let item = args.pop().expect("list_push takes two values");
            let mut list = args.pop().expect("list_push takes two values").into_list();
            list.push(item);
            Ok(Value::List(list))
        }
        Builtin::ListSet => {
            let item = args.pop().expect("list_set takes three values");
            let index = args.pop().expect("list_set takes three values").as_int();
            let mut list = args.pop().expect("list_set takes three values").into_list();
            let i = in_list(index, list.len())?;
            list.set(i, item);
            Ok(Value::List(list))
        }
        Builtin::ListSlice => {
            let end = args[2].as_int();
            let start = args[1].as_int();
            let list = args[0].as_list();
            let len = list.len() as i64;
            if start < 0 || end < start || end > len {
                return Err(format!(
                    "list_slice from {start} to {end} is outside the list (length {len})"
                ));
            }
            Ok(Value::List(list.slice(start as usize, end as usize)))
        }
        Builtin::ListSort => {
            let elem = types.first().expect("the checker records list_sort's type");
            let mut list = args.pop().expect("list_sort takes one value").into_list();
            sort(ws, elem, &mut list);
            Ok(Value::List(list))
        }
        Builtin::ListSortByKeys => {
            let key_ty = types
                .get(1)
                .expect("the checker records list_sort_by_keys's types");
            let keys = args
                .pop()
                .expect("list_sort_by_keys takes two values")
                .into_list();
            let items = args
                .pop()
                .expect("list_sort_by_keys takes two values")
                .into_list();
            if keys.len() != items.len() {
                return Err(format!(
                    "list_sort_by_keys needs one key per item, but has {} keys for {} items",
                    keys.len(),
                    items.len()
                ));
            }
            let keys: Vec<Value> = keys.iter().collect();
            let mut order: Vec<usize> = (0..items.len()).collect();
            // Stable: items with equal keys keep their order.
            order.sort_by(|&a, &b| self::order(ws, key_ty, &keys[a], &keys[b]));
            Ok(Value::List(
                order
                    .into_iter()
                    .map(|i| items.get(i).expect("the order holds positions in the list"))
                    .collect(),
            ))
        }
        Builtin::ListContains => Ok(Value::Bool(position(args[0].as_list(), &args[1]).is_some())),
        Builtin::ListIndexOf => Ok(match position(args[0].as_list(), &args[1]) {
            Some(i) => Value::variant(0, vec![Value::Int(i as i64)]),
            None => Value::variant(1, Vec::new()),
        }),
        Builtin::ListReverse => {
            let mut list = args
                .pop()
                .expect("list_reverse takes one value")
                .into_list();
            list.reverse();
            Ok(Value::List(list))
        }
        Builtin::ListInsert => {
            let item = args.pop().expect("list_insert takes three values");
            let index = args.pop().expect("list_insert takes three values").as_int();
            let mut list = args
                .pop()
                .expect("list_insert takes three values")
                .into_list();
            // `index` may equal the length: the item goes at the end.
            let i = in_list(index, list.len() + 1).map_err(|_| {
                format!(
                    "list_insert at {index} is outside the list (length {})",
                    list.len()
                )
            })?;
            list.insert(i, item);
            Ok(Value::List(list))
        }
        Builtin::ListRemove => {
            let index = args.pop().expect("list_remove takes two values").as_int();
            let mut list = args
                .pop()
                .expect("list_remove takes two values")
                .into_list();
            let i = in_list(index, list.len())?;
            list.remove(i);
            Ok(Value::List(list))
        }
        Builtin::ListRange => {
            let (start, end) = (args[0].as_int(), args[1].as_int());
            match Items::try_int_range(start, end) {
                Some(items) => Ok(Value::List(items)),
                None => Err(format!(
                    "list_range from {start} to {end} needs more memory than there is"
                )),
            }
        }
        Builtin::JsonParse => Ok(json_value::parse(args[0].as_text())),
        Builtin::JsonText => Ok(json_value::to_text(&args[0])),
        Builtin::MapEmpty => Ok(Value::Map(Map::default())),
        Builtin::MapSize => Ok(Value::Int(args[0].as_map().len() as i64)),
        Builtin::MapGet => {
            let key = Key(args.pop().expect("map_get takes two values"));
            Ok(match args[0].as_map().get(&key) {
                Some(v) => Value::variant(0, vec![v.clone()]),
                None => Value::variant(1, Vec::new()),
            })
        }
        Builtin::MapHas => {
            let key = Key(args.pop().expect("map_has takes two values"));
            Ok(Value::Bool(args[0].as_map().get(&key).is_some()))
        }
        Builtin::MapSet => {
            let value = args.pop().expect("map_set takes three values");
            let key = Key(args.pop().expect("map_set takes three values"));
            let mut map = args.pop().expect("map_set takes three values").into_map();
            map.make_mut().insert(key, value);
            Ok(Value::Map(map))
        }
        Builtin::MapRemove => {
            let key = Key(args.pop().expect("map_remove takes two values"));
            let mut map = args.pop().expect("map_remove takes two values").into_map();
            // Removing a missing key leaves the map as it is, without a copy.
            if map.get(&key).is_some() {
                map.make_mut().remove(&key);
            }
            Ok(Value::Map(map))
        }
        Builtin::MapKeys => Ok(Value::List(
            args[0].as_map().iter().map(|(k, _)| k.clone()).collect(),
        )),
        Builtin::MapValues => Ok(Value::List(
            args[0].as_map().iter().map(|(_, v)| v.clone()).collect(),
        )),
        Builtin::ListConcat => {
            let second = args
                .pop()
                .expect("list_concat takes two values")
                .into_list();
            let mut first = args
                .pop()
                .expect("list_concat takes two values")
                .into_list();
            first.extend(&second);
            Ok(Value::List(first))
        }
    }
}

/// The prelude functions on numbers without effects. `call_extern` and the typed
/// interpreter both run them here.
pub(crate) fn number_builtin(b: tir::Builtin, arg: &Value) -> Result<Value, String> {
    Ok(match b {
        tir::Builtin::F64Round => Value::F64(arg.as_f64().round()),
        tir::Builtin::F64Floor => Value::F64(arg.as_f64().floor()),
        tir::Builtin::F64Ceil => Value::F64(arg.as_f64().ceil()),
        tir::Builtin::F64Abs => Value::F64(arg.as_f64().abs()),
        tir::Builtin::F64Sqrt => Value::F64(arg.as_f64().sqrt()),
        tir::Builtin::F64OfInt => Value::F64(arg.as_int() as f64),
        tir::Builtin::IntOfF64 => return text::int_of_f64(arg.as_f64()),
    })
}

/// Counts one step. A program runs without end only through a backward jump or a call,
/// so those are the only places that count. `Machine::count_step` and the typed
/// interpreter use it.
#[inline(always)]
pub(crate) fn take_step(steps: &mut u64, max_steps: u64) -> Result<(), String> {
    *steps += 1;
    if *steps > max_steps {
        return Err(format!("the program ran more than {max_steps} steps"));
    }
    Ok(())
}

/// Whether a call may start while `live` frames are running.
#[inline(always)]
pub(crate) fn check_nesting(live: usize) -> Result<(), String> {
    if live >= MAX_FRAMES {
        return Err(format!(
            "stack overflow: more than {MAX_FRAMES} nested calls"
        ));
    }
    Ok(())
}

/// A run-time error with a call stack of `total` frames, where `frame(0)` is the
/// innermost. A deep stack keeps its innermost `TRAP_INNER_FRAMES` frames and its
/// outermost `TRAP_OUTER_FRAMES`.
pub(crate) fn shortened_trap(
    message: String,
    total: usize,
    frame: impl Fn(usize) -> (SymbolId, Span),
) -> Trap {
    let kept = TRAP_INNER_FRAMES + TRAP_OUTER_FRAMES;
    if total <= kept {
        return Trap {
            message,
            frames: (0..total).map(frame).collect(),
            omitted: 0,
        };
    }
    Trap {
        message,
        frames: (0..TRAP_INNER_FRAMES)
            .chain(total - TRAP_OUTER_FRAMES..total)
            .map(frame)
            .collect(),
        omitted: total - kept,
    }
}

/// Sorts `list`, whose elements have type `t`, by `order`. The sort is stable.
fn sort(ws: &Workspace, t: &Ty, list: &mut Items) {
    // A flat list sorts its words with the order `order` gives their values. Elements that
    // order as equal there are the same bits, so an unstable sort gives the same list.
    match (unnamed(ws, t), list.view_mut()) {
        (_, ViewMut::Values(items)) => items.sort_by(|a, b| order(ws, t, a, b)),
        (Ty::Int(IntKind::U64), ViewMut::Ints(words)) => words.sort_unstable_by_key(|&n| n as u64),
        (Ty::Int(_), ViewMut::Ints(words)) => words.sort_unstable(),
        (Ty::F64, ViewMut::F64s(words)) => words.sort_unstable_by(|x, y| f64_order(*x, *y)),
        (Ty::Bool, ViewMut::Bools(words)) => {
            let falses = words.iter().filter(|b| !**b).count();
            words[..falses].fill(false);
            words[falses..].fill(true);
        }
        _ => {
            let mut items: Vec<Value> = list.iter().collect();
            items.sort_by(|a, b| order(ws, t, a, b));
            *list = Items::from(items);
        }
    }
}

/// The type under the nominal types `t` names, if any.
fn unnamed<'a>(ws: &'a Workspace, mut t: &'a Ty) -> &'a Ty {
    while let Ty::Named(id, _) = t {
        match &ws.ifaces[*id as usize] {
            Some(Iface::Nominal { inner }) => t = inner,
            _ => break,
        }
    }
    t
}

/// -inf up to inf, with -0.0 before 0.0, then every NaN whatever its sign.
fn f64_order(x: f64, y: f64) -> std::cmp::Ordering {
    x.is_nan().cmp(&y.is_nan()).then(x.total_cmp(&y))
}

/// The position of the first element of `list` equal to `item`. A flat list compares
/// words: integers by value, `F64` with `==` (a NaN equals nothing, `-0.0` equals `0.0`),
/// as `Value`'s equality does.
fn position(list: &Items, item: &Value) -> Option<usize> {
    match (list.view(), item) {
        (View::Values(items), item) => items.iter().position(|v| v == item),
        (View::Ints(words), Value::Int(n)) => words.iter().position(|w| w == n),
        (View::F64s(words), Value::F64(f)) => words.iter().position(|w| w == f),
        (View::Bools(words), Value::Bool(b)) => words.iter().position(|w| w == b),
        _ => list.iter().position(|v| v == *item),
    }
}

/// How two values of type `t` order. The checker allows `list_sort` only on `Bool`,
/// `Text`, numbers, and nominal types over those.
fn order(ws: &Workspace, t: &Ty, a: &Value, b: &Value) -> std::cmp::Ordering {
    match t {
        Ty::Int(IntKind::U64) => (a.as_int() as u64).cmp(&(b.as_int() as u64)),
        Ty::Int(_) => a.as_int().cmp(&b.as_int()),
        Ty::F64 => f64_order(a.as_f64(), b.as_f64()),
        // UTF-8 byte order is code point order.
        Ty::Text => a.as_text().cmp(b.as_text()),
        Ty::Bool => a.as_bool().cmp(&b.as_bool()),
        Ty::Named(id, _) => match &ws.ifaces[*id as usize] {
            Some(Iface::Nominal { inner }) => order(ws, inner, a, b),
            other => panic!("cannot order values of {other:?}; the checker should prevent this"),
        },
        other => panic!("cannot order values of {other:?}; the checker should prevent this"),
    }
}

/// The bytecode of `func`, from this run's table, or from the workspace on its first call.
fn chunk_of<'w>(
    chunks: &mut [Option<&'w Chunk>],
    ws: &'w Workspace,
    func: SymbolId,
) -> Option<&'w Chunk> {
    let slot = &mut chunks[func as usize];
    if slot.is_none() {
        *slot = ws.chunk_ref(func);
    }
    *slot
}

/// Whether `func` is a prelude function the runtime implements.
fn is_extern(ws: &Workspace, func: SymbolId) -> bool {
    matches!(&ws.ifaces[func as usize], Some(Iface::Function(sig)) if sig.is_extern)
}

/// The position `index` in a list of `len` elements, or the error that stops the program.
fn in_list(index: i64, len: usize) -> Result<usize, String> {
    if index < 0 || index as u64 >= len as u64 {
        return Err(format!("index {index} is outside the list (length {len})"));
    }
    Ok(index as usize)
}

/// What a call of the function value `f` runs: a prelude function that the runtime
/// implements, or the body of a named function or of a function value. `call_value`
/// and the typed interpreter decide it here.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ValueTarget {
    /// Called through `call_extern`, with no type arguments.
    Extern(SymbolId),
    Body(Callee),
}

pub(crate) fn value_target(ws: &Workspace, f: &Func) -> ValueTarget {
    match f.0.callee {
        Callee::Named(func) if is_extern(ws, func) => ValueTarget::Extern(func),
        callee => ValueTarget::Body(callee),
    }
}

/// `Op::ListTakeAt`: the element of `list` at `index`, moved out, which leaves `Unit` in
/// its place. The list is copied first when something else refers to it. The typed
/// interpreter uses it too.
pub(crate) fn list_take_at(list: &mut Value, index: i64) -> Result<Value, String> {
    let Value::List(list) = list else {
        panic!("list_update of a value that is not a list; the checker should prevent this");
    };
    let i = in_list(index, list.len())?;
    Ok(list.take(i))
}

/// `Op::ListPutAt`: stores `value` in `list` at `index`, which `list_take_at` checked.
pub(crate) fn list_put_at(list: &mut Value, index: i64, value: Value) {
    let Value::List(list) = list else {
        panic!("list_update of a value that is not a list; the checker should prevent this");
    };
    list.put(index as usize, value);
}

/// `Op::MapTakeAt`: the value of `map` for `key`, moved out, which leaves `Unit` in its
/// place, or `default` when the key is new. The map is copied first when something else
/// refers to it. The typed interpreter uses it too.
pub(crate) fn map_take_at(map: &mut Value, key: &Key, default: Value) -> Value {
    let Value::Map(map) = map else {
        panic!("map_update of a value that is not a map; the checker should prevent this");
    };
    match map.make_mut().value_mut(key) {
        Some(slot) => std::mem::replace(slot, Value::Unit),
        None => default,
    }
}

/// `Op::MapPutAt`: stores `value` for `key`; a new key goes last.
pub(crate) fn map_put_at(map: &mut Value, key: Key, value: Value) {
    let Value::Map(map) = map else {
        panic!("map_update of a value that is not a map; the checker should prevent this");
    };
    map.make_mut().insert(key, value);
}

/// `Op::Index`: the element of `list` at `index`, or the error that stops the program.
/// The typed interpreter uses it too.
#[inline(always)]
pub(crate) fn list_item(list: &Value, index: i64) -> Result<Value, String> {
    let items = list.as_list();
    let i = in_list(index, items.len())?;
    Ok(items.get(i).expect("in_list checked the index"))
}

/// `Op::Concat`: the text `a` followed by `b`. The typed interpreter uses it too.
pub(crate) fn concat(a: &Value, b: &Value) -> Value {
    let ((x, xa), (y, ya)) = (a.as_text_ascii(), b.as_text_ascii());
    let mut s = String::with_capacity(x.len() + y.len());
    s.push_str(x);
    s.push_str(y);
    Value::text_of(s, xa && ya)
}

/// `Op::CompareText`: whether `a rel b` holds on two texts. UTF-8 byte order is code
/// point order. The typed interpreter uses it too.
pub(crate) fn compare_text(rel: Rel, a: &Value, b: &Value) -> bool {
    let (x, y) = (a.as_text(), b.as_text());
    match rel {
        Rel::Lt => x < y,
        Rel::Le => x <= y,
        Rel::Gt => x > y,
        Rel::Ge => x >= y,
        Rel::Eq => x == y,
        Rel::Ne => x != y,
    }
}

/// Whether `v` is a value of type `t`.
fn has_type(ws: &Workspace, v: &Value, t: &Ty, depth: usize) -> bool {
    if depth > 256 {
        return false;
    }
    let each = |vals: &[Value], tys: &[Ty], args: &[Ty]| {
        vals.len() == tys.len()
            && vals
                .iter()
                .zip(tys)
                .all(|(v, t)| has_type(ws, v, &subst(t, args), depth + 1))
    };
    match (t, v) {
        (Ty::Error | Ty::Param(_), _) => true,
        (Ty::Unit, Value::Unit) | (Ty::Bool, Value::Bool(_)) | (Ty::Text, Value::Text(_)) => true,
        (Ty::F64, Value::F64(_)) => true,
        (Ty::Int(k), Value::Int(i)) => match k {
            IntKind::I64 | IntKind::U64 => true,
            IntKind::I32 => i32::try_from(*i).is_ok(),
            IntKind::U8 => u8::try_from(*i).is_ok(),
            IntKind::U32 => u32::try_from(*i).is_ok(),
        },
        (Ty::Option(x), Value::Variant(0, Some(vals))) => each(vals, std::slice::from_ref(x), &[]),
        (Ty::Option(_), Value::Variant(1, None)) => true,
        (Ty::Result(a, _), Value::Variant(0, Some(vals))) => {
            each(vals, std::slice::from_ref(a), &[])
        }
        (Ty::Result(_, b), Value::Variant(1, Some(vals))) => {
            each(vals, std::slice::from_ref(b), &[])
        }
        // A function value from outside the program is never accepted; no effect
        // returns one.
        (Ty::Fn(_), Value::Func(_)) => false,
        (Ty::List(t), Value::List(items)) => items.iter().all(|v| has_type(ws, &v, t, depth + 1)),
        (Ty::Map(k, t), Value::Map(m)) => m
            .iter()
            .all(|(key, v)| has_type(ws, key, k, depth + 1) && has_type(ws, v, t, depth + 1)),
        (Ty::Named(id, args), v) => match (&ws.ifaces[*id as usize], v) {
            (Some(Iface::Nominal { inner }), v) => has_type(ws, v, inner, depth + 1),
            (Some(Iface::Record { fields, .. }), Value::Record(vals)) => {
                let tys: Vec<Ty> = fields.iter().map(|(_, t)| t.clone()).collect();
                each(vals, &tys, args)
            }
            (Some(Iface::Union { variants, .. }), Value::Variant(tag, vals)) => variants
                .get(*tag as usize)
                .is_some_and(|(_, tys)| each(vals.as_deref().unwrap_or(&[]), tys, args)),
            _ => false,
        },
        _ => false,
    }
}

/// `MakeRecord`: a record of `fields`, in declaration order.
#[inline(always)]
pub fn make_record<I>(fields: I) -> Value
where
    I: IntoIterator<Item = Value>,
    I::IntoIter: ExactSizeIterator,
{
    Value::Record(Fields::from_exact(fields))
}

/// `Field` and `FieldLocal`: a copy of field `index` of `record`.
#[inline(always)]
pub fn field(record: &Value, index: u16) -> Value {
    match record {
        Value::Record(fields) => fields[index as usize].clone(),
        other => panic!("field of {other:?}; the checker should prevent this"),
    }
}

/// `TakeField`: field `index` of `record`, moved out when nothing else refers to the
/// record, which leaves `Unit` in the field; else a copy.
#[inline(always)]
pub fn take_field(record: &mut Value, index: u16) -> Value {
    match record {
        Value::Record(fields) => match fields.get_mut() {
            Some(values) => std::mem::replace(&mut values[index as usize], Value::Unit),
            None => fields[index as usize].clone(),
        },
        other => panic!("field of {other:?}; the checker should prevent this"),
    }
}

/// `UpdateRecord`: `base` with each of `values` written at its field in `positions`.
/// The record changes in place when nothing else refers to it; else a copy changes.
pub fn update_record(base: Value, values: impl Iterator<Item = Value>, positions: &[u16]) -> Value {
    let Value::Record(mut fields) = base else {
        panic!("record update of {base:?}; the checker should prevent this");
    };
    if fields.get_mut().is_none() {
        // Shared: change a copy.
        fields = Fields::from_exact(fields.iter().cloned());
    }
    let slots = fields.get_mut().expect("a new copy has one reference");
    for (value, &pos) in values.zip(positions.iter()) {
        slots[pos as usize] = value;
    }
    Value::Record(fields)
}

/// `MakeVariant`: the case `tag` with `values`. A case without values allocates
/// nothing.
#[inline(always)]
pub fn make_variant<I>(tag: u16, values: I) -> Value
where
    I: IntoIterator<Item = Value>,
    I::IntoIter: ExactSizeIterator,
{
    let values = values.into_iter();
    if values.len() == 0 {
        Value::Variant(tag, None)
    } else {
        Value::Variant(tag, Some(Fields::from_exact(values)))
    }
}

/// `TagIs`, `TagIsLocal`, and `JumpUnlessTag`: whether `v` is the case `tag`.
#[inline(always)]
pub fn tag_is(v: &Value, tag: u16) -> bool {
    matches!(v, Value::Variant(t, _) if *t == tag)
}

/// `Payload` and `PayloadLocal`: a copy of value `index` of the case `v`.
#[inline(always)]
pub fn payload(v: &Value, index: u16) -> Value {
    match v {
        Value::Variant(_, Some(values)) => values[index as usize].clone(),
        other => panic!("payload of {other:?}; the checker should prevent this"),
    }
}

/// `Eq` and `Ne`: whether `a rel b` holds by `Value`'s `==`. `rel` is `Eq` or `Ne`.
#[inline(always)]
pub fn values_hold(rel: Rel, a: &Value, b: &Value) -> bool {
    match rel {
        Rel::Eq => a == b,
        Rel::Ne => a != b,
        _ => unreachable!("only numbers and text are ordered"),
    }
}

/// `ErrMade`: the `Err` `err` was made at `at`, so the run's last `Err` path starts
/// again there.
pub fn err_made(path: &mut Option<ErrorPath>, err: &Value, at: (SymbolId, Span)) {
    *path = Some(ErrorPath {
        value: err.clone(),
        made: Some(at),
        passed: Vec::new(),
        omitted: 0,
    });
}

/// `ErrPassed`: a `?` at `at` returns the `Err` `err`. An `Err` that is not the run's
/// last one, such as one a prelude function written in Rust made, starts a path with no
/// `made` position.
pub fn err_passed(path: &mut Option<ErrorPath>, err: &Value, at: (SymbolId, Span)) {
    match path {
        Some(p) if p.is_for(err) => p.pass(at),
        slot => {
            *slot = Some(ErrorPath {
                value: err.clone(),
                made: None,
                passed: vec![at],
                omitted: 0,
            });
        }
    }
}

/// The function of a frame and the span of the instruction it ran last.
fn at(f: &Frame) -> (SymbolId, Span) {
    let i =
        f.pc.saturating_sub(1)
            .min(f.chunk.spans.len().saturating_sub(1));
    (
        f.chunk.symbol,
        f.chunk.spans.get(i).copied().unwrap_or_default(),
    )
}

fn trap(message: String, cur: &Frame, frames: &[Frame]) -> Trap {
    let n = frames.len();
    shortened_trap(message, n + 1, |i| {
        if i == 0 { at(cur) } else { at(&frames[n - i]) }
    })
}

/// How machine code stopped, with the frames `shortened_trap` reports: the innermost
/// `TRAP_INNER_FRAMES` and the outermost `TRAP_OUTER_FRAMES`.
fn machine_stop(s: native::Stopped) -> tir::run::Stop {
    let n = s.count;
    let first = n.min(TRAP_INNER_FRAMES);
    let last = n.saturating_sub(TRAP_OUTER_FRAMES).max(first);
    let mut frames: Vec<(SymbolId, Span)> = (0..first).map(|i| s.frame(i)).collect();
    frames.extend((last..n).map(|i| s.frame(i)));
    tir::run::Stop {
        message: s.message,
        frames,
        hidden: last - first,
    }
}

/// The machine code for a call of function `f` of the typed form, with a stack large
/// enough for it, or `None` when the call runs in the typed interpreter: the mode is not
/// `typed`, or `f`'s graph has no machine code. The workspace keeps the code.
fn machine_code<'w, 's>(
    ws: &'w Workspace,
    machine: bool,
    stack: &'s mut native::RunStack,
    f: &tir::Func,
) -> Option<(&'w native::TypedCode, &'s mut native::Stack)> {
    if !machine {
        return None;
    }
    let code = ws.typed_code(f.symbol)?;
    Some((code, stack.get(code.stack_size())?))
}

/// What a run keeps for native code: the slot array, reused for each entry, and how many
/// times the run entered native code.
#[derive(Default)]
struct NativeRun {
    words: Vec<u64>,
    entries: u64,
}

/// Runs the native loop of `chunk` that starts at `pc`, when there is one. `locals` are
/// the frame's slots, and `budget` is how many more steps the run may count. Returns
/// where the native code stopped and the steps it counted. `None` when the loop has no
/// native code, for example because there was no executable memory.
///
/// Native code never reads or writes a `Value`: the slots are copied into `run.words`
/// as 64-bit words and the slots the loop can write are copied back. A slot holding
/// anything but a number of its kind enters as 0.
#[inline(never)]
fn enter_native(
    chunk: &Chunk,
    pc: usize,
    locals: &mut [Value],
    run: &mut NativeRun,
    budget: u64,
) -> Option<native::Exit> {
    let l = chunk
        .native
        .get_or_init(|| native::Loops::build(&chunk.code, &chunk.consts))
        .at(pc)?;
    run.entries += 1;
    let words = &mut run.words;
    words.clear();
    words.extend(
        l.slots
            .iter()
            .map(|s| match (s.kind, &locals[s.slot as usize]) {
                (native::Kind::I64, Value::Int(i)) => *i as u64,
                (native::Kind::F64, Value::F64(f)) => f.to_bits(),
                _ => 0,
            }),
    );
    let exit = l.run(words, budget);
    for (s, &w) in l.slots.iter().zip(words.iter()) {
        if s.written {
            let slot = &mut locals[s.slot as usize];
            match s.kind {
                native::Kind::I64 => set_int(slot, w as i64),
                native::Kind::F64 => set_f64(slot, f64::from_bits(w)),
            }
        }
    }
    Some(exit)
}

/// Runs `entry` with `args`. The workspace must have no errors.
pub fn run(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    host: &mut dyn Host,
    limits: Limits,
) -> Result<Value, Trap> {
    let mut m = Machine::new(ws, entry, args, host, limits)?;
    m.run()
}

/// Like `run`, and also returns what the run counted.
pub fn run_with_stats(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    host: &mut dyn Host,
    limits: Limits,
) -> (Result<Value, Trap>, Stats) {
    let mut m = match Machine::new(ws, entry, args, host, limits) {
        Ok(m) => m,
        Err(trap) => return (Err(trap), Stats::default()),
    };
    let result = m.run();
    let typed = m.typed.as_deref();
    let stats = Stats {
        native_entries: m.native_run.entries,
        steps: m.steps,
        typed_entries: typed.map_or(0, |t| t.entries + t.interpreter.entries),
        machine_entries: typed.map_or(0, |t| t.machine_entries),
        owned_entries: typed.map_or(0, |t| t.owned_entries),
        owned_machine_entries: typed.map_or(0, |t| t.owned_machine_entries),
        entry_typed: typed.is_some_and(|t| t.entry_typed),
    };
    (result, stats)
}

/// Like `run`, and also returns the last `Err` the run made, when it made one.
pub fn run_with_error_path(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    host: &mut dyn Host,
    limits: Limits,
) -> (Result<Value, Trap>, Option<ErrorPath>) {
    let mut m = match Machine::new(ws, entry, args, host, limits) {
        Ok(m) => m,
        Err(trap) => return (Err(trap), None),
    };
    let result = m.run();
    (result, m.error_path.take())
}

/// How machine code for functions stopped: the entry returned this value, the program
/// stopped with this error, or a runtime function caught this panic.
pub(crate) enum NativeExit {
    Returned(Value),
    Trapped(Trap),
    Panicked(Box<dyn std::any::Any + Send>),
}

/// The whole state of one run: the value stack, the frames, and what the run has
/// found and counted so far. Nothing in it is tied to a thread.
pub struct Machine<'w, 'h> {
    ws: &'w Workspace,
    host: &'h mut dyn Host,
    stack: Vec<Value>,
    /// The callers of the current frame, outermost first.
    frames: Vec<Frame<'w>>,
    cur: Frame<'w>,
    steps: u64,
    max_steps: u64,
    /// Whether number loops run as native code.
    loops: bool,
    /// Whether every function runs as machine code.
    functions: bool,
    /// How machine code stopped, for `run` to report. Boxed, so it adds one word to
    /// `Machine`, which the interpreter loop uses on every instruction.
    native_exit: Option<Box<NativeExit>>,
    /// How each prelude function runs, found the first time it is called.
    externs: Vec<Option<Extern>>,
    /// Each function's bytecode, found in the store the first time it is called.
    chunks: Vec<Option<&'w Chunk>>,
    /// The arguments of a prelude call, reused so a call does not allocate.
    scratch: Vec<Value>,
    native_run: NativeRun,
    /// The last `Err` the run made, if any.
    error_path: Option<ErrorPath>,
    /// The address of the current frame's slot 0, as a number. Function code loads it
    /// into a register (`FRAME_ADDRESS_OFFSET`); `sync_frame_address` keeps it right.
    frame_address: usize,
    /// The state for number functions in `tir` and `typed` mode, else `None`. Boxed, so
    /// it adds one word to `Machine`.
    typed: Option<Box<Typed<'w>>>,
}

/// What a run in `tir` or `typed` mode keeps for the typed form.
struct Typed<'w> {
    numbers: tir::NumberFunctions<'w>,
    /// The entry's typed form when the whole run is in the typed form, until `run`
    /// starts it.
    entry: Option<&'w tir::Func>,
    interpreter: tir::run::Interpreter,
    /// Whether number functions run as machine code where they have it (`typed` mode).
    machine: bool,
    /// The stack machine code runs on, taken the first time the run needs it and reused
    /// for every call after.
    stack: native::RunStack,
    /// The error of the typed call that stopped the program, with the bytecode frames
    /// of its callers, until `Machine::trap` reports it.
    pending: Option<Trap>,
    /// How many calls from the bytecode interpreter, or the start of the run, entered a
    /// graph of number functions (`Stats::typed_entries`).
    entries: u64,
    /// How many calls entered a graph of number functions as machine code.
    machine_entries: u64,
    /// `Stats::owned_entries`.
    owned_entries: u64,
    /// `Stats::owned_machine_entries`.
    owned_machine_entries: u64,
    /// `Stats::entry_typed`.
    entry_typed: bool,
}

/// Where `Machine::frame_address` is inside a `Machine`, for function code.
pub(crate) const FRAME_ADDRESS_OFFSET: usize =
    std::mem::offset_of!(Machine<'static, 'static>, frame_address);

/// The bytecode of a frame that has none: the first frame of a run whose entry runs in the
/// typed form. The interpreter never runs it.
fn no_code() -> &'static Chunk {
    static NO_CODE: OnceLock<Chunk> = OnceLock::new();
    NO_CODE.get_or_init(|| Chunk {
        symbol: 0,
        code: Vec::new(),
        spans: Vec::new(),
        consts: Vec::new(),
        messages: Vec::new(),
        types: Vec::new(),
        updates: Vec::new(),
        nparams: 0,
        nlocals: 0,
        lambdas: Vec::new(),
        examples: Vec::new(),
        native: OnceLock::new(),
        func_code: OnceLock::new(),
        depths: native::depth::Depths::default(),
    })
}

fn no_frames(message: String) -> Trap {
    Trap {
        message,
        frames: Vec::new(),
        omitted: 0,
    }
}

fn wrong_count(takes: usize, given: usize) -> Trap {
    no_frames(format!(
        "the entry takes {takes} argument(s), but {given} were given"
    ))
}

impl<'w, 'h> Machine<'w, 'h> {
    /// A machine about to run `entry` with `args`. In `tir` and `typed` mode, when the
    /// entry qualifies (`NumberFunctions::entry`), the whole run is in the typed form and
    /// no function's bytecode is built. Otherwise the machine is about to run the first
    /// instruction of the entry's bytecode, as `new_bytecode` makes it.
    pub fn new(
        ws: &'w Workspace,
        entry: SymbolId,
        args: Vec<Value>,
        host: &'h mut dyn Host,
        limits: Limits,
    ) -> Result<Machine<'w, 'h>, Trap> {
        if matches!(limits.native, Native::Tir | Native::Typed) {
            let mut numbers = tir::NumberFunctions::new(ws);
            if let Some(f) = numbers.entry(entry) {
                if args.len() != f.params.len() {
                    return Err(wrong_count(f.params.len(), args.len()));
                }
                let mut stack: Vec<Value> = Vec::with_capacity(1024);
                stack.extend(args);
                let top = stack.len();
                let mut m = Machine::with_frame(ws, host, limits, stack, no_code(), top);
                let typed = m
                    .typed
                    .as_mut()
                    .expect("`tir` and `typed` mode keep the typed state");
                typed.numbers = numbers;
                typed.entry = Some(f);
                return Ok(m);
            }
        }
        Machine::new_bytecode(ws, entry, args, host, limits)
    }

    /// A machine about to run the first instruction of the bytecode of `entry` with
    /// `args`. In `tir` and `typed` mode the functions it calls that qualify run in the
    /// typed form, as in a run whose entry does not qualify.
    pub fn new_bytecode(
        ws: &'w Workspace,
        entry: SymbolId,
        args: Vec<Value>,
        host: &'h mut dyn Host,
        limits: Limits,
    ) -> Result<Machine<'w, 'h>, Trap> {
        let chunk = ws
            .chunk_ref(entry)
            .ok_or_else(|| no_frames("the entry is not a function with a body".into()))?;
        if args.len() != chunk.nparams as usize {
            return Err(wrong_count(chunk.nparams as usize, args.len()));
        }
        let mut stack: Vec<Value> = Vec::with_capacity(1024);
        stack.extend(args);
        stack.resize(frame_size(chunk), Value::Unit);
        let top = chunk.nlocals as usize;
        Ok(Machine::with_frame(ws, host, limits, stack, chunk, top))
    }

    /// A machine whose first frame runs `chunk` on `stack`, with its operands from `top`.
    fn with_frame(
        ws: &'w Workspace,
        host: &'h mut dyn Host,
        limits: Limits,
        stack: Vec<Value>,
        chunk: &'w Chunk,
        top: usize,
    ) -> Machine<'w, 'h> {
        let frame_address = stack.as_ptr() as usize;
        Machine {
            ws,
            host,
            stack,
            frames: Vec::new(),
            cur: Frame {
                chunk,
                pc: 0,
                base: 0,
                top,
            },
            steps: 0,
            max_steps: limits.max_steps.unwrap_or(u64::MAX),
            loops: matches!(limits.native, Native::Loops | Native::Functions),
            functions: limits.native == Native::Functions,
            native_exit: None,
            externs: vec![None; ws.headers.len()],
            chunks: vec![None; ws.headers.len()],
            scratch: Vec::with_capacity(8),
            native_run: NativeRun::default(),
            error_path: None,
            frame_address,
            typed: matches!(limits.native, Native::Tir | Native::Typed).then(|| {
                Box::new(Typed {
                    numbers: tir::NumberFunctions::new(ws),
                    entry: None,
                    interpreter: tir::run::Interpreter::default(),
                    machine: limits.native == Native::Typed,
                    stack: native::RunStack::default(),
                    pending: None,
                    entries: 0,
                    machine_entries: 0,
                    owned_entries: 0,
                    owned_machine_entries: 0,
                    entry_typed: false,
                })
            }),
        }
    }

    /// The run-time error `message` at the current instruction, with the call stack.
    /// When a call to the typed interpreter just stopped with `message`, it is that
    /// call's error, with the typed frames inside the bytecode ones.
    pub fn trap(&mut self, message: String) -> Trap {
        if let Some(t) = self.typed.as_mut().and_then(|t| t.pending.take()) {
            debug_assert_eq!(t.message, message);
            return t;
        }
        trap(message, &self.cur, &self.frames)
    }

    /// Puts `v` in the next operand slot.
    #[inline(always)]
    fn push(&mut self, v: Value) {
        self.stack[self.cur.top] = v;
        self.cur.top += 1;
    }

    /// Takes the top operand out and leaves `Unit` in its slot.
    #[inline(always)]
    fn pop(&mut self) -> Value {
        self.cur.top -= 1;
        std::mem::replace(&mut self.stack[self.cur.top], Value::Unit)
    }

    /// The top operand, changed in place.
    #[inline(always)]
    fn last_mut(&mut self) -> &mut Value {
        &mut self.stack[self.cur.top - 1]
    }

    /// Takes the top `n` operands out, in order, and leaves `Unit` in their slots.
    #[inline(always)]
    fn take_top(&mut self, n: usize) -> impl ExactSizeIterator<Item = Value> + '_ {
        self.cur.top -= n;
        let from = self.cur.top;
        self.stack[from..from + n].iter_mut().map(take_unit)
    }

    /// Starts a frame for `chunk` whose first argument is at `base`. The caller's
    /// operands end at `base`, or just below it for a call of a function value.
    fn push_frame(&mut self, chunk: &'w Chunk, base: usize, caller_top: usize) {
        let end = base + frame_size(chunk);
        if self.stack.len() < end {
            self.stack.resize(end, Value::Unit);
        }
        self.cur.top = caller_top;
        let callee = Frame {
            chunk,
            pc: 0,
            base,
            top: base + chunk.nlocals as usize,
        };
        self.frames.push(std::mem::replace(&mut self.cur, callee));
    }

    /// Runs until the entry returns or the program stops. When `new` found that the
    /// entry runs in the typed form, the bytecode interpreter runs none of the program.
    pub fn run(&mut self) -> Result<Value, Trap> {
        if let Some(f) = self.typed.as_mut().and_then(|t| t.entry.take()) {
            return self.run_typed_entry(f);
        }
        if self.functions
            && let Some(result) = native::run_functions(self)
        {
            return result;
        }
        self.interpret()
    }

    /// Runs the whole program in the typed form, from entry `f`, whose arguments are the
    /// first slots of the stack. Ends as `ret` does when the entry returns.
    #[inline(never)]
    fn run_typed_entry(&mut self, f: &'w tir::Func) -> Result<Value, Trap> {
        if let Some(t) = self.typed.as_mut() {
            t.entry_typed = true;
        }
        let top = self.cur.base + f.params.len();
        self.cur.top = top;
        let result = match self.typed_call(f, 0, 1) {
            Ok(v) => v,
            Err(stop) => {
                return Err(shortened_trap(stop.message.clone(), stop.count(), |i| {
                    stop.frame(i)
                }));
            }
        };
        self.host.finish().map_err(|message| Trap {
            message,
            frames: Vec::new(),
            omitted: 0,
        })?;
        Ok(result)
    }

    /// Runs in the interpreter, from the next instruction, until the entry returns or
    /// the program stops.
    fn interpret(&mut self) -> Result<Value, Trap> {
        // The next instruction's index and the current frame's code stay in locals. `pc`
        // goes back to `self.cur.pc` before anything that reads it: a call, a return,
        // native code, and building a trap.
        let mut pc = self.cur.pc;
        let mut code: &'w [Op] = &self.cur.chunk.code;
        // The value of a step that succeeded, or the run stops with the step's message.
        macro_rules! check {
            ($step:expr) => {
                match $step {
                    Ok(v) => v,
                    Err(m) => {
                        self.cur.pc = pc;
                        return Err(self.trap(m));
                    }
                }
            };
        }
        loop {
            self.check_depth(pc);
            let op = code[pc];
            pc += 1;
            match op {
                Op::Jump(t) => {
                    // Only a loop's `Jump` goes backward: the compiler patches every other
                    // jump to a later instruction.
                    if (t as usize) < pc {
                        check!(self.count_step());
                    }
                    pc = t as usize;
                }
                Op::JumpNative(t) => {
                    self.cur.pc = pc;
                    check!(self.jump_native(t));
                    pc = self.cur.pc;
                }
                Op::JumpIfFalse(t) | Op::JumpIfTrue(t) => {
                    if self.branch(op) {
                        pc = t as usize;
                    }
                }
                Op::JumpUnlessI64 { target, .. } => {
                    if self.branch(op) {
                        pc = target as usize;
                    }
                }
                // The conditional jumps that the benchmarks run most test their condition
                // with the same helper as `branch`.
                Op::JumpUnlessTag { slot, tag, target } => {
                    if !self.has_tag(slot, tag) {
                        pc = target as usize;
                    }
                }
                Op::JumpUnlessI64L { rel, a, b, target } => {
                    if !self.i64_holds(rel, a, b) {
                        pc = target as usize;
                    }
                }
                Op::JumpUnlessF64L { rel, a, b, target } => {
                    if !self.f64_holds(rel, a, b) {
                        pc = target as usize;
                    }
                }
                // The hottest instructions in the benchmarks. Each does what `do_op` does,
                // through the same helper.
                Op::Load(s) => self.load(s),
                Op::Store(s) => self.store(s),
                Op::Take(s) => self.take(s),
                Op::Const(i) => self.konst(i),
                Op::I64Bin { op, dst, a, b } => check!(self.i64_bin(op, dst, a, b)),
                Op::F64Bin { op, dst, a, b } => self.f64_bin(op, dst, a, b),
                Op::FieldLocal { slot, index } => self.field_local(slot, index),
                Op::Add(Num::I64) => check!(self.i64_top(Arith::Add)),
                Op::Add(Num::F64) => self.f64_top(Arith::Add),
                Op::Sub(Num::F64) => self.f64_top(Arith::Sub),
                Op::Index => check!(self.index()),
                Op::CallExtern { func, argc, types } => {
                    check!(self.call_builtin(func, argc, types))
                }
                // They record the position of the instruction, which is `pc - 1`, so
                // `self.cur.pc` is brought up to date first.
                Op::ErrMade => {
                    self.cur.pc = pc;
                    self.err_made();
                }
                Op::ErrPassed => {
                    self.cur.pc = pc;
                    self.err_passed();
                }
                Op::Call { func, argc } => {
                    self.cur.pc = pc;
                    check!(self.call(func, argc));
                    // The callee's first instruction, or the next one here when the typed
                    // interpreter ran the call.
                    pc = self.cur.pc;
                    code = &self.cur.chunk.code;
                }
                Op::CallValue(argc) => {
                    self.cur.pc = pc;
                    check!(self.call_value(argc));
                    pc = self.cur.pc;
                    code = &self.cur.chunk.code;
                }
                Op::Return => {
                    self.cur.pc = pc;
                    if let Some(v) = check!(self.ret()) {
                        return Ok(v);
                    }
                    pc = self.cur.pc;
                    code = &self.cur.chunk.code;
                }
                _ => check!(self.do_op(op)),
            }
        }
    }

    /// In a debug build, panics when the operand count differs from the depth the
    /// compiler computed before instruction `pc` of the current frame.
    #[inline(always)]
    pub(crate) fn check_depth(&self, pc: usize) {
        debug_assert_eq!(
            self.cur.top - self.cur.base - self.cur.chunk.nlocals as usize,
            self.cur.chunk.depths.before[pc] as usize,
            "the operand count differs from the computed depth before instruction {} ({:?}) of symbol {}",
            pc,
            self.cur.chunk.code[pc],
            self.cur.chunk.symbol
        );
    }

    /// The address of the current frame's slot 0.
    #[inline(always)]
    fn current_frame_address(&self) -> usize {
        self.stack.as_ptr().wrapping_add(self.cur.base) as usize
    }

    /// Sets `frame_address` to the current frame's slot 0. Every runtime function of
    /// function code calls it before it returns, since a call, a return, or a larger
    /// stack changes the address.
    #[inline(always)]
    pub(crate) fn sync_frame_address(&mut self) {
        self.frame_address = self.current_frame_address();
    }

    /// In a debug build, panics when `frame_address` is not the current frame's slot 0.
    /// Function code stores its frame register there before each runtime call in a
    /// debug build, so this finds a place where the code did not load it again.
    #[inline(always)]
    pub(crate) fn check_frame_address(&self) {
        debug_assert_eq!(
            self.frame_address,
            self.current_frame_address(),
            "the frame register is out of date at instruction {} of symbol {}",
            self.cur.pc,
            self.cur.chunk.symbol
        );
    }

    /// Records how machine code stopped. Only the runtime functions call it.
    pub(crate) fn set_native_exit(&mut self, exit: NativeExit) {
        self.native_exit = Some(Box::new(exit));
    }

    /// How machine code stopped, taken out.
    pub(crate) fn take_native_exit(&mut self) -> Option<NativeExit> {
        self.native_exit.take().map(|exit| *exit)
    }

    /// The chunk of the current frame. Plan 033's machine code and tests that run a
    /// program one instruction at a time use it to fetch the next instruction.
    pub fn chunk(&self) -> &'w Chunk {
        self.cur.chunk
    }

    /// The index of the next instruction in the current frame.
    pub fn pc(&self) -> usize {
        self.cur.pc
    }

    /// Sets the index of the next instruction in the current frame. A caller that runs
    /// instructions itself sets it past each instruction before it runs it, as the
    /// interpreter does, so a run-time error reports that instruction.
    pub fn set_pc(&mut self, pc: usize) {
        self.cur.pc = pc;
    }

    /// Counts one step. A program runs without end only through a backward jump or a
    /// call, so those are the only places that count. Plan 033 uses it.
    #[inline(always)]
    pub fn count_step(&mut self) -> Result<(), String> {
        take_step(&mut self.steps, self.max_steps)
    }

    /// `Op::Jump`: goes to `target`, and counts a step when the jump goes backward.
    /// Plan 033 uses it.
    #[inline(always)]
    pub fn jump(&mut self, target: u32) -> Result<(), String> {
        // Only a loop's `Jump` goes backward: the compiler patches every other jump to a
        // later instruction.
        if (target as usize) < self.cur.pc {
            self.count_step()?;
        }
        self.cur.pc = target as usize;
        Ok(())
    }

    /// `Op::JumpNative`, the backward jump that closes a number loop. The loop's first
    /// pass ran in the interpreter; the rest run as native code when the loop has it.
    /// Native code stops before any instruction that would stop the program, and the
    /// interpreter then runs that instruction. Plan 033 uses it.
    #[inline(always)]
    pub fn jump_native(&mut self, target: u32) -> Result<(), String> {
        self.count_step()?;
        self.cur.pc = target as usize;
        if self.loops
            && let Some(exit) = enter_native(
                self.cur.chunk,
                self.cur.pc,
                &mut self.stack[self.cur.base..],
                &mut self.native_run,
                self.max_steps - self.steps,
            )
        {
            self.steps += exit.steps;
            self.cur.pc = exit.pc as usize;
        }
        Ok(())
    }

    /// Tests the condition of a conditional jump: `JumpIfFalse`, `JumpIfTrue`,
    /// `JumpUnlessI64`, `JumpUnlessTag`, `JumpUnlessI64L`, or `JumpUnlessF64L`. Pops the
    /// operands the instruction pops and returns whether to jump to its target. Plan 033
    /// uses it.
    #[inline(always)]
    pub fn branch(&mut self, op: Op) -> bool {
        match op {
            Op::JumpIfFalse(_) => !self.pop().as_bool(),
            Op::JumpIfTrue(_) => self.pop().as_bool(),
            Op::JumpUnlessI64 { rel, .. } => {
                let b = self.pop().as_int();
                let a = self.pop().as_int();
                !holds(rel, a, b)
            }
            Op::JumpUnlessTag { slot, tag, .. } => !self.has_tag(slot, tag),
            Op::JumpUnlessI64L { rel, a, b, .. } => !self.i64_holds(rel, a, b),
            Op::JumpUnlessF64L { rel, a, b, .. } => !self.f64_holds(rel, a, b),
            other => unreachable!("{other:?} is not a conditional jump"),
        }
    }

    /// Whether the variant in local `slot` has case `tag`.
    #[inline(always)]
    fn has_tag(&self, slot: u32, tag: u16) -> bool {
        tag_is(&self.stack[self.cur.base + slot as usize], tag)
    }

    /// Whether `a rel b` holds on the `I64`s in locals or constants.
    #[inline(always)]
    fn i64_holds(&self, rel: Rel, a: Src, b: Src) -> bool {
        let consts = &self.cur.chunk.consts;
        let x = num_at(&self.stack, self.cur.base, consts, a).as_int();
        let y = num_at(&self.stack, self.cur.base, consts, b).as_int();
        holds(rel, x, y)
    }

    /// Whether `a rel b` holds on the `F64`s in locals or constants.
    #[inline(always)]
    fn f64_holds(&self, rel: Rel, a: Src, b: Src) -> bool {
        let consts = &self.cur.chunk.consts;
        let x = num_at(&self.stack, self.cur.base, consts, a).as_f64();
        let y = num_at(&self.stack, self.cur.base, consts, b).as_f64();
        holds(rel, x, y)
    }

    /// `Op::Call`: counts a step and starts a frame for `func`, whose arguments are the
    /// top `argc` operands. The next instruction is the callee's first. In `tir` mode a
    /// number function runs at once in the typed interpreter, its result is pushed, and
    /// the next instruction is the one after the call. Plan 033 uses it.
    #[inline(always)]
    pub fn call(&mut self, func: SymbolId, argc: u16) -> Result<(), String> {
        self.count_step()?;
        check_nesting(self.frames.len() + 1)?;
        // The arguments become the callee's first locals where they are.
        let base = self.cur.top - argc as usize;
        if self.typed.is_some()
            && let Some(f) = self.number_function(func)
        {
            return self.call_typed(f, base, base);
        }
        let Some(chunk) = chunk_of(&mut self.chunks, self.ws, func) else {
            return Err(format!("`{}` has no body", self.ws.qualified_name(func)));
        };
        self.push_frame(chunk, base, base);
        Ok(())
    }

    /// The typed form of `func` when this run is in `tir` or `typed` mode and `func` and
    /// every function it can call have one.
    fn number_function(&mut self, func: SymbolId) -> Option<&'w tir::Func> {
        self.typed.as_mut()?.numbers.get(func)
    }

    /// Runs function `f` of the typed form on the operands from `from` to the top, which
    /// it takes, and puts the result at `result`, the new top. The steps and the nested
    /// calls carry over in both directions. When the program stops, the error gets the
    /// bytecode frames of the callers outside the typed ones, and waits in
    /// `Typed::pending` for `trap`.
    #[inline(never)]
    fn call_typed(&mut self, f: &'w tir::Func, from: usize, result: usize) -> Result<(), String> {
        let n = self.frames.len();
        let outcome = self.typed_call(f, from, n + 2);
        match outcome {
            Ok(v) => {
                self.cur.top = result;
                self.push(v);
                Ok(())
            }
            Err(stop) => {
                self.cur.top = result;
                let inner = stop.count();
                let message = stop.message.clone();
                let trap = shortened_trap(message.clone(), inner + n + 1, |i| {
                    if i < inner {
                        stop.frame(i)
                    } else if i == inner {
                        at(&self.cur)
                    } else {
                        at(&self.frames[n - (i - inner)])
                    }
                });
                if let Some(t) = self.typed.as_mut() {
                    t.pending = Some(trap);
                }
                Err(message)
            }
        }
    }

    /// Runs function `f` of the typed form on the operands from `from` to the top, which
    /// it takes, with `depth` frames running including its own. Its graph runs as machine
    /// code in `typed` mode when it has it; else it runs in the typed interpreter, which
    /// runs the calls it makes into graphs of number functions as machine code the same
    /// way.
    fn typed_call(
        &mut self,
        f: &'w tir::Func,
        from: usize,
        depth: usize,
    ) -> Result<Value, tir::run::Stop> {
        let mut typed = self
            .typed
            .take()
            .expect("only `tir` and `typed` mode call the typed form");
        let mut args: Vec<Value> = self.stack[from..self.cur.top]
            .iter_mut()
            .map(take_unit)
            .collect();
        self.cur.top = from;
        let mut counters = tir::run::Counters {
            steps: self.steps,
            max_steps: self.max_steps,
            depth,
        };
        let Typed {
            numbers,
            interpreter,
            machine,
            stack,
            entries,
            machine_entries,
            owned_entries,
            owned_machine_entries,
            ..
        } = &mut *typed;
        let numbers = &*numbers;
        let ws = self.ws;
        let number_graph = numbers.answer(f.symbol).holds_only_numbers();
        if number_graph {
            *entries += 1;
        } else {
            *owned_entries += 1;
        }
        let outcome = match machine_code(ws, *machine, stack, f) {
            Some((code, stack)) => {
                if number_graph {
                    *machine_entries += 1;
                } else {
                    *owned_machine_entries += 1;
                }
                // The calls inside the code that enter a graph of number functions.
                let mut inner = 0;
                let outside = native::Outside {
                    ws,
                    host: &mut *self.host,
                    error_path: &mut self.error_path,
                };
                let r = native::run_typed(
                    code,
                    f.symbol,
                    &mut args,
                    stack,
                    &mut counters,
                    &mut inner,
                    outside,
                );
                *entries += inner;
                *machine_entries += inner;
                Some(r.map_err(machine_stop))
            }
            None => None,
        };
        let outcome = match outcome {
            Some(outcome) => outcome,
            None => {
                let mut values = Vec::new();
                let mut call = |g: &'w tir::Func,
                                words: &[u64],
                                counters: &mut tir::run::Counters,
                                host: &mut dyn Host| {
                    let (code, stack) = machine_code(ws, *machine, stack, g)?;
                    *machine_entries += 1;
                    values.clear();
                    let kinds = g.params.iter().map(|&p| g.kind(p));
                    values.extend(kinds.zip(words).map(|(k, &w)| tir::run::value(k, w)));
                    // A graph of number functions makes no entries of its own, and holds
                    // no `Err`, so its `Err` path stays empty.
                    let mut inner = 0;
                    let mut no_path = None;
                    let outside = native::Outside {
                        ws,
                        host,
                        error_path: &mut no_path,
                    };
                    let r = native::run_typed(
                        code,
                        g.symbol,
                        &mut values,
                        stack,
                        counters,
                        &mut inner,
                        outside,
                    );
                    Some(r.map(|v| tir::run::word(&v)).map_err(machine_stop))
                };
                let mut env = tir::run::Env {
                    ws,
                    host: &mut *self.host,
                    numbers,
                    counters,
                    machine: Some(&mut call),
                    error_path: &mut self.error_path,
                };
                let r = interpreter.call(f, args, &mut env);
                counters = env.counters;
                r
            }
        };
        self.steps = counters.steps;
        self.typed = Some(typed);
        outcome
    }

    /// `Op::CallValue`: counts a step and calls the function value below the top `argc`
    /// operands. A prelude function runs at once and its result is pushed; so does a
    /// number function in `tir` mode. Any other function gets a frame, and the next
    /// instruction is its first. Plan 033 uses it.
    pub fn call_value(&mut self, argc: u16) -> Result<(), String> {
        self.count_step()?;
        check_nesting(self.frames.len() + 1)?;
        // The function value is below the arguments. Its slot becomes the caller's next
        // operand slot, where the result goes.
        let at = self.cur.top - argc as usize - 1;
        let Value::Func(f) = std::mem::replace(&mut self.stack[at], Value::Unit) else {
            panic!("called a value that is not a function; the checker should prevent this");
        };
        let base = at + 1;
        let callee = match value_target(self.ws, &f) {
            ValueTarget::Extern(func) => {
                let kind = *self.externs[func as usize]
                    .get_or_insert_with(|| resolve_extern(self.ws, func));
                self.scratch
                    .extend(self.stack[base..self.cur.top].iter_mut().map(take_unit));
                self.cur.top = at;
                let r = call_extern(self.ws, func, kind, &mut self.scratch, &[], &mut *self.host);
                self.scratch.clear();
                self.push(r?);
                return Ok(());
            }
            ValueTarget::Body(callee) => callee,
        };
        if self.typed.is_some()
            && let Callee::Named(func) = callee
            && let Some(tf) = self.number_function(func)
        {
            return self.call_typed(tf, base, at);
        }
        let chunk = match callee {
            Callee::Named(func) => match chunk_of(&mut self.chunks, self.ws, func) {
                Some(chunk) => chunk,
                None => return Err(format!("`{}` has no body", self.ws.qualified_name(func))),
            },
            Callee::Lambda { owner, index } => match chunk_of(&mut self.chunks, self.ws, owner) {
                Some(chunk) => &*chunk.lambdas[index as usize],
                None => return Err(format!("`{}` has no body", self.ws.qualified_name(owner))),
            },
        };
        self.push_frame(chunk, base, at);
        // The captured values follow the arguments.
        let held = base + argc as usize;
        for (slot, v) in self.stack[held..].iter_mut().zip(f.0.captures.iter()) {
            *slot = v.clone();
        }
        Ok(())
    }

    /// `Op::Return`. The top operand is the result. The frame's locals and any other
    /// operands, which a `?` inside an argument list leaves, are released: every slot
    /// from the frame's base up is `Unit` afterward. The result goes to the caller's
    /// next operand slot, and `None` comes back. When the entry returns, the host
    /// finishes and the result comes back. Plan 033 uses it.
    #[inline(always)]
    pub fn ret(&mut self) -> Result<Option<Value>, String> {
        let v = self.pop();
        self.stack[self.cur.base..self.cur.top].fill(Value::Unit);
        match self.frames.pop() {
            Some(caller) => {
                self.cur = caller;
                self.push(v);
                Ok(None)
            }
            None => {
                self.host.finish()?;
                Ok(Some(v))
            }
        }
    }

    // The instructions below run in `do_op`, and the hottest of them also as their own
    // arms in `run`, so the loop does not dispatch twice. Both call these.

    #[inline(always)]
    pub(crate) fn konst(&mut self, i: u32) {
        self.push(self.cur.chunk.consts[i as usize].clone());
    }

    #[inline(always)]
    pub(crate) fn load(&mut self, slot: u32) {
        self.push(self.stack[self.cur.base + slot as usize].clone());
    }

    #[inline(always)]
    pub(crate) fn take(&mut self, slot: u32) {
        let v = take_unit(&mut self.stack[self.cur.base + slot as usize]);
        self.push(v);
    }

    #[inline(always)]
    pub(crate) fn store(&mut self, slot: u32) {
        let v = self.pop();
        self.stack[self.cur.base + slot as usize] = v;
    }

    /// `I64` arithmetic on the top two operands, without widening to 128 bits.
    #[inline(always)]
    pub(crate) fn i64_top(&mut self, op: Arith) -> Result<(), String> {
        let b = self.pop().as_int();
        let top = self.last_mut();
        *top = Value::Int(i64_arith(op, top.as_int(), b)?);
        Ok(())
    }

    /// `F64` arithmetic on the top two operands. It never fails, so the top operand is
    /// updated in place.
    #[inline(always)]
    pub(crate) fn f64_top(&mut self, op: Arith) {
        let b = self.pop().as_f64();
        let top = self.last_mut();
        *top = Value::F64(f64_arith(op, top.as_f64(), b));
    }

    #[inline(always)]
    pub(crate) fn field_local(&mut self, slot: u32, index: u16) {
        let v = field(&self.stack[self.cur.base + slot as usize], index);
        self.push(v);
    }

    #[inline(always)]
    pub(crate) fn i64_bin(&mut self, op: Arith, dst: u16, a: Src, b: Src) -> Result<(), String> {
        let consts = &self.cur.chunk.consts;
        let x = num_at(&self.stack, self.cur.base, consts, a).as_int();
        let y = num_at(&self.stack, self.cur.base, consts, b).as_int();
        set_int(
            &mut self.stack[self.cur.base + dst as usize],
            i64_arith(op, x, y)?,
        );
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn f64_bin(&mut self, op: Arith, dst: u16, a: Src, b: Src) {
        let consts = &self.cur.chunk.consts;
        let x = num_at(&self.stack, self.cur.base, consts, a).as_f64();
        let y = num_at(&self.stack, self.cur.base, consts, b).as_f64();
        set_f64(
            &mut self.stack[self.cur.base + dst as usize],
            f64_arith(op, x, y),
        );
    }

    /// `Op::CallExtern`: counts a step and runs a prelude function on the top `argc`
    /// operands.
    #[inline(always)]
    pub(crate) fn call_builtin(
        &mut self,
        func: SymbolId,
        argc: u16,
        types: u32,
    ) -> Result<(), String> {
        self.count_step()?;
        let kind =
            *self.externs[func as usize].get_or_insert_with(|| resolve_extern(self.ws, func));
        let from = self.cur.top - argc as usize;
        self.scratch
            .extend(self.stack[from..self.cur.top].iter_mut().map(take_unit));
        self.cur.top = from;
        let types = self
            .cur
            .chunk
            .types
            .get(types as usize)
            .map_or(&[][..], |t| t);
        let r = call_extern(
            self.ws,
            func,
            kind,
            &mut self.scratch,
            types,
            &mut *self.host,
        );
        self.scratch.clear();
        self.push(r?);
        Ok(())
    }

    /// `Op::ErrMade`: the `Err` on top was made at the instruction before `pc`. The
    /// caller has set `self.cur.pc` past the instruction.
    fn err_made(&mut self) {
        err_made(
            &mut self.error_path,
            &self.stack[self.cur.top - 1],
            at(&self.cur),
        );
    }

    /// `Op::ErrPassed`: a `?` at the instruction before `pc` returns the `Err` on top.
    /// An `Err` that is not the run's last one, such as one a prelude function written
    /// in Rust made, starts a path with no `made` position.
    fn err_passed(&mut self) {
        err_passed(
            &mut self.error_path,
            &self.stack[self.cur.top - 1],
            at(&self.cur),
        );
    }

    /// `Op::MakeList`: the list of the top `n` values. Not inlined into `do_op`, whose
    /// code for the other instructions is faster without it.
    #[inline(never)]
    fn make_list(&mut self, n: usize) {
        let items: Items = self.take_top(n).collect();
        self.push(Value::List(items));
    }

    #[inline(always)]
    pub(crate) fn index(&mut self) -> Result<(), String> {
        let index = self.pop().as_int();
        let list = self.pop();
        let item = list_item(&list, index)?;
        self.push(item);
        Ok(())
    }

    /// Runs one instruction that does not jump, call, or return. `Err` is the message
    /// of a run-time error; `trap` adds the call stack. The interpreter loop calls it,
    /// and plan 033's machine code calls it for the instructions it does not translate.
    #[inline(always)]
    pub fn do_op(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::Const(i) => self.konst(i),
            Op::Unit => self.push(Value::Unit),
            Op::True => self.push(Value::Bool(true)),
            Op::False => self.push(Value::Bool(false)),
            Op::Load(s) => self.load(s),
            Op::Take(s) => self.take(s),
            Op::Store(s) => self.store(s),
            Op::Pop => {
                self.pop();
            }
            Op::DropOperands => {
                let operands = self.cur.base + self.cur.chunk.nlocals as usize;
                self.stack[operands..self.cur.top].fill(Value::Unit);
                self.cur.top = operands;
            }
            Op::Dup => self.push(self.stack[self.cur.top - 1].clone()),
            // `I64`, the common case: checked 64-bit arithmetic on the top of the stack,
            // without widening to 128 bits.
            Op::Add(Num::I64)
            | Op::Sub(Num::I64)
            | Op::Mul(Num::I64)
            | Op::Div(Num::I64)
            | Op::Rem(Num::I64) => self.i64_top(arith_of(op))?,
            Op::Lt(Num::I64) | Op::Le(Num::I64) | Op::Gt(Num::I64) | Op::Ge(Num::I64) => {
                let b = self.pop().as_int();
                let top = self.last_mut();
                let a = top.as_int();
                *top = Value::Bool(match op {
                    Op::Lt(_) => a < b,
                    Op::Le(_) => a <= b,
                    Op::Gt(_) => a > b,
                    _ => a >= b,
                });
            }
            // `F64` follows IEEE rules: no errors, so the top of the stack is updated in
            // place.
            Op::Add(Num::F64)
            | Op::Sub(Num::F64)
            | Op::Mul(Num::F64)
            | Op::Div(Num::F64)
            | Op::Rem(Num::F64) => self.f64_top(arith_of(op)),
            Op::Add(n) | Op::Sub(n) | Op::Mul(n) | Op::Div(n) | Op::Rem(n) => {
                let b = self.pop();
                let a = self.pop();
                let v = arith(op, n, &a, &b)?;
                self.push(v);
            }
            Op::Neg(Num::I64) => {
                let top = self.last_mut();
                match i64_neg(top.as_int()) {
                    Ok(v) => *top = Value::Int(v),
                    Err(m) => return Err(m.to_string()),
                }
            }
            Op::Neg(n) => {
                let a = self.pop();
                if n == Num::F64 {
                    self.push(Value::F64(-a.as_f64()));
                } else {
                    self.push(Value::Int(int_neg(n, a.as_int())?));
                }
            }
            Op::Lt(n) | Op::Le(n) | Op::Gt(n) | Op::Ge(n) => {
                let b = self.pop();
                let a = self.pop();
                self.push(Value::Bool(compare(op, n, &a, &b)));
            }
            Op::Eq | Op::Ne => {
                let b = self.pop();
                let a = self.pop();
                let rel = if op == Op::Eq { Rel::Eq } else { Rel::Ne };
                self.push(Value::Bool(values_hold(rel, &a, &b)));
            }
            Op::Not => {
                let a = self.pop();
                self.push(Value::Bool(!a.as_bool()));
            }
            Op::Concat => {
                let b = self.pop();
                let a = self.pop();
                self.push(concat(&a, &b));
            }
            Op::CompareText(rel) => {
                let b = self.pop();
                let a = self.pop();
                self.push(Value::Bool(compare_text(rel, &a, &b)));
            }
            Op::EqInt | Op::NeInt => {
                let b = self.pop().as_int();
                let top = self.last_mut();
                let same = top.as_int() == b;
                *top = Value::Bool(if op == Op::EqInt { same } else { !same });
            }
            Op::TagIsLocal { slot, tag } => {
                let is = self.has_tag(slot, tag);
                self.push(Value::Bool(is));
            }
            Op::PayloadLocal { slot, index } => {
                let v = payload(&self.stack[self.cur.base + slot as usize], index);
                self.push(v);
            }
            Op::FieldLocal { slot, index } => self.field_local(slot, index),
            Op::AddLocal { slot, konst } => {
                let k = self.cur.chunk.consts[konst as usize].as_int();
                let local = &mut self.stack[self.cur.base + slot as usize];
                match local.as_int().checked_add(k) {
                    Some(v) => *local = Value::Int(v),
                    None => {
                        return Err(
                            "integer overflow: the result of `+` does not fit in I64".to_string()
                        );
                    }
                }
            }
            Op::I64Bin { op, dst, a, b } => self.i64_bin(op, dst, a, b)?,
            Op::F64Bin { op, dst, a, b } => self.f64_bin(op, dst, a, b),
            Op::I64Neg { dst, a } => {
                let x = num_at(&self.stack, self.cur.base, &self.cur.chunk.consts, a).as_int();
                match i64_neg(x) {
                    Ok(v) => set_int(&mut self.stack[self.cur.base + dst as usize], v),
                    Err(m) => return Err(m.to_string()),
                }
            }
            Op::F64Neg { dst, a } => {
                let x = num_at(&self.stack, self.cur.base, &self.cur.chunk.consts, a).as_f64();
                set_f64(&mut self.stack[self.cur.base + dst as usize], -x);
            }
            Op::MoveNum { dst, src } => {
                match *num_at(&self.stack, self.cur.base, &self.cur.chunk.consts, src) {
                    Value::Int(v) => set_int(&mut self.stack[self.cur.base + dst as usize], v),
                    Value::F64(v) => set_f64(&mut self.stack[self.cur.base + dst as usize], v),
                    ref other => panic!("moved {other:?}; the compiler moves only numbers"),
                }
            }
            Op::FuncRef(func) => {
                self.push(Value::Func(Func::new(Callee::Named(func), Vec::new())));
            }
            Op::MakeClosure { index, captures } => {
                let held: Vec<Value> = self.take_top(captures as usize).collect();
                let callee = Callee::Lambda {
                    owner: self.cur.chunk.symbol,
                    index,
                };
                self.push(Value::Func(Func::new(callee, held)));
            }
            Op::ListTakeAt => {
                let at = self.cur.top - 3;
                let index = self.stack[at + 1].as_int();
                let element = list_take_at(&mut self.stack[at], index)?;
                self.push(element);
            }
            Op::ListPutAt => {
                let value = self.pop();
                let index = self.pop().as_int();
                list_put_at(self.last_mut(), index, value);
            }
            Op::MapTakeAt => {
                let f = self.pop();
                let default = self.pop();
                let key = Key(self.pop());
                let value = map_take_at(self.last_mut(), &key, default);
                self.push(key.0);
                self.push(f);
                self.push(value);
            }
            Op::MapPutAt => {
                let value = self.pop();
                let key = Key(self.pop());
                map_put_at(self.last_mut(), key, value);
            }
            Op::CallExtern { func, argc, types } => self.call_builtin(func, argc, types)?,
            Op::UpdateRecord { table, base_last } => {
                let chunk = self.cur.chunk;
                let positions = &chunk.updates[table as usize];
                let n = positions.len();
                let base = if base_last {
                    self.pop()
                } else {
                    let at = self.cur.top - n - 1;
                    std::mem::replace(&mut self.stack[at], Value::Unit)
                };
                let v = update_record(base, self.take_top(n), positions);
                if !base_last {
                    self.pop();
                }
                self.push(v);
            }
            Op::MakeRecord(n) => {
                let v = make_record(self.take_top(n as usize));
                self.push(v);
            }
            Op::Field(i) => {
                let record = self.pop();
                self.push(field(&record, i));
            }
            Op::TakeField { slot, field } => {
                let v = take_field(&mut self.stack[self.cur.base + slot as usize], field);
                self.push(v);
            }
            Op::MakeVariant { tag, n } => {
                let v = make_variant(tag, self.take_top(n as usize));
                self.push(v);
            }
            Op::TagIs(t) => {
                let v = self.pop();
                self.push(Value::Bool(tag_is(&v, t)));
            }
            Op::Payload(i) => {
                let v = self.pop();
                self.push(payload(&v, i));
            }
            Op::Trap(i) => return Err(self.cur.chunk.messages[i as usize].clone()),
            Op::MakeList(n) => self.make_list(n as usize),
            Op::Index => self.index()?,
            Op::ErrMade => self.err_made(),
            Op::ErrPassed => self.err_passed(),
            Op::ListLen => {
                let n = self.pop().as_list().len();
                self.push(Value::Int(n as i64));
            }
            Op::Jump(_)
            | Op::JumpNative(_)
            | Op::JumpIfFalse(_)
            | Op::JumpIfTrue(_)
            | Op::JumpUnlessI64 { .. }
            | Op::JumpUnlessTag { .. }
            | Op::JumpUnlessI64L { .. }
            | Op::JumpUnlessF64L { .. }
            | Op::Call { .. }
            | Op::CallValue(_)
            | Op::Return => unreachable!("{op:?} changes control flow; do_op does not run it"),
        }
        Ok(())
    }
}

/// How many slots a frame of `chunk` takes: its locals, then its operands.
fn frame_size(chunk: &Chunk) -> usize {
    chunk.nlocals as usize + chunk.depths.max as usize
}

/// Takes a value out of a slot and leaves `Unit` there.
#[inline(always)]
fn take_unit(slot: &mut Value) -> Value {
    std::mem::replace(slot, Value::Unit)
}

/// The function to run: `spec` as `module.function`, or the only `main` outside the
/// prelude. It must take no parameters and return `Unit` or `Result<Unit, Text>`.
pub fn find_entry(ws: &Workspace, spec: Option<&str>) -> Result<SymbolId, String> {
    let id = match spec {
        Some(spec) => {
            let (m, n) = spec
                .split_once('.')
                .ok_or("write the entry as module.function")?;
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
                        "there is no function named `main`; name an entry as module.function"
                            .into(),
                    );
                }
                [one] => *one,
                many => {
                    let names: Vec<String> = many.iter().map(|&id| ws.qualified_name(id)).collect();
                    return Err(format!(
                        "more than one module has `main` ({}); name an entry as module.function",
                        names.join(", ")
                    ));
                }
            }
        }
    };
    match &ws.ifaces[id as usize] {
        Some(Iface::Function(sig)) if sig.params.is_empty() && is_entry_return(&sig.ret) => Ok(id),
        Some(Iface::Function(_)) => Err(format!(
            "the entry `{}` must take no parameters and return Unit or Result<Unit, Text>",
            ws.qualified_name(id)
        )),
        _ => Err(format!("`{}` is not a function", ws.qualified_name(id))),
    }
}

/// Whether an entry may return `ty`: `Unit` or `Result<Unit, Text>`.
fn is_entry_return(ty: &Ty) -> bool {
    match ty {
        Ty::Unit => true,
        Ty::Result(ok, err) => **ok == Ty::Unit && **err == Ty::Text,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::LiveHost;
    use std::ffi::OsStr;

    #[test]
    fn the_mode_is_typed_when_rift_native_is_not_set_or_names_no_mode() {
        assert_eq!(Native::from_value(None), Native::Typed);
        assert_eq!(Native::from_value(Some(OsStr::new("fast"))), Native::Typed);
        for (name, mode) in [
            ("off", Native::Off),
            ("loops", Native::Loops),
            ("functions", Native::Functions),
            ("tir", Native::Tir),
            ("typed", Native::Typed),
        ] {
            assert_eq!(Native::from_value(Some(OsStr::new(name))), mode);
        }
    }

    /// Runs `t.main` one instruction at a time in the bytecode interpreter, as
    /// `Machine::run` does in `off` mode, and checks after every return to a caller that
    /// no slot above the caller's operands holds a value. Returns the result and how many
    /// such returns ran.
    fn run_checking_returns(src: &str) -> (Result<Value, Trap>, usize) {
        let ws = Workspace::build(vec![("t.rift".to_string(), src.to_string())], 1).0;
        let entry = ws.lookup("t", "main").expect("the program defines t.main");
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: None,
            native: Native::Off,
        };
        let mut m = Machine::new(&ws, entry, Vec::new(), &mut host, limits).unwrap();
        let mut returns = 0;
        loop {
            let op = m.chunk().code[m.pc()];
            m.set_pc(m.pc() + 1);
            let done = match op {
                Op::Jump(t) => m.jump(t),
                Op::JumpNative(t) => m.jump_native(t),
                Op::JumpIfFalse(t)
                | Op::JumpIfTrue(t)
                | Op::JumpUnlessI64 { target: t, .. }
                | Op::JumpUnlessTag { target: t, .. }
                | Op::JumpUnlessI64L { target: t, .. }
                | Op::JumpUnlessF64L { target: t, .. } => {
                    if m.branch(op) {
                        m.set_pc(t as usize);
                    }
                    Ok(())
                }
                Op::Call { func, argc } => m.call(func, argc),
                Op::CallValue(argc) => m.call_value(argc),
                Op::Return => {
                    let callee_base = m.cur.base;
                    match m.ret() {
                        Ok(Some(v)) => return (Ok(v), returns),
                        Ok(None) => {
                            returns += 1;
                            assert!(m.cur.top <= callee_base + 1);
                            assert!(
                                m.stack[m.cur.top..]
                                    .iter()
                                    .all(|v| matches!(v, Value::Unit)),
                                "a slot above the caller's operands holds a value after a return"
                            );
                            Ok(())
                        }
                        Err(message) => Err(message),
                    }
                }
                _ => m.do_op(op),
            };
            if let Err(message) = done {
                return (Err(m.trap(message)), returns);
            }
        }
    }

    #[test]
    fn a_return_releases_the_operands_a_try_leaves_below_the_result() {
        // The failed `?` in `h` returns with a list and a text still on the stack.
        let src = "module t

function g(x: I64) -> Result<I64, Text> {
  if x > 2 {
    return Err(\"too big\")
  }
  return Ok(x)
}

function f(xs: List<I64>, s: Text, n: I64) -> I64 {
  return list_length<I64>(xs) + text_length(s) + n
}

function h(x: I64) -> Result<I64, Text> {
  const xs = [x, x, x]
  return Ok(f(xs, \"ab\" + text_of_int(x), g(x)?))
}

function main() -> Result<I64, Text> {
  const a = h(1)?
  return h(a + 1)
}
";
        let (result, returns) = run_checking_returns(src);
        assert_eq!(result, Ok(Value::variant(1, vec![Value::text("too big")])));
        assert!(returns >= 5, "only {returns} returns ran");
    }

    /// `main` calls `g`, which calls `f` in a loop until `f` divides by zero.
    const THREE_DEEP: &str = "module t

function f(x: I64) -> I64 {
  return 100 / (x - 3)
}

function g(n: I64) -> I64 {
  var total = 0
  var i = 0
  while i < n {
    total = total + f(i)
    i = i + 1
  }
  return total
}

function main() -> Unit
effects { io }
{
  print(text_of_int(g(3)))
  print(text_of_int(g(5)))
}
";

    /// Runs `t.main` of `src` in `native` mode, and returns the result, the output, and
    /// the steps.
    fn run_mode(src: &str, native: Native) -> (Result<Value, Trap>, String, u64) {
        let ws = Workspace::build(vec![("t.rift".to_string(), src.to_string())], 1).0;
        let entry = ws.lookup("t", "main").expect("the program defines t.main");
        let mut out = Vec::new();
        let mut host = LiveHost::new(&mut out, false);
        let limits = Limits {
            max_steps: None,
            native,
        };
        let (result, stats) = run_with_stats(&ws, entry, Vec::new(), &mut host, limits);
        drop(host);
        (result, String::from_utf8(out).unwrap(), stats.steps)
    }

    /// With executable memory for only `n` mappings on this thread, the run gets code
    /// for the first `n` chunks it enters and continues in the interpreter at the first
    /// chunk without code. It ends as the interpreter's run does.
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[test]
    fn a_run_without_executable_memory_continues_in_the_interpreter() {
        let interpreted = run_mode(THREE_DEEP, Native::Off);
        assert_eq!(interpreted.1, "-183\n");
        assert_eq!(
            interpreted.0.as_ref().unwrap_err().message,
            "division by zero"
        );
        assert_eq!(interpreted.0.as_ref().unwrap_err().frames.len(), 3);
        // 0: `run` finds no code for `main`. 1: `rt_call` finds none for `g`.
        // 2: `rt_call` finds none for `f`. 3: every chunk has code.
        for n in 0..=3 {
            let _limit = native::limit_mappings(n);
            assert_eq!(run_mode(THREE_DEEP, Native::Functions), interpreted, "{n}");
        }
    }

    /// The same, when a function value inside a prelude function is the first chunk
    /// without code.
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    #[test]
    fn a_function_value_without_executable_memory_continues_in_the_interpreter() {
        let src = "module t

function main() -> Unit
effects { io }
{
  const xs = list_map<I64, I64>([1, 2, 3], fn(x: I64) -> I64 { return x * 2 })
  print(text_of_int(xs[0] + xs[1] + xs[2]))
}
";
        let interpreted = run_mode(src, Native::Off);
        assert_eq!(interpreted.1, "12\n");
        for n in 0..=3 {
            let _limit = native::limit_mappings(n);
            assert_eq!(run_mode(src, Native::Functions), interpreted, "{n}");
        }
    }
}
