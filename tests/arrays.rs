//! Integration tests for Plan 105: `Array` of `F64` with a shape, scalar `f64_*`
//! functions, bit-equality against plain Rift loops, copy-on-write safety, exact
//! step-limit agreement, opaque type enforcement, and 2,000 generated array programs.

use rift::host::LiveHost;
use rift::store::Workspace;
use rift::value::Value;
use rift::vm::{self, Limits, Native};

fn build(src: &str) -> Workspace {
    let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    let errors: Vec<_> = ws
        .diagnostics()
        .into_iter()
        .filter(|d| !rift::diag::is_lint(d.code) && d.at.file == "t.rift")
        .collect();
    assert!(errors.is_empty(), "unexpected diagnostics:\n{errors:#?}");
    ws
}

fn run_mode(
    ws: &Workspace,
    module: &str,
    native: Native,
    max_steps: Option<u64>,
) -> (Result<Value, vm::Trap>, u64, String) {
    let entry = ws
        .lookup(module, "main")
        .unwrap_or_else(|| panic!("missing {module}.main"));
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    let limits = Limits {
        max_steps,
        native,
        tasks: 1,
    };
    let (r, stats) = vm::run_with_stats(ws, entry, Vec::new(), &mut host, limits);
    let steps = stats.steps;
    drop(host);
    let text = String::from_utf8(out).unwrap();
    (r, steps, text)
}

fn values_bit_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::F64(x), Value::F64(y)) => {
            if x.is_nan() && y.is_nan() {
                true
            } else {
                x.to_bits() == y.to_bits()
            }
        }
        (Value::List(la), Value::List(lb)) => {
            la.len() == lb.len()
                && la
                    .iter()
                    .zip(lb.iter())
                    .all(|(x, y)| values_bit_equal(&x, &y))
        }
        (Value::Record(ra), Value::Record(rb)) => {
            ra.len() == rb.len()
                && ra
                    .iter()
                    .zip(rb.iter())
                    .all(|(x, y)| values_bit_equal(x, y))
        }
        (Value::Variant(ta, va), Value::Variant(tb, vb)) => {
            ta == tb
                && match (va, vb) {
                    (None, None) => true,
                    (Some(fa), Some(fb)) => {
                        fa.len() == fb.len()
                            && fa
                                .iter()
                                .zip(fb.iter())
                                .all(|(x, y)| values_bit_equal(x, y))
                    }
                    _ => false,
                }
        }
        _ => a == b,
    }
}

fn assert_all_modes_agree(src: &str, module: &str) -> Value {
    let ws = build(src);
    let (r_off, s_off, o_off) = run_mode(&ws, module, Native::Off, Some(3_000_000));
    let (r_tir, s_tir, o_tir) = run_mode(&ws, module, Native::Tir, Some(3_000_000));
    let (r_typ, s_typ, o_typ) = run_mode(&ws, module, Native::Typed, Some(3_000_000));
    let v_off = r_off.unwrap_or_else(|e| panic!("off failed: {e:?}"));
    let v_tir = r_tir.unwrap_or_else(|e| panic!("tir failed: {e:?}"));
    let v_typ = r_typ.unwrap_or_else(|e| panic!("typed failed: {e:?}"));
    assert!(
        values_bit_equal(&v_off, &v_tir),
        "off vs tir mismatch:\noff: {v_off:?}\ntir: {v_tir:?}"
    );
    assert!(
        values_bit_equal(&v_off, &v_typ),
        "off vs typed mismatch:\noff: {v_off:?}\ntyped: {v_typ:?}"
    );
    assert_eq!(o_off, o_tir, "stdout mismatch off vs tir");
    assert_eq!(o_off, o_typ, "stdout mismatch off vs typed");
    assert_eq!(s_off, s_tir, "steps mismatch off vs tir");
    assert_eq!(s_off, s_typ, "steps mismatch off vs typed");
    v_off
}

