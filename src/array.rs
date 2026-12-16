//! Dense row-major arrays of `F64` with a shape (`Array` in `src/prelude.rift`, plan 105).
//!
//! At run time an `Array` is a nominal wrapper (erased) over `ArrayParts { shape: List<I64>,
//! data: List<F64> }`: field 0 is a flat `I64` list of length >= 1 with non-negative axis
//! lengths, and field 1 is a flat `F64` list whose length equals the product of `shape`.
//!
//! Every kernel keeps these rules:
//! - **Bit-equal to a plain Rift loop**: sums, products, dot products, norms, axis sums,
//!   and matrix products add into each accumulator in exact index / `k` order with no FMA.
//! - **Copy-on-write**: kernels that take their first `Array` (`Param::Take`) mutate its
//!   `data` buffer in place only when both the `Array` record and its `Items` allocation
//!   have reference count 1; a shared array or list is never written in place.
//! - **Fallible allocation**: oversized shapes or failed allocations return `Err` instead
//!   of aborting the process.
//! - **Step accounting**: before work begins, each bulk kernel charges `work / 1024` extra
//!   steps (in addition to the 1 base step of the call) so step limits stop at the same
//!   call in `off`, `tir`, and `typed`.

use std::fmt::Write as _;

use crate::value::{Fields, Items, Value};

/// Charges `extra` additional steps (beyond the 1 base step of the call) before a kernel
/// runs.
pub(crate) type StepCharge<'a> = &'a mut dyn FnMut(u64) -> Result<(), String>;

#[inline]
fn record_fields(v: &Value) -> &Fields {
    match v {
        Value::Record(f) => f,
        other => panic!("expected Array record, got {other:?}"),
    }
}

#[inline]
fn opt_some(v: Value) -> Value {
    Value::variant(0, [v])
}

#[inline]
fn opt_none() -> Value {
    Value::variant(1, [])
}

/// Extracts `(shape, data)` from an `Array` value.
#[inline]
pub(crate) fn parts(v: &Value) -> (&[i64], &[f64]) {
    let fields = record_fields(v);
    debug_assert_eq!(fields.len(), 2, "ArrayParts has 2 fields");
    let shape = fields[0]
        .as_list()
        .int_slice()
        .expect("Array.shape is a flat I64 list");
    let data = fields[1]
        .as_list()
        .f64_slice()
        .expect("Array.data is a flat F64 list");
    (shape, data)
}

fn oom(op: &str) -> String {
    format!("{op} needs more memory than there is")
}

fn fmt_shape(shape: &[i64]) -> String {
    let mut s = String::from("[");
    for (i, d) in shape.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "{d}");
    }
    s.push(']');
    s
}

/// Validates a shape list (`rank >= 1`, every axis `>= 0`) and returns the product of its
/// dimensions as `usize`.
fn validate_shape(op: &str, shape: &[i64]) -> Result<usize, String> {
    if shape.is_empty() {
        return Err(format!("{op}: shape must have at least one axis"));
    }
    for &d in shape {
        if d < 0 {
            return Err(format!(
                "{op}: negative axis length {d} in shape {}",
                fmt_shape(shape)
            ));
        }
    }
    if shape.contains(&0) {
        return Ok(0);
    }
    let mut total: usize = 1;
    for &d in shape {
        let dim = usize::try_from(d).map_err(|_| oom(op))?;
        total = total.checked_mul(dim).ok_or_else(|| oom(op))?;
    }
    Ok(total)
}

fn make_array(op: &str, shape: &[i64], data: Items) -> Result<Value, String> {
    let shape_items = Items::try_from_ints(shape).ok_or_else(|| oom(op))?;
    Ok(Value::Record(Fields::from_exact([
        Value::List(shape_items),
        Value::List(data),
    ])))
}

fn make_array_with_shape_value(shape: Value, data: Items) -> Value {
    Value::Record(Fields::from_exact([shape, Value::List(data)]))
}

#[inline]
fn charge_elements(charge: StepCharge<'_>, n: usize) -> Result<(), String> {
    let extra = (n as u64) / 1024;
    if extra > 0 {
        charge(extra)?;
    }
    Ok(())
}

#[inline]
fn charge_matmul(charge: StepCharge<'_>, n: usize, k: usize, m: usize) -> Result<(), String> {
    let ops = (n as u128)
        .saturating_mul(k as u128)
        .saturating_mul(m as u128);
    let extra = (ops / 1024).min(u64::MAX as u128) as u64;
    if extra > 0 {
        charge(extra)?;
    }
    Ok(())
}

/// IEEE-754 `minimum` with NaN propagation and `-0.0 < +0.0`.
#[inline(always)]
pub(crate) fn min_f64(x: f64, y: f64) -> f64 {
    if x.is_nan() {
        x
    } else if y.is_nan() {
        y
    } else if x < y {
        x
    } else if y < x {
        y
    } else if x.is_sign_negative() {
        x
    } else {
        y
    }
}

/// IEEE-754 `maximum` with NaN propagation and `+0.0 > -0.0`.
#[inline(always)]
pub(crate) fn max_f64(x: f64, y: f64) -> f64 {
    if x.is_nan() {
        x
    } else if y.is_nan() {
        y
    } else if x > y {
        x
    } else if y > x {
        y
    } else if x.is_sign_positive() {
        x
    } else {
        y
    }
}

