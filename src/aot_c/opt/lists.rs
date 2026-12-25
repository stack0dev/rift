//! Keep a private list flat when all paths from its creation are known.
//! Follow moves through block arguments. Reject a join with any other source.
//! In particular, a duplicate, a call or a return disqualifies the list.
use super::*;

#[derive(Default)]
struct Flow<'a> {
    from: Vec<Val>,
    to: Vec<Val>,
    users: Vec<&'a Inst>,
    returned: bool,
}

fn flow(f: &Func) -> Vec<Flow<'_>> {
    let mut graph = (0..f.kinds.len())
        .map(|_| Flow::default())
        .collect::<Vec<_>>();
    for b in &f.blocks {
        for inst in &b.insts {
            inst.op
                .each_operand(|v, _| graph[v.0 as usize].users.push(inst));
        }
        for t in b.end.each_target() {
            for (&v, &p) in t.args.iter().zip(&f.blocks[t.block.0 as usize].params) {
                graph[v.0 as usize].to.push(p);
                graph[p.0 as usize].from.push(v);
            }
        }
        if let End::Return(v) = b.end {
            graph[v.0 as usize].returned = true;
        }
    }
    graph
}

#[derive(Clone, Copy, PartialEq)]
enum Moves {
    Local,
    AcrossBlocks,
    CanReturn,
}

// Visit each use once. A use can continue the same value under a new
// name (a list write or a record update). Only commit code after the walk.
fn walk(
    graph: &[Flow],
    start: Val,
    moves: Moves,
    mut visit: impl FnMut(Val, &Inst) -> Option<Option<Val>>,
) -> Option<()> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![start];
    while let Some(v) = todo.pop() {
        if !seen.insert(v) {
            continue;
        }
        let node = &graph[v.0 as usize];
        if (node.returned && moves != Moves::CanReturn)
            || (moves == Moves::Local && !node.to.is_empty())
        {
            return None;
        }
        todo.extend(&node.to);
        for inst in &node.users {
            if let Some(next) = visit(v, inst)? {
                todo.push(next)
            }
        }
    }
    seen.iter()
        .all(|v| graph[v.0 as usize].from.iter().all(|p| seen.contains(p)))
        .then_some(())
}

