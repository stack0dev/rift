//! Puts the body of a small function in place of a call of it, in the private copies of
//! machine code (`native::store::private`). The typed form that the typed interpreter
//! runs is not changed.
//!
//! A body stands between `Op::Enter` and `Op::Leave`, as the body of a function value of
//! `list_update` does (`Lowerer::inline`), so the nesting limit is checked where the call
//! checked it. It keeps every `Step`, and `Func::inlined` names its function
//! (`Inlined::func`), so a stop reports the frames the call would have. A body of one
//! block goes into the block of the call, which stays one block.
//!
//! The body of a function value that the caller calls by its index (`Op::CallLambda`, which
//! `direct` makes of the calls of a value with a name) goes in place by the same rules. Its
//! `Inlined` has no function, as that of a body of `list_update`: its frames have the
//! definition's name. A function value that nothing names afterwards has no code.
//!
//! The ownership rule holds without new copies. A parameter the function takes is the
//! argument the call gave up. A parameter it borrows is a value the caller holds until
//! after the call. `verify` checks the result.

use super::{Block, BlockId, Checks, End, Func, Inlined, Inst, Op, Target, Val};
use crate::check::SymbolId;

/// The most instructions of a body put in place of a call, without its constants and
/// steps, which cost little or nothing where they stand.
const MOST_INSTS: usize = 24;

/// The most blocks of such a body.
const MOST_BLOCKS: usize = 12;

/// The most instructions, constants and steps too, that bodies add to one function.
const MOST_ADDED: usize = 400;

/// How deep bodies nest: a call inside more of them than this stays a call.
const MOST_NESTED: usize = 3;

/// `f` and its function values with the bodies of the small functions they call, or
/// `None` when they call none. `form` gives the typed form of a function that may be
/// written in place of a call.
pub(crate) fn lower<'a>(
    f: &Func,
    form: impl Fn(SymbolId) -> Option<&'a Func>,
    audited: bool,
) -> Option<Func> {
    lower_checked(f, form, Checks::each(audited))
}

/// `lower`, where `checks` says who verifies the form.
pub(crate) fn lower_checked<'a>(
    f: &Func,
    form: impl Fn(SymbolId) -> Option<&'a Func>,
    checks: Checks,
) -> Option<Func> {
    let mut out = lower_one(f, &f.lambdas, &form);
    for (i, lambda) in f.lambdas.iter().enumerate() {
        if let Some(lambda) = lower_one(lambda, &f.lambdas, &form) {
            out.get_or_insert_with(|| f.clone()).lambdas[i] = lambda;
        }
    }
    let mut out = out?;
    drop_unnamed(&mut out);
    for g in std::iter::once(&out).chain(&out.lambdas) {
        if g.has_code() && !checks.accept(g) {
            return None;
        }
    }
    Some(out)
}

/// Takes the code from each function value of `f` that no instruction makes or calls.
fn drop_unnamed(f: &mut Func) {
    let mut named = vec![false; f.lambdas.len()];
    for inst in (std::iter::once(&*f).chain(&f.lambdas))
        .flat_map(|g| &g.blocks)
        .flat_map(|b| &b.insts)
    {
        if let Op::MakeClosure { index, .. } | Op::CallLambda { index, .. } = inst.op {
            named[index as usize] = true;
        }
    }
    for (lambda, _) in f.lambdas.iter_mut().zip(named).filter(|(_, named)| !named) {
        lambda.blocks.clear();
    }
}