#[test]
fn array_type_is_opaque_outside_prelude() {
    let cases = [
        (
            "module t\nfunction f(a: Array) -> List<I64> {\n  return a.value.shape\n}\n",
            "TYP005",
        ),
        (
            "module t\nfunction f() -> Array {\n  return Array(ArrayParts { shape: [1], data: [1.0] })\n}\n",
            "TYP004",
        ),
        (
            "module t\nfunction f() -> ArrayParts {\n  return ArrayParts { shape: [1], data: [1.0] }\n}\n",
            "TYP004",
        ),
    ];
    for (src, code) in cases {
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
        let diags: Vec<_> = ws
            .diagnostics()
            .into_iter()
            .filter(|d| d.at.file == "t.rift")
            .collect();
        assert!(
            diags.iter().any(|d| d.code == code),
            "expected {code} for:\n{src}\ngot: {diags:#?}"
        );
    }
}

#[test]
fn every_kernel_is_bit_equal_to_a_rift_loop_on_edge_values_and_sizes() {
    let src = r#"module bit_exact

function check_bits(a: F64, b: F64) -> Bool {
  if a != a && b != b {
    return true
  }
  return a == b && (1.0 / a) == (1.0 / b)
}

function min_scalar(x: F64, y: F64) -> F64 {
  if x != x {
    return x
  }
  if y != y {
    return y
  }
  if x < y {
    return x
  }
  if y < x {
    return y
  }
  if (1.0 / x) < 0.0 {
    return x
  }
  return y
}

function max_scalar(x: F64, y: F64) -> F64 {
  if x != x {
    return x
  }
  if y != y {
    return y
  }
  if x > y {
    return x
  }
  if y > x {
    return y
  }
  if (1.0 / x) > 0.0 {
    return x
  }
  return y
}

function list_bits_equal(a: List<F64>, b: List<F64>) -> Bool {
  if list_length<F64>(a) != list_length<F64>(b) {
    return false
  }
  var i = 0
  while i < list_length<F64>(a) {
    if !check_bits(a[i], b[i]) {
      return false
    }
    i = i + 1
  }
  return true
}

function test_size(n: I64) -> Bool {
  var xs: List<F64> = []
  var ys: List<F64> = []
  var i = 0
  while i < n {
    const r = i % 7
    const x = if r == 0 {
      0.0
    } else if r == 1 {
      -0.0
    } else if r == 2 {
      f64_of_int(i) * 0.37 - 5.1
    } else if r == 3 {
      1.0 / 0.0
    } else if r == 4 {
      -1.0 / 0.0
    } else if r == 5 {
      0.0 / 0.0
    } else {
      2.5 + f64_of_int(i) * 0.125
    }
    const y = if i % 5 == 0 {
      -0.0
    } else if i % 5 == 1 {
      0.0
    } else if i % 5 == 2 {
      -1.75 + f64_of_int(i) * 0.25
    } else if i % 5 == 3 {
      0.0 / 0.0
    } else {
      3.25
    }
    xs = list_push<F64>(xs, x)
    ys = list_push<F64>(ys, y)
    i = i + 1
  }

  const a = array_of_list(xs)
  const b = array_of_list(ys)

  // Binary ops against Rift loops
  var e_add: List<F64> = []
  var e_sub: List<F64> = []
  var e_mul: List<F64> = []
  var e_div: List<F64> = []
  var e_min: List<F64> = []
  var e_max: List<F64> = []
  var e_addn: List<F64> = []
  var e_scale: List<F64> = []
  var e_divn: List<F64> = []
  var e_pow: List<F64> = []
  var e_neg: List<F64> = []
  var e_abs: List<F64> = []
  var e_sqrt: List<F64> = []
  var e_exp: List<F64> = []
  var e_log: List<F64> = []
  var e_sin: List<F64> = []
  var e_cos: List<F64> = []
  var e_tanh: List<F64> = []
  var e_floor: List<F64> = []
  var e_ceil: List<F64> = []
  var e_round: List<F64> = []
  var sum_acc = 0.0
  var prod_acc = 1.0
  var dot_acc = 0.0
  var norm_acc = 0.0

  i = 0
  while i < n {
    const x = xs[i]
    const y = ys[i]
    e_add = list_push<F64>(e_add, x + y)
    e_sub = list_push<F64>(e_sub, x - y)
    e_mul = list_push<F64>(e_mul, x * y)
    e_div = list_push<F64>(e_div, x / y)
    e_min = list_push<F64>(e_min, min_scalar(x, y))
    e_max = list_push<F64>(e_max, max_scalar(x, y))
    e_addn = list_push<F64>(e_addn, x + 1.25)
    e_scale = list_push<F64>(e_scale, x * -2.5)
    e_divn = list_push<F64>(e_divn, x / 3.0)
    e_pow = list_push<F64>(e_pow, f64_pow(x, 2.0))
    e_neg = list_push<F64>(e_neg, -x)
    e_abs = list_push<F64>(e_abs, f64_abs(x))
    e_sqrt = list_push<F64>(e_sqrt, f64_sqrt(x))
    e_exp = list_push<F64>(e_exp, f64_exp(x))
    e_log = list_push<F64>(e_log, f64_log(x))
    e_sin = list_push<F64>(e_sin, f64_sin(x))
    e_cos = list_push<F64>(e_cos, f64_cos(x))
    e_tanh = list_push<F64>(e_tanh, f64_tanh(x))
    e_floor = list_push<F64>(e_floor, f64_floor(x))
    e_ceil = list_push<F64>(e_ceil, f64_ceil(x))
    e_round = list_push<F64>(e_round, f64_round(x))
    sum_acc = sum_acc + x
    prod_acc = prod_acc * x
    dot_acc = dot_acc + x * y
    norm_acc = norm_acc + x * x
    i = i + 1
  }

  if !list_bits_equal(array_to_list(array_add(a, b)), e_add) { return false }
  if !list_bits_equal(array_to_list(array_sub(a, b)), e_sub) { return false }
  if !list_bits_equal(array_to_list(array_mul(a, b)), e_mul) { return false }
  if !list_bits_equal(array_to_list(array_div(a, b)), e_div) { return false }
  if !list_bits_equal(array_to_list(array_min_of(a, b)), e_min) { return false }
  if !list_bits_equal(array_to_list(array_max_of(a, b)), e_max) { return false }
  if !list_bits_equal(array_to_list(array_add_number(a, 1.25)), e_addn) { return false }
  if !list_bits_equal(array_to_list(array_scale(a, -2.5)), e_scale) { return false }
  if !list_bits_equal(array_to_list(array_div_number(a, 3.0)), e_divn) { return false }
  if !list_bits_equal(array_to_list(array_power(a, 2.0)), e_pow) { return false }
  if !list_bits_equal(array_to_list(array_neg(a)), e_neg) { return false }
  if !list_bits_equal(array_to_list(array_abs(a)), e_abs) { return false }
  if !list_bits_equal(array_to_list(array_sqrt(a)), e_sqrt) { return false }
  if !list_bits_equal(array_to_list(array_exp(a)), e_exp) { return false }
  if !list_bits_equal(array_to_list(array_log(a)), e_log) { return false }
  if !list_bits_equal(array_to_list(array_sin(a)), e_sin) { return false }
  if !list_bits_equal(array_to_list(array_cos(a)), e_cos) { return false }
  if !list_bits_equal(array_to_list(array_tanh(a)), e_tanh) { return false }
  if !list_bits_equal(array_to_list(array_floor(a)), e_floor) { return false }
  if !list_bits_equal(array_to_list(array_ceil(a)), e_ceil) { return false }
  if !list_bits_equal(array_to_list(array_round(a)), e_round) { return false }
  if !check_bits(array_sum(a), sum_acc) { return false }
  if !check_bits(array_product(a), prod_acc) { return false }
  if !check_bits(array_dot(a, b), dot_acc) { return false }
  if !check_bits(array_norm(a), f64_sqrt(norm_acc)) { return false }
  return true
}

function test_matmul(n: I64, k: I64, m: I64) -> Bool {
  var ad: List<F64> = []
  var bd: List<F64> = []
  var i = 0
  while i < n * k {
    ad = list_push<F64>(ad, f64_of_int((i * 17 + 3) % 29 - 14) * 0.13)
    i = i + 1
  }
  i = 0
  while i < k * m {
    bd = list_push<F64>(bd, f64_of_int((i * 13 + 7) % 31 - 15) * 0.17)
    i = i + 1
  }
  const a = array_reshape(array_of_list(ad), [n, k])
  const b = array_reshape(array_of_list(bd), [k, m])
  const c = array_matmul(a, b)
  const cd = array_to_list(c)
  var r = 0
  while r < n {
    var col = 0
    while col < m {
      var acc = 0.0
      var p = 0
      while p < k {
        acc = acc + ad[r * k + p] * bd[p * m + col]
        p = p + 1
      }
      if !check_bits(cd[r * m + col], acc) {
        return false
      }
      col = col + 1
    }
    r = r + 1
  }
  return true
}

function main() -> Bool {
  const sizes = [0, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 33]
  for n in sizes {
    if !test_size(n) {
      return false
    }
  }
  if !test_matmul(0, 5, 4) { return false }
  if !test_matmul(4, 0, 3) { return false }
  if !test_matmul(1, 1, 1) { return false }
  for width in [1, 2, 3, 4, 5, 8] {
    if !test_matmul(7, 67, width) { return false }
  }
  if !test_matmul(7, 11, 9) { return false }
  if !test_matmul(35, 67, 131) { return false }
  if !test_matmul(8, 129, 24) { return false }
  if !test_matmul(4, 128, 16) { return false }
  return true
}
"#;
    assert_eq!(assert_all_modes_agree(src, "bit_exact"), Value::Bool(true));
}

