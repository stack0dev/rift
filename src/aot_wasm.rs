//! Zero-dependency pure-Rust WebAssembly 1.0 (`.wasm`) AOT backend (`rift build --wasm`).
//!
//! Compiles the reachable typed-IR (`crate::tir`) call graph from `entry` directly into a
//! standalone WebAssembly 1.0 binary with zero external toolchains:
//! - Eliminates proved overflow/divide-by-zero/contract checks from `src/stops/`.
//! - Exports every reachable user function directly (omitting internal `_proved` flags so
//!   JavaScript/TypeScript can call `instance.exports.fib(35n)` cleanly), plus WASI `_start`
//!   when the entry takes no arguments.
//! - Imports `wasi_snapshot_preview1.fd_write` only when `print`/`eprint` is reachable,
//!   so pure Rift libraries require zero host imports in browsers and Node.js.
//! - Uses linear memory with a copy-on-write reference-counted bump allocator supporting
//!   `Text`, `List<T>` (byte/word/64-bit), records, tagged unions (`Option`/`Result`),
//!   `Borrow`, `Box`/`Unbox`, and `list_range`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::check::{Iface, IntKind, SymbolId};
use crate::compile::{Arith, BitOp, Rel};
use crate::store::Workspace;
use crate::tir::{self, Builtin, Const, End, Func, Kind, Op, Part, Target, Val};
use crate::value::Value;

// Wasm value types.
const TY_I32: u8 = 0x7f;
const TY_I64: u8 = 0x7e;
const TY_F64: u8 = 0x7c;
const TY_VOID: u8 = 0x40;

// Wasm opcodes (MVP 1.0 only — zero proposals required).
const OP_UNREACHABLE: u8 = 0x00;
const OP_BLOCK: u8 = 0x02;
const OP_LOOP: u8 = 0x03;
const OP_IF: u8 = 0x04;
const OP_ELSE: u8 = 0x05;
const OP_END: u8 = 0x0b;
const OP_BR: u8 = 0x0c;
const OP_BR_IF: u8 = 0x0d;
const OP_BR_TABLE: u8 = 0x0e;
const OP_RETURN: u8 = 0x0f;
const OP_CALL: u8 = 0x10;
const OP_DROP: u8 = 0x1a;

const OP_LOCAL_GET: u8 = 0x20;
const OP_LOCAL_SET: u8 = 0x21;
const OP_LOCAL_TEE: u8 = 0x22;
const OP_GLOBAL_GET: u8 = 0x23;
const OP_GLOBAL_SET: u8 = 0x24;

const OP_I32_LOAD: u8 = 0x28;
const OP_I64_LOAD: u8 = 0x29;
const OP_F64_LOAD: u8 = 0x2b;
const OP_I32_LOAD8_U: u8 = 0x2d;
const OP_I32_STORE: u8 = 0x36;
const OP_I64_STORE: u8 = 0x37;
const OP_F64_STORE: u8 = 0x39;
const OP_I32_STORE8: u8 = 0x3a;
const OP_MEMORY_SIZE: u8 = 0x3f;
const OP_MEMORY_GROW: u8 = 0x40;

const OP_I32_CONST: u8 = 0x41;
const OP_I64_CONST: u8 = 0x42;
const OP_F64_CONST: u8 = 0x44;

const OP_I32_EQZ: u8 = 0x45;
const OP_I32_EQ: u8 = 0x46;
const OP_I32_NE: u8 = 0x47;
const OP_I32_LT_S: u8 = 0x48;
const OP_I32_LT_U: u8 = 0x49;
const OP_I32_GT_S: u8 = 0x4a;
const OP_I32_GT_U: u8 = 0x4b;
const OP_I32_LE_S: u8 = 0x4c;
const OP_I32_LE_U: u8 = 0x4d;
const OP_I32_GE_S: u8 = 0x4e;
const OP_I32_GE_U: u8 = 0x4f;

const OP_I64_EQ: u8 = 0x51;
const OP_I64_NE: u8 = 0x52;
const OP_I64_LT_S: u8 = 0x53;
const OP_I64_LT_U: u8 = 0x54;
const OP_I64_GT_S: u8 = 0x55;
const OP_I64_GT_U: u8 = 0x56;
const OP_I64_LE_S: u8 = 0x57;
const OP_I64_LE_U: u8 = 0x58;
const OP_I64_GE_S: u8 = 0x59;
const OP_I64_GE_U: u8 = 0x5a;

const OP_F64_EQ: u8 = 0x61;
const OP_F64_NE: u8 = 0x62;
const OP_F64_LT: u8 = 0x63;
const OP_F64_GT: u8 = 0x64;
const OP_F64_LE: u8 = 0x65;
const OP_F64_GE: u8 = 0x66;

const OP_I32_ADD: u8 = 0x6a;
const OP_I32_SUB: u8 = 0x6b;
const OP_I32_MUL: u8 = 0x6c;
const OP_I32_AND: u8 = 0x71;
const OP_I32_OR: u8 = 0x72;
const OP_I32_XOR: u8 = 0x73;
const OP_I32_SHL: u8 = 0x74;
const OP_I32_SHR_S: u8 = 0x75;
const OP_I32_SHR_U: u8 = 0x76;

const OP_I64_ADD: u8 = 0x7c;
const OP_I64_SUB: u8 = 0x7d;
const OP_I64_MUL: u8 = 0x7e;
const OP_I64_DIV_S: u8 = 0x7f;
const OP_I64_DIV_U: u8 = 0x80;
const OP_I64_REM_S: u8 = 0x81;
const OP_I64_REM_U: u8 = 0x82;
const OP_I64_AND: u8 = 0x83;
const OP_I64_OR: u8 = 0x84;
const OP_I64_XOR: u8 = 0x85;
const OP_I64_SHL: u8 = 0x86;
const OP_I64_SHR_S: u8 = 0x87;
const OP_I64_SHR_U: u8 = 0x88;

const OP_F64_ABS: u8 = 0x99;
const OP_F64_NEG: u8 = 0x9a;
const OP_F64_CEIL: u8 = 0x9b;
const OP_F64_FLOOR: u8 = 0x9c;
const OP_F64_NEAREST: u8 = 0x9e;
const OP_F64_SQRT: u8 = 0x9f;
const OP_F64_ADD: u8 = 0xa0;
const OP_F64_SUB: u8 = 0xa1;
const OP_F64_MUL: u8 = 0xa2;
const OP_F64_DIV: u8 = 0xa3;

const OP_I32_WRAP_I64: u8 = 0xa7;
const OP_I64_TRUNC_F64_S: u8 = 0xb0;
const OP_I64_EXTEND_I32_S: u8 = 0xac;
const OP_I64_EXTEND_I32_U: u8 = 0xad;
const OP_F64_CONVERT_I64_S: u8 = 0xb9;
const OP_I64_REINTERPRET_F64: u8 = 0xbd;
const OP_F64_REINTERPRET_I64: u8 = 0xbf;

// Linear memory layout constants.
const DATA_START: u32 = 1024;
const SCRATCH_IOV: i32 = 0; // 16 bytes (2 iovecs)
const SCRATCH_NL: i32 = 16; // '\n' byte
const SCRATCH_NWRITTEN: i32 = 24;
const SCRATCH_BUF: i32 = 32; // 128 bytes scratch for formatting

// Heap object tags (offset +4; offset +0 is `rc: i32`, 0 for static/immortal).
const TAG_TEXT: i32 = 1;
const TAG_LIST: i32 = 2;
const TAG_RECORD: i32 = 3;
const TAG_VARIANT: i32 = 4;
const TAG_BOX: i32 = 5;

fn push_uleb(buf: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if v == 0 {
            break;
        }
    }
}

fn push_sleb32(buf: &mut Vec<u8>, mut v: i32) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && (byte & 0x40) == 0) || (v == -1 && (byte & 0x40) != 0);
        buf.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

fn push_sleb64(buf: &mut Vec<u8>, mut v: i64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && (byte & 0x40) == 0) || (v == -1 && (byte & 0x40) != 0);
        buf.push(if done { byte } else { byte | 0x80 });
        if done {
            break;
        }
    }
}

fn push_str(buf: &mut Vec<u8>, s: &str) {
    push_uleb(buf, s.len() as u32);
    buf.extend_from_slice(s.as_bytes());
}

fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    push_uleb(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

fn wasm_ty(k: Kind) -> u8 {
    match k {
        Kind::Int(IntKind::I64 | IntKind::U64) => TY_I64,
        Kind::F64 => TY_F64,
        Kind::Int(IntKind::I32 | IntKind::U32 | IntKind::U8)
        | Kind::Bool
        | Kind::Unit
        | Kind::Value => TY_I32,
    }
}

fn list_elem_size(k: Kind) -> i32 {
    match k {
        Kind::Bool | Kind::Int(IntKind::U8) => 1,
        Kind::Int(IntKind::I32 | IntKind::U32) | Kind::Unit | Kind::Value => 4,
        Kind::Int(IntKind::I64 | IntKind::U64) | Kind::F64 => 8,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FuncSig {
    params: Vec<u8>,
    results: Vec<u8>,
}

struct TypePool {
    sigs: Vec<FuncSig>,
    map: BTreeMap<FuncSig, u32>,
}

impl TypePool {
    fn new() -> Self {
        Self {
            sigs: Vec::new(),
            map: BTreeMap::new(),
        }
    }

    fn intern(&mut self, params: Vec<u8>, results: Vec<u8>) -> u32 {
        let sig = FuncSig { params, results };
        if let Some(&idx) = self.map.get(&sig) {
            return idx;
        }
        let idx = self.sigs.len() as u32;
        self.sigs.push(sig.clone());
        self.map.insert(sig, idx);
        idx
    }
}

struct DataPool {
    bytes: Vec<u8>,
    texts: BTreeMap<String, i32>,
}

impl DataPool {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            texts: BTreeMap::new(),
        }
    }

    fn intern_text(&mut self, s: &str) -> i32 {
        if let Some(&addr) = self.texts.get(s) {
            return addr;
        }
        // Align to 8 bytes.
        while !self.bytes.len().is_multiple_of(8) {
            self.bytes.push(0);
        }
        let addr = (DATA_START as usize + self.bytes.len()) as i32;
        // Header: [0: rc=0 (immortal)][4: tag=TAG_TEXT][8: len][12..: utf-8 bytes]
        self.bytes.extend_from_slice(&0i32.to_le_bytes());
        self.bytes.extend_from_slice(&TAG_TEXT.to_le_bytes());
        self.bytes
            .extend_from_slice(&(s.len() as i32).to_le_bytes());
        self.bytes.extend_from_slice(s.as_bytes());
        self.texts.insert(s.to_string(), addr);
        addr
    }

    fn heap_start(&self) -> i32 {
        let end = DATA_START as usize + self.bytes.len();
        ((end + 7) & !7) as i32
    }
}

/// Tiny instruction emitter helper.
struct Code {
    buf: Vec<u8>,
}

impl Code {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(256),
        }
    }

    fn op(&mut self, b: u8) {
        self.buf.push(b);
    }

    fn i32_const(&mut self, v: i32) {
        self.buf.push(OP_I32_CONST);
        push_sleb32(&mut self.buf, v);
    }

    fn i64_const(&mut self, v: i64) {
        self.buf.push(OP_I64_CONST);
        push_sleb64(&mut self.buf, v);
    }

    fn f64_const(&mut self, v: f64) {
        self.buf.push(OP_F64_CONST);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn local_get(&mut self, idx: u32) {
        self.buf.push(OP_LOCAL_GET);
        push_uleb(&mut self.buf, idx);
    }

    fn local_set(&mut self, idx: u32) {
        self.buf.push(OP_LOCAL_SET);
        push_uleb(&mut self.buf, idx);
    }

    fn local_tee(&mut self, idx: u32) {
        self.buf.push(OP_LOCAL_TEE);
        push_uleb(&mut self.buf, idx);
    }

    fn global_get(&mut self, idx: u32) {
        self.buf.push(OP_GLOBAL_GET);
        push_uleb(&mut self.buf, idx);
    }

    fn global_set(&mut self, idx: u32) {
        self.buf.push(OP_GLOBAL_SET);
        push_uleb(&mut self.buf, idx);
    }

    fn call(&mut self, idx: u32) {
        self.buf.push(OP_CALL);
        push_uleb(&mut self.buf, idx);
    }

    fn load(&mut self, opcode: u8, align: u32, offset: u32) {
        self.buf.push(opcode);
        push_uleb(&mut self.buf, align);
        push_uleb(&mut self.buf, offset);
    }

    fn store(&mut self, opcode: u8, align: u32, offset: u32) {
        self.buf.push(opcode);
        push_uleb(&mut self.buf, align);
        push_uleb(&mut self.buf, offset);
    }

    fn block(&mut self, ty: u8) {
        self.buf.push(OP_BLOCK);
        self.buf.push(ty);
    }

    fn loop_(&mut self, ty: u8) {
        self.buf.push(OP_LOOP);
        self.buf.push(ty);
    }

    fn if_(&mut self, ty: u8) {
        self.buf.push(OP_IF);
        self.buf.push(ty);
    }

    fn br(&mut self, depth: u32) {
        self.buf.push(OP_BR);
        push_uleb(&mut self.buf, depth);
    }

    fn br_if(&mut self, depth: u32) {
        self.buf.push(OP_BR_IF);
        push_uleb(&mut self.buf, depth);
    }

    fn finish_body(self, extra_locals: &[(u32, u8)]) -> Vec<u8> {
        let mut body = Vec::with_capacity(self.buf.len() + 16);
        let non_empty: Vec<(u32, u8)> = extra_locals
            .iter()
            .copied()
            .filter(|(c, _)| *c > 0)
            .collect();
        push_uleb(&mut body, non_empty.len() as u32);
        for (count, ty) in non_empty {
            push_uleb(&mut body, count);
            body.push(ty);
        }
        body.extend_from_slice(&self.buf);
        body.push(OP_END);
        let mut framed = Vec::with_capacity(body.len() + 5);
        push_uleb(&mut framed, body.len() as u32);
        framed.extend_from_slice(&body);
        framed
    }
}

/// Indices of internal runtime helper functions emitted in the `.wasm` module.
struct Helpers {
    fd_write: Option<u32>,
    alloc: u32,
    dup: u32,
    drop_: u32,
    print: Option<u32>,
    eprint: Option<u32>,
    concat: u32,
    cmp_text: u32,
    text_of_int: u32,
    text_of_f64_fixed: u32,
    list_alloc: u32,
    list_unique: u32,
    list_grow: u32,
    list_range: u32,
    record_unique: u32,
}

fn build_alloc_body() -> Vec<u8> {
    // param 0: size (i32) -> i32 (8-byte aligned ptr)
    // locals: 1: ptr (i32), 2: next (i32), 3: cur_bytes (i32), 4: need_pages (i32)
    let mut c = Code::new();
    c.global_get(0);
    c.local_set(1);
    // next = (ptr + ((size + 7) & !7))
    c.local_get(1);
    c.local_get(0);
    c.i32_const(7);
    c.op(OP_I32_ADD);
    c.i32_const(-8);
    c.op(OP_I32_AND);
    c.op(OP_I32_ADD);
    c.local_tee(2);
    // cur_bytes = memory.size << 16
    c.op(OP_MEMORY_SIZE);
    c.buf.push(0x00);
    c.i32_const(16);
    c.op(OP_I32_SHL);
    c.local_tee(3);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    {
        // need_pages = ((next - cur_bytes) + 65535) >> 16
        c.local_get(2);
        c.local_get(3);
        c.op(OP_I32_SUB);
        c.i32_const(65535);
        c.op(OP_I32_ADD);
        c.i32_const(16);
        c.op(OP_I32_SHR_U);
        c.op(OP_MEMORY_GROW);
        c.buf.push(0x00);
        c.i32_const(-1);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.op(OP_UNREACHABLE);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(2);
    c.global_set(0);
    c.local_get(1);
    c.finish_body(&[(4, TY_I32)])
}

fn build_memcpy_body() -> Vec<u8> {
    // params: 0: dst (i32), 1: src (i32), 2: len (i32) -> ()
    // local: 3: i (i32)
    let mut c = Code::new();
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.finish_body(&[(1, TY_I32)])
}

fn build_dup_body() -> Vec<u8> {
    // param 0: ptr (i32) -> i32 (returns ptr)
    let mut c = Code::new();
    c.local_get(0);
    c.if_(TY_VOID);
    {
        // Only bump rc when rc > 0 (static/immortal objects have rc == 0).
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 0);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        {
            c.local_get(0);
            c.local_get(0);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);
        }
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(0);
    c.finish_body(&[])
}

fn build_drop_body() -> Vec<u8> {
    // param 0: ptr (i32) -> ()
    let mut c = Code::new();
    c.local_get(0);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 0);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        {
            c.local_get(0);
            c.local_get(0);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_SUB);
            c.store(OP_I32_STORE, 2, 0);
        }
        c.op(OP_END);
    }
    c.op(OP_END);
    c.finish_body(&[])
}

fn build_print_body(fd: i32, fd_write_idx: u32) -> Vec<u8> {
    // param 0: text_ptr (i32) -> ()
    let mut c = Code::new();
    // Write '\n' at SCRATCH_NL
    c.i32_const(SCRATCH_NL);
    c.i32_const(10);
    c.store(OP_I32_STORE8, 0, 0);
    // iov[0] = { ptr = text_ptr + 12, len = load(text_ptr + 8) }
    c.i32_const(SCRATCH_IOV);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 0);
    c.i32_const(SCRATCH_IOV + 4);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.store(OP_I32_STORE, 2, 0);
    // iov[1] = { ptr = SCRATCH_NL, len = 1 }
    c.i32_const(SCRATCH_IOV + 8);
    c.i32_const(SCRATCH_NL);
    c.store(OP_I32_STORE, 2, 0);
    c.i32_const(SCRATCH_IOV + 12);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    // fd_write(fd, SCRATCH_IOV, 2, SCRATCH_NWRITTEN)
    c.i32_const(fd);
    c.i32_const(SCRATCH_IOV);
    c.i32_const(2);
    c.i32_const(SCRATCH_NWRITTEN);
    c.call(fd_write_idx);
    c.op(OP_DROP);
    c.finish_body(&[])
}

fn build_concat_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // params: 0: a (i32), 1: b (i32) -> i32
    // locals: 2: la (i32), 3: lb (i32), 4: out (i32)
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.i32_const(12);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(4);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(4);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(4);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);
    // copy a
    c.local_get(4);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.call(memcpy_idx);
    // copy b
    c.local_get(4);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(3);
    c.call(memcpy_idx);
    c.local_get(4);
    c.finish_body(&[(3, TY_I32)])
}

fn build_cmp_text_body() -> Vec<u8> {
    // params: 0: a (i32), 1: b (i32) -> i32 (<0, 0, >0)
    // locals: 2: la, 3: lb, 4: min_l, 5: i, 6: ca, 7: cb
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_LT_U);
    c.if_(TY_I32);
    c.local_get(2);
    c.op(OP_ELSE);
    c.local_get(3);
    c.op(OP_END);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(4);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(6);
    c.local_get(1);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(7);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.local_get(6);
    c.local_get(7);
    c.op(OP_I32_SUB);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.finish_body(&[(6, TY_I32)])
}

fn build_text_of_int_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // param 0: x (i64) -> i32 (Text ptr)
    // locals: 1: pos (i32), 2: len (i32), 3: out (i32), 4: neg (i32), 5: u (i64)
    let mut c = Code::new();
    c.i32_const(SCRATCH_BUF + 64);
    c.local_set(1);
    c.local_get(0);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.if_(TY_VOID);
    {
        c.i32_const(1);
        c.local_set(4);
        // u = -(x + 1) + 1 (handles INT64_MIN safely!)
        c.i64_const(0);
        c.local_get(0);
        c.i64_const(1);
        c.op(OP_I64_ADD);
        c.op(OP_I64_SUB);
        c.i64_const(1);
        c.op(OP_I64_ADD);
        c.local_set(5);
    }
    c.op(OP_ELSE);
    {
        c.local_get(0);
        c.local_set(5);
    }
    c.op(OP_END);
    // do-while loop writing digits backwards
    c.loop_(TY_VOID);
    {
        c.local_get(1);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(1);
        c.local_get(5);
        c.i64_const(10);
        c.op(OP_I64_REM_U);
        c.op(OP_I32_WRAP_I64);
        c.i32_const(48);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE8, 0, 0);
        c.local_get(5);
        c.i64_const(10);
        c.op(OP_I64_DIV_U);
        c.local_tee(5);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.br_if(0);
    }
    c.op(OP_END);
    c.local_get(4);
    c.if_(TY_VOID);
    {
        c.local_get(1);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(1);
        c.i32_const(45); // '-'
        c.store(OP_I32_STORE8, 0, 0);
    }
    c.op(OP_END);
    c.i32_const(SCRATCH_BUF + 64);
    c.local_get(1);
    c.op(OP_I32_SUB);
    c.local_set(2);
    c.i32_const(12);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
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
    c.local_get(2);
    c.call(memcpy_idx);
    c.local_get(3);
    c.finish_body(&[(4, TY_I32), (1, TY_I64)])
}

