//! `sha256` (FIPS 180-4) and `hmac_sha256` (RFC 2104). A program has one thread and neither
//! function runs inside itself, so the state is at fixed addresses of the scratch area.

use super::encode::*;
use super::text_chars::add;
use crate::crypto::own::Sha256;

/// The bytes of a block, and of a digest.
const BLOCK: i32 = 64;
const DIGEST: i32 = 32;

/// The three parts of the scratch area: the state, the last one or two blocks of a message with
/// their padding, and the block that `hmac_sha256` makes from its key.
const STATE: i32 = SCRATCH_SHA256;
const LAST: i32 = STATE + DIGEST;
const KEY: i32 = LAST + 2 * BLOCK;

const _: () = assert!(KEY + BLOCK <= CALL_STACK_BASE);

/// Sets the state to that of an empty message.
fn start(c: &mut Code) {
    for (i, word) in Sha256::INITIAL_STATE.into_iter().enumerate() {
        c.i32_const(STATE + 4 * i as i32);
        c.i32_const(word as i32);
        c.store(OP_I32_STORE, 2, 0);
    }
}

/// Leaves the exclusive or of the word rotated to the right by each count of `rotated`, and
/// shifted to the right by `shifted`.
fn mixed(c: &mut Code, word: u32, rotated: &[i32], shifted: Option<i32>) {
    let turns = rotated.iter().map(|&n| (OP_I32_ROTR, n));
    for (i, (op, n)) in turns.chain(shifted.map(|n| (OP_I32_SHR_U, n))).enumerate() {
        c.local_get(word);
        c.i32_const(n);
        c.op(op);
        if i > 0 {
            c.op(OP_I32_XOR);
        }
    }
}

/// Reverses the bytes of the word in the local and leaves the result.
fn swapped(c: &mut Code, word: u32) {
    for (turn, mask) in [(8, 0xff00_ff00_u32), (24, 0x00ff_00ff)] {
        c.local_get(word);
        c.i32_const(turn);
        c.op(OP_I32_ROTR);
        c.i32_const(mask as i32);
        c.op(OP_I32_AND);
    }
    c.op(OP_I32_OR);
}

/// `(data, blocks)`. Adds `blocks` blocks at `data` to the state.
pub(super) fn build_blocks(constants: i32) -> Vec<u8> {
    const DATA: u32 = 0;
    const LEFT: u32 = 1;
    const TEMP: u32 = 2;
    /// The address of the constants of the next 16 rounds.
    const ROUND: u32 = 3;
    /// The eight working variables, then the last 16 words of the message schedule.
    const VARS: u32 = 4;
    const WORDS: u32 = 12;
    let word = |i: u32| WORDS + i % 16;
    let mut c = Code::new();
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(LEFT);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    for i in 0..8 {
        c.i32_const(STATE);
        c.load(OP_I32_LOAD, 2, 4 * i);
        c.local_set(VARS + i);
    }
    for i in 0..16 {
        c.local_get(DATA);
        c.load(OP_I32_LOAD, 0, 4 * i);
        c.local_set(TEMP);
        swapped(&mut c, TEMP);
        c.local_set(word(i));
    }
    c.i32_const(constants);
    c.local_set(ROUND);

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    for i in 0..16 {
        // The variables move one place each round, so their names move and their values stay.
        let [a, b, third, d, e, f, g, h] = std::array::from_fn(|v| VARS + (v as u32 + 16 - i) % 8);
        c.local_get(h);
        mixed(&mut c, e, &[6, 11, 25], None);
        c.op(OP_I32_ADD);
        // Each bit of `f` where `e` has a 1, and of `g` where it has a 0.
        c.local_get(f);
        c.local_get(g);
        c.op(OP_I32_XOR);
        c.local_get(e);
        c.op(OP_I32_AND);
        c.local_get(g);
        c.op(OP_I32_XOR);
        c.op(OP_I32_ADD);
        c.local_get(ROUND);
        c.load(OP_I32_LOAD, 2, 4 * i);
        c.op(OP_I32_ADD);
        c.local_get(word(i));
        c.op(OP_I32_ADD);
        c.local_tee(TEMP);
        c.local_get(d);
        c.op(OP_I32_ADD);
        c.local_set(d);
        c.local_get(TEMP);
        mixed(&mut c, a, &[2, 13, 22], None);
        c.op(OP_I32_ADD);
        // Each bit that two or three of the first three variables have.
        c.local_get(a);
        c.local_get(b);
        c.op(OP_I32_OR);
        c.local_get(third);
        c.op(OP_I32_AND);
        c.local_get(a);
        c.local_get(b);
        c.op(OP_I32_AND);
        c.op(OP_I32_OR);
        c.op(OP_I32_ADD);
        c.local_set(h);
    }
    c.local_get(ROUND);
    c.i32_const(constants + 4 * 48);
    c.op(OP_I32_EQ);
    c.br_if(1);
    for i in 0..16 {
        c.local_get(word(i));
        mixed(&mut c, word(i + 1), &[7, 18], Some(3));
        c.op(OP_I32_ADD);
        c.local_get(word(i + 9));
        c.op(OP_I32_ADD);
        mixed(&mut c, word(i + 14), &[17, 19], Some(10));
        c.op(OP_I32_ADD);
        c.local_set(word(i));
    }
    add(&mut c, ROUND, 4 * 16);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    for i in 0..8 {
        c.i32_const(STATE);
        c.i32_const(STATE);
        c.load(OP_I32_LOAD, 2, 4 * i);
        c.local_get(VARS + i);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 4 * i);
    }
    add(&mut c, DATA, BLOCK);
    add(&mut c, LEFT, -1);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.finish_body(&[(2 + 8 + 16, TY_I32)])
}

