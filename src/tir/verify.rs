//! Checks that a function in the typed form is well formed. Lowering runs it on every
//! function it builds; a failure is a bug in the compiler, not in the program.

use super::{Builtin, Const, End, Func, Kind, Op, Target, Val};
use crate::check::IntKind;
use crate::compile::Rel;

/// Where a value is defined: its block, and 0 for a parameter or `i + 1` for the
/// instruction at index `i`.
#[derive(Clone, Copy)]
struct Def {
    block: usize,
    at: usize,
}

/// Checks the rules of the form:
///
/// - every value is defined exactly once, by a function parameter (in the entry block),
///   a block parameter, or an instruction, and has a kind;
/// - the entry block has no parameters and no jump goes to it;
/// - every block is reached from the entry;
/// - every use of a value is reached only through its definition: the definition is
///   earlier in the same block, or in a block that every path to the use passes;
/// - each instruction's operands and result have the kinds it needs, and it defines a
///   value exactly when it has a result;
/// - every jump names a block and passes the right number and kinds of arguments;
/// - every `Return` returns the function's kind.
///
/// Every block ends by construction: `Block::end` is not optional.
pub fn verify(func: &Func) -> Result<(), String> {
    if func.blocks.is_empty() {
        return Err("the function has no blocks".into());
    }
    let defs = definitions(func)?;
    if !func.blocks[0].params.is_empty() {
        return Err("the entry block has parameters".into());
    }
    let preds = predecessors(func)?;
    if !preds[0].is_empty() {
        return Err("a jump goes to the entry block".into());
    }
    let idom = dominators(func, &preds)?;
    for (bi, b) in func.blocks.iter().enumerate() {
        let here = |what: String| format!("b{bi}: {what}");
        for (ii, inst) in b.insts.iter().enumerate() {
            let at = |what: String| format!("b{bi}, instruction {ii}: {what}");
            let uses = inst.op.uses();
            if let Some(v) = uses.iter().find(|v| v.0 as usize >= defs.len()) {
                return Err(at(format!("{v} has no kind")));
            }
            check_inst(func, inst.dst, &inst.op).map_err(at)?;
            for v in uses {
                check_reached(&defs, &idom, v, bi, ii + 1).map_err(at)?;
            }
        }
        for v in b.end.uses() {
            check_reached(&defs, &idom, v, bi, b.insts.len() + 1).map_err(here)?;
        }
        match &b.end {
            End::Return(v) if func.kind(*v) != func.ret => {
                return Err(here(format!(
                    "returns {v} of kind {}, but the function returns {}",
                    func.kind(*v),
                    func.ret
                )));
            }
            End::Branch { cond, .. } if func.kind(*cond) != Kind::Bool => {
                return Err(here(format!(
                    "branches on {cond}, which is {}",
                    func.kind(*cond)
                )));
            }
            _ => {}
        }
        for t in b.end.targets() {
            check_target(func, t).map_err(here)?;
        }
    }
    Ok(())
}

/// Where each value is defined. Fails when a value is defined twice, is out of range,
/// or is never defined.
fn definitions(func: &Func) -> Result<Vec<Def>, String> {
    let n = func.kinds.len();
    let mut defs: Vec<Option<Def>> = vec![None; n];
    let mut define = |v: Val, def: Def| -> Result<(), String> {
        let slot = defs
            .get_mut(v.0 as usize)
            .ok_or_else(|| format!("{v} has no kind"))?;
        if slot.is_some() {
            return Err(format!("{v} is defined more than once"));
        }
        *slot = Some(def);
        Ok(())
    };
    for &p in &func.params {
        define(p, Def { block: 0, at: 0 })?;
    }
    for (bi, b) in func.blocks.iter().enumerate() {
        for &p in &b.params {
            define(p, Def { block: bi, at: 0 })?;
        }
        for (ii, inst) in b.insts.iter().enumerate() {
            if let Some(d) = inst.dst {
                define(
                    d,
                    Def {
                        block: bi,
                        at: ii + 1,
                    },
                )?;
            }
        }
    }
    defs.into_iter()
        .enumerate()
        .map(|(i, d)| d.ok_or_else(|| format!("v{i} is never defined")))
        .collect()
}

