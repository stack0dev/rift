//! `json_parse` and `json_text`: JSON as the prelude's `Json` union.
//!
//! The case tags follow the union's declaration order in `prelude.rift`.

use std::fmt::Write;

use crate::hash;
use crate::json;
use crate::text;
use crate::value::{Fields, Key, Map, MapData, Text, TextGrow, Value};

const NULL: u16 = 0;
const BOOL: u16 = 1;
const INT: u16 = 2;
const FLOAT: u16 = 3;
const TEXT: u16 = 4;
pub(crate) const ARRAY: u16 = 5;
const OBJECT: u16 = 6;

const SMALL_BYTES: usize = 256;
const MAX_KEYS: usize = 256;

/// `Ok(json)` or `Err(message)`, as a `Result<Json, Text>` value.
pub fn parse(text: &str) -> Value {
    ValueBuild::new(text.len() >= 4096, text.len() > SMALL_BYTES).read(text, &mut String::new())
}

/// Small documents in one run often use the same keys and short strings.
/// Keep bounded immutable entries and reuse the temporary array storage.
/// Larger inputs get a separate builder whose memory dies with the parse.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
#[derive(Default)]
pub(crate) struct Documents {
    seen_small: bool,
    buffers: Option<Box<(ValueBuild, String)>>,
}

#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
impl Documents {
    pub(crate) fn parse(&mut self, text: &str) -> Value {
        if text.len() > SMALL_BYTES {
            return parse(text);
        }
        // A single call should not pay for the per-run tables.
        if !self.seen_small {
            self.seen_small = true;
            return parse(text);
        }
        let (build, scratch) = self
            .buffers
            .get_or_insert_with(|| Box::new((ValueBuild::new(true, true), String::new())))
            .as_mut();
        build.read(text, scratch)
    }
}

impl ValueBuild {
    fn new(scalars: bool, keys: bool) -> Self {
        Self {
            items: Vec::new(),
            scalars: scalars.then(|| {
                Box::new(Scalars {
                    booleans: [None, None],
                    strings: [const { None }; 128],
                    remaining: MISS_LIMIT,
                })
            }),
            keys: keys.then(Keys::default),
        }
    }

    fn read(&mut self, text: &str, scratch: &mut String) -> Value {
        match json::read_using(text, self, scratch) {
            Ok(v) => Value::variant(0, [v]),
            Err(m) => {
                // Items of any unfinished arrays belong only to this input.
                self.items.clear();
                Value::variant(1, [Value::text(&format!("invalid JSON: {m}"))])
            }
        }
    }
}

/// One direct lookup covers common keys. A collision uses the ordinary
/// map. A builder holds at most 256 keys across the two tables.
#[derive(Default)]
struct Keys {
    slots: [Option<Text>; 32],
    other: MapData,
}

impl Keys {
    #[inline]
    fn get(&mut self, hash: u64, s: &str, ascii: bool) -> Key {
        let slot = &mut self.slots[hash as usize % self.slots.len()];
        match slot {
            Some(t) if t.as_str() == s => return Key(Value::Text(t.clone())),
            None => {
                let t = Text::new(s, ascii);
                *slot = Some(t.clone());
                return Key(Value::Text(t));
            }
            _ => {}
        }
        let same = |k: &Value| matches!(k, Value::Text(t) if t.as_str() == s);
        if let Some(k) = self.other.key_by(hash, same) {
            return Key(k.clone());
        }
        let key = Key(Value::Text(Text::new(s, ascii)));
        if self.other.len() < MAX_KEYS - self.slots.len() {
            self.other.insert_hashed(hash, key.clone(), Value::Unit);
        }
        key
    }
}

/// Builds the prelude's `Json` values as the reader reads the text. The items of the
/// arrays still being read wait in `items`, the innermost last, so each list is made
/// once with its length known.
struct ValueBuild {
    items: Vec<Value>,
    scalars: Option<Box<Scalars>>,
    keys: Option<Keys>,
}

// Share immutable case payloads within one builder. Each slot
// remembers the first short string that chose it. Collisions cost a
// comparison and never displace an existing entry. Stop looking after
// MISS_LIMIT consecutive misses so unique names cost a bounded sample.
const MISS_LIMIT: usize = 256;

struct Scalars {
    booleans: [Option<Fields>; 2],
    strings: [Option<Fields>; 128],
    remaining: usize,
}

/// Reuse the hash for the key lookup and the object insertion.
pub(crate) struct HashedKey {
    hash: u64,
    key: Key,
}

impl json::Build for ValueBuild {
    type Value = Value;
    type Key = HashedKey;
    /// Where the array's items start in `items`.
    type Array = usize;
    // Only the reader can access an unfinished object. Add the reference
    // count once, when the object becomes a value.
    type Object = MapData;

    fn null(&mut self) -> Value {
        Value::Variant(NULL, None)
    }

    fn bool(&mut self, b: bool) -> Value {
        let Some(cache) = &mut self.scalars else {
            return Value::variant(BOOL, [Value::Bool(b)]);
        };
        let payload =
            cache.booleans[usize::from(b)].get_or_insert_with(|| Fields::from([Value::Bool(b)]));
        Value::Variant(BOOL, Some(payload.clone()))
    }

