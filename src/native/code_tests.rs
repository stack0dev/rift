//! Tests on the machine code of small functions (plan 099): which instructions take a
//! constant as an immediate, where a constant is built, how a comparison reaches its
//! branch, and how a loop is laid out. The programs of
//! `tests/review_constants_and_compares.rs` compare what the same code computes with
//! the other modes.

use super::typed::{GraphCode, generate_graph};
use crate::store::Workspace;

/// The words of `g` from word `start`, with zero in place of each word of the second copy
/// of a function's blocks (plan 102, `Generated::seconds`): these tests read the first
/// copy, which is the code that runs unless a list changes its kind under a generic
/// function. The words keep their places. A jump back of out-of-line code is written as
/// a jump to itself, so that it is not taken for a loop.
fn first_copy(g: GraphCode, start: usize) -> Vec<u32> {
    let mut words = g.generated.words;
    let (seconds, colds) = (&g.generated.seconds, &g.generated.colds);
    super::typed::tests::without_seconds(&mut words, seconds, colds);
    words[start..].to_vec()
}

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
    let start = g.starts[&(id, None)];
    first_copy(g, start)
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

#[test]
fn signed_division_by_a_positive_power_of_two_needs_no_divide() {
    for kind in ["I32", "I64"] {
        for op in ["/", "%"] {
            let words = code(
                &format!("function f(x: {kind}) -> {kind} {{ return x {op} 16 }}\n"),
                "f",
            );
            assert!(
                !words.iter().any(|&w| w & 0xFFE0_FC00 == 0x9AC0_0C00),
                "{kind} {op}"
            );
        }
    }
}

/// The backward branches of `words`: where each is and where it goes.
fn back_edges(words: &[u32]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (at, &w) in words.iter().enumerate() {
        let offset = if w & 0xFC00_0000 == 0x1400_0000 {
            ((w << 6) as i32 >> 6) as i64
        } else if w & 0xFF00_0010 == 0x5400_0000 || w & 0x7E00_0000 == 0x3400_0000 {
            ((w << 8) as i32 >> 13) as i64
        } else {
            continue;
        };
        if offset < 0 {
            out.push((at, (at as i64 + offset) as usize));
        }
    }
    out
}

/// Where `words` have a `movz` of `part`, the low 16 bits of a constant, in a register
/// other than the stop's scratch register.
fn movz_at(words: &[u32], part: u64) -> Vec<usize> {
    (words.iter().enumerate())
        .filter(|&(_, &w)| matches!(movz(w), Some((r, v)) if r != STOP_SCRATCH && v == part))
        .map(|(at, _)| at)
        .collect()
}

/// The first loop of `words`: its first and its last word.
fn first_loop(words: &[u32]) -> (usize, usize) {
    let edges = back_edges(words);
    let &(_, start) = edges
        .iter()
        .min_by_key(|e| e.1)
        .expect("the code has a loop");
    let end = edges.iter().filter(|e| e.1 == start).map(|e| e.0).max();
    (start, end.expect("the loop has a back edge"))
}

#[test]
fn a_constant_used_in_a_loop_is_built_once_before_it() {
    // 1000003 is 0xF4243: the `movz` of 0x4243 is the start of its build.
    let words = code(
        "function f(n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = (t * 1000003 + i * 1000003) % 1000003
    i = i + 1
  }
  return t
}
",
        "f",
    );
    let built = movz_at(&words, 0x4243);
    let (start, _) = first_loop(&words);
    assert_eq!(built.len(), 1, "{built:?}");
    assert!(built[0] < start, "{built:?} and the loop at {start}");
}

#[test]
fn a_constant_of_an_inner_loop_is_built_before_the_outer_loop() {
    let words = code(
        "function f(n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    var j = 0
    while j < n {
      t = (t + j) % 1000003
      j = j + 1
    }
    i = i + 1
  }
  return t
}
",
        "f",
    );
    let built = movz_at(&words, 0x4243);
    let (start, _) = first_loop(&words);
    assert_eq!(built.len(), 1, "{built:?}");
    assert!(built[0] < start, "{built:?} and the loop at {start}");
}

#[test]
fn an_f64_constant_used_in_a_loop_is_moved_to_its_register_once_before_it() {
    let words = code(
        "function f(n: I64, x: F64) -> F64 {
  var t = x
  var i = 0
  while i < n {
    t = t * 0.01 + 0.01
    i = i + 1
  }
  return t
}
",
        "f",
    );
    // `fmov d, x`: the bits of the constant go to its register.
    let moved: Vec<usize> = (words.iter().enumerate())
        .filter(|&(_, &w)| w & 0xFFFF_FC00 == 0x9E67_0000)
        .map(|(at, _)| at)
        .collect();
    let (start, _) = first_loop(&words);
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert!(moved[0] < start, "{moved:?} and the loop at {start}");
}

#[test]
fn a_constant_stays_where_it_is_written_when_the_loop_leaves_no_register() {
    // The loop holds a call, and six integers live across it take the six callee-saved
    // registers: `n`, `a`, `b`, `c`, `t`, and `i`.
    let src = "function g(x: I64) -> I64 {
  return x
}

function f(n: I64, a: I64, b: I64, c: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = (t + g(i) * 1000003 + a + b + c) % 1000003
    i = i + 1
  }
  return t
}
";
    let text = format!("module t\n\n{src}");
    let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
    let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
    let g = ws.typed(ws.lookup("t", "g").unwrap()).unwrap();
    let code = generate_graph(&[f, g], &[], false).expect("the functions have machine code");
    let (from, to) = (
        code.starts[&(f.symbol, None)],
        code.starts[&(g.symbol, None)],
    );
    let words = &code.generated.words[from..to];
    let built = movz_at(words, 0x4243);
    let (start, end) = first_loop(words);
    assert!(!built.is_empty());
    assert!(
        built.iter().all(|&at| start < at && at < end),
        "{built:?} and the loop from {start} to {end}"
    );
    let asg = super::regs::assign(f);
    assert!(asg.builds.is_empty(), "{:?}", asg.builds);
}

/// Whether `w` is `cset`.
fn is_cset(w: u32) -> bool {
    w & 0xFFFF_0FE0 == 0x9A9F_07E0
}

/// Whether `w` is `b.cond`.
fn is_b_cond(w: u32) -> bool {
    w & 0xFF00_0010 == 0x5400_0000
}

/// Whether `w` sets the flags by comparing: `cmp` or `cmn` of 64 bits with a register
/// or an immediate, or `fcmp`.
fn compares(w: u32) -> bool {
    let to_zr = w & 31 == 31;
    let integer = (w & 0x7F20_0000 == 0x6B00_0000 || w & 0x3F80_0000 == 0x3100_0000) && to_zr;
    integer || w & 0xFFE0_FC1F == 0x1E60_2000
}

