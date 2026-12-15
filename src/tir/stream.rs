//! Replace private lists used only by text_join or json_text(Json.Array(...))
//! with a count for repeated literals or a byte buffer for generated values.
//! Keep every step at its original location, including the final call.
use super::{Const, End, Func, Inst, Kind, Op, Proved, Val, loops::Facts};
use crate::check::{IntKind, SymbolId};
use crate::compile::Arith;
use crate::value::{Bytes, Value};
use crate::vm::Builtin;

pub(crate) fn lower(f: &Func, audit: bool) -> Option<Func> {
    if !f.blocks.iter().flat_map(|b| &b.insts).any(|i| {
        matches!(
            i.op,
            Op::CallExtern {
                builtin: Some(Builtin::TextJoin | Builtin::JsonText),
                ..
            }
        )
    }) {
        return None;
    }
    let facts = Facts::collect(f);
    let mut copy = None;
    for (bi, header) in f.blocks.iter().enumerate() {
        let End::Branch { then, els, .. } = &header.end else {
            continue;
        };
        let body = then.block.0 as usize;
        let End::Jump(back) = &f.blocks[body].end else {
            continue;
        };
        if back.block.0 as usize != bi || facts.incoming[body].len() != 1 {
            continue;
        }
        let [x, y] = facts.incoming[bi].as_slice() else {
            continue;
        };
        let (entry, init) = if x.0 == body { *y } else { *x };
        if !matches!(f.blocks[entry].end, End::Jump(_)) {
            continue;
        }
        let mut exit = els.block.0 as usize;
        if let End::Jump(t) = &f.blocks[exit].end
            && facts.incoming[exit].len() == 1
            && f.blocks[exit]
                .insts
                .iter()
                .all(|i| matches!(i.op, Op::Drop { .. }))
        {
            exit = t.block.0 as usize;
        }
        if facts.incoming[exit].len() != 1 {
            continue;
        }
        for (j, &list) in header.params.iter().enumerate() {
            let root = init.args[j];
            let out = back.args[j];
            let Some(&Op::ListPush {
                list: source,
                value,
            }) = facts.def(out)
            else {
                continue;
            };
            if source != list
                || f.kind(value) != Kind::Value
                || facts.uses[value.0 as usize] != 1
                || !f.blocks[body].insts.iter().any(|i| i.dst == Some(value))
                || facts.uses[root.0 as usize] != 1
                || facts.uses[out.0 as usize] != 1
                || !matches!(facts.def(root), Some(Op::MakeList {items}) if items.is_empty())
                || !f.blocks[entry].insts.iter().any(|i| i.dst == Some(root))
                || !f.blocks[body].insts.iter().any(|i| i.dst == Some(out))
            {
                continue;
            }
            let Some(consumer) = Consumer::find(f, &facts, exit, list, value) else {
                continue;
            };
            let g = copy.get_or_insert_with(|| f.clone());
            let initial = g.blocks[entry]
                .insts
                .iter()
                .position(|i| i.dst == Some(root))?;
            let (push, finish) = match consumer.kind {
                Output::Repeat(sep) => {
                    g.blocks[entry].insts[initial].op = Op::Const(Const::Int(0));
                    let item = count_push(g, body, root, list, out, value)?;
                    // Load the literal once at the join. The join takes it.
                    // The scalar count needs no drop.
                    let tail = &mut g.blocks[exit].insts;
                    tail.retain(|i| !matches!(i.op, Op::Drop {a} if a == list));
                    let pos = tail.iter().position(|i| i.dst == Some(consumer.dst))?;
                    tail[pos].op = consumer.call(Builtin::JoinRepeat, vec![list, sep, value]);
                    tail.insert(pos, item);
                    continue;
                }
                Output::Join(sep) => {
                    // The literal is immutable and the preheader always
                    // reaches the loop. Its drop stays after the join.
                    let tail = &mut g.blocks[exit].insts;
                    let pos = tail.iter().position(|i| i.dst == Some(sep))?;
                    let literal = tail.remove(pos);
                    let span = literal.span;
                    g.blocks[entry].insts.push(literal);
                    let push = pieces(&mut g.blocks[body].insts, &facts, out, value)
                        .map(|parts| {
                            join_parts(g, &facts, [entry, body, exit], list, sep, parts, span)
                        })
                        .unwrap_or((Builtin::JoinPush, vec![list, sep, value]));
                    (push, (Builtin::JoinFinish, vec![list, sep]))
                }
                Output::Json(array) => {
                    g.blocks[exit].insts.retain(|i| i.dst != Some(array));
                    for i in &mut g.blocks[exit].insts {
                        if let Op::Drop { a } = &mut i.op
                            && *a == array
                        {
                            *a = list;
                        }
                    }
                    (
                        (Builtin::JsonPush, vec![list, value]),
                        (Builtin::JsonFinish, vec![list]),
                    )
                }
            };
            g.blocks[entry].insts[initial].op = Op::ConstValue(g.values.len() as u32);
            g.values.push(Value::Bytes(Bytes::new()));
            for (block, dst, (builtin, args)) in [(body, out, push), (exit, consumer.dst, finish)] {
                let inst = g.blocks[block]
                    .insts
                    .iter_mut()
                    .find(|i| i.dst == Some(dst))?;
                inst.op = consumer.call(builtin, args);
            }
        }
    }
    let mut body = copy?;
    super::own::compact(&mut body);
    super::verify(&body, audit).ok()?;
    Some(body)
}

