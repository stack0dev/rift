//! `json_parse` in WebAssembly: the reader of `src/json.rs`, with its limit and its messages.
//!
//! `SCRATCH_JSON_POS` has the byte that is read next. A function that finds an error keeps
//! its message, a `Text`, in `SCRATCH_JSON_ERR`, drops what it made, and returns 0.

use super::encode::*;
use super::json::{JsonDeps, JsonEmitter};

/// What `json_parse` calls: the functions that all of JSON uses, and those that build texts.
pub(super) struct ParseDeps<'a> {
    pub json: &'a JsonDeps,
    pub push_byte: u32,
    pub push_mem: u32,
    pub write_i64: u32,
    pub text_of_buf: u32,
}

/// The addresses of the messages. Those that end in `at` go before the number of a byte.
struct Messages {
    unexpected_end: i32,
    too_deep: i32,
    unexpected_at: i32,
    number_at: i32,
    string_at: i32,
    colon_at: i32,
    comma_at: i32,
    unterminated: i32,
    escape_at: i32,
    unicode: i32,
    high_surrogate: i32,
    low_surrogate: i32,
    control_at: i32,
}

impl Messages {
    fn intern(data: &mut DataPool) -> Self {
        let mut add = |message: &str| data.intern_text(&format!("invalid JSON: {message}"));
        Self {
            unexpected_end: add("unexpected end of JSON"),
            too_deep: add("JSON is nested too deeply"),
            unexpected_at: add("unexpected text at byte "),
            number_at: add("bad number at byte "),
            string_at: add("expected a string at byte "),
            colon_at: add("expected `:` at byte "),
            comma_at: add("expected `,` at byte "),
            unterminated: add("unterminated string"),
            escape_at: add("bad escape at byte "),
            unicode: add("bad \\u escape"),
            high_surrogate: add("a high surrogate must be followed by a low surrogate"),
            low_surrogate: add("a low surrogate without a high surrogate"),
            control_at: add("a control character must be escaped in a string, at byte "),
        }
    }
}

/// Adds `json_parse(text) -> Result<Json, Text>` and what it calls.
pub(super) fn emit_json_parse(e: &mut JsonEmitter, data: &mut DataPool, deps: &ParseDeps) -> u32 {
    let messages = Messages::intern(data);
    let make = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_make_variant(deps.json.alloc),
    );
    let fail = e.add(vec![TY_I32; 4], vec![TY_I32], build_fail(deps));
    let peek = e.add(vec![TY_I32, TY_I32], vec![TY_I32], build_peek());
    let hex4 = e.add(vec![TY_I32; 3], vec![TY_I32], build_hex4());
    let push_char = e.add(
        vec![TY_I32, TY_I32],
        vec![],
        build_push_char(deps.push_byte),
    );
    let string = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_string(deps, &messages, fail, hex4, push_char),
    );
    let number = e.add(vec![TY_I32, TY_I32], vec![TY_I32], build_number(deps, make));
    let value = e.add_self(vec![TY_I32; 3], vec![TY_I32], |value| {
        let calls = ValueCalls {
            value,
            make,
            fail,
            peek,
            string,
            number,
        };
        build_value(deps, &messages, &calls)
    });
    e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_parse(&messages, make, fail, peek, value),
    )
}

fn load_pos(c: &mut Code) {
    c.i32_const(SCRATCH_JSON_POS);
    c.load(OP_I32_LOAD, 2, 0);
}

/// Moves the reader to `more` bytes after the local `at`.
fn set_pos(c: &mut Code, at: u32, more: i32) {
    c.i32_const(SCRATCH_JSON_POS);
    c.local_get(at);
    if more != 0 {
        c.i32_const(more);
        c.op(OP_I32_ADD);
    }
    c.store(OP_I32_STORE, 2, 0);
}

fn add_to(c: &mut Code, local: u32, more: i32) {
    c.local_get(local);
    c.i32_const(more);
    c.op(OP_I32_ADD);
    c.local_set(local);
}