#[test]
fn shape_indexing_cow_axis_hof_and_formatting_agree_across_modes() {
    let src = r#"module full_api

function main() -> Bool
effects { io }
{
  // Constructors & shape
  const z = array_zeros([2, 3])
  if array_shape(z) != [2, 3] || array_rank(z) != 2 || array_size(z) != 6 { return false }
  const f = array_full([2, 3], 4.5)
  if array_at2(f, 1, 2) != 4.5 { return false }
  const id = array_identity(3)
  if array_at2(id, 0, 0) != 1.0 || array_at2(id, 0, 1) != 0.0 || array_at2(id, 2, 2) != 1.0 { return false }
  const rng = array_range(1.0, 5.0, 1.0)
  if array_to_list(rng) != [1.0, 2.0, 3.0, 4.0] { return false }
  const neg_rng = array_range(5.0, 1.0, -1.5)
  if array_to_list(neg_rng) != [5.0, 3.5, 2.0] { return false }
  const lin = array_linspace(0.0, 1.0, 5)
  if !array_close(lin, array_of_list([0.0, 0.25, 0.5, 0.75, 1.0]), 0.000000000001) { return false }
  const lin1 = array_linspace(3.0, 9.0, 1)
  if array_to_list(lin1) != [3.0] { return false }
  const lin0 = array_linspace(0.0, 1.0, 0)
  if array_size(lin0) != 0 { return false }

  // Rows, transpose, row, column, slice
  const m = array_of_rows([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]])
  if array_rows(m) != [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]] { return false }
  const mt = array_transpose(m)
  if array_shape(mt) != [3, 2] || array_at2(mt, 2, 1) != 6.0 { return false }
  if array_to_list(array_row(m, 1)) != [4.0, 5.0, 6.0] { return false }
  if array_to_list(array_column(m, 1)) != [2.0, 5.0] { return false }
  const sl = array_slice(m, 1, 1, 3)
  if array_shape(sl) != [2, 2] || array_to_list(sl) != [2.0, 3.0, 5.0, 6.0] { return false }

  // Indexing & COW safety on shared alias
  const orig = array_of_list([10.0, 20.0, 30.0])
  const kept = orig
  const p1 = array_put1(orig, 1, 99.0)
  if array_at1(kept, 1) != 20.0 || array_at1(p1, 1) != 99.0 { return false }
  const p2 = array_put2(m, 0, 2, 33.0)
  if array_at2(m, 0, 2) != 3.0 || array_at2(p2, 0, 2) != 33.0 { return false }
  const p3 = array_put(m, [1, 0], 44.0)
  if array_get(m, [1, 0]) != 4.0 || array_get(p3, [1, 0]) != 44.0 { return false }

  // Shared array_add / array_scale never mutates original
  const doubled = array_scale(kept, 2.0)
  if array_at1(kept, 0) != 10.0 || array_at1(doubled, 0) != 20.0 { return false }

  // Reductions on non-empty and empty
  const v = array_of_list([3.0, 1.0, 4.0, 1.0, 5.0])
  if array_min(v) != Some(1.0) || array_max(v) != Some(5.0) { return false }
  if array_argmin(v) != Some(1) || array_argmax(v) != Some(4) { return false }
  if array_mean(v) != Some(2.8) { return false }
  const empty = array_zeros([0, 3])
  if array_min(empty) != None || array_max(empty) != None || array_mean(empty) != None { return false }
  if array_argmin(empty) != None || array_argmax(empty) != None { return false }

  // Axis sums/means and matmul with rank-1 vector
  const s0 = array_sum_axis(m, 0)
  const s1 = array_sum_axis(m, 1)
  if array_to_list(s0) != [5.0, 7.0, 9.0] || array_to_list(s1) != [6.0, 15.0] { return false }
  const m1 = array_mean_axis(m, 1)
  if array_to_list(m1) != [2.0, 5.0] { return false }
  const s_rank1 = array_sum_axis(array_of_list([2.0, 3.0, 5.0]), 0)
  if array_shape(s_rank1) != [1] || array_at1(s_rank1, 0) != 10.0 { return false }
  const mv = array_matmul(m, array_of_list([1.0, 2.0, 3.0]))
  if array_shape(mv) != [2] || array_to_list(mv) != [14.0, 32.0] { return false }

  // Higher-order map/zip with effect polymorphism
  const mapped = array_map(array_of_list([1.0, 2.0]), fn(x: F64) -> F64 effects { io } {
    print(text_of_f64(x))
    return x * 10.0
  })
  if array_to_list(mapped) != [10.0, 20.0] { return false }
  const zipped = array_zip(array_of_list([1.0, 2.0]), array_of_list([3.0, 4.0]), fn(x: F64, y: F64) -> F64 {
    return x * 10.0 + y
  })
  if array_to_list(zipped) != [13.0, 24.0] { return false }

  // Equality & formatting
  if !array_equal(m, m) || array_equal(m, mt) { return false }
  if text_of_array(array_of_list([1.0, 2.0])) != "Array([2], [1, 2])" { return false }
  return true
}
"#;
    assert_eq!(assert_all_modes_agree(src, "full_api"), Value::Bool(true));
}

