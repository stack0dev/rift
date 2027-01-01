//! Keeps the parts of a case or a record in values of their own where the whole is only
//! made to be taken apart, in the private copies of machine code
//! (`native::store::private`) and in compiled programs (`aot_c`).
//!
//! A small function that returns an `Option` or a `Result` stands in place of its call
//! (`inline`), so the code that makes `Some(x)` jumps to the code that tests the case and
//! reads `x`. Three changes take the case away:
//!
//! - `thread`: a block that tests the case of its parameter, where every jump to it passes
//!   a case that is known, goes into the end of each block that jumps there. That block
//!   then jumps to the side its case takes.
//! - `fold`: a test of a case that is known is a constant, and its branch a jump.
//! - `split`: a case or a record that is only read, changed, copied, given up, and passed
//!   to blocks that do the same is not made. Its parts are values, and parameters of those
//!   blocks. So a record that a loop changes in each pass is a few registers.
//!
//! A case that the run's `Err` path names (`Op::ErrMade`) is still made. No step moves or
//! is left out, and none of the instructions that go can stop the program. As in `moves`,
//! each change is proposed and `verify` decides.

use super::dominance::reverse_postorder;
use super::loops::Facts;
use super::{Block, Const, End, Func, Inst, Kind, Op, Part, Target, Val};
use crate::span::Span;
use std::collections::{HashMap, HashSet};

/// The most changes of one function that are tried. Each costs a copy and a `verify` of
/// the function.
const TRIED: usize = 32;

/// The most instructions that the changes of one function read, so a long function gets
/// fewer.
const WORK: usize = 1 << 17;

/// The most instructions of a block that `thread` copies.
const MOST_COPIED: usize = 8;

/// The most values of a web that `split` takes apart, and the most parts of each.
const MOST_VALUES: usize = 64;
const MOST_PARTS: usize = 16;

/// How many parameters in a row are followed to find a case.
const DEEPEST: usize = 4;

/// `f` and its function values with the changes above that `verify` accepts, or `None`
/// when there is none.
pub(crate) fn lower(f: &Func, audited: bool) -> Option<Func> {
    let mut out = lower_one(f, audited);
    for (i, lambda) in f.lambdas.iter().enumerate() {
        if let Some(lambda) = lower_one(lambda, audited) {
            out.get_or_insert_with(|| f.clone()).lambdas[i] = lambda;
        }
    }
    out
}

fn lower_one(f: &Func, audited: bool) -> Option<Func> {
    let makes = |i: &Inst| made(&i.op).is_some();
    if !(f.blocks.iter().flat_map(|b| &b.insts)).any(makes) {
        return None;
    }
    let size: usize = f.blocks.iter().map(|b| b.insts.len()).sum();
    let mut left = (WORK / size.max(1)).clamp(1, TRIED);
    // `verify` sees the joined blocks with the first change after them.
    let joined = join(f);
    let f = joined.as_ref().unwrap_or(f);
    let mut best: Option<Func> = None;
    // Whether `verify` accepted the change, or `None` when there was none to try.
    let mut attempt = |change: &dyn Fn(&Func) -> Option<Func>| -> Option<bool> {
        if left == 0 {
            return None;
        }
        let mut changed = change(best.as_ref().unwrap_or(f))?;
        left -= 1;
        super::prove::drop_unreached(&mut changed);
        super::own::compact(&mut changed);
        let accepted = super::verify(&changed, audited).is_ok();
        if accepted {
            best = Some(changed);
        }
        Some(accepted)
    };
    while attempt(&thread) == Some(true) {
        attempt(&give_up_early);
    }
    attempt(&fold);
    // A change that is refused leaves its place, so the next one is looked for after it.
    let mut skipped = 0;
    while skipped <= MOST_SKIPPED
        && let Some(accepted) = attempt(&|f| split(f, skipped))
    {
        if !accepted {
            skipped += 1;
        }
    }
    best
}

/// The most splits that `verify` may refuse before the pass ends.
const MOST_SKIPPED: usize = 4;

/// The case that `op` makes, or `None` for a record, with its parts.
fn made(op: &Op) -> Option<(Option<u16>, &[Val])> {
    match op {
        Op::MakeVariant { tag, values } => Some((Some(*tag), values)),
        Op::MakeRecord { fields } => Some((None, fields)),
        _ => None,
    }
}

