//! Pure-Wasm JSON serializer (`json_text`), parser (`json_parse`), and shortest-decimal
//! `F64` formatter (`text_of_f64`) emitted on demand when reachable.
//!
//! `Json` union tags (matching `src/prelude.rift`):
//! - 0: `Null`
//! - 1: `Bool(Bool)`
//! - 2: `Int(I64)`
//! - 3: `Float(F64)`
//! - 4: `Text(Text)`
//! - 5: `Array(List<Json>)`
//! - 6: `Object(Map<Text, Json>)`

use super::encode::*;

pub struct JsonDeps {
    pub alloc: u32,
    pub drop: u32,
    pub memcpy: u32,
    pub free: u32,
    pub box_i64: u32,
    pub box_f64: u32,
    pub list_alloc: u32,
    pub list_grow: u32,
    pub bytes_alloc: u32,
    pub bytes_reserve: u32,
    pub map_empty: u32,
    pub map_set: u32,
    pub format_f64_to_mem: u32,
    pub parse_f64_bytes: u32,
    pub err_msg_addr: i32,
}

pub struct JsonHelpers {
    pub json_text: u32,
    pub json_parse: u32,
    pub text_of_f64: u32,
}

struct JsonEmitter<'a> {
    types: &'a mut TypePool,
    func_types: &'a mut Vec<u32>,
    func_bodies: &'a mut Vec<Vec<u8>>,
    next_fn_idx: &'a mut u32,
}

impl<'a> JsonEmitter<'a> {
    fn add(&mut self, params: Vec<u8>, results: Vec<u8>, body: Vec<u8>) -> u32 {
        let ty_idx = self.types.intern(params, results);
        self.func_types.push(ty_idx);
        self.func_bodies.push(body);
        let idx = *self.next_fn_idx;
        *self.next_fn_idx += 1;
        idx
    }

    fn add_self(
        &mut self,
        params: Vec<u8>,
        results: Vec<u8>,
        make: impl FnOnce(u32) -> Vec<u8>,
    ) -> u32 {
        let idx = *self.next_fn_idx;
        let body = make(idx);
        self.add(params, results, body)
    }
}

pub fn emit_json_helpers(
    deps: JsonDeps,
    types: &mut TypePool,
    func_types: &mut Vec<u32>,
    func_bodies: &mut Vec<Vec<u8>>,
    next_fn_idx: &mut u32,
) -> JsonHelpers {
    let mut e = JsonEmitter {
        types,
        func_types,
        func_bodies,
        next_fn_idx,
    };

    let push_byte = e.add(
        vec![TY_I32, TY_I32],
        vec![],
        build_buf_push_byte(deps.bytes_reserve),
    );
    let push_mem = e.add(
        vec![TY_I32, TY_I32, TY_I32],
        vec![],
        build_buf_push_mem(deps.bytes_reserve, deps.memcpy),
    );
    let write_i64 = e.add(vec![TY_I32, TY_I64], vec![], build_buf_write_i64(push_mem));
    let write_f64 = e.add(
        vec![TY_I32, TY_F64],
        vec![],
        build_buf_write_f64(push_mem, deps.format_f64_to_mem),
    );
    let write_str = e.add(
        vec![TY_I32, TY_I32],
        vec![],
        build_buf_write_escaped_str(push_byte, push_mem),
    );
    let text_of_f64 = e.add(
        vec![TY_F64],
        vec![TY_I32],
        build_text_of_f64(deps.alloc, deps.memcpy, deps.format_f64_to_mem),
    );

    let write_scalar = e.add(
        vec![TY_I32, TY_I32],
        vec![],
        build_json_write_scalar(push_byte, write_i64, write_f64, write_str),
    );
    let json_write_idx = e.add(
        vec![TY_I32, TY_I32],
        vec![],
        build_json_write(deps.alloc, deps.free, push_byte, write_str, write_scalar),
    );

    let json_text = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_json_text(
            deps.alloc,
            deps.drop,
            deps.memcpy,
            deps.bytes_alloc,
            json_write_idx,
        ),
    );

    let skip_ws = e.add(vec![TY_I32, TY_I32], vec![], build_json_skip_ws());
    let parse_str = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_json_parse_str(
            deps.alloc,
            deps.drop,
            deps.memcpy,
            deps.bytes_alloc,
            push_byte,
        ),
    );
    let parse_num = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_json_parse_num(deps.alloc, deps.box_i64, deps.box_f64, deps.parse_f64_bytes),
    );

    let parse_val_idx = e.add_self(vec![TY_I32, TY_I32], vec![TY_I32], |idx| {
        build_json_parse_val(
            idx,
            deps.alloc,
            deps.box_i64,
            deps.list_alloc,
            deps.list_grow,
            deps.map_empty,
            deps.map_set,
            skip_ws,
            parse_str,
            parse_num,
        )
    });

    let json_parse = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_json_parse(deps.alloc, deps.err_msg_addr, skip_ws, parse_val_idx),
    );

    JsonHelpers {
        json_text,
        json_parse,
        text_of_f64,
    }
}

fn build_buf_push_byte(bytes_reserve: u32) -> Vec<u8> {
    // params: 0: buf (TAG_BYTES), 1: byte (i32) -> ()
    // local: 2: len
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(2);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 12);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.i32_const(1);
    c.call(bytes_reserve);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(0);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);
    c.finish_body(&[(1, TY_I32)])
}

fn build_buf_push_mem(bytes_reserve: u32, memcpy: u32) -> Vec<u8> {
    // params: 0: buf, 1: src, 2: n -> ()
    // local: 3: len
    let mut c = Code::new();
    c.local_get(2);
    c.i32_const(0);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(3);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 12);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(2);
    c.call(bytes_reserve);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(2);
    c.call(memcpy);
    c.local_get(0);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);
    c.finish_body(&[(1, TY_I32)])
}