// --- Constructors ------------------------------------------------------------------------

pub(crate) fn array_zeros(shape_val: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let shape = shape_val.as_list().int_slice().unwrap_or(&[]);
    let len = validate_shape("array_zeros", shape)?;
    charge_elements(charge, len)?;
    let data = Items::try_f64s_zeroed(len).ok_or_else(|| oom("array_zeros"))?;
    make_array("array_zeros", shape, data)
}

pub(crate) fn array_full(
    shape_val: &Value,
    value: f64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    let shape = shape_val.as_list().int_slice().unwrap_or(&[]);
    let len = validate_shape("array_full", shape)?;
    charge_elements(charge, len)?;
    let data = if value.to_bits() == 0 {
        Items::try_f64s_zeroed(len)
    } else {
        Items::try_f64s_init(len, |dst| {
            for slot in dst {
                slot.write(value);
            }
        })
    }
    .ok_or_else(|| oom("array_full"))?;
    make_array("array_full", shape, data)
}

pub(crate) fn array_of_list(items: Value) -> Result<Value, String> {
    let Value::List(list) = items else {
        unreachable!("array_of_list expects List<F64>");
    };
    let len = i64::try_from(list.len()).map_err(|_| oom("array_of_list"))?;
    make_array("array_of_list", &[len], list)
}

pub(crate) fn array_of_rows(rows_val: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let rows = rows_val.as_list();
    let n_rows = rows.len();
    if n_rows == 0 {
        return make_array("array_of_rows", &[0, 0], Items::new());
    }
    let first = rows.values();
    let n_cols = first[0].as_list().len();
    for (r, row) in first.iter().enumerate().skip(1) {
        let len = row.as_list().len();
        if len != n_cols {
            return Err(format!(
                "array_of_rows: row {r} has length {len}, expected {n_cols}"
            ));
        }
    }
    let total = n_rows
        .checked_mul(n_cols)
        .ok_or_else(|| oom("array_of_rows"))?;
    charge_elements(charge, total)?;
    let data = Items::try_f64s_init(total, |dst| {
        let mut offset = 0;
        for row in first {
            let src = row
                .as_list()
                .f64_slice()
                .expect("array_of_rows expects List<List<F64>>");
            for &x in src {
                dst[offset].write(x);
                offset += 1;
            }
        }
    })
    .ok_or_else(|| oom("array_of_rows"))?;
    let r_i64 = i64::try_from(n_rows).map_err(|_| oom("array_of_rows"))?;
    let c_i64 = i64::try_from(n_cols).map_err(|_| oom("array_of_rows"))?;
    make_array("array_of_rows", &[r_i64, c_i64], data)
}

pub(crate) fn array_range(
    start: f64,
    end: f64,
    step: f64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    if !start.is_finite() || !end.is_finite() || !step.is_finite() || step == 0.0 {
        return Err(format!(
            "array_range: start ({start}), end ({end}), and step ({step}) must be finite and step must be nonzero"
        ));
    }
    if (step > 0.0 && start >= end) || (step < 0.0 && start <= end) {
        return make_array("array_range", &[0], Items::new());
    }
    let est = ((end - start) / step).ceil();
    if !est.is_finite() || est < 0.0 || est > (isize::MAX as f64 / 8.0) {
        return Err(oom("array_range"));
    }
    let mut count = est as usize;
    let in_bounds = |i: usize| {
        let v = start + (i as f64) * step;
        if step > 0.0 { v < end } else { v > end }
    };
    while count > 0 && !in_bounds(count - 1) {
        count -= 1;
    }
    while in_bounds(count) {
        count = count.checked_add(1).ok_or_else(|| oom("array_range"))?;
    }
    charge_elements(charge, count)?;
    let data = Items::try_f64s_init(count, |dst| {
        for (i, slot) in dst.iter_mut().enumerate() {
            slot.write(start + (i as f64) * step);
        }
    })
    .ok_or_else(|| oom("array_range"))?;
    let len = i64::try_from(count).map_err(|_| oom("array_range"))?;
    make_array("array_range", &[len], data)
}

pub(crate) fn array_linspace(
    start: f64,
    end: f64,
    count: i64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    if !start.is_finite() || !end.is_finite() {
        return Err(format!(
            "array_linspace: start ({start}) and end ({end}) must be finite"
        ));
    }
    if count < 0 {
        return Err(format!(
            "array_linspace: count ({count}) must be non-negative"
        ));
    }
    let n = usize::try_from(count).map_err(|_| oom("array_linspace"))?;
    charge_elements(charge, n)?;
    let data = Items::try_f64s_init(n, |dst| {
        if n == 1 {
            dst[0].write(start);
        } else if n >= 2 {
            let denom = (n - 1) as f64;
            let span = end - start;
            for (i, slot) in dst.iter_mut().enumerate() {
                if i + 1 == n {
                    slot.write(end);
                } else {
                    slot.write(start + span * (i as f64) / denom);
                }
            }
        }
    })
    .ok_or_else(|| oom("array_linspace"))?;
    make_array("array_linspace", &[count], data)
}

