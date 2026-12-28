//! Extended pure-Wasm text and byte-codec runtime helpers emitted on demand:
//! `text_find`, `text_find_last`, `text_trim`, `text_trim_set`, `text_replace`,
//! `text_equal_ignore_ascii_case`, `text_codes`, `text_of_codes`,
//! `text_of_bytes`, `text_of_bytes_lossy`, `percent_decode`, and `base64_encode`.

use super::encode::*;

pub struct TextExtDeps {
    pub alloc: u32,
    pub drop: u32,
    pub memcpy: u32,
    pub box_i64: u32,
    pub list_alloc: u32,
    pub bytes_alloc: u32,
}

pub struct TextExtHelpers {
    pub text_find: u32,
    pub text_trim: u32,
    pub text_trim_set: u32,
    pub text_replace: u32,
    pub text_equal_ignore_ascii_case: u32,
    pub text_codes: u32,
    pub text_of_codes: u32,
    pub text_of_bytes: u32,
    pub text_of_bytes_lossy: u32,
    pub percent_decode: u32,
    pub base64_encode: u32,
}

struct ExtEmitter<'a> {
    types: &'a mut TypePool,
    func_types: &'a mut Vec<u32>,
    func_bodies: &'a mut Vec<Vec<u8>>,
    next_fn_idx: &'a mut u32,
}

impl<'a> ExtEmitter<'a> {
    fn add(&mut self, params: Vec<u8>, results: Vec<u8>, body: Vec<u8>) -> u32 {
        let ty_idx = self.types.intern(params, results);
        self.func_types.push(ty_idx);
        self.func_bodies.push(body);
        let idx = *self.next_fn_idx;
        *self.next_fn_idx += 1;
        idx
    }
}

pub fn emit_text_ext_helpers(
    deps: TextExtDeps,
    types: &mut TypePool,
    func_types: &mut Vec<u32>,
    func_bodies: &mut Vec<Vec<u8>>,
    next_fn_idx: &mut u32,
) -> TextExtHelpers {
    let mut e = ExtEmitter {
        types,
        func_types,
        func_bodies,
        next_fn_idx,
    };

    let alloc_text = e.add(vec![TY_I32], vec![TY_I32], build_alloc_text(deps.alloc));
    let make_some = e.add(vec![TY_I32], vec![TY_I32], build_make_some(deps.alloc));
    let make_none = e.add(vec![], vec![TY_I32], build_make_none(deps.alloc));
    let mem_eq = e.add(vec![TY_I32, TY_I32, TY_I32], vec![TY_I32], build_mem_eq());
    let utf8_char_len = e.add(vec![TY_I32], vec![TY_I32], build_utf8_char_len());
    let utf8_decode_cp = e.add(vec![TY_I32], vec![TY_I32], build_utf8_decode_cp());
    let utf8_valid_len = e.add(vec![TY_I32, TY_I32], vec![TY_I32], build_utf8_valid_len());
    let utf8_invalid_subpart = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_utf8_invalid_subpart(),
    );
    let is_whitespace = e.add(vec![TY_I32], vec![TY_I32], build_is_whitespace());
    let set_has_cp = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_set_has_cp(utf8_char_len, utf8_decode_cp),
    );
    let hex_val = e.add(vec![TY_I32], vec![TY_I32], build_hex_val());
    let b64_char = e.add(vec![TY_I32], vec![TY_I32], build_b64_char());

    let text_equal_ignore_ascii_case = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_text_equal_ignore_ascii_case(),
    );
    let text_find = e.add(
        vec![TY_I32, TY_I32, TY_I32],
        vec![TY_I32],
        build_text_find(deps.box_i64, make_some, make_none, mem_eq, utf8_char_len),
    );
    let text_trim = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_text_trim(
            alloc_text,
            deps.memcpy,
            utf8_char_len,
            utf8_decode_cp,
            is_whitespace,
        ),
    );
    let text_trim_set = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_text_trim_set(
            alloc_text,
            deps.memcpy,
            utf8_char_len,
            utf8_decode_cp,
            set_has_cp,
        ),
    );
    let text_replace = e.add(
        vec![TY_I32, TY_I32, TY_I32],
        vec![TY_I32],
        build_text_replace(alloc_text, deps.memcpy, mem_eq),
    );
    let text_codes = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_text_codes(deps.list_alloc, utf8_char_len, utf8_decode_cp),
    );
    let text_of_codes = e.add(vec![TY_I32], vec![TY_I32], build_text_of_codes(alloc_text));
    let text_of_bytes = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_text_of_bytes(
            alloc_text,
            deps.memcpy,
            make_some,
            make_none,
            utf8_valid_len,
        ),
    );
    let text_of_bytes_lossy = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_text_of_bytes_lossy(
            alloc_text,
            deps.memcpy,
            utf8_valid_len,
            utf8_invalid_subpart,
        ),
    );
    let percent_decode = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_percent_decode(deps.bytes_alloc, deps.drop, make_some, make_none, hex_val),
    );
    let base64_encode = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_base64_encode(alloc_text, b64_char),
    );

    TextExtHelpers {
        text_find,
        text_trim,
        text_trim_set,
        text_replace,
        text_equal_ignore_ascii_case,
        text_codes,
        text_of_codes,
        text_of_bytes,
        text_of_bytes_lossy,
        percent_decode,
        base64_encode,
    }
}

