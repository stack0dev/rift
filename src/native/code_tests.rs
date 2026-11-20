//! Tests on the machine code of small functions (plan 099): which instructions take a
//! constant as an immediate, where a constant is built, how a comparison reaches its
//! branch, and how a loop is laid out. The programs of
//! `tests/review_constants_and_compares.rs` compare what the same code computes with
//! the other modes.

use super::typed::generate_graph;
use crate::store::Workspace;

/// The words of the code of function `name` of the module body `src`, from the
/// function's start to the end of its cold code.
fn code(src: &str, name: &str) -> Vec<u32> {
    let text = format!("module t\n\n{src}");
    let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
    let id = ws
        .lookup("t", name)
        .expect("the module defines the function");
    let f = ws.typed(id).expect("the function has a typed form");
    let g = generate_graph(&[f], &[], false).expect("the function has machine code");
    g.generated.words[g.starts[&(id, None)]..].to_vec()
}

/// `adds` or `subs` of 64 bits with an immediate, `cmp` and `cmn` included: whether it
/// subtracts, the number, and whether it only sets the flags.
fn sum_immediate(w: u32) -> Option<(bool, u64, bool)> {
    if w & 0x3F80_0000 != 0x3100_0000 || w >> 31 == 0 {
        return None;
    }
    let shifted = w >> 22 & 1 == 1;
    let n = (w >> 10 & 0xfff) as u64;
    let subtracts = w >> 30 & 1 == 1;
    Some((subtracts, if shifted { n << 12 } else { n }, w & 31 == 31))
}

/// The register and the number of a `movz`.
fn movz(w: u32) -> Option<(u32, u64)> {
    (w & 0xFF80_0000 == 0xD280_0000)
        .then(|| (w & 31, ((w >> 5 & 0xffff) as u64) << (16 * (w >> 21 & 3))))
}

/// Whether `w` is `adds` or `subs` of two registers, `cmp` of two registers included.
fn sum_registers(w: u32) -> bool {
    w & 0xBFE0_0000 == 0xAB00_0000
}

fn is_mul(w: u32) -> bool {
    w & 0xFFE0_FC00 == 0x9B00_7C00
}

fn is_udiv(w: u32) -> bool {
    w & 0xFFE0_FC00 == 0x9AC0_0800
}

/// The scratch register in which a stop builds a constant operand (`num::T0`).
const STOP_SCRATCH: u32 = 12;

/// Whether `words` build `n` in a register other than the stop's scratch register, with
/// a `movz` that no `movk` follows.
fn builds(words: &[u32], n: u64) -> bool {
    words.windows(2).any(|w| {
        let followed = w[1] & 0xFF80_0000 == 0xF280_0000;
        matches!(movz(w[0]), Some((r, v)) if r != STOP_SCRATCH && v == n && !followed)
    })
}

#[test]
fn a_sum_with_a_constant_that_fits_is_one_instruction_with_an_immediate() {
    // The constant, the instruction's number, and whether the instruction subtracts.
    for (text, n, subtracts) in [
        ("x + 1", 1, false),
        ("x + 4095", 4095, false),
        ("x + 4096", 4096, false),
        ("x + 16773120", 4095 << 12, false),
        ("4095 + x", 4095, false),
        ("x - 4095", 4095, true),
        ("x - 16773120", 4095 << 12, true),
        ("x + (-4095)", 4095, true),
        ("x - (-4096)", 4096, false),
    ] {
        let words = code(
            &format!("function f(x: I64) -> I64 {{\n  return {text}\n}}\n"),
            "f",
        );
        let found: Vec<_> = words.iter().filter_map(|&w| sum_immediate(w)).collect();
        // The sum, and in the stop the instruction that computes `x` back when the
        // result took its register.
        assert_eq!(found[0], (subtracts, n, false), "{text}: {found:?}");
        assert!(!words.iter().any(|&w| sum_registers(w)), "{text}");
        assert!(n == 1 || !builds(&words, n), "{text}");
    }
    // The first numbers that fit no immediate, either way round.
    for text in [
        "x + 4097",
        "x - 4097",
        "x + 16777216",
        "x + (-16781312)",
        "4095 - x",
    ] {
        let words = code(
            &format!("function f(x: I64) -> I64 {{\n  return {text}\n}}\n"),
            "f",
        );
        assert!(words.iter().any(|&w| sum_registers(w)), "{text}");
        assert!(!words.iter().any(|&w| sum_immediate(w).is_some()), "{text}");
    }
}

#[test]
fn a_comparison_with_a_constant_that_fits_is_cmp_or_cmn_with_an_immediate() {
    for (text, n, subtracts) in [
        ("x < 4095", 4095, true),
        ("x >= 4096", 4096, true),
        ("4095 < x", 4095, true),
        ("x == 0", 0, true),
        ("x < (-1)", 1, false),
        ("x != (-4096)", 4096, false),
    ] {
        for kind in ["I64", "I32"] {
            let words = code(
                &format!("function f(x: {kind}) -> Bool {{\n  return {text}\n}}\n"),
                "f",
            );
            let found: Vec<_> = words.iter().filter_map(|&w| sum_immediate(w)).collect();
            assert_eq!(found, [(subtracts, n, true)], "{kind} {text}");
            assert!(!words.iter().any(|&w| sum_registers(w)), "{kind} {text}");
            assert!(!builds(&words, n), "{kind} {text}");
        }
    }
    for text in ["x < 4097", "x < (-4097)", "x == 16777216"] {
        let words = code(
            &format!("function f(x: I64) -> Bool {{\n  return {text}\n}}\n"),
            "f",
        );
        assert!(words.iter().any(|&w| sum_registers(w)), "{text}");
        assert!(!words.iter().any(|&w| sum_immediate(w).is_some()), "{text}");
    }
}

#[test]
fn a_product_and_an_unsigned_quotient_by_a_power_of_two_are_shifts() {
    for kind in ["I64", "I32", "U8", "U32", "U64"] {
        let words = code(
            &format!("function f(x: {kind}) -> {kind} {{\n  return x * 8\n}}\n"),
            "f",
        );
        assert!(!words.iter().any(|&w| is_mul(w)), "{kind}");
        let words = code(
            &format!("function f(x: {kind}) -> {kind} {{\n  return x * 7\n}}\n"),
            "f",
        );
        assert!(words.iter().any(|&w| is_mul(w)), "{kind}");
    }
    for kind in ["U8", "U32", "U64"] {
        for op in ["/", "%"] {
            let words = code(
                &format!("function f(x: {kind}) -> {kind} {{\n  return x {op} 16\n}}\n"),
                "f",
            );
            assert!(!words.iter().any(|&w| is_udiv(w)), "{kind} {op}");
            // No check is left, so nothing stops.
            assert!(
                !words.iter().any(|&w| w & 0xFFFF_FC1F == 0xD63F_0000),
                "{kind} {op}"
            );
            let words = code(
                &format!("function f(x: {kind}) -> {kind} {{\n  return x {op} 12\n}}\n"),
                "f",
            );
            assert!(words.iter().any(|&w| is_udiv(w)), "{kind} {op}");
        }
    }
}