pub(crate) fn array_identity(n: i64, charge: StepCharge<'_>) -> Result<Value, String> {
    if n < 0 {
        return Err(format!("array_identity: size ({n}) must be non-negative"));
    }
    let dim = usize::try_from(n).map_err(|_| oom("array_identity"))?;
    let total = dim.checked_mul(dim).ok_or_else(|| oom("array_identity"))?;
    charge_elements(charge, total)?;
    let mut data = Items::try_f64s_zeroed(total).ok_or_else(|| oom("array_identity"))?;
    if let Some(slice) = data.try_f64s_mut() {
        for i in 0..dim {
            slice[i * dim + i] = 1.0;
        }
    }
    make_array("array_identity", &[n, n], data)
}

// --- Shape & indexing --------------------------------------------------------------------

pub(crate) fn array_reshape(a: Value, shape_val: &Value) -> Result<Value, String> {
    let new_shape = shape_val.as_list().int_slice().unwrap_or(&[]);
    let new_len = validate_shape("array_reshape", new_shape)?;
    let (old_shape, old_data) = parts(&a);
    if old_data.len() != new_len {
        return Err(format!(
            "array_reshape: cannot reshape {} ({} elements) to {} ({new_len} elements)",
            fmt_shape(old_shape),
            old_data.len(),
            fmt_shape(new_shape)
        ));
    }
    let new_shape_items = Items::try_from_ints(new_shape).ok_or_else(|| oom("array_reshape"))?;
    let mut a = a;
    if let Value::Record(ref mut fields) = a
        && let Some(slice) = fields.get_mut()
    {
        slice[0] = Value::List(new_shape_items);
        return Ok(a);
    }
    let data = record_fields(&a)[1].clone();
    Ok(Value::Record(Fields::from_exact([
        Value::List(new_shape_items),
        data,
    ])))
}

pub(crate) fn array_transpose(a: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let (shape, data) = parts(a);
    if shape.len() != 2 {
        return Err(format!(
            "array_transpose: expected rank 2, got shape {}",
            fmt_shape(shape)
        ));
    }
    let rows = shape[0] as usize;
    let cols = shape[1] as usize;
    charge_elements(charge, data.len())?;
    let out = Items::try_f64s_init(data.len(), |dst| {
        const BLOCK: usize = 32;
        for r0 in (0..rows).step_by(BLOCK) {
            let r_end = (r0 + BLOCK).min(rows);
            for c0 in (0..cols).step_by(BLOCK) {
                let c_end = (c0 + BLOCK).min(cols);
                for r in r0..r_end {
                    for c in c0..c_end {
                        dst[c * rows + r].write(data[r * cols + c]);
                    }
                }
            }
        }
    })
    .ok_or_else(|| oom("array_transpose"))?;
    make_array("array_transpose", &[shape[1], shape[0]], out)
}

pub(crate) fn array_rows(a: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let (shape, data) = parts(a);
    if shape.len() != 2 {
        return Err(format!(
            "array_rows: expected rank 2, got shape {}",
            fmt_shape(shape)
        ));
    }
    let rows = shape[0] as usize;
    let cols = shape[1] as usize;
    charge_elements(charge, data.len())?;
    let mut out = Vec::with_capacity(rows);
    for r in 0..rows {
        let row = &data[r * cols..(r + 1) * cols];
        out.push(Value::List(Items::from_f64s(row)));
    }
    Ok(Value::List(Items::from(out)))
}

fn flat_index(op: &str, shape: &[i64], index: &[i64]) -> Result<usize, String> {
    if index.len() != shape.len() {
        return Err(format!(
            "{op}: index {} has rank {}, expected rank {} for shape {}",
            fmt_shape(index),
            index.len(),
            shape.len(),
            fmt_shape(shape)
        ));
    }
    let mut offset = 0usize;
    for (axis, (&idx, &dim)) in index.iter().zip(shape).enumerate() {
        if idx < 0 || idx >= dim {
            return Err(format!(
                "{op}: index {idx} out of bounds for axis {axis} of length {dim} in shape {}",
                fmt_shape(shape)
            ));
        }
        offset = offset * (dim as usize) + (idx as usize);
    }
    Ok(offset)
}

pub(crate) fn array_at1(a: &Value, i: i64) -> Result<f64, String> {
    let (shape, data) = parts(a);
    if shape.len() != 1 {
        return Err(format!(
            "array_at1: expected rank 1, got shape {}",
            fmt_shape(shape)
        ));
    }
    if i < 0 || i >= shape[0] {
        return Err(format!(
            "array_at1: index {i} out of bounds for length {}",
            shape[0]
        ));
    }
    Ok(data[i as usize])
}

pub(crate) fn array_at2(a: &Value, i: i64, j: i64) -> Result<f64, String> {
    let (shape, data) = parts(a);
    if shape.len() != 2 {
        return Err(format!(
            "array_at2: expected rank 2, got shape {}",
            fmt_shape(shape)
        ));
    }
    if i < 0 || i >= shape[0] || j < 0 || j >= shape[1] {
        return Err(format!(
            "array_at2: index ({i}, {j}) out of bounds for shape {}",
            fmt_shape(shape)
        ));
    }
    let cols = shape[1] as usize;
    Ok(data[(i as usize) * cols + (j as usize)])
}

