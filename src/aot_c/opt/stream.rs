//! If a loop builds a list only to serialize it once, append to the output
//! buffer on each pass. The list, its elements and the finished buffer must
//! each have one owner. Other list uses retain the normal representation.
use super::*;

impl Plan {
    pub(super) fn stream(&mut self, f: &Func, facts: &Facts) {
        for (bi, header) in f.blocks.iter().enumerate() {
            let End::Branch { then, els, .. } = &header.end else {
                continue;
            };
            let body = then.block.0 as usize;
            let End::Jump(back) = &f.blocks[body].end else {
                continue;
            };
            if f.blocks[body].insts.iter().chain(&header.insts).any(|i| {
                matches!(
                    i.op,
                    Op::Call { .. }
                        | Op::CallExtern { builtin: None, .. }
                        | Op::CallLambda { .. }
                        | Op::CallValue { .. }
                        | Op::Spawn { .. }
                )
            }) {
                continue;
            }
            if back.block.0 as usize != bi || facts.incoming[body].len() != 1 {
                continue;
            }
            let [x, y] = facts.incoming[bi].as_slice() else {
                continue;
            };
            let init = if x.0 == body { y.1 } else { x.1 };
            let mut exit = els.block.0 as usize;
            // The ownership pass can insert a block to drop unrelated values.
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
                    || facts.uses[root.0 as usize] != 1
                    || facts.uses[out.0 as usize] != 1
                    || !matches!(facts.def(root),Some(Op::MakeList{items}) if items.is_empty())
                    || !f.blocks[body].insts.iter().any(|i| i.dst == Some(out))
                {
                    continue;
                }
                let mut tail = f.blocks[exit]
                    .insts
                    .iter()
                    .filter(|i| !matches!(i.op, Op::Step | Op::ConstValue(_)));
                let Some(first) = tail.next() else { continue };
                let buf = format!("_buf_{out}");
                let mut begin = format!("RiftStrBuf {buf} = {{NULL, 0, 0}};");
                let mut append = String::new();
                let mut end = String::new();
                let mut omit_value = false;
                let mut skipped = Vec::new();
                let (result, dead) = match &first.op {
                    Op::CallExtern {
                        builtin: Some(vm::Builtin::TextJoin),
                        args,
                        ..
                    } if args[0] == list && facts.uses[list.0 as usize] == 3 => {
                        let Some(&Op::ConstValue(k)) = facts.def(args[1]) else {
                            continue;
                        };
                        let Value::Text(sep) = &f.values[k as usize] else {
                            continue;
                        };
                        let lit = c_escape(sep.as_str());
                        let width = sep.as_str().len();
                        let _ = write!(begin, " bool _first_{out} = true;");
                        let _ = write!(
                            append,
                            "if (!_first_{out}) rift_sb_putn(&{buf}, {lit}, {width}); _first_{out} = false; "
                        );
                        let insts = &f.blocks[body].insts;
                        if let Some((code, removed)) = formatted(f, facts, insts, value, &buf) {
                            append.push_str(&code);
                            skipped = removed;
                        } else if let Some([a, b, c]) = pieces(insts, out, value, facts) {
                            omit_value = true;
                            for v in [a, b, c] {
                                let len = literal_width(f, facts, v).map_or_else(
                                    || format!("rift_text_byte_len({v})"),
                                    |width| width.to_string(),
                                );
                                let _ = write!(
                                    append,
                                    "rift_sb_putn(&{buf}, rift_text_str({v}), {len}); "
                                );
                            }
                        } else {
                            let _ = write!(
                                append,
                                "rift_sb_putn(&{buf}, rift_text_str({value}), rift_text_byte_len({value})); rift_drop({value});"
                            );
                        }
                        (first.dst.unwrap(), list)
                    }
                    Op::MakeVariant { tag: 5, values }
                        if values.as_slice() == [list] && facts.uses[list.0 as usize] == 2 =>
                    {
                        let array = first.dst.unwrap();
                        let Some(Inst {
                            op:
                                Op::CallExtern {
                                    builtin: Some(vm::Builtin::JsonText),
                                    args,
                                    ..
                                },
                            dst: Some(result),
                            ..
                        }) = tail.next()
                        else {
                            continue;
                        };
                        if args[0] != array || facts.uses[array.0 as usize] != 2 {
                            continue;
                        }
                        let _ = write!(begin, " rift_sb_putc(&{buf}, '[');");
                        let _ = write!(append, "if ({buf}.len > 1) rift_sb_putc(&{buf}, ','); ");
                        let mut row = Row {
                            buf: &buf,
                            facts,
                            f,
                            local: f.blocks[body].insts.iter().filter_map(|i| i.dst).collect(),
                            code: String::new(),
                            skipped: Vec::new(),
                        };
                        if row.write(value, 0).is_some() {
                            append.push_str(&row.code);
                            skipped = row.skipped;
                        } else {
                            let _ = write!(
                                append,
                                "rift_json_write_val(&{buf}, {value}); rift_drop({value});"
                            );
                        }
                        let _ = write!(end, "rift_sb_putc(&{buf}, ']'); ");
                        (*result, array)
                    }
                    _ => continue,
                };
                if !matches!(tail.next(),Some(Inst{op:Op::Drop{a},..}) if *a==dead) {
                    continue;
                }
                for v in skipped {
                    self.omit_drop.insert(v);
                    self.code.insert(v, String::new());
                }
                if omit_value {
                    self.code.insert(value, String::new());
                }
                if dead != list {
                    self.code.insert(dead, String::new());
                }
                self.code.insert(root, begin);
                self.code.insert(out, append);
                self.omit_drop.insert(dead);
                let _ = write!(
                    end,
                    "{result} = rift_text_new({buf}.buf ? {buf}.buf : \"\", {buf}.len); free({buf}.buf);"
                );
                self.code.insert(result, end);
            }
        }
    }
}