#[test]
fn a_comparison_that_only_its_branch_reads_sets_the_flags_for_a_conditional_branch() {
    for (kind, text) in [
        ("I64", "a < b"),
        ("I64", "a >= 4095"),
        ("U64", "a <= b"),
        ("U8", "a != b"),
        ("I32", "7 > a"),
        ("F64", "a < b"),
        ("F64", "a != b"),
        ("F64", "a >= b"),
    ] {
        let words = code(
            &format!(
                "function f(a: {kind}, b: {kind}) -> I64 {{\n  if {text} {{\n    return 1\n  }}\n  return 2\n}}\n"
            ),
            "f",
        );
        assert!(!words.iter().any(|&w| is_cset(w)), "{kind} {text}");
        // The conditional branch is the instruction after the comparison.
        let at = words.iter().position(|&w| compares(w));
        let at = at.unwrap_or_else(|| panic!("{kind} {text} compares"));
        assert!(
            is_b_cond(words[at + 1]),
            "{kind} {text}: {:08x}",
            words[at + 1]
        );
    }
}

#[test]
fn a_comparison_read_twice_keeps_its_bool_in_a_register() {
    for kind in ["I64", "F64"] {
        let words = code(
            &format!(
                "function f(a: {kind}, b: {kind}) -> Bool {{\n  const c = a < b\n  if c {{\n    return c\n  }}\n  return !c\n}}\n"
            ),
            "f",
        );
        assert_eq!(words.iter().filter(|&&w| is_cset(w)).count(), 1, "{kind}");
    }
}

#[test]
fn a_not_that_only_its_branch_reads_is_the_branch_the_other_way() {
    let words = code(
        "function f(a: Bool) -> I64 {\n  if !a {\n    return 1\n  }\n  return 2\n}\n",
        "f",
    );
    // No `eor x, x, #1`.
    assert!(!words.iter().any(|&w| w & 0xFFFF_FC00 == 0xD240_0000));
}

/// The words of `main` of `bench/lang/rift/<name>.rift`.
fn bench_main(name: &str) -> Vec<u32> {
    let path = format!("{}/bench/lang/rift/{name}.rift", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap();
    let (ws, _) = Workspace::build(vec![(format!("{name}.rift"), text)], 1);
    let main = ws.typed(ws.lookup(name, "main").unwrap()).unwrap();
    let g = generate_graph(&[main], &[], false).expect("`main` has machine code");
    let start = g.starts[&(main.symbol, None)];
    first_copy(g, start)
}

/// Whether `w` is `b`.
fn is_b(w: u32) -> bool {
    w & 0xFC00_0000 == 0x1400_0000
}

#[test]
fn a_while_loop_ends_each_pass_with_its_test_and_a_conditional_branch_to_the_body() {
    let words = code(
        "function f(n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = (t + i) % 1000003
    i = i + 1
  }
  return t
}
",
        "f",
    );
    let (start, end) = first_loop(&words);
    // The pass: the body, the step, the comparison, and the branch back, with no
    // unconditional branch.
    let pass = &words[start..=end];
    assert!(is_b_cond(words[end]), "{:08x}", words[end]);
    assert!(compares(words[end - 1]), "{:08x}", words[end - 1]);
    assert!(!pass.iter().any(|&w| is_b(w)), "{pass:08x?}");
    // The test before the first pass: a comparison and a branch past the loop.
    let before = &words[..start];
    assert_eq!(before.iter().filter(|&&w| compares(w)).count(), 1);
}

#[test]
fn a_for_loop_ends_each_pass_with_its_test_too() {
    let words = code(
        "function f(xs: List<I64>) -> I64 {
  var t = 0
  for x in xs {
    t = (t + x) % 1000003
  }
  return t
}
",
        "f",
    );
    let edges = back_edges(&words);
    // The conditional branch back of the loop is the first backward branch in the code;
    // the others return from out-of-line code.
    let &(at, _) = edges
        .iter()
        .min_by_key(|e| e.0)
        .expect("the code has a loop");
    assert!(is_b_cond(words[at]), "{:08x}", words[at]);
}

#[test]
fn the_pass_of_loop_rift_has_at_most_eleven_instructions() {
    let words = bench_main("loop");
    let (start, end) = first_loop(&words);
    assert!(is_b_cond(words[end]), "{:08x}", words[end]);
    let pass = &words[start..=end];
    assert!(pass.len() <= PASS_OF_LOOP, "{}: {pass:08x?}", pass.len());
}

/// The instructions of one pass of `bench/lang/rift/loop.rift`: a product, a checked
/// sum with its move, a remainder (two instructions), the counter, the step (two),
/// and the test (two).
const PASS_OF_LOOP: usize = 11;

/// Whether `w` is `mov` of one `x` register to another.
fn is_mov(w: u32) -> bool {
    w & 0xFFE0_FFE0 == 0xAA00_03E0
}

#[test]
fn a_value_passed_back_to_a_loop_takes_the_register_of_its_parameter() {
    // `t` is read after the loop, so its interval covers the body, but it is dead from
    // the remainder on: the new `t` takes its register, and the jump back moves nothing.
    let src = "function f(n: I64) -> I64 {
  var t = 0
  var i = 0
  while i < n {
    t = (t ^ i) % 1000003
    i = i + 1
  }
  return t
}
";
    let words = code(src, "f");
    let (start, end) = first_loop(&words);
    let pass = &words[start..=end];
    assert!(!pass.iter().any(|&w| is_mov(w)), "{pass:08x?}");
    let text = format!("module t\n\n{src}");
    let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
    let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
    let asg = super::regs::assign(f);
    let mut shared = 0;
    for b in &f.blocks {
        for t in b.end.each_target() {
            let params = &f.blocks[t.block.0 as usize].params;
            for (a, q) in t.args.iter().zip(params) {
                if t.block.0 as usize <= f.blocks.iter().position(|x| std::ptr::eq(x, b)).unwrap() {
                    assert_eq!(asg.locs[a.0 as usize], asg.locs[q.0 as usize], "{a} to {q}");
                    shared += 1;
                }
            }
        }
    }
    assert_eq!(shared, 2);
}