impl Plan {
    pub(super) fn private_values(&mut self, f: &Func, facts: &Facts) {
        let mut graph = None;
        for &param in &f.params {
            if f.kind(param) == Kind::Value {
                self.words(f, graph.get_or_insert_with(|| flow(f)), param, false);
            }
        }
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            if let Op::CallExtern {
                builtin: Some(vm::Builtin::TextCodes),
                args,
                ..
            } = &inst.op
            {
                self.code_view(
                    graph.get_or_insert_with(|| flow(f)),
                    inst.dst.unwrap(),
                    args[0],
                );
            }
            // The literal pass emits an unboxed integer array in this case.
            let flat_literal = matches!(&inst.op, Op::MakeList{ items } if !items.is_empty()
                && items.iter().all(|&item| matches!(facts.def(item),Some(&Op::Box{a}) if f.kind(a)==Kind::Int(IntKind::I64))));
            if flat_literal
                || matches!(
                    inst.op,
                    Op::CallExtern {
                        builtin: Some(vm::Builtin::ListRange),
                        ..
                    }
                )
            {
                self.words(
                    f,
                    graph.get_or_insert_with(|| flow(f)),
                    inst.dst.unwrap(),
                    true,
                );
            }
        }
        let mut room = 128; // At most 1 KiB of double arrays in one C frame.
        for inst in &f.blocks[0].insts {
            if matches!(inst.op, Op::MakeRecord { .. }) {
                let mut record = Plan::default();
                if record
                    .record(f, graph.get_or_insert_with(|| flow(f)), inst.dst.unwrap())
                    .is_some()
                {
                    self.code.extend(record.code);
                }
            }
            let Op::MakeList { items } = &inst.op else {
                continue;
            };
            let start = inst.dst.unwrap();
            let mut local = Plan::default();
            let ok = if items.is_empty() {
                local.bytes(f, graph.get_or_insert_with(|| flow(f)), start)
            } else if items.len() <= room
                && matches!(facts.def(items[0]), Some(Op::MakeRecord { .. }))
            {
                local.matrix(
                    f,
                    facts,
                    graph.get_or_insert_with(|| flow(f)),
                    start,
                    items,
                    &mut room,
                )
            } else {
                continue;
            };
            if ok.is_some() {
                self.code.extend(local.code);
                self.omit_drop.extend(local.omit_drop);
                self.fixed_rows |= local.fixed_rows;
            }
        }
    }

    // Only nonescaping reads can use an ASCII view. The streaming pass
    // can still replace the entire view for a single sequential loop.
    fn code_view(&mut self, graph: &[Flow], list: Val, text: Val) -> Option<()> {
        let mut code = BTreeMap::new();
        let span = format!("_ascii_{list}");
        walk(graph, list, Moves::Local, |_, i| {
            if matches!(i.op, Op::Drop { .. }) {
                return Some(None);
            }
            let d = i.dst?;
            let read = match i.op {
                Op::ListLen { .. } => {
                    format!("{span}.data ? (int64_t){span}.len : rift_list_len({list})")
                }
                Op::ListGet { index, .. } => format!("rift_code_at({list}, {span}, {index})"),
                _ => return None,
            };
            code.insert(d, format!("{d} = {read};"));
            Some(None)
        })?;
        let _ = writeln!(self.declarations, "  RiftSpan {span};");
        self.code
            .insert(list, format!("{list} = rift_code_view({text}, &{span});"));
        self.code.extend(code);
        Some(())
    }

    // Ranges and flat literals start private. A parameter may be shared or boxed. Check
    // its layout once and use a zero limit to send every access through
    // the ordinary helpers if we cannot use the original storage.
    // Only private lists can grow. They load the current data pointer
    // at every access. Parameters must retain their original storage.
    fn words(&mut self, f: &Func, graph: &[Flow], start: Val, private: bool) -> Option<()> {
        let mut writes = false;
        let mut code = BTreeMap::new();
        let word = |v| matches!(f.kind(v), Kind::Int(k) if k != IntKind::U8);
        walk(graph, start, Moves::CanReturn, |v, i| match i.op {
            Op::Drop { .. } | Op::ListLen { .. } => Some(None),
            Op::ListGet { index, .. } if word(i.dst?) => {
                let d = i.dst?;
                let raw = if private {
                    format!("*rift_private_at({v}, {index})")
                } else {
                    format!("rift_words_get(_words_{start}, {v}, {index})")
                };
                code.insert(d, format!("{d} = {};", list_word_out(f.kind(d), &raw)));
                Some(None)
            }
            Op::ListSet { list, index, value } if list == v && word(value) => {
                let d = i.dst?;
                writes = true;
                let set = if private {
                    format!("*rift_private_at({v}, {index}) = (uint64_t){value}; {d} = {v};")
                } else {
                    format!(
                        "{d} = rift_words_set(_words_{start}, {v}, {index}, (uint64_t){value});"
                    )
                };
                code.insert(d, set);
                Some(Some(d))
            }
            Op::ListPush { list, value } if private && list == v && word(value) => {
                let d = i.dst?;
                code.insert(
                    d,
                    format!("{d} = rift_private_push({v}, (uint64_t){value});"),
                );
                Some(Some(d))
            }
            _ => None,
        })?;
        if code.is_empty() {
            return None;
        }
        if !private {
            let _ = writeln!(
                self.declarations,
                "  RiftWords _words_{start} = rift_param_words({start}, {writes});"
            );
        }
        self.code.extend(code);
        Some(())
    }

    // Write each flag as a bool. A write through a byte pointer can change the
    // list's header by the rules of C, and each pass would load it again.
    fn bytes(&mut self, f: &Func, graph: &[Flow], start: Val) -> Option<()> {
        walk(graph, start, Moves::AcrossBlocks, |v, i| {
            let mut next = None;
            match i.op {
                Op::Drop { .. } | Op::ListLen { .. } => {}
                Op::ListPush { list, value } if list == v && f.kind(value) == Kind::Bool => {
                    next = i.dst
                }
                Op::ListSet { list, index, value } if list == v && f.kind(value) == Kind::Bool => {
                    let d = i.dst?;
                    self.code.insert(d,format!("{{ RiftList *_l = (RiftList *){list}.data.p; if ((uint64_t){index} >= (uint64_t)_l->len) rift_trap(\"list index out of range\"); ((bool *)_l->data)[{index}] = {value}; {d} = {list}; }}"));
                    next = Some(d);
                }
                Op::ListGet { list, index } if f.kind(i.dst?) == Kind::Bool => {
                    let d = i.dst?;
                    self.code.insert(d,format!("{{ RiftList *_l = (RiftList *){list}.data.p; if ((uint64_t){index} >= (uint64_t)_l->len) rift_trap(\"list index out of range\"); {d} = ((bool *)_l->data)[{index}] != 0; }}"));
                }
                _ => return None,
            }
            Some(next)
        })
    }

    // Each row originates in one fresh all-double record. Its only readers
    // load scalar fields. A take must put the updated row back at its own
    // index. The typed borrow rule forbids a read across a write.
    fn matrix(
        &mut self,
        f: &Func,
        facts: &Facts,
        graph: &[Flow],
        start: Val,
        items: &[Val],
        room: &mut usize,
    ) -> Option<()> {
        let Op::MakeRecord { fields } = facts.def(items[0])? else {
            return None;
        };
        let cols = fields.len();
        let rows = items.len();
        if cols == 0 || cols > *room / rows {
            return None;
        }
        let mut init = format!("double _rows_{start}[{rows}][{cols}];");
        for (r, &item) in items.iter().enumerate() {
            let Op::MakeRecord { fields } = facts.def(item)? else {
                return None;
            };
            if fields.len() != cols || facts.uses[item.0 as usize] != 1 {
                return None;
            }
            self.code.insert(item, String::new());
            for (c, &field) in fields.iter().enumerate() {
                let &Op::Box { a } = facts.def(field)? else {
                    return None;
                };
                if f.kind(a) != Kind::F64 {
                    return None;
                }
                let _ = write!(init, " _rows_{start}[{r}][{c}] = {a};");
            }
        }
        self.code.insert(start, init);
        let mut puts = BTreeSet::new();
        let mut matched = BTreeSet::new();
        walk(graph, start, Moves::AcrossBlocks, |v, i| {
            if let Op::Drop { a } = i.op {
                self.omit_drop.insert(a);
                return Some(None);
            }
            let d = i.dst?;
            match i.op {
                Op::ListLen { .. } => {
                    self.code.insert(d, format!("{d} = {rows};"));
                }
                Op::Borrow {
                    part: Part::Element(index),
                    ..
                }
                | Op::ListTakeAt { index, .. } => {
                    let take = matches!(i.op, Op::ListTakeAt { .. });
                    self.code.insert(d,format!("if ((uint64_t){index} >= {rows}) rift_trap(\"list index out of range\"); {d}.data.p = _rows_{start}[{index}];"));
                    walk(graph, d, Moves::AcrossBlocks, |row, op| {
                        let dest = op.dst?;
                        match &op.op {
                            Op::FieldNumber { index, .. }
                                if f.kind(dest) == Kind::F64 && (*index as usize) < cols =>
                            {
                                self.code.insert(
                                    dest,
                                    format!("{dest} = ((double *){row}.data.p)[{index}];"),
                                );
                            }
                            Op::UpdateRecord {
                                base,
                                values,
                                positions,
                            } if take && *base == row => {
                                let mut code = format!("{dest} = {row};");
                                for (&value, &pos) in values.iter().zip(positions.iter()) {
                                    if f.kind(value) != Kind::F64 || pos as usize >= cols {
                                        return None;
                                    }
                                    let _ = write!(
                                        code,
                                        " ((double *){dest}.data.p)[{pos}] = {value};"
                                    );
                                }
                                self.code.insert(dest, code);
                                return Some(Some(dest));
                            }
                            Op::ListPutAt {
                                list,
                                index: at,
                                value,
                            } if take && *value == row && *list == v && *at == index => {
                                matched.insert(dest);
                            }
                            _ => return None,
                        }
                        Some(None)
                    })?;
                }
                Op::ListPutAt { list, .. } if list == v => {
                    puts.insert(d);
                    self.code.insert(d, String::new());
                    return Some(Some(d));
                }
                _ => return None,
            }
            Some(None)
        })?;
        if puts != matched {
            return None;
        }
        *room -= rows * cols;
        self.fixed_rows = true;
        Some(())
    }
}