/// Pushes the byte of the text at `base` that is `offset` after `at`.
fn load_byte(c: &mut Code, base: u32, at: u32, offset: u32) {
    c.local_get(base);
    c.local_get(at);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, offset);
}

/// Pushes whether the byte in `local` is `byte`.
fn is_byte(c: &mut Code, local: u32, byte: u8) {
    c.local_get(local);
    c.i32_const(i32::from(byte));
    c.op(OP_I32_EQ);
}

/// Writes `body` in an `if` for the `i32` on the stack.
fn when(c: &mut Code, body: impl FnOnce(&mut Code)) {
    c.if_(TY_VOID);
    body(c);
    c.op(OP_END);
}

/// `make(tag, value)`: a case that holds one value.
fn build_make_variant(alloc: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.i32_const(20);
    c.call(alloc);
    c.local_set(2);
    for (offset, word) in [(0, 1), (4, TAG_VARIANT), (12, 1)] {
        c.local_get(2);
        c.i32_const(word);
        c.store(OP_I32_STORE, 2, offset);
    }
    for (offset, param) in [(8, 0), (16, 1)] {
        c.local_get(2);
        c.local_get(param);
        c.store(OP_I32_STORE, 2, offset);
    }
    c.local_get(2);
    c.finish_body(&[(1, TY_I32)])
}

/// `fail(message, at, first, second) -> 0`: keeps the error, with the number of the byte
/// after its message unless that is -1, and drops the two values, either of which can be 0.
fn build_fail(deps: &ParseDeps) -> Vec<u8> {
    const MESSAGE: u32 = 0;
    const AT: u32 = 1;
    const BUF: u32 = 4;
    let mut c = Code::new();
    c.local_get(AT);
    c.i32_const(0);
    c.op(OP_I32_GE_S);
    when(&mut c, |c| {
        c.i32_const(80);
        c.call(deps.json.bytes_alloc);
        c.local_tee(BUF);
        c.local_get(MESSAGE);
        c.i32_const(12);
        c.op(OP_I32_ADD);
        c.local_get(MESSAGE);
        c.load(OP_I32_LOAD, 2, 8);
        c.call(deps.push_mem);
        c.local_get(BUF);
        c.local_get(AT);
        c.op(OP_I64_EXTEND_I32_U);
        c.call(deps.write_i64);
        c.local_get(BUF);
        c.call(deps.text_of_buf);
        c.local_set(MESSAGE);
    });
    c.i32_const(SCRATCH_JSON_ERR);
    c.local_get(MESSAGE);
    c.store(OP_I32_STORE, 2, 0);
    for value in [2, 3] {
        c.local_get(value);
        c.call(deps.json.drop);
    }
    c.i32_const(0);
    c.finish_body(&[(1, TY_I32)])
}

/// `peek(base, len)`: skips white space, and returns the next byte, or -1 at the end.
fn build_peek() -> Vec<u8> {
    const BASE: u32 = 0;
    const LEN: u32 = 1;
    const AT: u32 = 2;
    const BYTE: u32 = 3;
    let mut c = Code::new();
    load_pos(&mut c);
    c.local_set(AT);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.i32_const(-1);
    c.local_set(BYTE);
    c.local_get(AT);
    c.local_get(LEN);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    load_byte(&mut c, BASE, AT, 0);
    c.local_tee(BYTE);
    c.i32_const(i32::from(b' '));
    c.op(OP_I32_GT_U);
    c.br_if(1);
    is_byte(&mut c, BYTE, b' ');
    for &space in b"\t\n\r" {
        is_byte(&mut c, BYTE, space);
        c.op(OP_I32_OR);
    }
    c.op(OP_I32_EQZ);
    c.br_if(1);
    add_to(&mut c, AT, 1);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    set_pos(&mut c, AT, 0);
    c.local_get(BYTE);
    c.finish_body(&[(2, TY_I32)])
}