fn build_buf_write_i64(push_mem: u32) -> Vec<u8> {
    // params: 0: buf, 1: x (i64) -> ()
    // locals: 2: pos, 3: neg, 4: u (i64)
    let mut c = Code::new();
    c.i32_const(SCRATCH_BUF + 64);
    c.local_set(2);
    c.local_get(1);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.if_(TY_VOID);
    {
        c.i32_const(1);
        c.local_set(3);
        c.i64_const(0);
        c.local_get(1);
        c.i64_const(1);
        c.op(OP_I64_ADD);
        c.op(OP_I64_SUB);
        c.i64_const(1);
        c.op(OP_I64_ADD);
        c.local_set(4);
    }
    c.op(OP_ELSE);
    {
        c.local_get(1);
        c.local_set(4);
    }
    c.op(OP_END);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(2);
        c.local_get(4);
        c.i64_const(10);
        c.op(OP_I64_REM_U);
        c.op(OP_I32_WRAP_I64);
        c.i32_const(48);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE8, 0, 0);
        c.local_get(4);
        c.i64_const(10);
        c.op(OP_I64_DIV_U);
        c.local_tee(4);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.br_if(0);
    }
    c.op(OP_END);
    c.local_get(3);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(2);
        c.i32_const(45);
        c.store(OP_I32_STORE8, 0, 0);
    }
    c.op(OP_END);
    c.local_get(0);
    c.local_get(2);
    c.i32_const(SCRATCH_BUF + 64);
    c.local_get(2);
    c.op(OP_I32_SUB);
    c.call(push_mem);
    c.finish_body(&[(2, TY_I32), (1, TY_I64)])
}

/// Formats `F64` into JSON buffer via Dragon4 shortest round-trip (`"null"` for NaN/Inf).
fn build_buf_write_f64(push_mem: u32, format_f64_to_mem: u32) -> Vec<u8> {
    // params: 0: buf, 1: x (f64) -> ()
    // locals: 2: len (i32)
    let mut c = Code::new();
    c.local_get(1);
    c.i32_const(SCRATCH_BUF + 128);
    c.i32_const(1); // for_json = true ("null" for NaN/Inf)
    c.call(format_f64_to_mem);
    c.local_set(2);
    c.local_get(0);
    c.i32_const(SCRATCH_BUF + 128);
    c.local_get(2);
    c.call(push_mem);
    c.finish_body(&[(1, TY_I32)])
}

fn build_text_of_f64(alloc: u32, memcpy: u32, format_f64_to_mem: u32) -> Vec<u8> {
    // param 0: x (f64) -> i32 (Text)
    // locals: 1: len, 2: out
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(SCRATCH_BUF + 128);
    c.i32_const(0); // for_json = false ("NaN", "inf", "-inf")
    c.call(format_f64_to_mem);
    c.local_set(1);
    c.i32_const(12);
    c.local_get(1);
    c.op(OP_I32_ADD);
    c.call(alloc);
    c.local_tee(2);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(2);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.i32_const(SCRATCH_BUF + 128);
    c.local_get(1);
    c.call(memcpy);
    c.local_get(2);
    c.finish_body(&[(2, TY_I32)])
}

