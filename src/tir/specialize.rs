//! Release-mode TIR monomorphization and higher-order function specialization for
//! `--aot-c` and `--wasm`. Native list loops also use `list_callback`.
//!
//! Operates on an owned copy of the reachable TIR call graph without mutating `Workspace`
//! or the forms used by the interpreters.
//! 1. **Closure devirtualization**: when a function (such as `list_map`, `list_fold`,
//!    `list_filter`, or a user generic HOF) is called with a known `Op::MakeClosure` or
//!    `Op::FuncRef`, specializes the callee to call the target function/lifted lambda
//!    directly with its unboxed captures — eliminating `TAG_CLOSURE` allocation and
//!    `call_indirect` trampolines.
//! 2. **Primitive unboxing & flat-list fusion**: when specialized callables or callers pass
//!    boxed primitives (`Op::Box` of `I64`/`U64`/`I32`/`U32`/`U8`/`F64`/`Bool`), promotes
//!    parameters, loop-carried block parameters, and return values to unboxed primitive
//!    kinds, fuses `Index`/`Borrow` + `Unbox` into flat `Op::ListGet`, and fuses `Box` +
//!    `ListPush` into flat numeric `Op::ListPush`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use crate::check::SymbolId;
use crate::span::Span;
use crate::store::Workspace;

use super::{Borrows, Callee, End, Func, Inst, Kind, Op, Part, Target, Val};

const MAX_SPECIALIZATIONS: usize = 128;

