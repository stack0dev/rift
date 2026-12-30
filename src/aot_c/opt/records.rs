//! Keep a private record or case in C locals, with no allocation.
//! A family is every value that can hold one such record or case: those made here, those
//! that a call returns in parts (`returns.rs`), their copies and updates, and the block
//! parameters they reach. Each value of a family has locals of its own, so a jump moves
//! the parts as it moves any other value. A call that only reads the value gets it from this
//! function's stack (`lent.rs`). A use that needs the value itself (any other argument, a
//! store in another value) keeps the whole family on the heap.
use super::lists::Flow;
use super::returns::{Calls, Counts, Fields, Shape, most};
use super::*;

/// The most fields of one record, and the most locals of one family.
const MAX_FIELDS: usize = 32;
const MAX_LOCALS: usize = 512;

/// The C local for one field of a value.
pub(super) fn field(v: Val, index: usize) -> String {
    format!("_field_{v}_{index}")
}

/// Where the parts of a case are: the C local of its tag, and one for each value.
#[derive(Clone)]
struct CaseAt {
    base: String,
    values: usize,
}

impl CaseAt {
    fn tag(&self) -> String {
        format!("{}_tag", self.base)
    }

    fn value(&self, index: usize) -> String {
        format!("{}_{index}", self.base)
    }

    /// The locals of the tag and of each value.
    fn parts(&self) -> Vec<Local> {
        let tag = Local {
            name: self.tag(),
            tag: true,
        };
        let values = (0..self.values).map(|i| Local {
            name: self.value(i),
            tag: false,
        });
        std::iter::once(tag).chain(values).collect()
    }

    /// The value at `index`, or `()` when no case of the family has so many.
    fn value_or_unit(&self, index: usize) -> String {
        if index < self.values {
            self.value(index)
        } else {
            "rift_val_unit()".into()
        }
    }
}

/// One C local that holds a part of a value: a tag, or a `RiftVal`.
pub(super) struct Local {
    pub(super) name: String,
    pub(super) tag: bool,
}

impl Local {
    pub(super) fn c_type(&self) -> &'static str {
        if self.tag { "int64_t" } else { "RiftVal" }
    }
}

/// Each part with its place in the C struct `_parts` that returns it.
fn in_struct(parts: Vec<Local>) -> impl Iterator<Item = (String, String)> {
    let mut values = 0..;
    parts.into_iter().map(move |part| {
        let place = if part.tag {
            "_parts.tag".into()
        } else {
            format!("_parts.values[{}]", values.next().unwrap())
        };
        (part.name, place)
    })
}

/// The values of a function that are kept in locals.
#[derive(Default)]
pub(super) struct Layout {
    /// Each record in locals. A field that is itself a case in locals has the number of
    /// values of each of its cases.
    pub(super) records: BTreeMap<Val, Fields>,
    /// Each case in locals.
    cases: BTreeMap<Val, Values>,
    /// The reads of a field or a case's value after which its holder is given up. Such a
    /// read moves the part and adds no reference.
    last_reads: BTreeSet<Val>,
}

/// The values of a case in locals.
#[derive(Clone, Default)]
struct Values {
    /// How many values of each case are made. A case that nothing makes has none.
    counts: Vec<u8>,
    /// The number of locals: the most values that one case has or a read asks for.
    locals: usize,
}

impl Values {
    /// Adds the cases that `counts` has.
    fn add(&mut self, counts: &[u8]) {
        if self.counts.len() < counts.len() {
            self.counts.resize(counts.len(), 0);
        }
        for (to, &n) in self.counts.iter_mut().zip(counts) {
            *to = (*to).max(n);
            self.locals = self.locals.max(usize::from(n));
        }
    }
}

/// The values that a value of a family comes from and goes to.
struct Family<'a> {
    f: &'a Func,
    facts: &'a Facts<'a>,
    graph: &'a [Flow<'a>],
    calls: &'a Calls,
    /// How the function returns its result, when it returns it in parts.
    own: Option<&'a Shape>,
}

