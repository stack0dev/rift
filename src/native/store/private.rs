//! Native optimizations run on private copies of verified functions.
//! The caller, the list loop and the scalar callback stay in one
//! code unit. They share its dependency list and invalidation lifetime.
//! Each call still takes its step and checks the nesting limit, also where the body of
//! a small function or callback stands in place of it (`tir::inline`).
use super::{Forms, SymbolId, Workspace, typed, typed_form};
use crate::tir::{Checks, Func, Kind, Op, Unit, Val, verify};
use std::cell::Cell;
use std::collections::HashMap;

/// The function value that a call passes to a list function of the prelude.
#[derive(Clone, Copy)]
enum Callback<'a> {
    /// Written in the caller: its index in `Func::lambdas` and the values it captures.
    Written(usize, &'a [Val]),
    /// A function named as a value.
    Named(SymbolId),
}

/// Private symbols are local to one generation batch. Only direct calls
/// use them. Translate diagnostic sites back before publishing the batch.
#[derive(Default)]
pub(super) struct Copies {
    owners: Vec<SymbolId>,
    units: HashMap<SymbolId, Vec<Func>>,
}

/// The form of `unit` after the passes that change only machine code, or `None` when none
/// changes it. It depends on no other unit of the batch, so units run on threads.
///
/// `tir::verify` accepted every form this gives. The passes that take `Checks` leave their
/// forms to the one check here. When it fails, which is a bug in a pass, the passes run
/// again with each form checked, and a wrong one is not used.
pub(super) fn optimized(ws: &Workspace, unit: Unit) -> Option<Func> {
    let Unit::Func(id) = unit else { return None };
    let audited = ws.audits_proofs();
    let left = Cell::new(false);
    let form = passes(ws, id, Checks::last(audited, &left))?;
    let valid = || {
        std::iter::once(&form)
            .chain(&form.lambdas)
            .filter(|f| f.has_code())
            .all(|f| verify(f, audited).is_ok())
    };
    if !left.get() || valid() {
        return Some(form);
    }
    passes(ws, id, Checks::each(audited))
}

fn passes(ws: &Workspace, id: SymbolId, checks: Checks) -> Option<Func> {
    type Pass<'a> = &'a dyn Fn(&Func) -> Option<Func>;
    let original = typed_form(ws, id);
    let audited = ws.audits_proofs();
    // Before `inline`, which can put a block end between the read of an element and the
    // call that puts it back.
    let mut optimized = crate::tir::moves::lower(original, audited);
    if !audited {
        // Before `inline`, which puts the body of a function value that is called directly in
        // place. It runs again below for the calls in the bodies of functions.
        if let Some(body) = crate::tir::direct::lower(optimized.as_ref().unwrap_or(original)) {
            optimized = Some(body);
        }
        let form = optimized.as_ref().unwrap_or(original);
        if let Some(body) =
            crate::tir::inline::lower_checked(form, |id| Some(typed_form(ws, id)), checks)
        {
            // The bodies that were put in place have reads and puts of their own.
            optimized = Some(crate::tir::moves::lower(&body, false).unwrap_or(body));
        }
        if let Some(body) = crate::tir::cases::lower(optimized.as_ref().unwrap_or(original), false)
        {
            optimized = Some(body);
        }
        if let Some(body) = crate::tir::fill::lower(optimized.as_ref().unwrap_or(original), ws) {
            optimized = Some(body);
        }
        for pass in [
            crate::tir::direct::lower,
            crate::tir::split::lower,
            super::ranges::lower,
            crate::tir::sums::defer,
            crate::tir::series::fold,
            super::remainders::reduce,
            crate::tir::late::lower,
        ] {
            if let Some(body) = pass(optimized.as_ref().unwrap_or(original)) {
                optimized = Some(body);
            }
        }
    }
    if let Some(body) =
        crate::tir::emptied::lower(optimized.as_ref().unwrap_or(original), ws, checks)
    {
        optimized = Some(body);
    }
    // After every pass that puts code into the function: what follows a `Drop` decides.
    if ws.last_functions().contains(&id)
        && let Some(body) =
            crate::tir::ending::lower(optimized.as_ref().unwrap_or(original), ws, checks)
    {
        optimized = Some(body);
    }
    // `edges` is last: the passes before it find loops and conditions in the shapes that
    // lowering gives them.
    let last: [Pass; 8] = [
        &|f| crate::tir::stream::lower(f, audited),
        &|f| crate::tir::shared::lower(f, audited),
        &|f| crate::tir::entries::lower(f, audited),
        &|f| crate::tir::elements::lower(f, audited),
        &|f| crate::tir::positions::lower(f, audited),
        &|f| crate::tir::listed::lower(f, checks),
        &|f| crate::tir::divide::lower(f, audited),
        &|f| crate::tir::edges::lower(f, checks),
    ];
    for pass in last {
        if let Some(body) = pass(optimized.as_ref().unwrap_or(original)) {
            optimized = Some(body);
        }
    }
    optimized
}