pub struct SpecializedProgram {
    pub funcs: BTreeMap<SymbolId, Func>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ArgSpec {
    Keep,
    Unbox(Kind),
    Callable { target: SymbolId, n_caps: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SpecKey {
    base: SymbolId,
    args: Vec<ArgSpec>,
    ret_unbox: Option<Kind>,
}

fn is_unboxable_prim(k: Kind) -> bool {
    matches!(k, Kind::Int(_) | Kind::F64 | Kind::Bool)
}

/// Collects the reachable TIR call graph from `roots`, specializes generic/HOF call sites
/// for release AOT/Wasm codegen, and prunes dead functions.
pub fn specialize(ws: &Workspace, roots: &[SymbolId]) -> Result<SpecializedProgram, String> {
    let mut funcs: BTreeMap<SymbolId, Func> = BTreeMap::new();
    let mut queue: VecDeque<SymbolId> = VecDeque::new();
    for &r in roots {
        queue.push_back(r);
    }
    while let Some(id) = queue.pop_front() {
        if funcs.contains_key(&id) {
            continue;
        }
        let f = ws
            .typed(id)
            .map_err(|why| format!("`{}` has no typed form: {why:?}", ws.qualified_name(id)))?;
        for c in &f.callees {
            if !funcs.contains_key(&c.symbol) {
                queue.push_back(c.symbol);
            }
        }
        for body in std::iter::once(f).chain(&f.lambdas) {
            for inst in body.blocks.iter().flat_map(|b| &b.insts) {
                if let Op::FuncRef(named) = inst.op
                    && let Some(wrapper) = super::lower::extern_wrapper(ws, named)
                {
                    funcs.insert(named, wrapper);
                }
            }
        }
        funcs.insert(id, f.clone());
    }

    let max_ws = ws.ifaces.len() as u32;
    let max_fn = funcs.keys().next_back().map_or(0, |&k| k + 1);
    let mut next_sym = max_ws.max(max_fn);

    let mut lifted_lambdas: HashMap<(SymbolId, u32), SymbolId> = HashMap::new();
    let mut spec_cache: HashMap<SpecKey, SymbolId> = HashMap::new();
    let mut spec_depth: HashMap<SymbolId, u8> = HashMap::new();
    let mut work: VecDeque<SymbolId> = funcs.keys().copied().collect();

    while let Some(caller_id) = work.pop_front() {
        if spec_cache.len() >= MAX_SPECIALIZATIONS {
            break;
        }
        let cur_depth = *spec_depth.get(&caller_id).unwrap_or(&0);
        if cur_depth >= 2 {
            continue;
        }
        let Some(mut caller_fn) = funcs.get(&caller_id).cloned() else {
            continue;
        };
        let mut changed = false;
        let mut newly_created: Vec<SymbolId> = Vec::new();

        // Specialize call sites in the top-level body.
        if specialize_body(
            caller_id,
            &mut caller_fn,
            cur_depth,
            &mut funcs,
            &mut next_sym,
            &mut lifted_lambdas,
            &mut spec_cache,
            &mut spec_depth,
            &mut newly_created,
        ) {
            changed = true;
        }

        // Specialize call sites in any non-empty lambdas of `caller_fn`.
        let n_lams = caller_fn.lambdas.len();
        for li in 0..n_lams {
            if caller_fn.lambdas[li].blocks.is_empty() {
                continue;
            }
            let mut lam = std::mem::replace(
                &mut caller_fn.lambdas[li],
                Func {
                    symbol: caller_id,
                    name: "".into(),
                    params: Vec::new(),
                    borrows: Borrows::NONE,
                    ret: Kind::Unit,
                    kinds: Vec::new(),
                    blocks: Vec::new(),
                    callees: Vec::new(),
                    externs: Vec::new(),
                    values: Vec::new(),
                    text: "".into(),
                    lambdas: Vec::new(),
                    inlined: Vec::new(),
                },
            );
            if specialize_body(
                caller_id,
                &mut lam,
                cur_depth,
                &mut funcs,
                &mut next_sym,
                &mut lifted_lambdas,
                &mut spec_cache,
                &mut spec_depth,
                &mut newly_created,
            ) {
                for c in &lam.callees {
                    add_callee(&mut caller_fn.callees, c.symbol, &c.name);
                }
                changed = true;
            }
            caller_fn.lambdas[li] = lam;
        }

        if changed {
            funcs.insert(caller_id, caller_fn);
        }
        for id in newly_created {
            work.push_back(id);
        }
    }

    // Prune functions that became unreachable after every call site was specialized.
    let reachable = find_reachable(&funcs, roots);
    funcs.retain(|id, _| reachable.contains(id));

    // The instructions that made a box or a function value for a call are gone when the
    // specialized call does not take it, and `verify` refuses a value that nothing defines.
    for f in funcs.values_mut() {
        super::own::compact(f);
        for lambda in f.lambdas.iter_mut().filter(|l| l.has_code()) {
            super::own::compact(lambda);
        }
    }

    Ok(SpecializedProgram { funcs })
}

fn add_callee(callees: &mut Vec<Callee>, sym: SymbolId, name: &str) {
    if !callees.iter().any(|c| c.symbol == sym) {
        callees.push(Callee {
            symbol: sym,
            name: name.into(),
        });
    }
}

fn has_nested_make_closure(f: &Func) -> bool {
    f.blocks.iter().any(|b| {
        b.insts
            .iter()
            .any(|i| matches!(i.op, Op::MakeClosure { .. }))
    })
}

fn count_uses(f: &Func) -> Vec<u32> {
    let mut counts = vec![0u32; f.kinds.len()];
    for blk in &f.blocks {
        for inst in &blk.insts {
            inst.op.each_operand(|v, _| {
                if (v.0 as usize) < counts.len() {
                    counts[v.0 as usize] += 1;
                }
            });
        }
        for_each_end_val(&blk.end, |v| {
            if (v.0 as usize) < counts.len() {
                counts[v.0 as usize] += 1;
            }
        });
    }
    counts
}

fn count_non_drop_uses(f: &Func) -> Vec<u32> {
    let mut counts = vec![0u32; f.kinds.len()];
    for blk in &f.blocks {
        for inst in &blk.insts {
            if matches!(inst.op, Op::Drop { .. }) {
                continue;
            }
            inst.op.each_operand(|v, _| {
                if (v.0 as usize) < counts.len() {
                    counts[v.0 as usize] += 1;
                }
            });
        }
        for_each_end_val(&blk.end, |v| {
            if (v.0 as usize) < counts.len() {
                counts[v.0 as usize] += 1;
            }
        });
    }
    counts
}

fn for_each_end_val(end: &End, mut f: impl FnMut(Val)) {
    match end {
        End::Entry { checked, proved } => {
            for &a in &checked.args {
                f(a);
            }
            for &a in &proved.args {
                f(a);
            }
        }
        End::Jump(t) => {
            for &a in &t.args {
                f(a);
            }
        }
        End::Branch { cond, then, els } => {
            f(*cond);
            for &a in &then.args {
                f(a);
            }
            for &a in &els.args {
                f(a);
            }
        }
        End::Return(v) => f(*v),
        End::Stop { .. } => {}
    }
}

fn replace_val_in_end(end: &mut End, from: Val, to: Val) {
    let rep = |v: &mut Val| {
        if *v == from {
            *v = to;
        }
    };
    match end {
        End::Entry { checked, proved } => {
            checked.args.iter_mut().for_each(rep);
            proved.args.iter_mut().for_each(rep);
        }
        End::Jump(t) => t.args.iter_mut().for_each(rep),
        End::Branch { cond, then, els } => {
            rep(cond);
            then.args.iter_mut().for_each(rep);
            els.args.iter_mut().for_each(rep);
        }
        End::Return(v) => rep(v),
        End::Stop { .. } => {}
    }
}

fn replace_val_everywhere(f: &mut Func, from: Val, to: Val) {
    for blk in &mut f.blocks {
        for inst in &mut blk.insts {
            inst.op.each_operand_mut(|v| {
                if *v == from {
                    *v = to;
                }
            });
        }
        replace_val_in_end(&mut blk.end, from, to);
    }
}

/// Replaces the first value of each pair by the second in `f`. The second can be the first
/// of another pair: the number in a box can come out of a box itself.
fn replace_all(f: &mut Func, pairs: &[(Val, Val)]) {
    let to: HashMap<Val, Val> = pairs.iter().copied().collect();
    let new = |v: &mut Val| {
        while let Some(&next) = to.get(v) {
            *v = next;
        }
    };
    for blk in &mut f.blocks {
        for inst in &mut blk.insts {
            inst.op.each_operand_mut(new);
        }
        blk.end.each_operand_mut(new);
    }
}

enum DefKind {
    MakeClosure { index: u32, captures: Vec<Val> },
    FuncRef(SymbolId),
    Box { raw: Val, kind: Kind },
}

fn collect_defs(f: &Func) -> HashMap<Val, DefKind> {
    let mut defs = HashMap::new();
    for blk in &f.blocks {
        for inst in &blk.insts {
            let Some(dst) = inst.dst else { continue };
            match &inst.op {
                Op::MakeClosure { index, captures } => {
                    defs.insert(
                        dst,
                        DefKind::MakeClosure {
                            index: *index,
                            captures: captures.clone(),
                        },
                    );
                }
                Op::FuncRef(sym) => {
                    defs.insert(dst, DefKind::FuncRef(*sym));
                }
                Op::Box { a } => {
                    let k = f.kind(*a);
                    if is_unboxable_prim(k) {
                        defs.insert(dst, DefKind::Box { raw: *a, kind: k });
                    }
                }
                _ => {}
            }
        }
    }
    defs
}

/// Checks whether parameter `param_idx` of `callee` is used ONLY as the callee of
/// `Op::CallValue` with `arity` arguments (plus optional `Dup`/`Drop`), never escaping.
fn param_is_callable_only(callee: &Func, param_idx: usize, arity: usize) -> bool {
    let root = callee.params[param_idx];
    let mut aliases: HashSet<Val> = HashSet::new();
    aliases.insert(root);
    loop {
        let before = aliases.len();
        for blk in &callee.blocks {
            for inst in &blk.insts {
                if let (Some(d), Op::Dup { a }) = (inst.dst, &inst.op)
                    && aliases.contains(a)
                {
                    aliases.insert(d);
                }
            }
        }
        if aliases.len() == before {
            break;
        }
    }
    let mut saw_call = false;
    for blk in &callee.blocks {
        for inst in &blk.insts {
            match &inst.op {
                Op::Dup { a } | Op::Drop { a } if aliases.contains(a) => {}
                Op::CallValue { f, args, .. } if aliases.contains(f) => {
                    if args.len() != arity || args.iter().any(|a| aliases.contains(a)) {
                        return false;
                    }
                    saw_call = true;
                }
                _ => {
                    let mut bad = false;
                    inst.op.each_operand(|v, _| {
                        if aliases.contains(&v) {
                            bad = true;
                        }
                    });
                    if bad {
                        return false;
                    }
                }
            }
        }
        let mut bad = false;
        for_each_end_val(&blk.end, |v| {
            if aliases.contains(&v) {
                bad = true;
            }
        });
        if bad {
            return false;
        }
    }
    saw_call
}

#[allow(clippy::too_many_arguments)]
fn specialize_body(
    owner_id: SymbolId,
    caller: &mut Func,
    cur_depth: u8,
    funcs: &mut BTreeMap<SymbolId, Func>,
    next_sym: &mut u32,
    lifted_lambdas: &mut HashMap<(SymbolId, u32), SymbolId>,
    spec_cache: &mut HashMap<SpecKey, SymbolId>,
    spec_depth: &mut HashMap<SymbolId, u8>,
    newly_created: &mut Vec<SymbolId>,
) -> bool {
    let defs = collect_defs(caller);
    let non_drop_uses = count_non_drop_uses(caller);
    let all_uses = count_uses(caller);

    // Map `dst -> (block_idx, inst_idx, unbox_dst, kind)` for single-use `Unbox` of a call result.
    let mut single_unbox: HashMap<Val, (Val, Kind)> = HashMap::new();
    for blk in &caller.blocks {
        for inst in &blk.insts {
            if let (Some(udst), Op::Unbox { a, kind }) = (inst.dst, &inst.op)
                && all_uses[a.0 as usize] == 1
                && is_unboxable_prim(*kind)
            {
                single_unbox.insert(*a, (udst, *kind));
            }
        }
    }

    let mut any_changed = false;
    let mut dead_closures: HashMap<Val, Vec<Val>> = HashMap::new(); // clo -> Kind::Value captures to drop when clo is dropped
    let mut insert_before_call: Vec<(usize, usize, Vec<Inst>)> = Vec::new();
    let mut drop_after_call: Vec<(usize, usize, Vec<Val>)> = Vec::new();
    let mut unbox_rewrites: Vec<(Val, Val, Kind)> = Vec::new(); // (call_dst, unbox_dst, kind)
    let mut dead_boxes: HashSet<Val> = HashSet::new();
    let mut deleted_unboxes: HashSet<Val> = HashSet::new();

    for bi in 0..caller.blocks.len() {
        for ii in 0..caller.blocks[bi].insts.len() {
            if spec_cache.len() >= MAX_SPECIALIZATIONS {
                break;
            }
            let (base_sym, call_args, call_borrows, call_dst, span) = {
                let inst = &caller.blocks[bi].insts[ii];
                let Op::Call {
                    func,
                    args,
                    borrows,
                    ..
                } = &inst.op
                else {
                    continue;
                };
                (*func, args.clone(), *borrows, inst.dst, inst.span)
            };
            let Some(base_fn) = funcs.get(&base_sym).cloned() else {
                continue;
            };
            if base_fn.params.len() != call_args.len() {
                continue;
            }

            let mut arg_specs = vec![ArgSpec::Keep; call_args.len()];
            let mut capture_groups: Vec<(usize, Val, Vec<Val>, bool)> = Vec::new();
            let mut boxed_args: Vec<(usize, Val, Val)> = Vec::new();
            let mut interesting = false;

            for (i, &arg) in call_args.iter().enumerate() {
                let Some(def) = defs.get(&arg) else { continue };
                match def {
                    DefKind::MakeClosure { index, captures } => {
                        let only_this_call = non_drop_uses[arg.0 as usize] == 1;
                        let all_caps_prim = captures.iter().all(|c| caller.kind(*c) != Kind::Value);
                        if !only_this_call && !all_caps_prim {
                            continue;
                        }
                        let Some(owner_fn) = funcs.get(&owner_id) else {
                            continue;
                        };
                        let Some(lam) = owner_fn.lambdas.get(*index as usize) else {
                            continue;
                        };
                        if lam.blocks.is_empty()
                            || has_nested_make_closure(lam)
                            || lam.params.len() < captures.len()
                        {
                            continue;
                        }
                        let arity = lam.params.len() - captures.len();
                        if !param_is_callable_only(&base_fn, i, arity) {
                            continue;
                        }
                        let lifted_id = lift_lambda(
                            owner_id,
                            *index,
                            funcs,
                            next_sym,
                            lifted_lambdas,
                            newly_created,
                            cur_depth,
                            spec_depth,
                        );
                        arg_specs[i] = ArgSpec::Callable {
                            target: lifted_id,
                            n_caps: captures.len(),
                        };
                        capture_groups.push((i, arg, captures.clone(), only_this_call));
                        interesting = true;
                    }
                    DefKind::FuncRef(sym) => {
                        let Some(target_fn) = funcs.get(sym) else {
                            continue;
                        };
                        if !param_is_callable_only(&base_fn, i, target_fn.params.len()) {
                            continue;
                        }
                        let only_this_call = non_drop_uses[arg.0 as usize] == 1;
                        arg_specs[i] = ArgSpec::Callable {
                            target: *sym,
                            n_caps: 0,
                        };
                        capture_groups.push((i, arg, Vec::new(), only_this_call));
                        interesting = true;
                    }
                    DefKind::Box { raw, kind } => {
                        if base_fn.kind(base_fn.params[i]) == Kind::Value {
                            arg_specs[i] = ArgSpec::Unbox(*kind);
                            boxed_args.push((i, arg, *raw));
                            interesting = true;
                        }
                    }
                }
            }

            if !interesting {
                continue;
            }

            let ret_unbox = call_dst
                .filter(|_| base_fn.ret == Kind::Value)
                .and_then(|d| single_unbox.get(&d).map(|&(_, k)| k));

            let key = SpecKey {
                base: base_sym,
                args: arg_specs.clone(),
                ret_unbox,
            };

            let spec_id = if let Some(&cached) = spec_cache.get(&key) {
                cached
            } else {
                let Some(mut spec_fn) = build_specialized(&base_fn, &key, *next_sym, funcs) else {
                    continue;
                };
                let sid = *next_sym;
                *next_sym += 1;
                spec_fn.symbol = sid;
                spec_cache.insert(key.clone(), sid);
                spec_depth.insert(sid, cur_depth + 1);
                funcs.insert(sid, spec_fn);
                newly_created.push(sid);
                sid
            };

            let spec_fn = &funcs[&spec_id];
            let spec_borrows = spec_fn.borrows;
            let spec_ret = spec_fn.ret;
            let spec_name = spec_fn.name.clone();

            // The arguments of the specialized call, in the order of its parameters
            // (`build_specialized`): the captures of a function value stand where the
            // function value stood, and an unboxed argument is passed raw.
            let mut new_args: Vec<Val> = Vec::with_capacity(spec_fn.params.len());
            let mut pre_insts: Vec<Inst> = Vec::new();
            for (i, &arg) in call_args.iter().enumerate() {
                match arg_specs[i] {
                    ArgSpec::Keep => {
                        new_args.push(arg);
                        continue;
                    }
                    ArgSpec::Unbox(_) => {
                        if let Some(&(_, _, raw)) = boxed_args.iter().find(|x| x.0 == i) {
                            new_args.push(raw);
                            if non_drop_uses[arg.0 as usize] == 1 {
                                dead_boxes.insert(arg);
                            }
                        } else {
                            new_args.push(arg);
                        }
                        continue;
                    }
                    ArgSpec::Callable { .. } => {}
                }
                let Some(&(_, clo_val, ref caps, only_this_call)) =
                    capture_groups.iter().find(|x| x.0 == i)
                else {
                    unreachable!("a callable argument has its captures");
                };
                let mut owned_caps: Vec<Val> = Vec::new();
                for &c in caps {
                    let want_k = spec_fn.kind(spec_fn.params[new_args.len()]);
                    let have_k = caller.kind(c);
                    if have_k == Kind::Value && want_k != Kind::Value {
                        if let Some(DefKind::Box { raw, kind }) = defs.get(&c)
                            && *kind == want_k
                        {
                            new_args.push(*raw);
                            if only_this_call && non_drop_uses[c.0 as usize] == 1 {
                                dead_boxes.insert(c);
                            } else if only_this_call {
                                owned_caps.push(c);
                            }
                        } else {
                            let uv = Val(caller.kinds.len() as u32);
                            caller.kinds.push(want_k);
                            pre_insts.push(Inst {
                                dst: Some(uv),
                                op: Op::Unbox { a: c, kind: want_k },
                                span,
                            });
                            new_args.push(uv);
                            // `Op::Unbox` takes `c`, so do not drop `c` again.
                        }
                    } else {
                        new_args.push(c);
                        if only_this_call && have_k == Kind::Value {
                            owned_caps.push(c);
                        }
                    }
                }
                if only_this_call {
                    if call_borrows.has(i) {
                        // Caller still has `Op::Drop { a: clo_val }`: replace that drop
                        // with drops of any owned captures.
                        dead_closures.insert(clo_val, owned_caps);
                    } else {
                        // Call previously consumed `clo_val`, while `spec` borrows captures:
                        // drop owned captures right after the call.
                        dead_closures.insert(clo_val, Vec::new());
                        if !owned_caps.is_empty() {
                            drop_after_call.push((bi, ii, owned_caps));
                        }
                    }
                }
            }
            if !pre_insts.is_empty() {
                insert_before_call.push((bi, ii, pre_insts));
            }

            caller.blocks[bi].insts[ii] = Inst {
                dst: call_dst,
                op: Op::Call {
                    func: spec_id,
                    args: new_args,
                    borrows: spec_borrows,
                    proved: false,
                },
                span,
            };
            add_callee(&mut caller.callees, spec_id, &spec_name);

            if let (Some(cdst), Some(rk)) = (call_dst, ret_unbox)
                && spec_ret == rk
                && let Some(&(udst, _)) = single_unbox.get(&cdst)
            {
                unbox_rewrites.push((cdst, udst, rk));
                deleted_unboxes.insert(udst);
            }
            any_changed = true;
        }
    }

    if !any_changed {
        return false;
    }

    // Apply return unboxing rewrites in the caller.
    for (cdst, udst, rk) in unbox_rewrites {
        caller.kinds[cdst.0 as usize] = rk;
        replace_val_everywhere(caller, udst, cdst);
    }

    // Insert post-call drops and pre-call unboxes in reverse index order so indices stay valid.
    enum Splice {
        Before(Vec<Inst>),
        After(Vec<Val>),
    }
    let mut splices: Vec<(usize, usize, u8, Splice)> = Vec::new();
    for (bi, ii, caps) in drop_after_call {
        splices.push((bi, ii, 1, Splice::After(caps)));
    }
    for (bi, ii, insts) in insert_before_call {
        splices.push((bi, ii, 0, Splice::Before(insts)));
    }
    splices.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2)));
    for (bi, ii, _, splice) in splices {
        match splice {
            Splice::After(caps) => {
                let span = caller.blocks[bi].insts[ii].span;
                for (offset, cap) in caps.into_iter().enumerate() {
                    caller.blocks[bi].insts.insert(
                        ii + 1 + offset,
                        Inst {
                            dst: None,
                            op: Op::Drop { a: cap },
                            span,
                        },
                    );
                }
            }
            Splice::Before(insts) => {
                for (offset, inst) in insts.into_iter().enumerate() {
                    caller.blocks[bi].insts.insert(ii + offset, inst);
                }
            }
        }
    }