impl Family<'_> {
    fn is_param(&self, v: Val) -> bool {
        self.f.params.contains(&v)
    }

    /// Whether the instruction, a use of `v`, only reads the value while it runs, so that
    /// `v` can be on the stack of this function.
    fn lends(&self, v: Val, inst: &Inst) -> bool {
        match &inst.op {
            Op::CompareValue { .. } => true,
            Op::Call { func, args, .. } => {
                let mut places = (0..args.len()).filter(|&i| args[i] == v);
                inst.dst.is_some() && places.all(|i| self.calls.lent.contains(&(*func, i)))
            }
            _ => false,
        }
    }

    /// The family of the record `root` of `len` fields, and what each field holds.
    fn record(&self, root: Val, len: usize) -> Option<(BTreeSet<Val>, Fields)> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![root];
        // How the calls that give the record, and this function's returns, hold it.
        let mut shapes = Vec::new();
        let (mut updated, mut lent, mut borrowed) = (false, false, BTreeSet::new());
        while let Some(v) = todo.pop() {
            if !seen.insert(v) {
                continue;
            }
            let node = &self.graph[v.0 as usize];
            if seen.len() * len > MAX_LOCALS {
                return None;
            }
            if node.returned {
                shapes.push(self.own?);
            }
            match self.facts.def(v) {
                Some(Op::MakeRecord { fields }) if fields.len() == len => {}
                Some(Op::UpdateRecord { base: a, .. } | Op::Dup { a }) => todo.push(*a),
                Some(Op::Call { func, .. }) => shapes.push(self.calls.shapes.get(func)?),
                None if !self.is_param(v) => todo.extend(&node.from),
                _ => return None,
            }
            todo.extend(&node.to);
            for inst in &node.users {
                match &inst.op {
                    Op::Drop { .. }
                    | Op::Field { .. }
                    | Op::FieldNumber { .. }
                    | Op::TakeField { .. } => {}
                    Op::Borrow {
                        part: Part::Field(index),
                        ..
                    } => {
                        borrowed.insert(usize::from(*index));
                    }
                    Op::Dup { .. } => todo.push(inst.dst?),
                    Op::UpdateRecord { base, values, .. } if *base == v && !values.contains(&v) => {
                        updated = true;
                        todo.push(inst.dst?)
                    }
                    _ if len <= lent::MAX_PARTS && self.lends(v, inst) => lent = true,
                    _ => return None,
                }
            }
        }
        let fields = match shapes.first() {
            None => vec![None; len],
            Some(Shape::Record(fields)) if fields.len() == len => fields.clone(),
            Some(_) => return None,
        };
        let same = |shape: &&Shape| matches!(shape, Shape::Record(held) if *held == fields);
        if !shapes.iter().all(same) {
            return None;
        }
        // A case in a field has no value to lend, and no update writes one.
        let cases = || (0..len).filter(|&i| fields[i].is_some());
        if cases().any(|i| updated || lent || borrowed.contains(&i)) {
            return None;
        }
        Some((seen, fields))
    }

    /// The family of the case `root`, and its values. None when no case of it has a value:
    /// such a family allocates nothing.
    fn case(&self, root: Val, records: &BTreeMap<Val, Fields>) -> Option<(BTreeSet<Val>, Values)> {
        let held = |record: &Val, index: u16| records.get(record)?[usize::from(index)].as_ref();
        let mut seen = BTreeSet::new();
        let mut todo = vec![root];
        let (mut values, mut lent) = (Values::default(), false);
        while let Some(v) = todo.pop() {
            if !seen.insert(v) {
                continue;
            }
            let node = &self.graph[v.0 as usize];
            if node.returned {
                let Some(Shape::Case(counts)) = self.own else {
                    return None;
                };
                values.add(counts);
            }
            match self.facts.def(v) {
                Some(Op::MakeVariant { tag, values: made }) => {
                    let mut counts = vec![0; usize::from(*tag) + 1];
                    counts[usize::from(*tag)] = u8::try_from(made.len()).ok()?;
                    values.add(&counts);
                }
                Some(Op::Dup { a }) => todo.push(*a),
                Some(Op::Call { func, .. }) => {
                    let Some(Shape::Case(counts)) = self.calls.shapes.get(func) else {
                        return None;
                    };
                    values.add(counts);
                }
                Some(Op::Field { record, index } | Op::TakeField { record, index }) => {
                    values.add(held(record, *index)?);
                }
                None if !self.is_param(v) => todo.extend(&node.from),
                _ => return None,
            }
            todo.extend(&node.to);
            for inst in &node.users {
                match &inst.op {
                    Op::Drop { .. }
                    | Op::TagIs { .. }
                    | Op::ErrMade { .. }
                    | Op::ErrPassed { .. } => {}
                    Op::Payload { index, .. }
                    | Op::PayloadNumber { index, .. }
                    | Op::Borrow {
                        part: Part::Payload(index),
                        ..
                    } => values.locals = values.locals.max(usize::from(*index) + 1),
                    Op::Dup { .. } => todo.push(inst.dst?),
                    Op::MakeRecord { fields } => {
                        let record = records.get(&inst.dst?)?;
                        if (fields.iter().zip(record)).any(|(&x, held)| x == v && held.is_none()) {
                            return None;
                        }
                    }
                    _ if self.lends(v, inst) => lent = true,
                    _ => return None,
                }
            }
            let most = if lent { lent::MAX_PARTS } else { MAX_FIELDS };
            if values.locals > most || seen.len() * (values.locals + 1) > MAX_LOCALS {
                return None;
            }
        }
        (values.locals > 0).then_some((seen, values))
    }
}