/// `hex4(base, len, at)`: the number that four hexadecimal digits write, or -1.
fn build_hex4() -> Vec<u8> {
    const BASE: u32 = 0;
    const LEN: u32 = 1;
    const AT: u32 = 2;
    const DIGIT: u32 = 3;
    const NUMBER: u32 = 4;
    let bad = |c: &mut Code| {
        c.i32_const(-1);
        c.op(OP_RETURN);
    };
    let mut c = Code::new();
    c.local_get(AT);
    c.i32_const(4);
    c.op(OP_I32_ADD);
    c.local_get(LEN);
    c.op(OP_I32_GT_U);
    when(&mut c, bad);
    for offset in 0..4 {
        load_byte(&mut c, BASE, AT, offset);
        c.local_tee(DIGIT);
        c.i32_const(i32::from(b'0'));
        c.op(OP_I32_SUB);
        c.i32_const(10);
        c.op(OP_I32_LT_U);
        c.if_(TY_VOID);
        add_to(&mut c, DIGIT, -i32::from(b'0'));
        c.op(OP_ELSE);
        // The bit 0x20 turns a capital letter into the small one.
        c.local_get(DIGIT);
        c.i32_const(0x20);
        c.op(OP_I32_OR);
        c.i32_const(i32::from(b'a'));
        c.op(OP_I32_SUB);
        c.local_tee(DIGIT);
        c.i32_const(6);
        c.op(OP_I32_GE_U);
        when(&mut c, bad);
        add_to(&mut c, DIGIT, 10);
        c.op(OP_END);
        c.local_get(NUMBER);
        c.i32_const(4);
        c.op(OP_I32_SHL);
        c.local_get(DIGIT);
        c.op(OP_I32_OR);
        c.local_set(NUMBER);
    }
    c.local_get(NUMBER);
    c.finish_body(&[(2, TY_I32)])
}

/// `push_char(buf, code)`: appends a character as UTF-8.
fn build_push_char(push_byte: u32) -> Vec<u8> {
    const BUF: u32 = 0;
    const CODE: u32 = 1;
    // The first byte has `mark` and the bits of the code above `shift`; each byte after it
    // has the next 6 bits.
    let bytes = |c: &mut Code, mark: i32, shift: i32| {
        c.local_get(BUF);
        c.local_get(CODE);
        c.i32_const(shift);
        c.op(OP_I32_SHR_U);
        c.i32_const(mark);
        c.op(OP_I32_OR);
        c.call(push_byte);
        for shift in (0..shift).step_by(6).rev() {
            c.local_get(BUF);
            c.local_get(CODE);
            c.i32_const(shift);
            c.op(OP_I32_SHR_U);
            c.i32_const(0x3f);
            c.op(OP_I32_AND);
            c.i32_const(0x80);
            c.op(OP_I32_OR);
            c.call(push_byte);
        }
        c.op(OP_RETURN);
    };
    let mut c = Code::new();
    for (end, mark, shift) in [(0x80, 0, 0), (0x800, 0xc0, 6), (0x1_0000, 0xe0, 12)] {
        c.local_get(CODE);
        c.i32_const(end);
        c.op(OP_I32_LT_U);
        when(&mut c, |c| bytes(c, mark, shift));
    }
    bytes(&mut c, 0xf0, 18);
    c.finish_body(&[])
}

