//! Return a record or a case in parts, with no allocation.
//!
//! `fn number(inout p: Parser) -> Result<I64, Text>` returns a pair of its result and the
//! new `p`, and the result is a case with one value. On the heap that is two allocations
//! for each call, which the caller takes apart at once. Here such a function returns a C
//! struct with the tag of the case and the values, and the caller keeps them in locals
//! (`records.rs`).
//!
//! The type of the function says how it returns (`Shape`), and `find` says which
//! functions do: those that make their result, called where the result is only read. A
//! function that returns in parts has its code under the name `name` gives. Under its own
//! name it is a function that calls that code and makes the value, for a caller that needs
//! the value itself, a `spawn`, and a function value.
use super::records::Layout;
use super::*;
use crate::check::Ty;

/// The number of values of each case of a union, by the tag of the case.
pub(super) type Counts = Box<[u8]>;

/// The fields of a record. One that is a case in parts itself has the number of values of
/// each of its cases.
pub(super) type Fields = Vec<Option<Counts>>;

/// The most fields of a record, and the most values of a case, returned in parts.
const MAX_FIELDS: usize = 6;
const MAX_VALUES: usize = 3;
const MAX_CASES: usize = 64;

/// The most rounds in which `find` leaves functions out. Any answer is right, so the
/// bound only keeps the work in proportion to the program.
const ROUNDS: usize = 8;

/// The parts in which a function returns its result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::aot_c) enum Shape {
    /// A record. At most one of its fields is a case in parts.
    Record(Fields),
    /// A case of a union with these numbers of values.
    Case(Counts),
}

pub(super) type Shapes = BTreeMap<SymbolId, Shape>;

/// What the calls of a program pass and return without an allocation.
#[derive(Default)]
pub(in crate::aot_c) struct Calls {
    /// How each function that returns its result in parts does.
    pub(in crate::aot_c) shapes: Shapes,
    /// The parameters that take a value from the stack of the caller.
    pub(super) lent: lent::Lent,
}

/// The most values that a case has.
pub(super) fn most(counts: &Counts) -> usize {
    usize::from(counts.iter().copied().max().unwrap_or(0))
}

/// The name of the code of the function `cname` that returns its result in parts.
pub(in crate::aot_c) fn name(cname: &str) -> String {
    format!("{cname}_parts")
}

/// The C expression that makes the case with `tag` from the first of `values`.
pub(super) fn close_case(tag: &str, values: &str, counts: &Counts) -> String {
    format!("rift_case_close({tag}, {values}, {})", counts_text(counts))
}

/// The C array with the number of values of each case.
pub(super) fn counts_text(counts: &[u8]) -> String {
    let counts: Vec<String> = counts.iter().map(u8::to_string).collect();
    format!("(const uint8_t[]){{{}}}", counts.join(", "))
}

impl Shape {
    /// The parts of the result of the function `id`, by its declared type. None for a
    /// result with no allocation to save, and for one of too many parts.
    fn of(ws: &Workspace, id: SymbolId) -> Option<Self> {
        // The specializer gives its own functions ids past those of the workspace.
        let Some(Iface::Function(sig)) = ws.ifaces.get(id as usize)? else {
            return None;
        };
        if sig.inout.is_empty() {
            return case_counts(ws, &sig.ret)
                .map(Self::Case)
                .or_else(|| record_fields(ws, &sig.ret).map(|n| Self::Record(vec![None; n])));
        }
        let mut fields = vec![None; 1 + sig.inout.len()];
        fields[0] = case_counts(ws, &sig.ret);
        (fields.len() <= MAX_FIELDS).then_some(Self::Record(fields))
    }

    /// The number of values in the struct.
    pub(in crate::aot_c) fn values(&self) -> usize {
        match self {
            Self::Case(counts) => most(counts),
            Self::Record(fields) => (fields.iter())
                .map(|held| held.as_ref().map_or(1, most))
                .sum(),
        }
    }

    pub(in crate::aot_c) fn c_type(&self) -> String {
        format!("RiftParts{}", self.values())
    }

    /// The C statement that returns the value made from the parts in `_parts`.
    pub(in crate::aot_c) fn close(&self) -> String {
        match self {
            Self::Case(counts) => format!(
                "return {};",
                close_case("_parts.tag", "_parts.values", counts)
            ),
            Self::Record(fields) => {
                let mut next = 0;
                let mut made = Vec::with_capacity(fields.len());
                for held in fields {
                    match held {
                        Some(counts) => {
                            let values = format!("_parts.values + {next}");
                            made.push(close_case("_parts.tag", &values, counts));
                            next += most(counts);
                        }
                        None => {
                            made.push(format!("_parts.values[{next}]"));
                            next += 1;
                        }
                    }
                }
                format!(
                    "RiftVal _fields[] = {{ {} }}; return rift_record_close(_fields, {});",
                    made.join(", "),
                    made.len()
                )
            }
        }
    }
}