fn build_text_of_f64_fixed_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // params: 0: x (f64), 1: decimals (i64) -> i32 (Text ptr)
    // locals: 2: neg (i32), 3: d (i32), 4: pos (i32), 5: i (i32), 6: len (i32), 7: out (i32),
    //         8: scaled (i64), 9: int_part (i64), 10: frac_part (i64), 11: pow10 (i64),
    //         12: ax (f64)
    let mut c = Code::new();
    // Validate 0 <= decimals <= 17
    c.local_get(1);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(1);
    c.i64_const(17);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(3);
    // Check sign bit via reinterpret
    c.local_get(0);
    c.op(OP_I64_REINTERPRET_F64);
    c.i64_const(63);
    c.op(OP_I64_SHR_U);
    c.op(OP_I32_WRAP_I64);
    c.local_set(2);
    c.local_get(0);
    c.op(OP_F64_ABS);
    c.local_set(12);
    // Compute pow10 = 10^d
    c.i64_const(1);
    c.local_set(11);
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(11);
    c.i64_const(10);
    c.op(OP_I64_MUL);
    c.local_set(11);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // scaled = trunc(nearest(ax * (double)pow10))
    c.local_get(12);
    c.local_get(11);
    c.op(OP_F64_CONVERT_I64_S);
    c.op(OP_F64_MUL);
    c.op(OP_F64_NEAREST);
    c.op(OP_I64_TRUNC_F64_S);
    c.local_set(8);
    c.local_get(8);
    c.local_get(11);
    c.op(OP_I64_DIV_U);
    c.local_set(9);
    c.local_get(8);
    c.local_get(11);
    c.op(OP_I64_REM_U);
    c.local_set(10);
    // Write backwards into SCRATCH_BUF + 96
    c.i32_const(SCRATCH_BUF + 96);
    c.local_set(4);
    c.local_get(3);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.i32_const(0);
        c.local_set(5);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(5);
        c.local_get(3);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(4);
        c.local_get(10);
        c.i64_const(10);
        c.op(OP_I64_REM_U);
        c.op(OP_I32_WRAP_I64);
        c.i32_const(48);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE8, 0, 0);
        c.local_get(10);
        c.i64_const(10);
        c.op(OP_I64_DIV_U);
        c.local_set(10);
        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(5);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        // '.'
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(4);
        c.i32_const(46);
        c.store(OP_I32_STORE8, 0, 0);
    }
    c.op(OP_END);
    // integer digits
    c.loop_(TY_VOID);
    {
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(4);
        c.local_get(9);
        c.i64_const(10);
        c.op(OP_I64_REM_U);
        c.op(OP_I32_WRAP_I64);
        c.i32_const(48);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE8, 0, 0);
        c.local_get(9);
        c.i64_const(10);
        c.op(OP_I64_DIV_U);
        c.local_tee(9);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.br_if(0);
    }
    c.op(OP_END);
    c.local_get(2);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(4);
        c.i32_const(45);
        c.store(OP_I32_STORE8, 0, 0);
    }
    c.op(OP_END);
    c.i32_const(SCRATCH_BUF + 96);
    c.local_get(4);
    c.op(OP_I32_SUB);
    c.local_set(6);
    c.i32_const(12);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(7);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(7);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(7);
    c.local_get(6);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(7);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(4);
    c.local_get(6);
    c.call(memcpy_idx);
    c.local_get(7);
    c.finish_body(&[(6, TY_I32), (4, TY_I64), (1, TY_F64)])
}

fn build_list_alloc_body(alloc_idx: u32) -> Vec<u8> {
    // params: 0: elem_size (i32), 1: cap (i32) -> i32 (List ptr)
    // local: 2: hdr (i32)
    let mut c = Code::new();
    c.i32_const(24);
    c.call(alloc_idx);
    c.local_tee(2);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0); // rc = 1
    c.local_get(2);
    c.i32_const(TAG_LIST);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(2);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 8); // len = 0
    c.local_get(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 12); // cap
    c.local_get(2);
    c.local_get(0);
    c.store(OP_I32_STORE, 2, 16); // elem_size
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.local_get(0);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(1);
        c.local_get(0);
        c.op(OP_I32_MUL);
        c.call(alloc_idx);
        c.store(OP_I32_STORE, 2, 20);
    }
    c.op(OP_ELSE);
    {
        c.local_get(2);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 20);
    }
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(1, TY_I32)])
}

fn build_list_unique_body(list_alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // params: 0: list_ptr (i32), 1: want_es (i32) -> i32
    // locals: 2: len, 3: cap, 4: es, 5: nl
    let mut c = Code::new();
    // If list_ptr == 0, alloc fresh
    c.local_get(0);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(1);
    c.i32_const(4);
    c.call(list_alloc_idx);
    c.op(OP_RETURN);
    c.op(OP_END);
    // Load es, rc
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(4);
    // If rc <= 1: reuse in place (setting es if it was 0)
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.local_get(0);
        c.local_get(1);
        c.store(OP_I32_STORE, 2, 16);
        c.op(OP_END);
        c.local_get(0);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    // Shared (rc > 1): decrement old rc, clone data
    c.local_get(0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(4);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(1);
    c.local_set(4);
    c.op(OP_END);
    c.local_get(2);
    c.i32_const(4);
    c.op(OP_I32_LT_S);
    c.if_(TY_I32);
    c.i32_const(4);
    c.op(OP_ELSE);
    c.local_get(2);
    c.op(OP_END);
    c.local_set(3);
    c.local_get(4);
    c.local_get(3);
    c.call(list_alloc_idx);
    c.local_tee(5);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(5);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(2);
        c.local_get(4);
        c.op(OP_I32_MUL);
        c.call(memcpy_idx);
    }
    c.op(OP_END);
    c.local_get(5);
    c.finish_body(&[(4, TY_I32)])
}

fn build_list_grow_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // param 0: list_ptr (i32) -> ()
    // locals: 1: len, 2: cap, 3: es, 4: ncap, 5: ndata
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 12);
    c.local_tee(2);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(3);
    c.local_get(2);
    c.i32_const(4);
    c.op(OP_I32_LT_S);
    c.if_(TY_I32);
    c.i32_const(4);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.op(OP_END);
    c.local_set(4);
    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_MUL);
    c.call(alloc_idx);
    c.local_set(5);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(1);
        c.local_get(3);
        c.op(OP_I32_MUL);
        c.call(memcpy_idx);
    }
    c.op(OP_END);
    c.local_get(0);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(0);
    c.local_get(5);
    c.store(OP_I32_STORE, 2, 20);
    c.finish_body(&[(5, TY_I32)])
}

fn build_list_range_body(list_alloc_idx: u32) -> Vec<u8> {
    // params: 0: start (i64), 1: end (i64) -> i32 (List<I64> ptr)
    // locals: 2: n (i32), 3: l (i32), 4: data (i32), 5: i (i32)
    let mut c = Code::new();
    c.local_get(1);
    c.local_get(0);
    c.op(OP_I64_GT_S);
    c.if_(TY_I32);
    c.local_get(1);
    c.local_get(0);
    c.op(OP_I64_SUB);
    c.op(OP_I32_WRAP_I64);
    c.op(OP_ELSE);
    c.i32_const(0);
    c.op(OP_END);
    c.local_set(2);
    c.i32_const(8);
    c.local_get(2);
    c.call(list_alloc_idx);
    c.local_tee(3);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(5);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.local_get(5);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_I64_ADD);
    c.store(OP_I64_STORE, 3, 0);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(3);
    c.finish_body(&[(4, TY_I32)])
}

fn build_record_unique_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // param 0: rec_ptr (i32) -> i32
    // locals: 1: len, 2: bytes, 3: nr
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    // Decrement old rc, copy header + 4-byte field pointers
    c.local_get(0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.i32_const(16);
    c.local_get(1);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_tee(2);
    c.call(alloc_idx);
    c.local_set(3);
    c.local_get(3);
    c.local_get(0);
    c.local_get(2);
    c.call(memcpy_idx);
    c.local_get(3);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(3);
    c.finish_body(&[(3, TY_I32)])
}

/// Emits a standalone WebAssembly 1.0 (`.wasm`) binary for `entry` and its reachable call graph.
pub fn emit_wasm(ws: &Workspace, entry: SymbolId) -> Result<Vec<u8>, String> {
    emit_wasm_roots(ws, &[entry], Some(entry))
}

