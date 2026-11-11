//! Owned values in the typed form (plan 042): functions that hold text, lists, and maps
//! run in the typed interpreter. Each program runs in the bytecode interpreter only
//! (`off`) and with the typed form (`tir`). The two runs must print the same output, end
//! the same way with the same error message and frames, and count the same steps. The
//! programs are in `common::owned`; `tests/review_owned_code.rs` runs them in `tir` and
//! `typed` mode.

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::modes::*;
use common::owned;
use rift::vm::Native;

const M: Modes = Modes {
    base: Native::Off,
    new: Native::Tir,
};

#[test]
fn text_literals_concatenation_compares_and_built_ins_agree() {
    owned::text_literals_concatenation_compares_and_built_ins_agree(M);
}

#[test]
fn a_text_built_in_that_returns_an_option_runs_with_its_caller_in_the_typed_form() {
    owned::a_text_built_in_that_returns_an_option_runs_with_its_caller_in_the_typed_form(M);
}

#[test]
fn a_bad_text_slice_three_calls_deep_reports_every_frame() {
    owned::a_bad_text_slice_three_calls_deep_reports_every_frame(M);
}

#[test]
fn list_literals_indexing_built_ins_and_for_loops_agree() {
    owned::list_literals_indexing_built_ins_and_for_loops_agree(M);
}

#[test]
fn maps_through_their_built_ins_agree() {
    owned::maps_through_their_built_ins_agree(M);
}

#[test]
fn every_ownership_shape_agrees() {
    owned::every_ownership_shape_agrees(M);
}

#[test]
fn one_million_pushes_change_the_list_in_place() {
    owned::one_million_pushes_change_the_list_in_place(Native::Tir, counting::allocated);
}

#[test]
fn sieve_at_its_real_size_counts_the_primes() {
    owned::sieve_at_its_real_size_counts_the_primes(M);
}

#[test]
fn effects_run_in_the_same_order_and_record_the_same_trace() {
    owned::effects_run_in_the_same_order_and_record_the_same_trace(Native::Off, Native::Tir);
}

#[test]
fn a_recording_in_one_mode_replays_in_the_other() {
    owned::a_recording_in_one_mode_replays_in_the_other(Native::Off, Native::Tir);
}

#[test]
fn file_effects_agree() {
    owned::file_effects_agree(M);
}

#[test]
fn every_step_limit_from_1_to_300_agrees_on_a_for_loop_with_text_and_calls() {
    owned::every_step_limit_from_1_to_300_agrees_on_a_for_loop_with_text_and_calls(M);
}

#[test]
fn a_main_that_returns_a_result_runs_in_the_typed_form() {
    owned::a_main_that_returns_a_result_runs_in_the_typed_form(M);
}

#[test]
fn the_benchmark_programs_agree() {
    owned::the_benchmark_programs_agree(M);
}

#[test]
fn generated_programs_with_lists_and_text_agree() {
    owned::generated_programs_with_lists_and_text_agree(M);
}

/// `s` is read after `[s]` takes it, so a `Dup` comes first; `text_length` and `+` only
/// read it, so a `Drop` comes after the `+`; the last `list_push` takes the last reference.
const TWICE: &str = "function twice(s: Text) -> List<Text> {
  const kept = [s]
  if text_length(s) > 3 {
    return list_push<Text>(kept, s + s)
  }
  return list_push<Text>(kept, s)
}
";

#[test]
fn the_printed_form_gives_up_each_owned_value_once() {
    let ws = workspace(&[("t.rift", &program(TWICE))]);
    let form = ws
        .typed(ws.lookup("t", "twice").unwrap())
        .unwrap()
        .to_string();
    assert_eq!(
        form,
        "func t.twice(v0: Value) -> Value
b0:
  v8 = dup v0                   ; 2:16
  v1 = list [v8]                ; 2:16
  step                          ; 3:6
  v2 = extern text_length(&v0)  ; 3:6
  v3 = const 3                  ; 3:23
  v4 = gt.I64 v2, v3            ; 3:6
  branch v4, b1(), b2()
b1:
  v5 = concat v0, v0            ; 4:34
  drop v0                       ; 4:34
  step                          ; 4:12
  v6 = list_push.Value v1, v5   ; 4:12
  return v6
b2:
  step                          ; 6:10
  v7 = list_push.Value v1, v0   ; 6:10
  return v7
"
    );
    // The sieve's inner loop passes its list to `list_set` without a `Dup`, so the list
    // changes in place, and the `Bool` goes unboxed (plan 057).
    let path = manifest("bench/lang/rift/sieve.rift");
    let text = std::fs::read_to_string(&path).unwrap();
    let ws = workspace(&[("sieve.rift", &text)]);
    let sieve = ws
        .typed(ws.lookup("sieve", "main").unwrap())
        .unwrap()
        .to_string();
    let inner = "b7(v21: Value, v22: I64):
  v23 = le.I64 v22, v0          ; 17:13
  branch v23, b8(), b9()
b8:
  v24 = const true              ; 18:50
  step                          ; 18:21
  v25 = list_set.Bool v21, v22, v24 ; 18:21
  v26 = add.I64 v22, v14        ; 19:13
  step                          ; 17:13
  jump b7(v25, v26)
";
    assert!(sieve.contains(inner), "{sieve}");
    assert!(!sieve.contains("dup"), "{sieve}");
}
