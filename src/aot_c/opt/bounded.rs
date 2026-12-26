//! Run a small loop without the checks that one test before it settles.
//!
//! A loop that counts up to a bound makes at most that many passes, so a sum
//! that grows by a limited amount in each pass stays in a known range. The
//! test before the loop reads the bound and the values the loop starts with.
//! When it holds, the loop runs in a copy whose sums cannot overflow and whose
//! reads at the counter are inside their list. Else the loop runs as written,
//! with every check, so a program that stops still stops at the same place.
//!
//! The ranges are worked out by induction over the passes. `Ranges::settle`
//! starts from the values before the loop and grows each range until a pass
//! adds nothing, and gives a range the whole of its kind when it keeps growing.
use super::*;

/// The most blocks and instructions of a loop that gets a second copy.
const MOST_BLOCKS: usize = 8;
const MOST_INSTS: usize = 96;
/// The passes of the analysis before a range that still grows is given up.
const MOST_ROUNDS: usize = 6;
/// A loop of a constant number of passes up to this is left as it is: the C compiler
/// writes its passes one after another, and a second copy keeps it from doing so.
const FEW_PASSES: i64 = 16;
/// The limits on the number of passes that are tried, the largest first.
const PASSES: [u32; 11] = [40, 36, 32, 30, 28, 27, 26, 25, 24, 22, 20];
/// The limits on the numbers a loop starts with: a sum can start anywhere in
/// the first, and a value that is multiplied needs the second.
const STARTS: [u32; 2] = [61, 31];
/// The most that a pass moves the counter, and the furthest read from it.
const MOST_STEP: i128 = 1 << 20;
/// The most elements set by the passes before that a copy keeps in locals.
const MOST_KEPT: i128 = 4;
/// The limit on a number from outside the loop that its arithmetic reads.
const OUTSIDE: u32 = 31;

/// The copy of a loop that runs when its test holds.
pub(in crate::aot_c) struct Bounded {
    pub(in crate::aot_c) blocks: BTreeSet<usize>,
    /// Computes what the test reads.
    pub(in crate::aot_c) setup: String,
    pub(in crate::aot_c) test: String,
    /// Runs before the first pass of the copy.
    pub(in crate::aot_c) enter: String,
    /// The code of each instruction that differs in the copy.
    pub(in crate::aot_c) code: BTreeMap<Val, String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Range {
    lo: i128,
    hi: i128,
}

impl Range {
    fn new(lo: i128, hi: i128) -> Self {
        Self { lo, hi }
    }

    fn at(n: i128) -> Self {
        Self::new(n, n)
    }

    /// The numbers whose size is at most two to the power `bits`.
    fn within(bits: u32) -> Self {
        Self::new(-(1 << bits), 1 << bits)
    }

    fn of(kind: IntKind) -> Self {
        let bits = kind.bits();
        if kind.signed() {
            Self::new(-(1 << (bits - 1)), (1 << (bits - 1)) - 1)
        } else {
            Self::new(0, (1 << bits) - 1)
        }
    }

    fn join(self, other: Self) -> Self {
        Self::new(self.lo.min(other.lo), self.hi.max(other.hi))
    }

    fn inside(self, other: Self) -> bool {
        other.lo <= self.lo && self.hi <= other.hi
    }

    fn has(self, n: i128) -> bool {
        self.lo <= n && n <= self.hi
    }

    fn add(self, other: Self) -> Self {
        Self::new(self.lo + other.lo, self.hi + other.hi)
    }

    fn sub(self, other: Self) -> Self {
        Self::new(self.lo - other.hi, self.hi - other.lo)
    }

    fn mul(self, other: Self) -> Self {
        let corners = [
            self.lo.saturating_mul(other.lo),
            self.lo.saturating_mul(other.hi),
            self.hi.saturating_mul(other.lo),
            self.hi.saturating_mul(other.hi),
        ];
        corners
            .into_iter()
            .map(Self::at)
            .reduce(Self::join)
            .unwrap()
    }

    /// The quotient is no larger than the dividend.
    fn div(self, divisor: Self) -> Self {
        if self.lo >= 0 && divisor.lo >= 1 {
            return Self::new(self.lo / divisor.hi, self.hi / divisor.lo);
        }
        let most = self.lo.abs().max(self.hi.abs());
        Self::new(-most, most)
    }

    /// The remainder has the sign of the dividend and is smaller than the divisor.
    fn rem(self, divisor: Self) -> Self {
        let most = divisor.lo.abs().max(divisor.hi.abs()) - 1;
        Self::new(self.lo.max(-most).min(0), self.hi.min(most).max(0))
    }
}

/// What is known of a value in one pass: its range, and how far it is from the
/// value that a parameter of the header has in the same pass.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Known {
    range: Range,
    from: Option<(Val, Range)>,
}

