//! The case of text by the rules of Unicode: the tables of `case_tables` in the data segment,
//! and the functions that read them, as `aot_c/case.c` does.

use super::encode::*;
use super::text_chars::{add, new_text};
use super::text_ext::{build_utf8_char_len, build_utf8_decode_cp};
use crate::case_tables::{Mapping, SIGMA, Sigma, all};

pub(super) struct CaseDeps {
    pub alloc: u32,
    pub text_ascii: u32,
    pub upper_ascii: u32,
    pub lower_ascii: u32,
}

/// Rows of words in the data segment. Each starts with the first and the last character it
/// is about, and the rows are in the order of the characters.
#[derive(Clone, Copy)]
struct Table {
    addr: i32,
    rows: i32,
    width: i32,
}

impl Table {
    fn new<const N: usize>(data: &mut DataPool, rows: impl Iterator<Item = [u32; N]>) -> Self {
        let words: Vec<u32> = rows.flatten().collect();
        Self {
            rows: (words.len() / N) as i32,
            width: (N * 4) as i32,
            addr: data.add_words(words),
        }
    }

    /// Pushes the row of the character in the local, or 0.
    fn find(self, c: &mut Code, find_row: u32, char: u32) {
        c.i32_const(self.addr);
        c.i32_const(self.rows);
        c.i32_const(self.width);
        c.local_get(char);
        c.call(find_row);
    }
}

/// What one direction reads: `first, last, step, delta`, and `c, c` with three characters.
struct Tables {
    runs: Table,
    several: Table,
}

impl Tables {
    fn new(data: &mut DataPool, map: &Mapping) -> Self {
        let runs = (map.runs.iter()).map(|r| [r.first, r.last, r.step, r.delta as u32]);
        let several = (map.several.iter()).map(|&(from, [a, b, c])| [from, from, a, b, c]);
        Self {
            runs: Table::new(data, runs),
            several: Table::new(data, several),
        }
    }
}

/// Adds the functions with `emit`, and returns `(text, upper: Bool) -> Text`.
pub(super) fn emit_unicode_case(
    deps: CaseDeps,
    data: &mut DataPool,
    mut emit: impl FnMut(Vec<u8>, Vec<u8>, Vec<u8>) -> u32,
) -> u32 {
    let (upper, lower, sigma) = all();
    let mut emit = |params: usize, body| emit(vec![TY_I32; params], vec![TY_I32], body);
    let char_len = emit(1, build_utf8_char_len());
    let decode = emit(1, build_utf8_decode_cp());
    let find_row = emit(4, build_find_row());
    let put = emit(3, build_put());
    let [put_upper, put_lower] = [&upper, &lower].map(|map| {
        let tables = Tables::new(data, map);
        emit(3, build_put_mapped(&tables, find_row, put))
    });
    let ends_word = emit(2, build_ends_word(data, &sigma, find_row, char_len, decode));
    let write = emit(
        3,
        build_write(&Write {
            char_len,
            decode,
            put,
            put_upper,
            put_lower,
            ends_word,
        }),
    );
    emit(2, build_unicode_case(&deps, write))
}

/// `(table, rows, width, char) -> row`, the row whose range holds the character, or 0.
fn build_find_row() -> Vec<u8> {
    const TABLE: u32 = 0;
    const ROWS: u32 = 1;
    const WIDTH: u32 = 2;
    const CHAR: u32 = 3;
    const HALF: u32 = 4;
    const ROW: u32 = 5;
    let mut c = Code::new();
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(ROWS);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(TABLE);
    c.local_get(ROWS);
    c.i32_const(1);
    c.op(OP_I32_SHR_U);
    c.local_tee(HALF);
    c.local_get(WIDTH);
    c.op(OP_I32_MUL);
    c.op(OP_I32_ADD);
    c.local_set(ROW);

    c.local_get(CHAR);
    c.local_get(ROW);
    c.load(OP_I32_LOAD, 2, 0);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(HALF);
    c.local_set(ROWS);
    c.br(1);
    c.op(OP_END);

    c.local_get(CHAR);
    c.local_get(ROW);
    c.load(OP_I32_LOAD, 2, 4);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.local_get(ROW);
    c.local_get(WIDTH);
    c.op(OP_I32_ADD);
    c.local_set(TABLE);
    c.local_get(ROWS);
    c.local_get(HALF);
    c.op(OP_I32_SUB);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(ROWS);
    c.br(1);
    c.op(OP_END);
    c.local_get(ROW);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(0);
    c.finish_body(&[(2, TY_I32)])
}