/// Emits a standalone WebAssembly 1.0 (`.wasm`) binary for one or more root functions and
/// their reachable call graphs. If `start_entry` is `Some(id)` and takes no parameters, a
/// WASI `_start` export is emitted for it.
pub fn emit_wasm_roots(
    ws: &Workspace,
    roots: &[SymbolId],
    start_entry: Option<SymbolId>,
) -> Result<Vec<u8>, String> {
    if roots.is_empty() {
        return Err("`--wasm` found no functions to compile".into());
    }
    let mut queue: VecDeque<SymbolId> = VecDeque::new();
    let mut funcs: BTreeMap<SymbolId, &Func> = BTreeMap::new();
    let mut needs_wasi_io = false;

    for &root in roots {
        queue.push_back(root);
    }
    while let Some(id) = queue.pop_front() {
        if funcs.contains_key(&id) {
            continue;
        }
        let f = ws.typed(id).map_err(|why| {
            format!(
                "`{}` cannot be compiled by `--wasm`: {why:?}",
                ws.qualified_name(id)
            )
        })?;
        for c in &f.callees {
            if !funcs.contains_key(&c.symbol) {
                queue.push_back(c.symbol);
            }
        }
        for e in &f.externs {
            if let Some(Iface::Function(sig)) = &ws.ifaces[e.symbol as usize]
                && sig.extern_c.is_some()
            {
                return Err(format!(
                    "`--wasm` cannot link native `extern \"C\"` function `{}`",
                    ws.qualified_name(e.symbol)
                ));
            }
            let name = ws.headers[e.symbol as usize]
                .as_ref()
                .map_or("", |h| &*h.name);
            if name == "print" || name == "eprint" {
                needs_wasi_io = true;
            }
        }
        funcs.insert(id, f);
    }

    let mut types = TypePool::new();
    let mut data = DataPool::new();
    let mut func_types: Vec<u32> = Vec::new();
    let mut func_bodies: Vec<Vec<u8>> = Vec::new();

    // 1. Optional WASI import: `wasi_snapshot_preview1.fd_write: (i32, i32, i32, i32) -> i32`.
    let mut next_fn_idx = 0u32;
    let fd_write_ty = if needs_wasi_io {
        Some(types.intern(vec![TY_I32, TY_I32, TY_I32, TY_I32], vec![TY_I32]))
    } else {
        None
    };
    let fd_write = if needs_wasi_io {
        let idx = next_fn_idx;
        next_fn_idx += 1;
        Some(idx)
    } else {
        None
    };

    let mut add_helper = |params: Vec<u8>, results: Vec<u8>, body: Vec<u8>| -> u32 {
        let ty_idx = types.intern(params, results);
        func_types.push(ty_idx);
        func_bodies.push(body);
        let idx = next_fn_idx;
        next_fn_idx += 1;
        idx
    };

    let alloc = add_helper(vec![TY_I32], vec![TY_I32], build_alloc_body());
    let memcpy = add_helper(vec![TY_I32, TY_I32, TY_I32], vec![], build_memcpy_body());
    let dup = add_helper(vec![TY_I32], vec![TY_I32], build_dup_body());
    let drop_ = add_helper(vec![TY_I32], vec![], build_drop_body());
    let print = fd_write.map(|fdw| add_helper(vec![TY_I32], vec![], build_print_body(1, fdw)));
    let eprint = fd_write.map(|fdw| add_helper(vec![TY_I32], vec![], build_print_body(2, fdw)));
    let concat = add_helper(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_concat_body(alloc, memcpy),
    );
    let cmp_text = add_helper(vec![TY_I32, TY_I32], vec![TY_I32], build_cmp_text_body());
    let text_of_int = add_helper(
        vec![TY_I64],
        vec![TY_I32],
        build_text_of_int_body(alloc, memcpy),
    );
    let text_of_f64_fixed = add_helper(
        vec![TY_F64, TY_I64],
        vec![TY_I32],
        build_text_of_f64_fixed_body(alloc, memcpy),
    );
    let list_alloc = add_helper(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_list_alloc_body(alloc),
    );
    let list_unique = add_helper(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_list_unique_body(list_alloc, memcpy),
    );
    let list_grow = add_helper(vec![TY_I32], vec![], build_list_grow_body(alloc, memcpy));
    let list_range = add_helper(
        vec![TY_I64, TY_I64],
        vec![TY_I32],
        build_list_range_body(list_alloc),
    );
    let record_unique = add_helper(
        vec![TY_I32],
        vec![TY_I32],
        build_record_unique_body(alloc, memcpy),
    );

    let helpers = Helpers {
        fd_write,
        alloc,
        dup,
        drop_,
        print,
        eprint,
        concat,
        cmp_text,
        text_of_int,
        text_of_f64_fixed,
        list_alloc,
        list_unique,
        list_grow,
        list_range,
        record_unique,
    };

    // 2. Assign Wasm function indices for every reachable Rift function + its non-empty lambdas.
    let mut fn_indices: BTreeMap<SymbolId, u32> = BTreeMap::new();
    let mut lam_indices: BTreeMap<(SymbolId, u32), u32> = BTreeMap::new();
    let mut ordered_fns: Vec<(SymbolId, Option<u32>, &Func)> = Vec::new();

    for (&id, &f) in &funcs {
        let mut params = Vec::with_capacity(f.params.len() + 1);
        params.push(TY_I32); // _proved
        for &p in &f.params {
            params.push(wasm_ty(f.kind(p)));
        }
        let ty_idx = types.intern(params, vec![wasm_ty(f.ret)]);
        func_types.push(ty_idx);
        fn_indices.insert(id, next_fn_idx);
        next_fn_idx += 1;
        ordered_fns.push((id, None, f));

        for (li, lam) in f.lambdas.iter().enumerate() {
            if lam.blocks.is_empty() {
                continue;
            }
            let mut lparams = Vec::with_capacity(lam.params.len() + 1);
            lparams.push(TY_I32);
            for &p in &lam.params {
                lparams.push(wasm_ty(lam.kind(p)));
            }
            let lty_idx = types.intern(lparams, vec![wasm_ty(lam.ret)]);
            func_types.push(lty_idx);
            lam_indices.insert((id, li as u32), next_fn_idx);
            next_fn_idx += 1;
            ordered_fns.push((id, Some(li as u32), lam));
        }
    }

    // 3. Compile each TIR function body.
    for (owner, _lam, f) in &ordered_fns {
        let body = compile_func(
            ws,
            *owner,
            f,
            &fn_indices,
            &lam_indices,
            &helpers,
            &mut data,
        )?;
        func_bodies.push(body);
    }

    // 4. Build clean JS/WASI export wrappers (omitting internal `_proved` parameter).
    let mut exports: Vec<(String, u8, u32)> = vec![("memory".into(), 0x02, 0)];
    let mut used_short_names: BTreeSet<String> = BTreeSet::new();

    // WASI `_start: () -> ()` when `start_entry` takes 0 parameters.
    if let Some(entry) = start_entry
        && funcs[&entry].params.is_empty()
    {
        let mut c = Code::new();
        c.i32_const(0);
        c.call(fn_indices[&entry]);
        c.op(OP_DROP);
        let ty_idx = types.intern(vec![], vec![]);
        func_types.push(ty_idx);
        func_bodies.push(c.finish_body(&[]));
        let start_idx = next_fn_idx;
        next_fn_idx += 1;
        exports.push(("_start".into(), 0x00, start_idx));
    }

    // Export every reachable non-prelude function with its natural Rift signature.
    for (&id, &f) in &funcs {
        let is_prelude = ws.headers[id as usize]
            .as_ref()
            .is_some_and(|h| Some(h.module) == ws.prelude);
        if is_prelude {
            continue;
        }
        let Some(short_name) = ws.headers[id as usize].as_ref().map(|h| h.name.to_string()) else {
            continue;
        };
        let mut params = Vec::with_capacity(f.params.len());
        for &p in &f.params {
            params.push(wasm_ty(f.kind(p)));
        }
        let results = if f.ret == Kind::Unit {
            vec![]
        } else {
            vec![wasm_ty(f.ret)]
        };
        let mut c = Code::new();
        c.i32_const(0); // _proved = false
        for i in 0..f.params.len() {
            c.local_get(i as u32);
        }
        c.call(fn_indices[&id]);
        if f.ret == Kind::Unit {
            c.op(OP_DROP);
        }
        let ty_idx = types.intern(params, results);
        func_types.push(ty_idx);
        func_bodies.push(c.finish_body(&[]));
        let wrap_idx = next_fn_idx;
        next_fn_idx += 1;

        if short_name != "_start" && used_short_names.insert(short_name.clone()) {
            exports.push((short_name, 0x00, wrap_idx));
        } else {
            exports.push((ws.qualified_name(id), 0x00, wrap_idx));
        }
    }

    // 5. Assemble the Wasm 1.0 binary!
    let mut wasm = Vec::with_capacity(4096);
    wasm.extend_from_slice(b"\0asm\x01\x00\x00\x00");

    // Section 1: Type section
    {
        let mut sec = Vec::new();
        push_uleb(&mut sec, types.sigs.len() as u32);
        for sig in &types.sigs {
            sec.push(0x60);
            push_uleb(&mut sec, sig.params.len() as u32);
            sec.extend_from_slice(&sig.params);
            push_uleb(&mut sec, sig.results.len() as u32);
            sec.extend_from_slice(&sig.results);
        }
        push_section(&mut wasm, 1, &sec);
    }

    // Section 2: Import section (only if WASI io is used)
    if let Some(ty_idx) = fd_write_ty {
        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        push_str(&mut sec, "wasi_snapshot_preview1");
        push_str(&mut sec, "fd_write");
        sec.push(0x00); // func import
        push_uleb(&mut sec, ty_idx);
        push_section(&mut wasm, 2, &sec);
    }

    // Section 3: Function section
    {
        let mut sec = Vec::new();
        push_uleb(&mut sec, func_types.len() as u32);
        for &ty_idx in &func_types {
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 3, &sec);
    }

    // Section 5: Memory section (16 pages = 1 MiB initial, unbounded growth)
    {
        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        sec.push(0x00); // no max
        push_uleb(&mut sec, 16);
        push_section(&mut wasm, 5, &sec);
    }

    // Section 6: Global section (global 0: mutable i32 heap pointer)
    {
        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        sec.push(TY_I32);
        sec.push(0x01); // mutable
        sec.push(OP_I32_CONST);
        push_sleb32(&mut sec, data.heap_start());
        sec.push(OP_END);
        push_section(&mut wasm, 6, &sec);
    }

    // Section 7: Export section
    {
        let mut sec = Vec::new();
        push_uleb(&mut sec, exports.len() as u32);
        for (name, kind, idx) in &exports {
            push_str(&mut sec, name);
            sec.push(*kind);
            push_uleb(&mut sec, *idx);
        }
        push_section(&mut wasm, 7, &sec);
    }

    // Section 10: Code section
    {
        let mut sec = Vec::new();
        push_uleb(&mut sec, func_bodies.len() as u32);
        for body in &func_bodies {
            sec.extend_from_slice(body);
        }
        push_section(&mut wasm, 10, &sec);
    }

    // Section 11: Data section (static string literals starting at DATA_START)
    if !data.bytes.is_empty() {
        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        push_uleb(&mut sec, 0); // memory index 0
        sec.push(OP_I32_CONST);
        push_sleb32(&mut sec, DATA_START as i32);
        sec.push(OP_END);
        push_uleb(&mut sec, data.bytes.len() as u32);
        sec.extend_from_slice(&data.bytes);
        push_section(&mut wasm, 11, &sec);
    }

    let _ = helpers.fd_write;
    Ok(wasm)
}

/// Maps every TIR `Val` to a Wasm local index, plus scratch locals for jumps and overflow checks.
struct LocalLayout {
    val_local: Vec<u32>,
    pc: u32,
    tmp_i32_a: u32,
    tmp_i32_b: u32,
    tmp_i64_a: u32,
    jump_i32: Vec<u32>,
    jump_i64: Vec<u32>,
    jump_f64: Vec<u32>,
    extra_locals: Vec<(u32, u8)>,
}

