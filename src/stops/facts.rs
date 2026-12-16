//! The facts of the prelude: for each prelude function, the arguments it stops on and
//! what is known about its result, written once here. `engine.rs` reads a row at each
//! call of the function. A function without a row has no site and gives a result about
//! which nothing is known but its type.
//!
//! A row states a fact about the function in `src/vm.rs` (or, for `int_min`, `int_max`,
//! and `int_abs`, about the Rift code in `src/prelude.rift`). `tests.rs` runs every row
//! against the interpreter on small arguments, and makes each row wrong in each way
//! `mutants` lists to see that the same test then fails.
//!
//! A function with effects (`vm::Runs::Host`) has checks but never a fact about its
//! result: in a replay the result comes from the trace, which may hold any value of
//! the type.

use std::collections::HashMap;
use std::sync::OnceLock;

use super::Kind;

/// A number made from the arguments of a call, before the constant `Lin::k` is added.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Base {
    Zero,
    /// The integer argument at this position.
    Arg(u8),
    /// The length of the container argument at this position.
    Len(u8),
    /// The sum of the lengths of two container arguments.
    LenSum(u8, u8),
    /// The length of the first less the length of the second.
    LenLess(u8, u8),
    /// The first integer argument less the second.
    Diff(u8, u8),
}

/// `base + k`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Lin {
    pub base: Base,
    pub k: i64,
}

pub(crate) const fn zero(k: i64) -> Lin {
    Lin {
        base: Base::Zero,
        k,
    }
}

pub(crate) const fn len(arg: u8, k: i64) -> Lin {
    Lin {
        base: Base::Len(arg),
        k,
    }
}

const fn arg(at: u8) -> Lin {
    Lin {
        base: Base::Arg(at),
        k: 0,
    }
}

/// What is known about a number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Num {
    Exactly(Lin),
    /// At least the first and at most the second.
    Between(Lin, Lin),
    AtLeast(Lin),
    AtMost(Lin),
}

/// What is known about the elements of a list result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Elem {
    Unknown,
    /// The elements of the list argument at this position.
    Of(u8),
    /// The elements of the list argument and the value argument.
    OfAnd(u8, u8),
    /// The elements of two list arguments.
    OfBoth(u8, u8),
    /// Integers in this range.
    Between(i64, i64),
}

/// What is known about the result of a call.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Gives {
    /// Nothing but the type.
    Top,
    Int(Num),
    /// A list, bytes, text, or map of this length.
    Seq(Num, Elem),
    /// `None`, or `Some` of an integer.
    SomeInt(Num),
    /// `None`, or `Some` of a container of this length.
    SomeSeq(Num),
    /// The integer argument, when it fits the result's type; else any value of the type.
    Same(u8),
    /// `Some` of the integer argument, or `None`.
    SomeSame(u8),
    /// `Some(a op b)` of the two arguments, or `None`.
    Checked(Op),
    /// The smaller, the larger, the absolute value: `int_min`, `int_max`, `int_abs`.
    Min,
    Max,
    Abs,
    /// `list_range(a, b)`: `max(0, b - a)` elements, each at least `a` and below `b`.
    RangeList,
    /// A `Bool` that is true only when the first number is at most the second.
    TrueWhen(Lin, Lin),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// An argument the function stops on. The numbers that are 0 or 1 in every row exist so
/// that `mutants` can make the check wrong by one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Check {
    /// `from <= args[at]` and `args[at] + width <= len(args[seq])`.
    At {
        seq: u8,
        at: u8,
        width: i64,
        from: i64,
        kind: Kind,
    },
    /// `low <= args[start]`, `args[start] <= args[end] + gap`, and
    /// `args[end] <= len(args[seq]) + over`.
    Slice {
        seq: u8,
        start: u8,
        end: u8,
        low: i64,
        gap: i64,
        over: i64,
    },
    /// `len(args[seq]) >= least`.
    NotEmpty { seq: u8, least: i64 },
    /// `lo <= args[arg] <= hi`.
    Within { arg: u8, lo: i64, hi: i64 },
    /// The two containers have lengths that differ by at most `slack`.
    SameLength { a: u8, b: u8, slack: i64 },
    /// A check the engine has no rule for: the site is always open.
    Unproved { why: &'static str },
    /// The function value argument is called, and may have a `requires`.
    Calls { f: u8 },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub name: &'static str,
    pub checks: Vec<Check>,
    pub gives: Gives,
}