/// The number of values of each case of a union type, when one of them has a value.
fn case_counts(ws: &Workspace, ty: &Ty) -> Option<Counts> {
    let counts: Counts = match ty {
        Ty::Option(_) => [1, 0].into(),
        Ty::Result(..) => [1, 1].into(),
        Ty::Named(id, _) => match ws.ifaces.get(*id as usize)? {
            Some(Iface::Nominal { inner, .. }) => return case_counts(ws, inner),
            Some(Iface::Union { variants, .. }) if variants.len() <= MAX_CASES => (variants.iter())
                .map(|(_, values)| u8::try_from(values.len()).ok())
                .collect::<Option<_>>()?,
            _ => return None,
        },
        _ => return None,
    };
    (1..=MAX_VALUES).contains(&most(&counts)).then_some(counts)
}

/// The number of fields of a record type.
fn record_fields(ws: &Workspace, ty: &Ty) -> Option<usize> {
    let Ty::Named(id, _) = ty else { return None };
    match ws.ifaces.get(*id as usize)? {
        Some(Iface::Nominal { inner, .. }) => record_fields(ws, inner),
        Some(Iface::Record {
            repr_c: false,
            fields,
            ..
        }) => (1..=MAX_FIELDS)
            .contains(&fields.len())
            .then_some(fields.len()),
        _ => None,
    }
}

impl Calls {
    pub(in crate::aot_c) fn of(ws: &Workspace, funcs: &BTreeMap<SymbolId, &Func>) -> Self {
        let mut calls = Self {
            shapes: Shapes::new(),
            lent: lent::find(funcs),
        };
        calls.find_shapes(ws, funcs);
        calls
    }

    /// Finds the functions that return their result in parts.
    ///
    /// Every function whose type has a shape is taken at first. One is left out when it makes
    /// no result of its own that is returned in locals, or when no call keeps its result in
    /// locals. Each leaves fewer functions for the others to call, so this is done again until
    /// none is left out.
    fn find_shapes(&mut self, ws: &Workspace, funcs: &BTreeMap<SymbolId, &Func>) {
        self.shapes = (funcs.iter())
            .filter(|(_, f)| f.ret == Kind::Value && !builder(f))
            .filter_map(|(&id, _)| Some((id, Shape::of(ws, id)?)))
            .collect();
        let bodies: Vec<_> = (funcs.iter())
            .flat_map(|(&id, f)| {
                let lambdas = f.lambdas.iter().filter(|l| l.has_code());
                std::iter::once((Some(id), *f)).chain(lambdas.map(|l| (None, l)))
            })
            .map(|(id, f)| (id, f, Facts::collect(f), lists::flow(f)))
            .collect();
        for _ in 0..ROUNDS {
            let mut read = BTreeSet::new();
            let mut made = BTreeSet::new();
            for (id, f, facts, graph) in &bodies {
                let own = id.and_then(|id| self.shapes.get(&id));
                let layout = Layout::of(f, facts, graph, self, own);
                for inst in f.blocks.iter().flat_map(|b| &b.insts) {
                    if let Op::Call { func, .. } = &inst.op
                        && inst.dst.is_some_and(|d| layout.has(d))
                    {
                        read.insert(*func);
                    }
                }
                if let Some(own) = own
                    && returns_locals(f, &layout, own)
                {
                    made.extend(*id);
                }
            }
            let before = self.shapes.len();
            self.shapes
                .retain(|id, _| read.contains(id) && made.contains(id));
            if self.shapes.len() == before {
                break;
            }
        }
    }
}

/// Whether the function returns a value in locals: every one that it returns for a record,
/// since taking a record apart to return it costs a reference for each field, and one or
/// more for a case, which its caller would take apart anyway.
fn returns_locals(f: &Func, layout: &Layout, shape: &Shape) -> bool {
    let mut returned = f.blocks.iter().filter_map(|b| match b.end {
        End::Return(v) => Some(layout.has(v)),
        _ => None,
    });
    match shape {
        Shape::Record(_) => returned.all(|local| local),
        Shape::Case(_) => returned.any(|local| local),
    }
}
