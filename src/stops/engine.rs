//! The engine: one pass over a checked function body that keeps, at each program point,
//! facts about its integers and lengths, and decides each site from them.
//!
//! The facts:
//!
//! - A `Zone` (`zone.rs`): for each pair of terms, an upper bound of their difference.
//!   A term is an integer local, the length of a list, bytes, text, or map local, or
//!   zero. Integers never wrap, so a term is a mathematical integer.
//! - A value that is not in a local (the value of an expression) is an `AVal`. An
//!   integer is an `AInt`: a range, and bounds `value <= term + k` and `value >= term +
//!   k`. A container has a length, which is an `AInt`, and, for a list of integers, a
//!   range that holds every element. An `Option` or a `Result` has the `AVal` of each
//!   case's value. A function value may be a named function.
//! - A local that is not an integer or a container (an `Option`, say) keeps its `AVal`
//!   in `State::shapes`. Nothing is kept about a record's fields or about the elements
//!   of a list in the heap beyond the one range: there is no heap model.
//!
//! Where facts come from: the `requires` of the function (assumed, in order), the
//! conditions of `if`, `while`, and `match` on the path, the check of each site (after
//! `items[i]`, `i` is inside `items`, because the run stopped otherwise), the
//! `requires` and `ensures` of a function called (its `ensures` is a fact about the
//! result because the run still checks it), the type of each value, and the table of
//! the prelude (`facts.rs`).
//!
//! A bound names a term by its slot and the slot's generation. Every assignment to a
//! local and every end of a scope gives the slot a new generation, so a bound made
//! before is never read as a bound on the new value.
//!
//! Loops: the loop head starts as the state before the loop. Each pass runs the
//! condition and the body from the head and joins the result with the state before the
//! loop. When that is within the head, the head holds on every pass and the sites are
//! decided from it. Otherwise the head becomes the join (after the first pass) or is
//! widened (after the later ones): every bound the pass did not keep is dropped for
//! good. After `MAX_PASSES` passes without a stable head, the head is the state before
//! the loop without any fact about a local the loop assigns, which holds on every pass
//! by construction. Sites are recorded only in the pass over the final head.
//!
//! The bound on work: `BUDGET` expressions and statements per definition, counting
//! every pass, and `MAX_TERMS` terms at once. Past the first, every site not yet
//! decided is `open`. Past the second, a local gets no term: it is known by its range
//! when it was last assigned.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::ast::*;
use crate::check::{Annotations, Iface, IntKind, ModuleId, Res, SymbolId, Ty, subst};
use crate::span::Span;
use crate::store::Workspace;

use super::facts::{self, Base, Check, Elem, Gives, Lin, Num, Row};
use super::zone::{INF, ZERO, Zone};
use super::{ANY_REQUIRES, Kind, Site, Verdict, mutant};

/// The most terms a function's facts hold at once, zero included.
pub(super) const MAX_TERMS: usize = 48;
/// The most passes over a loop before its head is taken without iteration.
pub(super) const MAX_PASSES: usize = 6;
/// The most expressions and statements the engine reads for one definition.
pub(super) const BUDGET: u64 = 200_000;
/// The most bounds of each direction an integer value keeps.
const MAX_BOUNDS: usize = 4;
/// The most `Bool` names read again one inside another (`const b = !a`, `const c = !b`):
/// each level is a level of recursion in `cond`. Past it a name says nothing.
const MAX_REREADS: u32 = 8;
/// The most distinct integer constants tracked in an `AInt::exact_set`.
const MAX_EXACT_SET: usize = 4;
/// The most `Bool` local constant values tracked per conjunctive state.
const MAX_BOOL_VALS: usize = 16;
/// The most explicitly-verified narrowing steps after widening reaches a post-fixpoint.
const MAX_NARROW: usize = 2;

/// The largest length of a list, bytes, text, or map. An allocation is at most
/// `isize::MAX` bytes (the rule of `std::alloc::Layout`), every element takes at least
/// one byte, and the allocation of a list, bytes, or text starts with a header of more
/// than 8 bytes (`value::layout::LIST_DATA`, `THIN_DATA`); a text's length in
/// characters is at most its length in bytes, and a map's entries take more than a
/// byte each. So a length plus a number up to 8 does not overflow `I64`.
pub(super) const MAX_LEN: i128 = i64::MAX as i128 - 8;

/// `value <= term + k` or `value >= term + k`, for the term in `slot` while the slot
/// has this generation.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bound {
    slot: u16,
    generation: u32,
    k: i128,
}

/// What is known about an integer value. `lo > hi` means no value: the code that
/// would make it is never reached.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AInt {
    lo: i128,
    hi: i128,
    lows: Vec<Bound>,
    ups: Vec<Bound>,
    /// When `Some`, the integer is known to be one of these `2..=MAX_EXACT_SET` sorted,
    /// distinct constants (a singleton constant uses `lo == hi` with `exact_set: None`).
    exact_set: Option<Box<[i128]>>,
}

impl AInt {
    fn constant(c: i128) -> AInt {
        AInt::range(c, c)
    }

    fn range(lo: i128, hi: i128) -> AInt {
        AInt {
            lo,
            hi,
            lows: Vec::new(),
            ups: Vec::new(),
            exact_set: None,
        }
    }

    fn any() -> AInt {
        AInt::range(-INF, INF)
    }

    /// No value at all: the elements of an empty list.
    fn none() -> AInt {
        AInt::range(INF, -INF)
    }

    fn is_none(&self) -> bool {
        self.lo > self.hi
    }

    fn as_constant(&self) -> Option<i128> {
        (self.lo == self.hi && self.lo.abs() < INF).then_some(self.lo)
    }

    fn plus(&self, c: i128) -> AInt {
        if self.is_none() {
            return self.clone();
        }
        let shift = |b: &Bound| Bound { k: b.k + c, ..*b };
        AInt {
            lo: add_lo(self.lo, c),
            hi: add_hi(self.hi, c),
            lows: self.lows.iter().map(shift).collect(),
            ups: self.ups.iter().map(shift).collect(),
            exact_set: None,
        }
    }

    fn clamp(mut self, lo: i128, hi: i128) -> AInt {
        if self.is_none() {
            return self;
        }
        self.lo = self.lo.max(lo);
        self.hi = self.hi.min(hi);
        if let Some(xs) = self.exact_set.take() {
            let kept: Vec<i128> = xs
                .iter()
                .copied()
                .filter(|&x| x >= self.lo && x <= self.hi)
                .collect();
            match kept.as_slice() {
                [] => return AInt::none(),
                [c] => {
                    self.lo = *c;
                    self.hi = *c;
                }
                _ => {
                    self.lo = kept[0];
                    self.hi = *kept.last().expect("non-empty");
                    self.exact_set = Some(kept.into_boxed_slice());
                }
            }
        }
        self
    }
}

/// Unions the finite constant sets of `a` and `b` when both are finite and their union
/// has `2..=MAX_EXACT_SET` distinct elements.
fn union_exact(a: &AInt, b: &AInt) -> Option<Box<[i128]>> {
    let mut vals: Vec<i128> = Vec::new();
    for x in [a, b] {
        if let Some(c) = x.as_constant() {
            vals.push(c);
        } else if let Some(xs) = &x.exact_set {
            vals.extend_from_slice(xs);
        } else {
            return None;
        }
    }
    vals.sort_unstable();
    vals.dedup();
    (vals.len() >= 2 && vals.len() <= MAX_EXACT_SET).then(|| vals.into_boxed_slice())
}

fn add_lo(a: i128, b: i128) -> i128 {
    if a <= -INF || b <= -INF {
        -INF
    } else {
        (a + b).max(-INF)
    }
}

fn add_hi(a: i128, b: i128) -> i128 {
    if a >= INF || b >= INF {
        INF
    } else {
        (a + b).min(INF)
    }
}

fn push(list: &mut Vec<Bound>, b: Bound) {
    if list.len() < MAX_BOUNDS && b.k.abs() < INF {
        list.push(b);
    }
}

/// The range of an integer type.
fn range_of(k: IntKind) -> (i128, i128) {
    let (lo, hi) = match k {
        IntKind::I32 => (i32::MIN as i128, i32::MAX as i128),
        IntKind::I64 => (i64::MIN as i128, i64::MAX as i128),
        IntKind::U8 => (0, u8::MAX as i128),
        IntKind::U32 => (0, u32::MAX as i128),
        IntKind::U64 => (0, u64::MAX as i128),
    };
    let (high, low) = match k {
        IntKind::U8 => (51, 0),
        IntKind::I32 => (52, 56),
        IntKind::U32 => (53, 0),
        IntKind::U64 => (54, 0),
        IntKind::I64 => (55, 57),
    };
    (
        if low != 0 && mutant(low) { lo + 1 } else { lo },
        if mutant(high) { hi - 1 } else { hi },
    )
}

/// What is known about a value.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum AVal {
    /// Nothing but the type.
    Top,
    /// No value: the value of a case that the value is known not to be.
    Never,
    Int(AInt),
    /// A list, bytes, text, or map: its length and, for a list of integers, a range
    /// that holds every element.
    Seq {
        len: AInt,
        elem: Option<Box<AInt>>,
    },
    /// An `Option`: the value of `Some`.
    Opt(Box<AVal>),
    /// A `Result`: the values of `Ok` and `Err`.
    Res(Box<AVal>, Box<AVal>),
    /// An immutable record: the abstract values of its fields in declaration order.
    Rec(Vec<AVal>),
    /// A named function.
    Func(SymbolId),
    /// A function value written in place. It has no `requires`.
    Lambda,
}

/// The most fields a record abstract value tracks per value.
const MAX_REC_FIELDS: usize = 16;

fn is_seq(t: &Ty) -> bool {
    matches!(t, Ty::List(_) | Ty::Bytes | Ty::Text | Ty::Map(..))
}

fn int_list(t: &Ty) -> bool {
    matches!(t, Ty::List(e) if matches!(**e, Ty::Int(_)))
}

/// What the type alone says about a value.
fn top_of(t: &Ty) -> AVal {
    match t {
        Ty::Int(k) => {
            let (lo, hi) = range_of(*k);
            AVal::Int(AInt::range(lo, hi))
        }
        Ty::List(e) => AVal::Seq {
            len: AInt::range(0, MAX_LEN),
            elem: match &**e {
                Ty::Int(k) => {
                    let (lo, hi) = range_of(*k);
                    Some(Box::new(AInt::range(lo, hi)))
                }
                _ => None,
            },
        },
        Ty::Bytes | Ty::Text | Ty::Map(..) => AVal::Seq {
            len: AInt::range(0, MAX_LEN),
            elem: None,
        },
        Ty::Option(x) => AVal::Opt(Box::new(top_of(x))),
        Ty::Result(a, b) => AVal::Res(Box::new(top_of(a)), Box::new(top_of(b))),
        _ => AVal::Top,
    }
}

fn len_of(v: &AVal) -> AInt {
    match v {
        AVal::Seq { len, .. } => len.clone().clamp(0, MAX_LEN),
        _ => AInt::range(0, MAX_LEN),
    }
}

fn elem_of(v: &AVal) -> Option<AInt> {
    match v {
        AVal::Seq { elem, .. } => elem.as_deref().cloned(),
        _ => None,
    }
}

fn join_int(a: &AInt, b: &AInt) -> AInt {
    if a.is_none() {
        return b.clone();
    }
    if b.is_none() {
        return a.clone();
    }
    let both = |x: &[Bound], y: &[Bound], pick: fn(i128, i128) -> i128| -> Vec<Bound> {
        x.iter()
            .filter_map(|p| {
                y.iter()
                    .find(|q| q.slot == p.slot && q.generation == p.generation)
                    .map(|q| Bound {
                        k: pick(p.k, q.k),
                        ..*p
                    })
            })
            .collect()
    };
    AInt {
        lo: a.lo.min(b.lo),
        hi: a.hi.max(b.hi),
        lows: both(&a.lows, &b.lows, i128::min),
        ups: both(&a.ups, &b.ups, i128::max),
        exact_set: union_exact(a, b),
    }
}

fn join_val(a: &AVal, b: &AVal) -> AVal {
    match (a, b) {
        (AVal::Never, x) | (x, AVal::Never) => x.clone(),
        (AVal::Int(x), AVal::Int(y)) => AVal::Int(join_int(x, y)),
        (AVal::Seq { len: l1, elem: e1 }, AVal::Seq { len: l2, elem: e2 }) => AVal::Seq {
            len: join_int(l1, l2),
            elem: match (e1, e2) {
                (Some(x), Some(y)) => Some(Box::new(join_int(x, y))),
                _ => None,
            },
        },
        (AVal::Opt(x), AVal::Opt(y)) => AVal::Opt(Box::new(join_val(x, y))),
        (AVal::Res(a1, b1), AVal::Res(a2, b2)) => {
            AVal::Res(Box::new(join_val(a1, a2)), Box::new(join_val(b1, b2)))
        }
        (AVal::Rec(xs), AVal::Rec(ys)) if xs.len() == ys.len() => {
            let fs: Vec<AVal> = xs.iter().zip(ys).map(|(x, y)| join_val(x, y)).collect();
            if fs.iter().all(|f| *f == AVal::Top) {
                AVal::Top
            } else {
                AVal::Rec(fs)
            }
        }
        (AVal::Func(x), AVal::Func(y)) if x == y => AVal::Func(*x),
        (AVal::Lambda, AVal::Lambda) => AVal::Lambda,
        _ => AVal::Top,
    }
}

/// Whether `a` says at least what `b` says.
fn int_within(a: &AInt, b: &AInt) -> bool {
    if a.is_none() {
        return true;
    }
    if b.is_none() {
        return false;
    }
    let has = |mine: &[Bound], q: &Bound, tighter: fn(i128, i128) -> bool| {
        mine.iter()
            .any(|p| p.slot == q.slot && p.generation == q.generation && tighter(p.k, q.k))
    };
    let exact_ok = match &b.exact_set {
        None => true,
        Some(bs) => {
            if let Some(c) = a.as_constant() {
                bs.binary_search(&c).is_ok()
            } else if let Some(as_) = &a.exact_set {
                as_.iter().all(|c| bs.binary_search(c).is_ok())
            } else {
                false
            }
        }
    };
    a.lo >= b.lo
        && a.hi <= b.hi
        && exact_ok
        && b.lows.iter().all(|q| has(&a.lows, q, |p, q| p >= q))
        && b.ups.iter().all(|q| has(&a.ups, q, |p, q| p <= q))
}

fn val_within(a: &AVal, b: &AVal) -> bool {
    match (a, b) {
        (_, AVal::Top) | (AVal::Never, _) => true,
        (AVal::Int(x), AVal::Int(y)) => int_within(x, y),
        (AVal::Seq { len: l1, elem: e1 }, AVal::Seq { len: l2, elem: e2 }) => {
            int_within(l1, l2)
                && match (e1, e2) {
                    (_, None) => true,
                    (Some(x), Some(y)) => int_within(x, y),
                    (None, Some(_)) => false,
                }
        }
        (AVal::Opt(x), AVal::Opt(y)) => val_within(x, y),
        (AVal::Res(a1, b1), AVal::Res(a2, b2)) => val_within(a1, a2) && val_within(b1, b2),
        (AVal::Rec(xs), AVal::Rec(ys)) if xs.len() == ys.len() => {
            xs.iter().zip(ys).all(|(x, y)| val_within(x, y))
        }
        _ => a == b,
    }
}

/// The facts at one program point. Branches share immutable shapes and
/// call origins. An assignment replaces only the entry for its local.
#[derive(Clone, Debug)]
struct State {
    zone: Zone,
    /// What is known about each local that has no term, and the element range of each
    /// list local, by the local's id.
    shapes: BTreeMap<u32, Rc<AVal>>,
    /// `term != c`, which a zone cannot hold: the slot, its generation, and `c`.
    apart: BTreeSet<(u16, u32, i128)>,
    /// Active proved-lemma postconditions for pure calls in this frame.
    lemma_facts: Vec<LemmaFact>,
    /// Locals known in this state to equal a pure call `target(args)`, by `Local::id`.
    call_origins: BTreeMap<u32, Rc<CallOrigin>>,
    /// Known constant values of `Bool` locals (`Local::id -> bool`).
    bool_vals: BTreeMap<u32, bool>,
    /// Optional 2-way partition of this state by a single live `Bool` local `id`:
    /// `Some((id, (state_when_false, state_when_true)))`.
    /// Invariants:
    /// - Neither sub-state has a nested `split`, and neither is dead.
    /// - `state_when_false.bool_vals.get(&id) == Some(&false)` and
    ///   `state_when_true.bool_vals.get(&id) == Some(&true)`.
    /// - The outer fields are always the flat join of the two sub-states, so reading
    ///   them or dropping `split` is always a sound over-approximation.
    split: Option<(u32, Box<(State, State)>)>,
}

/// The most `term != c` facts a state keeps.
const MAX_APART: usize = 32;
/// The deepest chain of `lemma` proofs checked recursively.
const MAX_LEMMA_DEPTH: usize = 8;
/// The most proved-lemma facts and pure-call origins kept per state.
const MAX_LEMMA_FACTS: usize = 16;

/// One argument value paired with its caller-frame local identity `(local.id, version)`
/// when the argument was a local name (so non-integer values such as lists and records
/// can be matched identically while unchanged).
#[derive(Clone, Debug, PartialEq)]
struct LemmaArg {
    val: AVal,
    local: Option<(u32, u32)>,
}

/// How a single-callee proved `law` constrains its pure function call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LemmaCallForm {
    /// `const r = target(...); return <pred>` where `let_stmt` is the index of the
    /// `Stmt::Let` in `lemma_sym`'s body.
    Bound { let_stmt: usize, pred: ExprId },
    /// `return target(...) <op> <other>` or `return <other> <op> target(...)`.
    Compare {
        op: BinOp,
        other: ExprId,
        call_on_left: bool,
    },
}

/// A proved postcondition of a pure function call `target(target_args)` imported into a
/// state by a `lemma` statement.
#[derive(Clone, Debug, PartialEq)]
struct LemmaFact {
    lemma_sym: SymbolId,
    target: SymbolId,
    lemma_args: Vec<LemmaArg>,
    target_args: Vec<LemmaArg>,
    form: LemmaCallForm,
}

/// A local known in the current state to equal the result of a pure call `target(args)`.
#[derive(Clone, Debug, PartialEq)]
struct CallOrigin {
    target: SymbolId,
    args: Vec<LemmaArg>,
}

/// The conclusion extracted from a proved `law` body.
enum LemmaConclusion {
    PurePred(ExprId),
    Call {
        target: SymbolId,
        call_args: Vec<ExprId>,
        form: LemmaCallForm,
    },
}

impl State {
    fn new() -> State {
        State {
            zone: Zone::new(),
            shapes: BTreeMap::new(),
            apart: BTreeSet::new(),
            lemma_facts: Vec::new(),
            call_origins: BTreeMap::new(),
            bool_vals: BTreeMap::new(),
            split: None,
        }
    }

    fn dead() -> State {
        let mut s = State::new();
        s.zone.kill();
        s
    }

    fn is_dead(&self) -> bool {
        self.zone.is_dead()
    }

    fn kill(&mut self) {
        self.zone.kill();
        self.split = None;
    }

    /// Drops any boolean-flag partition, reverting to the sound outer flat join.
    fn flatten(&mut self) {
        self.split = None;
    }

    /// Builds a partitioned state on `flag_id` from `(sf, st)` while enforcing every
    /// invariant of `State::split`. Collapses cleanly when either branch is dead or
    /// `flag_id` no longer distinguishes them.
    fn make_split(flag_id: u32, mut sf: State, mut st: State) -> State {
        sf.split = None;
        st.split = None;
        if sf.is_dead() {
            return st;
        }
        if st.is_dead() {
            return sf;
        }
        if sf.bool_vals.get(&flag_id) != Some(&false) || st.bool_vals.get(&flag_id) != Some(&true) {
            sf.join_flat(&st);
            return sf;
        }
        let mut flat = sf.clone();
        flat.join_flat(&st);
        flat.split = Some((flag_id, Box::new((sf, st))));
        flat
    }

    fn set_bool(&mut self, id: u32, val: bool) {
        if self.is_dead() {
            return;
        }
        if let Some((flag_id, mut pair)) = self.split.take() {
            if flag_id == id {
                // Reassigning the split flag itself collapses the partition to the flat
                // join, where the new constant value holds uniformly.
                if self.bool_vals.len() < MAX_BOOL_VALS || self.bool_vals.contains_key(&id) {
                    self.bool_vals.insert(id, val);
                } else {
                    self.bool_vals.remove(&id);
                }
            } else {
                pair.0.set_bool(id, val);
                pair.1.set_bool(id, val);
                *self = State::make_split(flag_id, pair.0, pair.1);
            }
            return;
        }
        if self.bool_vals.len() < MAX_BOOL_VALS || self.bool_vals.contains_key(&id) {
            self.bool_vals.insert(id, val);
        }
    }

    fn forget_slot(&mut self, slot: u16) {
        self.zone.forget(slot as usize);
        if let Some((_, pair)) = &mut self.split {
            pair.0.zone.forget(slot as usize);
            pair.1.zone.forget(slot as usize);
        }
    }

    fn add_zone(&mut self, a: usize, b: usize, c: i128) {
        if self.is_dead() {
            return;
        }
        if let Some((flag_id, mut pair)) = self.split.take() {
            pair.0.zone.add(a, b, c);
            pair.1.zone.add(a, b, c);
            *self = State::make_split(flag_id, pair.0, pair.1);
            return;
        }
        self.zone.add(a, b, c);
    }

    fn shift_zone(&mut self, a: usize, c: i128) {
        if self.is_dead() {
            return;
        }
        if let Some((flag_id, mut pair)) = self.split.take() {
            pair.0.zone.shift(a, c);
            pair.1.zone.shift(a, c);
            *self = State::make_split(flag_id, pair.0, pair.1);
            return;
        }
        self.zone.shift(a, c);
    }

    fn remove_local(&mut self, id: u32) {
        if let Some((flag_id, mut pair)) = self.split.take() {
            if flag_id == id {
                self.shapes.remove(&id);
                self.call_origins.remove(&id);
                self.bool_vals.remove(&id);
            } else {
                pair.0.remove_local(id);
                pair.1.remove_local(id);
                *self = State::make_split(flag_id, pair.0, pair.1);
            }
            return;
        }
        self.shapes.remove(&id);
        self.call_origins.remove(&id);
        self.bool_vals.remove(&id);
    }

    fn join_flat(&mut self, other: &State) {
        self.split = None;
        if other.is_dead() {
            return;
        }
        if self.is_dead() {
            *self = other.clone();
            self.split = None;
            return;
        }
        self.zone.join(&other.zone);
        self.apart.retain(|a| other.apart.contains(a));
        self.lemma_facts.retain(|f| other.lemma_facts.contains(f));
        self.call_origins
            .retain(|id, o| other.call_origins.get(id) == Some(o));
        self.bool_vals
            .retain(|id, v| other.bool_vals.get(id) == Some(v));
        self.shapes.retain(|id, mine| {
            let Some(other) = other.shapes.get(id) else {
                return false;
            };
            let joined = join_val(mine, other);
            if joined == AVal::Top {
                return false;
            }
            if joined != **mine {
                *mine = Rc::new(joined);
            }
            true
        });
    }

    fn join(&mut self, other: &State) {
        if other.is_dead() {
            return;
        }
        if self.is_dead() {
            *self = other.clone();
            return;
        }
        match (self.split.take(), &other.split) {
            (Some((id1, mut sp)), Some((id2, op))) if id1 == *id2 => {
                sp.0.join_flat(&op.0);
                sp.1.join_flat(&op.1);
                *self = State::make_split(id1, sp.0, sp.1);
            }
            (Some((id, mut sp)), None) if other.bool_vals.get(&id) == Some(&false) => {
                sp.0.join_flat(other);
                *self = State::make_split(id, sp.0, sp.1);
            }
            (Some((id, mut sp)), None) if other.bool_vals.get(&id) == Some(&true) => {
                sp.1.join_flat(other);
                *self = State::make_split(id, sp.0, sp.1);
            }
            (None, Some((id, op))) if self.bool_vals.get(id) == Some(&false) => {
                let mut sf = self.clone();
                sf.join_flat(&op.0);
                *self = State::make_split(*id, sf, op.1.clone());
            }
            (None, Some((id, op))) if self.bool_vals.get(id) == Some(&true) => {
                let mut st = self.clone();
                st.join_flat(&op.1);
                *self = State::make_split(*id, op.0.clone(), st);
            }
            (None, None) => {
                let split_id =
                    self.bool_vals.iter().rev().find_map(|(&id, &v)| {
                        (other.bool_vals.get(&id) == Some(&!v)).then_some(id)
                    });
                if let Some(id) = split_id {
                    let (sf, st) = if self.bool_vals.get(&id) == Some(&false) {
                        (self.clone(), other.clone())
                    } else {
                        (other.clone(), self.clone())
                    };
                    *self = State::make_split(id, sf, st);
                } else {
                    self.join_flat(other);
                }
            }
            _ => {
                self.join_flat(other);
            }
        }
    }

    fn shape(&self, id: u32) -> Option<&AVal> {
        self.shapes.get(&id).map(Rc::as_ref)
    }

    fn set_shape(&mut self, id: u32, shape: AVal) {
        self.shapes.insert(id, Rc::new(shape));
    }

    fn widen_flat(&mut self, next: &State) {
        self.split = None;
        if next.is_dead() {
            return;
        }
        if self.is_dead() {
            *self = next.clone();
            self.split = None;
            return;
        }
        self.zone.widen(&next.zone);
        self.apart.retain(|a| next.apart.contains(a));
        self.lemma_facts.retain(|f| next.lemma_facts.contains(f));
        self.call_origins
            .retain(|id, o| next.call_origins.get(id) == Some(o));
        self.bool_vals
            .retain(|id, v| next.bool_vals.get(id) == Some(v));
        self.shapes
            .retain(|id, mine| next.shapes.get(id).is_some_and(|n| val_within(n, mine)));
    }