    // Clean up deleted `Unbox`, dead `Box` + its `Drop`, and dead `MakeClosure`/`FuncRef` + its `Drop`.
    for blk in &mut caller.blocks {
        let mut new_insts = Vec::with_capacity(blk.insts.len());
        for inst in std::mem::take(&mut blk.insts) {
            if let Some(d) = inst.dst
                && (deleted_unboxes.contains(&d)
                    || dead_boxes.contains(&d)
                    || dead_closures.contains_key(&d))
            {
                continue;
            }
            if let Op::Drop { a } = &inst.op {
                if dead_boxes.contains(a) {
                    continue;
                }
                if let Some(owned_caps) = dead_closures.get(a) {
                    for &cap in owned_caps {
                        new_insts.push(Inst {
                            dst: None,
                            op: Op::Drop { a: cap },
                            span: inst.span,
                        });
                    }
                    continue;
                }
            }
            new_insts.push(inst);
        }
        blk.insts = new_insts;
    }

    true
}

#[allow(clippy::too_many_arguments)]
fn lift_lambda(
    owner_id: SymbolId,
    index: u32,
    funcs: &mut BTreeMap<SymbolId, Func>,
    next_sym: &mut u32,
    lifted_lambdas: &mut HashMap<(SymbolId, u32), SymbolId>,
    newly_created: &mut Vec<SymbolId>,
    cur_depth: u8,
    spec_depth: &mut HashMap<SymbolId, u8>,
) -> SymbolId {
    if let Some(&existing) = lifted_lambdas.get(&(owner_id, index)) {
        return existing;
    }
    let owner_fn = &funcs[&owner_id];
    let mut lam = owner_fn.lambdas[index as usize].clone();
    let lifted_id = *next_sym;
    *next_sym += 1;
    lam.symbol = lifted_id;
    lam.name = format!("{}__lam{}", owner_fn.name, index).into();
    lifted_lambdas.insert((owner_id, index), lifted_id);
    spec_depth.insert(lifted_id, cur_depth + 1);
    funcs.insert(lifted_id, lam);
    newly_created.push(lifted_id);
    lifted_id
}

