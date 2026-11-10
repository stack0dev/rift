//! A stack bytecode interpreter. Locals live on the value stack above each frame's
//! base. Integer arithmetic is checked: overflow and division by zero stop the program
//! with a stack trace instead of wrapping.

use crate::check::{Iface, IntKind, SymbolId, Ty, subst};
use crate::compile::{Arith, Chunk, Num, Op, Rel, Src};
use crate::host::Host;
use crate::json_value;
use crate::native;
use crate::span::Span;
use crate::store::Workspace;
use crate::text;
use crate::value::{Callee, Fields, Func, Key, Map, Value};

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

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Stop after this many instructions. `None` runs without a limit.
    pub max_steps: Option<u64>,
    /// Run number loops as native code where the platform has it. The results are the
    /// same either way.
    pub native: bool,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_steps: None,
            native: true,
        }
    }
}

/// What a run counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// How many times the run entered native code.
    pub native_entries: u64,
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
    let (x, y) = (wide(n, a.as_int()), wide(n, b.as_int()));
    let (sym, r) = match op {
        Op::Add(_) => ("+", x.checked_add(y)),
        Op::Sub(_) => ("-", x.checked_sub(y)),
        Op::Mul(_) => ("*", x.checked_mul(y)),
        Op::Div(_) | Op::Rem(_) if y == 0 => return Err("division by zero".into()),
        Op::Div(_) => ("/", x.checked_div(y)),
        // The smallest value of a signed type has no remainder by -1 that the
        // machine operation defines; every signed width treats it as an overflow.
        Op::Rem(_) if y == -1 && matches!(n, Num::I32 | Num::I64) && !fits(n, -x) => ("%", None),
        Op::Rem(_) => ("%", x.checked_rem(y)),
        _ => unreachable!("not an arithmetic instruction"),
    };
    match r {
        Some(v) if fits(n, v) => Ok(Value::Int(narrow(n, v))),
        _ => Err(format!(
            "integer overflow: the result of `{sym}` does not fit in {}",
            n.name()
        )),
    }
}

fn compare(op: Op, n: Num, a: &Value, b: &Value) -> bool {
    if n == Num::F64 {
        let (x, y) = (a.as_f64(), b.as_f64());
        return match op {
            Op::Lt(_) => x < y,
            Op::Le(_) => x <= y,
            Op::Gt(_) => x > y,
            Op::Ge(_) => x >= y,
            _ => unreachable!("not a comparison"),
        };
    }
    let (x, y) = (wide(n, a.as_int()), wide(n, b.as_int()));
    match op {
        Op::Lt(_) => x < y,
        Op::Le(_) => x <= y,
        Op::Gt(_) => x > y,
        Op::Ge(_) => x >= y,
        _ => unreachable!("not a comparison"),
    }
}

/// Checked `I64` arithmetic. The stack instructions and `Op::I64Bin` both use it, so
/// they stop with the same messages.
#[inline(always)]
fn i64_arith(op: Arith, a: i64, b: i64) -> Result<i64, &'static str> {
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
fn i64_neg(a: i64) -> Result<i64, &'static str> {
    a.checked_neg()
        .ok_or("integer overflow: the result of `-` does not fit in I64")
}