impl Layout {
    pub(super) fn of(
        f: &Func,
        facts: &Facts,
        graph: &[Flow],
        calls: &Calls,
        own: Option<&Shape>,
    ) -> Self {
        let mut layout = Self::default();
        let family = Family {
            f,
            facts,
            graph,
            calls,
            own,
        };
        let insts = || f.blocks.iter().flat_map(|b| &b.insts);
        for inst in insts() {
            let Some(d) = inst.dst else { continue };
            let len = match &inst.op {
                Op::MakeRecord { fields } => fields.len(),
                Op::Call { func, .. } => match calls.shapes.get(func) {
                    Some(Shape::Record(fields)) => fields.len(),
                    _ => continue,
                },
                _ => continue,
            };
            if !layout.records.contains_key(&d)
                && (1..=MAX_FIELDS).contains(&len)
                && let Some((values, fields)) = family.record(d, len)
            {
                (layout.records).extend(values.into_iter().map(|v| (v, fields.clone())));
            }
        }
        for inst in insts() {
            let Some(d) = inst.dst else { continue };
            let starts = matches!(
                inst.op,
                Op::MakeVariant { .. } | Op::Call { .. } | Op::Field { .. } | Op::TakeField { .. }
            );
            if starts
                && !layout.cases.contains_key(&d)
                && let Some((family, values)) = family.case(d, &layout.records)
            {
                (layout.cases).extend(family.into_iter().map(|v| (v, values.clone())));
            }
        }
        if !layout.is_empty() {
            layout.find_last_reads(f);
        }
        layout
    }

    pub(super) fn is_empty(&self) -> bool {
        self.records.is_empty() && self.cases.is_empty()
    }

    pub(super) fn has(&self, v: Val) -> bool {
        self.records.contains_key(&v) || self.cases.contains_key(&v)
    }

    /// Finds the reads of a part that nothing uses again before its holder is given up in
    /// the same block. No value may be borrowed from the holder.
    fn find_last_reads(&mut self, f: &Func) {
        let insts = || f.blocks.iter().flat_map(|b| &b.insts);
        let lends: BTreeSet<Val> = insts()
            .filter_map(|i| match i.op {
                Op::Borrow { holder, .. } => Some(holder),
                _ => None,
            })
            .collect();
        for block in &f.blocks {
            for (at, inst) in block.insts.iter().enumerate() {
                let Op::Drop { a: holder } = inst.op else {
                    continue;
                };
                if !self.has(holder) || lends.contains(&holder) {
                    continue;
                }
                let mut read = BTreeSet::new();
                for inst in block.insts[..at].iter().rev() {
                    let mut uses = false;
                    inst.op.each_operand(|v, _| uses |= v == holder);
                    match inst.op {
                        _ if inst.dst == Some(holder) => break,
                        _ if !uses => {}
                        Op::Field { index, .. } | Op::Payload { index, .. } => {
                            if read.insert(index) {
                                self.last_reads.extend(inst.dst);
                            }
                        }
                        Op::FieldNumber { index, .. } | Op::PayloadNumber { index, .. } => {
                            read.insert(index);
                        }
                        Op::TagIs { .. } => {}
                        _ => break,
                    }
                }
            }
        }
    }

    /// The case that `v` is, in locals.
    fn case(&self, v: Val) -> Option<CaseAt> {
        Some(CaseAt {
            base: format!("_case_{v}"),
            values: self.cases.get(&v)?.locals,
        })
    }

