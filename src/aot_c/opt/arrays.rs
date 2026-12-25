//! Compute an expression of arrays in one loop, with no array for each of its
//! parts. `array_add(y, array_scale(x, k))` reads `x` and `y`, writes the sum,
//! and makes no scaled copy of `x`.
//!
//! The whole expression runs where its last operation is. A part joins only
//! when nothing between it and that place can stop the program, have an
//! effect, or change an array. The operations of an expression stop with one
//! message, so checking every shape first gives the same error.
use super::*;

/// The most operations of one expression, and the most arrays it reads.
const MOST_PARTS: usize = 32;
const MOST_ARRAYS: usize = 16;

struct Leaf {
    array: Val,
    /// The expression gives the array up, and can write its result there.
    owned: bool,
}

#[derive(Default)]
struct Expression {
    leaves: Vec<Leaf>,
    parts: BTreeSet<Val>,
    /// A part calls a function of the C library or branches, so the loop
    /// asks for no vector code.
    calls: bool,
}

/// One block and what the parts of its expressions depend on.
struct Region<'a> {
    insts: &'a [Inst],
    facts: &'a Facts<'a>,
    /// Where the block defines a value.
    at: BTreeMap<Val, usize>,
    /// Where the block drops a value that nothing else in the function drops.
    drops: BTreeMap<Val, usize>,
}

impl Region<'_> {
    /// The array argument is part of the expression when the operation that
    /// reads it is the only one and it is made at `start` or later.
    fn part(&self, array: Val, start: usize) -> Option<&Op> {
        let at = *self.at.get(&array)?;
        let once = match self.facts.uses[array.0 as usize] {
            1 => true,
            2 => self.drops.contains_key(&array),
            _ => false,
        };
        let op = &self.insts[at].op;
        (at >= start && once && element_builtin(op).is_some()).then_some(op)
    }

    /// The C expression of one element of `array`.
    fn element(&self, e: &mut Expression, array: Val, owned: bool, start: usize) -> String {
        if e.parts.len() < MOST_PARTS
            && let Some(op) = self.part(array, start)
        {
            e.parts.insert(array);
            return self.operation(e, op, start);
        }
        let place = e.leaves.iter().position(|l| l.array == array);
        let place = place.unwrap_or_else(|| {
            e.leaves.push(Leaf {
                array,
                owned: false,
            });
            e.leaves.len() - 1
        });
        e.leaves[place].owned |= owned;
        format!("_a{place}[_i]")
    }

    fn operation(&self, e: &mut Expression, op: &Op, start: usize) -> String {
        use vm::Builtin as B;
        let (kind, args) = element_builtin(op).expect("an operation on elements");
        let a = self.element(e, args[0], true, start);
        let b = match kind {
            B::ArrayAdd
            | B::ArraySub
            | B::ArrayMul
            | B::ArrayDiv
            | B::ArrayMinOf
            | B::ArrayMaxOf => self.element(e, args[1], false, start),
            _ => args.get(1).map_or_else(String::new, |&v| vname(v)),
        };
        let symbol = match kind {
            B::ArrayAdd | B::ArrayAddNumber => "+",
            B::ArraySub => "-",
            B::ArrayMul | B::ArrayScale => "*",
            B::ArrayDiv | B::ArrayDivNumber => "/",
            B::ArrayNeg => return format!("(-{a})"),
            B::ArrayAbs => return format!("fabs({a})"),
            _ => {
                e.calls = true;
                return match kind {
                    B::ArrayMinOf => format!("rift_arr_min_f64({a}, {b})"),
                    B::ArrayMaxOf => format!("rift_arr_max_f64({a}, {b})"),
                    B::ArrayPower => format!("rift_pow({a}, {b})"),
                    B::ArraySqrt => format!("sqrt({a})"),
                    B::ArrayExp => format!("exp({a})"),
                    B::ArrayLog => format!("log({a})"),
                    B::ArraySin => format!("sin({a})"),
                    B::ArrayCos => format!("cos({a})"),
                    B::ArrayTanh => format!("tanh({a})"),
                    B::ArrayFloor => format!("floor({a})"),
                    B::ArrayCeil => format!("ceil({a})"),
                    B::ArrayRound => format!("round({a})"),
                    _ => unreachable!("listed in element_builtin"),
                };
            }
        };
        format!("({a} {symbol} {b})")
    }
}

/// An operation that makes each element from the elements at the same place.
/// It takes its first argument and reads the second.
fn element_builtin(op: &Op) -> Option<(vm::Builtin, &[Val])> {
    use vm::Builtin as B;
    let Op::CallExtern {
        builtin: Some(kind),
        args,
        ..
    } = op
    else {
        return None;
    };
    matches!(
        kind,
        B::ArrayAdd
            | B::ArraySub
            | B::ArrayMul
            | B::ArrayDiv
            | B::ArrayMinOf
            | B::ArrayMaxOf
            | B::ArrayAddNumber
            | B::ArrayScale
            | B::ArrayDivNumber
            | B::ArrayPower
            | B::ArrayNeg
            | B::ArrayAbs
            | B::ArraySqrt
            | B::ArrayExp
            | B::ArrayLog
            | B::ArraySin
            | B::ArrayCos
            | B::ArrayTanh
            | B::ArrayFloor
            | B::ArrayCeil
            | B::ArrayRound
    )
    .then_some((*kind, args))
}