#[test]
fn a_value_passed_back_keeps_its_own_register_while_its_parameter_is_read_later() {
    // The old `t` is read after the new one is made, so the two cannot share.
    let src = "function f(n: I64) -> I64 {
  var t = 1
  var s = 0
  var i = 0
  while i < n {
    const next = (t ^ i) % 1000003
    s = (s ^ t) % 1000003
    t = next
    i = i + 1
  }
  return s ^ t
}
";
    let text = format!("module t\n\n{src}");
    let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
    let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
    let asg = super::regs::assign(f);
    // Every two values live at once have different registers: `next` and `t` are.
    let header = &f.blocks[1];
    let back = f.blocks.iter().rev().find_map(|b| match &b.end {
        crate::tir::End::Jump(t) if t.block.0 == 1 => Some(t),
        _ => None,
    });
    let back = back.expect("the loop jumps back");
    let (next, t) = (back.args[0], header.params[0]);
    assert_ne!(asg.locs[next.0 as usize], asg.locs[t.0 as usize]);
}

#[test]
fn a_test_of_eight_instructions_is_written_again_and_one_of_nine_is_jumped_to() {
    for (pluses, copied) in [(7, true), (8, false)] {
        let sum = vec!["a"; pluses].join(" + ");
        let src = format!(
            "function f(n: I64, a: I64) -> I64 {{
  var i = 0
  var t = 0
  while i + {sum} < n {{
    t = (t + i) % 1000003
    i = i + 1
  }}
  return t
}}
"
        );
        let text = format!("module t\n\n{src}");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        // The block that tests the condition: the one a later block jumps back to.
        let header = (f.blocks.iter().enumerate()).find_map(|(at, b)| match &b.end {
            crate::tir::End::Jump(t) if t.block.0 as usize <= at => Some(t.block.0 as usize),
            _ => None,
        });
        let header = &f.blocks[header.expect("the loop jumps back")];
        assert_eq!(header.insts.len(), pluses + 1, "{f}");
        let words = code(&src, "f");
        // The first backward branch of the code is the loop's.
        let edges = back_edges(&words);
        let &(at, _) = edges
            .iter()
            .min_by_key(|e| e.0)
            .expect("the code has a loop");
        assert_eq!(is_b_cond(words[at]), copied, "{pluses}: {:08x}", words[at]);
        assert_eq!(is_b(words[at]), !copied, "{pluses}: {:08x}", words[at]);
    }
}

/// Whether `w` is `str x, [sp, #n]`: a store of a word to the frame, as the tag word
/// and the payload word of an owned slot are stored.
fn stores_to_frame(w: u32) -> bool {
    w & 0xFFC0_03E0 == 0xF900_03E0
}

/// Whether `w` is `strb w, [x, x]`, which stores a `Bool` element of a list.
fn stores_byte(w: u32) -> bool {
    w & 0xFFE0_FC00 == 0x3820_6800
}

/// Whether `w` is `str x, [x, x, lsl #3]`, which stores an integer element of a list.
fn stores_word_scaled(w: u32) -> bool {
    w & 0xFFE0_FC00 == 0xF820_7800
}

/// The loops of `words`, each from its first word to the conditional branch back that
/// ends a pass, the shortest first. Out-of-line code comes back with `b`, not `b.cond`.
fn loops_by_length(words: &[u32]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = back_edges(words)
        .into_iter()
        .filter(|&(at, _)| is_b_cond(words[at]))
        .map(|(at, to)| (to, at))
        .collect();
    out.sort_by_key(|&(start, end)| end - start);
    out
}

#[test]
fn a_pass_of_a_list_set_loop_stores_the_element_and_nothing_to_the_frame() {
    // The list is in one slot from the loop's parameter through the result of
    // `ListSet` to the jump back (plan 101), so a pass writes neither slot.
    for (kind, value, element) in [
        ("Bool", "true", stores_byte as fn(u32) -> bool),
        ("I64", "m", stores_word_scaled),
    ] {
        let src = format!(
            "function f(xs0: List<{kind}>, n: I64) -> List<{kind}> {{
  var xs = xs0
  var m = 0
  while m < n {{
    xs = list_set<{kind}>(xs, m, {value})
    m = m + 1
  }}
  return xs
}}
"
        );
        let words = code(&src, "f");
        let &(start, end) = loops_by_length(&words)
            .first()
            .expect("the code has a loop");
        let pass = &words[start..=end];
        let stored = pass.iter().filter(|&&w| element(w)).count();
        assert_eq!(stored, 1, "{kind}: {pass:08x?}");
        assert!(
            !pass.iter().any(|&w| stores_to_frame(w)),
            "{kind}: {pass:08x?}"
        );
    }
}

#[test]
fn a_pass_of_a_list_push_loop_and_of_a_record_update_loop_store_nothing_to_the_frame() {
    let push = "function f(xs0: List<I64>, n: I64) -> List<I64> {
  var xs = xs0
  var m = 0
  while m < n {
    xs = list_push<I64>(xs, m)
    m = m + 1
  }
  return xs
}
";
    let update = "type P = record {
  n: I64
  m: I64
}

function f(p0: P, n: I64) -> P {
  var p = p0
  var i = 0
  while i < n {
    p = P { ..p, n: i }
    i = i + 1
  }
  return p
}
";
    for src in [push, update] {
        let words = code(src, "f");
        let &(start, end) = loops_by_length(&words)
            .first()
            .expect("the code has a loop");
        let pass = &words[start..=end];
        assert!(!pass.iter().any(|&w| stores_to_frame(w)), "{pass:08x?}");
    }
}

#[test]
fn a_pass_that_updates_a_record_in_a_list_moves_nothing_to_the_frame() {
    // A debug build adds the calls of its checks to the pass.
    if cfg!(debug_assertions) {
        return;
    }
    let src = "module t

type P = record {
  x: F64
  n: I64
  name: Text
}

function f(ps0: List<P>, n: I64) -> List<P> {
  var ps = ps0
  var i = 0
  while i < n {
    ps = list_set<P>(ps, i, P { ..ps[i], x: ps[i].x * 2.0, n: i })
    i = i + 1
  }
  return ps
}
";
    let (ws, _) = Workspace::build(vec![("t.rift".into(), src.into())], 1);
    let id = ws.lookup("t", "f").unwrap();
    let f = crate::tir::elements::lower(ws.typed(id).unwrap(), false).expect("an update");
    let g = generate_graph(&[&f], &[], false).unwrap();
    let start = g.starts[&(id, None)];
    let words = first_copy(g, start);
    let (start, end) = loops_by_length(&words)[0];
    let pass = &words[start..=end];
    assert!(!pass.iter().any(|&w| stores_to_frame(w)), "{pass:08x?}");
}

