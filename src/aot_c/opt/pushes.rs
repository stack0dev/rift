//! Append to a list in a loop through a pointer to the next element.
//! In such a loop the list is only appended to, asked for its length, read by a
//! built-in whose result cannot hold it, and started again as `[]`. The header of
//! the list is written before each such read and on each edge out of the loop.
//! The list can also be a field of a record in locals (`records.rs`).
use super::records::field;
use super::*;
use tir::Use;
use tir::emptied::Emptied;

/// A place that can hold the list: a value, or a field of a record in locals.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Value(Val),
    Field(Val, u16),
}

impl Place {
    fn holder(self) -> Val {
        match self {
            Place::Value(v) | Place::Field(v, _) => v,
        }
    }

    /// The same place in the block parameter that a jump moves the holder to.
    fn moved_to(self, param: Val) -> Self {
        match self {
            Place::Value(_) => Place::Value(param),
            Place::Field(_, i) => Place::Field(param, i),
        }
    }

    fn name(self) -> String {
        match self {
            Place::Value(v) => vname(v),
            Place::Field(v, i) => field(v, usize::from(i)),
        }
    }
}

/// The blocks of the loop at `header`: those that reach a jump back to it
/// without passing it. None when the entry reaches such a jump another way.
fn blocks_of_loop(facts: &Facts, header: usize) -> Option<BTreeSet<usize>> {
    let mut blocks = BTreeSet::from([header]);
    for &(from, _) in &facts.incoming[header] {
        let mut reached = BTreeSet::from([header]);
        let mut back = vec![from];
        while let Some(b) = back.pop() {
            if reached.insert(b) {
                back.extend(facts.incoming[b].iter().map(|&(p, _)| p));
            }
        }
        // The entry of the function reaches an edge into the loop.
        if !reached.contains(&0) {
            blocks.extend(reached);
        }
    }
    (blocks.len() > 1 && !blocks.contains(&0)).then_some(blocks)
}

/// The uses of one list in a loop.
#[derive(Default)]
struct Appends<'a> {
    pushes: Vec<&'a Inst>,
    lengths: Vec<&'a Inst>,
    /// The results of the built-ins that read the list through its header.
    reads: Vec<Val>,
    /// Where the list is given up and an empty one takes its place.
    resets: Vec<&'a Emptied>,
    /// Values put in the field that holds the list. Each must be the list
    /// itself: any other gives up the list while the pointers are in use.
    put_back: Vec<Val>,
}

impl Plan {
    pub(super) fn pushes(&mut self, f: &Func, facts: &Facts) {
        let has_push = |b: &tir::Block| b.insts.iter().any(|i| matches!(i.op, Op::ListPush { .. }));
        if !f.blocks.iter().any(has_push) {
            return;
        }
        let mut loops = (0..f.blocks.len())
            .filter_map(|h| Some((h, blocks_of_loop(facts, h)?)))
            .filter(|(_, blocks)| blocks.iter().any(|&b| has_push(&f.blocks[b])))
            .collect::<Vec<_>>();
        let emptied = (self.emptied_lists(f, facts).into_iter())
            .map(|e| ((e.block, e.dropped), e))
            .collect();
        // The widest loop first: it writes the header least often.
        loops.sort_by_key(|(_, blocks)| std::cmp::Reverse(blocks.len()));
        for (header, blocks) in &loops {
            for &param in &f.blocks[*header].params {
                let places = match self.layout.records.get(&param) {
                    Some(fields) => (0..fields.len() as u16)
                        .map(|i| Place::Field(param, i))
                        .collect(),
                    None if f.kind(param) == Kind::Value => vec![Place::Value(param)],
                    None => continue,
                };
                for place in places {
                    if let Some(appends) = self.appends(f, facts, *header, blocks, place, &emptied)
                    {
                        self.append_by_pointer(f, facts, *header, blocks, place, &appends);
                    }
                }
            }
        }
    }

