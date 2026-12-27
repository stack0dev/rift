//! The text form of a function, for tests and for reading. One instruction per line,
//! each followed by the line and column of its source within the definition:
//!
//! ```text
//! func fib.fib(v0: I64) -> I64
//! b0:
//!   v1 = const 2                  ; 4:10
//!   v2 = lt.I64 v0, v1            ; 4:6
//!   branch v2, b1(), b2()
//! ```

use std::fmt::{self, Display, Formatter, Write};

use super::{
    Borrows, Const, End, Func, Inst, Kind, Op, Part, SelectArm, SelectLast, Target, Tests, Val,
};
use crate::check::Ty;
use crate::compile::{Arith, Rel};
use crate::span::line_col;
use crate::value::Value;

/// Instructions are padded to this width before their position.
const POSITION_COLUMN: usize = 32;

impl Display for Val {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "v{}", self.0)
    }
}

impl Display for Kind {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl Display for Func {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        // A parameter the function borrows has `&` before its kind.
        let params: Vec<String> = (self.params.iter().enumerate())
            .map(|(i, &p)| {
                let lent = if self.borrows.has(i) { "&" } else { "" };
                format!("{p}: {lent}{}", self.kind(p))
            })
            .collect();
        // The form of a function value lowered in place of its call has no blocks.
        let inlined = if self.has_code() { "" } else { " inlined" };
        writeln!(
            f,
            "func {}({}) -> {}{inlined}",
            self.name,
            params.join(", "),
            self.ret
        )?;
        for (i, b) in self.blocks.iter().enumerate() {
            // A block of a body in place of its call names the line and column of the
            // call.
            let at = match self.calls_around(b.inlined).first() {
                Some((_, call)) => {
                    let (l, c) = line_col(&self.text, call.start);
                    format!(" inlined at {l}:{c}")
                }
                None => String::new(),
            };
            if b.params.is_empty() {
                writeln!(f, "b{i}:{at}")?;
            } else {
                let params: Vec<String> = b
                    .params
                    .iter()
                    .map(|&p| format!("{p}: {}", self.kind(p)))
                    .collect();
                writeln!(f, "b{i}({}):{at}", params.join(", "))?;
            }
            for inst in &b.insts {
                writeln!(f, "{}", self.positioned(self.inst(inst), inst.span))?;
            }
            match &b.end {
                End::Stop { message, span } => {
                    writeln!(f, "{}", self.positioned(format!("stop {message:?}"), *span))?
                }
                e => writeln!(f, "  {}", end(e))?,
            }
        }
        for l in &self.lambdas {
            write!(f, "{l}")?;
        }
        Ok(())
    }
}

/// The forms of the lines, in the order of `Tests::parts`, then the function values
/// written in them. The definition's own form is printed by itself.
impl Display for Tests {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        for part in self.parts() {
            write!(f, "{part}")?;
        }
        for l in &self.owner.lambdas[self.first_line_lambda..] {
            write!(f, "{l}")?;
        }
        Ok(())
    }
}

impl Func {
    /// One line of an instruction or a stop, indented, with the line and column of
    /// `span`.
    fn positioned(&self, text: String, span: crate::span::Span) -> String {
        let mut line = format!("  {text}");
        let (l, c) = line_col(&self.text, span.start);
        let pad = POSITION_COLUMN.saturating_sub(line.chars().count()).max(1);
        let _ = write!(line, "{:pad$}; {l}:{c}", "");
        line
    }