/// `(data, len, before, out)`. Adds the last `len` bytes of a message, of which `before` bytes,
/// whole blocks, are in the state already, and writes the digest at `out`. `out` may be `data`.
pub(super) fn build_finish(blocks: u32, memcpy: u32) -> Vec<u8> {
    const DATA: u32 = 0;
    const LEN: u32 = 1;
    const BEFORE: u32 = 2;
    const OUT: u32 = 3;
    /// The bytes after the last whole block, and the blocks that hold them with their padding.
    const REST: u32 = 4;
    const COUNT: u32 = 5;
    const TEMP: u32 = 6;
    const BITS: u32 = 7;
    let mut c = Code::new();
    c.local_get(BEFORE);
    c.op(OP_I64_EXTEND_I32_U);
    c.local_get(LEN);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(OP_I64_ADD);
    c.i64_const(3);
    c.op(OP_I64_SHL);
    c.local_set(BITS);
    c.local_get(DATA);
    c.local_get(LEN);
    c.i32_const(6);
    c.op(OP_I32_SHR_U);
    c.call(blocks);
    c.local_get(LEN);
    c.i32_const(BLOCK - 1);
    c.op(OP_I32_AND);
    c.local_set(REST);
    zero(&mut c, LAST, 2 * BLOCK);
    c.i32_const(LAST);
    c.local_get(DATA);
    c.local_get(LEN);
    c.op(OP_I32_ADD);
    c.local_get(REST);
    c.op(OP_I32_SUB);
    c.local_get(REST);
    c.call(memcpy);
    c.local_get(REST);
    c.i32_const(0x80);
    c.store(OP_I32_STORE8, 0, LAST as u32);
    // The length needs 8 bytes after the byte 0x80.
    c.i32_const(1);
    c.local_get(REST);
    c.i32_const(BLOCK - 9);
    c.op(OP_I32_GT_U);
    c.op(OP_I32_ADD);
    c.local_set(COUNT);
    for (shift, at) in [(32, 8), (0, 4)] {
        c.local_get(BITS);
        c.i64_const(shift);
        c.op(OP_I64_SHR_U);
        c.op(OP_I32_WRAP_I64);
        c.local_set(TEMP);
        c.local_get(COUNT);
        c.i32_const(6);
        c.op(OP_I32_SHL);
        swapped(&mut c, TEMP);
        c.store(OP_I32_STORE, 2, (LAST - at) as u32);
    }
    c.i32_const(LAST);
    c.local_get(COUNT);
    c.call(blocks);
    for i in 0..8 {
        c.i32_const(STATE);
        c.load(OP_I32_LOAD, 2, 4 * i);
        c.local_set(TEMP);
        c.local_get(OUT);
        swapped(&mut c, TEMP);
        c.store(OP_I32_STORE, 0, 4 * i);
    }
    c.finish_body(&[(3, TY_I32), (1, TY_I64)])
}

