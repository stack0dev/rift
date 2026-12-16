//! Generated inputs for laws.
//!
//! The interpreter and machine code trust types, so every value made here must have its
//! static type exactly: every field of a record, a valid case of a union, an integer in
//! the range of its type, and a finite `F64`.
//!
//! `value` makes a random value of a size from 0 up. Size 0 gives the smallest value of
//! the type. The parts of a list, map, option, result, or union case have half the size,
//! and a record's fields the same size, so a recursive type ends. `problem` tells the
//! checker why a type cannot be generated.

use std::collections::{HashMap, HashSet};

use crate::check::{Iface, IntKind, SymbolId, Ty, subst};
use crate::store::Workspace;
use crate::synth::Rng;
use crate::value::{Key, Map, Value};

/// The characters of generated text: letters, digits, a space, characters that text
/// literals escape, and characters of two and three bytes in UTF-8.
const CHARS: [char; 13] = [
    'a', 'b', 'z', 'A', 'Q', '0', '7', ' ', '"', '\\', '\n', 'é', '日',
];

/// How deep a generated value nests before every part below is the smallest value.
const MAX_DEPTH: u32 = 12;

/// How many parts one generated value can have before the rest are the smallest values.
const MAX_PARTS: u32 = 2000;

/// How many named types deep `smallest` looks for a finite value.
const MAX_NAMED_DEPTH: u32 = 32;

/// Why a type cannot be generated.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// A function type is somewhere inside it.
    Function,
    /// A map key type that is not `Bool`, `Text`, an integer type, or a nominal type
    /// over one of those.
    Key(Ty),
    /// It has no finite value, like a record that holds itself.
    Infinite,
    /// A task is somewhere inside it: a task exists only where a `spawn` makes it.
    Task,
    /// A channel is somewhere inside it: a channel exists only where `channel` makes it.
    Channel,
    /// A listener or a connection is somewhere inside it: one exists only where the
    /// network functions make it.
    Socket,
}

/// Finds the smallest value of a type: `0`, `false`, `""`, an empty list or map, `None`,
/// and for a union the first case that has a value of the least depth.
pub struct Smallest<'a, F: FnMut(SymbolId) -> Option<&'a Iface>> {
    iface: F,
    /// Results by type and the depth of named types left.
    memo: HashMap<(Ty, u32), Option<Value>>,
}

impl<'a, F: FnMut(SymbolId) -> Option<&'a Iface>> Smallest<'a, F> {
    pub fn new(iface: F) -> Self {
        Smallest {
            iface,
            memo: HashMap::new(),
        }
    }

    /// The smallest value of `ty`, or `None` when it has no finite value.
    pub fn of(&mut self, ty: &Ty) -> Option<Value> {
        (0..=MAX_NAMED_DEPTH).find_map(|d| self.within(ty, d))
    }

    /// The smallest value of `ty` that nests at most `d` named types.
    fn within(&mut self, ty: &Ty, d: u32) -> Option<Value> {
        match ty {
            Ty::Unit => Some(Value::Unit),
            Ty::Bool => Some(Value::Bool(false)),
            Ty::Text => Some(Value::text("")),
            Ty::Bytes => Some(Value::Bytes(crate::value::Bytes::new())),
            Ty::F64 => Some(Value::F64(0.0)),
            Ty::Int(_) => Some(Value::Int(0)),
            Ty::List(_) => Some(Value::List(Vec::new().into())),
            Ty::Map(..) => Some(Value::Map(Map::default())),
            Ty::Option(_) => Some(Value::variant(1, Vec::new())),
            Ty::Result(ok, err) => match self.within(ok, d) {
                Some(v) => Some(Value::variant(0, vec![v])),
                None => self.within(err, d).map(|e| Value::variant(1, vec![e])),
            },
            Ty::Named(id, args) => {
                if d == 0 {
                    return None;
                }
                let key = (ty.clone(), d);
                if let Some(v) = self.memo.get(&key) {
                    return v.clone();
                }
                let found = match (self.iface)(*id) {
                    Some(Iface::Nominal { range: Some(r), .. }) => {
                        Some(Value::Int(0.clamp(r.lo, r.hi)))
                    }
                    Some(Iface::Nominal { inner, .. }) => self.within(&subst(inner, args), d - 1),
                    Some(Iface::Record { fields, .. }) => fields
                        .iter()
                        .map(|(_, t)| self.within(&subst(t, args), d - 1))
                        .collect::<Option<Vec<Value>>>()
                        .map(|vs| Value::Record(vs.into())),
                    Some(Iface::Union { variants, .. }) => {
                        variants.iter().enumerate().find_map(|(tag, (_, payload))| {
                            payload
                                .iter()
                                .map(|t| self.within(&subst(t, args), d - 1))
                                .collect::<Option<Vec<Value>>>()
                                .map(|vs| Value::variant(tag as u16, vs))
                        })
                    }
                    _ => None,
                };
                self.memo.insert(key, found.clone());
                found
            }
            Ty::Fn(_)
            | Ty::Task(_)
            | Ty::Channel(_)
            | Ty::Listener
            | Ty::Conn
            | Ty::UdpSocket
            | Ty::Param(_)
            | Ty::Error => None,
        }
    }
}