fn build_alloc_text(alloc_idx: u32) -> Vec<u8> {
    // param 0: byte_len -> i32 (Text ptr)
    // local 1: ptr
    let mut c = Code::new();
    // Guard `byte_len + 12` against signed/unsigned i32 overflow.
    c.local_get(0);
    c.i32_const(0x7FFF_FFE0);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(1);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(1);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(1);
    c.local_get(0);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.finish_body(&[(1, TY_I32)])
}

fn build_make_some(alloc_idx: u32) -> Vec<u8> {
    // param 0: field0_ptr -> i32 (Option.Some)
    // local 1: ptr
    let mut c = Code::new();
    c.i32_const(20);
    c.call(alloc_idx);
    c.local_tee(1);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(1);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(1);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(1);
    c.local_get(0);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(1);
    c.finish_body(&[(1, TY_I32)])
}

fn build_make_none(alloc_idx: u32) -> Vec<u8> {
    // () -> i32 (Option.None)
    // local 0: ptr
    let mut c = Code::new();
    c.i32_const(16);
    c.call(alloc_idx);
    c.local_tee(0);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(0);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(0);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(0);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(0);
    c.finish_body(&[(1, TY_I32)])
}

fn build_mem_eq() -> Vec<u8> {
    // params: 0: a, 1: b, 2: len -> i32 (0/1)
    // local: 3: i
    let mut c = Code::new();
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(1);
    c.finish_body(&[(1, TY_I32)])
}

pub(super) fn build_utf8_char_len() -> Vec<u8> {
    // param 0: lead byte (u8) -> i32 (1..=4)
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(0x80);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(0xE0);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(2);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(0xF0);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(3);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(4);
    c.finish_body(&[])
}

pub(super) fn build_utf8_decode_cp() -> Vec<u8> {
    // param 0: ptr to valid UTF-8 scalar -> i32 (Unicode scalar value)
    // local 1: b0
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(1);
    c.i32_const(0x80);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(1);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(1);
    c.i32_const(0xE0);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(1);
    c.i32_const(0x1F);
    c.op(OP_I32_AND);
    c.i32_const(6);
    c.op(OP_I32_SHL);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(1);
    c.i32_const(0xF0);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(1);
    c.i32_const(0x0F);
    c.op(OP_I32_AND);
    c.i32_const(12);
    c.op(OP_I32_SHL);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.i32_const(6);
    c.op(OP_I32_SHL);
    c.op(OP_I32_OR);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 2);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.op(OP_RETURN);
    c.op(OP_END);

    // 4-byte sequence
    c.local_get(1);
    c.i32_const(0x07);
    c.op(OP_I32_AND);
    c.i32_const(18);
    c.op(OP_I32_SHL);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.i32_const(12);
    c.op(OP_I32_SHL);
    c.op(OP_I32_OR);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 2);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.i32_const(6);
    c.op(OP_I32_SHL);
    c.op(OP_I32_OR);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 3);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.finish_body(&[(1, TY_I32)])
}

