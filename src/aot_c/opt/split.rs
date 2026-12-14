//! A split that stays in this function can store offsets into its input.
//! Only known readers may use a borrowed span. Owned reads copy the bytes
//! unless the map update pass can defer the copy until a miss.
use super::*;
use vm::Builtin::{IntOfText, TextReplace, TextSplit};

fn literal<'a>(f: &'a Func, facts: &Facts, v: Val) -> Option<&'a str> {
    let &Op::ConstValue(k) = facts.def(v)? else {
        return None;
    };
    let Value::Text(t) = &f.values[k as usize] else {
        return None;
    };
    Some(t.as_str())
}

fn ascii(f: &Func, facts: &Facts, v: Val) -> Option<u8> {
    let &[byte] = literal(f, facts, v)?.as_bytes() else {
        return None;
    };
    (byte != 0).then_some(byte)
}

struct Readers<'a> {
    insts: Vec<Vec<&'a Inst>>,
    uses: &'a [usize],
}

impl<'a> Readers<'a> {
    // A return or a jump argument makes the value escape.
    fn local(&self, v: Val) -> Option<&[&'a Inst]> {
        let i = v.0 as usize;
        (self.insts[i].len() == self.uses[i]).then_some(&self.insts[i])
    }
    fn can_split(&self, f: &Func, facts: &Facts, list: Val, accepts: &BTreeMap<Val, Val>) -> bool {
        let Some(uses) = self.local(list) else {
            return false;
        };
        for inst in uses {
            match inst.op {
                Op::Drop { .. } | Op::ListLen { .. } | Op::Index { .. } => continue,
                Op::Borrow {
                    part: Part::Element(_),
                    ..
                } => {}
                _ => return false,
            }
            let v = inst.dst.unwrap();
            let Some(users) = self.local(v) else {
                return false;
            };
            for user in users {
                if let Op::CompareText {
                    a,
                    b,
                    rel: Rel::Eq | Rel::Ne,
                } = user.op
                    && literal(f, facts, if a == v { b } else { a }) == Some("")
                {
                    continue;
                }
                if user.dst.and_then(|d| accepts.get(&d)) != Some(&v) {
                    return false;
                }
            }
        }
        true
    }
}

struct Parse {
    input: Val,
    result: Val,
    skip: i32,
}