fn build_buf_write_escaped_str(push_byte: u32, push_mem: u32) -> Vec<u8> {
    // params: 0: buf, 1: text -> ()
    // locals: 2: len, 3: base, 4: start, 5: i, 6: ch, 7: nib
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(b'"' as i32);
    c.call(push_byte);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(3);
    // Bulk-copy runs of unescaped bytes!
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(2);
        c.op(OP_I32_GE_U);
        c.br_if(1);
        c.local_get(3);
        c.local_get(5);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(6);
        // Needs escape if ch < 0x20 || ch == '"' || ch == '\\'
        c.i32_const(0x20);
        c.op(OP_I32_LT_U);
        c.local_get(6);
        c.i32_const(b'"' as i32);
        c.op(OP_I32_EQ);
        c.op(OP_I32_OR);
        c.local_get(6);
        c.i32_const(b'\\' as i32);
        c.op(OP_I32_EQ);
        c.op(OP_I32_OR);
        c.if_(TY_VOID);
        {
            // Flush [start..i]
            c.local_get(5);
            c.local_get(4);
            c.op(OP_I32_GT_U);
            c.if_(TY_VOID);
            c.local_get(0);
            c.local_get(3);
            c.local_get(4);
            c.op(OP_I32_ADD);
            c.local_get(5);
            c.local_get(4);
            c.op(OP_I32_SUB);
            c.call(push_mem);
            c.op(OP_END);

            c.local_get(0);
            c.i32_const(b'\\' as i32);
            c.call(push_byte);

            c.local_get(6);
            c.i32_const(b'"' as i32);
            c.op(OP_I32_EQ);
            c.local_get(6);
            c.i32_const(b'\\' as i32);
            c.op(OP_I32_EQ);
            c.op(OP_I32_OR);
            c.if_(TY_VOID);
            c.local_get(0);
            c.local_get(6);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(6);
            c.i32_const(b'\n' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(0);
            c.i32_const(b'n' as i32);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(6);
            c.i32_const(b'\r' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(0);
            c.i32_const(b'r' as i32);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(6);
            c.i32_const(b'\t' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(0);
            c.i32_const(b't' as i32);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(6);
            c.i32_const(8);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(0);
            c.i32_const(b'b' as i32);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(6);
            c.i32_const(12);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(0);
            c.i32_const(b'f' as i32);
            c.call(push_byte);
            c.op(OP_ELSE);
            {
                // \u00XX
                c.local_get(0);
                c.i32_const(b'u' as i32);
                c.call(push_byte);
                c.local_get(0);
                c.i32_const(b'0' as i32);
                c.call(push_byte);
                c.local_get(0);
                c.i32_const(b'0' as i32);
                c.call(push_byte);
                c.local_get(6);
                c.i32_const(4);
                c.op(OP_I32_SHR_U);
                c.local_tee(7);
                c.i32_const(10);
                c.op(OP_I32_LT_U);
                c.if_(TY_I32);
                c.local_get(7);
                c.i32_const(48);
                c.op(OP_I32_ADD);
                c.op(OP_ELSE);
                c.local_get(7);
                c.i32_const(87);
                c.op(OP_I32_ADD);
                c.op(OP_END);
                c.local_set(7);
                c.local_get(0);
                c.local_get(7);
                c.call(push_byte);
                c.local_get(6);
                c.i32_const(15);
                c.op(OP_I32_AND);
                c.local_tee(7);
                c.i32_const(10);
                c.op(OP_I32_LT_U);
                c.if_(TY_I32);
                c.local_get(7);
                c.i32_const(48);
                c.op(OP_I32_ADD);
                c.op(OP_ELSE);
                c.local_get(7);
                c.i32_const(87);
                c.op(OP_I32_ADD);
                c.op(OP_END);
                c.local_set(7);
                c.local_get(0);
                c.local_get(7);
                c.call(push_byte);
            }
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);

            c.local_get(5);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(4);
        }
        c.op(OP_END);

        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(5);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Flush remaining tail
    c.local_get(2);
    c.local_get(4);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.local_get(4);
    c.op(OP_I32_SUB);
    c.call(push_mem);
    c.op(OP_END);

    c.local_get(0);
    c.i32_const(b'"' as i32);
    c.call(push_byte);
    c.finish_body(&[(6, TY_I32)])
}

/// Writes a `Json` value that holds no other: `Null`, a `Bool`, a number, or a `Text`.
fn build_json_write_scalar(
    push_byte: u32,
    write_i64: u32,
    write_f64: u32,
    write_str: u32,
) -> Vec<u8> {
    // params: 0: buf, 1: json_variant -> ()
    // locals: 2: vtag, 3: payload
    let mut c = Code::new();
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);

    // 0: Null
    c.local_get(2);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    for b in *b"null" {
        c.local_get(0);
        c.i32_const(i32::from(b));
        c.call(push_byte);
    }
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(3);

    // 1: Bool
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.load(OP_I64_LOAD, 3, 8);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.if_(TY_VOID);
        for b in *b"true" {
            c.local_get(0);
            c.i32_const(i32::from(b));
            c.call(push_byte);
        }
        c.op(OP_ELSE);
        for b in *b"false" {
            c.local_get(0);
            c.i32_const(i32::from(b));
            c.call(push_byte);
        }
        c.op(OP_END);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // 2: Int
    c.local_get(2);
    c.i32_const(2);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(3);
    c.load(OP_I64_LOAD, 3, 8);
    c.call(write_i64);
    c.op(OP_RETURN);
    c.op(OP_END);

    // 3: Float
    c.local_get(2);
    c.i32_const(3);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(3);
    c.load(OP_F64_LOAD, 3, 8);
    c.call(write_f64);
    c.op(OP_RETURN);
    c.op(OP_END);

    // 4: Text
    c.local_get(0);
    c.local_get(3);
    c.call(write_str);
    c.finish_body(&[(2, TY_I32)])
}

/// Writes a `Json` value of any depth. Each array or object that is being written has a node
/// of 20 bytes: the one around it, the address of its next item, the end of its items,
/// whether it is an object, and whether an item was written.
fn build_json_write(
    alloc: u32,
    free: u32,
    push_byte: u32,
    write_str: u32,
    write_scalar: u32,
) -> Vec<u8> {
    const BUF: u32 = 0;
    const JSON: u32 = 1;
    const OPEN: u32 = 2;
    const TAG: u32 = 3;
    const ITEMS: u32 = 4;
    const NODE: u32 = 5;
    const AROUND: u32 = 0;
    const NEXT: u32 = 4;
    const END: u32 = 8;
    const OBJECT: u32 = 12;
    const ANY: u32 = 16;
    let push = |c: &mut Code, byte: u8| {
        c.local_get(BUF);
        c.i32_const(i32::from(byte));
        c.call(push_byte);
    };
    // Pushes `of_object` when the open value is an object, else `of_array`.
    let choose = |c: &mut Code, of_object: i32, of_array: i32| {
        c.local_get(OPEN);
        c.load(OP_I32_LOAD, 2, OBJECT);
        c.if_(TY_I32);
        c.i32_const(of_object);
        c.op(OP_ELSE);
        c.i32_const(of_array);
        c.op(OP_END);
    };

    let mut c = Code::new();
    c.loop_(TY_VOID); // Writes the value in `JSON`.
    c.local_get(JSON);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(TAG);
    c.i32_const(5);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(BUF);
    c.local_get(JSON);
    c.call(write_scalar);
    c.op(OP_ELSE);
    {
        c.i32_const(20);
        c.call(alloc);
        c.local_tee(NODE);
        c.local_get(OPEN);
        c.store(OP_I32_STORE, 2, AROUND);
        c.local_get(NODE);
        c.local_set(OPEN);
        c.local_get(OPEN);
        c.local_get(TAG);
        c.i32_const(6);
        c.op(OP_I32_EQ);
        c.store(OP_I32_STORE, 2, OBJECT);
        c.local_get(OPEN);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, ANY);
        c.local_get(BUF);
        choose(&mut c, i32::from(b'{'), i32::from(b'['));
        c.call(push_byte);

        // A list has its length at 8 and its items, of 4 bytes, at 20. A map has the number
        // of its entries, the removed ones too, at 12 and them, of 16 bytes, at 24.
        c.local_get(JSON);
        c.load(OP_I32_LOAD, 2, 16);
        c.local_set(ITEMS);
        c.local_get(OPEN);
        c.local_get(OPEN);
        c.load(OP_I32_LOAD, 2, OBJECT);
        c.if_(TY_I32);
        c.local_get(ITEMS);
        c.load(OP_I32_LOAD, 2, 24);
        c.op(OP_ELSE);
        c.local_get(ITEMS);
        c.load(OP_I32_LOAD, 2, 20);
        c.op(OP_END);
        c.store(OP_I32_STORE, 2, NEXT);
        c.local_get(OPEN);
        c.local_get(OPEN);
        c.load(OP_I32_LOAD, 2, NEXT);
        c.local_get(OPEN);
        c.load(OP_I32_LOAD, 2, OBJECT);
        c.if_(TY_I32);
        c.local_get(ITEMS);
        c.load(OP_I32_LOAD, 2, 12);
        c.op(OP_ELSE);
        c.local_get(ITEMS);
        c.load(OP_I32_LOAD, 2, 8);
        c.op(OP_END);
        choose(&mut c, 4, 2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, END);
    }
    c.op(OP_END);

    c.loop_(TY_VOID); // Finds the next value, after the end of each value without one.
    c.local_get(OPEN);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(OPEN);
    c.load(OP_I32_LOAD, 2, NEXT);
    c.local_tee(ITEMS);
    c.local_get(OPEN);
    c.load(OP_I32_LOAD, 2, END);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(BUF);
    choose(&mut c, i32::from(b'}'), i32::from(b']'));
    c.call(push_byte);
    c.local_get(OPEN);
    c.local_tee(NODE);
    c.load(OP_I32_LOAD, 2, AROUND);
    c.local_set(OPEN);
    c.local_get(NODE);
    c.call(free);
    c.br(1);
    c.op(OP_END);

    c.local_get(OPEN);
    c.local_get(ITEMS);
    choose(&mut c, 16, 4);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, NEXT);
    // A removed entry of a map is not written.
    c.local_get(OPEN);
    c.load(OP_I32_LOAD, 2, OBJECT);
    c.if_(TY_VOID);
    c.local_get(ITEMS);
    c.load(OP_I32_LOAD, 2, 12);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.op(OP_END);

    c.local_get(OPEN);
    c.load(OP_I32_LOAD, 2, ANY);
    c.if_(TY_VOID);
    push(&mut c, b',');
    c.op(OP_END);
    c.local_get(OPEN);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, ANY);
    c.local_get(OPEN);
    c.load(OP_I32_LOAD, 2, OBJECT);
    c.if_(TY_VOID);
    c.local_get(BUF);
    c.local_get(ITEMS);
    c.load(OP_I32_LOAD, 2, 0);
    c.call(write_str);
    push(&mut c, b':');
    c.local_get(ITEMS);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_set(JSON);
    c.op(OP_ELSE);
    c.local_get(ITEMS);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(JSON);
    c.op(OP_END);
    c.br(1);
    c.op(OP_END);
    c.op(OP_END);
    c.finish_body(&[(4, TY_I32)])
}