/// The blocks that jump to each block. Fails when a jump names a block that does not
/// exist.
fn predecessors(func: &Func) -> Result<Vec<Vec<usize>>, String> {
    let n = func.blocks.len();
    let mut preds = vec![Vec::new(); n];
    for (bi, b) in func.blocks.iter().enumerate() {
        for t in b.end.targets() {
            let to = t.block.0 as usize;
            if to >= n {
                return Err(format!("b{bi} jumps to b{to}, which does not exist"));
            }
            preds[to].push(bi);
        }
    }
    Ok(preds)
}

/// The immediate dominator of each block, by the method of Cooper, Harvey, and Kennedy.
/// Fails when a block is not reached from the entry.
fn dominators(func: &Func, preds: &[Vec<usize>]) -> Result<Vec<usize>, String> {
    let n = func.blocks.len();
    // Reverse postorder from the entry.
    let mut order = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
    seen[0] = true;
    while let Some((b, next)) = stack.pop() {
        let targets = func.blocks[b].end.targets();
        if let Some(t) = targets.get(next) {
            stack.push((b, next + 1));
            let to = t.block.0 as usize;
            if !seen[to] {
                seen[to] = true;
                stack.push((to, 0));
            }
        } else {
            order.push(b);
        }
    }
    if let Some(b) = seen.iter().position(|s| !s) {
        return Err(format!("b{b} is not reached from the entry"));
    }
    order.reverse();
    let mut rank = vec![0; n];
    for (i, &b) in order.iter().enumerate() {
        rank[b] = i;
    }
    let mut idom: Vec<Option<usize>> = vec![None; n];
    idom[0] = Some(0);
    let mut changed = true;
    while changed {
        changed = false;
        for &b in order.iter().skip(1) {
            let mut new: Option<usize> = None;
            for &p in &preds[b] {
                if idom[p].is_none() {
                    continue;
                }
                new = Some(match new {
                    None => p,
                    Some(mut x) => {
                        let mut y = p;
                        while x != y {
                            while rank[x] > rank[y] {
                                x = idom[x].expect("set for every processed block");
                            }
                            while rank[y] > rank[x] {
                                y = idom[y].expect("set for every processed block");
                            }
                        }
                        x
                    }
                });
            }
            if new.is_some() && idom[b] != new {
                idom[b] = new;
                changed = true;
            }
        }
    }
    Ok(idom
        .into_iter()
        .map(|d| d.expect("every block is reached"))
        .collect())
}

/// Whether block `a` dominates block `b`.
fn dominates(idom: &[usize], a: usize, mut b: usize) -> bool {
    loop {
        if a == b {
            return true;
        }
        if b == 0 {
            return false;
        }
        b = idom[b];
    }
}

/// Checks that the use of `v` at position `at` of block `block` is reached only through
/// its definition.
fn check_reached(
    defs: &[Def],
    idom: &[usize],
    v: Val,
    block: usize,
    at: usize,
) -> Result<(), String> {
    let def = defs
        .get(v.0 as usize)
        .ok_or_else(|| format!("{v} has no kind"))?;
    let ok = if def.block == block {
        def.at < at
    } else {
        dominates(idom, def.block, block)
    };
    if !ok {
        return Err(format!(
            "{v} is used where its definition does not always come first"
        ));
    }
    Ok(())
}

fn check_target(func: &Func, t: &Target) -> Result<(), String> {
    let params = &func.block(t.block).params;
    if params.len() != t.args.len() {
        return Err(format!(
            "the jump to b{} passes {} arguments for {} parameters",
            t.block.0,
            t.args.len(),
            params.len()
        ));
    }
    for (&a, &p) in t.args.iter().zip(params) {
        if func.kind(a) != func.kind(p) {
            return Err(format!(
                "the jump to b{} passes {a} of kind {} for {p} of kind {}",
                t.block.0,
                func.kind(a),
                func.kind(p)
            ));
        }
    }
    Ok(())
}