    fn widen(&mut self, next: &State) {
        if next.is_dead() {
            return;
        }
        if self.is_dead() {
            *self = next.clone();
            return;
        }
        match (self.split.take(), &next.split) {
            (Some((id1, mut sp)), Some((id2, np))) if id1 == *id2 => {
                sp.0.widen_flat(&np.0);
                sp.1.widen_flat(&np.1);
                *self = State::make_split(id1, sp.0, sp.1);
            }
            (None, Some((id, np))) if self.bool_vals.get(id) == Some(&false) => {
                let mut sf = self.clone();
                sf.widen_flat(&np.0);
                *self = State::make_split(*id, sf, np.1.clone());
            }
            (None, Some((id, np))) if self.bool_vals.get(id) == Some(&true) => {
                let mut st = self.clone();
                st.widen_flat(&np.1);
                *self = State::make_split(*id, np.0.clone(), st);
            }
            (Some((id, mut sp)), None) if next.bool_vals.get(&id) == Some(&false) => {
                sp.0.widen_flat(next);
                *self = State::make_split(id, sp.0, sp.1);
            }
            (Some((id, mut sp)), None) if next.bool_vals.get(&id) == Some(&true) => {
                sp.1.widen_flat(next);
                *self = State::make_split(id, sp.0, sp.1);
            }
            (None, None) => {
                let split_id = self
                    .bool_vals
                    .iter()
                    .rev()
                    .find_map(|(&id, &v)| (next.bool_vals.get(&id) == Some(&!v)).then_some(id));
                if let Some(id) = split_id {
                    let (sf, st) = if self.bool_vals.get(&id) == Some(&false) {
                        (self.clone(), next.clone())
                    } else {
                        (next.clone(), self.clone())
                    };
                    *self = State::make_split(id, sf, st);
                } else {
                    self.widen_flat(next);
                }
            }
            _ => {
                self.widen_flat(next);
            }
        }
    }

    fn within_flat(&self, other: &State) -> bool {
        if self.is_dead() {
            return true;
        }
        if other.is_dead() {
            return false;
        }
        self.zone.within(&other.zone)
            && other.apart.is_subset(&self.apart)
            && other
                .lemma_facts
                .iter()
                .all(|f| self.lemma_facts.contains(f))
            && other
                .call_origins
                .iter()
                .all(|(id, o)| self.call_origins.get(id) == Some(o))
            && other
                .bool_vals
                .iter()
                .all(|(id, v)| self.bool_vals.get(id) == Some(v))
            && other
                .shapes
                .iter()
                .all(|(id, b)| self.shapes.get(id).is_some_and(|a| val_within(a, b)))
    }

    fn within(&self, other: &State) -> bool {
        if self.is_dead() {
            return true;
        }
        if other.is_dead() {
            return false;
        }
        match (&self.split, &other.split) {
            (_, None) => match &self.split {
                Some((_, sp)) => sp.0.within_flat(other) && sp.1.within_flat(other),
                None => self.within_flat(other),
            },
            (Some((sid, sp)), Some((oid, op))) if sid == oid => {
                sp.0.within_flat(&op.0) && sp.1.within_flat(&op.1)
            }
            (None, Some((oid, op))) if self.bool_vals.get(oid) == Some(&false) => {
                self.within_flat(&op.0)
            }
            (None, Some((oid, op))) if self.bool_vals.get(oid) == Some(&true) => {
                self.within_flat(&op.1)
            }
            _ => false,
        }
    }
}

struct Local<'a> {
    name: &'a str,
    ty: Ty,
    /// The term of an integer's value or of a container's length.
    slot: Option<u16>,
    /// Per-field terms for a record local whose integer or container fields are read in
    /// the analysed frame, in declaration order (`None` for untracked fields).
    field_slots: Vec<Option<(u16, Ty)>>,
    id: u32,
    /// A new number at each assignment to the local, and before each loop that assigns
    /// it: what a `Bool` name was computed from is the same while this is.
    version: u32,
}

impl Local<'_> {
    fn all_slots(&self) -> impl Iterator<Item = u16> + '_ {
        self.slot.into_iter().chain(
            self.field_slots
                .iter()
                .filter_map(|s| s.as_ref().map(|(t, _)| *t)),
        )
    }
}

/// The local a name means at one point: its place in `Engine::locals`, its id, and its
/// version.
type Meant = (usize, u32, u32);

/// What a `Bool` name of a law was computed from (`Engine::bools`): the expression, and
/// each name the expression reads with the local it meant where the name was declared,
/// or `None` for a name that was no local there.
struct BoolDef<'a> {
    expr: ExprId,
    reads: Vec<(&'a str, Option<Meant>)>,
}

/// The definition whose expressions are being read: the one analysed, or a function
/// called, while its `requires` and `ensures` are read at the call.
#[derive(Clone, Copy)]
struct Frame<'a> {
    f: &'a FnDef,
    ann: &'a Annotations,
    text: &'a str,
    /// The first local of the frame. Names are looked up from here.
    base: usize,
}

#[derive(Default)]
struct Loop {
    breaks: Vec<State>,
    continues: Vec<State>,
}

/// What the passes over one site found.
struct Seen {
    what: String,
    reached: bool,
    proved: bool,
    fails: bool,
    condition: Option<String>,
    gave_up: bool,
    in_task: bool,
}

type Key = (u32, u32, Kind, u16);

/// A loop variable: its name, its type, and what is known about each element.
type LoopVar<'a> = (&'a str, Ty, AVal);

/// Inductive hypothesis active while unfolding a recursive function `target` inside a `law`.
#[derive(Clone)]
struct Induction<'a> {
    target: SymbolId,
    law_frame: Frame<'a>,
    param_slots: Vec<Option<u16>>,
    /// Integer parameter indices that have strictly decreased (`0 <= arg_k < param_k`)
    /// at every recursive call reached so far during this unfolding. Well-foundedness
    /// requires at least one fixed parameter index to decrease on every recursive edge.
    common_measures: Vec<usize>,
    form: IndForm<'a>,
}

#[derive(Clone)]
enum IndForm<'a> {
    /// `const <result_name> = target(params); return <pred>`
    Bound { result_name: &'a str, pred: ExprId },
    /// `return target(params) <op> <other>` or `return <other> <op> target(params)`.
    Compare {
        op: BinOp,
        other: ExprId,
        call_on_left: bool,
    },
}

/// Evaluated inputs of a call expression, captured once in left-to-right order before
/// applying callee preconditions or effects.
struct CallInputs {
    target: Option<AVal>,
    vals: Vec<AVal>,
    arg_locals: Vec<Option<(u32, u32)>>,
}

struct Engine<'a> {
    ws: &'a Workspace,
    frames: Vec<Frame<'a>>,
    /// Active call stack of definition symbols (prevents recursive unfolding).
    frame_syms: Vec<SymbolId>,
    locals: Vec<Local<'a>>,
    /// The generation of each slot, and whether a local holds it.
    gens: Vec<u32>,
    live: Vec<bool>,
    next_gen: u32,
    next_id: u32,
    sites: BTreeMap<Key, Seen>,
    /// Above 0, no site is recorded: a pass over a loop head that may not hold, or the
    /// contract of another function.
    quiet: u32,
    budget: u64,
    gave_up: bool,
    loops: Vec<Loop>,
    lambdas: u32,
    ret_ty: Ty,
    /// The module of the definition analysed.
    module: ModuleId,
    /// The span of the `spawn` whose call is being read: its `requires` sites are sites
    /// of the task.
    spawning: Option<Span>,
    /// Set by a call of a prelude function whose `true` says something
    /// (`Gives::TrueWhen`): the two numbers.
    true_when: Option<(AInt, AInt)>,
    /// The definition analysed is a law (plan 098). Each `return` of its body is then a
    /// site of kind `law`, and two more forms of a condition are read (`cond`): an `if`
    /// expression of type `Bool`, and a `Bool` name. They are read in a law only: a
    /// wrong fact in a function leaves a check out of a run (plan 097), and the fuzz
    /// of plan 096, which holds the rules of functions, does not write these forms.
    /// In a law they can leave no check out: the typed form of a law's body gets no
    /// flag (`tir::finish`), so its run keeps every check and every call from it
    /// enters its function on the checked side.
    law: bool,
    /// The `Bool` names of a law in scope, by the local's id.
    bools: BTreeMap<u32, BoolDef<'a>>,
    /// How many `Bool` names are being read again, one inside another.
    rereads: u32,
    /// When symbolically unfolding a pure direct callee, `(target_frame_depth, mark)`
    /// and the collected `(returned_value, return_state)` pairs.
    inlined_mark: Option<(usize, usize)>,
    inlined_returns: Option<Vec<(AVal, State)>>,
    /// Active well-founded induction hypothesis when unfolding a recursive callee in a `law`.
    induction: Option<Induction<'a>>,
    /// Active stack of definitions being proved (for cycle-free `lemma` verification).
    lemma_stack: Vec<SymbolId>,
    /// Per-engine cache of whether a referenced `law` is proved (`Ok(())`) or why not.
    verified_lemmas: HashMap<SymbolId, Result<(), String>>,
    /// Laws currently being applied by `apply_lemma` (guards against recursive lemma
    /// invocations inside preconditions before `verify_lemma` runs).
    active_lemmas: Vec<SymbolId>,
    /// Pure direct call origin of the most recently evaluated `ExprKind::Call`, tagged
    /// with the exact `ExprId` that produced it so nested calls cannot leak origins.
    last_call_origin: Option<(ExprId, CallOrigin)>,
    /// Set to `Some(false)` while checking erased `lemma` arguments or `requires` (and
    /// induction-hypothesis `requires`) so any reached unproved or gave-up stop site
    /// marks it `Some(true)` even while `self.quiet > 0`.
    lemma_check_open: Option<bool>,
    /// `(record_sym, field_index)` pairs read via `ExprKind::Field` in the analysed
    /// function or any callee contract inspected during analysis. Only used fields
    /// allocate zone terms on record locals.
    used_rec_fields: HashSet<(SymbolId, u16)>,
}

pub(super) fn run(ws: &Workspace, id: SymbolId) -> Option<super::Analysis> {
    run_inner(ws, id, &[id])
}

fn run_inner(ws: &Workspace, id: SymbolId, lemma_stack: &[SymbolId]) -> Option<super::Analysis> {
    let e = ws.defs.get(id as usize)?.as_ref()?;
    let def = e.parsed.as_ref()?;
    let (DefKind::Function(f) | DefKind::Law(f)) = &def.kind else {
        return None;
    };
    let body = f.body.as_ref()?;
    let ann = e.ann.as_deref()?;
    let (Iface::Function(sig) | Iface::Law(sig)) = ws.ifaces.get(id as usize)?.as_ref()? else {
        return None;
    };
    let mut en = Engine {
        ws,
        frames: vec![Frame {
            f,
            ann,
            text: &e.text,
            base: 0,
        }],
        frame_syms: vec![id],
        locals: Vec::new(),
        gens: vec![0],
        live: vec![true],
        next_gen: 1,
        next_id: 0,
        sites: BTreeMap::new(),
        quiet: 0,
        budget: BUDGET,
        gave_up: false,
        loops: Vec::new(),
        lambdas: 0,
        ret_ty: sig.ret.clone(),
        module: ws.headers.get(id as usize)?.as_ref()?.module,
        spawning: None,
        true_when: None,
        law: matches!(def.kind, DefKind::Law(_)),
        bools: BTreeMap::new(),
        rereads: 0,
        inlined_mark: None,
        inlined_returns: None,
        induction: None,
        lemma_stack: lemma_stack.to_vec(),
        verified_lemmas: HashMap::new(),
        active_lemmas: Vec::new(),
        last_call_origin: None,
        lemma_check_open: None,
        used_rec_fields: HashSet::new(),
    };
    en.note_rec_fields(f, ann);
    let mut s = State::new();
    for (i, (name, _)) in f.params.iter().enumerate() {
        let ty = sig.params.get(i).map_or(Ty::Error, |p| p.1.clone());
        let v = top_of(&ty);
        en.declare(&name.text, &ty, v, &mut s);
    }
    for &r in &f.requires {
        s = en.cond(r, s).0;
    }
    en.block(body, &mut s);
    if !s.is_dead() {
        en.ret(AVal::Top, &s);
    }
    // The sites inside the `ensures` lines exist even when no `return` is reached.
    en.ret(AVal::Top, &State::dead());
    let gave_up = en.gave_up;
    let sites = (en.sites.into_iter())
        .map(|((start, end, kind, part), seen)| Site {
            span: Span { start, end },
            kind,
            part,
            what: seen.what,
            verdict: if !seen.reached || seen.proved {
                Verdict::Proved
            } else if seen.fails {
                Verdict::Fails
            } else {
                Verdict::Open(seen.condition.unwrap_or_default())
            },
            gave_up: seen.gave_up,
            in_task: seen.in_task,
        })
        .collect();
    Some(super::Analysis { sites, gave_up })
}

/// The expressions of a block, and of the blocks inside them, and the names assigned.
fn walk_block<'a>(
    f: &'a FnDef,
    b: &'a Block,
    exprs: &mut Vec<ExprId>,
    assigned: &mut Vec<&'a str>,
) {
    for st in &b.stmts {
        walk_stmt(f, st, exprs, assigned);
    }
}

fn walk_stmt<'a>(f: &'a FnDef, st: &'a Stmt, exprs: &mut Vec<ExprId>, assigned: &mut Vec<&'a str>) {
    match st {
        Stmt::Let { value, .. } => walk_expr(f, *value, exprs, assigned),
        Stmt::Assign { target, value, .. } => {
            assigned.push(&target.text);
            walk_expr(f, *value, exprs, assigned);
        }
        Stmt::If {
            cond, then, els, ..
        } => {
            walk_expr(f, *cond, exprs, assigned);
            walk_block(f, then, exprs, assigned);
            match els.as_deref() {
                Some(Else::Block(b)) => walk_block(f, b, exprs, assigned),
                Some(Else::If(s)) => walk_stmt(f, s, exprs, assigned),
                None => {}
            }
        }
        Stmt::While { cond, body, .. } => {
            walk_expr(f, *cond, exprs, assigned);
            walk_block(f, body, exprs, assigned);
        }
        Stmt::For { iter, body, .. } => {
            walk_expr(f, *iter, exprs, assigned);
            walk_block(f, body, exprs, assigned);
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::Match { scrut, arms, .. } => {
            walk_expr(f, *scrut, exprs, assigned);
            for arm in arms {
                walk_block(f, &arm.body, exprs, assigned);
            }
        }
        Stmt::Return { value, .. } => {
            if let Some(v) = value {
                walk_expr(f, *v, exprs, assigned);
            }
        }
        Stmt::Expr { expr, .. } => walk_expr(f, *expr, exprs, assigned),
        Stmt::Select { select, .. } => {
            for arm in &select.arms {
                if let SelectOn::Call(e) | SelectOn::After(e) = arm.on {
                    walk_expr(f, e, exprs, assigned);
                }
                walk_block(f, &arm.body, exprs, assigned);
            }
        }
        Stmt::Consume { .. } | Stmt::Lemma { .. } => {}
    }
}

fn walk_expr<'a>(f: &'a FnDef, id: ExprId, exprs: &mut Vec<ExprId>, assigned: &mut Vec<&'a str>) {
    exprs.push(id);
    let mut kids: Vec<ExprId> = Vec::new();
    match &f.exprs[id.0 as usize].kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Text(_)
        | ExprKind::Byte(_)
        | ExprKind::Bytes(_)
        | ExprKind::Bool(_)
        | ExprKind::Name(_)
        | ExprKind::Unit => {}
        ExprKind::Field(x, _) | ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Spawn(x) => {
            kids.push(*x)
        }
        ExprKind::Call {
            callee,
            args,
            inout_args,
            ..
        } => {
            kids.push(*callee);
            kids.extend(args);
            for &i in inout_args {
                if let Some(&arg_id) = args.get(i as usize)
                    && let ExprKind::Name(n) = &f.exprs[arg_id.0 as usize].kind
                {
                    assigned.push(&n.text);
                }
            }
        }
        ExprKind::Record { base, fields, .. } => {
            kids.extend(base);
            kids.extend(fields.iter().map(|(_, v)| *v));
        }
        ExprKind::If(c, a, b) => kids.extend([*c, *a, *b]),
        ExprKind::Match(s, arms) => {
            kids.push(*s);
            kids.extend(arms.iter().map(|(_, v)| *v));
        }
        ExprKind::Select(s) => {
            for arm in &s.arms {
                if let SelectOn::Call(e) | SelectOn::After(e) = arm.on {
                    kids.push(e);
                }
                kids.push(arm.body);
            }
        }
        ExprKind::Block(b, v) => {
            walk_block(f, b, exprs, assigned);
            kids.extend(v);
        }
        ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => kids.extend([*l, *r]),
        ExprKind::List(items) => kids.extend(items),
        ExprKind::Format(parts) => {
            for p in parts {
                if let FormatPart::Expr(e) = p {
                    kids.push(*e);
                }
            }
        }
        ExprKind::Lambda(l) => walk_block(f, &l.body, exprs, assigned),
    }
    for k in kids {
        walk_expr(f, k, exprs, assigned);
    }
}

/// A truncating division of every number of `[a_lo, a_hi]` by every number of
/// `[b_lo, b_hi]`, which does not hold zero unless it holds numbers of both signs.
fn div_range(a_lo: i128, a_hi: i128, b_lo: i128, b_hi: i128) -> (i128, i128) {
    if b_lo >= 1 {
        // The quotient grows with `a`. For `a >= 0` it shrinks as `b` grows; for
        // `a < 0` it grows toward zero as `b` grows.
        let lo = if a_lo >= 0 {
            if mutant(38) {
                a_lo / b_lo
            } else if b_hi >= INF {
                0
            } else {
                a_lo / b_hi
            }
        } else if a_lo <= -INF {
            -INF
        } else {
            a_lo / b_lo
        };
        let hi = if a_hi >= 0 {
            if a_hi >= INF { INF } else { a_hi / b_lo }
        } else if b_hi >= INF {
            0
        } else {
            a_hi / b_hi
        };
        (lo, hi)
    } else if b_hi <= -1 {
        div_range(-a_hi, -a_lo, -b_hi, -b_lo)
    } else {
        let m = if a_lo <= -INF || a_hi >= INF {
            INF
        } else {
            a_lo.abs().max(a_hi.abs())
        };
        (-m, m)
    }
}

/// A truncating remainder: it has the sign of `a`, is smaller than `b` in size, and is
/// no larger than `a` in size.
fn rem_range(a_lo: i128, a_hi: i128, b_lo: i128, b_hi: i128) -> (i128, i128) {
    let m = if b_lo <= -INF || b_hi >= INF {
        INF
    } else {
        b_lo.abs().max(b_hi.abs())
    };
    let most = if m >= INF {
        INF
    } else if mutant(39) {
        m - 2
    } else {
        m - 1
    };
    let lo = if a_lo >= 0 {
        0
    } else if a_lo <= -INF {
        -most
    } else {
        -((-a_lo).min(most))
    };
    let hi = if a_hi <= 0 { 0 } else { a_hi.min(most) };
    (lo, hi)
}

fn mul(a: &AInt, b: &AInt) -> AInt {
    if a.is_none() || b.is_none() {
        return AInt::none();
    }
    let finite = |x: i128| x.abs() < INF;
    if finite(a.lo) && finite(a.hi) && finite(b.lo) && finite(b.hi) {
        let mut lo = INF;
        let mut hi = -INF;
        for (i, x) in [a.lo, a.hi].into_iter().enumerate() {
            for (j, y) in [b.lo, b.hi].into_iter().enumerate() {
                if mutant(59) && i != j {
                    continue;
                }
                match x.checked_mul(y) {
                    Some(p) => {
                        lo = lo.min(p.max(-INF));
                        hi = hi.max(p.min(INF));
                    }
                    None if (x < 0) != (y < 0) => lo = -INF,
                    None => hi = INF,
                }
            }
        }
        return AInt::range(lo, hi);
    }
    if a.lo >= 0 && b.lo >= 0 && finite(a.lo) && finite(b.lo) {
        return AInt::range(a.lo.checked_mul(b.lo).map_or(INF, |p| p.min(INF)), INF);
    }
    AInt::any()
}

fn add(a: &AInt, b: &AInt) -> AInt {
    if a.is_none() || b.is_none() {
        return AInt::none();
    }
    let mut r = AInt::range(
        add_lo(a.lo, b.lo),
        add_hi(a.hi, if mutant(60) { b.lo } else { b.hi }),
    );
    if b.hi < INF {
        for u in &a.ups {
            push(
                &mut r.ups,
                Bound {
                    k: u.k + b.hi,
                    ..*u
                },
            );
        }
    }
    if a.hi < INF {
        for u in &b.ups {
            push(
                &mut r.ups,
                Bound {
                    k: u.k + a.hi,
                    ..*u
                },
            );
        }
    }
    if b.lo > -INF {
        for l in &a.lows {
            push(
                &mut r.lows,
                Bound {
                    k: l.k + b.lo,
                    ..*l
                },
            );
        }
    }
    if a.lo > -INF {
        for l in &b.lows {
            push(
                &mut r.lows,
                Bound {
                    k: l.k + a.lo,
                    ..*l
                },
            );
        }
    }
    r
}