/// `string(base, len)`: the string whose quote is the next byte. A run of characters that
/// need no change is copied as one, and a string without an escape is one run.
fn build_string(
    deps: &ParseDeps,
    messages: &Messages,
    fail: u32,
    hex4: u32,
    push_char: u32,
) -> Vec<u8> {
    const BASE: u32 = 0;
    const LEN: u32 = 1;
    const AT: u32 = 2;
    const RUN: u32 = 3;
    const BYTE: u32 = 4;
    const BUF: u32 = 5;
    const CODE: u32 = 6;
    const LOW: u32 = 7;
    const TEXT: u32 = 8;
    let error = |c: &mut Code, message: i32, at: Option<u32>| {
        c.i32_const(message);
        match at {
            Some(at) => c.local_get(at),
            None => c.i32_const(-1),
        }
        c.local_get(BUF);
        c.i32_const(0);
        c.call(fail);
        c.op(OP_RETURN);
    };
    let push_run = |c: &mut Code| {
        c.local_get(BUF);
        c.local_get(BASE);
        c.local_get(RUN);
        c.op(OP_I32_ADD);
        c.local_get(AT);
        c.local_get(RUN);
        c.op(OP_I32_SUB);
        c.call(deps.push_mem);
    };
    // Reads the digits at `AT` into `to`.
    let read_hex = |c: &mut Code, to: u32| {
        c.local_get(BASE);
        c.local_get(LEN);
        c.local_get(AT);
        c.call(hex4);
        c.local_tee(to);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        when(c, |c| error(c, messages.unicode, None));
        add_to(c, AT, 4);
    };
    // Pushes whether `code` is one of the 1,024 surrogates from `first` on.
    let is_surrogate = |c: &mut Code, code: u32, first: i32| {
        c.local_get(code);
        c.i32_const(0xfc00);
        c.op(OP_I32_AND);
        c.i32_const(first);
        c.op(OP_I32_EQ);
    };

    let mut c = Code::new();
    load_pos(&mut c);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_tee(AT);
    c.local_set(RUN);
    c.loop_(TY_VOID);
    c.local_get(AT);
    c.local_get(LEN);
    c.op(OP_I32_GE_U);
    when(&mut c, |c| error(c, messages.unterminated, None));
    load_byte(&mut c, BASE, AT, 0);
    c.local_set(BYTE);

    is_byte(&mut c, BYTE, b'"');
    when(&mut c, |c| {
        set_pos(c, AT, 1);
        c.local_get(BUF);
        when(c, |c| {
            push_run(c);
            c.local_get(BUF);
            c.call(deps.text_of_buf);
            c.op(OP_RETURN);
        });
        c.local_get(AT);
        c.local_get(RUN);
        c.op(OP_I32_SUB);
        c.local_tee(LEN);
        c.i32_const(12);
        c.op(OP_I32_ADD);
        c.call(deps.json.alloc);
        c.local_set(TEXT);
        for (offset, word) in [(0, 1), (4, TAG_TEXT)] {
            c.local_get(TEXT);
            c.i32_const(word);
            c.store(OP_I32_STORE, 2, offset);
        }
        c.local_get(TEXT);
        c.local_get(LEN);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(TEXT);
        c.i32_const(12);
        c.op(OP_I32_ADD);
        c.local_get(BASE);
        c.local_get(RUN);
        c.op(OP_I32_ADD);
        c.local_get(LEN);
        c.call(deps.json.memcpy);
        c.local_get(TEXT);
        c.op(OP_RETURN);
    });

    c.local_get(BYTE);
    c.i32_const(0x20);
    c.op(OP_I32_LT_U);
    when(&mut c, |c| error(c, messages.control_at, Some(AT)));
    is_byte(&mut c, BYTE, b'\\');
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    add_to(&mut c, AT, 1);
    c.br(1);
    c.op(OP_END);

    c.local_get(BUF);
    c.op(OP_I32_EQZ);
    when(&mut c, |c| {
        c.i32_const(32);
        c.call(deps.json.bytes_alloc);
        c.local_set(BUF);
    });
    push_run(&mut c);
    add_to(&mut c, AT, 1);
    c.local_get(AT);
    c.local_get(LEN);
    c.op(OP_I32_GE_U);
    when(&mut c, |c| error(c, messages.unterminated, None));
    load_byte(&mut c, BASE, AT, 0);
    c.local_set(BYTE);
    add_to(&mut c, AT, 1);

    c.i32_const(-1);
    c.local_set(CODE);
    for (escape, code) in [
        (b'"', b'"'),
        (b'\\', b'\\'),
        (b'/', b'/'),
        (b'n', b'\n'),
        (b'r', b'\r'),
        (b't', b'\t'),
        (b'b', 0x8),
        (b'f', 0xc),
    ] {
        is_byte(&mut c, BYTE, escape);
        when(&mut c, |c| {
            c.i32_const(i32::from(code));
            c.local_set(CODE);
        });
    }
    is_byte(&mut c, BYTE, b'u');
    when(&mut c, |c| {
        read_hex(c, CODE);
        is_surrogate(c, CODE, 0xdc00);
        when(c, |c| error(c, messages.low_surrogate, None));
        is_surrogate(c, CODE, 0xd800);
        when(c, |c| {
            c.local_get(AT);
            c.i32_const(2);
            c.op(OP_I32_ADD);
            c.local_get(LEN);
            c.op(OP_I32_GT_U);
            when(c, |c| error(c, messages.high_surrogate, None));
            for (offset, byte) in [(0, b'\\'), (1, b'u')] {
                load_byte(c, BASE, AT, offset);
                c.i32_const(i32::from(byte));
                c.op(OP_I32_NE);
                when(c, |c| error(c, messages.high_surrogate, None));
            }
            add_to(c, AT, 2);
            read_hex(c, LOW);
            is_surrogate(c, LOW, 0xdc00);
            c.op(OP_I32_EQZ);
            when(c, |c| error(c, messages.high_surrogate, None));
            c.local_get(CODE);
            c.i32_const(10);
            c.op(OP_I32_SHL);
            c.local_get(LOW);
            c.op(OP_I32_ADD);
            c.i32_const(0x1_0000 - (0xd800 << 10) - 0xdc00);
            c.op(OP_I32_ADD);
            c.local_set(CODE);
        });
    });
    c.local_get(CODE);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    when(&mut c, |c| error(c, messages.escape_at, Some(AT)));
    c.local_get(BUF);
    c.local_get(CODE);
    c.call(push_char);
    c.local_get(AT);
    c.local_set(RUN);
    c.br(0);
    c.op(OP_END);
    c.op(OP_UNREACHABLE);
    c.finish_body(&[(7, TY_I32)])
}

