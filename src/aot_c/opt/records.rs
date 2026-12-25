//! Keep the fields of a private record in C locals, with no allocation.
//! A family is every value that can hold one such record: the records made
//! here, their copies and updates, and the block parameters they reach. Each
//! value of a family has locals of its own, so a jump moves the fields as it
//! moves any other value. A use that needs the record itself (a call, a
//! return, a store in another value) keeps the whole family on the heap.
use super::lists::Flow;
use super::*;

/// The most fields of one record, and the most locals of one family.
const MAX_FIELDS: usize = 32;
const MAX_LOCALS: usize = 512;

/// The C local for one field of a value.
pub(super) fn field(v: Val, index: usize) -> String {
    format!("_field_{v}_{index}")
}

fn family(f: &Func, facts: &Facts, graph: &[Flow], root: Val, len: usize) -> Option<BTreeSet<Val>> {
    let mut seen = BTreeSet::new();
    let mut todo = vec![root];
    while let Some(v) = todo.pop() {
        if !seen.insert(v) {
            continue;
        }
        let node = &graph[v.0 as usize];
        if node.returned || seen.len() * len > MAX_LOCALS {
            return None;
        }
        match facts.def(v) {
            Some(Op::MakeRecord { fields }) if fields.len() == len => {}
            Some(Op::UpdateRecord { base: a, .. } | Op::Dup { a }) => todo.push(*a),
            None if !f.params.contains(&v) => todo.extend(&node.from),
            _ => return None,
        }
        todo.extend(&node.to);
        for inst in &node.users {
            match &inst.op {
                Op::Drop { .. }
                | Op::Field { .. }
                | Op::FieldNumber { .. }
                | Op::TakeField { .. }
                | Op::Borrow {
                    part: Part::Field(_),
                    ..
                } => {}
                Op::Dup { .. } => todo.push(inst.dst?),
                Op::UpdateRecord { base, values, .. } if *base == v && !values.contains(&v) => {
                    todo.push(inst.dst?)
                }
                _ => return None,
            }
        }
    }
    Some(seen)
}

impl Plan {
    pub(super) fn private_record(
        &mut self,
        f: &Func,
        facts: &Facts,
        graph: &[Flow],
        root: Val,
    ) -> Option<()> {
        let Op::MakeRecord { fields } = facts.def(root)? else {
            return None;
        };
        let len = fields.len();
        if self.records.contains_key(&root) || !(1..=MAX_FIELDS).contains(&len) {
            return None;
        }
        for v in family(f, facts, graph, root, len)? {
            self.records.insert(v, len);
            for i in 0..len {
                let _ = writeln!(
                    self.declarations,
                    "  RiftVal {} = rift_val_unit();",
                    field(v, i)
                );
            }
            if let Some(op) = facts.def(v) {
                self.code.insert(v, define(f, v, len, op));
            }
            for inst in &graph[v.0 as usize].users {
                if let Some(d) = inst.dst
                    && let Some(code) = read(f, d, &inst.op)
                {
                    self.code.insert(d, code);
                }
            }
        }
        Some(())
    }

    /// Gives up each field of a record that is in locals.
    pub(super) fn drop_record(&self, out: &mut String, v: Val) -> bool {
        let Some(&len) = self.records.get(&v) else {
            return false;
        };
        for i in 0..len {
            let _ = writeln!(out, "  rift_drop({});", field(v, i));
        }
        true
    }

    /// The locals that a jump moves for the block parameter `to`: the
    /// parameter itself, or the fields of its record.
    pub(in crate::aot_c) fn moved(&self, from: Val, to: Val) -> Vec<(String, String)> {
        match self.records.get(&to) {
            Some(&len) => (0..len).map(|i| (field(from, i), field(to, i))).collect(),
            None => vec![(vname(from), vname(to))],
        }
    }
}

/// The code that makes the record `d` from other values.
fn define(f: &Func, d: Val, len: usize, op: &Op) -> String {
    let mut code = String::new();
    match op {
        Op::MakeRecord { fields } => {
            for (i, &v) in fields.iter().enumerate() {
                let _ = write!(code, "{} = {}; ", field(d, i), box_expr(f.kind(v), v));
            }
        }
        Op::Dup { a } => {
            for i in 0..len {
                let _ = write!(code, "{} = rift_dup({}); ", field(d, i), field(*a, i));
            }
        }
        Op::UpdateRecord {
            base,
            values,
            positions,
        } => {
            for i in 0..len {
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
        _ => unreachable!("a family holds only made, copied and updated records"),
    }
    code
}

/// The code that reads or takes a field into `d`.
fn read(f: &Func, d: Val, op: &Op) -> Option<String> {
    Some(match *op {
        Op::Field { record, index } => {
            format!("{d} = rift_dup({});", field(record, index as usize))
        }
        Op::FieldNumber { record, index } => {
            let place = field(record, index as usize);
            format!("{d} = {};", unbox_expr(f.kind(d), &place))
        }
        Op::TakeField { record, index } => {
            let place = field(record, index as usize);
            format!("{d} = {place}; {place} = rift_val_unit();")
        }
        Op::Borrow {
            holder,
            part: Part::Field(index),
        } => format!("{d} = {};", field(holder, index as usize)),
        _ => return None,
    })
}