/// `lambdas` are the function values of the definition that `f` is, or is one of.
fn lower_one<'a>(
    f: &Func,
    lambdas: &[Func],
    form: &impl Fn(SymbolId) -> Option<&'a Func>,
) -> Option<Func> {
    let mut out: Option<Func> = None;
    let mut left = MOST_ADDED;
    let (mut block, mut from) = (0, 0);
    // What is put in place is read in its turn, for the calls in it.
    while block < out.as_ref().unwrap_or(f).blocks.len() {
        let g = out.as_ref().unwrap_or(f);
        let mut inside = g.blocks[block].inlined;
        let found = (g.blocks[block].insts.iter().enumerate()).find_map(|(at, inst)| {
            let context = inside;
            inside = g.context_after(inside, &inst.op);
            if at < from {
                return None;
            }
            let body = match inst.op {
                Op::Call { func, proved, .. } if !stays_a_call(g, context, Some(func)) => {
                    Body::of(form(func)?, Some(func), proved)?
                }
                Op::CallLambda { index, .. } if !stays_a_call(g, context, None) => {
                    Body::of(&lambdas[index as usize], None, false)?
                }
                _ => return None,
            };
            (body.size <= left).then_some((at, context, body))
        });
        let Some((at, context, body)) = found else {
            (block, from) = (block + 1, 0);
            continue;
        };
        left -= body.size;
        put(
            out.get_or_insert_with(|| f.clone()),
            (block, at),
            context,
            &body,
        );
        from = at + 1;
    }
    // The result of a call, and the values of blocks that the call does not reach, are
    // defined nowhere now.
    if let Some(out) = &mut out {
        super::own::compact(out);
    }
    out
}

/// Whether a call of `func`, or of a function value for `None`, in body `at` stays a call:
/// it stands in `func`'s own body, or in as many bodies as may be nested.
fn stays_a_call(f: &Func, mut at: u32, func: Option<SymbolId>) -> bool {
    let mut nested = 0;
    while at != 0 {
        let body = &f.inlined[at as usize - 1];
        nested += 1;
        if (func.is_some() && body.func == func) || nested > MOST_NESTED {
            return true;
        }
        at = body.outer;
    }
    func == Some(f.symbol)
}

/// The body of a function that may be put in place of a call.
struct Body<'a> {
    func: &'a Func,
    /// The function, or `None` for a function value of the caller.
    symbol: Option<SymbolId>,
    /// The side of an `End::Entry` that the call enters.
    proved: bool,
    /// The blocks the call can reach, in order, the entry first.
    blocks: Vec<usize>,
    /// The number of their instructions.
    size: usize,
}