/// Checks one instruction's kinds and whether it defines a value.
fn check_inst(func: &Func, dst: Option<Val>, op: &Op) -> Result<(), String> {
    let kind = |v: Val| func.kind(v);
    let expect = |v: Val, k: Kind| {
        if kind(v) == k {
            Ok(())
        } else {
            Err(format!("{v} is {}, but {k} is needed", kind(v)))
        }
    };
    // The kind of the result, or `None` for an instruction without one.
    let result = match op {
        Op::Const(c) => Some(match (c, dst.map(kind)) {
            (Const::Int(_), Some(Kind::Int(k))) => Kind::Int(k),
            (Const::Int(_), _) => return Err("an integer constant needs an integer value".into()),
            (Const::F64(_), _) => Kind::F64,
            (Const::Bool(_), _) => Kind::Bool,
            (Const::Unit, _) => Kind::Unit,
        }),
        Op::IntArith { kind: k, a, b, .. } => {
            expect(*a, Kind::Int(*k))?;
            expect(*b, Kind::Int(*k))?;
            Some(Kind::Int(*k))
        }
        Op::IntNeg { kind: k, a } => {
            if !matches!(k, IntKind::I32 | IntKind::I64) {
                return Err(format!("negation of {}, which has no sign", k.name()));
            }
            expect(*a, Kind::Int(*k))?;
            Some(Kind::Int(*k))
        }
        Op::F64Arith { a, b, .. } => {
            expect(*a, Kind::F64)?;
            expect(*b, Kind::F64)?;
            Some(Kind::F64)
        }
        Op::F64Neg { a } => {
            expect(*a, Kind::F64)?;
            Some(Kind::F64)
        }
        Op::Compare { kind: k, rel, a, b } => {
            if matches!(k, Kind::Bool | Kind::Unit) && !matches!(rel, Rel::Eq | Rel::Ne) {
                return Err(format!("{k} values are not ordered"));
            }
            expect(*a, *k)?;
            expect(*b, *k)?;
            Some(Kind::Bool)
        }
        Op::Not { a } => {
            expect(*a, Kind::Bool)?;
            Some(Kind::Bool)
        }
        // The callee's signature is checked when a run decides which functions are
        // number functions; this function holds only its own kinds.
        Op::Call { .. } => match dst {
            Some(d) => Some(kind(d)),
            None => return Err("a call defines no value".into()),
        },
        Op::CallBuiltin { builtin, args } => {
            check_builtin(*builtin, args, &expect)?;
            Some(builtin.ret())
        }
        Op::Step => None,
        Op::Check { cond, .. } => {
            expect(*cond, Kind::Bool)?;
            None
        }
    };
    match (dst, result) {
        (Some(d), Some(k)) if kind(d) == k => Ok(()),
        (Some(d), Some(k)) => Err(format!("{d} is {}, but the result is {k}", kind(d))),
        (None, None) => Ok(()),
        (Some(d), None) => Err(format!("{d} is defined by an instruction without a result")),
        (None, Some(_)) => Err("the instruction's result has no value".into()),
    }
}