const fn index(seq: u8, at: u8, width: i64) -> Check {
    Check::At {
        seq,
        at,
        width,
        from: 0,
        kind: Kind::Index,
    }
}

const fn start(seq: u8, at: u8) -> Check {
    Check::At {
        seq,
        at,
        width: 0,
        from: 0,
        kind: Kind::Range,
    }
}

const fn slice(seq: u8, start: u8, end: u8) -> Check {
    Check::Slice {
        seq,
        start,
        end,
        low: 0,
        gap: 0,
        over: 0,
    }
}

const fn within(arg: u8, lo: i64, hi: i64) -> Check {
    Check::Within { arg, lo, hi }
}

use Elem::{Of, OfAnd, OfBoth, Unknown};
use Gives::{Int, Seq, SomeInt, SomeSeq, Top};
use Num::{AtLeast, AtMost, Between, Exactly};

fn row(name: &'static str, checks: &[Check], gives: Gives) -> Row {
    Row {
        name,
        checks: checks.to_vec(),
        gives,
    }
}

/// The table.
pub(crate) fn rows() -> Vec<Row> {
    let diff = Lin {
        base: Base::Diff(2, 1),
        k: 0,
    };
    let sum = Lin {
        base: Base::LenSum(0, 1),
        k: 0,
    };
    let less = Lin {
        base: Base::LenLess(0, 1),
        k: 0,
    };
    vec![
        // Text.
        row("text_length", &[], Int(Exactly(len(0, 0)))),
        row("text_slice", &[slice(0, 1, 2)], Seq(Exactly(diff), Unknown)),
        row("text_find", &[], SomeInt(Between(zero(0), less))),
        row("text_find_last", &[], SomeInt(Between(zero(0), less))),
        row(
            "text_find_from",
            &[start(0, 2)],
            SomeInt(Between(arg(2), less)),
        ),
        row("text_contains", &[], Gives::TrueWhen(len(1, 0), len(0, 0))),
        row(
            "text_starts_with",
            &[],
            Gives::TrueWhen(len(1, 0), len(0, 0)),
        ),
        row("text_ends_with", &[], Gives::TrueWhen(len(1, 0), len(0, 0))),
        row(
            "text_split",
            &[Check::NotEmpty { seq: 1, least: 1 }],
            Seq(AtLeast(zero(1)), Unknown),
        ),
        row("text_replace", &[Check::NotEmpty { seq: 1, least: 1 }], Top),
        row("text_trim", &[], Seq(AtMost(len(0, 0)), Unknown)),
        row("text_trim_set", &[], Seq(AtMost(len(0, 0)), Unknown)),
        row("text_upper_ascii", &[], Seq(Exactly(len(0, 0)), Unknown)),
        row("text_lower_ascii", &[], Seq(Exactly(len(0, 0)), Unknown)),
        row("text_chars", &[], Seq(Exactly(len(0, 0)), Unknown)),
        row(
            "text_codes",
            &[],
            Seq(Exactly(len(0, 0)), Elem::Between(0, 0x10ffff)),
        ),
        row(
            "text_of_codes",
            &[Check::Unproved {
                why: "every code is a Unicode character code",
            }],
            Seq(Exactly(len(0, 0)), Unknown),
        ),
        row("text_of_int", &[], Seq(Between(zero(1), zero(20)), Unknown)),
        row("text_of_f64_fixed", &[within(1, 0, 17)], Top),
        row(
            "int_of_f64",
            &[Check::Unproved {
                why: "the number is not NaN and is inside I64 (floats are not analysed)",
            }],
            Top,
        ),
        // Functions with effects: checks only.
        row("random_below", &[within(0, 1, i64::MAX)], Top),
        row("random_bytes", &[within(0, 0, 1_048_576)], Top),
        row("set_exit_status", &[within(0, 0, 255)], Top),
        row("channel", &[within(0, 0, i64::MAX)], Top),
        row("read_stdin_within", &[within(0, 1, i64::MAX)], Top),
        row("net_read", &[within(1, 1, i64::MAX)], Top),
        // The time limit of a call (`ms`) has no check: 0 or less does not wait, and a
        // time too far for the clock is no limit.
        row("net_read_within", &[within(1, 1, i64::MAX)], Top),
        row("udp_recv", &[within(1, 1, i64::MAX)], Top),
        row("udp_recv_within", &[within(1, 1, i64::MAX)], Top),
        // Integers.
        row("int_min", &[], Gives::Min),
        row("int_max", &[], Gives::Max),
        // `-a` in its body does not fit for the smallest `I64`.
        row("int_abs", &[within(0, i64::MIN + 1, i64::MAX)], Gives::Abs),
        row("int_add_checked", &[], Gives::Checked(Op::Add)),
        row("int_sub_checked", &[], Gives::Checked(Op::Sub)),
        row("int_mul_checked", &[], Gives::Checked(Op::Mul)),
        row("int_div_checked", &[], Gives::Checked(Op::Div)),
        row("int_rem_checked", &[], Gives::Checked(Op::Rem)),
        row("int_of_u8", &[], Gives::Same(0)),
        row("int_of_i32", &[], Gives::Same(0)),
        row("int_of_u32", &[], Gives::Same(0)),
        row("u8_wrap", &[], Gives::Same(0)),
        row("i32_wrap", &[], Gives::Same(0)),
        row("u32_wrap", &[], Gives::Same(0)),
        row("u64_bits", &[], Gives::Same(0)),
        row("int_bits", &[], Gives::Same(0)),
        row("int_of_u64", &[], Gives::SomeSame(0)),
        row("u8_of_int", &[], Gives::SomeSame(0)),
        row("i32_of_int", &[], Gives::SomeSame(0)),
        row("u32_of_int", &[], Gives::SomeSame(0)),
        row("u64_of_int", &[], Gives::SomeSame(0)),
        // Lists.
        row("list_length", &[], Int(Exactly(len(0, 0)))),
        row("list_push", &[], Seq(Exactly(len(0, 1)), OfAnd(0, 1))),
        row(
            "list_set",
            &[index(0, 1, 1)],
            Seq(Exactly(len(0, 0)), OfAnd(0, 2)),
        ),
        row(
            "list_update",
            &[index(0, 1, 1), Check::Calls { f: 2 }],
            Seq(Exactly(len(0, 0)), Unknown),
        ),
        row("list_slice", &[slice(0, 1, 2)], Seq(Exactly(diff), Of(0))),
        row("list_concat", &[], Seq(Exactly(sum), OfBoth(0, 1))),
        row("list_sort", &[], Seq(Exactly(len(0, 0)), Of(0))),
        row(
            "list_sort_by_keys",
            &[Check::SameLength {
                a: 0,
                b: 1,
                slack: 0,
            }],
            Seq(Exactly(len(0, 0)), Of(0)),
        ),
        row("list_contains", &[], Gives::TrueWhen(zero(1), len(0, 0))),
        row("list_index_of", &[], SomeInt(Between(zero(0), len(0, -1)))),
        row("list_reverse", &[], Seq(Exactly(len(0, 0)), Of(0))),
        row(
            "list_insert",
            &[index(0, 1, 0)],
            Seq(Exactly(len(0, 1)), OfAnd(0, 2)),
        ),
        row(
            "list_remove",
            &[index(0, 1, 1)],
            Seq(Exactly(len(0, -1)), Of(0)),
        ),
        row("list_range", &[], Gives::RangeList),
        // The list functions written in Rift. Each calls its function value.
        row(
            "list_map",
            &[Check::Calls { f: 1 }],
            Seq(Exactly(len(0, 0)), Unknown),
        ),
        row("list_flat_map", &[Check::Calls { f: 1 }], Top),
        row("list_take", &[], Seq(AtMost(len(0, 0)), Of(0))),
        row("list_drop", &[], Seq(AtMost(len(0, 0)), Of(0))),
        row(
            "list_filter",
            &[Check::Calls { f: 1 }],
            Seq(AtMost(len(0, 0)), Of(0)),
        ),
        row("list_fold", &[Check::Calls { f: 2 }], Top),
        row("list_any", &[Check::Calls { f: 1 }], Top),
        row("list_all", &[Check::Calls { f: 1 }], Top),
        row("list_find", &[Check::Calls { f: 1 }], Top),
        row(
            "list_sort_by",
            &[
                Check::Calls { f: 1 },
                Check::Unproved {
                    why: "the reads of the two sorted halves inside `list_sort_by` are in them (the checker has not proved it)",
                },
            ],
            Seq(Exactly(len(0, 0)), Of(0)),
        ),
        row(
            "list_index_by",
            &[
                Check::Calls { f: 1 },
                Check::Unproved {
                    why: "`index + 1` inside `list_index_by` fits (the checker has not proved it)",
                },
            ],
            SomeInt(Between(zero(0), len(0, -1))),
        ),
        row("list_min_by", &[Check::Calls { f: 1 }], Top),
        row("list_max_by", &[Check::Calls { f: 1 }], Top),
        // Maps.
        row("map_empty", &[], Seq(Exactly(zero(0)), Unknown)),
        row("map_size", &[], Int(Exactly(len(0, 0)))),
        row("map_has", &[], Gives::TrueWhen(zero(1), len(0, 0))),
        row("map_set", &[], Seq(Between(len(0, 0), len(0, 1)), Unknown)),
        row(
            "map_update",
            &[Check::Calls { f: 3 }],
            Seq(Between(len(0, 0), len(0, 1)), Unknown),
        ),
        row(
            "map_remove",
            &[],
            Seq(Between(len(0, -1), len(0, 0)), Unknown),
        ),
        row("map_keys", &[], Seq(Exactly(len(0, 0)), Unknown)),
        row("map_values", &[], Seq(Exactly(len(0, 0)), Unknown)),
        // Bytes.
        row("bytes_empty", &[], Seq(Exactly(zero(0)), Unknown)),
        row("bytes_length", &[], Int(Exactly(len(0, 0)))),
        row("bytes_push", &[], Seq(Exactly(len(0, 1)), Unknown)),
        row("bytes_concat", &[], Seq(Exactly(sum), Unknown)),
        row(
            "bytes_slice",
            &[slice(0, 1, 2)],
            Seq(Exactly(diff), Unknown),
        ),
        row(
            "bytes_set",
            &[index(0, 1, 1)],
            Seq(Exactly(len(0, 0)), Unknown),
        ),
        row("bytes_find", &[start(0, 2)], SomeInt(Between(arg(2), less))),
        row(
            "bytes_find_byte",
            &[start(0, 2)],
            SomeInt(Between(arg(2), len(0, -1))),
        ),
        row(
            "bytes_starts_with",
            &[],
            Gives::TrueWhen(len(1, 0), len(0, 0)),
        ),
        row(
            "bytes_ends_with",
            &[],
            Gives::TrueWhen(len(1, 0), len(0, 0)),
        ),
        row("bytes_split", &[], Seq(AtLeast(zero(1)), Unknown)),
        row("bytes_trim", &[], Seq(AtMost(len(0, 0)), Unknown)),
        row("bytes_trim_set", &[], Seq(AtMost(len(0, 0)), Unknown)),
        row("bytes_lower_ascii", &[], Seq(Exactly(len(0, 0)), Unknown)),
        row("bytes_upper_ascii", &[], Seq(Exactly(len(0, 0)), Unknown)),
        row("percent_decode", &[], SomeSeq(AtMost(len(0, 0)))),
        row("percent_encode", &[], Seq(AtLeast(len(0, 0)), Unknown)),
        row("bytes_of_text", &[], Seq(AtLeast(len(0, 0)), Unknown)),
        row("text_of_bytes", &[], SomeSeq(AtMost(len(0, 0)))),
        row("text_of_bytes_lossy", &[], Seq(AtMost(len(0, 0)), Unknown)),
        row("bytes_of_list", &[], Seq(Exactly(len(0, 0)), Unknown)),
        row(
            "list_of_bytes",
            &[],
            Seq(Exactly(len(0, 0)), Elem::Between(0, 255)),
        ),
        row(
            "bytes_u16_le",
            &[index(0, 1, 2)],
            Int(Between(zero(0), zero(65535))),
        ),
        row(
            "bytes_u16_be",
            &[index(0, 1, 2)],
            Int(Between(zero(0), zero(65535))),
        ),
        row("bytes_u32_le", &[index(0, 1, 4)], Top),
        row("bytes_u32_be", &[index(0, 1, 4)], Top),
        row("bytes_u64_le", &[index(0, 1, 8)], Top),
        row("bytes_u64_be", &[index(0, 1, 8)], Top),
        row(
            "bytes_push_u16_le",
            &[within(1, 0, 65535)],
            Seq(Exactly(len(0, 2)), Unknown),
        ),
        row(
            "bytes_push_u16_be",
            &[within(1, 0, 65535)],
            Seq(Exactly(len(0, 2)), Unknown),
        ),
        row("bytes_push_u32_le", &[], Seq(Exactly(len(0, 4)), Unknown)),
        row("bytes_push_u32_be", &[], Seq(Exactly(len(0, 4)), Unknown)),
        row("bytes_push_u64_le", &[], Seq(Exactly(len(0, 8)), Unknown)),
        row("bytes_push_u64_be", &[], Seq(Exactly(len(0, 8)), Unknown)),
        // Array Rift functions in the prelude whose bodies have open sites.
        row("array_map", &[Check::Calls { f: 1 }], Top),
        row(
            "array_zip",
            &[
                Check::Calls { f: 2 },
                Check::Unproved {
                    why: "array_zip requires arrays of equal shape",
                },
            ],
            Top,
        ),
    ]
}