impl Known {
    fn plain(range: Range) -> Self {
        Self { range, from: None }
    }

    fn join(self, other: Self) -> Self {
        Self {
            range: self.range.join(other.range),
            from: match (self.from, other.from) {
                (Some((a, x)), Some((b, y))) if a == b => Some((a, x.join(y))),
                _ => None,
            },
        }
    }
}

/// A loop that counts a parameter of its header up to a bound.
struct Shape<'a> {
    header: usize,
    /// The blocks of a pass, each after the blocks that jump to it.
    order: Vec<usize>,
    init: &'a Target,
    backs: Vec<&'a Target>,
    counter: Val,
    /// The counter can equal the bound in a pass.
    closed: bool,
    /// The bound as C code, valid before the loop, and what computes it.
    bound: String,
    setup: String,
    bound_int: Option<i64>,
    /// The list or bytes whose length the bound is.
    bound_of: Option<Val>,
    /// The bound when each pass computes it again from that length.
    length: Option<Val>,
    /// Each name of a list that the loop sets elements of, with the parameter of the
    /// header that holds the list at the start of a pass.
    changed: BTreeMap<Val, Val>,
}

/// One choice of what the test before the loop asks.
#[derive(Clone, Copy)]
struct Limits {
    passes: u32,
    start: u32,
    outside: bool,
}

#[derive(Clone, Copy)]
struct Sum {
    a: Range,
    b: Range,
    exact: Range,
}

struct Ranges<'a> {
    f: &'a Func,
    facts: &'a Facts<'a>,
    shape: &'a Shape<'a>,
    limits: Limits,
    /// The range of each integer parameter of the header, in every pass.
    params: BTreeMap<Val, Range>,
    known: BTreeMap<Val, Known>,
    /// The operands of each arithmetic instruction where it runs, and its exact result.
    sums: BTreeMap<Val, Sum>,
    /// How much a pass adds to the counter.
    step: Range,
    /// The numbers from outside the loop whose limit was used.
    outside: BTreeSet<Val>,
}

fn int_kind(f: &Func, v: Val) -> Option<IntKind> {
    match f.kind(v) {
        Kind::Int(k) => Some(k),
        _ => None,
    }
}

/// The instructions that a copy can hold. None gives up a value or has an effect,
/// and the only change is to an element of a list that the loop carries along
/// (`Shape::changed`).
fn can_copy(op: &Op) -> bool {
    matches!(
        op,
        Op::Step
            | Op::Const(_)
            | Op::IntArith { .. }
            | Op::IntBit { .. }
            | Op::IntNot { .. }
            | Op::IntNeg { .. }
            | Op::F64Arith { .. }
            | Op::F64Neg { .. }
            | Op::Compare { .. }
            | Op::Not { .. }
            | Op::CallBuiltin { .. }
            | Op::BytesGet { .. }
            | Op::BytesRead { .. }
            | Op::BytesLen { .. }
            | Op::ListLen { .. }
            | Op::ListGet { .. }
            | Op::ListSet { .. }
            | Op::FieldNumber { .. }
            | Op::PayloadNumber { .. }
            | Op::TagIs { .. }
    )
}