pub(crate) fn array_put1(a: Value, i: i64, value: f64) -> Result<Value, String> {
    let offset = {
        let (shape, _) = parts(&a);
        if shape.len() != 1 {
            return Err(format!(
                "array_put1: expected rank 1, got shape {}",
                fmt_shape(shape)
            ));
        }
        if i < 0 || i >= shape[0] {
            return Err(format!(
                "array_put1: index {i} out of bounds for length {}",
                shape[0]
            ));
        }
        i as usize
    };
    put_at_offset("array_put1", a, offset, value)
}

pub(crate) fn array_put2(a: Value, i: i64, j: i64, value: f64) -> Result<Value, String> {
    let offset = {
        let (shape, _) = parts(&a);
        if shape.len() != 2 {
            return Err(format!(
                "array_put2: expected rank 2, got shape {}",
                fmt_shape(shape)
            ));
        }
        if i < 0 || i >= shape[0] || j < 0 || j >= shape[1] {
            return Err(format!(
                "array_put2: index ({i}, {j}) out of bounds for shape {}",
                fmt_shape(shape)
            ));
        }
        (i as usize) * (shape[1] as usize) + (j as usize)
    };
    put_at_offset("array_put2", a, offset, value)
}

fn put_at_offset(op: &str, a: Value, offset: usize, value: f64) -> Result<Value, String> {
    let mut a = a;
    if let Value::Record(ref mut fields) = a
        && let Some(slice) = fields.get_mut()
        && let Value::List(ref mut data_items) = slice[1]
        && let Some(dst) = data_items.try_f64s_mut()
    {
        dst[offset] = value;
        return Ok(a);
    }
    let (_, data) = parts(&a);
    let fresh = Items::try_f64s_init(data.len(), |dst| {
        for (idx, &x) in data.iter().enumerate() {
            dst[idx].write(if idx == offset { value } else { x });
        }
    })
    .ok_or_else(|| oom(op))?;
    let shape_val = record_fields(&a)[0].clone();
    Ok(make_array_with_shape_value(shape_val, fresh))
}

pub(crate) fn array_get(a: &Value, index_val: &Value) -> Result<f64, String> {
    let (shape, data) = parts(a);
    let index = index_val.as_list().int_slice().unwrap_or(&[]);
    let offset = flat_index("array_get", shape, index)?;
    Ok(data[offset])
}

pub(crate) fn array_put(a: Value, index_val: &Value, value: f64) -> Result<Value, String> {
    let offset = {
        let (shape, _) = parts(&a);
        let index = index_val.as_list().int_slice().unwrap_or(&[]);
        flat_index("array_put", shape, index)?
    };
    put_at_offset("array_put", a, offset, value)
}

pub(crate) fn array_row(a: &Value, i: i64, charge: StepCharge<'_>) -> Result<Value, String> {
    let (shape, data) = parts(a);
    if shape.len() != 2 {
        return Err(format!(
            "array_row: expected rank 2, got shape {}",
            fmt_shape(shape)
        ));
    }
    if i < 0 || i >= shape[0] {
        return Err(format!(
            "array_row: index {i} out of bounds for {} rows",
            shape[0]
        ));
    }
    let cols = shape[1] as usize;
    charge_elements(charge, cols)?;
    let start = (i as usize) * cols;
    let src = &data[start..start + cols];
    let out = Items::try_f64s_init(cols, |dst| {
        for (d, &x) in dst.iter_mut().zip(src) {
            d.write(x);
        }
    })
    .ok_or_else(|| oom("array_row"))?;
    make_array("array_row", &[shape[1]], out)
}

pub(crate) fn array_column(a: &Value, j: i64, charge: StepCharge<'_>) -> Result<Value, String> {
    let (shape, data) = parts(a);
    if shape.len() != 2 {
        return Err(format!(
            "array_column: expected rank 2, got shape {}",
            fmt_shape(shape)
        ));
    }
    if j < 0 || j >= shape[1] {
        return Err(format!(
            "array_column: index {j} out of bounds for {} columns",
            shape[1]
        ));
    }
    let rows = shape[0] as usize;
    let cols = shape[1] as usize;
    let col = j as usize;
    charge_elements(charge, rows)?;
    let out = Items::try_f64s_init(rows, |dst| {
        for (r, slot) in dst.iter_mut().enumerate() {
            slot.write(data[r * cols + col]);
        }
    })
    .ok_or_else(|| oom("array_column"))?;
    make_array("array_column", &[shape[0]], out)
}