impl LocalLayout {
    fn build(f: &Func) -> Self {
        let mut val_local = vec![u32::MAX; f.kinds.len()];
        // Param 0 is `_proved`; params 1..=f.params.len() are `f.params`.
        for (i, &p) in f.params.iter().enumerate() {
            val_local[p.0 as usize] = (i + 1) as u32;
        }
        let mut next = (f.params.len() + 1) as u32;
        let mut extra_locals = Vec::new();

        // Assign non-param TIR values grouped by type for compact local declarations.
        let mut i32_vals = Vec::new();
        let mut i64_vals = Vec::new();
        let mut f64_vals = Vec::new();
        for (vi, &k) in f.kinds.iter().enumerate() {
            if val_local[vi] != u32::MAX {
                continue;
            }
            match wasm_ty(k) {
                TY_I32 => i32_vals.push(vi),
                TY_I64 => i64_vals.push(vi),
                TY_F64 => f64_vals.push(vi),
                _ => unreachable!(),
            }
        }

        // Max block params per type for parallel jump copies.
        let mut max_j32 = 0usize;
        let mut max_j64 = 0usize;
        let mut max_jf64 = 0usize;
        for blk in &f.blocks {
            let (mut n32, mut n64, mut nf) = (0, 0, 0);
            for &p in &blk.params {
                match wasm_ty(f.kind(p)) {
                    TY_I32 => n32 += 1,
                    TY_I64 => n64 += 1,
                    TY_F64 => nf += 1,
                    _ => unreachable!(),
                }
            }
            max_j32 = max_j32.max(n32);
            max_j64 = max_j64.max(n64);
            max_jf64 = max_jf64.max(nf);
        }

        // Allocate i32 locals: i32_vals + pc + 3 tmps + jump_i32.
        for vi in &i32_vals {
            val_local[*vi] = next;
            next += 1;
        }
        let pc = next;
        next += 1;
        let tmp_i32_a = next;
        next += 1;
        let tmp_i32_b = next;
        next += 1;
        let mut jump_i32 = Vec::with_capacity(max_j32);
        for _ in 0..max_j32 {
            jump_i32.push(next);
            next += 1;
        }
        let total_i32 = i32_vals.len() as u32 + 3 + max_j32 as u32;
        if total_i32 > 0 {
            extra_locals.push((total_i32, TY_I32));
        }

        // Allocate i64 locals: i64_vals + 1 tmp + jump_i64.
        for vi in &i64_vals {
            val_local[*vi] = next;
            next += 1;
        }
        let tmp_i64_a = next;
        next += 1;
        let mut jump_i64 = Vec::with_capacity(max_j64);
        for _ in 0..max_j64 {
            jump_i64.push(next);
            next += 1;
        }
        let total_i64 = i64_vals.len() as u32 + 1 + max_j64 as u32;
        if total_i64 > 0 {
            extra_locals.push((total_i64, TY_I64));
        }

        // Allocate f64 locals: f64_vals + jump_f64.
        for vi in &f64_vals {
            val_local[*vi] = next;
            next += 1;
        }
        let mut jump_f64 = Vec::with_capacity(max_jf64);
        for _ in 0..max_jf64 {
            jump_f64.push(next);
            next += 1;
        }
        let total_f64 = f64_vals.len() as u32 + max_jf64 as u32;
        if total_f64 > 0 {
            extra_locals.push((total_f64, TY_F64));
        }

        Self {
            val_local,
            pc,
            tmp_i32_a,
            tmp_i32_b,
            tmp_i64_a,
            jump_i32,
            jump_i64,
            jump_f64,
            extra_locals,
        }
    }

    fn loc(&self, v: Val) -> u32 {
        self.val_local[v.0 as usize]
    }
}

fn emit_jump(c: &mut Code, f: &Func, lay: &LocalLayout, target: &Target, loop_depth: u32) {
    let params = &f.blocks[target.block.0 as usize].params;
    if !params.is_empty() {
        let (mut i32_n, mut i64_n, mut f64_n) = (0, 0, 0);
        let mut temps = Vec::with_capacity(params.len());
        for (&p, &a) in params.iter().zip(&target.args) {
            let tmp = match wasm_ty(f.kind(p)) {
                TY_I32 => {
                    let t = lay.jump_i32[i32_n];
                    i32_n += 1;
                    t
                }
                TY_I64 => {
                    let t = lay.jump_i64[i64_n];
                    i64_n += 1;
                    t
                }
                TY_F64 => {
                    let t = lay.jump_f64[f64_n];
                    f64_n += 1;
                    t
                }
                _ => unreachable!(),
            };
            c.local_get(lay.loc(a));
            c.local_set(tmp);
            temps.push((lay.loc(p), tmp));
        }
        for (dst, tmp) in temps {
            c.local_get(tmp);
            c.local_set(dst);
        }
    }
    c.i32_const(target.block.0 as i32);
    c.local_set(lay.pc);
    c.br(loop_depth);
}

fn push_val_as_i64(c: &mut Code, f: &Func, lay: &LocalLayout, v: Val) {
    c.local_get(lay.loc(v));
    match f.kind(v) {
        Kind::Int(IntKind::I64 | IntKind::U64) => {}
        Kind::F64 => c.op(OP_I64_REINTERPRET_F64),
        Kind::Int(IntKind::I32) => c.op(OP_I64_EXTEND_I32_S),
        Kind::Int(IntKind::U32 | IntKind::U8) | Kind::Bool | Kind::Unit | Kind::Value => {
            c.op(OP_I64_EXTEND_I32_U);
        }
    }
}