/// Replace a push of a literal with a checked increment. Count actual
/// iterations so the loop can use any condition. Keep every step in place.
fn count_push(
    g: &mut Func,
    body: usize,
    root: Val,
    list: Val,
    out: Val,
    value: Val,
) -> Option<Inst> {
    for v in [root, list, out] {
        g.kinds[v.0 as usize] = Kind::Int(IntKind::I64);
    }
    let one = Val(g.kinds.len() as u32);
    g.kinds.push(Kind::Int(IntKind::I64));
    let insts = &mut g.blocks[body].insts;
    let literal = insts.iter_mut().find(|i| i.dst == Some(value))?;
    let item = literal.clone();
    literal.dst = Some(one);
    literal.op = Op::Const(Const::Int(1));
    insts.iter_mut().find(|i| i.dst == Some(out))?.op = Op::IntArith {
        kind: IntKind::I64,
        op: Arith::Add,
        a: list,
        b: one,
        proved: Proved::NONE,
    };
    Some(item)
}

struct Consumer {
    func: SymbolId,
    dst: Val,
    kind: Output,
}
enum Output {
    Repeat(Val),
    Join(Val),
    Json(Val),
}

impl Consumer {
    fn call(&self, builtin: Builtin, args: Vec<Val>) -> Op {
        Op::CallExtern {
            func: self.func,
            types: Box::new([]),
            args,
            builtin: Some(builtin),
            borrows: builtin.row().reads(),
        }
    }

    fn find(f: &Func, facts: &Facts, exit: usize, list: Val, value: Val) -> Option<Self> {
        let literal = |v| {
            let &Op::ConstValue(k) = facts.def(v)? else {
                return None;
            };
            let Value::Text(t) = &f.values[k as usize] else {
                return None;
            };
            Some(t.as_str())
        };
        let insts = &f.blocks[exit].insts;
        let drops = |v| insts.iter().any(|i| matches!(i.op, Op::Drop {a} if a == v));
        let uses = |v: Val| facts.uses[v.0 as usize];
        for inst in insts {
            let Op::CallExtern {
                func,
                args,
                builtin: Some(builtin),
                ..
            } = &inst.op
            else {
                continue;
            };
            let kind = match *builtin {
                Builtin::TextJoin if args[0] == list && uses(list) == 3 && drops(list) => {
                    let sep = args[1];
                    if literal(value).is_some() {
                        Output::Repeat(sep)
                    } else if literal(sep)?.len() <= size_of::<Value>()
                        && insts.iter().any(|i| i.dst == Some(sep))
                        && matches!(
                            facts.def(value),
                            Some(
                                Op::Concat { .. }
                                    | Op::CallExtern {
                                        builtin: Some(Builtin::TextOfInt),
                                        ..
                                    }
                            )
                        )
                    {
                        Output::Join(sep)
                    } else {
                        return None;
                    }
                }
                Builtin::JsonText
                    if uses(list) == 2
                        && matches!(facts.def(value), Some(Op::MakeVariant { .. })) =>
                {
                    let array = args[0];
                    let Some(Op::MakeVariant {
                        tag: crate::json_value::ARRAY,
                        values,
                    }) = facts.def(array)
                    else {
                        continue;
                    };
                    if values.as_slice() != [list]
                        || uses(array) != 2
                        || !drops(array)
                        || !insts.iter().any(|i| i.dst == Some(array))
                    {
                        continue;
                    }
                    Output::Json(array)
                }
                _ => continue,
            };
            return Some(Self {
                func: *func,
                dst: inst.dst?,
                kind,
            });
        }
        None
    }
}

