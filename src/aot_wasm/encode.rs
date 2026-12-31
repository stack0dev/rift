//! WebAssembly 1.0 MVP binary encoding helpers, opcodes, type/data pools, and heap layout.

use std::collections::BTreeMap;

use crate::check::IntKind;
use crate::tir::Kind;

// Wasm value types.
pub const TY_I32: u8 = 0x7f;
pub const TY_I64: u8 = 0x7e;
pub const TY_F64: u8 = 0x7c;
pub const TY_VOID: u8 = 0x40;

// Wasm opcodes (MVP 1.0 only — zero proposals required).
pub const OP_UNREACHABLE: u8 = 0x00;
pub const OP_BLOCK: u8 = 0x02;
pub const OP_LOOP: u8 = 0x03;
pub const OP_IF: u8 = 0x04;
pub const OP_ELSE: u8 = 0x05;
pub const OP_END: u8 = 0x0b;
pub const OP_BR: u8 = 0x0c;
pub const OP_BR_IF: u8 = 0x0d;
pub const OP_BR_TABLE: u8 = 0x0e;
pub const OP_RETURN: u8 = 0x0f;
pub const OP_CALL: u8 = 0x10;
pub const OP_CALL_INDIRECT: u8 = 0x11;
/// Leaves the first of two values when the number on top is not zero, else the second.
pub const OP_SELECT: u8 = 0x1b;
pub const OP_DROP: u8 = 0x1a;

pub const OP_LOCAL_GET: u8 = 0x20;
pub const OP_LOCAL_SET: u8 = 0x21;
pub const OP_LOCAL_TEE: u8 = 0x22;
pub const OP_GLOBAL_GET: u8 = 0x23;
pub const OP_GLOBAL_SET: u8 = 0x24;

pub const OP_I32_LOAD: u8 = 0x28;
pub const OP_I64_LOAD: u8 = 0x29;
pub const OP_F32_LOAD: u8 = 0x2a;
pub const OP_F64_LOAD: u8 = 0x2b;
pub const OP_I32_LOAD8_U: u8 = 0x2d;
pub const OP_I32_STORE: u8 = 0x36;
pub const OP_I64_STORE: u8 = 0x37;
pub const OP_F64_STORE: u8 = 0x39;
pub const OP_I32_STORE8: u8 = 0x3a;
pub const OP_MEMORY_SIZE: u8 = 0x3f;
pub const OP_MEMORY_GROW: u8 = 0x40;

pub const OP_I32_CONST: u8 = 0x41;
pub const OP_I64_CONST: u8 = 0x42;
pub const OP_F64_CONST: u8 = 0x44;

pub const OP_I32_EQZ: u8 = 0x45;
pub const OP_I32_EQ: u8 = 0x46;
pub const OP_I32_NE: u8 = 0x47;
pub const OP_I32_LT_S: u8 = 0x48;
pub const OP_I32_LT_U: u8 = 0x49;
pub const OP_I32_GT_S: u8 = 0x4a;
pub const OP_I32_GT_U: u8 = 0x4b;
pub const OP_I32_LE_S: u8 = 0x4c;
pub const OP_I32_LE_U: u8 = 0x4d;
pub const OP_I32_GE_S: u8 = 0x4e;
pub const OP_I32_GE_U: u8 = 0x4f;

pub const OP_I64_EQ: u8 = 0x51;
pub const OP_I64_NE: u8 = 0x52;
pub const OP_I64_LT_S: u8 = 0x53;
pub const OP_I64_LT_U: u8 = 0x54;
pub const OP_I64_GT_S: u8 = 0x55;
pub const OP_I64_GT_U: u8 = 0x56;
pub const OP_I64_LE_S: u8 = 0x57;
pub const OP_I64_LE_U: u8 = 0x58;
pub const OP_I64_GE_S: u8 = 0x59;
pub const OP_I64_GE_U: u8 = 0x5a;