/// Validates one leading RFC 3629 UTF-8 sequence at `ptr` with `rem >= 1` remaining bytes.
/// Returns 1..=4 if valid, or 0 if invalid.
fn build_utf8_valid_len() -> Vec<u8> {
    // params: 0: ptr, 1: rem -> i32 (0..=4)
    // locals: 2: b0, 3: b1, 4: b2, 5: b3
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(2);
    c.i32_const(0x80);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);

    // 2-byte: C2..=DF, followed by 80..=BF
    c.local_get(2);
    c.i32_const(0xC2);
    c.op(OP_I32_GE_U);
    c.local_get(2);
    c.i32_const(0xDF);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(1);
    c.i32_const(2);
    c.op(OP_I32_GE_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(2);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // 3-byte: E0..=EF
    c.local_get(2);
    c.i32_const(0xE0);
    c.op(OP_I32_GE_U);
    c.local_get(2);
    c.i32_const(0xEF);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(1);
    c.i32_const(3);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.local_set(3);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 2);
    c.local_set(4);
    // b2 must be continuation
    c.local_get(4);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    // b1 range depends on b0
    c.local_get(2);
    c.i32_const(0xE0);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(3);
    c.i32_const(0xA0);
    c.op(OP_I32_GE_U);
    c.local_get(3);
    c.i32_const(0xBF);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.i32_const(3);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(2);
    c.i32_const(0xED);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(3);
    c.i32_const(0x80);
    c.op(OP_I32_GE_U);
    c.local_get(3);
    c.i32_const(0x9F);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.i32_const(3);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(3);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(3);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // 4-byte: F0..=F4
    c.local_get(2);
    c.i32_const(0xF0);
    c.op(OP_I32_GE_U);
    c.local_get(2);
    c.i32_const(0xF4);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(1);
    c.i32_const(4);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.local_set(3);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 2);
    c.local_set(4);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 3);
    c.local_set(5);
    c.local_get(4);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_NE);
    c.local_get(5);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_NE);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(2);
    c.i32_const(0xF0);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(3);
    c.i32_const(0x90);
    c.op(OP_I32_GE_U);
    c.local_get(3);
    c.i32_const(0xBF);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.i32_const(4);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(2);
    c.i32_const(0xF4);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(3);
    c.i32_const(0x80);
    c.op(OP_I32_GE_U);
    c.local_get(3);
    c.i32_const(0x8F);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.i32_const(4);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(3);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(4);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.i32_const(0);
    c.finish_body(&[(4, TY_I32)])
}

/// Maximal subpart length (1..=3) of an invalid UTF-8 sequence starting at `ptr` (`rem >= 1`),
/// matching Rust's `String::from_utf8_lossy` / WHATWG replacement rules.
fn build_utf8_invalid_subpart() -> Vec<u8> {
    // params: 0: ptr, 1: rem -> i32 (1..=3)
    // locals: 2: b0, 3: b1
    let mut c = Code::new();
    c.local_get(1);
    c.i32_const(2);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_set(2);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.local_set(3);

    // 3-byte lead with valid 2nd byte -> maximal subpart is 2
    c.local_get(2);
    c.i32_const(0xE0);
    c.op(OP_I32_GE_U);
    c.local_get(2);
    c.i32_const(0xEF);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(2);
    c.i32_const(0xE0);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(3);
    c.i32_const(0xA0);
    c.op(OP_I32_GE_U);
    c.local_get(3);
    c.i32_const(0xBF);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.i32_const(2);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(2);
    c.i32_const(0xED);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(3);
    c.i32_const(0x80);
    c.op(OP_I32_GE_U);
    c.local_get(3);
    c.i32_const(0x9F);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.i32_const(2);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(3);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(2);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);

    // 4-byte lead with valid 2nd byte (and possibly valid 3rd byte) -> 2 or 3
    c.local_get(2);
    c.i32_const(0xF0);
    c.op(OP_I32_GE_U);
    c.local_get(2);
    c.i32_const(0xF4);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    // Check if b1 is valid for b0; if not, return 1.
    c.local_get(2);
    c.i32_const(0xF0);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(3);
    c.i32_const(0x90);
    c.op(OP_I32_LT_U);
    c.local_get(3);
    c.i32_const(0xBF);
    c.op(OP_I32_GT_U);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(0xF4);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(3);
    c.i32_const(0x80);
    c.op(OP_I32_LT_U);
    c.local_get(3);
    c.i32_const(0x8F);
    c.op(OP_I32_GT_U);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.op(OP_ELSE);
    c.local_get(3);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
    // b1 is valid; check b2
    c.local_get(1);
    c.i32_const(3);
    c.op(OP_I32_GE_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.load(OP_I32_LOAD8_U, 0, 2);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(3);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(2);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.i32_const(1);
    c.finish_body(&[(2, TY_I32)])
}

/// Exact Unicode `White_Space` predicate matching Rust `char::is_whitespace`.
fn build_is_whitespace() -> Vec<u8> {
    // param 0: cp -> i32 (0/1)
    let mut c = Code::new();
    // ASCII fast path: cp == 0x20 || (cp >= 0x09 && cp <= 0x0D)
    c.local_get(0);
    c.i32_const(0x20);
    c.op(OP_I32_EQ);
    c.local_get(0);
    c.i32_const(0x09);
    c.op(OP_I32_GE_U);
    c.local_get(0);
    c.i32_const(0x0D);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(0);
    c.i32_const(0x85);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Remaining Unicode White_Space scalar values
    for single in [0x85, 0xA0, 0x1680, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000] {
        c.local_get(0);
        c.i32_const(single);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.i32_const(1);
        c.op(OP_RETURN);
        c.op(OP_END);
    }
    c.local_get(0);
    c.i32_const(0x2000);
    c.op(OP_I32_GE_U);
    c.local_get(0);
    c.i32_const(0x200A);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.finish_body(&[])
}