pub(crate) fn array_slice(
    a: &Value,
    axis: i64,
    start: i64,
    end: i64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    let (shape, data) = parts(a);
    let rank = shape.len() as i64;
    if axis < 0 || axis >= rank {
        return Err(format!(
            "array_slice: axis {axis} out of bounds for shape {}",
            fmt_shape(shape)
        ));
    }
    let ax = axis as usize;
    let dim = shape[ax];
    if start < 0 || end < start || end > dim {
        return Err(format!(
            "array_slice: range {start}..{end} out of bounds for axis {axis} of length {dim}"
        ));
    }
    let mut new_shape = shape.to_vec();
    let span = (end - start) as usize;
    new_shape[ax] = end - start;
    let outer: usize = shape[..ax].iter().map(|&d| d as usize).product();
    let inner: usize = shape[ax + 1..].iter().map(|&d| d as usize).product();
    let out_len = outer * span * inner;
    charge_elements(charge, out_len)?;
    let axis_len = dim as usize;
    let s = start as usize;
    let out = Items::try_f64s_init(out_len, |dst| {
        let mut pos = 0;
        let strip = span * inner;
        for o in 0..outer {
            let src_start = (o * axis_len + s) * inner;
            let src = &data[src_start..src_start + strip];
            for &x in src {
                dst[pos].write(x);
                pos += 1;
            }
        }
    })
    .ok_or_else(|| oom("array_slice"))?;
    make_array("array_slice", &new_shape, out)
}

// --- Elementwise binary, scalar, and unary ops -------------------------------------------

fn binary_op(
    op: &str,
    a: Value,
    b: &Value,
    charge: StepCharge<'_>,
    f: impl Fn(f64, f64) -> f64,
) -> Result<Value, String> {
    let len = {
        let (sa, da) = parts(&a);
        let (sb, _) = parts(b);
        if sa != sb {
            return Err(format!(
                "{op}: shapes {} and {} do not match",
                fmt_shape(sa),
                fmt_shape(sb)
            ));
        }
        da.len()
    };
    charge_elements(charge, len)?;
    let (_, bd) = parts(b);
    let mut a = a;
    if let Value::Record(ref mut fields) = a
        && let Some(slice) = fields.get_mut()
        && let Value::List(ref mut data_items) = slice[1]
        && let Some(dst) = data_items.try_f64s_mut()
    {
        for (x, &y) in dst.iter_mut().zip(bd) {
            *x = f(*x, y);
        }
        return Ok(a);
    }
    let (_, ad) = parts(&a);
    let fresh = Items::try_f64s_init(len, |dst| {
        for ((d, &x), &y) in dst.iter_mut().zip(ad).zip(bd) {
            d.write(f(x, y));
        }
    })
    .ok_or_else(|| oom(op))?;
    let shape_val = record_fields(&a)[0].clone();
    Ok(make_array_with_shape_value(shape_val, fresh))
}

fn unary_op(
    op: &str,
    a: Value,
    charge: StepCharge<'_>,
    f: impl Fn(f64) -> f64,
) -> Result<Value, String> {
    let len = parts(&a).1.len();
    charge_elements(charge, len)?;
    let mut a = a;
    if let Value::Record(ref mut fields) = a
        && let Some(slice) = fields.get_mut()
        && let Value::List(ref mut data_items) = slice[1]
        && let Some(dst) = data_items.try_f64s_mut()
    {
        for x in dst.iter_mut() {
            *x = f(*x);
        }
        return Ok(a);
    }
    let (_, ad) = parts(&a);
    let fresh = Items::try_f64s_init(len, |dst| {
        for (d, &x) in dst.iter_mut().zip(ad) {
            d.write(f(x));
        }
    })
    .ok_or_else(|| oom(op))?;
    let shape_val = record_fields(&a)[0].clone();
    Ok(make_array_with_shape_value(shape_val, fresh))
}

pub(crate) fn array_add(a: Value, b: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    binary_op("array_add", a, b, charge, |x, y| x + y)
}

pub(crate) fn array_sub(a: Value, b: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    binary_op("array_sub", a, b, charge, |x, y| x - y)
}

pub(crate) fn array_mul(a: Value, b: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    binary_op("array_mul", a, b, charge, |x, y| x * y)
}

pub(crate) fn array_div(a: Value, b: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    binary_op("array_div", a, b, charge, |x, y| x / y)
}

pub(crate) fn array_min_of(a: Value, b: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    binary_op("array_min_of", a, b, charge, min_f64)
}

pub(crate) fn array_max_of(a: Value, b: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    binary_op("array_max_of", a, b, charge, max_f64)
}

pub(crate) fn array_add_number(
    a: Value,
    value: f64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    unary_op("array_add_number", a, charge, |x| x + value)
}

pub(crate) fn array_scale(a: Value, factor: f64, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_scale", a, charge, |x| x * factor)
}

pub(crate) fn array_div_number(
    a: Value,
    divisor: f64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    unary_op("array_div_number", a, charge, |x| x / divisor)
}

pub(crate) fn array_power(
    a: Value,
    exponent: f64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    unary_op("array_power", a, charge, |x| x.powf(exponent))
}

pub(crate) fn array_neg(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_neg", a, charge, |x| -x)
}

pub(crate) fn array_abs(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_abs", a, charge, f64::abs)
}

pub(crate) fn array_sqrt(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_sqrt", a, charge, f64::sqrt)
}

pub(crate) fn array_exp(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_exp", a, charge, f64::exp)
}

pub(crate) fn array_log(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_log", a, charge, f64::ln)
}

pub(crate) fn array_sin(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_sin", a, charge, f64::sin)
}

pub(crate) fn array_cos(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_cos", a, charge, f64::cos)
}

pub(crate) fn array_tanh(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_tanh", a, charge, f64::tanh)
}