    /// Follows the list from `start`, a place in the header's parameters,
    /// through the loop. A use that reads an element, shares the list, or
    /// gives it up refuses it, and so does a place that another list reaches.
    fn appends<'a>(
        &self,
        f: &'a Func,
        facts: &Facts,
        header: usize,
        blocks: &BTreeSet<usize>,
        start: Place,
        emptied: &'a BTreeMap<(usize, usize), Emptied>,
    ) -> Option<Appends<'a>> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![start];
        let mut found = Appends::default();
        while let Some(place) = todo.pop() {
            if !seen.insert(place) {
                continue;
            }
            for &b in blocks {
                let block = &f.blocks[b];
                for (at, inst) in block.insts.iter().enumerate() {
                    if let Some(e) = emptied.get(&(b, at))
                        && place == Place::Value(e.old)
                    {
                        found.resets.push(e);
                        todo.push(Place::Value(e.new));
                        continue;
                    }
                    todo.extend(self.next_place(f, inst, place, &mut found)?);
                }
                for t in block.end.each_target() {
                    let to = t.block.0 as usize;
                    let params = &f.blocks[to].params;
                    for (&a, &p) in t.args.iter().zip(params) {
                        if a == place.holder() && blocks.contains(&to) {
                            todo.push(place.moved_to(p));
                        }
                    }
                }
            }
        }
        let is_list = |v: &Val| seen.contains(&Place::Value(*v));
        if found.pushes.is_empty() || !found.put_back.iter().all(is_list) {
            return None;
        }
        let kind = f.kind(pushed(found.pushes[0]));
        if found.pushes.iter().any(|i| f.kind(pushed(i)) != kind) {
            return None;
        }
        // The elements of any other list are given up, or it does not keep its memory.
        if !found.resets.is_empty() && element_of(kind).0 != "uint64_t" {
            return None;
        }
        // One parameter of a block holds the list, and every jump inside the
        // loop passes the list to it.
        for &b in blocks {
            let mut held = seen
                .iter()
                .filter(|p| f.blocks[b].params.contains(&p.holder()));
            let Some(place) = held.next() else { continue };
            if held.next().is_some() || (b == header && *place != start) {
                return None;
            }
            let at = f.blocks[b]
                .params
                .iter()
                .position(|&p| p == place.holder())?;
            let inside = facts.incoming[b].iter().filter(|(p, _)| blocks.contains(p));
            for (_, t) in inside {
                if !seen.contains(&place.moved_to(t.args[at])) {
                    return None;
                }
            }
        }
        Some(found)
    }

    /// Another place that holds the list after an instruction that uses it
    /// at `place`, or `Some(None)` when there is none. None refuses the list.
    fn next_place<'a>(
        &self,
        f: &Func,
        inst: &'a Inst,
        place: Place,
        found: &mut Appends<'a>,
    ) -> Option<Option<Place>> {
        let holder = place.holder();
        let (mut used, mut taken) = (false, false);
        inst.op.each_operand(|v, how| {
            used |= v == holder;
            taken |= v == holder && how != Use::Borrow;
        });
        if !used {
            return Some(None);
        }
        let replaced = inst.dst.is_some_and(|d| self.code.contains_key(&d));
        match (place, &inst.op) {
            (Place::Value(v), Op::ListPush { list, value })
                if *list == v && *value != v && !replaced =>
            {
                found.pushes.push(inst);
                Some(Some(Place::Value(inst.dst?)))
            }
            (Place::Value(_), Op::ListLen { .. }) if !replaced => {
                found.lengths.push(inst);
                Some(None)
            }
            (Place::Value(_), Op::CallExtern { builtin, .. }) if !taken && !replaced => {
                let d = inst.dst?;
                let text = matches!(
                    builtin,
                    Some(vm::Builtin::TextOfCodes | vm::Builtin::TextJoin)
                );
                if !text && f.kind(d) == Kind::Value {
                    return None;
                }
                found.reads.push(d);
                Some(None)
            }
            // `records.rs` moves the list between these places by name.
            (
                Place::Value(v),
                Op::UpdateRecord {
                    base,
                    values,
                    positions,
                },
            ) if *base != v => {
                let d = inst.dst.filter(|d| self.layout.records.contains_key(d))?;
                let at = values.iter().position(|&x| x == v)?;
                Some(Some(Place::Field(d, positions[at])))
            }
            (
                Place::Field(_, i),
                Op::UpdateRecord {
                    values, positions, ..
                },
            ) => {
                let mut put = values.iter().zip(positions.iter());
                match put.find(|&(_, &at)| at == i) {
                    Some((&value, _)) => {
                        found.put_back.push(value);
                        Some(None)
                    }
                    None => Some(Some(Place::Field(inst.dst?, i))),
                }
            }
            (
                Place::Field(_, i),
                Op::TakeField { index, .. }
                | Op::Borrow {
                    part: Part::Field(index),
                    ..
                },
            ) if *index == i => Some(Some(Place::Value(inst.dst?))),
            (
                Place::Field(_, i),
                Op::TakeField { index, .. }
                | Op::Field { index, .. }
                | Op::FieldNumber { index, .. }
                | Op::Borrow {
                    part: Part::Field(index),
                    ..
                },
            ) if *index != i => Some(None),
            _ => None,
        }
    }

    fn append_by_pointer(
        &mut self,
        f: &Func,
        facts: &Facts,
        header: usize,
        blocks: &BTreeSet<usize>,
        start: Place,
        appends: &Appends,
    ) {
        let kind = f.kind(pushed(appends.pushes[0]));
        let (element, list_kind) = element_of(kind);
        let n = self.appended;
        self.appended += 1;
        let _ = writeln!(
            self.declarations,
            "  RiftList *_list_{n} = NULL; {element} *_next_{n} = NULL, *_end_{n} = NULL;"
        );
        // Another list (shared, or of another kind) leaves both pointers
        // null, so each append and each length goes through the runtime.
        let load = |list: &str| {
            format!(
                "_list_{n} = (RiftList *){list}.data.p; _next_{n} = _end_{n} = NULL; \
                 if ({list}.tag == RK_LIST && _list_{n} && _list_{n}->kind == {list_kind} && rift_count(_list_{n}) == 1) {{ \
                 _next_{n} = ({element} *)_list_{n}->data + _list_{n}->len; _end_{n} = ({element} *)_list_{n}->data + _list_{n}->cap; }}"
            )
        };
        let store =
            format!("if (_next_{n}) _list_{n}->len = _next_{n} - ({element} *)_list_{n}->data;");
        for inst in &appends.pushes {
            let (Some(d), Op::ListPush { list, value }) = (inst.dst, &inst.op) else {
                unreachable!("only appends are kept");
            };
            let word = if element == "uint64_t" {
                list_word_in(kind, *value)
            } else {
                vname(*value)
            };
            self.code.insert(
                d,
                format!(
                    "if (__builtin_expect(_next_{n} != _end_{n}, 1)) {{ *_next_{n}++ = {word}; {d} = {list}; }} \
                     else {{ {store} {} {} }}",
                    push_call(f, d, *list, *value),
                    load(&vname(d))
                ),
            );
        }
        for inst in &appends.lengths {
            let (Some(d), Op::ListLen { list }) = (inst.dst, &inst.op) else {
                unreachable!("only lengths are kept");
            };
            self.code.insert(
                d,
                format!(
                    "{d} = _next_{n} ? _next_{n} - ({element} *)_list_{n}->data : rift_list_len({list});"
                ),
            );
        }
        for &d in &appends.reads {
            self.stores.insert(d, store.clone());
        }
        for e in &appends.resets {
            let (old, new) = (e.old, e.new);
            // As `rift_list_emptied`, with the kind of the list kept.
            self.emptied.insert(
                (e.block, e.dropped),
                format!(
                    "if (_next_{n} && _list_{n}->cap <= 64) {{ _next_{n} = ({element} *)_list_{n}->data; {new} = {old}; }} \
                     else {{ {store} {new} = rift_list_emptied({old}); {} }}",
                    load(&vname(new))
                ),
            );
            self.code.insert(new, String::new());
        }
        let entry = load(&start.name());
        for &(from, _) in &facts.incoming[header] {
            if !blocks.contains(&from) {
                let edge = self.edges.entry((from, header)).or_default();
                let _ = write!(edge.after, "{entry} ");
            }
        }
        for &from in blocks {
            let outside = f.blocks[from].end.each_target();
            let outside: BTreeSet<_> = outside.map(|t| t.block.0 as usize).collect();
            for to in outside.difference(blocks) {
                let edge = self.edges.entry((from, *to)).or_default();
                let _ = write!(edge.before, "{store} ");
            }
        }
    }
}

/// The C type of an element of a list of this kind of value, and the kind of the list.
fn element_of(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Value => ("RiftVal", "LK_VAL"),
        Kind::Bool => ("bool", "LK_BOOL"),
        _ if is_byte_kind(kind) => ("uint8_t", "LK_U8"),
        _ => ("uint64_t", list_kind_of(kind)),
    }
}

fn pushed(inst: &Inst) -> Val {
    match inst.op {
        Op::ListPush { value, .. } => value,
        _ => unreachable!("only appends are kept"),
    }
}