impl Copies {
    pub(super) fn owner(&self, id: SymbolId) -> Option<SymbolId> {
        self.owners.get((SymbolId::MAX - id) as usize).copied()
    }

    pub(super) fn items(&self, unit: Unit) -> Option<Vec<typed::Item<'_>>> {
        let Unit::Func(id) = unit else { return None };
        Some(
            self.units
                .get(&id)?
                .iter()
                .flat_map(typed::function_items)
                .collect(),
        )
    }

    /// Adds to the names of `forms` the functions that the bodies put in its code call,
    /// so the unit gets their addresses, keeps their batches mapped, and is dropped with
    /// their code. `forms` names the functions the bodies are of, and the batch or the
    /// store holds every function those name.
    pub(super) fn add_names(&self, forms: &mut Forms) {
        let Unit::Func(id) = forms.unit else { return };
        let Some(unit) = self.units.get(&id) else {
            return;
        };
        for c in unit.iter().flat_map(|f| &f.callees) {
            if self.owner(c.symbol).is_none() && !forms.names.contains(&c.symbol) {
                forms.names.push(c.symbol);
            }
        }
        forms.callees = forms.names.len();
    }

    /// Adds the private copies of `unit`: its form after `optimized`, when a pass changed
    /// it, and the loops and callbacks of its calls of list functions.
    pub(super) fn add(&mut self, ws: &Workspace, unit: Unit, optimized: Option<Func>) {
        let Unit::Func(id) = unit else { return };
        let original = typed_form(ws, id);
        if let Some(body) = optimized {
            self.units.insert(id, vec![body]);
        }
        let caller = self.units.get(&id).map_or(original, |unit| &unit[0]);
        if caller.callees.is_empty() {
            return;
        }
        let mut callbacks = HashMap::new();
        let mut boxed = HashMap::new();
        let mut constants = HashMap::new();
        for inst in caller.blocks.iter().flat_map(|b| &b.insts) {
            match (&inst.op, inst.dst) {
                (Op::MakeClosure { index, captures }, Some(v)) => {
                    callbacks.insert(v, Callback::Written(*index as usize, captures));
                }
                (Op::FuncRef(id), Some(v)) => {
                    callbacks.insert(v, Callback::Named(*id));
                }
                (Op::Box { a }, Some(v)) => {
                    boxed.insert(v, *a);
                }
                (&Op::Const(c), Some(v)) => {
                    constants.insert(v, c);
                }
                _ => {}
            }
        }
        if callbacks.is_empty() {
            return;
        }
        let mut copies = Vec::new();
        let mut extends_lifetimes = false;
        for (bi, block) in caller.blocks.iter().enumerate() {
            for (ii, inst) in block.insts.iter().enumerate() {
                let Op::Call {
                    func,
                    args,
                    proved: false,
                    ..
                } = &inst.op
                else {
                    continue;
                };
                let Some(&callback) = args.last().and_then(|v| callbacks.get(v)) else {
                    continue;
                };
                // Bound code growth per caller and across the entire batch.
                if copies.len() >= 16 || self.owners.len() >= 256 {
                    break;
                }
                let base = typed_form(ws, *func);
                if !matches!(
                    &*base.name,
                    "prelude.list_map"
                        | "prelude.list_fold"
                        | "prelude.list_filter"
                        | "prelude.list_any"
                        | "prelude.list_all"
                        | "prelude.list_find"
                ) || !base.callees.is_empty()
                    || !base.lambdas.is_empty()
                {
                    continue;
                }
                let (callback, captures, named): (&Func, &[Val], _) = match callback {
                    Callback::Written(index, captures) => (&caller.lambdas[index], captures, None),
                    // The code store generates a function that the caller names, so the
                    // loop calls it by its own symbol.
                    Callback::Named(id) if !crate::vm::is_extern(ws, id) => {
                        (typed_form(ws, id), &[], Some(id))
                    }
                    Callback::Named(_) => continue,
                };
                let Some(arity) = callback.params.len().checked_sub(captures.len()) else {
                    continue;
                };
                if args.len() + captures.len() > 8 {
                    continue;
                }
                // A scalar box input dominates the call. An owned
                // capture needs a second reference across MakeClosure.
                let Some(extra) = captures
                    .iter()
                    .zip(&callback.params[arity..])
                    .map(|(&v, &p)| {
                        let kind = callback.kind(p);
                        if kind == Kind::Value {
                            Some(v)
                        } else {
                            boxed.get(&v).copied().filter(|&a| caller.kind(a) == kind)
                        }
                    })
                    .collect::<Option<Vec<Val>>>()
                else {
                    continue;
                };
                let known: Vec<_> = extra.iter().map(|v| constants.get(v).copied()).collect();
                // A lifted body must never create or call a local lambda
                // under its private symbol.
                if named.is_none()
                    && (!callback.has_code()
                        || !callback.lambdas.is_empty()
                        || callback.blocks.iter().flat_map(|b| &b.insts).any(|i| {
                            matches!(i.op, Op::MakeClosure { .. } | Op::CallLambda { .. })
                        }))
                {
                    continue;
                }
                let loop_id = SymbolId::MAX - self.owners.len() as u32;
                let lifted_id = loop_id - 1;
                if (lifted_id as usize) < ws.ifaces.len() {
                    break;
                }
                let Some(body) = crate::tir::specialize::list_callback(
                    base,
                    callback,
                    &known,
                    loop_id,
                    named.unwrap_or(lifted_id),
                    ws.audits_proofs(),
                ) else {
                    continue;
                };
                let lifted = named.is_none().then(|| Func {
                    symbol: lifted_id,
                    ..callback.clone()
                });
                // A small callback goes into the loop.
                let form = |s| match &lifted {
                    Some(f) if s == lifted_id => Some(f),
                    _ => Some(typed_form(ws, s)),
                };
                let mut body = (!ws.audits_proofs())
                    .then(|| crate::tir::inline::lower(&body, form, false))
                    .flatten()
                    .unwrap_or(body);
                if !ws.audits_proofs()
                    && let Some(changed) = crate::tir::late::lower(&body)
                {
                    body = changed;
                }
                for pass in [crate::tir::elements::lower, crate::tir::divide::lower] {
                    if let Some(changed) = pass(&body, ws.audits_proofs()) {
                        body = changed;
                    }
                }
                if copies.is_empty() {
                    copies.push(caller.clone());
                }
                let Op::Call {
                    func: dest,
                    args,
                    borrows,
                    ..
                } = &mut copies[0].blocks[bi].insts[ii].op
                else {
                    unreachable!()
                };
                *dest = loop_id;
                *borrows = body.borrows;
                extends_lifetimes |= extra.iter().any(|&v| caller.kind(v) == Kind::Value);
                args.extend(
                    (extra.iter().zip(&known))
                        .filter(|(_, c)| c.is_none())
                        .map(|(v, _)| v),
                );
                self.owners.push(*func);
                copies.push(body);
                if let Some(lifted) = lifted {
                    self.owners.push(id);
                    copies.push(lifted);
                }
            }
        }
        if extends_lifetimes {
            crate::tir::insert_ownership(&mut copies[0]);
        }
        if !copies.is_empty() && crate::tir::verify(&copies[0], ws.audits_proofs()).is_ok() {
            self.units.insert(id, copies);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicates_keep_early_returns_and_borrow_the_captured_list() {
        let source = include_str!("../../../bench/lang/controls/searches.rift");
        let (ws, _) = Workspace::build(vec![("searches.rift".into(), source.into())], 1);
        let id = ws.lookup("searches", "main").unwrap();
        let mut copies = Copies::default();
        copies.add(&ws, Unit::Func(id), optimized(&ws, Unit::Func(id)));
        let funcs = &copies.units[&id];
        let mut names = Vec::new();
        for [body, callback] in funcs[1..].as_chunks::<2>().0 {
            names.push(ws.qualified_name(copies.owner(body.symbol).unwrap()));
            assert!(body.borrows.has(2));
            assert!(callback.borrows.has(1));
            assert!(
                !body
                    .blocks
                    .iter()
                    .flat_map(|b| &b.insts)
                    .any(|i| matches!(i.op, Op::CallValue { .. }))
            );
        }
        assert_eq!(
            names,
            ["prelude.list_any", "prelude.list_all", "prelude.list_find"]
        );
    }

    #[test]
    fn a_unit_names_the_functions_that_the_bodies_in_its_code_call() {
        // `far` has a loop and stays a call; `near` goes into `f` and into its loop.
        let src = "module demo
function far(n: I64) -> I64 {
  var s = 0
  for i in list_range(0, n) { s += i }
  return s
}
function near(n: I64) -> I64 { return far(n) + 1 }
function f(xs: List<I64>) -> I64 { return near(list_length<I64>(xs)) }
function g(xs: List<I64>) -> List<I64> {
  return list_map<I64, I64>(xs, near)
}
";
        let (mut ws, _) = Workspace::build(vec![("demo.rift".into(), src.into())], 1);
        // An audited workspace puts no body in place.
        ws.no_audit_of_proofs();
        let far = ws.lookup("demo", "far").unwrap();
        for name in ["f", "g"] {
            let unit = Unit::Func(ws.lookup("demo", name).unwrap());
            let mut copies = Copies::default();
            copies.add(&ws, unit, optimized(&ws, unit));
            let mut forms = super::super::forms_of(&ws, unit);
            assert!(!forms.names.contains(&far), "{name}");
            copies.add_names(&mut forms);
            assert!(forms.names.contains(&far), "{name}");
            assert_eq!(forms.callees, forms.names.len(), "{name}");
            // The store makes code for the copies, and does not go back to the form.
            assert!(typed::prepare(copies.items(unit).unwrap(), &forms.names).is_some());
        }
    }

    #[test]
    fn scalar_loops_hold_the_bodies_of_callbacks_with_scalar_and_borrowed_captures() {
        let src = r#"module demo
function main() -> Unit
effects { io }
{
  const factor = 2
  const a = list_map<I64, I64>([1,2,3], fn(i: I64) -> I64 { return i * factor })
  const b = list_filter<I64>(a, fn(i: I64) -> Bool { return i > 2 })
  const c = list_fold<I64, I64>(b, 0, fn(x: I64, y: I64) -> I64 { return x + y })
  const d = list_map<I64, I64>([0,1], fn(i: I64) -> I64 { return a[i] })
  print(text_of_int(c + d[0]))
}
"#;
        let (mut ws, _) = Workspace::build(vec![("demo.rift".into(), src.into())], 1);
        // An audited workspace puts no body in place.
        ws.no_audit_of_proofs();
        let id = ws.lookup("demo", "main").unwrap();
        let mut copies = Copies::default();
        copies.add(&ws, Unit::Func(id), optimized(&ws, Unit::Func(id)));
        let funcs = &copies.units[&id];
        assert_eq!(funcs.len(), 9);
        assert!(funcs[7].borrows.has(2));
        for [body, callback] in funcs[1..].as_chunks::<2>().0 {
            assert_eq!(copies.owner(callback.symbol), Some(id));
            let original = copies.owner(body.symbol).unwrap();
            assert_eq!(body.ret, typed_form(&ws, original).ret);
            for inst in body.blocks.iter().flat_map(|b| &b.insts) {
                assert!(!matches!(inst.op, Op::CallValue { .. } | Op::Call { .. }));
            }
            // The callback's body is in the loop.
            assert_eq!(body.inlined[0].func, Some(callback.symbol));
        }
        let map = ws.lookup("prelude", "list_map").unwrap();
        let calls = |f: &Func| {
            f.blocks
                .iter()
                .flat_map(|b| &b.insts)
                .filter(|i| matches!(i.op, Op::Call { func, .. } if func == map))
                .count()
        };
        assert_eq!(calls(&funcs[0]), 0);
        assert_eq!(calls(typed_form(&ws, id)), 2);
    }

    #[test]
    fn a_loop_and_the_loop_of_a_list_function_multiply_to_divide_by_a_constant() {
        let src = "module demo
function f(xs: List<I64>) -> I64 {
  var total = 0
  for x in xs { total = (total * total + x) % 1000 }
  return list_fold<I64, I64>(xs, total, fn(u: I64, x: I64) -> I64 { return (u * u + x) % 1000 })
}
";
        let (mut ws, _) = Workspace::build(vec![("demo.rift".into(), src.into())], 1);
        // An audited workspace puts no body in place.
        ws.no_audit_of_proofs();
        let id = ws.lookup("demo", "f").unwrap();
        let mut copies = Copies::default();
        copies.add(&ws, Unit::Func(id), optimized(&ws, Unit::Func(id)));
        for f in &copies.units[&id][..2] {
            let multiplies = (f.blocks.iter().flat_map(|b| &b.insts))
                .filter(|i| matches!(i.op, Op::DivideBy { .. }))
                .count();
            assert_eq!(multiplies, 1, "{f}");
        }
    }

    #[test]
    fn callbacks_on_owned_elements_read_them_in_the_list() {
        let src = r#"module demo

type Row = record {
  n: I64
  name: Text
}

function big(r: Row) -> Bool {
  return r.n > 1
}

function f(rows: List<Row>) -> I64 {
  const a = list_map<Row, I64>(rows, fn(r: Row) -> I64 { return r.n })
  const b = list_filter<Row>(rows, big)
  const c = list_fold<Row, I64>(b, 0, fn(x: I64, r: Row) -> I64 { return x + r.n })
  return a[0] + c + (if list_any<Row>(rows, big) { 1 } else { 0 })
}
"#;
        let (ws, _) = Workspace::build(vec![("demo.rift".into(), src.into())], 1);
        let id = ws.lookup("demo", "f").unwrap();
        let mut copies = Copies::default();
        copies.add(&ws, Unit::Func(id), optimized(&ws, Unit::Func(id)));
        // Two written callbacks have copies of their own. The loops call `big` itself.
        let loops: Vec<&Func> = (copies.units[&id][1..].iter())
            .filter(|f| copies.owner(f.symbol) != Some(id))
            .collect();
        assert_eq!(copies.units[&id].len(), 7);
        let shapes: Vec<(String, usize, usize)> = (loops.iter())
            .map(|f| {
                let ops = || f.blocks.iter().flat_map(|b| &b.insts).map(|i| &i.op);
                assert!(!ops().any(|o| matches!(o, Op::CallValue { .. } | Op::Dup { .. })));
                (
                    ws.qualified_name(copies.owner(f.symbol).unwrap()),
                    ops().filter(|o| matches!(o, Op::Borrow { .. })).count(),
                    ops().filter(|o| matches!(o, Op::Index { .. })).count(),
                )
            })
            .collect();
        // `list_filter` reads the element again only on the path that keeps it.
        assert_eq!(
            shapes,
            [
                ("prelude.list_map".into(), 1, 0),
                ("prelude.list_filter".into(), 1, 1),
                ("prelude.list_fold".into(), 1, 0),
                ("prelude.list_any".into(), 1, 0),
            ]
        );
    }
}