/// The parameters of each block, by their values: the block and the place in its list.
fn places(f: &Func) -> HashMap<Val, (usize, usize)> {
    (f.blocks.iter().enumerate())
        .flat_map(|(at, b)| (b.params.iter().enumerate()).map(move |(i, &p)| (p, (at, i))))
        .collect()
}

/// The tag of the case `v`, when every path gives it one.
fn tag(facts: &Facts, places: &HashMap<Val, (usize, usize)>, v: Val, deep: usize) -> Option<u16> {
    if let Some(op) = facts.def(v) {
        return made(op)?.0;
    }
    let &(block, i) = places.get(&v)?;
    let deep = deep.checked_sub(1)?;
    let mut tags =
        (facts.incoming[block].iter()).map(|(_, target)| tag(facts, places, target.args[i], deep));
    let first = tags.next()??;
    tags.all(|t| t == Some(first)).then_some(first)
}

fn fresh(f: &mut Func, kind: Kind) -> Val {
    f.kinds.push(kind);
    Val(f.kinds.len() as u32 - 1)
}

/// Makes each read of a key of `to` in `b` a read of its value.
fn rename(b: &mut Block, to: &HashMap<Val, Val>) {
    let new = |v: &mut Val| *v = to.get(v).copied().unwrap_or(*v);
    for i in &mut b.insts {
        i.op.each_operand_mut(new);
    }
    b.end.each_operand_mut(new);
}

/// `rename` for every block of `f`. The value of a key can be a key too.
fn rename_all(f: &mut Func, names: &HashMap<Val, Val>) {
    let names = (names.keys())
        .map(|&v| {
            let mut to = v;
            while let Some(&next) = names.get(&to) {
                to = next;
            }
            (v, to)
        })
        .collect();
    f.blocks.iter_mut().for_each(|b| rename(b, &names));
}

/// `f` with each block that one jump reaches at the end of the block that jumps there.
fn join(f: &Func) -> Option<Func> {
    let mut out = f.clone();
    let mut incoming = vec![0; f.blocks.len()];
    for t in f.blocks.iter().flat_map(|b| b.end.each_target()) {
        incoming[t.block.0 as usize] += 1;
    }
    let mut names = HashMap::new();
    for at in 0..out.blocks.len() {
        while let End::Jump(to) = &out.blocks[at].end {
            let next = to.block.0 as usize;
            let context = out.context_at_end(&out.blocks[at]);
            if incoming[next] != 1 || next <= at || out.blocks[next].inlined != context {
                break;
            }
            // The block left behind is reached by nothing.
            let args = to.args.clone();
            let next = &mut out.blocks[next];
            names.extend(next.params.drain(..).zip(args));
            let insts = std::mem::take(&mut next.insts);
            let end = std::mem::replace(&mut next.end, End::Return(Val(0)));
            out.blocks[at].insts.extend(insts);
            out.blocks[at].end = end;
        }
    }
    if out == *f {
        return None;
    }
    rename_all(&mut out, &names);
    super::prove::drop_unreached(&mut out);
    Some(out)
}

/// `f` with the first block that tests a case, which every jump to it knows, in the ends
/// of the blocks that jump there.
fn thread(f: &Func) -> Option<Func> {
    let facts = Facts::collect(f);
    let places = places(f);
    let order = reverse_postorder(f);
    (1..f.blocks.len()).find_map(|at| thread_block(f, &facts, &places, &order, at))
}