/// `(text, used, char) -> used`. Writes the character after the `used` bytes that the text
/// has, unless `text` is 0, and returns how many bytes it has then.
fn build_put() -> Vec<u8> {
    const TEXT: u32 = 0;
    const USED: u32 = 1;
    const CHAR: u32 = 2;
    let mut c = Code::new();
    // Neither the length nor the size of the text goes over 31 bits.
    c.local_get(USED);
    c.i32_const(0x7fff_ff00);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    // The first character that needs more bytes, the bits of the first byte, and how many
    // bytes follow it.
    let widths = [
        (0x80, 0, 0),
        (0x800, 0xc0, 1),
        (0x1_0000, 0xe0, 2),
        (0, 0xf0, 3),
    ];
    for (below, lead, more) in widths {
        if below != 0 {
            c.local_get(CHAR);
            c.i32_const(below);
            c.op(OP_I32_LT_U);
            c.if_(TY_VOID);
        }
        c.local_get(TEXT);
        c.if_(TY_VOID);
        for i in 0..=more {
            c.local_get(TEXT);
            c.local_get(USED);
            c.op(OP_I32_ADD);
            c.local_get(CHAR);
            c.i32_const(6 * (more - i));
            c.op(OP_I32_SHR_U);
            if i > 0 {
                c.i32_const(0x3f);
                c.op(OP_I32_AND);
            }
            c.i32_const(if i == 0 { lead } else { 0x80 });
            c.op(OP_I32_OR);
            c.store(OP_I32_STORE8, 0, 12 + i as u32);
        }
        c.op(OP_END);
        c.local_get(USED);
        c.i32_const(more + 1);
        c.op(OP_I32_ADD);
        if below != 0 {
            c.op(OP_RETURN);
            c.op(OP_END);
        }
    }
    c.finish_body(&[])
}

/// `(text, used, char) -> used`, which puts what the character becomes.
fn build_put_mapped(tables: &Tables, find_row: u32, put: u32) -> Vec<u8> {
    const TEXT: u32 = 0;
    const USED: u32 = 1;
    const CHAR: u32 = 2;
    const ROW: u32 = 3;
    let mut c = Code::new();
    tables.runs.find(&mut c, find_row, CHAR);
    c.local_tee(ROW);
    c.if_(TY_VOID);
    c.local_get(CHAR);
    c.local_get(ROW);
    c.load(OP_I32_LOAD, 2, 0);
    c.op(OP_I32_SUB);
    c.local_get(ROW);
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I32_REM_U);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(TEXT);
    c.local_get(USED);
    c.local_get(CHAR);
    c.local_get(ROW);
    c.load(OP_I32_LOAD, 2, 12);
    c.op(OP_I32_ADD);
    c.call(put);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.op(OP_END);

    tables.several.find(&mut c, find_row, CHAR);
    c.local_tee(ROW);
    c.if_(TY_VOID);
    for offset in [8, 12, 16] {
        // The third is 0 where there are two.
        c.local_get(ROW);
        c.load(OP_I32_LOAD, 2, offset);
        c.if_(TY_VOID);
        c.local_get(TEXT);
        c.local_get(USED);
        c.local_get(ROW);
        c.load(OP_I32_LOAD, 2, offset);
        c.call(put);
        c.local_set(USED);
        c.op(OP_END);
    }
    c.local_get(USED);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(TEXT);
    c.local_get(USED);
    c.local_get(CHAR);
    c.call(put);
    c.finish_body(&[(1, TY_I32)])
}

/// `(text, at) -> Bool`, whether the capital sigma at the offset ends a word: the nearest
/// character before it that is not ignorable has case, and the nearest after it has none.
fn build_ends_word(
    data: &mut DataPool,
    sigma: &Sigma,
    find_row: u32,
    char_len: u32,
    decode: u32,
) -> Vec<u8> {
    const TEXT: u32 = 0;
    const SIGMA_AT: u32 = 1;
    const AT: u32 = 2;
    const CHAR: u32 = 3;
    let [ignorable, cased] = [&sigma.ignorable, &sigma.cased]
        .map(|ranges| Table::new(data, ranges.iter().map(|&(first, last)| [first, last])));
    let load_char = |c: &mut Code| {
        c.local_get(TEXT);
        c.local_get(AT);
        c.op(OP_I32_ADD);
        c.i32_const(12);
        c.op(OP_I32_ADD);
        c.call(decode);
        c.local_set(CHAR);
    };
    let load_byte = |c: &mut Code| {
        c.local_get(TEXT);
        c.local_get(AT);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 12);
    };
    let mut c = Code::new();
    c.local_get(SIGMA_AT);
    c.local_set(AT);
    c.loop_(TY_VOID);
    c.local_get(AT);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.loop_(TY_VOID);
    add(&mut c, AT, -1);
    load_byte(&mut c);
    c.i32_const(0xc0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_EQ);
    c.br_if(0);
    c.op(OP_END);
    load_char(&mut c);
    ignorable.find(&mut c, find_row, CHAR);
    c.br_if(0);
    c.op(OP_END);
    cased.find(&mut c, find_row, CHAR);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(SIGMA_AT);
    c.i32_const(SIGMA.len_utf8() as i32);
    c.op(OP_I32_ADD);
    c.local_set(AT);
    c.loop_(TY_VOID);
    c.local_get(AT);
    c.local_get(TEXT);
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    load_char(&mut c);
    ignorable.find(&mut c, find_row, CHAR);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    cased.find(&mut c, find_row, CHAR);
    c.op(OP_I32_EQZ);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(AT);
    load_byte(&mut c);
    c.call(char_len);
    c.op(OP_I32_ADD);
    c.local_set(AT);
    c.br(1);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(1);
    c.finish_body(&[(2, TY_I32)])
}