#[test]
fn array_errors_match_across_all_modes() {
    let cases = [
        ("empty_shape", "return array_size(array_zeros([]))"),
        ("neg_axis", "return array_size(array_zeros([2, -1]))"),
        (
            "bad_rows",
            "return array_size(array_of_rows([[1.0], [1.0, 2.0]]))",
        ),
        ("zero_step", "return array_size(array_range(0.0, 1.0, 0.0))"),
        (
            "neg_linspace",
            "return array_size(array_linspace(0.0, 1.0, -1))",
        ),
        ("neg_id", "return array_size(array_identity(-2))"),
        (
            "bad_reshape",
            "return array_size(array_reshape(array_zeros([2, 3]), [5]))",
        ),
        (
            "bad_transpose",
            "return array_size(array_transpose(array_zeros([3])))",
        ),
        (
            "bad_at1",
            "const x = array_at1(array_zeros([2]), 2)\n  return 0",
        ),
        (
            "bad_at2",
            "const x = array_at2(array_zeros([2, 3]), 1, 3)\n  return 0",
        ),
        (
            "bad_get",
            "const x = array_get(array_zeros([2, 3]), [1])\n  return 0",
        ),
        (
            "bad_put",
            "return array_size(array_put(array_zeros([2]), [2], 1.0))",
        ),
        (
            "bad_row",
            "return array_size(array_row(array_zeros([2, 3]), 2))",
        ),
        (
            "bad_col",
            "return array_size(array_column(array_zeros([2, 3]), -1))",
        ),
        (
            "bad_slice",
            "return array_size(array_slice(array_zeros([2, 3]), 1, 2, 1))",
        ),
        (
            "bad_add",
            "return array_size(array_add(array_zeros([2]), array_zeros([3])))",
        ),
        (
            "bad_dot",
            "const x = array_dot(array_zeros([2]), array_zeros([3]))\n  return 0",
        ),
        (
            "bad_matmul",
            "return array_size(array_matmul(array_zeros([2, 3]), array_zeros([4, 2])))",
        ),
        (
            "bad_close",
            "const b = array_close(array_zeros([2]), array_zeros([2]), -0.1)\n  return 0",
        ),
        (
            "bad_sum_axis",
            "return array_size(array_sum_axis(array_zeros([2, 3]), 2))",
        ),
    ];
    for (name, body) in cases {
        let src = format!("module err_case\n\nfunction main() -> I64 {{\n  {body}\n}}\n");
        let ws = build(&src);
        let (r_off, _, _) = run_mode(&ws, "err_case", Native::Off, Some(100_000));
        let (r_tir, _, _) = run_mode(&ws, "err_case", Native::Tir, Some(100_000));
        let (r_typ, _, _) = run_mode(&ws, "err_case", Native::Typed, Some(100_000));
        let e_off = r_off.expect_err(&format!("{name}: off should fail"));
        let e_tir = r_tir.expect_err(&format!("{name}: tir should fail"));
        let e_typ = r_typ.expect_err(&format!("{name}: typed should fail"));
        assert_eq!(e_off.message, e_tir.message, "{name}: off vs tir message");
        assert_eq!(e_off.message, e_typ.message, "{name}: off vs typed message");
        assert_eq!(e_off.frames, e_tir.frames, "{name}: off vs tir frames");
        assert_eq!(e_off.frames, e_typ.frames, "{name}: off vs typed frames");
    }
}