    /// The case that a field of the record `v` is, and the number of values of each case.
    fn case_in(&self, v: Val, index: usize) -> Option<(CaseAt, &Counts)> {
        let counts = self.records.get(&v)?[index].as_ref()?;
        let at = CaseAt {
            base: field(v, index),
            values: most(counts),
        };
        Some((at, counts))
    }

    /// The C locals that hold `v`, in the order in which a function returns them. None for
    /// a value that is not in locals.
    pub(super) fn parts(&self, v: Val) -> Option<Vec<Local>> {
        if let Some(at) = self.case(v) {
            return Some(at.parts());
        }
        let whole = |i| {
            vec![Local {
                name: field(v, i),
                tag: false,
            }]
        };
        let fields = 0..self.records.get(&v)?.len();
        let parts = fields.flat_map(|i| match self.case_in(v, i) {
            Some((at, _)) => at.parts(),
            None => whole(i),
        });
        Some(parts.collect())
    }

    pub(super) fn declarations(&self) -> String {
        let mut out = String::new();
        for &v in self.records.keys().chain(self.cases.keys()) {
            for part in self.parts(v).into_iter().flatten() {
                let zero = if part.tag { "0" } else { "rift_val_unit()" };
                let _ = writeln!(out, "  {} {} = {zero};", part.c_type(), part.name);
            }
        }
        out
    }

    /// The code of an instruction that makes, copies, reads, or lends a value in locals.
    pub(super) fn code(&self, f: &Func, inst: &Inst, calls: &Calls) -> Option<String> {
        let d = inst.dst?;
        self.define(f, d, &inst.op, calls)
            .or_else(|| self.read(f, d, &inst.op))
            .or_else(|| self.lend(d, &inst.op))
    }

    /// The code of a call or a comparison with an operand in locals, whose result is not.
    fn lend(&self, d: Val, op: &Op) -> Option<String> {
        let mut code = String::from("{ ");
        match op {
            Op::Call {
                func, args, proved, ..
            } if args.iter().any(|&v| self.has(v)) => {
                let args = self.operands(&mut code, args);
                let _ = write!(code, "{d} = {}({proved}{args}); }}", fn_cname(*func));
            }
            Op::CompareValue { rel, a, b } if self.has(*a) || self.has(*b) => {
                let not = if matches!(rel, Rel::Ne) { "!" } else { "" };
                let (a, b) = (
                    self.operand(&mut code, 0, *a),
                    self.operand(&mut code, 1, *b),
                );
                let _ = write!(code, "{d} = {not}rift_val_eq({a}, {b}); }}");
            }
            _ => return None,
        }
        Some(code)
    }

    /// The arguments of a call, each after a comma.
    fn operands(&self, code: &mut String, args: &[Val]) -> String {
        (args.iter().enumerate())
            .map(|(i, &v)| format!(", {}", self.operand(code, i, v)))
            .collect()
    }

    /// The operand `v` at position `at`. One in locals is first given memory on the stack,
    /// in `code`.
    fn operand(&self, code: &mut String, at: usize, v: Val) -> String {
        let Some(parts) = self.parts(v) else {
            return vname(v);
        };
        let values: Vec<_> = (parts.iter().filter(|p| !p.tag))
            .map(|p| p.name.as_str())
            .collect();
        let n = values.len();
        let values = format!("(const RiftVal[]){{ {} }}", values.join(", "));
        let _ = write!(code, "RIFT_LENT(_lent_{at}, {n}); ");
        match self.cases.get(&v) {
            Some(Values { counts, .. }) => {
                let (tag, counts) = (&parts[0].name, returns::counts_text(counts));
                format!("rift_case_in(&_lent_{at}, {tag}, {values}, {n}, {counts})")
            }
            None => format!("rift_record_in(&_lent_{at}, {values}, {n})"),
        }
    }