/// `number(base, len)`: the number that the next bytes write, or 0 when they write none.
/// `-? (0 | [1-9][0-9]*) (. [0-9]+)? ([eE] [+-]? [0-9]+)?`
fn build_number(deps: &ParseDeps, make: u32) -> Vec<u8> {
    const BASE: u32 = 0;
    const LEN: u32 = 1;
    const START: u32 = 2;
    const AT: u32 = 3;
    const BYTE: u32 = 4;
    const NEGATIVE: u32 = 5;
    const FLOAT: u32 = 6;
    const FIRST: u32 = 7;
    const DIGIT: u32 = 8;
    const SUM: u32 = 9;
    // Reads the byte at `AT`, or 0 at the end, which no number has.
    let read = |c: &mut Code| {
        c.i32_const(0);
        c.local_set(BYTE);
        c.local_get(AT);
        c.local_get(LEN);
        c.op(OP_I32_LT_U);
        when(c, |c| {
            load_byte(c, BASE, AT, 0);
            c.local_set(BYTE);
        });
    };
    let next = |c: &mut Code| {
        add_to(c, AT, 1);
        read(c);
    };
    // Reads one digit or more. `each` is written for a digit, whose value is in `DIGIT`.
    let digits = |c: &mut Code, each: &dyn Fn(&mut Code)| {
        c.local_get(AT);
        c.local_set(FIRST);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(BYTE);
        c.i32_const(i32::from(b'0'));
        c.op(OP_I32_SUB);
        c.local_tee(DIGIT);
        c.i32_const(10);
        c.op(OP_I32_GE_U);
        c.br_if(1);
        each(c);
        next(c);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(AT);
        c.local_get(FIRST);
        c.op(OP_I32_EQ);
        when(c, |c| {
            c.i32_const(0);
            c.op(OP_RETURN);
        });
    };
    let is_float = |c: &mut Code| {
        c.i32_const(1);
        c.local_set(FLOAT);
    };

    let mut c = Code::new();
    load_pos(&mut c);
    c.local_tee(START);
    c.local_set(AT);
    read(&mut c);
    is_byte(&mut c, BYTE, b'-');
    when(&mut c, |c| {
        c.i32_const(1);
        c.local_set(NEGATIVE);
        next(c);
    });
    is_byte(&mut c, BYTE, b'0');
    c.if_(TY_VOID);
    next(&mut c);
    c.op(OP_ELSE);
    // An integer of `I64` is at most 2^63 without its sign. A sum that would pass
    // 922337203685477580 * 10 + 9 is not kept, and the number is a float.
    digits(&mut c, &|c| {
        c.local_get(SUM);
        c.i64_const(i64::MAX / 10);
        c.op(OP_I64_GT_U);
        c.if_(TY_VOID);
        is_float(c);
        c.op(OP_ELSE);
        c.local_get(SUM);
        c.i64_const(10);
        c.op(OP_I64_MUL);
        c.local_get(DIGIT);
        c.op(OP_I64_EXTEND_I32_U);
        c.op(OP_I64_ADD);
        c.local_set(SUM);
        c.op(OP_END);
    });
    c.op(OP_END);
    is_byte(&mut c, BYTE, b'.');
    when(&mut c, |c| {
        is_float(c);
        next(c);
        digits(c, &|_| {});
    });
    is_byte(&mut c, BYTE, b'e');
    is_byte(&mut c, BYTE, b'E');
    c.op(OP_I32_OR);
    when(&mut c, |c| {
        is_float(c);
        next(c);
        is_byte(c, BYTE, b'+');
        is_byte(c, BYTE, b'-');
        c.op(OP_I32_OR);
        when(c, next);
        digits(c, &|_| {});
    });
    set_pos(&mut c, AT, 0);

    c.local_get(FLOAT);
    c.op(OP_I32_EQZ);
    c.local_get(SUM);
    c.i64_const(i64::MAX);
    c.local_get(NEGATIVE);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(OP_I64_ADD);
    c.op(OP_I64_LE_U);
    c.op(OP_I32_AND);
    when(&mut c, |c| {
        c.i32_const(2);
        c.local_get(NEGATIVE);
        c.if_(TY_I64);
        c.i64_const(0);
        c.local_get(SUM);
        c.op(OP_I64_SUB);
        c.op(OP_ELSE);
        c.local_get(SUM);
        c.op(OP_END);
        c.call(deps.json.box_i64);
        c.call(make);
        c.op(OP_RETURN);
    });

    c.local_get(BASE);
    c.local_get(START);
    c.op(OP_I32_ADD);
    c.local_get(AT);
    c.local_get(START);
    c.op(OP_I32_SUB);
    c.i32_const(0); // No `inf` or `nan`.
    c.i32_const(SCRATCH_BUF + 128);
    c.call(deps.json.parse_f64_bytes);
    c.op(OP_DROP);
    c.i32_const(3);
    c.i32_const(SCRATCH_BUF + 128);
    c.load(OP_F64_LOAD, 3, 0);
    c.call(deps.json.box_f64);
    c.call(make);
    c.finish_body(&[(7, TY_I32), (1, TY_I64)])
}