fn build_set_has_cp(utf8_char_len: u32, utf8_decode_cp: u32) -> Vec<u8> {
    // params: 0: set (Text), 1: target_cp -> i32 (0/1)
    // locals: 2: len, 3: base, 4: pos
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(2);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.call(utf8_decode_cp);
    c.local_get(1);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(4);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.call(utf8_char_len);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(0);
    c.finish_body(&[(3, TY_I32)])
}

fn build_hex_val() -> Vec<u8> {
    // param 0: ch -> i32 (0..15, or -1)
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(48);
    c.op(OP_I32_GE_U);
    c.local_get(0);
    c.i32_const(57);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(0);
    c.i32_const(48);
    c.op(OP_I32_SUB);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(0);
    c.i32_const(65);
    c.op(OP_I32_GE_U);
    c.local_get(0);
    c.i32_const(70);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(0);
    c.i32_const(55);
    c.op(OP_I32_SUB);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(0);
    c.i32_const(97);
    c.op(OP_I32_GE_U);
    c.local_get(0);
    c.i32_const(102);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(0);
    c.i32_const(87);
    c.op(OP_I32_SUB);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.i32_const(-1);
    c.finish_body(&[])
}

fn build_b64_char() -> Vec<u8> {
    // param 0: 6-bit value (0..63) -> ASCII byte
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(26);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.i32_const(65);
    c.op(OP_I32_ADD);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(52);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.i32_const(71);
    c.op(OP_I32_ADD);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(62);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.i32_const(4);
    c.op(OP_I32_SUB);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(62);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(43); // '+'
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(47); // '/'
    c.finish_body(&[])
}

fn build_text_equal_ignore_ascii_case() -> Vec<u8> {
    // params: 0: a, 1: b -> i32 (0/1)
    // locals: 2: len, 3: i, 4: ca, 5: cb
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_U);
    c.br_if(1);

    c.local_get(0);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(4);
    c.i32_const(65);
    c.op(OP_I32_GE_U);
    c.local_get(4);
    c.i32_const(90);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(4);
    c.i32_const(32);
    c.op(OP_I32_OR);
    c.local_set(4);
    c.op(OP_END);

    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(5);
    c.i32_const(65);
    c.op(OP_I32_GE_U);
    c.local_get(5);
    c.i32_const(90);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    c.local_get(5);
    c.i32_const(32);
    c.op(OP_I32_OR);
    c.local_set(5);
    c.op(OP_END);

    c.local_get(4);
    c.local_get(5);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.i32_const(1);
    c.finish_body(&[(4, TY_I32)])
}

fn build_text_find(
    box_i64: u32,
    make_some: u32,
    make_none: u32,
    mem_eq: u32,
    utf8_char_len: u32,
) -> Vec<u8> {
    // Params: 0 haystack, 1 pattern, 2 find last (instead of first).
    // Locals: 3 n, 4 m, 5 haystack base, 6 pattern base, 7 byte
    // position, 8 character position, 9 last match or -1.
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(4);

    c.i32_const(-1);
    c.local_set(9);

    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.call(make_none);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.local_get(1);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.i32_const(0);
    c.local_set(7);
    c.i32_const(0);
    c.local_set(8);

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    // Stop when pos + m > n (equivalently pos > n - m)
    c.local_get(7);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_SUB);
    c.op(OP_I32_GT_U);
    c.br_if(1);

    c.local_get(5);
    c.local_get(7);
    c.op(OP_I32_ADD);
    c.local_get(6);
    c.local_get(4);
    c.call(mem_eq);
    c.if_(TY_VOID);
    c.local_get(8);
    c.local_set(9);
    c.local_get(2);
    c.op(OP_I32_EQZ);
    c.br_if(2); // First match. Leave the if, loop and block.
    c.op(OP_END);

    // The empty pattern matches at n. Do not read a byte past it.
    c.local_get(7);
    c.local_get(3);
    c.op(OP_I32_EQ);
    c.br_if(1);
    c.local_get(7);
    c.local_get(5);
    c.local_get(7);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.call(utf8_char_len);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(9);
    c.i32_const(-1);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.local_get(9);
    c.op(OP_I64_EXTEND_I32_U);
    c.call(box_i64);
    c.call(make_some);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.call(make_none);
    c.finish_body(&[(7, TY_I32)])
}