#[test]
fn step_limits_stop_at_the_exact_same_place_in_every_mode() {
    let programs = [
        r#"module step_a
function main() -> F64 {
  const a = array_full([4096], 1.5)
  const b = array_scale(a, 2.0)
  const c = array_add(b, a)
  return array_sum(c)
}
"#,
        r#"module step_b
function main() -> F64 {
  const a = array_reshape(array_linspace(0.0, 1.0, 32 * 32), [32, 32])
  const b = array_transpose(a)
  const c = array_matmul(a, b)
  return array_norm(c)
}
"#,
        r#"module step_c
function apply(f: fn(Array) -> Array, a: Array) -> Array {
  return f(a)
}
function main() -> F64 {
  const a = array_zeros([3072])
  const b = apply(array_neg, array_add_number(a, 2.0))
  return array_sum(b)
}
"#,
    ];
    for (idx, src) in programs.iter().enumerate() {
        let module = ["step_a", "step_b", "step_c"][idx];
        let ws = build(src);
        let (ok_off, total_off, _) = run_mode(&ws, module, Native::Off, None);
        let (ok_tir, total_tir, _) = run_mode(&ws, module, Native::Tir, None);
        let (ok_typ, total_typ, _) = run_mode(&ws, module, Native::Typed, None);
        assert!(ok_off.is_ok() && ok_tir.is_ok() && ok_typ.is_ok());
        assert_eq!(total_off, total_tir, "{module}: total steps off vs tir");
        assert_eq!(total_off, total_typ, "{module}: total steps off vs typed");
        assert!(
            total_off >= 15,
            "{module}: expected bulk kernels to charge >15 steps, got {total_off}"
        );
        for limit in 1..=total_off + 2 {
            let (r_off, s_off, _) = run_mode(&ws, module, Native::Off, Some(limit));
            let (r_tir, s_tir, _) = run_mode(&ws, module, Native::Tir, Some(limit));
            let (r_typ, s_typ, _) = run_mode(&ws, module, Native::Typed, Some(limit));
            assert_eq!(
                r_off.is_ok(),
                r_tir.is_ok(),
                "{module} limit={limit} off vs tir"
            );
            assert_eq!(
                r_off.is_ok(),
                r_typ.is_ok(),
                "{module} limit={limit} off vs typed"
            );
            assert_eq!(s_off, s_tir, "{module} limit={limit} steps off vs tir");
            assert_eq!(s_off, s_typ, "{module} limit={limit} steps off vs typed");
            if let (Err(eo), Err(et), Err(ey)) = (r_off, r_tir, r_typ) {
                assert_eq!(eo.message, et.message, "{module} limit={limit}");
                assert_eq!(eo.message, ey.message, "{module} limit={limit}");
                assert_eq!(eo.frames, et.frames, "{module} limit={limit}");
                assert_eq!(eo.frames, ey.frames, "{module} limit={limit}");
            }
        }
    }
}