fn build_json_text(
    alloc: u32,
    drop: u32,
    memcpy: u32,
    bytes_alloc: u32,
    json_write: u32,
) -> Vec<u8> {
    // param 0: json_variant -> i32 (Text)
    // locals: 1: buf, 2: len, 3: out
    let mut c = Code::new();
    c.i32_const(64);
    c.call(bytes_alloc);
    c.local_tee(1);
    c.local_get(0);
    c.call(json_write);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.i32_const(12);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.call(alloc);
    c.local_tee(3);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(3);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(3);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(2);
    c.call(memcpy);
    c.local_get(1);
    c.call(drop);
    c.local_get(3);
    c.finish_body(&[(3, TY_I32)])
}

// ---------------------------------------------------------------------------
// Recursive-descent JSON parser using SCRATCH_JSON_POS cursor
// ---------------------------------------------------------------------------

fn build_json_skip_ws() -> Vec<u8> {
    // params: 0: base, 1: len -> ()
    // locals: 2: p, 3: ch
    let mut c = Code::new();
    c.i32_const(SCRATCH_JSON_POS);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(2);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(3);
    c.i32_const(b' ' as i32);
    c.op(OP_I32_EQ);
    c.local_get(3);
    c.i32_const(b'\t' as i32);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.local_get(3);
    c.i32_const(b'\n' as i32);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.local_get(3);
    c.i32_const(b'\r' as i32);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(2);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(SCRATCH_JSON_POS);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 0);
    c.finish_body(&[(2, TY_I32)])
}