/// The prelude functions with no row, each with the reason: nothing is known about the
/// result but its type, and the function stops on no argument (or, for the last group,
/// only in ways this plan does not analyse). A unit test checks that every prelude
/// function is in the table or here.
#[cfg(test)]
pub(crate) const NO_ROW: &[&str] = &[
    // Effects whose result comes from the world, and that stop on no argument.
    "print",
    "print_raw",
    "eprint",
    "read_line",
    "term_size",
    "term_raw_enter",
    "term_raw_exit",
    "program_args",
    "env_get",
    "file_read",
    "file_write",
    "file_append",
    "file_read_bytes",
    "file_write_bytes",
    "file_append_bytes",
    "file_exists",
    "file_remove",
    "dir_list",
    "dir_create",
    "process_run",
    "process_run_in",
    "now_ms",
    "net_listen",
    "net_listener_address",
    "net_accept",
    "net_connect",
    "net_write",
    "net_peer_address",
    "net_close",
    "net_close_listener",
    "net_close_write",
    "net_accept_within",
    "net_connect_within",
    "net_write_within",
    "udp_bind",
    "udp_address",
    "udp_send",
    "udp_close",
    "tls_connect",
    "tls_connect_within",
    "tls_connect_with_ca",
    "tls_upgrade",
    "tls_upgrade_with_ca",
    "tls_accept",
    "tls_accept_within",
    "tls_protocol",
    "tls_group",
    "unix_listen",
    "unix_connect",
    "unix_connect_within",
    "sleep_ms",
    // Its `Err` is a time that ended or a closed channel; any `ms` returns.
    "receive_within",
    // Rift code without a site: the text of a time that ended, or pure helpers whose
    // own `requires`/`ensures` (like `int_clamp`) carry their facts directly.
    "timed_out",
    "int_clamp",
    "option_unwrap_or",
    "result_unwrap_or",
    "text_lines",
    // Results about which no fact of lengths or ranges holds.
    "int_add_wrapping",
    "int_sub_wrapping",
    "int_mul_wrapping",
    "u64_add_wrapping",
    "u64_sub_wrapping",
    "u64_mul_wrapping",
    "u32_add_wrapping",
    "u32_sub_wrapping",
    "u32_mul_wrapping",
    "text_join",
    "text_upper",
    "text_lower",
    "text_equal_ignore_ascii_case",
    "int_of_text",
    "f64_of_text",
    "text_of_f64",
    "f64_round",
    "f64_floor",
    "f64_ceil",
    "f64_abs",
    "f64_sqrt",
    "f64_exp",
    "f64_log",
    "f64_sin",
    "f64_cos",
    "f64_tanh",
    "f64_pow",
    "f64_is_nan",
    "f64_is_finite",
    "f64_min",
    "f64_max",
    "f64_atan2",
    "f64_of_int",
    "map_get",
    "map_get_or",
    "bytes_equal_ignore_ascii_case",
    "int_of_bytes",
    "bytes_pack_f32_le",
    "bytes_unpack_f32_le",
    "bytes_of_hex",
    "hex_of_bytes",
    "base64_encode",
    "base64_decode",
    "base64url_encode",
    "base64url_decode",
    "sha256",
    "hmac_sha256",
    "bytes_eq_const",
    "json_parse",
    "json_text",
    // Tasks and channels: their errors are kinds this plan does not analyse.
    "wait",
    "cancel",
    "send",
    "receive",
    "close",
    // C FFI memory helpers: pointer and size checks are not analysed by this prover.
    "c_alloc",
    "c_free",
    "c_read_u64",
    "c_write_u64",
    "c_read_bytes",
    "c_write_bytes",
    "c_read_text",
    // Array kernels and shape accessors (plan 105): shape and dimension invariants are not
    // analysed by the range prover.
    "array_zeros",
    "array_full",
    "array_of_list",
    "array_of_rows",
    "array_range",
    "array_linspace",
    "array_identity",
    "array_shape",
    "array_rank",
    "array_size",
    "array_reshape",
    "array_transpose",
    "array_to_list",
    "array_rows",
    "array_at1",
    "array_at2",
    "array_get",
    "array_put1",
    "array_put2",
    "array_put",
    "array_row",
    "array_column",
    "array_slice",
    "array_add",
    "array_sub",
    "array_mul",
    "array_div",
    "array_min_of",
    "array_max_of",
    "array_add_number",
    "array_scale",
    "array_div_number",
    "array_power",
    "array_neg",
    "array_abs",
    "array_sqrt",
    "array_exp",
    "array_log",
    "array_sin",
    "array_cos",
    "array_tanh",
    "array_floor",
    "array_ceil",
    "array_round",
    "array_sum",
    "array_product",
    "array_min",
    "array_max",
    "array_mean",
    "array_argmin",
    "array_argmax",
    "array_dot",
    "array_norm",
    "array_sum_axis",
    "array_mean_axis",
    "array_matmul",
    "array_equal",
    "array_close",
    "text_of_array",
];