pub const OP_F64_EQ: u8 = 0x61;
pub const OP_F64_NE: u8 = 0x62;
pub const OP_F64_LT: u8 = 0x63;
pub const OP_F64_GT: u8 = 0x64;
pub const OP_F64_LE: u8 = 0x65;
pub const OP_F64_GE: u8 = 0x66;

pub const OP_I32_CLZ: u8 = 0x67;
pub const OP_I32_ADD: u8 = 0x6a;
pub const OP_I32_SUB: u8 = 0x6b;
pub const OP_I32_MUL: u8 = 0x6c;
pub const OP_I32_DIV_U: u8 = 0x6e;
pub const OP_I32_REM_U: u8 = 0x70;
pub const OP_I32_AND: u8 = 0x71;
pub const OP_I32_OR: u8 = 0x72;
pub const OP_I32_XOR: u8 = 0x73;
pub const OP_I32_SHL: u8 = 0x74;
pub const OP_I32_SHR_S: u8 = 0x75;
pub const OP_I32_SHR_U: u8 = 0x76;
pub const OP_I32_ROTR: u8 = 0x78;

pub const OP_I64_POPCNT: u8 = 0x7b;
pub const OP_I64_ADD: u8 = 0x7c;
pub const OP_I64_SUB: u8 = 0x7d;
pub const OP_I64_MUL: u8 = 0x7e;
pub const OP_I64_DIV_S: u8 = 0x7f;
pub const OP_I64_DIV_U: u8 = 0x80;
pub const OP_I64_REM_S: u8 = 0x81;
pub const OP_I64_REM_U: u8 = 0x82;
pub const OP_I64_AND: u8 = 0x83;
pub const OP_I64_OR: u8 = 0x84;
pub const OP_I64_XOR: u8 = 0x85;
pub const OP_I64_SHL: u8 = 0x86;
pub const OP_I64_SHR_S: u8 = 0x87;
pub const OP_I64_SHR_U: u8 = 0x88;
pub const OP_I64_ROTL: u8 = 0x89;

pub const OP_F64_ABS: u8 = 0x99;
pub const OP_F64_NEG: u8 = 0x9a;
pub const OP_F64_CEIL: u8 = 0x9b;
pub const OP_F64_FLOOR: u8 = 0x9c;
pub const OP_F64_TRUNC: u8 = 0x9d;
pub const OP_F64_SQRT: u8 = 0x9f;
pub const OP_F64_ADD: u8 = 0xa0;
pub const OP_F64_SUB: u8 = 0xa1;
pub const OP_F64_MUL: u8 = 0xa2;
pub const OP_F64_DIV: u8 = 0xa3;
pub const OP_F64_MIN: u8 = 0xa4;
pub const OP_F64_MAX: u8 = 0xa5;
pub const OP_F64_COPYSIGN: u8 = 0xa6;

pub const OP_I32_WRAP_I64: u8 = 0xa7;
pub const OP_I64_EXTEND_I32_S: u8 = 0xac;
pub const OP_I64_EXTEND_I32_U: u8 = 0xad;
pub const OP_I64_TRUNC_F64_S: u8 = 0xb0;
pub const OP_F32_DEMOTE_F64: u8 = 0xb6;
pub const OP_F64_CONVERT_I64_S: u8 = 0xb9;
pub const OP_F64_CONVERT_I64_U: u8 = 0xba;
pub const OP_F64_PROMOTE_F32: u8 = 0xbb;
pub const OP_I32_REINTERPRET_F32: u8 = 0xbc;
pub const OP_I64_REINTERPRET_F64: u8 = 0xbd;
pub const OP_F64_REINTERPRET_I64: u8 = 0xbf;