/// Use the same scalar and list optimizations as the ahead-of-time
/// compiler. Keep the original calling convention at the outer call.
/// Pass captures after the original arguments, but for those that are constants, which
/// the loop has itself (`captures` has the constant of each that is one). The loop borrows
/// non-scalar captures and drops the callback once if it takes it.
/// If the callback takes or returns an owned value, `lend_elements` lets
/// it read the elements in the list.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn list_callback(
    base: &Func,
    callback: &Func,
    captures: &[Option<crate::tir::Const>],
    id: SymbolId,
    target: SymbolId,
    audit: bool,
) -> Option<Func> {
    let n_caps = captures.len();
    let pos = base.params.len().checked_sub(1)?;
    let arity = callback.params.len().checked_sub(n_caps)?;
    let passed = |kind| kind == Kind::Value || is_unboxable_prim(kind);
    if !passed(callback.ret)
        || !callback.params.iter().all(|&p| passed(callback.kind(p)))
        || !param_is_callable_only(base, pos, arity)
    {
        return None;
    }
    let owned = callback.ret == Kind::Value
        || (callback.params[..arity].iter()).any(|&p| callback.kind(p) == Kind::Value);
    let mut args = vec![ArgSpec::Keep; pos];
    args.push(ArgSpec::Callable { target, n_caps });
    let key = SpecKey {
        base: base.symbol,
        args,
        ret_unbox: None,
    };
    let funcs = BTreeMap::from([(target, callback.clone())]);
    let numbered = (is_unboxable_prim(callback.ret))
        .then(|| unbox_starts(base, callback.ret))
        .flatten();
    let base = numbered.as_ref().unwrap_or(base);
    let mut body = build_specialized(base, &key, id, &funcs)?;
    let param = base.params[pos];
    body.params.insert(pos, param);
    let span = body.blocks[0].insts.first()?.span;
    for (i, c) in captures.iter().enumerate().rev() {
        if let &Some(c) = c {
            let dst = Some(body.params.remove(pos + 1 + i));
            let op = Op::Const(c);
            body.blocks[0].insts.insert(0, Inst { dst, op, span });
        }
    }
    body.borrows = base.borrows;
    for (i, &param) in body.params.iter().enumerate().skip(pos + 1) {
        if body.kind(param) == Kind::Value {
            body.borrows = body.borrows.with(i);
        }
    }
    if owned {
        lend_elements(&mut body);
    } else if !base.borrows.has(pos) {
        body.blocks[0].insts.insert(
            0,
            Inst {
                dst: None,
                op: Op::Drop { a: param },
                span,
            },
        );
    }

    // Native register assignment needs a definition for every value.
    super::own::compact(&mut body);
    super::verify(&body, audit).ok()?;
    Some(body)
}

/// Decides again which reads of `f` borrow and where it copies and drops. The generic
/// loop took each element from its list with a reference, because `CallValue` takes its
/// arguments. A direct call says which arguments the callback only reads.
///
/// `list_filter` and `list_find` test an element and then keep it on one path. The path
/// that keeps it reads it from the list again, so the test needs no reference. The list
/// is a parameter that `f` borrows, so it holds the same element at the second read.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
fn lend_elements(f: &mut Func) {
    use super::Use;

    let lent: Vec<Val> = f.borrowed_params().collect();
    let mut copies: HashMap<Val, Val> = HashMap::new();
    for b in &mut f.blocks {
        b.insts.retain(|inst| match (inst.dst, &inst.op) {
            // A copy of a borrowed parameter is the only reference the frame owns.
            (Some(d), Op::Dup { a }) if !lent.contains(a) => {
                copies.insert(d, *a);
                false
            }
            (_, Op::Drop { .. }) => false,
            _ => true,
        });
    }
    let source = |mut v: Val| {
        while let Some(&a) = copies.get(&v) {
            v = a;
        }
        v
    };
    for b in &mut f.blocks {
        for inst in &mut b.insts {
            inst.op.each_operand_mut(|v| *v = source(*v));
        }
        b.end.each_operand_mut(|v| *v = source(*v));
    }

    let mut elements: HashMap<Val, (Val, Val, Span)> = HashMap::new();
    let mut read = HashSet::new();
    for inst in f.blocks.iter().flat_map(|b| &b.insts) {
        if let (Some(d), Op::Index { list, index }) = (inst.dst, &inst.op)
            && lent.contains(list)
        {
            elements.insert(d, (*list, *index, inst.span));
        }
        inst.op.each_operand(|v, how| {
            if how == Use::Borrow {
                read.insert(v);
            }
        });
    }
    elements.retain(|v, _| read.contains(v));
    for b in &mut f.blocks {
        let mut insts = Vec::with_capacity(b.insts.len());
        for mut inst in std::mem::take(&mut b.insts) {
            let mut taken = Vec::new();
            inst.op.each_operand(|v, how| {
                if how == Use::Take && elements.contains_key(&v) {
                    taken.push(v);
                }
            });
            // An instruction that uses one element twice keeps the copy `own` makes.
            if let &[v] = &taken[..] {
                let (list, index, span) = elements[&v];
                let mut uses = 0;
                inst.op.each_operand(|u, _| uses += usize::from(u == v));
                if uses == 1 {
                    let again = Val(f.kinds.len() as u32);
                    f.kinds.push(Kind::Value);
                    insts.push(Inst {
                        dst: Some(again),
                        op: Op::Index { list, index },
                        span,
                    });
                    inst.op.each_operand_mut(|u| {
                        if *u == v {
                            *u = again;
                        }
                    });
                }
            }
            insts.push(inst);
        }
        b.insts = insts;
    }
    super::borrow::mark(f);
    super::insert_ownership(f);
}