impl<'a> Shape<'a> {
    fn find(plan: &Plan, f: &'a Func, facts: &Facts<'a>, header: usize) -> Option<Self> {
        let End::Branch { cond, then, els } = &f.blocks[header].end else {
            return None;
        };
        let order = blocks_of(f, facts, header, then.block.0 as usize)?;
        // No pass follows a test that fails.
        if order.contains(&(els.block.0 as usize)) {
            return None;
        }
        let mut backs = Vec::new();
        let mut entries = Vec::new();
        for &(from, target) in &facts.incoming[header] {
            if order.contains(&from) {
                backs.push(target);
            } else {
                entries.push(target);
            }
        }
        let [init] = entries.as_slice() else {
            return None;
        };
        let insts = || order.iter().flat_map(|&b| &f.blocks[b].insts);
        if insts().count() > MOST_INSTS || !insts().all(|i| can_copy(&i.op)) {
            return None;
        }

        let &Op::Compare {
            kind: Kind::Int(IntKind::I64),
            rel,
            a: counter,
            b: bound,
        } = facts.def(*cond)?
        else {
            return None;
        };
        let closed = match rel {
            Rel::Lt => false,
            Rel::Le => true,
            _ => return None,
        };
        if !f.blocks[header].params.contains(&counter) {
            return None;
        }
        let mut shape = Self {
            header,
            init,
            backs,
            counter,
            closed,
            bound: vname(bound),
            setup: String::new(),
            bound_int: facts.int(bound),
            bound_of: None,
            length: None,
            changed: BTreeMap::new(),
            order,
        };
        shape.changed = shape.changed_lists(plan, f, facts)?;
        if let Some(n) = shape.bound_int {
            if n <= FEW_PASSES {
                return None;
            }
            shape.bound = format!("{n}LL");
        } else if let Some(end) = plan.text_ends.get(&bound) {
            shape.bound = format!("(int64_t){end}");
        } else if shape.defines(f, bound) {
            // A set keeps the length, so the length is the same in every pass.
            let (of, length) = match facts.def(bound)? {
                Op::ListLen { list } => (*list, format!("{bound} = rift_list_len({list});")),
                Op::BytesLen { bytes } => (*bytes, format!("{bound} = rift_bytes_len({bytes});")),
                _ => return None,
            };
            let carried = shape.changed.get(&of) == Some(&of);
            if shape.defines(f, of) && !carried {
                return None;
            }
            shape.length = Some(bound);
            match plan.code.get(&bound) {
                Some(_) if carried => return None,
                Some(code) => shape.setup.clone_from(code),
                None => {
                    shape.setup = length;
                    shape.bound_of = Some(of);
                }
            }
        }
        Some(shape)
    }

    /// The names of the lists that the loop sets elements of. None when a set changes
    /// another list than one that each pass hands to the next, or stores a value that
    /// has an owner.
    fn changed_lists(&self, plan: &Plan, f: &Func, facts: &Facts) -> Option<BTreeMap<Val, Val>> {
        let sets = || {
            self.insts(f).filter_map(|i| match i.op {
                Op::ListSet { list, value, .. } => Some((i.dst.unwrap(), list, value)),
                _ => None,
            })
        };
        let mut names = BTreeMap::new();
        if sets().next().is_none() {
            return Some(names);
        }
        let header = &f.blocks[self.header];
        let values = |params: &[Val]| -> Vec<(usize, Val)> {
            let all = params.iter().copied().enumerate();
            all.filter(|&(_, p)| f.kind(p) == Kind::Value).collect()
        };
        names.extend(values(&header.params).into_iter().map(|(_, p)| (p, p)));
        for &b in &self.order {
            if b != self.header {
                for (at, p) in values(&f.blocks[b].params) {
                    let mut from = facts.incoming[b]
                        .iter()
                        .map(|(_, t)| names.get(&t.args[at]));
                    let first = from.next()?.copied();
                    if let Some(first) = first
                        && from.all(|n| n == Some(&first))
                    {
                        names.insert(p, first);
                    }
                }
            }
            for inst in &f.blocks[b].insts {
                if let Op::ListSet { list, .. } = inst.op
                    && let Some(&param) = names.get(&list)
                {
                    names.insert(inst.dst?, param);
                }
            }
        }
        let set: BTreeSet<Val> = sets()
            .map(|(d, list, value)| {
                let plain = !plan.code.contains_key(&d) || plan.plain.contains(&d);
                let param = names.get(&list).copied()?;
                (plain && f.kind(value) != Kind::Value).then_some(param)
            })
            .collect::<Option<_>>()?;
        names.retain(|_, param| set.contains(param));
        let handed_on = values(&header.params)
            .into_iter()
            .filter(|(_, p)| set.contains(p))
            .all(|(at, p)| {
                self.backs
                    .iter()
                    .all(|t| names.get(&t.args[at]) == Some(&p))
            });
        handed_on.then_some(names)
    }

    fn insts<'f>(&self, f: &'f Func) -> impl Iterator<Item = &'f Inst> {
        self.order.iter().flat_map(|&b| &f.blocks[b].insts)
    }

    fn defines(&self, f: &Func, v: Val) -> bool {
        self.order.iter().any(|&b| f.blocks[b].params.contains(&v))
            || self.insts(f).any(|i| i.dst == Some(v))
    }

    fn start(&self, f: &Func, param: Val) -> Val {
        let at = f.blocks[self.header]
            .params
            .iter()
            .position(|&p| p == param);
        self.init.args[at.expect("a parameter of the header")]
    }
}