/// The start value and the step of an operation that reads every element of
/// one array in order and makes a number.
fn reduction(op: &Op) -> Option<(Val, &'static str, &'static str)> {
    let Op::CallExtern {
        builtin: Some(kind),
        args,
        ..
    } = op
    else {
        return None;
    };
    match kind {
        vm::Builtin::ArraySum => Some((args[0], "0.0", "+=")),
        vm::Builtin::ArrayProduct => Some((args[0], "1.0", "*=")),
        _ => None,
    }
}

impl Plan {
    pub(super) fn arrays(&mut self, f: &Func, facts: &Facts) {
        let mut dropped: BTreeMap<Val, usize> = BTreeMap::new();
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            if let Op::Drop { a } = inst.op {
                *dropped.entry(a).or_default() += 1;
            }
        }
        for block in &f.blocks {
            let insts = &block.insts;
            if !insts.iter().any(|i| element_builtin(&i.op).is_some()) {
                continue;
            }
            let numbered = || insts.iter().enumerate();
            let region = Region {
                insts,
                facts,
                at: numbered()
                    .filter_map(|(at, i)| Some((i.dst?, at)))
                    .collect(),
                drops: numbered()
                    .filter_map(|(at, i)| match i.op {
                        Op::Drop { a } if dropped[&a] == 1 && !self.keeps_apart(a) => Some((a, at)),
                        _ => None,
                    })
                    .collect(),
            };
            let mut inner = BTreeSet::new();
            for (at, inst) in numbered().rev() {
                if let Some(d) = inst.dst
                    && !inner.contains(&d)
                    && let Some(parts) = self.expression(&region, at, d)
                {
                    inner.extend(parts);
                }
            }
        }
    }

    /// Another pass gave the value a form that its own drop knows.
    fn keeps_apart(&self, v: Val) -> bool {
        self.records.contains_key(&v)
            || self.packed.contains(&v)
            || self.splits.contains(&v)
            || self.regions.contains(&v)
            || self.omit_drop.contains(&v)
    }

    /// Writes the expression whose last operation defines `d` at `root`, and
    /// returns the parts that it holds.
    fn expression(&mut self, region: &Region, root: usize, d: Val) -> Option<BTreeSet<Val>> {
        let op = &region.insts[root].op;
        let reduced = reduction(op);
        if reduced.is_none() && element_builtin(op).is_none() {
            return None;
        }
        let mut start = 0;
        let (mut e, value, given_up) = loop {
            let mut e = Expression::default();
            let value = match reduced {
                Some((array, ..)) => region.element(&mut e, array, false, start),
                None => region.operation(&mut e, op, start),
            };
            let first = e.parts.iter().map(|v| region.at[v]).min()?;
            let mut given_up = Vec::new();
            let barrier = (first..root).rev().find(|&at| {
                let inst = &region.insts[at];
                match inst.op {
                    Op::Drop { a } if e.parts.contains(&a) => false,
                    Op::Drop { a } => {
                        given_up.push(a);
                        !region.drops.contains_key(&a)
                    }
                    _ => !inst.dst.is_some_and(|d| e.parts.contains(&d)) && !quiet(&inst.op),
                }
            });
            match barrier {
                Some(at) => start = at + 1,
                None => break (e, value, given_up),
            }
        };
        if e.leaves.len() > MOST_ARRAYS {
            return None;
        }

        // A drop between the parts waits until the arrays were read.
        let mut after = String::new();
        for &v in &given_up {
            match e.leaves.iter_mut().find(|l| l.array == v) {
                Some(leaf) => leaf.owned = true,
                None => {
                    let _ = write!(after, " rift_drop({v});");
                }
            }
        }
        self.omit_drop.extend(given_up);
        for &part in &e.parts {
            self.code.insert(part, String::new());
            if region.drops.contains_key(&part) {
                self.omit_drop.insert(part);
            }
        }

        let n = e.leaves.len();
        let leaves = e
            .leaves
            .iter()
            .map(|l| format!("{{ {}, {}, NULL, NULL }}", l.array, l.owned))
            .collect::<Vec<_>>()
            .join(", ");
        let mut code = format!(
            "{{ RiftArrayLeaf _leaf[] = {{ {leaves} }}; const int64_t _n = rift_arrays_open(_leaf, {n});"
        );
        for i in 0..n {
            let _ = write!(code, " const double *_a{i} = _leaf[{i}].data;");
        }
        let each = "for (int64_t _i = 0; _i < _n; _i++)";
        if let Some((_, from, step)) = reduced {
            let _ = write!(
                code,
                " double _acc = {from}; {each} _acc {step} {value}; {d} = _acc;"
            );
        } else {
            let independent = if e.calls { "" } else { "RIFT_INDEPENDENT " };
            let _ = write!(
                code,
                " double *_out = NULL; const RiftVal _made = rift_arrays_out(_leaf, {n}, _n, &_out); {independent}{each} _out[_i] = {value}; {d} = _made;"
            );
        }
        let _ = write!(code, " rift_arrays_close(_leaf, {n});{after} }}");
        self.code.insert(d, code);
        Some(e.parts)
    }
}

/// An instruction that stops nothing, changes no array and has no effect, so
/// the parts before it can run after it.
fn quiet(op: &Op) -> bool {
    match op {
        Op::Step
        | Op::Const(_)
        | Op::ConstValue(_)
        | Op::Dup { .. }
        | Op::F64Arith { .. }
        | Op::F64Neg { .. }
        | Op::Compare { .. }
        | Op::Not { .. }
        | Op::Field { .. }
        | Op::FieldNumber { .. }
        | Op::Borrow {
            part: Part::Field(_),
            ..
        } => true,
        Op::IntArith { proved, .. } => proved.overflow && proved.zero,
        _ => false,
    }
}