#[cfg(test)]
thread_local! {
    /// Rows that replace the real ones on this thread, for the mutation tests.
    pub(crate) static REPLACED: std::cell::RefCell<Option<HashMap<&'static str, Row>>> =
        const { std::cell::RefCell::new(None) };
}

/// The row of the prelude function `name`.
pub(crate) fn find(name: &str) -> Option<Row> {
    #[cfg(test)]
    {
        let replaced = REPLACED.with(|r| r.borrow().as_ref().and_then(|t| t.get(name).cloned()));
        if replaced.is_some() {
            return replaced;
        }
    }
    static TABLE: OnceLock<HashMap<&'static str, Row>> = OnceLock::new();
    TABLE
        .get_or_init(|| rows().into_iter().map(|r| (r.name, r)).collect())
        .get(name)
        .cloned()
}

/// Every way `tests.rs` makes a row wrong: each check loosened by one, and each bound
/// of the result tightened by one. Each is a row that claims something false.
#[cfg(test)]
pub(crate) fn mutants(row: &Row) -> Vec<(String, Row)> {
    let mut out = Vec::new();
    for (i, check) in row.checks.iter().enumerate() {
        let mut wrong: Vec<(&str, Check)> = Vec::new();
        match *check {
            Check::At {
                seq,
                at,
                width,
                from,
                kind,
            } => {
                wrong.push((
                    "one past the end",
                    Check::At {
                        seq,
                        at,
                        width: width - 1,
                        from,
                        kind,
                    },
                ));
                wrong.push((
                    "one below the start",
                    Check::At {
                        seq,
                        at,
                        width,
                        from: from - 1,
                        kind,
                    },
                ));
            }
            Check::Slice {
                seq,
                start,
                end,
                low,
                gap,
                over,
            } => {
                let make = |low, gap, over| Check::Slice {
                    seq,
                    start,
                    end,
                    low,
                    gap,
                    over,
                };
                wrong.push(("a start below 0", make(low - 1, gap, over)));
                wrong.push(("a start after the end", make(low, gap + 1, over)));
                wrong.push(("an end past the length", make(low, gap, over + 1)));
            }
            Check::NotEmpty { seq, least } => {
                wrong.push((
                    "an empty one",
                    Check::NotEmpty {
                        seq,
                        least: least - 1,
                    },
                ));
            }
            Check::Within { arg, lo, hi } => {
                wrong.push((
                    "one below",
                    Check::Within {
                        arg,
                        lo: lo - 1,
                        hi,
                    },
                ));
                if hi < i64::MAX {
                    wrong.push((
                        "one above",
                        Check::Within {
                            arg,
                            lo,
                            hi: hi + 1,
                        },
                    ));
                }
            }
            Check::SameLength { a, b, slack } => {
                wrong.push((
                    "lengths one apart",
                    Check::SameLength {
                        a,
                        b,
                        slack: slack + 1,
                    },
                ));
            }
            Check::Unproved { .. } | Check::Calls { .. } => {}
        }
        for (what, c) in wrong {
            let mut r = row.clone();
            r.checks[i] = c;
            out.push((format!("{}: check {i} allows {what}", row.name), r));
        }
    }
    let up = |l: Lin| Lin { k: l.k + 1, ..l };
    let down = |l: Lin| Lin { k: l.k - 1, ..l };
    let nums = |n: Num| -> Vec<(&'static str, Num)> {
        match n {
            Num::Exactly(l) => vec![
                ("one more", Num::Exactly(up(l))),
                ("one less", Num::Exactly(down(l))),
            ],
            Num::Between(a, b) => vec![
                ("a lower bound one higher", Num::Between(up(a), b)),
                ("an upper bound one lower", Num::Between(a, down(b))),
            ],
            Num::AtLeast(l) => vec![("a lower bound one higher", Num::AtLeast(up(l)))],
            Num::AtMost(l) => vec![("an upper bound one lower", Num::AtMost(down(l)))],
        }
    };
    let mut gives: Vec<(String, Gives)> = Vec::new();
    match row.gives {
        Gives::Int(n) => gives.extend(nums(n).into_iter().map(|(w, n)| (w.into(), Int(n)))),
        Gives::Seq(n, e) => {
            gives.extend(
                nums(n)
                    .into_iter()
                    .map(|(w, n)| (format!("a length with {w}"), Seq(n, e))),
            );
            if let Elem::Between(lo, hi) = e {
                gives.push((
                    "elements with a lower bound one higher".into(),
                    Seq(n, Elem::Between(lo + 1, hi)),
                ));
                gives.push((
                    "elements with an upper bound one lower".into(),
                    Seq(n, Elem::Between(lo, hi - 1)),
                ));
            }
        }
        Gives::SomeInt(n) => {
            gives.extend(nums(n).into_iter().map(|(w, n)| (w.into(), SomeInt(n))));
        }
        Gives::SomeSeq(n) => {
            gives.extend(
                nums(n)
                    .into_iter()
                    .map(|(w, n)| (format!("a length with {w}"), SomeSeq(n))),
            );
        }
        Gives::TrueWhen(a, b) => {
            gives.push(("a bound one higher".into(), Gives::TrueWhen(up(a), b)));
        }
        // The rules of these are in `engine.rs`, with mutations of their own.
        Gives::Top
        | Gives::Same(_)
        | Gives::SomeSame(_)
        | Gives::Checked(_)
        | Gives::Min
        | Gives::Max
        | Gives::Abs
        | Gives::RangeList => {}
    }
    for (what, g) in gives {
        let mut r = row.clone();
        r.gives = g;
        out.push((format!("{}: the result has {what}", row.name), r));
    }
    out
}