pub(crate) fn array_floor(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_floor", a, charge, f64::floor)
}

pub(crate) fn array_ceil(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_ceil", a, charge, f64::ceil)
}

pub(crate) fn array_round(a: Value, charge: StepCharge<'_>) -> Result<Value, String> {
    unary_op("array_round", a, charge, f64::round)
}

// --- Reductions --------------------------------------------------------------------------

pub(crate) fn array_sum(a: &Value, charge: StepCharge<'_>) -> Result<f64, String> {
    let (_, data) = parts(a);
    charge_elements(charge, data.len())?;
    let mut acc = 0.0f64;
    for &x in data {
        acc += x;
    }
    Ok(acc)
}

pub(crate) fn array_product(a: &Value, charge: StepCharge<'_>) -> Result<f64, String> {
    let (_, data) = parts(a);
    charge_elements(charge, data.len())?;
    let mut acc = 1.0f64;
    for &x in data {
        acc *= x;
    }
    Ok(acc)
}

pub(crate) fn array_min(a: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let (_, data) = parts(a);
    charge_elements(charge, data.len())?;
    let Some((&first, rest)) = data.split_first() else {
        return Ok(opt_none());
    };
    let mut best = first;
    for &x in rest {
        best = min_f64(best, x);
    }
    Ok(opt_some(Value::F64(best)))
}

pub(crate) fn array_max(a: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let (_, data) = parts(a);
    charge_elements(charge, data.len())?;
    let Some((&first, rest)) = data.split_first() else {
        return Ok(opt_none());
    };
    let mut best = first;
    for &x in rest {
        best = max_f64(best, x);
    }
    Ok(opt_some(Value::F64(best)))
}

pub(crate) fn array_argmin(a: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let (_, data) = parts(a);
    charge_elements(charge, data.len())?;
    let Some((&first, rest)) = data.split_first() else {
        return Ok(opt_none());
    };
    if first.is_nan() {
        return Ok(opt_some(Value::Int(0)));
    }
    let mut best_idx = 0usize;
    let mut best_val = first;
    for (i, &x) in rest.iter().enumerate() {
        if x.is_nan() {
            return Ok(opt_some(Value::Int((i + 1) as i64)));
        }
        if x < best_val {
            best_val = x;
            best_idx = i + 1;
        }
    }
    Ok(opt_some(Value::Int(best_idx as i64)))
}

pub(crate) fn array_argmax(a: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let (_, data) = parts(a);
    charge_elements(charge, data.len())?;
    let Some((&first, rest)) = data.split_first() else {
        return Ok(opt_none());
    };
    if first.is_nan() {
        return Ok(opt_some(Value::Int(0)));
    }
    let mut best_idx = 0usize;
    let mut best_val = first;
    for (i, &x) in rest.iter().enumerate() {
        if x.is_nan() {
            return Ok(opt_some(Value::Int((i + 1) as i64)));
        }
        if x > best_val {
            best_val = x;
            best_idx = i + 1;
        }
    }
    Ok(opt_some(Value::Int(best_idx as i64)))
}

pub(crate) fn array_dot(a: &Value, b: &Value, charge: StepCharge<'_>) -> Result<f64, String> {
    let (sa, da) = parts(a);
    let (sb, db) = parts(b);
    if sa.len() != 1 || sb.len() != 1 {
        return Err(format!(
            "array_dot: expected two rank-1 arrays, got shapes {} and {}",
            fmt_shape(sa),
            fmt_shape(sb)
        ));
    }
    if sa[0] != sb[0] {
        return Err(format!(
            "array_dot: shapes {} and {} do not match",
            fmt_shape(sa),
            fmt_shape(sb)
        ));
    }
    charge_elements(charge, da.len())?;
    let mut acc = 0.0f64;
    for (&x, &y) in da.iter().zip(db) {
        acc += x * y;
    }
    Ok(acc)
}

pub(crate) fn array_norm(a: &Value, charge: StepCharge<'_>) -> Result<f64, String> {
    let (_, data) = parts(a);
    charge_elements(charge, data.len())?;
    let mut acc = 0.0f64;
    for &x in data {
        acc += x * x;
    }
    Ok(acc.sqrt())
}

// --- Axis reductions & matrix multiply ---------------------------------------------------

fn sum_axis_inner(
    op: &str,
    a: &Value,
    axis: i64,
    charge: StepCharge<'_>,
) -> Result<(Vec<i64>, Items, usize), String> {
    let (shape, data) = parts(a);
    let rank = shape.len() as i64;
    if axis < 0 || axis >= rank {
        return Err(format!(
            "{op}: axis {axis} out of bounds for shape {}",
            fmt_shape(shape)
        ));
    }
    charge_elements(charge, data.len())?;
    let ax = axis as usize;
    let axis_len = shape[ax] as usize;
    let outer: usize = shape[..ax].iter().map(|&d| d as usize).product();
    let inner: usize = shape[ax + 1..].iter().map(|&d| d as usize).product();
    let out_shape = if shape.len() == 1 {
        vec![1]
    } else {
        let mut s = Vec::with_capacity(shape.len() - 1);
        s.extend_from_slice(&shape[..ax]);
        s.extend_from_slice(&shape[ax + 1..]);
        s
    };
    let out_len = outer * inner;
    let mut out = Items::try_f64s_zeroed(out_len).ok_or_else(|| oom(op))?;
    if let Some(dst) = out.try_f64s_mut() {
        for o in 0..outer {
            let dst_slice = &mut dst[o * inner..(o + 1) * inner];
            for k in 0..axis_len {
                let src_start = (o * axis_len + k) * inner;
                let src_slice = &data[src_start..src_start + inner];
                for (d, &x) in dst_slice.iter_mut().zip(src_slice) {
                    *d += x;
                }
            }
        }
    }
    Ok((out_shape, out, axis_len))
}

