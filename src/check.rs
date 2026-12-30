//! Type and effect checking in two phases.
//!
//! `resolve_iface` turns one definition's signature into an `Iface`. It reads only the
//! headers (name, kind, arity) of the types it names, so all signatures resolve in parallel.
//!
//! `check_body` checks one function body. It reads only the `Iface`s of what the body
//! uses, so all bodies check in parallel, and an edit to one body re-checks only that body.
//!
//! Both phases record which symbols they read (`Deps`) so the store knows what to
//! re-check after an edit.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;

use crate::ast::*;
use crate::diag::{Diag, Edit, Repair};
use crate::exhaust::{Case, Coverage, DefBudget, Lit, Pat, TextLit, TooComplex};
use crate::r#gen::Problem;
use crate::lexer::{Fnv, Tok};
use crate::span::Span;

pub type SymbolId = u32;
pub type ModuleId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntKind {
    I32,
    I64,
    U8,
    U32,
    U64,
}

impl IntKind {
    pub fn name(self) -> &'static str {
        match self {
            IntKind::I32 => "I32",
            IntKind::I64 => "I64",
            IntKind::U8 => "U8",
            IntKind::U32 => "U32",
            IntKind::U64 => "U64",
        }
    }

    pub fn signed(self) -> bool {
        matches!(self, IntKind::I32 | IntKind::I64)
    }

    /// The width in bits.
    pub fn bits(self) -> u32 {
        match self {
            IntKind::U8 => 8,
            IntKind::I32 | IntKind::U32 => 32,
            IntKind::I64 | IntKind::U64 => 64,
        }
    }

    /// The largest literal that fits.
    fn max(self) -> u64 {
        match self {
            IntKind::I32 => i32::MAX as u64,
            IntKind::I64 => i64::MAX as u64,
            IntKind::U8 => u8::MAX as u64,
            IntKind::U32 => u32::MAX as u64,
            IntKind::U64 => u64::MAX,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Unit,
    Bool,
    Text,
    /// A sequence of bytes that cannot change, as `Text` cannot.
    Bytes,
    F64,
    Int(IntKind),
    Named(SymbolId, Vec<Ty>),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    List(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    /// A function value's type.
    Fn(Box<FnTy>),
    /// A task that gives a value of this type: `Task<T>`, the type of `spawn f(args)`.
    Task(Box<Ty>),
    /// A channel of values of this type: `Channel<T>`, made by `channel<T>(capacity)`.
    Channel(Box<Ty>),
    /// A socket that accepts connections: `Listener`, made by `net_listen`.
    Listener,
    /// A connection: `Conn`, made by `net_accept`, `net_connect`, `tls_accept`, and `tls_connect`.
    Conn,
    /// A UDP socket: `UdpSocket`, made by `udp_bind`.
    UdpSocket,
    /// The n-th type parameter of the enclosing definition.
    Param(u32),
    /// A type that failed to resolve. It matches everything, so one mistake gives one error.
    Error,
}

impl Ty {
    fn is_numeric(&self) -> bool {
        matches!(self, Ty::Int(_) | Ty::F64)
    }

    /// Whether the type nests more than `limit` levels. A leaf is one level. The walk
    /// stops as soon as the limit is passed.
    fn deeper_than(&self, limit: usize) -> bool {
        if limit == 0 {
            return true;
        }
        let inner = limit - 1;
        match self {
            Ty::Named(_, args) => args.iter().any(|t| t.deeper_than(inner)),
            Ty::Option(t) | Ty::List(t) | Ty::Task(t) | Ty::Channel(t) => t.deeper_than(inner),
            Ty::Result(a, b) | Ty::Map(a, b) => a.deeper_than(inner) || b.deeper_than(inner),
            Ty::Fn(f) => f.params.iter().any(|t| t.deeper_than(inner)) || f.ret.deeper_than(inner),
            Ty::Unit
            | Ty::Bool
            | Ty::Text
            | Ty::Bytes
            | Ty::F64
            | Ty::Int(_)
            | Ty::Listener
            | Ty::Conn
            | Ty::UdpSocket
            | Ty::Param(_)
            | Ty::Error => false,
        }
    }
}

/// The deepest type a value may have. Types written in source are limited by the
/// parser; this limits types built up by inference, such as `Some(Some(...))`
/// through a chain of constants.
const MAX_TYPE_DEPTH: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FnTy {
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub effects: Effects,
}

pub fn subst(t: &Ty, args: &[Ty]) -> Ty {
    if args.is_empty() {
        return t.clone();
    }
    match t {
        Ty::Param(i) => args.get(*i as usize).cloned().unwrap_or(Ty::Error),
        Ty::Named(id, a) => Ty::Named(*id, a.iter().map(|x| subst(x, args)).collect()),
        Ty::Option(x) => Ty::Option(Box::new(subst(x, args))),
        Ty::Result(a, b) => Ty::Result(Box::new(subst(a, args)), Box::new(subst(b, args))),
        Ty::List(x) => Ty::List(Box::new(subst(x, args))),
        Ty::Task(x) => Ty::Task(Box::new(subst(x, args))),
        Ty::Channel(x) => Ty::Channel(Box::new(subst(x, args))),
        Ty::Map(k, v) => Ty::Map(Box::new(subst(k, args)), Box::new(subst(v, args))),
        Ty::Fn(f) => Ty::Fn(Box::new(FnTy {
            params: f.params.iter().map(|p| subst(p, args)).collect(),
            ret: subst(&f.ret, args),
            effects: f.effects,
        })),
        other => other.clone(),
    }
}

/// Whether a value of type `b` can be used where `a` is expected. A function value with
/// fewer effects fits where more are allowed.
pub fn compatible(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Fn(x), Ty::Fn(y)) => {
            x.params.len() == y.params.len()
                && x.params
                    .iter()
                    .zip(&y.params)
                    .all(|(p, q)| compatible(q, p) && compatible(p, q))
                && compatible(&x.ret, &y.ret)
                && y.effects.0 & !x.effects.0 == 0
        }
        (Ty::Error, _) | (_, Ty::Error) => true,
        // A user type can use its parameter anywhere, including as a function input,
        // so its type arguments must match both ways. Lists, options, results, and maps
        // only hold values, which never change, so they accept narrower contents.
        (Ty::Named(x, xa), Ty::Named(y, ya)) => {
            x == y
                && xa.len() == ya.len()
                && xa
                    .iter()
                    .zip(ya)
                    .all(|(p, q)| compatible(p, q) && compatible(q, p))
        }
        (Ty::Option(x), Ty::Option(y))
        | (Ty::List(x), Ty::List(y))
        | (Ty::Task(x), Ty::Task(y)) => compatible(x, y),
        // A channel is written by some and read by others: its element type is exact.
        (Ty::Channel(x), Ty::Channel(y)) => compatible(x, y) && compatible(y, x),
        (Ty::Result(a1, b1), Ty::Result(a2, b2)) | (Ty::Map(a1, b1), Ty::Map(a2, b2)) => {
            compatible(a1, a2) && compatible(b1, b2)
        }
        _ => a == b,
    }
}

/// Maximum number of type-tree nodes permitted in an inferred or substituted type.
/// Prevents exponential type blowup from repeated self-duplicating generic calls
/// (such as chaining `wrap<T>(x: T) -> Result<T, T>` without type annotations).
const MAX_TY_NODES: usize = 4096;

fn ty_nodes(t: &Ty, budget: usize) -> usize {
    if budget == 0 {
        return 1;
    }
    let mut n = 1usize;
    match t {
        Ty::Option(x) | Ty::List(x) | Ty::Task(x) | Ty::Channel(x) => {
            n += ty_nodes(x, budget.saturating_sub(n));
        }
        Ty::Result(a, b) | Ty::Map(a, b) => {
            n += ty_nodes(a, budget.saturating_sub(n));
            if n <= budget {
                n += ty_nodes(b, budget.saturating_sub(n));
            }
        }
        Ty::Named(_, args) => {
            for a in args {
                n += ty_nodes(a, budget.saturating_sub(n));
                if n > budget {
                    break;
                }
            }
        }
        Ty::Fn(f) => {
            for p in &f.params {
                n += ty_nodes(p, budget.saturating_sub(n));
                if n > budget {
                    break;
                }
            }
            if n <= budget {
                n += ty_nodes(&f.ret, budget.saturating_sub(n));
            }
        }
        _ => {}
    }
    n
}

fn subst_nodes(t: &Ty, args: &[Ty], budget: usize) -> usize {
    if budget == 0 {
        return 1;
    }
    match t {
        Ty::Param(i) => args.get(*i as usize).map_or(1, |a| ty_nodes(a, budget)),
        Ty::Option(x) | Ty::List(x) | Ty::Task(x) | Ty::Channel(x) => {
            1 + subst_nodes(x, args, budget.saturating_sub(1))
        }
        Ty::Result(a, b) | Ty::Map(a, b) => {
            let mut n = 1 + subst_nodes(a, args, budget.saturating_sub(1));
            if n <= budget {
                n += subst_nodes(b, args, budget.saturating_sub(n));
            }
            n
        }
        Ty::Named(_, xs) => {
            let mut n = 1usize;
            for x in xs {
                n += subst_nodes(x, args, budget.saturating_sub(n));
                if n > budget {
                    break;
                }
            }
            n
        }
        Ty::Fn(f) => {
            let mut n = 1usize;
            for p in &f.params {
                n += subst_nodes(p, args, budget.saturating_sub(n));
                if n > budget {
                    break;
                }
            }
            if n <= budget {
                n += subst_nodes(&f.ret, args, budget.saturating_sub(n));
            }
            n
        }
        _ => 1,
    }
}

fn subst_opt_nodes(t: &Ty, args: &[Option<Ty>], budget: usize) -> usize {
    if budget == 0 {
        return 1;
    }
    match t {
        Ty::Param(i) => args
            .get(*i as usize)
            .and_then(Option::as_ref)
            .map_or(1, |a| ty_nodes(a, budget)),
        Ty::Option(x) | Ty::List(x) | Ty::Task(x) | Ty::Channel(x) => {
            1 + subst_opt_nodes(x, args, budget.saturating_sub(1))
        }
        Ty::Result(a, b) | Ty::Map(a, b) => {
            let mut n = 1 + subst_opt_nodes(a, args, budget.saturating_sub(1));
            if n <= budget {
                n += subst_opt_nodes(b, args, budget.saturating_sub(n));
            }
            n
        }
        Ty::Named(_, xs) => {
            let mut n = 1usize;
            for x in xs {
                n += subst_opt_nodes(x, args, budget.saturating_sub(n));
                if n > budget {
                    break;
                }
            }
            n
        }
        Ty::Fn(f) => {
            let mut n = 1usize;
            for p in &f.params {
                n += subst_opt_nodes(p, args, budget.saturating_sub(n));
                if n > budget {
                    break;
                }
            }
            if n <= budget {
                n += subst_opt_nodes(&f.ret, args, budget.saturating_sub(n));
            }
            n
        }
        _ => 1,
    }
}

fn ty_has_error(t: &Ty) -> bool {
    match t {
        Ty::Error => true,
        Ty::Option(x) | Ty::List(x) | Ty::Task(x) | Ty::Channel(x) => ty_has_error(x),
        Ty::Result(a, b) | Ty::Map(a, b) => ty_has_error(a) || ty_has_error(b),
        Ty::Named(_, args) => args.iter().any(ty_has_error),
        Ty::Fn(f) => f.params.iter().any(ty_has_error) || ty_has_error(&f.ret),
        _ => false,
    }
}

fn ty_has_open_effects(t: &Ty) -> bool {
    match t {
        Ty::Fn(f) => {
            f.effects.0 == u16::MAX
                || f.params.iter().any(ty_has_open_effects)
                || ty_has_open_effects(&f.ret)
        }
        Ty::Option(x) | Ty::List(x) | Ty::Task(x) | Ty::Channel(x) => ty_has_open_effects(x),
        Ty::Result(a, b) | Ty::Map(a, b) => ty_has_open_effects(a) || ty_has_open_effects(b),
        Ty::Named(_, args) => args.iter().any(ty_has_open_effects),
        _ => false,
    }
}

fn mark_ty_params(t: &Ty, out: &mut [bool]) {
    match t {
        Ty::Param(i) => {
            if let Some(slot) = out.get_mut(*i as usize) {
                *slot = true;
            }
        }
        Ty::Option(x) | Ty::List(x) | Ty::Task(x) | Ty::Channel(x) => mark_ty_params(x, out),
        Ty::Result(a, b) | Ty::Map(a, b) => {
            mark_ty_params(a, out);
            mark_ty_params(b, out);
        }
        Ty::Named(_, args) => {
            for a in args {
                mark_ty_params(a, out);
            }
        }
        Ty::Fn(f) => {
            for p in &f.params {
                mark_ty_params(p, out);
            }
            mark_ty_params(&f.ret, out);
        }
        _ => {}
    }
}

/// Structurally matches a generic signature type `param` against a concrete `actual` type,
/// populating `inferred[i]` for `Ty::Param(i)`. Returns `false` on a conflicting binding.
fn unify_type_arg(param: &Ty, actual: &Ty, inferred: &mut [Option<Ty>]) -> bool {
    unify_type_arg_inner(param, actual, inferred, false)
}

fn unify_type_arg_expected(param: &Ty, actual: &Ty, inferred: &mut [Option<Ty>]) -> bool {
    unify_type_arg_inner(param, actual, inferred, true)
}

fn unify_type_arg_inner(
    param: &Ty,
    actual: &Ty,
    inferred: &mut [Option<Ty>],
    from_expected: bool,
) -> bool {
    if matches!(actual, Ty::Error) {
        return true;
    }
    match (param, actual) {
        (Ty::Param(i), _) => {
            if ty_has_error(actual)
                || (from_expected && ty_has_open_effects(actual))
                || ty_nodes(actual, MAX_TY_NODES) > MAX_TY_NODES
            {
                return true;
            }
            let idx = *i as usize;
            let Some(slot) = inferred.get_mut(idx) else {
                return false;
            };
            match slot {
                None => {
                    *slot = Some(actual.clone());
                    true
                }
                Some(prev) => prev == actual,
            }
        }
        (Ty::List(p), Ty::List(a))
        | (Ty::Option(p), Ty::Option(a))
        | (Ty::Task(p), Ty::Task(a))
        | (Ty::Channel(p), Ty::Channel(a)) => unify_type_arg_inner(p, a, inferred, from_expected),
        (Ty::Result(p1, p2), Ty::Result(a1, a2)) | (Ty::Map(p1, p2), Ty::Map(a1, a2)) => {
            unify_type_arg_inner(p1, a1, inferred, from_expected)
                && unify_type_arg_inner(p2, a2, inferred, from_expected)
        }
        (Ty::Named(pid, pargs), Ty::Named(aid, aargs))
            if pid == aid && pargs.len() == aargs.len() =>
        {
            pargs
                .iter()
                .zip(aargs)
                .all(|(p, a)| unify_type_arg_inner(p, a, inferred, from_expected))
        }
        (Ty::Fn(pf), Ty::Fn(af)) if pf.params.len() == af.params.len() => {
            pf.params
                .iter()
                .zip(&af.params)
                .all(|(p, a)| unify_type_arg_inner(p, a, inferred, from_expected))
                && unify_type_arg_inner(&pf.ret, &af.ret, inferred, from_expected)
        }
        _ => true,
    }
}

/// Substitutes every `Ty::Param(i)` in `t` using `inferred`, returning `None` if any
/// referenced type parameter has not been inferred yet or the substituted type would
/// exceed `MAX_TY_NODES`.
fn subst_if_resolved(t: &Ty, inferred: &[Option<Ty>]) -> Option<Ty> {
    if subst_opt_nodes(t, inferred, MAX_TY_NODES) > MAX_TY_NODES {
        return None;
    }
    subst_if_resolved_inner(t, inferred)
}

fn subst_if_resolved_inner(t: &Ty, inferred: &[Option<Ty>]) -> Option<Ty> {
    Some(match t {
        Ty::Param(i) => inferred.get(*i as usize)?.as_ref()?.clone(),
        Ty::Option(x) => Ty::Option(Box::new(subst_if_resolved_inner(x, inferred)?)),
        Ty::Result(a, b) => Ty::Result(
            Box::new(subst_if_resolved_inner(a, inferred)?),
            Box::new(subst_if_resolved_inner(b, inferred)?),
        ),
        Ty::List(x) => Ty::List(Box::new(subst_if_resolved_inner(x, inferred)?)),
        Ty::Map(k, v) => Ty::Map(
            Box::new(subst_if_resolved_inner(k, inferred)?),
            Box::new(subst_if_resolved_inner(v, inferred)?),
        ),
        Ty::Task(x) => Ty::Task(Box::new(subst_if_resolved_inner(x, inferred)?)),
        Ty::Channel(x) => Ty::Channel(Box::new(subst_if_resolved_inner(x, inferred)?)),
        Ty::Named(id, args) => {
            let mut out = Vec::with_capacity(args.len());
            for a in args {
                out.push(subst_if_resolved_inner(a, inferred)?);
            }
            Ty::Named(*id, out)
        }
        Ty::Fn(f) => {
            let mut params = Vec::with_capacity(f.params.len());
            for p in &f.params {
                params.push(subst_if_resolved_inner(p, inferred)?);
            }
            let ret = subst_if_resolved_inner(&f.ret, inferred)?;
            Ty::Fn(Box::new(FnTy {
                params,
                ret,
                effects: f.effects,
            }))
        }
        other => other.clone(),
    })
}

pub const EFFECT_NAMES: [&str; 8] = [
    "io", "net", "fs", "clock", "random", "env", "process", "ffi",
];

/// A set of effects, one bit per entry in `EFFECT_NAMES`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Effects(pub u16);

impl Effects {
    /// Inside a function with spread parameters: whatever those parameters do. It never
    /// appears in a signature that callers see or in a written type.
    pub const SPREAD: Effects = Effects(1 << 15);

    pub fn without_spread(self) -> Effects {
        Effects(self.0 & !Effects::SPREAD.0)
    }

    pub fn from_name(name: &str) -> Option<Effects> {
        EFFECT_NAMES
            .iter()
            .position(|e| *e == name)
            .map(|i| Effects(1 << i))
    }

    pub fn contains(self, other: Effects) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn names(self) -> Vec<&'static str> {
        (0..EFFECT_NAMES.len())
            .filter(|i| self.0 & (1 << i) != 0)
            .map(|i| EFFECT_NAMES[i])
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FnSig {
    pub tparams: Vec<Box<str>>,
    pub params: Vec<(Box<str>, Ty)>,
    /// Parameter positions declared with `inout` (second-class exclusive mutable reference).
    pub inout: Vec<u16>,
    pub ret: Ty,
    pub effects: Effects,
    /// The positions of the parameters named with `..` in the effects clause, in order.
    /// A call also needs the effects of the arguments at these positions.
    pub spread: Vec<u16>,
    /// Callers compile to a different instruction for an `extern` function, so
    /// changing this must re-check them.
    pub is_extern: bool,
    /// Present for `extern "C"` foreign functions; `None` for prelude built-ins and
    /// normal Rift functions.
    pub extern_c: Option<crate::ast::ExternC>,
    /// The newer version of this function, when this is an old version.
    pub replaced_by: Option<SymbolId>,
}

fn nominal_result(id: SymbolId, range: Option<IntRange>) -> Ty {
    let ty = Ty::Named(id, Vec::new());
    if range.is_some() {
        Ty::Option(Box::new(ty))
    } else {
        ty
    }
}

/// A resolved signature: everything a caller or user of the definition can rely on.
#[derive(Clone, Debug, PartialEq)]
pub enum Iface {
    Nominal {
        inner: Ty,
        range: Option<IntRange>,
    },
    Record {
        repr_c: bool,
        params: Vec<Box<str>>,
        fields: Vec<(Box<str>, Ty)>,
    },
    Union {
        params: Vec<Box<str>>,
        variants: Vec<(Box<str>, Vec<Ty>)>,
    },
    Function(FnSig),
    /// A law's parameters. Its return type is `Bool`, and nothing can call it.
    Law(FnSig),
}

/// Standard C99/LP64 struct layout for a `repr(C)` record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CLayout {
    pub size: u64,
    pub align: u64,
    pub offsets: Vec<u64>,
}

/// What other definitions see before signatures resolve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub module: ModuleId,
    pub name: Box<str>,
    pub shape: Shape,
    pub profile: Profile,
    pub linear: bool,
}

pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<Fnv>>;

#[derive(Debug, Default)]
pub struct Modules {
    pub by_name: FastMap<Box<str>, ModuleId>,
    pub names: Vec<Box<str>>,
    pub items: Vec<FastMap<Box<str>, SymbolId>>,
}

impl Modules {
    pub fn intern(&mut self, name: &str) -> ModuleId {
        if let Some(&id) = self.by_name.get(name) {
            return id;
        }
        let id = self.names.len() as ModuleId;
        self.names.push(name.into());
        self.by_name.insert(name.into(), id);
        self.items.push(FastMap::default());
        id
    }

    pub fn get(&self, name: &str) -> Option<ModuleId> {
        self.by_name.get(name).copied()
    }

    pub fn lookup(&self, module: ModuleId, name: &str) -> Option<SymbolId> {
        self.items[module as usize].get(name).copied()
    }
}

/// Read-only program state shared by every checking thread.
pub struct Env<'a> {
    pub modules: &'a Modules,
    pub headers: &'a [Option<Header>],
    /// Empty while signatures resolve.
    pub ifaces: &'a [Option<Iface>],
    pub prelude: Option<ModuleId>,
}

/// Where a definition lives.
pub struct Scope<'a> {
    pub module: ModuleId,
    pub profile: Profile,
    pub imports: &'a [Box<str>],
    /// Offset in the file preamble where a new `import` line goes.
    pub import_insert: u32,
}

/// Zero-allocation prelude operations callable from `profile system` modules.
pub fn is_system_prelude_builtin(name: &str) -> bool {
    matches!(
        name,
        // Integer math, wrapping, checked arithmetic, and fixed-width conversions
        "int_min"
            | "int_max"
            | "int_clamp"
            | "int_abs"
            | "int_add_checked"
            | "int_sub_checked"
            | "int_mul_checked"
            | "int_div_checked"
            | "int_rem_checked"
            | "int_of_u8"
            | "int_of_i32"
            | "int_of_u32"
            | "int_of_u64"
            | "u8_wrap"
            | "i32_wrap"
            | "u32_wrap"
            | "u64_bits"
            | "int_bits"
            | "u8_of_int"
            | "i32_of_int"
            | "u32_of_int"
            | "u64_of_int"
            | "int_add_wrapping"
            | "int_sub_wrapping"
            | "int_mul_wrapping"
            | "u64_add_wrapping"
            | "u64_sub_wrapping"
            | "u64_mul_wrapping"
            | "u32_add_wrapping"
            | "u32_sub_wrapping"
            | "u32_mul_wrapping"
            // Floating-point operations
            | "f64_round"
            | "f64_floor"
            | "f64_ceil"
            | "f64_abs"
            | "f64_sqrt"
            | "f64_of_int"
            | "int_of_f64"
            // Zero-copy read-only Bytes operations (pointer + length slice)
            | "bytes_empty"
            | "bytes_length"
            | "bytes_slice"
            | "bytes_find"
            | "bytes_find_byte"
            | "bytes_starts_with"
            | "bytes_ends_with"
            | "bytes_trim"
            | "bytes_trim_set"
            | "bytes_equal_ignore_ascii_case"
            | "int_of_bytes"
            | "bytes_u16_le"
            | "bytes_u16_be"
            | "bytes_u32_le"
            | "bytes_u32_be"
            | "bytes_u64_le"
            | "bytes_u64_be"
            // Explicit C memory FFI helpers (`effects { ffi }`)
            | "c_alloc"
            | "c_free"
            | "c_read_u64"
            | "c_write_u64"
            | "c_read_bytes"
            | "c_write_bytes"
    )
}

/// Computes the C99/LP64 size, alignment, and field offsets of a `repr(C)` record.
/// Returns `None` if `id` is not a valid non-cyclic `repr(C)` record.
pub fn c_layout(ifaces: &[Option<Iface>], id: SymbolId) -> Option<CLayout> {
    let mut visiting = Vec::new();
    c_record_layout(ifaces, id, &mut visiting)
}

fn c_record_layout(
    ifaces: &[Option<Iface>],
    id: SymbolId,
    visiting: &mut Vec<SymbolId>,
) -> Option<CLayout> {
    if visiting.contains(&id) {
        return None;
    }
    let Some(Some(Iface::Record {
        repr_c: true,
        params,
        fields,
    })) = ifaces.get(id as usize)
    else {
        return None;
    };
    if !params.is_empty() || fields.is_empty() {
        return None;
    }
    visiting.push(id);
    let mut offset = 0u64;
    let mut max_align = 1u64;
    let mut offsets = Vec::with_capacity(fields.len());
    for (_, ty) in fields {
        let Some((sz, al)) = c_ty_size_align(ifaces, ty, visiting) else {
            visiting.pop();
            return None;
        };
        let rem = offset % al;
        if rem != 0 {
            offset += al - rem;
        }
        offsets.push(offset);
        offset += sz;
        if al > max_align {
            max_align = al;
        }
    }
    visiting.pop();
    let rem = offset % max_align;
    let size = if rem != 0 {
        offset + (max_align - rem)
    } else {
        offset
    };
    Some(CLayout {
        size,
        align: max_align,
        offsets,
    })
}

fn c_ty_size_align(
    ifaces: &[Option<Iface>],
    ty: &Ty,
    visiting: &mut Vec<SymbolId>,
) -> Option<(u64, u64)> {
    match ty {
        Ty::Bool | Ty::Int(IntKind::U8) => Some((1, 1)),
        Ty::Int(IntKind::I32 | IntKind::U32) => Some((4, 4)),
        Ty::Int(IntKind::I64 | IntKind::U64) | Ty::F64 => Some((8, 8)),
        Ty::Named(id, args) if args.is_empty() => match ifaces.get(*id as usize)? {
            Some(Iface::Nominal { inner, .. }) => c_ty_size_align(ifaces, inner, visiting),
            Some(Iface::Record { repr_c: true, .. }) => {
                let l = c_record_layout(ifaces, *id, visiting)?;
                Some((l.size, l.align))
            }
            _ => None,
        },
        _ => None,
    }
}

/// The symbols a phase read, the names it looked for but did not find, and the modules
/// whose full list of names it searched for a suggestion. `missing_anywhere` holds names
/// it looked for in every module, for the note about another module defining the name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Deps {
    pub syms: Vec<SymbolId>,
    pub missing: Vec<(ModuleId, Box<str>)>,
    pub name_sets: Vec<ModuleId>,
    pub missing_anywhere: Vec<Box<str>>,
}

impl Deps {
    fn finish(&mut self) {
        self.syms.sort_unstable();
        self.syms.dedup();
        self.missing.sort_unstable();
        self.missing.dedup();
        self.name_sets.sort_unstable();
        self.name_sets.dedup();
        self.missing_anywhere.sort_unstable();
        self.missing_anywhere.dedup();
    }
}

/// What the checker resolved for one expression. The bytecode compiler reads this
/// instead of resolving names again.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Res {
    #[default]
    None,
    /// A record field, by its position in the record's declaration.
    Field(u16),
    /// `.value` of a nominal type. At run time it is the value itself.
    NominalValue,
    /// A call to a function.
    Call(SymbolId),
    /// A union variant, `Some`, `None`, `Ok`, or `Err`, by tag. Union tags follow
    /// declaration order; `Some` and `Ok` are 0, `None` and `Err` are 1.
    Variant(u16),
    /// A nominal constructor. At run time it is the value itself.
    Nominal,
    /// A checked constructor. Some contains the original I64.
    Refine(IntRange),
    /// A record literal: the declaration position of each written field, in written
    /// order, and the number of fields in the declaration.
    Record(Box<[u16]>, u16),
    /// A call of a function value held in a local.
    CallValue,
    /// A named function used as a value.
    FuncRef(SymbolId),
}

/// Prelude conversion helpers resolved by the checker for `f"..."` formatted text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FormatSyms {
    pub text_of_int: Option<SymbolId>,
    pub text_of_f64: Option<SymbolId>,
    pub int_of_u8: Option<SymbolId>,
    pub int_of_i32: Option<SymbolId>,
    pub int_of_u32: Option<SymbolId>,
}

/// The checker's results for one function body, indexed by `ExprId`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Annotations {
    pub tys: Vec<Ty>,
    pub res: Vec<Res>,
    /// The case tag of each constructor pattern, keyed by the pattern's start offset.
    pub patterns: HashMap<u32, u16>,
    /// The type of each pattern binding, keyed by the binding's start offset.
    pub bindings: HashMap<u32, Ty>,
    /// The type arguments of calls to bounded prelude functions, by call `ExprId`.
    pub call_types: HashMap<u32, Box<[Ty]>>,
    /// The enclosing locals each function value reads, in first-read order, by the
    /// lambda's `ExprId`. They are copied into the value when it is created.
    pub captures: HashMap<u32, Vec<Box<str>>>,
    /// The value blocks (`ExprKind::Block`) whose every path returns, breaks out of a
    /// loop inside them, or continues one, by `ExprId`: they give no value.
    pub diverging: HashSet<u32>,
    /// The resolved `law` symbol of each `lemma` statement, keyed by the statement's start offset.
    pub lemmas: HashMap<u32, SymbolId>,
    /// Prelude conversion symbols needed to lower `ExprKind::Format` in this body.
    pub format_syms: FormatSyms,
}