impl<'a> Body<'a> {
    /// `None` when `func` is not small, has a loop, makes or calls a function value of its
    /// own, or never returns, or when it has a block with instructions that leads only to a
    /// stop, as a `select` makes. The caller gives up what it holds after the call, so in
    /// such a block it would hold a value that nothing reads again, which `verify` refuses.
    fn of(func: &'a Func, symbol: Option<SymbolId>, proved: bool) -> Option<Body<'a>> {
        // A function value's code belongs to the definition it is written in. One lowered
        // in place of its call has no code.
        if func.blocks.len() > 4 * MOST_BLOCKS || func.lambdas.iter().any(Func::has_code) {
            return None;
        }
        let mut body = Body {
            func,
            symbol,
            proved,
            blocks: Vec::new(),
            size: 0,
        };
        let mut reached = vec![false; func.blocks.len()];
        reached[0] = true;
        let mut cost = 0;
        for (i, b) in func.blocks.iter().enumerate() {
            if !reached[i] {
                continue;
            }
            body.blocks.push(i);
            body.size += b.insts.len() + 1;
            if (b.insts.iter())
                .any(|i| matches!(i.op, Op::MakeClosure { .. } | Op::CallLambda { .. }))
            {
                return None;
            }
            cost += (b.insts.iter())
                .filter(|i| !matches!(i.op, Op::Const(_) | Op::Step))
                .count();
            for t in body.end(b).each_target() {
                // A jump back is a loop.
                if t.block.0 as usize <= i {
                    return None;
                }
                reached[t.block.0 as usize] = true;
            }
        }
        if cost > MOST_INSTS || body.blocks.len() > MOST_BLOCKS {
            return None;
        }
        // Every jump goes to a later block, so one pass from the last block finds them.
        let mut returns = vec![false; func.blocks.len()];
        for &i in body.blocks.iter().rev() {
            let end = body.end(&func.blocks[i]);
            returns[i] = matches!(end, End::Return(_))
                || end.each_target().any(|t| returns[t.block.0 as usize]);
            if !returns[i] && !func.blocks[i].insts.is_empty() {
                return None;
            }
        }
        returns[0].then_some(body)
    }

    /// The end of block `b` of the function, for this call.
    fn end(&self, b: &Block) -> End {
        match &b.end {
            End::Entry { checked, proved } => {
                End::Jump(if self.proved { proved } else { checked }.clone())
            }
            end => end.clone(),
        }
    }
}

/// Puts `body` in place of the call at `at` in `f`, a block and an index in it, which is
/// in body `context`.
fn put(f: &mut Func, at: (usize, usize), context: u32, body: &Body) {
    let callee = body.func;
    let (block, at) = at;
    let before = &mut f.blocks[block];
    let mut rest = before.insts.split_off(at);
    let call = rest.remove(0);
    let (Op::Call { args, .. } | Op::CallLambda { args, .. }, Some(result), span) =
        (call.op, call.dst, call.span)
    else {
        unreachable!("`lower_one` found a call, which defines its result");
    };

    // The body's number: the ones inside it follow.
    f.inlined.push(Inlined {
        call: span,
        outer: context,
        func: body.symbol,
    });
    let own = f.inlined.len() as u32;
    f.inlined.extend(callee.inlined.iter().map(|i| Inlined {
        outer: own + i.outer,
        ..*i
    }));
    let edge = |op| Inst {
        dst: None,
        op,
        span,
    };
    before.insts.push(edge(Op::Enter(own)));
    rest.insert(0, edge(Op::Leave(own)));

    let mut blocks = copy_blocks(f, &args, own, body);
    if let [
        Block {
            insts,
            end: End::Return(v),
            ..
        },
    ] = blocks.as_mut_slice()
    {
        let v = *v;
        let before = &mut f.blocks[block].insts;
        before.append(insts);
        before.append(&mut rest);
        rename(f, result, v);
        return;
    }

    // The blocks of the body follow the block, then one with the instructions after the
    // call, so a loop around the call stays a range of blocks.
    let shift = blocks.len() as u32 + 1;
    let (first, after) = (block as u32 + 1, block as u32 + shift);
    for b in &mut f.blocks {
        b.end.each_target_mut(|t| {
            if t.block.0 as usize > block {
                t.block.0 += shift;
            }
        });
    }
    let jump = |to: u32, args| {
        End::Jump(Target {
            block: BlockId(to),
            args,
        })
    };
    let end = std::mem::replace(&mut f.blocks[block].end, jump(first, Vec::new()));
    let returned: Vec<Val> = (blocks.iter())
        .filter_map(|b| match b.end {
            End::Return(v) => Some(v),
            _ => None,
        })
        .collect();
    // One `return` gives the result a value that every later read can name.
    let single = match returned[..] {
        [v] => Some(v),
        _ => None,
    };
    let joined = |v: Val| match single {
        Some(_) => Vec::new(),
        None => vec![v],
    };
    for b in &mut blocks {
        b.end.each_target_mut(|t| t.block.0 += first);
        if let End::Return(v) = b.end {
            b.end = jump(after, joined(v));
        }
    }
    blocks.push(Block {
        params: joined(result),
        insts: rest,
        end,
        inlined: own,
    });
    f.blocks.splice(block + 1..block + 1, blocks);
    if let Some(v) = single {
        rename(f, result, v);
    }
}

/// The blocks of `body` that a call with `args` can reach, with their values, constants,
/// and callees added to `f`, as body `own`. A target is a place in the list returned.
fn copy_blocks(f: &mut Func, args: &[Val], own: u32, body: &Body) -> Vec<Block> {
    let callee = body.func;
    // Each parameter is its argument, and the other values are new.
    let mut vals = vec![None; callee.kinds.len()];
    for (&p, &a) in callee.params.iter().zip(args) {
        vals[p.0 as usize] = Some(a);
    }
    let vals: Vec<Val> = (vals.into_iter().zip(&callee.kinds))
        .map(|(v, &kind)| {
            v.unwrap_or_else(|| {
                f.kinds.push(kind);
                Val(f.kinds.len() as u32 - 1)
            })
        })
        .collect();
    let new = |v: &mut Val| *v = vals[v.0 as usize];
    let constants = f.values.len() as u32;
    f.values.extend(callee.values.iter().cloned());
    for (to, from) in [
        (&mut f.callees, &callee.callees),
        (&mut f.externs, &callee.externs),
    ] {
        for c in from {
            if !to.contains(c) {
                to.push(c.clone());
            }
        }
    }
    let mut place = vec![0; callee.blocks.len()];
    for (k, &b) in body.blocks.iter().enumerate() {
        place[b] = k as u32;
    }
    (body.blocks.iter())
        .map(|&b| {
            let from = &callee.blocks[b];
            let mut b = Block {
                params: from.params.clone(),
                insts: from.insts.clone(),
                end: body.end(from),
                inlined: own + from.inlined,
            };
            b.params.iter_mut().for_each(new);
            for inst in &mut b.insts {
                inst.dst.iter_mut().for_each(new);
                inst.op.each_operand_mut(new);
                match &mut inst.op {
                    Op::ConstValue(k) => *k += constants,
                    Op::Enter(k) | Op::Leave(k) => *k += own,
                    _ => {}
                }
            }
            b.end.each_operand_mut(new);
            b.end
                .each_target_mut(|t| t.block.0 = place[t.block.0 as usize]);
            b
        })
        .collect()
}

/// Makes every read of `from`, which nothing defines now, a read of `to`.
fn rename(f: &mut Func, from: Val, to: Val) {
    let new = |v: &mut Val| {
        if *v == from {
            *v = to;
        }
    };
    for b in &mut f.blocks {
        for inst in &mut b.insts {
            inst.op.each_operand_mut(new);
        }
        b.end.each_operand_mut(new);
    }
    super::own::compact(f);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// The form of `t.f` with small bodies in it, of the module body `src`, and how many
    /// calls it had and has.
    fn inlined(src: &str) -> (Option<Func>, usize, usize) {
        let (mut ws, _) = Workspace::build(vec![("t.rift".into(), format!("module t\n{src}"))], 1);
        // An audited workspace proves no call.
        ws.no_audit_of_proofs();
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        let g = lower(f, |s| ws.typed(s).ok(), false);
        let calls = |f: &Func| {
            (f.blocks.iter().flat_map(|b| &b.insts))
                .filter(|i| matches!(i.op, Op::Call { .. }))
                .count()
        };
        let after = calls(g.as_ref().unwrap_or(f));
        (g, calls(f), after)
    }

    #[test]
    fn a_body_with_a_select_stays_a_call_where_the_caller_holds_a_value() {
        // The blocks after the last arm of a `select` lead only to a stop.
        let (g, before, after) = inlined(
            "type Pool = record { idle: Channel<I64>, closed: Channel<Bool>, id: I64 }
function close(p: Pool) -> I64 {
  const sent = select {
    receive<I64>(p.idle) => false
    send<Bool>(p.closed, true) => true
  }
  if sent { return p.id }
  return 0
}
function id(p: Pool) -> I64 { return p.id }
function f(p: Pool) -> I64 {
  const q = Pool { ..p, id: 1 }
  const n = id(q) + close(q)
  return n
}",
        );
        assert_eq!((before, after), (2, 1));
        crate::tir::verify(&g.unwrap(), false).unwrap();
    }

    #[test]
    fn a_body_of_one_block_goes_into_the_block_of_its_call() {
        let (g, before, after) = inlined(
            "function g(x: I64) -> I64 { return x * 2 }
function h(x: I64) -> I64 { return g(x) + g(x + 1) }
function f(x: I64) -> I64 { return h(x) - h(g(x)) }",
        );
        let g = g.unwrap();
        assert_eq!((before, after), (3, 0));
        assert_eq!(g.blocks.len(), 1);
        let count =
            |edge: fn(&Op) -> bool| g.blocks[0].insts.iter().filter(|i| edge(&i.op)).count();
        // Two bodies of `h` with two of `g` in each, and one of `g`.
        assert_eq!(count(|o| matches!(o, Op::Enter(_))), 7);
        assert_eq!(count(|o| matches!(o, Op::Leave(_))), 7);
        assert_eq!(g.inlined.len(), 7);
    }

    #[test]
    fn a_function_with_a_loop_or_a_long_body_or_that_calls_itself_stays_a_call() {
        let long = "  t = t + x * t\n".repeat(MOST_INSTS);
        for (name, helper, stays) in [
            ("small", "{ return x + 1 }".to_string(), 0),
            ("branch", "{ if x > 1 { return 1 }\n return x }".into(), 0),
            (
                "loop",
                "{ var i = x\n while i > 9 { i = i - 1 }\n return i }".into(),
                1,
            ),
            ("long", format!("{{ var t = 1\n{long} return t }}"), 1),
        ] {
            let (_, before, after) = inlined(&format!(
                "function g(x: I64) -> I64 {helper}\nfunction f(x: I64) -> I64 {{ return g(x) }}"
            ));
            assert_eq!((before, after), (1, stays), "{name}");
        }
        // One pass through `g` and `f` each, and then the call that would repeat them.
        let (g, _, after) = inlined(
            "function g(x: I64) -> I64 { if x < 1 { return 0 }\n return f(x - 1) }
function f(x: I64) -> I64 { return g(x) }",
        );
        assert_eq!((g.unwrap().inlined.len(), after), (1, 1));
    }

    #[test]
    fn a_proved_call_of_a_function_with_a_requires_line_gets_its_body() {
        // The side that checks the line is left out, with the values it defines.
        let (g, before, after) = inlined(
            "function g(x: I64) -> I64
requires x >= 0
{ return x / 2 }
function f(x: I64) -> I64 { return g(8) + x }",
        );
        assert_eq!((before, after), (1, 0));
        assert!(g.is_some());
    }

    #[test]
    fn what_bodies_add_to_one_function_is_bounded() {
        let calls = "  t = t + g(t)\n".repeat(200);
        let (g, before, after) = inlined(&format!(
            "function g(x: I64) -> I64 {{ return x * 2 + 1 }}
function f(x: I64) -> I64 {{ var t = x\n{calls} return t }}"
        ));
        let g = g.unwrap();
        assert_eq!(before, 200);
        assert!(after > 100 && after < 200, "{after}");
        assert_eq!(g.inlined.len(), before - after);
    }

    // `direct` is only for the machines that have machine code.
    #[cfg(all(
        any(target_arch = "aarch64", target_arch = "x86_64"),
        any(target_os = "macos", target_os = "linux")
    ))]
    mod function_values {
        use super::*;

        /// `t.f` of the module body `src` after `direct` and `lower`.
        fn with_function_values(src: &str) -> Func {
            let (ws, _) = Workspace::build(vec![("t.rift".into(), format!("module t\n{src}"))], 1);
            let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
            let direct = crate::tir::direct::lower(f);
            let f = direct.as_ref().unwrap_or(f);
            lower(f, |s| ws.typed(s).ok(), false).unwrap_or_else(|| f.clone())
        }

        #[test]
        fn a_function_value_with_a_name_goes_in_place_of_its_calls_and_has_no_code() {
            let g = with_function_values(
                "function f(xs: List<I64>, k: I64) -> I64 {
  const at = fn(i: I64) -> I64 { return xs[i] * k }
  return at(0) + at(1)
}",
            );
            let ops = || g.blocks.iter().flat_map(|b| &b.insts).map(|i| &i.op);
            assert!(!ops().any(|o| matches!(o, Op::CallLambda { .. } | Op::MakeClosure { .. })));
            assert_eq!(ops().filter(|o| matches!(o, Op::Enter(_))).count(), 2);
            assert!(g.inlined.iter().all(|i| i.func.is_none()));
            assert!(!g.lambdas[0].has_code());
        }

        #[test]
        fn a_function_value_with_a_loop_or_one_that_is_passed_on_keeps_its_code() {
            for body in [
                "  const sum = fn(n: I64) -> I64 {
    var t = 0
    for i in list_range(0, n) { t = t + i }
    return t
  }
  return sum(k) + sum(2)",
                "  const add = fn(x: I64) -> I64 { return x + k }
  return add(1) + list_length<I64>(list_map<I64, I64>(xs, add))",
            ] {
                let g = with_function_values(&format!(
                    "function f(xs: List<I64>, k: I64) -> I64 {{\n{body}\n}}"
                ));
                assert!(g.lambdas[0].has_code(), "{body}");
            }
        }
    }
}