/// Constructs a specialized clone of `base` according to `key`.
fn build_specialized(
    base: &Func,
    key: &SpecKey,
    spec_id: SymbolId,
    funcs: &BTreeMap<SymbolId, Func>,
) -> Option<Func> {
    let mut spec = base.clone();
    spec.symbol = spec_id;
    spec.name = format!("{}__spec{}", base.name, spec_id).into();

    // 1. Remap parameters: drop callable params and append capture params (borrowed).
    let mut old_params = std::mem::take(&mut spec.params);
    let old_borrows = spec.borrows;
    spec.borrows = Borrows::NONE;

    let mut callable_info: HashMap<Val, (SymbolId, Vec<Val>)> = HashMap::new();
    let mut unboxed_params: HashMap<Val, Kind> = HashMap::new();

    for (i, p) in old_params.drain(..).enumerate() {
        match key.args[i] {
            ArgSpec::Keep => {
                let new_idx = spec.params.len();
                spec.params.push(p);
                if old_borrows.has(i) && new_idx < 64 {
                    spec.borrows = spec.borrows.with(new_idx);
                }
            }
            ArgSpec::Unbox(k) => {
                spec.params.push(p);
                unboxed_params.insert(p, k);
            }
            ArgSpec::Callable { target, n_caps } => {
                let cal_f = funcs.get(&target)?;
                let n_declared = cal_f.params.len().checked_sub(n_caps)?;
                let mut cap_vals = Vec::with_capacity(n_caps);
                for ci in 0..n_caps {
                    let cap_k = cal_f.kind(cal_f.params[n_declared + ci]);
                    let v = Val(spec.kinds.len() as u32);
                    spec.kinds.push(cap_k);
                    let new_idx = spec.params.len();
                    spec.params.push(v);
                    if cap_k == Kind::Value && new_idx < 64 {
                        spec.borrows = spec.borrows.with(new_idx);
                    }
                    cap_vals.push(v);
                }
                callable_info.insert(p, (target, cap_vals));
            }
        }
    }

    // 2. Devirtualize all `Op::CallValue` calls to specialized callable parameters.
    if !callable_info.is_empty() {
        let mut alias_to_root: HashMap<Val, Val> = HashMap::new();
        for &root in callable_info.keys() {
            alias_to_root.insert(root, root);
        }
        for blk in &spec.blocks {
            for inst in &blk.insts {
                if let (Some(d), Op::Dup { a }) = (inst.dst, &inst.op)
                    && let Some(&root) = alias_to_root.get(a)
                {
                    alias_to_root.insert(d, root);
                }
            }
        }

        let mut added_callees: Vec<(SymbolId, Box<str>)> = Vec::new();
        for blk in &mut spec.blocks {
            let mut out_insts = Vec::with_capacity(blk.insts.len());
            for inst in std::mem::take(&mut blk.insts) {
                match &inst.op {
                    Op::Dup { a } | Op::Drop { a } if alias_to_root.contains_key(a) => {
                        continue;
                    }
                    Op::CallValue { f, args, .. } if alias_to_root.contains_key(f) => {
                        let root = alias_to_root[f];
                        let (cal_id, cap_vals) = &callable_info[&root];
                        let cal_f = &funcs[cal_id];
                        let n_declared = cal_f.params.len() - cap_vals.len();
                        let mut direct_args = Vec::with_capacity(cal_f.params.len());

                        for (j, &av) in args.iter().enumerate() {
                            let want_k = cal_f.kind(cal_f.params[j]);
                            let have_k = spec.kinds[av.0 as usize];
                            if have_k == Kind::Value && want_k != Kind::Value {
                                let uv = Val(spec.kinds.len() as u32);
                                spec.kinds.push(want_k);
                                out_insts.push(Inst {
                                    dst: Some(uv),
                                    op: Op::Unbox {
                                        a: av,
                                        kind: want_k,
                                    },
                                    span: inst.span,
                                });
                                direct_args.push(uv);
                            } else if have_k != Kind::Value && want_k == Kind::Value {
                                let bv = Val(spec.kinds.len() as u32);
                                spec.kinds.push(Kind::Value);
                                out_insts.push(Inst {
                                    dst: Some(bv),
                                    op: Op::Box { a: av },
                                    span: inst.span,
                                });
                                direct_args.push(bv);
                            } else {
                                direct_args.push(av);
                            }
                        }
                        for (ci, &cv) in cap_vals.iter().enumerate() {
                            let param_pos = n_declared + ci;
                            if spec.kinds[cv.0 as usize] == Kind::Value
                                && !cal_f.borrows.has(param_pos)
                            {
                                let dv = Val(spec.kinds.len() as u32);
                                spec.kinds.push(Kind::Value);
                                out_insts.push(Inst {
                                    dst: Some(dv),
                                    op: Op::Dup { a: cv },
                                    span: inst.span,
                                });
                                direct_args.push(dv);
                            } else {
                                direct_args.push(cv);
                            }
                        }

                        // `CallValue` takes its arguments. The direct call leaves the
                        // ones that its callee borrows, so they are dropped after it.
                        let left: Vec<Val> = direct_args[..n_declared]
                            .iter()
                            .enumerate()
                            .filter(|&(j, &v)| {
                                cal_f.borrows.has(j) && spec.kinds[v.0 as usize] == Kind::Value
                            })
                            .map(|(_, &v)| v)
                            .collect();

                        if cal_f.ret != Kind::Value {
                            let raw_res = Val(spec.kinds.len() as u32);
                            spec.kinds.push(cal_f.ret);
                            out_insts.push(Inst {
                                dst: Some(raw_res),
                                op: Op::Call {
                                    func: *cal_id,
                                    args: direct_args,
                                    borrows: cal_f.borrows,
                                    proved: false,
                                },
                                span: inst.span,
                            });
                            if let Some(orig_dst) = inst.dst {
                                out_insts.push(Inst {
                                    dst: Some(orig_dst),
                                    op: Op::Box { a: raw_res },
                                    span: inst.span,
                                });
                            }
                        } else {
                            out_insts.push(Inst {
                                dst: inst.dst,
                                op: Op::Call {
                                    func: *cal_id,
                                    args: direct_args,
                                    borrows: cal_f.borrows,
                                    proved: false,
                                },
                                span: inst.span,
                            });
                        }
                        out_insts.extend(left.into_iter().map(|a| Inst {
                            dst: None,
                            op: Op::Drop { a },
                            span: inst.span,
                        }));
                        added_callees.push((*cal_id, cal_f.name.clone()));
                    }
                    _ => out_insts.push(inst),
                }
            }
            blk.insts = out_insts;
        }
        for (cid, cname) in added_callees {
            add_callee(&mut spec.callees, cid, &cname);
        }
    }

    // 3. Apply parameter unboxing (only if every parameter in `unboxed_params` can be
    //    safely unboxed without violating `Kind::Value` consumers).
    if !unboxed_params.is_empty() && !try_unbox_params_and_loops(&mut spec, &unboxed_params) {
        // If unboxed params couldn't be promoted cleanly and there were no devirtualized
        // callables, skip this specialization; otherwise keep the devirtualized version
        // with original boxed params.
        if callable_info.is_empty() {
            return None;
        }
    } else if unboxed_params.is_empty() {
        // Still try loop/return unboxing when a devirtualized callable produces primitives!
        try_unbox_params_and_loops(&mut spec, &unboxed_params);
    }

    // 4. Fixed-point local cleanup:
    //    - `Unbox(Box(raw))` -> `raw`
    //    - `Index`/`Borrow(Element)` + `Unbox(k)` -> flat `Op::ListGet`
    //    - `ListPush(list, Box(raw))` -> flat numeric `Op::ListPush`
    //    - Dead `Box` elimination
    for _ in 0..4 {
        let mut prog = false;
        prog |= cancel_box_unbox(&mut spec);
        prog |= fuse_list_get(&mut spec);
        prog |= fuse_list_push(&mut spec);
        prog |= eliminate_dead_boxes(&mut spec);
        if !prog {
            break;
        }
    }

    // 5. Final check: if `key.ret_unbox == Some(rk)` and all returns produce `Box(rk)`,
    //    unbox the return value of `spec` directly!
    if let Some(rk) = key.ret_unbox {
        try_unbox_return(&mut spec, rk);
        eliminate_dead_boxes(&mut spec);
    }

    // Verify all params still match `key.args` expectations (if an `Unbox` param wasn't
    // promoted, bail out so caller and callee kinds always match 100%).
    let mut pi = 0usize;
    for spec_arg in &key.args {
        match spec_arg {
            ArgSpec::Keep => pi += 1,
            ArgSpec::Unbox(k) => {
                if spec.kind(spec.params[pi]) != *k {
                    return None;
                }
                pi += 1;
            }
            ArgSpec::Callable { .. } => {}
        }
    }

    Some(spec)
}