pub(crate) fn array_sum_axis(
    a: &Value,
    axis: i64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    let (out_shape, out, _) = sum_axis_inner("array_sum_axis", a, axis, charge)?;
    make_array("array_sum_axis", &out_shape, out)
}

pub(crate) fn array_mean_axis(
    a: &Value,
    axis: i64,
    charge: StepCharge<'_>,
) -> Result<Value, String> {
    let (out_shape, mut out, axis_len) = sum_axis_inner("array_mean_axis", a, axis, charge)?;
    let denom = axis_len as f64;
    if let Some(dst) = out.try_f64s_mut() {
        for x in dst.iter_mut() {
            *x /= denom;
        }
    }
    make_array("array_mean_axis", &out_shape, out)
}

// Keep a short output row in registers across the whole inner product.
// The reduction order for each column is the same as in the tiled kernel.
fn narrow_product<const M: usize>(a: &[f64], b: &[f64], c: &mut [f64], k: usize) {
    for (row, out) in a.chunks_exact(k).zip(c.as_chunks_mut::<M>().0) {
        let mut sums = [0.0; M];
        for (&x, weights) in row.iter().zip(b.as_chunks::<M>().0) {
            for j in 0..M {
                sums[j] += x * weights[j];
            }
        }
        *out = sums;
    }
}

// Four rows share each load from B. Keep eight adjacent sums per row in
// registers, in increasing p order. For a long inner dimension, work on
// 128 rows of B at a time so the next group of columns reuses cache lines.
fn tiled_product(a: &[f64], b: &[f64], c: &mut [f64], k: usize, m: usize) {
    const DEPTH: usize = 128;
    for (rows, out) in a.chunks_exact(k * 4).zip(c.chunks_exact_mut(m * 4)) {
        let inputs: [&[f64]; 4] = std::array::from_fn(|i| &rows[i * k..(i + 1) * k]);
        for start in (0..k).step_by(DEPTH) {
            let end = k.min(start + DEPTH);
            for j in (0..m).step_by(8) {
                let mut sums = [[0.0; 8]; 4];
                if start != 0 {
                    for (sum, row) in sums.iter_mut().zip(out.chunks_exact(m)) {
                        sum.copy_from_slice(&row[j..j + 8]);
                    }
                }
                for (p, weights) in b[start * m..end * m].chunks_exact(m).enumerate() {
                    let w = &weights[j..j + 8];
                    for r in 0..4 {
                        let x = inputs[r][start + p];
                        for (sum, y) in sums[r].iter_mut().zip(w) {
                            *sum += x * y;
                        }
                    }
                }
                for (sum, row) in sums.iter().zip(out.chunks_exact_mut(m)) {
                    row[j..j + 8].copy_from_slice(sum);
                }
            }
        }
    }
}