// Linear memory layout constants.
pub const SCRATCH_IOV: i32 = 0; // 16 bytes (2 iovecs)
pub const SCRATCH_NL: i32 = 16; // '\n' byte
pub const SCRATCH_NWRITTEN: i32 = 24;
pub const SCRATCH_BUF: i32 = 32; // 224 bytes scratch for formatting
pub const SCRATCH_BMH: i32 = 256; // 256 bytes Boyer-Moore-Horspool skip table
pub const SCRATCH_JSON_POS: i32 = 512; // 4-byte cursor for recursive JSON parser
pub const SCRATCH_EXIT_STATUS: i32 = 520; // 4-byte exit status set by `set_exit_status`
pub const SCRATCH_WASI: i32 = 528; // 16-byte scratch for WASI clock/random/args
pub const SCRATCH_TASK_HEAD: i32 = 544; // 4-byte head of pending FIFO task queue
pub const SCRATCH_TASK_TAIL: i32 = 548; // 4-byte tail of pending FIFO task queue
pub const SCRATCH_HASH_KEY: i32 = 552; // 16-byte key of the hash of map keys
pub const SCRATCH_HASH_KEY_SET: i32 = 568; // 4 bytes, 1 once the key is read
pub const SCRATCH_FREELIST: i32 = 576; // 22 power-of-2 size-class free-list heads (88 bytes: 576..664)
pub const FREELIST_CLASSES: i32 = 22; // 16 B .. 32 MiB (`16 << cls`)
pub const SCRATCH_JSON_ERR: i32 = 516; // 4 bytes, the message of the error of `json_parse`
pub const SCRATCH_DROP_LIST: i32 = 664; // 4-byte head of the containers still to free
pub const SCRATCH_EQ_LIST: i32 = 668; // 4-byte head of the pairs still to compare
pub const SCRATCH_SHA256: i32 = 672; // 224 bytes: a state, two blocks, and a key (672..896)
pub const CALL_STACK_BASE: i32 = 1024; // 7 KiB call-value argument stack (1024..8192)
pub const DATA_START: u32 = 8192;

// Heap object tags (offset +4; offset +0 is `rc: i32`, 0 for static/immortal).
pub const TAG_TEXT: i32 = 1; // the byte at `TEXT_STATE` is what is known of its bytes
pub const TAG_LIST: i32 = 2;
pub const TAG_RECORD: i32 = 3;
pub const TAG_VARIANT: i32 = 4;
pub const TAG_BOX: i32 = 5;
pub const TAG_BYTES: i32 = 6;
pub const TAG_CLOSURE: i32 = 7;
pub const TAG_MAP: i32 = 8;
pub const TAG_TASK: i32 = 9;
pub const TAG_F64: i32 = 10; // a boxed `F64`; `TAG_BOX` is any other number, `Bool`, or `Unit`

/// Where a text keeps whether it is ASCII: the second byte of its tag. Everything that makes
/// a text writes the whole tag, so a new text starts at `TEXT_NEW`, and a tag is read with
/// `Code::load_tag`, which leaves this byte out.
pub const TEXT_STATE: u32 = 5;
pub const TEXT_NEW: i32 = 0;
pub const TEXT_ASCII: i32 = 1;
pub const TEXT_WIDE: i32 = 2;

// List element kinds (stored at offset +16 of TAG_LIST header).
pub const LK_EMPTY: i32 = 0;
pub const LK_I64: i32 = 1; // 8 bytes (I64, U64)
pub const LK_F64: i32 = 2; // 8 bytes (F64)
pub const LK_I32: i32 = 3; // 4 bytes (I32, U32, Unit)
pub const LK_BOOL: i32 = 4; // 1 byte (Bool)
pub const LK_U8: i32 = 5; // 1 byte (U8)
pub const LK_VAL: i32 = 6; // 4 bytes (heap Value ptr)