enum Found {
    Sym(SymbolId),
    Missing,
    /// The module part was wrong. The diagnostic is already reported.
    ModuleError,
}

pub fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, ca) in a.chars().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// A lower bound on edit distance: how many characters one string has that the other
/// lacks. Names are ASCII; other text gets no bound.
fn bag_distance(a: &str, b: &str) -> usize {
    let mut counts = [0i32; 128];
    for c in a.bytes().chain(b.bytes()) {
        if c >= 128 {
            return 0;
        }
    }
    for c in a.bytes() {
        counts[c as usize] += 1;
    }
    for c in b.bytes() {
        counts[c as usize] -= 1;
    }
    let (mut extra, mut lacking) = (0i32, 0i32);
    for c in a.bytes().chain(b.bytes()) {
        let v = std::mem::take(&mut counts[c as usize]);
        if v > 0 {
            extra += v;
        } else {
            lacking -= v;
        }
    }
    extra.max(lacking) as usize
}

/// The closest candidate within a few edits, if any. Of several that are as close it
/// is the one whose name sorts first, so the answer depends on the names alone and not
/// on the order they come in: the names of a module come from a `HashMap`.
pub fn suggest<'b>(target: &str, cands: impl IntoIterator<Item = &'b str>) -> Option<&'b str> {
    let limit = match target.chars().count() {
        0..=2 => 1,
        3..=5 => 2,
        _ => 3,
    };
    let mut best: Option<(usize, &str)> = None;
    for c in cands {
        // Cheap lower bounds first, so a module with many names stays fast.
        if c == target || c.len().abs_diff(target.len()) > limit || bag_distance(target, c) > limit
        {
            continue;
        }
        let d = edit_distance(target, c);
        if d <= limit && best.is_none_or(|(bd, bc)| (d, c) < (bd, bc)) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c)
}

/// Removes item `i` of a comma-separated list, with one of its commas.
fn remove_list_item(items: &[Ident], i: usize, title: String) -> Repair {
    let span = if i > 0 {
        Span::new(items[i - 1].span.end as usize, items[i].span.end as usize)
    } else if let Some(next) = items.get(1) {
        Span::new(items[0].span.start as usize, next.span.start as usize)
    } else {
        items[0].span
    };
    Repair::new("remove_item", title, vec![Edit::def(span, "")])
}

fn replace_repair(span: Span, with: &str) -> Repair {
    Repair::new(
        "replace_name",
        format!("Replace with `{with}`"),
        vec![Edit::def(span, with)],
    )
}

/// Names that other languages give to functions of the prelude. `suggest` finds none of
/// them, or another function (`read_line` for `read_file`). Only a name that can mean one
/// function is here.
pub const NAMES_ELSEWHERE: [(&str, &str); 7] = [
    ("range", "list_range"),
    ("parse_int", "int_of_text"),
    ("parse_float", "f64_of_text"),
    ("read_file", "file_read"),
    ("write_file", "file_write"),
    ("getenv", "env_get"),
    ("sqrt", "f64_sqrt"),
];

fn prelude_name_for(name: &str) -> Option<&'static str> {
    (NAMES_ELSEWHERE.iter())
        .find(|(elsewhere, _)| *elsewhere == name)
        .map(|(_, ours)| *ours)
}

const BUILTIN_TYPES: [&str; 19] = [
    "Unit",
    "Bool",
    "Text",
    "Bytes",
    "F64",
    "I32",
    "I64",
    "U8",
    "U32",
    "U64",
    "Option",
    "Result",
    "List",
    "Map",
    "Task",
    "Channel",
    "Listener",
    "Conn",
    "UdpSocket",
];

/// Whether `t` can be a map key as far as the type alone shows. A nominal type is
/// checked where a map is created, in `map_empty`, because that needs its interface.
fn may_be_key(t: &Ty) -> bool {
    matches!(
        t,
        Ty::Bool | Ty::Text | Ty::Bytes | Ty::Int(_) | Ty::Named(..) | Ty::Param(_) | Ty::Error
    )
}

/// How many missing values MAT001 names.
const SHOWN_MISSING: usize = 16;

/// How many arms the MAT001 repair adds before it ends with `_`.
const REPAIR_ARMS: usize = 64;

/// MAT006 messages: one `match` is too complex, or the matches of one function are
/// together too complex.
const MATCH_COMPLEX_MSG: &str =
    "this `match` is too complex to check for missing cases; split it into smaller matches";
const DEF_COMPLEX_MSG: &str = "this function's `match` statements are together too complex to check; move some to another function";

/// What a prelude function needs of its first type argument.
#[derive(Clone, Copy, PartialEq)]
enum Bound {
    /// A map key: `Bool`, `Text`, `Bytes`, an integer, or a nominal type over one (TYP013).
    Key,
    /// An order: `Bool`, `Text`, a number, or a nominal type over one (TYP014).
    Ordered,
    /// `==` applies (TYP014).
    Equal,
}

/// The prelude functions with a bounded type parameter, and which parameter. The
/// checker records their type arguments for the runtime, which needs them to order
/// values.
fn bound_of(name: &str) -> Option<(usize, Bound)> {
    match name {
        "map_empty" => Some((0, Bound::Key)),
        "list_sort" => Some((0, Bound::Ordered)),
        "list_sort_by_keys" => Some((1, Bound::Ordered)),
        "list_contains" | "list_index_of" => Some((0, Bound::Equal)),
        _ => None,
    }
}

fn not_a_key(span: Span) -> Diag {
    Diag::error(
        "TYP013",
        "a map key must be `Bool`, `Text`, `Bytes`, an integer type, or a nominal type over one of those",
        span,
    )
}

/// What in a type has no `==` (`Checker::no_equality`).
#[derive(Clone, Copy)]
enum NoEquality {
    Function,
    /// A task, a channel, a listener, or a connection, as the note names it.
    Handle(&'static str),
    Param,
    /// A nominal type that wraps itself.
    Endless,
}

impl NoEquality {
    /// The note of a diagnostic about `==` on a type that holds this.
    fn note(self) -> String {
        match self {
            NoEquality::Function => {
                "it holds a function value, and function values have no `==`".into()
            }
            NoEquality::Handle(what) => format!(
                "it holds {what}, and a task, a channel, a listener, and a connection have no `==`"
            ),
            NoEquality::Endless => "it is a nominal type that wraps itself, which has no values".into(),
            NoEquality::Param => {
                "it holds a type parameter, which does not say what its values support; this needs a concrete type".into()
            }
        }
    }
}

/// Where a definition's text names another definition: the name's span and the symbol.
pub type Refs = Vec<(Span, SymbolId)>;

struct Resolver<'a> {
    env: &'a Env<'a>,
    scope: &'a Scope<'a>,
    diags: Vec<Diag>,
    deps: Deps,
    refs: Refs,
    /// Every module named as a qualifier, such as `m` in `m.f`, whether or not it
    /// resolved. The unused-import lint reads this.
    modules: Vec<Box<str>>,
}

impl<'a> Resolver<'a> {
    fn new(env: &'a Env<'a>, scope: &'a Scope<'a>) -> Self {
        Resolver {
            env,
            scope,
            diags: Vec::new(),
            deps: Deps::default(),
            refs: Vec::new(),
            modules: Vec::new(),
        }
    }

    /// Records that `name` resolved to `id`.
    fn found(&mut self, name: &Ident, id: SymbolId) -> Found {
        self.deps.syms.push(id);
        self.refs.push((name.span, id));
        Found::Sym(id)
    }

    fn err(&mut self, d: Diag) {
        self.diags.push(d);
    }

    fn header(&self, id: SymbolId) -> Option<&'a Header> {
        self.env.headers.get(id as usize).and_then(|h| h.as_ref())
    }

    /// Rejects runtime-managed / GC types and `app`-profile named types inside `profile system`.
    fn check_system_ty(&mut self, ty: &Ty, span: Span) {
        if self.scope.profile != Profile::System {
            return;
        }
        match ty {
            Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::F64 | Ty::Bytes | Ty::Param(_) | Ty::Error => {}
            Ty::Option(inner) => self.check_system_ty(inner, span),
            Ty::Result(ok, err) => {
                self.check_system_ty(ok, span);
                self.check_system_ty(err, span);
            }
            Ty::Named(id, args) => {
                if let Some(h) = self.header(*id)
                    && h.profile != Profile::System
                {
                    self.err(
                        Diag::error(
                            "SYS001",
                            format!(
                                "`{}` is defined in an `app` module and cannot be used in `profile system`",
                                h.name
                            ),
                            span,
                        )
                        .note("`profile system` code may only use primitive types, `Bytes`, `Option`, `Result`, and `profile system` types"),
                    );
                }
                for a in args {
                    self.check_system_ty(a, span);
                }
            }
            Ty::Text
            | Ty::List(_)
            | Ty::Map(_, _)
            | Ty::Task(_)
            | Ty::Channel(_)
            | Ty::Listener
            | Ty::Conn
            | Ty::UdpSocket
            | Ty::Fn(_) => {
                let kind = match ty {
                    Ty::Text => "`Text`",
                    Ty::List(_) => "`List`",
                    Ty::Map(_, _) => "`Map`",
                    Ty::Task(_) => "`Task`",
                    Ty::Channel(_) => "`Channel`",
                    Ty::Listener => "`Listener`",
                    Ty::Conn => "`Conn`",
                    Ty::UdpSocket => "`UdpSocket`",
                    Ty::Fn(_) => "function values (`fn(...)`)",
                    _ => unreachable!(),
                };
                self.err(
                    Diag::error(
                        "SYS001",
                        format!("{kind} is not allowed in `profile system`"),
                        span,
                    )
                    .note("`profile system` forbids GC-managed heap types; use fixed-width integers, `F64`, `Bool`, `Bytes`, or `repr(C)` records"),
                );
            }
        }
    }

    /// Reads another definition's resolved signature and records the dependency, so an
    /// edit to that signature re-checks this body.
    fn iface(&mut self, id: SymbolId) -> Option<&'a Iface> {
        self.deps.syms.push(id);
        self.env.ifaces.get(id as usize).and_then(|i| i.as_ref())
    }

    fn module_ref(&mut self, m: &Ident) -> Option<ModuleId> {
        if !self.modules.contains(&m.text) {
            self.modules.push(m.text.clone());
        }
        let imported = self.scope.imports.iter().any(|i| **i == *m.text);
        match self.env.modules.get(&m.text) {
            Some(id) if imported || id == self.scope.module => Some(id),
            Some(_) => {
                let at = self.scope.import_insert as usize;
                self.err(
                    Diag::error(
                        "NAM004",
                        format!("module `{}` is not imported", m.text),
                        m.span,
                    )
                    .repair(Repair::new(
                        "add_import",
                        format!("Import module `{}`", m.text),
                        vec![Edit::preamble(
                            Span::new(at, at),
                            format!("\nimport {}", m.text),
                        )],
                    )),
                );
                None
            }
            None => {
                let names = self
                    .env
                    .modules
                    .names
                    .iter()
                    .map(|n| &**n)
                    .filter(|n| *n != "prelude");
                let mut d = Diag::error("NAM004", format!("unknown module `{}`", m.text), m.span);
                // The module list changes only when the workspace is rebuilt, so this
                // suggestion cannot go stale and records no dependency.
                if let Some(s) = suggest(&m.text, names) {
                    let mut edits = vec![Edit::def(m.span, s)];
                    let own = self.env.modules.get(s) == Some(self.scope.module);
                    if !own && !self.scope.imports.iter().any(|i| &**i == s) {
                        let at = self.scope.import_insert as usize;
                        edits.push(Edit::preamble(Span::new(at, at), format!("\nimport {s}")));
                    }
                    d = d.repair(Repair::new(
                        "replace_name",
                        format!("Replace with `{s}`"),
                        edits,
                    ));
                }
                self.err(d);
                None
            }
        }
    }

    fn lookup(&mut self, module: Option<&Ident>, name: &Ident) -> Found {
        let modules = self.env.modules;
        match module {
            None => {
                if let Some(id) = modules.lookup(self.scope.module, &name.text) {
                    return self.found(name, id);
                }
                // A later definition with this name in this module would win, so record it.
                self.deps
                    .missing
                    .push((self.scope.module, name.text.clone()));
                if let Some(p) = self.env.prelude
                    && let Some(id) = modules.lookup(p, &name.text)
                {
                    return self.found(name, id);
                }
                Found::Missing
            }
            Some(m) => {
                let Some(mid) = self.module_ref(m) else {
                    return Found::ModuleError;
                };
                match modules.lookup(mid, &name.text) {
                    Some(id) => self.found(name, id),
                    None => {
                        self.deps.missing.push((mid, name.text.clone()));
                        // The repair names the closest name of that module, so the
                        // store checks this definition again when a name is added,
                        // removed, or changes kind there, as for its own module.
                        self.deps.name_sets.push(mid);
                        let items = modules.items[mid as usize].keys().map(|k| &**k);
                        let mut d = Diag::error(
                            "NAM001",
                            format!("module `{}` has no item `{}`", m.text, name.text),
                            name.span,
                        );
                        if let Some(s) = suggest(&name.text, items) {
                            d = d.repair(replace_repair(name.span, s));
                        }
                        self.err(d);
                        Found::ModuleError
                    }
                }
            }
        }
    }

    /// The closest name to `target` among `extra` and the items of this module and the
    /// prelude that satisfy `keep`.
    fn suggest_visible(
        &mut self,
        target: &str,
        extra: &[&str],
        keep: impl Fn(&Header) -> bool,
    ) -> Option<String> {
        let modules = self.env.modules;
        let prelude_module = self.env.prelude.filter(|p| *p != self.scope.module);
        // The suggestion depends on every name in these modules, so the store re-checks
        // this definition when a name is added, removed, or changes kind there.
        self.deps.name_sets.push(self.scope.module);
        self.deps.name_sets.extend(prelude_module);
        let prelude = prelude_module.map(|p| modules.items[p as usize].iter());
        let items = modules.items[self.scope.module as usize]
            .iter()
            .chain(prelude.into_iter().flatten())
            .filter(|(_, id)| self.header(**id).is_some_and(&keep))
            .map(|(n, _)| &**n);
        suggest(target, items.chain(extra.iter().copied())).map(str::to_string)
    }

    /// The effects named in an `effects { ... }` list, reporting unknown and repeated
    /// names.
    fn resolve_effects(&mut self, list: &[Ident], has_spreads: bool) -> Effects {
        let mut effects = Effects::default();
        let declared: Vec<&str> = list.iter().map(|e| &*e.text).collect();
        for (i, e) in list.iter().enumerate() {
            match Effects::from_name(&e.text) {
                Some(bit) if effects.contains(bit) => {
                    self.err(Diag::error(
                        "EFF003",
                        format!("effect `{}` is listed twice", e.text),
                        e.span,
                    ));
                }
                Some(bit) => effects.0 |= bit.0,
                None => {
                    let mut d =
                        Diag::error("EFF002", format!("unknown effect `{}`", e.text), e.span)
                            .note(format!("the effects are: {}", EFFECT_NAMES.join(", ")));
                    if let Some(s) = suggest(&e.text, EFFECT_NAMES) {
                        if !declared.contains(&s) {
                            d = d.repair(replace_repair(e.span, s));
                        } else if !has_spreads {
                            // The intended effect is already listed; drop the misspelling.
                            // With `..name` items in the clause, the list positions do not
                            // show where the commas are, so there is no repair.
                            d = d.repair(remove_list_item(list, i, format!("Remove `{}`", e.text)));
                        }
                    }
                    self.err(d);
                }
            }
        }
        effects
    }

    /// The positions of the parameters named with `..` in an effects clause. Reports a
    /// name that is not a parameter with a function type (`EFF004`) and a parameter
    /// named twice (`EFF003`).
    fn resolve_spreads(&mut self, spreads: &[Ident], params: &[(Box<str>, Ty)]) -> Vec<u16> {
        let mut positions: Vec<u16> = Vec::new();
        for s in spreads {
            let Some(i) = params.iter().position(|(n, _)| *n == s.text) else {
                let mut d = Diag::error(
                    "EFF004",
                    format!("`..{0}` needs a parameter named `{0}`", s.text),
                    s.span,
                );
                let fns: Vec<String> = params
                    .iter()
                    .filter(|(_, t)| matches!(t, Ty::Fn(_)))
                    .map(|(n, _)| format!("`{n}`"))
                    .collect();
                if !fns.is_empty() {
                    d = d.note(format!(
                        "parameters with a function type: {}",
                        fns.join(", ")
                    ));
                }
                self.err(d);
                continue;
            };
            if !matches!(params[i].1, Ty::Fn(_) | Ty::Error) {
                self.err(Diag::error(
                    "EFF004",
                    format!("`..{0}` needs a parameter whose type is a function type, but `{0}` is not one", s.text),
                    s.span,
                ));
            } else if positions.contains(&(i as u16)) {
                self.err(Diag::error(
                    "EFF003",
                    format!("`..{}` is listed twice", s.text),
                    s.span,
                ));
            } else {
                positions.push(i as u16);
            }
        }
        positions.sort_unstable();
        positions
    }

    /// Pure, read-only effect decoding used during call-site type-argument pre-peeking.
    fn peek_effects(list: &[Ident]) -> Option<Effects> {
        let mut effects = Effects::default();
        for e in list {
            let bit = Effects::from_name(&e.text)?;
            effects.0 |= bit.0;
        }
        Some(effects)
    }

    /// Pure, read-only symbol lookup used during call-site type-argument pre-peeking.
    fn peek_lookup(&self, module: Option<&Ident>, name: &Ident) -> Option<SymbolId> {
        let modules = self.env.modules;
        match module {
            None => modules
                .lookup(self.scope.module, &name.text)
                .or_else(|| self.env.prelude.and_then(|p| modules.lookup(p, &name.text))),
            Some(m) => {
                let mid = modules.get(&m.text)?;
                let imported = self.scope.imports.iter().any(|i| **i == *m.text);
                if !imported && mid != self.scope.module {
                    return None;
                }
                modules.lookup(mid, &name.text)
            }
        }
    }

    fn peek_iface(&self, id: SymbolId) -> Option<&'a Iface> {
        self.env.ifaces.get(id as usize).and_then(Option::as_ref)
    }

    /// Pure, read-only type resolution used during call-site type-argument pre-peeking.
    fn peek_type(&self, te: &TypeExpr, tparams: &[Box<str>]) -> Option<Ty> {
        if let Some(f) = &te.func {
            let mut params = Vec::with_capacity(f.params.len());
            for p in &f.params {
                params.push(self.peek_type(p, tparams)?);
            }
            let ret = self.peek_type(&f.ret, tparams)?;
            let effects = Self::peek_effects(&f.effects)?;
            return Some(Ty::Fn(Box::new(FnTy {
                params,
                ret,
                effects,
            })));
        }
        if te.module.is_none() {
            let n = &*te.name.text;
            let unshadowed = matches!(n, "Task" | "Channel" | "Listener" | "Conn" | "UdpSocket")
                && self.env.modules.lookup(self.scope.module, n).is_none();
            let builtin = match n {
                "Unit" => Some((Ty::Unit, 0)),
                "Bool" => Some((Ty::Bool, 0)),
                "Text" => Some((Ty::Text, 0)),
                "Bytes" => Some((Ty::Bytes, 0)),
                "F64" => Some((Ty::F64, 0)),
                "I32" => Some((Ty::Int(IntKind::I32), 0)),
                "I64" => Some((Ty::Int(IntKind::I64), 0)),
                "U8" => Some((Ty::Int(IntKind::U8), 0)),
                "U32" => Some((Ty::Int(IntKind::U32), 0)),
                "U64" => Some((Ty::Int(IntKind::U64), 0)),
                "Option" | "List" => Some((Ty::Error, 1)),
                "Task" | "Channel" if unshadowed => Some((Ty::Error, 1)),
                "Listener" if unshadowed => Some((Ty::Listener, 0)),
                "Conn" if unshadowed => Some((Ty::Conn, 0)),
                "UdpSocket" if unshadowed => Some((Ty::UdpSocket, 0)),
                "Result" | "Map" => Some((Ty::Error, 2)),
                _ => None,
            };
            if let Some((base, arity)) = builtin {
                if te.args.len() != arity {
                    return None;
                }
                let mut args = Vec::with_capacity(te.args.len());
                for a in &te.args {
                    args.push(self.peek_type(a, tparams)?);
                }
                return Some(match n {
                    "Option" => Ty::Option(Box::new(args.remove(0))),
                    "List" => Ty::List(Box::new(args.remove(0))),
                    "Task" => Ty::Task(Box::new(args.remove(0))),
                    "Channel" => Ty::Channel(Box::new(args.remove(0))),
                    "Result" => {
                        let ok = args.remove(0);
                        Ty::Result(Box::new(ok), Box::new(args.remove(0)))
                    }
                    "Map" => {
                        let key = args.remove(0);
                        Ty::Map(Box::new(key), Box::new(args.remove(0)))
                    }
                    _ => base,
                });
            }
            if let Some(i) = tparams.iter().position(|p| **p == *n) {
                return te.args.is_empty().then_some(Ty::Param(i as u32));
            }
        }
        let id = self.peek_lookup(te.module.as_ref(), &te.name)?;
        let expected_arity = match self.peek_iface(id)? {
            Iface::Record { params, .. } | Iface::Union { params, .. } => params.len(),
            Iface::Nominal { .. } => 0,
            _ => return None,
        };
        if te.args.len() != expected_arity {
            return None;
        }
        let mut args = Vec::with_capacity(te.args.len());
        for a in &te.args {
            args.push(self.peek_type(a, tparams)?);
        }
        Some(Ty::Named(id, args))
    }

    fn resolve_type(&mut self, te: &TypeExpr, tparams: &[Box<str>]) -> Ty {
        if let Some(f) = &te.func {
            let params = f
                .params
                .iter()
                .map(|p| self.resolve_type(p, tparams))
                .collect();
            let ret = self.resolve_type(&f.ret, tparams);
            let effects = self.resolve_effects(&f.effects, false);
            return Ty::Fn(Box::new(FnTy {
                params,
                ret,
                effects,
            }));
        }
        if te.module.is_none() {
            let n = &*te.name.text;
            // A definition of the module named `Task` hides the built-in type, as a name
            // of the module hides a name of the prelude.
            let task = matches!(n, "Task" | "Channel" | "Listener" | "Conn" | "UdpSocket") && {
                let defined = self.env.modules.lookup(self.scope.module, n).is_some();
                if !defined {
                    self.deps.missing.push((self.scope.module, n.into()));
                }
                !defined
            };
            let builtin = match n {
                "Unit" => Some((Ty::Unit, 0)),
                "Bool" => Some((Ty::Bool, 0)),
                "Text" => Some((Ty::Text, 0)),
                "Bytes" => Some((Ty::Bytes, 0)),
                "F64" => Some((Ty::F64, 0)),
                "I32" => Some((Ty::Int(IntKind::I32), 0)),
                "I64" => Some((Ty::Int(IntKind::I64), 0)),
                "U8" => Some((Ty::Int(IntKind::U8), 0)),
                "U32" => Some((Ty::Int(IntKind::U32), 0)),
                "U64" => Some((Ty::Int(IntKind::U64), 0)),
                "Option" | "List" => Some((Ty::Error, 1)),
                "Task" | "Channel" if task => Some((Ty::Error, 1)),
                "Listener" if task => Some((Ty::Listener, 0)),
                "Conn" if task => Some((Ty::Conn, 0)),
                "UdpSocket" if task => Some((Ty::UdpSocket, 0)),
                "Result" | "Map" => Some((Ty::Error, 2)),
                _ => None,
            };
            if let Some((base, arity)) = builtin {
                if te.args.len() != arity {
                    self.err(Diag::error(
                        "TYP003",
                        format!(
                            "`{n}` takes {arity} type argument(s), but {} were given",
                            te.args.len()
                        ),
                        te.span,
                    ));
                    return Ty::Error;
                }
                let mut args: Vec<Ty> = te
                    .args
                    .iter()
                    .map(|a| self.resolve_type(a, tparams))
                    .collect();
                return match n {
                    "Option" => Ty::Option(Box::new(args.remove(0))),
                    "List" => Ty::List(Box::new(args.remove(0))),
                    "Task" => Ty::Task(Box::new(args.remove(0))),
                    "Channel" => Ty::Channel(Box::new(args.remove(0))),
                    "Result" => {
                        let ok = args.remove(0);
                        Ty::Result(Box::new(ok), Box::new(args.remove(0)))
                    }
                    "Map" => {
                        let key = args.remove(0);
                        if !may_be_key(&key) {
                            self.err(not_a_key(te.args[0].span));
                        }
                        Ty::Map(Box::new(key), Box::new(args.remove(0)))
                    }
                    _ => base,
                };
            }
            if let Some(i) = tparams.iter().position(|p| **p == *n) {
                if !te.args.is_empty() {
                    self.err(Diag::error(
                        "TYP003",
                        format!("type parameter `{n}` takes no type arguments"),
                        te.span,
                    ));
                }
                return Ty::Param(i as u32);
            }
        }
        match self.lookup(te.module.as_ref(), &te.name) {
            Found::Sym(id) => match self.header(id).map(|h| h.shape) {
                Some(Shape::Type(arity)) => {
                    if te.args.len() != arity {
                        self.err(Diag::error(
                            "TYP003",
                            format!(
                                "type `{}` takes {arity} type argument(s), but {} were given",
                                te.name.text,
                                te.args.len()
                            ),
                            te.span,
                        ));
                        return Ty::Error;
                    }
                    Ty::Named(
                        id,
                        te.args
                            .iter()
                            .map(|a| self.resolve_type(a, tparams))
                            .collect(),
                    )
                }
                Some(Shape::Function) => {
                    self.err(Diag::error(
                        "NAM003",
                        format!("`{}` is a function, not a type", te.name.text),
                        te.name.span,
                    ));
                    Ty::Error
                }
                Some(Shape::Law) => {
                    self.err(Diag::error(
                        "NAM003",
                        format!("`{}` is a law, not a type", te.name.text),
                        te.name.span,
                    ));
                    Ty::Error
                }
                None => Ty::Error,
            },
            Found::Missing => {
                let mut extra: Vec<&str> = BUILTIN_TYPES.to_vec();
                extra.extend(tparams.iter().map(|s| &**s));
                let mut d = Diag::error(
                    "NAM003",
                    format!("unknown type `{}`", te.name.text),
                    te.name.span,
                );
                let best = self
                    .suggest_visible(&te.name.text, &extra, |h| matches!(h.shape, Shape::Type(_)));
                if let Some(s) = best {
                    d = d.repair(replace_repair(te.name.span, &s));
                }
                self.err(d);
                Ty::Error
            }
            Found::ModuleError => Ty::Error,
        }
    }

    fn check_name(&mut self, n: &Ident, what: &str, upper: bool) {
        let ok = if upper {
            is_upper_camel(&n.text)
        } else {
            is_lower_snake(&n.text)
        };
        if !ok {
            let style = if upper {
                "UpperCamelCase"
            } else {
                "lower_snake_case"
            };
            self.err(Diag::error(
                "NAM005",
                format!("{what} names use {style}: `{}`", n.text),
                n.span,
            ));
        }
    }

    /// The names and types of a function's or a law's parameters.
    fn params(
        &mut self,
        params: &[(Ident, TypeExpr)],
        tparams: &[Box<str>],
    ) -> Vec<(Box<str>, Ty)> {
        let mut out: Vec<(Box<str>, Ty)> = Vec::new();
        for (n, t) in params {
            self.check_name(n, "parameter", false);
            if out.iter().any(|(m, _)| *m == n.text) {
                self.err(Diag::error(
                    "NAM002",
                    format!("parameter `{}` is listed twice", n.text),
                    n.span,
                ));
            }
            let ty = self.resolve_type(t, tparams);
            out.push((n.text.clone(), ty));
        }
        out
    }

    fn param_names(&mut self, params: &[Ident]) -> Vec<Box<str>> {
        let mut out: Vec<Box<str>> = Vec::new();
        for p in params {
            self.check_name(p, "type parameter", true);
            if out.contains(&p.text) {
                self.err(Diag::error(
                    "NAM002",
                    format!("type parameter `{}` is listed twice", p.text),
                    p.span,
                ));
            }
            out.push(p.text.clone());
        }
        out
    }
}

/// The result of resolving one signature.
#[derive(Debug, Default)]
pub struct IfaceOut {
    pub iface: Option<Iface>,
    pub diags: Vec<Diag>,
    pub deps: Deps,
    pub refs: Refs,
    /// Modules the signature names as qualifiers.
    pub modules: Vec<Box<str>>,
}