fn thread_block(
    f: &Func,
    facts: &Facts,
    places: &HashMap<Val, (usize, usize)>,
    order: &[usize],
    at: usize,
) -> Option<Func> {
    let block = &f.blocks[at];
    let End::Branch { cond, then, els } = &block.end else {
        return None;
    };
    let &Op::TagIs { a, tag: wanted } = facts.def(*cond)? else {
        return None;
    };
    let place = block.params.iter().position(|&p| p == a)?;
    let incoming = &facts.incoming[at];
    let sides = [then, els].map(|t| t.block.0 as usize);
    if block.insts.len() > MOST_COPIED
        || sides[0] == sides[1]
        || sides.iter().any(|&s| facts.incoming[s].len() != 1)
        || !block.insts.iter().any(|i| i.dst == Some(*cond))
    {
        return None;
    }
    // The side that each block that jumps here takes.
    let mut from = Vec::new();
    for &(p, target) in incoming {
        let jumps = matches!(f.blocks[p].end, End::Jump(_));
        // A jump back would take the test of a loop out of its first block.
        if !jumps || p >= at || f.context_at_end(&f.blocks[p]) != block.inlined {
            return None;
        }
        let known = tag(facts, places, target.args[place], DEEPEST)?;
        from.push((p, target, usize::from(known != wanted)));
    }

    // What the blocks after this one read of it becomes a parameter of each side, and of
    // each block where the two meet.
    let borrowed = f.borrowed();
    let own: Vec<Val> = (block.params.iter().copied())
        .chain(block.insts.iter().filter_map(|i| i.dst))
        .collect();
    let live = super::liveness(f);
    let mut out = f.clone();
    let mut passed: [Vec<Val>; 2] = Default::default();
    let mut renamed: Vec<HashMap<Val, Val>> = vec![HashMap::new(); f.blocks.len()];
    for &v in &own {
        let after: Vec<usize> = (order.iter().copied())
            .filter(|&b| b != at && live.live_in[b].contains(v))
            .collect();
        if after.is_empty() {
            continue;
        }
        if borrowed.contains(v) {
            return None;
        }
        let from = givers(facts, sides, &after);
        // The value that is `v` in each block that gives itself one.
        let mut given = HashMap::new();
        for &b in after.iter().filter(|&b| from[b] == *b) {
            let param = fresh(&mut out, f.kind(v));
            out.blocks[b].params.push(param);
            given.insert(b, param);
        }
        for &b in &after {
            renamed[b].insert(v, given[&from[&b]]);
        }
        for (side, b) in sides.iter().enumerate() {
            if given.contains_key(b) {
                passed[side].push(v);
            }
        }
        for &b in &after {
            out.blocks[b].end.each_target_mut(|t| {
                let to = t.block.0 as usize;
                if given.contains_key(&to) && !sides.contains(&to) {
                    t.args.push(v);
                }
            });
        }
    }
    for (b, renamed) in out.blocks.iter_mut().zip(&renamed) {
        rename(b, renamed);
    }

    for (p, target, side) in from {
        let mut to: HashMap<Val, Val> = (block.params.iter().copied())
            .zip(target.args.iter().copied())
            .collect();
        for i in &block.insts {
            let mut i = i.clone();
            if i.dst == Some(*cond) {
                // `side` 0 is the one that a true condition takes.
                i.op = Op::Const(Const::Bool(side == 0));
            }
            i.op.each_operand_mut(|v| *v = to.get(v).copied().unwrap_or(*v));
            if let Some(d) = &mut i.dst {
                let new = fresh(&mut out, f.kind(*d));
                to.insert(*d, new);
                *d = new;
            }
            out.blocks[p].insts.push(i);
        }
        let side_target = [then, els][side];
        let args = (side_target.args.iter().chain(&passed[side]))
            .map(|v| to.get(v).copied().unwrap_or(*v))
            .collect();
        out.blocks[p].end = End::Jump(Target {
            block: side_target.block,
            args,
        });
    }
    Some(out)
}

/// The block that gives each of `after`, the blocks where a value of the block before
/// `sides` is live, that value: a side, the block itself where two values meet, or else
/// the one that gives it to every block that jumps there.
fn givers(facts: &Facts, sides: [usize; 2], after: &[usize]) -> HashMap<usize, usize> {
    let mut from: HashMap<usize, usize> = (after.iter().copied())
        .filter(|b| sides.contains(b))
        .map(|b| (b, b))
        .collect();
    loop {
        let mut changed = false;
        for &b in after {
            if from.get(&b) == Some(&b) {
                continue;
            }
            let mut found = (facts.incoming[b].iter()).filter_map(|(p, _)| from.get(p).copied());
            // A block that jumps back may have no answer yet.
            let Some(first) = found.next() else { continue };
            let giver = if found.all(|g| g == first) { first } else { b };
            changed |= from.insert(b, giver) != Some(giver);
        }
        if !changed {
            return from;
        }
    }
}