/// The blocks from which a pass can come back to the header, in an order in
/// which each block follows the blocks that jump to it. None when one of them
/// is entered from outside, or when there is a loop among them.
fn blocks_of(f: &Func, facts: &Facts, header: usize, body: usize) -> Option<Vec<usize>> {
    let mut blocks = BTreeSet::from([header]);
    let mut todo: Vec<usize> = vec![body];
    let mut ahead = BTreeSet::new();
    while let Some(b) = todo.pop() {
        if b == header || !ahead.insert(b) {
            continue;
        }
        if ahead.len() > 4 * MOST_BLOCKS {
            return None;
        }
        todo.extend(f.blocks[b].end.each_target().map(|t| t.block.0 as usize));
    }
    todo.extend(
        facts.incoming[header]
            .iter()
            .map(|e| e.0)
            .filter(|b| ahead.contains(b)),
    );
    while let Some(b) = todo.pop() {
        if blocks.insert(b) {
            todo.extend(facts.incoming[b].iter().map(|e| e.0));
        }
    }
    if blocks.len() < 2
        || blocks.len() > MOST_BLOCKS
        || !blocks.contains(&body)
        || blocks.iter().any(|&b| b != header && !ahead.contains(&b))
    {
        return None;
    }
    let mut order = vec![header];
    while order.len() < blocks.len() {
        let next = blocks.iter().copied().find(|b| {
            !order.contains(b) && facts.incoming[*b].iter().all(|e| order.contains(&e.0))
        })?;
        order.push(next);
    }
    Some(order)
}

impl<'a> Ranges<'a> {
    fn settle(
        f: &'a Func,
        facts: &'a Facts<'a>,
        shape: &'a Shape<'a>,
        limits: Limits,
    ) -> Option<Self> {
        let mut r = Self {
            f,
            facts,
            shape,
            limits,
            params: BTreeMap::new(),
            known: BTreeMap::new(),
            sums: BTreeMap::new(),
            step: Range::at(0),
            outside: BTreeSet::new(),
        };
        let header = &f.blocks[shape.header];
        let starts: BTreeMap<Val, Range> = header
            .params
            .iter()
            .filter_map(|&p| Some((p, r.start(p)?)))
            .collect();
        if r.constant(shape.start(f, shape.counter))
            .is_some_and(|n| n < 0)
        {
            return None;
        }
        r.params.clone_from(&starts);
        for round in 0.. {
            r.pass();
            let mut grew = false;
            for (&p, &start) in &starts {
                let at = header.params.iter().position(|&v| v == p).unwrap();
                let next = shape
                    .backs
                    .iter()
                    .map(|back| r.value(back.args[at]))
                    .reduce(Known::join)?;
                let now = r.params[&p];
                let next = if p == shape.counter {
                    // Every pass must move the counter towards the bound.
                    let (from, step) = next.from?;
                    if from != p || step.lo < 1 || step.hi > MOST_STEP {
                        return None;
                    }
                    r.step = step;
                    Range::new(0, r.last() + step.hi)
                } else if let Some((from, step)) = next.from
                    && from == p
                {
                    let passes = r.last() + 1;
                    start.add(Range::new(
                        step.lo.saturating_mul(passes).min(0),
                        step.hi.saturating_mul(passes).max(0),
                    ))
                } else {
                    next.range
                };
                let all = Range::of(int_kind(f, p)?);
                let mut next = next.join(now);
                if next != now && round >= MOST_ROUNDS || !next.inside(all) {
                    next = all;
                }
                if next != now {
                    grew = true;
                    r.params.insert(p, next);
                }
            }
            if !grew {
                return Some(r);
            }
        }
        None
    }

    /// The most that the counter can be in a pass.
    fn last(&self) -> i128 {
        1 << self.limits.passes
    }

    /// The range of a parameter of the header before the first pass.
    fn start(&self, param: Val) -> Option<Range> {
        let kind = int_kind(self.f, param)?;
        let value = self.shape.start(self.f, param);
        Some(match (self.constant(value), kind) {
            (Some(n), _) if param != self.shape.counter => Range::at(n),
            _ if param == self.shape.counter => Range::new(0, self.last()),
            (_, IntKind::I64) => Range::within(self.limits.start),
            _ => Range::of(kind),
        })
    }

    fn constant(&self, v: Val) -> Option<i128> {
        let n = i128::from(self.facts.int(v)?);
        Range::of(int_kind(self.f, v)?).has(n).then_some(n)
    }

    fn pass(&mut self) {
        self.known.clear();
        for (i, &b) in self.shape.order.iter().enumerate() {
            let block = &self.f.blocks[b];
            for (at, &p) in block.params.iter().enumerate() {
                if int_kind(self.f, p).is_none() {
                    continue;
                }
                let known = if i == 0 {
                    Known {
                        range: self.params[&p],
                        from: Some((p, Range::at(0))),
                    }
                } else {
                    self.facts.incoming[b]
                        .iter()
                        .map(|(_, t)| self.value(t.args[at]))
                        .reduce(Known::join)
                        .expect("a block of a loop has a jump to it")
                };
                self.known.insert(p, known);
            }
            for inst in &block.insts {
                if let Some(d) = inst.dst
                    && let Some(kind) = int_kind(self.f, d)
                {
                    let known = self.result(d, kind, &inst.op);
                    self.known.insert(d, known);
                }
            }
            // The test of the header held in every block after it.
            if i == 0 {
                let counter = self.known.get_mut(&self.shape.counter).unwrap();
                counter.range = Range::new(0, 1 << self.limits.passes);
            }
        }
    }