    fn number(&mut self, text: &str, integer: bool) -> Value {
        if integer && let Ok(i) = text.parse::<i64>() {
            return Value::variant(INT, [Value::Int(i)]);
        }
        // The reader checked the grammar, so this parses; very large numbers become
        // infinity.
        Value::variant(
            FLOAT,
            [Value::F64(
                crate::text::parse_f64_str(text).unwrap_or(f64::NAN),
            )],
        )
    }

    fn string(&mut self, s: &str, ascii: bool) -> Value {
        let make = || Fields::from([Value::Text(Text::new(s, ascii))]);
        if s.len() <= text::SHORT_FIELD
            && let Some(cache) = &mut self.scalars
            && cache.remaining > 0
        {
            let at = text::field_slot(s.as_bytes(), cache.strings.len());
            let slot = &mut cache.strings[at];
            cache.remaining -= 1;
            if let Some(payload) = slot {
                if payload[0].as_text() == s {
                    cache.remaining = MISS_LIMIT;
                    return Value::Variant(TEXT, Some(payload.clone()));
                }
            } else {
                let payload = make();
                *slot = Some(payload.clone());
                return Value::Variant(TEXT, Some(payload));
            }
        }
        Value::Variant(TEXT, Some(make()))
    }

    fn key(&mut self, s: &str, ascii: bool) -> HashedKey {
        let hash = hash::bytes(s.as_bytes());
        let key = match &mut self.keys {
            Some(keys) => keys.get(hash, s, ascii),
            None => Key(Value::Text(Text::new(s, ascii))),
        };
        HashedKey { hash, key }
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

    fn object(&mut self) -> MapData {
        MapData::default()
    }

    fn insert(&mut self, object: &mut MapData, key: HashedKey, value: Value) {
        // A repeated key keeps its first position and its last value.
        object.insert_hashed(key.hash, key.key, value);
    }

    fn end_object(&mut self, object: MapData) -> Value {
        Value::variant(OBJECT, [Value::Map(Map::from_data(object))])
    }
}

/// Compact JSON text for a `Json` value, written straight into the text's allocation.
/// Works with a list of pending parts instead of recursion, so a deeply nested value
/// cannot overflow the stack.
pub fn to_text(v: &Value) -> Value {
    let mut out = TextGrow::new(64);
    let ascii = write_to(&mut out, v);
    Value::Text(out.finish(ascii))
}

/// Write to an infallible UTF-8 buffer. Return whether all output is ASCII.
pub(crate) fn write_to(out: &mut impl Write, v: &Value) -> bool {
    // Keep one iterator per open container. A wide array needs the
    // same stack space as an array with a single item.
    enum Container<'a, I> {
        Array(std::slice::Iter<'a, Value>),
        Object(I),
    }

    #[inline]
    fn push(out: &mut impl Write, part: &str) {
        out.write_str(part).expect("infallible JSON buffer");
    }
    let mut ascii = true;
    // Keep the two innermost containers on the stack. Most rows
    // have no deeper containers. Spill ancestors only when necessary.
    let mut current = None;
    let mut parent = None;
    let mut ancestors = Vec::new();
    let mut v = v;
    loop {
        let Value::Variant(tag, fields) = v else {
            panic!("expected a Json value, found {v:?}; the checker should prevent this");
        };
        let field = || &fields.as_deref().expect("this Json case has a value")[0];
        let mut open = None;
        match *tag {
            NULL => push(out, "null"),
            BOOL => push(out, if field().as_bool() { "true" } else { "false" }),
            INT => {
                push(out, crate::text::int_digits(field().as_int(), &mut [0; 20]));
            }
            FLOAT => {
                let f = field().as_f64();
                // JSON has no NaN or infinity.
                if !f.is_finite() {
                    push(out, "null");
                } else if let Some(s) =
                    text::decimal::short(f, &mut text::decimal::Buffer::default())
                {
                    push(out, s);
                } else {
                    let _ = write!(out, "{f:?}");
                }
            }
            TEXT => {
                let (s, a) = field().as_text_ascii();
                ascii &= a;
                json::string(out, s);
            }
            ARRAY => {
                push(out, "[");
                open = Some(Container::Array(field().as_list().values().iter()));
            }
            OBJECT => {
                push(out, "{");
                open = Some(Container::Object(field().as_map().iter()));
            }
            other => panic!("Json has no case {other}; the checker should prevent this"),
        }
        let mut comma = open.is_none();
        if let Some(container) = open
            && let Some(old) = current.replace(container)
            && let Some(grandparent) = parent.replace(old)
        {
            ancestors.push(grandparent);
        }
        loop {
            match &mut current {
                None => return ascii,
                Some(Container::Array(items)) => {
                    if let Some(item) = items.next() {
                        if comma {
                            push(out, ",");
                        }
                        v = item;
                        break;
                    }
                    push(out, "]");
                }
                Some(Container::Object(fields)) => {
                    if let Some((key, item)) = fields.next() {
                        if comma {
                            push(out, ",");
                        }
                        let (key, a) = key.as_text_ascii();
                        ascii &= a;
                        json::string(out, key);
                        push(out, ":");
                        v = item;
                        break;
                    }
                    push(out, "}");
                }
            }
            current = parent.take();
            parent = ancestors.pop();
            // The container just closed counts as an item of its parent.
            comma = true;
        }
    }
}

#[cfg(test)]
mod tests;