/// `f` with each parameter that is only given up given up by the blocks that pass it. So
/// two cases with different tags do not meet there.
fn give_up_early(f: &Func) -> Option<Func> {
    let facts = Facts::collect(f);
    let mut gone = Vec::new();
    for (at, b) in f.blocks.iter().enumerate().skip(1) {
        let jumps = |&(p, _): &(usize, &Target)| matches!(f.blocks[p].end, End::Jump(_));
        if !facts.incoming[at].iter().all(jumps) {
            continue;
        }
        for (place, &v) in b.params.iter().enumerate() {
            let drop = (b.insts.iter()).position(|i| matches!(i.op, Op::Drop { a } if a == v));
            if let Some(drop) = drop
                && facts.uses[v.0 as usize] == 1
            {
                gone.push((at, place, b.insts[drop].span));
            }
        }
    }
    if gone.is_empty() {
        return None;
    }
    let mut out = f.clone();
    for &(at, place, span) in gone.iter().rev() {
        let v = out.blocks[at].params.remove(place);
        (out.blocks[at].insts).retain(|i| !matches!(i.op, Op::Drop { a } if a == v));
        for b in &mut out.blocks {
            if let End::Jump(t) = &mut b.end
                && t.block.0 as usize == at
            {
                let a = t.args.remove(place);
                b.insts.push(Inst {
                    dst: None,
                    op: Op::Drop { a },
                    span,
                });
            }
        }
    }
    Some(out)
}

/// `f` with each test of a case that is known as a constant, and its branches as jumps.
fn fold(f: &Func) -> Option<Func> {
    let facts = Facts::collect(f);
    let places = places(f);
    let mut known = HashMap::new();
    for i in f.blocks.iter().flat_map(|b| &b.insts) {
        if let (&Op::TagIs { a, tag: wanted }, Some(d)) = (&i.op, i.dst)
            && let Some(tag) = tag(&facts, &places, a, DEEPEST)
        {
            known.insert(d, tag == wanted);
        }
    }
    if known.is_empty() {
        return None;
    }
    let mut out = f.clone();
    for b in &mut out.blocks {
        for i in &mut b.insts {
            if let Some(&holds) = i.dst.and_then(|d| known.get(&d)) {
                i.op = Op::Const(Const::Bool(holds));
            }
        }
        if let End::Branch { cond, then, els } = &b.end
            && let Some(&holds) = known.get(cond)
        {
            b.end = End::Jump(if holds { then } else { els }.clone());
        }
    }
    Some(out)
}

/// How an instruction reads a case or a record.
enum Read {
    /// A part, as a number.
    Number(usize),
    /// A copy of a part.
    Copy(usize),
    /// A part, borrowed.
    Borrow(usize),
    /// A copy of the whole.
    Whole,
    /// Some parts are replaced, and the rest moves to the result.
    Update,
    Drop,
}

/// The case or record that `op` reads the parts of, or gives up, and how.
fn read(op: &Op) -> Option<(Val, Read)> {
    let read = match *op {
        Op::PayloadNumber { a, index } | Op::FieldNumber { record: a, index } => {
            (a, Read::Number(index as usize))
        }
        // What a `TakeField` leaves is not read again.
        Op::Payload { a, index }
        | Op::Field { record: a, index }
        | Op::TakeField { record: a, index } => (a, Read::Copy(index as usize)),
        Op::Borrow {
            holder,
            part: Part::Payload(index) | Part::Field(index),
        } => (holder, Read::Borrow(index as usize)),
        Op::Dup { a } => (a, Read::Whole),
        Op::UpdateRecord { base, .. } => (base, Read::Update),
        Op::Drop { a } => (a, Read::Drop),
        _ => return None,
    };
    Some(read)
}

/// Where each value of a function is defined and read.
struct Uses<'a> {
    f: &'a Func,
    facts: Facts<'a>,
    places: HashMap<Val, (usize, usize)>,
    /// The instructions that read each value, with their results.
    readers: Vec<Vec<&'a Inst>>,
    /// The parameters that each value is passed to.
    passed: Vec<Vec<Val>>,
}