/// The instructions of one pass of the inner loop of `bench/lang/rift/sieve.rift` in a
/// release build, counted in the listing of `RIFT_DUMP_CODE=sieve.main`: the step of the
/// pass and the step of the test (two each), the load of the list's address from its
/// slot, the test of the index (three), the element (two), the sum, and the test (two).
/// Before plan 101 it had 28, nine of them moves of the list from slot to slot; before
/// plan 102, 19, with a test of the kind; and before plan 103, 16, with a test of the
/// count, which the way into the loop now makes once, and three loads and sums for the
/// length and the address of the elements, which the outer loop now keeps in registers,
/// and two instructions for the second step, which is counted with the first: the two
/// steps (two), the compare and the branch of the index, the store, the sum, and the
/// test (two).
const PASS_OF_SIEVE: usize = 8;

#[test]
fn the_inner_pass_of_sieve_rift_has_at_most_eight_instructions() {
    // A debug build adds the calls of its checks to the pass.
    if cfg!(debug_assertions) {
        return;
    }
    let words = bench_main("sieve");
    let loops = loops_by_length(&words);
    assert_eq!(loops.len(), 3, "{loops:?}");
    let (start, end) = loops[0];
    // The shortest loop is the one inside another.
    assert!(
        loops.iter().any(|&(s, e)| s < start && end < e),
        "{loops:?}"
    );
    let pass = &words[start..=end];
    assert_eq!(pass.iter().filter(|&&w| stores_byte(w)).count(), 1);
    assert!(!pass.iter().any(|&w| stores_to_frame(w)), "{pass:08x?}");
    assert!(pass.len() <= PASS_OF_SIEVE, "{}: {pass:08x?}", pass.len());
}

/// A function body of `lines` statements, each of which makes one owned value that
/// takes the place of the one before: a `list_push` and a `list_set` in turn.
fn many_owned_values(lines: usize) -> String {
    let mut body = String::from("function f() -> List<I64> {\n  var xs = [0]\n");
    for i in 0..lines {
        if i % 2 == 0 {
            body += &format!("  xs = list_push<I64>(xs, {i})\n");
        } else {
            body += &format!("  xs = list_set<I64>(xs, {}, {i})\n", i / 2);
        }
    }
    body + "  return xs\n}\n"
}

/// A function with between 2,049 and 4,096 owned values had a frame over the 32 KB of
/// `typed::Frame::new` while each owned value had a slot of its own, and ran in the typed
/// interpreter. Its values share slots since plan 101 (`regs::owned_slots`, up to
/// `MOST_GROUPED` values), so it fits a frame and has machine code.
/// `tests/review_owned_slots.rs` runs the same function in the three modes.
#[test]
fn a_function_with_three_thousand_owned_values_shares_slots_and_has_machine_code() {
    use crate::tir::Kind;
    let text = format!("module t\n\n{}", many_owned_values(3000));
    let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
    let id = ws.lookup("t", "f").expect("the module defines `f`");
    let f = ws.typed(id).expect("the function has a typed form");
    let borrowed = f.borrowed();
    let owned = (0..f.kinds.len() as u32)
        .map(crate::tir::Val)
        .filter(|&v| f.kind(v) == Kind::Value && !borrowed.contains(v))
        .count();
    assert!((2049..=4096).contains(&owned), "{owned} owned values");
    let asg = super::regs::assign(f);
    assert!(asg.owned <= 2, "{} owned slots", asg.owned);
    assert!(generate_graph(&[f], &[], false).is_some());
    // With more values than the groups take, each keeps a slot of its own, and the
    // function has no code.
    let text = format!("module t\n\n{}", many_owned_values(4100));
    let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
    let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
    assert!(super::regs::assign(f).owned > 4096);
    assert!(generate_graph(&[f], &[], false).is_none());
}

/// How many words of `pass` load into the scratch register of the list tests (`T1`),
/// from any base register, what `load` loads from the base `T0`: the kind byte, the
/// length, or the count of a list's header.
fn header_loads(pass: &[u32], load: impl Fn(&mut super::arm64::Asm)) -> usize {
    let mut a = super::arm64::Asm::new();
    load(&mut a);
    // Bits 5 to 9 name the base register.
    let base = 0x1F << 5;
    let wanted = a.finish().expect("one word")[0] & !base;
    pass.iter().filter(|&&w| w & !base == wanted).count()
}

/// The tests of a list in the pass `pass` of a loop: how many times it loads the kind
/// byte, the length, and a count (a list's, or that of a record's fields, which is at
/// the same offset) to compare it with 1, and how many times it starts to give up a
/// reference (`ldxr`). The load of an element's tag word through the address of the
/// elements that a loop keeps is the same word as the load of a count, so the compare
/// after it tells the two apart.
fn list_tests(pass: &[u32]) -> (usize, usize, usize, usize) {
    use super::num::{T0, T1};
    use crate::value::layout;
    let kind = header_loads(pass, |a| a.ldrb(T1, T0, layout::LIST_KIND as u32));
    let length = header_loads(pass, |a| a.ldr_x(T1, T0, (layout::LIST_LEN / 8) as u32));
    let compare = {
        let mut a = super::arm64::Asm::new();
        a.cmp_imm(T1, 1);
        a.finish().expect("one word")[0]
    };
    let count = pass
        .windows(2)
        .filter(|w| w[1] == compare)
        .map(|w| {
            header_loads(&w[..1], |a| {
                a.ldr_x(T1, T0, (layout::LIST_COUNT / 8) as u32)
            })
        })
        .sum();
    let gives_up = pass
        .iter()
        .filter(|&&w| w & 0xFFFF_FC00 == 0xC85F_7C00)
        .count();
    (kind, length, count, gives_up)
}

#[test]
fn two_reads_of_one_list_at_one_index_test_its_kind_and_the_index_once() {
    // The kind is tested on the way into the loop (plan 103), so the first read of a
    // pass tests the index only, against the length that the loop keeps in a register;
    // the second read relies on both (plan 102).
    let words = code(
        "function f(xs: List<I64>, n: I64) -> List<I64> {
  var ys = xs
  var t = 0
  var i = 0
  while i < n {
    t = t + ys[i] + ys[i]
    i = i + 1
  }
  return list_push<I64>(ys, t)
}
",
        "f",
    );
    let &(start, end) = loops_by_length(&words)
        .first()
        .expect("the code has a loop");
    let pass = &words[start..=end];
    assert_eq!(list_tests(pass), (0, 0, 0, 0), "{pass:08x?}");
    // Two loads of an element, scaled by 8.
    let loads = pass.iter().filter(|&&w| w & 0xFFE0_FC00 == 0xF860_7800);
    assert_eq!(loads.count(), 2, "{pass:08x?}");
}