fn build_text_trim(
    alloc_text: u32,
    memcpy: u32,
    utf8_char_len: u32,
    utf8_decode_cp: u32,
    is_whitespace: u32,
) -> Vec<u8> {
    // param 0: s -> i32 (Text)
    // locals: 1: base, 2: start, 3: end, 4: p, 5: out, 6: out_len
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(1);
    c.i32_const(0);
    c.local_set(2);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);

    // Trim leading whitespace
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(1);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.call(utf8_decode_cp);
    c.call(is_whitespace);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(2);
    c.local_get(1);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.call(utf8_char_len);
    c.op(OP_I32_ADD);
    c.local_set(2);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Trim trailing whitespace
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_LE_U);
    c.br_if(1);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(2);
    c.op(OP_I32_LE_U);
    c.br_if(1);
    c.local_get(1);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_NE);
    c.br_if(1);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.call(utf8_decode_cp);
    c.call(is_whitespace);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(4);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_SUB);
    c.local_tee(6);
    c.call(alloc_text);
    c.local_set(5);
    c.local_get(6);
    c.i32_const(0);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.local_get(5);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.local_get(6);
    c.call(memcpy);
    c.op(OP_END);
    c.local_get(5);
    c.finish_body(&[(6, TY_I32)])
}

fn build_text_trim_set(
    alloc_text: u32,
    memcpy: u32,
    utf8_char_len: u32,
    utf8_decode_cp: u32,
    set_has_cp: u32,
) -> Vec<u8> {
    // params: 0: s, 1: set -> i32 (Text)
    // locals: 2: base, 3: start, 4: end, 5: p, 6: out, 7: out_len
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(2);
    c.i32_const(0);
    c.local_set(3);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(4);

    // Trim leading chars in set
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(1);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.call(utf8_decode_cp);
    c.call(set_has_cp);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.call(utf8_char_len);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Trim trailing chars in set
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_LE_U);
    c.br_if(1);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(3);
    c.op(OP_I32_LE_U);
    c.br_if(1);
    c.local_get(2);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.i32_const(0xC0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_NE);
    c.br_if(1);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(2);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.call(utf8_decode_cp);
    c.call(set_has_cp);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(5);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.local_tee(7);
    c.call(alloc_text);
    c.local_set(6);
    c.local_get(7);
    c.i32_const(0);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.local_get(6);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(7);
    c.call(memcpy);
    c.op(OP_END);
    c.local_get(6);
    c.finish_body(&[(6, TY_I32)])
}

fn build_text_replace(alloc_text: u32, memcpy: u32, mem_eq: u32) -> Vec<u8> {
    // params: 0: s, 1: from, 2: to -> i32 (Text)
    // locals: 3: slen, 4: flen, 5: tlen, 6: sbase, 7: fbase, 8: tbase,
    //         9: pos, 10: count, 11: out, 12: dst
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(4);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(5);

    // Empty `from` stops, matching interpreter/native `text::replace`.
    c.local_get(4);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);

    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.local_get(1);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.local_get(2);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(8);

    // Pass 1: count non-overlapping matches
    c.i32_const(0);
    c.local_set(9);
    c.i32_const(0);
    c.local_set(10);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_GE_U);
    c.if_(TY_VOID);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(9);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_SUB);
    c.op(OP_I32_GT_U);
    c.br_if(1);
    c.local_get(6);
    c.local_get(9);
    c.op(OP_I32_ADD);
    c.local_get(7);
    c.local_get(4);
    c.call(mem_eq);
    c.if_(TY_VOID);
    c.local_get(10);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(10);
    c.local_get(9);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_set(9);
    c.op(OP_ELSE);
    c.local_get(9);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(9);
    c.op(OP_END);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);

    // out_len = slen - count * flen + count * tlen (computed in i64 to catch overflow)
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_U);
    c.local_get(10);
    c.op(OP_I64_EXTEND_I32_U);
    c.local_get(4);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(OP_I64_MUL);
    c.op(OP_I64_SUB);
    c.local_get(10);
    c.op(OP_I64_EXTEND_I32_U);
    c.local_get(5);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(OP_I64_MUL);
    c.op(OP_I64_ADD);
    c.local_tee(13);
    c.i64_const(0x7FFF_FFE0);
    c.op(OP_I64_GT_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(13);
    c.op(OP_I32_WRAP_I64);
    c.call(alloc_text);
    c.local_tee(11);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(12);

    // Pass 2: emit output
    c.i32_const(0);
    c.local_set(9);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(9);
    c.local_get(3);
    c.op(OP_I32_GE_U);
    c.br_if(1);

    // Check if match fits and matches at pos
    c.local_get(3);
    c.local_get(9);
    c.op(OP_I32_SUB);
    c.local_get(4);
    c.op(OP_I32_GE_U);
    c.if_(TY_I32);
    c.local_get(6);
    c.local_get(9);
    c.op(OP_I32_ADD);
    c.local_get(7);
    c.local_get(4);
    c.call(mem_eq);
    c.op(OP_ELSE);
    c.i32_const(0);
    c.op(OP_END);

    c.if_(TY_VOID);
    c.local_get(5);
    c.i32_const(0);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.local_get(12);
    c.local_get(8);
    c.local_get(5);
    c.call(memcpy);
    c.local_get(12);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.local_set(12);
    c.op(OP_END);
    c.local_get(9);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_set(9);
    c.op(OP_ELSE);
    c.local_get(12);
    c.local_get(6);
    c.local_get(9);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(12);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(12);
    c.local_get(9);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(9);
    c.op(OP_END);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(11);
    c.finish_body(&[(10, TY_I32), (1, TY_I64)])
}