/// Why `ty` cannot be generated, or `None` when it can. A type with an error in it has
/// no problem here; the error is reported where it is.
pub fn problem<'a>(ty: &Ty, iface: impl FnMut(SymbolId) -> Option<&'a Iface>) -> Option<Problem> {
    let mut walk = Walk {
        smallest: Smallest::new(iface),
        seen: HashSet::new(),
        error: false,
    };
    let found = walk.parts(ty, 0);
    if walk.error {
        return None;
    }
    if found.is_some() {
        return found;
    }
    walk.smallest.of(ty).is_none().then_some(Problem::Infinite)
}

/// Visits every type inside a type once.
struct Walk<'a, F: FnMut(SymbolId) -> Option<&'a Iface>> {
    smallest: Smallest<'a, F>,
    seen: HashSet<Ty>,
    error: bool,
}

impl<'a, F: FnMut(SymbolId) -> Option<&'a Iface>> Walk<'a, F> {
    /// A function or a wrong map key inside `ty`. `depth` counts named types, so a type
    /// that grows each time it names itself still ends.
    fn parts(&mut self, ty: &Ty, depth: u32) -> Option<Problem> {
        match ty {
            Ty::Unit | Ty::Bool | Ty::Text | Ty::Bytes | Ty::F64 | Ty::Int(_) => None,
            Ty::Fn(_) => Some(Problem::Function),
            Ty::Task(_) => Some(Problem::Task),
            Ty::Channel(_) => Some(Problem::Channel),
            Ty::Listener | Ty::Conn | Ty::UdpSocket => Some(Problem::Socket),
            Ty::Param(_) | Ty::Error => {
                self.error = true;
                None
            }
            Ty::Option(t) | Ty::List(t) => self.parts(t, depth),
            Ty::Result(a, b) => self.parts(a, depth).or_else(|| self.parts(b, depth)),
            Ty::Map(k, v) => {
                if !self.key(k, &mut Vec::new()) {
                    return Some(Problem::Key((**k).clone()));
                }
                self.parts(k, depth).or_else(|| self.parts(v, depth))
            }
            Ty::Named(id, args) => {
                if depth > MAX_NAMED_DEPTH || !self.seen.insert(ty.clone()) {
                    return None;
                }
                let inner: Vec<Ty> = match (self.smallest.iface)(*id) {
                    Some(Iface::Nominal { inner, .. }) => vec![subst(inner, args)],
                    Some(Iface::Record { fields, .. }) => {
                        fields.iter().map(|(_, t)| subst(t, args)).collect()
                    }
                    Some(Iface::Union { variants, .. }) => variants
                        .iter()
                        .flat_map(|(_, p)| p.iter().map(|t| subst(t, args)))
                        .collect(),
                    _ => {
                        self.error = true;
                        Vec::new()
                    }
                };
                inner.iter().find_map(|t| self.parts(t, depth + 1))
            }
        }
    }

    /// Whether `ty` can be a map key. `seen` holds the nominal types already unwrapped.
    fn key(&mut self, ty: &Ty, seen: &mut Vec<SymbolId>) -> bool {
        match ty {
            Ty::Bool | Ty::Text | Ty::Bytes | Ty::Int(_) => true,
            Ty::Param(_) | Ty::Error => {
                self.error = true;
                true
            }
            Ty::Named(id, _) if !seen.contains(id) => {
                seen.push(*id);
                match (self.smallest.iface)(*id) {
                    Some(Iface::Nominal { inner, .. }) => self.key(inner, seen),
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

/// Makes random values of the types of one workspace.
pub struct Generator<'w> {
    ws: &'w Workspace,
    smallest: Smallest<'w, Box<dyn FnMut(SymbolId) -> Option<&'w Iface> + 'w>>,
    /// Parts left in the value being made; see `MAX_PARTS`.
    parts: u32,
}

impl<'w> Generator<'w> {
    pub fn new(ws: &'w Workspace) -> Generator<'w> {
        let iface = move |id: SymbolId| ws.ifaces.get(id as usize).and_then(Option::as_ref);
        Generator {
            ws,
            smallest: Smallest::new(Box::new(iface)),
            parts: 0,
        }
    }

    /// A value of `ty` of about `size`. The type must have no problem (see `problem`).
    pub fn value(&mut self, ty: &Ty, size: u32, rng: &mut Rng) -> Value {
        self.parts = MAX_PARTS;
        self.make(ty, size, 0, rng)
    }

    fn smallest(&mut self, ty: &Ty) -> Value {
        self.smallest.of(ty).unwrap_or_else(|| {
            panic!("{ty:?} has no finite value; the checker should prevent this")
        })
    }

    fn finite(&mut self, ty: &Ty) -> bool {
        self.smallest.of(ty).is_some()
    }

    fn make(&mut self, ty: &Ty, size: u32, depth: u32, rng: &mut Rng) -> Value {
        if size == 0 || depth >= MAX_DEPTH || self.parts == 0 {
            return self.smallest(ty);
        }
        self.parts -= 1;
        let below = depth + 1;
        let ws = self.ws;
        match ty {
            Ty::Unit => Value::Unit,
            Ty::Bool => Value::Bool(rng.next_u64() & 1 == 1),
            Ty::Int(kind) => Value::Int(int(*kind, size, rng)),
            Ty::F64 => Value::F64(float(size, rng)),
            Ty::Text => {
                let len = pick(rng, size as u64 + 1);
                let s: String = (0..len).map(|_| character(rng)).collect();
                Value::text(&s)
            }
            Ty::Bytes => {
                let len = pick(rng, size as u64 + 1);
                let b: Vec<u8> = (0..len).map(|_| byte(rng)).collect();
                Value::Bytes(crate::value::Bytes::from_slice(&b))
            }
            Ty::List(t) => {
                if !self.finite(t) {
                    return self.smallest(ty);
                }
                let len = pick(rng, size as u64 + 1);
                let items: Vec<Value> = (0..len)
                    .map(|_| self.make(t, size / 2, below, rng))
                    .collect();
                Value::List(items.into())
            }
            Ty::Map(k, v) => {
                if !self.finite(v) {
                    return self.smallest(ty);
                }
                let len = pick(rng, size as u64 + 1);
                let mut map = Map::with_capacity(len as usize);
                let data = map.make_mut();
                for _ in 0..len {
                    let key = self.make(k, size / 2, below, rng);
                    let value = self.make(v, size / 2, below, rng);
                    data.insert(Key(key), value);
                }
                Value::Map(map)
            }
            Ty::Option(t) => {
                if pick(rng, 4) == 0 || !self.finite(t) {
                    return Value::variant(1, Vec::new());
                }
                Value::variant(0, vec![self.make(t, size / 2, below, rng)])
            }
            Ty::Result(ok, err) => {
                let use_err = match (self.finite(ok), self.finite(err)) {
                    (true, true) => pick(rng, 4) == 0,
                    (ok_finite, _) => !ok_finite,
                };
                if use_err {
                    Value::variant(1, vec![self.make(err, size / 2, below, rng)])
                } else {
                    Value::variant(0, vec![self.make(ok, size / 2, below, rng)])
                }
            }
            Ty::Named(id, args) => match ws.ifaces.get(*id as usize).and_then(Option::as_ref) {
                Some(Iface::Nominal { range: Some(r), .. }) => Value::Int(int_in_range(
                    IntKind::I64,
                    r.lo.into(),
                    r.hi.into(),
                    size,
                    rng,
                )),
                Some(Iface::Nominal { inner, .. }) => {
                    self.make(&subst(inner, args), size, below, rng)
                }
                Some(Iface::Record { fields, .. }) => {
                    let values: Vec<Value> = fields
                        .iter()
                        .map(|(_, t)| self.make(&subst(t, args), size, below, rng))
                        .collect();
                    Value::Record(values.into())
                }
                Some(Iface::Union { variants, .. }) => {
                    let cases: Vec<(usize, Vec<Ty>)> = variants
                        .iter()
                        .enumerate()
                        .map(|(tag, (_, p))| (tag, p.iter().map(|t| subst(t, args)).collect()))
                        .collect();
                    let cases: Vec<(usize, Vec<Ty>)> = cases
                        .into_iter()
                        .filter(|(_, p)| p.iter().all(|t| self.finite(t)))
                        .collect();
                    let (tag, payload) = &cases[pick(rng, cases.len() as u64) as usize];
                    let values = payload
                        .iter()
                        .map(|t| self.make(t, size / 2, below, rng))
                        .collect::<Vec<_>>();
                    Value::variant(*tag as u16, values)
                }
                _ => panic!("{ty:?} is not a type with values; the checker should prevent this"),
            },
            Ty::Fn(_)
            | Ty::Task(_)
            | Ty::Channel(_)
            | Ty::Listener
            | Ty::Conn
            | Ty::UdpSocket
            | Ty::Param(_)
            | Ty::Error => {
                panic!("{ty:?} cannot be generated; the checker should prevent this")
            }
        }
    }
}

/// A value of `ty` of about `size` in the workspace `ws`.
pub fn value(ws: &Workspace, ty: &Ty, size: u32, rng: &mut Rng) -> Value {
    Generator::new(ws).value(ty, size, rng)
}

/// A number in `0..n`. `n` must be above 0.
fn pick(rng: &mut Rng, n: u64) -> u64 {
    rng.range(0, n)
}

fn character(rng: &mut Rng) -> char {
    CHARS[pick(rng, CHARS.len() as u64) as usize]
}

/// A byte of a generated `Bytes`: 0, 255, an ASCII letter, or any byte, each a quarter of
/// the time.
fn byte(rng: &mut Rng) -> u8 {
    match pick(rng, 4) {
        0 => 0,
        1 => 255,
        2 => b'a' + pick(rng, 26) as u8,
        _ => pick(rng, 256) as u8,
    }
}

/// The smallest and the largest value of an integer type.
pub fn int_bounds(kind: IntKind) -> (i128, i128) {
    match kind {
        IntKind::I32 => (i32::MIN as i128, i32::MAX as i128),
        IntKind::I64 => (i64::MIN as i128, i64::MAX as i128),
        IntKind::U8 => (0, u8::MAX as i128),
        IntKind::U32 => (0, u32::MAX as i128),
        IntKind::U64 => (0, u64::MAX as i128),
    }
}

fn pick_in(rng: &mut Rng, lo: i128, hi: i128) -> i128 {
    if lo >= hi {
        return lo;
    }
    let span = (hi - lo) as u128;
    if span >= u64::MAX as u128 {
        lo + rng.next_u64() as i128
    } else {
        lo + pick(rng, (span + 1) as u64) as i128
    }
}

/// An integer of type `kind` inside `[lo, hi]` (clamped to `kind`'s range), mixing
/// boundary values, full-range uniform draws, and size-scaled draws so constrained
/// `law` `requires` clauses still test edge cases and large values.
pub fn int_in_range(kind: IntKind, lo: i128, hi: i128, size: u32, rng: &mut Rng) -> i64 {
    let (ty_lo, ty_hi) = int_bounds(kind);
    let lo = lo.max(ty_lo);
    let hi = hi.min(ty_hi);
    let n: i128 = if lo >= hi {
        lo
    } else {
        match pick(rng, 8) {
            0 | 1 => {
                let edges = [0, 1, -1, lo, lo.saturating_add(1), hi, hi.saturating_sub(1)];
                let edges: Vec<i128> = edges
                    .into_iter()
                    .filter(|e| (lo..=hi).contains(e))
                    .collect();
                edges[pick(rng, edges.len() as u64) as usize]
            }
            2 => pick_in(rng, lo, hi),
            _ => {
                let m = (size as i128) * (size as i128) + 1;
                if lo <= m && hi >= -m {
                    pick_in(rng, lo.max(-m), hi.min(m))
                } else if lo > m {
                    pick_in(rng, lo, hi.min(lo.saturating_add(m)))
                } else {
                    pick_in(rng, lo.max(hi.saturating_sub(m)), hi)
                }
            }
        }
    };
    if kind == IntKind::U64 {
        n as u64 as i64
    } else {
        n as i64
    }
}

/// An integer of type `kind`, stored as the run time stores it: a `U64` above
/// `i64::MAX` as its bit pattern.
fn int(kind: IntKind, size: u32, rng: &mut Rng) -> i64 {
    let (lo, hi) = int_bounds(kind);
    let n: i128 = match pick(rng, 8) {
        0 | 1 => {
            let edges = [0, 1, -1, lo, lo + 1, hi, hi - 1];
            let edges: Vec<i128> = edges
                .into_iter()
                .filter(|e| (lo..=hi).contains(e))
                .collect();
            edges[pick(rng, edges.len() as u64) as usize]
        }
        2 => lo + (rng.next_u64() as i128) % (hi - lo + 1),
        _ => {
            let m = (size as i128) * (size as i128);
            let from = (-m).max(lo);
            let to = m.min(hi);
            from + pick(rng, (to - from + 1) as u64) as i128
        }
    };
    if kind == IntKind::U64 {
        n as u64 as i64
    } else {
        n as i64
    }
}

/// A finite `F64`: one of a few simple values, a small whole number, or a number of
/// magnitude up to `size * size` with a fraction.
fn float(size: u32, rng: &mut Rng) -> f64 {
    let s = size as i64;
    match pick(rng, 6) {
        0 => [0.0, 1.0, -1.0, 0.5][pick(rng, 4) as usize],
        1 => (pick(rng, 2 * s as u64 + 1) as i64 - s) as f64,
        _ => {
            let m = s * s * 1000;
            (pick(rng, 2 * m as u64 + 1) as i64 - m) as f64 / 1000.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::Ty;

    const TYPES: &str = "module m

type Pair<A, B> = record {
  first: A
  second: B
}

type Shape = union {
  Dot
  Circle(F64)
  Box(I32, Text)
}

type Id = nominal U64

type Port = refined I64(1, 65535)

type Key = nominal Text

type Tree = union {
  Node(Tree, Tree)
  Leaf(U8)
}

type Json = union {
  Null
  Bool(Bool)
  Int(I64)
  Float(F64)
  Text(Text)
  Array(List<Json>)
  Object(Map<Text, Json>)
}

type Chain = record {
  value: I32
  next: Option<Chain>
  others: List<Chain>
}

type Endless = record {
  next: Endless
}

type MaybeEndless = union {
  Never(Endless)
  Done
}

type Holder = record {
  run: fn(I64) -> I64
}

type Rec = record {
  n: I64
}
";

    fn workspace() -> Workspace {
        let (ws, _) = Workspace::build(vec![("m.rift".into(), TYPES.into())], 1);
        assert_eq!(ws.error_count(), 0, "{:#?}", ws.errors());
        ws
    }

    fn named(ws: &Workspace, name: &str, args: Vec<Ty>) -> Ty {
        Ty::Named(ws.lookup("m", name).unwrap(), args)
    }

    fn i64t() -> Ty {
        Ty::Int(IntKind::I64)
    }

    /// One type of each kind the generator makes, with the workspace's named types.
    fn types(ws: &Workspace) -> Vec<Ty> {
        let mut out = vec![
            named(ws, "Port", vec![]),
            Ty::Unit,
            Ty::Bool,
            Ty::Text,
            Ty::F64,
            Ty::Int(IntKind::I32),
            Ty::Int(IntKind::I64),
            Ty::Int(IntKind::U8),
            Ty::Int(IntKind::U32),
            Ty::Int(IntKind::U64),
            Ty::List(Box::new(i64t())),
            Ty::Map(Box::new(Ty::Text), Box::new(Ty::Int(IntKind::U8))),
            Ty::Option(Box::new(Ty::Bool)),
            Ty::Result(Box::new(i64t()), Box::new(Ty::Text)),
            Ty::List(Box::new(Ty::List(Box::new(Ty::Text)))),
        ];
        out.push(named(ws, "Pair", vec![Ty::Text, Ty::Int(IntKind::U32)]));
        for name in ["Shape", "Id", "Tree", "Json", "Chain", "MaybeEndless"] {
            out.push(named(ws, name, Vec::new()));
        }
        out.push(Ty::Map(
            Box::new(named(ws, "Key", Vec::new())),
            Box::new(named(ws, "Shape", Vec::new())),
        ));
        out.push(Ty::Result(
            Box::new(named(ws, "Endless", Vec::new())),
            Box::new(Ty::Text),
        ));
        out.push(Ty::List(Box::new(named(ws, "Endless", Vec::new()))));
        out
    }

    /// Whether `v` is a value of type `ty`, checked part by part from the type alone.
    fn valid(ws: &Workspace, v: &Value, ty: &Ty) -> bool {
        match (ty, v) {
            (Ty::Unit, Value::Unit) | (Ty::Bool, Value::Bool(_)) | (Ty::Text, Value::Text(_)) => {
                true
            }
            (Ty::F64, Value::F64(f)) => f.is_finite(),
            (Ty::Int(kind), Value::Int(n)) => {
                let (lo, hi) = int_bounds(*kind);
                let n = if *kind == IntKind::U64 {
                    *n as u64 as i128
                } else {
                    *n as i128
                };
                lo <= n && n <= hi
            }
            (Ty::List(t), Value::List(items)) => items.iter().all(|x| valid(ws, &x, t)),
            (Ty::Map(k, t), Value::Map(m)) => m
                .iter()
                .all(|(key, x)| Key::allowed(key) && valid(ws, key, k) && valid(ws, x, t)),
            (Ty::Option(t), Value::Variant(0, Some(f))) => f.len() == 1 && valid(ws, &f[0], t),
            (Ty::Option(_), Value::Variant(1, None)) => true,
            (Ty::Result(t, _), Value::Variant(0, Some(f)))
            | (Ty::Result(_, t), Value::Variant(1, Some(f))) => f.len() == 1 && valid(ws, &f[0], t),
            (Ty::Named(id, args), v) => match (ws.ifaces[*id as usize].as_ref(), v) {
                (Some(Iface::Nominal { range: Some(r), .. }), Value::Int(n)) => {
                    (r.lo..=r.hi).contains(n)
                }
                (Some(Iface::Nominal { inner, .. }), v) => valid(ws, v, &subst(inner, args)),
                (Some(Iface::Record { fields, .. }), Value::Record(f)) => {
                    f.len() == fields.len()
                        && fields
                            .iter()
                            .zip(f.iter())
                            .all(|((_, t), x)| valid(ws, x, &subst(t, args)))
                }
                (Some(Iface::Union { variants, .. }), Value::Variant(tag, f)) => {
                    let Some((_, payload)) = variants.get(*tag as usize) else {
                        return false;
                    };
                    let values = f.as_deref().unwrap_or(&[]);
                    values.len() == payload.len()
                        && payload
                            .iter()
                            .zip(values)
                            .all(|(t, x)| valid(ws, x, &subst(t, args)))
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// How many parts a value has.
    fn parts(v: &Value) -> usize {
        1 + match v {
            Value::Record(f) | Value::Variant(_, Some(f)) => f.iter().map(parts).sum(),
            Value::List(items) => items.iter().map(|x| parts(&x)).sum(),
            Value::Map(m) => m.iter().map(|(k, x)| parts(k) + parts(x)).sum(),
            Value::Text(t) => t.as_str().chars().count(),
            _ => 0,
        }
    }

    #[test]
    fn every_generated_value_has_its_type() {
        let ws = workspace();
        let mut g = Generator::new(&ws);
        let mut rng = Rng::new(7);
        for ty in types(&ws) {
            for size in 0..20 {
                for _ in 0..30 {
                    let v = g.value(&ty, size, &mut rng);
                    assert!(valid(&ws, &v, &ty), "{ty:?} at size {size}: {v:?}");
                }
            }
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_values() {
        let ws = workspace();
        let run = |seed: u64| {
            let mut g = Generator::new(&ws);
            let mut rng = Rng::new(seed);
            let mut out = Vec::new();
            for ty in types(&ws) {
                for size in 0..20 {
                    out.push(g.value(&ty, size, &mut rng));
                }
            }
            out
        };
        assert_eq!(run(3), run(3));
        assert_ne!(run(3), run(4));
    }

    #[test]
    fn size_zero_gives_the_smallest_value_of_each_type() {
        let ws = workspace();
        let mut rng = Rng::new(1);
        let mut g = Generator::new(&ws);
        let mut at_zero = |ty: Ty| g.value(&ty, 0, &mut rng);
        assert_eq!(at_zero(Ty::Int(IntKind::U64)), Value::Int(0));
        assert_eq!(at_zero(Ty::F64), Value::F64(0.0));
        assert_eq!(at_zero(Ty::Bool), Value::Bool(false));
        assert_eq!(at_zero(Ty::Text), Value::text(""));
        assert_eq!(
            at_zero(Ty::List(Box::new(i64t()))),
            Value::List(Vec::new().into())
        );
        assert_eq!(
            at_zero(Ty::Map(Box::new(Ty::Text), Box::new(i64t()))),
            Value::Map(Map::default())
        );
        assert_eq!(
            at_zero(Ty::Option(Box::new(i64t()))),
            Value::variant(1, Vec::new())
        );
        assert_eq!(
            at_zero(Ty::Result(Box::new(i64t()), Box::new(Ty::Text))),
            Value::variant(0, vec![Value::Int(0)])
        );
        assert_eq!(
            at_zero(named(&ws, "Pair", vec![Ty::Text, i64t()])),
            Value::Record(vec![Value::text(""), Value::Int(0)].into())
        );
        assert_eq!(
            at_zero(named(&ws, "Shape", Vec::new())),
            Value::variant(0, Vec::new())
        );
        assert_eq!(at_zero(named(&ws, "Id", Vec::new())), Value::Int(0));
        // The first case with a finite value of the least depth: `Leaf(0)`, not `Node`.
        assert_eq!(
            at_zero(named(&ws, "Tree", Vec::new())),
            Value::variant(1, vec![Value::Int(0)])
        );
        assert_eq!(
            at_zero(named(&ws, "MaybeEndless", Vec::new())),
            Value::variant(1, Vec::new())
        );
    }

    #[test]
    fn a_recursive_type_ends() {
        let ws = workspace();
        let mut g = Generator::new(&ws);
        let mut rng = Rng::new(11);
        for name in ["Tree", "Json", "Chain"] {
            let ty = named(&ws, name, Vec::new());
            for _ in 0..200 {
                let v = g.value(&ty, 19, &mut rng);
                assert!(parts(&v) < 50_000, "{name}: {}", parts(&v));
            }
        }
    }

    #[test]
    fn sizes_grow() {
        let ws = workspace();
        let mut g = Generator::new(&ws);
        let mut rng = Rng::new(5);
        let ty = Ty::List(Box::new(Ty::Text));
        let total = |g: &mut Generator, rng: &mut Rng, size: u32| -> usize {
            (0..200).map(|_| parts(&g.value(&ty, size, rng))).sum()
        };
        let sizes: Vec<usize> = [1, 5, 10, 19]
            .into_iter()
            .map(|size| total(&mut g, &mut rng, size))
            .collect();
        assert!(sizes.windows(2).all(|w| w[0] < w[1]), "{sizes:?}");
    }

    #[test]
    fn problems_name_functions_keys_and_types_with_no_finite_value() {
        let ws = workspace();
        let iface = |id: SymbolId| ws.ifaces[id as usize].as_ref();
        let holder = named(&ws, "Holder", Vec::new());
        assert_eq!(
            problem(&Ty::List(Box::new(holder)), iface),
            Some(Problem::Function)
        );
        let rec = named(&ws, "Rec", Vec::new());
        assert_eq!(
            problem(&Ty::Map(Box::new(rec.clone()), Box::new(i64t())), iface),
            Some(Problem::Key(rec))
        );
        let key = named(&ws, "Key", Vec::new());
        assert_eq!(
            problem(&Ty::Map(Box::new(key), Box::new(i64t())), iface),
            None
        );
        let endless = named(&ws, "Endless", Vec::new());
        assert_eq!(problem(&endless, iface), Some(Problem::Infinite));
        assert_eq!(problem(&Ty::List(Box::new(endless.clone())), iface), None);
        for name in ["Tree", "Json", "Chain", "MaybeEndless"] {
            assert_eq!(
                problem(&named(&ws, name, Vec::new()), iface),
                None,
                "{name}"
            );
        }
    }
}