#[test]
fn a_take_an_update_and_a_put_at_one_index_test_the_list_once_and_give_up_nothing() {
    // The kind and the count of the list are tested on the way into the loop (plan
    // 103), so the take tests the index only, against the length that the loop keeps
    // in a register. The update tests the count of the record,
    // which another list may hold too. The put relies on the three facts of the take,
    // and moves the record over the `Unit` the take left, so it reads no old element
    // and gives none up (plan 102).
    let words = code(
        "type P = record {
  n: I64
}

function f(xs: List<P>, n: I64) -> List<P> {
  var ys = xs
  var i = 0
  while i < n {
    ys = list_update<P>(ys, i, fn(q: P) -> P { return P { ..q, n: q.n + 1 } })
    i = i + 1
  }
  return ys
}
",
        "f",
    );
    let &(start, end) = loops_by_length(&words)
        .first()
        .expect("the code has a loop");
    let pass = &words[start..=end];
    assert_eq!(list_tests(pass), (0, 0, 1, 0), "{pass:08x?}");
}

/// How many words of `pass` store a general or a floating-point register through the
/// scratch register that holds the address of a record's fields (`T0`), with an offset.
fn field_stores(pass: &[u32]) -> usize {
    let base = (super::num::T0.0 as u32) << 5;
    let stores =
        |w: u32| w & 0xFFC0_03E0 == 0xF900_0000 | base || w & 0xFFC0_03E0 == 0xFD00_0000 | base;
    pass.iter().filter(|&&w| stores(w)).count()
}

#[test]
fn an_update_of_a_number_field_stores_the_number_and_not_its_tag() {
    // An integer and an `F64` field: one store each, the number. The tag word of each
    // holds the tag of its type already (plan 102).
    let words = code(
        "type P = record {
  n: I64
  x: F64
  none: Unit
}

function f(p0: P, n: I64) -> P {
  var p = p0
  var i = 0
  while i < n {
    p = P { ..p, n: p.n + 1, x: p.x + 0.5, none: () }
    i = i + 1
  }
  return p
}
",
        "f",
    );
    let &(start, end) = loops_by_length(&words)
        .first()
        .expect("the code has a loop");
    let pass = &words[start..=end];
    assert_eq!(field_stores(pass), 2, "{pass:08x?}");
    // A field of a nominal type over `F64` is moved out with `TakeField` where it is
    // read for the update, which leaves `Unit` there: the update stores its tag word too.
    // The three stores are that `Unit`, the tag, and the number.
    let words = code(
        "type Meters = nominal F64

type Q = record {
  far: Meters
  n: I64
}

function f(q0: Q, n: I64) -> Q {
  var q = q0
  var i = 0
  while i < n {
    q = Q { ..q, far: Meters(q.far.value + 1.0) }
    i = i + 1
  }
  return q
}
",
        "f",
    );
    let &(start, end) = loops_by_length(&words)
        .first()
        .expect("the code has a loop");
    let pass = &words[start..=end];
    assert_eq!(field_stores(pass), 3, "{pass:08x?}");
}

/// How many words of `words` test the calls left before a call (`cbz x21`), count a
/// call (`sub x21, x21, #1`), and count it back (`add x21, x21, #1`).
fn call_counts(words: &[u32]) -> (usize, usize, usize) {
    use super::typed::CALLS;
    let one = |emit: fn(&mut super::arm64::Asm)| {
        let mut a = super::arm64::Asm::new();
        emit(&mut a);
        a.finish().expect("one word")[0]
    };
    let down = one(|a| a.sub_imm(CALLS, CALLS, 1));
    let up = one(|a| a.add_imm(CALLS, CALLS, 1));
    let count = |word: u32| words.iter().filter(|&&w| w == word).count();
    // `cbz` of a 64-bit register: the register is in the low five bits.
    let tests = words
        .iter()
        .filter(|&&w| w & 0xFF00_001F == 0xB400_0000 | CALLS.0 as u32);
    (tests.count(), count(down), count(up))
}

#[test]
fn a_function_value_written_in_place_counts_its_call_only_when_its_body_reads_the_count() {
    let program = |body: &str| {
        format!(
            "type P = record {{
  n: I64
}}

function leaf(q: P) -> P {{
  return P {{ ..q, n: q.n + 1 }}
}}

function f(xs: List<P>, i: I64) -> List<P> {{
  return list_update<P>(xs, i, fn(q: P) -> P {{ return {body} }})
}}
"
        )
    };
    // The body calls nothing: its `Enter` tests the calls left and does not count the
    // call, and its `Leave` is no instruction (plan 102).
    let words = code(&program("P { ..q, n: q.n + 1 }"), "f");
    assert_eq!(call_counts(&words), (1, 0, 0));
    // The body calls a function, which tests the calls left: the body's call is counted,
    // and so is the call in it.
    let text = format!("module t\n\n{}", program("leaf(q)"));
    let (ws, _) = Workspace::build(vec![("t.rift".into(), text)], 1);
    let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
    let leaf = ws.typed(ws.lookup("t", "leaf").unwrap()).unwrap();
    let g = generate_graph(&[f, leaf], &[], false).expect("the graph has machine code");
    let (start, end) = (g.starts[&(f.symbol, None)], g.starts[&(leaf.symbol, None)]);
    assert!(start < end, "`f` is written before `leaf`");
    let words = first_copy(g, start);
    assert_eq!(call_counts(&words[..end - start]), (2, 2, 2));
}

#[test]
fn a_record_read_field_by_field_and_updated_has_its_address_loaded_once() {
    // Three reads of a number field and an update of one record in its slot: the first
    // read loads the address of the record's fields from the slot into the scratch
    // register, and the others find it there (plan 102, `Asm::holds`).
    let words = code(
        "type P = record {
  x: F64
  y: F64
  z: F64
}

function f(p0: P, n: I64) -> P {
  var p = p0
  var i = 0
  while i < n {
    p = P { ..p, x: p.x + p.y * p.z }
    i = i + 1
  }
  return p
}
",
        "f",
    );
    let &(start, end) = loops_by_length(&words)
        .first()
        .expect("the code has a loop");
    let pass = &words[start..=end];
    // `ldr x12, [sp, #offset]`, for any offset.
    let scratch = super::num::T0.0 as u32;
    let loads = |w: u32| w & 0xFFC0_03FF == 0xF940_03E0 | scratch;
    // A debug build calls a check between the reads, which ends what is known.
    let most = if cfg!(debug_assertions) { 4 } else { 1 };
    let found = pass.iter().filter(|&&w| loads(w)).count();
    assert!((1..=most).contains(&found), "{found}: {pass:08x?}");
}