    fn value(&mut self, v: Val) -> Known {
        if let Some(&known) = self.known.get(&v) {
            return known;
        }
        let Some(kind) = int_kind(self.f, v) else {
            return Known::plain(Range::at(0));
        };
        let range = if let Some(n) = self.constant(v) {
            Range::at(n)
        } else if self.limits.outside && kind == IntKind::I64 {
            self.outside.insert(v);
            Range::within(OUTSIDE)
        } else {
            Range::of(kind)
        };
        Known::plain(range)
    }

    /// The result of an operation before it is checked against its kind.
    fn arith(&mut self, d: Val, op: Arith, a: Val, b: Val) -> Known {
        let (x, y) = (self.value(a), self.value(b));
        let (p, q) = (x.range, y.range);
        let from = match (op, x.from, y.from) {
            (Arith::Add, Some((v, d)), None) => Some((v, d.add(q))),
            (Arith::Add, None, Some((v, d))) => Some((v, d.add(p))),
            (Arith::Sub, Some((v, d)), None) => Some((v, d.sub(q))),
            _ => None,
        };
        let range = match op {
            Arith::Add => p.add(q),
            Arith::Sub => p.sub(q),
            Arith::Mul => p.mul(q),
            Arith::Div => p.div(q),
            Arith::Rem => p.rem(q),
        };
        self.sums.insert(
            d,
            Sum {
                a: p,
                b: q,
                exact: range,
            },
        );
        Known { range, from }
    }

    fn result(&mut self, d: Val, kind: IntKind, op: &Op) -> Known {
        let all = Range::of(kind);
        let known = match *op {
            Op::Const(Const::Int(n)) if all.has(i128::from(n)) => {
                Known::plain(Range::at(i128::from(n)))
            }
            Op::IntArith { op, a, b, .. } => self.arith(d, op, a, b),
            Op::IntNeg { a, .. } => {
                let a = self.value(a).range;
                let exact = Range::at(0).sub(a);
                self.sums.insert(d, Sum { a, b: a, exact });
                Known::plain(exact)
            }
            Op::IntBit {
                op: BitOp::And,
                a,
                b,
                ..
            } => {
                // The result has no bit that an operand without a sign does not have.
                let ranges = [self.value(a).range, self.value(b).range];
                let most = ranges.iter().filter(|r| r.lo >= 0).map(|r| r.hi).min();
                Known::plain(most.map_or(all, |hi| Range::new(0, hi)))
            }
            Op::IntBit {
                op: BitOp::Shr,
                a,
                b,
                ..
            } => {
                let (x, by) = (self.value(a).range, self.value(b).range);
                Known::plain(if x.lo >= 0 && by.lo == by.hi && (0..64).contains(&by.lo) {
                    Range::new(x.lo >> by.lo, x.hi >> by.lo)
                } else {
                    all
                })
            }
            Op::CallBuiltin {
                builtin: Builtin::Convert { .. },
                ref args,
            } => {
                let known = self.value(args[0]);
                if known.range.inside(all) {
                    known
                } else {
                    Known::plain(all)
                }
            }
            Op::BytesLen { .. } | Op::ListLen { .. } => Known::plain(Range::new(0, all.hi)),
            Op::ListGet { list, .. }
                if matches!(
                    self.facts.def(list),
                    Some(Op::CallExtern {
                        builtin: Some(vm::Builtin::TextCodes),
                        ..
                    })
                ) =>
            {
                Known::plain(Range::new(0, 0x10_ffff))
            }
            _ => Known::plain(all),
        };
        // A result outside its kind stops the program or keeps its low bits.
        if known.range.inside(all) {
            known
        } else {
            let lo = known.range.lo.clamp(all.lo, all.hi);
            let hi = known.range.hi.clamp(all.lo, all.hi);
            Known::plain(Range::new(lo, hi))
        }
    }