struct ValueCalls {
    value: u32,
    make: u32,
    fail: u32,
    peek: u32,
    string: u32,
    number: u32,
}

/// `value(base, len, depth)`: the value that the next bytes write.
fn build_value(deps: &ParseDeps, messages: &Messages, calls: &ValueCalls) -> Vec<u8> {
    const BASE: u32 = 0;
    const LEN: u32 = 1;
    const DEPTH: u32 = 2;
    const AT: u32 = 3;
    const BYTE: u32 = 4;
    const ITEMS: u32 = 5;
    const KEY: u32 = 6;
    const ITEM: u32 = 7;
    const COUNT: u32 = 8;
    // Drops the list or map, and the key, that are being read.
    let error = |c: &mut Code, message: i32, at: Option<u32>| {
        c.i32_const(message);
        match at {
            Some(at) => c.local_get(at),
            None => c.i32_const(-1),
        }
        c.local_get(ITEMS);
        c.local_get(KEY);
        c.call(calls.fail);
        c.op(OP_RETURN);
    };
    // Fails as the function whose result is in `value` failed, when it did.
    let or_return = |c: &mut Code, value: u32| {
        c.local_get(value);
        c.op(OP_I32_EQZ);
        when(c, |c| {
            for made in [ITEMS, KEY] {
                c.local_get(made);
                c.call(deps.json.drop);
            }
            c.i32_const(0);
            c.op(OP_RETURN);
        });
    };
    // Finds the next byte, which is then in `BYTE`, and its place, in `AT`.
    let peek = |c: &mut Code| {
        c.local_get(BASE);
        c.local_get(LEN);
        c.call(calls.peek);
        c.local_set(BYTE);
        load_pos(c);
        c.local_set(AT);
    };
    // Reads the byte in `BYTE`, which has to be `byte`.
    let expect = |c: &mut Code, byte: u8, message: i32| {
        is_byte(c, BYTE, byte);
        c.op(OP_I32_EQZ);
        when(c, |c| error(c, message, Some(AT)));
        set_pos(c, AT, 1);
    };
    // Reads items, each written by `item`, up to the byte `close`.
    let items = |c: &mut Code, close: u8, item: &dyn Fn(&mut Code)| {
        set_pos(c, AT, 1);
        peek(c);
        c.block(TY_VOID);
        is_byte(c, BYTE, close);
        c.br_if(0);
        c.loop_(TY_VOID);
        item(c);
        peek(c);
        is_byte(c, BYTE, close);
        c.br_if(1);
        expect(c, b',', messages.comma_at);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        set_pos(c, AT, 1);
    };
    let read_value = |c: &mut Code| {
        c.local_get(BASE);
        c.local_get(LEN);
        c.local_get(DEPTH);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.call(calls.value);
        c.local_set(ITEM);
        or_return(c, ITEM);
    };
    let make = |c: &mut Code, tag: i32, value: u32| {
        c.i32_const(tag);
        c.local_get(value);
        c.call(calls.make);
        c.op(OP_RETURN);
    };

    let mut c = Code::new();
    c.local_get(DEPTH);
    c.i32_const(crate::json::MAX_DEPTH as i32);
    c.op(OP_I32_GE_S);
    when(&mut c, |c| error(c, messages.too_deep, None));
    peek(&mut c);
    c.local_get(BYTE);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    when(&mut c, |c| error(c, messages.unexpected_end, None));

    is_byte(&mut c, BYTE, b'"');
    when(&mut c, |c| {
        c.local_get(BASE);
        c.local_get(LEN);
        c.call(calls.string);
        c.local_set(ITEM);
        or_return(c, ITEM);
        make(c, 4, ITEM);
    });

    is_byte(&mut c, BYTE, b'-');
    c.local_get(BYTE);
    c.i32_const(i32::from(b'0'));
    c.op(OP_I32_SUB);
    c.i32_const(10);
    c.op(OP_I32_LT_U);
    c.op(OP_I32_OR);
    when(&mut c, |c| {
        c.local_get(BASE);
        c.local_get(LEN);
        c.call(calls.number);
        c.local_tee(ITEM);
        c.op(OP_I32_EQZ);
        when(c, |c| error(c, messages.number_at, Some(AT)));
        c.local_get(ITEM);
        c.op(OP_RETURN);
    });

    is_byte(&mut c, BYTE, b'[');
    when(&mut c, |c| {
        c.i32_const(LK_VAL);
        c.i32_const(4);
        c.call(deps.json.list_alloc);
        c.local_set(ITEMS);
        items(c, b']', &|c| {
            read_value(c);
            c.local_get(ITEMS);
            c.load(OP_I32_LOAD, 2, 8);
            c.local_tee(COUNT);
            c.local_get(ITEMS);
            c.load(OP_I32_LOAD, 2, 12);
            c.op(OP_I32_GE_S);
            when(c, |c| {
                c.local_get(ITEMS);
                c.call(deps.json.list_grow);
            });
            c.local_get(ITEMS);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(COUNT);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_get(ITEM);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(ITEMS);
            c.local_get(COUNT);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 8);
        });
        make(c, 5, ITEMS);
    });

    is_byte(&mut c, BYTE, b'{');
    when(&mut c, |c| {
        c.call(deps.json.map_empty);
        c.local_set(ITEMS);
        items(c, b'}', &|c| {
            peek(c);
            is_byte(c, BYTE, b'"');
            c.op(OP_I32_EQZ);
            when(c, |c| error(c, messages.string_at, Some(AT)));
            c.local_get(BASE);
            c.local_get(LEN);
            c.call(calls.string);
            c.local_set(KEY);
            or_return(c, KEY);
            peek(c);
            expect(c, b':', messages.colon_at);
            read_value(c);
            c.local_get(ITEMS);
            c.local_get(KEY);
            c.local_get(ITEM);
            c.call(deps.json.map_set);
            c.local_set(ITEMS);
            c.i32_const(0);
            c.local_set(KEY);
        });
        make(c, 6, ITEMS);
    });

    // The last four bytes of a word tell it from every other, as its first is known.
    for (word, value) in [("null", None), ("true", Some(1)), ("false", Some(0))] {
        let len = word.len() as i32;
        let (_, end) = word.as_bytes().split_last_chunk::<4>().expect("4 bytes");
        is_byte(&mut c, BYTE, word.as_bytes()[0]);
        c.local_get(AT);
        c.i32_const(len);
        c.op(OP_I32_ADD);
        c.local_get(LEN);
        c.op(OP_I32_LE_U);
        c.op(OP_I32_AND);
        when(&mut c, |c| {
            c.local_get(BASE);
            c.local_get(AT);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD, 0, len as u32 - 4);
            c.i32_const(i32::from_le_bytes(*end));
            c.op(OP_I32_EQ);
            when(c, |c| {
                set_pos(c, AT, len);
                match value {
                    Some(value) => {
                        c.i64_const(value);
                        c.call(deps.json.box_i64);
                        c.local_set(ITEM);
                        make(c, 1, ITEM);
                    }
                    None => {
                        super::runtime::emit_case_without_values(c, deps.json.alloc, ITEM, 0);
                        c.op(OP_RETURN);
                    }
                }
            });
        });
    }
    error(&mut c, messages.unexpected_at, Some(AT));
    c.op(OP_UNREACHABLE);
    c.finish_body(&[(6, TY_I32)])
}