fn build_text_codes(list_alloc: u32, utf8_char_len: u32, utf8_decode_cp: u32) -> Vec<u8> {
    // param 0: s (Text) -> i32 (List<I64>)
    // locals: 1: len, 2: base, 3: pos, 4: count, 5: list, 6: data, 7: idx
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(2);

    // Pass 1: count scalar values
    c.i32_const(0);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.call(utf8_char_len);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Guard `count * 8` (i64) against i32 overflow before allocating flat LK_I64 storage.
    c.local_get(4);
    c.op(OP_I64_EXTEND_I32_U);
    c.i64_const(3);
    c.op(OP_I64_SHL);
    c.i64_const(0x7FFF_FFE0);
    c.op(OP_I64_GT_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);

    // Allocate LK_I64 list
    c.i32_const(LK_I64);
    c.local_get(4);
    c.call(list_alloc);
    c.local_tee(5);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(5);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(6);

    // Pass 2: decode scalar values
    c.i32_const(0);
    c.local_set(3);
    c.i32_const(0);
    c.local_set(7);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(6);
    c.local_get(7);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.call(utf8_decode_cp);
    c.op(OP_I64_EXTEND_I32_U);
    c.store(OP_I64_STORE, 3, 0);
    c.local_get(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.call(utf8_char_len);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.local_get(7);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(5);
    c.finish_body(&[(7, TY_I32)])
}

fn build_text_of_codes(alloc_text: u32) -> Vec<u8> {
    // param 0: list (List<I64>) -> i32 (Text)
    // locals (i32): 1: len, 2: kind, 3: data, 4: i, 5: total, 6: out, 7: dst, 8: cp32
    // locals (i64): 9: cp64
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(2);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);

    // Helper closure to load element i into local 9 (i64)
    let load_elem = |c: &mut Code| {
        c.local_get(2);
        c.i32_const(LK_I64);
        c.op(OP_I32_EQ);
        c.if_(TY_I64);
        c.local_get(3);
        c.local_get(4);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I64_LOAD, 3, 0);
        c.op(OP_ELSE);
        // LK_VAL boxed I64
        c.local_get(3);
        c.local_get(4);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 0);
        c.load(OP_I64_LOAD, 3, 8);
        c.op(OP_END);
        c.local_set(9);
    };

    // Pass 1: validate scalar values and sum UTF-8 length
    c.i32_const(0);
    c.local_set(4);
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    load_elem(&mut c);
    // Reject cp < 0 || cp > 0x10FFFF || (cp >= 0xD800 && cp <= 0xDFFF)
    c.local_get(9);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(9);
    c.i64_const(0x10FFFF);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.local_get(9);
    c.i64_const(0xD800);
    c.op(OP_I64_GE_S);
    c.local_get(9);
    c.i64_const(0xDFFF);
    c.op(OP_I64_LE_S);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);

    c.local_get(9);
    c.op(OP_I32_WRAP_I64);
    c.local_tee(8);
    c.i32_const(0x80);
    c.op(OP_I32_LT_U);
    c.if_(TY_I32);
    c.i32_const(1);
    c.op(OP_ELSE);
    c.local_get(8);
    c.i32_const(0x800);
    c.op(OP_I32_LT_U);
    c.if_(TY_I32);
    c.i32_const(2);
    c.op(OP_ELSE);
    c.local_get(8);
    c.i32_const(0x10000);
    c.op(OP_I32_LT_U);
    c.if_(TY_I32);
    c.i32_const(3);
    c.op(OP_ELSE);
    c.i32_const(4);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.local_set(5);

    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(5);
    c.call(alloc_text);
    c.local_tee(6);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(7);

    // Pass 2: encode UTF-8
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    load_elem(&mut c);
    c.local_get(9);
    c.op(OP_I32_WRAP_I64);
    c.local_tee(8);
    c.i32_const(0x80);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(7);
    c.local_get(8);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(7);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.op(OP_ELSE);
    c.local_get(8);
    c.i32_const(0x800);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(7);
    c.i32_const(0xC0);
    c.local_get(8);
    c.i32_const(6);
    c.op(OP_I32_SHR_U);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(7);
    c.i32_const(0x80);
    c.local_get(8);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 1);
    c.local_get(7);
    c.i32_const(2);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.op(OP_ELSE);
    c.local_get(8);
    c.i32_const(0x10000);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(7);
    c.i32_const(0xE0);
    c.local_get(8);
    c.i32_const(12);
    c.op(OP_I32_SHR_U);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(7);
    c.i32_const(0x80);
    c.local_get(8);
    c.i32_const(6);
    c.op(OP_I32_SHR_U);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 1);
    c.local_get(7);
    c.i32_const(0x80);
    c.local_get(8);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 2);
    c.local_get(7);
    c.i32_const(3);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.op(OP_ELSE);
    c.local_get(7);
    c.i32_const(0xF0);
    c.local_get(8);
    c.i32_const(18);
    c.op(OP_I32_SHR_U);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(7);
    c.i32_const(0x80);
    c.local_get(8);
    c.i32_const(12);
    c.op(OP_I32_SHR_U);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 1);
    c.local_get(7);
    c.i32_const(0x80);
    c.local_get(8);
    c.i32_const(6);
    c.op(OP_I32_SHR_U);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 2);
    c.local_get(7);
    c.i32_const(0x80);
    c.local_get(8);
    c.i32_const(0x3F);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 3);
    c.local_get(7);
    c.i32_const(4);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(6);
    c.finish_body(&[(8, TY_I32), (1, TY_I64)])
}