    /// One instruction without its position.
    fn inst(&self, inst: &Inst) -> String {
        let op = match &inst.op {
            Op::Const(c) => format!("const {}", constant(*c)),
            Op::IntArith {
                kind,
                op,
                a,
                b,
                proved,
            } => {
                // What is left out: every check of the instruction, or one of the two
                // of a division.
                let flag = match (proved.all(*kind, *op), proved.overflow, proved.zero) {
                    (true, _, _) => " proved",
                    (false, true, _) => " proved(overflow)",
                    (false, _, true) => " proved(zero)",
                    (false, false, false) => "",
                };
                format!("{}.{} {a}, {b}{flag}", arith(*op), kind.name())
            }
            Op::IntNeg { kind, a, proved } => {
                format!("neg.{} {a}{}", kind.name(), flag(*proved))
            }
            Op::IntBit {
                kind,
                op,
                a,
                b,
                proved,
            } => format!("{}.{} {a}, {b}{}", bit(*op), kind.name(), flag(*proved)),
            Op::IntNot { kind, a } => format!("bitnot.{} {a}", kind.name()),
            Op::F64Arith { op, a, b } => format!("{}.F64 {a}, {b}", arith(*op)),
            Op::F64Neg { a } => format!("neg.F64 {a}"),
            Op::Compare { kind, rel, a, b } => format!("{}.{kind} {a}, {b}", relation(*rel)),
            Op::Not { a } => format!("not {a}"),
            Op::Call {
                func,
                args,
                borrows,
                proved,
            } => format!(
                "call {}({}){}",
                self.callee_name(*func),
                lent_list(args, *borrows),
                flag(*proved)
            ),
            Op::CallBuiltin { builtin, args } => {
                format!("builtin {}({})", builtin.name(), list(args))
            }
            Op::Spawn { func, args, .. } => {
                format!("spawn {}({})", self.callee_name(*func), list(args))
            }
            Op::Wait { task } => format!("wait {task}"),
            Op::MakeChannel { capacity } => format!("channel {capacity}"),
            Op::Channel {
                op,
                chan,
                value: Some(v),
            } => format!("{} {chan}, {v}", channel_name(*op)),
            Op::Channel {
                op,
                chan,
                value: None,
            } => format!("{} {chan}", channel_name(*op)),
            Op::Receive { chan } => format!("receive.value {chan}"),
            Op::Received => "received".to_string(),
            Op::Select { arms, last, .. } => {
                let mut parts: Vec<String> = (arms.iter())
                    .map(|a| match a {
                        SelectArm::Receive { chan } => format!("receive {chan}"),
                        SelectArm::Send { chan, value } => format!("send {chan}, {value}"),
                        SelectArm::Wait { task } => format!("wait {task}"),
                        SelectArm::NetAccept { sock } => format!("net_accept {sock}"),
                        SelectArm::NetRead { sock, max } => format!("net_read {sock}, {max}"),
                        SelectArm::UdpRecv { sock, max } => format!("udp_recv {sock}, {max}"),
                    })
                    .collect();
                match last {
                    SelectLast::None => {}
                    SelectLast::After(ms) => parts.push(format!("after {ms}")),
                    SelectLast::Otherwise => parts.push("otherwise".to_string()),
                }
                format!("select [{}]", parts.join("; "))
            }
            Op::Selected => "selected".to_string(),
            Op::CallExtern {
                func,
                types,
                args,
                borrows,
                ..
            } => {
                let name = self.callee_name(*func);
                let short = name.rsplit('.').next().unwrap_or(name);
                let args = lent_list(args, *borrows);
                if types.is_empty() {
                    format!("extern {short}({args})")
                } else {
                    let types: Vec<String> = types.iter().map(type_name).collect();
                    format!("extern {short}<{}>({args})", types.join(", "))
                }
            }
            Op::Step => "step".to_string(),
            Op::Enter(_) => "enter".to_string(),
            Op::Leave(_) => "leave".to_string(),
            Op::Check {
                cond,
                message,
                proved,
            } => format!("check {cond}, {message:?}{}", flag(*proved)),
            Op::ConstValue(i) => match self.values.get(*i as usize) {
                Some(Value::Text(_)) => {
                    format!("const {:?}", self.values[*i as usize].as_text())
                }
                Some(v) => format!("const {v:?}"),
                None => format!("const value {i}"),
            },
            Op::Dup { a } => format!("dup {a}"),
            Op::Drop { a } => format!("drop {a}"),
            Op::Box { a } => format!("box {a}"),
            Op::Unbox { a, kind } => format!("unbox.{kind} {a}"),
            Op::MakeList { items } => format!("list [{}]", list(items)),
            Op::Index { list, index } => format!("index {list}, {index}"),
            Op::ListLen { list } => format!("len {list}"),
            Op::BytesLen { bytes } => format!("bytes_len {bytes}"),
            Op::BytesGet { bytes, index } => format!("byte {bytes}[{index}]"),
            Op::BytesRead {
                bytes,
                at,
                width,
                big,
            } => {
                let end = if *big { "be" } else { "le" };
                format!("bytes_{}_{end} {bytes}[{at}]", width.name())
            }
            Op::BytesPush { bytes, byte } => format!("bytes_push {bytes}, {byte}"),
            // The element's kind, as `unbox` shows it.
            Op::ListGet { list, index } => {
                let kind = inst.dst.map_or("?", |d| self.kind(d).name());
                format!("list_get.{kind} {list}, {index}")
            }
            Op::ListSet { list, index, value } => {
                format!("list_set.{} {list}, {index}, {value}", self.kind(*value))
            }
            Op::ListPush { list, value } => {
                format!("list_push.{} {list}, {value}", self.kind(*value))
            }
            Op::Concat { a, b } => format!("concat {a}, {b}"),
            Op::CompareText { rel, a, b } => format!("{}.Text {a}, {b}", relation(*rel)),
            Op::CompareValue { rel, a, b } => format!("{}.Value {a}, {b}", relation(*rel)),
            Op::MakeRecord { fields } => format!("record [{}]", list(fields)),
            Op::Field { record, index } => format!("field {record}, {index}"),
            Op::FieldNumber { record, index } => {
                let kind = inst.dst.map_or("?", |d| self.kind(d).name());
                format!("field.{kind} {record}, {index}")
            }
            Op::TakeField { record, index } => format!("take_field {record}, {index}"),
            Op::UpdateRecord {
                base,
                values,
                positions,
            } => format!("update {base} [{}]", writes(positions, values)),
            Op::ElementUpdate {
                list,
                index,
                values,
                positions,
            } => {
                let writes = writes(positions, values);
                format!("list_update {list}, {index} [{writes}]")
            }
            Op::MakeVariant { tag, values } => format!("variant {tag} [{}]", list(values)),
            Op::TagIs { a, tag } => format!("tag_is {a}, {tag}"),
            Op::Payload { a, index } => format!("payload {a}, {index}"),
            Op::Borrow { holder, part } => match part {
                Part::Element(index) => format!("borrow index {holder}, {index}"),
                Part::Field(index) => format!("borrow field {holder}, {index}"),
                Part::Payload(index) => format!("borrow payload {holder}, {index}"),
                Part::Entry(at) => format!("borrow entry {holder}, {at}"),
            },
            Op::DivideBy {
                a,
                inverse,
                shift,
                adds,
                remainder,
            } => {
                let adds = if *adds { " adds" } else { "" };
                let of = remainder.map_or(String::new(), |d| format!(" remainder {d}"));
                format!("divide {a} by inverse {inverse} >> {shift}{adds}{of}")
            }
            Op::EntryAt {
                map,
                first,
                index,
                size,
            } => format!("entry_at {map}, {first}[{index} of {size}]"),
            Op::EntryNumber { map, entry } => {
                let kind = inst.dst.map_or("?", |d| self.kind(d).name());
                format!("entry.{kind} {map}, {entry}")
            }
            Op::EntrySet {
                map,
                entry,
                values,
                record,
            } => {
                let what = if *record { "fields " } else { "" };
                format!("entry_set {map}, {entry}, {what}[{}]", list(values))
            }
            Op::PayloadNumber { a, index } => {
                let kind = inst.dst.map_or("?", |d| self.kind(d).name());
                format!("payload.{kind} {a}, {index}")
            }
            Op::ErrMade { a } => format!("err_made {a}"),
            Op::ErrPassed { a } => format!("err_passed {a}"),
            Op::FuncRef(func) => format!("func {}", self.callee_name(*func)),
            Op::MakeClosure { index, captures } => format!("closure {index} [{}]", list(captures)),
            Op::CallValue { f, args, lent } => {
                let read = if *lent { "&" } else { "" };
                format!("call_value {read}{f}({})", list(args))
            }
            Op::CallLambda {
                index,
                args,
                borrows,
            } => format!("call_lambda {index}({})", lent_list(args, *borrows)),
            Op::ListTakeAt { list, index } => format!("list_take_at {list}, {index}"),
            Op::ListPutAt { list, index, value } => {
                format!("list_put_at {list}, {index}, {value}")
            }
            Op::MapTakeAt { map, key, default } => format!("map_take_at {map}, {key}, {default}"),
            Op::MapPutAt { map, key, value } => format!("map_put_at {map}, {key}, {value}"),
        };
        match inst.dst {
            Some(d) => format!("{d} = {op}"),
            None => op,
        }
    }
}