/// A function that runs the statement `body` on the list `xs` in a loop that counts `m`
/// from 0 to `n`.
fn list_loop(kind: &str, body: &str) -> String {
    format!(
        "function f(xs0: List<{kind}>, n: I64, k: I64) -> List<{kind}> {{
  var xs = xs0
  var t = k
  var m = 0
  while m < n {{
{body}
    m = m + 1
  }}
  if t > 0 {{
    return []
  }}
  return xs
}}
"
    )
}

#[test]
fn a_loop_of_sets_or_pushes_tests_the_kind_and_the_count_of_its_list_once_on_the_way_in() {
    // The first instruction of the body needs the kind and one reference, so the code
    // tests both between the test at the top of the loop and the body (plan 103), and a
    // pass tests neither.
    for (kind, body) in [
        ("Bool", "    xs = list_set<Bool>(xs, m, true)"),
        ("I64", "    xs = list_set<I64>(xs, m, m)"),
        ("F64", "    xs = list_set<F64>(xs, m, 0.5)"),
        ("I64", "    xs = list_push<I64>(xs, m)"),
        ("Text", "    xs = list_set<Text>(xs, m, \"z\")"),
    ] {
        let words = code(&list_loop(kind, body), "f");
        let &(start, end) = loops_by_length(&words)
            .first()
            .expect("the code has a loop");
        let (kinds, _, counts, _) = list_tests(&words[start..=end]);
        assert_eq!(
            (kinds, counts),
            (0, 0),
            "{body}: {:08x?}",
            &words[start..=end]
        );
        // Before the pass: one test of each, after the branch of the loop's test at the
        // top. The branch is the first conditional branch of the function.
        let top = (words.iter())
            .position(|&w| is_b_cond(w))
            .expect("the test at the top");
        assert!(top < start, "{body}");
        let (kinds, _, counts, _) = list_tests(&words[top..start]);
        assert_eq!(
            (kinds, counts),
            (1, 1),
            "{body}: {:08x?}",
            &words[top..start]
        );
        let (kinds, _, counts, _) = list_tests(&words[..top]);
        assert_eq!((kinds, counts), (0, 0), "{body}");
    }
}

#[test]
fn a_loop_whose_set_a_pass_may_not_reach_tests_its_list_in_the_pass() {
    // Under an `if`, and after a `break`: the way into the loop tests nothing, and the
    // set tests the kind and the count where it is.
    for body in [
        "    if m > k {\n      xs = list_set<I64>(xs, m, 7)\n    }",
        "    if m == k {\n      break\n    }\n    xs = list_set<I64>(xs, m, 7)",
    ] {
        let words = code(&list_loop("I64", body), "f");
        let edges = back_edges(&words);
        // The function has one loop: from the first target of a branch back to the last
        // such branch.
        let start = edges
            .iter()
            .map(|e| e.1)
            .min()
            .expect("the code has a loop");
        let end = edges.iter().map(|e| e.0).max().expect("a jump back");
        let (kinds, _, counts, _) = list_tests(&words[..start]);
        assert_eq!((kinds, counts), (0, 0), "{body}");
        let (kinds, _, counts, _) = list_tests(&words[start..=end]);
        assert_eq!(
            (kinds, counts),
            (1, 1),
            "{body}: {:08x?}",
            &words[start..=end]
        );
    }
}

/// Whether `w` is `ldr x, [sp, #n]`: a load of a word of the frame, as the address of a
/// list is loaded from its slot.
fn loads_from_frame(w: u32) -> bool {
    w & 0xFFC0_03E0 == 0xF940_03E0
}

#[test]
fn a_pass_of_a_loop_of_sets_or_reads_loads_neither_the_list_nor_its_length() {
    // The loop keeps the address of the elements and the length in registers (plan
    // 103), which the way in loads: a pass compares the index with a register and
    // reads or writes the element through a register, and loads nothing of the list.
    for (kind, body) in [
        ("Bool", "    xs = list_set<Bool>(xs, m, true)"),
        ("I64", "    xs = list_set<I64>(xs, m, m)"),
        ("F64", "    xs = list_set<F64>(xs, m, 0.5)"),
        (
            "I64",
            "    xs = list_set<I64>(xs, m, 7)\n    xs = list_set<I64>(xs, m, xs[m])",
        ),
        // Reads only: the function gives back the list, so it owns it.
        ("I64", "    t = t + xs[m]"),
        ("Bool", "    if xs[m] {\n      t = t + 1\n    }"),
    ] {
        let words = code(&list_loop(kind, body), "f");
        let &(start, end) = loops_by_length(&words)
            .first()
            .expect("the code has a loop");
        let pass = &words[start..=end];
        // A debug build stores what its checks read.
        if !cfg!(debug_assertions) {
            assert_eq!(list_tests(pass), (0, 0, 0, 0), "{body}: {pass:08x?}");
            assert!(
                !pass.iter().any(|&w| loads_from_frame(w)),
                "{body}: {pass:08x?}"
            );
            // No sum of the header's address and the offset of the elements.
            let adds_data = |w: u32| sum_immediate(w) == Some((false, 32, false));
            assert!(!pass.iter().any(|&w| adds_data(w)), "{body}: {pass:08x?}");
        }
    }
}

#[test]
fn a_pass_of_a_loop_of_pushes_reads_only_the_capacity_and_writes_the_length() {
    // The loop keeps the address of the elements and the length in registers. A push
    // reads the capacity before the elements (`ldur`), adds one to the register, and
    // writes the length to the header, which no pass reads back.
    if cfg!(debug_assertions) {
        return;
    }
    let words = code(&list_loop("I64", "    xs = list_push<I64>(xs, m)"), "f");
    let &(start, end) = loops_by_length(&words)
        .first()
        .expect("the code has a loop");
    let pass = &words[start..=end];
    assert!(!pass.iter().any(|&w| loads_from_frame(w)), "{pass:08x?}");
    let is_ldur = |w: u32| w & 0xFFE0_0C00 == 0xF840_0000;
    let is_stur = |w: u32| w & 0xFFE0_0C00 == 0xF800_0000;
    assert_eq!(
        pass.iter().filter(|&&w| is_ldur(w)).count(),
        1,
        "{pass:08x?}"
    );
    assert_eq!(
        pass.iter().filter(|&&w| is_stur(w)).count(),
        1,
        "{pass:08x?}"
    );
}

/// `subs x20, x20, #n`: the steps of a group, counted together. Its number.
fn counts_steps(w: u32) -> Option<u64> {
    match sum_immediate(w) {
        Some((true, n, false)) if w & 0x3FF == 20 << 5 | 20 => Some(n),
        _ => None,
    }
}