impl Plan {
    pub(super) fn splits_and_numbers(&mut self, f: &Func, facts: &Facts) {
        if !facts.defs.iter().any(|op| {
            matches!(
                op,
                Some(Op::CallExtern {
                    builtin: Some(TextSplit | IntOfText),
                    ..
                })
            )
        }) {
            return;
        }
        let mut readers = Readers {
            insts: vec![Vec::new(); f.kinds.len()],
            uses: &facts.uses,
        };
        let mut candidates = BTreeMap::new();
        let mut numbers = Vec::new();
        for inst in f.blocks.iter().flat_map(|b| &b.insts) {
            inst.op
                .each_operand(|v, _| readers.insts[v.0 as usize].push(inst));
            match &inst.op {
                // Bound the space taken by local arrays in the C frame.
                Op::CallExtern {
                    builtin: Some(TextSplit),
                    args,
                    ..
                } if candidates.len() < 16 => {
                    if let Some(sep) = ascii(f, facts, args[1]) {
                        candidates.insert(inst.dst.unwrap(), (args[0], sep));
                    }
                }
                Op::CallExtern {
                    builtin: Some(IntOfText),
                    args,
                    ..
                } => numbers.push((inst.dst.unwrap(), args[0])),
                _ => {}
            }
        }
        let mut parses = BTreeMap::new();
        for (result, text) in numbers {
            if let Some((site, parse)) = self.parse_number(f, facts, &readers, result, text) {
                parses.insert(site, parse);
            }
        }

        // Record each instruction that can read a span and which operand
        // it can read. Accept a nested split before its parent.
        let mut accepts: BTreeMap<Val, Val> =
            parses.iter().map(|(&site, p)| (site, p.input)).collect();
        loop {
            let old = self.splits.len();
            for (&list, &(input, _)) in &candidates {
                if !self.splits.contains(&list) && readers.can_split(f, facts, list, &accepts) {
                    accepts.insert(list, input);
                    self.splits.insert(list);
                }
            }
            if self.splits.len() == old {
                break;
            }
        }

        let span = |v| match facts.def(v) {
            Some(&Op::Borrow { holder, .. }) if self.splits.contains(&holder) => {
                (holder, format!("_part_{v}"))
            }
            _ => (v, format!("rift_span({v})")),
        };
        for &list in &self.splits {
            let (input, sep) = candidates[&list];
            let (owner, bytes) = span(input);
            let _ = writeln!(self.declarations, "  RiftSplit _split_{list};");
            self.code.insert(
                list,
                format!(
                    "{list} = rift_dup({owner}); rift_split_init(&_split_{list}, {bytes}, {sep});"
                ),
            );
            for inst in readers.local(list).unwrap() {
                let Some(d) = inst.dst else { continue };
                let code = match inst.op {
                    Op::ListLen { .. } => format!("{d} = (int64_t)_split_{list}.count;"),
                    Op::Index { index, .. } => format!(
                        "{{ RiftSpan part = rift_split_at(&_split_{list}, {index}); {d} = rift_text_new(part.data, part.len); }}"
                    ),
                    Op::Borrow {
                        part: Part::Element(index),
                        ..
                    } => {
                        for user in readers.local(d).unwrap() {
                            if let Op::CompareText { rel, .. } = user.op {
                                let cmp = user.dst.unwrap();
                                self.code.insert(
                                    cmp,
                                    format!("{cmp} = _part_{d}.len {} 0;", rel_op(rel)),
                                );
                            }
                        }
                        let _ = writeln!(self.declarations, "  RiftSpan _part_{d};");
                        format!("_part_{d} = rift_split_at(&_split_{list}, {index});")
                    }
                    _ => unreachable!(),
                };
                self.code.insert(d, code);
            }
        }
        for (site, parse) in parses {
            let (_, bytes) = span(parse.input);
            let result = parse.result;
            let skip = parse.skip;
            let _ = writeln!(
                self.declarations,
                "  int64_t _number_{result} = 0; bool _ok_{result};"
            );
            self.code.insert(site, format!("{{ RiftSpan digits = {bytes}; _ok_{result} = rift_parse_i64((const uint8_t *)digits.data, digits.len, true, {skip}, &_number_{result}); }}"));
        }
    }

    // A local Option<I64> needs only a flag and an integer. When the
    // input removes one ASCII character, parse at the replacement site
    // while the input is live. The parse has no effects and cannot stop.
    fn parse_number(
        &mut self,
        f: &Func,
        facts: &Facts,
        readers: &Readers,
        result: Val,
        text: Val,
    ) -> Option<(Val, Parse)> {
        let uses = readers.local(result)?;
        if !uses.iter().all(|i| {
            matches!(
                i.op,
                Op::TagIs { tag: 0 | 1, .. } | Op::PayloadNumber { index: 0, .. } | Op::Drop { .. }
            )
        }) {
            return None;
        }
        for i in uses {
            let Some(d) = i.dst else { continue };
            let expr = match i.op {
                Op::TagIs { tag: 0, .. } => format!("_ok_{result}"),
                Op::TagIs { .. } => format!("!_ok_{result}"),
                Op::PayloadNumber { .. } => format!("_number_{result}"),
                _ => unreachable!(),
            };
            self.code.insert(d, format!("{d} = {expr};"));
        }
        self.omit_drop.insert(result);
        if let Some(Op::CallExtern {
            builtin: Some(TextReplace),
            args,
            ..
        }) = facts.def(text)
            && literal(f, facts, args[2]) == Some("")
            && let Some(skip) = ascii(f, facts, args[1])
            && let Some(users) = readers.local(text)
            && users
                .iter()
                .all(|i| i.dst == Some(result) || matches!(i.op, Op::Drop { .. }))
        {
            self.code.insert(result, String::new());
            self.omit_drop.insert(text);
            return Some((
                text,
                Parse {
                    input: args[0],
                    result,
                    skip: skip.into(),
                },
            ));
        }
        Some((
            result,
            Parse {
                input: text,
                result,
                skip: -1,
            },
        ))
    }
}
