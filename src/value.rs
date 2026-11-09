//! Run-time values.
//!
//! Memory is reference counted. That is complete for the current language: heap values
//! never change after they are built (a list grows in place only when nothing else
//! refers to it), and there are no closures or references, so a value can never point
//! back to itself. Mutable heap objects or closures will need a
//! tracing collector; see docs/plan.md.

use std::ops::Deref;
use std::sync::Arc;

/// The values inside a record or variant.
///
/// Dropping a deeply nested value with the default destructor recurses once per level
/// and can overflow the Rust stack (a list of 300,000 links, for example). `Fields`
/// releases nested values with a work list instead, so dropping uses bounded stack.
#[derive(Clone, Debug)]
pub struct Fields(Arc<[Value]>);

impl Deref for Fields {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        &self.0
    }
}

impl From<Vec<Value>> for Fields {
    fn from(values: Vec<Value>) -> Fields {
        Fields(values.into())
    }
}

impl PartialEq for Fields {
    fn eq(&self, other: &Fields) -> bool {
        *self.0 == *other.0
    }
}

/// A list's elements. A list cannot change once built, but a function that holds the
/// only reference can extend it in place, so `items = list_push<T>(items, x)` in a loop
/// does not copy the list each time.
#[derive(Clone, Debug, Default)]
pub struct Items(Arc<Vec<Value>>);

impl Deref for Items {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        &self.0
    }
}

impl From<Vec<Value>> for Items {
    fn from(values: Vec<Value>) -> Items {
        Items(Arc::new(values))
    }
}

impl PartialEq for Items {
    fn eq(&self, other: &Items) -> bool {
        *self.0 == *other.0
    }
}

impl Items {
    /// The elements to change: these, if this is the only reference, or a copy.
    pub fn make_mut(&mut self) -> &mut Vec<Value> {
        Arc::make_mut(&mut self.0)
    }
}

/// Moves the containers in `items` onto `work`, leaving `Unit` in their place.
fn take_children(items: &mut [Value], work: &mut Vec<Value>) {
    for v in items.iter_mut() {
        if matches!(
            v,
            Value::Record(_) | Value::Variant(_, Some(_)) | Value::List(_)
        ) {
            work.push(std::mem::replace(v, Value::Unit));
        }
    }
}

/// Releases the containers in `work` one at a time. A container whose last reference
/// this is gives up its own containers first, so nothing is dropped recursively.
fn release(mut work: Vec<Value>) {
    while let Some(v) = work.pop() {
        match v {
            Value::Record(mut f) | Value::Variant(_, Some(mut f)) => {
                if let Some(items) = Arc::get_mut(&mut f.0) {
                    take_children(items, &mut work);
                }
            }
            Value::List(mut l) => {
                if let Some(items) = Arc::get_mut(&mut l.0) {
                    take_children(items, &mut work);
                }
            }
            _ => {}
        }
        // `v`'s container, if it was the last reference, now holds no containers.
    }
}

impl Drop for Fields {
    fn drop(&mut self) {
        if let Some(items) = Arc::get_mut(&mut self.0) {
            let mut work = Vec::new();
            take_children(items, &mut work);
            release(work);
        }
    }
}

impl Drop for Items {
    fn drop(&mut self) {
        if let Some(items) = Arc::get_mut(&mut self.0) {
            let mut work = Vec::new();
            take_children(items, &mut work);
            release(work);
        }
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    Unit,
    Bool(bool),
    /// Every integer type. A `U64` above `i64::MAX` is stored as its bit pattern.
    Int(i64),
    F64(f64),
    /// `ascii` is true when every character is ASCII, so character positions are byte
    /// positions. Build text with `Value::text` or `Value::text_of`, which set it.
    Text { s: Arc<str>, ascii: bool },
    /// Fields in declaration order.
    Record(Fields),
    /// A union variant, `Option`, or `Result` case: the tag and its values.
    Variant(u16, Option<Fields>),
    List(Items),
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::F64(a), Value::F64(b)) => a == b,
            (Value::Text { s: a, .. }, Value::Text { s: b, .. }) => a == b,
            (Value::Record(a), Value::Record(b)) => a == b,
            (Value::List(a), Value::List(b)) => a == b,
            (Value::Variant(t, a), Value::Variant(u, b)) => {
                t == u && a.as_deref().unwrap_or(&[]) == b.as_deref().unwrap_or(&[])
            }
            _ => false,
        }
    }
}

impl Value {
    pub fn text(s: &str) -> Value {
        Value::Text {
            ascii: s.is_ascii(),
            s: Arc::from(s),
        }
    }

    /// Text whose ASCII flag the caller already knows, so it is not scanned again.
    pub fn text_of(s: String, ascii: bool) -> Value {
        debug_assert_eq!(ascii, s.is_ascii());
        Value::Text {
            s: Arc::from(s),
            ascii,
        }
    }

    pub fn variant(tag: u16, values: Vec<Value>) -> Value {
        if values.is_empty() {
            Value::Variant(tag, None)
        } else {
            Value::Variant(tag, Some(values.into()))
        }
    }

    pub fn as_int(&self) -> i64 {
        match self {
            Value::Int(i) => *i,
            other => {
                panic!("expected an integer, found {other:?}; the checker should prevent this")
            }
        }
    }

    pub fn as_f64(&self) -> f64 {
        match self {
            Value::F64(f) => *f,
            other => panic!("expected an F64, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            other => panic!("expected a Bool, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_list(&self) -> &Items {
        match self {
            Value::List(l) => l,
            other => panic!("expected a List, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn into_list(self) -> Items {
        match self {
            Value::List(l) => l,
            other => panic!("expected a List, found {other:?}; the checker should prevent this"),
        }
    }

    pub fn as_text(&self) -> &str {
        self.as_text_ascii().0
    }

    /// The text and whether every character is ASCII.
    pub fn as_text_ascii(&self) -> (&str, bool) {
        match self {
            Value::Text { s, ascii } => (s, *ascii),
            other => panic!("expected Text, found {other:?}; the checker should prevent this"),
        }
    }
}
