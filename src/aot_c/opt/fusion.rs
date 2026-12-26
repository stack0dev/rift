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
        let blocks = four_at_a_time(facts, funcs, Some(&mapper), &reducer, source, dest);
        self.code.insert(list, String::new());
        self.omit_drop.insert(list);
        self.code.insert(
            dest,
            fold_loop(
                &blocks.unwrap_or_default(),
                Some(&mapper),
                &reducer,
                source,
                initial,
                dest,
            ),
        );
        Some(())
    }

    /// A fold of `(acc * k + item) % m` with no `list_map` before it.
    pub(super) fn fold_powers(
        &mut self,
        facts: &Facts,
        funcs: &BTreeMap<SymbolId, &Func>,
        inst: &Inst,
    ) -> Option<()> {
        let Op::Call { func, args, .. } = &inst.op else {
            return None;
        };
        let wrapper = funcs.get(func)?;
        if !wrapper.name.starts_with("prelude.list_fold__spec") {
            return None;
        }
        let dest = inst.dst?;
        let reducer = callback(facts, funcs, wrapper, args, 2)?;
        let blocks = four_at_a_time(facts, funcs, None, &reducer, args[0], dest)?;
        self.code.insert(
            dest,
            fold_loop(&blocks, None, &reducer, args[0], args[1], dest),
        );
        Some(())
    }
}

/// The loop of a fold. `blocks` handles items first and moves `_i` past them.
fn fold_loop(
    blocks: &str,
    mapper: Option<&Callback>,
    reducer: &Callback,
    source: Val,
    initial: Val,
    dest: Val,
) -> String {
    let mapped = mapper.map_or_else(|| "_item".into(), |m| m.call("_item"));
    let reduced = reducer.call(&format!("{dest}, _mapped"));
    format!(
        r#"{{ {dest} = {initial}; int64_t _i = 0;
{blocks}  for (; _i < rift_list_len({source}); ++_i) {{
    int64_t _item = (int64_t)rift_list_get_word({source}, _i);
    int64_t _mapped = {mapped};
    {dest} = {reduced};
  }} }}"#
    )
}

/// Four steps of `acc = (acc * k + x) % m` as one:
/// `(acc * k^4 + x0 * k^3 + x1 * k^2 + x2 * k + x3) % m`, with each power
/// reduced by `m`. The result is the same when no value is negative and no
/// step overflows. The accumulator starts below `m`, which the code tests,
/// and stays there. An item above 32 bits, or below zero, ends these passes,
/// and the ordinary loop does the rest with every check. The ranges here show
/// that a smaller item stops neither callback and that the sum fits in 64 bits.
fn four_at_a_time(
    facts: &Facts,
    funcs: &BTreeMap<SymbolId, &Func>,
    mapper: Option<&Callback>,
    reducer: &Callback,
    source: Val,
    dest: Val,
) -> Option<String> {
    let (k, m) = reducer.multiply_add(facts, funcs[&reducer.func])?;
    let most = match mapper {
        Some(mapper) => mapper.most(facts, funcs[&mapper.func])?,
        None => i128::from(u32::MAX),
    };
    let (k, m) = (i128::from(k), i128::from(m));
    if (m - 1) * k + most > i128::from(i64::MAX) {
        return None;
    }
    // Each factor is below 2^32, so no product here leaves i128.
    let k1 = k % m;
    let k2 = k1 * k1 % m;
    let k3 = k2 * k1 % m;
    let k4 = k3 * k1 % m;
    if (m - 1) * k4 + most * (k3 + k2 + k1 + 1) > i128::from(u64::MAX) {
        return None;
    }
    let item = |i: usize| {
        let word = format!("(int64_t)_items[_i + {i}]");
        mapper.map_or_else(|| word.clone(), |m| m.call(&word))
    };
    Some(format!(
        r#"  RiftList *_l = {source}.data.p;
  if ({source}.tag == RK_LIST && _l && _l->kind == LK_INT && (uint64_t){dest} < {m}ULL) {{
    const uint64_t *_items = _l->data;
    for (; _l->len - _i >= 4; _i += 4) {{
      if ((_items[_i] | _items[_i + 1] | _items[_i + 2] | _items[_i + 3]) > UINT32_MAX) break;
      uint64_t _x0 = (uint64_t){}, _x1 = (uint64_t){}, _x2 = (uint64_t){}, _x3 = (uint64_t){};
      {dest} = (int64_t)(((uint64_t){dest} * {k4}ULL + _x0 * {k3}ULL + _x1 * {k2}ULL + _x2 * {k1}ULL + _x3) % {m}ULL);
    }}
  }}
"#,
        item(0),
        item(1),
        item(2),
        item(3)
    ))
}