impl<'a> Uses<'a> {
    fn of(f: &'a Func) -> Uses<'a> {
        let mut uses = Uses {
            f,
            facts: Facts::collect(f),
            places: places(f),
            readers: vec![Vec::new(); f.kinds.len()],
            passed: vec![Vec::new(); f.kinds.len()],
        };
        for b in &f.blocks {
            for i in &b.insts {
                i.op.each_operand(|v, _| uses.readers[v.0 as usize].push(i));
            }
            for t in b.end.each_target() {
                let params = &f.blocks[t.block.0 as usize].params;
                for (v, &p) in t.args.iter().zip(params) {
                    uses.passed[v.0 as usize].push(p);
                }
            }
        }
        uses
    }

    /// The number in the box `v` that one instruction takes.
    fn boxed(&self, v: Val) -> Option<Val> {
        match self.facts.def(v) {
            Some(&Op::Box { a }) if self.facts.uses[v.0 as usize] == 1 => Some(a),
            _ => None,
        }
    }
}

/// `f` without the cases or the records of the web that comes after `skipped` others.
fn split(f: &Func, skipped: usize) -> Option<Func> {
    let uses = Uses::of(f);
    let mut seen = HashSet::new();
    (f.blocks.iter().flat_map(|b| &b.insts))
        .filter(|i| made(&i.op).is_some())
        .filter_map(|i| i.dst)
        .filter_map(|v| Web::of(&uses, v, &mut seen))
        .nth(skipped)
        .map(|web| web.apply(&uses))
}

/// Cases or records that are made from each other or passed to one parameter, and that
/// nothing reads but for their parts. The parts take their place all together.
struct Web {
    /// The values, each before the ones found from it.
    values: Vec<Val>,
    /// The kind of each part: that of a number that is boxed wherever the part is given,
    /// else `Value`.
    kinds: Vec<Kind>,
}

impl Web {
    /// The web of `first`, when no value of it is in `seen`, which gets its values.
    fn of(uses: &Uses, first: Val, seen: &mut HashSet<Val>) -> Option<Web> {
        if seen.contains(&first) {
            return None;
        }
        let mut values = Vec::new();
        let mut shape = None;
        let mut todo = vec![first];
        while let Some(v) = todo.pop() {
            if values.contains(&v) {
                continue;
            }
            // A value that was seen is the rest of a web that was given up.
            if !seen.insert(v) || values.len() == MOST_VALUES {
                return None;
            }
            values.push(v);
            match uses.facts.def(v) {
                Some(&Op::Dup { a: from } | &Op::UpdateRecord { base: from, .. }) => {
                    todo.push(from);
                }
                Some(op) => {
                    let (tag, parts) = made(op)?;
                    let this = (tag, parts.len());
                    if *shape.get_or_insert(this) != this || parts.len() > MOST_PARTS {
                        return None;
                    }
                }
                None => {
                    let &(block, place) = uses.places.get(&v)?;
                    let incoming = uses.facts.incoming[block].iter();
                    todo.extend(incoming.map(|(_, target)| target.args[place]));
                }
            }
            let (readers, passed) = (&uses.readers[v.0 as usize], &uses.passed[v.0 as usize]);
            // Else a `return` reads it.
            if readers.len() + passed.len() != uses.facts.uses[v.0 as usize] {
                return None;
            }
            for i in readers {
                match read(&i.op)? {
                    (whole, _) if whole != v => return None,
                    (_, Read::Whole | Read::Update) => todo.extend(i.dst),
                    _ => {}
                }
            }
            todo.extend(passed);
        }
        let (_, parts) = shape?;
        let kinds: Vec<Kind> = (0..parts).map(|k| part_kind(uses, &values, k)).collect();
        // A number has no holder to borrow it from.
        let lends = |i: &&Inst| match read(&i.op) {
            Some((_, Read::Borrow(k))) => kinds[k] != Kind::Value,
            _ => false,
        };
        if (values.iter()).any(|v| uses.readers[v.0 as usize].iter().any(lends)) {
            return None;
        }
        Some(Web { values, kinds })
    }