/// The decimal entry writes the digits between two texts. Either text
/// can be absent. The three-text entry always needs both.
struct Pieces {
    prefix: Option<Val>,
    middle: Val,
    suffix: Option<Val>,
    kind: Builtin,
}

/// Fuse (a + b) + c, or a decimal with zero or one adjacent text. Only
/// move reads across literals, steps and drops of these same parts.
fn pieces(insts: &mut Vec<Inst>, facts: &Facts, out: Val, value: Val) -> Option<Pieces> {
    let decimal = |v| match facts.def(v)? {
        Op::CallExtern {
            builtin: Some(Builtin::TextOfInt),
            args,
            ..
        } => Some(args[0]),
        _ => None,
    };
    let (prefix, middle, suffix, pair) = match *facts.def(value)? {
        Op::Concat { a, b } => match facts.def(a) {
            Some(&Op::Concat { a: x, b: y }) => (Some(x), y, Some(b), Some(a)),
            _ if decimal(b).is_some() => (Some(a), b, None, None),
            _ => (None, a, Some(b), None),
        },
        _ => (None, value, None, None),
    };
    let pos = |v| insts.iter().position(|i| i.dst == Some(v));
    let (lo, mid, hi) = (pos(pair.unwrap_or(value))?, pos(value)?, pos(out)?);
    let private = |v: Val| {
        facts.uses[v.0 as usize] == 2
            && insts[lo..hi]
                .iter()
                .any(|i| matches!(i.op, Op::Drop { a } if a == v))
    };
    if lo > mid || mid >= hi || pair.is_some_and(|v| !private(v)) {
        return None;
    }
    for i in &insts[lo + 1..hi] {
        match i.op {
            Op::Step | Op::ConstValue(_) => {}
            Op::Concat { .. } if i.dst == Some(value) => {}
            Op::Drop { a } if [prefix, Some(middle), suffix, pair].contains(&Some(a)) => {}
            _ => return None,
        }
    }
    let mut remove = vec![value];
    remove.extend(pair);
    let (kind, middle) = if let Some(n) = decimal(middle)
        && pos(middle).is_some()
        && (middle == value || private(middle))
    {
        if middle != value {
            remove.push(middle);
        }
        (Builtin::JoinDecimal, n)
    } else if pair.is_some() {
        (Builtin::JoinThree, middle)
    } else {
        return None;
    };
    let mut drops = Vec::new();
    let mut rewritten = Vec::with_capacity(insts.len());
    for (k, i) in std::mem::take(insts).into_iter().enumerate() {
        if i.dst.is_some_and(|v| remove.contains(&v))
            || matches!(i.op, Op::Drop {a} if remove.contains(&a))
        {
            continue;
        }
        if (lo..hi).contains(&k) && matches!(i.op, Op::Drop { .. }) {
            drops.push(i);
        } else {
            rewritten.push(i);
            if k == hi {
                rewritten.append(&mut drops);
            }
        }
    }
    *insts = rewritten;
    Some(Pieces {
        prefix,
        middle,
        suffix,
        kind,
    })
}