    /// The arithmetic whose checks the ranges settle, as it runs in the copy.
    fn unchecked(&self, plan: &Plan) -> BTreeMap<Val, String> {
        let mut code = BTreeMap::new();
        // The last round read the ranges that hold in every pass.
        for inst in self.shape.insts(self.f) {
            let Some(d) = inst.dst else { continue };
            let Some(sum) = self.sums.get(&d) else {
                continue;
            };
            if plan.code.contains_key(&d) {
                continue;
            }
            match inst.op {
                Op::IntArith {
                    kind,
                    op,
                    a,
                    b,
                    proved,
                } => {
                    let all = Range::of(kind);
                    let (x, y) = (sum.a, sum.b);
                    let mut now = proved;
                    match op {
                        Arith::Add | Arith::Sub | Arith::Mul => {
                            now.overflow |= sum.exact.inside(all);
                        }
                        Arith::Div | Arith::Rem => {
                            now.zero |= !y.has(0);
                            now.overflow |= !x.has(all.lo) || !y.has(-1);
                            // A division without signs takes fewer instructions.
                            if kind == IntKind::I64 && x.lo >= 0 && y.lo >= 1 {
                                let sign = if op == Arith::Div { '/' } else { '%' };
                                code.insert(
                                    d,
                                    format!(
                                        "  {d} = (int64_t)((uint64_t){a} {sign} (uint64_t){b});\n"
                                    ),
                                );
                                continue;
                            }
                        }
                    }
                    if now != proved {
                        let mut out = String::new();
                        emit_int_arith(&mut out, d, kind, op, a, b, now);
                        code.insert(d, out);
                    }
                }
                Op::IntNeg {
                    kind,
                    a,
                    proved: false,
                } if sum.exact.inside(Range::of(kind)) => {
                    code.insert(d, format!("  {d} = -{a};\n"));
                }
                _ => {}
            }
        }
        code
    }

    /// The element of a list that an instruction reads or sets, when the copy can reach
    /// it through a pointer.
    fn element(&mut self, plan: &Plan, inst: &Inst) -> Option<Element> {
        let shape = self.shape;
        let d = inst.dst?;
        let (list, index, value) = match inst.op {
            Op::ListGet { list, index } => (list, index, d),
            Op::ListSet { list, index, value } => (list, index, value),
            Op::BytesGet { bytes, index } => (bytes, index, d),
            _ => return None,
        };
        let changed = shape.changed.get(&list).copied();
        if plan.code.contains_key(&d) && !plan.plain.contains(&d)
            || shape.defines(self.f, list) && changed.is_none()
        {
            return None;
        }
        let (from, away) = self.value(index).from?;
        // Leave out an element that the test would find outside the list.
        let first = self.constant(shape.start(self.f, shape.counter));
        if from != shape.counter
            || first.is_some_and(|n| n + away.lo < 0)
            || away.hi > MOST_STEP
            || shape.bound_of.is_some() && away.hi + i128::from(shape.closed) > 0
        {
            return None;
        }
        Some(Element {
            list: changed.unwrap_or(list),
            index,
            away,
            kind: self.f.kind(value),
        })
    }

    /// Whether a read at this distance can find an element that an earlier pass set.
    fn reads_set(&mut self, list: Val, away: Range) -> bool {
        let shape = self.shape;
        shape.insts(self.f).any(|i| match i.op {
            Op::ListSet { list: l, index, .. } if shape.changed.get(&l) == Some(&list) => {
                match self.value(index).from {
                    Some((from, set)) if from == shape.counter => away.lo < set.hi,
                    _ => true,
                }
            }
            _ => false,
        })
    }

    /// The lists whose last elements set can stay in locals, when each pass moves the
    /// counter by one.
    fn kept(&mut self, plan: &Plan) -> BTreeMap<Val, Kept> {
        let shape = self.shape;
        let mut kept = BTreeMap::new();
        if self.step != Range::at(1) {
            return kept;
        }
        // Every pass runs the block after the header.
        let body = &self.f.blocks[shape.order[1]].insts;
        for &list in shape.changed.values().collect::<BTreeSet<_>>() {
            let mut sets = shape.insts(self.f).filter(
                |i| matches!(i.op, Op::ListSet { list: l, .. } if shape.changed[&l] == list),
            );
            let (Some(set), None) = (sets.next(), sets.next()) else {
                continue;
            };
            let Some(at) = body.iter().position(|i| i.dst == set.dst) else {
                continue;
            };
            let Some(away) = self.element(plan, set).and_then(|e| e.fixed()) else {
                continue;
            };
            let mut reads = BTreeMap::new();
            for inst in &body[..at] {
                if matches!(inst.op, Op::ListGet { .. })
                    && let Some(read) = self.element(plan, inst)
                    && read.list == list
                    && let Some(read) = read.fixed()
                    && (1..=MOST_KEPT).contains(&(away - read))
                {
                    reads.insert(inst.dst.unwrap(), away - read);
                }
            }
            if let Some(&most) = reads.values().max() {
                let names = format!("_set_{list}_{}", shape.header);
                kept.insert(
                    list,
                    Kept {
                        names,
                        away,
                        most,
                        reads,
                    },
                );
            }
        }
        kept
    }