/// A type argument of a built-in call. The typed form has only these types.
fn type_name(t: &Ty) -> String {
    match t {
        Ty::Unit => "Unit".into(),
        Ty::Bool => "Bool".into(),
        Ty::Text => "Text".into(),
        Ty::F64 => "F64".into(),
        Ty::Int(k) => k.name().into(),
        Ty::List(t) => format!("List<{}>", type_name(t)),
        Ty::Map(k, v) => format!("Map<{}, {}>", type_name(k), type_name(v)),
        _ => "?".into(),
    }
}

fn constant(c: Const) -> String {
    match c {
        Const::Int(v) => v.to_string(),
        Const::F64(v) => format!("{v:?}"),
        Const::Bool(b) => b.to_string(),
        Const::Unit => "()".to_string(),
    }
}

fn arith(op: Arith) -> &'static str {
    match op {
        Arith::Add => "add",
        Arith::Sub => "sub",
        Arith::Mul => "mul",
        Arith::Div => "div",
        Arith::Rem => "rem",
    }
}

fn relation(rel: Rel) -> &'static str {
    match rel {
        Rel::Lt => "lt",
        Rel::Le => "le",
        Rel::Gt => "gt",
        Rel::Ge => "ge",
        Rel::Eq => "eq",
        Rel::Ne => "ne",
    }
}