    /// The code that makes the record or the case `d` from other values.
    fn define(&self, f: &Func, d: Val, op: &Op, calls: &Calls) -> Option<String> {
        let mut code = String::new();
        match op {
            Op::MakeRecord { fields } if self.records.contains_key(&d) => {
                for (i, &v) in fields.iter().enumerate() {
                    match self.case_in(d, i) {
                        Some((to, _)) => self.put_case(&mut code, &to, v),
                        None => {
                            let _ = write!(code, "{} = {}; ", field(d, i), box_expr(f.kind(v), v));
                        }
                    }
                }
            }
            Op::MakeVariant { tag, values } => {
                let to = self.case(d)?;
                let _ = write!(code, "{} = {tag}; ", to.tag());
                for i in 0..to.values {
                    let value = values
                        .get(i)
                        .map_or_else(|| "rift_val_unit()".into(), |&v| box_expr(f.kind(v), v));
                    let _ = write!(code, "{} = {value}; ", to.value(i));
                }
            }
            Op::Dup { a } => {
                for (to, from) in self.parts(d)?.iter().zip(self.parts(*a)?) {
                    let _ = if to.tag {
                        write!(code, "{} = {}; ", to.name, from.name)
                    } else {
                        write!(code, "{} = rift_dup({}); ", to.name, from.name)
                    };
                }
            }
            Op::UpdateRecord {
                base,
                values,
                positions,
            } => {
                for i in 0..self.records.get(&d)?.len() {
                    let _ = write!(code, "{} = {}; ", field(d, i), field(*base, i));
                }
                for (&v, &at) in values.iter().zip(positions.iter()) {
                    let place = field(d, at as usize);
                    // A number replaces a number, which needs no drop.
                    if f.kind(v) == Kind::Value {
                        let _ = write!(code, "rift_drop({place}); ");
                    }
                    let _ = write!(code, "{place} = {}; ", box_expr(f.kind(v), v));
                }
            }
            Op::Call {
                func, args, proved, ..
            } => {
                let parts = self.parts(d)?;
                let shape = calls.shapes.get(func)?;
                code.push_str("{ ");
                let args = self.operands(&mut code, args);
                let _ = write!(
                    code,
                    "{} _parts = {}({proved}{args}); ",
                    shape.c_type(),
                    returns::name(&fn_cname(*func))
                );
                for (name, place) in in_struct(parts) {
                    let _ = write!(code, "{name} = {place}; ");
                }
                code.push('}');
            }
            _ => return None,
        }
        Some(code)
    }

    /// Writes the case `v` to the locals `to`, from its own locals or from the heap.
    fn put_case(&self, code: &mut String, to: &CaseAt, v: Val) {
        match self.case(v) {
            Some(from) => {
                let _ = write!(code, "{} = {}; ", to.tag(), from.tag());
                for i in 0..to.values {
                    let _ = write!(code, "{} = {}; ", to.value(i), from.value_or_unit(i));
                }
            }
            None => {
                let _ = write!(code, "{{ RiftVal _open[{}]; ", to.values);
                let _ = write!(
                    code,
                    "{} = rift_case_open({v}, _open, {}); ",
                    to.tag(),
                    to.values
                );
                for i in 0..to.values {
                    let _ = write!(code, "{} = _open[{i}]; ", to.value(i));
                }
                code.push_str("} ");
            }
        }
    }

    /// The code that reads or takes a field or a case's value into `d`.
    fn read(&self, f: &Func, d: Val, op: &Op) -> Option<String> {
        // Reads the part at `place`: moves it when this is the last read, else adds a
        // reference.
        let taken = matches!(op, Op::TakeField { .. }) || self.last_reads.contains(&d);
        let part = |to: &str, place: &str| {
            if taken {
                format!("{to} = {place}; {place} = rift_val_unit(); ")
            } else {
                format!("{to} = rift_dup({place}); ")
            }
        };
        Some(match op {
            Op::Field { record, index } | Op::TakeField { record, index } => {
                let index = usize::from(*index);
                self.records.get(record)?;
                let Some((from, counts)) = self.case_in(*record, index) else {
                    return Some(part(&vname(d), &field(*record, index)));
                };
                let mut code = String::new();
                if let Some(to) = self.case(d) {
                    let _ = write!(code, "{} = {}; ", to.tag(), from.tag());
                    for i in 0..to.values {
                        if i < from.values {
                            code.push_str(&part(&to.value(i), &from.value(i)));
                        } else {
                            let _ = write!(code, "{} = rift_val_unit(); ", to.value(i));
                        }
                    }
                } else {
                    let _ = write!(code, "{{ RiftVal _close[{}]; ", from.values);
                    for i in 0..from.values {
                        code.push_str(&part(&format!("_close[{i}]"), &from.value(i)));
                    }
                    let whole = returns::close_case(&from.tag(), "_close", counts);
                    let _ = write!(code, "{d} = {whole}; }}");
                }
                code
            }
            Op::FieldNumber { record, index } => {
                self.records.get(record)?;
                let place = field(*record, usize::from(*index));
                format!("{d} = {};", unbox_expr(f.kind(d), &place))
            }
            Op::Borrow {
                holder,
                part: Part::Field(index),
            } => {
                self.records.get(holder)?;
                format!("{d} = {};", field(*holder, usize::from(*index)))
            }
            Op::TagIs { a, tag } => format!("{d} = ({} == {tag});", self.case(*a)?.tag()),
            Op::Payload { a, index } => part(&vname(d), &self.case(*a)?.value(usize::from(*index))),
            Op::PayloadNumber { a, index } => {
                let place = self.case(*a)?.value(usize::from(*index));
                format!("{d} = {};", unbox_expr(f.kind(d), &place))
            }
            Op::Borrow {
                holder,
                part: Part::Payload(index),
            } => format!("{d} = {};", self.case(*holder)?.value(usize::from(*index))),
            _ => return None,
        })
    }

