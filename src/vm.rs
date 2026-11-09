//! A stack bytecode interpreter. Locals live on the value stack above each frame's
//! base. Integer arithmetic is checked: overflow and division by zero stop the program
//! with a stack trace instead of wrapping.

use std::sync::Arc;

use crate::check::{Iface, IntKind, SymbolId, Ty, subst};
use crate::compile::{Chunk, Num, Op, Rel};
use crate::host::Host;
use crate::json_value;
use crate::span::Span;
use crate::store::Workspace;
use crate::text;
use crate::value::{Callee, Func, Key, Map, Value};

/// Calls deeper than this stop the program instead of exhausting memory.
pub const MAX_FRAMES: usize = 100_000;

/// A run-time error: the message and the call stack, innermost frame first.
#[derive(Clone, Debug, PartialEq)]
pub struct Trap {
    pub message: String,
    pub frames: Vec<(SymbolId, Span)>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    /// Stop after this many instructions. `None` runs without a limit.
    pub max_steps: Option<u64>,
}

struct Frame {
    chunk: Arc<Chunk>,
    pc: usize,
    base: usize,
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

/// Prelude functions without effects run here. Functions with effects go to the host.
fn call_extern(
    ws: &Workspace,
    func: SymbolId,
    mut args: Vec<Value>,
    types: &[Ty],
    host: &mut dyn Host,
) -> Result<Value, String> {
    let name = ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
    let Some(Iface::Function(sig)) = &ws.ifaces[func as usize] else {
        return Err(format!("`{name}` is not a function"));
    };
    if sig.effects.0 != 0 {
        // A replay trace can hold anything, so check the value before the program uses it.
        let v = host.effect(name, &args)?;
        if !has_type(ws, &v, &sig.ret, 0) {
            return Err(format!(
                "effect `{name}` returned a value that does not have its return type"
            ));
        }
        return Ok(v);
    }
    match name {
        "text_of_int" => Ok(Value::text(&args[0].as_int().to_string())),
        "text_length" => {
            let (s, ascii) = args[0].as_text_ascii();
            Ok(Value::Int(text::length(s, ascii) as i64))
        }
        "text_slice" => {
            let (s, ascii) = args[0].as_text_ascii();
            text::slice(s, ascii, args[1].as_int(), args[2].as_int())
        }
        "text_find" => {
            let (s, ascii) = args[0].as_text_ascii();
            Ok(text::find(s, ascii, args[1].as_text()))
        }
        "text_contains" => Ok(Value::Bool(args[0].as_text().contains(args[1].as_text()))),
        "text_starts_with" => Ok(Value::Bool(
            args[0].as_text().starts_with(args[1].as_text()),
        )),
        "text_ends_with" => Ok(Value::Bool(args[0].as_text().ends_with(args[1].as_text()))),
        "text_split" => {
            let (s, ascii) = args[0].as_text_ascii();
            text::split(s, ascii, args[1].as_text())
        }
        "text_join" => Ok(text::join(args[0].as_list(), args[1].as_text())),
        "text_trim" => {
            let (s, ascii) = args[0].as_text_ascii();
            Ok(text::part(s.trim(), ascii))
        }
        "text_replace" => {
            let (s, ascii) = args[0].as_text_ascii();
            text::replace(s, ascii, args[1].as_text(), args[2].as_text())
        }
        "text_upper" | "text_lower" => {
            let (s, ascii) = args[0].as_text_ascii();
            Ok(text::case(s, ascii, name == "text_upper"))
        }
        "text_chars" => Ok(text::chars(args[0].as_text())),
        "text_codes" => Ok(text::codes(args[0].as_text())),
        "text_of_codes" => text::of_codes(args[0].as_list()),
        "int_of_text" => Ok(text::parse_int(args[0].as_text())),
        "f64_of_text" => Ok(text::parse_f64(args[0].as_text())),
        "text_of_f64" => Ok(text::of_f64(args[0].as_f64())),
        "int_add_checked" | "int_sub_checked" | "int_mul_checked" | "int_div_checked"
        | "int_rem_checked" => {
            let (a, b) = (args[0].as_int(), args[1].as_int());
            let r = match name {
                "int_add_checked" => a.checked_add(b),
                "int_sub_checked" => a.checked_sub(b),
                "int_mul_checked" => a.checked_mul(b),
                "int_div_checked" => a.checked_div(b),
                _ => a.checked_rem(b),
            };
            Ok(match r {
                Some(v) => Value::variant(0, vec![Value::Int(v)]),
                None => Value::variant(1, Vec::new()),
            })
        }
        "f64_round" => Ok(Value::F64(args[0].as_f64().round())),
        "f64_floor" => Ok(Value::F64(args[0].as_f64().floor())),
        "f64_ceil" => Ok(Value::F64(args[0].as_f64().ceil())),
        "f64_abs" => Ok(Value::F64(args[0].as_f64().abs())),
        "f64_sqrt" => Ok(Value::F64(args[0].as_f64().sqrt())),
        "text_of_f64_fixed" => {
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
        "f64_of_int" => Ok(Value::F64(args[0].as_int() as f64)),
        "int_of_f64" => text::int_of_f64(args[0].as_f64()),
        "list_length" => Ok(Value::Int(args[0].as_list().len() as i64)),
        "list_push" => {
            let item = args.pop().expect("list_push takes two values");
            let mut list = args.pop().expect("list_push takes two values").into_list();
            list.make_mut().push(item);
            Ok(Value::List(list))
        }
        "list_set" => {
            let item = args.pop().expect("list_set takes three values");
            let index = args.pop().expect("list_set takes three values").as_int();
            let mut list = args.pop().expect("list_set takes three values").into_list();
            let i = in_list(index, list.len())?;
            list.make_mut()[i] = item;
            Ok(Value::List(list))
        }
        "list_slice" => {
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
        "list_sort" => {
            let elem = types.first().expect("the checker records list_sort's type");
            let mut list = args.pop().expect("list_sort takes one value").into_list();
            list.make_mut().sort_by(|a, b| order(ws, elem, a, b));
            Ok(Value::List(list))
        }
        "list_sort_by_keys" => {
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
        "list_contains" => Ok(Value::Bool(args[0].as_list().contains(&args[1]))),
        "list_index_of" => Ok(match args[0].as_list().iter().position(|v| *v == args[1]) {
            Some(i) => Value::variant(0, vec![Value::Int(i as i64)]),
            None => Value::variant(1, Vec::new()),
        }),
        "list_reverse" => {
            let mut list = args
                .pop()
                .expect("list_reverse takes one value")
                .into_list();
            list.make_mut().reverse();
            Ok(Value::List(list))
        }
        "list_insert" => {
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
        "list_remove" => {
            let index = args.pop().expect("list_remove takes two values").as_int();
            let mut list = args
                .pop()
                .expect("list_remove takes two values")
                .into_list();
            let i = in_list(index, list.len())?;
            list.make_mut().remove(i);
            Ok(Value::List(list))
        }
        "list_range" => {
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
        "json_parse" => Ok(json_value::parse(args[0].as_text())),
        "json_text" => Ok(json_value::to_text(&args[0])),
        "map_empty" => Ok(Value::Map(Map::default())),
        "map_size" => Ok(Value::Int(args[0].as_map().len() as i64)),
        "map_get" => {
            let key = Key(args.pop().expect("map_get takes two values"));
            Ok(match args[0].as_map().get(&key) {
                Some(v) => Value::variant(0, vec![v.clone()]),
                None => Value::variant(1, Vec::new()),
            })
        }
        "map_has" => {
            let key = Key(args.pop().expect("map_has takes two values"));
            Ok(Value::Bool(args[0].as_map().get(&key).is_some()))
        }
        "map_set" => {
            let value = args.pop().expect("map_set takes three values");
            let key = Key(args.pop().expect("map_set takes three values"));
            let mut map = args.pop().expect("map_set takes three values").into_map();
            map.make_mut().insert(key, value);
            Ok(Value::Map(map))
        }
        "map_remove" => {
            let key = Key(args.pop().expect("map_remove takes two values"));
            let mut map = args.pop().expect("map_remove takes two values").into_map();
            // Removing a missing key leaves the map as it is, without a copy.
            if map.get(&key).is_some() {
                map.make_mut().remove(&key);
            }
            Ok(Value::Map(map))
        }
        "map_keys" => Ok(Value::List(
            args[0]
                .as_map()
                .iter()
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>()
                .into(),
        )),
        "map_values" => Ok(Value::List(
            args[0]
                .as_map()
                .iter()
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>()
                .into(),
        )),
        "list_concat" => {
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
        other => Err(format!("the runtime has no function `{other}`")),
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
        (Ty::Unit, Value::Unit) | (Ty::Bool, Value::Bool(_)) | (Ty::Text, Value::Text { .. }) => {
            true
        }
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
    let mut out = vec![at(cur)];
    out.extend(frames.iter().rev().map(at));
    Trap {
        message,
        frames: out,
    }
}

/// Runs `entry` with `args`. The workspace must have no errors.
pub fn run(
    ws: &Workspace,
    entry: SymbolId,
    args: Vec<Value>,
    host: &mut dyn Host,
    limits: Limits,
) -> Result<Value, Trap> {
    let no_frames = |message: String| Trap {
        message,
        frames: Vec::new(),
    };
    let chunk = ws
        .chunk(entry)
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
    stack.resize(chunk.nlocals as usize, Value::Unit);
    let mut frames: Vec<Frame> = Vec::new();
    let mut cur = Frame {
        chunk,
        pc: 0,
        base: 0,
    };
    let mut steps: u64 = 0;
    let max_steps = limits.max_steps.unwrap_or(u64::MAX);
    macro_rules! fail {
        ($msg:expr) => {
            return Err(trap($msg, &cur, &frames))
        };
    }
    macro_rules! pop {
        () => {
            stack.pop().expect("the compiler keeps the stack balanced")
        };
    }
    loop {
        let op = cur.chunk.code[cur.pc];
        cur.pc += 1;
        steps += 1;
        if steps > max_steps {
            fail!(format!("the program ran more than {max_steps} steps"));
        }
        match op {
            Op::Const(i) => stack.push(cur.chunk.consts[i as usize].clone()),
            Op::Unit => stack.push(Value::Unit),
            Op::True => stack.push(Value::Bool(true)),
            Op::False => stack.push(Value::Bool(false)),
            Op::Load(s) => stack.push(stack[cur.base + s as usize].clone()),
            Op::Take(s) => {
                let v = std::mem::replace(&mut stack[cur.base + s as usize], Value::Unit);
                stack.push(v);
            }
            Op::Store(s) => {
                let v = pop!();
                stack[cur.base + s as usize] = v;
            }
            Op::Pop => {
                pop!();
            }
            Op::Dup => {
                let v = stack
                    .last()
                    .expect("the compiler keeps the stack balanced")
                    .clone();
                stack.push(v);
            }
            Op::Add(n) | Op::Sub(n) | Op::Mul(n) | Op::Div(n) | Op::Rem(n) => {
                let b = pop!();
                let a = pop!();
                match arith(op, n, &a, &b) {
                    Ok(v) => stack.push(v),
                    Err(m) => fail!(m),
                }
            }
            Op::Neg(n) => {
                let a = pop!();
                if n == Num::F64 {
                    stack.push(Value::F64(-a.as_f64()));
                } else {
                    let v = -wide(n, a.as_int());
                    if !fits(n, v) {
                        fail!(format!(
                            "integer overflow: the result of `-` does not fit in {}",
                            n.name()
                        ));
                    }
                    stack.push(Value::Int(narrow(n, v)));
                }
            }
            Op::Lt(n) | Op::Le(n) | Op::Gt(n) | Op::Ge(n) => {
                let b = pop!();
                let a = pop!();
                stack.push(Value::Bool(compare(op, n, &a, &b)));
            }
            Op::Eq => {
                let b = pop!();
                let a = pop!();
                stack.push(Value::Bool(a == b));
            }
            Op::Ne => {
                let b = pop!();
                let a = pop!();
                stack.push(Value::Bool(a != b));
            }
            Op::Not => {
                let a = pop!();
                stack.push(Value::Bool(!a.as_bool()));
            }
            Op::Concat => {
                let b = pop!();
                let a = pop!();
                let ((x, xa), (y, ya)) = (a.as_text_ascii(), b.as_text_ascii());
                let mut s = String::with_capacity(x.len() + y.len());
                s.push_str(x);
                s.push_str(y);
                stack.push(Value::text_of(s, xa && ya));
            }
            Op::CompareText(rel) => {
                let b = pop!();
                let a = pop!();
                // UTF-8 byte order is code point order.
                let (x, y) = (a.as_text(), b.as_text());
                stack.push(Value::Bool(match rel {
                    Rel::Lt => x < y,
                    Rel::Le => x <= y,
                    Rel::Gt => x > y,
                    Rel::Ge => x >= y,
                }));
            }
            Op::Jump(t) => cur.pc = t as usize,
            Op::JumpIfFalse(t) => {
                if !pop!().as_bool() {
                    cur.pc = t as usize;
                }
            }
            Op::JumpIfTrue(t) => {
                if pop!().as_bool() {
                    cur.pc = t as usize;
                }
            }
            Op::Call { func, argc } => {
                if frames.len() + 1 >= MAX_FRAMES {
                    fail!(format!(
                        "stack overflow: more than {MAX_FRAMES} nested calls"
                    ));
                }
                let Some(chunk) = ws.chunk(func) else {
                    fail!(format!("`{}` has no body", ws.qualified_name(func)));
                };
                let base = stack.len() - argc as usize;
                stack.resize(base + chunk.nlocals as usize, Value::Unit);
                let callee = Frame { chunk, pc: 0, base };
                frames.push(std::mem::replace(&mut cur, callee));
            }
            Op::FuncRef(func) => {
                stack.push(Value::Func(Func::new(Callee::Named(func), Vec::new())));
            }
            Op::MakeClosure { index, captures } => {
                let held = stack.split_off(stack.len() - captures as usize);
                let callee = Callee::Lambda {
                    owner: cur.chunk.symbol,
                    index,
                };
                stack.push(Value::Func(Func::new(callee, held)));
            }
            Op::CallValue(argc) => {
                if frames.len() + 1 >= MAX_FRAMES {
                    fail!(format!(
                        "stack overflow: more than {MAX_FRAMES} nested calls"
                    ));
                }
                let base = stack.len() - argc as usize;
                let Value::Func(f) = stack.remove(base - 1) else {
                    panic!(
                        "called a value that is not a function; the checker should prevent this"
                    );
                };
                let base = base - 1;
                let chunk = match f.0.callee {
                    Callee::Named(func) if is_extern(ws, func) => {
                        let args = stack.split_off(base);
                        match call_extern(ws, func, args, &[], host) {
                            Ok(v) => stack.push(v),
                            Err(m) => fail!(m),
                        }
                        continue;
                    }
                    Callee::Named(func) => match ws.chunk(func) {
                        Some(chunk) => chunk,
                        None => fail!(format!("`{}` has no body", ws.qualified_name(func))),
                    },
                    Callee::Lambda { owner, index } => match ws.chunk(owner) {
                        Some(chunk) => chunk.lambdas[index as usize].clone(),
                        None => fail!(format!("`{}` has no body", ws.qualified_name(owner))),
                    },
                };
                stack.extend(f.0.captures.iter().cloned());
                stack.resize(base + chunk.nlocals as usize, Value::Unit);
                let callee = Frame { chunk, pc: 0, base };
                frames.push(std::mem::replace(&mut cur, callee));
            }
            Op::CallExtern { func, argc, types } => {
                let args = stack.split_off(stack.len() - argc as usize);
                let types = cur.chunk.types.get(types as usize).map_or(&[][..], |t| t);
                match call_extern(ws, func, args, types, host) {
                    Ok(v) => stack.push(v),
                    Err(m) => fail!(m),
                }
            }
            Op::Return => {
                let v = pop!();
                stack.truncate(cur.base);
                match frames.pop() {
                    Some(caller) => {
                        cur = caller;
                        stack.push(v);
                    }
                    None => {
                        if let Err(m) = host.finish() {
                            fail!(m);
                        }
                        return Ok(v);
                    }
                }
            }
            Op::MakeRecord(n) => {
                let fields = stack.split_off(stack.len() - n as usize);
                stack.push(Value::Record(fields.into()));
            }
            Op::Field(i) => match pop!() {
                Value::Record(fields) => stack.push(fields[i as usize].clone()),
                other => panic!("field of {other:?}; the checker should prevent this"),
            },
            Op::MakeVariant { tag, n } => {
                let values = stack.split_off(stack.len() - n as usize);
                stack.push(Value::variant(tag, values));
            }
            Op::TagIs(t) => {
                let v = pop!();
                stack.push(Value::Bool(matches!(v, Value::Variant(tag, _) if tag == t)));
            }
            Op::Payload(i) => match pop!() {
                Value::Variant(_, Some(values)) => stack.push(values[i as usize].clone()),
                other => panic!("payload of {other:?}; the checker should prevent this"),
            },
            Op::Trap(i) => fail!(cur.chunk.messages[i as usize].clone()),
            Op::MakeList(n) => {
                let items = stack.split_off(stack.len() - n as usize);
                stack.push(Value::List(items.into()));
            }
            Op::Index => {
                let index = pop!().as_int();
                let list = pop!();
                let items = list.as_list();
                match in_list(index, items.len()) {
                    Ok(i) => stack.push(items[i].clone()),
                    Err(m) => fail!(m),
                }
            }
            Op::ListLen => {
                let n = pop!().as_list().len();
                stack.push(Value::Int(n as i64));
            }
        }
    }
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