/// Whether `w` is `cbz x20`, the test of a step that is counted alone.
fn tests_steps(w: u32) -> bool {
    w & 0xFF00_001F == 0xB400_0014
}

#[test]
fn the_steps_of_a_pass_are_counted_with_one_subtraction_when_only_a_stop_can_come_between() {
    if cfg!(debug_assertions) {
        return;
    }
    // The step of the set and the step of the jump back, with the set and a sum
    // between them: one subtraction of 2. Two sets and the jump back: one of 3.
    for (body, steps) in [
        ("    xs = list_set<I64>(xs, m, 7)", 2),
        (
            "    xs = list_set<I64>(xs, m, 7)\n    xs = list_set<I64>(xs, m, k)",
            3,
        ),
    ] {
        let words = code(&list_loop("I64", body), "f");
        let &(start, end) = loops_by_length(&words)
            .first()
            .expect("the code has a loop");
        let pass = &words[start..=end];
        let counted: Vec<u64> = pass.iter().filter_map(|&w| counts_steps(w)).collect();
        assert_eq!(counted, [steps], "{body}: {pass:08x?}");
        assert!(!pass.iter().any(|&w| tests_steps(w)), "{body}: {pass:08x?}");
        // The out-of-line code counts each step alone.
        let alone = words[end..].iter().filter(|&&w| tests_steps(w)).count();
        assert!(alone >= steps as usize, "{body}: {alone}");
    }
    // A push between the two steps can call the runtime, which reads no count, and
    // come back: its out-of-line code gives the steps back and counts them again.
    let push = list_loop("I64", "    xs = list_push<I64>(xs, m)");
    // The condition of this loop has a step of its own, for the call: it is counted at
    // the end of the pass before, with the others.
    let length = "function f(xs: List<I64>) -> I64 {
  var i = 0
  var t = 0
  while i < list_length<I64>(xs) {
    t = t ^ i
    i = i + 1
  }
  return t
}
";
    for src in [&*push, length] {
        let words = code(src, "f");
        let &(start, end) = loops_by_length(&words)
            .first()
            .expect("the code has a loop");
        let pass = &words[start..=end];
        let counted: Vec<u64> = pass.iter().filter_map(|&w| counts_steps(w)).collect();
        assert_eq!(counted, [2], "{pass:08x?}");
        assert!(!pass.iter().any(|&w| tests_steps(w)), "{pass:08x?}");
    }
}

#[test]
fn a_pass_of_a_loop_that_reads_a_borrowed_list_or_bytes_tests_only_the_index() {
    // A list or bytes the function borrows cannot change while the function runs, so
    // the way in tests its kind and loads the address of the elements and the length,
    // and a pass loads the element alone.
    if cfg!(debug_assertions) {
        return;
    }
    for (kind, body) in [
        ("List<I64>", "t = t + xs[i]"),
        ("List<Bool>", "if xs[i] {\n      t = t + 1\n    }"),
        ("Bytes", "t = t + int_of_u8(xs[i])"),
        ("Bytes", "t = t + int_of_u8(xs[i]) + bytes_length(xs)"),
    ] {
        let src = format!(
            "function f(xs: {kind}, n: I64) -> I64 {{
  var t = 0
  var i = 0
  while i < n {{
    {body}
    i = i + 1
  }}
  return t
}}
"
        );
        let words = code(&src, "f");
        let &(start, end) = loops_by_length(&words)
            .first()
            .expect("the code has a loop");
        let pass = &words[start..=end];
        assert_eq!(list_tests(pass), (0, 0, 0, 0), "{body}: {pass:08x?}");
        // `ldr`, `ldrb`, `ldur`, `ldp`, and every other load has bit 27 set, bit 25
        // clear, and is no store.
        let loads = |w: u32| w & 0x3A00_0000 == 0x3800_0000 && w & 0x00C0_0000 != 0;
        let found = pass.iter().filter(|&&w| loads(w)).count();
        assert_eq!(found, 1, "{body}: {pass:08x?}");
    }
}

#[test]
fn a_pass_of_a_loop_of_bytes_push_tests_the_bytes_once_on_the_way_in() {
    if cfg!(debug_assertions) {
        return;
    }
    let words = code(
        "function f(n: I64) -> Bytes {
  var b = bytes_empty()
  var i = 0
  while i < n {
    b = bytes_push(b, u8_wrap(i))
    i = i + 1
  }
  return b
}
",
        "f",
    );
    let &(start, end) = loops_by_length(&words)
        .first()
        .expect("the code has a loop");
    let pass = &words[start..=end];
    let (kinds, _, counts, _) = list_tests(pass);
    assert_eq!((kinds, counts), (0, 0), "{pass:08x?}");
    assert!(!pass.iter().any(|&w| loads_from_frame(w)), "{pass:08x?}");
}

/// The code of a function that copies and drops a record, and calls itself or spawns that.
fn copies_a_record(spawns: bool) -> Vec<u32> {
    let next = match spawns {
        true => "wait<I64>(spawn copies(r, n - 1))",
        false => "copies(r, n - 1)",
    };
    let src = format!(
        "type R = record {{
  n: I64
  name: Text
}}

function copies(r: R, n: I64) -> I64 {{
  if n < 1 {{
    return 0
  }}
  const k = [r, r]
  return {next} + k[0].n
}}
"
    );
    code(&src, "copies")
}

/// `lsr x12, x12, #40`: the test of a count for a loan (`typed::lent`).
const TESTS_A_LOAN: u32 = 0xd368_fd8c;

#[test]
fn only_code_of_a_program_with_a_spawn_tests_counts_for_loans() {
    let (with, without) = (copies_a_record(true), copies_a_record(false));
    let adds = |code: &[u32]| {
        code.iter()
            .filter(|&&w| w & 0xFFE0_FC00 == 0xF820_0000)
            .count()
    };
    assert!(adds(&with) > 0 && adds(&without) > 0, "both add references");
    assert!(with.contains(&TESTS_A_LOAN));
    assert!(!without.contains(&TESTS_A_LOAN));
}

/// The offset of each `add rd, sp, #offset` in `words`, by register.
fn frame_addresses(words: &[u32]) -> Vec<(u32, u32)> {
    (words.iter())
        .filter(|&&w| w & 0xffc0_03e0 == 0x9100_03e0)
        .map(|w| (w & 31, w >> 10 & 0xfff))
        .collect()
}