/// `base` with each parameter that a loop starts from, and that the result of a call of the
/// callback replaces in the next pass, unboxed once in the first block: the start of
/// `list_fold`. `try_unbox_params_and_loops` then finds only numbers of `kind` in the
/// parameter of the loop. The start has the type of the callback's results, so it is a
/// number of `kind` on every call. `None` when there is no such parameter.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
fn unbox_starts(base: &Func, kind: Kind) -> Option<Func> {
    let called: HashSet<Val> = (base.blocks.iter().flat_map(|b| &b.insts))
        .filter(|i| matches!(i.op, Op::CallValue { .. }))
        .filter_map(|i| i.dst)
        .collect();
    let targets: Vec<&Target> = base
        .blocks
        .iter()
        .flat_map(|b| b.end.each_target())
        .collect();
    let starts: Vec<Val> = (base.params.iter().enumerate())
        .filter(|&(i, &p)| base.kind(p) == Kind::Value && !base.borrows.has(i))
        .map(|(_, &p)| p)
        .filter(|p| {
            (targets.iter())
                .flat_map(|t| t.args.iter().enumerate().map(move |(j, v)| (t.block, j, v)))
                .filter(|&(_, _, v)| v == p)
                .any(|(block, j, _)| {
                    (targets.iter()).any(|t| t.block == block && called.contains(&t.args[j]))
                })
        })
        .collect();
    let span = base.blocks[0].insts.first()?.span;
    let mut out: Option<Func> = None;
    for start in starts {
        let f = out.get_or_insert_with(|| base.clone());
        let number = Val(f.kinds.len() as u32);
        let boxed = Val(number.0 + 1);
        f.kinds.extend([kind, Kind::Value]);
        replace_val_everywhere(f, start, boxed);
        let define = |dst, op| Inst {
            dst: Some(dst),
            op,
            span,
        };
        f.blocks[0].insts.splice(
            0..0,
            [
                define(number, Op::Unbox { a: start, kind }),
                define(boxed, Op::Box { a: number }),
            ],
        );
    }
    out
}