pub(crate) fn array_matmul(a: &Value, b: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let (sa, ad) = parts(a);
    let (sb, bd) = parts(b);
    if sa.len() != 2 || (sb.len() != 1 && sb.len() != 2) {
        return Err(format!(
            "array_matmul: expected shapes [n, k] and [k, m] or [k], got {} and {}",
            fmt_shape(sa),
            fmt_shape(sb)
        ));
    }
    let n = sa[0] as usize;
    let k = sa[1] as usize;
    let k2 = sb[0] as usize;
    if k != k2 {
        return Err(format!(
            "array_matmul: inner dimensions do not match for shapes {} and {}",
            fmt_shape(sa),
            fmt_shape(sb)
        ));
    }
    let is_vec = sb.len() == 1;
    let m = if is_vec { 1 } else { sb[1] as usize };
    charge_matmul(charge, n, k, m)?;
    let out_len = n.checked_mul(m).ok_or_else(|| oom("array_matmul"))?;
    let mut out = Items::try_f64s_zeroed(out_len).ok_or_else(|| oom("array_matmul"))?;
    if out_len != 0
        && k != 0
        && let Some(cd) = out.try_f64s_mut()
    {
        if m == 1 {
            narrow_product::<1>(ad, bd, cd, k);
        } else if m == 2 {
            narrow_product::<2>(ad, bd, cd, k);
        } else if m == 3 {
            narrow_product::<3>(ad, bd, cd, k);
        } else if m == 4 {
            narrow_product::<4>(ad, bd, cd, k);
        } else if m == 8 {
            narrow_product::<8>(ad, bd, cd, k);
        } else if n.is_multiple_of(4) && m.is_multiple_of(8) {
            tiled_product(ad, bd, cd, k, m);
        } else {
            // Cache-tiled i-p-j order: visits `p = 0..k` in exact increasing order for
            // every cell `(i, j)`, so every result is bit-equal to the naive i-j-k loop
            // while streaming contiguously over `b[p, j..]` and `c[i, j..]`.
            const BI: usize = 32;
            const BP: usize = 64;
            const BJ: usize = 128;
            for i0 in (0..n).step_by(BI) {
                let i_end = (i0 + BI).min(n);
                for j0 in (0..m).step_by(BJ) {
                    let j_end = (j0 + BJ).min(m);
                    for p0 in (0..k).step_by(BP) {
                        let p_end = (p0 + BP).min(k);
                        for i in i0..i_end {
                            let a_row = &ad[i * k..];
                            let c_row = &mut cd[i * m + j0..i * m + j_end];
                            for p in p0..p_end {
                                let a_ip = a_row[p];
                                let b_row = &bd[p * m + j0..p * m + j_end];
                                for (c, &bv) in c_row.iter_mut().zip(b_row) {
                                    *c += a_ip * bv;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if is_vec {
        make_array("array_matmul", &[sa[0]], out)
    } else {
        make_array("array_matmul", &[sa[0], sb[1]], out)
    }
}

// --- Compare & print ---------------------------------------------------------------------

pub(crate) fn array_equal(a: &Value, b: &Value, charge: StepCharge<'_>) -> Result<bool, String> {
    let (sa, da) = parts(a);
    let (sb, db) = parts(b);
    if sa != sb {
        return Ok(false);
    }
    charge_elements(charge, da.len())?;
    Ok(da.iter().zip(db).all(|(&x, &y)| x == y))
}

pub(crate) fn array_close(
    a: &Value,
    b: &Value,
    tolerance: f64,
    charge: StepCharge<'_>,
) -> Result<bool, String> {
    if tolerance.is_nan() || tolerance < 0.0 {
        return Err(format!(
            "array_close: tolerance ({tolerance}) must be non-negative"
        ));
    }
    let (sa, da) = parts(a);
    let (sb, db) = parts(b);
    if sa != sb {
        return Ok(false);
    }
    charge_elements(charge, da.len())?;
    Ok(da.iter().zip(db).all(|(&x, &y)| (x - y).abs() <= tolerance))
}

pub(crate) fn text_of_array(a: &Value, charge: StepCharge<'_>) -> Result<Value, String> {
    let (shape, data) = parts(a);
    charge_elements(charge, data.len())?;
    let mut out = String::new();
    let _ = write!(out, "Array({}, [", fmt_shape(shape));
    for (i, &x) in data.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        if x.is_nan() {
            out.push_str("NaN");
        } else if x.is_infinite() {
            out.push_str(if x.is_sign_negative() { "-inf" } else { "inf" });
        } else {
            let formatted = crate::text::Formatted::new(format_args!("{x:?}"));
            let s = formatted.as_str();
            out.push_str(s.strip_suffix(".0").unwrap_or(s));
        }
    }
    out.push_str("])");
    Ok(Value::text(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok_steps(_: u64) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn unique_vs_shared_cow_and_bit_exact_kernels() {
        let shape = Value::List(Items::from_ints(&[2, 3]));
        let a = array_full(&shape, 2.0, &mut ok_steps).unwrap();
        let b = array_of_rows(
            &Value::List(Items::from(vec![
                Value::List(Items::from_f64s(&[1.0, 2.0, 3.0])),
                Value::List(Items::from_f64s(&[4.0, 5.0, 6.0])),
            ])),
            &mut ok_steps,
        )
        .unwrap();
        // Shared `a` must not mutate in place.
        let keep = a.clone();
        let sum = array_add(a, &b, &mut ok_steps).unwrap();
        assert_eq!(parts(&keep).1, &[2.0; 6]);
        assert_eq!(parts(&sum).1, &[3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);

        // Unique `sum` mutates in place (same backing allocation).
        let before = record_fields(&sum)[1].as_list().as_ptr();
        let scaled = array_scale(sum, 0.5, &mut ok_steps).unwrap();
        let after = record_fields(&scaled)[1].as_list().as_ptr();
        assert_eq!(before, after);
        assert_eq!(parts(&scaled).1, &[1.5, 2.0, 2.5, 3.0, 3.5, 4.0]);

        // Transpose and matmul match naive i-j-k bit-for-bit.
        let bt = array_transpose(&b, &mut ok_steps).unwrap();
        assert_eq!(parts(&bt).0, &[3, 2]);
        let prod = array_matmul(&b, &bt, &mut ok_steps).unwrap();
        assert_eq!(parts(&prod).0, &[2, 2]);
        assert_eq!(parts(&prod).1, &[14.0, 32.0, 32.0, 77.0]);
    }

    #[test]
    fn step_charging_stops_before_allocating() {
        let shape = Value::List(Items::from_ints(&[100_000]));
        let mut charged = 0u64;
        let err = array_zeros(&shape, &mut |n| {
            charged += n;
            Err("step limit exceeded".into())
        });
        assert_eq!(err.unwrap_err(), "step limit exceeded");
        assert_eq!(charged, 100_000 / 1024);
    }
}
