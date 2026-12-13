//! Fuse adjacent specialized list_map and list_fold calls on I64.
//! Interleaving callbacks is valid only if their only possible observable
//! effect is the same integer overflow stop. Leave every check in each call.
use super::*;

const WORD: Kind = Kind::Int(IntKind::I64);

impl Plan {
    pub(super) fn map_fold(
        &mut self,
        facts: &Facts,
        funcs: &BTreeMap<SymbolId, &Func>,
        tail: &[Inst],
    ) -> Option<()> {
        let Op::Call {
            func: map,
            args: inputs,
            ..
        } = &tail[0].op
        else {
            return None;
        };
        let map = funcs.get(map)?;
        if !map.name.starts_with("prelude.list_map__spec") {
            return None;
        }
        let list = tail[0].dst?;
        let mut next = tail[1..]
            .iter()
            .skip_while(|i| matches!(i.op, Op::Const(_) | Op::Step));
        let fold_inst = next.next()?;
        let Op::Call {
            func: fold,
            args: outputs,
            ..
        } = &fold_inst.op
        else {
            return None;
        };
        let fold = funcs.get(fold)?;
        if !fold.name.starts_with("prelude.list_fold__spec")
            || outputs.first() != Some(&list)
            || !matches!(next.next()?.op,Op::Drop{a} if a==list)
        {
            return None;
        }
        let dest = fold_inst.dst?;
        let source = *inputs.first()?;
        let initial = *outputs.get(1)?;
        let mapper = callback(facts, funcs, map, inputs, 1)?;
        let reducer = callback(facts, funcs, fold, outputs, 2)?;
        let mapped = mapper.call("_item");
        let reduced = reducer.call(&format!("{dest}, _mapped"));
        self.code.insert(list, String::new());
        self.omit_drop.insert(list);
        self.code.insert(
            dest,
            format!(
                r#"{dest} = {initial};
  for (int64_t _i = 0; _i < rift_list_len({source}); ++_i) {{
    int64_t _item = (int64_t)rift_list_get_word({source}, _i);
    int64_t _mapped = {mapped};
    {dest} = {reduced};
  }}"#
            ),
        );
        Some(())
    }
}

struct Callback<'a> {
    func: SymbolId,
    proved: bool,
    captures: &'a [Val],
}

impl Callback<'_> {
    fn call(&self, args: &str) -> String {
        let mut s = format!("{}({}, {args}", fn_cname(self.func), self.proved);
        for v in self.captures {
            let _ = write!(s, ", {v}");
        }
        s.push(')');
        s
    }
}

// Specialization appends captures to the prelude parameters and forwards
// them to one direct call. Check the calling convention and scalar types.
fn callback<'a>(
    facts: &Facts,
    funcs: &BTreeMap<SymbolId, &Func>,
    wrapper: &Func,
    actual: &'a [Val],
    arity: usize,
) -> Option<Callback<'a>> {
    if !wrapper.borrows.has(0)
        || wrapper.params.len() != actual.len()
        || wrapper
            .params
            .iter()
            .skip(1)
            .any(|&v| wrapper.kind(v) != WORD)
        || wrapper.ret != if arity == 1 { Kind::Value } else { WORD }
    {
        return None;
    }
    let mut calls = wrapper
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter(|i| matches!(i.op, Op::Call { .. }));
    let Op::Call {
        func, args, proved, ..
    } = &calls.next()?.op
    else {
        return None;
    };
    if calls.next().is_some() || args.get(arity..)? != wrapper.params.get(arity..)? {
        return None;
    }
    let callee = funcs.get(func)?;
    let [body] = callee.blocks.as_slice() else {
        return None;
    };
    if !matches!(body.end, End::Return(_))
        || callee.ret != WORD
        || callee.params.iter().any(|&v| callee.kind(v) != WORD)
    {
        return None;
    }
    let constants = Facts::collect(callee);
    for i in &body.insts {
        match i.op {
            Op::Const(_) => {}
            Op::IntArith {
                kind: IntKind::I64,
                op: Arith::Add | Arith::Sub | Arith::Mul,
                ..
            } => {}
            Op::IntArith {
                kind: IntKind::I64,
                op: Arith::Div | Arith::Rem,
                b,
                ..
            } => {
                let divisor = constants.int(b).or_else(|| {
                    let index = callee.params.iter().position(|&param| param == b)?;
                    if index < arity {
                        return None;
                    }
                    facts.int(*actual.get(index)?)
                })?;
                if divisor <= 0 {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(Callback {
        func: *func,
        proved: *proved,
        captures: actual.get(arity..)?,
    })
}
