//! `json_parse` and `json_text`: JSON as the prelude's `Json` union.
//!
//! The case tags follow the union's declaration order in `prelude.rift`.

use std::fmt::Write as _;

use crate::json;
use crate::value::{Key, Map, Text, TextGrow, Value};

const NULL: u16 = 0;
const BOOL: u16 = 1;
const INT: u16 = 2;
const FLOAT: u16 = 3;
const TEXT: u16 = 4;
const ARRAY: u16 = 5;
const OBJECT: u16 = 6;

/// `Ok(json)` or `Err(message)`, as a `Result<Json, Text>` value.
pub fn parse(text: &str) -> Value {
    let mut build = ValueBuild { items: Vec::new() };
    match json::read(text, &mut build) {
        Ok(v) => Value::variant(0, [v]),
        Err(m) => Value::variant(1, [Value::text(&format!("invalid JSON: {m}"))]),
    }
}

/// Builds the prelude's `Json` values as the reader reads the text. The items of the
/// arrays still being read wait in `items`, the innermost last, so each list is made
/// once with its length known.
struct ValueBuild {
    items: Vec<Value>,
}

impl json::Build for ValueBuild {
    type Value = Value;
    type Key = Key;
    /// Where the array's items start in `items`.
    type Array = usize;
    type Object = Map;

    fn null(&mut self) -> Value {
        Value::Variant(NULL, None)
    }

    fn bool(&mut self, b: bool) -> Value {
        Value::variant(BOOL, [Value::Bool(b)])
    }

    fn number(&mut self, text: &str, integer: bool) -> Value {
        if integer && let Ok(i) = text.parse::<i64>() {
            return Value::variant(INT, [Value::Int(i)]);
        }
        // The reader checked the grammar, so this parses; very large numbers become
        // infinity.
        Value::variant(FLOAT, [Value::F64(text.parse().unwrap_or(f64::NAN))])
    }

    fn string(&mut self, s: &str, ascii: bool) -> Value {
        Value::variant(TEXT, [Value::Text(Text::new(s, ascii))])
    }

    fn key(&mut self, s: &str, ascii: bool) -> Key {
        Key(Value::Text(Text::new(s, ascii)))
    }

    fn array(&mut self) -> usize {
        self.items.len()
    }

    fn push(&mut self, _: &mut usize, item: Value) {
        self.items.push(item);
    }

    fn end_array(&mut self, start: usize) -> Value {
        let list = self.items.drain(start..).collect();
        Value::variant(ARRAY, [Value::List(list)])
    }

    fn object(&mut self) -> Map {
        Map::default()
    }

    fn insert(&mut self, object: &mut Map, key: Key, value: Value) {
        // A repeated key keeps its first position and its last value.
        object.make_mut().insert(key, value);
    }

    fn end_object(&mut self, object: Map) -> Value {
        Value::variant(OBJECT, [Value::Map(object)])
    }
}

/// Compact JSON text for a `Json` value, written straight into the text's allocation.
/// Works with a list of pending parts instead of recursion, so a deeply nested value
/// cannot overflow the stack.
pub fn to_text(v: &Value) -> Value {
    /// A part still to write. `comma` is whether a comma goes before it.
    enum Part<'a> {
        Value(&'a Value, bool),
        Key(&'a str, bool),
        Close(&'static str),
    }
    let mut out = TextGrow::new(64);
    let mut ascii = true;
    let mut todo = vec![Part::Value(v, false)];
    while let Some(part) = todo.pop() {
        let v = match part {
            Part::Close(s) => {
                out.push(s);
                continue;
            }
            Part::Key(k, comma) => {
                if comma {
                    out.push(",");
                }
                json::string(&mut out, k);
                out.push(":");
                continue;
            }
            Part::Value(v, comma) => {
                if comma {
                    out.push(",");
                }
                v
            }
        };
        let Value::Variant(tag, fields) = v else {
            panic!("expected a Json value, found {v:?}; the checker should prevent this");
        };
        let field = || &fields.as_deref().expect("this Json case has a value")[0];
        match *tag {
            NULL => out.push("null"),
            BOOL => out.push(if field().as_bool() { "true" } else { "false" }),
            INT => {
                let _ = write!(out, "{}", field().as_int());
            }
            FLOAT => {
                let f = field().as_f64();
                // JSON has no NaN or infinity.
                if f.is_finite() {
                    let _ = write!(out, "{f:?}");
                } else {
                    out.push("null");
                }
            }
            TEXT => {
                let (s, a) = field().as_text_ascii();
                ascii &= a;
                json::string(&mut out, s);
            }
            ARRAY => {
                out.push("[");
                todo.push(Part::Close("]"));
                // The items in order, then turned around, so the first is taken first.
                let at = todo.len();
                let items = field().as_list().values();
                todo.extend(
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, item)| Part::Value(item, i > 0)),
                );
                todo[at..].reverse();
            }
            OBJECT => {
                out.push("{");
                todo.push(Part::Close("}"));
                let at = todo.len();
                for (i, (k, item)) in field().as_map().iter().enumerate() {
                    let (key, a) = k.as_text_ascii();
                    ascii &= a;
                    todo.push(Part::Key(key, i > 0));
                    todo.push(Part::Value(item, false));
                }
                todo[at..].reverse();
            }
            other => panic!("Json has no case {other}; the checker should prevent this"),
        }
    }
    Value::Text(out.finish(ascii))
}

#[cfg(test)]
mod tests;
