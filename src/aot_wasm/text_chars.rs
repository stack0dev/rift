//! Texts by character: whether a text is ASCII, its length, and its slices. In a text that is
//! ASCII, a position is an offset, so nothing before it is read.

use super::encode::*;

/// Adds `n` to a local.
pub(super) fn add(c: &mut Code, local: u32, n: i32) {
    c.local_get(local);
    c.i32_const(n);
    c.op(OP_I32_ADD);
    c.local_set(local);
}

/// Makes a text of `len` bytes in the local `out`. The caller writes the bytes.
pub(super) fn new_text(c: &mut Code, alloc: u32, len: u32, out: u32) {
    c.local_get(len);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.call(alloc);
    c.local_tee(out);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(out);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(out);
    c.local_get(len);
    c.store(OP_I32_STORE, 2, 8);
}

/// Loads the byte of the text at the offset.
fn load_byte(c: &mut Code, text: u32, at: u32) {
    c.local_get(text);
    c.local_get(at);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
}

/// Tests whether the byte on top is not the first of a character.
fn continues(c: &mut Code) {
    c.i32_const(0xc0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_EQ);
}

/// `(text) -> Bool`. The first call reads the bytes and keeps the answer in the text.
pub(super) fn build_text_ascii() -> Vec<u8> {
    const TEXT: u32 = 0;
    const STATE: u32 = 1;
    const LEN: u32 = 2;
    const AT: u32 = 3;
    let mut c = Code::new();
    c.local_get(TEXT);
    c.load(OP_I32_LOAD8_U, 0, TEXT_STATE);
    c.local_tee(STATE);
    c.i32_const(TEXT_NEW);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(TEXT);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(LEN);
    c.i32_const(TEXT_WIDE);
    c.local_set(STATE);
    c.block(TY_VOID);
    // Eight bytes at a time, then the rest.
    for step in [8, 1] {
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(LEN);
        c.local_get(AT);
        c.op(OP_I32_SUB);
        c.i32_const(step);
        c.op(OP_I32_LT_U);
        c.br_if(1);
        if step == 8 {
            c.local_get(TEXT);
            c.local_get(AT);
            c.op(OP_I32_ADD);
            c.load(OP_I64_LOAD, 0, 12);
            c.i64_const(0x8080_8080_8080_8080_u64 as i64);
            c.op(OP_I64_AND);
            c.i64_const(0);
            c.op(OP_I64_NE);
        } else {
            load_byte(&mut c, TEXT, AT);
            c.i32_const(0x80);
            c.op(OP_I32_GE_U);
        }
        c.br_if(2);
        add(&mut c, AT, step);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.i32_const(TEXT_ASCII);
    c.local_set(STATE);
    c.op(OP_END);
    c.local_get(TEXT);
    c.local_get(STATE);
    c.store(OP_I32_STORE8, 0, TEXT_STATE);
    c.op(OP_END);
    c.local_get(STATE);
    c.i32_const(TEXT_ASCII);
    c.op(OP_I32_EQ);
    c.finish_body(&[(3, TY_I32)])
}

/// `(text) -> I64`, the number of characters.
pub(super) fn build_text_length(text_ascii: u32) -> Vec<u8> {
    const TEXT: u32 = 0;
    const LEN: u32 = 1;
    const AT: u32 = 2;
    const COUNT: u32 = 3;
    const WORD: u32 = 4;
    let mut c = Code::new();
    c.local_get(TEXT);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(LEN);
    c.local_set(COUNT);
    c.local_get(TEXT);
    c.call(text_ascii);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    // Takes away the bytes that continue a character.
    for step in [8, 1] {
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(LEN);
        c.local_get(AT);
        c.op(OP_I32_SUB);
        c.i32_const(step);
        c.op(OP_I32_LT_U);
        c.br_if(1);
        c.local_get(COUNT);
        if step == 8 {
            // Such a byte has its top bit set and the next one clear.
            c.local_get(TEXT);
            c.local_get(AT);
            c.op(OP_I32_ADD);
            c.load(OP_I64_LOAD, 0, 12);
            c.local_tee(WORD);
            c.local_get(WORD);
            c.i64_const(-1);
            c.op(OP_I64_XOR);
            c.i64_const(1);
            c.op(OP_I64_SHL);
            c.op(OP_I64_AND);
            c.i64_const(0x8080_8080_8080_8080_u64 as i64);
            c.op(OP_I64_AND);
            c.op(OP_I64_POPCNT);
            c.op(OP_I32_WRAP_I64);
        } else {
            load_byte(&mut c, TEXT, AT);
            continues(&mut c);
        }
        c.op(OP_I32_SUB);
        c.local_set(COUNT);
        add(&mut c, AT, step);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(COUNT);
    c.op(OP_I64_EXTEND_I32_U);
    c.finish_body(&[(3, TY_I32), (1, TY_I64)])
}

/// `(text, start: I64, end: I64) -> Text`, by characters.
pub(super) fn build_text_slice(alloc: u32, memcpy: u32, text_ascii: u32) -> Vec<u8> {
    const TEXT: u32 = 0;
    const START: u32 = 1;
    const END: u32 = 2;
    const LEN: u32 = 3;
    /// The offset where the slice starts, and the one where it ends.
    const FROM: u32 = 4;
    const TO: u32 = 5;
    /// The characters still to pass.
    const LEFT: u32 = 6;
    const OUT: u32 = 7;
    let mut c = Code::new();
    // A text has at most as many characters as bytes, so after this test the bounds fit in
    // 32 bits.
    c.local_get(TEXT);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(LEN);
    c.local_get(START);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(END);
    c.local_get(START);
    c.op(OP_I64_LT_S);
    c.op(OP_I32_OR);
    c.local_get(END);
    c.local_get(LEN);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);

    c.local_get(TEXT);
    c.call(text_ascii);
    c.if_(TY_VOID);
    for (bound, at) in [(START, FROM), (END, TO)] {
        c.local_get(bound);
        c.op(OP_I32_WRAP_I64);
        c.local_set(at);
    }
    c.op(OP_ELSE);
    c.local_get(START);
    c.op(OP_I32_WRAP_I64);
    c.local_set(LEFT);
    pass_characters(&mut c, TEXT, LEN, FROM, LEFT);
    c.local_get(FROM);
    c.local_set(TO);
    c.local_get(END);
    c.local_get(START);
    c.op(OP_I64_SUB);
    c.op(OP_I32_WRAP_I64);
    c.local_set(LEFT);
    pass_characters(&mut c, TEXT, LEN, TO, LEFT);
    c.op(OP_END);

    c.local_get(TO);
    c.local_get(FROM);
    c.op(OP_I32_SUB);
    c.local_set(LEN);
    new_text(&mut c, alloc, LEN, OUT);
    c.local_get(OUT);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(TEXT);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(FROM);
    c.op(OP_I32_ADD);
    c.local_get(LEN);
    c.call(memcpy);
    c.local_get(OUT);
    c.finish_body(&[(5, TY_I32)])
}

/// Moves the offset `at` over `left` characters, and stops the program at the end of the text.
fn pass_characters(c: &mut Code, text: u32, len: u32, at: u32, left: u32) {
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(left);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(at);
    c.local_get(len);
    c.op(OP_I32_GE_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    add(c, at, 1);
    c.local_get(at);
    c.local_get(len);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    load_byte(c, text, at);
    continues(c);
    c.br_if(0);
    c.op(OP_END);
    c.op(OP_END);
    add(c, left, -1);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
}