fn list(vals: &[Val]) -> String {
    let parts: Vec<String> = vals.iter().map(Val::to_string).collect();
    parts.join(", ")
}

/// The arguments of a call, each one passed borrowed (`borrows`) after `&`.
fn lent_list(vals: &[Val], borrows: Borrows) -> String {
    let parts: Vec<String> = (vals.iter().enumerate())
        .map(|(i, v)| {
            if borrows.has(i) {
                format!("&{v}")
            } else {
                v.to_string()
            }
        })
        .collect();
    parts.join(", ")
}

/// How the printed form shows an instruction whose site is proved (plan 097).
fn flag(proved: bool) -> &'static str {
    if proved { " proved" } else { "" }
}

fn target(t: &Target) -> String {
    format!("b{}({})", t.block.0, list(&t.args))
}

fn end(e: &End) -> String {
    match e {
        End::Entry { checked, proved } => {
            format!("entry {}, proved {}", target(checked), target(proved))
        }
        End::Jump(t) => format!("jump {}", target(t)),
        End::Branch { cond, then, els } => {
            format!("branch {cond}, {}, {}", target(then), target(els))
        }
        End::Return(v) => format!("return {v}"),
        End::Stop { message, .. } => format!("stop {message:?}"),
    }
}

/// The name of a channel instruction as the printed form writes it.
fn channel_name(op: crate::compile::ChannelOp) -> &'static str {
    match op {
        crate::compile::ChannelOp::Make => "channel",
        crate::compile::ChannelOp::Send => "send",
        crate::compile::ChannelOp::Receive => "receive",
        crate::compile::ChannelOp::Close => "close",
    }
}

fn bit(op: crate::compile::BitOp) -> &'static str {
    use crate::compile::BitOp;
    match op {
        BitOp::And => "and",
        BitOp::Or => "or",
        BitOp::Xor => "xor",
        BitOp::Shl => "shl",
        BitOp::Shr => "shr",
    }
}

/// The fields that a record update writes, each with its value.
fn writes(positions: &[u16], values: &[Val]) -> String {
    let writes: Vec<String> = (positions.iter().zip(values))
        .map(|(p, v)| format!("{p}: {v}"))
        .collect();
    writes.join(", ")
}