/// The block of a function that has one, and the value it returns.
fn only_block(f: &Func) -> Option<(&tir::Block, Val)> {
    match f.blocks.as_slice() {
        [block] => match block.end {
            End::Return(result) => Some((block, result)),
            _ => None,
        },
        _ => None,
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

    /// The value of an operand that is a constant of the callback or of the
    /// function that captures it.
    fn constant(&self, facts: &Facts, f: &Func, body: &Facts, v: Val) -> Option<i64> {
        body.int(v).or_else(|| {
            let index = f.params.iter().position(|&p| p == v)?;
            let first = f.params.len() - self.captures.len();
            facts.int(self.captures[index.checked_sub(first)?])
        })
    }

    /// The factor and the modulus of a callback that is exactly
    /// `(acc * k + item) % m`, both from 1 to 2^32 - 1.
    fn multiply_add(&self, facts: &Facts, f: &Func) -> Option<(i64, i64)> {
        let body = Facts::collect(f);
        let (block, result) = only_block(f)?;
        let arith = |v, wanted| match body.def(v)? {
            &Op::IntArith { op, a, b, .. } if op == wanted => Some((a, b)),
            _ => None,
        };
        let (&acc, &item) = (f.params.first()?, f.params.get(1)?);
        let (sum, m) = arith(result, Arith::Rem)?;
        let (a, b) = arith(sum, Arith::Add)?;
        let product = match (a, b) {
            (a, b) if b == item => a,
            (a, b) if a == item => b,
            _ => return None,
        };
        let k = match arith(product, Arith::Mul)? {
            (a, k) if a == acc => k,
            (k, b) if b == acc => k,
            _ => return None,
        };
        // Any other instruction could stop.
        if !block.insts.iter().all(|i| {
            matches!(i.op, Op::Const(_)) || [result, sum, product].map(Some).contains(&i.dst)
        }) {
            return None;
        }
        let small = |v| {
            self.constant(facts, f, &body, v)
                .filter(|n| (1..=i64::from(u32::MAX)).contains(n))
        };
        Some((small(k)?, small(m)?))
    }

    /// The largest result for an item from 0 to 2^32 - 1, when no such item
    /// stops the callback or gives a negative result.
    fn most(&self, facts: &Facts, f: &Func) -> Option<i128> {
        let body = Facts::collect(f);
        let (block, result) = only_block(f)?;
        let mut ranges = BTreeMap::new();
        for &v in &f.params {
            let range = match self.constant(facts, f, &body, v) {
                Some(n) => (i128::from(n), i128::from(n)),
                None if v == f.params[0] => (0, i128::from(u32::MAX)),
                None => (i128::from(i64::MIN), i128::from(i64::MAX)),
            };
            ranges.insert(v, range);
        }
        for i in &block.insts {
            let range = match i.op {
                Op::Const(Const::Int(n)) => (i128::from(n), i128::from(n)),
                Op::IntArith { op, a, b, .. } => {
                    let ((al, ah), (bl, bh)) = (*ranges.get(&a)?, *ranges.get(&b)?);
                    match op {
                        Arith::Add => (al + bl, ah + bh),
                        Arith::Sub => (al - bh, ah - bl),
                        Arith::Mul => {
                            let ends = [al * bl, al * bh, ah * bl, ah * bh];
                            (*ends.iter().min()?, *ends.iter().max()?)
                        }
                        // The divisor is a positive constant (`callback`).
                        Arith::Div if al >= 0 => (al / bh, ah / bl),
                        Arith::Rem if al >= 0 => (0, ah.min(bh - 1)),
                        Arith::Div | Arith::Rem => return None,
                    }
                }
                _ => return None,
            };
            if range.0 < i128::from(i64::MIN) || range.1 > i128::from(i64::MAX) {
                return None;
            }
            ranges.insert(i.dst?, range);
        }
        let (low, high) = *ranges.get(&result)?;
        (low >= 0).then_some(high)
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
    let (body, _) = only_block(callee)?;
    if callee.ret != WORD || callee.params.iter().any(|&v| callee.kind(v) != WORD) {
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

impl Plan {
    // Reduce once after a sum only for the exact, pure callback
    // (acc + item) % constant. Keep the original call as a fallback.
    pub(super) fn fold_sum(
        &mut self,
        facts: &Facts,
        funcs: &BTreeMap<SymbolId, &Func>,
        inst: &Inst,
    ) -> Option<()> {
        let Op::Call {
            func, args, proved, ..
        } = &inst.op
        else {
            return None;
        };
        let wrapper = funcs.get(func)?;
        if !wrapper.name.starts_with("prelude.list_fold__spec") {
            return None;
        }
        let cb = callback(facts, funcs, wrapper, args, 2)?;
        let f = funcs[&cb.func];
        let (block, result) = only_block(f)?;
        let body = Facts::collect(f);
        let &Op::IntArith {
            op: Arith::Rem,
            a: sum,
            b: divisor,
            ..
        } = body.def(result)?
        else {
            return None;
        };
        let &Op::IntArith {
            op: Arith::Add,
            a,
            b,
            ..
        } = body.def(sum)?
        else {
            return None;
        };
        if !matches!(f.params.as_slice(), [x,y,..] if (*x==a && *y==b) || (*x==b && *y==a))
            || !block.insts.iter().all(|i| {
                matches!(i.op, Op::Const(_)) || i.dst == Some(result) || i.dst == Some(sum)
            })
        {
            return None;
        }
        let modulus = cb.constant(facts, f, &body, divisor)?;
        if !(1..=u32::MAX as i64).contains(&modulus) {
            return None;
        }
        let d = inst.dst?;
        let mut actual = proved.to_string();
        for arg in args {
            let _ = write!(actual, ", {arg}");
        }
        self.code.insert(
            d,
            format!(
                "if (!rift_fold_sum_mod({}, {}, {modulus}LL, &{d})) {d} = {}({actual});",
                args[0],
                args[1],
                fn_cname(*func)
            ),
        );
        Some(())
    }
}
