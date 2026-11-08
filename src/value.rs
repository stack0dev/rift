//! Run-time values.
//!
//! Memory is reference counted. That is complete for the current language: heap values
//! never change after they are built, and there are no closures or references, so a
//! value can never point back to itself. Mutable heap objects or closures will need a
//! tracing collector; see docs/plan.md.

use std::sync::Arc;

#[derive(Clone, Debug)]
pub enum Value {
    Unit,
    Bool(bool),
    /// Every integer type. A `U64` above `i64::MAX` is stored as its bit pattern.
    Int(i64),
    F64(f64),
    Text(Arc<str>),
    /// Fields in declaration order.
    Record(Arc<[Value]>),
    /// A union variant, `Option`, or `Result` case: the tag and its values.
    Variant(u16, Option<Arc<[Value]>>),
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