/// Promotes `unboxed_params` and any loop-carried `Block::params` fed solely by those
/// params or `Op::Box { a: raw }` of the same primitive kind `k` to unboxed kind `k`.
fn try_unbox_params_and_loops(f: &mut Func, unboxed_params: &HashMap<Val, Kind>) -> bool {
    // Map `v -> (raw, kind)` for every `v = Op::Box { a: raw }` with primitive kind.
    let mut box_of: HashMap<Val, (Val, Kind)> = HashMap::new();
    for blk in &f.blocks {
        for inst in &blk.insts {
            if let (Some(d), Op::Box { a }) = (inst.dst, &inst.op) {
                let k = f.kind(*a);
                if is_unboxable_prim(k) {
                    box_of.insert(d, (*a, k));
                }
            }
        }
    }

    // Collect incoming edge arguments for each block parameter.
    let mut incoming: HashMap<Val, Vec<Val>> = HashMap::new();
    for blk in &f.blocks {
        let mut push_target = |t: &Target| {
            let dst_blk = &f.blocks[t.block.0 as usize];
            for (&bp, &arg) in dst_blk.params.iter().zip(&t.args) {
                incoming.entry(bp).or_default().push(arg);
            }
        };
        match &blk.end {
            End::Entry { checked, proved } => {
                push_target(checked);
                push_target(proved);
            }
            End::Jump(t) => push_target(t),
            End::Branch { then, els, .. } => {
                push_target(then);
                push_target(els);
            }
            End::Return(_) | End::Stop { .. } => {}
        }
    }

    let mut promoted: HashMap<Val, Kind> = unboxed_params.clone();

    // Expand `promoted` to `Dup` aliases and `Block::params` whose incoming args are all
    // either promoted to `k`, `Box(raw: k)`, or self-referential.
    loop {
        let before = promoted.len();
        for blk in &f.blocks {
            for inst in &blk.insts {
                if let (Some(d), Op::Dup { a }) = (inst.dst, &inst.op)
                    && let Some(&k) = promoted.get(a)
                {
                    promoted.insert(d, k);
                }
            }
            for &bp in &blk.params {
                if promoted.contains_key(&bp) || f.kind(bp) != Kind::Value {
                    continue;
                }
                let Some(args) = incoming.get(&bp) else {
                    continue;
                };
                if args.is_empty() {
                    continue;
                }
                let mut kind: Option<Kind> = None;
                let mut ok = true;
                for &a in args {
                    if a == bp {
                        continue;
                    }
                    let ak = promoted
                        .get(&a)
                        .copied()
                        .or_else(|| box_of.get(&a).map(|&(_, k)| k));
                    match (kind, ak) {
                        (_, None) => {
                            ok = false;
                            break;
                        }
                        (None, Some(k)) => kind = Some(k),
                        (Some(k1), Some(k2)) if k1 == k2 => {}
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok && let Some(k) = kind {
                    promoted.insert(bp, k);
                }
            }
        }
        if promoted.len() == before {
            break;
        }
    }

    if promoted.is_empty() {
        return true;
    }

    // Verify every use of every value in `promoted` is compatible with unboxing!
    // Allowed uses: `Dup`, `Drop`, `Unbox(_, k)`, jump arg to another `promoted` block param
    // of the same kind, list insertion, or a return that we can box below.
    for blk in &f.blocks {
        for inst in &blk.insts {
            let mut ok = true;
            match &inst.op {
                Op::Dup { a } | Op::Drop { a } if promoted.contains_key(a) => {}
                Op::Unbox { a, kind } if promoted.get(a) == Some(kind) => {}
                Op::ListPush { list, value } => {
                    if promoted.contains_key(list) {
                        ok = false;
                    }
                    let _ = value; // `ListPush` supports unboxed primitive `value` natively!
                }
                _ => {
                    inst.op.each_operand(|v, _| {
                        if promoted.contains_key(&v) {
                            ok = false;
                        }
                    });
                }
            }
            if !ok {
                return false;
            }
        }
        let check_target = |t: &Target| -> bool {
            let dst_blk = &f.blocks[t.block.0 as usize];
            for (&bp, &arg) in dst_blk.params.iter().zip(&t.args) {
                if let Some(&ak) = promoted.get(&arg)
                    && promoted.get(&bp) != Some(&ak)
                {
                    return false;
                }
            }
            true
        };
        match &blk.end {
            End::Entry { checked, proved } => {
                if !check_target(checked) || !check_target(proved) {
                    return false;
                }
            }
            End::Jump(t) => {
                if !check_target(t) {
                    return false;
                }
            }
            End::Branch { cond, then, els } => {
                if promoted.contains_key(cond) || !check_target(then) || !check_target(els) {
                    return false;
                }
            }
            End::Return(_) | End::Stop { .. } => {}
        }
    }

    // All checks passed! Commit the promotions!
    for (&v, &k) in &promoted {
        f.kinds[v.0 as usize] = k;
    }

    // Rewrite jump arguments that passed `Box(raw)` to a promoted block param -> pass `raw`!
    let mut jump_updates: Vec<(usize, Val, Val)> = Vec::new();
    for bi in 0..f.blocks.len() {
        let mut collect_t = |t: &Target| {
            let dst_blk = &f.blocks[t.block.0 as usize];
            for (&bp, &arg) in dst_blk.params.iter().zip(&t.args) {
                if let Some(&pk) = promoted.get(&bp)
                    && let Some(&(raw, bk)) = box_of.get(&arg)
                    && bk == pk
                {
                    jump_updates.push((bi, arg, raw));
                }
            }
        };
        match &f.blocks[bi].end {
            End::Entry { checked, proved } => {
                collect_t(checked);
                collect_t(proved);
            }
            End::Jump(t) => collect_t(t),
            End::Branch { then, els, .. } => {
                collect_t(then);
                collect_t(els);
            }
            End::Return(_) | End::Stop { .. } => {}
        }
    }
    for (bi, old_arg, new_arg) in jump_updates {
        replace_val_in_end(&mut f.blocks[bi].end, old_arg, new_arg);
    }

    // Eliminate `Dup`, `Drop`, and `Unbox` on promoted values.
    let mut replacements: Vec<(Val, Val)> = Vec::new();
    for blk in &mut f.blocks {
        let mut kept = Vec::with_capacity(blk.insts.len());
        for inst in std::mem::take(&mut blk.insts) {
            match (&inst.op, inst.dst) {
                (Op::Drop { a }, _) if promoted.contains_key(a) => continue,
                (Op::Dup { a }, Some(d)) if promoted.contains_key(a) => {
                    replacements.push((d, *a));
                    continue;
                }
                (Op::Unbox { a, .. }, Some(d)) if promoted.contains_key(a) => {
                    replacements.push((d, *a));
                    continue;
                }
                _ => kept.push(inst),
            }
        }
        blk.insts = kept;
    }
    replace_all(f, &replacements);

    // Keep the declared return kind until try_unbox_return can change every
    // return together. A generic default can be raw while a case payload
    // on another path still needs the boxed calling convention.
    if f.ret == Kind::Value {
        for blk in &mut f.blocks {
            if let End::Return(v) = blk.end
                && promoted.contains_key(&v)
            {
                let bv = Val(f.kinds.len() as u32);
                f.kinds.push(Kind::Value);
                let span = blk.insts.last().map_or(Span::default(), |i| i.span);
                blk.insts.push(Inst {
                    dst: Some(bv),
                    op: Op::Box { a: v },
                    span,
                });
                blk.end = End::Return(bv);
            }
        }
    }

    true
}

/// Cancels `%u = Unbox(%b, k)` where `%b = Box(%raw)` and `kind(%raw) == k`.
fn cancel_box_unbox(f: &mut Func) -> bool {
    let mut box_of: HashMap<Val, (Val, Kind)> = HashMap::new();
    for blk in &f.blocks {
        for inst in &blk.insts {
            if let (Some(d), Op::Box { a }) = (inst.dst, &inst.op) {
                box_of.insert(d, (*a, f.kind(*a)));
            }
        }
    }
    let mut replacements: Vec<(Val, Val)> = Vec::new();
    let mut deleted: HashSet<Val> = HashSet::new();
    for blk in &f.blocks {
        for inst in &blk.insts {
            if let (Some(d), Op::Unbox { a, kind }) = (inst.dst, &inst.op)
                && let Some(&(raw, rk)) = box_of.get(a)
                && rk == *kind
            {
                replacements.push((d, raw));
                deleted.insert(d);
            }
        }
    }
    if replacements.is_empty() {
        return false;
    }
    for blk in &mut f.blocks {
        blk.insts
            .retain(|i| !i.dst.is_some_and(|d| deleted.contains(&d)));
    }
    replace_all(f, &replacements);
    true
}

/// Fuses `Index(list, idx)` or `Borrow(list, Element(idx))` whose uses are all
/// `Unbox(k)` / `Drop` / `Dup` (to `Unbox(k)` or `ListPush`) into flat `Op::ListGet`.
fn fuse_list_get(f: &mut Func) -> bool {
    let mut candidates: Vec<(usize, usize, Val, Val, Val)> = Vec::new();
    for (bi, blk) in f.blocks.iter().enumerate() {
        for (ii, inst) in blk.insts.iter().enumerate() {
            let Some(d) = inst.dst else { continue };
            if f.kind(d) != Kind::Value {
                continue;
            }
            match &inst.op {
                Op::Index { list, index } => candidates.push((bi, ii, d, *list, *index)),
                Op::Borrow {
                    holder,
                    part: Part::Element(index),
                } => candidates.push((bi, ii, d, *holder, *index)),
                _ => {}
            }
        }
    }
    if candidates.is_empty() {
        return false;
    }

    let mut any = false;
    for (bi, ii, root, list, index) in candidates {
        // Collect `Dup` aliases of `root`.
        let mut aliases: HashSet<Val> = HashSet::new();
        aliases.insert(root);
        loop {
            let before = aliases.len();
            for blk in &f.blocks {
                for inst in &blk.insts {
                    if let (Some(d), Op::Dup { a }) = (inst.dst, &inst.op)
                        && aliases.contains(a)
                    {
                        aliases.insert(d);
                    }
                }
            }
            if aliases.len() == before {
                break;
            }
        }

        // Check every use of every alias: must be `Dup`, `Drop`, `Unbox(_, k)` (all same `k`),
        // or `ListPush { value: alias }` (which accepts any primitive `k`!).
        let mut target_kind: Option<Kind> = None;
        let mut ok = true;
        for blk in &f.blocks {
            for inst in &blk.insts {
                match &inst.op {
                    Op::Dup { a } | Op::Drop { a } if aliases.contains(a) => {}
                    Op::Unbox { a, kind } if aliases.contains(a) => {
                        if !is_unboxable_prim(*kind) {
                            ok = false;
                            break;
                        }
                        match target_kind {
                            None => target_kind = Some(*kind),
                            Some(k) if k == *kind => {}
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    Op::ListPush { list: l, value: v }
                        if aliases.contains(v) && !aliases.contains(l) => {}
                    _ => {
                        inst.op.each_operand(|v, _| {
                            if aliases.contains(&v) {
                                ok = false;
                            }
                        });
                        if !ok {
                            break;
                        }
                    }
                }
            }
            if !ok {
                break;
            }
            for_each_end_val(&blk.end, |v| {
                if aliases.contains(&v) {
                    ok = false;
                }
            });
            if !ok {
                break;
            }
        }

        let Some(k) = target_kind.filter(|_| ok) else {
            continue;
        };

        // Rewrite `root` into `Op::ListGet { list, index }` with primitive kind `k`!
        f.kinds[root.0 as usize] = k;
        f.blocks[bi].insts[ii].op = Op::ListGet { list, index };

        let mut replacements: Vec<(Val, Val)> = Vec::new();
        for blk in &mut f.blocks {
            let mut kept = Vec::with_capacity(blk.insts.len());
            for inst in std::mem::take(&mut blk.insts) {
                match (&inst.op, inst.dst) {
                    (Op::Drop { a }, _) if aliases.contains(a) => continue,
                    (Op::Dup { a }, Some(d)) if aliases.contains(a) => {
                        replacements.push((d, root));
                        continue;
                    }
                    (Op::Unbox { a, .. }, Some(d)) if aliases.contains(a) => {
                        replacements.push((d, root));
                        continue;
                    }
                    _ => kept.push(inst),
                }
            }
            blk.insts = kept;
        }
        replace_all(f, &replacements);
        any = true;
    }
    any
}

/// Fuses `Op::ListPush { list, value: %b }` where `%b = Op::Box { a: %raw }` into
/// flat numeric `Op::ListPush { list, value: %raw }`.
fn fuse_list_push(f: &mut Func) -> bool {
    let mut box_of: HashMap<Val, Val> = HashMap::new();
    for blk in &f.blocks {
        for inst in &blk.insts {
            if let (Some(d), Op::Box { a }) = (inst.dst, &inst.op)
                && is_unboxable_prim(f.kind(*a))
            {
                box_of.insert(d, *a);
            }
        }
    }
    let mut any = false;
    for blk in &mut f.blocks {
        for inst in &mut blk.insts {
            if let Op::ListPush { value, .. } = &mut inst.op
                && let Some(&raw) = box_of.get(value)
            {
                *value = raw;
                any = true;
            }
        }
    }
    any
}

fn eliminate_dead_boxes(f: &mut Func) -> bool {
    let non_drop = count_non_drop_uses(f);
    let mut dead: HashSet<Val> = HashSet::new();
    for blk in &f.blocks {
        for inst in &blk.insts {
            if let (Some(d), Op::Box { .. }) = (inst.dst, &inst.op)
                && non_drop[d.0 as usize] == 0
            {
                dead.insert(d);
            }
        }
    }
    if dead.is_empty() {
        return false;
    }
    for blk in &mut f.blocks {
        blk.insts.retain(|inst| {
            if inst.dst.is_some_and(|d| dead.contains(&d)) {
                return false;
            }
            if let Op::Drop { a } = &inst.op
                && dead.contains(a)
            {
                return false;
            }
            true
        });
    }
    true
}

fn try_unbox_return(f: &mut Func, rk: Kind) {
    if f.ret == rk {
        return;
    }
    let mut box_of: HashMap<Val, (Val, Kind)> = HashMap::new();
    for blk in &f.blocks {
        for inst in &blk.insts {
            if let (Some(d), Op::Box { a }) = (inst.dst, &inst.op) {
                box_of.insert(d, (*a, f.kind(*a)));
            }
        }
    }
    let all_ok = f.blocks.iter().all(|b| match b.end {
        End::Return(v) => f.kind(v) == rk || box_of.get(&v).is_some_and(|&(_, bk)| bk == rk),
        _ => true,
    });
    if !all_ok {
        return;
    }
    for blk in &mut f.blocks {
        if let End::Return(v) = &mut blk.end
            && let Some(&(raw, bk)) = box_of.get(v)
            && bk == rk
        {
            *v = raw;
        }
    }
    f.ret = rk;
}

fn find_reachable(funcs: &BTreeMap<SymbolId, Func>, roots: &[SymbolId]) -> BTreeSet<SymbolId> {
    let mut seen: BTreeSet<SymbolId> = BTreeSet::new();
    let mut queue: VecDeque<SymbolId> = VecDeque::new();
    for &r in roots {
        if seen.insert(r) {
            queue.push_back(r);
        }
    }
    let scan_fn = |f: &Func, seen: &mut BTreeSet<SymbolId>, queue: &mut VecDeque<SymbolId>| {
        for blk in &f.blocks {
            for inst in &blk.insts {
                match &inst.op {
                    Op::Call { func, .. } | Op::Spawn { func, .. } | Op::FuncRef(func)
                        if funcs.contains_key(func) && seen.insert(*func) =>
                    {
                        queue.push_back(*func);
                    }
                    _ => {}
                }
            }
        }
    };
    while let Some(id) = queue.pop_front() {
        let Some(f) = funcs.get(&id) else { continue };
        scan_fn(f, &mut seen, &mut queue);
        for lam in &f.lambdas {
            if !lam.blocks.is_empty() {
                scan_fn(lam, &mut seen, &mut queue);
            }
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::IntKind;
    use crate::store::Workspace;

    #[test]
    fn specializes_and_unboxes_list_map_filter_fold_and_user_generic_hof() {
        let src = r#"module app

function apply_twice<T>(x: T, f: fn(T) -> T) -> T {
  return f(f(x))
}

function run_all(xs: List<I64>, k: I64) -> I64 {
  const mapped = list_map<I64, I64>(xs, fn(x: I64) -> I64 { return x * k + 1 })
  const kept = list_filter<I64>(mapped, fn(x: I64) -> Bool { return x % 2 == 1 })
  const total = list_fold<I64, I64>(kept, 0, fn(acc: I64, x: I64) -> I64 { return acc + x })
  return apply_twice<I64>(total, fn(v: I64) -> I64 { return v + k })
}
"#;
        let (ws, _) = Workspace::build(vec![("app.rift".into(), src.into())], 1);
        let root = ws.lookup("app", "run_all").unwrap();
        let spec = specialize(&ws, &[root]).unwrap();

        // Zero `CallValue` instructions should remain anywhere in the specialized call graph!
        for f in spec.funcs.values() {
            for blk in &f.blocks {
                for inst in &blk.insts {
                    assert!(
                        !matches!(inst.op, Op::CallValue { .. }),
                        "unexpected unspecialized CallValue in `{}`",
                        f.name
                    );
                }
            }
        }

        // Specialized `list_fold` and `apply_twice` should return unboxed `I64` directly.
        let fold_fn = spec
            .funcs
            .values()
            .find(|f| f.name.contains("list_fold__spec"))
            .expect("specialized list_fold");
        assert_eq!(fold_fn.ret, Kind::Int(IntKind::I64));
        assert!(
            fold_fn
                .blocks
                .iter()
                .any(|b| b.insts.iter().any(|i| matches!(i.op, Op::ListGet { .. }))),
            "expected flat ListGet in specialized list_fold"
        );

        let map_fn = spec
            .funcs
            .values()
            .find(|f| f.name.contains("list_map__spec"))
            .expect("specialized list_map");
        assert!(
            map_fn
                .blocks
                .iter()
                .any(|b| b.insts.iter().any(|i| matches!(
                    i.op,
                    Op::ListPush { value, .. } if map_fn.kind(value) == Kind::Int(IntKind::I64)
                ))),
            "expected flat unboxed ListPush in specialized list_map"
        );

        let twice_fn = spec
            .funcs
            .values()
            .find(|f| f.name.contains("apply_twice__spec"))
            .expect("specialized apply_twice");
        assert_eq!(twice_fn.ret, Kind::Int(IntKind::I64));
    }

    #[test]
    fn a_direct_call_drops_the_arguments_that_its_callee_only_reads() {
        let src = r#"module app

function rows(n: I64) -> List<List<I64>> {
  var out: List<List<I64>> = []
  for i in list_range(0, n) { out = list_push(out, [i, i]) }
  return out
}

function is_long(row: List<I64>) -> Bool { return list_length(row) > 1 }

function once(row: List<I64>, f: fn(List<I64>) -> I64) -> I64 { return f(row) }

function run_all(n: I64) -> I64 {
  const limit = [1, 2]
  const kept = list_filter<List<I64>>(rows(n), fn(row: List<I64>) -> Bool { return list_length(row) >= list_length(limit) })
  const named = list_filter<List<I64>>(kept, is_long)
  const sizes = list_map<List<I64>, I64>(named, fn(row: List<I64>) -> I64 { return list_length(row) })
  const found = list_any<List<I64>>(rows(n), fn(row: List<I64>) -> Bool { return list_length(row) > 9 })
  const one = once([n, n], fn(row: List<I64>) -> I64 { return list_length(row) })
  return list_length(sizes) + one + (if found { 1 } else { 0 })
}
"#;
        let (ws, _) = Workspace::build(vec![("app.rift".into(), src.into())], 1);
        assert!(ws.diagnostics().is_empty());
        let root = ws.lookup("app", "run_all").unwrap();
        let spec = specialize(&ws, &[root]).unwrap();
        let mut specialized = 0;
        for f in spec.funcs.values() {
            specialized += usize::from(f.name.contains("__spec"));
            for body in std::iter::once(f)
                .chain(&f.lambdas)
                .filter(|b| b.has_code())
            {
                if let Err(why) = crate::tir::verify(body, false) {
                    panic!("{why}\n{body}");
                }
            }
        }
        assert_eq!(specialized, 5);
    }
}