// Follow every view and map lookup from a single parse site. Moves::Local
// forbids passing any of them through a block parameter, including a loop
// back edge. Thus the next execution of this site cannot see a prior tree.
// A lookup owns an ordinary Option. Its drop releases the extra reference
// to the payload before we reuse the region.
impl Plan {
    pub(super) fn read_only_json(&mut self, f: &Func) -> Option<()> {
        let (root, text) = f
            .blocks
            .iter()
            .flat_map(|b| &b.insts)
            .find_map(|i| match &i.op {
                Op::CallExtern {
                    builtin: Some(vm::Builtin::JsonParse),
                    args,
                    ..
                } => Some((i.dst?, args[0])),
                _ => None,
            })?;
        let graph = flow(f);
        walk(&graph, root, Moves::Local, |v, inst| match &inst.op {
            Op::Borrow { .. } => Some(inst.dst),
            Op::CallExtern {
                builtin: Some(vm::Builtin::MapGet),
                args,
                ..
            } if args[0] == v => Some(inst.dst),
            Op::Drop { .. } | Op::ListLen { .. } | Op::TagIs { .. } | Op::PayloadNumber { .. } => {
                Some(None)
            }
            _ => None,
        })?;
        self.json_pool = true;
        self.omit_drop.insert(root);
        self.code.insert(
            root,
            format!(
                "rift_region_reset(&_json_pool); {root} = rift_json_parse_in(&_json_pool, {text});"
            ),
        );
        Some(())
    }
}