/// Keep immutable prefix and suffix literals for the whole loop. Only
/// move a literal that the push alone reads and the body itself drops.
fn join_parts(
    g: &mut Func,
    facts: &Facts,
    [entry, body, exit]: [usize; 3],
    list: Val,
    sep: Val,
    parts: Pieces,
    span: super::Span,
) -> (Builtin, Vec<Val>) {
    let mut empty = None;
    let mut text = |part: Option<Val>| {
        if let Some(v) = part {
            let insts = &mut g.blocks[body].insts;
            if facts.uses[v.0 as usize] == 2
                && let Some(i) = insts
                    .iter()
                    .position(|i| i.dst == Some(v) && matches!(i.op, Op::ConstValue(_)))
                && let Some(j) = insts
                    .iter()
                    .position(|i| matches!(i.op, Op::Drop { a } if a == v))
            {
                // The definition precedes its drop. Remove the drop first.
                let drop = insts.remove(j);
                let literal = insts.remove(i);
                g.blocks[entry].insts.push(literal);
                g.blocks[exit].insts.insert(0, drop);
            }
            return v;
        }
        *empty.get_or_insert_with(|| {
            let v = Val(g.kinds.len() as u32);
            g.kinds.push(Kind::Value);
            g.blocks[entry].insts.push(Inst {
                dst: Some(v),
                op: Op::ConstValue(g.values.len() as u32),
                span,
            });
            g.values.push(Value::text(""));
            g.blocks[exit].insts.insert(
                0,
                Inst {
                    dst: None,
                    op: Op::Drop { a: v },
                    span,
                },
            );
            v
        })
    };
    (
        parts.kind,
        vec![
            list,
            sep,
            text(parts.prefix),
            parts.middle,
            text(parts.suffix),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn private_list_loops_write_each_element_directly() {
        for (name, source, push) in [
            (
                "strings",
                include_str!("../../bench/lang/rift/strings.rift"),
                Builtin::JoinDecimal,
            ),
            (
                "wordfreq",
                include_str!("../../bench/lang/rift/wordfreq.rift"),
                Builtin::JoinThree,
            ),
            (
                "json",
                include_str!("../../bench/lang/rift/json.rift"),
                Builtin::JsonPush,
            ),
        ] {
            let (ws, _) = Workspace::build(vec![(format!("{name}.rift"), source.into())], 1);
            let f = ws.typed(ws.lookup(name, "main").unwrap()).unwrap();
            let g = lower(f, ws.audits_proofs()).expect(name);
            assert!(
                g.blocks
                    .iter()
                    .flat_map(|b| &b.insts)
                    .any(|i| matches!(i.op, Op::CallExtern {builtin:Some(b),..} if b == push)),
                "{name}"
            );
        }
    }

    #[test]
    fn decimal_joins_keep_literals_and_allocations_out_of_the_body() {
        for item in [
            "text_of_int(i)",
            r#""名" + text_of_int(i)"#,
            r#"text_of_int(i) + "!""#,
            r#""名" + text_of_int(i) + "!""#,
        ] {
            let src = format!(
                r#"module t
function go(n: I64) -> Text {{
  var parts: List<Text> = []
  var i = 0
  while i < n {{
    parts = list_push<Text>(parts, {item})
    i = i + 1
  }}
  return text_join(parts, "|")
}}"#
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
            let f = ws.typed(ws.lookup("t", "go").unwrap()).unwrap();
            let g = lower(f, ws.audits_proofs()).expect(item);
            let body = g
                .blocks
                .iter()
                .find(|b| {
                    b.insts.iter().any(|i| {
                        matches!(
                            i.op,
                            Op::CallExtern {
                                builtin: Some(Builtin::JoinDecimal),
                                ..
                            }
                        )
                    })
                })
                .expect(item);
            assert!(
                !body.insts.iter().any(|i| matches!(
                    i.op,
                    Op::ConstValue(_)
                        | Op::Concat { .. }
                        | Op::CallExtern {
                            builtin: Some(Builtin::TextOfInt),
                            ..
                        }
                )),
                "{item}"
            );
        }
    }

    #[test]
    fn only_repeated_literals_allow_a_dynamic_separator_and_other_readers_keep_the_list() {
        for (item, result, stream) in [
            (r#""""#, r#"text_join(parts, "¶")"#, true),
            (r#""é""#, "text_join(parts, separator)", true),
            (r#""x""#, r#"text_join(parts, separator) + parts[0]"#, false),
            ("separator", r#"text_join(parts, "¶")"#, false),
            (r#""1234567890123456""#, r#"text_join(parts, "|")"#, true),
            ("text_of_int(i)", r#"text_join(parts, separator)"#, false),
            (
                "text_of_int(i)",
                r#"text_join(parts, ",") + parts[0]"#,
                false,
            ),
            (
                "text_of_int(i)",
                r#"text_join(parts, ",") + text_join(parts, "-")"#,
                false,
            ),
        ] {
            let src = format!(
                r#"module t
function go(n: I64, separator: Text) -> Text {{
  var parts: List<Text> = []
  var i = 0
  while i < n {{
    parts = list_push<Text>(parts, {item})
    i = i + 1
  }}
  return {result}
}}"#
            );
            let (ws, _) = Workspace::build(vec![("t.rift".into(), src.clone())], 1);
            let f = ws.typed(ws.lookup("t", "go").unwrap()).unwrap();
            let result = lower(f, ws.audits_proofs());
            assert_eq!(result.is_some(), stream, "{src}");
            if let Some(body) = result {
                let mut ops = body.blocks.iter().flat_map(|b| &b.insts).map(|i| &i.op);
                assert!(!ops.clone().any(|op| matches!(op, Op::ListPush { .. })));
                assert!(ops.any(|op| matches!(
                    op,
                    Op::CallExtern {
                        builtin: Some(Builtin::JoinRepeat),
                        ..
                    }
                )));
            }
        }
    }
}