    /// The elements at a fixed distance from the counter, which the copy reads and
    /// sets through a pointer. Adds what the test asks of each list to `tests`, and
    /// returns what runs before the first pass.
    fn elements(
        &mut self,
        plan: &mut Plan,
        code: &mut BTreeMap<Val, String>,
        setup: &mut String,
        tests: &mut Vec<String>,
    ) -> String {
        let shape = self.shape;
        let kept = self.kept(plan);
        let first = self.constant(shape.start(self.f, shape.counter));
        let body = &self.f.blocks[shape.order[1]].insts;
        let mut lists: BTreeMap<Val, Access> = BTreeMap::new();
        for inst in shape.insts(self.f) {
            let Some(element) = self.element(plan, inst) else {
                continue;
            };
            let Element {
                list,
                index,
                away,
                kind,
            } = element;
            let d = inst.dst.unwrap();
            let set = kept.get(&list);
            let back = set.and_then(|set| Some((set, *set.reads.get(&d)?)));
            // A load of a pair of elements that waits for a store of one of them is
            // slow, and the C compiler makes such a load when nothing is between the
            // two reads. The element is in a local, or its read keeps its check.
            if back.is_none() && matches!(inst.op, Op::ListGet { .. }) && self.reads_set(list, away)
            {
                continue;
            }
            let now = Access {
                away,
                bytes: matches!(inst.op, Op::BytesGet { .. }),
                kind,
                always_set: matches!(inst.op, Op::ListSet { .. })
                    && body.iter().any(|i| i.dst == Some(d)),
            };
            lists
                .entry(list)
                .and_modify(|a| {
                    a.away = a.away.join(away);
                    a.always_set |= now.always_set;
                })
                .or_insert(now);
            let at = match back {
                Some((set, back)) => set.name(back),
                None => format!("_at_{list}_{}[{index}]", shape.header),
            };
            let line = match inst.op {
                Op::ListSet { list, value, .. } => {
                    let word = if is_byte_kind(kind) {
                        format!("(uint8_t){value}")
                    } else {
                        list_word_in(kind, value)
                    };
                    let keep = set.map_or(String::new(), |set| set.keep(&word));
                    format!("{keep}{at} = {word}; {d} = {list};")
                }
                _ if kind == Kind::Bool => format!("{d} = ({at} != 0);"),
                _ if is_byte_kind(kind) => format!("{d} = {at};"),
                _ => format!("{d} = {};", list_word_out(kind, &at)),
            };
            code.insert(d, format!("  {line}\n"));
        }
        let more = format!(
            "{} {} {}",
            shape.counter,
            if shape.closed { "<=" } else { "<" },
            shape.bound
        );
        let mut enter = String::new();
        for (list, access) in lists {
            let at = format!("_at_{list}_{}", shape.header);
            let ty = if is_byte_kind(access.kind) {
                "uint8_t"
            } else {
                "uint64_t"
            };
            let changed = shape.changed.contains_key(&list);
            let constant = if changed { "" } else { "const " };
            let _ = writeln!(plan.declarations, "  {constant}{ty} *{at} = NULL;");
            if let Some(set) = kept.get(&list) {
                let mut loads = String::new();
                for n in 1..=set.most {
                    let name = set.name(n);
                    let _ = writeln!(plan.declarations, "  {ty} {name} = 0;");
                    let from = set.away - n;
                    let _ = write!(loads, " {name} = {at}[{} + {from}LL];", shape.counter);
                }
                // The elements are inside the list only when there is a first pass.
                let _ = write!(enter, " if ({more}) {{{loads} }}");
            }
            let kind = list_kind_of(access.kind);
            if access.always_set {
                // The first pass would copy a list with another owner.
                let _ = write!(
                    setup,
                    " if ({more}) {list} = rift_list_own({list}, {kind});"
                );
            }
            let _ = if changed {
                write!(
                    setup,
                    " int64_t _len_{list}; {at} = ({ty} *)rift_list_own_at({list}, {kind}, &_len_{list});"
                )
            } else {
                let find = if access.bytes {
                    "rift_bytes_span"
                } else if is_byte_kind(access.kind) {
                    "rift_list_byte_span"
                } else {
                    "rift_list_word_span"
                };
                write!(setup, " int64_t _len_{list} = {find}({list}, &{at});")
            };
            if first.is_none() && access.away.lo < 0 {
                tests.push(format!("{} >= {}LL", shape.counter, -access.away.lo));
            }
            // The largest index is the last value of the counter and the distance.
            let past = access.away.hi + i128::from(shape.closed);
            tests.push(format!("{} <= _len_{list} - {past}LL", shape.bound));
        }
        enter
    }
}