// A record created here stays unique if all its aliases are moves and
// field borrows. Direct takes still leave Unit behind for the next drop.
impl Plan {
    fn record(&mut self, f: &Func, graph: &[Flow], root: Val) -> Option<()> {
        walk(graph, root, Moves::AcrossBlocks, |v, i| {
            match &i.op {
                Op::Drop { .. }
                | Op::FieldNumber { .. }
                | Op::Borrow {
                    part: Part::Field(_),
                    ..
                } => {}
                Op::TakeField { index, .. } => {
                    let d = i.dst?;
                    self.code.insert(d,format!("{{ RiftVal *_field = &((RiftRecord *){v}.data.p)->fields[{index}]; {d} = *_field; *_field = rift_val_unit(); }}"));
                }
                Op::UpdateRecord {
                    base,
                    values,
                    positions,
                } if *base == v => {
                    let d = i.dst?;
                    let mut code = format!("{{ RiftRecord *_r = (RiftRecord *){v}.data.p;");
                    for (&value, &pos) in values.iter().zip(positions.iter()) {
                        let k = f.kind(value);
                        if k == Kind::Value {
                            let _ = write!(code, " rift_drop(_r->fields[{pos}]);");
                        }
                        let _ = write!(code, " _r->fields[{pos}] = {};", box_expr(k, value));
                    }
                    let _ = write!(code, " {d} = {v}; }}");
                    self.code.insert(d, code);
                    return Some(Some(d));
                }
                _ => return None,
            }
            Some(None)
        })
    }
}
