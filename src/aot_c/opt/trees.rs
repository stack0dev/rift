//! A temporary recursive union can use one pointer per child. A null
//! pointer denotes the empty case. The region owns every other node.
//! The normal functions still handle values that leave this call pair.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::aot_c) struct Tree {
    pub(in crate::aot_c) func: SymbolId,
    leaf: u16,
    node: u16,
    build: bool,
}

impl Tree {
    pub(in crate::aot_c) fn name(self) -> String {
        format!("{}_tree_{}_{}", fn_cname(self.func), self.leaf, self.node)
    }

    // The caller has checked builder() and reader(). The builder has
    // no external inputs of kind Value. Reject boxed numbers and unions
    // with more than one tag of either shape. Thus all fields are trees.
    fn pair(make: &Func, visit: &Func) -> Option<(Self, Self)> {
        if !matches!(make.params.as_slice(), [p] if make.kind(*p) == Kind::Int(IntKind::I64))
            || !matches!(visit.params.as_slice(), [p] if visit.kind(*p) == Kind::Value)
            || visit.blocks.iter().flat_map(|b| &b.insts).any(|i| {
                matches!(i.op, Op::PayloadNumber { .. })
                    || (i.dst.is_none() && matches!(i.op, Op::Call { .. }))
            })
        {
            return None;
        }
        let mut empty = None;
        let mut branch = None;
        for inst in make.blocks.iter().flat_map(|b| &b.insts) {
            match &inst.op {
                Op::Box { .. } => return None,
                Op::MakeVariant { tag, values } => {
                    if values.iter().any(|&v| make.kind(v) != Kind::Value) {
                        return None;
                    }
                    let slot = if values.is_empty() {
                        &mut empty
                    } else {
                        &mut branch
                    };
                    if *slot.get_or_insert(*tag) != *tag {
                        return None;
                    }
                }
                _ => {}
            }
        }
        let tree = Self {
            func: make.symbol,
            leaf: empty?,
            node: branch?,
            build: true,
        };
        if tree.leaf == tree.node {
            return None;
        }
        Some((
            tree,
            Self {
                func: visit.symbol,
                build: false,
                ..tree
            },
        ))
    }

    // Inline a recursive call's first branch only when the test is pure
    // and the branch returns a constant without any other work.
    fn base_case(self, f: &Func) -> Option<(String, String)> {
        let head = &f.blocks[0];
        let End::Branch { cond, then, .. } = &head.end else {
            return None;
        };
        let base = &f.blocks[then.block.0 as usize];
        let End::Return(result) = base.end else {
            return None;
        };
        let [value] = base.insts.as_slice() else {
            return None;
        };
        if value.dst != Some(result) || !then.args.is_empty() {
            return None;
        }
        let condition = head.insts.last()?;
        if condition.dst != Some(*cond) {
            return None;
        }
        let param = f.params[0];
        match (&condition.op, &value.op) {
            (
                Op::Compare {
                    a, b, rel: Rel::Eq, ..
                },
                Op::MakeVariant { tag, values },
            ) if self.build
                && *a == param
                && *tag == self.leaf
                && values.is_empty()
                && matches!(head.insts.as_slice(),[Inst{op:Op::Const(Const::Int(0)),dst:Some(v),..},_] if v==b) =>
            {
                Some((" == 0".into(), "rift_val_variant_unit(0)".into()))
            }
            (Op::TagIs { a, tag }, Op::Const(Const::Int(n)))
                if !self.build
                    && *a == param
                    && *tag == self.leaf
                    && head.insts.len() == 1
                    && f.ret == Kind::Int(IntKind::I64)
                    && *n != i64::MIN =>
            {
                Some((".data.p == NULL".into(), format!("{n}LL")))
            }
            _ => None,
        }
    }

    // Only the pointer in each value is live. The normal C emitter
    // still emits the control flow and checked arithmetic.
    pub(in crate::aot_c) fn plan(self, f: &Func) -> Plan {
        let mut plan = Plan {
            tree_builder: self.build,
            ..Plan::default()
        };
        let base = self.base_case(f);
        let name = self.name();
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            let Some(d) = inst.dst else { continue };
            let code = match &inst.op {
                Op::Call { args, proved, .. } => {
                    let arg = args[0];
                    let pool = if self.build { "_pool, " } else { "" };
                    let call = format!("{name}({pool}{proved}, {arg})");
                    if let Some((test, result)) = &base {
                        format!("{d} = {arg}{test} ? {result} : {call};")
                    } else {
                        format!("{d} = {call};")
                    }
                }
                Op::MakeVariant { values, .. } if values.is_empty() => {
                    format!("{d} = rift_val_variant_unit(0);")
                }
                Op::MakeVariant { values, .. } => {
                    let mut code = format!(
                        "{{ void **children = rift_region_alloc(_pool, {} * sizeof(void *));",
                        values.len()
                    );
                    for (i, v) in values.iter().enumerate() {
                        let _ = write!(code, " children[{i}] = {v}.data.p;");
                    }
                    let _ = write!(code, " {d}.data.p = children; }}");
                    code
                }
                Op::TagIs { a, tag } if *tag == self.leaf => format!("{d} = {a}.data.p == NULL;"),
                Op::TagIs { a, tag } if *tag == self.node => format!("{d} = {a}.data.p != NULL;"),
                Op::TagIs { .. } => format!("{d} = false;"),
                Op::Borrow {
                    holder,
                    part: Part::Payload(index),
                } => format!("{d}.data.p = ((void **){holder}.data.p)[{index}];"),
                _ => continue,
            };
            plan.code.insert(d, code);
        }
        plan
    }
}

impl Plan {
    pub(super) fn tree_pair(
        &mut self,
        make: &Func,
        d: Val,
        args: &[Val],
        proved: bool,
        read: &Inst,
        funcs: &BTreeMap<SymbolId, &Func>,
    ) -> Option<()> {
        let Op::Call {
            func,
            proved: read_proved,
            ..
        } = &read.op
        else {
            return None;
        };
        let result = read.dst?;
        let (builder, reader) = Tree::pair(make, funcs.get(func)?)?;
        self.trees.extend([builder, reader]);
        self.regions.insert(d);
        self.code.insert(
            d,
            format!(
                "RiftRegion *_pool_{d} = NULL; {d} = {}(&_pool_{d}, {proved}, {});",
                builder.name(),
                args[0]
            ),
        );
        self.code.insert(
            result,
            format!("{result} = {}({read_proved}, {d});", reader.name()),
        );
        Some(())
    }
}
