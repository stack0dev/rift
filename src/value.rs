//! Run-time values.
//!
//! Memory is reference counted. That is complete for the current language: heap values
//! never change after they are built, and there are no closures or references, so a
//! value can never point back to itself. Mutable heap objects or closures will need a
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

/// Moves the nested containers of `fields` onto `work` when this is the last reference,
/// leaving `Unit` in their place.
fn take_children(fields: &mut Arc<[Value]>, work: &mut Vec<Fields>) {
    let Some(items) = Arc::get_mut(fields) else {
        return;
    };
    for v in items.iter_mut() {
        if matches!(v, Value::Record(_) | Value::Variant(_, Some(_))) {
            match std::mem::replace(v, Value::Unit) {
                Value::Record(f) | Value::Variant(_, Some(f)) => work.push(f),
                _ => unreachable!("matched above"),
            }
        }
    }
}

impl Drop for Fields {
    fn drop(&mut self) {
        let mut work = Vec::new();
        take_children(&mut self.0, &mut work);
        while let Some(mut f) = work.pop() {
            take_children(&mut f.0, &mut work);
            // `f` now holds no nested containers, so dropping it does not recurse.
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
    Text(Arc<str>),
    /// Fields in declaration order.
    Record(Fields),
    /// A union variant, `Option`, or `Result` case: the tag and its values.
    Variant(u16, Option<Fields>),
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::F64(a), Value::F64(b)) => a == b,
            (Value::Text(a), Value::Text(b)) => a == b,
            (Value::Record(a), Value::Record(b)) => a == b,
            (Value::Variant(t, a), Value::Variant(u, b)) => {
                t == u && a.as_deref().unwrap_or(&[]) == b.as_deref().unwrap_or(&[])
            }
            _ => false,
        }
    }
}

impl Value {
    pub fn text(s: &str) -> Value {
        Value::Text(Arc::from(s))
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

    pub fn as_text(&self) -> &str {
        match self {
            Value::Text(t) => t,
            other => panic!("expected Text, found {other:?}; the checker should prevent this"),
        }
    }
}