// A borrowed element of a table of equal-length text literals has a
// known byte count. Keep the original index check and the borrow.
fn literal_width(f: &Func, facts: &Facts, v: Val) -> Option<usize> {
    let &Op::Borrow {
        holder,
        part: Part::Element(_),
    } = facts.def(v)?
    else {
        return None;
    };
    let Op::MakeList { items } = facts.def(holder)? else {
        return None;
    };
    let mut width = None;
    for &item in items {
        let &Op::ConstValue(k) = facts.def(item)? else {
            return None;
        };
        let Value::Text(t) = &f.values[k as usize] else {
            return None;
        };
        let s = t.as_str();
        if s.contains('\0') || *width.get_or_insert(s.len()) != s.len() {
            return None;
        }
    }
    width
}

// Write a row made of literals and decimal integers into the join buffer.
// The push takes the root. Each other text must have exactly one use
// by its parent and a local drop. Keep the integer computations in place.
fn formatted(
    f: &Func,
    facts: &Facts,
    insts: &[Inst],
    root: Val,
    buf: &str,
) -> Option<(String, Vec<Val>)> {
    let mut pending = vec![root];
    let mut removed = Vec::new();
    let mut code = String::new();
    while let Some(v) = pending.pop() {
        if removed.len() >= 32 || !insts.iter().any(|i| i.dst == Some(v)) {
            return None;
        }
        let uses = facts.uses[v.0 as usize];
        if v == root {
            if uses != 1 {
                return None;
            }
        } else if uses != 2
            || !insts
                .iter()
                .any(|i| matches!(i.op, Op::Drop { a } if a == v))
        {
            return None;
        }
        match facts.def(v)? {
            Op::Concat { a, b } => {
                pending.push(*b);
                pending.push(*a);
            }
            Op::CallExtern {
                builtin: Some(vm::Builtin::TextOfInt),
                args,
                ..
            } => {
                let _ = write!(code, "rift_sb_put_i64(&{buf}, {}); ", args[0]);
            }
            Op::ConstValue(k) => {
                let Value::Text(text) = &f.values[*k as usize] else {
                    return None;
                };
                let s = text.as_str();
                if s.contains('\0') {
                    return None;
                }
                let _ = write!(code, "rift_sb_putn(&{buf}, {}, {}); ", c_escape(s), s.len());
            }
            _ => return None,
        }
        removed.push(v);
    }
    Some((code, removed))
}