/// The result of checking one body.
#[derive(Debug, Default)]
pub struct BodyOut {
    pub diags: Vec<Diag>,
    pub deps: Deps,
    pub ann: Annotations,
    pub refs: Refs,
    /// Modules the body names as qualifiers.
    pub modules: Vec<Box<str>>,
    /// The exhaustiveness work the body's matches did.
    pub match_work: DefBudget,
}

/// Resolves one definition's signature.
pub fn resolve_iface<'a>(def: &'a Def, env: &'a Env<'a>, scope: &'a Scope<'a>) -> IfaceOut {
    let mut r = Resolver::new(env, scope);
    let iface = match &def.kind {
        DefKind::Nominal { inner, range } => {
            r.check_name(&def.name, "type", true);
            if inner.module.is_none() && inner.name.text == def.name.text {
                let msg = format!("nominal type `{}` cannot wrap itself", def.name.text);
                r.err(Diag::error("TYP013", msg, inner.span));
                Iface::Nominal {
                    inner: Ty::Error,
                    range: None,
                }
            } else {
                let ty = r.resolve_type(inner, &[]);
                r.check_system_ty(&ty, inner.span);
                Iface::Nominal {
                    inner: ty,
                    range: *range,
                }
            }
        }
        DefKind::Record {
            repr_c,
            params,
            fields,
        } => {
            r.check_name(&def.name, "type", true);
            let ps = r.param_names(params);
            if *repr_c {
                if !ps.is_empty() {
                    r.err(Diag::error(
                        "SYS004",
                        "a `repr(C)` record cannot have type parameters",
                        def.name.span,
                    ));
                }
                if fields.is_empty() {
                    r.err(Diag::error(
                        "SYS004",
                        "a `repr(C)` record must have at least one field",
                        def.name.span,
                    ));
                }
            }
            let mut out: Vec<(Box<str>, Ty)> = Vec::new();
            for (n, t) in fields {
                r.check_name(n, "field", false);
                if out.iter().any(|(m, _)| *m == n.text) {
                    r.err(Diag::error(
                        "NAM002",
                        format!("field `{}` is listed twice", n.text),
                        n.span,
                    ));
                }
                let ty = r.resolve_type(t, &ps);
                r.check_system_ty(&ty, t.span);
                out.push((n.text.clone(), ty));
            }
            Iface::Record {
                repr_c: *repr_c,
                params: ps,
                fields: out,
            }
        }
        DefKind::Union { params, variants } => {
            r.check_name(&def.name, "type", true);
            let ps = r.param_names(params);
            let mut out: Vec<(Box<str>, Vec<Ty>)> = Vec::new();
            for (n, payload) in variants {
                r.check_name(n, "variant", true);
                if out.iter().any(|(m, _)| *m == n.text) {
                    r.err(Diag::error(
                        "NAM002",
                        format!("variant `{}` is listed twice", n.text),
                        n.span,
                    ));
                }
                let tys: Vec<Ty> = payload
                    .iter()
                    .map(|t| {
                        let ty = r.resolve_type(t, &ps);
                        r.check_system_ty(&ty, t.span);
                        ty
                    })
                    .collect();
                out.push((n.text.clone(), tys));
            }
            if out.is_empty() {
                r.err(Diag::error(
                    "TYP012",
                    "a union needs at least one variant",
                    def.name.span,
                ));
            }
            Iface::Union {
                params: ps,
                variants: out,
            }
        }
        DefKind::Function(f) => {
            r.check_name(&def.name, "function", false);
            if f.is_extern && f.extern_c.is_none() && Some(scope.module) != env.prelude {
                r.err(Diag::error(
                    "EXT001",
                    "only the prelude can declare `extern` functions",
                    def.name.span,
                ));
            }
            let tps = r.param_names(&f.tparams);
            let params = r.params(&f.params, &tps);
            let ret = r.resolve_type(&f.ret, &tps);
            let effects = r.resolve_effects(&f.effects, !f.effect_spreads.is_empty());
            if scope.profile == Profile::System {
                for ((_, ty), (_, te)) in params.iter().zip(&f.params) {
                    r.check_system_ty(ty, te.span);
                }
                r.check_system_ty(&ret, f.ret.span);
                let ffi_bit = Effects::from_name("ffi").expect("`ffi` is an effect");
                if (effects.0 & !ffi_bit.0) != 0 || !f.effect_spreads.is_empty() {
                    let span = f
                        .effects
                        .first()
                        .map(|e| e.span)
                        .or_else(|| f.effect_spreads.first().map(|e| e.span))
                        .unwrap_or(def.name.span);
                    r.err(
                        Diag::error(
                            "SYS003",
                            "only `effects { ffi }` is allowed in `profile system`",
                            span,
                        )
                        .note("runtime-managed effects (`io`, `fs`, `net`, `env`, `process`, `clock`, `random`) are not available in `profile system`"),
                    );
                }
            }
            if f.extern_c.is_some() {
                if !tps.is_empty() {
                    r.err(Diag::error(
                        "EXT002",
                        "an `extern \"C\"` function cannot have type parameters",
                        def.name.span,
                    ));
                }
                let ffi_bit = Effects::from_name("ffi").expect("`ffi` is an effect");
                if !effects.contains(ffi_bit) {
                    r.err(Diag::error(
                        "EXT002",
                        "an `extern \"C\"` function must declare `effects { ffi }`",
                        def.name.span,
                    ));
                }
                let mut int_count = 0usize;
                let mut float_count = 0usize;
                for ((_, ty), (p_ident, _)) in params.iter().zip(&f.params) {
                    if *ty == Ty::Error {
                        continue;
                    }
                    match crate::ffi::c_param_type(ty) {
                        Some(ct) => {
                            if ct.is_float() {
                                float_count += 1;
                            } else {
                                int_count += 1;
                            }
                        }
                        None => {
                            r.err(Diag::error(
                                "EXT002",
                                format!(
                                    "parameter `{}` has an unsupported `extern \"C\"` type",
                                    p_ident.text
                                ),
                                p_ident.span,
                            ));
                        }
                    }
                }
                if int_count > crate::ffi::MAX_INT_ARGS {
                    r.err(Diag::error(
                        "EXT002",
                        format!(
                            "an `extern \"C\"` function can take at most {} integer/pointer parameters",
                            crate::ffi::MAX_INT_ARGS
                        ),
                        def.name.span,
                    ));
                }
                if float_count > crate::ffi::MAX_FLOAT_ARGS {
                    r.err(Diag::error(
                        "EXT002",
                        format!(
                            "an `extern \"C\"` function can take at most {} `F64` parameters",
                            crate::ffi::MAX_FLOAT_ARGS
                        ),
                        def.name.span,
                    ));
                }
                if ret != Ty::Error && crate::ffi::c_ret_type(&ret).is_none() {
                    r.err(Diag::error(
                        "EXT002",
                        "unsupported `extern \"C\"` return type",
                        f.ret.span,
                    ));
                }
            }
            let replaced_by = f
                .replaced_by
                .as_ref()
                .and_then(|n| match r.lookup(None, n) {
                    Found::Sym(target)
                        if r.header(target).is_some_and(|h| h.module != scope.module) =>
                    {
                        let msg = format!(
                            "`{}` is not in this module; a newer version lives next to the old one",
                            n.text
                        );
                        r.err(Diag::error("VER001", msg, n.span));
                        None
                    }
                    Found::Sym(target)
                        if r.header(target).is_some_and(|h| h.name == def.name.text) =>
                    {
                        r.err(Diag::error(
                            "VER003",
                            "a function cannot replace itself",
                            n.span,
                        ));
                        None
                    }
                    Found::Sym(target) => match r.header(target).map(|h| h.shape) {
                        Some(Shape::Function) => Some(target),
                        _ => {
                            let msg = format!("`{}` is not a function", n.text);
                            r.err(Diag::error("VER002", msg, n.span));
                            None
                        }
                    },
                    _ => {
                        let msg = format!("unknown function `{}`", n.text);
                        r.err(Diag::error("VER001", msg, n.span));
                        None
                    }
                });
            let spread = r.resolve_spreads(&f.effect_spreads, &params);
            Iface::Function(FnSig {
                tparams: tps,
                params,
                inout: f.inout_params.clone(),
                ret,
                effects,
                spread,
                is_extern: f.is_extern,
                extern_c: f.extern_c.clone(),
                replaced_by,
            })
        }
        DefKind::Law(f) => {
            r.check_name(&def.name, "law", false);
            let params = r.params(&f.params, &[]);
            if scope.profile == Profile::System {
                for ((_, ty), (_, te)) in params.iter().zip(&f.params) {
                    r.check_system_ty(ty, te.span);
                }
            }
            Iface::Law(FnSig {
                tparams: Vec::new(),
                params,
                inout: Vec::new(),
                ret: Ty::Bool,
                effects: Effects::default(),
                spread: Vec::new(),
                is_extern: false,
                extern_c: None,
                replaced_by: None,
            })
        }
    };
    r.deps.finish();
    IfaceOut {
        iface: Some(iface),
        diags: r.diags,
        deps: r.deps,
        refs: r.refs,
        modules: r.modules,
    }
}

/// Validates cross-type invariants that need resolved `Iface`s (currently `repr(C)`
/// field layout and cycle checks). Returns `None` for types that need no body-phase work.
pub fn check_type_body<'a>(
    id: SymbolId,
    def: &'a Def,
    iface: &'a Iface,
    env: &'a Env<'a>,
    scope: &'a Scope<'a>,
) -> Option<BodyOut> {
    let (
        Iface::Record {
            repr_c: true,
            params,
            fields,
        },
        DefKind::Record {
            fields: ast_fields, ..
        },
    ) = (iface, &def.kind)
    else {
        return None;
    };
    if !params.is_empty() || fields.is_empty() {
        return Some(BodyOut::default());
    }
    let mut r = Resolver::new(env, scope);
    for ((fname, fty), (_, te)) in fields.iter().zip(ast_fields) {
        if *fty == Ty::Error {
            continue;
        }
        let mut visiting = vec![id];
        if let Err(reason) = check_c_field_ty(&mut r, fty, &mut visiting) {
            r.err(Diag::error(
                "SYS004",
                format!("`repr(C)` field `{fname}` {reason}"),
                te.span,
            ));
        }
    }
    r.deps.finish();
    Some(BodyOut {
        diags: r.diags,
        deps: r.deps,
        refs: r.refs,
        modules: r.modules,
        ..BodyOut::default()
    })
}

fn check_c_field_ty(
    r: &mut Resolver<'_>,
    ty: &Ty,
    visiting: &mut Vec<SymbolId>,
) -> Result<(), String> {
    match ty {
        Ty::Bool
        | Ty::Int(IntKind::U8 | IntKind::I32 | IntKind::U32 | IntKind::I64 | IntKind::U64)
        | Ty::F64
        | Ty::Error => Ok(()),
        Ty::Named(id, args) if args.is_empty() => {
            if visiting.contains(id) {
                return Err("forms a recursive cycle; `repr(C)` structs must have finite size".into());
            }
            match r.iface(*id) {
                Some(Iface::Nominal { inner, .. }) => {
                    visiting.push(*id);
                    let res = check_c_field_ty(r, inner, visiting);
                    visiting.pop();
                    res
                }
                Some(Iface::Record {
                    repr_c: true,
                    params,
                    fields,
                }) if params.is_empty() && !fields.is_empty() => {
                    visiting.push(*id);
                    for (_, fty) in fields {
                        if let Err(e) = check_c_field_ty(r, fty, visiting) {
                            visiting.pop();
                            return Err(e);
                        }
                    }
                    visiting.pop();
                    Ok(())
                }
                Some(Iface::Record { repr_c: false, .. }) => {
                    let name = r.header(*id).map_or("record", |h| &*h.name);
                    Err(format!(
                        "has record type `{name}` which is not `repr(C)`"
                    ))
                }
                Some(Iface::Record { .. }) => Err("has an invalid `repr(C)` record type".into()),
                _ => Err("must have a C-ABI type (`Bool`, `U8`, `I32`, `U32`, `I64`, `U64`, `F64`, or another `repr(C)` record)".into()),
            }
        }
        _ => Err("must have a C-ABI type (`Bool`, `U8`, `I32`, `U32`, `I64`, `U64`, `F64`, or another `repr(C)` record)".into()),
    }
}

/// Below this many locals, `Locals::find` scans the small `Vec` in reverse instead of
/// allocating a `HashMap` and per-local `Vec<usize>` for every function body.
const SMALL_LOCALS: usize = 32;

/// The locals in scope, in declaration order, with a lazy index from each name to its
/// positions once a function grows past `SMALL_LOCALS`. This is the only place that
/// changes either, so they stay in step.
#[derive(Default)]
struct Locals<'a> {
    list: Vec<Local<'a>>,
    /// Positions in `list` per name, the most recent last. Populated lazily once
    /// `list.len() > SMALL_LOCALS`. A name has more than one only after `NAM006`.
    by_name: HashMap<&'a str, Vec<usize>>,
    indexed: bool,
    /// Number of locals in `list` with `local.linear == true`.
    linear_count: usize,
}

impl<'a> Locals<'a> {
    fn len(&self) -> usize {
        self.list.len()
    }

    fn push(&mut self, local: Local<'a>) {
        let pos = self.list.len();
        if local.linear {
            self.linear_count += 1;
        }
        if self.indexed {
            self.by_name.entry(local.name).or_default().push(pos);
        }
        self.list.push(local);
        if !self.indexed && self.list.len() > SMALL_LOCALS {
            self.indexed = true;
            self.by_name.reserve(self.list.len());
            for (i, l) in self.list.iter().enumerate() {
                self.by_name.entry(l.name).or_default().push(i);
            }
        }
    }

    /// Removes and returns the most recently pushed local, updating indices.
    fn pop(&mut self) -> Option<Local<'a>> {
        let local = self.list.pop()?;
        if local.linear {
            self.linear_count -= 1;
        }
        if self.indexed
            && let Some(positions) = self.by_name.get_mut(local.name)
        {
            positions.pop();
            if positions.is_empty() {
                self.by_name.remove(local.name);
            }
        }
        Some(local)
    }

    /// Drops every local after `mark`.
    fn truncate(&mut self, mark: usize) {
        while self.list.len() > mark {
            self.pop();
        }
    }

    /// The position of the most recent local with this name.
    fn find(&self, name: &str) -> Option<usize> {
        if self.indexed {
            self.by_name.get(name)?.last().copied()
        } else {
            self.list.iter().rposition(|l| l.name == name)
        }
    }

    fn last_mut(&mut self) -> Option<&mut Local<'a>> {
        self.list.last_mut()
    }

    fn iter(&self) -> std::slice::Iter<'_, Local<'a>> {
        self.list.iter()
    }
}

impl<'a> std::ops::Index<usize> for Locals<'a> {
    type Output = Local<'a>;

    fn index(&self, i: usize) -> &Local<'a> {
        &self.list[i]
    }
}

impl std::ops::IndexMut<usize> for Locals<'_> {
    fn index_mut(&mut self, i: usize) -> &mut Self::Output {
        &mut self.list[i]
    }
}

struct Local<'a> {
    name: &'a str,
    ty: Ty,
    mutable: bool,
    /// The `const` keyword, so a repair can change it to `var`.
    const_kw: Option<Span>,
    /// Where the name is declared; `None` for parameters and `result`, which are not
    /// linted.
    decl: Option<Span>,
    /// The `var` keyword, so a lint can change it to `const`.
    var_kw: Option<Span>,
    /// The value is read somewhere.
    used: bool,
    /// The variable is assigned after its declaration.
    assigned: bool,
    /// Whether this local holds a `linear` resource that must be consumed exactly once.
    linear: bool,
    /// Span where this linear local was consumed (moved or discharged via `consume`).
    consumed: Option<Span>,
    /// Whether this local is an `inout` parameter (mutably borrowed from caller).
    inout: bool,
}

/// Whether `text` is one parenthesized expression: its first `(` closes at its last
/// token. Uses the lexer, so parentheses in comments and text literals do not count.
fn wrapped_in_parens(text: &str) -> bool {
    let (toks, diags) = crate::lexer::lex(text);
    let toks = &toks[..toks.len() - 1];
    if !diags.is_empty() || toks.first().map(|t| t.tok) != Some(Tok::LParen) {
        return false;
    }
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate() {
        match t.tok {
            Tok::LParen => depth += 1,
            Tok::RParen => {
                depth -= 1;
                if depth == 0 {
                    return i == toks.len() - 1;
                }
            }
            _ => {}
        }
    }
    false
}

/// What a `match` can match on.
enum Scrutinee<'a> {
    Union {
        id: SymbolId,
        args: Vec<Ty>,
        variants: &'a [(Box<str>, Vec<Ty>)],
    },
    Option(Ty),
    Result(Ty, Ty),
    /// The scrutinee already has an error.
    Unknown,
    /// A type without cases to match.
    Other,
}

/// A variant written as `Union.Variant` or `module.Union.Variant`.
#[derive(Clone, Copy)]
struct VariantPath<'a> {
    module: Option<&'a Ident>,
    tname: &'a Ident,
    vname: &'a Ident,
}

/// What the arms of a `match` value, or the branches of an `if` value, checked so far
/// say about its type (`BodyCk::arm`).
struct Arms {
    /// The expected type, or the type of the first arm that gives a value.
    result: Option<Ty>,
    /// Whether `result` started as the expected type.
    expected: bool,
    /// Whether an arm gives a value.
    gives: bool,
    /// The arms checked.
    count: usize,
    /// Each arm whose block ends in a statement: its position and that statement's span.
    ends: Vec<(usize, Span)>,
}

impl Arms {
    fn new(expected: Option<&Ty>) -> Arms {
        Arms {
            result: expected.cloned(),
            expected: expected.is_some(),
            gives: false,
            count: 0,
            ends: Vec::new(),
        }
    }
}

/// How control leaves a statement or block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Exit {
    /// Some path reaches the next statement.
    Falls,
    /// No path reaches the next statement, and some path leaves through `break` or
    /// `continue`.
    Jumps,
    /// Every path returns.
    Returns,
}

impl Exit {
    /// The exit of a statement that runs one of two branches.
    fn either(self, other: Exit) -> Exit {
        match (self, other) {
            (Exit::Returns, Exit::Returns) => Exit::Returns,
            (Exit::Falls, _) | (_, Exit::Falls) => Exit::Falls,
            _ => Exit::Jumps,
        }
    }
}

struct BodyCk<'a> {
    handlers: Vec<(SymbolId, SymbolId)>,
    env: &'a Env<'a>,
    r: Resolver<'a>,
    f: &'a FnDef,
    sig: &'a FnSig,
    /// The effects the body may use: the signature's, and the spread effect when the
    /// function has spread parameters.
    allowed: Effects,
    fn_name: &'a str,
    text: &'a str,
    locals: Locals<'a>,
    reported_effects: u16,
    /// Effects that calls in the body use.
    used_effects: u16,
    /// Lints, kept apart: they are reported only when the body has no errors.
    lints: Vec<Diag>,
    ann: Annotations,
    /// How many `while` and `for` loops enclose the current statement, inside the
    /// innermost function value if there is one.
    loops: u32,
    /// Whether a loop encloses the value block the current statement is in, outside the
    /// block: a `break` or `continue` there cannot leave the block.
    loops_outside: bool,
    /// The function values being checked, innermost last.
    lambdas: Vec<LambdaFrame>,
    /// The exhaustiveness work all the matches of this body have done, function values
    /// included.
    match_budget: DefBudget,
    /// Checking a `requires`, `ensures`, or `example` condition, outside any function
    /// value.
    in_contract: bool,
    /// The locals that an earlier argument of a call being checked passed as `inout`. The
    /// call writes them when it returns, so a later argument must not change them.
    lent: Vec<usize>,
    /// Checking an `example`, inside function values too.
    in_example: bool,
    /// Checking a law, inside function values too.
    in_law: bool,
    /// The function being checked, so an example can tell whether it calls it.
    id: SymbolId,
    /// The current example calls the function being checked.
    example_calls_self: bool,
    /// The starts of the statements being checked, innermost last.
    stmt_starts: Vec<u32>,
    /// How many `while` conditions enclose the current expression, inside the
    /// innermost function value.
    loop_conds: u32,
    /// Names the CLO001 repairs of this body introduce, so no two are the same.
    repair_names: Vec<String>,
    /// The variables declared with the value of a `spawn`, each as the start of its name
    /// and its declaration's statement, for the lint of a task never waited. Kept apart
    /// from `Local`, whose size every local pays.
    spawned: Vec<(u32, Span)>,
    /// True while checking the direct receiver of `.field` so reading a non-linear field
    /// of a linear local borrows it instead of consuming it.
    borrowing_field: bool,
}

/// A function value whose body is being checked.
struct LambdaFrame {
    /// The `locals` index of its first parameter. Locals below belong to enclosing code.
    base: usize,
    ret: Ty,
    effects: Effects,
    /// Enclosing locals the body reads, in first-read order.
    captures: Vec<Box<str>>,
    reported_effects: u16,
    /// Reads of enclosing `var`s, which a function value cannot capture (`CLO001`).
    var_reads: Vec<(Box<str>, Span)>,
    /// The start of the enclosing statement that creates the value.
    stmt_start: Option<u32>,
}

/// Checks one function body against the signatures it uses. `text` is the definition's
/// source, used only to indent repair text.
pub fn check_body<'a>(
    id: SymbolId,
    def: &'a Def,
    sig: &'a FnSig,
    env: &'a Env<'a>,
    scope: &'a Scope<'a>,
    text: &'a str,
) -> BodyOut {
    let (DefKind::Function(f) | DefKind::Law(f)) = &def.kind else {
        return BodyOut::default();
    };
    let mut ck = BodyCk {
        handlers: Vec::new(),
        env,
        r: Resolver::new(env, scope),
        f,
        sig,
        allowed: if sig.spread.is_empty() {
            sig.effects
        } else {
            Effects(sig.effects.0 | Effects::SPREAD.0)
        },
        fn_name: &def.name.text,
        text,
        locals: Locals::default(),
        reported_effects: 0,
        used_effects: 0,
        lints: Vec::new(),
        ann: Annotations {
            tys: vec![Ty::Error; f.exprs.len()],
            res: vec![Res::None; f.exprs.len()],
            patterns: HashMap::new(),
            bindings: HashMap::new(),
            call_types: HashMap::new(),
            captures: HashMap::new(),
            diverging: HashSet::new(),
            lemmas: HashMap::new(),
            format_syms: FormatSyms::default(),
        },
        loops: 0,
        loops_outside: false,
        lambdas: Vec::new(),
        match_budget: DefBudget::default(),
        in_contract: false,
        lent: Vec::new(),
        in_example: false,
        in_law: matches!(def.kind, DefKind::Law(_)),
        id,
        example_calls_self: false,
        stmt_starts: Vec::new(),
        loop_conds: 0,
        repair_names: Vec::new(),
        spawned: Vec::new(),
        borrowing_field: false,
    };
    for handler in &f.handlers {
        ck.bind_handler(handler);
    }
    for (i, (p, _)) in f.params.iter().enumerate() {
        let mut ty = sig.params.get(i).map_or(Ty::Error, |x| x.1.clone());
        if sig.spread.contains(&(i as u16))
            && let Ty::Fn(ft) = &mut ty
        {
            ft.effects.0 |= Effects::SPREAD.0;
        }
        let is_inout = sig.inout.contains(&(i as u16));
        let linear = ck.is_linear_ty(&ty);
        ck.locals.push(Local {
            name: &p.text,
            ty,
            mutable: is_inout,
            const_kw: None,
            decl: None,
            var_kw: None,
            used: false,
            assigned: false,
            linear,
            consumed: None,
            inout: is_inout,
        });
    }
    if ck.in_law {
        ck.law_params();
    }
    ck.in_contract = true;
    for &e in &f.requires {
        ck.expect_expr(e, &Ty::Bool);
    }
    ck.in_contract = false;
    if let Some(body) = &f.body {
        let returns = ck.block(body) == Exit::Returns;
        if !returns {
            // Function fell through (valid for `Unit`): verify every linear parameter was consumed.
            let end = body.span.end as usize;
            ck.check_unconsumed_from(
                0,
                Span::new(end.saturating_sub(1), end),
                "before leaving the function",
            );
        }
        if !returns && sig.ret != Ty::Unit && sig.ret != Ty::Error {
            let end = body.span.end as usize;
            let msg = format!(
                "`{}` can reach its end without returning a `{}`",
                def.name.text,
                ck.show(&sig.ret)
            );
            ck.r.err(Diag::error("RET001", msg, Span::new(end - 1, end)));
        }
    }
    if !f.ensures.is_empty() {
        ck.locals.push(Local {
            name: "result",
            ty: sig.ret.clone(),
            mutable: false,
            const_kw: None,
            decl: None,
            var_kw: None,
            used: false,
            assigned: false,
            linear: false,
            consumed: None,
            inout: false,
        });
        ck.in_contract = true;
        for &e in &f.ensures {
            ck.expect_expr(e, &Ty::Bool);
        }
        ck.in_contract = false;
    }
    if !f.examples.is_empty() {
        // An example sees what the module sees, but no parameters and no locals.
        ck.locals.truncate(0);
        ck.in_example = true;
        for &e in &f.examples {
            ck.in_contract = true;
            ck.example_calls_self = false;
            let errors = ck.r.diags.len();
            ck.expect_expr(e, &Ty::Bool);
            if !ck.example_calls_self && ck.r.diags.len() == errors {
                let msg = format!("an example of `{0}` must call `{0}`", def.name.text);
                ck.err(Diag::error("EXA004", msg, ck.ex(e).span));
            }
        }
        ck.in_contract = false;
        ck.in_example = false;
    }
    ck.r.deps.finish();
    if f.body.is_some() && ck.r.diags.is_empty() {
        // A script has no written effects clause to lint or repair.
        if f.effects_close.is_some() {
            ck.lint_effects();
        }
        ck.r.diags.append(&mut ck.lints);
    }
    BodyOut {
        diags: ck.r.diags,
        deps: ck.r.deps,
        ann: ck.ann,
        refs: ck.r.refs,
        modules: ck.r.modules,
        match_work: ck.match_budget,
    }
}

impl<'a> BodyCk<'a> {
    fn err(&mut self, d: Diag) {
        self.r.err(d);
    }