/// Writes zeros to `len` bytes, a multiple of 8, at the address.
fn zero(c: &mut Code, at: i32, len: i32) {
    for offset in (0..len).step_by(8) {
        c.i32_const(at + offset);
        c.i64_const(0);
        c.store(OP_I64_STORE, 3, 0);
    }
}

/// Makes the `Bytes` of a digest in the local `out`, with its bytes not written.
fn new_digest(c: &mut Code, bytes_alloc: u32, out: u32) {
    c.i32_const(DIGEST);
    c.call(bytes_alloc);
    c.local_tee(out);
    c.i32_const(DIGEST);
    c.store(OP_I32_STORE, 2, 8);
}

/// Loads the address of the bytes of a `Bytes`, then their number.
fn data_and_len(c: &mut Code, bytes: u32) {
    c.local_get(bytes);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(bytes);
    c.load(OP_I32_LOAD, 2, 8);
}

/// `(bytes) -> Bytes`.
pub(super) fn build_sha256(bytes_alloc: u32, finish: u32) -> Vec<u8> {
    const BYTES: u32 = 0;
    const OUT: u32 = 1;
    let mut c = Code::new();
    new_digest(&mut c, bytes_alloc, OUT);
    start(&mut c);
    data_and_len(&mut c, BYTES);
    c.i32_const(0);
    c.local_get(OUT);
    c.load(OP_I32_LOAD, 2, 20);
    c.call(finish);
    c.local_get(OUT);
    c.finish_body(&[(1, TY_I32)])
}

/// `(key, data) -> Bytes`.
pub(super) fn build_hmac_sha256(
    bytes_alloc: u32,
    memcpy: u32,
    blocks: u32,
    finish: u32,
) -> Vec<u8> {
    const SECRET: u32 = 0;
    const DATA: u32 = 1;
    const OUT: u32 = 2;
    const DIGEST_AT: u32 = 3;
    const INNER: i64 = 0x3636_3636_3636_3636;
    const OUTER: i64 = 0x5c5c_5c5c_5c5c_5c5c;
    let mut c = Code::new();
    new_digest(&mut c, bytes_alloc, OUT);
    c.local_get(OUT);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(DIGEST_AT);

    // A key longer than a block is its digest, and a shorter one ends in zeros.
    zero(&mut c, KEY, BLOCK);
    c.local_get(SECRET);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(BLOCK);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    start(&mut c);
    data_and_len(&mut c, SECRET);
    c.i32_const(0);
    c.i32_const(KEY);
    c.call(finish);
    c.op(OP_ELSE);
    c.i32_const(KEY);
    data_and_len(&mut c, SECRET);
    c.call(memcpy);
    c.op(OP_END);

    // The digest of the data after the key with one pad, then of that digest after the key with
    // the other.
    for (pad, inner) in [(INNER, true), (INNER ^ OUTER, false)] {
        for offset in (0..BLOCK).step_by(8) {
            c.i32_const(KEY + offset);
            c.i32_const(KEY + offset);
            c.load(OP_I64_LOAD, 3, 0);
            c.i64_const(pad);
            c.op(OP_I64_XOR);
            c.store(OP_I64_STORE, 3, 0);
        }
        start(&mut c);
        c.i32_const(KEY);
        c.i32_const(1);
        c.call(blocks);
        if inner {
            data_and_len(&mut c, DATA);
        } else {
            c.local_get(DIGEST_AT);
            c.i32_const(DIGEST);
        }
        c.i32_const(BLOCK);
        c.local_get(DIGEST_AT);
        c.call(finish);
    }
    // The key does not stay in the scratch area.
    zero(&mut c, KEY, BLOCK);
    c.local_get(OUT);
    c.finish_body(&[(2, TY_I32)])
}