struct Write {
    char_len: u32,
    decode: u32,
    put: u32,
    put_upper: u32,
    put_lower: u32,
    ends_word: u32,
}

/// `(text, out, upper: Bool) -> used`. Writes the text in the other case to `out`, unless
/// that is 0, and returns how many bytes it takes.
fn build_write(call: &Write) -> Vec<u8> {
    const TEXT: u32 = 0;
    const OUT: u32 = 1;
    const UPPER: u32 = 2;
    const USED: u32 = 3;
    const AT: u32 = 4;
    const CHAR: u32 = 5;
    const PTR: u32 = 6;
    let mut c = Code::new();
    let put = |c: &mut Code, function: u32, char: &dyn Fn(&mut Code)| {
        c.local_get(OUT);
        c.local_get(USED);
        char(c);
        c.call(function);
        c.local_set(USED);
    };
    let same = |c: &mut Code| c.local_get(CHAR);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(AT);
    c.local_get(TEXT);
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(TEXT);
    c.local_get(AT);
    c.op(OP_I32_ADD);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_tee(PTR);
    c.call(call.decode);
    c.local_tee(CHAR);
    c.i32_const(0x80);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    put(&mut c, call.put, &|c| {
        // The two cases of an ASCII letter are 32 apart.
        c.local_get(CHAR);
        c.local_get(CHAR);
        c.i32_const('a' as i32);
        c.i32_const('A' as i32);
        c.local_get(UPPER);
        c.op(OP_SELECT);
        c.op(OP_I32_SUB);
        c.i32_const(26);
        c.op(OP_I32_LT_U);
        c.i32_const(5);
        c.op(OP_I32_SHL);
        c.op(OP_I32_XOR);
    });
    c.op(OP_ELSE);
    c.local_get(UPPER);
    c.if_(TY_VOID);
    put(&mut c, call.put_upper, &same);
    c.op(OP_ELSE);
    c.local_get(CHAR);
    c.i32_const(SIGMA as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    put(&mut c, call.put, &|c| {
        c.i32_const('ς' as i32);
        c.i32_const('σ' as i32);
        c.local_get(TEXT);
        c.local_get(AT);
        c.call(call.ends_word);
        c.op(OP_SELECT);
    });
    c.op(OP_ELSE);
    put(&mut c, call.put_lower, &same);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(AT);
    c.local_get(PTR);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.call(call.char_len);
    c.op(OP_I32_ADD);
    c.local_set(AT);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(USED);
    c.finish_body(&[(4, TY_I32)])
}

/// `(text, upper: Bool) -> Text`.
fn build_unicode_case(deps: &CaseDeps, write: u32) -> Vec<u8> {
    const TEXT: u32 = 0;
    const UPPER: u32 = 1;
    const LEN: u32 = 2;
    const OUT: u32 = 3;
    let mut c = Code::new();
    c.local_get(TEXT);
    c.call(deps.text_ascii);
    c.if_(TY_VOID);
    c.local_get(UPPER);
    c.if_(TY_I32);
    c.local_get(TEXT);
    c.call(deps.upper_ascii);
    c.op(OP_ELSE);
    c.local_get(TEXT);
    c.call(deps.lower_ascii);
    c.op(OP_END);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(TEXT);
    c.i32_const(0);
    c.local_get(UPPER);
    c.call(write);
    c.local_set(LEN);
    new_text(&mut c, deps.alloc, LEN, OUT);
    c.local_get(TEXT);
    c.local_get(OUT);
    c.local_get(UPPER);
    c.call(write);
    c.op(OP_DROP);
    c.local_get(OUT);
    c.finish_body(&[(2, TY_I32)])
}