#[test]
fn two_thousand_generated_array_programs_agree_in_every_mode() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 ^ (self.0 >> 32)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() as usize) % n
        }
    }

    // Fresh seed after plan 105 landing: 10500001..10502000.
    let mut rng = Rng(0x1050_0001_cafe_babe);
    for seed in 0..2000 {
        let rows = 1 + rng.below(5);
        let cols = 1 + rng.below(5);
        let total = rows * cols;
        let mut src = format!(
            "module gen_{seed}\n\nfunction main() -> F64 {{\n  var a = array_reshape(array_linspace(-2.0, 3.0, {total}), [{rows}, {cols}])\n  var b = array_full([{rows}, {cols}], 1.25)\n"
        );
        let ops = 3 + rng.below(5);
        for step in 0..ops {
            let shared = rng.below(3) == 0;
            if shared {
                src.push_str(&format!("  const keep_{step} = a\n"));
            }
            match rng.below(15) {
                0 => src.push_str("  a = array_add(a, b)\n"),
                1 => src.push_str("  a = array_sub(a, b)\n"),
                2 => src.push_str("  a = array_mul(a, b)\n"),
                3 => src.push_str("  a = array_div(a, array_add_number(array_abs(b), 1.0))\n"),
                4 => src.push_str("  a = array_min_of(a, b)\n"),
                5 => src.push_str("  a = array_max_of(a, b)\n"),
                6 => src.push_str("  a = array_scale(a, 0.5)\n"),
                7 => src.push_str("  a = array_add_number(a, 0.25)\n"),
                8 => src.push_str("  a = array_neg(a)\n"),
                9 => src.push_str("  a = array_abs(a)\n"),
                10 => src.push_str("  a = array_tanh(a)\n"),
                11 => src.push_str("  a = array_floor(a)\n"),
                12 => src.push_str("  a = array_sin(a)\n"),
                13 => {
                    let r = rng.below(rows);
                    let c = rng.below(cols);
                    src.push_str(&format!("  a = array_put2(a, {r}, {c}, 0.75)\n"));
                }
                _ => {
                    src.push_str("  b = array_transpose(array_transpose(b))\n");
                }
            }
            if shared {
                src.push_str(&format!(
                    "  b = array_add(b, array_scale(keep_{step}, 0.1))\n"
                ));
            }
        }
        src.push_str(
            "  const prod = array_matmul(a, array_transpose(b))\n  return array_sum(prod) + array_norm(a)\n}\n",
        );
        let module = format!("gen_{seed}");
        assert_all_modes_agree(&src, &module);
    }
}

#[test]
fn matmul_and_axpy_benchmarks_agree_in_every_mode() {
    for (name, path) in [
        ("matmul", "bench/lang/rift/matmul.rift"),
        ("axpy", "bench/lang/rift/axpy.rift"),
    ] {
        let full = format!("{}/{path}", env!("CARGO_MANIFEST_DIR"));
        let src = std::fs::read_to_string(&full).unwrap();
        let ws = build(&src);
        let (r_off, _, o_off) = run_mode(&ws, name, Native::Off, None);
        let (r_tir, _, o_tir) = run_mode(&ws, name, Native::Tir, None);
        let (r_typ, _, o_typ) = run_mode(&ws, name, Native::Typed, None);
        assert!(r_off.is_ok() && r_tir.is_ok() && r_typ.is_ok());
        assert_eq!(o_off, o_tir, "{name}: off vs tir output");
        assert_eq!(o_off, o_typ, "{name}: off vs typed output");
    }
}