fn pieces(insts: &[Inst], out: Val, value: Val, facts: &Facts) -> Option<[Val; 3]> {
    if facts.uses[value.0 as usize] != 1 {
        return None;
    }
    let pos = insts.iter().position(|i| i.dst == Some(out))?;
    let [
        Inst {
            op: Op::Concat { a, b },
            dst: Some(mid),
            ..
        },
        Inst {
            op: Op::Concat { a: left, b: c },
            dst: Some(last),
            ..
        },
        Inst {
            op: Op::Drop { a: drop },
            ..
        },
        Inst { op: Op::Step, .. },
    ] = &insts[pos.checked_sub(4)?..pos]
    else {
        return None;
    };
    (*last == value && mid == left && mid == drop && facts.uses[mid.0 as usize] == 2)
        .then_some([*a, *b, *c])
}

// A row made entirely here can go straight to the same JSON writer.
// Every removed container has exactly one use. A scalar keeps its owned
// payload until the write, then drops it. Reject duplicate or dynamic
// object keys because map_set can replace an earlier value in that case.
struct Row<'a> {
    buf: &'a str,
    facts: &'a Facts<'a>,
    f: &'a Func,
    local: BTreeSet<Val>,
    code: String,
    skipped: Vec<Val>,
}

impl<'a> Row<'a> {
    fn take(&mut self, v: Val) -> Option<&'a Op> {
        if !self.local.contains(&v) || self.facts.uses[v.0 as usize] != 1 {
            return None;
        }
        self.skipped.push(v);
        self.facts.def(v)
    }

    fn byte(&mut self, c: char) {
        let _ = write!(self.code, "\n  rift_sb_putc(&{}, '{c}');", self.buf);
    }

    fn write(&mut self, v: Val, depth: usize) -> Option<()> {
        if depth >= 32 {
            return None;
        }
        let Op::MakeVariant { tag, values } = self.take(v)? else {
            return None;
        };
        let [payload] = values.as_slice() else {
            return None;
        };
        let buf = self.buf;
        match tag {
            1..=4 if self.f.kind(*payload) == Kind::Value => {
                let _ = write!(
                    self.code,
                    "\n  rift_json_scalar(&{buf}, {tag}, {payload}); rift_drop({payload});"
                );
            }
            5 => {
                let Op::MakeList { items } = self.take(*payload)? else {
                    return None;
                };
                self.byte('[');
                for (i, &item) in items.iter().enumerate() {
                    if i > 0 {
                        self.byte(',')
                    }
                    self.write(item, depth + 1)?;
                }
                self.byte(']');
            }
            6 => {
                let mut map = *payload;
                let mut fields = Vec::new();
                let mut keys = BTreeSet::new();
                loop {
                    match self.take(map)? {
                        Op::CallExtern {
                            builtin: Some(vm::Builtin::MapEmpty),
                            ..
                        } => break,
                        Op::CallExtern {
                            builtin: Some(vm::Builtin::MapSet),
                            args,
                            ..
                        } => {
                            let &Op::ConstValue(k) = self.facts.def(args[1])? else {
                                return None;
                            };
                            let Value::Text(key) = &self.f.values[k as usize] else {
                                return None;
                            };
                            if !key.as_str().bytes().all(|b| (32..=126).contains(&b))
                                || !keys.insert(key.as_str())
                            {
                                return None;
                            }
                            fields.push((args[1], args[2]));
                            map = args[0];
                        }
                        _ => return None,
                    }
                }
                self.byte('{');
                for (i, (key, value)) in fields.into_iter().rev().enumerate() {
                    if i > 0 {
                        self.byte(',')
                    }
                    let _ = write!(
                        self.code,
                        "\n  rift_sb_put_json_str(&{buf}, rift_text_str({key}), rift_text_byte_len({key}));"
                    );
                    self.byte(':');
                    self.write(value, depth + 1)?;
                }
                self.byte('}');
            }
            _ => return None,
        }
        Some(())
    }
}