fn check_builtin(
    builtin: Builtin,
    args: &[Val],
    expect: &dyn Fn(Val, Kind) -> Result<(), String>,
) -> Result<(), String> {
    match args {
        [a] => expect(*a, builtin.param()),
        _ => Err(format!(
            "`{}` takes one argument, not {}",
            builtin.name(),
            args.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::Arith;
    use crate::span::Span;
    use crate::tir::{Block, BlockId, Inst};

    const I64: Kind = Kind::Int(IntKind::I64);

    fn inst(dst: Option<u32>, op: Op) -> Inst {
        Inst {
            dst: dst.map(Val),
            op,
            span: Span::default(),
        }
    }

    fn block(params: &[u32], insts: Vec<Inst>, end: End) -> Block {
        Block {
            params: params.iter().map(|&p| Val(p)).collect(),
            insts,
            end,
        }
    }

    fn func(params: &[u32], ret: Kind, kinds: Vec<Kind>, blocks: Vec<Block>) -> Func {
        Func {
            symbol: 0,
            name: "t.f".into(),
            params: params.iter().map(|&p| Val(p)).collect(),
            ret,
            kinds,
            blocks,
            callees: Vec::new(),
            text: "function f() -> I64 {}".into(),
        }
    }

    fn jump(block: u32, args: Vec<Val>) -> End {
        End::Jump(Target {
            block: BlockId(block),
            args,
        })
    }

    fn branch(cond: u32, then: (u32, Vec<Val>), els: (u32, Vec<Val>)) -> End {
        End::Branch {
            cond: Val(cond),
            then: Target {
                block: BlockId(then.0),
                args: then.1,
            },
            els: Target {
                block: BlockId(els.0),
                args: els.1,
            },
        }
    }

    /// `f(v0) = if v0 < 2 { v0 } else { v0 + 1 }`, joined in a block with one parameter.
    fn good() -> Func {
        func(
            &[0],
            I64,
            vec![I64, I64, Kind::Bool, I64, I64, I64],
            vec![
                block(
                    &[],
                    vec![
                        inst(Some(1), Op::Const(Const::Int(2))),
                        inst(
                            Some(2),
                            Op::Compare {
                                kind: I64,
                                rel: Rel::Lt,
                                a: Val(0),
                                b: Val(1),
                            },
                        ),
                    ],
                    branch(2, (1, vec![]), (2, vec![])),
                ),
                block(&[], vec![], jump(3, vec![Val(0)])),
                block(
                    &[],
                    vec![
                        inst(Some(3), Op::Const(Const::Int(1))),
                        inst(
                            Some(4),
                            Op::IntArith {
                                kind: IntKind::I64,
                                op: Arith::Add,
                                a: Val(0),
                                b: Val(3),
                            },
                        ),
                    ],
                    jump(3, vec![Val(4)]),
                ),
                block(&[5], vec![], End::Return(Val(5))),
            ],
        )
    }

    fn fails(f: &Func, part: &str) {
        let e = verify(f).expect_err("the function breaks a rule");
        assert!(e.contains(part), "{e}");
    }

    #[test]
    fn a_well_formed_function_passes() {
        assert_eq!(verify(&good()), Ok(()));
    }

    #[test]
    fn a_value_defined_twice_fails() {
        let mut f = good();
        f.blocks[2].insts[0].dst = Some(Val(1));
        fails(&f, "v1 is defined more than once");
    }

    #[test]
    fn a_value_never_defined_fails() {
        let mut f = good();
        f.kinds.push(I64);
        fails(&f, "v6 is never defined");
    }

    #[test]
    fn a_value_without_a_kind_fails() {
        let mut f = good();
        f.blocks[3].end = End::Return(Val(9));
        fails(&f, "v9 has no kind");
    }

    #[test]
    fn a_use_on_a_path_without_its_definition_fails() {
        let mut f = good();
        // v4 is defined in b2, which does not come before b1.
        f.blocks[1].end = jump(3, vec![Val(4)]);
        fails(
            &f,
            "v4 is used where its definition does not always come first",
        );
    }

    #[test]
    fn a_use_before_its_definition_in_the_same_block_fails() {
        let mut f = good();
        f.blocks[2].insts.swap(0, 1);
        fails(
            &f,
            "v3 is used where its definition does not always come first",
        );
    }

    #[test]
    fn an_instruction_with_operands_of_the_wrong_kind_fails() {
        let mut f = good();
        f.blocks[2].insts[1].op = Op::IntArith {
            kind: IntKind::I64,
            op: Arith::Add,
            a: Val(0),
            b: Val(2),
        };
        fails(&f, "v2 is Bool, but I64 is needed");
    }

    #[test]
    fn a_result_of_the_wrong_kind_fails() {
        let mut f = good();
        f.kinds[2] = I64;
        fails(&f, "v2 is I64, but the result is Bool");
    }

    #[test]
    fn an_ordered_compare_of_bools_fails() {
        let mut f = good();
        f.blocks[0].insts[1].op = Op::Compare {
            kind: Kind::Bool,
            rel: Rel::Lt,
            a: Val(2),
            b: Val(2),
        };
        fails(&f, "Bool values are not ordered");
    }

    #[test]
    fn negation_of_an_unsigned_kind_fails() {
        let mut f = good();
        f.kinds[4] = Kind::Int(IntKind::U8);
        f.blocks[2].insts[1].op = Op::IntNeg {
            kind: IntKind::U8,
            a: Val(0),
        };
        fails(&f, "negation of U8, which has no sign");
    }

    #[test]
    fn a_step_with_a_result_fails() {
        let mut f = good();
        f.blocks[2].insts[0].op = Op::Step;
        fails(&f, "v3 is defined by an instruction without a result");
    }

    #[test]
    fn a_builtin_with_the_wrong_argument_fails() {
        let mut f = good();
        f.kinds[4] = Kind::F64;
        f.blocks[2].insts[1].op = Op::CallBuiltin {
            builtin: Builtin::F64Sqrt,
            args: vec![Val(0)],
        };
        fails(&f, "v0 is I64, but F64 is needed");
    }

    #[test]
    fn a_jump_with_the_wrong_number_of_arguments_fails() {
        let mut f = good();
        f.blocks[1].end = jump(3, vec![]);
        fails(&f, "passes 0 arguments for 1 parameters");
    }

    #[test]
    fn a_jump_with_an_argument_of_the_wrong_kind_fails() {
        let mut f = good();
        f.blocks[1].end = jump(3, vec![Val(2)]);
        fails(&f, "passes v2 of kind Bool for v5 of kind I64");
    }

    #[test]
    fn a_jump_to_a_missing_block_fails() {
        let mut f = good();
        f.blocks[1].end = jump(7, vec![Val(0)]);
        fails(&f, "b1 jumps to b7, which does not exist");
    }

    #[test]
    fn a_jump_to_the_entry_fails() {
        let mut f = good();
        f.blocks[1].end = jump(0, vec![]);
        fails(&f, "a jump goes to the entry block");
    }

    #[test]
    fn an_entry_block_with_parameters_fails() {
        let mut f = good();
        f.blocks[0].params.push(Val(6));
        f.kinds.push(I64);
        fails(&f, "the entry block has parameters");
    }

    #[test]
    fn a_block_not_reached_from_the_entry_fails() {
        let mut f = good();
        f.blocks.push(block(&[], vec![], End::Return(Val(0))));
        fails(&f, "b4 is not reached from the entry");
    }

    #[test]
    fn a_return_of_the_wrong_kind_fails() {
        let mut f = good();
        f.blocks[3].end = End::Return(Val(2));
        fails(&f, "returns v2 of kind Bool, but the function returns I64");
    }

    #[test]
    fn a_branch_on_a_number_fails() {
        let mut f = good();
        f.blocks[0].end = branch(1, (1, vec![]), (2, vec![]));
        fails(&f, "branches on v1, which is I64");
    }

    #[test]
    fn a_check_of_a_number_fails() {
        let mut f = good();
        f.blocks[2].insts.push(inst(
            None,
            Op::Check {
                cond: Val(3),
                message: "no".into(),
            },
        ));
        fails(&f, "v3 is I64, but Bool is needed");
    }

    #[test]
    fn a_function_without_blocks_fails() {
        let mut f = good();
        f.blocks.clear();
        fails(&f, "the function has no blocks");
    }

    #[test]
    fn the_printed_form_shows_blocks_parameters_and_positions() {
        let f = good();
        assert_eq!(
            f.to_string(),
            "func t.f(v0: I64) -> I64
b0:
  v1 = const 2                  ; 1:1
  v2 = lt.I64 v0, v1            ; 1:1
  branch v2, b1(), b2()
b1:
  jump b3(v0)
b2:
  v3 = const 1                  ; 1:1
  v4 = add.I64 v0, v3           ; 1:1
  jump b3(v4)
b3(v5: I64):
  return v5
"
        );
    }
}