    /// The statements that return `v` in the parts of `shape`.
    pub(super) fn returned(&self, v: Val, shape: &Shape) -> String {
        let mut code = format!("  {{ {} _parts; _parts.tag = 0; ", shape.c_type());
        match shape {
            Shape::Case(counts) => {
                let n = most(counts);
                match self.case(v) {
                    Some(from) => {
                        let _ = write!(code, "_parts.tag = {}; ", from.tag());
                        for i in 0..n {
                            let value = from.value_or_unit(i);
                            let _ = write!(code, "_parts.values[{i}] = {value}; ");
                        }
                    }
                    None => {
                        let _ = write!(
                            code,
                            "_parts.tag = rift_case_open({v}, _parts.values, {n}); "
                        );
                    }
                }
            }
            Shape::Record(fields) => match self.parts(v) {
                Some(parts) => {
                    for (name, place) in in_struct(parts) {
                        let _ = write!(code, "{place} = {name}; ");
                    }
                }
                None => {
                    let n = fields.len();
                    let _ = write!(
                        code,
                        "RiftVal _fields[{n}]; rift_record_open({v}, _fields, {n}); "
                    );
                    let mut next = 0;
                    for (i, held) in fields.iter().enumerate() {
                        match held {
                            Some(counts) => {
                                let n = most(counts);
                                let _ = write!(
                                    code,
                                    "_parts.tag = rift_case_open(_fields[{i}], &_parts.values[{next}], {n}); "
                                );
                                next += n;
                            }
                            None => {
                                let _ = write!(code, "_parts.values[{next}] = _fields[{i}]; ");
                                next += 1;
                            }
                        }
                    }
                }
            },
        }
        code.push_str("return _parts; }\n");
        code
    }
}

impl Plan {
    /// Keeps the private records and cases of the function in locals.
    pub(super) fn parts(&mut self, f: &Func, facts: &Facts, calls: &Calls) {
        let may_have = |inst: &Inst| {
            matches!(inst.op, Op::MakeRecord { .. } | Op::MakeVariant { .. })
                || matches!(&inst.op, Op::Call { func, .. } if calls.shapes.contains_key(func))
        };
        if !f.blocks.iter().flat_map(|b| &b.insts).any(may_have) {
            return;
        }
        let graph = super::lists::flow(f);
        self.layout = Layout::of(f, facts, &graph, calls, self.returns.as_ref());
        self.declarations.push_str(&self.layout.declarations());
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            if let Some(code) = self.layout.code(f, inst, calls) {
                self.code.insert(inst.dst.unwrap(), code);
            }
        }
    }

    /// Gives up each part of a value that is in locals.
    pub(super) fn drop_parts(&self, out: &mut String, v: Val) -> bool {
        let Some(parts) = self.layout.parts(v) else {
            return false;
        };
        for part in parts.iter().filter(|p| !p.tag) {
            let _ = writeln!(out, "  rift_drop({});", part.name);
        }
        true
    }

    /// The locals that a jump moves for the block parameter `to`, with their types: the
    /// parameter itself, or its parts.
    pub(in crate::aot_c) fn moved(
        &self,
        f: &Func,
        from: Val,
        to: Val,
    ) -> Vec<(String, String, &'static str)> {
        match (self.layout.parts(from), self.layout.parts(to)) {
            (Some(from), Some(to)) => (from.into_iter().zip(to))
                .map(|(from, to)| (from.name, to.name.clone(), to.c_type()))
                .collect(),
            _ => vec![(vname(from), vname(to), c_type_of_kind(f.kind(to)))],
        }
    }
}