    fn ex(&self, id: ExprId) -> &'a Expr {
        &self.f.exprs[id.0 as usize]
    }

    fn local(&self, name: &str) -> Option<&Local<'a>> {
        self.locals.find(name).map(|i| &self.locals[i])
    }

    /// Whether `ty` is (or transitively contains) a `linear` resource type that must be
    /// consumed exactly once.
    fn is_linear_ty(&mut self, ty: &Ty) -> bool {
        match ty {
            Ty::Named(..) | Ty::Option(_) | Ty::List(_) | Ty::Result(..) | Ty::Map(..) => {
                let mut seen = HashSet::new();
                self.is_linear_ty_inner(ty, &mut seen)
            }
            _ => false,
        }
    }

    /// Whether `ty`, or a type inside it, is linear. `seen` has the types walked so far for
    /// this question. A type is walked once, not once for each way to it, of which types
    /// that name each other have exponentially many: when its first walk found nothing
    /// linear, the types it named are in `seen` or still being walked.
    fn is_linear_ty_inner(&mut self, ty: &Ty, seen: &mut HashSet<SymbolId>) -> bool {
        match ty {
            Ty::Option(t) | Ty::List(t) => self.is_linear_ty_inner(t, seen),
            Ty::Result(ok, err) | Ty::Map(ok, err) => {
                self.is_linear_ty_inner(ok, seen) || self.is_linear_ty_inner(err, seen)
            }
            Ty::Named(id, args) => {
                if self.r.header(*id).is_some_and(|h| h.linear) {
                    return true;
                }
                if args.iter().any(|a| self.is_linear_ty_inner(a, seen)) {
                    return true;
                }
                if !seen.insert(*id) {
                    return false;
                }
                match self.r.iface(*id) {
                    Some(Iface::Nominal { inner, .. }) => self.is_linear_ty_inner(inner, seen),
                    Some(Iface::Record { fields, .. }) => fields
                        .iter()
                        .any(|(_, ft)| self.is_linear_ty_inner(ft, seen)),
                    Some(Iface::Union { variants, .. }) => variants
                        .iter()
                        .any(|(_, ps)| ps.iter().any(|pt| self.is_linear_ty_inner(pt, seen))),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn snapshot_linear(&self) -> Vec<Option<Span>> {
        if self.locals.linear_count == 0 {
            return Vec::new();
        }
        self.locals.iter().map(|l| l.consumed).collect()
    }

    fn restore_linear(&mut self, snap: &[Option<Span>]) {
        if snap.is_empty() {
            return;
        }
        for (i, &c) in snap.iter().enumerate() {
            if i < self.locals.len() {
                self.locals[i].consumed = c;
            }
        }
    }

    /// Reports `SYS005` for every unconsumed owned linear local from `from` upward,
    /// and `SYS006` for any `inout` linear parameter left consumed on exit.
    fn check_unconsumed_from(&mut self, from: usize, span: Span, where_msg: &str) {
        if self.in_contract || self.locals.linear_count == 0 {
            return;
        }
        let mut errs = Vec::new();
        let mut inout_errs = Vec::new();
        for i in from..self.locals.len() {
            let l = &self.locals[i];
            if !l.linear {
                continue;
            }
            if l.inout {
                if let Some(at) = l.consumed {
                    inout_errs.push((l.name.to_string(), at));
                }
            } else if l.consumed.is_none() {
                errs.push((l.name.to_string(), l.decl.unwrap_or(span)));
            }
        }
        for (name, at) in errs {
            self.err(
                Diag::error(
                    "SYS005",
                    format!("linear value `{name}` must be consumed {where_msg}"),
                    at,
                )
                .note("pass it to a consuming function, return it, or discharge it with `consume` in its defining module"),
            );
        }
        for (name, at) in inout_errs {
            self.err(
                Diag::error(
                    "SYS006",
                    format!("`inout` linear parameter `{name}` was consumed and must be assigned a new value {where_msg}"),
                    at,
                )
                .note("an `inout` reference must leave a live value for the caller"),
            );
        }
    }

    /// Verifies that two non-diverging control-flow branches consumed the exact same set
    /// of outer linear locals, reporting `SYS005` on any mismatch.
    fn reconcile_linear_branches(&mut self, a: &[Option<Span>], b: &[Option<Span>], span: Span) {
        if self.locals.linear_count == 0 {
            return;
        }
        let len = a.len().min(b.len()).min(self.locals.len());
        let mut errs = Vec::new();
        for i in 0..len {
            if !self.locals[i].linear {
                continue;
            }
            if a[i].is_some() != b[i].is_some() {
                errs.push(self.locals[i].name.to_string());
                self.locals[i].consumed = a[i].or(b[i]);
            } else {
                self.locals[i].consumed = a[i];
            }
        }
        for name in errs {
            self.err(
                Diag::error(
                    "SYS005",
                    format!("linear value `{name}` is consumed on one branch but not the other"),
                    span,
                )
                .note("every branch must consume the exact same outer linear values"),
            );
        }
    }

    /// Ends the scope of every local after `mark`, linting the ones never read and the
    /// `var`s never changed, and rejecting unconsumed linear locals unless `diverged`.
    fn drop_locals(&mut self, mark: usize) {
        self.drop_locals_with(mark, false);
    }

    fn drop_locals_with(&mut self, mark: usize, diverged: bool) {
        while self.locals.len() > mark {
            let l = self.locals.pop().expect("longer than mark");
            if !diverged && !self.in_contract && l.linear && l.consumed.is_none() {
                let at = l.decl.unwrap_or(Span::new(0, 0));
                self.err(
                    Diag::error(
                        "SYS005",
                        format!("linear value `{}` must be consumed before leaving this scope", l.name),
                        at,
                    )
                    .note("pass it to a consuming function, return it, or discharge it with `consume` in its defining module"),
                );
            }
            let Some(decl) = l.decl else { continue };
            if l.name.starts_with('_') {
                continue;
            }
            if !l.used
                && let Ty::Task(result) = &l.ty
                && let Some(&(_, stmt)) = self.spawned.iter().find(|(at, _)| *at == decl.start)
            {
                let d = self.task_never_waited(l.name, decl, stmt, result);
                self.lints.push(d);
            } else if !l.used {
                let mut d = Diag::error("LNT001", format!("`{}` is never used", l.name), decl);
                // A `var` that is assigned cannot become `_`.
                if !l.assigned {
                    let mut edits = vec![Edit::def(decl, "_")];
                    if let Some(kw) = l.var_kw {
                        edits.insert(0, Edit::def(kw, "const"));
                    }
                    d = d.repair(Repair::new(
                        "discard",
                        format!("Replace `{}` with `_`", l.name),
                        edits,
                    ));
                }
                self.lints.push(d);
            } else if let (Some(kw), false) = (l.var_kw, l.assigned) {
                self.lints.push(
                    Diag::error(
                        "LNT002",
                        format!("`{}` never changes; declare it with `const`", l.name),
                        decl,
                    )
                    .repair(Repair::new(
                        "make_const",
                        format!("Declare `{}` with `const`", l.name),
                        vec![Edit::def(kw, "const")],
                    )),
                );
            }
        }
    }

    /// `LNT006` for `name`, declared at `decl` by the statement `stmt` with the value of a
    /// `spawn` whose result has type `result`, and never read. The repair waits for the
    /// task on a line after the statement.
    fn task_never_waited(&self, name: &str, decl: Span, stmt: Span, result: &Ty) -> Diag {
        let mut d = Diag::error(
            "LNT006",
            format!("`{name}` holds a task that is never waited"),
            decl,
        )
        .note("a task's error shows only at `wait`");
        if let (Some(t), Some((_, indent))) = (self.written(result), self.line_of(stmt.start)) {
            let at = stmt.end as usize;
            let line = format!("\n{indent}const _ = wait<{t}>({name})");
            d = d.repair(Repair::new(
                "wait",
                format!("Wait for `{name}`"),
                vec![Edit::def(Span::new(at, at), line)],
            ));
        }
        d
    }

    /// The type `t` as source in this module, or `None` when it has an error.
    fn written(&self, t: &Ty) -> Option<String> {
        let list = |ts: &[Ty]| -> Option<String> {
            let parts: Option<Vec<String>> = ts.iter().map(|t| self.written(t)).collect();
            Some(parts?.join(", "))
        };
        Some(match t {
            Ty::Named(id, args) if args.is_empty() => self.qualified(*id),
            Ty::Named(id, args) => format!("{}<{}>", self.qualified(*id), list(args)?),
            Ty::Option(x) => format!("Option<{}>", self.written(x)?),
            Ty::Result(a, b) => format!("Result<{}, {}>", self.written(a)?, self.written(b)?),
            Ty::List(x) => format!("List<{}>", self.written(x)?),
            Ty::Task(x) => format!("Task<{}>", self.written(x)?),
            Ty::Channel(x) => format!("Channel<{}>", self.written(x)?),
            Ty::Map(k, v) => format!("Map<{}, {}>", self.written(k)?, self.written(v)?),
            Ty::Fn(f) => {
                if f.effects.contains(Effects::SPREAD) {
                    return None;
                }
                let mut out = format!("fn({}) -> {}", list(&f.params)?, self.written(&f.ret)?);
                if f.effects.0 != 0 {
                    out.push_str(&format!(" effects {{ {} }}", f.effects.names().join(", ")));
                }
                out
            }
            Ty::Error => return None,
            other => self.show(other),
        })
    }

    /// Lints effects the function declares but no call in its body uses.
    fn lint_effects(&mut self) {
        let f = self.f;
        let unused: Vec<&Ident> = f
            .effects
            .iter()
            .filter(|e| {
                Effects::from_name(&e.text).is_some_and(|bit| bit.0 & self.used_effects == 0)
            })
            .collect();
        if unused.is_empty() {
            return;
        }
        let names: Vec<&str> = unused.iter().map(|e| &*e.text).collect();
        let kept: Vec<&str> = f
            .effects
            .iter()
            .filter(|e| !unused.iter().any(|u| u.text == e.text))
            .map(|e| &*e.text)
            .collect();
        let first = f.effects.first().expect("unused is not empty").span;
        let last = f.effects.last().expect("unused is not empty").span;
        let edit = match (kept.is_empty(), f.effects_close) {
            // Names and `..name` items are in two lists, so the clause is written again
            // when it has both.
            (_, Some(close)) if !f.effect_spreads.is_empty() => {
                let items: Vec<String> = kept
                    .iter()
                    .map(|k| k.to_string())
                    .chain(f.effect_spreads.iter().map(|s| format!("..{}", s.text)))
                    .collect();
                Edit::def(
                    Span::new(f.effects_insert as usize, close.end as usize),
                    format!("\neffects {{ {} }}", items.join(", ")),
                )
            }
            (true, Some(close)) => {
                Edit::def(Span::new(f.effects_insert as usize, close.end as usize), "")
            }
            _ => Edit::def(
                Span::new(first.start as usize, last.end as usize),
                kept.join(", "),
            ),
        };
        let list = names
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ");
        self.lints.push(
            Diag::error(
                "LNT003",
                format!(
                    "`{}` declares {list} but does not use {}",
                    self.fn_name,
                    if names.len() == 1 { "it" } else { "them" }
                ),
                first.to(last),
            )
            .note("a function should declare only the effects it uses")
            .repair(Repair::new(
                "remove_effect",
                format!("Remove {list} from the effects of `{}`", self.fn_name),
                vec![edit],
            )),
        );
    }

    fn show(&self, t: &Ty) -> String {
        match t {
            Ty::Unit => "Unit".into(),
            Ty::Bool => "Bool".into(),
            Ty::Text => "Text".into(),
            Ty::Bytes => "Bytes".into(),
            Ty::F64 => "F64".into(),
            Ty::Int(k) => k.name().into(),
            Ty::Named(id, args) => {
                let name = self
                    .r
                    .header(*id)
                    .map_or("?".to_string(), |h| h.name.to_string());
                if args.is_empty() {
                    name
                } else {
                    let shown: Vec<String> = args.iter().map(|a| self.show(a)).collect();
                    format!("{name}<{}>", shown.join(", "))
                }
            }
            Ty::Option(x) => format!("Option<{}>", self.show(x)),
            Ty::Result(a, b) => format!("Result<{}, {}>", self.show(a), self.show(b)),
            Ty::List(x) => format!("List<{}>", self.show(x)),
            Ty::Task(x) => format!("Task<{}>", self.show(x)),
            Ty::Listener => "Listener".into(),
            Ty::Conn => "Conn".into(),
            Ty::UdpSocket => "UdpSocket".into(),
            Ty::Channel(x) => format!("Channel<{}>", self.show(x)),
            Ty::Map(k, v) => format!("Map<{}, {}>", self.show(k), self.show(v)),
            Ty::Fn(f) => {
                let params: Vec<String> = f.params.iter().map(|p| self.show(p)).collect();
                let mut out = format!("fn({}) -> {}", params.join(", "), self.show(&f.ret));
                if f.effects.0 != 0 {
                    let mut items: Vec<String> =
                        f.effects.names().iter().map(|n| n.to_string()).collect();
                    if f.effects.contains(Effects::SPREAD) {
                        items.push("..".into());
                    }
                    out.push_str(&format!(" effects {{ {} }}", items.join(", ")));
                }
                out
            }
            Ty::Param(i) => self
                .sig
                .tparams
                .get(*i as usize)
                .map_or(format!("T{i}"), |s| s.to_string()),
            Ty::Error => "?".into(),
        }
    }

    /// The name of a union as code in this module must write it.
    fn qualified(&self, id: SymbolId) -> String {
        let Some(h) = self.r.header(id) else {
            return "?".into();
        };
        if h.module == self.r.scope.module || Some(h.module) == self.env.prelude {
            h.name.to_string()
        } else {
            format!("{}.{}", self.env.modules.names[h.module as usize], h.name)
        }
    }

    /// Pure, read-only type peek used solely to pre-populate omitted call-site type
    /// arguments before checking arguments in strict left-to-right source order.
    /// Never mutates locals, linear state, annotations, or diagnostics.
    fn peek_expr_ty(&self, id: ExprId, allow_int_default: bool, depth: u8) -> Option<Ty> {
        if depth == 0 {
            return None;
        }
        match &self.ex(id).kind {
            ExprKind::Int(_) => allow_int_default.then_some(Ty::Int(IntKind::I64)),
            ExprKind::Unary(UnOp::Neg, x) if matches!(self.ex(*x).kind, ExprKind::Int(_)) => {
                allow_int_default.then_some(Ty::Int(IntKind::I64))
            }
            ExprKind::Float(_) => Some(Ty::F64),
            ExprKind::Text(_) | ExprKind::Format(_) => Some(Ty::Text),
            ExprKind::Byte(_) => Some(Ty::Int(IntKind::U8)),
            ExprKind::Bytes(_) => Some(Ty::Bytes),
            ExprKind::Bool(_) => Some(Ty::Bool),
            ExprKind::Unit => Some(Ty::Unit),
            ExprKind::Name(n) => {
                if &*n.text == "None" {
                    return None;
                }
                if let Some(local) = self.local(&n.text) {
                    return Some(local.ty.clone());
                }
                let sym = self.r.peek_lookup(None, n)?;
                if let Iface::Function(sig) = self.r.peek_iface(sym)?
                    && sig.tparams.is_empty()
                    && sig.spread.is_empty()
                    && sig.inout.is_empty()
                {
                    return Some(Ty::Fn(Box::new(FnTy {
                        params: sig.params.iter().map(|(_, t)| t.clone()).collect(),
                        ret: sig.ret.clone(),
                        effects: sig.effects,
                    })));
                }
                None
            }
            ExprKind::List(items) => {
                for &item in items {
                    if let Some(t) = self.peek_expr_ty(item, allow_int_default, depth - 1) {
                        return Some(Ty::List(Box::new(t)));
                    }
                }
                None
            }
            ExprKind::Record { ty, .. } => self.r.peek_type(ty, self.tparams()),
            ExprKind::Lambda(l) => {
                let mut params = Vec::with_capacity(l.params.len());
                for (_, pty) in &l.params {
                    params.push(self.r.peek_type(pty, self.tparams())?);
                }
                let ret = self.r.peek_type(&l.ret, self.tparams())?;
                let effects = Resolver::peek_effects(&l.effects)?;
                Some(Ty::Fn(Box::new(FnTy {
                    params,
                    ret,
                    effects,
                })))
            }
            ExprKind::Unary(op, x) => match op {
                UnOp::Not => Some(Ty::Bool),
                UnOp::Neg | UnOp::BitNot => self.peek_expr_ty(*x, allow_int_default, depth - 1),
            },
            ExprKind::Binary(op, l, r) => match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or => Some(Ty::Bool),
                BinOp::Shl | BinOp::Shr => self.peek_expr_ty(*l, allow_int_default, depth - 1),
                BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::Div
                | BinOp::Rem
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor => self
                    .peek_expr_ty(*l, false, depth - 1)
                    .or_else(|| self.peek_expr_ty(*r, false, depth - 1))
                    .or_else(|| {
                        allow_int_default
                            .then(|| self.peek_expr_ty(*l, true, depth - 1))
                            .flatten()
                    }),
            },
            ExprKind::Call {
                callee,
                targs,
                args,
                ..
            } => {
                if let ExprKind::Name(n) = &self.ex(*callee).kind {
                    if &*n.text == "Some" {
                        let [a] = args.as_slice() else { return None };
                        return Some(Ty::Option(Box::new(self.peek_expr_ty(
                            *a,
                            allow_int_default,
                            depth - 1,
                        )?)));
                    }
                    if matches!(&*n.text, "Ok" | "Err") {
                        return None;
                    }
                    if let Some(local) = self.local(&n.text) {
                        return match &local.ty {
                            Ty::Fn(f) => Some(f.ret.clone()),
                            _ => None,
                        };
                    }
                    let sym = self.r.peek_lookup(None, n)?;
                    return self.peek_call_ret(sym, targs, args, allow_int_default, depth - 1);
                }
                if let ExprKind::Field(base, name) = &self.ex(*callee).kind
                    && let ExprKind::Name(m) = &self.ex(*base).kind
                    && self.local(&m.text).is_none()
                    && !is_upper(&m.text)
                {
                    let sym = self.r.peek_lookup(Some(m), name)?;
                    return self.peek_call_ret(sym, targs, args, allow_int_default, depth - 1);
                }
                None
            }
            ExprKind::Field(base, name) => {
                if let ExprKind::Name(m) = &self.ex(*base).kind
                    && self.local(&m.text).is_none()
                    && !is_upper(&m.text)
                    && let Some(sym) = self.r.peek_lookup(Some(m), name)
                    && let Some(Iface::Function(sig)) = self.r.peek_iface(sym)
                    && sig.tparams.is_empty()
                    && sig.spread.is_empty()
                    && sig.inout.is_empty()
                {
                    return Some(Ty::Fn(Box::new(FnTy {
                        params: sig.params.iter().map(|(_, t)| t.clone()).collect(),
                        ret: sig.ret.clone(),
                        effects: sig.effects,
                    })));
                }
                let bty = self.peek_expr_ty(*base, allow_int_default, depth - 1)?;
                let Ty::Named(id, targs) = bty else {
                    return None;
                };
                match self.r.peek_iface(id)? {
                    Iface::Record { fields, .. } => {
                        let (_, ft) = fields.iter().find(|(f, _)| **f == *name.text)?;
                        if subst_nodes(ft, &targs, MAX_TY_NODES) > MAX_TY_NODES {
                            return None;
                        }
                        Some(subst(ft, &targs))
                    }
                    Iface::Nominal { inner, .. } if &*name.text == "value" => Some(inner.clone()),
                    _ => None,
                }
            }
            ExprKind::Index(base, _) => {
                let bty = self.peek_expr_ty(*base, allow_int_default, depth - 1)?;
                match bty {
                    Ty::List(elem) => Some(*elem),
                    Ty::Bytes => Some(Ty::Int(IntKind::U8)),
                    _ => None,
                }
            }
            ExprKind::Try(inner) => {
                match self.peek_expr_ty(*inner, allow_int_default, depth - 1)? {
                    Ty::Option(t) | Ty::Result(t, _) => Some(*t),
                    _ => None,
                }
            }
            ExprKind::Spawn(call) => Some(Ty::Task(Box::new(self.peek_expr_ty(
                *call,
                allow_int_default,
                depth - 1,
            )?))),
            _ => None,
        }
    }

    /// Whether `id` has no standalone concrete type of its own (empty list, `None`,
    /// integer literal, or constructor wrapping only contextual expressions) and should
    /// therefore not prevent numeric-literal defaulting on a shared type parameter.
    fn is_contextual_expr(&self, id: ExprId) -> bool {
        match &self.ex(id).kind {
            ExprKind::Int(_) => true,
            ExprKind::Name(n) => &*n.text == "None",
            ExprKind::List(items) => items.iter().all(|&x| self.is_contextual_expr(x)),
            ExprKind::Unary(UnOp::Neg | UnOp::BitNot, x) => self.is_contextual_expr(*x),
            ExprKind::Call {
                callee,
                targs,
                args,
                ..
            } => {
                if let ExprKind::Name(n) = &self.ex(*callee).kind {
                    if matches!(&*n.text, "Some" | "Ok" | "Err") {
                        return args.iter().all(|&x| self.is_contextual_expr(x));
                    }
                    // A generic call omitting type arguments whose own parameters cannot
                    // determine all of its type parameters (e.g., `channel(1)` or
                    // `map_empty()`) is contextual and must not block numeric defaults.
                    if targs.is_empty()
                        && self.local(&n.text).is_none()
                        && let Some(sym) = self.r.peek_lookup(None, n)
                        && let Some(Iface::Function(sig)) = self.r.peek_iface(sym)
                        && !sig.tparams.is_empty()
                    {
                        let mut mentioned = vec![false; sig.tparams.len()];
                        for (_, pt) in &sig.params {
                            mark_ty_params(pt, &mut mentioned);
                        }
                        if mentioned.iter().any(|&m| !m) {
                            return true;
                        }
                    }
                }
                false
            }
            _ => false,
        }
    }

    fn peek_call_ret(
        &self,
        sym: SymbolId,
        targs: &[TypeExpr],
        args: &[ExprId],
        allow_int_default: bool,
        depth: u8,
    ) -> Option<Ty> {
        match self.r.peek_iface(sym)? {
            Iface::Nominal { range, .. } => Some(nominal_result(sym, *range)),
            Iface::Function(sig) => {
                if sig.tparams.is_empty() {
                    return targs.is_empty().then(|| sig.ret.clone());
                }
                if !targs.is_empty() {
                    if targs.len() != sig.tparams.len() {
                        return None;
                    }
                    let mut tys = Vec::with_capacity(targs.len());
                    for t in targs {
                        tys.push(self.r.peek_type(t, self.tparams())?);
                    }
                    if subst_nodes(&sig.ret, &tys, MAX_TY_NODES) > MAX_TY_NODES {
                        return None;
                    }
                    return Some(subst(&sig.ret, &tys));
                }
                if args.len() != sig.params.len() {
                    return None;
                }
                let mut slots = vec![None; sig.tparams.len()];
                for (&a, (_, pt)) in args.iter().zip(&sig.params) {
                    self.peek_unify_arg(pt, a, allow_int_default, depth, &mut slots);
                }
                subst_if_resolved(&sig.ret, &slots)
            }
            _ => None,
        }
    }

    /// Pure read-only structural unification of one argument expression against a parameter
    /// type, extracting partial evidence from `Ok(x)`/`Err(e)`/`Some(x)` constructors as
    /// well as full `peek_expr_ty` results. Returns `true` if `arg` supplied full or
    /// structural evidence without needing a fallback to ordinary checking.
    fn peek_unify_arg(
        &self,
        param: &Ty,
        arg: ExprId,
        allow_int_default: bool,
        depth: u8,
        inferred: &mut [Option<Ty>],
    ) -> bool {
        if depth == 0 {
            return false;
        }
        if let ExprKind::Call { callee, args, .. } = &self.ex(arg).kind
            && let ExprKind::Name(n) = &self.ex(*callee).kind
        {
            match (&*n.text, args.as_slice(), param) {
                ("Ok", [a], Ty::Result(ok_p, _)) => {
                    return self.peek_unify_arg(ok_p, *a, allow_int_default, depth - 1, inferred);
                }
                ("Err", [a], Ty::Result(_, err_p)) => {
                    return self.peek_unify_arg(err_p, *a, allow_int_default, depth - 1, inferred);
                }
                ("Some", [a], Ty::Option(opt_p)) => {
                    return self.peek_unify_arg(opt_p, *a, allow_int_default, depth - 1, inferred);
                }
                _ => {}
            }
        }
        if let Some(found) = self.peek_expr_ty(arg, allow_int_default, depth) {
            let _ = unify_type_arg(param, &found, inferred);
            return true;
        }
        false
    }

    fn expect_ty(&mut self, expected: &Ty, actual: &Ty, span: Span) {
        if !compatible(expected, actual) {
            let msg = format!(
                "expected `{}`, found `{}`",
                self.show(expected),
                self.show(actual)
            );
            let mut d = Diag::error("TYP001", msg, span);
            if expected.is_numeric() && actual.is_numeric() {
                d = d.note("Rift has no implicit conversions between number types");
            }
            self.err(d);
        }
    }

    fn expect_expr(&mut self, id: ExprId, expected: &Ty) {
        let t = self.expr(id, Some(expected));
        let expr = self.ex(id);
        // Only a named, effect-free function with an exact result type can
        // be called here without adding arguments or changing the effects.
        if let Ty::Fn(f) = &t
            && f.params.is_empty()
            && f.effects == Effects(0)
            && &f.ret == expected
            && !ty_has_error(expected)
            && matches!(expr.kind, ExprKind::Name(_) | ExprKind::Field(..))
        {
            let end = expr.span.end as usize;
            let message = format!(
                "expected `{}`, found `{}`",
                self.show(expected),
                self.show(&t)
            );
            self.err(
                Diag::error("TYP001", message, expr.span).repair(Repair::new(
                    "call_function",
                    "Call the function",
                    vec![Edit::def(Span::new(end, end), "()")],
                )),
            );
            return;
        }
        self.expect_ty(expected, &t, expr.span);
    }

    /// Checks call arguments when the callee is unknown, so errors inside them still show.
    fn args_unknown(&mut self, args: &[ExprId]) {
        for &a in args {
            self.expr(a, None);
        }
    }

    /// LAW005: a law named where a function or a value goes.
    fn law_used(&mut self, n: &Ident) {
        let msg = format!("`{}` is a law and cannot be called", n.text);
        self.err(Diag::error("LAW005", msg, n.span));
    }

    /// LAW004 and TYP013: a law parameter whose type cannot be generated.
    fn law_params(&mut self) {
        let f = self.f;
        let sig = self.sig;
        for ((name, te), (_, ty)) in f.params.iter().zip(&sig.params) {
            let r = &mut self.r;
            let found = crate::r#gen::problem(ty, |id| r.iface(id));
            let written = &self.text[te.span.start as usize..te.span.end as usize];
            let d = match found {
                None => continue,
                Some(Problem::Function) => Diag::error(
                    "LAW004",
                    format!(
                        "a law cannot take a function; parameter `{}` has type `{written}`",
                        name.text
                    ),
                    te.span,
                ),
                Some(Problem::Key(_)) => not_a_key(te.span),
                Some(Problem::Task) => Diag::error(
                    "LAW004",
                    format!(
                        "a law cannot take a task; parameter `{}` has type `{written}`",
                        name.text
                    ),
                    te.span,
                ),
                Some(Problem::Channel) => Diag::error(
                    "LAW004",
                    format!(
                        "a law cannot take a channel; parameter `{}` has type `{written}`",
                        name.text
                    ),
                    te.span,
                ),
                Some(Problem::Socket) => Diag::error(
                    "LAW004",
                    format!(
                        "a law cannot take a listener or a connection; parameter `{}` has type `{written}`",
                        name.text
                    ),
                    te.span,
                ),
                Some(Problem::Infinite) => Diag::error(
                    "LAW004",
                    format!(
                        "parameter `{}` cannot be generated; `{written}` has no finite value",
                        name.text
                    ),
                    te.span,
                ),
            };
            self.err(d);
        }
    }

    fn handler_symbol(&mut self, module: Option<&Ident>, name: &Ident) -> Option<SymbolId> {
        match self.r.lookup(module, name) {
            Found::Sym(id) => Some(id),
            Found::Missing => {
                self.unknown_name(name);
                None
            }
            Found::ModuleError => None,
        }
    }

    // Resolve both names here so changes to either signature invalidate the body.
    // Check calls and function values against the replacement signature.
    fn bind_handler(&mut self, h: &Handler) {
        let Some(op) = self.handler_symbol(h.operation_module.as_ref(), &h.operation) else {
            return;
        };
        let Some(target) = self.handler_symbol(h.module.as_ref(), &h.target) else {
            return;
        };
        let plain = |s: &FnSig| s.tparams.is_empty() && s.inout.is_empty() && s.spread.is_empty();
        let builtin = self
            .r
            .header(op)
            .is_some_and(|hdr| Some(hdr.module) == self.env.prelude);
        let source = match self.r.iface(op) {
            Some(Iface::Function(s))
                if (builtin || !s.is_extern) && s.effects.0 != 0 && plain(s) =>
            {
                s
            }
            _ => {
                self.err(Diag::error(
                    "EFF005",
                    "`handle` needs a non-generic effectful Rift function or prelude operation",
                    h.operation.span,
                ));
                return;
            }
        };
        if self.handlers.iter().any(|&(id, _)| id == op) {
            self.err(Diag::error(
                "EFF005",
                "this operation already has a handler",
                h.operation.span,
            ));
            return;
        }
        if !matches!(self.r.iface(target), Some(Iface::Function(s))
            if target != self.id && target != op && !s.is_extern && plain(s) && s.ret == source.ret
            && s.params.iter().map(|(_, ty)| ty).eq(source.params.iter().map(|(_, ty)| ty)))
        {
            self.err(Diag::error(
                "EFF005",
                "use another non-generic Rift function with the same parameter and return types",
                h.target.span,
            ));
            return;
        }
        self.handlers.push((op, target));
    }

    fn unknown_name(&mut self, n: &Ident) {
        let mut extra: Vec<&str> = self.locals.iter().map(|l| l.name).collect();
        extra.extend(["Some", "None", "Ok", "Err"]);
        let mut d = Diag::error("NAM001", format!("unknown name `{}`", n.text), n.span);
        // A law cannot be used here, so its name is not a suggestion.
        let known = prelude_name_for(&n.text).map(str::to_string);
        let suggestion =
            known.or_else(|| (self.r).suggest_visible(&n.text, &extra, |h| h.shape != Shape::Law));
        if let Some(s) = suggestion {
            d = d.repair(replace_repair(n.span, &s));
        }
        let modules = self.env.modules;
        // The note below asks whether any module defines exactly this name.
        self.r.deps.missing_anywhere.push(n.text.clone());
        for (mi, items) in modules.items.iter().enumerate() {
            if mi as ModuleId != self.r.scope.module && items.contains_key(&*n.text) {
                let m = &modules.names[mi];
                d = d.note(format!(
                    "module `{m}` defines `{}`; write `{m}.{}`",
                    n.text, n.text
                ));
                break;
            }
        }
        self.err(d);
    }

    fn require_effects(&mut self, need: Effects, callee: &str, span: Span) {
        if self.in_example || self.in_law {
            let names = need.without_spread().names();
            if !names.is_empty() {
                let (code, what) = if self.in_law {
                    ("LAW003", "a law")
                } else {
                    ("EXA003", "an example")
                };
                let msg = format!(
                    "{what} cannot use effects; `{callee}` uses `{}`",
                    names.join(", ")
                );
                self.err(Diag::error(code, msg, span));
            }
            return;
        }
        if let Some(frame) = self.lambdas.last_mut() {
            let missing = need.0 & !frame.effects.0 & !frame.reported_effects;
            if missing == 0 {
                return;
            }
            frame.reported_effects |= missing;
            let spread = missing & Effects::SPREAD.0 != 0;
            let names = Effects(missing).without_spread().names().join(", ");
            let msg = if names.is_empty() {
                format!(
                    "`{callee}` has the effects of a function parameter, and a function value cannot have those"
                )
            } else {
                format!(
                    "`{callee}` uses effect `{names}`, which this function value does not declare"
                )
            };
            let mut d = Diag::error("EFF001", msg, span);
            if !names.is_empty() {
                d = d.note(format!(
                    "write `effects {{ {names} }}` after the function value's return type"
                ));
            }
            if spread {
                d = d.note("call the function parameter outside the function value");
            }
            self.err(d);
            return;
        }
        self.used_effects |= need.without_spread().0;
        let missing = need.0 & !self.allowed.0 & !self.reported_effects;
        if missing == 0 {
            return;
        }
        self.reported_effects |= missing;
        let f = self.f;
        if missing & Effects::SPREAD.0 != 0 {
            // The body of a function without `..name` cannot hold a value with the spread
            // effect, so this is not reachable; report it without a repair if it is.
            let msg = format!(
                "`{callee}` has the effects of a function parameter; add `..name` to the effects of `{}`",
                self.fn_name
            );
            self.err(Diag::error("EFF001", msg, span));
            return;
        }
        let names = Effects(missing).names().join(", ");
        let last_item = f
            .effects
            .iter()
            .chain(&f.effect_spreads)
            .map(|i| i.span.end)
            .max();
        let edit = match (f.effects_close, last_item) {
            (_, Some(end)) => {
                Edit::def(Span::new(end as usize, end as usize), format!(", {names}"))
            }
            (Some(close), None) => Edit::def(
                Span::new(close.start as usize, close.start as usize),
                format!("{names} "),
            ),
            (None, None) => {
                let at = f.effects_insert as usize;
                Edit::def(Span::new(at, at), format!("\neffects {{ {names} }}"))
            }
        };
        let msg = format!(
            "`{callee}` uses effect `{names}`, which `{}` does not declare",
            self.fn_name
        );
        self.err(Diag::error("EFF001", msg, span).repair(Repair::new(
            "add_effect",
            format!("Add `{names}` to the effects of `{}`", self.fn_name),
            vec![edit],
        )));
    }

    /// Lints `x == true`, `x != false`, and the like.
    fn lint_bool_compare(&mut self, span: Span, op: BinOp, l: ExprId, r: ExprId) {
        let (lit, other) = match (&self.ex(l).kind, &self.ex(r).kind) {
            (_, ExprKind::Bool(b)) => (*b, l),
            (ExprKind::Bool(b), _) => (*b, r),
            _ => return,
        };
        let o = self.ex(other);
        let text = &self.text[o.span.start as usize..o.span.end as usize];
        let keep = lit == (op == BinOp::Eq);
        let simple = matches!(
            o.kind,
            ExprKind::Name(_) | ExprKind::Call { .. } | ExprKind::Field(..) | ExprKind::Bool(_)
        ) || wrapped_in_parens(text);
        let mut replacement = match (keep, simple) {
            (true, _) => text.to_string(),
            (false, true) => format!("!{text}"),
            (false, false) => format!("!({text})"),
        };
        // The comparison's own span includes its parentheses; keep the grouping.
        let whole = &self.text[span.start as usize..span.end as usize];
        if wrapped_in_parens(whole) && !wrapped_in_parens(&replacement) {
            replacement = format!("({replacement})");
        }
        self.lints.push(
            Diag::error(
                "LNT004",
                format!("compare with a Bool literal; write `{replacement}`"),
                span,
            )
            .repair(Repair::new(
                "simplify",
                format!("Write `{replacement}`"),
                vec![Edit::def(span, replacement.clone())],
            )),
        );
    }

    /// The value of an integer literal, `-` before one included, or `None` for any other
    /// expression and a literal outside `I64`.
    fn int_literal(&self, id: ExprId) -> Option<i64> {
        match &self.ex(id).kind {
            ExprKind::Int(v) => i64::try_from(*v).ok(),
            ExprKind::Unary(UnOp::Neg, x) => match &self.ex(*x).kind {
                ExprKind::Int(v) => 0i64.checked_sub_unsigned(*v),
                _ => None,
            },
            _ => None,
        }
    }

    fn is_literal(&self, id: ExprId) -> bool {
        match &self.ex(id).kind {
            ExprKind::Int(_) | ExprKind::Float(_) => true,
            ExprKind::Unary(UnOp::Neg, x) => self.is_literal(*x),
            _ => false,
        }
    }

    /// Checks both operands of a binary operator. A literal takes its type from the other side.
    fn operands(&mut self, l: ExprId, r: ExprId, expected: Option<&Ty>) -> (Ty, Ty) {
        if self.is_literal(l) && !self.is_literal(r) {
            let rt = self.expr(r, expected);
            let lt = self.expr(l, Some(&rt));
            (lt, rt)
        } else {
            let lt = self.expr(l, expected);
            let rt = self.expr(r, Some(&lt));
            (lt, rt)
        }
    }

    fn comparable(&mut self, t: &Ty) -> bool {
        self.no_equality(t).is_none()
    }

    /// What in `t` has no `==`, or `None` when values of `t` compare by structure: every
    /// type but a function, a task, a channel, a listener, a connection, a type
    /// parameter, and a type that holds one of those.
    fn no_equality(&mut self, t: &Ty) -> Option<NoEquality> {
        self.no_equality_within(t, &mut Vec::new())
    }

    /// `seen` holds the named types already looked into, with their type arguments: a
    /// type that holds itself compares as its other parts do.
    fn no_equality_within(&mut self, t: &Ty, seen: &mut Vec<Ty>) -> Option<NoEquality> {
        match t {
            // An error is already reported; do not add a second one.
            Ty::Error | Ty::Unit | Ty::Bool | Ty::Text | Ty::Bytes | Ty::F64 | Ty::Int(_) => None,
            Ty::List(t) | Ty::Option(t) => self.no_equality_within(t, seen),
            Ty::Map(k, v) | Ty::Result(k, v) => self
                .no_equality_within(k, seen)
                .or_else(|| self.no_equality_within(v, seen)),
            Ty::Fn(_) => Some(NoEquality::Function),
            Ty::Task(_) => Some(NoEquality::Handle("a task")),
            Ty::Channel(_) => Some(NoEquality::Handle("a channel")),
            Ty::Listener => Some(NoEquality::Handle("a listener")),
            Ty::Conn => Some(NoEquality::Handle("a connection")),
            Ty::UdpSocket => Some(NoEquality::Handle("a UDP socket")),
            Ty::Param(_) => Some(NoEquality::Param),
            Ty::Named(id, args) => {
                if seen.contains(t) {
                    // A record or a union that holds itself compares as its other parts
                    // do; a nominal type that wraps itself has no value to compare.
                    return match self.r.iface(*id) {
                        Some(Iface::Nominal { .. }) => Some(NoEquality::Endless),
                        _ => None,
                    };
                }
                seen.push(t.clone());
                let parts: Vec<Ty> = match self.r.iface(*id) {
                    Some(Iface::Nominal { inner, .. }) => vec![subst(inner, args)],
                    Some(Iface::Record { fields, .. }) => {
                        fields.iter().map(|(_, f)| subst(f, args)).collect()
                    }
                    Some(Iface::Union { variants, .. }) => variants
                        .iter()
                        .flat_map(|(_, p)| p.iter().map(|f| subst(f, args)))
                        .collect(),
                    // Not a type: reported where it was written.
                    _ => Vec::new(),
                };
                parts.iter().find_map(|p| self.no_equality_within(p, seen))
            }
        }
    }

    /// Whether `t` can be a map key. `seen` holds the nominal types already unwrapped.
    fn is_key(&mut self, t: &Ty, seen: &mut Vec<SymbolId>) -> bool {
        match t {
            Ty::Error | Ty::Bool | Ty::Text | Ty::Bytes | Ty::Int(_) => true,
            Ty::Named(id, _) if !seen.contains(id) => match self.r.iface(*id) {
                Some(Iface::Nominal { inner, .. }) => {
                    seen.push(*id);
                    self.is_key(inner, seen)
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// Reports a type argument that lacks what a bounded prelude function needs.
    fn check_bound(&mut self, bound: Bound, t: &Ty, span: Span) {
        let ok = match bound {
            Bound::Key => self.is_key(t, &mut Vec::new()),
            Bound::Ordered => self.is_ordered(t, &mut Vec::new()),
            Bound::Equal => self.comparable(t),
        };
        if ok {
            return;
        }
        let mut d = match bound {
            Bound::Key => not_a_key(span),
            Bound::Ordered => Diag::error(
                "TYP014",
                format!(
                    "`{}` has no order; this needs `Bool`, `Text`, `Bytes`, a number type, or a nominal type over one of those",
                    self.show(t)
                ),
                span,
            ),
            Bound::Equal => Diag::error(
                "TYP014",
                format!(
                    "values of type `{}` cannot be compared with `==`",
                    self.show(t)
                ),
                span,
            ),
        };
        if matches!(t, Ty::Param(_)) {
            d = d.note(match bound {
                Bound::Key => "a map needs a concrete key type where it is created; a type parameter can be a key in other places",
                _ => "this needs a concrete type; a type parameter does not say what its values support",
            });
        } else if bound == Bound::Equal
            && let Some(why) = self.no_equality(t)
        {
            d = d.note(why.note());
        }
        self.err(d);
    }

    /// Whether values of `t` have an order. `seen` holds the nominal types already
    /// unwrapped.
    fn is_ordered(&mut self, t: &Ty, seen: &mut Vec<SymbolId>) -> bool {
        match t {
            Ty::Error | Ty::Bool | Ty::Text | Ty::Bytes | Ty::Int(_) | Ty::F64 => true,
            Ty::Named(id, _) if !seen.contains(id) => match self.r.iface(*id) {
                Some(Iface::Nominal { inner, .. }) => {
                    seen.push(*id);
                    self.is_ordered(inner, seen)
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// `T` or `module.T` written where a value is expected, for union variants.
    fn type_path(&self, base: ExprId) -> Option<(Option<&'a Ident>, &'a Ident)> {
        match &self.ex(base).kind {
            ExprKind::Name(t) if is_upper(&t.text) && self.local(&t.text).is_none() => {
                Some((None, t))
            }
            ExprKind::Field(inner, t) if is_upper(&t.text) => match &self.ex(*inner).kind {
                ExprKind::Name(m) if !is_upper(&m.text) && self.local(&m.text).is_none() => {
                    Some((Some(m), t))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn expr(&mut self, id: ExprId, expected: Option<&Ty>) -> Ty {
        let mut t = self.expr_inner(id, expected);
        if t.deeper_than(MAX_TYPE_DEPTH) {
            let span = self.ex(id).span;
            self.err(Diag::error(
                "SYN008",
                format!("the type of this value is nested more than {MAX_TYPE_DEPTH} levels deep"),
                span,
            ));
            t = Ty::Error;
        }
        self.ann.tys[id.0 as usize] = t.clone();
        t
    }

    fn resolved(&mut self, at: ExprId, res: Res) {
        if self.in_example && matches!(res, Res::Call(id) | Res::FuncRef(id) if id == self.id) {
            self.example_calls_self = true;
        }
        self.ann.res[at.0 as usize] = res;
    }

    fn expr_inner(&mut self, id: ExprId, expected: Option<&Ty>) -> Ty {
        let e = self.ex(id);
        match &e.kind {
            ExprKind::Int(v) => {
                let kind = match expected {
                    Some(Ty::Int(k)) => *k,
                    _ => IntKind::I64,
                };
                if *v > kind.max() {
                    self.err(Diag::error(
                        "TYP010",
                        format!("literal `{v}` does not fit in `{}`", kind.name()),
                        e.span,
                    ));
                }
                Ty::Int(kind)
            }
            ExprKind::Float(_) => Ty::F64,
            ExprKind::Text(_) => self.text_literal(e.span, &[]),
            ExprKind::Format(parts) => self.text_literal(e.span, parts),
            ExprKind::Byte(_) => Ty::Int(IntKind::U8),
            ExprKind::Bytes(_) => Ty::Bytes,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Unit => Ty::Unit,
            ExprKind::Name(n) => self.name_expr(id, n, expected),
            ExprKind::Field(base, name) => {
                if let Some((module, tname)) = self.type_path(*base) {
                    let path = VariantPath {
                        module,
                        tname,
                        vname: name,
                    };
                    return self.variant(id, e.span, path, None, expected);
                }
                if let ExprKind::Name(m) = &self.ex(*base).kind
                    && self.local(&m.text).is_none()
                    && !is_upper(&m.text)
                {
                    // `module.item` used as a value.
                    return match self.r.lookup(Some(m), name) {
                        Found::Sym(sym) => self.function_value(id, sym, name),
                        _ => Ty::Error,
                    };
                }
                let prev = self.borrowing_field;
                self.borrowing_field = true;
                let bt = self.expr(*base, None);
                self.borrowing_field = prev;
                let ft = self.field_of(id, &bt, name);
                if !self.in_contract && self.is_linear_ty(&ft) && self.is_linear_ty(&bt) {
                    self.err(
                        Diag::error(
                            "SYS005",
                            format!(
                                "cannot project linear field `{}` from a linear value without consuming it",
                                name.text
                            ),
                            name.span,
                        )
                        .note("reading a field borrows the record; only non-linear fields can be read by field access"),
                    );
                }
                ft
            }
            ExprKind::Call {
                callee,
                targs,
                args,
                inout_args,
            } => self.call(id, e.span, *callee, targs, args, inout_args, expected),
            ExprKind::Record { ty, base, fields } => self.record(id, e.span, ty, *base, fields),
            ExprKind::If(c, a, b) => self.if_value(*c, *a, *b, e.span, expected),
            ExprKind::Lambda(l) => self.lambda(id, l),
            ExprKind::Match(scrut, arms) => self.match_expr(*scrut, arms, e.span, expected),
            ExprKind::Block(b, value) => self.value_block(id, b, *value, expected),
            ExprKind::Try(inner) => self.try_expr(*inner, e.span),
            ExprKind::Spawn(call) => self.spawn(*call, expected),
            ExprKind::Select(s) => self.select_expr(s, e.span, expected),
            ExprKind::Unary(UnOp::Neg, x) => {
                if let ExprKind::Int(v) = self.ex(*x).kind {
                    let kind = match expected {
                        Some(Ty::Int(k)) => *k,
                        _ => IntKind::I64,
                    };
                    if !kind.signed() {
                        let msg = format!("`{}` cannot hold a negative value", kind.name());
                        self.err(Diag::error("TYP010", msg, e.span));
                    } else if v > kind.max() + 1 {
                        let msg = format!("literal `-{v}` does not fit in `{}`", kind.name());
                        self.err(Diag::error("TYP010", msg, e.span));
                    }
                    return Ty::Int(kind);
                }
                let t = self.expr(*x, expected);
                match &t {
                    Ty::Error | Ty::F64 => t,
                    Ty::Int(k) if k.signed() => t,
                    _ => {
                        let msg = format!("`-` does not apply to `{}`", self.show(&t));
                        self.err(Diag::error("TYP008", msg, e.span));
                        Ty::Error
                    }
                }
            }
            ExprKind::Unary(UnOp::Not, x) => {
                self.expect_expr(*x, &Ty::Bool);
                Ty::Bool
            }
            ExprKind::Unary(UnOp::BitNot, x) => {
                let t = self.expr(*x, expected.filter(|t| matches!(t, Ty::Int(_))));
                match &t {
                    Ty::Error | Ty::Int(_) => t,
                    _ => {
                        let msg = format!("`~` needs an integer; found `{}`", self.show(&t));
                        self.err(Diag::error("TYP008", msg, e.span));
                        Ty::Error
                    }
                }
            }
            ExprKind::Binary(op, l, r) => self.binary(e.span, *op, *l, *r, expected),
            ExprKind::List(items) => self.list_lit(e.span, items, expected),
            ExprKind::Index(base, index) => {
                let bt = self.expr(*base, None);
                self.expect_expr(*index, &Ty::Int(IntKind::I64));
                match bt {
                    Ty::List(t) => *t,
                    Ty::Bytes => Ty::Int(IntKind::U8),
                    Ty::Error => Ty::Error,
                    other => {
                        let msg = format!(
                            "`[...]` reads an element of a `List` or a byte of `Bytes`; this is a `{}`",
                            self.show(&other)
                        );
                        self.err(Diag::error("TYP008", msg, self.ex(*base).span));
                        Ty::Error
                    }
                }
            }
        }
    }

    // Keep interpolation's temporaries off the recursive path for long
    // chains of binary expressions, especially in unoptimized builds.
    fn text_literal(&mut self, span: Span, parts: &[FormatPart]) -> Ty {
        if self.r.scope.profile == Profile::System {
            self.err(
                Diag::error(
                    "SYS001",
                    "`Text` literals are not allowed in `profile system`",
                    span,
                )
                .note("use `Bytes` (`b\"...\"`) or integer types in `profile system`"),
            );
        }
        for part in parts {
            let FormatPart::Expr(sub) = part else {
                continue;
            };
            let ty = self.expr(*sub, None);
            let mut require = |slot: &mut Option<SymbolId>, name: &str| {
                if slot.is_none()
                    && let Some(module) = self.env.prelude
                    && let Some(sym) = self.env.modules.lookup(module, name)
                {
                    self.r.deps.syms.push(sym);
                    *slot = Some(sym);
                }
            };
            let syms = &mut self.ann.format_syms;
            match ty {
                Ty::Text | Ty::Bool | Ty::Error => {}
                Ty::Int(kind @ (IntKind::U8 | IntKind::I32 | IntKind::U32 | IntKind::I64)) => {
                    match kind {
                        IntKind::U8 => require(&mut syms.int_of_u8, "int_of_u8"),
                        IntKind::I32 => require(&mut syms.int_of_i32, "int_of_i32"),
                        IntKind::U32 => require(&mut syms.int_of_u32, "int_of_u32"),
                        _ => {}
                    }
                    require(&mut syms.text_of_int, "text_of_int");
                }
                Ty::F64 => require(&mut syms.text_of_f64, "text_of_f64"),
                other => {
                    let msg = format!(
                        "cannot format `{}` in `f\"...\"`; only `Text`, `Bool`, `F64`, and `I64`/`I32`/`U8`/`U32` can be formatted directly",
                        self.show(&other)
                    );
                    self.err(Diag::error("TYP008", msg, self.ex(*sub).span));
                }
            }
        }
        Ty::Text
    }

    fn list_lit(&mut self, span: Span, items: &'a [ExprId], expected: Option<&Ty>) -> Ty {
        if self.r.scope.profile == Profile::System {
            self.err(
                Diag::error(
                    "SYS001",
                    "`List` literals are not allowed in `profile system`",
                    span,
                )
                .note("`profile system` forbids GC-managed collections"),
            );
        }
        let elem = match (expected, items.first()) {
            (Some(Ty::List(t)), _) => (**t).clone(),
            (_, Some(&first)) => self.expr(first, None),
            (_, None) => {
                self.err(Diag::error(
                    "TYP007",
                    "cannot tell the element type of `[]` here; give the variable a type, for example `const items: List<I64> = []`",
                    span,
                ));
                return Ty::Error;
            }
        };
        let rest = if matches!(expected, Some(Ty::List(_))) {
            items
        } else {
            &items[1..]
        };
        for &item in rest {
            self.expect_expr(item, &elem);
        }
        Ty::List(Box::new(elem))
    }

    /// Reads a local: marks it used and, inside a function value, records it as a
    /// capture. `None` when no local has this name.
    fn read_local(&mut self, n: &Ident) -> Option<Ty> {
        let i = self.locals.find(&n.text)?;
        self.locals[i].used = true;
        let ty = self.locals[i].ty.clone();
        if self.locals[i].linear && !self.in_contract {
            if let Some(prev) = self.locals[i].consumed {
                let _ = prev;
                self.err(
                    Diag::error(
                        "SYS005",
                        format!("linear value `{}` was already consumed", n.text),
                        n.span,
                    )
                    .note("a linear value can be moved or consumed only once"),
                );
            } else if !self.borrowing_field {
                self.locals[i].consumed = Some(n.span);
            }
        }
        if self.lambdas.last().is_some_and(|f| f.base > i) {
            if self.locals[i].linear {
                self.err(
                    Diag::error(
                        "SYS005",
                        format!("a function value cannot capture linear value `{}`", n.text),
                        n.span,
                    )
                    .note("closures may be called zero or many times, so they cannot capture linear values"),
                );
                return Some(ty);
            }
            if self.locals[i].mutable {
                // Reported when the outermost function value that reads it ends, with
                // a repair that copies the variable to a constant before it.
                let outer = self
                    .lambdas
                    .iter_mut()
                    .find(|f| f.base > i)
                    .expect("checked above");
                outer.var_reads.push((n.text.clone(), n.span));
                return Some(ty);
            }
            for f in self.lambdas.iter_mut().filter(|f| f.base > i) {
                if !f.captures.iter().any(|c| **c == *n.text) {
                    f.captures.push(n.text.clone());
                }
            }
        }
        Some(ty)
    }

    fn name_expr(&mut self, at: ExprId, n: &'a Ident, expected: Option<&Ty>) -> Ty {
        if let Some(t) = self.read_local(n) {
            return t;
        }
        match &*n.text {
            "None" => {
                return match expected {
                    Some(Ty::Option(t)) => {
                        self.resolved(at, Res::Variant(1));
                        Ty::Option(t.clone())
                    }
                    _ => {
                        let msg = "cannot tell the type of `None` here; give the variable a type, for example `const x: Option<I64> = None`";
                        self.err(Diag::error("TYP007", msg, n.span));
                        Ty::Error
                    }
                };
            }
            "Some" | "Ok" | "Err" => {
                self.err(Diag::error(
                    "TYP004",
                    format!("`{0}` needs a value: `{0}(x)`", n.text),
                    n.span,
                ));
                return Ty::Error;
            }
            _ => {}
        }
        match self.r.lookup(None, n) {
            Found::Sym(id) => self.function_value(at, id, n),
            Found::Missing => {
                self.unknown_name(n);
                Ty::Error
            }
            Found::ModuleError => Ty::Error,
        }
    }

    /// Apply at most one replacement in the current definition.
    fn handled_symbol(&self, id: SymbolId) -> SymbolId {
        self.handlers
            .iter()
            .find(|(op, _)| *op == id)
            .map_or(id, |&(_, target)| target)
    }

    /// A named function used as a value, or an error for a type or a generic function.
    fn function_value(&mut self, at: ExprId, id: SymbolId, n: &Ident) -> Ty {
        let id = self.handled_symbol(id);
        if self.r.scope.profile == Profile::System {
            self.err(
                Diag::error(
                    "SYS001",
                    "function values are not allowed in `profile system`",
                    n.span,
                )
                .note("`profile system` supports direct calls only; call the function directly instead"),
            );
        }
        match self.r.iface(id) {
            Some(Iface::Function(sig)) if !sig.inout.is_empty() => {
                let msg = format!(
                    "`{}` has `inout` parameters and cannot be used as a function value",
                    n.text
                );
                self.err(
                    Diag::error("SYS006", msg, n.span)
                        .note("`inout` parameters are second-class references and can only be called directly"),
                );
                Ty::Error
            }
            Some(Iface::Function(sig)) if !sig.spread.is_empty() => {
                let msg = format!(
                    "`{}` has the effects of its argument, so it is not one function value; wrap a call in a function value",
                    n.text
                );
                self.err(Diag::error("TYP004", msg, n.span));
                Ty::Error
            }
            Some(Iface::Function(sig)) if sig.tparams.is_empty() => {
                self.resolved(at, Res::FuncRef(id));
                Ty::Fn(Box::new(FnTy {
                    params: sig.params.iter().map(|(_, t)| t.clone()).collect(),
                    ret: sig.ret.clone(),
                    effects: sig.effects,
                }))
            }
            Some(Iface::Function(_)) => {
                let msg = format!(
                    "`{0}` is generic, so it is not one function value; wrap a call in one, for example `fn(x: I64) -> I64 {{ return {0}<I64>(x) }}`",
                    n.text
                );
                self.err(Diag::error("TYP004", msg, n.span));
                Ty::Error
            }
            Some(Iface::Law(_)) => {
                self.law_used(n);
                Ty::Error
            }
            Some(_) => {
                self.err(Diag::error(
                    "TYP004",
                    format!("`{}` is a type, not a value", n.text),
                    n.span,
                ));
                Ty::Error
            }
            None => Ty::Error,
        }
    }

    /// Checks a function value: its parameters, its body against its own return type
    /// and effects, and the enclosing constants it reads.
    fn lambda(&mut self, at: ExprId, l: &'a Lambda) -> Ty {
        if self.r.scope.profile == Profile::System {
            self.err(
                Diag::error(
                    "SYS001",
                    "function values (`fn(...) { ... }`) are not allowed in `profile system`",
                    self.ex(at).span,
                )
                .note("`profile system` forbids closures; define a top-level function instead"),
            );
        }
        let tparams = self.tparams();
        let params: Vec<Ty> = l
            .params
            .iter()
            .map(|(_, t)| self.r.resolve_type(t, tparams))
            .collect();
        let ret = self.r.resolve_type(&l.ret, tparams);
        let effects = self.r.resolve_effects(&l.effects, false);
        let base = self.locals.len();
        for ((n, _), t) in l.params.iter().zip(&params) {
            self.bind(n, t.clone(), false, None, None);
            // Like a function's parameters, these are not linted when unused.
            if &*n.text != "_"
                && let Some(local) = self.locals.last_mut()
            {
                local.decl = None;
            }
        }
        self.lambdas.push(LambdaFrame {
            base,
            ret: ret.clone(),
            effects,
            captures: Vec::new(),
            reported_effects: 0,
            var_reads: Vec::new(),
            // A copy before a `while` would not see the changes the loop makes, so a
            // function value in its condition gets no repair.
            stmt_start: self
                .stmt_starts
                .last()
                .copied()
                .filter(|_| self.loop_conds == 0),
        });
        let loop_conds = std::mem::replace(&mut self.loop_conds, 0);
        let loops = std::mem::replace(&mut self.loops, 0);
        let outside = std::mem::replace(&mut self.loops_outside, false);
        let contract = std::mem::replace(&mut self.in_contract, false);
        let exit = self.block(&l.body);
        self.loops = loops;
        self.loops_outside = outside;
        self.loop_conds = loop_conds;
        self.in_contract = contract;
        if exit != Exit::Returns && ret != Ty::Unit && ret != Ty::Error {
            let end = l.body.span.end as usize;
            let msg = format!(
                "this function value can reach its end without returning a `{}`",
                self.show(&ret)
            );
            self.err(Diag::error("RET001", msg, Span::new(end - 1, end)));
        }
        self.drop_locals(base);
        let frame = self.lambdas.pop().expect("pushed above");
        self.report_var_reads(&frame);
        self.ann.captures.insert(at.0, frame.captures);
        Ty::Fn(Box::new(FnTy {
            params,
            ret,
            effects,
        }))
    }

    /// Reports the `var`s a function value reads, one `CLO001` per variable. The repair
    /// copies the variable to `NAME_now` on a line before the statement that creates
    /// the value, and reads the copy instead.
    fn report_var_reads(&mut self, frame: &LambdaFrame) {
        let Some((_, first)) = frame.var_reads.first() else {
            return;
        };
        let mut names: Vec<&str> = Vec::new();
        for (n, _) in &frame.var_reads {
            if !names.contains(&&**n) {
                names.push(n);
            }
        }
        let listed: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
        let msg = if names.len() == 1 {
            format!(
                "a function value cannot read {}, a `var`; copy it to a `const` first",
                listed[0]
            )
        } else {
            format!(
                "a function value cannot read {}, which are `var`s; copy them to constants first",
                listed.join(", ")
            )
        };
        let mut d = Diag::error("CLO001", msg, *first).note(
            "a function value copies what it reads when it is created, so it reads only constants",
        );
        // One repair for every variable, so the edits of one function value never
        // overlap each other.
        if let Some(start) = frame.stmt_start
            && let Some((line_start, indent)) = self.line_of(start)
        {
            let mut lines = String::new();
            let mut edits = Vec::new();
            let mut copies = Vec::new();
            for name in &names {
                let copy = self.fresh_name(&format!("{name}_now"));
                lines.push_str(&format!("{indent}const {copy} = {name}\n"));
                edits.extend(
                    frame
                        .var_reads
                        .iter()
                        .filter(|(n, _)| **n == **name)
                        .map(|(_, s)| Edit::def(*s, copy.clone())),
                );
                copies.push(format!("`{name}` to `const {copy}`"));
            }
            edits.insert(0, Edit::def(Span::new(line_start, line_start), lines));
            d = d.repair(Repair::new(
                "copy_to_const",
                format!("Copy {} before the function value", copies.join(", ")),
                edits,
            ));
        }
        self.err(d);
    }

    /// `base`, or `base2`, `base3`, ...: the first that no word in this definition
    /// uses and no other repair of this body introduces.
    fn fresh_name(&mut self, base: &str) -> String {
        let (toks, _) = crate::lexer::lex(self.text);
        let used: std::collections::HashSet<&str> = toks
            .iter()
            .filter(|t| t.tok == crate::lexer::Tok::Ident)
            .map(|t| &self.text[t.span.start as usize..t.span.end as usize])
            .collect();
        let mut n = 1;
        loop {
            let name = if n == 1 {
                base.to_string()
            } else {
                format!("{base}{n}")
            };
            if !used.contains(name.as_str()) && !self.repair_names.contains(&name) {
                self.repair_names.push(name.clone());
                return name;
            }
            n += 1;
        }
    }

    /// The start of the line holding `at` and its indentation, when only indentation
    /// comes before `at` on that line, so a new line can go above it.
    fn line_of(&self, at: u32) -> Option<(usize, &'a str)> {
        let text = self.text;
        let at = (at as usize).min(text.len());
        let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
        let before = &text[line_start..at];
        before.trim().is_empty().then_some((line_start, before))
    }

    /// The type parameters in scope. An example has none: it calls the function with
    /// concrete type arguments.
    fn tparams(&self) -> &'a [Box<str>] {
        if self.in_example {
            &[]
        } else {
            &self.sig.tparams
        }
    }

    /// The return type of the function or function value whose body is being checked.
    fn current_ret(&self) -> Ty {
        self.lambdas
            .last()
            .map_or_else(|| self.sig.ret.clone(), |f| f.ret.clone())
    }

    /// `x?`: the value inside `Ok` or `Some`. An `Err` or `None` returns from the
    /// function, which must return the same kind of value.
    fn try_expr(&mut self, inner: ExprId, span: Span) -> Ty {
        let t = self.expr(inner, None);
        if self.in_contract {
            let msg = if self.in_example {
                "`?` cannot be used in an example"
            } else {
                "`?` cannot be used in `requires` or `ensures`; it would return from the function"
            };
            self.err(Diag::error("TYP015", msg, span));
            return Ty::Error;
        }
        let ret = self.current_ret();
        let what = if self.lambdas.is_empty() {
            format!("`{}`", self.fn_name)
        } else {
            "this function value".to_string()
        };
        match (t, &ret) {
            (Ty::Error, _) | (_, Ty::Error) => Ty::Error,
            (Ty::Result(ok, err), Ty::Result(_, ret_err)) => {
                if !compatible(ret_err, &err) {
                    let msg = format!(
                        "`?` would return `Err` of type `{}` from {what}, which returns errors of type `{}`",
                        self.show(&err),
                        self.show(ret_err)
                    );
                    self.err(Diag::error("TYP015", msg, span));
                }
                let base = self.lambdas.last().map_or(0, |f| f.base);
                self.check_unconsumed_from(base, span, "before early return with `?`");
                *ok
            }
            (Ty::Option(x), Ty::Option(_)) => {
                let base = self.lambdas.last().map_or(0, |f| f.base);
                self.check_unconsumed_from(base, span, "before early return with `?`");
                *x
            }
            (Ty::Result(..), _) => {
                let msg = format!(
                    "`?` on a `Result` needs {what} to return a `Result`, but it returns `{}`",
                    self.show(&ret)
                );
                self.err(
                    Diag::error("TYP015", msg, span).note("use `match` to handle the error here"),
                );
                Ty::Error
            }
            (Ty::Option(_), _) => {
                let msg = format!(
                    "`?` on an `Option` needs {what} to return an `Option`, but it returns `{}`",
                    self.show(&ret)
                );
                self.err(
                    Diag::error("TYP015", msg, span).note("use `match` to handle `None` here"),
                );
                Ty::Error
            }
            (other, _) => {
                let msg = format!(
                    "`?` applies to a `Result` or an `Option`, not `{}`",
                    self.show(&other)
                );
                self.err(Diag::error("TYP015", msg, span));
                Ty::Error
            }
        }
    }

    fn field_of(&mut self, at: ExprId, bt: &Ty, name: &Ident) -> Ty {
        let shown = self.show(bt);
        match bt {
            Ty::Error => Ty::Error,
            Ty::Named(id, args) => match self.r.iface(*id) {
                Some(Iface::Record { fields, .. }) => {
                    match fields.iter().position(|(n, _)| **n == *name.text) {
                        Some(i) => {
                            self.resolved(at, Res::Field(i as u16));
                            subst(&fields[i].1, args)
                        }
                        None => {
                            let msg = format!("record `{shown}` has no field `{}`", name.text);
                            let mut d = Diag::error("TYP005", msg, name.span);
                            if let Some(s) = suggest(&name.text, fields.iter().map(|(n, _)| &**n)) {
                                d = d.repair(replace_repair(name.span, s));
                            }
                            self.err(d);
                            Ty::Error
                        }
                    }
                }
                Some(Iface::Nominal { inner, .. }) => {
                    if self
                        .r
                        .header(*id)
                        .is_some_and(|h| Some(h.module) == self.env.prelude && &*h.name == "Array")
                        && Some(self.r.scope.module) != self.env.prelude
                    {
                        let msg = format!(
                            "`{shown}` is opaque; use `array_shape`, `array_to_list`, `array_at1`, or another `array_*` function"
                        );
                        self.err(Diag::error("TYP005", msg, name.span));
                        Ty::Error
                    } else if &*name.text == "value" {
                        self.resolved(at, Res::NominalValue);
                        inner.clone()
                    } else {
                        let msg = format!("`{shown}` is a nominal type; its only field is `value`");
                        self.err(
                            Diag::error("TYP005", msg, name.span)
                                .repair(replace_repair(name.span, "value")),
                        );
                        Ty::Error
                    }
                }
                Some(Iface::Union { .. }) => {
                    let msg =
                        format!("`{shown}` is a union and has no fields; read it with `match`");
                    self.err(Diag::error("TYP005", msg, name.span));
                    Ty::Error
                }
                _ => Ty::Error,
            },
            Ty::Option(_) => {
                self.err(Diag::error(
                    "TYP005",
                    format!(
                        "`{shown}` has no fields or methods; unwrap it with `match` (`Some(v)` / `None`) or `?`"
                    ),
                    name.span,
                ));
                Ty::Error
            }
            Ty::Result(_, _) => {
                self.err(Diag::error(
                    "TYP005",
                    format!(
                        "`{shown}` has no fields or methods; unwrap it with `match` (`Ok(v)` / `Err(e)`) or `?`"
                    ),
                    name.span,
                ));
                Ty::Error
            }
            _ => {
                self.err(Diag::error(
                    "TYP005",
                    format!("`{shown}` has no fields"),
                    name.span,
                ));
                Ty::Error
            }
        }
    }

    /// Reports a change of a local that an earlier argument of the same call passed as
    /// `inout`: the call would write its own value over the change.
    fn reject_lent_change(&mut self, index: usize, name: &Ident) {
        if !self.lent.contains(&index) {
            return;
        }
        self.err(
            Diag::error(
                "SYS006",
                format!(
                    "`{}` cannot change here, because an earlier argument of the same call passes it as `inout`",
                    name.text
                ),
                name.span,
            )
            .note("put the value of this argument in a `const` before the call"),
        );
    }

    fn reject_inout_args(&mut self, inout_args: &[u16], args: &[ExprId], what: &str) {
        for &i in inout_args {
            let span = args
                .get(i as usize)
                .map_or(Span::new(0, 0), |a| self.ex(*a).span);
            self.err(
                Diag::error(
                    "SYS006",
                    format!("`inout` argument is not allowed when calling {what}"),
                    span,
                )
                .note(
                    "`inout` can only be used on direct calls to functions with `inout` parameters",
                ),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        at: ExprId,
        span: Span,
        callee: ExprId,
        targs: &'a [TypeExpr],
        args: &'a [ExprId],
        inout_args: &'a [u16],
        expected: Option<&Ty>,
    ) -> Ty {
        match &self.ex(callee).kind {
            ExprKind::Name(n) => {
                if let Some(t) = self.read_local(n) {
                    self.reject_inout_args(inout_args, args, "a function value");
                    return self.call_value(at, span, n, t, targs, args);
                }
                match &*n.text {
                    "Some" | "Ok" | "Err" => {
                        self.reject_inout_args(inout_args, args, &format!("`{}`", n.text));
                        self.no_type_args(targs, &n.text);
                        return self.builtin_ctor(at, span, n, args, expected);
                    }
                    _ => {}
                }
                match self.r.lookup(None, n) {
                    Found::Sym(id) => {
                        self.call_symbol(at, id, n, span, targs, args, inout_args, expected)
                    }
                    Found::Missing => {
                        self.unknown_name(n);
                        self.args_unknown(args);
                        Ty::Error
                    }
                    Found::ModuleError => {
                        self.args_unknown(args);
                        Ty::Error
                    }
                }
            }
            ExprKind::Field(base, name) => {
                if let Some((module, tname)) = self.type_path(*base) {
                    self.reject_inout_args(inout_args, args, "a union variant constructor");
                    self.no_type_args(targs, &format!("{}.{}", tname.text, name.text));
                    let path = VariantPath {
                        module,
                        tname,
                        vname: name,
                    };
                    return self.variant(at, span, path, Some(args), expected);
                }
                if let ExprKind::Name(m) = &self.ex(*base).kind
                    && self.local(&m.text).is_none()
                    && !is_upper(&m.text)
                {
                    return match self.r.lookup(Some(m), name) {
                        Found::Sym(id) => {
                            self.call_symbol(at, id, name, span, targs, args, inout_args, expected)
                        }
                        _ => {
                            self.args_unknown(args);
                            Ty::Error
                        }
                    };
                }
                // A field that holds a function value: `handler.on_line(text)`.
                let t = self.expr(callee, None);
                match t {
                    Ty::Fn(_) | Ty::Error => {
                        self.reject_inout_args(inout_args, args, "a function value");
                        self.call_value(at, span, name, t, targs, args)
                    }
                    _ => {
                        let msg = format!(
                            "field `{}` is a `{}`, not a function; Rift has no methods, so write `f(x)`, not `x.f()`",
                            name.text,
                            self.show(&t)
                        );
                        self.err(Diag::error("TYP004", msg, span));
                        self.args_unknown(args);
                        Ty::Error
                    }
                }
            }
            _ => {
                self.err(Diag::error("TYP004", "only functions can be called", span));
                self.args_unknown(args);
                Ty::Error
            }
        }
    }

    /// A call of the function value in local `n`, of type `t`.
    fn call_value(
        &mut self,
        at: ExprId,
        span: Span,
        n: &Ident,
        t: Ty,
        targs: &'a [TypeExpr],
        args: &'a [ExprId],
    ) -> Ty {
        let f = match t {
            Ty::Fn(f) => f,
            Ty::Error => {
                self.args_unknown(args);
                return Ty::Error;
            }
            other => {
                let msg = format!("`{}` is a `{}`, not a function", n.text, self.show(&other));
                self.err(Diag::error("TYP004", msg, n.span));
                self.args_unknown(args);
                return Ty::Error;
            }
        };
        self.no_type_args(targs, &n.text);
        self.resolved(at, Res::CallValue);
        if args.len() != f.params.len() {
            let msg = format!(
                "`{}` takes {} argument(s), but {} were given",
                n.text,
                f.params.len(),
                args.len()
            );
            self.err(Diag::error("TYP002", msg, span));
            self.args_unknown(args);
        } else {
            for (a, p) in args.iter().zip(&f.params) {
                self.expect_expr(*a, p);
            }
        }
        self.require_effects(f.effects, &n.text, span);
        f.ret
    }

    #[allow(clippy::too_many_arguments)]
    fn call_symbol(
        &mut self,
        at: ExprId,
        id: SymbolId,
        name: &Ident,
        span: Span,
        targs: &'a [TypeExpr],
        args: &'a [ExprId],
        inout_args: &'a [u16],
        expected: Option<&Ty>,
    ) -> Ty {
        let id = self.handled_symbol(id);
        match self.r.iface(id) {
            Some(Iface::Function(sig)) => {
                self.resolved(at, Res::Call(id));
                let mut need = sig.effects;
                let inferring = targs.is_empty() && !sig.tparams.is_empty();
                if !inferring && targs.len() != sig.tparams.len() {
                    let msg = format!(
                        "`{}` takes {} type argument(s), but {} were given",
                        name.text,
                        sig.tparams.len(),
                        targs.len()
                    );
                    self.err(Diag::error("TYP003", msg, span));
                    self.args_unknown(args);
                    return Ty::Error;
                }
                let mut inferred: Vec<Option<Ty>> = if inferring {
                    let mut slots = vec![None; sig.tparams.len()];
                    if let Some(exp) = expected {
                        let _ = unify_type_arg_expected(&sig.ret, exp, &mut slots);
                    }
                    slots
                } else {
                    targs
                        .iter()
                        .map(|t| {
                            let ty = self.r.resolve_type(t, self.tparams());
                            self.r.check_system_ty(&ty, t.span);
                            Some(ty)
                        })
                        .collect()
                };
                let header = self.r.header(id);
                let prelude = header.filter(|h| Some(h.module) == self.env.prelude);
                if self.r.scope.profile == Profile::System {
                    if let Some(h) = prelude {
                        if !is_system_prelude_builtin(&h.name) {
                            self.err(
                                Diag::error(
                                    "SYS002",
                                    format!(
                                        "prelude function `{}` is not available in `profile system`",
                                        h.name
                                    ),
                                    span,
                                )
                                .note("`profile system` only allows zero-allocation numeric, `Bytes` read/slice, and `c_*` FFI prelude functions"),
                            );
                        }
                    } else if let Some(h) = header
                        && h.profile != Profile::System
                    {
                        self.err(
                            Diag::error(
                                "SYS002",
                                format!(
                                    "`profile system` function cannot call `app` function `{}`",
                                    name.text
                                ),
                                span,
                            )
                            .note("the call boundary is one-way: `app` modules may call `profile system` functions, not the reverse"),
                        );
                    }
                }
                if prelude.is_some_and(|h| &*h.name == "channel")
                    && let [capacity] = args
                    && let Some(n) = self.int_literal(*capacity)
                    && n < 0
                {
                    let msg = format!("a channel needs a capacity of at least 0, not {n}");
                    let d = Diag::error("CHN002", msg, self.ex(*capacity).span)
                        .note("a channel holds up to its capacity of values (0 makes an unbuffered rendezvous channel); `send` waits while it is full");
                    self.err(d);
                }
                let mut arg_results: Vec<Option<(Ty, bool)>> = vec![None; args.len()];
                if args.len() != sig.params.len() {
                    let params: Vec<String> = sig
                        .params
                        .iter()
                        .map(|(n, t)| {
                            let shown = subst_if_resolved(t, &inferred)
                                .map(|resolved| self.show(&resolved))
                                .unwrap_or_else(|| self.show(t));
                            format!("{n}: {shown}")
                        })
                        .collect();
                    let msg = format!(
                        "`{}` takes {} argument(s), but {} were given",
                        name.text,
                        sig.params.len(),
                        args.len()
                    );
                    self.err(Diag::error("TYP002", msg, span).note(format!(
                        "signature: {}({})",
                        name.text,
                        params.join(", ")
                    )));
                    self.args_unknown(args);
                } else {
                    if inferring {
                        // Pure read-only pre-pass: infer type parameters from non-contextual
                        // arguments first, then numeric literal defaults (only for parameters
                        // not referenced by an unpeeked non-literal argument), before checking
                        // every argument in strict left-to-right runtime evaluation order.
                        let mut blocked = vec![false; sig.tparams.len()];
                        for (&a, (_, pt)) in args.iter().zip(&sig.params) {
                            if !self.peek_unify_arg(pt, a, false, 8, &mut inferred)
                                && !self.is_contextual_expr(a)
                            {
                                mark_ty_params(pt, &mut blocked);
                            }
                        }
                        if !inferred.iter().all(Option::is_some) {
                            let mut lit_slots = inferred.clone();
                            for (&a, (_, pt)) in args.iter().zip(&sig.params) {
                                self.peek_unify_arg(pt, a, true, 8, &mut lit_slots);
                            }
                            for (i, slot) in lit_slots.into_iter().enumerate() {
                                if inferred[i].is_none() && !blocked[i] {
                                    inferred[i] = slot;
                                }
                            }
                        }
                    }
                    let lent_before = self.lent.len();
                    let mut inout_linear: Vec<(usize, Span)> = Vec::new();
                    let lambda_base = self.lambdas.last().map_or(0, |f| f.base);
                    for (i, (a, (pname, pt))) in args.iter().zip(&sig.params).enumerate() {
                        let maybe_exp = subst_if_resolved(pt, &inferred);
                        let is_inout_param = sig.inout.contains(&(i as u16));
                        let is_inout_arg = inout_args.contains(&(i as u16));
                        let aspan = self.ex(*a).span;
                        if is_inout_param && !is_inout_arg {
                            self.err(
                                Diag::error(
                                    "SYS006",
                                    format!(
                                        "parameter `{pname}` of `{}` is `inout`; pass it with `inout`",
                                        name.text
                                    ),
                                    aspan,
                                )
                                .note("write `inout <var>` at the call site"),
                            );
                        } else if !is_inout_param && is_inout_arg {
                            self.err(Diag::error(
                                "SYS006",
                                format!(
                                    "parameter `{pname}` of `{}` is not `inout`; remove `inout`",
                                    name.text
                                ),
                                aspan,
                            ));
                        }
                        let (found, checked) = if is_inout_param {
                            if self.in_contract {
                                self.err(Diag::error(
                                    "SYS006",
                                    format!(
                                        "cannot call `{}` with `inout` parameters in a contract or example",
                                        name.text
                                    ),
                                    aspan,
                                ));
                                if let Some(exp) = &maybe_exp {
                                    let found = self.expr(*a, Some(exp));
                                    self.expect_ty(exp, &found, aspan);
                                    (found, true)
                                } else {
                                    let found = self.expr(*a, None);
                                    let _ = unify_type_arg(pt, &found, &mut inferred);
                                    (found, false)
                                }
                            } else if let ExprKind::Name(an) = &self.ex(*a).kind {
                                if let Some(idx) = self.locals.find(&an.text) {
                                    if idx < lambda_base {
                                        self.err(Diag::error(
                                            "SYS006",
                                            format!(
                                                "cannot pass outer variable `{}` as `inout` from inside a function value",
                                                an.text
                                            ),
                                            an.span,
                                        ));
                                    }
                                    if !self.locals[idx].mutable {
                                        self.err(
                                            Diag::error(
                                                "SYS006",
                                                format!(
                                                    "`inout` argument `{}` must be a mutable `var` or `inout` parameter",
                                                    an.text
                                                ),
                                                an.span,
                                            )
                                            .note("declare it with `var` to pass it as `inout`"),
                                        );
                                    }
                                    if self.lent[lent_before..].contains(&idx) {
                                        self.err(
                                            Diag::error(
                                                "SYS006",
                                                format!(
                                                    "`{}` cannot be passed as `inout` more than once in the same call",
                                                    an.text
                                                ),
                                                an.span,
                                            )
                                            .note("`inout` references must be exclusive (no aliasing)"),
                                        );
                                    } else {
                                        self.reject_lent_change(idx, an);
                                        self.lent.push(idx);
                                    }
                                    if self.locals[idx].linear
                                        && self.locals[idx].consumed.is_some()
                                    {
                                        self.err(Diag::error(
                                            "SYS005",
                                            format!(
                                                "linear value `{}` was already consumed and cannot be passed as `inout`",
                                                an.text
                                            ),
                                            an.span,
                                        ));
                                    }
                                    self.locals[idx].used = true;
                                    self.locals[idx].assigned = true;
                                    let found = self.locals[idx].ty.clone();
                                    self.ann.tys[a.0 as usize] = found.clone();
                                    if self.locals[idx].linear {
                                        inout_linear.push((idx, an.span));
                                    }
                                    if let Some(exp) = &maybe_exp {
                                        self.expect_ty(exp, &found, an.span);
                                        (found, true)
                                    } else {
                                        let _ = unify_type_arg(pt, &found, &mut inferred);
                                        (found, false)
                                    }
                                } else {
                                    self.err(Diag::error(
                                        "SYS006",
                                        format!(
                                            "`inout` argument `{}` must be a mutable local variable",
                                            an.text
                                        ),
                                        an.span,
                                    ));
                                    if let Some(exp) = &maybe_exp {
                                        let found = self.expr(*a, Some(exp));
                                        self.expect_ty(exp, &found, aspan);
                                        (found, true)
                                    } else {
                                        let found = self.expr(*a, None);
                                        let _ = unify_type_arg(pt, &found, &mut inferred);
                                        (found, false)
                                    }
                                }
                            } else {
                                self.err(Diag::error(
                                    "SYS006",
                                    "`inout` argument must be a mutable local variable",
                                    aspan,
                                ));
                                if let Some(exp) = &maybe_exp {
                                    let found = self.expr(*a, Some(exp));
                                    self.expect_ty(exp, &found, aspan);
                                    (found, true)
                                } else {
                                    let found = self.expr(*a, None);
                                    let _ = unify_type_arg(pt, &found, &mut inferred);
                                    (found, false)
                                }
                            }
                        } else if sig.spread.contains(&(i as u16)) {
                            // The argument may have any effects; the caller pays for them.
                            if let Some(exp) = &maybe_exp {
                                need.0 |= self.spread_argument(*a, exp).0;
                                (self.ann.tys[a.0 as usize].clone(), true)
                            } else {
                                let found = self.expr(*a, None);
                                if let Ty::Fn(f) = &found {
                                    need.0 |= f.effects.0;
                                }
                                let _ = unify_type_arg(pt, &found, &mut inferred);
                                (found, false)
                            }
                        } else if let Some(exp) = &maybe_exp {
                            let found = self.expr(*a, Some(exp));
                            self.expect_ty(exp, &found, aspan);
                            (found, true)
                        } else {
                            let found = self.expr(*a, None);
                            let _ = unify_type_arg(pt, &found, &mut inferred);
                            (found, false)
                        };
                        arg_results[i] = Some((found, checked));
                    }
                    self.lent.truncate(lent_before);
                    for (idx, aspan) in inout_linear {
                        if self.locals[idx].consumed.is_some() {
                            let lname = self.locals[idx].name;
                            self.err(Diag::error(
                                "SYS006",
                                format!(
                                    "linear value `{lname}` cannot be both passed as `inout` and moved in the same call"
                                ),
                                aspan,
                            ));
                        }
                    }
                }
                let tys: Vec<Ty> = if inferring {
                    if inferred.iter().any(Option::is_none) {
                        let any_arg_err =
                            arg_results.iter().flatten().any(|(t, _)| ty_has_error(t));
                        if !any_arg_err && args.len() == sig.params.len() {
                            let missing: Vec<&str> = sig
                                .tparams
                                .iter()
                                .zip(&inferred)
                                .filter_map(|(p, slot)| slot.is_none().then_some(&**p))
                                .collect();
                            let msg = format!(
                                "cannot infer type argument(s) `{}` for `{}`; write them explicitly",
                                missing.join(", "),
                                name.text
                            );
                            let example = format!(
                                "{}<{}>(...)",
                                name.text,
                                sig.tparams
                                    .iter()
                                    .map(|p| &**p)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            );
                            self.err(Diag::error("TYP003", msg, span).note(format!(
                                "for example `{example}`, or give the receiving variable a type"
                            )));
                        }
                        self.require_effects(need, &name.text, span);
                        return Ty::Error;
                    }
                    let resolved: Vec<Ty> = inferred.into_iter().map(Option::unwrap).collect();
                    if resolved
                        .iter()
                        .any(|ty| ty_nodes(ty, MAX_TY_NODES) > MAX_TY_NODES)
                        || sig
                            .params
                            .iter()
                            .any(|(_, pt)| subst_nodes(pt, &resolved, MAX_TY_NODES) > MAX_TY_NODES)
                        || subst_nodes(&sig.ret, &resolved, MAX_TY_NODES) > MAX_TY_NODES
                    {
                        self.err(Diag::error(
                            "TYP003",
                            format!(
                                "inferred type for `{}` exceeds maximum size ({MAX_TY_NODES} nodes)",
                                name.text
                            ),
                            span,
                        ));
                        self.require_effects(need, &name.text, span);
                        return Ty::Error;
                    }
                    for ty in &resolved {
                        self.r.check_system_ty(ty, span);
                    }
                    for (i, ((a, (_, pt)), res)) in
                        args.iter().zip(&sig.params).zip(&arg_results).enumerate()
                    {
                        if let Some((found, false)) = res {
                            let expected_arg = subst(pt, &resolved);
                            let target = if sig.spread.contains(&(i as u16))
                                && let Ty::Fn(ft) = &expected_arg
                            {
                                Ty::Fn(Box::new(FnTy {
                                    effects: Effects(u16::MAX),
                                    ..(**ft).clone()
                                }))
                            } else {
                                expected_arg
                            };
                            self.expect_ty(&target, found, self.ex(*a).span);
                        }
                    }
                    resolved
                } else {
                    let resolved: Vec<Ty> = inferred.into_iter().map(Option::unwrap).collect();
                    if resolved
                        .iter()
                        .any(|ty| ty_nodes(ty, MAX_TY_NODES) > MAX_TY_NODES)
                        || sig
                            .params
                            .iter()
                            .any(|(_, pt)| subst_nodes(pt, &resolved, MAX_TY_NODES) > MAX_TY_NODES)
                        || subst_nodes(&sig.ret, &resolved, MAX_TY_NODES) > MAX_TY_NODES
                    {
                        self.err(Diag::error(
                            "TYP003",
                            format!(
                                "substituted type for `{}` exceeds maximum size ({MAX_TY_NODES} nodes)",
                                name.text
                            ),
                            span,
                        ));
                        self.require_effects(need, &name.text, span);
                        return Ty::Error;
                    }
                    resolved
                };
                self.require_effects(need, &name.text, span);
                if self.r.header(id).map(|h| h.module) == self.env.prelude
                    && let Some((i, bound)) = bound_of(&name.text)
                    && let Some(t) = tys.get(i)
                {
                    let bspan = targs.get(i).map_or(span, |te| te.span);
                    self.check_bound(bound, t, bspan);
                    self.ann.call_types.insert(at.0, tys.clone().into());
                }
                subst(&sig.ret, &tys)
            }
            Some(Iface::Nominal { inner, range }) => {
                if self
                    .r
                    .header(id)
                    .is_some_and(|h| Some(h.module) == self.env.prelude && &*h.name == "Array")
                    && Some(self.r.scope.module) != self.env.prelude
                {
                    let msg = "`Array` cannot be constructed directly; use `array_zeros`, `array_of_list`, or another `array_*` function".to_string();
                    self.err(Diag::error("TYP004", msg, span));
                    self.args_unknown(args);
                    return Ty::Error;
                }
                self.reject_inout_args(inout_args, args, &format!("`{}`", name.text));
                self.no_type_args(targs, &name.text);
                self.resolved(at, range.map_or(Res::Nominal, Res::Refine));
                if args.len() == 1 {
                    self.expect_expr(args[0], inner);
                } else {
                    let msg = format!(
                        "`{}` takes one value, of type `{}`",
                        name.text,
                        self.show(inner)
                    );
                    self.err(Diag::error("TYP002", msg, span));
                    self.args_unknown(args);
                }
                nominal_result(id, *range)
            }
            Some(Iface::Record { .. }) => {
                let msg = format!(
                    "`{0}` is a record; build it with `{0} {{ field: value }}`",
                    name.text
                );
                self.err(Diag::error("TYP004", msg, span));
                self.args_unknown(args);
                Ty::Error
            }
            Some(Iface::Union { .. }) => {
                let msg = format!(
                    "`{0}` is a union; build a value with `{0}.Variant(...)`",
                    name.text
                );
                self.err(Diag::error("TYP004", msg, span));
                self.args_unknown(args);
                Ty::Error
            }
            Some(Iface::Law(_)) => {
                self.law_used(name);
                self.args_unknown(args);
                Ty::Error
            }
            None => {
                self.args_unknown(args);
                Ty::Error
            }
        }
    }

    /// Checks the argument for a spread parameter against its function type with any
    /// effects allowed, and returns the effects of the argument's type.
    fn spread_argument(&mut self, arg: ExprId, expected: &Ty) -> Effects {
        let Ty::Fn(ft) = expected else {
            self.expect_expr(arg, expected);
            return Effects::default();
        };
        let open = Ty::Fn(Box::new(FnTy {
            effects: Effects(u16::MAX),
            ..(**ft).clone()
        }));
        let found = self.expr(arg, Some(&open));
        self.expect_ty(&open, &found, self.ex(arg).span);
        match found {
            Ty::Fn(f) => f.effects,
            _ => Effects::default(),
        }
    }

    /// Constructors take their type arguments from context, never from `<...>`.
    fn no_type_args(&mut self, targs: &[TypeExpr], what: &str) {
        if let (Some(first), Some(last)) = (targs.first(), targs.last()) {
            let msg = format!("`{what}` takes no type arguments; remove the `<...>`");
            self.err(Diag::error("TYP003", msg, first.span.to(last.span)));
        }
    }

    fn builtin_ctor(
        &mut self,
        at: ExprId,
        span: Span,
        n: &Ident,
        args: &'a [ExprId],
        expected: Option<&Ty>,
    ) -> Ty {
        if args.len() != 1 {
            self.err(Diag::error(
                "TYP002",
                format!("`{}` takes one value", n.text),
                span,
            ));
            self.args_unknown(args);
            return Ty::Error;
        }
        let a = args[0];
        match (&*n.text, expected) {
            ("Some", Some(Ty::Option(t))) => {
                self.resolved(at, Res::Variant(0));
                self.expect_expr(a, t);
                Ty::Option(t.clone())
            }
            ("Some", _) => {
                self.resolved(at, Res::Variant(0));
                let t = self.expr(a, None);
                Ty::Option(Box::new(t))
            }
            ("Ok", Some(Ty::Result(t, e))) => {
                self.resolved(at, Res::Variant(0));
                self.expect_expr(a, t);
                Ty::Result(t.clone(), e.clone())
            }
            ("Err", Some(Ty::Result(t, e))) => {
                self.resolved(at, Res::Variant(1));
                self.expect_expr(a, e);
                Ty::Result(t.clone(), e.clone())
            }
            _ => {
                let msg = format!(
                    "cannot tell the full `Result` type of `{}(...)` here; give the variable a type, for example `const r: Result<I64, Text> = ...`",
                    n.text
                );
                self.err(Diag::error("TYP007", msg, span));
                self.expr(a, None);
                Ty::Error
            }
        }
    }

    fn variant(
        &mut self,
        at: ExprId,
        span: Span,
        path: VariantPath<'a>,
        args: Option<&'a [ExprId]>,
        expected: Option<&Ty>,
    ) -> Ty {
        let VariantPath {
            module,
            tname,
            vname,
        } = path;
        let given = args.unwrap_or(&[]);
        let id = match self.r.lookup(module, tname) {
            Found::Sym(id) => id,
            Found::Missing => {
                self.err(Diag::error(
                    "NAM003",
                    format!("unknown type `{}`", tname.text),
                    tname.span,
                ));
                self.args_unknown(given);
                return Ty::Error;
            }
            Found::ModuleError => {
                self.args_unknown(given);
                return Ty::Error;
            }
        };
        let Some(Iface::Union { params, variants }) = self.r.iface(id) else {
            if self.r.iface(id).is_some() {
                let msg = format!(
                    "`{}` is not a union, so `{}.{}` means nothing",
                    tname.text, tname.text, vname.text
                );
                self.err(Diag::error("TYP004", msg, span));
            }
            self.args_unknown(given);
            return Ty::Error;
        };
        let Some(idx) = variants.iter().position(|(n, _)| **n == *vname.text) else {
            let msg = format!("union `{}` has no variant `{}`", tname.text, vname.text);
            let mut d = Diag::error("MAT002", msg, vname.span);
            if let Some(s) = suggest(&vname.text, variants.iter().map(|(n, _)| &**n)) {
                d = d.repair(replace_repair(vname.span, s));
            }
            self.err(d);
            self.args_unknown(given);
            return Ty::Error;
        };
        let targs = if params.is_empty() {
            Vec::new()
        } else {
            match expected {
                Some(Ty::Named(eid, a)) if *eid == id => a.clone(),
                _ => {
                    let msg = format!(
                        "cannot tell the type arguments of `{}` here; give the variable a type, for example `const x: {}<I64> = ...`",
                        tname.text, tname.text
                    );
                    self.err(Diag::error("TYP007", msg, span));
                    self.args_unknown(given);
                    return Ty::Error;
                }
            }
        };
        let payload = &variants[idx].1;
        let path = format!("{}.{}", tname.text, vname.text);
        match args {
            None if !payload.is_empty() => {
                let msg = format!(
                    "`{path}` takes {} value(s); write `{path}(...)`",
                    payload.len()
                );
                self.err(Diag::error("TYP002", msg, span));
            }
            Some(_) if payload.is_empty() => {
                let msg = format!("`{path}` takes no values; write `{path}`");
                self.err(Diag::error("TYP002", msg, span));
                self.args_unknown(given);
            }
            Some(a) if a.len() != payload.len() => {
                let msg = format!(
                    "`{path}` takes {} value(s), but {} were given",
                    payload.len(),
                    a.len()
                );
                self.err(Diag::error("TYP002", msg, span));
                self.args_unknown(given);
            }
            Some(a) => {
                for (x, t) in a.iter().zip(payload) {
                    self.expect_expr(*x, &subst(t, &targs));
                }
            }
            None => {}
        }
        self.resolved(at, Res::Variant(idx as u16));
        let ty = Ty::Named(id, targs);
        self.r.check_system_ty(&ty, span);
        ty
    }

    fn record(
        &mut self,
        at: ExprId,
        span: Span,
        ty: &'a TypeExpr,
        base: Option<ExprId>,
        fields: &'a [(Ident, ExprId)],
    ) -> Ty {
        let t = self.r.resolve_type(ty, self.tparams());
        self.r.check_system_ty(&t, ty.span);
        // The record to copy is evaluated first, before the written fields.
        if let Some(b) = base {
            self.expect_expr(b, &t);
        }
        let (id, args) = match &t {
            Ty::Named(id, args) => (*id, args.clone()),
            other => {
                if *other != Ty::Error {
                    let msg = format!("`{}` is not a record", self.show(other));
                    self.err(Diag::error("TYP004", msg, ty.span));
                }
                for (_, v) in fields {
                    self.expr(*v, None);
                }
                return Ty::Error;
            }
        };
        let Some(Iface::Record { fields: decl, .. }) = self.r.iface(id) else {
            if self.r.iface(id).is_some() {
                let msg = format!("`{}` is not a record", ty.name.text);
                self.err(Diag::error("TYP004", msg, ty.span));
            }
            for (_, v) in fields {
                self.expr(*v, None);
            }
            return Ty::Error;
        };
        if self
            .r
            .header(id)
            .is_some_and(|h| Some(h.module) == self.env.prelude && &*h.name == "ArrayParts")
            && Some(self.r.scope.module) != self.env.prelude
        {
            let msg =
                "`ArrayParts` is internal to the prelude; use `Array` and the `array_*` functions"
                    .to_string();
            self.err(Diag::error("TYP004", msg, ty.span));
            for (_, v) in fields {
                self.expr(*v, None);
            }
            return Ty::Error;
        }
        let mut seen = vec![false; decl.len()];
        let mut order = Vec::with_capacity(fields.len());
        for (n, v) in fields {
            match decl.iter().position(|(d, _)| **d == *n.text) {
                Some(i) => {
                    order.push(i as u16);
                    if seen[i] {
                        self.err(Diag::error(
                            "NAM002",
                            format!("field `{}` is given twice", n.text),
                            n.span,
                        ));
                    }
                    seen[i] = true;
                    self.expect_expr(*v, &subst(&decl[i].1, &args));
                }
                None => {
                    let msg = format!("record `{}` has no field `{}`", ty.name.text, n.text);
                    let mut d = Diag::error("TYP005", msg, n.span);
                    if let Some(s) = suggest(&n.text, decl.iter().map(|(n, _)| &**n)) {
                        d = d.repair(replace_repair(n.span, s));
                    }
                    self.err(d);
                    self.expr(*v, None);
                }
            }
        }
        let missing: Vec<&str> = decl
            .iter()
            .zip(&seen)
            .filter(|(_, s)| !**s)
            .map(|((n, _), _)| &**n)
            .collect();
        if !missing.is_empty() && base.is_none() {
            let msg = format!(
                "`{}` is missing field(s): {}",
                ty.name.text,
                missing.join(", ")
            );
            self.err(Diag::error("TYP006", msg, span));
        }
        self.resolved(at, Res::Record(order.into(), decl.len() as u16));
        t
    }

    /// The errors and the lint of `l == r` or `l != r`, whose sides have types `lt` and
    /// `rt`. Out of line, so that the frame of `binary`, which nests as deep as the
    /// expression, stays small.
    #[inline(never)]
    fn equality(&mut self, lt: &Ty, rt: &Ty, span: Span, op: BinOp, l: ExprId, r: ExprId) {
        let sym = op.symbol();
        if let Some(why) = self.no_equality(lt) {
            let msg = format!(
                "values of type `{}` cannot be compared with `{sym}`",
                self.show(lt)
            );
            self.err(Diag::error("TYP008", msg, span).note(why.note()));
        } else if !compatible(lt, rt) {
            let msg = format!(
                "cannot compare `{}` with `{}`",
                self.show(lt),
                self.show(rt)
            );
            self.err(Diag::error("TYP008", msg, span));
        } else {
            self.lint_bool_compare(span, op, l, r);
        }
    }

    fn binary(&mut self, span: Span, op: BinOp, l: ExprId, r: ExprId, expected: Option<&Ty>) -> Ty {
        let sym = op.symbol();
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                let exp =
                    expected.filter(|t| t.is_numeric() || (**t == Ty::Text && op == BinOp::Add));
                let (lt, rt) = self.operands(l, r, exp);
                if lt == Ty::Error || rt == Ty::Error {
                    return Ty::Error;
                }
                if !(lt.is_numeric() || (lt == Ty::Text && op == BinOp::Add)) {
                    let msg = format!("`{sym}` does not apply to `{}`", self.show(&lt));
                    self.err(Diag::error("TYP008", msg, span));
                    return Ty::Error;
                }
                if lt != rt {
                    let msg = format!(
                        "both sides of `{sym}` need the same type; found `{}` and `{}`",
                        self.show(&lt),
                        self.show(&rt)
                    );
                    self.err(
                        Diag::error("TYP008", msg, span).note("Rift has no implicit conversions"),
                    );
                    return Ty::Error;
                }
                lt
            }
            BinOp::Eq | BinOp::Ne => {
                let (lt, rt) = self.operands(l, r, None);
                if lt == Ty::Error || rt == Ty::Error {
                    return Ty::Bool;
                }
                self.equality(&lt, &rt, span, op, l, r);
                Ty::Bool
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let (lt, rt) = self.operands(l, r, None);
                if lt == Ty::Error || rt == Ty::Error {
                    return Ty::Bool;
                }
                if !(lt.is_numeric() || lt == Ty::Text || lt == Ty::Bytes) || lt != rt {
                    let msg = format!(
                        "`{sym}` needs two numbers of the same type, two texts, or two `Bytes`; found `{}` and `{}`",
                        self.show(&lt),
                        self.show(&rt)
                    );
                    self.err(Diag::error("TYP008", msg, span));
                }
                Ty::Bool
            }
            BinOp::And | BinOp::Or => {
                self.expect_expr(l, &Ty::Bool);
                self.expect_expr(r, &Ty::Bool);
                Ty::Bool
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                let exp = expected.filter(|t| matches!(t, Ty::Int(_)));
                let (lt, rt) = self.operands(l, r, exp);
                if lt == Ty::Error || rt == Ty::Error {
                    return Ty::Error;
                }
                if !matches!(lt, Ty::Int(_)) || lt != rt {
                    let msg = format!(
                        "`{sym}` needs two integers of the same type; found `{}` and `{}`",
                        self.show(&lt),
                        self.show(&rt)
                    );
                    self.err(
                        Diag::error("TYP008", msg, span).note("Rift has no implicit conversions"),
                    );
                    return Ty::Error;
                }
                lt
            }
            BinOp::Shl | BinOp::Shr => {
                let exp = expected.filter(|t| matches!(t, Ty::Int(_)));
                let lt = self.expr(l, exp);
                self.expect_expr(r, &Ty::Int(IntKind::I64));
                match lt {
                    Ty::Error | Ty::Int(_) => lt,
                    _ => {
                        let msg = format!("`{sym}` shifts an integer; found `{}`", self.show(&lt));
                        self.err(Diag::error("TYP008", msg, span));
                        Ty::Error
                    }
                }
            }
        }
    }

    fn bind(
        &mut self,
        name: &'a Ident,
        ty: Ty,
        mutable: bool,
        const_kw: Option<Span>,
        var_kw: Option<Span>,
    ) {
        if &*name.text == "_" {
            return;
        }
        self.r.check_name(name, "variable", false);
        if self.local(&name.text).is_some() {
            let msg = format!(
                "`{}` is already defined in this function; choose another name",
                name.text
            );
            self.err(Diag::error("NAM006", msg, name.span));
        }
        let linear = self.is_linear_ty(&ty);
        self.locals.push(Local {
            name: &name.text,
            ty,
            mutable,
            const_kw,
            decl: Some(name.span),
            var_kw,
            used: false,
            assigned: false,
            linear,
            consumed: None,
            inout: false,
        });
    }

    /// How control leaves the block: the exit of its first statement that does not
    /// fall through.
    fn block(&mut self, b: &'a Block) -> Exit {
        let mark = self.locals.len();
        let exit = self.statements(b);
        self.drop_locals_with(mark, exit != Exit::Falls);
        exit
    }

    /// The statements of `b`, whose locals stay in scope after it.
    fn statements(&mut self, b: &'a Block) -> Exit {
        let mut exit = Exit::Falls;
        let mut prev: Option<&Stmt> = None;
        for s in &b.stmts {
            if exit != Exit::Falls {
                let msg = match prev {
                    Some(Stmt::Return { .. }) => "this code never runs; a `return` comes before it",
                    Some(Stmt::Break { .. }) => "this code never runs; a `break` comes before it",
                    Some(Stmt::Continue { .. }) => {
                        "this code never runs; a `continue` comes before it"
                    }
                    _ => "this code never runs; every path before it returns, breaks, or continues",
                };
                self.err(Diag::error("RET002", msg, s.span()));
                break;
            }
            self.stmt_starts.push(s.span().start);
            exit = self.stmt(s);
            self.stmt_starts.pop();
            prev = Some(s);
        }
        exit
    }

    /// A value block (`ExprKind::Block`): its statements in a scope of their own, then
    /// its value. A `break` or `continue` in it affects only loops inside it. A block
    /// that ends in a statement gives `Unit`; one whose every path returns gives no
    /// value, and its arm or branch takes the type of the others (`Arms`).
    fn value_block(
        &mut self,
        id: ExprId,
        b: &'a Block,
        value: Option<ExprId>,
        expected: Option<&Ty>,
    ) -> Ty {
        let mark = self.locals.len();
        let loops = std::mem::replace(&mut self.loops, 0);
        let inside_loop = loops > 0 || self.loops_outside;
        let outside = std::mem::replace(&mut self.loops_outside, inside_loop);
        let exit = self.statements(b);
        self.loops = loops;
        self.loops_outside = outside;
        let t = match (exit, value) {
            (Exit::Falls, Some(v)) => self.expr(v, expected),
            (Exit::Falls, None) => Ty::Unit,
            (_, Some(v)) => {
                let msg = "this value is never reached; every path before it returns, breaks, or continues";
                self.err(Diag::error("RET002", msg, self.ex(v).span));
                Ty::Error
            }
            (_, None) => {
                self.ann.diverging.insert(id.0);
                expected.cloned().unwrap_or(Ty::Error)
            }
        };
        self.drop_locals(mark);
        t
    }

    /// An `if` value. With an expected type, both branches fit it; a function value with
    /// fewer effects may appear in either branch. Out of line, so that the frame of
    /// `expr`, which nests as deep as the expression, stays as it was.
    #[inline(never)]
    fn if_value(
        &mut self,
        c: ExprId,
        a: ExprId,
        b: ExprId,
        span: Span,
        expected: Option<&Ty>,
    ) -> Ty {
        self.expect_expr(c, &Ty::Bool);
        let mut types = Arms::new(expected);
        self.arm(&mut types, a);
        self.arm(&mut types, b);
        self.arms_type(types, "branch", span)
    }

    /// Checks one arm of a `match` value or one branch of an `if` value against the type
    /// the arms have so far (`arms.result`), as `match_expr` and `if` values do.
    fn arm(&mut self, arms: &mut Arms, value: ExprId) {
        // A block that ends in a statement or that never ends does not decide the type.
        if let ExprKind::Block(b, None) = &self.ex(value).kind {
            let last = b.stmts.last().map_or(b.span, Stmt::span);
            self.expr(value, arms.result.as_ref());
            if !self.ann.diverging.contains(&value.0) {
                arms.ends.push((arms.count, last));
            }
            arms.count += 1;
            return;
        }
        arms.count += 1;
        arms.gives = true;
        match (&arms.result, arms.expected) {
            (Some(t), true) => {
                let t = t.clone();
                self.expect_expr(value, &t);
            }
            // A later arm may hold a function value with more effects.
            (Some(t), false) => {
                let current = t.clone();
                let found = self.expr(value, Some(&current));
                if compatible(&found, &current) && !compatible(&current, &found) {
                    arms.result = Some(found);
                } else {
                    self.expect_ty(&current, &found, self.ex(value).span);
                }
            }
            (None, _) => arms.result = Some(self.expr(value, None)),
        }
    }

    /// The type of a `match` or `if` value whose arms `arms` checked: `what` names an
    /// arm. A block that ends in a statement fits only when every arm is `Unit`.
    fn arms_type(&mut self, arms: Arms, what: &str, span: Span) -> Ty {
        if arms.count == 0 {
            // `MAT001` names the missing cases.
            return arms.result.unwrap_or(Ty::Error);
        }
        if !arms.gives && arms.ends.is_empty() {
            let msg = format!(
                "every {what} of this value returns, breaks, or continues, so the code that uses the value never runs; write it as a statement"
            );
            self.err(Diag::error("RET002", msg, span));
            return arms.result.unwrap_or(Ty::Error);
        }
        let t = arms.result.unwrap_or(Ty::Unit);
        if t != Ty::Unit && t != Ty::Error {
            for (i, last) in arms.ends {
                let msg = format!(
                    "{what} {} ends in a statement, so it gives no value; end it with the `{}` value it gives",
                    i + 1,
                    self.show(&t)
                );
                self.err(Diag::error("TYP001", msg, last));
            }
        }
        t
    }

    fn stmt(&mut self, s: &'a Stmt) -> Exit {
        match s {
            Stmt::Let {
                name,
                ty,
                value,
                mutable,
                span,
            } => {
                let declared = ty.as_ref().map(|t| {
                    let resolved = self.r.resolve_type(t, self.tparams());
                    self.r.check_system_ty(&resolved, t.span);
                    resolved
                });
                let vt = self.expr(*value, declared.as_ref());
                let ty = match declared {
                    Some(d) => {
                        self.expect_ty(&d, &vt, self.ex(*value).span);
                        d
                    }
                    None => vt,
                };
                let at = span.start as usize;
                let (const_kw, var_kw) = if *mutable {
                    (None, Some(Span::new(at, at + 3)))
                } else {
                    (Some(Span::new(at, at + 5)), None)
                };
                let spawned = match (&self.ex(*value).kind, &ty) {
                    (ExprKind::Spawn(_), Ty::Task(result)) => Some((**result).clone()),
                    _ => None,
                };
                if &*name.text == "_" && !self.in_contract && self.is_linear_ty(&ty) {
                    self.err(
                        Diag::error(
                            "SYS005",
                            "a linear value cannot be discarded with `_`",
                            *span,
                        )
                        .note("bind it to a variable and pass it to a consuming function or `consume` it in its defining module"),
                    );
                }
                if &*name.text == "_"
                    && let Some(result) = &spawned
                {
                    let d = self.spawn_discarded(*value, result, false);
                    self.lints.push(d);
                }
                self.bind(name, ty, *mutable, const_kw, var_kw);
                if &*name.text != "_" && spawned.is_some() {
                    self.spawned.push((name.span.start, *span));
                }
                Exit::Falls
            }
            Stmt::Assign { target, value, .. } => {
                let Some(local) = self.local(&target.text) else {
                    self.unknown_name(target);
                    if let ExprKind::Binary(_, lhs, rhs) = &self.ex(*value).kind
                        && self.ex(*lhs).span == target.span
                    {
                        self.expr(*rhs, None);
                    } else {
                        self.expr(*value, None);
                    }
                    return Exit::Falls;
                };
                let index = self.locals.find(&target.text).expect("found above");
                if self.lambdas.last().is_some_and(|f| f.base > index) {
                    let msg = format!(
                        "a function value cannot change `{}`, which belongs to the enclosing function",
                        target.text
                    );
                    self.err(Diag::error("CLO001", msg, target.span));
                    if let ExprKind::Binary(_, lhs, rhs) = &self.ex(*value).kind
                        && self.ex(*lhs).span == target.span
                    {
                        self.expr(*rhs, None);
                    } else {
                        self.expr(*value, None);
                    }
                    return Exit::Falls;
                }
                let (ty, mutable, kw) = (local.ty.clone(), local.mutable, local.const_kw);
                self.locals[index].assigned = true;
                self.reject_lent_change(index, target);
                if !mutable {
                    let msg = format!(
                        "`{}` is a constant; declare it with `var` to change it",
                        target.text
                    );
                    let mut d = Diag::error("TYP009", msg, target.span);
                    if let Some(kw) = kw {
                        d = d.repair(Repair::new(
                            "make_var",
                            format!("Declare `{}` with `var`", target.text),
                            vec![Edit::def(kw, "var")],
                        ));
                    }
                    self.err(d);
                }
                self.expect_expr(*value, &ty);
                if self.locals[index].linear && !self.in_contract {
                    if self.locals[index].consumed.is_none() {
                        self.err(
                            Diag::error(
                                "SYS005",
                                format!(
                                    "cannot overwrite unconsumed linear value `{}`",
                                    target.text
                                ),
                                target.span,
                            )
                            .note("consume the existing value before assigning a new one"),
                        );
                    }
                    self.locals[index].consumed = None;
                }
                Exit::Falls
            }
            Stmt::If {
                cond,
                then,
                els,
                span,
            } => {
                self.expect_expr(*cond, &Ty::Bool);
                let before = self.snapshot_linear();
                let t = self.block(then);
                let after_then = self.snapshot_linear();
                self.restore_linear(&before);
                let e = match els.as_deref() {
                    Some(Else::Block(b)) => self.block(b),
                    Some(Else::If(s)) => self.stmt(s),
                    None => Exit::Falls,
                };
                let after_else = self.snapshot_linear();
                match (t, e) {
                    (Exit::Falls, Exit::Falls) => {
                        self.reconcile_linear_branches(&after_then, &after_else, *span);
                    }
                    (Exit::Falls, _) => self.restore_linear(&after_then),
                    (_, Exit::Falls) => self.restore_linear(&after_else),
                    _ => {}
                }
                t.either(e)
            }
            Stmt::While { cond, body, span } => {
                let before = self.snapshot_linear();
                self.loop_conds += 1;
                self.expect_expr(*cond, &Ty::Bool);
                self.loop_conds -= 1;
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                let after = self.snapshot_linear();
                for i in 0..before.len().min(after.len()) {
                    if self.locals[i].linear && before[i].is_none() && after[i].is_some() {
                        let name = self.locals[i].name.to_string();
                        self.err(
                            Diag::error(
                                "SYS005",
                                format!("cannot consume outer linear value `{name}` inside a `while` loop"),
                                *span,
                            )
                            .note("a loop body may execute zero or many times"),
                        );
                    }
                }
                self.restore_linear(&before);
                Exit::Falls
            }
            Stmt::For {
                name, iter, body, ..
            } => {
                let it = self.expr(*iter, None);
                let elem = match it {
                    Ty::List(t) => *t,
                    Ty::Error => Ty::Error,
                    other => {
                        let msg = format!(
                            "`for` goes through a `List`; this is a `{}`",
                            self.show(&other)
                        );
                        self.err(Diag::error("TYP008", msg, self.ex(*iter).span));
                        Ty::Error
                    }
                };
                // The loop variable lives in the body's scope, so the body's end lints it.
                let mark = self.locals.len();
                self.bind(name, elem, false, None, None);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.drop_locals(mark);
                Exit::Falls
            }
            Stmt::Break { span } | Stmt::Continue { span } => {
                if self.loops == 0 {
                    let kw = if matches!(s, Stmt::Break { .. }) {
                        "break"
                    } else {
                        "continue"
                    };
                    let msg = if self.loops_outside {
                        format!(
                            "`{kw}` cannot leave the block of an arm or a branch used as a value; it affects only loops inside the block"
                        )
                    } else {
                        format!("`{kw}` is only allowed inside `while` or `for`")
                    };
                    self.err(Diag::error("LOP001", msg, *span));
                    return Exit::Falls;
                }
                Exit::Jumps
            }
            Stmt::Match {
                scrut,
                arms,
                close,
                span,
            } => self.match_stmt(*scrut, arms, *close, *span),
            Stmt::Return { value, span } => {
                let ret = &self.current_ret();
                match value {
                    Some(v) => self.expect_expr(*v, ret),
                    None if *ret != Ty::Unit && *ret != Ty::Error => {
                        let msg = format!("`return` needs a value of type `{}`", self.show(ret));
                        self.err(Diag::error("TYP001", msg, *span));
                    }
                    None => {}
                }
                let base = self.lambdas.last().map_or(0, |f| f.base);
                self.check_unconsumed_from(base, *span, "before returning");
                Exit::Returns
            }
            Stmt::Expr { expr, span } => {
                // `save(x)?` stands alone like a call: it can return early.
                let is_call = match &self.ex(*expr).kind {
                    ExprKind::Call { .. } => true,
                    ExprKind::Try(inner) => matches!(self.ex(*inner).kind, ExprKind::Call { .. }),
                    _ => false,
                };
                let t = self.expr(*expr, None);
                if let (ExprKind::Spawn(_), Ty::Task(result)) = (&self.ex(*expr).kind, &t) {
                    let d = self.spawn_discarded(*expr, result, true);
                    self.err(d);
                } else if !self.in_contract && self.is_linear_ty(&t) {
                    self.err(
                        Diag::error(
                            "SYS005",
                            format!("linear result of type `{}` cannot be discarded", self.show(&t)),
                            *span,
                        )
                        .note("bind it to a variable and pass it to a consuming function or `consume` it in its defining module"),
                    );
                } else if !is_call {
                    self.err(Diag::error(
                        "TYP011",
                        "this expression does nothing; only a call can stand alone",
                        *span,
                    ));
                } else if t != Ty::Unit && t != Ty::Error {
                    let msg = format!(
                        "the result of this call (`{}`) is unused; use it, or write `const _ = ...`",
                        self.show(&t)
                    );
                    self.err(Diag::error("TYP011", msg, *span));
                }
                Exit::Falls
            }
            Stmt::Select { select, .. } => self.select_stmt(select),
            Stmt::Consume { name, span } => {
                let Some(index) = self.locals.find(&name.text) else {
                    self.unknown_name(name);
                    return Exit::Falls;
                };
                self.locals[index].used = true;
                let ty = self.locals[index].ty.clone();
                if !self.locals[index].linear {
                    self.err(Diag::error(
                        "SYS005",
                        format!(
                            "`{}` has type `{}`, which is not a `linear` type",
                            name.text,
                            self.show(&ty)
                        ),
                        *span,
                    ));
                    return Exit::Falls;
                }
                if self.locals[index].consumed.is_some() {
                    self.err(Diag::error(
                        "SYS005",
                        format!("linear value `{}` was already consumed", name.text),
                        *span,
                    ));
                    return Exit::Falls;
                }
                // Direct `consume x` is only allowed inside the module that defines `x`'s linear type.
                let allowed = match &ty {
                    Ty::Named(tid, _) => self
                        .r
                        .header(*tid)
                        .is_some_and(|h| h.linear && h.module == self.r.scope.module),
                    _ => false,
                };
                if !allowed {
                    self.err(
                        Diag::error(
                            "SYS005",
                            format!(
                                "only the module that defines `{}` may `consume` it directly",
                                self.show(&ty)
                            ),
                            *span,
                        )
                        .note("pass the linear value to a consuming function in its defining module instead"),
                    );
                    return Exit::Falls;
                }
                self.locals[index].consumed = Some(*span);
                Exit::Falls
            }
            Stmt::Lemma {
                module,
                name,
                args,
                span,
            } => {
                let prev_contract = self.in_contract;
                let prev_allowed = self.allowed;
                self.in_contract = true;
                self.allowed = Effects::default();
                match self.r.lookup(module.as_ref(), name) {
                    Found::Sym(sym) => {
                        let is_law = self.r.header(sym).is_some_and(|h| h.shape == Shape::Law);
                        if !is_law {
                            self.err(Diag::error(
                                "LAW007",
                                format!(
                                    "`{}` is not a law; `lemma` requires a `law` definition",
                                    name.text
                                ),
                                name.span,
                            ));
                            for &a in args {
                                self.expr(a, None);
                            }
                        } else if let Some(Iface::Law(sig)) = self.r.iface(sym) {
                            self.ann.lemmas.insert(span.start, sym);
                            if args.len() != sig.params.len() {
                                self.err(Diag::error(
                                    "TYP002",
                                    format!(
                                        "law `{}` takes {} argument(s), but {} were given",
                                        name.text,
                                        sig.params.len(),
                                        args.len()
                                    ),
                                    *span,
                                ));
                            }
                            for (i, &a) in args.iter().enumerate() {
                                if let Some((_, pty)) = sig.params.get(i) {
                                    self.expect_expr(a, pty);
                                } else {
                                    self.expr(a, None);
                                }
                            }
                        } else {
                            for &a in args {
                                self.expr(a, None);
                            }
                        }
                    }
                    Found::Missing => {
                        let mut d = Diag::error(
                            "NAM001",
                            format!("unknown law `{}`", name.text),
                            name.span,
                        );
                        if let Some(s) = self
                            .r
                            .suggest_visible(&name.text, &[], |h| h.shape == Shape::Law)
                        {
                            d = d.repair(replace_repair(name.span, &s));
                        }
                        self.err(d);
                        for &a in args {
                            self.expr(a, None);
                        }
                    }
                    Found::ModuleError => {
                        for &a in args {
                            self.expr(a, None);
                        }
                    }
                }
                self.in_contract = prev_contract;
                self.allowed = prev_allowed;
                Exit::Falls
            }
        }
    }

    /// The heads of the arms of a `select` (plan 095): each call checked as a call, which
    /// must be `receive`, `send`, or `wait` of the prelude (`SEL001`); the time of an
    /// `after`, an `I64`, which needs the `clock` effect; at most one `after` or
    /// `otherwise` (`SEL002`); `as` only where the arm has a result (`SEL003`); and at
    /// least one arm (`SEL004`); and no `receive` or `send` on a channel name that an
    /// earlier arm has with the same operation (`SEL005`). Returns, for each arm, the type its `as` name gets: the
    /// `Option` of a `receive`, the result of the task of a `wait`, and `None` for an arm
    /// with no result.
    fn select_heads<B>(&mut self, s: &'a Select<B>) -> Vec<Option<Ty>> {
        if self.r.scope.profile == Profile::System {
            self.err(
                Diag::error(
                    "SYS003",
                    "`select` is not allowed in `profile system`",
                    s.kw.to(s.close),
                )
                .note("`profile system` runs without the task scheduler or channels"),
            );
        }
        if s.arms.is_empty() {
            self.err(Diag::error(
                "SEL004",
                "this `select` has no arm; it would wait for nothing",
                s.kw.to(s.close),
            ));
        }
        let mut results = Vec::with_capacity(s.arms.len());
        let mut last: Option<&'static str> = None;
        // The operation and the channel's name of each arm so far, for `SEL005`.
        let mut on_names: Vec<(&'static str, &'a str)> = Vec::new();
        for arm in &s.arms {
            let (result, word) = match arm.on {
                SelectOn::Call(call) => (self.select_call(call), None),
                SelectOn::After(ms) => {
                    self.expect_expr(ms, &Ty::Int(IntKind::I64));
                    let clock = Effects::from_name("clock").expect("`clock` is an effect");
                    self.require_effects(clock, "after", arm.span);
                    (None, Some("after"))
                }
                SelectOn::Otherwise => (None, Some("otherwise")),
            };
            if let Some(word) = word {
                if let Some(before) = last {
                    let msg = match before == word {
                        true => format!("a `select` has one `{word}` arm at most"),
                        false => "a `select` has `after` or `otherwise`, not both: `otherwise` never waits, so the time of `after` would never end".to_string(),
                    };
                    self.err(Diag::error("SEL002", msg, arm.span));
                }
                last = Some(word);
            }
            if let (Some(name), None) = (&arm.bind, &result) {
                let msg = match arm.on {
                    SelectOn::Call(_) => {
                        "`as` names the result of a `receive`, `wait`, `net_accept`, `net_read`, or `udp_recv`; a `send` has none"
                    }
                    SelectOn::After(_) => {
                        "`as` names the result of a `receive`, `wait`, `net_accept`, `net_read`, or `udp_recv`; `after` has none"
                    }
                    SelectOn::Otherwise => {
                        "`as` names the result of a `receive`, `wait`, `net_accept`, `net_read`, or `udp_recv`; `otherwise` has none"
                    }
                };
                // A call the checker already refused has no result either.
                let refused = matches!(arm.on, SelectOn::Call(c) if self.select_op(c).is_none());
                if !refused {
                    self.err(Diag::error("SEL003", msg, name.span));
                }
            }
            if let SelectOn::Call(call) = arm.on
                && let Some(on) = self.select_channel_name(call)
            {
                if on_names.contains(&on) {
                    let msg = format!(
                        "an earlier arm is a `{}` on `{}`: this arm is never taken, because the first arm that can go on is",
                        on.0, on.1
                    );
                    self.err(Diag::error("SEL005", msg, arm.span));
                }
                on_names.push(on);
            }
            results.push(result);
        }
        results
    }

    /// For an arm of a `select` that is a `receive` or a `send` whose channel is written
    /// as a name: the operation and the name.
    fn select_channel_name(&self, call: ExprId) -> Option<(&'static str, &'a str)> {
        let op = self.select_op(call).filter(|op| *op != "wait")?;
        let ExprKind::Call { args, .. } = &self.ex(call).kind else {
            return None;
        };
        match &self.ex(*args.first()?).kind {
            ExprKind::Name(n) => Some((op, &*n.text)),
            _ => None,
        }
    }

    /// Which of `receive`, `send`, `wait`, `net_accept`, `net_read`, and `udp_recv` of the
    /// prelude the call `call` of an arm of a `select` calls, once the call is checked.
    fn select_op(&self, call: ExprId) -> Option<&'static str> {
        let Res::Call(id) = self.ann.res[call.0 as usize] else {
            return None;
        };
        let h = self.r.header(id)?;
        if Some(h.module) != self.env.prelude {
            return None;
        }
        [
            "receive",
            "send",
            "wait",
            "net_accept",
            "net_read",
            "udp_recv",
        ]
        .into_iter()
        .find(|name| **name == *h.name)
    }

    /// Checks the call of an arm of a `select`, and returns the type of its result when it
    /// has one: `Option<T>` for a `receive`, `T` for a `wait`. `SEL001` for a call of any
    /// other function.
    fn select_call(&mut self, call: ExprId) -> Option<Ty> {
        let t = self.expr(call, None);
        match self.select_op(call) {
            Some("send") => None,
            Some(_) => Some(t),
            None => {
                // A name that did not resolve has its own error.
                if !matches!(self.ann.res[call.0 as usize], Res::None) {
                    self.err(crate::parser::select_arm_error(self.ex(call).span));
                }
                None
            }
        }
    }

    /// The local an arm's `as name` declares, of the type of the arm's result, in scope in
    /// the arm's body.
    fn select_bind(&mut self, arm_bind: Option<&'a Ident>, result: Option<Ty>) {
        if let (Some(name), Some(t)) = (arm_bind, result) {
            self.ann.bindings.insert(name.span.start, t.clone());
            self.bind(name, t, false, None, None);
        }
    }

    /// A `select` statement: its heads, then each arm's block with the arm's name in
    /// scope. Control leaves it as it leaves the arm that runs.
    fn select_stmt(&mut self, s: &'a Select<Block>) -> Exit {
        let results = self.select_heads(s);
        let mut exit: Option<Exit> = None;
        for (arm, result) in s.arms.iter().zip(results) {
            let mark = self.locals.len();
            self.select_bind(arm.bind.as_ref(), result);
            let e = self.block(&arm.body);
            exit = Some(exit.map_or(e, |x| x.either(e)));
            self.drop_locals(mark);
        }
        exit.unwrap_or(Exit::Falls)
    }

    /// A `select` used as a value: the value of the arm it takes. The arms' types follow
    /// the rule for the arms of a `match` value.
    fn select_expr(&mut self, s: &'a Select<ExprId>, span: Span, expected: Option<&Ty>) -> Ty {
        let results = self.select_heads(s);
        let mut types = Arms::new(expected);
        for (arm, result) in s.arms.iter().zip(results) {
            let mark = self.locals.len();
            self.select_bind(arm.bind.as_ref(), result);
            self.arm(&mut types, arm.body);
            self.drop_locals(mark);
        }
        self.arms_type(types, "arm", span)
    }

    /// The diagnostic of the `spawn` at `at`, whose result has type `result`, when its task
    /// is discarded: `LNT006` for `const _ = spawn ...`, or `TYP011` for a `spawn` that
    /// stands alone as a statement. The repair waits for the task where it is spawned.
    fn spawn_discarded(&self, at: ExprId, result: &Ty, alone: bool) -> Diag {
        let span = self.ex(at).span;
        let text = &self.text[span.start as usize..span.end as usize];
        let mut d = if alone {
            Diag::error(
                "TYP011",
                "the task of this `spawn` is never waited; wait for it, or keep it in a `const`",
                span,
            )
        } else {
            Diag::error("LNT006", "the task of this `spawn` is never waited", span)
        }
        .note("a task's error shows only at `wait`");
        if let Some(t) = self.written(result) {
            let waited = format!("wait<{t}>({text})");
            let with = if alone && *result != Ty::Unit {
                format!("const _ = {waited}")
            } else {
                waited
            };
            d = d.repair(Repair::new(
                "wait",
                "Wait for the task".to_string(),
                vec![Edit::def(span, with)],
            ));
        }
        d
    }

    /// `spawn f(args)` at `at`: the call `call` of a named function with a body, whose
    /// result is the task's. The arguments and effects are checked as for the call.
    fn spawn(&mut self, call: ExprId, expected: Option<&Ty>) -> Ty {
        if self.r.scope.profile == Profile::System {
            self.err(
                Diag::error(
                    "SYS003",
                    "`spawn` is not allowed in `profile system`",
                    self.ex(call).span,
                )
                .note("`profile system` runs without the task scheduler"),
            );
        }
        let inner = match expected {
            Some(Ty::Task(t)) => Some(&**t),
            _ => None,
        };
        let result = self.expr(call, inner);
        let ExprKind::Call { callee, .. } = &self.ex(call).kind else {
            unreachable!("the parser makes the operand of `spawn` a call")
        };
        let text = |ck: &Self, e: ExprId| {
            let s = ck.ex(e).span;
            ck.text[s.start as usize..s.end as usize].to_string()
        };
        let span = self.ex(call).span;
        let (code, msg) = match &self.ann.res[call.0 as usize] {
            Res::Call(id) => match self.r.iface(*id) {
                Some(Iface::Function(sig)) if sig.is_extern => (
                    "TSK003",
                    format!(
                        "`spawn` cannot run `{}`, a function of the runtime; write a function that calls it, and spawn that function",
                        text(self, *callee)
                    ),
                ),
                Some(Iface::Function(sig)) if !sig.inout.is_empty() => (
                    "SYS006",
                    format!(
                        "`spawn` cannot run `{}`, which has `inout` parameters",
                        text(self, *callee)
                    ),
                ),
                Some(Iface::Function(sig)) if !sig.spread.is_empty() => (
                    "TSK004",
                    format!(
                        "`spawn` cannot run `{}`, which has the effects of its function arguments; write a function that calls it with them, and spawn that function",
                        text(self, *callee)
                    ),
                ),
                Some(Iface::Function(_)) if result != Ty::Error => {
                    return Ty::Task(Box::new(result));
                }
                _ => return Ty::Error,
            },
            Res::CallValue => (
                "TSK002",
                format!(
                    "`spawn` runs a named function, and `{}` is a function value; write a function that calls it, and spawn that function",
                    text(self, *callee)
                ),
            ),
            Res::Variant(_) | Res::Nominal | Res::Refine(_) => (
                "TSK002",
                format!(
                    "`spawn` runs a named function, and `{}` builds a value; write the value without `spawn`",
                    text(self, *callee)
                ),
            ),
            _ => return Ty::Error,
        };
        self.err(Diag::error(code, msg, span));
        Ty::Error
    }

    fn scrutinee(&mut self, t: Ty) -> Scrutinee<'a> {
        match t {
            Ty::Error => Scrutinee::Unknown,
            Ty::Option(x) => Scrutinee::Option(*x),
            Ty::Result(a, b) => Scrutinee::Result(*a, *b),
            Ty::Named(id, args) => match self.r.iface(id) {
                Some(Iface::Union { variants, .. }) => Scrutinee::Union { id, args, variants },
                Some(_) => Scrutinee::Other,
                None => Scrutinee::Unknown,
            },
            _ => Scrutinee::Other,
        }
    }

    /// Resolves a pattern to (case index, payload types).
    fn pattern_case(
        &mut self,
        sc: &Scrutinee<'a>,
        path: &'a [Ident],
        span: Span,
    ) -> Option<(usize, Vec<Ty>)> {
        let last = path.last().expect("a pattern path is not empty");
        match sc {
            Scrutinee::Unknown => None,
            // Reported once, in `match_stmt`.
            Scrutinee::Other => None,
            Scrutinee::Option(t) => match (path.len(), &*last.text) {
                (1, "Some") => Some((0, vec![t.clone()])),
                (1, "None") => Some((1, Vec::new())),
                _ => {
                    self.err(Diag::error(
                        "MAT002",
                        "the cases of `Option` are `Some(x)` and `None`",
                        span,
                    ));
                    None
                }
            },
            Scrutinee::Result(t, e) => match (path.len(), &*last.text) {
                (1, "Ok") => Some((0, vec![t.clone()])),
                (1, "Err") => Some((1, vec![e.clone()])),
                _ => {
                    self.err(Diag::error(
                        "MAT002",
                        "the cases of `Result` are `Ok(x)` and `Err(e)`",
                        span,
                    ));
                    None
                }
            },
            Scrutinee::Union { id, args, variants } => {
                let qual = self.qualified(*id);
                let named = match path.len() {
                    2 => Some(self.r.lookup(None, &path[0])),
                    3 => Some(self.r.lookup(Some(&path[0]), &path[1])),
                    _ => None,
                };
                match named {
                    Some(Found::Sym(found)) if found == *id => {}
                    Some(Found::ModuleError) => return None,
                    Some(_) => {
                        let msg =
                            format!("this pattern names a different type; the value is a `{qual}`");
                        self.err(Diag::error("MAT002", msg, span));
                        return None;
                    }
                    // A bare variant name. Report it, but still count the case as covered
                    // when the variant exists, so one mistake gives one error.
                    None if path.len() == 1 && variants.iter().any(|(n, _)| **n == *last.text) => {
                        let full = format!("{qual}.{}", last.text);
                        let msg = format!("write the union name in the pattern: `{full}`");
                        let fix = Repair::new(
                            "qualify_pattern",
                            format!("Write `{full}`"),
                            vec![Edit::def(last.span, full)],
                        );
                        self.err(Diag::error("MAT005", msg, span).repair(fix));
                    }
                    None => {
                        let msg = format!("this pattern does not name a case of `{qual}`");
                        self.err(Diag::error("MAT002", msg, span));
                        return None;
                    }
                }
                match variants.iter().position(|(n, _)| **n == *last.text) {
                    Some(i) => Some((i, variants[i].1.iter().map(|t| subst(t, args)).collect())),
                    None => {
                        let msg = format!("union `{qual}` has no variant `{}`", last.text);
                        let mut d = Diag::error("MAT002", msg, last.span);
                        if let Some(s) = suggest(&last.text, variants.iter().map(|(n, _)| &**n)) {
                            d = d.repair(replace_repair(last.span, s));
                        }
                        self.err(d);
                        None
                    }
                }
            }
        }
    }

    /// Where to insert new match arms before the closing `}` at `close`, and the
    /// indentation of that `}`. Arms go on their own lines.
    fn arm_insertion(&self, close: u32) -> (usize, &'a str, bool) {
        let text = self.text;
        let close = (close as usize).min(text.len());
        let line_start = text[..close].rfind('\n').map_or(0, |i| i + 1);
        let line = &text[line_start..];
        let indent = &line[..line.len() - line.trim_start().len()];
        if text[line_start..close].trim().is_empty() {
            (line_start, indent, false)
        } else {
            (close, indent, true)
        }
    }

    /// Fast path for exhaustive, non-redundant 1-column flat matches: every arm (except an
    /// optional final wildcard `_`) matches a distinct constructor of a finite type with
    /// wildcard/binding payloads, covering every case with no duplicates.
    fn flat_match_ok(&mut self, pats: &[Pat], pat_ty: &Ty) -> bool {
        let n_cases = match pat_ty {
            Ty::Bool | Ty::Option(_) | Ty::Result(..) => 2,
            Ty::Named(id, _) => match self.r.iface(*id) {
                Some(Iface::Union { variants, .. })
                    if !variants.is_empty() && variants.len() <= 64 =>
                {
                    variants.len()
                }
                _ => return false,
            },
            _ => return false,
        };
        if pats.is_empty() || pats.len() > n_cases {
            return false;
        }
        let full = if n_cases == 64 {
            u64::MAX
        } else {
            (1u64 << n_cases) - 1
        };
        let mut seen: u64 = 0;
        for (i, p) in pats.iter().enumerate() {
            match p {
                Pat::Ctor(c, args)
                    if *c < n_cases && args.iter().all(|a| matches!(a, Pat::Any)) =>
                {
                    let bit = 1u64 << *c;
                    if seen & bit != 0 {
                        return false;
                    }
                    seen |= bit;
                }
                Pat::Any if i + 1 == pats.len() && seen != full => return true,
                _ => return false,
            }
        }
        seen == full
    }

    fn match_stmt(&mut self, scrut: ExprId, arms: &'a [Arm], close: Span, span: Span) -> Exit {
        let pat_ty = self.match_scrutinee(scrut);
        let before_all = self.snapshot_linear();
        let mut falling_state: Option<Vec<Option<Span>>> = None;
        let mut pats = Vec::with_capacity(arms.len());
        let mut pattern_errors = false;
        let mut exit: Option<Exit> = None;
        for arm in arms {
            self.restore_linear(&before_all);
            let mark = self.locals.len();
            let before = self.r.diags.len();
            pats.push(self.check_pattern(&arm.pat, &pat_ty));
            pattern_errors |= self.r.diags.len() != before;
            let e = self.block(&arm.body);
            exit = Some(exit.map_or(e, |x| x.either(e)));
            self.drop_locals_with(mark, e != Exit::Falls);
            if e == Exit::Falls && self.locals.linear_count > 0 {
                let after = self.snapshot_linear();
                if let Some(prev) = &falling_state {
                    self.reconcile_linear_branches(prev, &after, arm.pat.span);
                    falling_state = Some(self.snapshot_linear());
                } else {
                    falling_state = Some(after);
                }
            }
        }
        if let Some(final_state) = &falling_state {
            self.restore_linear(final_state);
        }
        if !pattern_errors && !self.match_budget.spent() && self.flat_match_ok(&pats, &pat_ty) {
            return exit.unwrap_or(Exit::Falls);
        }
        let rows: Vec<Vec<Pat>> = pats.into_iter().map(|p| vec![p]).collect();
        let spans: Vec<Span> = arms.iter().map(|a| a.pat.span).collect();
        if self.match_coverage(&rows, &spans, pat_ty, pattern_errors, Some(close), span) {
            return Exit::Falls;
        }
        exit.unwrap_or(Exit::Falls)
    }

    /// `match x { p => value ... }` used as a value. The arms' types follow the rule for
    /// `if` values: an expected type, or else the first arm's type.
    fn match_expr(
        &mut self,
        scrut: ExprId,
        arms: &'a [(Pattern, ExprId)],
        span: Span,
        expected: Option<&Ty>,
    ) -> Ty {
        let pat_ty = self.match_scrutinee(scrut);
        let mut pats = Vec::with_capacity(arms.len());
        let mut pattern_errors = false;
        let mut types = Arms::new(expected);
        for (pat, value) in arms {
            let mark = self.locals.len();
            let before = self.r.diags.len();
            pats.push(self.check_pattern(pat, &pat_ty));
            pattern_errors |= self.r.diags.len() != before;
            self.arm(&mut types, *value);
            self.drop_locals(mark);
        }
        if pattern_errors || self.match_budget.spent() || !self.flat_match_ok(&pats, &pat_ty) {
            let rows: Vec<Vec<Pat>> = pats.into_iter().map(|p| vec![p]).collect();
            let spans: Vec<Span> = arms.iter().map(|(p, _)| p.span).collect();
            self.match_coverage(&rows, &spans, pat_ty, pattern_errors, None, span);
        }
        self.arms_type(types, "arm", span)
    }

    /// Checks the value a `match` inspects, and returns the type its patterns match:
    /// `Ty::Error` when it cannot be matched.
    fn match_scrutinee(&mut self, scrut: ExprId) -> Ty {
        let st = self.expr(scrut, None);
        let matchable = match &st {
            Ty::Error | Ty::Bool | Ty::Text | Ty::Int(_) | Ty::Option(_) | Ty::Result(..) => true,
            Ty::Named(..) => !matches!(self.scrutinee(st.clone()), Scrutinee::Other),
            _ => false,
        };
        if !matchable {
            let msg = format!(
                "cannot match on `{}`; `match` works on unions, `Option`, `Result`, `Bool`, integers, and `Text`",
                self.show(&st)
            );
            self.err(Diag::error("MAT002", msg, self.ex(scrut).span));
            return Ty::Error;
        }
        st
    }

    /// Reports arms that never run (MAT003) and missing values (MAT001, with a repair
    /// that adds arms when `close` is the statement's closing brace). Returns whether
    /// values are missing.
    fn match_coverage(
        &mut self,
        rows: &[Vec<Pat>],
        spans: &[Span],
        pat_ty: Ty,
        pattern_errors: bool,
        close: Option<Span>,
        span: Span,
    ) -> bool {
        if pattern_errors || pat_ty == Ty::Error {
            return false;
        }
        let span_start = span.start as usize;
        if self.match_budget.spent() {
            self.err(Diag::error(
                "MAT006",
                DEF_COMPLEX_MSG,
                Span::new(span_start, span_start + 5),
            ));
            return false;
        }
        let tys = [pat_ty];
        let mut budget = std::mem::take(&mut self.match_budget);
        let coverage = {
            let mut cases_of = |t: &Ty| self.cases_of(t);
            let mut cov = Coverage::with_budget(&mut cases_of, &mut budget);
            let mut redundant = Vec::new();
            let mut result = Ok(());
            for i in 0..rows.len() {
                match cov.useful(&rows[..i], &rows[i], &tys) {
                    Ok(true) => {}
                    Ok(false) => redundant.push(i),
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
            }
            result
                .and_then(|()| cov.missing(rows, &tys, REPAIR_ARMS + 1))
                .map(|missing| (redundant, missing))
        };
        self.match_budget = budget;
        let (redundant, missing) = match coverage {
            Ok(found) => found,
            Err(e) => {
                let msg = match e {
                    TooComplex::Match => MATCH_COMPLEX_MSG,
                    TooComplex::Definition => DEF_COMPLEX_MSG,
                };
                self.err(Diag::error(
                    "MAT006",
                    msg,
                    Span::new(span_start, span_start + 5),
                ));
                return false;
            }
        };
        for i in redundant {
            self.err(Diag::error(
                "MAT003",
                "this case is already covered",
                spans[i],
            ));
        }
        if missing.is_empty() {
            return false;
        }
        let names: Vec<String> = missing.iter().map(|w| w[0].text()).collect();
        // More missing values than the repair lists: it ends with `_`, so applying it
        // always completes the match.
        let truncated = names.len() > REPAIR_ARMS;
        let arms: Vec<&str> = if truncated {
            names[..REPAIR_ARMS]
                .iter()
                .map(String::as_str)
                .chain(["_"])
                .collect()
        } else {
            names.iter().map(String::as_str).collect()
        };
        let shown = names.len().min(SHOWN_MISSING);
        let mut msg = format!("`match` does not cover: {}", names[..shown].join(", "));
        if truncated {
            msg.push_str(", and more");
        } else if names.len() > shown {
            msg.push_str(&format!(", and {} more", names.len() - shown));
        }
        let mut d = Diag::error(
            "MAT001",
            msg,
            Span::new(span.start as usize, span.start as usize + 5),
        );
        let Some(close) = close else {
            // A `match` value's arms need values, which no repair can choose.
            self.err(d.note("add an arm for each, or `_ => value`"));
            return true;
        };
        let (at, indent, needs_newline) = self.arm_insertion(close.start);
        let arm_indent = format!("{indent}  ");
        let mut text = String::new();
        if needs_newline {
            text.push('\n');
        }
        for name in &arms {
            text.push_str(&format!("{arm_indent}{name} => {{\n{arm_indent}}}\n"));
        }
        if needs_newline {
            text.push_str(indent);
        }
        let fix = Repair::new(
            "add_match_arms",
            format!("Add arms for {}", arms.join(", ")),
            vec![Edit::def(Span::new(at, at), text)],
        );
        d = d.repair(fix);
        self.err(d);
        true
    }

    /// Checks `pat` against a value of type `t`, binds its names, and returns it reduced
    /// for coverage. A pattern with an error becomes `Pat::Any`.
    fn check_pattern(&mut self, pat: &'a Pattern, t: &Ty) -> Pat {
        let span = pat.span;
        match &pat.kind {
            PatKind::Wild => Pat::Any,
            PatKind::Or(alts) => {
                let mut out = Vec::with_capacity(alts.len());
                for alt in alts {
                    if let Some(name) = alt.binds().first() {
                        let msg = format!(
                            "a pattern with `|` cannot bind `{}`; write one arm for each alternative",
                            name.text
                        );
                        self.err(Diag::error("MAT007", msg, name.span));
                        return Pat::Any;
                    }
                    out.push(self.check_pattern(alt, t));
                }
                Pat::Or(out)
            }
            PatKind::Bind(n) => {
                self.ann.bindings.insert(n.span.start, t.clone());
                self.bind(n, t.clone(), false, None, None);
                Pat::Any
            }
            PatKind::Bool(b) => match t {
                Ty::Bool => Pat::Ctor(usize::from(*b), Vec::new()),
                _ => self.pattern_mismatch(t, span),
            },
            PatKind::Text(s) => match t {
                Ty::Text => Pat::Lit(Lit::Text(TextLit::new(s))),
                _ => self.pattern_mismatch(t, span),
            },
            PatKind::Int { value, negative } => match t {
                Ty::Int(k) => {
                    let fits = if *negative {
                        k.signed() && *value <= k.max() + 1
                    } else {
                        *value <= k.max()
                    };
                    if !fits {
                        let sign = if *negative { "-" } else { "" };
                        let msg = format!("literal `{sign}{value}` does not fit in `{}`", k.name());
                        self.err(Diag::error("TYP010", msg, span));
                        return Pat::Any;
                    }
                    // The run-time value: a `U64` above `i64::MAX` is its bit pattern.
                    let v = if *negative {
                        (*value as i128).wrapping_neg() as i64
                    } else {
                        *value as i64
                    };
                    Pat::Lit(Lit::Int(v))
                }
                _ => self.pattern_mismatch(t, span),
            },
            PatKind::Ctor { path, args } => {
                let sc = self.scrutinee(t.clone());
                let case = match &sc {
                    Scrutinee::Unknown => None,
                    Scrutinee::Other => {
                        self.pattern_mismatch(t, span);
                        None
                    }
                    _ => self.pattern_case(&sc, path, span),
                };
                let Some((idx, tys)) = case else {
                    for a in args {
                        self.check_pattern(a, &Ty::Error);
                    }
                    return Pat::Any;
                };
                self.ann.patterns.insert(span.start, idx as u16);
                if args.len() != tys.len() {
                    let msg = format!(
                        "this case has {} value(s), but the pattern has {}",
                        tys.len(),
                        args.len()
                    );
                    self.err(Diag::error("MAT004", msg, span));
                }
                let mut sub: Vec<Pat> = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| self.check_pattern(a, tys.get(i).unwrap_or(&Ty::Error)))
                    .collect();
                sub.resize(tys.len(), Pat::Any);
                Pat::Ctor(idx, sub)
            }
        }
    }

    fn pattern_mismatch(&mut self, t: &Ty, span: Span) -> Pat {
        if *t != Ty::Error {
            let msg = format!(
                "this pattern cannot match a value of type `{}`",
                self.show(t)
            );
            self.err(Diag::error("MAT002", msg, span));
        }
        Pat::Any
    }

    /// The cases of `t` in the order `pattern_case` numbers them, or `None` for a type
    /// whose values cannot be listed.
    fn cases_of(&mut self, t: &Ty) -> Option<Vec<Case>> {
        let case = |name: &str, fields: Vec<Ty>| Case {
            name: name.to_string(),
            fields,
        };
        match t {
            Ty::Bool => Some(vec![case("false", Vec::new()), case("true", Vec::new())]),
            Ty::Option(x) => Some(vec![
                case("Some", vec![(**x).clone()]),
                case("None", Vec::new()),
            ]),
            Ty::Result(a, b) => Some(vec![
                case("Ok", vec![(**a).clone()]),
                case("Err", vec![(**b).clone()]),
            ]),
            Ty::Named(..) => match self.scrutinee(t.clone()) {
                Scrutinee::Union { id, args, variants } => {
                    let q = self.qualified(id);
                    Some(
                        variants
                            .iter()
                            .map(|(n, fields)| {
                                case(
                                    &format!("{q}.{n}"),
                                    fields.iter().map(|f| subst(f, &args)).collect(),
                                )
                            })
                            .collect(),
                    )
                }
                _ => None,
            },
            _ => None,
        }
    }
}
