//! `json_parse` and `json_text`: JSON as the prelude's `Json` union.
//!
//! The case tags follow the union's declaration order in `prelude.rift`.

use std::fmt::Write as _;

use crate::json::{self, Json};
use crate::value::{Key, Map, Value};

const NULL: u16 = 0;
const BOOL: u16 = 1;
const INT: u16 = 2;
const FLOAT: u16 = 3;
const TEXT: u16 = 4;
const ARRAY: u16 = 5;
const OBJECT: u16 = 6;

/// `Ok(json)` or `Err(message)`, as a `Result<Json, Text>` value.
pub fn parse(text: &str) -> Value {
    match json::parse(text) {
        Ok(j) => Value::variant(0, vec![from_json(&j)]),
        Err(m) => Value::variant(1, vec![Value::text(&format!("invalid JSON: {m}"))]),
    }
}

/// Recursion is bounded by `json::MAX_DEPTH`, which the reader enforces.
fn from_json(j: &Json) -> Value {
    match j {
        Json::Null => Value::variant(NULL, Vec::new()),
        Json::Bool(b) => Value::variant(BOOL, vec![Value::Bool(*b)]),
        Json::Num(n) => {
            let integer = !n.contains(['.', 'e', 'E']);
            match n.parse::<i64>() {
                Ok(i) if integer => Value::variant(INT, vec![Value::Int(i)]),
                // The reader checked the grammar, so this parses; very large numbers
                // become infinity.
                _ => Value::variant(FLOAT, vec![Value::F64(n.parse().unwrap_or(f64::NAN))]),
            }
        }
        Json::Str(s) => Value::variant(TEXT, vec![Value::text(s)]),
        Json::Array(items) => Value::variant(
            ARRAY,
            vec![Value::List(
                items.iter().map(from_json).collect::<Vec<_>>().into(),
            )],
        ),
        Json::Object(fields) => {
            let mut map = Map::default();
            let data = map.make_mut();
            for (k, v) in fields {
                // A repeated key keeps its first position and its last value.
                data.insert(Key(Value::text(k)), from_json(v));
            }
            Value::variant(OBJECT, vec![Value::Map(map)])
        }
    }
}

/// Compact JSON text for a `Json` value. Works with a list of pending parts instead of
/// recursion, so a deeply nested value cannot overflow the stack.
pub fn to_text(v: &Value) -> Value {
    enum Part<'a> {
        Value(&'a Value),
        Raw(&'static str),
        Key(&'a str),
    }
    let mut out = String::new();
    let mut ascii = true;
    let mut todo = vec![Part::Value(v)];
    while let Some(part) = todo.pop() {
        let v = match part {
            Part::Raw(s) => {
                out.push_str(s);
                continue;
            }
            Part::Key(k) => {
                json::string(&mut out, k);
                out.push(':');
                continue;
            }
            Part::Value(v) => v,
        };
        let Value::Variant(tag, fields) = v else {
            panic!("expected a Json value, found {v:?}; the checker should prevent this");
        };
        let field = || &fields.as_deref().expect("this Json case has a value")[0];
        match *tag {
            NULL => out.push_str("null"),
            BOOL => out.push_str(if field().as_bool() { "true" } else { "false" }),
            INT => {
                let _ = write!(out, "{}", field().as_int());
            }
            FLOAT => {
                let f = field().as_f64();
                // JSON has no NaN or infinity.
                if f.is_finite() {
                    let _ = write!(out, "{f:?}");
                } else {
                    out.push_str("null");
                }
            }
            TEXT => {
                let (s, a) = field().as_text_ascii();
                ascii &= a;
                json::string(&mut out, s);
            }
            ARRAY => {
                out.push('[');
                todo.push(Part::Raw("]"));
                let items = field().as_list().values();
                for (i, item) in items.iter().enumerate().rev() {
                    todo.push(Part::Value(item));
                    if i > 0 {
                        todo.push(Part::Raw(","));
                    }
                }
            }
            OBJECT => {
                out.push('{');
                todo.push(Part::Raw("}"));
                let entries: Vec<(&Value, &Value)> = field().as_map().iter().collect();
                for (i, (k, item)) in entries.into_iter().enumerate().rev() {
                    todo.push(Part::Value(item));
                    let (key, a) = k.as_text_ascii();
                    ascii &= a;
                    todo.push(Part::Key(key));
                    if i > 0 {
                        todo.push(Part::Raw(","));
                    }
                }
            }
            other => panic!("Json has no case {other}; the checker should prevent this"),
        }
    }
    Value::text_of(out, ascii)
}