// Replace a local text_codes list with its retained input. The loop
// visits one element per pass in order. On the sole exit its index is
// the number of decoded scalars. Any other use needs the real list.
impl Plan {
    pub(super) fn code_points(&mut self, f: &Func, facts: &Facts, bi: usize) -> Option<()> {
        let header = &f.blocks[bi];
        let End::Branch { cond, then, els } = &header.end else {
            return None;
        };
        let &Op::Compare {
            rel: Rel::Lt,
            a: index,
            b: len,
            ..
        } = facts.def(*cond)?
        else {
            return None;
        };
        let &Op::ListLen { list } = facts.def(len)? else {
            return None;
        };
        let Op::CallExtern {
            builtin: Some(vm::Builtin::TextCodes),
            args,
            ..
        } = facts.def(list)?
        else {
            return None;
        };
        let body = then.block.0 as usize;
        let exit = els.block.0 as usize;
        let End::Jump(t) = &f.blocks[body].end else {
            return None;
        };
        let latch = t.block.0 as usize;
        let End::Jump(back) = &f.blocks[latch].end else {
            return None;
        };
        let [a, b] = facts.incoming[bi].as_slice() else {
            return None;
        };
        let &(entry, init) = if a.0 == latch { b } else { a };
        if back.block.0 as usize != bi
            || [body, latch, exit]
                .iter()
                .any(|&id| facts.incoming[id].len() != 1)
            || !f.blocks[entry].insts.iter().any(|i| i.dst == Some(list))
            || !header.insts.iter().any(|i| i.dst == Some(len))
            || facts.uses[len.0 as usize] != 1
            || facts.uses[cond.0 as usize] != 1
        {
            return None;
        }
        let slot = header.params.iter().position(|&v| v == index)?;
        let &Op::IntArith {
            op: Arith::Add,
            a,
            b,
            ..
        } = facts.def(back.args[slot])?
        else {
            return None;
        };
        if a != index || facts.int(b)? != 1 || facts.int(init.args[slot])? != 0 {
            return None;
        }
        let item = f.blocks[body]
            .insts
            .iter()
            .find(|i| matches!(i.op,Op::ListGet{list:l,index:x} if list==l && index==x))?
            .dst?;
        let drops = f.blocks[body]
            .insts
            .iter()
            .chain(&f.blocks[exit].insts)
            .filter(|i| matches!(i.op, Op::Drop{a} if a == list))
            .count();
        let sizes = f.blocks[exit]
            .insts
            .iter()
            .filter_map(|i| match i.op {
                Op::ListLen { list: l } if l == list => i.dst,
                _ => None,
            })
            .collect::<Vec<_>>();
        if 2 + drops + sizes.len() != facts.uses[list.0 as usize] {
            return None;
        }
        let text = args[0];
        let _ = writeln!(
            self.declarations,
            "  size_t _pos_{list}, _end_{list}; const uint8_t *_text_{list};"
        );
        self.code.insert(list, format!("{list} = rift_dup({text}); _pos_{list} = 0; _end_{list} = rift_text_byte_len({list}); _text_{list} = (const uint8_t *)rift_text_str({list});"));
        self.code.insert(len, String::new());
        self.text_ends.insert(len, format!("_end_{list}"));
        self.code
            .insert(*cond, format!("{cond} = _pos_{list} < _end_{list};"));
        self.code.insert(
            item,
            format!("{item} = rift_next_code(_text_{list}, _end_{list}, &_pos_{list});"),
        );
        for size in sizes {
            self.code.insert(size, format!("{size} = {index};"));
        }
        Some(())
    }
}