pub fn push_uleb(buf: &mut Vec<u8>, mut v: u32) {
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

pub fn push_sleb32(buf: &mut Vec<u8>, mut v: i32) {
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

pub fn push_sleb64(buf: &mut Vec<u8>, mut v: i64) {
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

pub fn push_str(buf: &mut Vec<u8>, s: &str) {
    push_uleb(buf, s.len() as u32);
    buf.extend_from_slice(s.as_bytes());
}

pub fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    push_uleb(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

pub fn wasm_ty(k: Kind) -> u8 {
    match k {
        Kind::Int(IntKind::I64 | IntKind::U64) => TY_I64,
        Kind::F64 => TY_F64,
        Kind::Int(IntKind::I32 | IntKind::U32 | IntKind::U8)
        | Kind::Bool
        | Kind::Unit
        | Kind::Value => TY_I32,
    }
}

pub fn list_kind_of(k: Kind) -> i32 {
    match k {
        Kind::Int(IntKind::I64 | IntKind::U64) => LK_I64,
        Kind::F64 => LK_F64,
        Kind::Int(IntKind::I32 | IntKind::U32) | Kind::Unit => LK_I32,
        Kind::Bool => LK_BOOL,
        Kind::Int(IntKind::U8) => LK_U8,
        Kind::Value => LK_VAL,
    }
}

pub fn list_elem_size(k: Kind) -> i32 {
    match k {
        Kind::Bool | Kind::Int(IntKind::U8) => 1,
        Kind::Int(IntKind::I32 | IntKind::U32) | Kind::Unit | Kind::Value => 4,
        Kind::Int(IntKind::I64 | IntKind::U64) | Kind::F64 => 8,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FuncSig {
    pub params: Vec<u8>,
    pub results: Vec<u8>,
}

pub struct TypePool {
    pub sigs: Vec<FuncSig>,
    map: BTreeMap<FuncSig, u32>,
}

impl TypePool {
    pub fn new() -> Self {
        Self {
            sigs: Vec::new(),
            map: BTreeMap::new(),
        }
    }

    pub fn intern(&mut self, params: Vec<u8>, results: Vec<u8>) -> u32 {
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

pub struct DataPool {
    pub bytes: Vec<u8>,
    texts: BTreeMap<String, i32>,
    byte_strings: BTreeMap<Vec<u8>, i32>,
}

impl DataPool {
    pub fn new() -> Self {
        Self {
            bytes: Vec::new(),
            texts: BTreeMap::new(),
            byte_strings: BTreeMap::new(),
        }
    }

    pub fn intern_text(&mut self, s: &str) -> i32 {
        if let Some(&addr) = self.texts.get(s) {
            return addr;
        }
        let addr = self.align();
        // Header: [0: rc=0 (immortal)][4: tag=TAG_TEXT][8: len][12..: utf-8 bytes]
        self.bytes.extend_from_slice(&0i32.to_le_bytes());
        let state = if s.is_ascii() { TEXT_ASCII } else { TEXT_WIDE };
        (self.bytes).extend_from_slice(&(TAG_TEXT | state << 8).to_le_bytes());
        self.bytes
            .extend_from_slice(&(s.len() as i32).to_le_bytes());
        self.bytes.extend_from_slice(s.as_bytes());
        self.texts.insert(s.to_string(), addr);
        addr
    }

    /// The address of a `Bytes` that is never freed or changed: its count is 0,
    /// and its capacity is 0, so a push or a set copies it first.
    pub fn intern_bytes(&mut self, b: &[u8]) -> i32 {
        if let Some(&addr) = self.byte_strings.get(b) {
            return addr;
        }
        let addr = self.align();
        // Header: [0: rc=0][4: TAG_BYTES][8: len][12: cap][16: 0][20: data_ptr]
        for word in [0, TAG_BYTES, b.len() as i32, 0, 0, addr + 24] {
            self.bytes.extend_from_slice(&word.to_le_bytes());
        }
        self.bytes.extend_from_slice(b);
        self.byte_strings.insert(b.to_vec(), addr);
        addr
    }

    /// The address of the words, which a program only reads.
    pub fn add_words(&mut self, words: impl IntoIterator<Item = u32>) -> i32 {
        let addr = self.align();
        self.bytes
            .extend(words.into_iter().flat_map(u32::to_le_bytes));
        addr
    }

    /// Pads the data to 8 bytes and returns the address of what is added next.
    fn align(&mut self) -> i32 {
        while !self.bytes.len().is_multiple_of(8) {
            self.bytes.push(0);
        }
        (DATA_START as usize + self.bytes.len()) as i32
    }

    pub fn heap_start(&self) -> i32 {
        let end = DATA_START as usize + self.bytes.len();
        ((end + 7) & !7) as i32
    }
}

/// Tiny instruction emitter helper.
pub struct Code {
    pub buf: Vec<u8>,
}

impl Code {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(256),
        }
    }

    pub fn op(&mut self, b: u8) {
        self.buf.push(b);
    }

    pub fn i32_const(&mut self, v: i32) {
        self.buf.push(OP_I32_CONST);
        push_sleb32(&mut self.buf, v);
    }

    pub fn i64_const(&mut self, v: i64) {
        self.buf.push(OP_I64_CONST);
        push_sleb64(&mut self.buf, v);
    }

    pub fn f64_const(&mut self, v: f64) {
        self.buf.push(OP_F64_CONST);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn local_get(&mut self, idx: u32) {
        self.buf.push(OP_LOCAL_GET);
        push_uleb(&mut self.buf, idx);
    }

    pub fn local_set(&mut self, idx: u32) {
        self.buf.push(OP_LOCAL_SET);
        push_uleb(&mut self.buf, idx);
    }

    pub fn local_tee(&mut self, idx: u32) {
        self.buf.push(OP_LOCAL_TEE);
        push_uleb(&mut self.buf, idx);
    }

    pub fn global_get(&mut self, idx: u32) {
        self.buf.push(OP_GLOBAL_GET);
        push_uleb(&mut self.buf, idx);
    }

    pub fn global_set(&mut self, idx: u32) {
        self.buf.push(OP_GLOBAL_SET);
        push_uleb(&mut self.buf, idx);
    }

    pub fn call(&mut self, idx: u32) {
        self.buf.push(OP_CALL);
        push_uleb(&mut self.buf, idx);
    }

    pub fn call_indirect(&mut self, type_idx: u32) {
        self.buf.push(OP_CALL_INDIRECT);
        push_uleb(&mut self.buf, type_idx);
        self.buf.push(0x00); // table 0
    }

    pub fn load(&mut self, opcode: u8, align: u32, offset: u32) {
        self.buf.push(opcode);
        push_uleb(&mut self.buf, align);
        push_uleb(&mut self.buf, offset);
    }

    pub fn store(&mut self, opcode: u8, align: u32, offset: u32) {
        self.buf.push(opcode);
        push_uleb(&mut self.buf, align);
        push_uleb(&mut self.buf, offset);
    }

    /// Replaces the address of a value with its `TAG_*`.
    pub fn load_tag(&mut self) {
        self.load(OP_I32_LOAD8_U, 0, 4);
    }

    pub fn block(&mut self, ty: u8) {
        self.buf.push(OP_BLOCK);
        self.buf.push(ty);
    }

    pub fn loop_(&mut self, ty: u8) {
        self.buf.push(OP_LOOP);
        self.buf.push(ty);
    }

    pub fn if_(&mut self, ty: u8) {
        self.buf.push(OP_IF);
        self.buf.push(ty);
    }

    pub fn br(&mut self, depth: u32) {
        self.buf.push(OP_BR);
        push_uleb(&mut self.buf, depth);
    }

    pub fn br_if(&mut self, depth: u32) {
        self.buf.push(OP_BR_IF);
        push_uleb(&mut self.buf, depth);
    }

    pub fn finish_body(self, extra_locals: &[(u32, u8)]) -> Vec<u8> {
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