    /// The parts of each value of the web, with new values in `out` for those that no
    /// instruction gives yet.
    fn parts(&self, uses: &Uses, out: &mut Func) -> HashMap<Val, Vec<Val>> {
        let mut parts: HashMap<Val, Vec<Val>> = HashMap::new();
        // A copy or a change comes after the value it is made from.
        while parts.len() < self.values.len() {
            let found = parts.len();
            for &v in &self.values {
                if parts.contains_key(&v) {
                    continue;
                }
                let kinds = self.kinds.iter();
                let given: Vec<Val> = match uses.facts.def(v) {
                    None => kinds.map(|&kind| fresh(out, kind)).collect(),
                    Some(&Op::Dup { a }) => {
                        let Some(from) = parts.get(&a) else { continue };
                        (kinds.zip(from))
                            .map(|(&kind, &part)| match kind {
                                Kind::Value => fresh(out, kind),
                                _ => part,
                            })
                            .collect()
                    }
                    Some(Op::UpdateRecord {
                        base,
                        values,
                        positions,
                    }) => {
                        let Some(from) = parts.get(base) else {
                            continue;
                        };
                        let mut from = from.clone();
                        for (&value, &p) in values.iter().zip(positions) {
                            let p = p as usize;
                            let boxes =
                                self.kinds[p] == Kind::Value && uses.f.kind(value) != Kind::Value;
                            from[p] = if boxes {
                                fresh(out, Kind::Value)
                            } else {
                                value
                            };
                        }
                        from
                    }
                    Some(op) => {
                        let (_, values) = made(op).expect("`of` found how each value is made");
                        (kinds.zip(values))
                            .map(|(&kind, &part)| match kind {
                                Kind::Value => part,
                                _ => uses.boxed(part).expect("`part_kind` found the box"),
                            })
                            .collect()
                    }
                };
                parts.insert(v, given);
            }
            assert!(
                parts.len() > found,
                "a web holds the value that each copy and change is made from"
            );
        }
        parts
    }

    /// The function without the values of the web.
    fn apply(&self, uses: &Uses) -> Func {
        let mut out = uses.f.clone();
        let parts = self.parts(uses, &mut out);
        // The boxes of the numbers go with the values that take them.
        let boxes: HashSet<Val> = (self.values.iter())
            .filter_map(|&v| made(uses.facts.def(v)?))
            .flat_map(|(_, values)| values.iter().zip(&self.kinds))
            .filter(|&(_, &kind)| kind != Kind::Value)
            .map(|(&v, _)| v)
            .collect();
        let mut names = HashMap::new();
        for (b, from) in out.blocks.iter_mut().zip(&uses.f.blocks) {
            let mut insts = Vec::with_capacity(b.insts.len());
            for i in &from.insts {
                let goes =
                    |d: Val| boxes.contains(&d) || parts.contains_key(&d) && made(&i.op).is_some();
                match read(&i.op) {
                    _ if i.dst.is_some_and(goes) => {}
                    Some((whole, how)) if parts.contains_key(&whole) => {
                        self.rewrite(
                            i,
                            whole,
                            how,
                            &parts,
                            &mut out.kinds,
                            &mut names,
                            &mut insts,
                        );
                    }
                    _ => insts.push(i.clone()),
                }
            }
            b.insts = insts;
            let spread = |list: &mut Vec<Val>, params: &[Val]| {
                *list = (list.iter().zip(params))
                    .flat_map(|(v, p)| match parts.contains_key(p) {
                        true => parts[v].clone(),
                        false => vec![*v],
                    })
                    .collect();
            };
            spread(&mut b.params, &from.params);
            b.end.each_target_mut(|t| {
                spread(&mut t.args, &uses.f.blocks[t.block.0 as usize].params);
            });
        }
        rename_all(&mut out, &names);
        out
    }

