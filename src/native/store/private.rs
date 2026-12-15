//! Native optimizations run on private copies of verified functions.
//! The caller, the list loop and the scalar callback stay in one
//! code unit. They share its dependency list and invalidation lifetime.
//! Each call still takes its step and checks the nesting limit.
use super::{SymbolId, Workspace, typed, typed_form};
use crate::tir::{Func, Kind, Op, Unit, Val};
use std::collections::HashMap;

/// Private symbols are local to one generation batch. Only direct calls
/// use them. Translate diagnostic sites back before publishing the batch.
#[derive(Default)]
pub(super) struct Copies {
    owners: Vec<SymbolId>,
    units: HashMap<SymbolId, Vec<Func>>,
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

    pub(super) fn add(&mut self, ws: &Workspace, unit: Unit) {
        let Unit::Func(id) = unit else { return };
        let original = typed_form(ws, id);
        let mut optimized = None;
        if !ws.audits_proofs() {
            optimized = crate::tir::fill::lower(original, ws);
            for pass in [
                crate::tir::direct::lower,
                crate::tir::split::lower,
                super::ranges::lower,
                crate::tir::sums::defer,
                crate::tir::series::fold,
                super::remainders::reduce,
            ] {
                if let Some(body) = pass(optimized.as_ref().unwrap_or(original)) {
                    optimized = Some(body);
                }
            }
        }
        if let Some(body) =
            crate::tir::stream::lower(optimized.as_ref().unwrap_or(original), ws.audits_proofs())
        {
            optimized = Some(body);
        }
        if let Some(body) = optimized {
            self.units.insert(id, vec![body]);
        }
        let caller = self.units.get(&id).map_or(original, |unit| &unit[0]);
        if caller.lambdas.is_empty() || caller.callees.is_empty() {
            return;
        }
        let mut closures = HashMap::new();
        let mut boxed = HashMap::new();
        for inst in caller.blocks.iter().flat_map(|b| &b.insts) {
            match (&inst.op, inst.dst) {
                (Op::MakeClosure { index, captures }, Some(v)) => {
                    closures.insert(v, (*index as usize, captures));
                }
                (Op::Box { a }, Some(v)) => {
                    boxed.insert(v, *a);
                }
                _ => {}
            }
        }
        if closures.is_empty() {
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
                let Some(&(index, captures)) = args.last().and_then(|v| closures.get(v)) else {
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
                let callback = &caller.lambdas[index];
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
                // A lifted body must never create or call a local lambda
                // under its private symbol.
                if !callback.has_code()
                    || !callback.lambdas.is_empty()
                    || callback
                        .blocks
                        .iter()
                        .flat_map(|b| &b.insts)
                        .any(|i| matches!(i.op, Op::MakeClosure { .. } | Op::CallLambda { .. }))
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
                    extra.len(),
                    loop_id,
                    lifted_id,
                    ws.audits_proofs(),
                ) else {
                    continue;
                };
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
                args.extend(extra);
                let mut lifted = callback.clone();
                lifted.symbol = lifted_id;
                self.owners.extend([*func, id]);
                copies.extend([body, lifted]);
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
        copies.add(&ws, Unit::Func(id));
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
    fn scalar_loops_get_direct_calls_with_scalar_and_borrowed_captures() {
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
        let (ws, _) = Workspace::build(vec![("demo.rift".into(), src.into())], 1);
        let id = ws.lookup("demo", "main").unwrap();
        let mut copies = Copies::default();
        copies.add(&ws, Unit::Func(id));
        let funcs = &copies.units[&id];
        assert_eq!(funcs.len(), 9);
        assert!(funcs[7].borrows.has(2));
        for [body, callback] in funcs[1..].as_chunks::<2>().0 {
            assert_eq!(copies.owner(callback.symbol), Some(id));
            let original = copies.owner(body.symbol).unwrap();
            assert_eq!(body.ret, typed_form(&ws, original).ret);
            let mut direct = 0;
            for inst in body.blocks.iter().flat_map(|b| &b.insts) {
                assert!(!matches!(inst.op, Op::CallValue { .. }));
                if matches!(inst.op, Op::Call { func, .. } if func == callback.symbol) {
                    direct += 1;
                }
            }
            assert_eq!(direct, 1);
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
}