/// What a loop does with the elements of one list.
struct Access {
    /// The distances of the indexes from the counter.
    away: Range,
    bytes: bool,
    kind: Kind,
    /// Every pass sets an element.
    always_set: bool,
}

/// One element that the copy reaches through a pointer.
struct Element {
    /// The list before the loop.
    list: Val,
    index: Val,
    /// The distance of the index from the counter.
    away: Range,
    kind: Kind,
}

impl Element {
    /// The distance of the index from the counter, when it is the same in every pass.
    fn fixed(&self) -> Option<i128> {
        (self.away.lo == self.away.hi).then_some(self.away.lo)
    }
}

/// The one set of a list, in every pass, and the reads before it of the elements
/// that the last few passes set.
struct Kept {
    /// How the name of each local starts.
    names: String,
    /// The distance of the index of the set from the counter.
    away: i128,
    /// How many passes back the oldest element read was set.
    most: i128,
    /// How many passes ago each read's element was set.
    reads: BTreeMap<Val, i128>,
}

impl Kept {
    /// The local with the element that was set `back` passes ago.
    fn name(&self, back: i128) -> String {
        format!("{}_{back}", self.names)
    }

    /// Moves each local one pass back and keeps the word that this pass sets.
    fn keep(&self, word: &str) -> String {
        let mut line = String::new();
        for n in (2..=self.most).rev() {
            let _ = write!(line, "{} = {}; ", self.name(n), self.name(n - 1));
        }
        let _ = write!(line, "{} = {word}; ", self.name(1));
        line
    }
}

impl Plan {
    pub(super) fn bounded(&mut self, f: &Func, facts: &Facts) {
        for header in 0..f.blocks.len() {
            if let Some(shape) = Shape::find(self, f, facts, header)
                && let Some(copy) = self.bounded_copy(f, facts, &shape)
            {
                self.bounded.insert(header, copy);
            }
        }
    }

    fn bounded_copy(&mut self, f: &Func, facts: &Facts, shape: &Shape) -> Option<Bounded> {
        let mut best: Option<(Ranges, BTreeMap<Val, String>)> = None;
        for passes in PASSES {
            // A loop that always makes more passes would never use the copy.
            if shape.bound_int.is_some_and(|n| i128::from(n) > 1 << passes) {
                continue;
            }
            for start in STARTS {
                for outside in [false, true] {
                    let limits = Limits {
                        passes,
                        start,
                        outside,
                    };
                    let ranges = Ranges::settle(f, facts, shape, limits)?;
                    let code = ranges.unchecked(self);
                    if best.as_ref().is_none_or(|(_, b)| code.len() > b.len()) {
                        best = Some((ranges, code));
                    }
                }
            }
        }
        let (mut ranges, mut code) = best?;

        let mut setup = shape.setup.clone();
        let mut tests = Vec::new();
        let enter = ranges.elements(self, &mut code, &mut setup, &mut tests);
        if code.is_empty() {
            return None;
        }
        if let Some(bound) = shape.length {
            // The jump into the loop computed it.
            code.insert(bound, String::new());
        }
        if shape.bound_int.is_none() {
            tests.push(format!(
                "{} <= {}LL",
                shape.bound,
                1i64 << ranges.limits.passes
            ));
        }
        if ranges.constant(shape.start(f, shape.counter)).is_none() {
            tests.push(format!("{} >= 0", shape.counter));
        }
        let mut within = |v: Val, bits: u32| {
            let n = 1i64 << bits;
            tests.push(format!("{v} >= -{n}LL && {v} <= {n}LL"));
        };
        for (&p, &range) in &ranges.params {
            // A range that covers the kind holds whatever the loop starts with.
            if p != shape.counter
                && int_kind(f, p) == Some(IntKind::I64)
                && range != Range::of(IntKind::I64)
                && ranges.constant(shape.start(f, p)).is_none()
            {
                within(p, ranges.limits.start);
            }
        }
        for &v in &ranges.outside {
            within(v, OUTSIDE);
        }
        if tests.is_empty() {
            tests.push("true".into());
        }
        Some(Bounded {
            blocks: shape.order.iter().copied().collect(),
            setup,
            test: tests.join(" && "),
            enter,
            code,
        })
    }
}

#[cfg(test)]
mod tests;