    /// Adds to `insts` what `i`, which reads `whole`, does with its parts. `names` gets the
    /// results that are a part now.
    #[allow(clippy::too_many_arguments)]
    fn rewrite(
        &self,
        i: &Inst,
        whole: Val,
        how: Read,
        parts: &HashMap<Val, Vec<Val>>,
        kinds: &mut Vec<Kind>,
        names: &mut HashMap<Val, Val>,
        insts: &mut Vec<Inst>,
    ) {
        let inst = |dst, op| Inst {
            dst,
            op,
            span: i.span,
        };
        let from = &parts[&whole];
        let owned = |k: usize| self.kinds[k] == Kind::Value;
        match (how, i.dst) {
            (Read::Number(k), Some(d)) if owned(k) => {
                let kind = kinds[d.0 as usize];
                kinds.push(Kind::Value);
                let copy = Val(kinds.len() as u32 - 1);
                insts.push(inst(Some(copy), Op::Dup { a: from[k] }));
                insts.push(inst(Some(d), Op::Unbox { a: copy, kind }));
            }
            (Read::Number(k) | Read::Borrow(k), Some(d)) => {
                names.insert(d, from[k]);
            }
            (Read::Copy(k), Some(d)) => {
                let a = from[k];
                let op = if owned(k) {
                    Op::Dup { a }
                } else {
                    Op::Box { a }
                };
                insts.push(inst(Some(d), op));
            }
            (Read::Whole, Some(d)) => {
                for (k, (&a, &copy)) in from.iter().zip(&parts[&d]).enumerate() {
                    if owned(k) {
                        insts.push(inst(Some(copy), Op::Dup { a }));
                    }
                }
            }
            (Read::Update, Some(d)) => {
                let Op::UpdateRecord {
                    values, positions, ..
                } = &i.op
                else {
                    unreachable!("`read` found the update");
                };
                for (&value, &p) in values.iter().zip(positions) {
                    let p = p as usize;
                    if owned(p) {
                        give_up(insts, names, from[p], i.span);
                        if parts[&d][p] != value {
                            insts.push(inst(Some(parts[&d][p]), Op::Box { a: value }));
                        }
                    }
                }
            }
            _ => {
                for (_, &a) in from.iter().enumerate().filter(|&(k, _)| owned(k)) {
                    give_up(insts, names, a, i.span);
                }
            }
        }
    }
}

/// The kind of part `k` of the values of a web: that of a number when each value is made
/// with a number there.
fn part_kind(uses: &Uses, values: &[Val], k: usize) -> Kind {
    let mut kinds = values.iter().filter_map(|&v| match uses.facts.def(v)? {
        Op::UpdateRecord {
            values, positions, ..
        } => {
            let at = positions.iter().position(|&p| p as usize == k)?;
            Some(uses.f.kind(values[at]))
        }
        op => {
            let (_, parts) = made(op)?;
            Some(uses.boxed(parts[k]).map_or(Kind::Value, |n| uses.f.kind(n)))
        }
    });
    let first = kinds.next().unwrap_or(Kind::Value);
    if kinds.all(|kind| kind == first) {
        first
    } else {
        Kind::Value
    }
}

/// Gives up the part `a` after `insts`. When the last of them that reads it is a copy of
/// it, the copy is the part itself.
fn give_up(insts: &mut Vec<Inst>, names: &mut HashMap<Val, Val>, a: Val, span: Span) {
    let reads = |i: &Inst| (i.op.uses().iter()).any(|v| names.get(v).unwrap_or(v) == &a);
    let last = insts.iter().rposition(reads);
    if let Some(at) = last
        && let Inst {
            dst: Some(copy),
            op: Op::Dup { .. },
            ..
        } = insts[at]
    {
        insts.remove(at);
        names.insert(copy, a);
    } else {
        insts.push(Inst {
            dst: None,
            op: Op::Drop { a },
            span,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    const PARTS: &str = "module t
type S = union {
  Round(I64)
  Wide(I64, Text)
}
type P = record { x: I64, y: F64, t: Text }
function half(n: I64) -> Option<I64> {
  if n % 2 == 0 { return Some(n / 2) }
  return None
}
function named(n: I64) -> Result<Text, Text> {
  if n < 0 { return Err(\"negative\") }
  if n > 9 { return Err(\"big\") }
  return Ok(text_of_int(n))
}
function area(s: S) -> I64 {
  return match s { S.Round(r) => r * r S.Wide(a, t) => a + text_length(t) }
}
function first<T>(from: List<T>, n: I64) -> Option<T> {
  if n > 3 { return Some(from[0]) }
  return None
}
type Pair<T> = record { a: T, b: I64 }
function pair<T>(from: List<T>) -> Pair<T> { return Pair<T> { a: from[0], b: 1 } }
function moved(p: P, by: I64) -> P { return P { ..p, x: p.x + by } }
function keep(p: P) -> P { if p.x > 3 { return keep(moved(p, 0 - 1)) } return p }
";

    /// `t.f` with `body`, with small functions in it, after the pass, and how many cases
    /// and records it makes before and after.
    fn lowered(body: &str) -> (Func, usize, usize) {
        let src = format!("{PARTS}function f(n: I64, q: P) -> I64 {{\n{body}\n}}\n");
        let (mut ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        ws.no_audit_of_proofs();
        let f = ws.typed(ws.lookup("t", "f").unwrap());
        let f = f.unwrap_or_else(|_| panic!("{:?}", ws.diagnostics()));
        let f = super::super::inline::lower(
            f,
            |id| ws.typed(id).ok(),
            super::super::Checks::each(false),
        )
        .unwrap_or_else(|| f.clone());
        let count = |f: &Func| {
            (f.blocks.iter().flat_map(|b| &b.insts))
                .filter(|i| made(&i.op).is_some() || matches!(i.op, Op::UpdateRecord { .. }))
                .count()
        };
        let out = lower(&f, false).unwrap_or_else(|| f.clone());
        let (before, after) = (count(&f), count(&out));
        (out, before, after)
    }

    #[test]
    fn a_case_that_is_made_and_matched_is_not_made() {
        for body in [
            "  match half(n) { Some(h) => { return h } None => { return 1 } }",
            "  return match half(n) { Some(h) => match half(h) { Some(k) => k None => h } None => 0 }",
            "  return area(if n > 3 { S.Round(n) } else { S.Wide(n, \"ab\") })",
            "  const s = S.Wide(n, \"ab\")\n  return area(s) + area(s)",
            "  match first<I64>([n], n) { Some(h) => { return h } None => { return 1 } }",
            "  var o = pair<I64>([n])\n  if n % 2 == 0 { o = Pair<I64> { a: n, b: 2 } }\n  return o.a + o.b",
            "  var o = Pair<I64> { a: n, b: 2 }\n  if n % 2 == 0 { o = pair<I64>([n]) }\n  return o.a + o.b",
        ] {
            let (out, before, after) = lowered(body);
            assert!(before > 0 && after == 0, "{before} {after} {body}\n{out}");
            let tests = |i: &Inst| matches!(i.op, Op::TagIs { .. });
            assert!(
                !out.blocks.iter().flat_map(|b| &b.insts).any(tests),
                "{out}"
            );
        }
    }

    #[test]
    fn an_err_that_the_error_path_names_is_still_made() {
        let (out, before, after) = lowered(
            "  match named(n) { Ok(t) => { return text_length(t) } Err(e) => { return 0 } }",
        );
        assert_eq!((before, after), (3, 2), "{out}");
    }

    #[test]
    fn a_record_that_a_loop_changes_is_not_made() {
        for body in [
            "  var p = P { x: n, y: 0.5, t: \"a\" }
  for i in list_range(0, n) { p = moved(p, i) }
  return p.x + text_length(p.t)",
            "  var p = P { x: n, y: 0.5, t: \"a\" }
  for i in list_range(0, n) {
    if i % 3 == 0 { p = P { ..p, t: p.t + \"b\" } } else { p = P { ..p, y: p.y + 1.0 } }
  }
  return p.x + text_length(p.t)",
            "  var p = P { x: 1, y: 0.5, t: \"a\" }
  var o = p
  for i in list_range(0, n) {
    const before = p
    p = P { x: o.x + i, y: o.y, t: before.t }
    o = before
  }
  return p.x + o.x",
        ] {
            let (out, before, after) = lowered(body);
            assert!(before > 0 && after == 0, "{before} {after} {body}\n{out}");
        }
    }

    #[test]
    fn a_whole_that_something_else_reads_is_still_made() {
        for body in [
            // A call takes it, a list holds it, and it is compared.
            "  return keep(P { x: n, y: 0.5, t: \"a\" }).x",
            "  const l = [P { x: n, y: 0.5, t: \"a\" }]\n  return l[0].x",
            "  const p = P { x: n, y: 0.5, t: \"a\" }\n  if p == q { return 1 }\n  return 0",
            // One of the values that reach the loop is a parameter of the function.
            "  var p = q\n  for i in list_range(0, n) { p = P { ..p, x: i } }\n  return p.x",
        ] {
            let (out, before, after) = lowered(body);
            assert!(
                before > 0 && after == before,
                "{before} {after} {body}\n{out}"
            );
        }
    }
}