fn build_parse(messages: &Messages, make: u32, fail: u32, peek: u32, value: u32) -> Vec<u8> {
    const TEXT: u32 = 0;
    const BASE: u32 = 1;
    const LEN: u32 = 2;
    const VALUE: u32 = 3;
    let mut c = Code::new();
    c.local_get(TEXT);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(BASE);
    c.local_get(TEXT);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(LEN);
    c.i32_const(SCRATCH_JSON_POS);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 0);

    c.local_get(BASE);
    c.local_get(LEN);
    c.i32_const(0);
    c.call(value);
    c.local_tee(VALUE);
    when(&mut c, |c| {
        c.local_get(BASE);
        c.local_get(LEN);
        c.call(peek);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        when(c, |c| {
            c.i32_const(messages.unexpected_at);
            load_pos(c);
            c.local_get(VALUE);
            c.i32_const(0);
            c.call(fail);
            c.local_set(VALUE);
        });
    });
    // `Ok` has the tag 0, and `Err` the tag 1.
    c.local_get(VALUE);
    c.op(OP_I32_EQZ);
    c.local_get(VALUE);
    c.i32_const(SCRATCH_JSON_ERR);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_get(VALUE);
    c.op(OP_SELECT);
    c.call(make);
    c.finish_body(&[(3, TY_I32)])
}