fn build_text_of_bytes(
    alloc_text: u32,
    memcpy: u32,
    make_some: u32,
    make_none: u32,
    utf8_valid_len: u32,
) -> Vec<u8> {
    // param 0: bytes -> i32 (Option<Text>)
    // locals: 1: len, 2: data, 3: pos, 4: step, 5: out
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(2);
    c.i32_const(0);
    c.local_set(3);

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.call(utf8_valid_len);
    c.local_tee(4);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.call(make_none);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(1);
    c.call(alloc_text);
    c.local_set(5);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.local_get(5);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.local_get(1);
    c.call(memcpy);
    c.op(OP_END);
    c.local_get(5);
    c.call(make_some);
    c.finish_body(&[(5, TY_I32)])
}

fn build_text_of_bytes_lossy(
    alloc_text: u32,
    memcpy: u32,
    utf8_valid_len: u32,
    utf8_invalid_subpart: u32,
) -> Vec<u8> {
    // param 0: bytes -> i32 (Text)
    // locals: 1: len, 2: data, 3: pos, 4: step, 5: out_len, 6: out, 7: dst
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(2);

    // Pass 1: compute output byte length in 64-bit arithmetic (local 8: i64)
    c.i32_const(0);
    c.local_set(3);
    c.i64_const(0);
    c.local_set(8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.call(utf8_valid_len);
    c.local_tee(4);
    c.i32_const(0);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.local_get(8);
    c.local_get(4);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(OP_I64_ADD);
    c.local_set(8);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.op(OP_ELSE);
    c.local_get(8);
    c.i64_const(3);
    c.op(OP_I64_ADD);
    c.local_set(8);
    c.local_get(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.call(utf8_invalid_subpart);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.op(OP_END);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Reject output sizes exceeding positive i32 range after the 12-byte Text header.
    c.local_get(8);
    c.i64_const(0x7FFF_FFE0);
    c.op(OP_I64_GT_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(8);
    c.op(OP_I32_WRAP_I64);
    c.local_tee(5);
    c.call(alloc_text);
    c.local_tee(6);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(7);

    // Pass 2: copy valid UTF-8 and emit U+FFFD (EF BF BD) for invalid subparts
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.call(utf8_valid_len);
    c.local_tee(4);
    c.i32_const(0);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.local_get(7);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(4);
    c.call(memcpy);
    c.local_get(7);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.op(OP_ELSE);
    c.local_get(7);
    c.i32_const(0xEF);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(7);
    c.i32_const(0xBF);
    c.store(OP_I32_STORE8, 0, 1);
    c.local_get(7);
    c.i32_const(0xBD);
    c.store(OP_I32_STORE8, 0, 2);
    c.local_get(7);
    c.i32_const(3);
    c.op(OP_I32_ADD);
    c.local_set(7);
    c.local_get(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.call(utf8_invalid_subpart);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.op(OP_END);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(6);
    c.finish_body(&[(7, TY_I32), (1, TY_I64)])
}

fn build_percent_decode(
    bytes_alloc: u32,
    drop_idx: u32,
    make_some: u32,
    make_none: u32,
    hex_val: u32,
) -> Vec<u8> {
    // param 0: bytes -> i32 (Option<Bytes>)
    // locals: 1: len, 2: data, 3: out, 4: out_data, 5: i, 6: w, 7: ch, 8: hi, 9: lo
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(2);

    c.local_get(1);
    c.call(bytes_alloc);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);

    c.i32_const(0);
    c.local_set(5);
    c.i32_const(0);
    c.local_set(6);

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);

    c.local_get(2);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(7);
    c.i32_const(37); // '%'
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.local_get(4);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.local_get(7);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.op(OP_ELSE);
    // Need i + 2 < len (i.e. len - i >= 3)
    c.local_get(1);
    c.local_get(5);
    c.op(OP_I32_SUB);
    c.i32_const(3);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(3);
    c.call(drop_idx);
    c.call(make_none);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(2);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.call(hex_val);
    c.local_set(8);
    c.local_get(2);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 2);
    c.call(hex_val);
    c.local_set(9);
    c.local_get(8);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    c.local_get(9);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.local_get(3);
    c.call(drop_idx);
    c.call(make_none);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(4);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.local_get(8);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.local_get(9);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.local_get(5);
    c.i32_const(3);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.op(OP_END);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(3);
    c.local_get(6);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.call(make_some);
    c.finish_body(&[(9, TY_I32)])
}

fn build_base64_encode(alloc_text: u32, b64_char: u32) -> Vec<u8> {
    // param 0: bytes -> i32 (Text)
    // locals: 1: len, 2: data, 3: out_len, 4: out, 5: dst, 6: i, 7: t, 8: rem, 9: b0, 10: b1
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.call(alloc_text);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(2);

    // out_len = ((len + 2) / 3) * 4 (computed in 64-bit arithmetic; reject > 0x7FFF_FFE0)
    c.local_get(1);
    c.op(OP_I64_EXTEND_I32_U);
    c.i64_const(2);
    c.op(OP_I64_ADD);
    c.i64_const(3);
    c.op(OP_I64_DIV_U);
    c.i64_const(2);
    c.op(OP_I64_SHL);
    c.local_tee(11);
    c.i64_const(0x7FFF_FFE0);
    c.op(OP_I64_GT_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(11);
    c.op(OP_I32_WRAP_I64);
    c.local_tee(3);
    c.call(alloc_text);
    c.local_tee(4);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(5);

    c.i32_const(0);
    c.local_set(6);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    // Stop when len - i < 3
    c.local_get(1);
    c.local_get(6);
    c.op(OP_I32_SUB);
    c.i32_const(3);
    c.op(OP_I32_LT_U);
    c.br_if(1);

    c.local_get(2);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.i32_const(16);
    c.op(OP_I32_SHL);
    c.local_get(2);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.i32_const(8);
    c.op(OP_I32_SHL);
    c.op(OP_I32_OR);
    c.local_get(2);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 2);
    c.op(OP_I32_OR);
    c.local_set(7);

    c.local_get(5);
    c.local_get(7);
    c.i32_const(18);
    c.op(OP_I32_SHR_U);
    c.i32_const(63);
    c.op(OP_I32_AND);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 0);

    c.local_get(5);
    c.local_get(7);
    c.i32_const(12);
    c.op(OP_I32_SHR_U);
    c.i32_const(63);
    c.op(OP_I32_AND);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 1);

    c.local_get(5);
    c.local_get(7);
    c.i32_const(6);
    c.op(OP_I32_SHR_U);
    c.i32_const(63);
    c.op(OP_I32_AND);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 2);

    c.local_get(5);
    c.local_get(7);
    c.i32_const(63);
    c.op(OP_I32_AND);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 3);

    c.local_get(5);
    c.i32_const(4);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.local_get(6);
    c.i32_const(3);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Tail (1 or 2 bytes)
    c.local_get(1);
    c.local_get(6);
    c.op(OP_I32_SUB);
    c.local_tee(8);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(2);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_set(9);
    c.local_get(5);
    c.local_get(9);
    c.i32_const(2);
    c.op(OP_I32_SHR_U);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(5);
    c.local_get(9);
    c.i32_const(3);
    c.op(OP_I32_AND);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 1);
    c.local_get(5);
    c.i32_const(61); // '='
    c.store(OP_I32_STORE8, 0, 2);
    c.local_get(5);
    c.i32_const(61); // '='
    c.store(OP_I32_STORE8, 0, 3);
    c.op(OP_END);

    c.local_get(8);
    c.i32_const(2);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(2);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_set(9);
    c.local_get(2);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 1);
    c.local_set(10);
    c.local_get(5);
    c.local_get(9);
    c.i32_const(2);
    c.op(OP_I32_SHR_U);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(5);
    c.local_get(9);
    c.i32_const(3);
    c.op(OP_I32_AND);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.local_get(10);
    c.i32_const(4);
    c.op(OP_I32_SHR_U);
    c.op(OP_I32_OR);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 1);
    c.local_get(5);
    c.local_get(10);
    c.i32_const(15);
    c.op(OP_I32_AND);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.call(b64_char);
    c.store(OP_I32_STORE8, 0, 2);
    c.local_get(5);
    c.i32_const(61); // '='
    c.store(OP_I32_STORE8, 0, 3);
    c.op(OP_END);

    c.local_get(4);
    c.finish_body(&[(10, TY_I32), (1, TY_I64)])
}