fn build_json_parse_str(
    alloc: u32,
    drop: u32,
    memcpy: u32,
    bytes_alloc: u32,
    push_byte: u32,
) -> Vec<u8> {
    // params: 0: base, 1: len -> i32 (TAG_TEXT ptr or 0 on error)
    // locals: 2: p, 3: start, 4: ch, 5: slen, 6: out, 7: buf, 8: cp, 9: k, 10: d
    let mut c = Code::new();
    c.i32_const(SCRATCH_JSON_POS);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(2);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.i32_const(b'"' as i32);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Fast path: scan for closing '"' without any '\\' or control byte.
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_tee(3); // start
    c.local_set(2);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(4);
    c.i32_const(b'"' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(3);
        c.op(OP_I32_SUB);
        c.local_set(5);
        c.i32_const(12);
        c.local_get(5);
        c.op(OP_I32_ADD);
        c.call(alloc);
        c.local_tee(6);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(6);
        c.i32_const(TAG_TEXT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(6);
        c.local_get(5);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(6);
        c.i32_const(12);
        c.op(OP_I32_ADD);
        c.local_get(0);
        c.local_get(3);
        c.op(OP_I32_ADD);
        c.local_get(5);
        c.call(memcpy);
        c.i32_const(SCRATCH_JSON_POS);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(6);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(4);
    c.i32_const(b'\\' as i32);
    c.op(OP_I32_EQ);
    c.br_if(1); // break to slow escape path
    c.local_get(4);
    c.i32_const(0x20);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(2);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Slow escape path: copy [start..p] into Bytes buf, then unescape until '"'
    c.i32_const(32);
    c.call(bytes_alloc);
    c.local_set(7);
    c.local_get(3);
    c.local_set(9);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(9);
    c.local_get(2);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(7);
    c.local_get(0);
    c.local_get(9);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.call(push_byte);
    c.local_get(9);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(9);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(1);
        c.op(OP_I32_GE_U);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(4);
        c.i32_const(b'"' as i32);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.br(2);
        c.op(OP_END);

        c.local_get(4);
        c.i32_const(b'\\' as i32);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_tee(2);
            c.local_get(1);
            c.op(OP_I32_GE_U);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.local_get(0);
            c.local_get(2);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_set(4);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(2);

            c.local_get(4);
            c.i32_const(b'"' as i32);
            c.op(OP_I32_EQ);
            c.local_get(4);
            c.i32_const(b'\\' as i32);
            c.op(OP_I32_EQ);
            c.op(OP_I32_OR);
            c.local_get(4);
            c.i32_const(b'/' as i32);
            c.op(OP_I32_EQ);
            c.op(OP_I32_OR);
            c.if_(TY_VOID);
            c.local_get(7);
            c.local_get(4);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(4);
            c.i32_const(b'n' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(7);
            c.i32_const(10);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(4);
            c.i32_const(b'r' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(7);
            c.i32_const(13);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(4);
            c.i32_const(b't' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(7);
            c.i32_const(9);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(4);
            c.i32_const(b'b' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(7);
            c.i32_const(8);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(4);
            c.i32_const(b'f' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(7);
            c.i32_const(12);
            c.call(push_byte);
            c.op(OP_ELSE);
            c.local_get(4);
            c.i32_const(b'u' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            {
                // Parse 4 hex digits
                c.local_get(2);
                c.i32_const(4);
                c.op(OP_I32_ADD);
                c.local_get(1);
                c.op(OP_I32_GT_U);
                c.if_(TY_VOID);
                c.i32_const(0);
                c.op(OP_RETURN);
                c.op(OP_END);
                c.i32_const(0);
                c.local_set(8);
                c.i32_const(0);
                c.local_set(9);
                c.block(TY_VOID);
                c.loop_(TY_VOID);
                c.local_get(9);
                c.i32_const(4);
                c.op(OP_I32_GE_U);
                c.br_if(1);
                c.local_get(0);
                c.local_get(2);
                c.local_get(9);
                c.op(OP_I32_ADD);
                c.op(OP_I32_ADD);
                c.load(OP_I32_LOAD8_U, 0, 0);
                c.local_tee(10);
                c.i32_const(b'0' as i32);
                c.op(OP_I32_GE_U);
                c.local_get(10);
                c.i32_const(b'9' as i32);
                c.op(OP_I32_LE_U);
                c.op(OP_I32_AND);
                c.if_(TY_I32);
                c.local_get(10);
                c.i32_const(b'0' as i32);
                c.op(OP_I32_SUB);
                c.op(OP_ELSE);
                c.local_get(10);
                c.i32_const(b'a' as i32);
                c.op(OP_I32_GE_U);
                c.local_get(10);
                c.i32_const(b'f' as i32);
                c.op(OP_I32_LE_U);
                c.op(OP_I32_AND);
                c.if_(TY_I32);
                c.local_get(10);
                c.i32_const(87);
                c.op(OP_I32_SUB);
                c.op(OP_ELSE);
                c.local_get(10);
                c.i32_const(b'A' as i32);
                c.op(OP_I32_GE_U);
                c.local_get(10);
                c.i32_const(b'F' as i32);
                c.op(OP_I32_LE_U);
                c.op(OP_I32_AND);
                c.if_(TY_I32);
                c.local_get(10);
                c.i32_const(55);
                c.op(OP_I32_SUB);
                c.op(OP_ELSE);
                c.i32_const(0);
                c.op(OP_RETURN);
                c.op(OP_END);
                c.op(OP_END);
                c.op(OP_END);
                c.local_get(8);
                c.i32_const(4);
                c.op(OP_I32_SHL);
                c.op(OP_I32_OR);
                c.local_set(8);
                c.local_get(9);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(9);
                c.br(0);
                c.op(OP_END);
                c.op(OP_END);
                c.local_get(2);
                c.i32_const(4);
                c.op(OP_I32_ADD);
                c.local_set(2);
                // Encode UTF-8 for BMP code point `cp` (local 8)
                c.local_get(8);
                c.i32_const(0x80);
                c.op(OP_I32_LT_U);
                c.if_(TY_VOID);
                c.local_get(7);
                c.local_get(8);
                c.call(push_byte);
                c.op(OP_ELSE);
                c.local_get(8);
                c.i32_const(0x800);
                c.op(OP_I32_LT_U);
                c.if_(TY_VOID);
                c.local_get(7);
                c.i32_const(0xc0);
                c.local_get(8);
                c.i32_const(6);
                c.op(OP_I32_SHR_U);
                c.op(OP_I32_OR);
                c.call(push_byte);
                c.local_get(7);
                c.i32_const(0x80);
                c.local_get(8);
                c.i32_const(0x3f);
                c.op(OP_I32_AND);
                c.op(OP_I32_OR);
                c.call(push_byte);
                c.op(OP_ELSE);
                c.local_get(7);
                c.i32_const(0xe0);
                c.local_get(8);
                c.i32_const(12);
                c.op(OP_I32_SHR_U);
                c.op(OP_I32_OR);
                c.call(push_byte);
                c.local_get(7);
                c.i32_const(0x80);
                c.local_get(8);
                c.i32_const(6);
                c.op(OP_I32_SHR_U);
                c.i32_const(0x3f);
                c.op(OP_I32_AND);
                c.op(OP_I32_OR);
                c.call(push_byte);
                c.local_get(7);
                c.i32_const(0x80);
                c.local_get(8);
                c.i32_const(0x3f);
                c.op(OP_I32_AND);
                c.op(OP_I32_OR);
                c.call(push_byte);
                c.op(OP_END);
                c.op(OP_END);
            }
            c.op(OP_ELSE);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_ELSE);
        {
            c.local_get(4);
            c.i32_const(0x20);
            c.op(OP_I32_LT_U);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.local_get(7);
            c.local_get(4);
            c.call(push_byte);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(2);
        }
        c.op(OP_END);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Copy unescaped buffer to TAG_TEXT
    c.i32_const(SCRATCH_JSON_POS);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(7);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(5);
    c.i32_const(12);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.call(alloc);
    c.local_tee(6);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(6);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(6);
    c.local_get(5);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(6);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(7);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(5);
    c.call(memcpy);
    c.local_get(7);
    c.call(drop);
    c.local_get(6);
    c.finish_body(&[(9, TY_I32)])
}

fn build_json_parse_num(alloc: u32, box_i64: u32, box_f64: u32, parse_f64_bytes: u32) -> Vec<u8> {
    // params: 0: base, 1: len -> i32 (Json.Int or Json.Float variant ptr, or 0 on error)
    // locals i32: 2: p, 3: neg, 4: is_float, 5: overflow, 6: ch, 7: start, 8: unused, 9: vr, 10: digits
    // locals i64: 11: uval, 12: ival
    let mut c = Code::new();
    c.i32_const(SCRATCH_JSON_POS);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(7);
    c.local_set(2);

    // Optional '-'
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.i32_const(b'-' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.local_set(3);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(2);
    c.op(OP_END);
    c.op(OP_END);

    // Must start with digit
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(6);
    c.i32_const(b'0' as i32);
    c.op(OP_I32_LT_U);
    c.local_get(6);
    c.i32_const(b'9' as i32);
    c.op(OP_I32_GT_U);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Leading '0' cannot be followed by another digit in JSON
    c.local_get(6);
    c.i32_const(b'0' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_tee(2);
        c.local_get(1);
        c.op(OP_I32_LT_U);
        c.if_(TY_VOID);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(6);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_GE_U);
        c.local_get(6);
        c.i32_const(b'9' as i32);
        c.op(OP_I32_LE_U);
        c.op(OP_I32_AND);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_ELSE);
    {
        // Integer digits loop
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(2);
        c.local_get(1);
        c.op(OP_I32_GE_U);
        c.br_if(1);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(6);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_LT_U);
        c.local_get(6);
        c.i32_const(b'9' as i32);
        c.op(OP_I32_GT_U);
        c.op(OP_I32_OR);
        c.br_if(1);
        c.local_get(6);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_SUB);
        c.local_set(10); // digit
        // uval overflow check: if uval > 922337203685477580 || (uval == 922337203685477580 && d > 8)
        c.local_get(11);
        c.i64_const(922_337_203_685_477_580);
        c.op(OP_I64_GT_U);
        c.local_get(11);
        c.i64_const(922_337_203_685_477_580);
        c.op(OP_I64_EQ);
        c.local_get(10);
        c.i32_const(8);
        c.op(OP_I32_GT_U);
        c.op(OP_I32_AND);
        c.op(OP_I32_OR);
        c.if_(TY_VOID);
        c.i32_const(1);
        c.local_set(5);
        c.op(OP_ELSE);
        c.local_get(11);
        c.i64_const(10);
        c.op(OP_I64_MUL);
        c.local_get(10);
        c.op(OP_I64_EXTEND_I32_U);
        c.op(OP_I64_ADD);
        c.local_set(11);
        c.op(OP_END);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);

    // Optional fractional part '.'
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.i32_const(b'.' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.i32_const(1);
        c.local_set(4);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.i32_const(0);
        c.local_set(10); // count frac digits
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(2);
        c.local_get(1);
        c.op(OP_I32_GE_U);
        c.br_if(1);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(6);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_LT_U);
        c.local_get(6);
        c.i32_const(b'9' as i32);
        c.op(OP_I32_GT_U);
        c.op(OP_I32_OR);
        c.br_if(1);
        c.local_get(10);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(10);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(10);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Optional exponent [eE][+-]?d+
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(6);
    c.i32_const(b'e' as i32);
    c.op(OP_I32_EQ);
    c.local_get(6);
    c.i32_const(b'E' as i32);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    {
        c.i32_const(1);
        c.local_set(4);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_tee(2);
        c.local_get(1);
        c.op(OP_I32_LT_U);
        c.if_(TY_VOID);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(6);
        c.i32_const(b'-' as i32);
        c.op(OP_I32_EQ);
        c.local_get(6);
        c.i32_const(b'+' as i32);
        c.op(OP_I32_EQ);
        c.op(OP_I32_OR);
        c.if_(TY_VOID);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.op(OP_END);
        c.op(OP_END);

        c.i32_const(0);
        c.local_set(10);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(2);
        c.local_get(1);
        c.op(OP_I32_GE_U);
        c.br_if(1);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_tee(6);
        c.i32_const(b'0' as i32);
        c.op(OP_I32_LT_U);
        c.local_get(6);
        c.i32_const(b'9' as i32);
        c.op(OP_I32_GT_U);
        c.op(OP_I32_OR);
        c.br_if(1);
        c.local_get(10);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(10);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(2);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(10);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Save updated cursor
    c.i32_const(SCRATCH_JSON_POS);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 0);

    // Check if integer fits in I64
    c.local_get(4);
    c.op(OP_I32_EQZ);
    c.local_get(5);
    c.op(OP_I32_EQZ);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.if_(TY_VOID);
        {
            // Negative: uval <= 0x8000_0000_0000_0000
            c.local_get(11);
            c.i64_const(i64::MIN);
            c.op(OP_I64_LE_U);
            c.if_(TY_VOID);
            c.i64_const(0);
            c.local_get(11);
            c.op(OP_I64_SUB);
            c.local_set(12);
            // Make Json.Int (tag 2)
            c.i32_const(20);
            c.call(alloc);
            c.local_tee(9);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(9);
            c.i32_const(TAG_VARIANT);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(9);
            c.i32_const(2);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(9);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 12);
            c.local_get(9);
            c.local_get(12);
            c.call(box_i64);
            c.store(OP_I32_STORE, 2, 16);
            c.local_get(9);
            c.op(OP_RETURN);
            c.op(OP_END);
        }
        c.op(OP_ELSE);
        {
            // Positive: uval <= i64::MAX
            c.local_get(11);
            c.i64_const(i64::MAX);
            c.op(OP_I64_LE_U);
            c.if_(TY_VOID);
            c.i32_const(20);
            c.call(alloc);
            c.local_tee(9);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(9);
            c.i32_const(TAG_VARIANT);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(9);
            c.i32_const(2);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(9);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 12);
            c.local_get(9);
            c.local_get(11);
            c.call(box_i64);
            c.store(OP_I32_STORE, 2, 16);
            c.local_get(9);
            c.op(OP_RETURN);
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_END);

    // Emit Json.Float (tag 3) via exact decimal-to-binary parser
    c.local_get(0);
    c.local_get(7);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.local_get(7);
    c.op(OP_I32_SUB);
    c.i32_const(0); // allow_special = false
    c.i32_const(SCRATCH_BUF + 128);
    c.call(parse_f64_bytes);
    c.op(OP_DROP);
    c.i32_const(20);
    c.call(alloc);
    c.local_tee(9);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(9);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(9);
    c.i32_const(3);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(9);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(9);
    c.i32_const(SCRATCH_BUF + 128);
    c.load(OP_F64_LOAD, 3, 0);
    c.call(box_f64);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(9);
    c.finish_body(&[(9, TY_I32), (2, TY_I64)])
}

#[allow(clippy::too_many_arguments)]
fn build_json_parse_val(
    self_idx: u32,
    alloc: u32,
    box_i64: u32,
    list_alloc: u32,
    list_grow: u32,
    map_empty: u32,
    map_set: u32,
    skip_ws: u32,
    parse_str: u32,
    parse_num: u32,
) -> Vec<u8> {
    // params: 0: base, 1: len -> i32 (Json variant ptr, or 0 on error)
    // locals: 2: p, 3: ch, 4: vr, 5: col, 6: key, 7: item, 8: lidx
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.call(skip_ws);
    c.i32_const(SCRATCH_JSON_POS);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(2);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_set(3);

    // 'n' -> null
    c.local_get(3);
    c.i32_const(b'n' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(4);
        c.op(OP_I32_ADD);
        c.local_get(1);
        c.op(OP_I32_GT_U);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 0, 0);
        c.i32_const(i32::from_le_bytes(*b"null"));
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.i32_const(SCRATCH_JSON_POS);
        c.local_get(2);
        c.i32_const(4);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
        c.i32_const(16);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // 't' -> true
    c.local_get(3);
    c.i32_const(b't' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(4);
        c.op(OP_I32_ADD);
        c.local_get(1);
        c.op(OP_I32_GT_U);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 0, 0);
        c.i32_const(i32::from_le_bytes(*b"true"));
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.i32_const(SCRATCH_JSON_POS);
        c.local_get(2);
        c.i32_const(4);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.i64_const(1);
        c.call(box_i64);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // 'f' -> false
    c.local_get(3);
    c.i32_const(b'f' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(5);
        c.op(OP_I32_ADD);
        c.local_get(1);
        c.op(OP_I32_GT_U);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 0, 0);
        c.i32_const(i32::from_le_bytes(*b"fals"));
        c.op(OP_I32_NE);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 4);
        c.i32_const(b'e' as i32);
        c.op(OP_I32_NE);
        c.op(OP_I32_OR);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.i32_const(SCRATCH_JSON_POS);
        c.local_get(2);
        c.i32_const(5);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.i64_const(0);
        c.call(box_i64);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // '"' -> Text
    c.local_get(3);
    c.i32_const(b'"' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.local_get(1);
        c.call(parse_str);
        c.local_tee(7);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(4);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.local_get(7);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // '[' -> Array
    c.local_get(3);
    c.i32_const(b'[' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.i32_const(SCRATCH_JSON_POS);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
        c.i32_const(LK_VAL);
        c.i32_const(4);
        c.call(list_alloc);
        c.local_set(5);
        c.local_get(0);
        c.local_get(1);
        c.call(skip_ws);
        c.i32_const(SCRATCH_JSON_POS);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_tee(2);
        c.local_get(1);
        c.op(OP_I32_LT_U);
        c.if_(TY_VOID);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.i32_const(b']' as i32);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.i32_const(SCRATCH_JSON_POS);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
        // Wrap empty array
        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(5);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.local_get(5);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.op(OP_END);

        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(0);
            c.local_get(1);
            c.call(self_idx);
            c.local_tee(7);
            c.op(OP_I32_EQZ);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            // Push item into list (col = local 5)
            c.local_get(5);
            c.load(OP_I32_LOAD, 2, 8);
            c.local_tee(8);
            c.local_get(5);
            c.load(OP_I32_LOAD, 2, 12);
            c.op(OP_I32_GE_S);
            c.if_(TY_VOID);
            c.local_get(5);
            c.call(list_grow);
            c.op(OP_END);
            c.local_get(5);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(8);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_get(7);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(5);
            c.local_get(8);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 8);

            c.local_get(0);
            c.local_get(1);
            c.call(skip_ws);
            c.i32_const(SCRATCH_JSON_POS);
            c.load(OP_I32_LOAD, 2, 0);
            c.local_tee(2);
            c.local_get(1);
            c.op(OP_I32_GE_U);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.local_get(0);
            c.local_get(2);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_tee(3);
            c.i32_const(b',' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.i32_const(SCRATCH_JSON_POS);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);
            c.br(1);
            c.op(OP_END);
            c.local_get(3);
            c.i32_const(b']' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.i32_const(SCRATCH_JSON_POS);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);
            c.br(2);
            c.op(OP_END);
            c.i32_const(0);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        c.op(OP_END);

        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(5);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.local_get(5);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // '{' -> Object
    c.local_get(3);
    c.i32_const(b'{' as i32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.i32_const(SCRATCH_JSON_POS);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
        c.call(map_empty);
        c.local_set(5);
        c.local_get(0);
        c.local_get(1);
        c.call(skip_ws);
        c.i32_const(SCRATCH_JSON_POS);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_tee(2);
        c.local_get(1);
        c.op(OP_I32_LT_U);
        c.if_(TY_VOID);
        c.local_get(0);
        c.local_get(2);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.i32_const(b'}' as i32);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.i32_const(SCRATCH_JSON_POS);
        c.local_get(2);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 0);
        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(6);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.local_get(5);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.op(OP_END);

        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(0);
            c.local_get(1);
            c.call(skip_ws);
            c.local_get(0);
            c.local_get(1);
            c.call(parse_str);
            c.local_tee(6);
            c.op(OP_I32_EQZ);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.local_get(0);
            c.local_get(1);
            c.call(skip_ws);
            c.i32_const(SCRATCH_JSON_POS);
            c.load(OP_I32_LOAD, 2, 0);
            c.local_tee(2);
            c.local_get(1);
            c.op(OP_I32_GE_U);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.local_get(0);
            c.local_get(2);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.i32_const(b':' as i32);
            c.op(OP_I32_NE);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.i32_const(SCRATCH_JSON_POS);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);

            c.local_get(0);
            c.local_get(1);
            c.call(self_idx);
            c.local_tee(7);
            c.op(OP_I32_EQZ);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);

            c.local_get(5);
            c.local_get(6);
            c.local_get(7);
            c.call(map_set);
            c.local_set(5);

            c.local_get(0);
            c.local_get(1);
            c.call(skip_ws);
            c.i32_const(SCRATCH_JSON_POS);
            c.load(OP_I32_LOAD, 2, 0);
            c.local_tee(2);
            c.local_get(1);
            c.op(OP_I32_GE_U);
            c.if_(TY_VOID);
            c.i32_const(0);
            c.op(OP_RETURN);
            c.op(OP_END);
            c.local_get(0);
            c.local_get(2);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_tee(3);
            c.i32_const(b',' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.i32_const(SCRATCH_JSON_POS);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);
            c.br(1);
            c.op(OP_END);
            c.local_get(3);
            c.i32_const(b'}' as i32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.i32_const(SCRATCH_JSON_POS);
            c.local_get(2);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);
            c.br(2);
            c.op(OP_END);
            c.i32_const(0);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
        c.op(OP_END);

        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(6);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.local_get(5);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Number ('-' or '0'..'9')
    c.local_get(3);
    c.i32_const(b'-' as i32);
    c.op(OP_I32_EQ);
    c.local_get(3);
    c.i32_const(b'0' as i32);
    c.op(OP_I32_GE_U);
    c.local_get(3);
    c.i32_const(b'9' as i32);
    c.op(OP_I32_LE_U);
    c.op(OP_I32_AND);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(1);
    c.call(parse_num);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.i32_const(0);
    c.finish_body(&[(7, TY_I32)])
}

fn build_json_parse(alloc: u32, err_msg_addr: i32, skip_ws: u32, parse_val: u32) -> Vec<u8> {
    // param 0: text -> i32 (Result<Json, Text>: tag 0 = Ok, tag 1 = Err)
    // locals: 1: base, 2: len, 3: val, 4: res
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.i32_const(SCRATCH_JSON_POS);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 0);

    c.local_get(1);
    c.local_get(2);
    c.call(parse_val);
    c.local_tee(3);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    {
        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(1); // Err
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.i32_const(err_msg_addr);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Ensure no trailing non-whitespace bytes
    c.local_get(1);
    c.local_get(2);
    c.call(skip_ws);
    c.i32_const(SCRATCH_JSON_POS);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_get(2);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    {
        c.i32_const(20);
        c.call(alloc);
        c.local_tee(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(4);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(4);
        c.i32_const(1); // Err
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(4);
        c.i32_const(err_msg_addr);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(4);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Result.Ok(val) (tag 0)
    c.i32_const(20);
    c.call(alloc);
    c.local_tee(4);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(4);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(4);
    c.i32_const(0); // Ok
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(4);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(4);
    c.local_get(3);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(4);
    c.finish_body(&[(4, TY_I32)])
}