impl<'a> Engine<'a> {
    fn frame(&self) -> Frame<'a> {
        *self.frames.last().expect("the engine has a frame")
    }

    fn tick(&mut self) {
        if self.budget == 0 {
            self.gave_up = true;
        } else {
            self.budget -= 1;
        }
    }

    fn fresh(&mut self) -> u32 {
        self.next_gen += 1;
        self.next_gen
    }

    /// The source of an expression of the frame, in parentheses when it is an
    /// operation.
    fn src(&self, id: ExprId) -> String {
        let fr = self.frame();
        let e = &fr.f.exprs[id.0 as usize];
        let text = &fr.text[e.span.start as usize..e.span.end as usize];
        match e.kind {
            ExprKind::Binary(..)
            | ExprKind::Unary(..)
            | ExprKind::If(..)
            | ExprKind::Match(..)
            | ExprKind::Select(_)
            | ExprKind::Lambda(_) => format!("({text})"),
            _ => text.to_string(),
        }
    }

    /// A type as Rift source in the definition analysed. A type parameter is written
    /// by its name.
    fn type_src(&self, t: &Ty) -> String {
        let home = self.frames[0];
        let list = |ts: &[&Ty]| {
            let parts: Vec<String> = ts.iter().map(|t| self.type_src(t)).collect();
            parts.join(", ")
        };
        match t {
            Ty::Param(i) => home
                .f
                .tparams
                .get(*i as usize)
                .map_or("?".to_string(), |n| n.text.to_string()),
            Ty::Option(x) => format!("Option<{}>", list(&[x])),
            Ty::List(x) => format!("List<{}>", list(&[x])),
            Ty::Task(x) => format!("Task<{}>", list(&[x])),
            Ty::Channel(x) => format!("Channel<{}>", list(&[x])),
            Ty::Result(a, b) => format!("Result<{}>", list(&[a, b])),
            Ty::Map(k, v) => format!("Map<{}>", list(&[k, v])),
            Ty::Named(id, args) if !args.is_empty() => {
                let bare = self
                    .ws
                    .type_source(&Ty::Named(*id, Vec::new()), self.module);
                let args: Vec<&Ty> = args.iter().collect();
                format!("{bare}<{}>", list(&args))
            }
            other => self.ws.type_source(other, self.module),
        }
    }

    /// The source of the length of a container expression.
    fn len_text(&self, id: ExprId) -> String {
        let fr = self.frame();
        let f = match &fr.ann.tys[id.0 as usize] {
            Ty::Bytes => "bytes_length".to_string(),
            Ty::Text => "text_length".to_string(),
            Ty::Map(k, v) => format!("map_size<{}, {}>", self.type_src(k), self.type_src(v)),
            Ty::List(t) => format!("list_length<{}>", self.type_src(t)),
            _ => "list_length".to_string(),
        };
        let span = fr.f.exprs[id.0 as usize].span;
        format!("{f}({})", &fr.text[span.start as usize..span.end as usize])
    }

    // Locals and terms.

    fn alloc(&mut self, s: &mut State) -> Option<u16> {
        for i in 1..MAX_TERMS {
            if i == self.live.len() {
                self.live.push(false);
                self.gens.push(0);
            }
            if !self.live[i] {
                self.live[i] = true;
                self.gens[i] = self.fresh();
                s.forget_slot(i as u16);
                return Some(i as u16);
            }
        }
        None
    }

    fn release(&mut self, slot: u16, s: &mut State) {
        s.forget_slot(slot);
        self.live[slot as usize] = false;
        self.gens[slot as usize] = self.fresh();
    }

    /// Drops the facts about terms no local holds from a state kept from inside a
    /// scope that has ended (the state of a `break` or a `continue`).
    fn scrub(&self, s: &mut State) {
        for (i, &live) in self.live.iter().enumerate().skip(1) {
            if !live {
                s.forget_slot(i as u16);
            }
        }
        if let Some((flag_id, _)) = &s.split
            && !self.locals.iter().any(|l| l.id == *flag_id)
        {
            s.flatten();
        }
    }

    fn valid(&self, b: &Bound) -> bool {
        self.gens.get(b.slot as usize) == Some(&b.generation)
    }

    /// `(term, k)` for each `a <= term + k` known.
    fn uppers(&self, a: &AInt) -> impl Iterator<Item = (usize, i128)> {
        (a.hi < INF).then_some((ZERO, a.hi)).into_iter().chain(
            a.ups
                .iter()
                .filter(|b| self.valid(b))
                .map(|b| (b.slot as usize, b.k)),
        )
    }

    /// `(term, k)` for each `a >= term + k` known.
    fn lowers(&self, a: &AInt) -> impl Iterator<Item = (usize, i128)> {
        (a.lo > -INF).then_some((ZERO, a.lo)).into_iter().chain(
            a.lows
                .iter()
                .filter(|b| self.valid(b))
                .map(|b| (b.slot as usize, b.k)),
        )
    }

    /// Whether `a + off <= b` holds at `s`.
    fn implies_le(&self, s: &State, a: &AInt, off: i128, b: &AInt) -> bool {
        if s.is_dead() || a.is_none() || b.is_none() {
            return true;
        }
        self.uppers(a).any(|(ta, ka)| {
            self.lowers(b).any(|(tb, kb)| {
                let u = s.zone.upper(ta, tb);
                u < INF && u + ka + off <= kb
            })
        })
    }

    /// Adds the fact `a + off <= b` to `s`.
    fn assume_le(&self, s: &mut State, a: &AInt, off: i128, b: &AInt) {
        if a.is_none() || b.is_none() {
            s.kill();
            return;
        }
        for (ta, ka) in self.lowers(a) {
            for (tb, kb) in self.uppers(b) {
                s.zone.add(ta, tb, kb - ka - off);
            }
        }
    }

    /// The term an integer is exactly, and the constant added to it.
    fn exact(&self, a: &AInt) -> Option<(u16, u32, i128)> {
        a.lows.iter().filter(|b| self.valid(b)).find_map(|l| {
            a.ups
                .iter()
                .any(|u| u == l)
                .then_some((l.slot, l.generation, l.k))
        })
    }

    /// Whether `a` is known not to be `c` at `s`.
    fn apart(&self, s: &State, a: &AInt, c: i128) -> bool {
        if s.is_dead() || a.is_none() || a.lo > c || a.hi < c {
            return true;
        }
        if mutant(75) {
            return a
                .lows
                .iter()
                .any(|l| s.apart.iter().any(|f| f.0 == l.slot && f.2 == c - l.k));
        }
        self.exact(a)
            .is_some_and(|(slot, generation, k)| s.apart.contains(&(slot, generation, c - k)))
    }

    fn assume_ne(&self, s: &mut State, a: &AInt, b: &AInt) {
        if mutant(17) || self.implies_le(s, a, 0, b) {
            self.assume_le(s, a, 1, b);
        } else if self.implies_le(s, b, 0, a) {
            self.assume_le(s, b, 1, a);
        }
        for (x, y) in [(a, b), (b, a)] {
            if let (Some((slot, generation, k)), Some(c)) = (self.exact(x), y.as_constant())
                && s.apart.len() < MAX_APART
            {
                s.apart.insert((slot, generation, c - k));
            }
        }
    }

    /// The slots the bounds of some integers name, each once.
    fn slots_of(&self, ints: &[&AInt]) -> Vec<u16> {
        let mut out: Vec<u16> = Vec::new();
        for a in ints {
            for b in a.ups.iter().chain(&a.lows) {
                if self.valid(b) && !out.contains(&b.slot) {
                    out.push(b.slot);
                }
            }
        }
        out
    }

    /// The smallest `k` for which `a <= term + k` is known at `s`, or `INF`.
    fn best_up(&self, s: &State, a: &AInt, slot: u16) -> i128 {
        let mut best = INF;
        for (t, k) in self.uppers(a) {
            let u = s.zone.upper(t, slot as usize);
            if u < INF {
                best = best.min(u + k);
            }
        }
        best
    }

    /// The largest `k` for which `a >= term + k` is known at `s`, or `-INF`.
    fn best_low(&self, s: &State, a: &AInt, slot: u16) -> i128 {
        let mut best = -INF;
        for (t, k) in self.lowers(a) {
            let u = s.zone.upper(slot as usize, t);
            if u < INF {
                best = best.max(k - u);
            }
        }
        best
    }

    /// An integer known at `s`, with its bounds against the terms of the locals below
    /// `mark` only: what is still true of it when the locals from `mark` are gone.
    fn settle_int(&self, a: &AInt, mark: usize, s: &State) -> AInt {
        if a.is_none() || s.is_dead() {
            return a.clone();
        }
        let zero = ZERO as u16;
        let mut out = AInt::range(
            a.lo.max(self.best_low(s, a, zero)),
            a.hi.min(self.best_up(s, a, zero)),
        );
        if let Some(xs) = &a.exact_set {
            let kept: Vec<i128> = xs
                .iter()
                .copied()
                .filter(|&x| x >= out.lo && x <= out.hi)
                .collect();
            match kept.as_slice() {
                [] => return AInt::none(),
                [c] => {
                    out.lo = *c;
                    out.hi = *c;
                }
                _ => {
                    out.lo = kept[0];
                    out.hi = *kept.last().expect("non-empty");
                    out.exact_set = Some(kept.into_boxed_slice());
                }
            }
        }
        for l in &self.locals[..mark] {
            for slot in l.all_slots() {
                let bound = |k| Bound {
                    slot,
                    generation: self.gens[slot as usize],
                    k,
                };
                // Only a bound that says more than the two ranges do.
                let up = self.best_up(s, a, slot) - i128::from(mutant(78));
                if up < INF && up < add_hi(out.hi, -s.zone.lo(slot as usize)) {
                    out.ups.push(bound(up));
                }
                let low = self.best_low(s, a, slot);
                if low > -INF && low > add_lo(out.lo, -s.zone.hi(slot as usize)) {
                    out.lows.push(bound(low));
                }
            }
        }
        out
    }

    /// `settle_int` for the integer, the length, and the parts of a value.
    fn settle(&self, v: AVal, mark: usize, s: &State) -> AVal {
        match v {
            AVal::Int(a) => AVal::Int(self.settle_int(&a, mark, s)),
            AVal::Seq { len, elem } => AVal::Seq {
                len: self.settle_int(&len, mark, s),
                elem: elem.map(|e| Box::new(AInt::range(e.lo, e.hi))),
            },
            AVal::Opt(p) => AVal::Opt(Box::new(self.settle(*p, mark, s))),
            AVal::Res(o, e) => AVal::Res(
                Box::new(self.settle(*o, mark, s)),
                Box::new(self.settle(*e, mark, s)),
            ),
            AVal::Rec(fields) => {
                let fs: Vec<AVal> = fields
                    .into_iter()
                    .map(|f| self.settle(f, mark, s))
                    .collect();
                if fs.iter().all(|f| *f == AVal::Top) {
                    AVal::Top
                } else {
                    AVal::Rec(fs)
                }
            }
            other => other,
        }
    }

    /// One integer that is each of `items` in its own state: a bound against a term is
    /// kept when it holds in every state.
    fn join_ints(&self, items: &[(&AInt, &State)]) -> AInt {
        let live: Vec<&(&AInt, &State)> = items
            .iter()
            .filter(|(a, s)| !a.is_none() && !s.is_dead())
            .collect();
        let Some(first) = live.first() else {
            return AInt::none();
        };
        let mut out = AInt::range(first.0.lo, first.0.hi);
        let mut exact_vals: Option<Vec<i128>> = Some(Vec::new());
        for (a, _) in &live {
            out.lo = out.lo.min(a.lo);
            out.hi = out.hi.max(a.hi);
            if let Some(vals) = exact_vals.as_mut() {
                if let Some(c) = a.as_constant() {
                    vals.push(c);
                } else if let Some(xs) = &a.exact_set {
                    vals.extend_from_slice(xs);
                } else {
                    exact_vals = None;
                }
            }
        }
        if let Some(mut vals) = exact_vals {
            vals.sort_unstable();
            vals.dedup();
            if vals.len() >= 2 && vals.len() <= MAX_EXACT_SET {
                out.exact_set = Some(vals.into_boxed_slice());
            }
        }
        let ints: Vec<&AInt> = live.iter().map(|(a, _)| *a).collect();
        for slot in self.slots_of(&ints) {
            let up = if mutant(77) {
                live.iter().map(|(a, s)| self.best_up(s, a, slot)).min()
            } else {
                live.iter().map(|(a, s)| self.best_up(s, a, slot)).max()
            };
            let low = live.iter().map(|(a, s)| self.best_low(s, a, slot)).min();
            let bound = |k| Bound {
                slot,
                generation: self.gens[slot as usize],
                k,
            };
            if let Some(up) = up.filter(|&k| k < INF) {
                out.ups.push(bound(up));
            }
            if let Some(low) = low.filter(|&k| k > -INF) {
                out.lows.push(bound(low));
            }
        }
        out
    }

    /// One value that is each of `items` in its own state.
    fn join_in(&self, items: &[(AVal, State)]) -> AVal {
        let live: Vec<&(AVal, State)> = items
            .iter()
            .filter(|(v, s)| !matches!(v, AVal::Never) && !s.is_dead())
            .collect();
        if live.is_empty() {
            return AVal::Never;
        }
        if live.iter().all(|(v, _)| matches!(v, AVal::Int(_))) {
            let ints: Vec<(&AInt, &State)> = live
                .iter()
                .filter_map(|(v, s)| match v {
                    AVal::Int(a) => Some((a, s)),
                    _ => None,
                })
                .collect();
            return AVal::Int(self.join_ints(&ints));
        }
        if live.iter().all(|(v, _)| matches!(v, AVal::Seq { .. })) {
            let mut lens: Vec<(&AInt, &State)> = Vec::new();
            let mut elem: Option<AInt> = Some(AInt::none());
            for (v, s) in &live {
                if let AVal::Seq { len, elem: e } = v {
                    lens.push((len, s));
                    elem = match (elem, e) {
                        (Some(x), Some(y)) => Some(join_int(&x, y)),
                        _ => None,
                    };
                }
            }
            return AVal::Seq {
                len: self.join_ints(&lens),
                elem: elem.map(Box::new),
            };
        }
        if let Some((AVal::Rec(first), _)) = live.first() {
            let n = first.len();
            if n > 0
                && live
                    .iter()
                    .all(|(v, _)| matches!(v, AVal::Rec(fs) if fs.len() == n))
            {
                let mut fields = Vec::with_capacity(n);
                for idx in 0..n {
                    let per_field: Vec<(AVal, State)> = live
                        .iter()
                        .map(|(v, st)| match v {
                            AVal::Rec(fs) => (fs[idx].clone(), st.clone()),
                            _ => unreachable!(),
                        })
                        .collect();
                    fields.push(self.join_in(&per_field));
                }
                return if fields.iter().all(|f| *f == AVal::Top) {
                    AVal::Top
                } else {
                    AVal::Rec(fields)
                };
            }
        }
        let mut out = AVal::Never;
        for (v, _) in live {
            out = join_val(&out, v);
        }
        out
    }

    /// The facts of an integer value, given to the term in `slot`.
    fn bind(&self, slot: u16, a: &AInt, s: &mut State) {
        if a.is_none() {
            s.kill();
            return;
        }
        let t = slot as usize;
        s.zone.add(t, ZERO, a.hi);
        if a.lo > -INF {
            s.zone.add(ZERO, t, -a.lo);
        }
        for b in a.ups.iter().filter(|b| self.valid(b) && b.slot != slot) {
            s.zone.add(t, b.slot as usize, b.k);
        }
        for b in a.lows.iter().filter(|b| self.valid(b) && b.slot != slot) {
            s.zone.add(b.slot as usize, t, -b.k);
        }
    }

    /// The number in the term of `slot`.
    fn term(&self, slot: u16, s: &State) -> AInt {
        let b = Bound {
            slot,
            generation: self.gens[slot as usize],
            k: 0,
        };
        AInt {
            lo: s.zone.lo(slot as usize),
            hi: s.zone.hi(slot as usize),
            lows: vec![b],
            ups: vec![b],
            exact_set: None,
        }
    }

    fn int_of(&self, v: &AVal, t: &Ty) -> AInt {
        match (v, t) {
            (AVal::Int(a), Ty::Int(k)) => {
                let (lo, hi) = range_of(*k);
                a.clone().clamp(lo, hi)
            }
            (AVal::Int(a), _) => a.clone(),
            (_, Ty::Int(k)) => {
                let (lo, hi) = range_of(*k);
                AInt::range(lo, hi)
            }
            _ => AInt::any(),
        }
    }

    /// Records every `(record_sym, field_index)` read in `f` so record locals allocate
    /// zone terms only for fields that are actually accessed.
    fn note_rec_fields(&mut self, f: &FnDef, ann: &Annotations) {
        for (i, e) in f.exprs.iter().enumerate() {
            if let ExprKind::Field(base, _) = e.kind
                && let Res::Field(idx) = ann.res[i]
                && let Ty::Named(rec_id, _) = ann.tys[base.0 as usize]
            {
                self.used_rec_fields.insert((rec_id, idx));
            }
        }
    }

    // Give repeated reads of .value one integer term. Use the full base type
    // until a constructor, guard, or contract has actually checked the number.
    fn refined_base(&self, ty: &Ty) -> Option<&'a Ty> {
        let Ty::Named(id, _) = ty else { return None };
        match self.ws.ifaces.get(*id as usize)?.as_ref()? {
            Iface::Nominal {
                inner,
                range: Some(_),
            } => Some(inner),
            _ => None,
        }
    }

    fn record_field_tys(&self, ty: &Ty) -> Option<(SymbolId, Vec<Ty>)> {
        let Ty::Named(rec_id, targs) = ty else {
            return None;
        };
        let Some(Some(Iface::Record { fields, .. })) = self.ws.ifaces.get(*rec_id as usize) else {
            return None;
        };
        if fields.len() > MAX_REC_FIELDS {
            return None;
        }
        let tys = fields
            .iter()
            .map(|(_, ft)| {
                let field = subst(ft, targs);
                self.refined_base(&field).cloned().unwrap_or(field)
            })
            .collect();
        Some((*rec_id, tys))
    }

    /// Binds a value `v` to a local's already-allocated `(id, slot, field_slots)` in a
    /// flat state `s`.
    fn bind_declared(
        &self,
        id: u32,
        ty: &Ty,
        slot: Option<u16>,
        field_slots: &[Option<(u16, Ty)>],
        v: AVal,
        s: &mut State,
    ) {
        if matches!(v, AVal::Never) {
            s.kill();
            return;
        }
        if matches!(ty, Ty::Int(_)) {
            let a = self.int_of(&v, ty);
            match slot {
                Some(t) => self.bind(t, &a, s),
                None => s.set_shape(id, AVal::Int(a)),
            }
        } else if is_seq(ty) {
            let len = len_of(&v);
            let elem = if int_list(ty) { elem_of(&v) } else { None };
            match slot {
                Some(t) => {
                    self.bind(t, &len, s);
                    if let Some(e) = elem {
                        s.set_shape(
                            id,
                            AVal::Seq {
                                len: AInt::range(0, MAX_LEN),
                                elem: Some(Box::new(e)),
                            },
                        );
                    }
                }
                None => {
                    s.set_shape(
                        id,
                        AVal::Seq {
                            len,
                            elem: elem.map(Box::new),
                        },
                    );
                }
            }
        } else if !field_slots.is_empty() {
            let n = field_slots.len();
            let field_tys: Vec<Ty> = match self.record_field_tys(ty) {
                Some((_, ftys)) if ftys.len() == n => ftys,
                _ => vec![Ty::Error; n],
            };
            let init_fields: Vec<AVal> = match v {
                AVal::Rec(fs) if fs.len() == n => fs,
                _ => field_tys.iter().map(top_of).collect(),
            };
            let mut shape_fields = Vec::with_capacity(n);
            for ((slot_info, fty), fval) in
                field_slots.iter().zip(field_tys.iter()).zip(init_fields)
            {
                if let Some((t, _)) = slot_info {
                    if matches!(fval, AVal::Never) {
                        s.kill();
                        return;
                    }
                    if matches!(fty, Ty::Int(_)) {
                        let a = self.int_of(&fval, fty);
                        self.bind(*t, &a, s);
                        shape_fields.push(AVal::Top);
                    } else {
                        let len = len_of(&fval);
                        let elem = if int_list(fty) { elem_of(&fval) } else { None };
                        self.bind(*t, &len, s);
                        shape_fields.push(match elem {
                            Some(e) => AVal::Seq {
                                len: AInt::range(0, MAX_LEN),
                                elem: Some(Box::new(e)),
                            },
                            None => AVal::Top,
                        });
                    }
                } else {
                    shape_fields.push(fval);
                }
            }
            if shape_fields.iter().any(|f| *f != AVal::Top) {
                s.set_shape(id, AVal::Rec(shape_fields));
            }
        } else if v != AVal::Top {
            s.set_shape(id, v);
        }
    }

    /// Allocates slot(s) for a new local of type `ty` and pushes it onto `self.locals`,
    /// without binding its value yet.
    fn alloc_local(&mut self, name: &'a str, ty: &Ty, s: &mut State) -> usize {
        let ty = self.refined_base(ty).unwrap_or(ty);
        let id = self.next_id;
        self.next_id += 1;
        let mut slot = None;
        let mut field_slots = Vec::new();
        if matches!(ty, Ty::Int(_)) || is_seq(ty) {
            slot = self.alloc(s);
        } else if let Some((rec_id, field_tys)) = self.record_field_tys(ty)
            && field_tys.iter().enumerate().any(|(idx, fty)| {
                self.used_rec_fields.contains(&(rec_id, idx as u16))
                    && (matches!(fty, Ty::Int(_)) || is_seq(fty))
            })
        {
            let mut slots = Vec::with_capacity(field_tys.len());
            for (idx, fty) in field_tys.into_iter().enumerate() {
                if self.used_rec_fields.contains(&(rec_id, idx as u16))
                    && (matches!(fty, Ty::Int(_)) || is_seq(&fty))
                {
                    slots.push(self.alloc(s).map(|t| (t, fty)));
                } else {
                    slots.push(None);
                }
            }
            if slots.iter().any(Option::is_some) {
                field_slots = slots;
            }
        }
        let idx = self.locals.len();
        self.locals.push(Local {
            name,
            ty: ty.clone(),
            slot,
            field_slots,
            id,
            version: 0,
        });
        idx
    }

    /// A new local. An integer, a container, or an accessed integer/container field of a
    /// record gets a term while there is one free.
    fn declare(&mut self, name: &'a str, ty: &Ty, v: AVal, s: &mut State) {
        if let Some((flag_id, pair)) = s.split.take() {
            let (sf, st) = *pair;
            *s = self.declare_pair(name, ty, v.clone(), v, flag_id, sf, st);
            return;
        }
        let ty = self.refined_base(ty).unwrap_or(ty);
        let idx = self.alloc_local(name, ty, s);
        let (id, slot, field_slots) = {
            let l = &self.locals[idx];
            (l.id, l.slot, l.field_slots.clone())
        };
        self.bind_declared(id, ty, slot, &field_slots, v, s);
    }

    #[allow(clippy::too_many_arguments)]
    fn declare_pair(
        &mut self,
        name: &'a str,
        ty: &Ty,
        vf: AVal,
        vt: AVal,
        flag_id: u32,
        mut sf: State,
        mut st: State,
    ) -> State {
        sf.flatten();
        st.flatten();
        let ty = self.refined_base(ty).unwrap_or(ty);
        let idx = self.alloc_local(name, ty, &mut sf);
        let (id, slot, field_slots) = {
            let l = &self.locals[idx];
            (l.id, l.slot, l.field_slots.clone())
        };
        if let Some(t) = slot {
            st.forget_slot(t);
        }
        for (t, _) in field_slots.iter().flatten() {
            st.forget_slot(*t);
        }
        self.bind_declared(id, ty, slot, &field_slots, vf, &mut sf);
        self.bind_declared(id, ty, slot, &field_slots, vt, &mut st);
        State::make_split(flag_id, sf, st)
    }

    fn pop_locals(&mut self, mark: usize, s: &mut State) {
        while self.locals.len() > mark {
            let l = self.locals.pop().expect("checked above");
            if let Some(t) = l.slot {
                self.release(t, s);
            }
            for (t, _) in l.field_slots.into_iter().flatten() {
                self.release(t, s);
            }
            s.remove_local(l.id);
            self.bools.remove(&l.id);
        }
    }

    fn pop_locals_pair(&mut self, mark: usize, a: &mut State, b: &mut State) {
        while self.locals.len() > mark {
            let l = self.locals.pop().expect("checked above");
            if let Some(t) = l.slot {
                a.forget_slot(t);
                b.forget_slot(t);
                self.live[t as usize] = false;
                self.gens[t as usize] = self.fresh();
            }
            for (t, _) in l.field_slots.into_iter().flatten() {
                a.forget_slot(t);
                b.forget_slot(t);
                self.live[t as usize] = false;
                self.gens[t as usize] = self.fresh();
            }
            a.remove_local(l.id);
            b.remove_local(l.id);
            self.bools.remove(&l.id);
        }
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        let base = self.frame().base;
        (base..self.locals.len())
            .rev()
            .find(|&i| self.locals[i].name == name)
    }

    fn read_local(&self, i: usize, s: &State) -> AVal {
        let l = &self.locals[i];
        match l.slot {
            Some(t) if matches!(l.ty, Ty::Int(_)) => AVal::Int(self.term(t, s)),
            Some(t) => AVal::Seq {
                len: self.term(t, s),
                elem: match s.shape(l.id) {
                    Some(AVal::Seq { elem, .. }) => elem.clone(),
                    _ => match top_of(&l.ty) {
                        AVal::Seq { elem, .. } => elem,
                        _ => None,
                    },
                },
            },
            None if !l.field_slots.is_empty() => {
                let n = l.field_slots.len();
                let mut fields = match s.shape(l.id) {
                    Some(AVal::Rec(fs)) if fs.len() == n => fs.clone(),
                    _ => vec![AVal::Top; n],
                };
                for (idx, slot_info) in l.field_slots.iter().enumerate() {
                    if let Some((t, fty)) = slot_info {
                        if matches!(fty, Ty::Int(_)) {
                            fields[idx] = AVal::Int(self.term(*t, s));
                        } else {
                            let elem = match fields.get(idx) {
                                Some(AVal::Seq { elem, .. }) => elem.clone(),
                                _ => match top_of(fty) {
                                    AVal::Seq { elem, .. } => elem,
                                    _ => None,
                                },
                            };
                            fields[idx] = AVal::Seq {
                                len: self.term(*t, s),
                                elem,
                            };
                        }
                    }
                }
                AVal::Rec(fields)
            }
            None => s.shape(l.id).cloned().unwrap_or_else(|| top_of(&l.ty)),
        }
    }

    fn havoc_flat(
        &self,
        id: u32,
        ty: &Ty,
        slot: Option<u16>,
        field_slots: &[Option<(u16, Ty)>],
        s: &mut State,
    ) {
        s.shapes.remove(&id);
        s.call_origins.remove(&id);
        s.bool_vals.remove(&id);
        if let Some(t) = slot {
            s.zone.forget(t as usize);
            let a = match ty {
                Ty::Int(k) => {
                    let (lo, hi) = range_of(*k);
                    AInt::range(lo, hi)
                }
                _ => AInt::range(0, MAX_LEN),
            };
            self.bind(t, &a, s);
        }
        for (t, fty) in field_slots.iter().flatten() {
            s.zone.forget(*t as usize);
            let a = match fty {
                Ty::Int(k) => {
                    let (lo, hi) = range_of(*k);
                    AInt::range(lo, hi)
                }
                _ => AInt::range(0, MAX_LEN),
            };
            self.bind(*t, &a, s);
        }
    }

    /// Drops every fact about a local: a loop assigns it.
    fn havoc(&mut self, i: usize, s: &mut State) {
        self.touch(i);
        let (slot, field_slots, id, ty) = {
            let l = &self.locals[i];
            (l.slot, l.field_slots.clone(), l.id, l.ty.clone())
        };
        if let Some(t) = slot {
            self.gens[t as usize] = self.fresh();
        }
        for (t, _) in field_slots.iter().flatten() {
            self.gens[*t as usize] = self.fresh();
        }
        if let Some((flag_id, pair)) = s.split.take() {
            if flag_id == id {
                self.havoc_flat(id, &ty, slot, &field_slots, s);
            } else {
                let (mut sf, mut st) = *pair;
                self.havoc_flat(id, &ty, slot, &field_slots, &mut sf);
                self.havoc_flat(id, &ty, slot, &field_slots, &mut st);
                *s = State::make_split(flag_id, sf, st);
            }
            return;
        }
        self.havoc_flat(id, &ty, slot, &field_slots, s);
    }

    fn assign_flat(&mut self, i: usize, v: AVal, s: &mut State, bump_gens: bool) {
        let (slot, field_slots, id, ty) = {
            let l = &self.locals[i];
            (l.slot, l.field_slots.clone(), l.id, l.ty.clone())
        };
        s.call_origins.remove(&id);
        s.bool_vals.remove(&id);
        if slot.is_none() && !field_slots.is_empty() {
            if mutant(83) {
                return;
            }
            if matches!(v, AVal::Never) {
                s.kill();
                return;
            }
            let n = field_slots.len();
            let new_fields: Vec<AVal> = match v {
                AVal::Rec(fs) if fs.len() == n => fs,
                _ => vec![AVal::Top; n],
            };
            let own_slots: Vec<u16> = field_slots
                .iter()
                .filter_map(|opt| opt.as_ref().map(|(t, _)| *t))
                .collect();
            enum FieldUpdate {
                Temp(u16, u16),
                Fallback(u16, AInt),
            }
            let mut updates: Vec<FieldUpdate> = Vec::with_capacity(own_slots.len());
            let mut kept_fields = Vec::with_capacity(n);
            for (slot_info, fval) in field_slots.into_iter().zip(new_fields) {
                let Some((t, fty)) = slot_info else {
                    kept_fields.push(fval);
                    continue;
                };
                if matches!(fval, AVal::Never) {
                    for u in updates {
                        if let FieldUpdate::Temp(_, tmp) = u {
                            self.release(tmp, s);
                        }
                    }
                    s.kill();
                    return;
                }
                let (a, elem) = if matches!(fty, Ty::Int(_)) {
                    (self.int_of(&fval, &fty), None)
                } else {
                    (
                        len_of(&fval),
                        if int_list(&fty) { elem_of(&fval) } else { None },
                    )
                };
                if a.is_none() {
                    for u in updates {
                        if let FieldUpdate::Temp(_, tmp) = u {
                            self.release(tmp, s);
                        }
                    }
                    s.kill();
                    return;
                }
                match self.alloc(s) {
                    Some(tmp) => {
                        self.bind(tmp, &a, s);
                        updates.push(FieldUpdate::Temp(t, tmp));
                    }
                    None => {
                        let zero = ZERO as u16;
                        let mut settled = AInt::range(
                            a.lo.max(self.best_low(s, &a, zero)),
                            a.hi.min(self.best_up(s, &a, zero)),
                        );
                        for b in &a.lows {
                            if self.valid(b) && !own_slots.contains(&b.slot) {
                                push(&mut settled.lows, *b);
                            }
                        }
                        for b in &a.ups {
                            if self.valid(b) && !own_slots.contains(&b.slot) {
                                push(&mut settled.ups, *b);
                            }
                        }
                        updates.push(FieldUpdate::Fallback(t, settled));
                    }
                }
                kept_fields.push(match elem {
                    Some(e) => AVal::Seq {
                        len: AInt::range(0, MAX_LEN),
                        elem: Some(Box::new(e)),
                    },
                    None => AVal::Top,
                });
            }
            for u in updates {
                match u {
                    FieldUpdate::Temp(t, tmp) => {
                        s.zone.copy_term(tmp as usize, t as usize);
                        self.release(tmp, s);
                        if bump_gens {
                            self.gens[t as usize] = self.fresh();
                        }
                    }
                    FieldUpdate::Fallback(t, a) => {
                        s.zone.forget(t as usize);
                        if bump_gens {
                            self.gens[t as usize] = self.fresh();
                        }
                        self.bind(t, &a, s);
                    }
                }
            }
            if kept_fields.iter().all(|f| *f == AVal::Top) {
                s.shapes.remove(&id);
            } else {
                s.set_shape(id, AVal::Rec(kept_fields));
            }
            return;
        }
        let Some(t) = slot else {
            let kept = match (&ty, v) {
                (Ty::Int(_), v) => AVal::Int(self.int_of(&v, &ty)),
                (_, v) => v,
            };
            if kept == AVal::Top {
                s.shapes.remove(&id);
            } else {
                s.set_shape(id, kept);
            }
            return;
        };
        let (a, elem) = if matches!(ty, Ty::Int(_)) {
            (self.int_of(&v, &ty), None)
        } else {
            (len_of(&v), if int_list(&ty) { elem_of(&v) } else { None })
        };
        if a.is_none() {
            s.kill();
            return;
        }
        if mutant(25) {
            self.bind(t, &a, s);
            return;
        }
        let on_itself = |list: &[Bound]| {
            list.iter()
                .find(|b| b.slot == t && self.valid(b))
                .map(|b| b.k)
        };
        match (on_itself(&a.lows), on_itself(&a.ups)) {
            // `x = x + k`: every fact about `x` moves by `k`.
            (Some(k), Some(k2)) if k == k2 => {
                if !mutant(24) {
                    s.zone.shift(t as usize, k);
                }
                if bump_gens {
                    self.gens[t as usize] = self.fresh();
                }
                self.bind(t, &AInt::range(a.lo, a.hi), s);
            }
            _ => match self.alloc(s) {
                // The new number gets a term of its own first, so what it is known to
                // be against the old one is kept against every other term.
                Some(tmp) => {
                    self.bind(tmp, &a, s);
                    s.zone.copy_term(tmp as usize, t as usize);
                    self.release(tmp, s);
                    if bump_gens {
                        self.gens[t as usize] = self.fresh();
                    }
                }
                None => {
                    s.zone.forget(t as usize);
                    if bump_gens {
                        self.gens[t as usize] = self.fresh();
                    }
                    self.bind(t, &a, s);
                }
            },
        }
        match elem {
            Some(e) => {
                s.set_shape(
                    id,
                    AVal::Seq {
                        len: AInt::range(0, MAX_LEN),
                        elem: Some(Box::new(e)),
                    },
                );
            }
            None => {
                s.shapes.remove(&id);
            }
        }
    }

    fn bump_local_gens(&mut self, i: usize) {
        let (slot, field_slots) = {
            let l = &self.locals[i];
            (l.slot, l.field_slots.clone())
        };
        if let Some(t) = slot {
            self.gens[t as usize] = self.fresh();
        }
        for (t, _) in field_slots.into_iter().flatten() {
            self.gens[t as usize] = self.fresh();
        }
    }

    fn assign(&mut self, i: usize, v: AVal, s: &mut State) {
        if let Some((flag_id, pair)) = s.split.take() {
            let (sf, st) = *pair;
            *s = self.assign_pair(i, v.clone(), v, flag_id, sf, st);
            return;
        }
        self.touch(i);
        self.assign_flat(i, v, s, true);
    }

    fn assign_pair(
        &mut self,
        i: usize,
        vf: AVal,
        vt: AVal,
        flag_id: u32,
        mut sf: State,
        mut st: State,
    ) -> State {
        sf.flatten();
        st.flatten();
        self.touch(i);
        self.assign_flat(i, vf, &mut sf, false);
        self.assign_flat(i, vt, &mut st, false);
        self.bump_local_gens(i);
        State::make_split(flag_id, sf, st)
    }

    // Sites.

    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        s: &State,
        span: Span,
        kind: Kind,
        part: u16,
        what: &str,
        proved: bool,
        fails: bool,
        condition: &dyn Fn(&Self) -> String,
    ) {
        if let Some(open) = self.lemma_check_open.as_mut()
            && !s.is_dead()
            && (self.gave_up || !proved)
        {
            *open = true;
        }
        if self.quiet > 0 {
            return;
        }
        let key = (span.start, span.end, kind, part);
        let reached = !s.is_dead();
        let (proved, fails) = if self.gave_up {
            (false, false)
        } else {
            (proved, fails && !proved)
        };
        let text = (reached && !proved).then(|| condition(self));
        let gave_up = self.gave_up;
        let seen = self.sites.entry(key).or_insert_with(|| Seen {
            what: what.to_string(),
            reached: false,
            proved: true,
            fails: true,
            condition: None,
            gave_up: false,
            in_task: false,
        });
        seen.in_task |= kind == Kind::Requires && self.spawning == Some(span);
        if !reached {
            return;
        }
        seen.reached = true;
        seen.proved &= proved;
        seen.fails &= fails;
        seen.gave_up |= gave_up && !proved;
        if seen.condition.is_none() {
            seen.condition = text;
        }
    }

    /// The site of an index or a start: `from <= i` and `i + width <= len`. After it,
    /// both hold.
    #[allow(clippy::too_many_arguments)]
    fn check_at(
        &mut self,
        s: &mut State,
        span: Span,
        kind: Kind,
        what: &str,
        i: &AInt,
        len: &AInt,
        width: i128,
        from: i128,
        texts: &dyn Fn(&Self) -> (String, String),
    ) {
        let low = AInt::constant(from);
        let lower = self.implies_le(s, &low, 0, i);
        let upper = self.implies_le(s, i, width, len);
        let fails = self.implies_le(s, i, 1, &low) || self.implies_le(s, len, 1 - width, i);
        self.record(s, span, kind, 0, what, lower && upper, fails, &|me| {
            let (it, lt) = texts(me);
            let mut parts = Vec::new();
            if !lower {
                parts.push(format!("{it} >= {from}"));
            }
            if !upper {
                parts.push(match width {
                    0 => format!("{it} <= {lt}"),
                    1 => format!("{it} < {lt}"),
                    w => format!("{it} + {w} <= {lt}"),
                });
            }
            parts.join(" && ")
        });
        self.assume_le(s, &low, 0, i);
        self.assume_le(s, i, width, len);
    }

    // Arithmetic.

    fn sub(&self, s: &State, a: &AInt, b: &AInt) -> AInt {
        if a.is_none() || b.is_none() {
            return AInt::none();
        }
        let mut r = AInt::range(
            add_lo(a.lo, if mutant(61) { -b.lo } else { -b.hi }),
            add_hi(a.hi, -b.lo),
        );
        if !s.is_dead() {
            // `a <= ta + ka` and `b >= tb + kb` give `a - b <= (ta - tb) + ka - kb`.
            for (ta, ka) in self.uppers(a) {
                for (tb, kb) in self.lowers(b) {
                    let u = if mutant(62) {
                        s.zone.upper(tb, ta)
                    } else {
                        s.zone.upper(ta, tb)
                    };
                    if u < INF {
                        r.hi = r.hi.min(u + ka - kb);
                    }
                }
            }
            for (ta, ka) in self.lowers(a) {
                for (tb, kb) in self.uppers(b) {
                    let u = s.zone.upper(tb, ta);
                    if u < INF {
                        r.lo = r.lo.max(ka - kb - u);
                    }
                }
            }
        }
        if b.lo > -INF {
            for u in &a.ups {
                push(
                    &mut r.ups,
                    Bound {
                        k: u.k - b.lo,
                        ..*u
                    },
                );
            }
        }
        if b.hi < INF {
            for l in &a.lows {
                push(
                    &mut r.lows,
                    Bound {
                        k: l.k - b.hi,
                        ..*l
                    },
                );
            }
        }
        r
    }

    /// `a / b` or `a % b` where `b` is not zero.
    fn divide(&self, rem: bool, a: &AInt, b: &AInt) -> AInt {
        if a.is_none() || b.is_none() {
            return AInt::none();
        }
        let b_lo = if b.lo == 0 { 1 } else { b.lo };
        let b_hi = if b.hi == 0 { -1 } else { b.hi };
        if b_lo > b_hi {
            return AInt::none();
        }
        if rem {
            let (lo, hi) = rem_range(a.lo, a.hi, b_lo, b_hi);
            let mut r = AInt::range(lo, hi);
            if a.lo >= 0 {
                r.ups = a.ups.clone();
            }
            if b_lo >= 1 {
                for u in &b.ups {
                    push(&mut r.ups, Bound { k: u.k - 1, ..*u });
                }
            }
            r
        } else {
            let (lo, hi) = div_range(a.lo, a.hi, b_lo, b_hi);
            let mut r = AInt::range(lo, hi);
            if a.lo >= 0 && b_lo >= 1 {
                r.ups = a.ups.clone();
            }
            r
        }
    }

    /// The source of the condition under which `l op r` fits `k`.
    fn fits_text(
        &self,
        op: BinOp,
        k: IntKind,
        l: ExprId,
        r: ExprId,
        up: bool,
        down: bool,
    ) -> String {
        let (a, b) = (self.src(l), self.src(r));
        let (min, max) = range_of(k);
        let literal = match self.frame().f.exprs[r.0 as usize].kind {
            ExprKind::Int(v) => Some(v as i128),
            _ => None,
        };
        match (op, literal) {
            (BinOp::Add, Some(c)) if up && !down => return format!("{a} <= {}", max - c),
            (BinOp::Sub, Some(c)) if down && !up => return format!("{a} >= {}", min + c),
            _ => {}
        }
        if !k.signed() {
            return match op {
                BinOp::Add => format!("{a} <= {max} - {b}"),
                BinOp::Sub => format!("{a} >= {b}"),
                _ => format!("{b} == 0 || {a} <= {max} / {b}"),
            };
        }
        if k == IntKind::I64 {
            let f = match op {
                BinOp::Add => "int_add_checked",
                BinOp::Sub => "int_sub_checked",
                _ => "int_mul_checked",
            };
            return format!("{f}({a}, {b}) != None");
        }
        let sym = op.symbol();
        let wide = format!("int_of_i32({a}) {sym} int_of_i32({b})");
        let mut parts = Vec::new();
        if down {
            parts.push(format!("{wide} >= {min}"));
        }
        if up {
            parts.push(format!("{wide} <= {max}"));
        }
        parts.join(" && ")
    }

    /// `l op r` on integers of kind `k`: its sites and its number.
    #[allow(clippy::too_many_arguments)]
    fn arith(
        &mut self,
        s: &mut State,
        span: Span,
        op: BinOp,
        k: IntKind,
        l: ExprId,
        r: ExprId,
        a: &AInt,
        b: &AInt,
    ) -> AInt {
        let (min, max) = range_of(k);
        let raw = match op {
            BinOp::Add => add(a, b),
            BinOp::Sub => self.sub(s, a, b),
            BinOp::Mul => mul(a, b),
            _ => {
                let one = AInt::constant(1);
                let zero = AInt::constant(0);
                let above = if mutant(8) {
                    self.implies_le(s, &zero, 0, b)
                } else {
                    self.implies_le(s, &one, 0, b)
                };
                let below = self.implies_le(s, b, 1, &zero);
                self.record(
                    s,
                    span,
                    Kind::ZeroDivision,
                    0,
                    op.symbol(),
                    above || below || self.apart(s, b, 0),
                    b.as_constant() == Some(0),
                    &|me| format!("{} != 0", me.src(r)),
                );
                if b.as_constant() == Some(0) {
                    s.kill();
                } else if self.implies_le(s, &zero, 0, b) {
                    self.assume_le(s, &one, 0, b);
                } else if self.implies_le(s, b, 0, &zero) {
                    self.assume_le(s, b, 1, &zero);
                } else {
                    self.assume_ne(s, b, &zero);
                }
                if k.signed() {
                    // The one overflow: the smallest number by -1.
                    let safe = self.apart(s, a, min) || self.apart(s, b, -1);
                    let fails = a.as_constant() == Some(min) && b.as_constant() == Some(-1);
                    let drop = if op == BinOp::Div { 6 } else { 7 };
                    self.record(
                        s,
                        span,
                        Kind::Overflow,
                        0,
                        op.symbol(),
                        safe || mutant(drop),
                        fails,
                        &|me| format!("{} != {min} || {} != -1", me.src(l), me.src(r)),
                    );
                    if fails {
                        s.kill();
                    }
                }
                return self.divide(op == BinOp::Rem, a, b).clamp(min, max);
            }
        };
        let up = raw.hi > max;
        let down = raw.lo < min;
        let dropped = match op {
            BinOp::Add => mutant(3) && !down,
            BinOp::Sub => mutant(4) && !up,
            _ => mutant(5),
        };
        self.record(
            s,
            span,
            Kind::Overflow,
            0,
            op.symbol(),
            (!up && !down) || dropped,
            raw.lo > max || raw.hi < min,
            &|me| me.fits_text(op, k, l, r, up, down),
        );
        let out = raw.clamp(min, max);
        if out.is_none() {
            s.kill();
        }
        out
    }

    /// `a op b` for a bit operator: the site of a shift's count, and the number.
    #[allow(clippy::too_many_arguments)]
    fn bits(
        &mut self,
        s: &mut State,
        span: Span,
        op: BinOp,
        k: IntKind,
        r: ExprId,
        a: &AInt,
        b: &AInt,
    ) -> AInt {
        let (min, max) = range_of(k);
        let any = AInt::range(min, max);
        if a.is_none() || b.is_none() {
            return AInt::none();
        }
        match op {
            BinOp::BitAnd => {
                // `x & m` with `m >= 0` is from 0 to `m`.
                let known: Vec<&AInt> = [a, b].into_iter().filter(|x| x.lo >= 0).collect();
                if known.is_empty() {
                    return any;
                }
                let hi = known.iter().map(|x| x.hi).min().unwrap_or(INF);
                let mut out = AInt::range(0, if mutant(41) { hi - 1 } else { hi });
                for x in known {
                    for u in &x.ups {
                        push(&mut out.ups, *u);
                    }
                }
                out.clamp(min, max)
            }
            BinOp::BitOr | BinOp::BitXor => {
                if a.lo >= 0 && b.lo >= 0 && a.hi < INF && b.hi < INF {
                    // Both are below a power of two, so the result is.
                    let top = a.hi.max(b.hi);
                    let mut p: i128 = 1;
                    while p <= top {
                        p <<= 1;
                    }
                    let lo = if op == BinOp::BitOr {
                        a.lo.max(b.lo)
                    } else {
                        0
                    };
                    AInt::range(lo, if mutant(64) { p / 2 - 1 } else { p - 1 }).clamp(min, max)
                } else {
                    any
                }
            }
            _ => {
                let width = k.bits() as i128;
                let zero = AInt::constant(0);
                let last = AInt::constant(if mutant(10) { width } else { width - 1 });
                let lower = self.implies_le(s, &zero, 0, b) || mutant(11);
                let upper = self.implies_le(s, b, 0, &last);
                let fails = self.implies_le(s, b, 1, &zero)
                    || self.implies_le(s, &AInt::constant(width), 0, b);
                self.record(
                    s,
                    span,
                    Kind::Shift,
                    0,
                    op.symbol(),
                    lower && upper,
                    fails,
                    &|me| {
                        let n = me.src(r);
                        let mut parts = Vec::new();
                        if !lower {
                            parts.push(format!("{n} >= 0"));
                        }
                        if !upper {
                            parts.push(format!("{n} < {width}"));
                        }
                        parts.join(" && ")
                    },
                );
                self.assume_le(s, &zero, 0, b);
                self.assume_le(s, b, 0, &AInt::constant(width - 1));
                let n_lo = b.lo.clamp(0, width - 1) as u32;
                let n_hi = b.hi.clamp(0, width - 1) as u32;
                if op == BinOp::Shr {
                    if a.lo >= 0 {
                        let mut out = AInt::range(
                            a.lo >> n_hi,
                            if a.hi >= INF {
                                INF
                            } else if mutant(65) {
                                a.hi >> n_hi
                            } else {
                                a.hi >> n_lo
                            },
                        );
                        out.ups = a.ups.clone();
                        out.clamp(min, max)
                    } else {
                        // A negative number shifted right stays negative and is no
                        // smaller.
                        AInt::range(a.lo.min(0), a.hi.max(0)).clamp(min, max)
                    }
                } else {
                    // When no bit leaves the type, the shift is a multiplication.
                    let stays = a.lo >= 0 && a.hi < INF && (mutant(40) || (a.hi << n_hi) <= max);
                    if stays {
                        AInt::range(a.lo << n_lo, a.hi << n_hi)
                    } else {
                        any
                    }
                }
            }
        }
    }

    // Conditions.

    fn assume_rel(&self, s: &mut State, op: BinOp, a: &AInt, b: &AInt) {
        match op {
            BinOp::Lt => self.assume_le(s, a, if mutant(12) { 2 } else { 1 }, b),
            BinOp::Le => self.assume_le(s, a, 0, b),
            BinOp::Gt => self.assume_le(s, b, 1, a),
            BinOp::Ge => self.assume_le(s, b, 0, a),
            BinOp::Eq => {
                if b.as_constant().is_some_and(|c| self.apart(s, a, c))
                    || a.as_constant().is_some_and(|c| self.apart(s, b, c))
                {
                    s.kill();
                }
                self.assume_le(s, a, 0, b);
                self.assume_le(s, b, 0, a);
            }
            BinOp::Ne => self.assume_ne(s, a, b),
            _ => {}
        }
    }

    /// If `pat` binds a single integer (directly or inside `Some`/`Ok`/`Err`) whose
    /// abstract value is a small finite set of constants (`exact_set`), returns one
    /// `AVal` per constant so the arm can be analysed per concrete value.
    fn split_match_values(pat: &Pattern, v: &AVal, ty: &Ty) -> Option<Vec<AVal>> {
        match &pat.kind {
            PatKind::Bind(_) => {
                if let (AVal::Int(a), Ty::Int(_)) = (v, ty)
                    && let Some(xs) = &a.exact_set
                {
                    return Some(xs.iter().map(|&c| AVal::Int(AInt::constant(c))).collect());
                }
                None
            }
            PatKind::Ctor { path, args }
                if args.len() == 1
                    && path.len() == 1
                    && matches!(args[0].kind, PatKind::Bind(_)) =>
            {
                let name = path.last().map_or("", |i| &*i.text);
                match (v, ty, name) {
                    (AVal::Opt(p), Ty::Option(t), "Some") => {
                        if let (AVal::Int(a), Ty::Int(_)) = (p.as_ref(), t.as_ref())
                            && let Some(xs) = &a.exact_set
                        {
                            return Some(
                                xs.iter()
                                    .map(|&c| AVal::Opt(Box::new(AVal::Int(AInt::constant(c)))))
                                    .collect(),
                            );
                        }
                        None
                    }
                    (AVal::Res(o, e), Ty::Result(t, _), "Ok") => {
                        if let (AVal::Int(a), Ty::Int(_)) = (o.as_ref(), t.as_ref())
                            && let Some(xs) = &a.exact_set
                        {
                            return Some(
                                xs.iter()
                                    .map(|&c| {
                                        AVal::Res(Box::new(AVal::Int(AInt::constant(c))), e.clone())
                                    })
                                    .collect(),
                            );
                        }
                        None
                    }
                    (AVal::Res(o, e), Ty::Result(_, t), "Err") => {
                        if let (AVal::Int(a), Ty::Int(_)) = (e.as_ref(), t.as_ref())
                            && let Some(xs) = &a.exact_set
                        {
                            return Some(
                                xs.iter()
                                    .map(|&c| {
                                        AVal::Res(o.clone(), Box::new(AVal::Int(AInt::constant(c))))
                                    })
                                    .collect(),
                            );
                        }
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The states in which a `Bool` expression is true and in which it is false.
    fn cond(&mut self, id: ExprId, mut s: State) -> (State, State) {
        if let Some((_, pair)) = s.split.take() {
            let (sf, st) = *pair;
            let (mut tf, mut ff) = self.cond(id, sf);
            let (tt, ft) = self.cond(id, st);
            tf.join(&tt);
            ff.join(&ft);
            return (tf, ff);
        }
        self.tick();
        let fr = self.frame();
        let e = &fr.f.exprs[id.0 as usize];
        match &e.kind {
            ExprKind::Bool(b) => {
                let mut other = s.clone();
                other.kill();
                if *b { (s, other) } else { (other, s) }
            }
            ExprKind::Unary(UnOp::Not, x) => {
                let (t, f) = self.cond(*x, s);
                if mutant(14) { (t, f) } else { (f, t) }
            }
            ExprKind::Binary(BinOp::And, l, r) => {
                let (lt, mut lf) = self.cond(*l, s);
                let (rt, rf) = self.cond(*r, lt);
                if !mutant(15) {
                    lf.join(&rf);
                }
                (rt, lf)
            }
            ExprKind::Binary(BinOp::Or, l, r) => {
                let (mut lt, lf) = self.cond(*l, s);
                let (rt, rf) = self.cond(*r, lf);
                if !mutant(16) {
                    lt.join(&rt);
                }
                (lt, rf)
            }
            ExprKind::Binary(
                op @ (BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne),
                l,
                r,
            ) => {
                let lt = &fr.ann.tys[l.0 as usize];
                let lv = self.value(*l, &mut s);
                let rv = self.value(*r, &mut s);
                if !matches!(lt, Ty::Int(_)) {
                    return (s.clone(), s);
                }
                let a = self.int_of(&lv, lt);
                let b = self.int_of(&rv, lt);
                let not = match op {
                    BinOp::Lt if mutant(13) => BinOp::Gt,
                    BinOp::Lt => BinOp::Ge,
                    BinOp::Le => BinOp::Gt,
                    BinOp::Gt => BinOp::Le,
                    BinOp::Ge => BinOp::Lt,
                    BinOp::Eq => BinOp::Ne,
                    _ => BinOp::Eq,
                };
                let mut t = s.clone();
                self.assume_rel(&mut t, *op, &a, &b);
                self.assume_rel(&mut s, not, &a, &b);
                (t, s)
            }
            // `if c { a } else { b }` is true where `c` and `a` are, or `b` without `c`.
            ExprKind::If(c, a, b) if self.law => {
                let (t, f) = self.cond(*c, s);
                let (mut at, mut af) = self.cond(*a, t);
                let (bt, bf) = self.cond(*b, f);
                at.join(&bt);
                if !mutant(82) {
                    af.join(&bf);
                }
                (at, af)
            }
            // `match scrut { pat => arm, ... }` in a law: true where the matching arm is.
            ExprKind::Match(scrut, arms) if self.law => {
                let v = self.value(*scrut, &mut s);
                let sty = &fr.ann.tys[scrut.0 as usize];
                let mut rest = s;
                let mut t = State::dead();
                let mut f = State::dead();
                for (pat, arm) in arms {
                    if let Some(cases) = Self::split_match_values(pat, &v, sty) {
                        for cv in cases {
                            let mut a = rest.clone();
                            let mark = self.locals.len();
                            self.pattern(pat, &cv, sty, &mut a, None);
                            let (mut at, mut af) = self.cond(*arm, a);
                            self.pop_locals_pair(mark, &mut at, &mut af);
                            t.join(&at);
                            f.join(&af);
                        }
                    } else {
                        let mut a = rest.clone();
                        let mark = self.locals.len();
                        self.pattern(pat, &v, sty, &mut a, Some(&mut rest));
                        let (mut at, mut af) = self.cond(*arm, a);
                        self.pop_locals_pair(mark, &mut at, &mut af);
                        t.join(&at);
                        f.join(&af);
                    }
                }
                (t, f)
            }
            // A `Bool` local: in a law, re-read its defining expression while its inputs
            // are unchanged (also intersecting with any known constant value); in all
            // functions, use its tracked constant value or branch on `true` vs `false`.
            ExprKind::Name(n) => {
                let local_info = self
                    .lookup(&n.text)
                    .filter(|&i| self.locals[i].ty == Ty::Bool)
                    .map(|i| self.locals[i].id);
                if self.law
                    && let Some(source) = self.bool_source(&n.text)
                    && self.rereads < MAX_REREADS
                {
                    let known = local_info.and_then(|lid| s.bool_vals.get(&lid).copied());
                    self.quiet += 1;
                    self.rereads += 1;
                    let (mut t, mut f) = self.cond(source, s);
                    self.rereads -= 1;
                    self.quiet -= 1;
                    if let Some(lid) = local_info {
                        match known {
                            Some(true) => f.kill(),
                            Some(false) => t.kill(),
                            None => {}
                        }
                        t.set_bool(lid, true);
                        f.set_bool(lid, false);
                    }
                    return (t, f);
                }
                if let Some(lid) = local_info {
                    if let Some(&b) = s.bool_vals.get(&lid) {
                        let mut other = s.clone();
                        other.kill();
                        return if b { (s, other) } else { (other, s) };
                    }
                    let mut t = s.clone();
                    t.set_bool(lid, true);
                    s.set_bool(lid, false);
                    return (t, s);
                }
                (s.clone(), s)
            }
            ExprKind::Call { .. } => {
                self.true_when = None;
                self.value(id, &mut s);
                let mut t = s.clone();
                if let Some((lo, hi)) = self.true_when.take() {
                    self.assume_le(&mut t, &lo, 0, &hi);
                }
                (t, s)
            }
            _ => {
                self.value(id, &mut s);
                (s.clone(), s)
            }
        }
    }

    // The `Bool` names of a law.

    /// The local at `i` has a new value, or a loop gives it one: a `Bool` name computed
    /// from it is no longer known by its expression, and neither is the local itself.
    fn touch(&mut self, i: usize) {
        self.locals[i].version = self.fresh();
        let id = self.locals[i].id;
        self.bools.remove(&id);
    }

    /// Keeps what the `Bool` name about to be declared is computed from. Called before
    /// the name is declared, so a name the expression reads is the one in scope there.
    ///
    /// Only an expression that can be read a second time is kept: one that has no
    /// statement (an assignment, a `return`, a `break`) and binds no name, so no block,
    /// function value, `match`, `select`, or `?`. A `select` binds what an arm received,
    /// and reading it a second time would be a second wait.
    fn keep_bool(&mut self, value: ExprId) {
        if !self.law || self.frames.len() != 1 {
            return;
        }
        let f: &'a FnDef = self.frame().f;
        let (mut exprs, mut assigned) = (Vec::new(), Vec::new());
        walk_expr(f, value, &mut exprs, &mut assigned);
        let mut reads = Vec::new();
        for x in exprs {
            match &f.exprs[x.0 as usize].kind {
                ExprKind::Match(..)
                | ExprKind::Block(..)
                | ExprKind::Lambda(_)
                | ExprKind::Try(_)
                | ExprKind::Select(_)
                | ExprKind::Spawn(_) => return,
                ExprKind::Name(n) => {
                    let name: &'a str = &n.text;
                    reads.push((name, self.local_now(name)));
                }
                _ => {}
            }
        }
        // The local declared next has the next id.
        self.bools
            .insert(self.next_id, BoolDef { expr: value, reads });
    }

    /// The local a name means here: its place, its id, and its version.
    fn local_now(&self, name: &str) -> Option<Meant> {
        let i = self.lookup(name)?;
        Some((i, self.locals[i].id, self.locals[i].version))
    }

    /// The expression a `Bool` name of a law was computed from, when every name the
    /// expression reads still means the same local with the same value.
    fn bool_source(&self, name: &str) -> Option<ExprId> {
        if self.frames.len() != 1 {
            return None;
        }
        let i = self.lookup(name)?;
        let def = self.bools.get(&self.locals[i].id)?;
        let same = (def.reads.iter()).all(|&(read, was)| self.local_now(read) == was);
        (same || mutant(83)).then_some(def.expr)
    }

    // Statements.

    fn block(&mut self, b: &'a Block, s: &mut State) {
        let mark = self.locals.len();
        for st in &b.stmts {
            self.stmt(st, s);
        }
        self.pop_locals(mark, s);
    }

    fn stmt(&mut self, st: &'a Stmt, s: &mut State) {
        self.tick();
        let fr = self.frame();
        match st {
            Stmt::Let { name, value, .. } => {
                let ty = &fr.ann.tys[value.0 as usize];
                if *ty == Ty::Bool {
                    self.last_call_origin = None;
                    let (mut t, mut f) = self.cond(*value, std::mem::replace(s, State::dead()));
                    let origin = self
                        .last_call_origin
                        .take()
                        .filter(|(oid, _)| *oid == *value)
                        .map(|(_, o)| o);
                    self.keep_bool(*value);
                    let idx = self.alloc_local(&name.text, ty, &mut t);
                    let lid = self.locals[idx].id;
                    t.set_bool(lid, true);
                    f.set_bool(lid, false);
                    t.join(&f);
                    *s = t;
                    if let Some(origin) = origin {
                        self.record_call_origin(idx, origin, s);
                    }
                } else if let Some((flag_id, pair)) = s.split.take() {
                    let (mut sf, mut st) = *pair;
                    self.last_call_origin = None;
                    let vf = self.value(*value, &mut sf);
                    let of = self
                        .last_call_origin
                        .take()
                        .filter(|(oid, _)| *oid == *value)
                        .map(|(_, o)| o);
                    self.last_call_origin = None;
                    let vt = self.value(*value, &mut st);
                    let ot = self
                        .last_call_origin
                        .take()
                        .filter(|(oid, _)| *oid == *value)
                        .map(|(_, o)| o);
                    *s = self.declare_pair(&name.text, ty, vf, vt, flag_id, sf, st);
                    let idx = self.locals.len() - 1;
                    if let Some((fid, mut p)) = s.split.take() {
                        if let Some(o) = of {
                            self.record_call_origin(idx, o, &mut p.0);
                        }
                        if let Some(o) = ot {
                            self.record_call_origin(idx, o, &mut p.1);
                        }
                        *s = State::make_split(fid, p.0, p.1);
                    } else if let Some(o) = of.filter(|o| ot.as_ref() == Some(o)) {
                        self.record_call_origin(idx, o, s);
                    }
                } else {
                    self.last_call_origin = None;
                    let v = self.value(*value, s);
                    let origin = self
                        .last_call_origin
                        .take()
                        .filter(|(oid, _)| *oid == *value)
                        .map(|(_, o)| o);
                    self.declare(&name.text, ty, v, s);
                    if let Some(origin) = origin {
                        let idx = self.locals.len() - 1;
                        self.record_call_origin(idx, origin, s);
                    }
                }
            }
            Stmt::Assign { target, value, .. } => {
                if let Some(i) = self.lookup(&target.text)
                    && self.locals[i].ty == Ty::Bool
                {
                    self.last_call_origin = None;
                    let (mut t, mut f) = self.cond(*value, std::mem::replace(s, State::dead()));
                    let origin = self
                        .last_call_origin
                        .take()
                        .filter(|(oid, _)| *oid == *value)
                        .map(|(_, o)| o);
                    self.touch(i);
                    let lid = self.locals[i].id;
                    t.remove_local(lid);
                    f.remove_local(lid);
                    t.set_bool(lid, true);
                    f.set_bool(lid, false);
                    t.join(&f);
                    *s = t;
                    if let Some(origin) = origin {
                        self.record_call_origin(i, origin, s);
                    }
                } else if let Some((flag_id, pair)) = s.split.take() {
                    let (mut sf, mut st) = *pair;
                    self.last_call_origin = None;
                    let vf = self.value(*value, &mut sf);
                    let of = self
                        .last_call_origin
                        .take()
                        .filter(|(oid, _)| *oid == *value)
                        .map(|(_, o)| o);
                    self.last_call_origin = None;
                    let vt = self.value(*value, &mut st);
                    let ot = self
                        .last_call_origin
                        .take()
                        .filter(|(oid, _)| *oid == *value)
                        .map(|(_, o)| o);
                    if let Some(i) = self.lookup(&target.text) {
                        *s = self.assign_pair(i, vf, vt, flag_id, sf, st);
                        if let Some((fid, mut p)) = s.split.take() {
                            if let Some(o) = of {
                                self.record_call_origin(i, o, &mut p.0);
                            }
                            if let Some(o) = ot {
                                self.record_call_origin(i, o, &mut p.1);
                            }
                            *s = State::make_split(fid, p.0, p.1);
                        } else if let Some(o) = of.filter(|o| ot.as_ref() == Some(o)) {
                            self.record_call_origin(i, o, s);
                        }
                    } else {
                        *s = State::make_split(flag_id, sf, st);
                    }
                } else {
                    self.last_call_origin = None;
                    let v = self.value(*value, s);
                    let origin = self
                        .last_call_origin
                        .take()
                        .filter(|(oid, _)| *oid == *value)
                        .map(|(_, o)| o);
                    if let Some(i) = self.lookup(&target.text) {
                        self.assign(i, v, s);
                        if let Some(origin) = origin {
                            self.record_call_origin(i, origin, s);
                        }
                    }
                }
            }
            Stmt::If {
                cond, then, els, ..
            } => {
                let (mut t, mut f) = self.cond(*cond, std::mem::replace(s, State::dead()));
                self.block(then, &mut t);
                match els.as_deref() {
                    Some(Else::Block(b)) => self.block(b, &mut f),
                    Some(Else::If(next)) => self.stmt(next, &mut f),
                    None => {}
                }
                if !mutant(18) {
                    t.join(&f);
                }
                *s = t;
            }
            Stmt::While { cond, body, .. } => self.looping(Some(*cond), None, None, body, s),
            Stmt::For {
                name, iter, body, ..
            } => {
                let elem_ty = match &fr.ann.tys[iter.0 as usize] {
                    Ty::List(t) => (**t).clone(),
                    _ => Ty::Error,
                };
                let (v, iter_len) = if let Some((flag_id, pair)) = s.split.take() {
                    let (mut sf, mut st) = *pair;
                    let it_f = self.value(*iter, &mut sf);
                    let it_t = self.value(*iter, &mut st);
                    let lf = len_of(&it_f);
                    let lt = len_of(&it_t);
                    let vf = match elem_of(&it_f) {
                        Some(e) if matches!(elem_ty, Ty::Int(_)) => AVal::Int(e),
                        _ => top_of(&elem_ty),
                    };
                    let vt = match elem_of(&it_t) {
                        Some(e) if matches!(elem_ty, Ty::Int(_)) => AVal::Int(e),
                        _ => top_of(&elem_ty),
                    };
                    let (f_dead, t_dead) = (sf.is_dead(), st.is_dead());
                    *s = State::make_split(flag_id, sf, st);
                    let len_pair = match (f_dead, t_dead) {
                        (true, _) => (lt.clone(), lt),
                        (_, true) => (lf.clone(), lf),
                        _ => (lf, lt),
                    };
                    (join_val(&vf, &vt), len_pair)
                } else {
                    let it = self.value(*iter, s);
                    let l = len_of(&it);
                    let v = match elem_of(&it) {
                        Some(e) if matches!(elem_ty, Ty::Int(_)) => AVal::Int(e),
                        _ => top_of(&elem_ty),
                    };
                    (v, (l.clone(), l))
                };
                let for_loop = if !s.is_dead() {
                    if let Some(len_slot) = self.alloc(s) {
                        if let Some(k_slot) = self.alloc(s) {
                            let zero = AInt::constant(0);
                            if let Some((flag_id, pair)) = s.split.take() {
                                let (mut sf, mut st) = *pair;
                                self.bind(len_slot, &iter_len.0, &mut sf);
                                self.bind(len_slot, &iter_len.1, &mut st);
                                self.bind(k_slot, &zero, &mut sf);
                                self.bind(k_slot, &zero, &mut st);
                                *s = State::make_split(flag_id, sf, st);
                            } else {
                                let l = join_int(&iter_len.0, &iter_len.1);
                                self.bind(len_slot, &l, s);
                                self.bind(k_slot, &zero, s);
                            }
                            Some((k_slot, len_slot))
                        } else {
                            self.release(len_slot, s);
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.looping(None, Some((&name.text, elem_ty, v)), for_loop, body, s);
                if let Some((k_slot, len_slot)) = for_loop {
                    self.release(k_slot, s);
                    self.release(len_slot, s);
                }
            }
            Stmt::Break { .. } => {
                if let Some(l) = self.loops.last_mut() {
                    l.breaks.push(s.clone());
                }
                s.kill();
            }
            Stmt::Continue { .. } => {
                if let Some(l) = self.loops.last_mut() {
                    l.continues.push(s.clone());
                }
                s.kill();
            }
            Stmt::Match { scrut, arms, .. } => {
                if let Some((_, pair)) = s.split.take() {
                    let (mut sf, mut st_true) = *pair;
                    self.stmt(st, &mut sf);
                    self.stmt(st, &mut st_true);
                    sf.join(&st_true);
                    *s = sf;
                    return;
                }
                let v = self.value(*scrut, s);
                let ty = &fr.ann.tys[scrut.0 as usize];
                let mut rest = std::mem::replace(s, State::dead());
                for arm in arms {
                    if let Some(cases) = Self::split_match_values(&arm.pat, &v, ty) {
                        for cv in cases {
                            let mut a = rest.clone();
                            let mark = self.locals.len();
                            self.pattern(&arm.pat, &cv, ty, &mut a, None);
                            self.block(&arm.body, &mut a);
                            self.pop_locals(mark, &mut a);
                            s.join(&a);
                        }
                    } else {
                        let mut a = rest.clone();
                        let mark = self.locals.len();
                        self.pattern(&arm.pat, &v, ty, &mut a, Some(&mut rest));
                        self.block(&arm.body, &mut a);
                        self.pop_locals(mark, &mut a);
                        s.join(&a);
                    }
                }
            }
            Stmt::Return { value: Some(v), .. }
                if self.law && self.lambdas == 0 && self.frames.len() == 1 =>
            {
                self.law_return(*v, s);
                s.kill();
            }
            Stmt::Return { value, .. } => {
                if let Some((_, pair)) = s.split.take() {
                    let (mut sf, mut st_true) = *pair;
                    self.stmt(st, &mut sf);
                    self.stmt(st, &mut st_true);
                    s.kill();
                    return;
                }
                let v = match value {
                    Some(v) => self.value(*v, s),
                    None => AVal::Top,
                };
                self.ret(v, s);
                s.kill();
            }
            Stmt::Expr { expr, .. } => {
                if let Some((flag_id, pair)) = s.split.take() {
                    let (mut sf, mut st_true) = *pair;
                    self.value(*expr, &mut sf);
                    self.value(*expr, &mut st_true);
                    *s = State::make_split(flag_id, sf, st_true);
                    return;
                }
                self.value(*expr, s);
            }
            Stmt::Select { select, .. } => {
                if let Some((_, pair)) = s.split.take() {
                    let (mut sf, mut st_true) = *pair;
                    self.stmt(st, &mut sf);
                    self.stmt(st, &mut st_true);
                    sf.join(&st_true);
                    *s = sf;
                    return;
                }
                let results = self.select_heads(select, s);
                let entry = std::mem::replace(s, State::dead());
                for (arm, v) in select.arms.iter().zip(results) {
                    let mut a = entry.clone();
                    let mark = self.locals.len();
                    self.select_bind(arm.bind.as_ref(), v, &mut a);
                    self.block(&arm.body, &mut a);
                    self.pop_locals(mark, &mut a);
                    s.join(&a);
                }
            }
            Stmt::Consume { .. } => {}
            Stmt::Lemma { args, span, .. } => {
                if let Some((flag_id, pair)) = s.split.take() {
                    let (mut sf, mut st_true) = *pair;
                    self.apply_lemma(*span, args, &mut sf);
                    self.apply_lemma(*span, args, &mut st_true);
                    *s = State::make_split(flag_id, sf, st_true);
                    return;
                }
                self.apply_lemma(*span, args, s);
            }
        }
    }

    /// The heads of the arms of a `select` (plan 095), which all run, in written order,
    /// before the task waits: the sites of the channel, the value, the task, and the time
    /// of each are recorded as for the calls alone. Returns what is known of each arm's
    /// result: of the `Option` of a `receive` and of the result of a `wait`, which are
    /// nothing (`facts::NO_ROW`).
    ///
    /// A `select` is no site of its own. It stops the program only when the run stops
    /// while it waits, when every task waits, or when a `send` arm's channel is closed,
    /// as `send`, `receive`, and `wait` alone do: none of those is an error of an
    /// analysed kind.
    fn select_heads<B>(&mut self, select: &'a Select<B>, s: &mut State) -> Vec<AVal> {
        enum Prepared<'a> {
            Call {
                id: ExprId,
                span: Span,
                callee: ExprId,
                args: &'a [ExprId],
                inputs: CallInputs,
            },
            Other(AVal),
        }
        let fr = self.frame();
        // Pass 1: evaluate every arm's head arguments and `after` expressions in written
        // order before any select operation validates or assumes its own preconditions
        // (such as `net_read` / `udp_recv` count bounds).
        let prepared: Vec<Prepared<'a>> = select
            .arms
            .iter()
            .map(|arm| match arm.on {
                SelectOn::Call(call) => {
                    let ex = &fr.f.exprs[call.0 as usize];
                    if let ExprKind::Call { callee, args, .. } = &ex.kind {
                        self.tick();
                        let inputs = self.eval_call_inputs(call, *callee, args, s);
                        Prepared::Call {
                            id: call,
                            span: ex.span,
                            callee: *callee,
                            args,
                            inputs,
                        }
                    } else {
                        Prepared::Other(self.value(call, s))
                    }
                }
                SelectOn::After(ms) => {
                    self.value(ms, s);
                    Prepared::Other(AVal::Top)
                }
                SelectOn::Otherwise => Prepared::Other(AVal::Top),
            })
            .collect();
        // Pass 2: check and apply each select call's operation preconditions and facts.
        prepared
            .into_iter()
            .map(|p| match p {
                Prepared::Call {
                    id,
                    span,
                    callee,
                    args,
                    inputs,
                } => self.finish_call(id, span, callee, args, inputs, s),
                Prepared::Other(v) => v,
            })
            .collect()
    }

    /// The local an arm's `as name` declares, with what is known of the arm's result.
    fn select_bind(&mut self, name: Option<&'a Ident>, v: AVal, s: &mut State) {
        let Some(name) = name.filter(|n| &*n.text != "_") else {
            return;
        };
        let fr = self.frame();
        let ty = (fr.ann.bindings.get(&name.span.start).cloned()).unwrap_or(Ty::Error);
        self.declare(&name.text, &ty, v, s);
    }

    /// A loop. `cond` is the condition of a `while`; `var` is the variable of a `for`;
    /// `for_loop` is `Some((k_slot, len_slot))` for a `for` loop tracking its implicit
    /// iteration counter `0 <= k <= len`.
    fn looping(
        &mut self,
        cond: Option<ExprId>,
        var: Option<LoopVar<'a>>,
        for_loop: Option<(u16, u16)>,
        body: &'a Block,
        s: &mut State,
    ) {
        if self.law && !mutant(85) {
            // A pass reads the body before the assignments of the pass before it are
            // in sight: no `Bool` name is read from a local the loop assigns.
            let fr = self.frame();
            let (mut exprs, mut assigned) = (Vec::new(), Vec::new());
            walk_block(fr.f, body, &mut exprs, &mut assigned);
            if let Some(c) = cond {
                walk_expr(fr.f, c, &mut exprs, &mut assigned);
            }
            for name in assigned {
                if let Some(i) = self.lookup(name) {
                    self.touch(i);
                }
            }
        }
        let entry = std::mem::replace(s, State::dead());
        let mut head = entry.clone();
        let mut stable = entry.is_dead();
        let saved_versions: Option<Vec<u32>> =
            mutant(85).then(|| self.locals.iter().map(|l| l.version).collect());
        if !stable && !self.gave_up {
            self.quiet += 1;
            // Suppress collecting `inlined_returns` during fixpoint search and narrowing
            // passes so only the final verified pass contributes return values.
            let saved_rets = self.inlined_returns.take();
            let mut last_next: Option<State> = None;
            for pass in 0..MAX_PASSES {
                if let Some(vs) = &saved_versions {
                    for (l, &v) in self.locals.iter_mut().zip(vs) {
                        l.version = v;
                    }
                }
                let (back, _) = self.pass(&head, cond, &var, for_loop, body);
                if self.gave_up {
                    break;
                }
                let mut next = entry.clone();
                next.join(&back);
                if next.within(&head) {
                    stable = true;
                    last_next = Some(next);
                    break;
                }
                if pass == 0 {
                    head.join(&next);
                } else {
                    head.widen(&next);
                }
            }
            // Post-fixpoint-verified narrowing: if `next = entry ⊔ pass(head)` is
            // strictly tighter than `head`, adopt `next` only after verifying that
            // `entry ⊔ pass(next) ⊑ next` holds as well.
            if stable && let Some(mut next) = last_next {
                for _ in 0..MAX_NARROW {
                    if self.gave_up || head.within(&next) {
                        break;
                    }
                    let (nback, _) = self.pass(&next, cond, &var, for_loop, body);
                    if self.gave_up {
                        break;
                    }
                    let mut nnext = entry.clone();
                    nnext.join(&nback);
                    if nnext.within(&next) {
                        head = next;
                        next = nnext;
                    } else {
                        break;
                    }
                }
            }
            self.inlined_returns = saved_rets;
            self.quiet -= 1;
        }
        if !stable {
            // No head was found that holds on every pass: take the state before the
            // loop without the locals the loop assigns.
            head = entry.clone();
            let fr = self.frame();
            let (mut exprs, mut assigned) = (Vec::new(), Vec::new());
            walk_block(fr.f, body, &mut exprs, &mut assigned);
            if let Some(c) = cond {
                walk_expr(fr.f, c, &mut exprs, &mut assigned);
            }
            for name in assigned {
                if let (Some(i), false) = (self.lookup(name), mutant(58)) {
                    self.havoc(i, &mut head);
                }
            }
            if let Some((k_slot, len_slot)) = for_loop {
                head.forget_slot(k_slot);
                head.add_zone(ZERO, k_slot as usize, 0);
                head.add_zone(k_slot as usize, len_slot as usize, 0);
            }
        }
        if mutant(19) {
            head = entry;
        }
        *s = self.pass(&head, cond, &var, for_loop, body).1;
    }

    /// One pass over a loop from `head`: the state at the end of the body (and at each
    /// `continue`), and the state after the loop.
    fn pass(
        &mut self,
        head: &State,
        cond: Option<ExprId>,
        var: &Option<LoopVar<'a>>,
        for_loop: Option<(u16, u16)>,
        body: &'a Block,
    ) -> (State, State) {
        let (mut t, f) = match cond {
            Some(c) => self.cond(c, head.clone()),
            None => {
                let mut t = head.clone();
                let mut f = head.clone();
                if let Some((k_slot, len_slot)) = for_loop {
                    // Entering a `for` iteration requires `k < len`; normal exit has `k >= len`.
                    t.add_zone(k_slot as usize, len_slot as usize, -1);
                    f.add_zone(len_slot as usize, k_slot as usize, 0);
                }
                (t, f)
            }
        };
        self.loops.push(Loop::default());
        let mark = self.locals.len();
        if let Some((name, ty, v)) = var {
            self.declare(name, ty, v.clone(), &mut t);
        }
        self.block(body, &mut t);
        self.pop_locals(mark, &mut t);
        let ctx = self.loops.pop().expect("pushed above");
        let mut back = t;
        if !mutant(21) {
            for mut c in ctx.continues {
                self.scrub(&mut c);
                back.join(&c);
            }
        }
        if let Some((k_slot, _)) = for_loop {
            back.shift_zone(k_slot as usize, 1);
        }
        let mut exit = f;
        if mutant(46) && cond.is_none() {
            exit = back.clone();
        }
        if let (true, Some(c)) = (mutant(47), cond) {
            exit = self.cond(c, head.clone()).0;
        }
        if !mutant(20) {
            for mut b in ctx.breaks {
                self.scrub(&mut b);
                exit.join(&b);
            }
        }
        (back, exit)
    }

    /// Binds the names of a pattern to the parts of `v` in the arm's state `s`. For a
    /// number pattern at the top, `rest` (the state of the arms after) learns that the
    /// number is another.
    fn pattern(
        &mut self,
        pat: &'a Pattern,
        v: &AVal,
        ty: &Ty,
        s: &mut State,
        rest: Option<&mut State>,
    ) {
        let fr = self.frame();
        match &pat.kind {
            PatKind::Wild | PatKind::Text(_) | PatKind::Bool(_) => {}
            PatKind::Or(pats) => {
                if !pats.is_empty() && pats.iter().all(|p| p.binds().is_empty()) {
                    let mut joined = State::dead();
                    let mut r = rest;
                    for (idx, p) in pats.iter().enumerate() {
                        if idx > 0 && mutant(82) {
                            break;
                        }
                        let mut branch = s.clone();
                        self.pattern(p, v, ty, &mut branch, r.as_deref_mut());
                        joined.join(&branch);
                    }
                    *s = joined;
                }
            }
            PatKind::Bind(name) => {
                let ty = fr
                    .ann
                    .bindings
                    .get(&name.span.start)
                    .cloned()
                    .unwrap_or_else(|| ty.clone());
                self.declare(&name.text, &ty, v.clone(), s);
            }
            PatKind::Int { value, negative } => {
                if let (AVal::Int(a), Ty::Int(_)) = (v, ty) {
                    let n = if *negative && !mutant(71) {
                        -(*value as i128)
                    } else {
                        *value as i128
                    };
                    let c = AInt::constant(n);
                    self.assume_rel(s, BinOp::Eq, a, &c);
                    if let Some(rest) = rest {
                        let op = if mutant(29) { BinOp::Eq } else { BinOp::Ne };
                        self.assume_rel(rest, op, a, &c);
                    }
                }
            }
            PatKind::Ctor { path, args } => {
                let name = path.last().map_or("", |i| &*i.text);
                let part: Option<(&AVal, &Ty)> = match (v, ty, name, path.len()) {
                    (AVal::Opt(p), Ty::Option(t), "Some", 1) => Some((p, t)),
                    (AVal::Res(o, _), Ty::Result(t, _), "Ok", 1) => Some((o, t)),
                    (AVal::Res(_, e), Ty::Result(_, t), "Err", 1) => Some((e, t)),
                    _ => None,
                };
                for (i, sub) in args.iter().enumerate() {
                    match part {
                        Some((p, t)) if i == 0 => {
                            if matches!(p, AVal::Never) {
                                s.kill();
                                self.pattern(sub, &AVal::Top, t, s, None);
                            } else {
                                self.pattern(sub, p, t, s, None);
                            }
                        }
                        _ => self.pattern(sub, &AVal::Top, &Ty::Error, s, None),
                    }
                }
            }
        }
    }

    /// A `return` of a law's body: a site of kind `law`, proved when the value returned
    /// is `true` on every run that reaches it. The site is reached when the value is
    /// computed: a `return` whose expression always stops returns nothing.
    fn law_return(&mut self, value: ExprId, s: &mut State) {
        let span = self.frame().f.exprs[value.0 as usize].span;
        let (mut t, f) = self.cond(value, std::mem::replace(s, State::dead()));
        let proved = f.is_dead() || mutant(84);
        let fails = t.is_dead();
        t.join(&f);
        // The condition is the expression returned. A report has one line per site, so
        // an expression of several lines is cut after its first.
        self.record(&t, span, Kind::Law, 0, "return", proved, fails, &|me| {
            let text = &me.frame().text[span.start as usize..span.end as usize];
            match text.split_once('\n') {
                Some((first, _)) => format!("{} ...", first.trim_end()),
                None => text.to_string(),
            }
        });
    }

    /// A `return` of `v` at `s`: each `ensures` line is a site.
    fn ret(&mut self, v: AVal, s: &State) {
        if self.lambdas > 0 {
            return;
        }
        if let Some((depth, mark)) = self.inlined_mark
            && self.frames.len() == depth
        {
            if !s.is_dead() {
                let settled = self.settle(v, mark, s);
                if let Some(rets) = self.inlined_returns.as_mut() {
                    rets.push((settled, s.clone()));
                }
            }
            return;
        }
        if self.frames.len() != 1 {
            return;
        }
        let fr = self.frame();
        if fr.f.ensures.is_empty() {
            return;
        }
        let mut st = s.clone();
        let mark = self.locals.len();
        let ty = self.ret_ty.clone();
        self.declare("result", &ty, v, &mut st);
        for &e in &fr.f.ensures {
            let span = fr.f.exprs[e.0 as usize].span;
            let (t, f) = self.cond(e, st.clone());
            let proved = f.is_dead() || mutant(27);
            self.record(
                &st,
                span,
                Kind::Ensures,
                0,
                "ensures",
                proved,
                t.is_dead(),
                &|me| me.frame().text[span.start as usize..span.end as usize].to_string(),
            );
            st = t;
        }
        self.pop_locals(mark, &mut st);
    }

    // Expressions.

    /// What is known about the value of an expression. The state moves past the
    /// expression: its sites are recorded and their checks are assumed.
    fn value(&mut self, id: ExprId, s: &mut State) -> AVal {
        s.flatten();
        self.tick();
        let fr = self.frame();
        let e = &fr.f.exprs[id.0 as usize];
        let ty = &fr.ann.tys[id.0 as usize];
        let res = &fr.ann.res[id.0 as usize];
        match &e.kind {
            ExprKind::Int(v) => AVal::Int(AInt::constant(*v as i128)),
            ExprKind::Byte(b) => AVal::Int(AInt::constant(*b as i128)),
            ExprKind::Float(_) | ExprKind::Bool(_) | ExprKind::Unit => AVal::Top,
            ExprKind::Text(t) => AVal::Seq {
                len: AInt::constant(if mutant(66) {
                    t.len() as i128
                } else {
                    t.chars().count() as i128
                }),
                elem: None,
            },
            ExprKind::Format(parts) => {
                for p in parts {
                    if let FormatPart::Expr(sub) = p {
                        let _ = self.value(*sub, s);
                        if s.is_dead() {
                            return AVal::Never;
                        }
                    }
                }
                top_of(ty)
            }
            ExprKind::Bytes(b) => AVal::Seq {
                len: AInt::constant(b.len() as i128),
                elem: None,
            },
            ExprKind::Name(n) => match res {
                Res::FuncRef(sym) => self.func_value(*sym, e.span, s),
                Res::Variant(_) => match ty {
                    Ty::Option(_) => AVal::Opt(Box::new(AVal::Never)),
                    _ => AVal::Top,
                },
                _ => match self.lookup(&n.text) {
                    Some(i) => self.read_local(i, s),
                    None => top_of(ty),
                },
            },
            ExprKind::Field(base, _) => match res {
                Res::FuncRef(sym) => self.func_value(*sym, e.span, s),
                Res::Variant(_) => AVal::Top,
                Res::NominalValue => match self.value(*base, s) {
                    AVal::Top => top_of(ty),
                    v => v,
                },
                Res::Field(idx) => {
                    let bv = self.value(*base, s);
                    if let AVal::Rec(mut fs) = bv
                        && (*idx as usize) < fs.len()
                    {
                        let fv = fs.swap_remove(*idx as usize);
                        if fv != AVal::Top {
                            return fv;
                        }
                    }
                    top_of(ty)
                }
                _ => top_of(ty),
            },
            ExprKind::Call {
                callee,
                args,
                inout_args,
                ..
            } => {
                let res = self.call(id, e.span, *callee, args, s);
                for &i in inout_args {
                    if let Some(&arg_id) = args.get(i as usize)
                        && let ExprKind::Name(n) = &fr.f.exprs[arg_id.0 as usize].kind
                        && let Some(loc) = self.lookup(&n.text)
                    {
                        let arg_ty = &fr.ann.tys[arg_id.0 as usize];
                        self.assign(loc, top_of(arg_ty), s);
                    }
                }
                res
            }
            ExprKind::Record { base, fields, .. } => {
                let base_val = base.map(|b| self.value(b, s));
                let mut field_vals = Vec::with_capacity(fields.len());
                for (_, v) in fields {
                    field_vals.push(self.value(*v, s));
                }
                if let Res::Record(order, total) = res
                    && (*total as usize) <= MAX_REC_FIELDS
                {
                    let total = *total as usize;
                    let mut out = match base_val {
                        Some(AVal::Rec(bv)) if bv.len() == total => bv,
                        _ => vec![AVal::Top; total],
                    };
                    for (val, &decl_idx) in field_vals.into_iter().zip(order.iter()) {
                        if (decl_idx as usize) < total {
                            out[decl_idx as usize] = val;
                        }
                    }
                    if out.iter().any(|v| *v != AVal::Top) {
                        return AVal::Rec(out);
                    }
                }
                AVal::Top
            }
            ExprKind::If(c, a, b) => {
                let (mut t, mut f) = self.cond(*c, std::mem::replace(s, State::dead()));
                let va = self.value(*a, &mut t);
                let vb = self.value(*b, &mut f);
                let v = match (t.is_dead(), f.is_dead()) {
                    (true, _) => vb,
                    (_, true) => va,
                    _ => self.join_in(&[(va, t.clone()), (vb, f.clone())]),
                };
                if !mutant(50) {
                    t.join(&f);
                }
                *s = t;
                v
            }
            ExprKind::Match(scrut, arms) => {
                let v = self.value(*scrut, s);
                let sty = &fr.ann.tys[scrut.0 as usize];
                let mut rest = std::mem::replace(s, State::dead());
                let mut out: Vec<(AVal, State)> = Vec::new();
                for (pat, arm) in arms {
                    let mut a = rest.clone();
                    let mark = self.locals.len();
                    self.pattern(pat, &v, sty, &mut a, Some(&mut rest));
                    let av = self.value(*arm, &mut a);
                    let av = self.settle(av, mark, &a);
                    self.pop_locals(mark, &mut a);
                    if !a.is_dead() {
                        out.push((av, a.clone()));
                    }
                    s.join(&a);
                }
                match self.join_in(&out) {
                    AVal::Never => top_of(ty),
                    v => v,
                }
            }
            ExprKind::Select(select) => {
                let results = self.select_heads(select, s);
                let entry = std::mem::replace(s, State::dead());
                let mut out: Vec<(AVal, State)> = Vec::new();
                for (arm, v) in select.arms.iter().zip(results) {
                    let mut a = entry.clone();
                    let mark = self.locals.len();
                    self.select_bind(arm.bind.as_ref(), v, &mut a);
                    let av = self.value(arm.body, &mut a);
                    let av = self.settle(av, mark, &a);
                    self.pop_locals(mark, &mut a);
                    if !a.is_dead() {
                        out.push((av, a.clone()));
                    }
                    s.join(&a);
                }
                match self.join_in(&out) {
                    AVal::Never => top_of(ty),
                    v => v,
                }
            }
            ExprKind::Block(b, last) => {
                let mark = self.locals.len();
                for st in &b.stmts {
                    self.stmt(st, s);
                }
                let v = match last {
                    Some(v) => self.value(*v, s),
                    None => AVal::Top,
                };
                let v = self.settle(v, mark, s);
                self.pop_locals(mark, s);
                v
            }
            ExprKind::Unary(UnOp::Neg, x) => {
                let v = self.value(*x, s);
                let Ty::Int(k) = ty else {
                    return AVal::Top;
                };
                let a = match &v {
                    AVal::Int(a) => a.clone(),
                    _ => self.int_of(&v, ty),
                };
                if a.is_none() {
                    return AVal::Int(a);
                }
                let (min, max) = range_of(*k);
                let raw = if mutant(63) {
                    AInt::range(a.lo, a.hi)
                } else {
                    AInt::range(-a.hi, -a.lo)
                };
                let fits = raw.lo >= min && raw.hi <= max;
                let x = *x;
                self.record(
                    s,
                    e.span,
                    Kind::Overflow,
                    0,
                    "-",
                    fits || mutant(9),
                    raw.lo > max || raw.hi < min,
                    &|me| format!("{} != {min}", me.src(x)),
                );
                AVal::Int(raw.clamp(min, max))
            }
            ExprKind::Unary(UnOp::BitNot, x) => {
                let v = self.value(*x, s);
                let Ty::Int(k) = ty else {
                    return AVal::Top;
                };
                let a = self.int_of(&v, ty);
                let (min, max) = range_of(*k);
                if a.is_none() {
                    return AVal::Int(a);
                }
                AVal::Int(if k.signed() {
                    AInt::range(-a.hi - 1, -a.lo - 1).clamp(min, max)
                } else {
                    AInt::range(max - a.hi, max - a.lo).clamp(min, max)
                })
            }
            ExprKind::Unary(UnOp::Not, _)
            | ExprKind::Binary(
                BinOp::And
                | BinOp::Or
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::Eq
                | BinOp::Ne,
                _,
                _,
            ) => {
                let (mut t, f) = self.cond(id, std::mem::replace(s, State::dead()));
                t.join(&f);
                *s = t;
                AVal::Top
            }
            ExprKind::Binary(op, l, r) => {
                let lt = &fr.ann.tys[l.0 as usize];
                let rt = &fr.ann.tys[r.0 as usize];
                let lv = self.value(*l, s);
                let rv = self.value(*r, s);
                match lt {
                    Ty::Int(k) => {
                        let a = self.int_of(&lv, lt);
                        let b = self.int_of(&rv, rt);
                        AVal::Int(if op.is_bit() {
                            self.bits(s, e.span, *op, *k, *r, &a, &b)
                        } else {
                            self.arith(s, e.span, *op, *k, *l, *r, &a, &b)
                        })
                    }
                    Ty::Text if *op == BinOp::Add => AVal::Seq {
                        len: if mutant(37) {
                            len_of(&lv)
                        } else {
                            add(&len_of(&lv), &len_of(&rv)).clamp(0, MAX_LEN)
                        },
                        elem: None,
                    },
                    _ => top_of(ty),
                }
            }
            ExprKind::List(items) => {
                let mut elem = int_list(ty).then(AInt::none);
                for &item in items {
                    let v = self.value(item, s);
                    if let (Some(e), Ty::List(t)) = (&mut elem, ty)
                        && !(mutant(72) && !e.is_none())
                    {
                        *e = join_int(e, &self.int_of(&v, t));
                    }
                }
                AVal::Seq {
                    len: AInt::constant(items.len() as i128 + i128::from(mutant(67))),
                    elem: elem.map(Box::new),
                }
            }
            ExprKind::Index(base, index) => {
                let bv = self.value(*base, s);
                let iv = self.value(*index, s);
                let i = self.int_of(&iv, &Ty::Int(IntKind::I64));
                let len = len_of(&bv);
                let (base, index) = (*base, *index);
                let width = if mutant(1) { 0 } else { 1 };
                let from = if mutant(2) { -(1 << 70) } else { 0 };
                self.check_at(s, e.span, Kind::Index, "[]", &i, &len, width, from, &|me| {
                    (me.src(index), me.len_text(base))
                });
                match elem_of(&bv) {
                    Some(el) if matches!(ty, Ty::Int(_)) && !el.is_none() => AVal::Int(el),
                    _ => top_of(ty),
                }
            }
            ExprKind::Lambda(l) => {
                // The body runs later, with the locals it captured as they are now: a
                // function value cannot read or change a `var` of its function
                // (`CLO001`), and a value never changes.
                let mut b = s.clone();
                let mark = self.locals.len();
                if let Ty::Fn(ft) = ty {
                    for ((name, _), pt) in l.params.iter().zip(&ft.params) {
                        let v = if mutant(45) {
                            AVal::Int(AInt::constant(0))
                        } else {
                            top_of(pt)
                        };
                        self.declare(&name.text, pt, v, &mut b);
                    }
                }
                let loops = std::mem::take(&mut self.loops);
                self.lambdas += 1;
                self.block(&l.body, &mut b);
                self.lambdas -= 1;
                self.loops = loops;
                self.pop_locals(mark, &mut b);
                AVal::Lambda
            }
            ExprKind::Try(inner) => {
                let v = self.value(*inner, s);
                let (kept, returned, can_return) = match v {
                    AVal::Opt(p) => (*p, AVal::Opt(Box::new(AVal::Never)), true),
                    AVal::Res(o, e) => {
                        let can_err = !matches!(*e, AVal::Never);
                        (*o, AVal::Res(Box::new(AVal::Never), e), can_err)
                    }
                    _ => (top_of(ty), AVal::Top, true),
                };
                if can_return && !mutant(28) {
                    self.ret(returned, s);
                }
                if matches!(kept, AVal::Never) || mutant(69) {
                    s.kill();
                    return top_of(ty);
                }
                kept
            }
            ExprKind::Spawn(call) => {
                // The arguments are computed here; the call runs later, in the task. A
                // false `requires` stops the task, not this function, so nothing the
                // call checks is a fact after the `spawn`: the call is read in a copy
                // of the state, for its sites only.
                // A `requires` that fails in the task is reported at the `spawn`, so the
                // sites of the call have the span of the `spawn`.
                if let ExprKind::Call { callee, args, .. } = &fr.f.exprs[call.0 as usize].kind {
                    let inputs = self.eval_call_inputs(*call, *callee, args, s);
                    let mut task = s.clone();
                    let outer = self.spawning.replace(e.span);
                    if mutant(79) {
                        self.finish_call(*call, e.span, *callee, args, inputs, s);
                    } else {
                        self.finish_call(*call, e.span, *callee, args, inputs, &mut task);
                    }
                    self.spawning = outer;
                }
                AVal::Top
            }
        }
    }

    fn symbol_name(&self, sym: SymbolId) -> &'a str {
        let ws: &'a Workspace = self.ws;
        ws.headers
            .get(sym as usize)
            .and_then(Option::as_ref)
            .map_or("", |h| &h.name)
    }

    fn in_prelude(&self, sym: SymbolId) -> bool {
        let module = self
            .ws
            .headers
            .get(sym as usize)
            .and_then(Option::as_ref)
            .map(|h| h.module);
        module.is_some() && module == self.ws.prelude
    }

    /// The definition of a function, to read its contract.
    fn callee(&self, sym: SymbolId) -> Option<Frame<'a>> {
        let ws: &'a Workspace = self.ws;
        let e = ws.defs.get(sym as usize)?.as_ref()?;
        let DefKind::Function(f) = &e.parsed.as_ref()?.kind else {
            return None;
        };
        Some(Frame {
            f,
            ann: e.ann.as_deref()?,
            text: &e.text,
            base: 0,
        })
    }

    /// Whether a call of function `sym` can stop on its arguments: a `requires`, or a
    /// check in the row of a prelude function. True for a function that is not known.
    fn stops_on_arguments(&self, sym: SymbolId) -> bool {
        if mutant(81) {
            return false;
        }
        if self.in_prelude(sym)
            && let Some(row) = facts::find(self.symbol_name(sym))
        {
            return !row.checks.is_empty();
        }
        self.callee(sym).is_none_or(|c| !c.f.requires.is_empty())
    }

    /// A named function used as a value and not called here. Whoever gets the value may
    /// call it with any arguments of its types, so when the function stops on some
    /// arguments, this place is an open site: no caller of the value is known to pass
    /// what the function needs.
    fn func_value(&mut self, sym: SymbolId, span: Span, s: &State) -> AVal {
        if self.stops_on_arguments(sym) {
            let name = self.symbol_name(sym);
            let lines: Vec<String> = match self.callee(sym) {
                Some(c) if !self.in_prelude(sym) => {
                    c.f.requires
                        .iter()
                        .map(|r| {
                            let sp = c.f.exprs[r.0 as usize].span;
                            c.text[sp.start as usize..sp.end as usize].to_string()
                        })
                        .collect()
                }
                _ => Vec::new(),
            };
            let text = if lines.is_empty() {
                format!("every call of the value passes arguments `{name}` does not stop on")
            } else {
                format!(
                    "every call of the value passes arguments with {}",
                    lines.join(" && ")
                )
            };
            self.record(
                s,
                span,
                Kind::Requires,
                ANY_REQUIRES,
                name,
                false,
                false,
                &|_| text.clone(),
            );
        }
        AVal::Func(sym)
    }

    /// Evaluates call arguments in left-to-right order, capturing each argument's
    /// local `(id, version)` at the moment that argument is read so later arguments'
    /// side effects cannot retroactively re-tag an earlier argument's `CallOrigin`.
    fn eval_args(
        &mut self,
        args: &[ExprId],
        s: &mut State,
    ) -> (Vec<AVal>, Vec<Option<(u32, u32)>>) {
        let mut vals = Vec::with_capacity(args.len());
        let mut locals = Vec::with_capacity(args.len());
        for &a in args {
            let local = self.expr_local(a);
            let val = self.value(a, s);
            locals.push(local);
            vals.push(val);
        }
        (vals, locals)
    }

    /// Evaluates the callee (for `Res::CallValue`) and arguments of a call once, in
    /// left-to-right order, without applying the callee's preconditions or effects.
    fn eval_call_inputs(
        &mut self,
        id: ExprId,
        callee: ExprId,
        args: &[ExprId],
        s: &mut State,
    ) -> CallInputs {
        let fr = self.frame();
        let target = match &fr.ann.res[id.0 as usize] {
            Res::CallValue => Some(match &fr.f.exprs[callee.0 as usize].kind {
                ExprKind::Name(n) => match self.lookup(&n.text) {
                    Some(i) => self.read_local(i, s),
                    None => AVal::Top,
                },
                _ => self.value(callee, s),
            }),
            _ => None,
        };
        let (vals, arg_locals) = self.eval_args(args, s);
        CallInputs {
            target,
            vals,
            arg_locals,
        }
    }

    fn call(
        &mut self,
        id: ExprId,
        span: Span,
        callee: ExprId,
        args: &'a [ExprId],
        s: &mut State,
    ) -> AVal {
        let inputs = self.eval_call_inputs(id, callee, args, s);
        self.finish_call(id, span, callee, args, inputs, s)
    }

    fn finish_call(
        &mut self,
        id: ExprId,
        span: Span,
        callee: ExprId,
        args: &'a [ExprId],
        inputs: CallInputs,
        s: &mut State,
    ) -> AVal {
        let CallInputs {
            target,
            vals,
            arg_locals,
        } = inputs;
        let fr = self.frame();
        let ty = &fr.ann.tys[id.0 as usize];
        let res = &fr.ann.res[id.0 as usize];
        self.true_when = None;
        self.last_call_origin = None;
        match res {
            Res::Variant(_) => {
                let name = match &fr.f.exprs[callee.0 as usize].kind {
                    ExprKind::Name(n) => &*n.text,
                    _ => "",
                };
                let first = vals.into_iter().next().unwrap_or(AVal::Top);
                match (name, ty) {
                    ("Some", Ty::Option(_)) if mutant(68) => AVal::Opt(Box::new(AVal::Never)),
                    ("Some", Ty::Option(_)) => AVal::Opt(Box::new(first)),
                    ("Ok", Ty::Result(..)) => AVal::Res(Box::new(first), Box::new(AVal::Never)),
                    ("Err", Ty::Result(..)) => AVal::Res(Box::new(AVal::Never), Box::new(first)),
                    _ => AVal::Top,
                }
            }
            Res::Refine(range) => {
                // Only a successful construction carries this fact. Do not assume
                // a value supplied by an external caller is inside the range.
                let x = self
                    .int_of(&vals[0], &fr.ann.tys[args[0].0 as usize])
                    .clamp(range.lo.into(), range.hi.into());
                AVal::Opt(Box::new(if x.is_none() {
                    AVal::Never
                } else {
                    AVal::Int(x)
                }))
            }
            Res::Nominal => vals.into_iter().last().unwrap_or(AVal::Top),
            Res::CallValue => {
                let target = target.unwrap_or(AVal::Top);
                self.true_when = None;
                self.last_call_origin = None;
                match target {
                    AVal::Func(sym) if mutant(80) => {
                        self.call_user(id, span, sym, args, vals, arg_locals, s)
                    }
                    AVal::Func(sym) => self.call_named(id, span, sym, args, vals, arg_locals, s),
                    AVal::Lambda => top_of(ty),
                    _ => {
                        self.record(
                            s,
                            span,
                            Kind::Requires,
                            ANY_REQUIRES,
                            "a function value",
                            false,
                            false,
                            &|_| {
                                "the function called is a named function without `requires`".into()
                            },
                        );
                        top_of(ty)
                    }
                }
            }
            Res::Call(sym) => {
                self.true_when = None;
                self.last_call_origin = None;
                self.call_named(id, span, *sym, args, vals, arg_locals, s)
            }
            _ => top_of(ty),
        }
    }

    /// A call of the named function `sym`, written out or through a value known to be
    /// it: a prelude function with a row by its row, any other by its contract.
    #[allow(clippy::too_many_arguments)]
    fn call_named(
        &mut self,
        id: ExprId,
        span: Span,
        sym: SymbolId,
        args: &[ExprId],
        vals: Vec<AVal>,
        arg_locals: Vec<Option<(u32, u32)>>,
        s: &mut State,
    ) -> AVal {
        let row = if self.in_prelude(sym) {
            facts::find(self.symbol_name(sym))
        } else {
            None
        };
        let Some(row) = row else {
            return self.call_user(id, span, sym, args, vals, arg_locals, s);
        };
        self.row_checks(span, &row, args, &vals, s);
        if self.callee(sym).is_some_and(|c| !c.f.requires.is_empty()) {
            let _ = self.call_user(id, span, sym, args, vals.clone(), arg_locals, s);
        }
        match self.row_result(id, &row, args, &vals, s) {
            Some(v) => v,
            None => {
                s.kill();
                top_of(&self.frame().ann.tys[id.0 as usize])
            }
        }
    }

    /// A number of a row, from the arguments of the call.
    fn lin(&self, l: Lin, vals: &[AVal], s: &State) -> AInt {
        let int = |i: u8| match vals.get(i as usize) {
            Some(AVal::Int(a)) => a.clone(),
            _ => AInt::any(),
        };
        let len = |i: u8| vals.get(i as usize).map_or(AInt::range(0, MAX_LEN), len_of);
        let base = match l.base {
            Base::Zero => AInt::constant(0),
            Base::Arg(i) => int(i),
            Base::Len(i) => len(i),
            Base::LenSum(a, b) => add(&len(a), &len(b)),
            Base::LenLess(a, b) => self.sub(s, &len(a), &len(b)),
            Base::Diff(a, b) => self.sub(s, &int(a), &int(b)),
        };
        base.plus(l.k as i128)
    }

    fn num(&self, n: Num, vals: &[AVal], s: &State) -> AInt {
        match n {
            Num::Exactly(l) => self.lin(l, vals, s),
            Num::Between(a, b) => {
                let (a, b) = (self.lin(a, vals, s), self.lin(b, vals, s));
                if a.is_none() || b.is_none() {
                    return AInt::none();
                }
                AInt {
                    lo: a.lo,
                    lows: a.lows,
                    hi: b.hi,
                    ups: b.ups,
                    exact_set: None,
                }
            }
            Num::AtLeast(a) => {
                let a = self.lin(a, vals, s);
                if a.is_none() {
                    return a;
                }
                AInt {
                    lo: a.lo,
                    lows: a.lows,
                    hi: INF,
                    ups: Vec::new(),
                    exact_set: None,
                }
            }
            Num::AtMost(b) => {
                let b = self.lin(b, vals, s);
                if b.is_none() {
                    return b;
                }
                AInt {
                    lo: -INF,
                    lows: Vec::new(),
                    hi: b.hi,
                    ups: b.ups,
                    exact_set: None,
                }
            }
        }
    }

    /// The integer argument at position `i` of a call.
    fn arg_int(&self, args: &[ExprId], vals: &[AVal], i: u8) -> AInt {
        let fr = self.frame();
        match (vals.get(i as usize), args.get(i as usize)) {
            (Some(v), Some(a)) => self.int_of(v, &fr.ann.tys[a.0 as usize]),
            _ => AInt::any(),
        }
    }

    /// The sites of a call of a prelude function with a row.
    fn row_checks(&mut self, span: Span, row: &Row, args: &[ExprId], vals: &[AVal], s: &mut State) {
        let len = |i: u8| vals.get(i as usize).map_or(AInt::range(0, MAX_LEN), len_of);
        for check in &row.checks {
            match *check {
                Check::At {
                    seq,
                    at,
                    width,
                    from,
                    kind,
                } => {
                    let (Some(&se), Some(&ae)) = (args.get(seq as usize), args.get(at as usize))
                    else {
                        continue;
                    };
                    let i = self.arg_int(args, vals, at);
                    self.check_at(
                        s,
                        span,
                        kind,
                        row.name,
                        &i,
                        &len(seq),
                        width as i128,
                        from as i128,
                        &|me| (me.src(ae), me.len_text(se)),
                    );
                }
                Check::Slice {
                    seq,
                    start,
                    end,
                    low,
                    gap,
                    over,
                } => {
                    let (Some(&qe), Some(&se), Some(&ee)) = (
                        args.get(seq as usize),
                        args.get(start as usize),
                        args.get(end as usize),
                    ) else {
                        continue;
                    };
                    let a = self.arg_int(args, vals, start);
                    let b = self.arg_int(args, vals, end);
                    let n = len(seq);
                    let (low, gap, over) = (low as i128, gap as i128, over as i128);
                    let lowc = AInt::constant(low);
                    let p1 = self.implies_le(s, &lowc, 0, &a);
                    let p2 = self.implies_le(s, &a, -gap, &b);
                    let p3 = self.implies_le(s, &b, -over, &n);
                    let fails = self.implies_le(s, &a, 1, &lowc)
                        || self.implies_le(s, &b, 1 + gap, &a)
                        || self.implies_le(s, &n, 1 + over, &b);
                    self.record(
                        s,
                        span,
                        Kind::Range,
                        0,
                        row.name,
                        p1 && p2 && p3,
                        fails,
                        &|me| {
                            let (st, et, lt) = (me.src(se), me.src(ee), me.len_text(qe));
                            let mut parts = Vec::new();
                            if !p1 {
                                parts.push(format!("{st} >= 0"));
                            }
                            if !p2 {
                                parts.push(format!("{st} <= {et}"));
                            }
                            if !p3 {
                                parts.push(format!("{et} <= {lt}"));
                            }
                            parts.join(" && ")
                        },
                    );
                    self.assume_le(s, &lowc, 0, &a);
                    self.assume_le(s, &a, -gap, &b);
                    self.assume_le(s, &b, -over, &n);
                }
                Check::NotEmpty { seq, least } => {
                    let Some(&qe) = args.get(seq as usize) else {
                        continue;
                    };
                    let (n, c) = (len(seq), AInt::constant(least as i128));
                    let proved = self.implies_le(s, &c, 0, &n);
                    let fails = self.implies_le(s, &n, 1, &c);
                    self.record(
                        s,
                        span,
                        Kind::Separator,
                        0,
                        row.name,
                        proved,
                        fails,
                        &|me| format!("{} >= {least}", me.len_text(qe)),
                    );
                    self.assume_le(s, &c, 0, &n);
                }
                Check::Within { arg, lo, hi } => {
                    let Some(&ae) = args.get(arg as usize) else {
                        continue;
                    };
                    let a = self.arg_int(args, vals, arg);
                    let (lc, hc) = (AInt::constant(lo as i128), AInt::constant(hi as i128));
                    let p1 = self.implies_le(s, &lc, 0, &a);
                    let p2 = hi == i64::MAX || self.implies_le(s, &a, 0, &hc);
                    let fails = self.implies_le(s, &a, 1, &lc) || self.implies_le(s, &hc, 1, &a);
                    self.record(
                        s,
                        span,
                        Kind::Argument,
                        0,
                        row.name,
                        p1 && p2,
                        fails,
                        &|me| {
                            let t = me.src(ae);
                            let mut parts = Vec::new();
                            if !p1 {
                                parts.push(format!("{t} >= {lo}"));
                            }
                            if !p2 {
                                parts.push(format!("{t} <= {hi}"));
                            }
                            parts.join(" && ")
                        },
                    );
                    self.assume_le(s, &lc, 0, &a);
                    self.assume_le(s, &a, 0, &hc);
                }
                Check::SameLength { a, b, slack } => {
                    let (Some(&xe), Some(&ye)) = (args.get(a as usize), args.get(b as usize))
                    else {
                        continue;
                    };
                    let (x, y, k) = (len(a), len(b), slack as i128);
                    let proved = self.implies_le(s, &x, -k, &y) && self.implies_le(s, &y, -k, &x);
                    let fails =
                        self.implies_le(s, &x, 1 + k, &y) || self.implies_le(s, &y, 1 + k, &x);
                    self.record(s, span, Kind::Argument, 0, row.name, proved, fails, &|me| {
                        format!("{} == {}", me.len_text(xe), me.len_text(ye))
                    });
                    self.assume_le(s, &x, -k, &y);
                    self.assume_le(s, &y, -k, &x);
                }
                Check::Unproved { why } => {
                    self.record(s, span, Kind::Argument, 0, row.name, false, false, &|_| {
                        why.to_string()
                    });
                }
                Check::Calls { f } => {
                    let known = match vals.get(f as usize) {
                        Some(AVal::Lambda) => true,
                        Some(AVal::Func(sym)) => !self.stops_on_arguments(*sym),
                        _ => false,
                    };
                    if !known {
                        self.record(
                            s,
                            span,
                            Kind::Requires,
                            ANY_REQUIRES,
                            row.name,
                            false,
                            false,
                            &|_| "the function value is a named function without `requires`".into(),
                        );
                    }
                }
            }
        }
    }

    /// What a row says about the result of a call, or `None` when it says that the
    /// call gives no value.
    fn row_result(
        &mut self,
        id: ExprId,
        row: &Row,
        args: &[ExprId],
        vals: &[AVal],
        s: &State,
    ) -> Option<AVal> {
        let fr = self.frame();
        let ty = &fr.ann.tys[id.0 as usize];
        let i64t = Ty::Int(IntKind::I64);
        let typed = |a: AInt, t: &Ty| -> AVal {
            let a = match t {
                Ty::Int(k) => {
                    let (lo, hi) = range_of(*k);
                    a.clamp(lo, hi)
                }
                _ => a,
            };
            if a.is_none() {
                AVal::Never
            } else {
                AVal::Int(a)
            }
        };
        let seq = |me: &Self, n: Num, elem: Elem| -> AVal {
            let len = me.num(n, vals, s).clamp(0, MAX_LEN);
            if len.is_none() {
                return AVal::Never;
            }
            let of = |i: u8| vals.get(i as usize).and_then(elem_of);
            let elem = if !int_list(ty) {
                None
            } else {
                match elem {
                    Elem::Unknown => None,
                    Elem::Of(i) => of(i),
                    Elem::OfAnd(i, _) if mutant(73) => of(i),
                    Elem::OfAnd(i, j) => of(i).map(|e| join_int(&e, &me.arg_int(args, vals, j))),
                    Elem::OfBoth(i, _) if mutant(74) => of(i),
                    Elem::OfBoth(i, j) => match (of(i), of(j)) {
                        (Some(a), Some(b)) => Some(join_int(&a, &b)),
                        _ => None,
                    },
                    Elem::Between(lo, hi) => Some(AInt::range(lo as i128, hi as i128)),
                }
            };
            AVal::Seq {
                len,
                elem: elem.map(Box::new),
            }
        };
        let some = |v: AVal| Some(AVal::Opt(Box::new(v)));
        let never = |v: AVal| (v != AVal::Never).then_some(v);
        let inner = match ty {
            Ty::Option(t) => &**t,
            _ => &Ty::Error,
        };
        match row.gives {
            Gives::Top => Some(top_of(ty)),
            Gives::Int(n) => never(typed(self.num(n, vals, s), ty)),
            Gives::Seq(n, elem) => never(seq(self, n, elem)),
            Gives::SomeInt(n) => some(typed(self.num(n, vals, s), inner)),
            Gives::SomeSeq(n) => some(seq(self, n, Elem::Unknown)),
            Gives::Same(i) => {
                let Ty::Int(k) = ty else {
                    return Some(top_of(ty));
                };
                let a = self.arg_int(args, vals, i);
                let (lo, hi) = range_of(*k);
                if mutant(30) || (a.lo >= lo && a.hi <= hi) {
                    Some(AVal::Int(a))
                } else {
                    Some(top_of(ty))
                }
            }
            Gives::SomeSame(i) => some(typed(self.arg_int(args, vals, i), inner)),
            Gives::Checked(op) => {
                let (a, b) = (self.arg_int(args, vals, 0), self.arg_int(args, vals, 1));
                if matches!(op, facts::Op::Div | facts::Op::Rem)
                    && a.as_constant() == Some(i64::MIN as i128)
                    && b.as_constant() == Some(-1)
                {
                    return some(AVal::Never);
                }
                let raw = match op {
                    facts::Op::Add => add(&a, &b),
                    facts::Op::Sub if mutant(31) => add(&a, &b),
                    facts::Op::Sub => self.sub(s, &a, &b),
                    facts::Op::Mul => mul(&a, &b),
                    facts::Op::Div => self.divide(false, &a, &b),
                    facts::Op::Rem => self.divide(true, &a, &b),
                };
                some(typed(raw, &i64t))
            }
            Gives::Min | Gives::Max => {
                let (a, b) = (self.arg_int(args, vals, 0), self.arg_int(args, vals, 1));
                if a.is_none() || b.is_none() {
                    return None;
                }
                let min = (row.gives == Gives::Min) != mutant(32);
                let mut r = if min {
                    AInt::range(a.lo.min(b.lo), a.hi.min(b.hi))
                } else {
                    AInt::range(a.lo.max(b.lo), a.hi.max(b.hi))
                };
                // The smaller is below a term when either is, and above it when both
                // are; the larger the other way round.
                for slot in self.slots_of(&[&a, &b]) {
                    let (ua, ub) = (self.best_up(s, &a, slot), self.best_up(s, &b, slot));
                    let (la, lb) = (self.best_low(s, &a, slot), self.best_low(s, &b, slot));
                    let (up, low) = if min {
                        (ua.min(ub), if mutant(76) { la.max(lb) } else { la.min(lb) })
                    } else {
                        (ua.max(ub), la.max(lb))
                    };
                    let bound = |k| Bound {
                        slot,
                        generation: self.gens[slot as usize],
                        k,
                    };
                    push(&mut r.ups, bound(up));
                    push(&mut r.lows, bound(low));
                }
                never(typed(r, ty))
            }
            Gives::Abs => {
                let a = self.arg_int(args, vals, 0);
                if mutant(33) {
                    return Some(AVal::Int(a));
                }
                let r = if a.lo >= 0 {
                    a
                } else if a.hi <= 0 {
                    AInt::range(-a.hi, -a.lo)
                } else {
                    AInt::range(0, (-a.lo).max(a.hi))
                };
                never(typed(r, ty))
            }
            Gives::RangeList => {
                let (a, b) = (self.arg_int(args, vals, 0), self.arg_int(args, vals, 1));
                let d = self.sub(s, &b, &a);
                let len = AInt {
                    lo: d.lo.max(0),
                    hi: d.hi.max(0),
                    lows: d.lows.clone(),
                    // `b - a <= term + k` says the same of the length only when the
                    // length is `b - a`, not 0.
                    ups: if d.lo >= 0 || mutant(23) {
                        d.ups.clone()
                    } else {
                        Vec::new()
                    },
                    exact_set: None,
                };
                let top = b.plus(if mutant(22) { -2 } else { -1 });
                let elem = AInt {
                    lo: a.lo,
                    lows: a.lows,
                    hi: top.hi,
                    ups: top.ups,
                    exact_set: None,
                };
                Some(AVal::Seq {
                    len: len.clamp(0, MAX_LEN),
                    elem: Some(Box::new(elem)),
                })
            }
            Gives::TrueWhen(lo, hi) => {
                self.true_when = Some((self.lin(lo, vals, s), self.lin(hi, vals, s)));
                Some(AVal::Top)
            }
        }
    }

    /// The source of one `requires` line of a function called, with each parameter
    /// replaced by the argument written at the call.
    fn requires_text(&self, callee: Frame<'a>, line: ExprId, args: &[ExprId]) -> String {
        let span = callee.f.exprs[line.0 as usize].span;
        let mut text = callee.text[span.start as usize..span.end as usize].to_string();
        let (mut exprs, mut assigned) = (Vec::new(), Vec::new());
        walk_expr(callee.f, line, &mut exprs, &mut assigned);
        let mut places: Vec<(Span, String)> = Vec::new();
        for id in exprs {
            let e = &callee.f.exprs[id.0 as usize];
            let ExprKind::Name(n) = &e.kind else {
                continue;
            };
            let at = callee.f.params.iter().position(|(p, _)| p.text == n.text);
            if let Some(&a) = at.and_then(|i| args.get(i)) {
                places.push((e.span, self.src(a)));
            }
        }
        places.sort_by_key(|(sp, _)| std::cmp::Reverse(sp.start));
        places.dedup_by_key(|(sp, _)| sp.start);
        for (sp, with) in places {
            let (from, to) = (
                (sp.start - span.start) as usize,
                (sp.end - span.start) as usize,
            );
            if to <= text.len() {
                text.replace_range(from..to, &with);
            }
        }
        text
    }

    /// Whether `expr` contains no calls, control-flow blocks, lambdas, or `try`/`spawn`,
    /// so it can be safely evaluated inside a well-founded induction hypothesis.
    fn is_pure_expr(f: &FnDef, id: ExprId) -> bool {
        let mut exprs = Vec::new();
        let mut assigned = Vec::new();
        walk_expr(f, id, &mut exprs, &mut assigned);
        exprs.into_iter().all(|x| {
            !matches!(
                f.exprs[x.0 as usize].kind,
                ExprKind::Call { .. }
                    | ExprKind::Block(..)
                    | ExprKind::Match(..)
                    | ExprKind::Lambda(_)
                    | ExprKind::Try(_)
                    | ExprKind::Select(_)
                    | ExprKind::Spawn(_)
            )
        })
    }

    /// Whether `f`'s body contains any `while` or `for` loop.
    fn has_loops(f: &FnDef) -> bool {
        fn check_block(b: &Block) -> bool {
            b.stmts.iter().any(check_stmt)
        }
        fn check_stmt(s: &Stmt) -> bool {
            match s {
                Stmt::While { .. } | Stmt::For { .. } => true,
                Stmt::If { then, els, .. } => {
                    check_block(then)
                        || match els.as_deref() {
                            Some(Else::Block(b)) => check_block(b),
                            Some(Else::If(s)) => check_stmt(s),
                            None => false,
                        }
                }
                Stmt::Match { arms, .. } => arms.iter().any(|a| check_block(&a.body)),
                Stmt::Select { select, .. } => select.arms.iter().any(|a| check_block(&a.body)),
                _ => false,
            }
        }
        f.body.as_ref().is_some_and(check_block)
    }

    /// Walks `f`'s body (excluding `example`, `requires`, and `ensures` lines) and returns
    /// `(body_expr_count, calls_self)`.
    fn body_info(f: &FnDef, ann: &Annotations, sym: SymbolId) -> (usize, bool) {
        let Some(body) = f.body.as_ref() else {
            return (0, false);
        };
        let mut exprs = Vec::new();
        let mut assigned = Vec::new();
        walk_block(f, body, &mut exprs, &mut assigned);
        let calls_self = exprs
            .iter()
            .any(|id| matches!(ann.res[id.0 as usize], Res::Call(target) if target == sym));
        (exprs.len(), calls_self)
    }

    /// Detects whether the current top-level `law` has an inductive form over `target`
    /// called at `call_id` with `args`.
    fn detect_induction(
        &self,
        target: SymbolId,
        call_id: ExprId,
        args: &[ExprId],
    ) -> Option<Induction<'a>> {
        if !self.law || self.frames.len() != 1 {
            return None;
        }
        let law = self.frames[0];
        let body = law.f.body.as_ref()?;
        if args.len() != law.f.params.len() || args.is_empty() {
            return None;
        }
        // The call must pass the law's parameters in order.
        for (&arg, (param, _)) in args.iter().zip(&law.f.params) {
            match &law.f.exprs[arg.0 as usize].kind {
                ExprKind::Name(n) if n.text == param.text => {}
                _ => return None,
            }
        }
        // Every `requires` of the law must be pure so we can verify it on recursive args.
        if !law.f.requires.iter().all(|&r| Self::is_pure_expr(law.f, r)) {
            return None;
        }
        let first_non_lemma = body
            .stmts
            .iter()
            .position(|st| !matches!(st, Stmt::Lemma { .. }))
            .unwrap_or(body.stmts.len());
        let form = match &body.stmts[first_non_lemma..] {
            [
                Stmt::Return {
                    value: Some(ret), ..
                },
            ] => {
                let ExprKind::Binary(op, l, r) = &law.f.exprs[ret.0 as usize].kind else {
                    return None;
                };
                if !matches!(
                    op,
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                ) {
                    return None;
                }
                if *l == call_id && Self::is_pure_expr(law.f, *r) {
                    IndForm::Compare {
                        op: *op,
                        other: *r,
                        call_on_left: true,
                    }
                } else if *r == call_id && Self::is_pure_expr(law.f, *l) {
                    IndForm::Compare {
                        op: *op,
                        other: *l,
                        call_on_left: false,
                    }
                } else {
                    return None;
                }
            }
            [
                Stmt::Let { name, value, .. },
                Stmt::Return {
                    value: Some(pred), ..
                },
            ] if *value == call_id && Self::is_pure_expr(law.f, *pred) => IndForm::Bound {
                result_name: &name.text,
                pred: *pred,
            },
            _ => return None,
        };
        let param_slots: Vec<Option<u16>> = (0..law.f.params.len())
            .map(|i| {
                self.locals
                    .get(i)
                    .filter(|l| matches!(l.ty, Ty::Int(_)))
                    .and_then(|l| l.slot)
            })
            .collect();
        let common_measures: Vec<usize> = param_slots
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| slot.map(|_| i))
            .collect();
        // Need at least one integer parameter to serve as the well-founded decreasing measure.
        if common_measures.is_empty() {
            return None;
        }
        Some(Induction {
            target,
            law_frame: law,
            param_slots,
            common_measures,
            form,
        })
    }

    /// Applies the active well-founded induction hypothesis at a recursive call `sym(vals)`
    /// inside an unfolded callee body, if a single common integer parameter strictly
    /// decreases in `ℕ` (`0 <= arg_k < param_k`) across every recursive call reached so
    /// far and all `requires` of the law hold (without stopping) for `vals`.
    fn apply_induction(
        &mut self,
        sym: SymbolId,
        sig_params: &[(Box<str>, Ty)],
        vals: &[AVal],
        ty: &Ty,
        s: &State,
    ) -> Option<AVal> {
        let mut ind = self.induction.take()?;
        if ind.target != sym || vals.len() != ind.param_slots.len() || s.is_dead() {
            self.induction = Some(ind);
            return None;
        }
        let zero = AInt::constant(0);
        ind.common_measures
            .retain(|&k| match (ind.param_slots[k], &vals[k]) {
                (Some(p_slot), AVal::Int(arg_int)) => {
                    self.implies_le(s, &zero, 0, arg_int)
                        && self.implies_le(s, arg_int, 1, &self.term(p_slot, s))
                }
                _ => false,
            });
        if ind.common_measures.is_empty() {
            self.induction = Some(ind);
            return None;
        }
        let mark = self.locals.len();
        let mut st = s.clone();
        let mut law_frame = ind.law_frame;
        law_frame.base = mark;
        for ((p, _), (v, (_, pt))) in law_frame.f.params.iter().zip(vals.iter().zip(sig_params)) {
            self.declare(&p.text, pt, v.clone(), &mut st);
        }
        self.frames.push(law_frame);
        let mut reqs_ok = true;
        for &req in &law_frame.f.requires {
            let prev_open = self.lemma_check_open.replace(false);
            let (t, f) = self.cond(req, st.clone());
            let had_open = self.lemma_check_open.take().unwrap_or(false);
            self.lemma_check_open = prev_open;
            if !f.is_dead() || had_open || self.gave_up || t.is_dead() {
                reqs_ok = false;
                break;
            }
            st = t;
        }
        let result = if reqs_ok {
            match ind.form {
                IndForm::Bound { result_name, pred } => {
                    self.declare(result_name, ty, top_of(ty), &mut st);
                    let res_idx = self.locals.len() - 1;
                    st = self.cond(pred, st).0;
                    Some(self.export(res_idx, mark, &st))
                }
                IndForm::Compare {
                    op,
                    other,
                    call_on_left,
                } => {
                    let other_val = self.value(other, &mut st);
                    self.declare("$ih_res", ty, top_of(ty), &mut st);
                    let res_idx = self.locals.len() - 1;
                    let res_val = self.read_local(res_idx, &st);
                    if let (AVal::Int(rv), AVal::Int(ov)) = (&res_val, &other_val) {
                        if call_on_left {
                            self.assume_rel(&mut st, op, rv, ov);
                        } else {
                            self.assume_rel(&mut st, op, ov, rv);
                        }
                    }
                    Some(self.export(res_idx, mark, &st))
                }
            }
        } else {
            None
        };
        self.frames.pop();
        self.pop_locals(mark, &mut st);
        self.induction = Some(ind);
        result
    }

    /// Unfolds `callee`'s body once to over-approximate its return value without mutating
    /// caller state `s`. `mark` is the caller's local mark before `callee`'s parameters
    /// were declared.
    fn unfold_callee(
        &mut self,
        sym: SymbolId,
        callee: Frame<'a>,
        mark: usize,
        ind: Option<Induction<'a>>,
        s: &State,
    ) -> Option<AVal> {
        let cbody = callee.f.body.as_ref()?;
        if s.is_dead() || self.gave_up {
            return None;
        }
        let depth = self.frames.len() + 1;
        let prev_mark = self.inlined_mark.replace((depth, mark));
        let prev_rets = self.inlined_returns.replace(Vec::new());
        let prev_ind = std::mem::replace(&mut self.induction, ind);
        let prev_lambdas = std::mem::replace(&mut self.lambdas, 0);
        let prev_loops = std::mem::take(&mut self.loops);
        self.frames.push(callee);
        self.frame_syms.push(sym);
        self.quiet += 1;
        let mut body_s = s.clone();
        self.block(cbody, &mut body_s);
        if !body_s.is_dead()
            && let Some(rets) = self.inlined_returns.as_mut()
        {
            rets.push((AVal::Top, body_s));
        }
        self.quiet -= 1;
        self.frame_syms.pop();
        self.frames.pop();
        self.loops = prev_loops;
        self.lambdas = prev_lambdas;
        let used_ind = std::mem::replace(&mut self.induction, prev_ind);
        let ind_valid = used_ind
            .as_ref()
            .is_none_or(|i| !i.common_measures.is_empty());
        self.inlined_mark = prev_mark;
        let rets = std::mem::replace(&mut self.inlined_returns, prev_rets).unwrap_or_default();
        if ind_valid && !rets.is_empty() && !self.gave_up {
            let joined = self.join_in(&rets);
            if joined != AVal::Never {
                return Some(joined);
            }
        }
        None
    }

    /// A call of a function with a body: each `requires` line is a site, and each
    /// `ensures` line is a fact about the result. Unfold small pure helpers for
    /// refined results, regular functions, and laws. Only laws can use induction for
    /// recursion.
    #[allow(clippy::too_many_arguments)]
    fn call_user(
        &mut self,
        id: ExprId,
        span: Span,
        sym: SymbolId,
        args: &[ExprId],
        vals: Vec<AVal>,
        arg_locals: Vec<Option<(u32, u32)>>,
        s: &mut State,
    ) -> AVal {
        let ty = self.frame().ann.tys[id.0 as usize].clone();
        let Some(mut callee) = self.callee(sym) else {
            return top_of(&ty);
        };
        let ws: &'a Workspace = self.ws;
        let Some(Iface::Function(sig)) = ws.ifaces.get(sym as usize).and_then(Option::as_ref)
        else {
            return top_of(&ty);
        };
        let is_pure = sig.effects.0 == 0 && sig.inout.is_empty();
        let direct_call = matches!(self.frame().ann.res[id.0 as usize], Res::Call(_));
        let (body_exprs, is_self_recursive) = if direct_call && is_pure && callee.f.body.is_some() {
            Self::body_info(callee.f, callee.ann, sym)
        } else {
            (usize::MAX, false)
        };
        let non_recursive = !self.frame_syms.contains(&sym) && !is_self_recursive;
        let small_helper = direct_call
            && is_pure
            && !self.gave_up
            && self.budget > 1000
            && sig.tparams.is_empty()
            && sig.spread.is_empty()
            && callee.f.body.is_some()
            && body_exprs <= 64
            && !Self::has_loops(callee.f)
            && non_recursive;
        let call_lemma_args: Vec<LemmaArg> =
            if is_pure && (!s.lemma_facts.is_empty() || self.frames.len() == 1) {
                vals.iter()
                    .zip(&arg_locals)
                    .map(|(v, &local)| LemmaArg {
                        val: v.clone(),
                        local,
                    })
                    .collect()
            } else {
                Vec::new()
            };
        if self.frames.len() > 1 {
            if let Some(ih_val) = self.apply_induction(sym, &sig.params, &vals, &ty, s) {
                return ih_val;
            }
            if is_pure && !s.lemma_facts.is_empty() {
                let mut out = top_of(&ty);
                if self.apply_lemma_facts_to_call(sym, &call_lemma_args, &ty, &mut out, s) {
                    return out;
                }
            }
            if self.frames.len() == 2 && small_helper && callee.f.requires.is_empty() {
                self.note_rec_fields(callee.f, callee.ann);
                let mark = self.locals.len();
                callee.base = mark;
                for ((p, _), (v, (_, pt))) in callee
                    .f
                    .params
                    .iter()
                    .zip(vals.into_iter().zip(&sig.params))
                {
                    self.declare(&p.text, pt, v, s);
                }
                let mut out = self
                    .unfold_callee(sym, callee, mark, None, s)
                    .unwrap_or_else(|| top_of(&ty));
                if !callee.f.ensures.is_empty() && sig.inout.is_empty() {
                    self.declare("result", &ty, out, s);
                    let result = self.locals.len() - 1;
                    self.frames.push(callee);
                    self.frame_syms.push(sym);
                    self.quiet += 1;
                    for &line in &callee.f.ensures {
                        let t = self.cond(line, s.clone()).0;
                        *s = t;
                    }
                    self.quiet -= 1;
                    self.frame_syms.pop();
                    self.frames.pop();
                    out = self.export(result, mark, s);
                }
                self.pop_locals(mark, s);
                self.true_when = None;
                return out;
            }
            let name = self.symbol_name(sym);
            for i in 0..callee.f.requires.len() {
                self.record(
                    s,
                    span,
                    Kind::Requires,
                    i as u16,
                    name,
                    false,
                    false,
                    &|_| format!("the `requires` of `{name}`"),
                );
            }
            return top_of(&ty);
        }
        // A result type alone is no proof. For a small direct helper use the
        // same one-level analysis as a law. Join every return, including early
        // returns from `?`, so forwarding an unchecked argument stays open.
        let result = match &sig.ret {
            Ty::Option(t) | Ty::Result(t, _) => t.as_ref(),
            t => t,
        };
        let refined_helper = self.refined_base(result).is_some()
            && direct_call
            && sig.tparams.is_empty()
            && sig.spread.is_empty();
        let law_loop_callee = self.law
            && direct_call
            && is_pure
            && !self.gave_up
            && self.budget > 1000
            && sig.tparams.is_empty()
            && sig.spread.is_empty()
            && callee.f.body.is_some()
            && body_exprs <= 128
            && non_recursive;
        let can_unfold = ((self.law || refined_helper)
            && !self.gave_up
            && is_pure
            && body_exprs <= 128
            && callee.f.body.is_some()
            && !Self::has_loops(callee.f))
            || small_helper
            || law_loop_callee;
        let unfold_ind = if can_unfold {
            if is_self_recursive {
                self.detect_induction(sym, id, args).map(Some)
            } else {
                Some(None)
            }
        } else {
            None
        };
        if callee.f.requires.is_empty() && callee.f.ensures.is_empty() && unfold_ind.is_none() {
            let mut out = top_of(&ty);
            if is_pure {
                if !s.lemma_facts.is_empty() {
                    self.apply_lemma_facts_to_call(sym, &call_lemma_args, &ty, &mut out, s);
                }
                self.last_call_origin = Some((
                    id,
                    CallOrigin {
                        target: sym,
                        args: call_lemma_args,
                    },
                ));
            }
            return out;
        }
        let name = self.symbol_name(sym);
        self.note_rec_fields(callee.f, callee.ann);
        let mark = self.locals.len();
        callee.base = mark;
        for ((p, _), (v, (_, pt))) in callee
            .f
            .params
            .iter()
            .zip(vals.into_iter().zip(&sig.params))
        {
            self.declare(&p.text, pt, v, s);
        }
        for (i, &line) in callee.f.requires.iter().enumerate() {
            self.frames.push(callee);
            self.frame_syms.push(sym);
            self.quiet += 1;
            let (t, f) = self.cond(line, s.clone());
            self.quiet -= 1;
            self.frame_syms.pop();
            self.frames.pop();
            let proved = f.is_dead() || mutant(26);
            let text = if self.quiet == 0 && !proved && !s.is_dead() {
                self.requires_text(callee, line, args)
            } else {
                String::new()
            };
            self.record(
                s,
                span,
                Kind::Requires,
                i as u16,
                name,
                proved,
                t.is_dead(),
                &|_| text.clone(),
            );
            *s = t;
        }
        let mut out = top_of(&ty);
        if let Some(ind) = unfold_ind
            && let Some(unfolded) = self.unfold_callee(sym, callee, mark, ind, s)
        {
            out = unfolded;
        }
        if !callee.f.ensures.is_empty() && sig.inout.is_empty() {
            self.declare("result", &ty, out, s);
            let result = self.locals.len() - 1;
            self.frames.push(callee);
            self.frame_syms.push(sym);
            self.quiet += 1;
            for &line in &callee.f.ensures {
                let t = self.cond(line, s.clone()).0;
                *s = t;
            }
            self.quiet -= 1;
            self.frame_syms.pop();
            self.frames.pop();
            out = self.export(result, mark, s);
        }
        self.pop_locals(mark, s);
        if is_pure {
            if !s.lemma_facts.is_empty() {
                self.apply_lemma_facts_to_call(sym, &call_lemma_args, &ty, &mut out, s);
            }
            self.last_call_origin = Some((
                id,
                CallOrigin {
                    target: sym,
                    args: call_lemma_args,
                },
            ));
        }
        self.true_when = None;
        out
    }

    // Proved-lemma statements (`lemma [module.]name(args)`).

    fn law_frame(&self, sym: SymbolId) -> Option<Frame<'a>> {
        let ws: &'a Workspace = self.ws;
        let e = ws.defs.get(sym as usize)?.as_ref()?;
        let DefKind::Law(f) = &e.parsed.as_ref()?.kind else {
            return None;
        };
        Some(Frame {
            f,
            ann: e.ann.as_deref()?,
            text: &e.text,
            base: 0,
        })
    }

    fn expr_local(&self, id: ExprId) -> Option<(u32, u32)> {
        let fr = self.frame();
        let ExprKind::Name(n) = &fr.f.exprs[id.0 as usize].kind else {
            return None;
        };
        let i = self.lookup(&n.text)?;
        let l = &self.locals[i];
        Some((l.id, l.version))
    }

    /// Whether `id` is a total, pure, non-allocating expression suitable for erased proof
    /// evaluation (lemma arguments, lemma preconditions, imported predicates, and
    /// `LemmaFact` arguments): no writes, blocks, loops, lambdas, concurrency, user calls,
    /// or sequence-constructing prelude calls whose `MAX_LEN` clamp could narrow inputs.
    fn is_lemma_pure_expr(&self, fr: Frame<'a>, id: ExprId) -> bool {
        let mut exprs = Vec::new();
        let mut assigned = Vec::new();
        walk_expr(fr.f, id, &mut exprs, &mut assigned);
        if !assigned.is_empty() {
            return false;
        }
        exprs
            .into_iter()
            .all(|x| match &fr.f.exprs[x.0 as usize].kind {
                ExprKind::Block(..)
                | ExprKind::Match(..)
                | ExprKind::Lambda(_)
                | ExprKind::Try(_)
                | ExprKind::Select(_)
                | ExprKind::Spawn(_) => false,
                ExprKind::Call { inout_args, .. } => {
                    if !inout_args.is_empty() {
                        return false;
                    }
                    match fr.ann.res[x.0 as usize] {
                        Res::Variant(_) | Res::Nominal | Res::Refine(_) => true,
                        Res::Call(sym) => {
                            self.in_prelude(sym)
                                && matches!(
                                    self.ws.ifaces.get(sym as usize).and_then(Option::as_ref),
                                    Some(Iface::Function(sig))
                                        if sig.effects.0 == 0 && sig.inout.is_empty()
                                )
                                && facts::find(self.symbol_name(sym)).is_some_and(|r| {
                                    r.checks.is_empty()
                                        && matches!(
                                            r.gives,
                                            facts::Gives::Top
                                                | facts::Gives::Int(_)
                                                | facts::Gives::SomeInt(_)
                                                | facts::Gives::Same(_)
                                                | facts::Gives::SomeSame(_)
                                                | facts::Gives::Checked(_)
                                                | facts::Gives::Min
                                                | facts::Gives::Max
                                                | facts::Gives::TrueWhen(..)
                                        )
                                })
                        }
                        _ => false,
                    }
                }
                _ => true,
            })
    }

    fn pure_user_call(&self, fr: Frame<'a>, id: ExprId) -> Option<(SymbolId, Vec<ExprId>)> {
        let ExprKind::Call { args, .. } = &fr.f.exprs[id.0 as usize].kind else {
            return None;
        };
        let Res::Call(sym) = fr.ann.res[id.0 as usize] else {
            return None;
        };
        if self.in_prelude(sym) {
            return None;
        }
        let Iface::Function(sig) = self.ws.ifaces.get(sym as usize)?.as_ref()? else {
            return None;
        };
        if sig.effects.0 != 0 || !sig.inout.is_empty() {
            return None;
        }
        if !args.iter().all(|&a| self.is_lemma_pure_expr(fr, a)) {
            return None;
        }
        Some((sym, args.clone()))
    }

    fn extract_lemma_conclusion(&self, fr: Frame<'a>) -> Option<LemmaConclusion> {
        let body = fr.f.body.as_ref()?;
        let first_non_lemma = body
            .stmts
            .iter()
            .position(|st| !matches!(st, Stmt::Lemma { .. }))
            .unwrap_or(body.stmts.len());
        match &body.stmts[first_non_lemma..] {
            [
                Stmt::Return {
                    value: Some(ret), ..
                },
            ] => {
                if let ExprKind::Binary(op, l, r) = &fr.f.exprs[ret.0 as usize].kind
                    && matches!(
                        op,
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                    )
                {
                    if let Some((target, call_args)) = self.pure_user_call(fr, *l)
                        && self.is_lemma_pure_expr(fr, *r)
                    {
                        return Some(LemmaConclusion::Call {
                            target,
                            call_args,
                            form: LemmaCallForm::Compare {
                                op: *op,
                                other: *r,
                                call_on_left: true,
                            },
                        });
                    }
                    if let Some((target, call_args)) = self.pure_user_call(fr, *r)
                        && self.is_lemma_pure_expr(fr, *l)
                    {
                        return Some(LemmaConclusion::Call {
                            target,
                            call_args,
                            form: LemmaCallForm::Compare {
                                op: *op,
                                other: *l,
                                call_on_left: false,
                            },
                        });
                    }
                }
                if self.is_lemma_pure_expr(fr, *ret) {
                    return Some(LemmaConclusion::PurePred(*ret));
                }
                None
            }
            [
                Stmt::Let { value, .. },
                Stmt::Return {
                    value: Some(pred), ..
                },
            ] => {
                let (target, call_args) = self.pure_user_call(fr, *value)?;
                if !self.is_lemma_pure_expr(fr, *pred) {
                    return None;
                }
                Some(LemmaConclusion::Call {
                    target,
                    call_args,
                    form: LemmaCallForm::Bound {
                        let_stmt: first_non_lemma,
                        pred: *pred,
                    },
                })
            }
            _ => None,
        }
    }

    /// Verifies that `lemma_sym` is acyclic and proved (every site of `lemma_sym` and
    /// every non-prelude definition reachable from it is `Verdict::Proved`, and
    /// `lemma_sym` has at least one `Kind::Law` site).
    fn verify_lemma(&mut self, lemma_sym: SymbolId) -> Result<(), String> {
        let lname = self.symbol_name(lemma_sym).to_string();
        if self.lemma_stack.contains(&lemma_sym) {
            return Err(format!("cyclic lemma `{lname}`"));
        }
        if self.lemma_stack.len() >= MAX_LEMMA_DEPTH {
            return Err(format!("lemma `{lname}` exceeded proof depth"));
        }
        if let Some(cached) = self.verified_lemmas.get(&lemma_sym) {
            return cached.clone();
        }
        let res = self.verify_lemma_uncached(lemma_sym, &lname);
        self.verified_lemmas.insert(lemma_sym, res.clone());
        res
    }

    fn verify_lemma_uncached(&self, lemma_sym: SymbolId, lname: &str) -> Result<(), String> {
        let ws = self.ws;
        let mut next_stack = self.lemma_stack.clone();
        next_stack.push(lemma_sym);
        let mut seen: HashSet<SymbolId> = HashSet::from([lemma_sym]);
        let mut todo: Vec<SymbolId> = vec![lemma_sym];
        while let Some(at) = todo.pop() {
            let Some(e) = ws.defs.get(at as usize).and_then(Option::as_ref) else {
                return Err(format!("lemma `{lname}` must be proved"));
            };
            if crate::store::has_error(e) {
                return Err(format!("lemma `{lname}` must be proved"));
            }
            if at != lemma_sym && next_stack.contains(&at) {
                return Err(format!("cyclic lemma `{lname}`"));
            }
            match e.parsed.as_ref().map(|d| &d.kind) {
                Some(DefKind::Law(f)) => {
                    if f.body.is_none() {
                        return Err(format!("lemma `{lname}` must be proved"));
                    }
                    let Some(analysis) = run_inner(ws, at, &next_stack) else {
                        return Err(format!("lemma `{lname}` must be proved"));
                    };
                    if analysis.gave_up
                        || analysis
                            .sites
                            .iter()
                            .any(|s| s.gave_up || s.verdict != Verdict::Proved)
                    {
                        return Err(format!("lemma `{lname}` must be proved"));
                    }
                    if at == lemma_sym && !analysis.sites.iter().any(|s| s.kind == Kind::Law) {
                        return Err(format!("lemma `{lname}` must be proved"));
                    }
                }
                Some(DefKind::Function(f)) => {
                    if f.body.is_none() {
                        return Err(format!("lemma `{lname}` must be proved"));
                    }
                    let Some(analysis) = run_inner(ws, at, &next_stack) else {
                        return Err(format!("lemma `{lname}` must be proved"));
                    };
                    if analysis.gave_up
                        || analysis
                            .sites
                            .iter()
                            .any(|s| s.gave_up || s.verdict != Verdict::Proved)
                    {
                        return Err(format!("lemma `{lname}` must be proved"));
                    }
                }
                _ => {}
            }
            for &d in e.iface_deps.syms.iter().chain(&e.body_deps.syms) {
                if !self.in_prelude(d) && seen.insert(d) {
                    todo.push(d);
                }
            }
        }
        Ok(())
    }

    fn lemma_arg_matches(&self, s: &State, fact_arg: &LemmaArg, call_arg: &LemmaArg) -> bool {
        if fact_arg.local.is_some() && fact_arg.local == call_arg.local {
            return true;
        }
        match (&fact_arg.val, &call_arg.val) {
            (AVal::Int(a), AVal::Int(b)) => {
                !s.is_dead()
                    && !a.is_none()
                    && !b.is_none()
                    && self.implies_le(s, a, 0, b)
                    && self.implies_le(s, b, 0, a)
            }
            _ => false,
        }
    }

    fn lemma_args_match(&self, s: &State, fact_args: &[LemmaArg], call_args: &[LemmaArg]) -> bool {
        fact_args.len() == call_args.len()
            && fact_args
                .iter()
                .zip(call_args)
                .all(|(fa, ca)| self.lemma_arg_matches(s, fa, ca))
    }

    fn copy_apart_from_temp(
        &self,
        s: &mut State,
        src_slot: u16,
        dst_slot: u16,
        dst_gen: u32,
        shift: i128,
    ) {
        let src_gen = self.gens[src_slot as usize];
        let to_add: Vec<(u16, u32, i128)> = s
            .apart
            .iter()
            .filter(|&&(slot, g, _)| slot == src_slot && g == src_gen)
            .map(|&(_, _, c)| (dst_slot, dst_gen, c - shift))
            .collect();
        for item in to_add {
            if s.apart.len() < MAX_APART {
                s.apart.insert(item);
            }
        }
    }

    /// Evaluates `lemma [module.]name(args)`: guards against recursive lemma entry,
    /// verifies that the arguments and `requires` are pure, total, and proved not to stop,
    /// and verifies that the named `law` is acyclic and proved; only when all hold does
    /// it import the lemma's conclusion into `s`. Because `lemma` is erased at runtime,
    /// neither its arguments nor its `requires` may narrow or mutate `s`.
    fn apply_lemma(&mut self, span: Span, args: &[ExprId], s: &mut State) {
        let Some(lemma_sym) = self.frame().ann.lemmas.get(&span.start).copied() else {
            return;
        };
        let lname = self.symbol_name(lemma_sym);
        if self.active_lemmas.contains(&lemma_sym) || self.lemma_stack.contains(&lemma_sym) {
            self.record(
                s,
                span,
                Kind::Requires,
                ANY_REQUIRES,
                lname,
                false,
                false,
                &|_| format!("cyclic lemma `{lname}`"),
            );
            return;
        }
        self.active_lemmas.push(lemma_sym);
        self.apply_lemma_inner(lemma_sym, lname, span, args, s);
        self.active_lemmas.pop();
    }

    fn apply_lemma_inner(
        &mut self,
        lemma_sym: SymbolId,
        lname: &'a str,
        span: Span,
        args: &[ExprId],
        s: &mut State,
    ) {
        let Some(mut lemma) = self.law_frame(lemma_sym) else {
            return;
        };
        let ws: &'a Workspace = self.ws;
        let Some(Iface::Law(sig)) = ws.ifaces.get(lemma_sym as usize).and_then(Option::as_ref)
        else {
            return;
        };
        if lemma.f.params.len() != args.len() || sig.params.len() != args.len() {
            return;
        }
        let caller = self.frame();
        let args_pure = args.iter().all(|&a| self.is_lemma_pure_expr(caller, a));
        let mut arg_vals = Vec::with_capacity(args.len());
        let mut arg_locals = Vec::with_capacity(args.len());
        let mut args_safe = args_pure;
        if args_pure {
            let mut eval_s = s.clone();
            let prev_open = self.lemma_check_open.replace(false);
            self.quiet += 1;
            for &a in args {
                arg_locals.push(self.expr_local(a));
                arg_vals.push(self.value(a, &mut eval_s));
            }
            self.quiet -= 1;
            let had_open = self.lemma_check_open.take().unwrap_or(false);
            self.lemma_check_open = prev_open;
            if had_open || self.gave_up || (!s.is_dead() && eval_s.is_dead()) {
                args_safe = false;
            }
        }
        if !args_safe {
            self.record(
                s,
                span,
                Kind::Requires,
                ANY_REQUIRES,
                lname,
                false,
                false,
                &|_| {
                    format!("the arguments of `lemma {lname}` must be pure and proved not to stop")
                },
            );
            return;
        }
        let mut req_s = s.clone();
        self.note_rec_fields(lemma.f, lemma.ann);
        let mark = self.locals.len();
        lemma.base = mark;
        for ((p, _), (v, (_, pt))) in lemma.f.params.iter().zip(arg_vals.iter().zip(&sig.params)) {
            self.declare(&p.text, pt, v.clone(), &mut req_s);
        }
        let mut all_reqs_proved = true;
        for (i, &line) in lemma.f.requires.iter().enumerate() {
            if !self.is_lemma_pure_expr(lemma, line) {
                self.record(
                    s,
                    span,
                    Kind::Requires,
                    i as u16,
                    lname,
                    false,
                    false,
                    &|_| format!("the `requires` of `lemma {lname}` must be pure and total"),
                );
                if !s.is_dead() {
                    all_reqs_proved = false;
                }
                continue;
            }
            let prev_open = self.lemma_check_open.replace(false);
            self.frames.push(lemma);
            self.quiet += 1;
            let (t, f) = self.cond(line, req_s.clone());
            self.quiet -= 1;
            self.frames.pop();
            let had_open = self.lemma_check_open.take().unwrap_or(false);
            self.lemma_check_open = prev_open;
            let proved = f.is_dead() && !had_open && !self.gave_up;
            let fails = t.is_dead() && !had_open && !self.gave_up;
            let text = if self.quiet == 0 && !proved && !s.is_dead() {
                self.requires_text(lemma, line, args)
            } else {
                String::new()
            };
            self.record(
                s,
                span,
                Kind::Requires,
                i as u16,
                lname,
                proved,
                fails,
                &|_| text.clone(),
            );
            if proved {
                req_s = t;
            } else if !s.is_dead() {
                all_reqs_proved = false;
            }
        }
        let proof_res = self.verify_lemma(lemma_sym);
        let proof_ok = proof_res.is_ok();
        let proof_err = proof_res.err().unwrap_or_default();
        self.record(
            s,
            span,
            Kind::Requires,
            lemma.f.requires.len() as u16,
            lname,
            proof_ok,
            false,
            &|_| proof_err.clone(),
        );
        if !all_reqs_proved || !proof_ok || s.is_dead() || req_s.is_dead() {
            self.pop_locals(mark, &mut req_s);
            return;
        }
        let Some(conclusion) = self.extract_lemma_conclusion(lemma) else {
            self.pop_locals(mark, &mut req_s);
            return;
        };
        match conclusion {
            LemmaConclusion::PurePred(pred) => {
                let prev_open = self.lemma_check_open.replace(false);
                self.frames.push(lemma);
                self.quiet += 1;
                let prev_law = self.law;
                self.law = true;
                let mut t = self.cond(pred, req_s.clone()).0;
                self.law = prev_law;
                self.quiet -= 1;
                self.frames.pop();
                let had_open = self.lemma_check_open.take().unwrap_or(false);
                self.lemma_check_open = prev_open;
                if had_open || self.gave_up {
                    self.pop_locals(mark, &mut req_s);
                    return;
                }
                // Propagate `apart` facts from the temporary param slots back to caller slots.
                for (j, val) in arg_vals.iter().enumerate() {
                    if let (Some(src_slot), AVal::Int(ai)) = (self.locals[mark + j].slot, val)
                        && let Some((dst_slot, dst_gen, k)) = self.exact(ai)
                    {
                        self.copy_apart_from_temp(&mut t, src_slot, dst_slot, dst_gen, k);
                    } else if let AVal::Rec(fields) = val {
                        for (src_opt, fv) in self.locals[mark + j].field_slots.iter().zip(fields) {
                            if let (Some((src_slot, _)), AVal::Int(ai)) = (src_opt, fv)
                                && let Some((dst_slot, dst_gen, k)) = self.exact(ai)
                            {
                                self.copy_apart_from_temp(&mut t, *src_slot, dst_slot, dst_gen, k);
                            }
                        }
                    }
                }
                *s = t;
                self.pop_locals(mark, s);
            }
            LemmaConclusion::Call {
                target,
                call_args,
                form,
            } => {
                self.frames.push(lemma);
                self.quiet += 1;
                let mut target_args = Vec::with_capacity(call_args.len());
                for &ca in &call_args {
                    let local = if let ExprKind::Name(n) = &lemma.f.exprs[ca.0 as usize].kind {
                        lemma
                            .f
                            .params
                            .iter()
                            .position(|(p, _)| p.text == n.text)
                            .and_then(|j| arg_locals.get(j).copied().flatten())
                    } else {
                        None
                    };
                    let mut st = req_s.clone();
                    let raw = self.value(ca, &mut st);
                    let settled = self.settle(raw, mark, &st);
                    target_args.push(LemmaArg {
                        val: settled,
                        local,
                    });
                }
                self.quiet -= 1;
                self.frames.pop();
                self.pop_locals(mark, &mut req_s);
                let lemma_args: Vec<LemmaArg> = arg_vals
                    .into_iter()
                    .zip(arg_locals)
                    .map(|(val, local)| LemmaArg { val, local })
                    .collect();
                let fact = LemmaFact {
                    lemma_sym,
                    target,
                    lemma_args,
                    target_args,
                    form,
                };
                if !s.lemma_facts.contains(&fact) && s.lemma_facts.len() < MAX_LEMMA_FACTS {
                    s.lemma_facts.push(fact.clone());
                }
                // Retroactively narrow any live local already known to equal `target(target_args)`.
                let base = self.frame().base;
                let matching_locals: Vec<usize> = (base..self.locals.len())
                    .filter(|&i| {
                        s.call_origins.get(&self.locals[i].id).is_some_and(|o| {
                            o.target == fact.target
                                && self.lemma_args_match(s, &fact.target_args, &o.args)
                        })
                    })
                    .collect();
                for i in matching_locals {
                    self.narrow_local_with_lemma(i, &fact, s);
                }
            }
        }
    }

    fn record_call_origin(&mut self, idx: usize, origin: CallOrigin, s: &mut State) {
        if s.is_dead() {
            return;
        }
        let id = self.locals[idx].id;
        let origin = Rc::new(origin);
        if s.call_origins.len() < MAX_LEMMA_FACTS {
            s.call_origins.insert(id, origin.clone());
        }
        if !s.lemma_facts.is_empty() {
            let matching: Vec<LemmaFact> = s
                .lemma_facts
                .iter()
                .filter(|f| {
                    f.target == origin.target
                        && self.lemma_args_match(s, &f.target_args, &origin.args)
                })
                .cloned()
                .collect();
            for fact in matching {
                self.narrow_local_with_lemma(idx, &fact, s);
            }
        }
    }

    fn apply_lemma_facts_to_call(
        &mut self,
        sym: SymbolId,
        call_args: &[LemmaArg],
        ty: &Ty,
        out: &mut AVal,
        s: &mut State,
    ) -> bool {
        if s.is_dead() || s.lemma_facts.is_empty() {
            return false;
        }
        let matching: Vec<LemmaFact> = s
            .lemma_facts
            .iter()
            .filter(|f| f.target == sym && self.lemma_args_match(s, &f.target_args, call_args))
            .cloned()
            .collect();
        if matching.is_empty() {
            return false;
        }
        for fact in matching {
            let cur = std::mem::replace(out, AVal::Top);
            *out = self.apply_lemma_fact_to_val(&fact, ty, cur, s);
        }
        true
    }

    fn apply_lemma_fact_to_val(
        &mut self,
        fact: &LemmaFact,
        ty: &Ty,
        cur: AVal,
        s: &mut State,
    ) -> AVal {
        let Some(mut lemma) = self.law_frame(fact.lemma_sym) else {
            return cur;
        };
        let ws: &'a Workspace = self.ws;
        let Some(Iface::Law(sig)) = ws
            .ifaces
            .get(fact.lemma_sym as usize)
            .and_then(Option::as_ref)
        else {
            return cur;
        };
        if lemma.f.params.len() != fact.lemma_args.len()
            || sig.params.len() != fact.lemma_args.len()
        {
            return cur;
        }
        let mark = self.locals.len();
        lemma.base = mark;
        for ((p, _), (a, (_, pt))) in lemma
            .f
            .params
            .iter()
            .zip(fact.lemma_args.iter().zip(&sig.params))
        {
            self.declare(&p.text, pt, a.val.clone(), s);
        }
        self.frames.push(lemma);
        self.quiet += 1;
        let prev_law = self.law;
        self.law = true;
        let out = match fact.form {
            LemmaCallForm::Bound { let_stmt, pred } => {
                let res_name = lemma
                    .f
                    .body
                    .as_ref()
                    .and_then(|b| b.stmts.get(let_stmt))
                    .and_then(|st| match st {
                        Stmt::Let { name, .. } => Some(&*name.text),
                        _ => None,
                    });
                if let Some(res_name) = res_name {
                    self.declare(res_name, ty, cur, s);
                    let res_idx = self.locals.len() - 1;
                    *s = self.cond(pred, s.clone()).0;
                    self.export(res_idx, mark, s)
                } else {
                    cur
                }
            }
            LemmaCallForm::Compare {
                op,
                other,
                call_on_left,
            } => {
                let other_val = self.value(other, s);
                self.declare("$lemma_res", ty, cur, s);
                let res_idx = self.locals.len() - 1;
                let res_val = self.read_local(res_idx, s);
                if let (AVal::Int(rv), AVal::Int(ov)) = (&res_val, &other_val) {
                    if call_on_left {
                        self.assume_rel(s, op, rv, ov);
                    } else {
                        self.assume_rel(s, op, ov, rv);
                    }
                }
                self.export(res_idx, mark, s)
            }
        };
        self.law = prev_law;
        self.quiet -= 1;
        self.frames.pop();
        self.pop_locals(mark, s);
        out
    }

    fn narrow_local_with_lemma(&mut self, local_idx: usize, fact: &LemmaFact, s: &mut State) {
        if s.is_dead() {
            return;
        }
        let Some(mut lemma) = self.law_frame(fact.lemma_sym) else {
            return;
        };
        let ws: &'a Workspace = self.ws;
        let Some(Iface::Law(sig)) = ws
            .ifaces
            .get(fact.lemma_sym as usize)
            .and_then(Option::as_ref)
        else {
            return;
        };
        if lemma.f.params.len() != fact.lemma_args.len()
            || sig.params.len() != fact.lemma_args.len()
        {
            return;
        }
        let (local_slot, local_field_slots, local_id, ty) = {
            let l = &self.locals[local_idx];
            (l.slot, l.field_slots.clone(), l.id, l.ty.clone())
        };
        let cur = self.read_local(local_idx, s);
        self.note_rec_fields(lemma.f, lemma.ann);
        let mark = self.locals.len();
        lemma.base = mark;
        for ((p, _), (a, (_, pt))) in lemma
            .f
            .params
            .iter()
            .zip(fact.lemma_args.iter().zip(&sig.params))
        {
            self.declare(&p.text, pt, a.val.clone(), s);
        }
        self.frames.push(lemma);
        self.quiet += 1;
        let prev_law = self.law;
        self.law = true;
        match fact.form {
            LemmaCallForm::Bound { let_stmt, pred } => {
                if let Some(Stmt::Let { name, .. }) =
                    lemma.f.body.as_ref().and_then(|b| b.stmts.get(let_stmt))
                {
                    self.declare(&name.text, &ty, cur, s);
                    let res_idx = self.locals.len() - 1;
                    *s = self.cond(pred, s.clone()).0;
                    if let (Some(dst_slot), Some(src_slot)) =
                        (local_slot, self.locals[res_idx].slot)
                    {
                        self.copy_apart_from_temp(
                            s,
                            src_slot,
                            dst_slot,
                            self.gens[dst_slot as usize],
                            0,
                        );
                    } else if !local_field_slots.is_empty() {
                        for (dst_opt, src_opt) in local_field_slots
                            .iter()
                            .zip(&self.locals[res_idx].field_slots)
                        {
                            if let (Some((dst_slot, _)), Some((src_slot, _))) = (dst_opt, src_opt) {
                                self.copy_apart_from_temp(
                                    s,
                                    *src_slot,
                                    *dst_slot,
                                    self.gens[*dst_slot as usize],
                                    0,
                                );
                            }
                        }
                    } else if local_slot.is_none()
                        && let Some(shape) = s.shapes.get(&self.locals[res_idx].id).cloned()
                    {
                        s.shapes.insert(local_id, shape);
                    }
                }
            }
            LemmaCallForm::Compare {
                op,
                other,
                call_on_left,
            } => {
                let other_val = self.value(other, s);
                if let (AVal::Int(rv), AVal::Int(ov)) = (&cur, &other_val) {
                    if call_on_left {
                        self.assume_rel(s, op, rv, ov);
                    } else {
                        self.assume_rel(s, op, ov, rv);
                    }
                }
            }
        }
        self.law = prev_law;
        self.quiet -= 1;
        self.frames.pop();
        self.pop_locals(mark, s);
    }

    fn export_slot(&self, t: u16, mark: usize, s: &State) -> AInt {
        let t = t as usize;
        let mut a = AInt::range(s.zone.lo(t), s.zone.hi(t));
        for other in &self.locals[..mark] {
            for o in other.all_slots() {
                let b = |k: i128| Bound {
                    slot: o,
                    generation: self.gens[o as usize],
                    k,
                };
                // Only a bound that says more than the two ranges do.
                let o = o as usize;
                let up = s.zone.upper(t, o);
                if up < INF && up < add_hi(s.zone.upper(t, ZERO), s.zone.upper(ZERO, o)) {
                    if mutant(70) {
                        push(&mut a.lows, b(up));
                    } else {
                        push(&mut a.ups, b(up));
                    }
                }
                let down = s.zone.upper(o, t);
                if down < INF && down < add_hi(s.zone.upper(o, ZERO), s.zone.upper(ZERO, t)) {
                    push(&mut a.lows, b(-down));
                }
            }
        }
        a
    }

    /// What is known about local `i` in terms of the locals below `mark`: the result
    /// of a call once the callee's frame is gone.
    fn export(&self, i: usize, mark: usize, s: &State) -> AVal {
        let l = &self.locals[i];
        if let Some(t) = l.slot {
            let a = self.export_slot(t, mark, s);
            return if matches!(l.ty, Ty::Int(_)) {
                AVal::Int(a)
            } else {
                AVal::Seq {
                    len: a,
                    elem: match s.shape(l.id) {
                        Some(AVal::Seq { elem, .. }) => elem.clone(),
                        _ => None,
                    },
                }
            };
        }
        if !l.field_slots.is_empty() {
            let n = l.field_slots.len();
            let mut fields = match s.shape(l.id) {
                Some(AVal::Rec(fs)) if fs.len() == n => {
                    fs.iter().map(|f| self.settle(f.clone(), mark, s)).collect()
                }
                _ => vec![AVal::Top; n],
            };
            for (idx, slot_info) in l.field_slots.iter().enumerate() {
                if let Some((t, fty)) = slot_info {
                    let a = self.export_slot(*t, mark, s);
                    if matches!(fty, Ty::Int(_)) {
                        fields[idx] = AVal::Int(a);
                    } else {
                        let elem = match fields.get(idx) {
                            Some(AVal::Seq { elem, .. }) => elem.clone(),
                            _ => None,
                        };
                        fields[idx] = AVal::Seq { len: a, elem };
                    }
                }
            }
            return AVal::Rec(fields);
        }
        s.shape(l.id)
            .cloned()
            .map(|v| self.settle(v, mark, s))
            .unwrap_or_else(|| top_of(&l.ty))
    }
}