fn pop_i64_as_kind(c: &mut Code, k: Kind) {
    match k {
        Kind::Int(IntKind::I64 | IntKind::U64) => {}
        Kind::F64 => c.op(OP_F64_REINTERPRET_I64),
        Kind::Int(IntKind::I32 | IntKind::U32 | IntKind::U8)
        | Kind::Bool
        | Kind::Unit
        | Kind::Value => c.op(OP_I32_WRAP_I64),
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_func(
    ws: &Workspace,
    owner: SymbolId,
    f: &Func,
    fn_indices: &BTreeMap<SymbolId, u32>,
    lam_indices: &BTreeMap<(SymbolId, u32), u32>,
    helpers: &Helpers,
    data: &mut DataPool,
) -> Result<Vec<u8>, String> {
    let lay = LocalLayout::build(f);
    let mut c = Code::new();
    let n = f.blocks.len();

    if n == 1 {
        for inst in &f.blocks[0].insts {
            emit_inst(
                &mut c,
                ws,
                owner,
                f,
                &lay,
                inst,
                fn_indices,
                lam_indices,
                helpers,
                data,
            )?;
        }
        match &f.blocks[0].end {
            End::Return(v) => {
                c.local_get(lay.loc(*v));
                c.op(OP_RETURN);
            }
            End::Stop { .. } => c.op(OP_UNREACHABLE),
            _ => unreachable!("single-block function cannot jump"),
        }
        return Ok(c.finish_body(&lay.extra_locals));
    }

    // General CFG dispatcher: loop { block_{n-1} { ... block_0 { br_table pc } bb_0 } ... bb_{n-1} }
    c.loop_(TY_VOID);
    for _ in 0..n {
        c.block(TY_VOID);
    }
    c.local_get(lay.pc);
    c.op(OP_BR_TABLE);
    push_uleb(&mut c.buf, n as u32);
    for i in 0..n {
        push_uleb(&mut c.buf, i as u32);
    }
    push_uleb(&mut c.buf, 0); // default

    for (bi, blk) in f.blocks.iter().enumerate() {
        c.op(OP_END); // close block `bi`
        // Remaining outer blocks around us = (n - 1 - bi); loop is at depth (n - 1 - bi).
        let loop_depth = (n - 1 - bi) as u32;
        for inst in &blk.insts {
            emit_inst(
                &mut c,
                ws,
                owner,
                f,
                &lay,
                inst,
                fn_indices,
                lam_indices,
                helpers,
                data,
            )?;
        }
        match &blk.end {
            End::Entry { checked, proved } => {
                c.local_get(0); // _proved
                c.if_(TY_VOID);
                emit_jump(&mut c, f, &lay, proved, loop_depth + 1);
                c.op(OP_ELSE);
                emit_jump(&mut c, f, &lay, checked, loop_depth + 1);
                c.op(OP_END);
            }
            End::Jump(t) => emit_jump(&mut c, f, &lay, t, loop_depth),
            End::Branch { cond, then, els } => {
                c.local_get(lay.loc(*cond));
                c.if_(TY_VOID);
                emit_jump(&mut c, f, &lay, then, loop_depth + 1);
                c.op(OP_ELSE);
                emit_jump(&mut c, f, &lay, els, loop_depth + 1);
                c.op(OP_END);
            }
            End::Return(v) => {
                c.local_get(lay.loc(*v));
                c.op(OP_RETURN);
            }
            End::Stop { .. } => c.op(OP_UNREACHABLE),
        }
    }
    c.op(OP_END); // close loop
    c.op(OP_UNREACHABLE);
    Ok(c.finish_body(&lay.extra_locals))
}

#[allow(clippy::too_many_arguments)]
fn emit_inst(
    c: &mut Code,
    ws: &Workspace,
    owner: SymbolId,
    f: &Func,
    lay: &LocalLayout,
    inst: &tir::Inst,
    fn_indices: &BTreeMap<SymbolId, u32>,
    lam_indices: &BTreeMap<(SymbolId, u32), u32>,
    helpers: &Helpers,
    data: &mut DataPool,
) -> Result<(), String> {
    let dst = inst.dst;
    match &inst.op {
        Op::Step | Op::Enter | Op::Leave | Op::ErrMade { .. } | Op::ErrPassed { .. } => {}
        Op::Const(cv) => {
            let d = dst.unwrap();
            match *cv {
                Const::Int(n) => match f.kind(d) {
                    Kind::Int(IntKind::I64 | IntKind::U64) => c.i64_const(n),
                    Kind::Int(IntKind::U8) => c.i32_const((n as u8) as i32),
                    _ => c.i32_const(n as i32),
                },
                Const::F64(x) => c.f64_const(x),
                Const::Bool(b) => c.i32_const(i32::from(b)),
                Const::Unit => c.i32_const(0),
            }
            c.local_set(lay.loc(d));
        }
        Op::ConstValue(idx) => {
            let d = dst.unwrap();
            match &f.values[*idx as usize] {
                Value::Text(t) => {
                    let addr = data.intern_text(t.as_str());
                    c.i32_const(addr);
                    c.local_set(lay.loc(d));
                }
                Value::Unit => {
                    c.i32_const(0);
                    c.local_set(lay.loc(d));
                }
                other => {
                    return Err(format!(
                        "`--wasm` does not yet support constant `{other:?}` in `{}`",
                        f.name
                    ));
                }
            }
        }
        Op::IntArith {
            kind,
            op,
            a,
            b,
            proved,
        } => {
            emit_int_arith(c, lay, dst.unwrap(), *kind, *op, *a, *b, *proved);
        }
        Op::IntBit {
            kind,
            op,
            a,
            b,
            proved,
        } => {
            let d = lay.loc(dst.unwrap());
            let la = lay.loc(*a);
            let lb = lay.loc(*b);
            let is64 = matches!(kind, IntKind::I64 | IntKind::U64);
            let bits = match kind {
                IntKind::U8 => 8,
                IntKind::I32 | IntKind::U32 => 32,
                IntKind::I64 | IntKind::U64 => 64,
            };
            match op {
                BitOp::And => {
                    c.local_get(la);
                    c.local_get(lb);
                    c.op(if is64 { OP_I64_AND } else { OP_I32_AND });
                }
                BitOp::Or => {
                    c.local_get(la);
                    c.local_get(lb);
                    c.op(if is64 { OP_I64_OR } else { OP_I32_OR });
                }
                BitOp::Xor => {
                    c.local_get(la);
                    c.local_get(lb);
                    c.op(if is64 { OP_I64_XOR } else { OP_I32_XOR });
                }
                BitOp::Shl | BitOp::Shr => {
                    // `b` is always `I64` shift count in TIR!
                    if !*proved {
                        c.local_get(lb);
                        c.i64_const(bits);
                        c.op(OP_I64_GE_U);
                        c.if_(TY_VOID);
                        c.op(OP_UNREACHABLE);
                        c.op(OP_END);
                    }
                    c.local_get(la);
                    c.local_get(lb);
                    if !is64 {
                        c.op(OP_I32_WRAP_I64);
                    }
                    match (op, is64, kind.signed()) {
                        (BitOp::Shl, true, _) => c.op(OP_I64_SHL),
                        (BitOp::Shl, false, _) => {
                            c.op(OP_I32_SHL);
                            if *kind == IntKind::U8 {
                                c.i32_const(0xff);
                                c.op(OP_I32_AND);
                            }
                        }
                        (BitOp::Shr, true, true) => c.op(OP_I64_SHR_S),
                        (BitOp::Shr, true, false) => c.op(OP_I64_SHR_U),
                        (BitOp::Shr, false, true) => c.op(OP_I32_SHR_S),
                        (BitOp::Shr, false, false) => c.op(OP_I32_SHR_U),
                        _ => unreachable!(),
                    }
                }
            }
            c.local_set(d);
        }
        Op::IntNot { kind, a } => {
            c.local_get(lay.loc(*a));
            match kind {
                IntKind::I64 | IntKind::U64 => {
                    c.i64_const(-1);
                    c.op(OP_I64_XOR);
                }
                IntKind::U8 => {
                    c.i32_const(0xff);
                    c.op(OP_I32_XOR);
                }
                IntKind::I32 | IntKind::U32 => {
                    c.i32_const(-1);
                    c.op(OP_I32_XOR);
                }
            }
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::IntNeg { kind, a, proved } => {
            let la = lay.loc(*a);
            if *kind == IntKind::I64 {
                if !*proved {
                    c.local_get(la);
                    c.i64_const(i64::MIN);
                    c.op(OP_I64_EQ);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                }
                c.i64_const(0);
                c.local_get(la);
                c.op(OP_I64_SUB);
            } else {
                if !*proved {
                    c.local_get(la);
                    c.i32_const(i32::MIN);
                    c.op(OP_I32_EQ);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                }
                c.i32_const(0);
                c.local_get(la);
                c.op(OP_I32_SUB);
            }
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::F64Arith { op, a, b } => {
            c.local_get(lay.loc(*a));
            c.local_get(lay.loc(*b));
            match op {
                Arith::Add => c.op(OP_F64_ADD),
                Arith::Sub => c.op(OP_F64_SUB),
                Arith::Mul => c.op(OP_F64_MUL),
                Arith::Div => c.op(OP_F64_DIV),
                Arith::Rem => {
                    return Err(format!(
                        "`--wasm` does not yet support F64 `%` in `{}`",
                        f.name
                    ));
                }
            }
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::F64Neg { a } => {
            c.local_get(lay.loc(*a));
            c.op(OP_F64_NEG);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Compare { kind, rel, a, b } => {
            c.local_get(lay.loc(*a));
            c.local_get(lay.loc(*b));
            let op = match (kind, rel) {
                (Kind::Int(IntKind::I64), Rel::Eq) | (Kind::Int(IntKind::U64), Rel::Eq) => {
                    OP_I64_EQ
                }
                (Kind::Int(IntKind::I64), Rel::Ne) | (Kind::Int(IntKind::U64), Rel::Ne) => {
                    OP_I64_NE
                }
                (Kind::Int(IntKind::I64), Rel::Lt) => OP_I64_LT_S,
                (Kind::Int(IntKind::I64), Rel::Le) => OP_I64_LE_S,
                (Kind::Int(IntKind::I64), Rel::Gt) => OP_I64_GT_S,
                (Kind::Int(IntKind::I64), Rel::Ge) => OP_I64_GE_S,
                (Kind::Int(IntKind::U64), Rel::Lt) => OP_I64_LT_U,
                (Kind::Int(IntKind::U64), Rel::Le) => OP_I64_LE_U,
                (Kind::Int(IntKind::U64), Rel::Gt) => OP_I64_GT_U,
                (Kind::Int(IntKind::U64), Rel::Ge) => OP_I64_GE_U,
                (Kind::F64, Rel::Eq) => OP_F64_EQ,
                (Kind::F64, Rel::Ne) => OP_F64_NE,
                (Kind::F64, Rel::Lt) => OP_F64_LT,
                (Kind::F64, Rel::Le) => OP_F64_LE,
                (Kind::F64, Rel::Gt) => OP_F64_GT,
                (Kind::F64, Rel::Ge) => OP_F64_GE,
                (Kind::Int(IntKind::I32), Rel::Lt) => OP_I32_LT_S,
                (Kind::Int(IntKind::I32), Rel::Le) => OP_I32_LE_S,
                (Kind::Int(IntKind::I32), Rel::Gt) => OP_I32_GT_S,
                (Kind::Int(IntKind::I32), Rel::Ge) => OP_I32_GE_S,
                (_, Rel::Eq) => OP_I32_EQ,
                (_, Rel::Ne) => OP_I32_NE,
                (_, Rel::Lt) => OP_I32_LT_U,
                (_, Rel::Le) => OP_I32_LE_U,
                (_, Rel::Gt) => OP_I32_GT_U,
                (_, Rel::Ge) => OP_I32_GE_U,
            };
            c.op(op);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Not { a } => {
            c.local_get(lay.loc(*a));
            c.op(OP_I32_EQZ);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Box { a } => {
            c.i32_const(16);
            c.call(helpers.alloc);
            c.local_tee(lay.tmp_i32_a);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(TAG_BOX);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(lay.tmp_i32_a);
            push_val_as_i64(c, f, lay, *a);
            c.store(OP_I64_STORE, 3, 8);
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Unbox { a, kind } => {
            c.local_get(lay.loc(*a));
            c.load(OP_I64_LOAD, 3, 8);
            pop_i64_as_kind(c, *kind);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Call {
            func, args, proved, ..
        } => {
            c.i32_const(i32::from(*proved));
            for &a in args {
                c.local_get(lay.loc(a));
            }
            c.call(fn_indices[func]);
            if let Some(d) = dst {
                c.local_set(lay.loc(d));
            } else {
                c.op(OP_DROP);
            }
        }
        Op::CallLambda { index, args, .. } => {
            c.i32_const(0);
            for &a in args {
                c.local_get(lay.loc(a));
            }
            c.call(lam_indices[&(owner, *index)]);
            if let Some(d) = dst {
                c.local_set(lay.loc(d));
            } else {
                c.op(OP_DROP);
            }
        }
        Op::CallBuiltin { builtin, args } => {
            let d = lay.loc(dst.unwrap());
            let a0 = lay.loc(args[0]);
            match builtin {
                Builtin::F64Round => {
                    c.local_get(a0);
                    c.op(OP_F64_NEAREST);
                }
                Builtin::F64Floor => {
                    c.local_get(a0);
                    c.op(OP_F64_FLOOR);
                }
                Builtin::F64Ceil => {
                    c.local_get(a0);
                    c.op(OP_F64_CEIL);
                }
                Builtin::F64Abs => {
                    c.local_get(a0);
                    c.op(OP_F64_ABS);
                }
                Builtin::F64Sqrt => {
                    c.local_get(a0);
                    c.op(OP_F64_SQRT);
                }
                Builtin::F64OfInt => {
                    c.local_get(a0);
                    c.op(OP_F64_CONVERT_I64_S);
                }
                Builtin::IntOfF64 => {
                    c.local_get(a0);
                    c.op(OP_I64_TRUNC_F64_S);
                }
                Builtin::Convert { from, to } => {
                    c.local_get(a0);
                    match (from, to) {
                        (IntKind::I64 | IntKind::U64, IntKind::I64 | IntKind::U64) => {}
                        (IntKind::I64 | IntKind::U64, IntKind::U8) => {
                            c.op(OP_I32_WRAP_I64);
                            c.i32_const(0xff);
                            c.op(OP_I32_AND);
                        }
                        (IntKind::I64 | IntKind::U64, IntKind::I32 | IntKind::U32) => {
                            c.op(OP_I32_WRAP_I64);
                        }
                        (IntKind::I32, IntKind::I64 | IntKind::U64) => {
                            c.op(OP_I64_EXTEND_I32_S);
                        }
                        (IntKind::U8 | IntKind::U32, IntKind::I64 | IntKind::U64) => {
                            c.op(OP_I64_EXTEND_I32_U);
                        }
                        (_, IntKind::U8) => {
                            c.i32_const(0xff);
                            c.op(OP_I32_AND);
                        }
                        _ => {}
                    }
                }
                Builtin::Wrapping { kind, op } => {
                    c.local_get(a0);
                    c.local_get(lay.loc(args[1]));
                    let is64 = matches!(kind, IntKind::I64 | IntKind::U64);
                    match (op, is64) {
                        (Arith::Add, true) => c.op(OP_I64_ADD),
                        (Arith::Sub, true) => c.op(OP_I64_SUB),
                        (Arith::Mul, true) => c.op(OP_I64_MUL),
                        (Arith::Add, false) => c.op(OP_I32_ADD),
                        (Arith::Sub, false) => c.op(OP_I32_SUB),
                        (Arith::Mul, false) => c.op(OP_I32_MUL),
                        _ => unreachable!(),
                    }
                    if *kind == IntKind::U8 {
                        c.i32_const(0xff);
                        c.op(OP_I32_AND);
                    }
                }
            }
            c.local_set(d);
        }
        Op::CallExtern { func, args, .. } => {
            let name = ws.headers[*func as usize]
                .as_ref()
                .map_or("?", |h| &*h.name);
            match name {
                "print" => {
                    c.local_get(lay.loc(args[0]));
                    c.call(helpers.print.expect("print helper emitted"));
                    if let Some(d) = dst {
                        c.i32_const(0);
                        c.local_set(lay.loc(d));
                    }
                }
                "eprint" => {
                    c.local_get(lay.loc(args[0]));
                    c.call(helpers.eprint.expect("eprint helper emitted"));
                    if let Some(d) = dst {
                        c.i32_const(0);
                        c.local_set(lay.loc(d));
                    }
                }
                "text_of_int" => {
                    c.local_get(lay.loc(args[0]));
                    c.call(helpers.text_of_int);
                    c.local_set(lay.loc(dst.unwrap()));
                }
                "text_of_f64_fixed" => {
                    c.local_get(lay.loc(args[0]));
                    c.local_get(lay.loc(args[1]));
                    c.call(helpers.text_of_f64_fixed);
                    c.local_set(lay.loc(dst.unwrap()));
                }
                "list_range" => {
                    c.local_get(lay.loc(args[0]));
                    c.local_get(lay.loc(args[1]));
                    c.call(helpers.list_range);
                    c.local_set(lay.loc(dst.unwrap()));
                }
                other => {
                    return Err(format!(
                        "`--wasm` does not yet support built-in `{other}` in `{}`",
                        f.name
                    ));
                }
            }
        }
        Op::Concat { a, b } => {
            c.local_get(lay.loc(*a));
            c.local_get(lay.loc(*b));
            c.call(helpers.concat);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::CompareText { rel, a, b } => {
            c.local_get(lay.loc(*a));
            c.local_get(lay.loc(*b));
            c.call(helpers.cmp_text);
            c.i32_const(0);
            c.op(match rel {
                Rel::Eq => OP_I32_EQ,
                Rel::Ne => OP_I32_NE,
                Rel::Lt => OP_I32_LT_S,
                Rel::Le => OP_I32_LE_S,
                Rel::Gt => OP_I32_GT_S,
                Rel::Ge => OP_I32_GE_S,
            });
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::MakeList { items } => {
            let d = lay.loc(dst.unwrap());
            let n = items.len() as i32;
            if n == 0 {
                c.i32_const(0);
                c.i32_const(0);
                c.call(helpers.list_alloc);
                c.local_set(d);
            } else {
                let k0 = f.kind(items[0]);
                let es = list_elem_size(k0);
                c.i32_const(es);
                c.i32_const(n);
                c.call(helpers.list_alloc);
                c.local_tee(lay.tmp_i32_a);
                c.i32_const(n);
                c.store(OP_I32_STORE, 2, 8); // len = n
                c.local_get(lay.tmp_i32_a);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_set(lay.tmp_i32_b); // data_ptr
                for (i, &it) in items.iter().enumerate() {
                    let off = (i as i32 * es) as u32;
                    c.local_get(lay.tmp_i32_b);
                    c.local_get(lay.loc(it));
                    match es {
                        1 => c.store(OP_I32_STORE8, 0, off),
                        4 => c.store(OP_I32_STORE, 2, off),
                        8 => match f.kind(it) {
                            Kind::F64 => c.store(OP_F64_STORE, 3, off),
                            _ => c.store(OP_I64_STORE, 3, off),
                        },
                        _ => unreachable!(),
                    }
                }
                c.local_get(lay.tmp_i32_a);
                c.local_set(d);
            }
        }
        Op::ListLen { list } => {
            c.local_get(lay.loc(*list));
            c.load(OP_I32_LOAD, 2, 8);
            c.op(OP_I64_EXTEND_I32_S);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::ListGet { list, index } | Op::Index { list, index } => {
            let d = dst.unwrap();
            let dk = f.kind(d);
            let es = list_elem_size(dk);
            emit_list_bounds_check(c, lay, *list, *index);
            // addr = data_ptr + idx * es
            c.local_get(lay.loc(*list));
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(lay.tmp_i32_a);
            if es > 1 {
                c.i32_const(es);
                c.op(OP_I32_MUL);
            }
            c.op(OP_I32_ADD);
            match es {
                1 => c.load(OP_I32_LOAD8_U, 0, 0),
                4 => {
                    c.load(OP_I32_LOAD, 2, 0);
                    if dk == Kind::Value {
                        c.call(helpers.dup);
                    }
                }
                8 => match dk {
                    Kind::F64 => c.load(OP_F64_LOAD, 3, 0),
                    _ => c.load(OP_I64_LOAD, 3, 0),
                },
                _ => unreachable!(),
            }
            c.local_set(lay.loc(d));
        }
        Op::ListSet { list, index, value } => {
            let vk = f.kind(*value);
            let es = list_elem_size(vk);
            emit_list_bounds_check(c, lay, *list, *index);
            c.local_get(lay.loc(*list));
            c.i32_const(es);
            c.call(helpers.list_unique);
            c.local_tee(lay.tmp_i32_b);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(lay.tmp_i32_a);
            if es > 1 {
                c.i32_const(es);
                c.op(OP_I32_MUL);
            }
            c.op(OP_I32_ADD);
            c.local_get(lay.loc(*value));
            match es {
                1 => c.store(OP_I32_STORE8, 0, 0),
                4 => c.store(OP_I32_STORE, 2, 0),
                8 => match vk {
                    Kind::F64 => c.store(OP_F64_STORE, 3, 0),
                    _ => c.store(OP_I64_STORE, 3, 0),
                },
                _ => unreachable!(),
            }
            c.local_get(lay.tmp_i32_b);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::ListPush { list, value } => {
            let vk = f.kind(*value);
            let es = list_elem_size(vk);
            c.local_get(lay.loc(*list));
            c.i32_const(es);
            c.call(helpers.list_unique);
            c.local_tee(lay.tmp_i32_a);
            c.call(helpers.list_grow);
            // len = load(l + 8)
            c.local_get(lay.tmp_i32_a);
            c.load(OP_I32_LOAD, 2, 8);
            c.local_set(lay.tmp_i32_b);
            // data[len] = value
            c.local_get(lay.tmp_i32_a);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(lay.tmp_i32_b);
            if es > 1 {
                c.i32_const(es);
                c.op(OP_I32_MUL);
            }
            c.op(OP_I32_ADD);
            c.local_get(lay.loc(*value));
            match es {
                1 => c.store(OP_I32_STORE8, 0, 0),
                4 => c.store(OP_I32_STORE, 2, 0),
                8 => match vk {
                    Kind::F64 => c.store(OP_F64_STORE, 3, 0),
                    _ => c.store(OP_I64_STORE, 3, 0),
                },
                _ => unreachable!(),
            }
            // len += 1
            c.local_get(lay.tmp_i32_a);
            c.local_get(lay.tmp_i32_b);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::ListTakeAt { list, index } => {
            emit_list_bounds_check(c, lay, *list, *index);
            c.local_get(lay.loc(*list));
            c.i32_const(4);
            c.call(helpers.list_unique);
            c.local_tee(lay.loc(*list));
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_tee(lay.tmp_i32_b);
            c.load(OP_I32_LOAD, 2, 0);
            c.local_set(lay.loc(dst.unwrap()));
            c.local_get(lay.tmp_i32_b);
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, 0);
        }
        Op::ListPutAt { list, index, value } => {
            c.local_get(lay.loc(*list));
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(lay.loc(*index));
            c.op(OP_I32_WRAP_I64);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_get(lay.loc(*value));
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(lay.loc(*list));
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::MakeRecord { fields } => {
            let n = fields.len() as i32;
            c.i32_const(16 + n * 4);
            c.call(helpers.alloc);
            c.local_tee(lay.tmp_i32_a);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(TAG_RECORD);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(n);
            c.store(OP_I32_STORE, 2, 8);
            for (i, &fv) in fields.iter().enumerate() {
                c.local_get(lay.tmp_i32_a);
                c.local_get(lay.loc(fv));
                c.store(OP_I32_STORE, 2, 16 + (i as u32) * 4);
            }
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Field { record, index } => {
            c.local_get(lay.loc(*record));
            c.load(OP_I32_LOAD, 2, 16 + u32::from(*index) * 4);
            c.call(helpers.dup);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::FieldNumber { record, index } => {
            let d = dst.unwrap();
            c.local_get(lay.loc(*record));
            c.load(OP_I32_LOAD, 2, 16 + u32::from(*index) * 4);
            c.load(OP_I64_LOAD, 3, 8);
            pop_i64_as_kind(c, f.kind(d));
            c.local_set(lay.loc(d));
        }
        Op::TakeField { record, index } => {
            let off = 16 + u32::from(*index) * 4;
            c.local_get(lay.loc(*record));
            c.load(OP_I32_LOAD, 2, off);
            c.local_set(lay.loc(dst.unwrap()));
            c.local_get(lay.loc(*record));
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_LE_S);
            c.if_(TY_VOID);
            c.local_get(lay.loc(*record));
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, off);
            c.op(OP_ELSE);
            c.local_get(lay.loc(dst.unwrap()));
            c.call(helpers.dup);
            c.op(OP_DROP);
            c.op(OP_END);
        }
        Op::UpdateRecord {
            base,
            values,
            positions,
        } => {
            c.local_get(lay.loc(*base));
            c.call(helpers.record_unique);
            c.local_set(lay.tmp_i32_a);
            for (&val, &pos) in values.iter().zip(positions.iter()) {
                let off = 16 + u32::from(pos) * 4;
                if f.kind(val) == Kind::Value {
                    c.local_get(lay.tmp_i32_a);
                    c.local_get(lay.loc(val));
                    c.store(OP_I32_STORE, 2, off);
                } else {
                    // Reuse existing unshared TAG_BOX in place if possible, else allocate a box.
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD, 2, off);
                    c.local_tee(lay.tmp_i32_b);
                    c.i32_const(0);
                    c.op(OP_I32_NE);
                    c.if_(TY_VOID);
                    {
                        c.local_get(lay.tmp_i32_b);
                        c.load(OP_I32_LOAD, 2, 0);
                        c.i32_const(1);
                        c.op(OP_I32_LE_S);
                        c.if_(TY_VOID);
                        {
                            c.local_get(lay.tmp_i32_b);
                            push_val_as_i64(c, f, lay, val);
                            c.store(OP_I64_STORE, 3, 8);
                        }
                        c.op(OP_ELSE);
                        {
                            c.i32_const(16);
                            c.call(helpers.alloc);
                            c.local_tee(lay.tmp_i32_b);
                            c.i32_const(1);
                            c.store(OP_I32_STORE, 2, 0);
                            c.local_get(lay.tmp_i32_b);
                            c.i32_const(TAG_BOX);
                            c.store(OP_I32_STORE, 2, 4);
                            c.local_get(lay.tmp_i32_b);
                            push_val_as_i64(c, f, lay, val);
                            c.store(OP_I64_STORE, 3, 8);
                            c.local_get(lay.tmp_i32_a);
                            c.local_get(lay.tmp_i32_b);
                            c.store(OP_I32_STORE, 2, off);
                        }
                        c.op(OP_END);
                    }
                    c.op(OP_ELSE);
                    {
                        c.i32_const(16);
                        c.call(helpers.alloc);
                        c.local_tee(lay.tmp_i32_b);
                        c.i32_const(1);
                        c.store(OP_I32_STORE, 2, 0);
                        c.local_get(lay.tmp_i32_b);
                        c.i32_const(TAG_BOX);
                        c.store(OP_I32_STORE, 2, 4);
                        c.local_get(lay.tmp_i32_b);
                        push_val_as_i64(c, f, lay, val);
                        c.store(OP_I64_STORE, 3, 8);
                        c.local_get(lay.tmp_i32_a);
                        c.local_get(lay.tmp_i32_b);
                        c.store(OP_I32_STORE, 2, off);
                    }
                    c.op(OP_END);
                }
            }
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::MakeVariant { tag, values } => {
            let n = values.len() as i32;
            c.i32_const(16 + n * 4);
            c.call(helpers.alloc);
            c.local_tee(lay.tmp_i32_a);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(TAG_VARIANT);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(i32::from(*tag));
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(n);
            c.store(OP_I32_STORE, 2, 12);
            for (i, &vv) in values.iter().enumerate() {
                c.local_get(lay.tmp_i32_a);
                c.local_get(lay.loc(vv));
                c.store(OP_I32_STORE, 2, 16 + (i as u32) * 4);
            }
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::TagIs { a, tag } => {
            c.local_get(lay.loc(*a));
            c.load(OP_I32_LOAD, 2, 8);
            c.i32_const(i32::from(*tag));
            c.op(OP_I32_EQ);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Payload { a, index } => {
            c.local_get(lay.loc(*a));
            c.load(OP_I32_LOAD, 2, 16 + u32::from(*index) * 4);
            c.call(helpers.dup);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::PayloadNumber { a, index } => {
            let d = dst.unwrap();
            c.local_get(lay.loc(*a));
            c.load(OP_I32_LOAD, 2, 16 + u32::from(*index) * 4);
            c.load(OP_I64_LOAD, 3, 8);
            pop_i64_as_kind(c, f.kind(d));
            c.local_set(lay.loc(d));
        }
        Op::Borrow { holder, part } => {
            let d = lay.loc(dst.unwrap());
            match part {
                Part::Element(idx) => {
                    emit_list_bounds_check(c, lay, *holder, *idx);
                    c.local_get(lay.loc(*holder));
                    c.load(OP_I32_LOAD, 2, 20);
                    c.local_get(lay.tmp_i32_a);
                    c.i32_const(2);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_ADD);
                    c.load(OP_I32_LOAD, 2, 0);
                    c.local_set(d);
                }
                Part::Field(index) | Part::Payload(index) => {
                    c.local_get(lay.loc(*holder));
                    c.load(OP_I32_LOAD, 2, 16 + u32::from(*index) * 4);
                    c.local_set(d);
                }
            }
        }
        Op::Dup { a } => {
            c.local_get(lay.loc(*a));
            c.call(helpers.dup);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Drop { a } => {
            c.local_get(lay.loc(*a));
            c.call(helpers.drop_);
        }
        Op::Check { cond, proved, .. } => {
            if !*proved {
                c.local_get(lay.loc(*cond));
                c.op(OP_I32_EQZ);
                c.if_(TY_VOID);
                c.op(OP_UNREACHABLE);
                c.op(OP_END);
            }
        }
        other => {
            return Err(format!(
                "`--wasm` does not yet support instruction `{other:?}` in `{}`",
                f.name
            ));
        }
    }
    Ok(())
}

/// Checks `0 <= idx < list.len` and leaves `idx as i32` in `lay.tmp_i32_a`.
fn emit_list_bounds_check(c: &mut Code, lay: &LocalLayout, list: Val, index: Val) {
    c.local_get(lay.loc(index));
    c.local_get(lay.loc(list));
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_I64_GE_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(lay.loc(index));
    c.op(OP_I32_WRAP_I64);
    c.local_set(lay.tmp_i32_a);
}

#[allow(clippy::too_many_arguments)]
fn emit_int_arith(
    c: &mut Code,
    lay: &LocalLayout,
    dst: Val,
    kind: IntKind,
    op: Arith,
    a: Val,
    b: Val,
    proved: tir::Proved,
) {
    let d = lay.loc(dst);
    let la = lay.loc(a);
    let lb = lay.loc(b);
    match kind {
        IntKind::I64 => match op {
            Arith::Add => {
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_ADD);
                if proved.overflow {
                    c.local_set(d);
                } else {
                    c.local_tee(lay.tmp_i64_a);
                    c.local_get(la);
                    c.op(OP_I64_XOR);
                    c.local_get(lay.tmp_i64_a);
                    c.local_get(lb);
                    c.op(OP_I64_XOR);
                    c.op(OP_I64_AND);
                    c.i64_const(0);
                    c.op(OP_I64_LT_S);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                    c.local_get(lay.tmp_i64_a);
                    c.local_set(d);
                }
            }
            Arith::Sub => {
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_SUB);
                if proved.overflow {
                    c.local_set(d);
                } else {
                    c.local_tee(lay.tmp_i64_a);
                    c.local_get(la);
                    c.op(OP_I64_XOR);
                    c.local_get(la);
                    c.local_get(lb);
                    c.op(OP_I64_XOR);
                    c.op(OP_I64_AND);
                    c.i64_const(0);
                    c.op(OP_I64_LT_S);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                    c.local_get(lay.tmp_i64_a);
                    c.local_set(d);
                }
            }
            Arith::Mul => {
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_MUL);
                if proved.overflow {
                    c.local_set(d);
                } else {
                    c.local_set(lay.tmp_i64_a);
                    c.local_get(la);
                    c.i64_const(0);
                    c.op(OP_I64_NE);
                    c.if_(TY_VOID);
                    {
                        c.local_get(la);
                        c.i64_const(-1);
                        c.op(OP_I64_EQ);
                        c.local_get(lb);
                        c.i64_const(i64::MIN);
                        c.op(OP_I64_EQ);
                        c.op(OP_I32_AND);
                        c.if_(TY_VOID);
                        c.op(OP_UNREACHABLE);
                        c.op(OP_END);
                        c.local_get(lay.tmp_i64_a);
                        c.local_get(la);
                        c.op(OP_I64_DIV_S);
                        c.local_get(lb);
                        c.op(OP_I64_NE);
                        c.if_(TY_VOID);
                        c.op(OP_UNREACHABLE);
                        c.op(OP_END);
                    }
                    c.op(OP_END);
                    c.local_get(lay.tmp_i64_a);
                    c.local_set(d);
                }
            }
            Arith::Div => {
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_DIV_S);
                c.local_set(d);
            }
            Arith::Rem => {
                if !proved.overflow {
                    c.local_get(la);
                    c.i64_const(i64::MIN);
                    c.op(OP_I64_EQ);
                    c.local_get(lb);
                    c.i64_const(-1);
                    c.op(OP_I64_EQ);
                    c.op(OP_I32_AND);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                }
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_REM_S);
                c.local_set(d);
            }
        },
        IntKind::U64 => match op {
            Arith::Add => {
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_ADD);
                if proved.overflow {
                    c.local_set(d);
                } else {
                    c.local_tee(lay.tmp_i64_a);
                    c.local_get(la);
                    c.op(OP_I64_LT_U);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                    c.local_get(lay.tmp_i64_a);
                    c.local_set(d);
                }
            }
            Arith::Sub => {
                if !proved.overflow {
                    c.local_get(la);
                    c.local_get(lb);
                    c.op(OP_I64_LT_U);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                }
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_SUB);
                c.local_set(d);
            }
            Arith::Mul => {
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_MUL);
                if proved.overflow {
                    c.local_set(d);
                } else {
                    c.local_set(lay.tmp_i64_a);
                    c.local_get(la);
                    c.i64_const(0);
                    c.op(OP_I64_NE);
                    c.if_(TY_VOID);
                    c.local_get(lay.tmp_i64_a);
                    c.local_get(la);
                    c.op(OP_I64_DIV_U);
                    c.local_get(lb);
                    c.op(OP_I64_NE);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                    c.op(OP_END);
                    c.local_get(lay.tmp_i64_a);
                    c.local_set(d);
                }
            }
            Arith::Div => {
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_DIV_U);
                c.local_set(d);
            }
            Arith::Rem => {
                c.local_get(la);
                c.local_get(lb);
                c.op(OP_I64_REM_U);
                c.local_set(d);
            }
        },
        IntKind::I32 | IntKind::U32 | IntKind::U8 => {
            // Do 32-bit / 8-bit arithmetic cleanly in i64 and range-check when !proved.
            let signed = kind.signed();
            let extend = if signed {
                OP_I64_EXTEND_I32_S
            } else {
                OP_I64_EXTEND_I32_U
            };
            let (min_v, max_v): (i64, i64) = match kind {
                IntKind::I32 => (i64::from(i32::MIN), i64::from(i32::MAX)),
                IntKind::U32 => (0, i64::from(u32::MAX)),
                IntKind::U8 => (0, 255),
                _ => unreachable!(),
            };
            c.local_get(la);
            c.op(extend);
            c.local_get(lb);
            c.op(extend);
            match op {
                Arith::Add => c.op(OP_I64_ADD),
                Arith::Sub => c.op(OP_I64_SUB),
                Arith::Mul => c.op(OP_I64_MUL),
                Arith::Div => c.op(if signed { OP_I64_DIV_S } else { OP_I64_DIV_U }),
                Arith::Rem => c.op(if signed { OP_I64_REM_S } else { OP_I64_REM_U }),
            }
            if !proved.overflow {
                c.local_tee(lay.tmp_i64_a);
                c.i64_const(min_v);
                c.op(OP_I64_LT_S);
                c.local_get(lay.tmp_i64_a);
                c.i64_const(max_v);
                c.op(OP_I64_GT_S);
                c.op(OP_I32_OR);
                c.if_(TY_VOID);
                c.op(OP_UNREACHABLE);
                c.op(OP_END);
                c.local_get(lay.tmp_i64_a);
            }
            c.op(OP_I32_WRAP_I64);
            c.local_set(d);
        }
    }
}