/// `F64` arithmetic follows IEEE rules and never stops the program.
#[inline(always)]
fn f64_arith(op: Arith, a: f64, b: f64) -> f64 {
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
fn holds<T: PartialOrd>(rel: Rel, a: T, b: T) -> bool {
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
enum Builtin {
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
enum Extern {
    /// It has effects: the host performs it.
    Effect,
    Builtin(Builtin),
    /// No implementation; calling it is an error.
    Missing,
}

fn resolve_extern(ws: &Workspace, func: SymbolId) -> Extern {
    let name = ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
    match &ws.ifaces[func as usize] {
        Some(Iface::Function(sig)) if sig.effects.0 != 0 => Extern::Effect,
        Some(Iface::Function(_)) => Builtin::of(name).map_or(Extern::Missing, Extern::Builtin),
        _ => Extern::Missing,
    }
}

/// `args` holds the arguments; the call may take them, and the caller clears it after.
fn call_extern(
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
        Builtin::TextJoin => Ok(text::join(args[0].as_list(), args[1].as_text())),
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
        Builtin::F64Round => Ok(Value::F64(args[0].as_f64().round())),
        Builtin::F64Floor => Ok(Value::F64(args[0].as_f64().floor())),
        Builtin::F64Ceil => Ok(Value::F64(args[0].as_f64().ceil())),
        Builtin::F64Abs => Ok(Value::F64(args[0].as_f64().abs())),
        Builtin::F64Sqrt => Ok(Value::F64(args[0].as_f64().sqrt())),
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
        Builtin::F64OfInt => Ok(Value::F64(args[0].as_int() as f64)),
        Builtin::IntOfF64 => text::int_of_f64(args[0].as_f64()),
        Builtin::ListLength => Ok(Value::Int(args[0].as_list().len() as i64)),
        Builtin::ListPush => {
            let item = args.pop().expect("list_push takes two values");
            let mut list = args.pop().expect("list_push takes two values").into_list();
            list.make_mut().push(item);
            Ok(Value::List(list))
        }
        Builtin::ListSet => {
            let item = args.pop().expect("list_set takes three values");
            let index = args.pop().expect("list_set takes three values").as_int();
            let mut list = args.pop().expect("list_set takes three values").into_list();
            let i = in_list(index, list.len())?;
            list.make_mut()[i] = item;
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
            Ok(Value::List(
                list[start as usize..end as usize].to_vec().into(),
            ))
        }
        Builtin::ListSort => {
            let elem = types.first().expect("the checker records list_sort's type");
            let mut list = args.pop().expect("list_sort takes one value").into_list();
            list.make_mut().sort_by(|a, b| order(ws, elem, a, b));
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
            let mut order: Vec<usize> = (0..items.len()).collect();
            // Stable: items with equal keys keep their order.
            order.sort_by(|&a, &b| self::order(ws, key_ty, &keys[a], &keys[b]));
            Ok(Value::List(
                order
                    .into_iter()
                    .map(|i| items[i].clone())
                    .collect::<Vec<_>>()
                    .into(),
            ))
        }
        Builtin::ListContains => Ok(Value::Bool(args[0].as_list().contains(&args[1]))),
        Builtin::ListIndexOf => Ok(match args[0].as_list().iter().position(|v| *v == args[1]) {
            Some(i) => Value::variant(0, vec![Value::Int(i as i64)]),
            None => Value::variant(1, Vec::new()),
        }),
        Builtin::ListReverse => {
            let mut list = args
                .pop()
                .expect("list_reverse takes one value")
                .into_list();
            list.make_mut().reverse();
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
            list.make_mut().insert(i, item);
            Ok(Value::List(list))
        }
        Builtin::ListRemove => {
            let index = args.pop().expect("list_remove takes two values").as_int();
            let mut list = args
                .pop()
                .expect("list_remove takes two values")
                .into_list();
            let i = in_list(index, list.len())?;
            list.make_mut().remove(i);
            Ok(Value::List(list))
        }
        Builtin::ListRange => {
            let (start, end) = (args[0].as_int(), args[1].as_int());
            let len = end.saturating_sub(start).max(0) as u64;
            let mut items = Vec::new();
            if items.try_reserve_exact(len as usize).is_err() || len > isize::MAX as u64 {
                return Err(format!(
                    "list_range from {start} to {end} needs more memory than there is"
                ));
            }
            items.extend((start..end.max(start)).map(Value::Int));
            Ok(Value::List(items.into()))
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
            args[0]
                .as_map()
                .iter()
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>()
                .into(),
        )),
        Builtin::MapValues => Ok(Value::List(
            args[0]
                .as_map()
                .iter()
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>()
                .into(),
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
            first.make_mut().extend(second.iter().cloned());
            Ok(Value::List(first))
        }
    }
}

/// How two values of type `t` order. The checker allows `list_sort` only on `Bool`,
/// `Text`, numbers, and nominal types over those.
fn order(ws: &Workspace, t: &Ty, a: &Value, b: &Value) -> std::cmp::Ordering {
    match t {
        Ty::Int(IntKind::U64) => (a.as_int() as u64).cmp(&(b.as_int() as u64)),
        Ty::Int(_) => a.as_int().cmp(&b.as_int()),
        // -inf up to inf, with -0.0 before 0.0, then every NaN whatever its sign.
        Ty::F64 => {
            let (x, y) = (a.as_f64(), b.as_f64());
            x.is_nan().cmp(&y.is_nan()).then(x.total_cmp(&y))
        }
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
        (Ty::List(t), Value::List(items)) => items.iter().all(|v| has_type(ws, v, t, depth + 1)),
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

fn trap(message: String, cur: &Frame, frames: &[Frame]) -> Trap {
    let at = |f: &Frame| {
        let i =
            f.pc.saturating_sub(1)
                .min(f.chunk.spans.len().saturating_sub(1));
        (
            f.chunk.symbol,
            f.chunk.spans.get(i).copied().unwrap_or_default(),
        )
    };
    let total = frames.len() + 1;
    let kept = TRAP_INNER_FRAMES + TRAP_OUTER_FRAMES;
    let mut out = vec![at(cur)];
    if total <= kept {
        out.extend(frames.iter().rev().map(at));
        return Trap {
            message,
            frames: out,
            omitted: 0,
        };
    }
    let inner_from = frames.len() - (TRAP_INNER_FRAMES - 1);
    out.extend(frames[inner_from..].iter().rev().map(at));
    out.extend(frames[..TRAP_OUTER_FRAMES].iter().rev().map(at));
    Trap {
        message,
        frames: out,
        omitted: total - kept,
    }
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
    let stats = Stats {
        native_entries: m.native_run.entries,
    };
    (result, stats)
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
    native: bool,
    /// How each prelude function runs, found the first time it is called.
    externs: Vec<Option<Extern>>,
    /// Each function's bytecode, found in the store the first time it is called.
    chunks: Vec<Option<&'w Chunk>>,
    /// The arguments of a prelude call, reused so a call does not allocate.
    scratch: Vec<Value>,
    native_run: NativeRun,
}

impl<'w, 'h> Machine<'w, 'h> {
    /// A machine about to run the first instruction of `entry` with `args`.
    pub fn new(
        ws: &'w Workspace,
        entry: SymbolId,
        args: Vec<Value>,
        host: &'h mut dyn Host,
        limits: Limits,
    ) -> Result<Machine<'w, 'h>, Trap> {
        let no_frames = |message: String| Trap {
            message,
            frames: Vec::new(),
            omitted: 0,
        };
        let chunk = ws
            .chunk_ref(entry)
            .ok_or_else(|| no_frames("the entry is not a function with a body".into()))?;
        if args.len() != chunk.nparams as usize {
            return Err(no_frames(format!(
                "the entry takes {} argument(s), but {} were given",
                chunk.nparams,
                args.len()
            )));
        }
        let mut stack: Vec<Value> = Vec::with_capacity(1024);
        stack.extend(args);
        stack.resize(frame_size(chunk), Value::Unit);
        Ok(Machine {
            ws,
            host,
            stack,
            frames: Vec::new(),
            cur: Frame {
                chunk,
                pc: 0,
                base: 0,
                top: chunk.nlocals as usize,
            },
            steps: 0,
            max_steps: limits.max_steps.unwrap_or(u64::MAX),
            native: limits.native,
            externs: vec![None; ws.headers.len()],
            chunks: vec![None; ws.headers.len()],
            scratch: Vec::with_capacity(8),
            native_run: NativeRun::default(),
        })
    }

    /// The run-time error `message` at the current instruction, with the call stack.
    pub fn trap(&self, message: String) -> Trap {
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

    /// Runs until the entry returns or the program stops.
    pub fn run(&mut self) -> Result<Value, Trap> {
        macro_rules! fail {
            ($msg:expr) => {
                return Err(self.trap($msg))
            };
        }
        // Counts one step. A program runs without end only through a backward jump or a
        // call, so those are the only places that count.
        macro_rules! count_step {
            () => {
                self.steps += 1;
                if self.steps > self.max_steps {
                    fail!(format!(
                        "the program ran more than {} steps",
                        self.max_steps
                    ));
                }
            };
        }
        loop {
            debug_assert_eq!(
                self.cur.top - self.cur.base - self.cur.chunk.nlocals as usize,
                self.cur.chunk.depths.before[self.cur.pc] as usize,
                "the operand count differs from the computed depth before instruction {} ({:?}) of symbol {}",
                self.cur.pc,
                self.cur.chunk.code[self.cur.pc],
                self.cur.chunk.symbol
            );
            let op = self.cur.chunk.code[self.cur.pc];
            self.cur.pc += 1;
            match op {
                Op::Const(i) => self.push(self.cur.chunk.consts[i as usize].clone()),
                Op::Unit => self.push(Value::Unit),
                Op::True => self.push(Value::Bool(true)),
                Op::False => self.push(Value::Bool(false)),
                Op::Load(s) => self.push(self.stack[self.cur.base + s as usize].clone()),
                Op::Take(s) => {
                    let v =
                        std::mem::replace(&mut self.stack[self.cur.base + s as usize], Value::Unit);
                    self.push(v);
                }
                Op::Store(s) => {
                    let v = self.pop();
                    self.stack[self.cur.base + s as usize] = v;
                }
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
                | Op::Rem(Num::I64) => {
                    let b = self.pop().as_int();
                    let top = self.last_mut();
                    let a = top.as_int();
                    let which = match op {
                        Op::Add(_) => Arith::Add,
                        Op::Sub(_) => Arith::Sub,
                        Op::Mul(_) => Arith::Mul,
                        Op::Div(_) => Arith::Div,
                        _ => Arith::Rem,
                    };
                    match i64_arith(which, a, b) {
                        Ok(v) => *top = Value::Int(v),
                        Err(m) => fail!(m.to_string()),
                    }
                }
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
                | Op::Rem(Num::F64) => {
                    let b = self.pop().as_f64();
                    let top = self.last_mut();
                    let a = top.as_f64();
                    let which = match op {
                        Op::Add(_) => Arith::Add,
                        Op::Sub(_) => Arith::Sub,
                        Op::Mul(_) => Arith::Mul,
                        Op::Div(_) => Arith::Div,
                        _ => Arith::Rem,
                    };
                    *top = Value::F64(f64_arith(which, a, b));
                }
                Op::Add(n) | Op::Sub(n) | Op::Mul(n) | Op::Div(n) | Op::Rem(n) => {
                    let b = self.pop();
                    let a = self.pop();
                    match arith(op, n, &a, &b) {
                        Ok(v) => self.push(v),
                        Err(m) => fail!(m),
                    }
                }
                Op::Neg(Num::I64) => {
                    let top = self.last_mut();
                    match i64_neg(top.as_int()) {
                        Ok(v) => *top = Value::Int(v),
                        Err(m) => fail!(m.to_string()),
                    }
                }
                Op::Neg(n) => {
                    let a = self.pop();
                    if n == Num::F64 {
                        self.push(Value::F64(-a.as_f64()));
                    } else {
                        let v = -wide(n, a.as_int());
                        if !fits(n, v) {
                            fail!(format!(
                                "integer overflow: the result of `-` does not fit in {}",
                                n.name()
                            ));
                        }
                        self.push(Value::Int(narrow(n, v)));
                    }
                }
                Op::Lt(n) | Op::Le(n) | Op::Gt(n) | Op::Ge(n) => {
                    let b = self.pop();
                    let a = self.pop();
                    self.push(Value::Bool(compare(op, n, &a, &b)));
                }
                Op::Eq => {
                    let b = self.pop();
                    let a = self.pop();
                    self.push(Value::Bool(a == b));
                }
                Op::Ne => {
                    let b = self.pop();
                    let a = self.pop();
                    self.push(Value::Bool(a != b));
                }
                Op::Not => {
                    let a = self.pop();
                    self.push(Value::Bool(!a.as_bool()));
                }
                Op::Concat => {
                    let b = self.pop();
                    let a = self.pop();
                    let ((x, xa), (y, ya)) = (a.as_text_ascii(), b.as_text_ascii());
                    let mut s = String::with_capacity(x.len() + y.len());
                    s.push_str(x);
                    s.push_str(y);
                    self.push(Value::text_of(s, xa && ya));
                }
                Op::CompareText(rel) => {
                    let b = self.pop();
                    let a = self.pop();
                    // UTF-8 byte order is code point order.
                    let (x, y) = (a.as_text(), b.as_text());
                    self.push(Value::Bool(match rel {
                        Rel::Lt => x < y,
                        Rel::Le => x <= y,
                        Rel::Gt => x > y,
                        Rel::Ge => x >= y,
                        Rel::Eq => x == y,
                        Rel::Ne => x != y,
                    }));
                }
                Op::EqInt | Op::NeInt => {
                    let b = self.pop().as_int();
                    let top = self.last_mut();
                    let same = top.as_int() == b;
                    *top = Value::Bool(if op == Op::EqInt { same } else { !same });
                }
                Op::Jump(t) => {
                    // Only a loop's `Jump` goes backward: the compiler patches every other
                    // jump to a later instruction.
                    if (t as usize) < self.cur.pc {
                        count_step!();
                    }
                    self.cur.pc = t as usize;
                }
                // The backward jump that closes a number loop. The loop's first pass ran
                // here; the rest run as native code when the loop has it. Native code stops
                // before any instruction that would stop the program, and this loop then
                // runs that instruction.
                Op::JumpNative(t) => {
                    count_step!();
                    self.cur.pc = t as usize;
                    if self.native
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
                }
                Op::JumpIfFalse(t) => {
                    if !self.pop().as_bool() {
                        self.cur.pc = t as usize;
                    }
                }
                Op::JumpIfTrue(t) => {
                    if self.pop().as_bool() {
                        self.cur.pc = t as usize;
                    }
                }
                Op::Call { func, argc } => {
                    count_step!();
                    if self.frames.len() + 1 >= MAX_FRAMES {
                        fail!(format!(
                            "stack overflow: more than {MAX_FRAMES} nested calls"
                        ));
                    }
                    let Some(chunk) = chunk_of(&mut self.chunks, self.ws, func) else {
                        fail!(format!("`{}` has no body", self.ws.qualified_name(func)));
                    };
                    // The arguments become the callee's first locals where they are.
                    let base = self.cur.top - argc as usize;
                    self.push_frame(chunk, base, base);
                }
                Op::TagIsLocal { slot, tag } => {
                    let is = matches!(&self.stack[self.cur.base + slot as usize], Value::Variant(t, _) if *t == tag);
                    self.push(Value::Bool(is));
                }
                Op::JumpUnlessTag { slot, tag, target } => {
                    if !matches!(&self.stack[self.cur.base + slot as usize], Value::Variant(t, _) if *t == tag)
                    {
                        self.cur.pc = target as usize;
                    }
                }
                Op::PayloadLocal { slot, index } => {
                    let v = match &self.stack[self.cur.base + slot as usize] {
                        Value::Variant(_, Some(values)) => values[index as usize].clone(),
                        other => panic!("payload of {other:?}; the checker should prevent this"),
                    };
                    self.push(v);
                }
                Op::FieldLocal { slot, index } => {
                    let v = match &self.stack[self.cur.base + slot as usize] {
                        Value::Record(fields) => fields[index as usize].clone(),
                        other => panic!("field of {other:?}; the checker should prevent this"),
                    };
                    self.push(v);
                }
                Op::JumpUnlessI64 { rel, target } => {
                    let b = self.pop().as_int();
                    let a = self.pop().as_int();
                    let holds = match rel {
                        Rel::Lt => a < b,
                        Rel::Le => a <= b,
                        Rel::Gt => a > b,
                        Rel::Ge => a >= b,
                        Rel::Eq => a == b,
                        Rel::Ne => a != b,
                    };
                    if !holds {
                        self.cur.pc = target as usize;
                    }
                }
                Op::AddLocal { slot, konst } => {
                    let k = self.cur.chunk.consts[konst as usize].as_int();
                    let local = &mut self.stack[self.cur.base + slot as usize];
                    match local.as_int().checked_add(k) {
                        Some(v) => *local = Value::Int(v),
                        None => {
                            fail!(
                                "integer overflow: the result of `+` does not fit in I64"
                                    .to_string()
                            )
                        }
                    }
                }
                Op::I64Bin { op, dst, a, b } => {
                    let consts = &self.cur.chunk.consts;
                    let x = num_at(&self.stack, self.cur.base, consts, a).as_int();
                    let y = num_at(&self.stack, self.cur.base, consts, b).as_int();
                    match i64_arith(op, x, y) {
                        Ok(v) => set_int(&mut self.stack[self.cur.base + dst as usize], v),
                        Err(m) => fail!(m.to_string()),
                    }
                }
                Op::F64Bin { op, dst, a, b } => {
                    let consts = &self.cur.chunk.consts;
                    let x = num_at(&self.stack, self.cur.base, consts, a).as_f64();
                    let y = num_at(&self.stack, self.cur.base, consts, b).as_f64();
                    set_f64(
                        &mut self.stack[self.cur.base + dst as usize],
                        f64_arith(op, x, y),
                    );
                }
                Op::I64Neg { dst, a } => {
                    let x = num_at(&self.stack, self.cur.base, &self.cur.chunk.consts, a).as_int();
                    match i64_neg(x) {
                        Ok(v) => set_int(&mut self.stack[self.cur.base + dst as usize], v),
                        Err(m) => fail!(m.to_string()),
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
                Op::JumpUnlessI64L { rel, a, b, target } => {
                    let consts = &self.cur.chunk.consts;
                    let x = num_at(&self.stack, self.cur.base, consts, a).as_int();
                    let y = num_at(&self.stack, self.cur.base, consts, b).as_int();
                    if !holds(rel, x, y) {
                        self.cur.pc = target as usize;
                    }
                }
                Op::JumpUnlessF64L { rel, a, b, target } => {
                    let consts = &self.cur.chunk.consts;
                    let x = num_at(&self.stack, self.cur.base, consts, a).as_f64();
                    let y = num_at(&self.stack, self.cur.base, consts, b).as_f64();
                    if !holds(rel, x, y) {
                        self.cur.pc = target as usize;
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
                Op::CallValue(argc) => {
                    count_step!();
                    if self.frames.len() + 1 >= MAX_FRAMES {
                        fail!(format!(
                            "stack overflow: more than {MAX_FRAMES} nested calls"
                        ));
                    }
                    // The function value is below the arguments. Its slot becomes the
                    // caller's next operand slot, where the result goes.
                    let at = self.cur.top - argc as usize - 1;
                    let Value::Func(f) = std::mem::replace(&mut self.stack[at], Value::Unit) else {
                        panic!(
                            "called a value that is not a function; the checker should prevent this"
                        );
                    };
                    let base = at + 1;
                    let chunk = match f.0.callee {
                        Callee::Named(func) if is_extern(self.ws, func) => {
                            let kind = *self.externs[func as usize]
                                .get_or_insert_with(|| resolve_extern(self.ws, func));
                            self.scratch
                                .extend(self.stack[base..self.cur.top].iter_mut().map(take_unit));
                            self.cur.top = at;
                            let r = call_extern(
                                self.ws,
                                func,
                                kind,
                                &mut self.scratch,
                                &[],
                                &mut *self.host,
                            );
                            self.scratch.clear();
                            match r {
                                Ok(v) => self.push(v),
                                Err(m) => fail!(m),
                            }
                            continue;
                        }
                        Callee::Named(func) => match chunk_of(&mut self.chunks, self.ws, func) {
                            Some(chunk) => chunk,
                            None => {
                                fail!(format!("`{}` has no body", self.ws.qualified_name(func)))
                            }
                        },
                        Callee::Lambda { owner, index } => {
                            match chunk_of(&mut self.chunks, self.ws, owner) {
                                Some(chunk) => &*chunk.lambdas[index as usize],
                                None => fail!(format!(
                                    "`{}` has no body",
                                    self.ws.qualified_name(owner)
                                )),
                            }
                        }
                    };
                    self.push_frame(chunk, base, at);
                    // The captured values follow the arguments.
                    let held = base + argc as usize;
                    for (slot, v) in self.stack[held..].iter_mut().zip(f.0.captures.iter()) {
                        *slot = v.clone();
                    }
                }
                Op::ListTakeAt => {
                    let at = self.cur.top - 3;
                    let index = self.stack[at + 1].as_int();
                    let Value::List(list) = &mut self.stack[at] else {
                        panic!(
                            "list_update of a value that is not a list; the checker should prevent this"
                        );
                    };
                    let i = match in_list(index, list.len()) {
                        Ok(i) => i,
                        Err(m) => fail!(m),
                    };
                    let element = std::mem::replace(&mut list.make_mut()[i], Value::Unit);
                    self.push(element);
                }
                Op::ListPutAt => {
                    let value = self.pop();
                    let index = self.pop().as_int();
                    let Value::List(list) = self.last_mut() else {
                        panic!(
                            "list_update of a value that is not a list; the checker should prevent this"
                        );
                    };
                    list.make_mut()[index as usize] = value;
                }
                Op::MapTakeAt => {
                    let f = self.pop();
                    let default = self.pop();
                    let key = Key(self.pop());
                    let value = match self.last_mut() {
                        Value::Map(map) => match map.make_mut().value_mut(&key) {
                            Some(slot) => std::mem::replace(slot, Value::Unit),
                            None => default,
                        },
                        _ => panic!(
                            "map_update of a value that is not a map; the checker should prevent this"
                        ),
                    };
                    self.push(key.0);
                    self.push(f);
                    self.push(value);
                }
                Op::MapPutAt => {
                    let value = self.pop();
                    let key = Key(self.pop());
                    let Value::Map(map) = self.last_mut() else {
                        panic!(
                            "map_update of a value that is not a map; the checker should prevent this"
                        );
                    };
                    map.make_mut().insert(key, value);
                }
                Op::CallExtern { func, argc, types } => {
                    count_step!();
                    let kind = *self.externs[func as usize]
                        .get_or_insert_with(|| resolve_extern(self.ws, func));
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
                    match r {
                        Ok(v) => self.push(v),
                        Err(m) => fail!(m),
                    }
                }
                Op::Return => {
                    // The top operand is the result. The frame's locals and any other
                    // operands, left by a `?` inside an argument list, are released.
                    let v = self.pop();
                    self.stack[self.cur.base..self.cur.top].fill(Value::Unit);
                    match self.frames.pop() {
                        Some(caller) => {
                            self.cur = caller;
                            self.push(v);
                        }
                        None => {
                            if let Err(m) = self.host.finish() {
                                fail!(m);
                            }
                            return Ok(v);
                        }
                    }
                }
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
                    let Value::Record(mut fields) = base else {
                        panic!("record update of {base:?}; the checker should prevent this");
                    };
                    if fields.get_mut().is_none() {
                        // Shared: change a copy.
                        fields = Fields::from_exact(fields.iter().cloned());
                    }
                    let slots = fields.get_mut().expect("a new copy has one reference");
                    for (value, &pos) in self.take_top(n).zip(positions.iter()) {
                        slots[pos as usize] = value;
                    }
                    if !base_last {
                        self.pop();
                    }
                    self.push(Value::Record(fields));
                }
                Op::MakeRecord(n) => {
                    let fields = Fields::from_exact(self.take_top(n as usize));
                    self.push(Value::Record(fields));
                }
                Op::Field(i) => match self.pop() {
                    Value::Record(fields) => self.push(fields[i as usize].clone()),
                    other => panic!("field of {other:?}; the checker should prevent this"),
                },
                Op::TakeField { slot, field } => {
                    let v = match &mut self.stack[self.cur.base + slot as usize] {
                        Value::Record(fields) => match fields.get_mut() {
                            Some(values) => {
                                std::mem::replace(&mut values[field as usize], Value::Unit)
                            }
                            None => fields[field as usize].clone(),
                        },
                        other => panic!("field of {other:?}; the checker should prevent this"),
                    };
                    self.push(v);
                }
                Op::MakeVariant { tag, n } => {
                    let v = if n == 0 {
                        Value::Variant(tag, None)
                    } else {
                        Value::Variant(tag, Some(Fields::from_exact(self.take_top(n as usize))))
                    };
                    self.push(v);
                }
                Op::TagIs(t) => {
                    let v = self.pop();
                    self.push(Value::Bool(matches!(v, Value::Variant(tag, _) if tag == t)));
                }
                Op::Payload(i) => match self.pop() {
                    Value::Variant(_, Some(values)) => self.push(values[i as usize].clone()),
                    other => panic!("payload of {other:?}; the checker should prevent this"),
                },
                Op::Trap(i) => fail!(self.cur.chunk.messages[i as usize].clone()),
                Op::MakeList(n) => {
                    let items: Vec<Value> = self.take_top(n as usize).collect();
                    self.push(Value::List(items.into()));
                }
                Op::Index => {
                    let index = self.pop().as_int();
                    let list = self.pop();
                    let items = list.as_list();
                    match in_list(index, items.len()) {
                        Ok(i) => self.push(items[i].clone()),
                        Err(m) => fail!(m),
                    }
                }
                Op::ListLen => {
                    let n = self.pop().as_list().len();
                    self.push(Value::Int(n as i64));
                }
            }
        }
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
/// prelude. It must take no parameters and return `Unit`.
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
        Some(Iface::Function(sig)) if sig.params.is_empty() && sig.ret == Ty::Unit => Ok(id),
        Some(Iface::Function(_)) => Err(format!(
            "the entry `{}` must take no parameters and return Unit",
            ws.qualified_name(id)
        )),
        _ => Err(format!("`{}` is not a function", ws.qualified_name(id))),
    }
}