#[test]
fn a_node_of_two_calls_is_built_from_their_slots_and_goes_to_the_callers_slot() {
    // A debug build checks slots between the instructions.
    if cfg!(debug_assertions) {
        return;
    }
    let words = code(
        "type Tree = union {\n  Leaf\n  Node(Tree, Tree)\n}\n\n\
         function make(depth: I64) -> Tree {\n  if depth == 0 {\n    return Tree.Leaf\n  }\n  \
         return Tree.Node(make(depth - 1), make(depth - 1))\n}\n",
        "make",
    );
    // Three slots are written before the first call: the two parts and the value returned.
    // There is no argument area and no cycle slot.
    let first_call = words.iter().position(|w| w >> 26 == 0b100101).unwrap();
    let empties = |w: &&u32| **w & 0xffc0_03ff == 0xf900_03ff;
    let prologue = words.iter().skip_while(|w| !empties(w));
    let units = prologue.take_while(empties).count();
    assert_eq!(units, 3, "{words:x?}");
    // The parts are passed where the calls left them (`x2`), and nothing else of the frame
    // is passed to the runtime but on the way out of a stop.
    let node = (words.iter())
        .position(|&w| w == 0xd63f_0000 | 16 << 5)
        .expect("a call of the runtime, through `x16`");
    assert_eq!(
        frame_addresses(&words[first_call..node]),
        [(8, 16), (2, 0)],
        "{words:x?}"
    );
}

/// The place of the first `ret` in `words`, and that of the first instruction that makes
/// a frame, `stp x29, x30, [sp, #-16]!`.
fn first_return_and_frame(words: &[u32]) -> (usize, usize) {
    let at = |wanted: u32| words.iter().position(|&w| w == wanted);
    let missing = "every function here returns and makes a frame";
    (
        at(0xD65F_03C0).expect(missing),
        at(0xA9BF_7BFD).expect(missing),
    )
}

#[test]
fn a_call_that_ends_at_the_first_test_makes_no_frame() {
    for (params, test, leaf, ty) in [
        ("n: I64, a: I64", "n < 2", "n", "I64"),
        ("n: I64, a: I64", "a >= n", "a", "I64"),
        ("n: I64, a: F64", "n == 0", "a", "F64"),
        ("n: I64, a: F64", "a < 0.5 * 0.0 + a", "a", "F64"),
        ("n: I64, a: Bool", "a", "a", "Bool"),
        ("n: I64, a: Bool", "!a", "true", "Bool"),
        ("n: I64, a: F64", "n == 9", "1.5", "F64"),
        ("n: I64, a: Text", "n == 0", "a", "Text"),
        ("n: I64, a: I64", "n == 0", "None", "Option<I64>"),
    ] {
        let src = format!(
            "function f({params}) -> {ty} {{\n  if {test} {{ return {leaf} }}\n  return f(n - 1, a)\n}}"
        );
        let (ret, frame) = first_return_and_frame(&code(&src, "f"));
        // A test that computes something first is not one of these.
        assert_eq!(ret < frame, !test.contains('*'), "{src}");
    }
    // The side that returns can be the second one.
    let second = "function f(n: I64) -> I64 {\n  if n > 0 { return f(n - 1) }\n  return n\n}";
    let (ret, frame) = first_return_and_frame(&code(second, "f"));
    assert!(ret < frame);
    // A sum can stop, and an owned value that is not returned is given up: both need the
    // frame.
    for src in [
        "function f(n: I64) -> I64 {\n  if n == 0 { return n + 1 }\n  return f(n - 1)\n}",
        "function f(n: I64, a: Text, b: Text) -> Text {\n  if n == 0 { return a }\n  return f(n - 1, b, a)\n}",
    ] {
        let (ret, frame) = first_return_and_frame(&code(src, "f"));
        assert!(frame < ret, "{src}");
    }
}

#[test]
fn each_return_restores_the_frame_itself() {
    let src = "function f(n: I64) -> I64 {\n  const m = n * 3\n  if m < 5 { return m }\n  if m < 9 { return f(m) }\n  return f(m - 1) + 1\n}";
    let returns = code(src, "f").iter().filter(|&&w| w == 0xD65F_03C0).count();
    // Those of the three returns, and the one that a stop reaches.
    assert_eq!(returns, 4);
}

/// Whether `w` is `bl` or `blr`.
#[cfg(not(debug_assertions))]
fn is_call(w: u32) -> bool {
    w & 0xFC00_0000 == 0x9400_0000 || w & 0xFFFF_FC1F == 0xD63F_0000
}

/// The checks of a debug build call the runtime and read the slots.
#[cfg(not(debug_assertions))]
#[test]
fn a_loop_that_compares_texts_with_short_constants_calls_and_stores_nothing() {
    // Each constant is an immediate of its comparison: no address, slot, or call.
    let src = "function f(t: Text, n: I64) -> I64 {
  var hits = 0
  var i = 0
  while i < n {
    if t == \"\" { hits = hits + 1 }
    if t == \"a\" { hits = hits + 2 }
    if \"function\" != t { hits = hits + 3 }
    const named = t == \"let\"
    if named { hits = hits + 4 }
    hits = hits + (match t {
      \"while\" => 5
      \"if\" => 6
      _ => 7
    })
    i = i + 1
  }
  return hits
}
";
    let words = code(src, "f");
    let &(start, end) = loops_by_length(&words).last().expect("the code has a loop");
    let pass = &words[start..=end];
    assert!(!pass.iter().any(|&w| is_call(w)), "{pass:08x?}");
    assert!(!pass.iter().any(|&w| stores_to_frame(w)), "{pass:08x?}");
}

/// The checks of a debug build call the runtime and read the slots.
#[cfg(not(debug_assertions))]
#[test]
fn a_comparison_of_two_texts_calls_only_the_shared_code_that_keeps_the_registers() {
    // One `bl` for each comparison, which a comparison of two lengths does not reach, and
    // no address of a runtime function: the numbers stay in caller-saved registers.
    let src = "function f(t: Text, u: Text, n: I64) -> I64 {
  var hits = 0
  var i = 0
  while i < n {
    if t == u { hits = hits + 1 }
    if t != \"more than eight\" { hits = hits + 2 }
    i = i + 1
  }
  return hits
}
";
    let words = code(src, "f");
    let &(start, end) = loops_by_length(&words).last().expect("the code has a loop");
    let pass = &words[start..=end];
    let calls = |ws: &[u32]| ws.iter().filter(|&&w| is_call(w)).count();
    assert_eq!(calls(pass), 2, "{pass:08x?}");
    assert!(
        !pass.iter().any(|&w| w & 0xFFFF_FC1F == 0xD63F_0000),
        "{pass:08x?}"
    );
    assert!(!pass.iter().any(|&w| stores_to_frame(w)), "{pass:08x?}");
}
