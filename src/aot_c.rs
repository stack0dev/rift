//! Ahead-of-time C99 backend (`rift build --aot-c` / `--emit-c`).
//!
//! Lowers the reachable typed-IR (`crate::tir`) call graph from `entry` directly into
//! portable, zero-dependency C99 compiled with `cc -O3`:
//! - Proved overflow/divide-by-zero checks from `src/stops/` emit raw unchecked C ops.
//! - Unproved checks emit `__builtin_{add,sub,mul}_overflow` and divide-by-zero traps.
//! - Supports integers (`I64`, `I32`, `U8`, `U32`, `U64`), `F64`, `Bool`, `Unit`,
//!   refcounted `Text` (with `text_length`, `text_contains`, `text_starts_with`,
//!   `text_ends_with`, `text_split`, `text_join`), `Bytes` (`BytesGet`, `BytesRead`,
//!   `BytesPush`, and C FFI marshaling), flat typed `List<T>` (`LK_INT`, `LK_F64`,
//!   `LK_BOOL`, `LK_U8`, `LK_VAL` with transparent boxing/unboxing for generic prelude
//!   functions like `list_map`/`list_fold`/`list_sort_by`, in-place `ListTakeAt`/
//!   `ListPutAt`, and LSD radix `list_sort`), insertion-ordered COW `Map<K, V>`
//!   (`map_empty`, `map_size`, `map_get`, `map_get_or`, `map_has`, `map_set`,
//!   `map_remove`, `map_keys`, `map_values`, `MapTakeAt`, `MapPutAt`), records,
//!   tagged unions / `Option` / `Result`, closures & first-class functions
//!   (`MakeClosure`, `FuncRef`, `CallValue`, `CallLambda`), borrowed reads (`Borrow`),
//!   structural equality (`CompareValue`), inlined `list_update`/`map_update` blocks
//!   (`Enter`/`Leave`), and direct `extern "C"` calls.
//! - On POSIX, tasks use pthreads. TCP, UDP, TLS, and Unix sockets use nonblocking descriptors.
//!   TLS loads OpenSSL on the first handshake.

mod case;
mod opt;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::check::{Iface, IntKind, SymbolId, Ty};
use crate::compile::{Arith, BitOp, Rel};
use crate::ffi::{CRet, CType, c_param_type, c_ret_type};
use crate::store::Workspace;
use crate::tir::{self, Builtin, Const, End, Func, Kind, Op, Part, Target, Val};
use crate::value::Value;
use crate::vm;

#[derive(Clone, Debug)]
pub struct EmitResult {
    pub c_source: String,
    /// Non-default C libraries referenced by `extern "C"` declarations.
    pub libs: Vec<String>,
    /// Whether a list of records is kept as rows of a fixed count. Its loops have few
    /// passes, and written out in full the numbers of the rows stay in registers.
    pub fixed_rows: bool,
}

fn c_type_of_kind(k: Kind) -> &'static str {
    match k {
        Kind::Int(IntKind::I64) => "int64_t",
        Kind::Int(IntKind::I32) => "int32_t",
        Kind::Int(IntKind::U8) => "uint8_t",
        Kind::Int(IntKind::U32) => "uint32_t",
        Kind::Int(IntKind::U64) => "uint64_t",
        Kind::F64 => "double",
        Kind::Bool => "bool",
        Kind::Unit => "uint8_t",
        Kind::Value => "RiftVal",
    }
}

fn c_param_decl(ty: CType) -> &'static str {
    match ty {
        CType::I64 => "int64_t",
        CType::I32 => "int32_t",
        CType::U8 => "uint8_t",
        CType::U32 => "uint32_t",
        CType::U64 => "uint64_t",
        CType::F64 => "double",
        CType::Bool => "bool",
        CType::Text => "const char*",
        CType::Bytes => "const uint8_t*",
    }
}

fn c_ret_decl(ret: CRet) -> &'static str {
    match ret {
        CRet::Unit => "void",
        CRet::I64 => "int64_t",
        CRet::I32 => "int32_t",
        CRet::U8 => "uint8_t",
        CRet::U32 => "uint32_t",
        CRet::U64 => "uint64_t",
        CRet::F64 => "double",
        CRet::Bool => "bool",
        CRet::Text | CRet::OptionText => "const char*",
    }
}

fn c_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for b in s.bytes() {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            // Preserve the byte count even before a hex digit or in a C trigraph.
            b'?' => out.push_str("\\?"),
            0x20..=0x7e => out.push(b as char),
            other => {
                let _ = write!(out, "\\{other:03o}");
            }
        }
    }
    out.push('"');
    out
}

fn vname(v: Val) -> String {
    format!("v{}", v.0)
}

fn fn_cname(id: SymbolId) -> String {
    format!("rift_fn_{id}")
}

fn lam_cname(owner: SymbolId, idx: u32) -> String {
    format!("rift_lam_{owner}_{idx}")
}

fn box_fn_cname(id: SymbolId) -> String {
    format!("rift_box_fn_{id}")
}

fn box_lam_cname(owner: SymbolId, idx: u32) -> String {
    format!("rift_box_lam_{owner}_{idx}")
}

fn funcref_gname(id: SymbolId) -> String {
    format!("rift_funcref_{id}")
}

fn list_kind_of(k: Kind) -> &'static str {
    match k {
        Kind::Int(IntKind::U8) => "LK_U8",
        Kind::Bool => "LK_BOOL",
        Kind::F64 => "LK_F64",
        Kind::Int(_) | Kind::Unit => "LK_INT",
        Kind::Value => "LK_VAL",
    }
}

fn is_unsigned_sort_ty(ws: &Workspace, ty: &Ty) -> bool {
    let mut cur = ty;
    for _ in 0..8 {
        match cur {
            Ty::Int(IntKind::U8 | IntKind::U32 | IntKind::U64) => return true,
            Ty::Int(_) => return false,
            Ty::Named(id, _) => {
                if let Some(Iface::Nominal { inner, .. }) = &ws.ifaces[*id as usize] {
                    cur = inner;
                } else {
                    return false;
                }
            }
            _ => return false,
        }
    }
    false
}

const RUNTIME_HEADER: &str = r#"/* Generated by Stack0 Rift (`rift build --aot-c`). */
#if defined(__linux__) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#if defined(__linux__) && !defined(_DEFAULT_SOURCE)
#define _DEFAULT_SOURCE /* The flags of mmap. */
#endif
#include <stdint.h>
#include <stdbool.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <errno.h>
#ifdef _WIN32
#include <windows.h>
#include <direct.h>
#include <sys/stat.h>
#else
#include <unistd.h>
#include <pthread.h>
#include <poll.h>
#include <arpa/inet.h>
#include <dlfcn.h>
#include <signal.h>
#include <fcntl.h>
#include <limits.h>
#include <stddef.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <netdb.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/ioctl.h>
#include <sys/resource.h>
#include <sys/mman.h>
#include <setjmp.h>
#include <termios.h>
#include <dirent.h>
#include <time.h>
#ifdef __linux__
#include <sys/random.h>
#include <sys/epoll.h>
#include <sys/syscall.h>
#else
#include <sys/event.h>
#endif
#ifdef __APPLE__
#include <mach/thread_act.h>
#endif
#endif
#ifdef __aarch64__
#include <arm_neon.h>
#elif defined(__SSE2__) || defined(_M_X64) || (defined(_M_IX86_FP) && _M_IX86_FP >= 2)
#include <emmintrin.h>
#if defined(_MSC_VER) && !defined(__clang__)
#include <intrin.h>
#endif
#define RIFT_HAS_SSE2 1
#endif
"#;

const BLOCK_RUNTIME: &str = include_str!("aot_c/blocks.c");

/// The text of an `F64`, before `CORE_RUNTIME`.
const DECIMAL_RUNTIME: &str = include_str!("aot_c/decimal.c");

const CORE_RUNTIME: &str = r#"static int rift_argc = 0;
static char **rift_argv = NULL;
static int64_t rift_exit_status = 0;

/* The runtime of tasks sets this. It does not return when the error ends only
   a task. */
static void (*rift_on_trap)(const char *msg) = NULL;

static __attribute__((noreturn, noinline)) void rift_trap(const char *msg) {
  if (rift_on_trap) rift_on_trap(msg);
  fflush(stdout);
  fprintf(stderr, "run-time error: %s\n", msg);
  exit(1);
}

enum {
  RK_UNIT = 0,
  RK_BOOL = 1,
  RK_INT = 2,
  RK_F64 = 3,
  RK_TEXT = 4,
  RK_RECORD = 5,
  RK_VARIANT = 6,
  RK_LIST = 7,
  RK_BYTES = 8,
  RK_MAP = 9,
  RK_FUNC = 10,
  RK_HANDLE = 11
};

enum {
  LK_EMPTY = 0,
  LK_INT = 1,
  LK_F64 = 2,
  LK_BOOL = 3,
  LK_U8 = 4,
  LK_VAL = 5
};

typedef struct RiftVal RiftVal;

struct RiftVal {
  uint8_t tag;
  uint16_t vtag;
  /* Of a text with vtag 0, a literal: its length in bytes above the lowest bit,
     which is set when each byte is known to be a character. */
  uint32_t literal;
  union {
    int64_t i;
    uint64_t u;
    double f;
    const char *s;
    void *p;
  } data;
};

typedef struct {
  int64_t rc;
  size_t len;
  char data[];
} RiftText;

typedef struct {
  int64_t rc;
  int64_t len;
  RiftVal fields[];
} RiftRecord;

typedef struct {
  int64_t rc;
  int64_t len;
  RiftVal fields[];
} RiftVariant;

typedef struct {
  int64_t rc;
  int64_t len;
  int64_t cap;
  uint8_t kind;
  void *data;
} RiftList;

/* The empty header has no owner. Never change its count or contents.
   A first write allocates a header and storage of the requested kind. */
static RiftList rift_empty_list = { .kind = LK_EMPTY };

typedef struct {
  int64_t rc;
  int64_t len;
  int64_t cap;
  uint8_t *data;
} RiftBytes;

typedef struct {
  RiftVal key;
  RiftVal val;
  uint64_t hash;
  uint8_t used;
} RiftMapEntry;

/* Eight slots of a map's index: a byte for each, so that a lookup compares
   them at once, and the numbers of their entries. */
typedef struct {
  uint64_t tags;
  uint32_t at[8];
} RiftMapGroup;

/* The entries are in insertion order. A removed entry stays, unused, until the
   map needs its place. The index has a slot for each entry, and there is no
   index while there are at most RIFT_MAP_SMALL entries: a lookup scans them. */
#define RIFT_MAP_SMALL 8
typedef struct {
  int64_t rc;
  int64_t len;
  int64_t entries_len;
  int64_t entries_cap;
  int64_t groups_cap; /* 0, or a power of two. */
  RiftMapEntry *entries;
  RiftMapGroup *groups;
} RiftMap;

typedef RiftVal (*RiftBoxedFn)(RiftVal *caps, int64_t n_caps, RiftVal *args, int64_t n_args);

typedef struct {
  int64_t rc;
  RiftBoxedFn call;
  int64_t n_caps;
  RiftVal caps[];
} RiftFunc;

static inline RiftVal rift_val_unit(void) {
  RiftVal v;
  v.tag = RK_UNIT;
  v.vtag = 0;
  v.data.u = 0;
  return v;
}

static inline RiftVal rift_val_bool(bool b) {
  RiftVal v;
  v.tag = RK_BOOL;
  v.vtag = 0;
  v.data.u = b ? 1 : 0;
  return v;
}

static inline RiftVal rift_val_int(int64_t i) {
  RiftVal v;
  v.tag = RK_INT;
  v.vtag = 0;
  v.data.i = i;
  return v;
}

static inline RiftVal rift_val_f64(double f) {
  RiftVal v;
  v.tag = RK_F64;
  v.vtag = 0;
  v.data.f = f;
  return v;
}

/* A text of the program. `s` can hold a zero byte. */
static inline RiftVal rift_val_text_const(const char *s, uint32_t len, bool ascii) {
  RiftVal v;
  v.tag = RK_TEXT;
  v.vtag = 0;
  v.literal = len << 1 | ascii;
  v.data.s = s;
  return v;
}

static inline RiftVal rift_val_text_lit(const char *s) {
  return rift_val_text_const(s, (uint32_t)strlen(s), false);
}

/* A non-null pool belongs to one caller. Only closed trees and read-only
   JSON documents use it. Individual objects in a pool are never freed.
   RiftVal gives the header and every object eight-byte alignment. */
typedef struct RiftRegion {
  struct RiftRegion *prev;
  size_t used;
  RiftVal align;
} RiftRegion;

enum { RIFT_REGION_SIZE = 65536 };

static void *rift_region_alloc(RiftRegion **pool, size_t size) {
  if (!pool) return malloc(size);
  if (size > SIZE_MAX - sizeof(RiftRegion) - 7) rift_trap("out of memory");
  size = (size + 7) & ~(size_t)7;
  const size_t chunk = RIFT_REGION_SIZE;
  RiftRegion *p = *pool;
  if (!p || size > chunk - p->used) {
    p = malloc(sizeof(*p) + (size > chunk ? size : chunk));
    if (!p) rift_trap("out of memory");
    p->prev = *pool;
    p->used = 0;
    *pool = p;
  }
  void *result = (unsigned char *)(p + 1) + p->used;
  p->used = size > chunk ? chunk : p->used + size;
  return result;
}

static void *rift_region_resize(RiftRegion **pool, void *old, size_t used, size_t size) {
  if (!pool) return realloc(old, size);
  void *p = rift_region_alloc(pool, size);
  if (used) memcpy(p, old, used);
  return p;
}

static void rift_region_free(RiftRegion *p) {
  while (p) {
    RiftRegion *prev = p->prev;
    free(p);
    p = prev;
  }
}

/* Reuse one ordinary block. A full block can be an oversize allocation. */
static inline void rift_region_reset(RiftRegion **pool) {
  RiftRegion *p = *pool;
  if (!p) return;
  if (p->used == RIFT_REGION_SIZE) {
    rift_region_free(p);
    *pool = NULL;
  } else {
    rift_region_free(p->prev);
    p->prev = NULL;
    p->used = 0;
  }
}

/* The two bytes after a text: a zero, and what is known about its characters
   (RIFT_TEXT_NEW and the others). */
#define RIFT_TEXT_END 2

enum { RIFT_TEXT_NEW = 0, RIFT_TEXT_ASCII = 1, RIFT_TEXT_WIDE = 2 };

static inline void rift_text_end(RiftText *t, size_t len) {
  t->len = len;
  t->data[len] = '\0';
  t->data[len + 1] = RIFT_TEXT_NEW;
}

/* The caller fills all len bytes before publishing the text. */
static RiftText *rift_text_alloc_in(RiftRegion **pool, size_t len) {
  if (len > SIZE_MAX - sizeof(RiftText) - RIFT_TEXT_END) rift_trap("out of memory");
  RiftText *t = (RiftText *)rift_region_alloc(pool, sizeof(RiftText) + len + RIFT_TEXT_END);
  if (!t) rift_trap("out of memory");
  t->rc = 1;
  rift_text_end(t, len);
  return t;
}

static RiftVal rift_text_new_in(RiftRegion **pool, const char *src, size_t len) {
  RiftText *t = rift_text_alloc_in(pool, len);
  if (len > 0) memcpy(t->data, src, len);
  return (RiftVal){ .tag = RK_TEXT, .vtag = 1, .data.p = t };
}

static RiftVal rift_text_new(const char *src, size_t len) {
  return rift_text_new_in(NULL, src, len);
}

static inline const char *rift_text_str(RiftVal v) {
  if (v.tag != RK_TEXT) return "";
  if (v.vtag) return ((RiftText *)v.data.p)->data;
  return v.data.s ? v.data.s : "";
}

static inline size_t rift_text_byte_len(RiftVal v) {
  if (v.tag != RK_TEXT) return 0;
  if (v.vtag) return ((RiftText *)v.data.p)->len;
  return v.literal >> 1;
}

static inline RiftVal rift_val_list(RiftList *l) {
  RiftVal v;
  v.tag = RK_LIST;
  v.vtag = 0;
  v.data.p = l;
  return v;
}

static inline RiftVal rift_val_bytes(RiftBytes *b) {
  RiftVal v;
  v.tag = RK_BYTES;
  v.vtag = 0;
  v.data.p = b;
  return v;
}

static inline RiftVal rift_val_map(RiftMap *m) {
  RiftVal v;
  v.tag = RK_MAP;
  v.vtag = 0;
  v.data.p = m;
  return v;
}

static inline RiftVal rift_val_func(RiftFunc *fn) {
  RiftVal v;
  v.tag = RK_FUNC;
  v.vtag = 0;
  v.data.p = fn;
  return v;
}

static inline RiftVal rift_val_variant_unit(uint16_t tag) {
  RiftVal v;
  v.tag = RK_VARIANT;
  v.vtag = tag;
  v.data.p = NULL;
  return v;
}

static inline RiftVal rift_val_some(RiftVal inner) {
  RiftVariant *vr = (RiftVariant *)malloc(sizeof(RiftVariant) + sizeof(RiftVal));
  if (!vr) rift_trap("out of memory");
  vr->rc = 1;
  vr->len = 1;
  vr->fields[0] = inner;
  RiftVal v;
  v.tag = RK_VARIANT;
  v.vtag = 0;
  v.data.p = vr;
  return v;
}

/* A reference protects the allocation until the last release. An acquire load
   of one also observes all reads that precede releases by former owners. */
#if defined(RIFT_SINGLE_THREADED)
#define RIFT_THREAD_LOCAL
#define rift_retain(p) (++(p)->rc)
#define rift_last(p) (--(p)->rc == 0)
#define rift_count(p) ((p)->rc)
#elif defined(_MSC_VER) && !defined(__clang__)
#define rift_retain(p) InterlockedIncrement64(&(p)->rc)
#define rift_last(p) (InterlockedDecrement64(&(p)->rc) == 0)
#define rift_count(p) InterlockedCompareExchange64(&(p)->rc, 0, 0)
#define RIFT_THREAD_LOCAL __declspec(thread)
#else
#define RIFT_THREAD_LOCAL __thread
#define rift_retain(p) __atomic_fetch_add(&(p)->rc, 1, __ATOMIC_RELAXED)
/* Most values have one holder: then no other thread can add one, and nothing is written. */
#define rift_last(p) (rift_count(p) == 1 || __atomic_fetch_sub(&(p)->rc, 1, __ATOMIC_ACQ_REL) == 1)
#define rift_count(p) __atomic_load_n(&(p)->rc, __ATOMIC_ACQUIRE)
#endif
/* Keeps what is computed from v behind the branch it was written behind. */
#if defined(__GNUC__) || defined(__clang__)
#define RIFT_STAY(v) __asm__("" : "+r"(v))
#else
#define RIFT_STAY(v) ((void)0)
#endif

/* Containers that nothing holds any more and that are still to free: the address of the
   last one with its tag less RK_RECORD in the low three bits, or 0. Its count, which
   nothing reads again, has the one before it. */
typedef uint64_t RiftDead;

typedef struct RiftHandle {
  int64_t rc;
  /* Gives up the values in the handle, which are `depth` deep, and frees it. */
  void (*destroy)(struct RiftHandle *, int depth, RiftDead *dead);
} RiftHandle;

static RiftVal rift_handle(RiftHandle *handle) {
  RiftVal v = rift_val_unit();
  v.tag = RK_HANDLE;
  v.data.p = handle;
  return v;
}

static __attribute__((noinline)) void rift_dup_slow(RiftVal v);
static __attribute__((noinline)) void rift_drop_slow(RiftVal v);

static inline RiftVal rift_dup(RiftVal v) {
  if (__builtin_expect(v.tag <= RK_F64, 1)) return v;
  if (v.tag == RK_RECORD && v.data.p) { rift_retain((RiftRecord *)v.data.p); return v; }
  if (v.tag == RK_LIST && v.data.p) {
    if (v.data.p != &rift_empty_list) rift_retain((RiftList *)v.data.p);
    return v;
  }
  if (v.tag == RK_TEXT) { if (v.vtag && v.data.p) rift_retain((RiftText *)v.data.p); return v; }
  rift_dup_slow(v);
  return v;
}

static inline void rift_drop(RiftVal v) {
  if (__builtin_expect(v.tag <= RK_F64, 1)) return;
  if (v.tag == RK_TEXT) {
    if (v.vtag && v.data.p) {
      RiftText *t = (RiftText *)v.data.p;
      if (rift_last(t)) free(t);
    }
    return;
  }
  rift_drop_slow(v);
}

static bool rift_utf8_valid(const uint8_t *s, size_t len);

/* A text from outside the program. Stops with `message` when it is not UTF-8,
   which every text is. */
static RiftVal rift_text_outside(const char *s, size_t len, const char *message) {
  if (!rift_utf8_valid((const uint8_t *)s, len)) rift_trap(message);
  return rift_text_new(s, len);
}

static RiftVal rift_val_opt_text(const char *s, const char *message) {
  if (!s) return rift_val_variant_unit(1);
  return rift_val_some(rift_text_outside(s, strlen(s), message));
}

static __attribute__((noinline)) void rift_dup_slow(RiftVal v) {
  switch (v.tag) {
    case RK_TEXT:
      if (v.vtag && v.data.p) rift_retain((RiftText *)v.data.p);
      break;
    case RK_RECORD:
      if (v.data.p) rift_retain((RiftRecord *)v.data.p);
      break;
    case RK_VARIANT:
      if (v.data.p) rift_retain((RiftVariant *)v.data.p);
      break;
    case RK_LIST:
      if (v.data.p && v.data.p != &rift_empty_list) rift_retain((RiftList *)v.data.p);
      break;
    case RK_BYTES:
      if (v.data.p) rift_retain((RiftBytes *)v.data.p);
      break;
    case RK_MAP:
      if (v.data.p) rift_retain((RiftMap *)v.data.p);
      break;
    case RK_HANDLE: rift_retain((RiftHandle *)v.data.p); break;
    case RK_FUNC: {
      RiftFunc *fn = (RiftFunc *)v.data.p;
      if (fn && rift_count(fn) > 0) rift_retain(fn);
      break;
    }
    default:
      break;
  }
}

/* How deep a drop frees containers by recursion, and a comparison compares them. */
#define RIFT_VALUE_DEPTH 64

static __attribute__((noinline)) void rift_drop_container(RiftVal v, int depth, RiftDead *dead);

static inline void rift_drop_at(RiftVal v, int depth, RiftDead *dead) {
  if (v.tag <= RK_TEXT) rift_drop(v);
  else rift_drop_container(v, depth, dead);
}

/* Frees a container that nothing holds any more. The values in it are `depth` deep. */
static inline void rift_free_container(uint8_t tag, void *p, int depth, RiftDead *dead) {
  switch (tag) {
    case RK_RECORD: {
      RiftRecord *r = p;
      for (int64_t i = 0; i < r->len; i++) rift_drop_at(r->fields[i], depth, dead);
      break;
    }
    case RK_VARIANT: {
      RiftVariant *vr = p;
      for (int64_t i = 0; i < vr->len; i++) rift_drop_at(vr->fields[i], depth, dead);
      break;
    }
    case RK_LIST: {
      RiftList *l = p;
      if (l->kind == LK_VAL && l->data) {
        RiftVal *arr = (RiftVal *)l->data;
        for (int64_t i = 0; i < l->len; i++) rift_drop_at(arr[i], depth, dead);
      }
      free(l->data);
      break;
    }
    case RK_BYTES: free(((RiftBytes *)p)->data); break;
    case RK_MAP: {
      RiftMap *m = p;
      for (int64_t i = 0; i < m->entries_len; i++) {
        if (m->entries[i].used) {
          rift_drop_at(m->entries[i].key, depth, dead);
          rift_drop_at(m->entries[i].val, depth, dead);
        }
      }
      free(m->entries);
      free(m->groups);
      break;
    }
    case RK_HANDLE: ((RiftHandle *)p)->destroy(p, depth, dead); return;
    case RK_FUNC: {
      RiftFunc *fn = p;
      for (int64_t i = 0; i < fn->n_caps; i++) rift_drop_at(fn->caps[i], depth, dead);
      break;
    }
    default: return;
  }
  free(p);
}

/* Gives up one reference of a container. Whether it was the last. */
static inline bool rift_give_up(RiftVal v) {
  void *p = v.data.p;
  if (!p) return false;
  switch (v.tag) {
    case RK_RECORD: return rift_last((RiftRecord *)p);
    case RK_VARIANT: return rift_last((RiftVariant *)p);
    case RK_LIST: return p != &rift_empty_list && rift_last((RiftList *)p);
    case RK_BYTES: return rift_last((RiftBytes *)p);
    case RK_MAP: return rift_last((RiftMap *)p);
    case RK_HANDLE: return rift_last((RiftHandle *)p);
    case RK_FUNC: return rift_count((RiftFunc *)p) > 0 && rift_last((RiftFunc *)p);
    default: return false;
  }
}

static __attribute__((noinline)) void rift_drop_container(RiftVal v, int depth, RiftDead *dead) {
  if (!rift_give_up(v)) return;
  if (depth < RIFT_VALUE_DEPTH) {
    rift_free_container(v.tag, v.data.p, depth + 1, dead);
    return;
  }
  *(int64_t *)v.data.p = (int64_t)*dead;
  *dead = (uint64_t)(uintptr_t)v.data.p | (uint64_t)(v.tag - RK_RECORD);
}

/* Drops a container. The stack that a drop uses is bounded for a value of any depth, and it
   allocates nothing. */
static __attribute__((noinline)) void rift_drop_slow(RiftVal v) {
  RiftDead dead = 0;
  rift_drop_container(v, 0, &dead);
  while (dead) {
    void *p = (void *)(uintptr_t)(dead & ~(uint64_t)7);
    uint8_t tag = (uint8_t)(RK_RECORD + (dead & 7));
    dead = (uint64_t)*(int64_t *)p;
    rift_free_container(tag, p, 1, &dead);
  }
}

/* Takes a case apart: its tag, and `n` values, `()` for those it does not have. */
static inline int64_t rift_case_open(RiftVal v, RiftVal *values, int64_t n) {
  RiftVariant *r = (RiftVariant *)v.data.p;
  int64_t len = r ? r->len : 0;
  bool last = r && rift_count(r) == 1;
  for (int64_t i = 0; i < n; i++) {
    if (i >= len) values[i] = rift_val_unit();
    else values[i] = last ? r->fields[i] : rift_dup(r->fields[i]);
  }
  if (last) free(r);
  else rift_drop(v);
  return v.vtag;
}

/* Makes a case in `memory`, which has room for `n` values, from its parts. `counts` has the
   number of values of each case, at most `n`. */
static inline RiftVal rift_case_in(void *memory, int64_t tag, const RiftVal *values, int64_t n, const uint8_t *counts) {
  RiftVariant *r = (RiftVariant *)memory;
  RiftVal v = rift_val_variant_unit((uint16_t)tag);
  r->rc = 1;
  r->len = counts[tag];
  for (int64_t i = 0; i < n; i++) r->fields[i] = values[i];
  if (r->len > 0) v.data.p = r;
  return v;
}

/* Makes a case from its parts. */
static inline RiftVal rift_case_close(int64_t tag, const RiftVal *values, const uint8_t *counts) {
  int64_t n = counts[tag];
  if (n == 0) return rift_val_variant_unit((uint16_t)tag);
  void *memory = malloc(sizeof(RiftVariant) + (size_t)n * sizeof(RiftVal));
  if (!memory) rift_trap("out of memory");
  return rift_case_in(memory, tag, values, n, counts);
}

/* Takes a record of `n` fields apart. */
static inline void rift_record_open(RiftVal v, RiftVal *fields, int64_t n) {
  RiftRecord *r = (RiftRecord *)v.data.p;
  bool last = rift_count(r) == 1;
  for (int64_t i = 0; i < n; i++) fields[i] = last ? r->fields[i] : rift_dup(r->fields[i]);
  if (last) free(r);
  else rift_drop(v);
}

/* Makes a record of `n` fields in `memory`. */
static inline RiftVal rift_record_in(void *memory, const RiftVal *fields, int64_t n) {
  RiftRecord *r = (RiftRecord *)memory;
  r->rc = 1;
  r->len = n;
  for (int64_t i = 0; i < n; i++) r->fields[i] = fields[i];
  RiftVal v;
  v.tag = RK_RECORD;
  v.vtag = 0;
  v.data.p = r;
  return v;
}

static inline RiftVal rift_record_close(const RiftVal *fields, int64_t n) {
  void *memory = malloc(sizeof(RiftRecord) + (size_t)n * sizeof(RiftVal));
  if (!memory) rift_trap("out of memory");
  return rift_record_in(memory, fields, n);
}

/* The memory of a record or a case of `n` parts that a call only reads, on the C stack of
   its caller (src/aot_c/opt/lent.rs). */
#define RIFT_LENT(name, n) \
  union { RiftRecord record; RiftVariant variant; char bytes[sizeof(RiftRecord) + (n) * sizeof(RiftVal)]; } name

static inline RiftVal rift_call_value(RiftVal fv, RiftVal *args, int64_t n_args) {
  RiftFunc *fn = (RiftFunc *)fv.data.p;
  if (fv.tag != RK_FUNC || !fn) rift_trap("called a non-function value");
  RiftVal res = fn->call(fn->caps, fn->n_caps, args, n_args);
  rift_drop(fv);
  return res;
}

static inline uint64_t rift_f64_to_bits(double d) {
  uint64_t u;
  memcpy(&u, &d, sizeof(u));
  return u;
}

static inline double rift_bits_to_f64(uint64_t u) {
  double d;
  memcpy(&d, &u, sizeof(d));
  return d;
}

static size_t rift_list_elem_size(uint8_t kind) {
  if (kind == LK_BOOL || kind == LK_U8) return sizeof(uint8_t);
  if (kind == LK_VAL) return sizeof(RiftVal);
  return sizeof(uint64_t);
}

static uint8_t rift_list_kind_for_val(RiftVal item) {
  if (item.tag == RK_INT) return LK_INT;
  if (item.tag == RK_F64) return LK_F64;
  if (item.tag == RK_BOOL) return LK_BOOL;
  return LK_VAL;
}

static RiftList *rift_list_alloc_in(RiftRegion **pool, uint8_t kind, int64_t cap) {
  RiftList *l = (RiftList *)rift_region_alloc(pool, sizeof(RiftList));
  if (!l) rift_trap("out of memory");
  l->rc = 1;
  l->len = 0;
  l->kind = kind;
  if (kind == LK_EMPTY || cap <= 0) {
    l->cap = 0;
    l->data = NULL;
  } else {
    l->cap = cap;
    l->data = rift_region_alloc(pool, (size_t)cap * rift_list_elem_size(kind));
    if (!l->data) rift_trap("out of memory");
  }
  return l;
}

static RiftList *rift_list_alloc(uint8_t kind, int64_t cap) {
  if (kind == LK_EMPTY) return &rift_empty_list;
  return rift_list_alloc_in(NULL, kind, cap);
}

static __attribute__((noinline)) RiftList *rift_list_unique_slow(RiftList *l, uint8_t want_kind) {
  if (!l || l == &rift_empty_list) return rift_list_alloc(want_kind, 4);
  if (l->kind == LK_EMPTY) {
    /* From rift_list_emptied: the capacity is in words of 8 bytes. */
    if (rift_count(l) == 1) {
      l->cap = l->cap * 8 / (int64_t)rift_list_elem_size(want_kind);
      l->kind = want_kind;
      return l;
    }
    rift_drop(rift_val_list(l));
    return rift_list_alloc(want_kind, 4);
  }
  RiftList *n = rift_list_alloc(l->kind, l->cap > l->len ? l->cap : l->len);
  n->len = l->len;
  if (l->len > 0) {
    if (l->kind == LK_VAL) {
      RiftVal *src = (RiftVal *)l->data;
      RiftVal *dst = (RiftVal *)n->data;
      for (int64_t i = 0; i < l->len; i++) dst[i] = rift_dup(src[i]);
    } else {
      memcpy(n->data, l->data, (size_t)l->len * rift_list_elem_size(l->kind));
    }
  }
  rift_drop(rift_val_list(l));
  return n;
}

static inline RiftList *rift_list_unique(RiftList *l, uint8_t want_kind) {
  if (__builtin_expect(l != NULL && rift_count(l) == 1 && l->kind != LK_EMPTY, 1)) return l;
  return rift_list_unique_slow(l, want_kind);
}

static __attribute__((noinline)) void rift_list_grow_slow(RiftList *l, RiftRegion **pool) {
  int64_t ncap = l->cap < 4 ? 4 : l->cap * 2;
  void *nd = rift_region_resize(pool, l->data, (size_t)l->len * rift_list_elem_size(l->kind), (size_t)ncap * rift_list_elem_size(l->kind));
  if (!nd) rift_trap("out of memory");
  l->data = nd;
  l->cap = ncap;
}

static inline void rift_list_grow(RiftList *l) {
  if (__builtin_expect(l->len < l->cap, 1)) return;
  rift_list_grow_slow(l, NULL);
}

/* Gives a list up and returns an empty one, which has the memory of the old one
   when that is small and nothing else holds it. */
static inline RiftVal rift_list_emptied(RiftVal v) {
  RiftList *l = (v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL;
  if (l && (l->kind == LK_INT || l->kind == LK_F64) && l->cap <= 64 && rift_count(l) == 1) {
    l->kind = LK_EMPTY;
    l->len = 0;
    return v;
  }
  rift_drop(v);
  return rift_val_list(&rift_empty_list);
}

static inline int64_t rift_list_len(RiftVal v) {
  RiftList *l = (v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL;
  return l ? l->len : 0;
}

/* For a fold of (sum + item) % modulus, check that every operand
   fits in an unsigned 32-bit word. With at most UINT32_MAX items plus
   the initial word, the full sum then fits in uint64_t. Each original
   addition fits in int64_t. No remainder changes the sign. */
static inline bool rift_fold_sum_mod(RiftVal list, int64_t start, int64_t mod, int64_t *out) {
  RiftList *l = list.data.p;
  if (list.tag != RK_LIST || !l || l->kind != LK_INT || !l->len ||
      (uint64_t)l->len > UINT32_MAX || (uint64_t)start > UINT32_MAX ||
      mod <= 0 || mod > UINT32_MAX) return false;
  uint64_t sum = (uint64_t)start, bits = 0;
  const uint64_t *items = l->data;
  for (int64_t i = 0; i < l->len; i++) {
    sum += items[i];
    bits |= items[i];
  }
  if (bits > UINT32_MAX) return false;
  *out = (int64_t)(sum % (uint64_t)mod);
  return true;
}

static __attribute__((noinline)) uint64_t rift_list_get_word_slow(RiftVal v, int64_t idx) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || (uint64_t)idx >= (uint64_t)l->len) rift_trap("list index out of range");
  if (l->kind == LK_BOOL || l->kind == LK_U8) return (uint64_t)((uint8_t *)l->data)[idx];
  if (l->kind == LK_VAL) return ((RiftVal *)l->data)[idx].data.u;
  return ((uint64_t *)l->data)[idx];
}

static inline uint64_t rift_list_get_word(RiftVal v, int64_t idx) {
  RiftList *l = (RiftList *)v.data.p;
  if (__builtin_expect(v.tag == RK_LIST && l != NULL && (uint64_t)idx < (uint64_t)l->len && (l->kind == LK_INT || l->kind == LK_F64), 1)) {
    return ((uint64_t *)l->data)[idx];
  }
  return rift_list_get_word_slow(v, idx);
}

/* The elements of a flat list and their number, or -1 for a list of another kind. */
static inline int64_t rift_list_word_span(RiftVal v, const uint64_t **at) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || (l->kind != LK_INT && l->kind != LK_F64)) return -1;
  *at = (const uint64_t *)l->data;
  return l->len;
}

static inline int64_t rift_list_byte_span(RiftVal v, const uint8_t **at) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || (l->kind != LK_BOOL && l->kind != LK_U8)) return -1;
  *at = (const uint8_t *)l->data;
  return l->len;
}

static __attribute__((noinline)) uint8_t rift_list_get_byte_slow(RiftVal v, int64_t idx) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || (uint64_t)idx >= (uint64_t)l->len) rift_trap("list index out of range");
  if (l->kind == LK_BOOL || l->kind == LK_U8) return ((uint8_t *)l->data)[idx];
  if (l->kind == LK_VAL) return (uint8_t)((RiftVal *)l->data)[idx].data.u;
  return (uint8_t)((uint64_t *)l->data)[idx];
}

static inline uint8_t rift_list_get_byte(RiftVal v, int64_t idx) {
  RiftList *l = (RiftList *)v.data.p;
  if (__builtin_expect(v.tag == RK_LIST && l != NULL && (uint64_t)idx < (uint64_t)l->len && (l->kind == LK_BOOL || l->kind == LK_U8), 1)) {
    return ((uint8_t *)l->data)[idx];
  }
  return rift_list_get_byte_slow(v, idx);
}

// Return the first index from i to last whose flag differs from skip, or the
// last index of the list in that range. The caller reads that element with
// its own check. The flags are bytes of 0 or 1.
static inline int64_t rift_skip_flags(RiftVal v, int64_t i, int64_t last, uint8_t skip) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || l->kind != LK_BOOL || i < 0) return i;
  if (last >= (int64_t)l->len) last = (int64_t)l->len - 1;
  const uint8_t *flags = (const uint8_t *)l->data;
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
  const uint64_t same = skip * 0x0101010101010101ULL;
  while (last - i >= 8) {
    uint64_t word;
    memcpy(&word, flags + i, 8);
    word ^= same;
    if (word) return i + (__builtin_ctzll(word) >> 3);
    i += 8;
  }
#endif
  while (i < last && flags[i] == skip) i++;
  return i;
}

static __attribute__((noinline)) RiftVal rift_list_borrow_val_slow(RiftVal v, int64_t idx) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || (uint64_t)idx >= (uint64_t)l->len) rift_trap("list index out of range");
  switch (l->kind) {
    case LK_VAL: return ((RiftVal *)l->data)[idx];
    case LK_INT: return rift_val_int(((int64_t *)l->data)[idx]);
    case LK_F64: return rift_val_f64(((double *)l->data)[idx]);
    case LK_BOOL: return rift_val_bool(((uint8_t *)l->data)[idx] != 0);
    case LK_U8: return rift_val_int((int64_t)((uint8_t *)l->data)[idx]);
    default: return rift_val_unit();
  }
}

static inline RiftVal rift_list_borrow_val(RiftVal v, int64_t idx) {
  RiftList *l = (RiftList *)v.data.p;
  if (__builtin_expect(v.tag == RK_LIST && l != NULL && (uint64_t)idx < (uint64_t)l->len && l->kind == LK_VAL, 1)) {
    return ((RiftVal *)l->data)[idx];
  }
  return rift_list_borrow_val_slow(v, idx);
}

static inline RiftVal rift_list_get_val(RiftVal v, int64_t idx) {
  RiftVal item = rift_list_borrow_val(v, idx);
  return rift_dup(item);
}

/* A list of the kind with one owner. A list of another kind stays as it is. */
static inline RiftVal rift_list_own(RiftVal v, uint8_t kind) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || l->kind != kind || l->len == 0) return v;
  return rift_val_list(rift_list_unique(l, kind));
}

/* The elements to write of a list of the kind with one owner. The length is -1
   for any other list. */
static inline void *rift_list_own_at(RiftVal v, uint8_t kind, int64_t *len) {
  RiftList *l = (RiftList *)v.data.p;
  *len = -1;
  if (v.tag != RK_LIST || !l || l->kind != kind || rift_count(l) != 1) return NULL;
  *len = l->len;
  return l->data;
}

static __attribute__((noinline)) RiftVal rift_list_set_word_slow(RiftVal v, int64_t idx, uint64_t word, uint8_t kind) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || (uint64_t)idx >= (uint64_t)l->len) rift_trap("list index out of range");
  l = rift_list_unique(l, kind);
  if (l->kind == LK_VAL) {
    RiftVal *arr = (RiftVal *)l->data;
    rift_drop(arr[idx]);
    arr[idx] = (kind == LK_F64) ? rift_val_f64(rift_bits_to_f64(word)) : rift_val_int((int64_t)word);
  } else {
    ((uint64_t *)l->data)[idx] = word;
  }
  return rift_val_list(l);
}

static inline RiftVal rift_list_set_word(RiftVal v, int64_t idx, uint64_t word, uint8_t kind) {
  RiftList *l = (RiftList *)v.data.p;
  if (__builtin_expect(v.tag == RK_LIST && l != NULL && (uint64_t)idx < (uint64_t)l->len && rift_count(l) == 1 && l->kind == kind, 1)) {
    ((uint64_t *)l->data)[idx] = word;
    return v;
  }
  return rift_list_set_word_slow(v, idx, word, kind);
}

typedef struct {
  uint64_t *data;
  uint64_t len;
} RiftWords;

static inline uint64_t *rift_private_at(RiftVal v, int64_t i) {
  RiftList *l = (RiftList *)v.data.p;
  if ((uint64_t)i >= (uint64_t)l->len) rift_trap("list index out of range");
  return (uint64_t *)l->data + i;
}

static inline RiftVal rift_private_push(RiftVal v, uint64_t x) {
  RiftList *l = (RiftList *)v.data.p;
  if (l->kind == LK_EMPTY) { l = rift_list_unique(l, LK_INT); v.data.p = l; }
  rift_list_grow(l);
  ((uint64_t *)l->data)[l->len++] = x;
  return v;
}

static inline RiftWords rift_param_words(RiftVal v, bool writes) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || l->kind != LK_INT || (writes && rift_count(l) != 1))
    return (RiftWords){ NULL, 0 };
  return (RiftWords){ (uint64_t *)l->data, (uint64_t)l->len };
}

static inline uint64_t rift_words_get(RiftWords w, RiftVal v, int64_t i) {
  if (__builtin_expect((uint64_t)i < w.len, 1)) return w.data[i];
  return rift_list_get_word_slow(v, i);
}

static inline RiftVal rift_words_set(RiftWords w, RiftVal v, int64_t i, uint64_t x) {
  if (__builtin_expect((uint64_t)i < w.len, 1)) {
    w.data[i] = x;
    return v;
  }
  return rift_list_set_word_slow(v, i, x, LK_INT);
}

static __attribute__((noinline)) RiftVal rift_list_set_byte_slow(RiftVal v, int64_t idx, uint8_t byte, uint8_t kind) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || (uint64_t)idx >= (uint64_t)l->len) rift_trap("list index out of range");
  l = rift_list_unique(l, kind);
  if (l->kind == LK_VAL) {
    RiftVal *arr = (RiftVal *)l->data;
    rift_drop(arr[idx]);
    arr[idx] = (kind == LK_BOOL) ? rift_val_bool(byte != 0) : rift_val_int((int64_t)byte);
  } else if (l->kind == LK_INT) {
    ((uint64_t *)l->data)[idx] = (uint64_t)byte;
  } else {
    ((uint8_t *)l->data)[idx] = byte;
  }
  return rift_val_list(l);
}

static inline RiftVal rift_list_set_byte(RiftVal v, int64_t idx, uint8_t byte, uint8_t kind) {
  RiftList *l = (RiftList *)v.data.p;
  if (__builtin_expect(v.tag == RK_LIST && l != NULL && (uint64_t)idx < (uint64_t)l->len && rift_count(l) == 1 && l->kind == kind, 1)) {
    ((uint8_t *)l->data)[idx] = byte;
    return v;
  }
  return rift_list_set_byte_slow(v, idx, byte, kind);
}

static inline RiftVal rift_list_set_val(RiftVal v, int64_t idx, RiftVal item) {
  RiftList *l = (RiftList *)v.data.p;
  if (v.tag != RK_LIST || !l || (uint64_t)idx >= (uint64_t)l->len) rift_trap("list index out of range");
  l = rift_list_unique(l, rift_list_kind_for_val(item));
  switch (l->kind) {
    case LK_VAL: {
      RiftVal *arr = (RiftVal *)l->data;
      rift_drop(arr[idx]);
      arr[idx] = item;
      break;
    }
    case LK_INT: ((int64_t *)l->data)[idx] = item.data.i; break;
    case LK_F64: ((double *)l->data)[idx] = item.data.f; break;
    case LK_BOOL: ((uint8_t *)l->data)[idx] = item.data.u ? 1 : 0; break;
    case LK_U8: ((uint8_t *)l->data)[idx] = (uint8_t)item.data.i; break;
    default: break;
  }
  return rift_val_list(l);
}

static __attribute__((noinline)) RiftVal rift_list_push_word_slow(RiftVal v, uint64_t word, uint8_t kind) {
  RiftList *l = rift_list_unique((v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL, kind);
  rift_list_grow(l);
  if (l->kind == LK_VAL) {
    ((RiftVal *)l->data)[l->len++] =
        (kind == LK_F64) ? rift_val_f64(rift_bits_to_f64(word)) : rift_val_int((int64_t)word);
  } else {
    ((uint64_t *)l->data)[l->len++] = word;
  }
  return rift_val_list(l);
}

static inline RiftVal rift_list_push_word(RiftVal v, uint64_t word, uint8_t kind) {
  RiftList *l = (RiftList *)v.data.p;
  if (__builtin_expect(v.tag == RK_LIST && l != NULL && rift_count(l) == 1 && l->kind == kind && l->len < l->cap, 1)) {
    ((uint64_t *)l->data)[l->len++] = word;
    return v;
  }
  return rift_list_push_word_slow(v, word, kind);
}

static __attribute__((noinline)) RiftVal rift_list_push_byte_slow(RiftVal v, uint8_t byte, uint8_t kind) {
  RiftList *l = rift_list_unique((v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL, kind);
  rift_list_grow(l);
  if (l->kind == LK_VAL) {
    ((RiftVal *)l->data)[l->len++] =
        (kind == LK_BOOL) ? rift_val_bool(byte != 0) : rift_val_int((int64_t)byte);
  } else if (l->kind == LK_INT) {
    ((uint64_t *)l->data)[l->len++] = (uint64_t)byte;
  } else {
    ((uint8_t *)l->data)[l->len++] = byte;
  }
  return rift_val_list(l);
}

static inline RiftVal rift_list_push_byte(RiftVal v, uint8_t byte, uint8_t kind) {
  RiftList *l = (RiftList *)v.data.p;
  if (__builtin_expect(v.tag == RK_LIST && l != NULL && rift_count(l) == 1 && l->kind == kind && l->len < l->cap, 1)) {
    ((uint8_t *)l->data)[l->len++] = byte;
    return v;
  }
  return rift_list_push_byte_slow(v, byte, kind);
}

static inline RiftVal rift_list_push_val(RiftVal v, RiftVal item) {
  uint8_t want = rift_list_kind_for_val(item);
  RiftList *l = rift_list_unique((v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL, want);
  rift_list_grow(l);
  switch (l->kind) {
    case LK_VAL: ((RiftVal *)l->data)[l->len++] = item; break;
    case LK_INT: ((int64_t *)l->data)[l->len++] = item.data.i; break;
    case LK_F64: ((double *)l->data)[l->len++] = item.data.f; break;
    case LK_BOOL: ((uint8_t *)l->data)[l->len++] = item.data.u ? 1 : 0; break;
    case LK_U8: ((uint8_t *)l->data)[l->len++] = (uint8_t)item.data.i; break;
    default: break;
  }
  return rift_val_list(l);
}

static __attribute__((noinline)) RiftVal rift_list_take_at_slow(RiftVal *list_slot, int64_t idx) {
  RiftList *l = (list_slot->tag == RK_LIST) ? (RiftList *)list_slot->data.p : NULL;
  if (!l || (uint64_t)idx >= (uint64_t)l->len) rift_trap("list index out of range");
  l = rift_list_unique(l, l->kind);
  list_slot->data.p = l;
  if (l->kind == LK_VAL) {
    RiftVal *arr = (RiftVal *)l->data;
    RiftVal item = arr[idx];
    arr[idx] = rift_val_unit();
    return item;
  }
  return rift_list_borrow_val(*list_slot, idx);
}

static inline RiftVal rift_list_take_at(RiftVal *list_slot, int64_t idx) {
  RiftList *l = (RiftList *)list_slot->data.p;
  if (__builtin_expect(list_slot->tag == RK_LIST && l != NULL && (uint64_t)idx < (uint64_t)l->len && rift_count(l) == 1 && l->kind == LK_VAL, 1)) {
    RiftVal *arr = (RiftVal *)l->data;
    RiftVal item = arr[idx];
    arr[idx] = rift_val_unit();
    return item;
  }
  return rift_list_take_at_slow(list_slot, idx);
}

static __attribute__((noinline)) RiftVal rift_list_put_at_slow(RiftVal list_v, int64_t idx, RiftVal item) {
  RiftList *l = (RiftList *)list_v.data.p;
  switch (l->kind) {
    case LK_VAL: {
      RiftVal *arr = (RiftVal *)l->data;
      rift_drop(arr[idx]);
      arr[idx] = item;
      break;
    }
    case LK_INT: ((int64_t *)l->data)[idx] = item.data.i; break;
    case LK_F64: ((double *)l->data)[idx] = item.data.f; break;
    case LK_BOOL: ((uint8_t *)l->data)[idx] = item.data.u ? 1 : 0; break;
    case LK_U8: ((uint8_t *)l->data)[idx] = (uint8_t)item.data.i; break;
    default: break;
  }
  return list_v;
}

static inline RiftVal rift_list_put_at(RiftVal list_v, int64_t idx, RiftVal item) {
  RiftList *l = (RiftList *)list_v.data.p;
  if (__builtin_expect(l->kind == LK_VAL, 1)) {
    RiftVal *arr = (RiftVal *)l->data;
    rift_drop(arr[idx]);
    arr[idx] = item;
    return list_v;
  }
  return rift_list_put_at_slow(list_v, idx, item);
}

static RiftVal rift_list_range(int64_t start, int64_t end) {
  if (end <= start) return rift_val_list(rift_list_alloc(LK_EMPTY, 0));
  uint64_t diff = (uint64_t)end - (uint64_t)start;
  if (diff > (uint64_t)((SIZE_MAX - sizeof(RiftList)) / sizeof(int64_t)) || diff > (uint64_t)INT64_MAX) {
    rift_trap("list_range needs more memory than there is");
  }
  int64_t n = (int64_t)diff;
  RiftList *l = rift_list_alloc(LK_INT, n);
  l->len = n;
  int64_t *d = (int64_t *)l->data;
  for (int64_t i = 0; i < n; i++) d[i] = (int64_t)((uint64_t)start + (uint64_t)i);
  return rift_val_list(l);
}

/* Consumes `v`. The only reference to a list keeps its allocation, unless
   less than a quarter of it would stay in use. */
static RiftVal rift_list_slice(RiftVal v, int64_t start, int64_t end) {
  RiftList *l = (v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL;
  int64_t len = l ? l->len : 0;
  if (start < 0 || start > end || end > len) rift_trap("list_slice out of range");
  int64_t n = end - start;
  if (n == len) return v;
  if (n == 0) {
    rift_drop(v);
    return rift_val_list(rift_list_alloc(LK_EMPTY, 0));
  }
  if (rift_count(l) == 1 && n >= l->cap / 4) {
    size_t es = rift_list_elem_size(l->kind);
    if (l->kind == LK_VAL) {
      RiftVal *items = (RiftVal *)l->data;
      for (int64_t i = 0; i < start; i++) rift_drop(items[i]);
      for (int64_t i = end; i < len; i++) rift_drop(items[i]);
    }
    if (start > 0) memmove(l->data, (const uint8_t *)l->data + (size_t)start * es, (size_t)n * es);
    l->len = n;
    return v;
  }
  RiftList *out = rift_list_alloc(l->kind, n);
  out->len = n;
  if (l->kind == LK_VAL) {
    RiftVal *src = (RiftVal *)l->data;
    RiftVal *dst = (RiftVal *)out->data;
    for (int64_t i = 0; i < n; i++) dst[i] = rift_dup(src[start + i]);
  } else {
    size_t es = rift_list_elem_size(l->kind);
    memcpy(out->data, (const uint8_t *)l->data + (size_t)start * es, (size_t)n * es);
  }
  rift_drop(v);
  return rift_val_list(out);
}

static RiftVal rift_list_concat(RiftVal a, RiftVal b) {
  RiftList *lb = (b.tag == RK_LIST) ? (RiftList *)b.data.p : NULL;
  if (!lb || lb->len == 0) return a;
  RiftList *la = (a.tag == RK_LIST) ? (RiftList *)a.data.p : NULL;
  if (!la || la->len == 0) {
    rift_drop(a);
    return rift_dup(b);
  }
  if (la->kind == lb->kind) {
    la = rift_list_unique(la, la->kind);
    int64_t need = la->len + lb->len;
    if (need > la->cap) {
      int64_t ncap = la->cap < 4 ? 4 : la->cap;
      while (ncap < need) ncap *= 2;
      void *nd = realloc(la->data, (size_t)ncap * rift_list_elem_size(la->kind));
      if (!nd) rift_trap("out of memory");
      la->data = nd;
      la->cap = ncap;
    }
    if (la->kind == LK_VAL) {
      RiftVal *dst = (RiftVal *)la->data + la->len;
      RiftVal *src = (RiftVal *)lb->data;
      for (int64_t i = 0; i < lb->len; i++) dst[i] = rift_dup(src[i]);
    } else {
      size_t es = rift_list_elem_size(la->kind);
      memcpy((uint8_t *)la->data + (size_t)la->len * es, lb->data, (size_t)lb->len * es);
    }
    la->len = need;
    return rift_val_list(la);
  }
  RiftVal out = a;
  for (int64_t i = 0; i < lb->len; i++) {
    out = rift_list_push_val(out, rift_list_get_val(b, i));
  }
  return out;
}

static RiftVal rift_list_reverse(RiftVal v) {
  RiftList *l = (v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL;
  if (!l || l->len < 2) return v;
  l = rift_list_unique(l, l->kind);
  int64_t i = 0, j = l->len - 1;
  if (l->kind == LK_VAL) {
    RiftVal *a = (RiftVal *)l->data;
    while (i < j) { RiftVal t = a[i]; a[i] = a[j]; a[j] = t; i++; j--; }
  } else if (l->kind == LK_BOOL || l->kind == LK_U8) {
    uint8_t *a = (uint8_t *)l->data;
    while (i < j) { uint8_t t = a[i]; a[i] = a[j]; a[j] = t; i++; j--; }
  } else {
    uint64_t *a = (uint64_t *)l->data;
    while (i < j) { uint64_t t = a[i]; a[i] = a[j]; a[j] = t; i++; j--; }
  }
  return rift_val_list(l);
}

static int rift_cmp_i64(const void *a, const void *b) {
  int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
  return (x > y) - (x < y);
}

static int rift_cmp_u64(const void *a, const void *b) {
  uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
  return (x > y) - (x < y);
}

static int rift_cmp_f64(const void *a, const void *b) {
  double x = *(const double *)a, y = *(const double *)b;
  uint64_t ux = rift_f64_to_bits(x), uy = rift_f64_to_bits(y);
  int64_t sx = (ux >> 63) ? (int64_t)(~ux) : (int64_t)(ux | (1ULL << 63));
  int64_t sy = (uy >> 63) ? (int64_t)(~uy) : (int64_t)(uy | (1ULL << 63));
  return (sx > sy) - (sx < sy);
}

static int rift_cmp_val_order(const void *pa, const void *pb) {
  const RiftVal *a = (const RiftVal *)pa, *b = (const RiftVal *)pb;
  if (a->tag == RK_TEXT && b->tag == RK_TEXT) {
    const char *sa = rift_text_str(*a), *sb = rift_text_str(*b);
    size_t la = rift_text_byte_len(*a), lb = rift_text_byte_len(*b);
    size_t m = la < lb ? la : lb;
    int c = m > 0 ? memcmp(sa, sb, m) : 0;
    if (c != 0) return c;
    return (la > lb) - (la < lb);
  }
  if (a->tag == RK_BYTES && b->tag == RK_BYTES) {
    RiftBytes *ba = (RiftBytes *)a->data.p, *bb = (RiftBytes *)b->data.p;
    int64_t la = ba ? ba->len : 0, lb = bb ? bb->len : 0;
    int64_t m = la < lb ? la : lb;
    int c = m > 0 ? memcmp(ba->data, bb->data, (size_t)m) : 0;
    if (c != 0) return c;
    return (la > lb) - (la < lb);
  }
  if (a->tag == RK_INT && b->tag == RK_INT) {
    return (a->data.i > b->data.i) - (a->data.i < b->data.i);
  }
  if (a->tag == RK_F64 && b->tag == RK_F64) {
    return rift_cmp_f64(&a->data.f, &b->data.f);
  }
  if (a->tag == RK_BOOL && b->tag == RK_BOOL) {
    return (a->data.u > b->data.u) - (a->data.u < b->data.u);
  }
  return 0;
}

static void rift_radix_sort_u64(uint64_t *arr, int64_t n, bool signed_keys) {
  uint64_t sign_flip = signed_keys ? (1ULL << 63) : 0ULL;
  uint64_t min_k = arr[0] ^ sign_flip;
  uint64_t max_k = min_k;
  bool sorted = true;
  uint64_t prev = min_k;
  for (int64_t i = 1; i < n; i++) {
    uint64_t k = arr[i] ^ sign_flip;
    if (k < prev) sorted = false;
    prev = k;
    if (k < min_k) min_k = k;
    if (k > max_k) max_k = k;
  }
  if (sorted || min_k == max_k) return;
  uint64_t span = max_k - min_k;
  uint64_t *tmp = (uint64_t *)malloc((size_t)n * sizeof(uint64_t));
  if (!tmp) {
    qsort(arr, (size_t)n, sizeof(uint64_t), signed_keys ? rift_cmp_i64 : rift_cmp_u64);
    return;
  }
  uint64_t *src = arr, *dst = tmp;
  int passes = 0;
  for (int shift = 0; shift < 64; shift += 8) {
    if (((span >> shift) & 0xFFULL) == 0 && (span >> shift) == 0) break;
    size_t count[256];
    memset(count, 0, sizeof(count));
    for (int64_t i = 0; i < n; i++) {
      uint64_t k = (src[i] ^ sign_flip) - min_k;
      count[(k >> shift) & 0xFF]++;
    }
    bool trivial = false;
    for (int b = 0; b < 256; b++) {
      if (count[b] == (size_t)n) { trivial = true; break; }
    }
    if (trivial) continue;
    size_t sum = 0;
    for (int b = 0; b < 256; b++) {
      size_t c = count[b];
      count[b] = sum;
      sum += c;
    }
    for (int64_t i = 0; i < n; i++) {
      uint64_t v = src[i];
      uint64_t k = (v ^ sign_flip) - min_k;
      dst[count[(k >> shift) & 0xFF]++] = v;
    }
    uint64_t *sw = src; src = dst; dst = sw;
    passes++;
  }
  if (passes & 1) {
    memcpy(arr, src, (size_t)n * sizeof(uint64_t));
  }
  free(tmp);
}

static RiftVal rift_list_sort(RiftVal v, bool unsigned_int) {
  RiftList *l = (v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL;
  if (!l || l->len < 2) return v;
  l = rift_list_unique(l, l->kind);
  switch (l->kind) {
    case LK_INT:
      if (l->len >= 256) {
        rift_radix_sort_u64((uint64_t *)l->data, l->len, !unsigned_int);
      } else {
        qsort(l->data, (size_t)l->len, sizeof(uint64_t), unsigned_int ? rift_cmp_u64 : rift_cmp_i64);
      }
      break;
    case LK_F64:
      qsort(l->data, (size_t)l->len, sizeof(double), rift_cmp_f64);
      break;
    case LK_BOOL:
    case LK_U8: {
      size_t cnt[256];
      memset(cnt, 0, sizeof(cnt));
      uint8_t *d = (uint8_t *)l->data;
      for (int64_t i = 0; i < l->len; i++) cnt[d[i]]++;
      int64_t pos = 0;
      for (int b = 0; b < 256; b++) {
        if (cnt[b] > 0) {
          memset(d + pos, b, cnt[b]);
          pos += (int64_t)cnt[b];
        }
      }
      break;
    }
    case LK_VAL:
      qsort(l->data, (size_t)l->len, sizeof(RiftVal), rift_cmp_val_order);
      break;
    default:
      break;
  }
  return rift_val_list(l);
}

static RiftBytes *rift_bytes_alloc(int64_t cap) {
  RiftBytes *b = (RiftBytes *)malloc(sizeof(RiftBytes));
  if (!b) rift_trap("out of memory");
  b->rc = 1;
  b->len = 0;
  b->cap = cap > 0 ? cap : 4;
  b->data = (uint8_t *)malloc((size_t)b->cap);
  if (!b->data) rift_trap("out of memory");
  return b;
}

static RiftVal rift_bytes_from_slice(const uint8_t *src, int64_t len) {
  RiftBytes *b = rift_bytes_alloc(len > 0 ? len : 4);
  b->len = len;
  if (len > 0) memcpy(b->data, src, (size_t)len);
  return rift_val_bytes(b);
}

static inline int64_t rift_bytes_len(RiftVal v) {
  RiftBytes *b = (v.tag == RK_BYTES) ? (RiftBytes *)v.data.p : NULL;
  return b ? b->len : 0;
}

static inline const uint8_t *rift_bytes_ptr(RiftVal v) {
  static const uint8_t empty = 0;
  RiftBytes *b = (v.tag == RK_BYTES) ? (RiftBytes *)v.data.p : NULL;
  return (b && b->data) ? b->data : &empty;
}

static inline int64_t rift_bytes_span(RiftVal v, const uint8_t **at) {
  *at = rift_bytes_ptr(v);
  return rift_bytes_len(v);
}

static inline uint8_t rift_bytes_get(RiftVal v, int64_t idx) {
  RiftBytes *b = (v.tag == RK_BYTES) ? (RiftBytes *)v.data.p : NULL;
  if (!b || idx < 0 || idx >= b->len) rift_trap("bytes index out of range");
  return b->data[idx];
}

/* Append a positive number of equal bytes. Keep the original capacity
   growth policy even when a loop becomes a single fill. */
static __attribute__((noinline)) RiftVal rift_bytes_repeat(RiftVal v, uint8_t byte, int64_t count) {
  RiftBytes *b = v.tag == RK_BYTES ? (RiftBytes *)v.data.p : NULL;
  int64_t len = b ? b->len : 0;
  if (count <= 0 || count > INT64_MAX - len || (uint64_t)(len + count) > SIZE_MAX)
    rift_trap("out of memory");
  int64_t needed = len + count;
  int64_t cap = b ? b->cap : 4;
  while (cap < needed) {
    if (cap > INT64_MAX / 2 || (uint64_t)cap > SIZE_MAX / 2) {
      cap = needed;
      break;
    }
    cap = cap < 4 ? 4 : cap * 2;
  }
  if (!b || rift_count(b) != 1) {
    RiftBytes *copy = rift_bytes_alloc(cap);
    if (len) memcpy(copy->data, b->data, (size_t)len);
    if (b) rift_drop(v);
    b = copy;
  } else if (cap != b->cap) {
    uint8_t *data = (uint8_t *)realloc(b->data, (size_t)cap);
    if (!data) rift_trap("out of memory");
    b->data = data;
    b->cap = cap;
  }
  memset(b->data + len, byte, (size_t)count);
  b->len = needed;
  return rift_val_bytes(b);
}

static inline RiftVal rift_bytes_push(RiftVal v, uint8_t byte) {
  RiftBytes *b = (RiftBytes *)v.data.p;
  if (__builtin_expect(v.tag == RK_BYTES && b != NULL && rift_count(b) == 1 && b->len < b->cap, 1)) {
    b->data[b->len++] = byte;
    return v;
  }
  return rift_bytes_repeat(v, byte, 1);
}

static RiftVal rift_bytes_slice(RiftVal v, int64_t start, int64_t end) {
  RiftBytes *b = (v.tag == RK_BYTES) ? (RiftBytes *)v.data.p : NULL;
  int64_t len = b ? b->len : 0;
  if (start < 0 || start > end || end > len) rift_trap("bytes_slice out of range");
  int64_t n = end - start;
  return rift_bytes_from_slice(n > 0 ? b->data + start : NULL, n);
}

static RiftVal rift_bytes_push_int(RiftVal v, uint64_t val, int width, bool big) {
  for (int i = 0; i < width; i++) {
    int shift = big ? (width - 1 - i) * 8 : i * 8;
    v = rift_bytes_push(v, (uint8_t)((val >> shift) & 0xFF));
  }
  return v;
}

static RiftVal rift_bytes_push_u16(RiftVal v, int64_t val, bool big) {
  if (__builtin_expect(val < 0 || val > 65535, 0)) rift_trap("bytes_push_u16 out of range");
  return rift_bytes_push_int(v, (uint64_t)val, 2, big);
}

static RiftVal rift_hex_of_bytes(RiftVal v) {
  static const char hex[] = "0123456789abcdef";
  RiftBytes *b = (v.tag == RK_BYTES) ? (RiftBytes *)v.data.p : NULL;
  int64_t len = b ? b->len : 0;
  RiftText *t = rift_text_alloc_in(NULL, (size_t)len * 2);
  for (int64_t i = 0; i < len; i++) {
    uint8_t c = b->data[i];
    t->data[i * 2] = hex[c >> 4];
    t->data[i * 2 + 1] = hex[c & 0x0F];
  }
  RiftVal out;
  out.tag = RK_TEXT;
  out.vtag = 1;
  out.data.p = t;
  return out;
}

static inline uint64_t rift_bytes_read(RiftVal v, int64_t at, int64_t width, bool big) {
  RiftBytes *b = (v.tag == RK_BYTES) ? (RiftBytes *)v.data.p : NULL;
  if (__builtin_expect(!b || at < 0 || b->len < width || at > b->len - width, 0)) rift_trap("bytes read out of range");
  uint64_t acc = 0;
  if (big) {
    for (int64_t i = 0; i < width; i++) acc = (acc << 8) | (uint64_t)b->data[at + i];
  } else {
    for (int64_t i = 0; i < width; i++) acc |= ((uint64_t)b->data[at + i]) << (8 * i);
  }
  return acc;
}

static __attribute__((noinline)) RiftRecord *rift_record_clone(RiftRecord *r) {
  RiftRecord *n = (RiftRecord *)malloc(sizeof(RiftRecord) + (size_t)r->len * sizeof(RiftVal));
  if (!n) rift_trap("out of memory");
  n->rc = 1;
  n->len = r->len;
  for (int64_t i = 0; i < r->len; i++) n->fields[i] = rift_dup(r->fields[i]);
  rift_drop(((RiftVal){ .tag = RK_RECORD, .data.p = r }));
  return n;
}

static inline RiftRecord *rift_record_unique(RiftRecord *r) {
  if (__builtin_expect(rift_count(r) == 1, 1)) return r;
  return rift_record_clone(r);
}

static RiftVal rift_take_field(RiftVal *rec_slot, uint16_t idx) {
  RiftRecord *r = (RiftRecord *)rec_slot->data.p;
  if (rift_count(r) == 1) {
    RiftVal f = r->fields[idx];
    r->fields[idx] = rift_val_unit();
    return f;
  }
  return rift_dup(r->fields[idx]);
}

/* The record at an index of a list of records, to write numbers into. The list
   and the record have one owner each after it. */
static inline RiftRecord *rift_list_own_record(RiftVal *list, int64_t idx) {
  RiftList *l = (RiftList *)list->data.p;
  if (list->tag != RK_LIST || !l || (uint64_t)idx >= (uint64_t)l->len) rift_trap("list index out of range");
  l = rift_list_unique(l, LK_VAL);
  list->data.p = l;
  RiftVal *element = (RiftVal *)l->data + idx;
  RiftRecord *r = rift_record_unique((RiftRecord *)element->data.p);
  element->data.p = r;
  return r;
}

/* Map keys and fields are often short, and a call of memcmp costs more than
   their comparison. The two loads of a length can overlap. */
static inline bool rift_same_bytes(const void *a, const void *b, size_t n) {
  const char *x = (const char *)a, *y = (const char *)b;
  if (n > 16) return memcmp(x, y, n) == 0;
  if (n >= 8) {
    uint64_t p, q, r, s;
    memcpy(&p, x, 8); memcpy(&q, y, 8);
    memcpy(&r, x + n - 8, 8); memcpy(&s, y + n - 8, 8);
    return ((p ^ q) | (r ^ s)) == 0;
  }
  if (n >= 4) {
    uint32_t p, q, r, s;
    memcpy(&p, x, 4); memcpy(&q, y, 4);
    memcpy(&r, x + n - 4, 4); memcpy(&s, y + n - 4, 4);
    return ((p ^ q) | (r ^ s)) == 0;
  }
  for (size_t i = 0; i < n; i++) if (x[i] != y[i]) return false;
  return true;
}

typedef struct { RiftVal a, b; } RiftPair;

/* Pairs of values that are still to compare. */
typedef struct {
  RiftPair *pairs;
  size_t len, cap;
} RiftPairs;

static __attribute__((noinline)) void rift_compare_later(RiftPairs *later, RiftVal a, RiftVal b) {
  if (later->len == later->cap) {
    size_t cap = later->cap ? later->cap * 2 : 16;
    RiftPair *pairs = realloc(later->pairs, cap * sizeof(RiftPair));
    if (!pairs) rift_trap("out of memory");
    later->pairs = pairs;
    later->cap = cap;
  }
  later->pairs[later->len++] = (RiftPair){ a, b };
}

static int64_t rift_map_find(RiftMap *m, RiftVal key, uint64_t h);
static __attribute__((noinline)) bool rift_containers_eq(RiftVal a, RiftVal b, int depth, RiftPairs *later);

/* A container is compared by its parts also with itself: a NaN in it is not equal. */
static inline bool rift_eq_at(RiftVal a, RiftVal b, int depth, RiftPairs *later) {
  if (a.tag != b.tag) return false;
  switch (a.tag) {
    case RK_UNIT: return true;
    case RK_BOOL: return a.data.u == b.data.u;
    case RK_INT: return a.data.i == b.data.i;
    case RK_F64: return a.data.f == b.data.f;
    case RK_TEXT: {
      if (a.vtag && b.vtag && a.data.p == b.data.p) return true;
      size_t la = rift_text_byte_len(a), lb = rift_text_byte_len(b);
      if (la != lb) return false;
      return rift_same_bytes(rift_text_str(a), rift_text_str(b), la);
    }
    default: return rift_containers_eq(a, b, depth, later);
  }
}

static bool rift_fields_eq(const RiftVal *a, const RiftVal *b, int64_t n, int depth, RiftPairs *later) {
  for (int64_t i = 0; i < n; i++) if (!rift_eq_at(a[i], b[i], depth, later)) return false;
  return true;
}

static bool rift_lists_eq(RiftVal a, RiftVal b, int depth, RiftPairs *later) {
  RiftList *la = (RiftList *)a.data.p, *lb = (RiftList *)b.data.p;
  int64_t na = la ? la->len : 0, nb = lb ? lb->len : 0;
  if (na != nb) return false;
  if (na == 0) return true;
  if (la->kind != lb->kind) {
    for (int64_t i = 0; i < na; i++) {
      if (!rift_eq_at(rift_list_borrow_val(a, i), rift_list_borrow_val(b, i), depth, later)) return false;
    }
    return true;
  }
  if (la->kind == LK_VAL) return rift_fields_eq((RiftVal *)la->data, (RiftVal *)lb->data, na, depth, later);
  if (la->kind == LK_F64) {
    const double *x = (const double *)la->data, *y = (const double *)lb->data;
    for (int64_t i = 0; i < na; i++) if (x[i] != y[i]) return false;
    return true;
  }
  return memcmp(la->data, lb->data, (size_t)na * rift_list_elem_size(la->kind)) == 0;
}

/* The same keys with equal values, in any order. */
static bool rift_maps_eq(RiftMap *a, RiftMap *b, int depth, RiftPairs *later) {
  int64_t na = a ? a->len : 0, nb = b ? b->len : 0;
  if (na != nb) return false;
  if (na == 0) return true;
  for (int64_t i = 0; i < a->entries_len; i++) {
    const RiftMapEntry *e = &a->entries[i];
    if (!e->used) continue;
    int64_t at = rift_map_find(b, e->key, e->hash);
    if (at < 0 || !rift_eq_at(e->val, b->entries[at].val, depth, later)) return false;
  }
  return true;
}

static __attribute__((noinline)) bool rift_containers_eq(RiftVal a, RiftVal b, int depth, RiftPairs *later) {
  if (depth == RIFT_VALUE_DEPTH) {
    rift_compare_later(later, a, b);
    return true;
  }
  depth++;
  switch (a.tag) {
    case RK_RECORD: {
      RiftRecord *ra = (RiftRecord *)a.data.p, *rb = (RiftRecord *)b.data.p;
      if (!ra || !rb) return ra == rb;
      return ra->len == rb->len && rift_fields_eq(ra->fields, rb->fields, ra->len, depth, later);
    }
    case RK_VARIANT: {
      RiftVariant *va = (RiftVariant *)a.data.p, *vb = (RiftVariant *)b.data.p;
      if (a.vtag != b.vtag) return false;
      if (!va || !vb) return va == vb;
      return va->len == vb->len && rift_fields_eq(va->fields, vb->fields, va->len, depth, later);
    }
    case RK_LIST: return rift_lists_eq(a, b, depth, later);
    case RK_BYTES: {
      RiftBytes *ba = (RiftBytes *)a.data.p, *bb = (RiftBytes *)b.data.p;
      int64_t na = ba ? ba->len : 0, nb = bb ? bb->len : 0;
      return na == nb && (na == 0 || memcmp(ba->data, bb->data, (size_t)na) == 0);
    }
    case RK_MAP: return rift_maps_eq((RiftMap *)a.data.p, (RiftMap *)b.data.p, depth, later);
    default: return a.data.p == b.data.p;
  }
}

static __attribute__((noinline)) bool rift_containers_same(RiftVal a, RiftVal b) {
  RiftPairs later = { NULL, 0, 0 };
  bool same = rift_containers_eq(a, b, 0, &later);
  while (same && later.len) {
    RiftPair pair = later.pairs[--later.len];
    same = rift_containers_eq(pair.a, pair.b, 0, &later);
  }
  free(later.pairs);
  return same;
}

static bool rift_val_eq(RiftVal a, RiftVal b) {
  if (a.tag == b.tag && a.tag > RK_TEXT) return rift_containers_same(a, b);
  return rift_eq_at(a, b, 0, NULL);
}

static bool rift_list_contains(RiftVal v, RiftVal needle) {
  RiftList *l = (v.tag == RK_LIST) ? (RiftList *)v.data.p : NULL;
  if (!l) return false;
  for (int64_t i = 0; i < l->len; i++) {
    if (rift_val_eq(rift_list_borrow_val(v, i), needle)) return true;
  }
  return false;
}

static int rift_cmp_text_or_bytes(RiftVal a, RiftVal b) {
  if (a.tag == RK_BYTES && b.tag == RK_BYTES) {
    RiftBytes *ba = (RiftBytes *)a.data.p, *bb = (RiftBytes *)b.data.p;
    int64_t la = ba ? ba->len : 0, lb = bb ? bb->len : 0;
    int64_t m = la < lb ? la : lb;
    int c = m > 0 ? memcmp(ba->data, bb->data, (size_t)m) : 0;
    if (c != 0) return c;
    return (la > lb) - (la < lb);
  }
  const char *sa = rift_text_str(a), *sb = rift_text_str(b);
  size_t la = rift_text_byte_len(a), lb = rift_text_byte_len(b);
  size_t m = la < lb ? la : lb;
  int c = m > 0 ? memcmp(sa, sb, m) : 0;
  if (c != 0) return c;
  return (la > lb) - (la < lb);
}

/* A span borrows bytes from a text held by the caller. It never
   occupies a RiftVal and need not end in a zero byte. */
typedef struct { const char *data; size_t len; } RiftSpan;

static inline RiftSpan rift_span(RiftVal text) {
  return (RiftSpan){ rift_text_str(text), rift_text_byte_len(text) };
}

/* Map keys can come from untrusted input, so they are hashed with SipHash-1-3
   under a key that each process takes from the operating system, as in the
   interpreter (src/hash.rs). No one who does not know the key can choose keys
   that share a slot. A map gives its entries in insertion order, so the hash
   changes no output. */
typedef struct { uint64_t v0, v1, v2, v3; } RiftSip;

/* The state after the key. main sets it before the program runs. */
static RiftSip rift_sip_start;

static void rift_hash_key(uint64_t k0, uint64_t k1) {
  rift_sip_start = (RiftSip){ k0 ^ 0x736f6d6570736575ULL, k1 ^ 0x646f72616e646f6dULL,
                              k0 ^ 0x6c7967656e657261ULL, k1 ^ 0x7465646279746573ULL };
}

static inline uint64_t rift_rotl(uint64_t x, int n) { return (x << n) | (x >> (64 - n)); }

static inline RiftSip rift_sip_round(RiftSip s) {
  s.v0 += s.v1; s.v1 = rift_rotl(s.v1, 13) ^ s.v0; s.v0 = rift_rotl(s.v0, 32);
  s.v2 += s.v3; s.v3 = rift_rotl(s.v3, 16) ^ s.v2;
  s.v0 += s.v3; s.v3 = rift_rotl(s.v3, 21) ^ s.v0;
  s.v2 += s.v1; s.v1 = rift_rotl(s.v1, 17) ^ s.v2; s.v2 = rift_rotl(s.v2, 32);
  return s;
}

static inline RiftSip rift_sip_word(RiftSip s, uint64_t word) {
  s.v3 ^= word;
  s = rift_sip_round(s);
  s.v0 ^= word;
  return s;
}

static inline uint64_t rift_sip_end(RiftSip s) {
  s.v2 ^= 0xff;
  s = rift_sip_round(rift_sip_round(rift_sip_round(s)));
  return s.v0 ^ s.v1 ^ s.v2 ^ s.v3;
}

static inline uint64_t rift_load64(const char *p) { uint64_t w; memcpy(&w, p, 8); return w; }

/* The last word holds the bytes after the last whole word, and the length in
   its top byte. Its loads can overlap, and stay inside the text. */
static inline uint64_t rift_hash_text(RiftSpan text) {
  const char *p = text.data;
  size_t len = text.len, rest = len & 7;
  RiftSip s = rift_sip_start;
  uint64_t last = 0;
  if (len >= 8) {
    for (const char *end = p + (len - rest); p < end; p += 8) s = rift_sip_word(s, rift_load64(p));
    if (rest) last = rift_load64(p + rest - 8) >> (64 - 8 * rest);
  } else if (rest >= 4) {
    uint32_t lo, hi;
    memcpy(&lo, p, 4);
    memcpy(&hi, p + rest - 4, 4);
    last = lo | (uint64_t)hi << (8 * (rest - 4));
  } else if (rest) {
    last = (uint64_t)(uint8_t)p[0] | (uint64_t)(uint8_t)p[rest / 2] << (8 * (rest / 2)) |
           (uint64_t)(uint8_t)p[rest - 1] << (8 * (rest - 1));
  }
  return rift_sip_end(rift_sip_word(s, last | (uint64_t)len << 56));
}

/* The hash of the 8 bytes of `x`. */
static inline uint64_t rift_hash_word(uint64_t x) {
  return rift_sip_end(rift_sip_word(rift_sip_word(rift_sip_start, x), 8ULL << 56));
}

static uint64_t rift_hash_val(RiftVal k) {
  switch (k.tag) {
    case RK_TEXT: return rift_hash_text(rift_span(k));
    case RK_BYTES: {
      RiftBytes *b = (RiftBytes *)k.data.p;
      return rift_hash_text(b ? (RiftSpan){ (const char *)b->data, (size_t)b->len } : (RiftSpan){ "", 0 });
    }
    default: return rift_hash_word(k.data.u);
  }
}

/* A tag is the top 7 bits of the hash, or one of these two. */
#define RIFT_TAG_EMPTY UINT64_C(0xff)
#define RIFT_TAG_GAP UINT64_C(0x80)
#define RIFT_TAGS(tag) ((tag) * UINT64_C(0x0101010101010101))

static inline uint64_t rift_tag(uint64_t hash) { return hash >> 57; }

/* These give the high bit of each byte that matches. rift_tags_equal can also
   mark a byte above one that matches, so the caller compares the hash. */
static inline uint64_t rift_tags_equal(uint64_t tags, uint64_t tag) {
  uint64_t x = tags ^ RIFT_TAGS(tag);
  return (x - RIFT_TAGS(1)) & ~x & RIFT_TAGS(0x80);
}
static inline uint64_t rift_tags_empty(uint64_t tags) { return tags & (tags << 1) & RIFT_TAGS(0x80); }
static inline uint64_t rift_tags_free(uint64_t tags) { return tags & RIFT_TAGS(0x80); }

static inline void rift_group_set(RiftMapGroup *g, int slot, uint64_t tag) {
  g->tags = (g->tags & ~(UINT64_C(0xff) << (8 * slot))) | tag << (8 * slot);
}

/* The groups that a hash can be in, in order. At most half the slots hold an
   entry or a gap, so a walk comes to an empty slot. */
typedef struct { uint64_t group, step; } RiftWalk;
static inline RiftWalk rift_walk(const RiftMap *m, uint64_t hash) {
  return (RiftWalk){ hash & (uint64_t)(m->groups_cap - 1), 0 };
}
static inline RiftWalk rift_walk_next(const RiftMap *m, RiftWalk w) {
  w.step++;
  w.group = (w.group + w.step) & (uint64_t)(m->groups_cap - 1);
  return w;
}

static RiftMap *rift_map_alloc_in(RiftRegion **pool, int64_t entries) {
  RiftMap *m = (RiftMap *)rift_region_alloc(pool, sizeof(RiftMap));
  if (!m) rift_trap("out of memory");
  *m = (RiftMap){ .rc = 1, .entries_cap = entries };
  if (entries > 0) {
    m->entries = rift_region_alloc(pool, (size_t)entries * sizeof(RiftMapEntry));
    if (!m->entries) rift_trap("out of memory");
  }
  return m;
}

static RiftVal rift_map_empty(void) {
  return rift_val_map(rift_map_alloc_in(NULL, 0));
}

/* Gives entry `at`, which is not in the index, a slot. */
static inline void rift_map_index(RiftMap *m, uint64_t hash, uint32_t at) {
  RiftWalk w = rift_walk(m, hash);
  uint64_t open;
  while (!(open = rift_tags_free(m->groups[w.group].tags))) w = rift_walk_next(m, w);
  int slot = __builtin_ctzll(open) / 8;
  rift_group_set(&m->groups[w.group], slot, rift_tag(hash));
  m->groups[w.group].at[slot] = at;
}

/* Drops the unused entries and makes an index of `groups` groups. */
static void rift_map_rebuild(RiftRegion **pool, RiftMap *m, int64_t groups) {
  if (m->len < m->entries_len) {
    int64_t kept = 0;
    for (int64_t i = 0; i < m->entries_len; i++) {
      if (m->entries[i].used) m->entries[kept++] = m->entries[i];
    }
    m->entries_len = kept;
  }
  if (groups == 0) return;
  if (groups != m->groups_cap) {
    if (!pool) free(m->groups);
    m->groups = rift_region_alloc(pool, (size_t)groups * sizeof(RiftMapGroup));
    if (!m->groups) rift_trap("out of memory");
    m->groups_cap = groups;
  }
  for (int64_t i = 0; i < groups; i++) m->groups[i].tags = RIFT_TAGS(RIFT_TAG_EMPTY);
  for (int64_t i = 0; i < m->entries_len; i++) rift_map_index(m, m->entries[i].hash, (uint32_t)i);
}

/* Makes room for one more entry. */
static void rift_map_reserve(RiftRegion **pool, RiftMap *m) {
  if (m->groups_cap == 0) {
    if (m->entries_len == RIFT_MAP_SMALL) rift_map_rebuild(pool, m, m->len > RIFT_MAP_SMALL / 2 ? 4 : 0);
  } else if (m->entries_len == m->groups_cap * 4) {
    /* Half the slots are taken. Keep the size when half of those are gaps. */
    rift_map_rebuild(pool, m, m->len > m->groups_cap * 2 ? m->groups_cap * 2 : m->groups_cap);
  }
  if (m->entries_len == m->entries_cap) {
    int64_t cap = m->entries_cap < 4 ? 4 : m->entries_cap * 2;
    if (m->entries_len >= INT64_C(0xffffffff)) rift_trap("out of memory");
    m->entries = rift_region_resize(pool, m->entries, (size_t)m->entries_len * sizeof(RiftMapEntry),
                                    (size_t)cap * sizeof(RiftMapEntry));
    if (!m->entries) rift_trap("out of memory");
    m->entries_cap = cap;
  }
}

static __attribute__((noinline)) RiftMap *rift_map_unique_slow(RiftMap *m) {
  if (!m) return rift_map_alloc_in(NULL, 0);
  RiftMap *n = rift_map_alloc_in(NULL, m->entries_cap);
  n->len = m->len;
  n->entries_len = m->entries_len;
  for (int64_t i = 0; i < m->entries_len; i++) {
    n->entries[i] = m->entries[i];
    if (n->entries[i].used) {
      n->entries[i].key = rift_dup(n->entries[i].key);
      n->entries[i].val = rift_dup(n->entries[i].val);
    }
  }
  if (m->groups_cap > 0) {
    size_t size = (size_t)m->groups_cap * sizeof(RiftMapGroup);
    n->groups_cap = m->groups_cap;
    n->groups = malloc(size);
    if (!n->groups) rift_trap("out of memory");
    memcpy(n->groups, m->groups, size);
  }
  rift_drop(rift_val_map(m));
  return n;
}

static inline RiftMap *rift_map_unique(RiftMap *m) {
  if (__builtin_expect(m != NULL && rift_count(m) == 1, 1)) return m;
  return rift_map_unique_slow(m);
}

static inline bool rift_entry_is(const RiftMapEntry *e, RiftVal key, uint64_t h, const RiftSpan *text) {
  if (e->hash != h || !e->used) return false;
  if (!text) return rift_val_eq(e->key, key);
  return rift_text_byte_len(e->key) == text->len && rift_same_bytes(rift_text_str(e->key), text->data, text->len);
}

/* The number of the entry with `key`, or with the bytes of `text` when it is
   given, or -1. */
static inline int64_t rift_map_probe(RiftMap *m, RiftVal key, uint64_t h, const RiftSpan *text) {
  if (!m || m->len == 0) return -1;
  if (m->groups_cap == 0) {
    for (int64_t i = 0; i < m->entries_len; i++) {
      if (rift_entry_is(&m->entries[i], key, h, text)) return i;
    }
    return -1;
  }
  for (RiftWalk w = rift_walk(m, h);; w = rift_walk_next(m, w)) {
    const RiftMapGroup *g = &m->groups[w.group];
    for (uint64_t hits = rift_tags_equal(g->tags, rift_tag(h)); hits; hits &= hits - 1) {
      int64_t at = g->at[__builtin_ctzll(hits) / 8];
      if (rift_entry_is(&m->entries[at], key, h, text)) return at;
    }
    if (rift_tags_empty(g->tags)) return -1;
  }
}

static int64_t rift_map_find(RiftMap *m, RiftVal key, uint64_t h) {
  return rift_map_probe(m, key, h, NULL);
}

static __attribute__((noinline)) bool rift_entry_has(const RiftMapEntry *e, RiftVal key) {
  return e->used && rift_val_eq(e->key, key);
}

/* `position` when that entry has `key`, or -1. A loop over the keys of a map looks for
   each key where it got it, so the two are most often one text. */
static inline int64_t rift_map_near(RiftVal mv, RiftVal key, int64_t position) {
  RiftMap *m = mv.data.p;
  if (!m || (uint64_t)position >= (uint64_t)m->entries_len) return -1;
  const RiftMapEntry *e = &m->entries[position];
  bool one_text = e->used && key.tag == RK_TEXT && e->key.tag == RK_TEXT &&
                  key.vtag && e->key.vtag && e->key.data.p == key.data.p;
  return one_text || rift_entry_has(e, key) ? position : -1;
}

static inline uint64_t rift_hash_near(RiftVal mv, RiftVal key, int64_t position) {
  int64_t at = rift_map_near(mv, key, position);
  return at >= 0 ? ((RiftMap *)mv.data.p)->entries[at].hash : rift_hash_val(key);
}

/* The key slot can hold the source text until the lookup. On a hit the
   subsequent write keeps the existing key. Only a miss needs a copy. */
static inline int64_t rift_map_span_key(RiftVal mv, RiftSpan text, uint64_t h, RiftVal *key) {
  int64_t idx = rift_map_probe(mv.data.p, rift_val_unit(), h, &text);
  RiftVal owned = idx < 0 ? rift_text_new(text.data, text.len) : rift_val_unit();
  rift_drop(*key);
  *key = owned;
  return idx;
}

static inline int64_t rift_map_size(RiftVal mv) {
  RiftMap *m = (mv.tag == RK_MAP) ? (RiftMap *)mv.data.p : NULL;
  return m ? m->len : 0;
}

/* In the functions below `h` is the hash of `key`. */
static bool rift_map_has(RiftVal mv, RiftVal key, uint64_t h) {
  RiftMap *m = (mv.tag == RK_MAP) ? (RiftMap *)mv.data.p : NULL;
  if (!m || m->len == 0) return false;
  return rift_map_find(m, key, h) >= 0;
}

static inline RiftVal rift_map_found(RiftVal mv, int64_t idx) {
  if (idx < 0) return rift_val_variant_unit(1);
  return rift_val_some(rift_dup(((RiftMap *)mv.data.p)->entries[idx].val));
}

/* The entry of `key`, which can be entry `position`. */
static inline int64_t rift_map_find_near(RiftVal mv, RiftVal key, uint64_t h, int64_t position) {
  int64_t at = rift_map_near(mv, key, position);
  return at >= 0 ? at : rift_map_find(mv.data.p, key, h);
}

/* The same without a hash, which only a key that is elsewhere needs. */
static inline int64_t rift_map_seek_near(RiftVal mv, RiftVal key, int64_t position) {
  int64_t at = rift_map_near(mv, key, position);
  return at >= 0 ? at : rift_map_find(mv.data.p, key, rift_hash_val(key));
}

static RiftVal rift_map_get(RiftVal mv, RiftVal key, uint64_t h) {
  RiftMap *m = (mv.tag == RK_MAP) ? (RiftMap *)mv.data.p : NULL;
  if (!m || m->len == 0) return rift_val_variant_unit(1);
  return rift_map_found(mv, rift_map_find(m, key, h));
}

static inline RiftVal rift_map_lookup(RiftVal mv, int64_t idx, RiftVal def) {
  if (idx < 0) return def;
  rift_drop(def);
  return rift_dup(((RiftMap *)mv.data.p)->entries[idx].val);
}

static RiftVal rift_map_get_or(RiftVal mv, RiftVal key, uint64_t h, RiftVal def) {
  RiftMap *m = (mv.tag == RK_MAP) ? (RiftMap *)mv.data.p : NULL;
  if (!m || !m->len) return def;
  return rift_map_lookup(mv, rift_map_find(m, key, h), def);
}

/* Adds a key that is not in the map m, which has one owner. */
static RiftVal rift_map_insert_in(RiftRegion **pool, RiftMap *m, RiftVal key, uint64_t h, RiftVal val) {
  rift_map_reserve(pool, m);
  int64_t at = m->entries_len++;
  m->entries[at] = (RiftMapEntry){ .key = key, .val = val, .hash = h, .used = 1 };
  m->len++;
  if (m->groups_cap > 0) rift_map_index(m, h, (uint32_t)at);
  return rift_val_map(m);
}

static RiftVal rift_map_set_in(RiftRegion **pool, RiftVal mv, RiftVal key, uint64_t h, RiftVal val) {
  RiftMap *m = rift_map_unique((mv.tag == RK_MAP) ? (RiftMap *)mv.data.p : NULL);
  int64_t at = rift_map_find(m, key, h);
  if (at < 0) return rift_map_insert_in(pool, m, key, h, val);
  if (!pool) { rift_drop(key); rift_drop(m->entries[at].val); }
  m->entries[at].val = val;
  return rift_val_map(m);
}

static RiftVal rift_map_set(RiftVal mv, RiftVal key, uint64_t h, RiftVal val) {
  return rift_map_set_in(NULL, mv, key, h, val);
}

/* rift_map_set of a key that a lookup found at entry idx, or did not find when idx is -1. */
static inline RiftVal rift_map_replace(RiftVal mv, RiftVal key, uint64_t h, RiftVal val, int64_t idx) {
  /* rift_map_unique copies entries in order and preserves their indices. */
  RiftMap *m = rift_map_unique(mv.data.p);
  if (idx < 0) return rift_map_insert_in(NULL, m, key, h, val);
  rift_drop(key);
  rift_drop(m->entries[idx].val);
  m->entries[idx].val = val;
  return rift_val_map(m);
}

/* Only records of scalar fields reach these functions. Read through the
   map until the last field read. Test both owners before changing a field. */
static inline const RiftVal *rift_map_read_fields(RiftVal mv, int64_t idx, const RiftVal *defaults) {
  RiftMap *m = mv.data.p;
  if (idx < 0) return defaults;
  return ((RiftRecord *)m->entries[idx].val.data.p)->fields;
}

static inline RiftVal rift_map_set_fields(RiftVal mv, RiftVal key, uint64_t h, int64_t idx, const RiftVal *fields, size_t n) {
  RiftMap *m = mv.data.p;
  if (idx >= 0 && rift_count(m) == 1) {
    RiftRecord *old = m->entries[idx].val.data.p;
    if (rift_count(old) == 1) {
      memcpy(old->fields, fields, n * sizeof(RiftVal));
      rift_drop(key);
      return mv;
    }
  }
  RiftRecord *fresh = malloc(sizeof(RiftRecord) + n * sizeof(RiftVal));
  if (!fresh) rift_trap("out of memory");
  fresh->rc = 1;
  fresh->len = n;
  memcpy(fresh->fields, fields, n * sizeof(RiftVal));
  RiftVal value = { .tag = RK_RECORD, .vtag = 0, .data.p = fresh };
  return rift_map_replace(mv, key, h, value, idx);
}

/* Removes entry at, whose key has the hash h. Nothing when at is -1. */
static RiftVal rift_map_remove_at(RiftVal mv, uint64_t h, int64_t at) {
  if (at < 0) return mv;
  RiftMap *m = rift_map_unique((RiftMap *)mv.data.p);
  m->entries[at].used = 0;
  m->len--;
  rift_drop(m->entries[at].key);
  rift_drop(m->entries[at].val);
  if (m->groups_cap == 0) return rift_val_map(m);
  for (RiftWalk w = rift_walk(m, h);; w = rift_walk_next(m, w)) {
    RiftMapGroup *g = &m->groups[w.group];
    for (uint64_t hits = rift_tags_equal(g->tags, rift_tag(h)); hits; hits &= hits - 1) {
      int slot = __builtin_ctzll(hits) / 8;
      if (g->at[slot] != (uint32_t)at || (g->tags >> (8 * slot) & 0xff) != rift_tag(h)) continue;
      /* A walk goes past this group only when it has no empty slot. */
      rift_group_set(g, slot, rift_tags_empty(g->tags) ? RIFT_TAG_EMPTY : RIFT_TAG_GAP);
      return rift_val_map(m);
    }
  }
}

static RiftVal rift_map_remove(RiftVal mv, RiftVal key, uint64_t h) {
  return rift_map_remove_at(mv, h, rift_map_find(mv.data.p, key, h));
}

static RiftVal rift_map_keys(RiftVal mv) {
  RiftMap *m = (mv.tag == RK_MAP) ? (RiftMap *)mv.data.p : NULL;
  RiftVal out = rift_val_list(rift_list_alloc(LK_EMPTY, 0));
  if (!m) return out;
  for (int64_t i = 0; i < m->entries_len; i++) {
    if (m->entries[i].used) out = rift_list_push_val(out, rift_dup(m->entries[i].key));
  }
  return out;
}

/* Whether no value of the type of v holds a handle, by its tag and those of its fields. */
static bool rift_is_plain(RiftVal v) {
  switch (v.tag) {
    case RK_UNIT: case RK_BOOL: case RK_INT: case RK_F64: case RK_TEXT: case RK_BYTES: return true;
    default: return false;
  }
}

static bool rift_holds_no_handle(RiftVal v) {
  if (v.tag != RK_RECORD) return rift_is_plain(v);
  RiftRecord *r = (RiftRecord *)v.data.p;
  for (int64_t i = 0; i < r->len; i++) if (!rift_is_plain(r->fields[i])) return false;
  return true;
}

/* The map that a loop over the keys or the values of mv reads: mv, or a copy of its
   entries, with no value when the loop reads the keys, when a removed entry is among
   them. A loop over the keys must not keep a value alive that may hold a handle. */
static RiftVal rift_map_listed(RiftVal mv, bool values) {
  RiftMap *m = (RiftMap *)mv.data.p;
  if (m && m->len == m->entries_len
      && (values || m->len == 0 || rift_holds_no_handle(m->entries[0].val))) return rift_dup(mv);
  RiftMap *n = rift_map_alloc_in(NULL, m ? m->len : 0);
  for (int64_t i = 0; m && i < m->entries_len; i++) {
    if (!m->entries[i].used) continue;
    RiftMapEntry *e = &n->entries[n->entries_len++];
    e->hash = m->entries[i].hash;
    e->key = rift_dup(m->entries[i].key);
    e->val = values ? rift_dup(m->entries[i].val) : rift_val_unit();
    e->used = 1;
  }
  n->len = n->entries_len;
  return rift_val_map(n);
}

/* Entry i of a map that rift_map_listed gave. */
static inline RiftMapEntry *rift_map_entry(RiftVal mv, int64_t i) {
  RiftMap *m = (RiftMap *)mv.data.p;
  if ((uint64_t)i >= (uint64_t)m->entries_len) rift_trap("list index out of range");
  return &m->entries[i];
}

static RiftVal rift_map_values(RiftVal mv) {
  RiftMap *m = (mv.tag == RK_MAP) ? (RiftMap *)mv.data.p : NULL;
  RiftVal out = rift_val_list(rift_list_alloc(LK_EMPTY, 0));
  if (!m) return out;
  for (int64_t i = 0; i < m->entries_len; i++) {
    if (m->entries[i].used) out = rift_list_push_val(out, rift_dup(m->entries[i].val));
  }
  return out;
}

/* Takes the value of entry idx out of the map, or gives def when idx is -1. */
static inline RiftVal rift_map_take_found(RiftVal *map_slot, int64_t idx, RiftVal def) {
  if (idx < 0) return def;
  RiftMap *m = rift_map_unique((RiftMap *)map_slot->data.p);
  map_slot->data.p = m;
  RiftVal v = m->entries[idx].val;
  m->entries[idx].val = rift_val_unit();
  rift_drop(def);
  return v;
}

static RiftVal rift_map_take_at(RiftVal *map_slot, RiftVal key, uint64_t h, RiftVal def) {
  return rift_map_take_found(map_slot, rift_map_find(map_slot->data.p, key, h), def);
}

/* Write the decimal digits backwards into the end of a 32-byte buffer. */
static inline size_t rift_i64_start(char buf[32], int64_t x) {
  size_t pos = 32;
  uint64_t u = x < 0 ? (uint64_t)(-(x + 1)) + 1ULL : (uint64_t)x;
  do {
    buf[--pos] = (char)('0' + (u % 10));
    u /= 10;
  } while (u != 0);
  if (x < 0) buf[--pos] = '-';
  return pos;
}

static RiftVal rift_text_of_int(int64_t x) {
  char buf[32];
  size_t start = rift_i64_start(buf, x);
  return rift_text_new(buf + start, sizeof(buf) - start);
}

static RiftVal rift_text_of_f64(double x) {
  char buf[64];
  size_t len = rift_format_f64(x, buf, true);
  return rift_text_new(buf, len);
}

static RiftVal rift_text_of_f64_fixed(double x, int64_t decimals) {
  if (decimals < 0 || decimals > 17) rift_trap("decimals out of range");
  if (isnan(x)) return rift_text_new("NaN", 3);
  if (isinf(x)) {
    return signbit(x) ? rift_text_new("-inf", 4) : rift_text_new("inf", 3);
  }
  char stack_buf[96];
  char *heap_buf = NULL;
  char *buf = stack_buf;
  int n = snprintf(stack_buf, sizeof(stack_buf), "%.*f", (int)decimals, x);
  if (n < 0) rift_trap("failed to format float");
  size_t len = (size_t)n;
  if (len >= sizeof(stack_buf)) {
    heap_buf = (char *)malloc(len + 1);
    if (!heap_buf) rift_trap("out of memory");
    int n2 = snprintf(heap_buf, len + 1, "%.*f", (int)decimals, x);
    if (n2 < 0 || (size_t)n2 > len) {
      free(heap_buf);
      rift_trap("failed to format float");
    }
    buf = heap_buf;
    len = (size_t)n2;
  }
  bool all_zero = true;
  for (size_t i = 0; i < len; i++) {
    char c = buf[i];
    if (c != '-' && c != '0' && c != '.') {
      all_zero = false;
      break;
    }
  }
  const char *start = (all_zero && len > 0 && buf[0] == '-') ? buf + 1 : buf;
  size_t out_len = (size_t)((buf + len) - start);
  RiftVal res = rift_text_new(start, out_len);
  if (heap_buf) free(heap_buf);
  return res;
}

static RiftVal rift_concat(RiftVal a, RiftVal b) {
  const char *sa = rift_text_str(a), *sb = rift_text_str(b);
  size_t la = rift_text_byte_len(a), lb = rift_text_byte_len(b);
  RiftText *t = rift_text_alloc_in(NULL, la + lb);
  if (la > 0) memcpy(t->data, sa, la);
  if (lb > 0) memcpy(t->data + la, sb, lb);
  RiftVal v;
  v.tag = RK_TEXT;
  v.vtag = 1;
  v.data.p = t;
  return v;
}

/* The allocation for a text that rift_append makes: size rounded up to one of
   eight sizes between two powers of two. A text with vtag 2 has this room, so
   texts of near lengths have one size and the next append fits in place. */
static size_t rift_text_room(size_t size) {
  size_t step = 16;
  while (size / step >= 16) step *= 2;
  return (size + step - 1) & ~(step - 1);
}

/* a followed by b. a is dropped next and read by nothing before, so its text
   grows in its own allocation when nothing else holds it. A unit is left. */
static RiftVal rift_append(RiftVal *a, RiftVal b) {
  RiftText *t = a->vtag ? (RiftText *)a->data.p : NULL;
  if (!t || rift_count(t) != 1) return rift_concat(*a, b);
  size_t la = t->len, lb = rift_text_byte_len(b);
  if (lb > SIZE_MAX / 2 - sizeof(RiftText) - RIFT_TEXT_END - la) rift_trap("out of memory");
  size_t room = rift_text_room(sizeof(RiftText) + la + lb + RIFT_TEXT_END);
  if (a->vtag != 2 || room != rift_text_room(sizeof(RiftText) + la + RIFT_TEXT_END)) {
    t = (RiftText *)realloc(t, room);
    if (!t) rift_trap("out of memory");
  }
  if (lb > 0) memcpy(t->data + la, rift_text_str(b), lb);
  rift_text_end(t, la + lb);
  *a = rift_val_unit();
  return (RiftVal){ .tag = RK_TEXT, .vtag = 2, .data.p = t };
}

static RiftVal rift_concat3(RiftVal a, RiftVal b, RiftVal c) {
  size_t x = rift_text_byte_len(a), y = rift_text_byte_len(b), z = rift_text_byte_len(c);
  size_t room = SIZE_MAX - sizeof(RiftText) - RIFT_TEXT_END;
  if (x > room || y > room - x || z > room - x - y) rift_trap("out of memory");
  RiftText *t = rift_text_alloc_in(NULL, x + y + z);
  memcpy(t->data, rift_text_str(a), x);
  memcpy(t->data + x, rift_text_str(b), y);
  memcpy(t->data + x + y, rift_text_str(c), z);
  RiftVal v;
  v.tag = RK_TEXT;
  v.vtag = 1;
  v.data.p = t;
  return v;
}

static bool rift_ascii_bytes(const char *s, size_t len) {
  for (; len >= 32; s += 32, len -= 32) {
    uint64_t w[4];
    memcpy(w, s, 32);
    if ((w[0] | w[1] | w[2] | w[3]) & 0x8080808080808080u) return false;
  }
  uint8_t bits = 0;
  for (size_t i = 0; i < len; i++) bits |= (uint8_t)s[i];
  return bits < 0x80;
}

/* Whether each byte is a character, so that a position is an offset. A longer
   text is read once: its answer stays after its end, until rift_append writes
   more. Two threads can find it at once, and both write the same. */
static bool rift_text_ascii(RiftVal v) {
  if (!v.vtag && (v.literal & 1)) return true;
  size_t len = rift_text_byte_len(v);
  if (!v.vtag || len < 32) return rift_ascii_bytes(rift_text_str(v), len);
  char *known = &((RiftText *)v.data.p)->data[len + 1];
  char kind = __atomic_load_n(known, __ATOMIC_RELAXED);
  if (kind == RIFT_TEXT_NEW) {
    kind = rift_ascii_bytes(rift_text_str(v), len) ? RIFT_TEXT_ASCII : RIFT_TEXT_WIDE;
    __atomic_store_n(known, kind, __ATOMIC_RELAXED);
  }
  return kind == RIFT_TEXT_ASCII;
}

static int64_t rift_count_characters(const uint8_t *s, size_t len) {
  int64_t count = 0;
  for (size_t i = 0; i < len; i++) count += (s[i] & 0xC0) != 0x80;
  return count;
}

static int64_t rift_text_length(RiftVal a) {
  size_t len = rift_text_byte_len(a);
  if (rift_text_ascii(a)) return (int64_t)len;
  return rift_count_characters((const uint8_t *)rift_text_str(a), len);
}

/* Keep one prefix table per split or replacement. Most searches finish
   without a table. The caller releases back after its final search. */
typedef struct {
  const char *data;
  size_t len;
  size_t *back;
} RiftNeedle;

static size_t rift_search_long(const char *h, size_t len, RiftNeedle *needle, size_t start) {
  const char *p = needle->data;
  size_t n = needle->len;
  /* Knuth-Morris-Pratt. back[i] is the length of the longest proper
     prefix of p[0..i] that is also a suffix, with i inclusive. */
  if (!needle->back) {
    if (n > SIZE_MAX / sizeof(size_t)) rift_trap("out of memory");
    needle->back = malloc(n * sizeof(size_t));
    if (!needle->back) rift_trap("out of memory");
    needle->back[0] = 0;
    for (size_t i = 1, q = 0; i < n; i++) {
      while (q && p[i] != p[q]) q = needle->back[q - 1];
      if (p[i] == p[q]) ++q;
      needle->back[i] = q;
    }
  }
  for (size_t i = start, q = 0; i < len; i++) {
    while (q && h[i] != p[q]) q = needle->back[q - 1];
    if (h[i] == p[q]) ++q;
    if (q == n) return i + 1 - n;
  }
  return SIZE_MAX;
}

/* A candidate can cost the full pattern length. For long patterns
   allow about four full comparisons plus eight bytes per position
   scanned. Then finish the remaining range in linear time. The charge
   stays below half the input length plus one eighth of the pattern. */
static inline bool rift_search_check(const char *s, size_t len, RiftNeedle *needle,
                                     size_t at, size_t *charge, size_t *result) {
  size_t n = needle->len;
  if (n > 64) {
    if (*charge > (at + n) / 2) {
      *result = rift_search_long(s, len, needle, at);
      return true;
    }
    *charge += n / 8;
  }
  if (memcmp(s + at, needle->data, n)) return false;
  *result = at;
  return true;
}

#ifdef __aarch64__
/* Marks the places among 16 where three bytes of the pattern are right. */
static inline uint8x16_t rift_search_mask(const char *s, size_t p1, size_t p2, size_t p3,
                                          uint8x16_t v1, uint8x16_t v2, uint8x16_t v3) {
  uint8x16_t m = vandq_u8(vceqq_u8(vld1q_u8((const uint8_t *)(s + p1)), v1),
                          vceqq_u8(vld1q_u8((const uint8_t *)(s + p2)), v2));
  return vandq_u8(m, vceqq_u8(vld1q_u8((const uint8_t *)(s + p3)), v3));
}

/* Compares the pattern at each place that `found` marks among the 16 from `at`
   on. Out of line, so that the loop that finds no place stays short. */
static __attribute__((noinline)) bool rift_search_hits(const char *s, size_t len, RiftNeedle *needle, size_t at,
                                                       uint8x16_t found, size_t *charge, size_t *result) {
  /* Four bits for each place. */
  uint64_t hits = vget_lane_u64(vreinterpret_u64_u8(vshrn_n_u16(vreinterpretq_u16_u8(found), 4)), 0);
  while (hits != 0) {
    size_t k = (size_t)__builtin_ctzll(hits) / 4;
    if (rift_search_check(s, len, needle, at + k, charge, result)) return true;
    hits &= ~(UINT64_C(15) << (4 * k));
  }
  return false;
}
#endif

static size_t rift_search_next(const char *sh, size_t lh, RiftNeedle *needle) {
  const char *sn = needle->data;
  size_t ln = needle->len;
  if (ln == 0) return 0;
  if (ln > lh) return SIZE_MAX;
  if (ln == 1) {
    const char *hit = memchr(sh, (unsigned char)sn[0], lh);
    return hit ? (size_t)(hit - sh) : SIZE_MAX;
  }
  size_t max_start = lh - ln, i = 0;
  if (ln == 2) {
    /* Nearby pairs are common in short rows. */
    for (; i < 8 && i <= max_start; i++) {
      if (sh[i] == sn[0] && sh[i + 1] == sn[1]) return i;
    }
  }
  /* Prefer inner bytes near the end. Many fields have the same
     delimiters. Include the last byte for short or periodic suffixes. */
  size_t p1 = ln - 2;
  size_t p2 = ln > 2 ? ln - 3 : 0;
  size_t p3 = ln >= 5 && sn[ln - 4] != sn[p1] ? ln - 4 : ln - 1;
  if (ln > 64) {
    p1 = 0;
    p2 = ln / 2;
    p3 = ln - 1;
  }
  size_t charge = 0, result;
  if (sn[p1] == sn[p2] && sn[p2] == sn[p3]) {
    p2 = ln - 2;
    while (p2 && sn[p2] == sn[p1]) --p2;
  }
#ifdef __aarch64__
  if (i + 16 <= max_start + 1) {
    uint8x16_t v1 = vdupq_n_u8((uint8_t)sn[p1]);
    uint8x16_t v2 = vdupq_n_u8((uint8_t)sn[p2]);
    uint8x16_t v3 = vdupq_n_u8((uint8_t)sn[p3]);
    unsigned quiet = 0;
    while (i + 16 <= max_start + 1) {
      if (quiet >= 4) {
        /* No place was found in a while: look at 64 with one branch. */
        while (i + 64 <= max_start + 1) {
          uint8x16_t any = vorrq_u8(
              vorrq_u8(rift_search_mask(sh + i, p1, p2, p3, v1, v2, v3),
                       rift_search_mask(sh + i + 16, p1, p2, p3, v1, v2, v3)),
              vorrq_u8(rift_search_mask(sh + i + 32, p1, p2, p3, v1, v2, v3),
                       rift_search_mask(sh + i + 48, p1, p2, p3, v1, v2, v3)));
          if (vmaxvq_u8(any) != 0) break;
          i += 64;
        }
        quiet = 0;
        if (i + 16 > max_start + 1) break;
      }
      uint8x16_t m = rift_search_mask(sh + i, p1, p2, p3, v1, v2, v3);
      if (vmaxvq_u8(m) == 0) quiet++;
      else if (rift_search_hits(sh, lh, needle, i, m, &charge, &result)) return result;
      i += 16;
    }
  }
#elif defined(RIFT_HAS_SSE2)
  if (i + 16 <= max_start + 1) {
    __m128i v1 = _mm_set1_epi8(sn[p1]);
    __m128i v2 = _mm_set1_epi8(sn[p2]);
    __m128i v3 = _mm_set1_epi8(sn[p3]);
    while (i + 16 <= max_start + 1) {
      __m128i m = _mm_and_si128(
          _mm_cmpeq_epi8(_mm_loadu_si128((const __m128i *)(sh + i + p1)), v1),
          _mm_cmpeq_epi8(_mm_loadu_si128((const __m128i *)(sh + i + p2)), v2));
      m = _mm_and_si128(
          m, _mm_cmpeq_epi8(_mm_loadu_si128((const __m128i *)(sh + i + p3)), v3));
      unsigned mask = (unsigned)_mm_movemask_epi8(m);
      while (mask) {
#if defined(_MSC_VER) && !defined(__clang__)
        unsigned long bit = 0;
        _BitScanForward(&bit, mask);
        size_t k = (size_t)bit;
#else
        size_t k = (size_t)__builtin_ctz(mask);
#endif
        if (rift_search_check(sh, lh, needle, i + k, &charge, &result)) return result;
        mask &= mask - 1;
      }
      i += 16;
    }
  }
#endif
  for (; i <= max_start; i++) {
    if (sh[i + p1] == sn[p1] && sh[i + p2] == sn[p2] && sh[i + p3] == sn[p3] &&
        rift_search_check(sh, lh, needle, i, &charge, &result)) return result;
  }
  return SIZE_MAX;
}

static size_t rift_search_scan(const char *sh, size_t lh, const char *sn, size_t ln) {
  RiftNeedle needle = {sn, ln, NULL};
  size_t at = rift_search_next(sh, lh, &needle);
  if (needle.back) free(needle.back);
  return at;
}

static bool rift_text_contains(RiftVal hay, RiftVal needle) {
  return rift_search_scan(rift_text_str(hay), rift_text_byte_len(hay),
                          rift_text_str(needle), rift_text_byte_len(needle)) != SIZE_MAX;
}

/* One index per C frame. The compiler invalidates it whenever the
   source variable is defined again. It holds offsets, never text data.
   See src/search/repeated.rs for the corresponding native search. */
typedef struct {
  struct { uint32_t head, count; } buckets[65536];
  uint32_t next[];
} RiftSearchIndex;

typedef struct {
  const RiftVal *source;
  size_t scanned;
  RiftSearchIndex *index;
} RiftSearch;

static void rift_search_reset(RiftSearch *s) {
  free(s->index);
  *s = (RiftSearch){0};
}

static uint16_t rift_search_bucket(const char *p) {
  uint64_t word = 0;
  for (unsigned i = 0; i < 6; ++i) word |= (uint64_t)(unsigned char)p[i] << (8 * i);
  return (uint16_t)((word * UINT64_C(0x9e3779b97f4a7c15)) >> 48);
}

/* Absolute byte position of the first match at or after start. */
static size_t rift_search_lookup(RiftSearch *s, const RiftVal *source, RiftVal needle, size_t start) {
  size_t len = rift_text_byte_len(*source), n = rift_text_byte_len(needle);
  const char *h = rift_text_str(*source), *p = rift_text_str(needle);
  if (!s || len < 256 * 1024 || len > 16 * 1024 * 1024 || n < 9 || n > 256 || len - start < n)
    goto scan;
  if (s->source != source) {
    rift_search_reset(s);
    s->source = source;
  }
  if (!s->index) {
    size_t at = rift_search_scan(h + start, len - start, p, n);
    s->scanned += at == SIZE_MAX ? len - start : at;
    if (s->scanned >= 24 * len) {
      s->scanned = 0;
      /* The length cap bounds the allocation and all sample numbers. */
      size_t count = (len - 6) / 4 + 1;
      RiftSearchIndex *idx = calloc(1, sizeof(*idx) + count * sizeof(uint32_t));
      if (idx) {
        for (size_t i = count; i != 0; --i) {
          uint16_t k = rift_search_bucket(h + (i - 1) * 4);
          idx->next[i - 1] = idx->buckets[k].head;
          idx->buckets[k].head = (uint32_t)i;
          idx->buckets[k].count++;
        }
        s->index = idx;
      }
    }
    return at == SIZE_MAX ? SIZE_MAX : at + start;
  }

  const RiftSearchIndex *idx = s->index;
  size_t best = SIZE_MAX, budget = (len - start) / (4 * n);
  if (budget > 4096) budget = 4096;
  /* For each possible alignment use the least frequent six-byte
     sample. A match must include that sample at an indexed position. */
  for (size_t r = 0; r < 4; ++r) {
    size_t offset = r;
    uint16_t k = rift_search_bucket(p + r);
    for (size_t i = r + 4; i + 6 <= n; i += 4) {
      uint16_t other = rift_search_bucket(p + i);
      if (idx->buckets[other].count < idx->buckets[k].count) {
        offset = i;
        k = other;
      }
    }
    for (uint32_t link = idx->buckets[k].head; link; link = idx->next[link - 1]) {
      if (!budget) goto scan;
      --budget;
      size_t pos = (link - 1) * 4;
      if (pos < offset + start) continue;
      size_t at = pos - offset;
      if (at >= best || at > len - n) break;
      if (!memcmp(h + at, p, n)) {
        best = at;
        if (at == start) return at;
        break;
      }
    }
  }
  return best;

scan: {
    size_t at = rift_search_scan(h + start, len - start, p, n);
    return at == SIZE_MAX ? SIZE_MAX : at + start;
  }
}

static bool rift_text_starts_with(RiftVal s, RiftVal pref) {
  size_t ls = rift_text_byte_len(s), lp = rift_text_byte_len(pref);
  if (lp > ls) return false;
  return lp == 0 || memcmp(rift_text_str(s), rift_text_str(pref), lp) == 0;
}

static bool rift_text_ends_with(RiftVal s, RiftVal suf) {
  size_t ls = rift_text_byte_len(s), lu = rift_text_byte_len(suf);
  if (lu > ls) return false;
  return lu == 0 || memcmp(rift_text_str(s) + (ls - lu), rift_text_str(suf), lu) == 0;
}

static RiftVal rift_text_join(RiftVal parts_v, RiftVal sep_v) {
  RiftList *l = (parts_v.tag == RK_LIST) ? (RiftList *)parts_v.data.p : NULL;
  if (!l || l->len == 0) return rift_val_text_lit("");
  if (l->len == 1) return rift_dup(((RiftVal *)l->data)[0]);
  const char *sep = rift_text_str(sep_v);
  size_t lsep = rift_text_byte_len(sep_v);
  RiftVal *arr = (RiftVal *)l->data;
  size_t total = lsep * (size_t)(l->len - 1);
  for (int64_t i = 0; i < l->len; i++) total += rift_text_byte_len(arr[i]);
  RiftText *t = rift_text_alloc_in(NULL, total);
  char *p = t->data;
  for (int64_t i = 0; i < l->len; i++) {
    if (i > 0 && lsep > 0) {
      memcpy(p, sep, lsep);
      p += lsep;
    }
    size_t li = rift_text_byte_len(arr[i]);
    if (li > 0) {
      memcpy(p, rift_text_str(arr[i]), li);
      p += li;
    }
  }
  RiftVal v;
  v.tag = RK_TEXT;
  v.vtag = 1;
  v.data.p = t;
  return v;
}

/* The places in 64 bytes that hold `sep`, one bit each. */
static inline uint64_t rift_byte_mask(const char *p, unsigned char sep) {
#if defined(__aarch64__)
  static const uint8_t place[16] = { 1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128 };
  const uint8_t *b = (const uint8_t *)p;
  uint8x16_t v = vdupq_n_u8(sep), bit = vld1q_u8(place);
  uint8x16_t lo = vpaddq_u8(vandq_u8(vceqq_u8(vld1q_u8(b), v), bit), vandq_u8(vceqq_u8(vld1q_u8(b + 16), v), bit));
  uint8x16_t hi = vpaddq_u8(vandq_u8(vceqq_u8(vld1q_u8(b + 32), v), bit), vandq_u8(vceqq_u8(vld1q_u8(b + 48), v), bit));
  lo = vpaddq_u8(lo, hi);
  return vgetq_lane_u64(vreinterpretq_u64_u8(vpaddq_u8(lo, lo)), 0);
#elif defined(RIFT_HAS_SSE2)
  uint64_t mask = 0;
  __m128i v = _mm_set1_epi8((char)sep);
  for (int i = 0; i < 4; i++) {
    __m128i same = _mm_cmpeq_epi8(_mm_loadu_si128((const __m128i *)(p + 16 * i)), v);
    mask |= (uint64_t)(uint32_t)_mm_movemask_epi8(same) << (16 * i);
  }
  return mask;
#else
  uint64_t mask = 0;
  for (int i = 0; i < 64; i++) mask |= (uint64_t)((unsigned char)p[i] == sep) << i;
  return mask;
#endif
}

/* A private split finds its fields as the program reads them. The generated
   code keeps the source text alive separately. Field `base + k`, for k below
   `n`, starts at starts[k] and ends before the byte starts[k + 1] - 1.
   The places of a short row fit in the frame, and those of up to
   RIFT_SPLIT_WINDOW fields in one allocation. A longer split holds that many
   at a time, because a program that reads the fields in order does not need
   the places of all of them. The first read of a field before the window finds
   all the places, once, so the work stays linear for reads in any order. */
#define RIFT_SPLIT_WINDOW 512
typedef struct {
  const char *data;
  size_t len, count, base, n;
  size_t next; /* The bytes before this offset are searched. */
  size_t *starts;
  size_t local[5];
  unsigned char sep;
} RiftSplit;

/* Finds where the next fields start: `cap` of them at most, and all that are
   left when `all`. starts[0] is set. */
static inline void rift_split_fill(RiftSplit *v, size_t cap, bool all) {
  size_t *starts = v->starts, n = 0, at = v->next, len = v->len;
  while (len - at >= 64 && n + 64 <= cap) {
    for (uint64_t hits = rift_byte_mask(v->data + at, v->sep); hits; hits &= hits - 1)
      starts[++n] = at + (size_t)__builtin_ctzll(hits) + 1;
    at += 64;
  }
  if (all || len - at < 64) {
    while (n < cap) {
      const char *hit = memchr(v->data + at, v->sep, len - at);
      at = hit ? (size_t)(hit - v->data) + 1 : len;
      /* The text ends where a separator after the last field would be. */
      starts[++n] = hit ? at : len + 1;
      if (!hit) break;
    }
  }
  v->next = at;
  v->n = n;
}

static size_t *rift_split_places(size_t fields) {
  if (fields >= SIZE_MAX / sizeof(size_t)) rift_trap("out of memory");
  size_t *starts = malloc((fields + 1) * sizeof(size_t));
  if (!starts) rift_trap("out of memory");
  starts[0] = 0;
  return starts;
}

static inline void rift_split_init(RiftSplit *v, RiftSpan input, unsigned char sep) {
  *v = (RiftSplit){ .data = input.data, .len = input.len, .sep = sep };
  v->starts = v->local;
  rift_split_fill(v, 4, true);
  if (v->starts[v->n] > v->len) {
    v->count = v->n;
    return;
  }
  size_t count = v->n + 1;
  for (const char *p = v->data + v->next, *end = v->data + v->len; p < end; p++)
    count += (unsigned char)*p == sep;
  bool all = count <= RIFT_SPLIT_WINDOW;
  size_t places = all ? count : RIFT_SPLIT_WINDOW;
  v->starts = rift_split_places(places);
  v->count = count;
  v->next = 0;
  rift_split_fill(v, places, all);
}

static inline void rift_split_free(RiftSplit *v) {
  if (v->starts != v->local) free(v->starts);
}

/* Moves the window to field `i`. */
static __attribute__((noinline)) void rift_split_move(RiftSplit *v, size_t i) {
  if (i >= v->count) rift_trap("list index out of range");
  if (i < v->base) {
    free(v->starts);
    v->starts = rift_split_places(v->count);
    v->base = v->next = 0;
    rift_split_fill(v, v->count, true);
    return;
  }
  while (i - v->base >= v->n) {
    v->starts[0] = v->starts[v->n];
    v->base += v->n;
    rift_split_fill(v, RIFT_SPLIT_WINDOW, false);
  }
}

static inline RiftSpan rift_split_at(RiftSplit *v, int64_t i) {
  if (__builtin_expect((uint64_t)i - v->base >= v->n, 0)) rift_split_move(v, (size_t)i);
  const size_t *at = v->starts + ((size_t)i - v->base);
  return (RiftSpan){ v->data + at[0], at[1] - 1 - at[0] };
}

typedef struct {
  void *slots[4096];
  size_t misses;
} RiftSplitCache;

/* The result list owns every cached field until the split is complete.
   A split has only one kind of field. Compare every byte on a hit. */
static inline RiftVal rift_split_piece(RiftSplitCache *cache, const char *s, size_t n, bool bytes) {
  /* Stop hashing after a long run of distinct values. */
  if (!cache || n > 16 || cache->misses >= 4096) {
    return bytes ? rift_bytes_from_slice((const uint8_t *)s, (int64_t)n) : rift_text_new(s, n);
  }
  uint64_t hash = 0;
  if (n >= 4) {
    uint32_t first, last;
    memcpy(&first, s, 4);
    memcpy(&last, s + n - 4, 4);
    hash = ((uint64_t)first << 32) | last;
  } else {
    memcpy(&hash, s, n);
  }
  size_t slot = (hash * UINT64_C(11400714819323198485)) >> 52;
  if (bytes) {
    RiftBytes *b = cache->slots[slot];
    if (b && (size_t)b->len == n && rift_same_bytes(b->data, s, n)) {
      cache->misses = 0;
      rift_retain(b);
      return rift_val_bytes(b);
    }
  } else {
    RiftText *t = cache->slots[slot];
    if (t && t->len == n && rift_same_bytes(t->data, s, n)) {
      cache->misses = 0;
      rift_retain(t);
      return (RiftVal){ .tag = RK_TEXT, .vtag = 1, .data.p = t };
    }
  }
  RiftVal v = bytes ? rift_bytes_from_slice((const uint8_t *)s, (int64_t)n) : rift_text_new(s, n);
  cache->misses++;
  cache->slots[slot] = v.data.p;
  return v;
}

static inline RiftVal rift_split_values(RiftVal input, const char *s, size_t len,
                                        const char *sep, size_t width, bool bytes) {
  RiftNeedle needle = {sep, width, NULL};
  size_t at = width ? rift_search_next(s, len, &needle) : SIZE_MAX;
  if (at == SIZE_MAX) {
    /* A write to either reference will copy the data first. */
    if (needle.back) free(needle.back);
    RiftList *one = rift_list_alloc(LK_VAL, 1);
    ((RiftVal *)one->data)[one->len++] = rift_dup(input);
    return rift_val_list(one);
  }

  /* Short rows often have only two fields. Count large splits up front
     so the list does not need to copy the fields as it grows. */
  size_t capacity = len < 64 ? 2 : 16;
  if (width == 1 && len >= 65536) {
    capacity = 1;
    for (size_t i = 0; i < len; i++) capacity += s[i] == sep[0];
    if (capacity > SIZE_MAX / sizeof(RiftVal)) rift_trap("out of memory");
  }
  RiftList *out = rift_list_alloc(LK_VAL, (int64_t)capacity);
  RiftSplitCache *cache = len >= 65536 ? calloc(1, sizeof(*cache)) : NULL;
  for (;;) {
    rift_list_grow(out);
    ((RiftVal *)out->data)[out->len++] =
        rift_split_piece(cache, s, at == SIZE_MAX ? len : at, bytes);
    if (at == SIZE_MAX) break;
    s += at + width;
    len -= at + width;
    at = rift_search_next(s, len, &needle);
  }
  if (needle.back) free(needle.back);
  free(cache);
  return rift_val_list(out);
}

static RiftVal rift_text_split(RiftVal s_v, RiftVal sep_v) {
  size_t width = rift_text_byte_len(sep_v);
  if (!width) rift_trap("text_split separator must not be empty");
  return rift_split_values(s_v, rift_text_str(s_v), rift_text_byte_len(s_v),
                           rift_text_str(sep_v), width, false);
}

static RiftVal rift_text_slice(RiftVal s_v, int64_t start, int64_t end) {
  if (start < 0 || start > end) rift_trap("text_slice out of range");
  const uint8_t *s = (const uint8_t *)rift_text_str(s_v);
  size_t blen = rift_text_byte_len(s_v);
  if (rift_text_ascii(s_v)) {
    if ((uint64_t)end > blen) rift_trap("text_slice out of range");
    if (start == 0 && (size_t)end == blen) return rift_dup(s_v);
    size_t len = (size_t)(end - start);
    RiftVal part = rift_text_new((const char *)s + start, len);
    ((RiftText *)part.data.p)->data[len + 1] = RIFT_TEXT_ASCII;
    return part;
  }
  int64_t cp = 0;
  size_t bstart = 0, bend = 0;
  bool got_start = (start == 0), got_end = (end == 0);
  size_t i = 0;
  while (i < blen && !got_end) {
    if ((s[i] & 0xC0) != 0x80) {
      if (cp == start) { bstart = i; got_start = true; }
      if (cp == end) { bend = i; got_end = true; break; }
      cp++;
    }
    i++;
  }
  if (!got_start && cp == start) { bstart = blen; got_start = true; }
  if (!got_end && cp == end) { bend = blen; got_end = true; }
  if (!got_start || !got_end) rift_trap("text_slice out of range");
  return rift_text_new((const char *)(s + bstart), bend - bstart);
}

static RiftVal rift_text_case(RiftVal s_v, bool upper) {
  const char *s = rift_text_str(s_v);
  size_t len = rift_text_byte_len(s_v);
  RiftText *t = rift_text_alloc_in(NULL, len);
  for (size_t i = 0; i < len; i++) {
    unsigned char c = (unsigned char)s[i];
    if (upper && c >= 'a' && c <= 'z') c = (unsigned char)(c - 32);
    else if (!upper && c >= 'A' && c <= 'Z') c = (unsigned char)(c + 32);
    t->data[i] = (char)c;
  }
  RiftVal v;
  v.tag = RK_TEXT;
  v.vtag = 1;
  v.data.p = t;
  return v;
}

static RiftVal rift_program_args(void) {
  int n = rift_argc > 1 ? rift_argc - 1 : 0;
  RiftList *l = rift_list_alloc(LK_VAL, n > 0 ? n : 1);
  l->len = n;
  RiftVal *arr = (RiftVal *)l->data;
  for (int i = 0; i < n; i++) {
#ifdef _WIN32
    /* The code page of the system, not UTF-8. */
    arr[i] = rift_val_text_lit(rift_argv[i + 1]);
#else
    char message[64];
    snprintf(message, sizeof(message), "program argument %d is not UTF-8 text", i + 1);
    arr[i] = rift_text_outside(rift_argv[i + 1], strlen(rift_argv[i + 1]), message);
#endif
  }
  return rift_val_list(l);
}

static RiftVal rift_file_write_bytes(RiftVal path_v, RiftVal data_v) {
  const char *path = rift_text_str(path_v);
  FILE *fp = fopen(path, "wb");
  if (!fp) {
    rift_drop(path_v);
    rift_drop(data_v);
    RiftVariant *vr = (RiftVariant *)malloc(sizeof(RiftVariant) + sizeof(RiftVal));
    if (!vr) rift_trap("out of memory");
    vr->rc = 1; vr->len = 1; vr->fields[0] = rift_val_text_lit("cannot open file for writing");
    RiftVal err = { .tag = RK_VARIANT, .vtag = 1, .data.p = vr };
    return err;
  }
  int64_t len = rift_bytes_len(data_v);
  bool ok = (len == 0) || (fwrite(rift_bytes_ptr(data_v), 1, (size_t)len, fp) == (size_t)len);
  if (fclose(fp) != 0) ok = false;
  rift_drop(path_v);
  rift_drop(data_v);
  if (!ok) {
    RiftVariant *vr = (RiftVariant *)malloc(sizeof(RiftVariant) + sizeof(RiftVal));
    if (!vr) rift_trap("out of memory");
    vr->rc = 1; vr->len = 1; vr->fields[0] = rift_val_text_lit("file write failed");
    RiftVal err = { .tag = RK_VARIANT, .vtag = 1, .data.p = vr };
    return err;
  }
  return rift_val_some(rift_val_unit());
}

static uint64_t rift_c_alloc(int64_t size) {
  if (size <= 0) rift_trap("c_alloc size must be positive");
  /* C code can give this memory back itself. */
  void *p = (calloc)(1, (size_t)size);
  if (!p) rift_trap("c_alloc out of memory");
  return (uint64_t)(uintptr_t)p;
}

static void rift_c_free(uint64_t ptr) {
  if (ptr != 0) free((void *)(uintptr_t)ptr);
}

static uint64_t rift_c_read_u64(uint64_t ptr, int64_t offset) {
  if (ptr == 0) rift_trap("c_read_u64 called with NULL pointer");
  if (offset < 0) rift_trap("c_read_u64 offset must be non-negative");
  uint64_t val = 0;
  memcpy(&val, (const uint8_t *)(uintptr_t)ptr + (size_t)offset, sizeof(uint64_t));
  return val;
}

static void rift_c_write_u64(uint64_t ptr, int64_t offset, uint64_t value) {
  if (ptr == 0) rift_trap("c_write_u64 called with NULL pointer");
  if (offset < 0) rift_trap("c_write_u64 offset must be non-negative");
  memcpy((uint8_t *)(uintptr_t)ptr + (size_t)offset, &value, sizeof(uint64_t));
}

static RiftVal rift_c_read_bytes(uint64_t ptr, int64_t length) {
  if (length < 0) rift_trap("c_read_bytes length must be non-negative");
  if (length == 0) return rift_bytes_from_slice(NULL, 0);
  if (ptr == 0) rift_trap("c_read_bytes called with NULL pointer");
  return rift_bytes_from_slice((const uint8_t *)(uintptr_t)ptr, length);
}

static void rift_c_write_bytes(uint64_t ptr, int64_t offset, RiftVal data_v) {
  if (offset < 0) rift_trap("c_write_bytes offset must be non-negative");
  int64_t len = rift_bytes_len(data_v);
  if (len > 0) {
    if (ptr == 0) rift_trap("c_write_bytes called with NULL pointer");
    memcpy((uint8_t *)(uintptr_t)ptr + (size_t)offset, rift_bytes_ptr(data_v), (size_t)len);
  }
  rift_drop(data_v);
}

static RiftVal rift_c_read_text(uint64_t ptr) {
  if (ptr == 0) return rift_val_variant_unit(1);
  return rift_val_opt_text((const char *)(uintptr_t)ptr, "c_read_text encountered non-UTF-8 bytes");
}

typedef struct {
  char *buf;
  size_t len;
  size_t cap;
} RiftStrBuf;

static void rift_sb_grow(RiftStrBuf *sb, size_t need) {
  if (sb->len + need <= sb->cap) return;
  size_t ncap = sb->cap < 64 ? 64 : sb->cap;
  while (ncap < sb->len + need) ncap *= 2;
  char *nb = (char *)realloc(sb->buf, ncap);
  if (!nb) rift_trap("out of memory");
  sb->buf = nb;
  sb->cap = ncap;
}

static inline void rift_sb_putc(RiftStrBuf *sb, char c) {
  if (__builtin_expect(sb->len + 1 > sb->cap, 0)) rift_sb_grow(sb, 1);
  sb->buf[sb->len++] = c;
}

static inline void rift_sb_putn(RiftStrBuf *sb, const char *s, size_t n) {
  if (n == 0) return;
  if (__builtin_expect(sb->len + n > sb->cap, 0)) rift_sb_grow(sb, n);
  memcpy(sb->buf + sb->len, s, n);
  sb->len += n;
}

static void rift_sb_put_json_str(RiftStrBuf *sb, const char *s, size_t n) {
  static const char hex[] = "0123456789abcdef";
  rift_sb_putc(sb, '"');
  size_t start = 0;
  for (size_t i = 0; i < n; i++) {
    unsigned char c = (unsigned char)s[i];
    if (c == '"' || c == '\\' || c < 0x20) {
      if (i > start) rift_sb_putn(sb, s + start, i - start);
      switch (c) {
        case '"': rift_sb_putn(sb, "\\\"", 2); break;
        case '\\': rift_sb_putn(sb, "\\\\", 2); break;
        case '\b': rift_sb_putn(sb, "\\b", 2); break;
        case '\f': rift_sb_putn(sb, "\\f", 2); break;
        case '\n': rift_sb_putn(sb, "\\n", 2); break;
        case '\r': rift_sb_putn(sb, "\\r", 2); break;
        case '\t': rift_sb_putn(sb, "\\t", 2); break;
        default: {
          char esc[6] = { '\\', 'u', '0', '0', hex[c >> 4], hex[c & 0x0F] };
          rift_sb_putn(sb, esc, 6);
          break;
        }
      }
      start = i + 1;
    }
  }
  if (n > start) rift_sb_putn(sb, s + start, n - start);
  rift_sb_putc(sb, '"');
}

static void rift_sb_put_i64(RiftStrBuf *sb, int64_t x) {
  char tmp[32];
  size_t pos = rift_i64_start(tmp, x);
  rift_sb_putn(sb, tmp + pos, sizeof(tmp) - pos);
}

static inline void rift_json_scalar(RiftStrBuf *sb, uint16_t tag, RiftVal value) {
  switch (tag) {
    case 1:
      if (value.data.u) rift_sb_putn(sb, "true", 4);
      else rift_sb_putn(sb, "false", 5);
      break;
    case 2: rift_sb_put_i64(sb, value.data.i); break;
    case 3: {
      double f = value.data.f;
      if (!isfinite(f)) {
        rift_sb_putn(sb, "null", 4);
      } else {
        char tmp[64];
        size_t n = rift_format_f64(f, tmp, true);
        rift_sb_putn(sb, tmp, n);
      }
      break;
    }
    case 4: {
      RiftVal t = value;
      rift_sb_put_json_str(sb, rift_text_str(t), rift_text_byte_len(t));
      break;
    }
    default: rift_trap("invalid Json scalar");
  }
}

/* An array or an object that is being written: the next item, of `len`. */
typedef struct {
  RiftVal *items;        /* Of an array. */
  RiftMapEntry *entries; /* Of an object. */
  int64_t at, len;
  bool object, any;
} RiftJsonOpen;

/* Writes a value with a stack of its own, so that any depth can be written. */
static void rift_json_write_val(RiftStrBuf *sb, RiftVal v) {
  RiftJsonOpen first[16], *open = first;
  size_t depth = 0, cap = 16;
  for (;;) {
    if (v.tag != RK_VARIANT) rift_trap("expected Json value");
    RiftVariant *vr = (RiftVariant *)v.data.p;
    if (v.vtag == 0) {
      rift_sb_putn(sb, "null", 4);
    } else if (v.vtag <= 4) {
      rift_json_scalar(sb, v.vtag, vr->fields[0]);
    } else {
      RiftJsonOpen next = { 0 };
      if (v.vtag == 5) {
        RiftList *l = (RiftList *)vr->fields[0].data.p;
        rift_sb_putc(sb, '[');
        if (l) next.items = (RiftVal *)l->data, next.len = l->len;
      } else if (v.vtag == 6) {
        RiftMap *m = (RiftMap *)vr->fields[0].data.p;
        rift_sb_putc(sb, '{');
        next.object = true;
        if (m) next.entries = m->entries, next.len = m->entries_len;
      } else {
        rift_trap("invalid Json tag");
      }
      if (depth == cap) {
        RiftJsonOpen *more = malloc(cap * 2 * sizeof(RiftJsonOpen));
        if (!more) rift_trap("out of memory");
        memcpy(more, open, cap * sizeof(RiftJsonOpen));
        if (open != first) free(open);
        open = more;
        cap *= 2;
      }
      open[depth++] = next;
    }
    /* The next value to write, after the end of each array and object without one. */
    for (;;) {
      if (depth == 0) {
        if (open != first) free(open);
        return;
      }
      RiftJsonOpen *o = &open[depth - 1];
      while (o->object && o->at < o->len && !o->entries[o->at].used) o->at++;
      if (o->at < o->len) {
        if (o->any) rift_sb_putc(sb, ',');
        o->any = true;
        if (o->object) {
          RiftVal k = o->entries[o->at].key;
          rift_sb_put_json_str(sb, rift_text_str(k), rift_text_byte_len(k));
          rift_sb_putc(sb, ':');
          v = o->entries[o->at++].val;
        } else {
          v = o->items[o->at++];
        }
        break;
      }
      rift_sb_putc(sb, o->object ? '}' : ']');
      depth--;
    }
  }
}

static RiftVal rift_json_text(RiftVal v) {
  RiftStrBuf sb = { NULL, 0, 0 };
  rift_json_write_val(&sb, v);
  RiftVal out = rift_text_new(sb.buf ? sb.buf : "", sb.len);
  free(sb.buf);
  return out;
}

typedef struct {
  const char *s;
  size_t len;
  size_t pos;
  const char *err; /* What is wrong, or NULL. */
  int64_t err_at;  /* The byte where it is, or -1. */
  RiftRegion **pool;
  RiftText **keys;
} RiftJsonParser;

static inline RiftVal rift_json_variant1(RiftRegion **pool, uint16_t tag, RiftVal f0) {
  RiftVariant *vr = (RiftVariant *)rift_region_alloc(pool, sizeof(RiftVariant) + sizeof(RiftVal));
  if (!vr) rift_trap("out of memory");
  vr->rc = 1;
  vr->len = 1;
  vr->fields[0] = f0;
  RiftVal v;
  v.tag = RK_VARIANT;
  v.vtag = tag;
  v.data.p = vr;
  return v;
}

static inline void rift_jp_ws(RiftJsonParser *p) {
  while (p->pos < p->len) {
    char c = p->s[p->pos];
    if (c == ' ' || c == '\t' || c == '\n' || c == '\r') p->pos++;
    else break;
  }
}

/* Notes an error. The messages are those of `src/json.rs`. */
static RiftVal rift_jp_fail(RiftJsonParser *p, const char *what, int64_t at) {
  p->err = what;
  p->err_at = at;
  return rift_val_unit();
}

static int rift_jp_hex4(RiftJsonParser *p, uint32_t *out) {
  if (p->pos + 4 > p->len) return 0;
  uint32_t v = 0;
  for (int i = 0; i < 4; i++) {
    char c = p->s[p->pos + (size_t)i];
    uint32_t d;
    if (c >= '0' && c <= '9') d = (uint32_t)(c - '0');
    else if (c >= 'a' && c <= 'f') d = (uint32_t)(c - 'a' + 10);
    else if (c >= 'A' && c <= 'F') d = (uint32_t)(c - 'A' + 10);
    else return 0;
    v = (v << 4) | d;
  }
  p->pos += 4;
  *out = v;
  return 1;
}

static void rift_sb_put_utf8(RiftStrBuf *sb, uint32_t cp) {
  char b[4];
  if (cp <= 0x7F) { b[0] = (char)cp; rift_sb_putn(sb, b, 1); }
  else if (cp <= 0x7FF) { b[0] = (char)(0xC0 | (cp >> 6)); b[1] = (char)(0x80 | (cp & 0x3F)); rift_sb_putn(sb, b, 2); }
  else if (cp <= 0xFFFF) { b[0] = (char)(0xE0 | (cp >> 12)); b[1] = (char)(0x80 | ((cp >> 6) & 0x3F)); b[2] = (char)(0x80 | (cp & 0x3F)); rift_sb_putn(sb, b, 3); }
  else { b[0] = (char)(0xF0 | (cp >> 18)); b[1] = (char)(0x80 | ((cp >> 12) & 0x3F)); b[2] = (char)(0x80 | ((cp >> 6) & 0x3F)); b[3] = (char)(0x80 | (cp & 0x3F)); rift_sb_putn(sb, b, 4); }
}

static RiftVal rift_jp_string(RiftJsonParser *p, bool key) {
  p->pos++; /* skip opening quote */
  size_t start = p->pos;
  while (p->pos < p->len) {
    unsigned char c = (unsigned char)p->s[p->pos];
    if (c == '"') {
      size_t len = p->pos++ - start;
      const char *data = p->s + start;
      /* A read-only parse frees all keys together with its region.
         Check the bytes on every hit, including hash collisions. */
      if (key && p->keys) {
        size_t slot = len ? (len + 17 * (unsigned char)data[0]) & 63 : 0;
        RiftText *cached = p->keys[slot];
        if (cached && cached->len == len && !memcmp(cached->data, data, len)) {
          return (RiftVal){ .tag = RK_TEXT, .vtag = 1, .data.p = cached };
        }
        RiftVal value = rift_text_new_in(p->pool, data, len);
        p->keys[slot] = value.data.p;
        return value;
      }
      return rift_text_new_in(p->pool, data, len);
    }
    if (c == '\\') break;
    if (c < 0x20) return rift_jp_fail(p, "a control character must be escaped in a string, at byte", (int64_t)p->pos);
    p->pos++;
  }
  if (p->pos >= p->len) return rift_jp_fail(p, "unterminated string", -1);
  RiftStrBuf sb = { NULL, 0, 0 };
  if (p->pos > start) rift_sb_putn(&sb, p->s + start, p->pos - start);
  while (p->pos < p->len) {
    unsigned char c = (unsigned char)p->s[p->pos++];
    if (c == '"') {
      RiftVal t = rift_text_new_in(p->pool, sb.buf ? sb.buf : "", sb.len);
      free(sb.buf);
      return t;
    }
    if (c < 0x20) { free(sb.buf); return rift_jp_fail(p, "a control character must be escaped in a string, at byte", (int64_t)(p->pos - 1)); }
    if (c != '\\') { rift_sb_putc(&sb, (char)c); continue; }
    if (p->pos >= p->len) break;
    char e = p->s[p->pos++];
    switch (e) {
      case '"': rift_sb_putc(&sb, '"'); break;
      case '\\': rift_sb_putc(&sb, '\\'); break;
      case '/': rift_sb_putc(&sb, '/'); break;
      case 'b': rift_sb_putc(&sb, '\b'); break;
      case 'f': rift_sb_putc(&sb, '\f'); break;
      case 'n': rift_sb_putc(&sb, '\n'); break;
      case 'r': rift_sb_putc(&sb, '\r'); break;
      case 't': rift_sb_putc(&sb, '\t'); break;
      case 'u': {
        uint32_t u1 = 0;
        if (!rift_jp_hex4(p, &u1)) { free(sb.buf); return rift_jp_fail(p, "bad \\u escape", -1); }
        if (u1 >= 0xD800 && u1 <= 0xDBFF) {
          uint32_t u2 = 0;
          if (p->pos + 2 > p->len || p->s[p->pos] != '\\' || p->s[p->pos + 1] != 'u') {
            free(sb.buf);
            return rift_jp_fail(p, "a high surrogate must be followed by a low surrogate", -1);
          }
          p->pos += 2;
          if (!rift_jp_hex4(p, &u2)) { free(sb.buf); return rift_jp_fail(p, "bad \\u escape", -1); }
          if (u2 < 0xDC00 || u2 > 0xDFFF) {
            free(sb.buf);
            return rift_jp_fail(p, "a high surrogate must be followed by a low surrogate", -1);
          }
          u1 = 0x10000 + (((u1 - 0xD800) << 10) | (u2 - 0xDC00));
        } else if (u1 >= 0xDC00 && u1 <= 0xDFFF) {
          free(sb.buf);
          return rift_jp_fail(p, "a low surrogate without a high surrogate", -1);
        }
        rift_sb_put_utf8(&sb, u1);
        break;
      }
      default: free(sb.buf); return rift_jp_fail(p, "bad escape at byte", (int64_t)p->pos);
    }
  }
  free(sb.buf);
  return rift_jp_fail(p, "unterminated string", -1);
}

static RiftVal rift_jp_value(RiftJsonParser *p, int depth);

static RiftVal rift_jp_number(RiftJsonParser *p) {
  size_t start = p->pos;
  bool neg = false;
  if (p->pos < p->len && p->s[p->pos] == '-') { neg = true; p->pos++; }
  if (p->pos >= p->len || p->s[p->pos] < '0' || p->s[p->pos] > '9') {
    return rift_jp_fail(p, "bad number at byte", (int64_t)start);
  }
  uint64_t acc = 0;
  bool overflow = false;
  if (p->s[p->pos] == '0') {
    p->pos++;
  } else {
    while (p->pos < p->len && p->s[p->pos] >= '0' && p->s[p->pos] <= '9') {
      uint64_t d = (uint64_t)(p->s[p->pos++] - '0');
      if (acc > (UINT64_MAX - d) / 10) overflow = true;
      else acc = acc * 10 + d;
    }
  }
  bool is_float = false;
  if (p->pos < p->len && p->s[p->pos] == '.') {
    is_float = true;
    p->pos++;
    if (p->pos >= p->len || p->s[p->pos] < '0' || p->s[p->pos] > '9') {
      return rift_jp_fail(p, "bad number at byte", (int64_t)start);
    }
    while (p->pos < p->len && p->s[p->pos] >= '0' && p->s[p->pos] <= '9') p->pos++;
  }
  if (p->pos < p->len && (p->s[p->pos] == 'e' || p->s[p->pos] == 'E')) {
    is_float = true;
    p->pos++;
    if (p->pos < p->len && (p->s[p->pos] == '+' || p->s[p->pos] == '-')) p->pos++;
    if (p->pos >= p->len || p->s[p->pos] < '0' || p->s[p->pos] > '9') {
      return rift_jp_fail(p, "bad number at byte", (int64_t)start);
    }
    while (p->pos < p->len && p->s[p->pos] >= '0' && p->s[p->pos] <= '9') p->pos++;
  }
  if (!is_float && !overflow) {
    if (!neg && acc <= (uint64_t)INT64_MAX) {
      return rift_json_variant1(p->pool, 2, rift_val_int((int64_t)acc));
    }
    if (neg && acc <= (uint64_t)INT64_MAX + 1ULL) {
      int64_t val = (acc == (uint64_t)INT64_MAX + 1ULL) ? INT64_MIN : -(int64_t)acc;
      return rift_json_variant1(p->pool, 2, rift_val_int(val));
    }
  }
  size_t nlen = p->pos - start;
  char stack_buf[64];
  char *nbuf = nlen < sizeof(stack_buf) ? stack_buf : (char *)malloc(nlen + 1);
  if (!nbuf) rift_trap("out of memory");
  memcpy(nbuf, p->s + start, nlen);
  nbuf[nlen] = '\0';
  double d = strtod(nbuf, NULL);
  if (nbuf != stack_buf) free(nbuf);
  return rift_json_variant1(p->pool, 3, rift_val_f64(d));
}

static RiftVal rift_jp_value(RiftJsonParser *p, int depth) {
  if (depth >= 512) return rift_jp_fail(p, "JSON is nested too deeply", -1);
  rift_jp_ws(p);
  if (p->pos >= p->len) return rift_jp_fail(p, "unexpected end of JSON", -1);
  char c = p->s[p->pos];
  if (c == 'n') {
    if (p->pos + 4 <= p->len && memcmp(p->s + p->pos, "null", 4) == 0) {
      p->pos += 4;
      return rift_val_variant_unit(0);
    }
    return rift_jp_fail(p, "unexpected text at byte", (int64_t)p->pos);
  }
  if (c == 't') {
    if (p->pos + 4 <= p->len && memcmp(p->s + p->pos, "true", 4) == 0) {
      p->pos += 4;
      return rift_json_variant1(p->pool, 1, rift_val_bool(true));
    }
    return rift_jp_fail(p, "unexpected text at byte", (int64_t)p->pos);
  }
  if (c == 'f') {
    if (p->pos + 5 <= p->len && memcmp(p->s + p->pos, "false", 5) == 0) {
      p->pos += 5;
      return rift_json_variant1(p->pool, 1, rift_val_bool(false));
    }
    return rift_jp_fail(p, "unexpected text at byte", (int64_t)p->pos);
  }
  if (c == '"') {
    RiftVal s = rift_jp_string(p, false);
    if (p->err) return rift_val_unit();
    return rift_json_variant1(p->pool, 4, s);
  }
  if (c == '-' || (c >= '0' && c <= '9')) {
    return rift_jp_number(p);
  }
  if (c == '[') {
    p->pos++;
    RiftList *l = rift_list_alloc_in(p->pool, LK_VAL, p->pool ? 2 : 4);
    rift_jp_ws(p);
    if (p->pos < p->len && p->s[p->pos] == ']') {
      p->pos++;
      return rift_json_variant1(p->pool, 5, rift_val_list(l));
    }
    for (;;) {
      RiftVal item = rift_jp_value(p, depth + 1);
      if (p->err) { if (!p->pool) rift_drop(rift_val_list(l)); return rift_val_unit(); }
      if (l->len == l->cap) rift_list_grow_slow(l, p->pool);
      ((RiftVal *)l->data)[l->len++] = item;
      rift_jp_ws(p);
      if (p->pos < p->len && p->s[p->pos] == ',') { p->pos++; continue; }
      if (p->pos < p->len && p->s[p->pos] == ']') { p->pos++; break; }
      if (!p->pool) rift_drop(rift_val_list(l));
      return rift_jp_fail(p, "expected `,` at byte", (int64_t)p->pos);
    }
    return rift_json_variant1(p->pool, 5, rift_val_list(l));
  }
  if (c == '{') {
    p->pos++;
    rift_jp_ws(p);
    if (p->pos < p->len && p->s[p->pos] == '}') {
      p->pos++;
      return rift_json_variant1(p->pool, 6, rift_val_map(rift_map_alloc_in(p->pool, 0)));
    }
    /* Small objects need fewer entries than the usual first rehash. */
    RiftVal m = rift_val_map(rift_map_alloc_in(p->pool, 4));
    for (;;) {
      rift_jp_ws(p);
      if (p->pos >= p->len || p->s[p->pos] != '"') {
        if (!p->pool) rift_drop(m);
        return rift_jp_fail(p, "expected a string at byte", (int64_t)p->pos);
      }
      RiftVal k = rift_jp_string(p, true);
      if (p->err) { if (!p->pool) rift_drop(m); return rift_val_unit(); }
      rift_jp_ws(p);
      if (p->pos >= p->len || p->s[p->pos] != ':') {
        if (!p->pool) { rift_drop(k); rift_drop(m); }
        return rift_jp_fail(p, "expected `:` at byte", (int64_t)p->pos);
      }
      p->pos++;
      RiftVal val = rift_jp_value(p, depth + 1);
      if (p->err) { if (!p->pool) { rift_drop(k); rift_drop(m); } return rift_val_unit(); }
      m = rift_map_set_in(p->pool, m, k, rift_hash_val(k), val);
      rift_jp_ws(p);
      if (p->pos < p->len && p->s[p->pos] == ',') { p->pos++; continue; }
      if (p->pos < p->len && p->s[p->pos] == '}') { p->pos++; break; }
      if (!p->pool) rift_drop(m);
      return rift_jp_fail(p, "expected `,` at byte", (int64_t)p->pos);
    }
    return rift_json_variant1(p->pool, 6, m);
  }
  return rift_jp_fail(p, "unexpected text at byte", (int64_t)p->pos);
}

static RiftVal rift_json_parse_in(RiftRegion **pool, RiftVal text_v) {
  RiftJsonParser p;
  RiftText *keys[64];
  if (pool) memset(keys, 0, sizeof(keys));
  p.keys = pool ? keys : NULL;
  p.pool = pool;
  p.s = rift_text_str(text_v);
  p.len = rift_text_byte_len(text_v);
  p.pos = 0;
  p.err = NULL;
  RiftVal val = rift_jp_value(&p, 0);
  if (!p.err) {
    rift_jp_ws(&p);
    if (p.pos != p.len) {
      if (!pool) rift_drop(val);
      rift_jp_fail(&p, "unexpected text at byte", (int64_t)p.pos);
    }
  }
  if (p.err) {
    char msg[128];
    int size = p.err_at < 0
      ? snprintf(msg, sizeof(msg), "invalid JSON: %s", p.err)
      : snprintf(msg, sizeof(msg), "invalid JSON: %s %" PRId64, p.err, p.err_at);
    return rift_json_variant1(pool, 1, rift_text_new_in(pool, msg, (size_t)size));
  }
  return rift_json_variant1(pool, 0, val);
}

static RiftVal rift_json_parse(RiftVal text_v) {
  return rift_json_parse_in(NULL, text_v);
}

static inline int64_t rift_int_of_f64(double d) {
  if (isnan(d) || d < -9223372036854775808.0 || d >= 9223372036854775808.0) {
    rift_trap("float does not fit in I64");
  }
  return (int64_t)d;
}

static RiftVal rift_f64_of_text(RiftVal v) {
  const char *s = rift_text_str(v);
  size_t len = rift_text_byte_len(v);
  if (len == 0 || memchr(s, '\0', len) != NULL) return rift_val_variant_unit(1);
  char c0 = s[0];
  if (c0 == ' ' || c0 == '\t' || c0 == '\n' || c0 == '\r' || c0 == '\v' || c0 == '\f') {
    return rift_val_variant_unit(1);
  }
  const char *p = (c0 == '+' || c0 == '-') ? s + 1 : s;
  if (p[0] == '0' && (p[1] == 'x' || p[1] == 'X')) return rift_val_variant_unit(1);
  if (memchr(s, '(', len) != NULL) return rift_val_variant_unit(1);
  char *end = NULL;
  double x = strtod(s, &end);
  if (end != s + len) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_f64(x));
}

/* --- Dense F64 Array kernels (Plan 105) ------------------------------------------------ */

static inline int64_t rift_arr_i64_at(const RiftList *l, int64_t i) {
  if (l->kind == LK_INT) return ((const int64_t *)l->data)[i];
  if (l->kind == LK_VAL) return ((const RiftVal *)l->data)[i].data.i;
  if (l->kind == LK_BOOL || l->kind == LK_U8) return (int64_t)((const uint8_t *)l->data)[i];
  return 0;
}

static inline double rift_arr_f64_at(const RiftList *l, int64_t i) {
  if (l->kind == LK_F64) return ((const double *)l->data)[i];
  if (l->kind == LK_VAL) return ((const RiftVal *)l->data)[i].data.f;
  return 0.0;
}

static const double *rift_arr_f64_slice(const RiftList *l, double **tmp_out) {
  *tmp_out = NULL;
  if (!l || l->len == 0) return NULL;
  if (l->kind == LK_F64) return (const double *)l->data;
  double *buf = (double *)malloc((size_t)l->len * sizeof(double));
  if (!buf) rift_trap("out of memory");
  for (int64_t i = 0; i < l->len; i++) buf[i] = rift_arr_f64_at(l, i);
  *tmp_out = buf;
  return buf;
}

static inline RiftVal rift_record_pair(RiftVal first, RiftVal second) {
  RiftRecord *r = (RiftRecord *)malloc(sizeof(RiftRecord) + 2 * sizeof(RiftVal));
  if (!r) rift_trap("out of memory");
  r->rc = 1;
  r->len = 2;
  r->fields[0] = first;
  r->fields[1] = second;
  RiftVal v;
  v.tag = RK_RECORD;
  v.vtag = 0;
  v.data.p = r;
  return v;
}

static RiftList *rift_arr_make_shape_list(const int64_t *dims, int64_t rank) {
  RiftList *s = rift_list_alloc(LK_INT, rank);
  s->len = rank;
  if (rank > 0) memcpy(s->data, dims, (size_t)rank * sizeof(int64_t));
  return s;
}

static inline RiftVal rift_arr_make(const int64_t *dims, int64_t rank, RiftList *data) {
  return rift_record_pair(rift_val_list(rift_arr_make_shape_list(dims, rank)), rift_val_list(data));
}

static inline RiftRecord *rift_record_pairord(RiftVal a) {
  if (a.tag != RK_RECORD || !a.data.p) rift_trap("expected Array");
  RiftRecord *r = (RiftRecord *)a.data.p;
  if (r->len != 2) rift_trap("expected Array");
  return r;
}

static inline void rift_arr_parts(RiftVal a, const RiftList **shape_out, const RiftList **data_out) {
  RiftRecord *r = rift_record_pairord(a);
  *shape_out = (r->fields[0].tag == RK_LIST) ? (const RiftList *)r->fields[0].data.p : NULL;
  *data_out = (r->fields[1].tag == RK_LIST) ? (const RiftList *)r->fields[1].data.p : NULL;
}

static int64_t rift_arr_validate_shape(const char *op, RiftVal shape_v, int64_t *stack_buf, int64_t **heap_out, int64_t *rank_out) {
  const RiftList *l = (shape_v.tag == RK_LIST) ? (const RiftList *)shape_v.data.p : NULL;
  int64_t rank = l ? l->len : 0;
  if (rank == 0) {
    char msg[128];
    snprintf(msg, sizeof(msg), "%s: shape must have at least one axis", op);
    rift_trap(msg);
  }
  int64_t *dims = stack_buf;
  *heap_out = NULL;
  if (rank > 16) {
    dims = (int64_t *)malloc((size_t)rank * sizeof(int64_t));
    if (!dims) rift_trap("out of memory");
    *heap_out = dims;
  }
  bool has_zero = false;
  for (int64_t i = 0; i < rank; i++) {
    int64_t d = rift_arr_i64_at(l, i);
    if (d < 0) {
      free(*heap_out);
      char msg[128];
      snprintf(msg, sizeof(msg), "%s: negative axis length %" PRId64, op, d);
      rift_trap(msg);
    }
    if (d == 0) has_zero = true;
    dims[i] = d;
  }
  *rank_out = rank;
  if (has_zero) return 0;
  int64_t total = 1;
  for (int64_t i = 0; i < rank; i++) {
    int64_t d = dims[i];
    if (d > (int64_t)(INT64_MAX / 8) / total) {
      free(*heap_out);
      char msg[128];
      snprintf(msg, sizeof(msg), "%s needs more memory than there is", op);
      rift_trap(msg);
    }
    total *= d;
  }
  return total;
}

static bool rift_arr_shapes_equal(const RiftList *sa, const RiftList *sb) {
  int64_t ra = sa ? sa->len : 0;
  int64_t rb = sb ? sb->len : 0;
  if (ra != rb) return false;
  for (int64_t i = 0; i < ra; i++) {
    if (rift_arr_i64_at(sa, i) != rift_arr_i64_at(sb, i)) return false;
  }
  return true;
}

static inline double rift_arr_min_f64(double x, double y) {
  if (isnan(x)) return x;
  if (isnan(y)) return y;
  if (x < y) return x;
  if (y < x) return y;
  return signbit(x) ? x : y;
}

static inline double rift_arr_max_f64(double x, double y) {
  if (isnan(x)) return x;
  if (isnan(y)) return y;
  if (x > y) return x;
  if (y > x) return y;
  return !signbit(x) ? x : y;
}

static RiftVal rift_array_zeros(RiftVal shape_v) {
  int64_t sbuf[16];
  int64_t *heap = NULL;
  int64_t rank = 0;
  int64_t len = rift_arr_validate_shape("array_zeros", shape_v, sbuf, &heap, &rank);
  const int64_t *dims = heap ? heap : sbuf;
  RiftList *data = rift_list_alloc(LK_F64, len);
  data->len = len;
  if (len > 0) memset(data->data, 0, (size_t)len * sizeof(double));
  RiftVal out = rift_arr_make(dims, rank, data);
  free(heap);
  return out;
}

static RiftVal rift_array_full(RiftVal shape_v, double value) {
  int64_t sbuf[16];
  int64_t *heap = NULL;
  int64_t rank = 0;
  int64_t len = rift_arr_validate_shape("array_full", shape_v, sbuf, &heap, &rank);
  const int64_t *dims = heap ? heap : sbuf;
  RiftList *data = rift_list_alloc(LK_F64, len);
  data->len = len;
  if (len > 0) {
    if (rift_f64_to_bits(value) == 0) {
      memset(data->data, 0, (size_t)len * sizeof(double));
    } else {
      double *d = (double *)data->data;
      for (int64_t i = 0; i < len; i++) d[i] = value;
    }
  }
  RiftVal out = rift_arr_make(dims, rank, data);
  free(heap);
  return out;
}

static RiftVal rift_array_of_list(RiftVal items) {
  RiftList *l = (items.tag == RK_LIST) ? (RiftList *)items.data.p : NULL;
  int64_t len = l ? l->len : 0;
  if (l && l->kind == LK_F64) {
    return rift_record_pair(rift_val_list(rift_arr_make_shape_list(&len, 1)), items);
  }
  RiftList *data = rift_list_alloc(LK_F64, len);
  data->len = len;
  if (len > 0) {
    double *dst = (double *)data->data;
    for (int64_t i = 0; i < len; i++) dst[i] = rift_arr_f64_at(l, i);
  }
  rift_drop(items);
  return rift_arr_make(&len, 1, data);
}

static RiftVal rift_array_of_rows(RiftVal rows_v) {
  const RiftList *rows = (rows_v.tag == RK_LIST) ? (const RiftList *)rows_v.data.p : NULL;
  int64_t n_rows = rows ? rows->len : 0;
  if (n_rows == 0) {
    int64_t dims[2] = { 0, 0 };
    return rift_arr_make(dims, 2, rift_list_alloc(LK_F64, 0));
  }
  const RiftVal *rvals = (const RiftVal *)rows->data;
  int64_t n_cols = rift_list_len(rvals[0]);
  for (int64_t r = 1; r < n_rows; r++) {
    int64_t len = rift_list_len(rvals[r]);
    if (len != n_cols) {
      char msg[128];
      snprintf(msg, sizeof(msg), "array_of_rows: row %" PRId64 " has length %" PRId64 ", expected %" PRId64, r, len, n_cols);
      rift_trap(msg);
    }
  }
  if (n_cols > 0 && n_rows > (INT64_MAX / 8) / n_cols) {
    rift_trap("array_of_rows needs more memory than there is");
  }
  int64_t total = n_rows * n_cols;
  RiftList *data = rift_list_alloc(LK_F64, total);
  data->len = total;
  double *dst = (double *)data->data;
  for (int64_t r = 0; r < n_rows; r++) {
    if (n_cols == 0) continue;
    const RiftList *row = (const RiftList *)rvals[r].data.p;
    if (row->kind == LK_F64) {
      memcpy(dst + r * n_cols, row->data, (size_t)n_cols * sizeof(double));
    } else {
      for (int64_t c = 0; c < n_cols; c++) dst[r * n_cols + c] = rift_arr_f64_at(row, c);
    }
  }
  int64_t dims[2] = { n_rows, n_cols };
  return rift_arr_make(dims, 2, data);
}

static RiftVal rift_array_range(double start, double end, double step) {
  if (!isfinite(start) || !isfinite(end) || !isfinite(step) || step == 0.0) {
    rift_trap("array_range: start, end, and step must be finite and step must be nonzero");
  }
  if ((step > 0.0 && start >= end) || (step < 0.0 && start <= end)) {
    int64_t zero = 0;
    return rift_arr_make(&zero, 1, rift_list_alloc(LK_F64, 0));
  }
  double est = ceil((end - start) / step);
  if (!isfinite(est) || est < 0.0 || est > (double)(INT64_MAX / 8)) {
    rift_trap("array_range needs more memory than there is");
  }
  int64_t count = (int64_t)est;
  while (count > 0) {
    double v = start + (double)(count - 1) * step;
    if ((step > 0.0) ? (v < end) : (v > end)) break;
    count--;
  }
  for (;;) {
    double v = start + (double)count * step;
    if (!((step > 0.0) ? (v < end) : (v > end))) break;
    if (count >= INT64_MAX / 8) rift_trap("array_range needs more memory than there is");
    count++;
  }
  RiftList *data = rift_list_alloc(LK_F64, count);
  data->len = count;
  double *dst = (double *)data->data;
  for (int64_t i = 0; i < count; i++) dst[i] = start + (double)i * step;
  return rift_arr_make(&count, 1, data);
}

static RiftVal rift_array_linspace(double start, double end, int64_t count) {
  if (!isfinite(start) || !isfinite(end)) {
    rift_trap("array_linspace: start and end must be finite");
  }
  if (count < 0) {
    rift_trap("array_linspace: count must be non-negative");
  }
  if (count > INT64_MAX / 8) {
    rift_trap("array_linspace needs more memory than there is");
  }
  RiftList *data = rift_list_alloc(LK_F64, count);
  data->len = count;
  double *dst = (double *)data->data;
  if (count == 1) {
    dst[0] = start;
  } else if (count >= 2) {
    double denom = (double)(count - 1);
    double span = end - start;
    for (int64_t i = 0; i < count; i++) {
      dst[i] = (i + 1 == count) ? end : (start + span * (double)i / denom);
    }
  }
  return rift_arr_make(&count, 1, data);
}

static RiftVal rift_array_identity(int64_t n) {
  if (n < 0) rift_trap("array_identity: size must be non-negative");
  if (n > 0 && n > (INT64_MAX / 8) / n) rift_trap("array_identity needs more memory than there is");
  int64_t total = n * n;
  RiftList *data = rift_list_alloc(LK_F64, total);
  data->len = total;
  if (total > 0) {
    memset(data->data, 0, (size_t)total * sizeof(double));
    double *dst = (double *)data->data;
    for (int64_t i = 0; i < n; i++) dst[i * n + i] = 1.0;
  }
  int64_t dims[2] = { n, n };
  return rift_arr_make(dims, 2, data);
}

static RiftVal rift_array_reshape(RiftVal a, RiftVal shape_v) {
  int64_t sbuf[16];
  int64_t *heap = NULL;
  int64_t rank = 0;
  int64_t new_len = rift_arr_validate_shape("array_reshape", shape_v, sbuf, &heap, &rank);
  const int64_t *dims = heap ? heap : sbuf;
  const RiftList *old_shape = NULL, *old_data = NULL;
  rift_arr_parts(a, &old_shape, &old_data);
  int64_t old_len = old_data ? old_data->len : 0;
  if (old_len != new_len) {
    free(heap);
    rift_trap("array_reshape: element count does not match");
  }
  RiftList *ns = rift_arr_make_shape_list(dims, rank);
  free(heap);
  RiftRecord *rec = rift_record_pairord(a);
  if (rift_count(rec) == 1) {
    rift_drop(rec->fields[0]);
    rec->fields[0] = rift_val_list(ns);
    return a;
  }
  RiftVal data_dup = rift_dup(rec->fields[1]);
  rift_drop(a);
  return rift_record_pair(rift_val_list(ns), data_dup);
}

static RiftVal rift_array_transpose(RiftVal a) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  if (!shape || shape->len != 2) rift_trap("array_transpose: expected rank 2");
  int64_t rows = rift_arr_i64_at(shape, 0);
  int64_t cols = rift_arr_i64_at(shape, 1);
  int64_t total = data ? data->len : 0;
  double *tmp = NULL;
  const double *src = rift_arr_f64_slice(data, &tmp);
  RiftList *out = rift_list_alloc(LK_F64, total);
  out->len = total;
  if (total > 0) {
    double *dst = (double *)out->data;
    const int64_t BLOCK = 32;
    for (int64_t r0 = 0; r0 < rows; r0 += BLOCK) {
      int64_t r_end = (r0 + BLOCK < rows) ? (r0 + BLOCK) : rows;
      for (int64_t c0 = 0; c0 < cols; c0 += BLOCK) {
        int64_t c_end = (c0 + BLOCK < cols) ? (c0 + BLOCK) : cols;
        for (int64_t r = r0; r < r_end; r++) {
          for (int64_t c = c0; c < c_end; c++) {
            dst[c * rows + r] = src[r * cols + c];
          }
        }
      }
    }
  }
  free(tmp);
  int64_t dims[2] = { cols, rows };
  return rift_arr_make(dims, 2, out);
}

static RiftVal rift_array_rows(RiftVal a) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  if (!shape || shape->len != 2) rift_trap("array_rows: expected rank 2");
  int64_t rows = rift_arr_i64_at(shape, 0);
  int64_t cols = rift_arr_i64_at(shape, 1);
  double *tmp = NULL;
  const double *src = rift_arr_f64_slice(data, &tmp);
  RiftList *out = rift_list_alloc(LK_VAL, rows);
  out->len = rows;
  RiftVal *ov = (RiftVal *)out->data;
  for (int64_t r = 0; r < rows; r++) {
    RiftList *row = rift_list_alloc(LK_F64, cols);
    row->len = cols;
    if (cols > 0) memcpy(row->data, src + r * cols, (size_t)cols * sizeof(double));
    ov[r] = rift_val_list(row);
  }
  free(tmp);
  return rift_val_list(out);
}

static int64_t rift_arr_flat_index(const char *op, const RiftList *shape, RiftVal index_v) {
  const RiftList *idx_l = (index_v.tag == RK_LIST) ? (const RiftList *)index_v.data.p : NULL;
  int64_t rank = shape ? shape->len : 0;
  int64_t irank = idx_l ? idx_l->len : 0;
  if (irank != rank) {
    char msg[128];
    snprintf(msg, sizeof(msg), "%s: index rank %" PRId64 " does not match array rank %" PRId64, op, irank, rank);
    rift_trap(msg);
  }
  int64_t offset = 0;
  for (int64_t axis = 0; axis < rank; axis++) {
    int64_t idx = rift_arr_i64_at(idx_l, axis);
    int64_t dim = rift_arr_i64_at(shape, axis);
    if (idx < 0 || idx >= dim) {
      char msg[128];
      snprintf(msg, sizeof(msg), "%s: index %" PRId64 " out of bounds for axis %" PRId64 " of length %" PRId64, op, idx, axis, dim);
      rift_trap(msg);
    }
    offset = offset * dim + idx;
  }
  return offset;
}

static double rift_array_at1(RiftVal a, int64_t i) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  if (!shape || shape->len != 1) rift_trap("array_at1: expected rank 1");
  int64_t dim = rift_arr_i64_at(shape, 0);
  if (i < 0 || i >= dim) rift_trap("array_at1: index out of bounds");
  return rift_arr_f64_at(data, i);
}

static double rift_array_at2(RiftVal a, int64_t i, int64_t j) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  if (!shape || shape->len != 2) rift_trap("array_at2: expected rank 2");
  int64_t rows = rift_arr_i64_at(shape, 0);
  int64_t cols = rift_arr_i64_at(shape, 1);
  if (i < 0 || i >= rows || j < 0 || j >= cols) rift_trap("array_at2: index out of bounds");
  return rift_arr_f64_at(data, i * cols + j);
}

static double rift_array_get(RiftVal a, RiftVal index_v) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  int64_t offset = rift_arr_flat_index("array_get", shape, index_v);
  return rift_arr_f64_at(data, offset);
}

static RiftVal rift_arr_put_offset(RiftVal a, int64_t offset, double value) {
  RiftRecord *rec = rift_record_pairord(a);
  RiftList *data = (rec->fields[1].tag == RK_LIST) ? (RiftList *)rec->fields[1].data.p : NULL;
  if (rift_count(rec) == 1 && data && rift_count(data) == 1 && data->kind == LK_F64) {
    ((double *)data->data)[offset] = value;
    return a;
  }
  int64_t len = data ? data->len : 0;
  RiftList *fresh = rift_list_alloc(LK_F64, len);
  fresh->len = len;
  double *dst = (double *)fresh->data;
  if (data && data->kind == LK_F64) {
    memcpy(dst, data->data, (size_t)len * sizeof(double));
  } else {
    for (int64_t k = 0; k < len; k++) dst[k] = rift_arr_f64_at(data, k);
  }
  dst[offset] = value;
  RiftVal shape_dup = rift_dup(rec->fields[0]);
  rift_drop(a);
  return rift_record_pair(shape_dup, rift_val_list(fresh));
}

static RiftVal rift_array_put1(RiftVal a, int64_t i, double value) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  if (!shape || shape->len != 1) rift_trap("array_put1: expected rank 1");
  int64_t dim = rift_arr_i64_at(shape, 0);
  if (i < 0 || i >= dim) rift_trap("array_put1: index out of bounds");
  return rift_arr_put_offset(a, i, value);
}

static RiftVal rift_array_put2(RiftVal a, int64_t i, int64_t j, double value) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  if (!shape || shape->len != 2) rift_trap("array_put2: expected rank 2");
  int64_t rows = rift_arr_i64_at(shape, 0);
  int64_t cols = rift_arr_i64_at(shape, 1);
  if (i < 0 || i >= rows || j < 0 || j >= cols) rift_trap("array_put2: index out of bounds");
  return rift_arr_put_offset(a, i * cols + j, value);
}

static RiftVal rift_array_put(RiftVal a, RiftVal index_v, double value) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  int64_t offset = rift_arr_flat_index("array_put", shape, index_v);
  return rift_arr_put_offset(a, offset, value);
}

static RiftVal rift_array_row(RiftVal a, int64_t i) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  if (!shape || shape->len != 2) rift_trap("array_row: expected rank 2");
  int64_t rows = rift_arr_i64_at(shape, 0);
  int64_t cols = rift_arr_i64_at(shape, 1);
  if (i < 0 || i >= rows) rift_trap("array_row: index out of bounds");
  double *tmp = NULL;
  const double *src = rift_arr_f64_slice(data, &tmp);
  RiftList *out = rift_list_alloc(LK_F64, cols);
  out->len = cols;
  if (cols > 0) memcpy(out->data, src + i * cols, (size_t)cols * sizeof(double));
  free(tmp);
  return rift_arr_make(&cols, 1, out);
}

static RiftVal rift_array_column(RiftVal a, int64_t j) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  if (!shape || shape->len != 2) rift_trap("array_column: expected rank 2");
  int64_t rows = rift_arr_i64_at(shape, 0);
  int64_t cols = rift_arr_i64_at(shape, 1);
  if (j < 0 || j >= cols) rift_trap("array_column: index out of bounds");
  double *tmp = NULL;
  const double *src = rift_arr_f64_slice(data, &tmp);
  RiftList *out = rift_list_alloc(LK_F64, rows);
  out->len = rows;
  double *dst = (double *)out->data;
  for (int64_t r = 0; r < rows; r++) dst[r] = src[r * cols + j];
  free(tmp);
  return rift_arr_make(&rows, 1, out);
}

static RiftVal rift_array_slice(RiftVal a, int64_t axis, int64_t start, int64_t end) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  int64_t rank = shape ? shape->len : 0;
  if (axis < 0 || axis >= rank) rift_trap("array_slice: axis out of bounds");
  int64_t dim = rift_arr_i64_at(shape, axis);
  if (start < 0 || end < start || end > dim) rift_trap("array_slice: range out of bounds");
  int64_t sbuf[16];
  int64_t *heap = (rank > 16) ? (int64_t *)malloc((size_t)rank * sizeof(int64_t)) : NULL;
  if (rank > 16 && !heap) rift_trap("out of memory");
  int64_t *new_shape = heap ? heap : sbuf;
  int64_t outer = 1, inner = 1;
  for (int64_t k = 0; k < rank; k++) {
    int64_t d = rift_arr_i64_at(shape, k);
    new_shape[k] = d;
    if (k < axis) outer *= d;
    else if (k > axis) inner *= d;
  }
  int64_t span = end - start;
  new_shape[axis] = span;
  int64_t out_len = outer * span * inner;
  double *tmp = NULL;
  const double *src = rift_arr_f64_slice(data, &tmp);
  RiftList *out = rift_list_alloc(LK_F64, out_len);
  out->len = out_len;
  if (out_len > 0) {
    double *dst = (double *)out->data;
    int64_t strip = span * inner;
    for (int64_t o = 0; o < outer; o++) {
      memcpy(dst + o * strip, src + (o * dim + start) * inner, (size_t)strip * sizeof(double));
    }
  }
  free(tmp);
  RiftVal res = rift_arr_make(new_shape, rank, out);
  free(heap);
  return res;
}

/* No pass of the loop reads what another pass writes. The output can be one
   of the inputs, which a compiler that compares addresses takes for a
   dependence. */
#if defined(__clang__)
#define RIFT_INDEPENDENT _Pragma("clang loop vectorize(assume_safety)")
#elif defined(__GNUC__)
#define RIFT_INDEPENDENT _Pragma("GCC ivdep")
#elif defined(_MSC_VER)
#define RIFT_INDEPENDENT __pragma(loop(ivdep))
#else
#define RIFT_INDEPENDENT
#endif

/* A compiler writes `pow(x, 2.0)` as `x * x`, whose last bit can differ from
   that of the library. `rift run` calls the library, so this does too. */
static double (*volatile rift_pow)(double, double) = pow;

/* An array that an expression reads. The expression gives up an owned one. */
typedef struct {
  RiftVal array;
  bool owned;
  const double *data;
  double *copy;
} RiftArrayLeaf;

/* Finds the elements of each array and returns how many there are. */
static int64_t rift_arrays_open(RiftArrayLeaf *leaves, int n) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(leaves[0].array, &shape, &data);
  int64_t len = data ? data->len : 0;
  for (int k = 0; k < n; k++) {
    const RiftList *s = NULL, *d = NULL;
    rift_arr_parts(leaves[k].array, &s, &d);
    if (k > 0 && !rift_arr_shapes_equal(shape, s)) rift_trap("array binary op: shapes do not match");
    leaves[k].data = rift_arr_f64_slice(d, &leaves[k].copy);
  }
  return len;
}

/* The array for the result: an owned array that nothing else holds, or a new
   one. */
static RiftVal rift_arrays_out(RiftArrayLeaf *leaves, int n, int64_t len, double **out) {
  for (int k = 0; k < n; k++) {
    if (!leaves[k].owned) continue;
    RiftRecord *rec = rift_record_pairord(leaves[k].array);
    if (rift_count(rec) != 1 || rec->fields[1].tag != RK_LIST || !rec->fields[1].data.p) continue;
    RiftList *data = (RiftList *)rec->fields[1].data.p;
    if (rift_count(data) != 1 || data->kind != LK_F64) continue;
    leaves[k].owned = false;
    *out = (double *)data->data;
    return leaves[k].array;
  }
  RiftList *fresh = rift_list_alloc(LK_F64, len);
  fresh->len = len;
  *out = (double *)fresh->data;
  return rift_record_pair(rift_dup(rift_record_pairord(leaves[0].array)->fields[0]), rift_val_list(fresh));
}

static void rift_arrays_close(RiftArrayLeaf *leaves, int n) {
  for (int k = 0; k < n; k++) {
    free(leaves[k].copy);
    if (leaves[k].owned) rift_drop(leaves[k].array);
  }
}

enum {
  RAB_ADD = 0, RAB_SUB = 1, RAB_MUL = 2, RAB_DIV = 3, RAB_MIN = 4, RAB_MAX = 5
};

static RiftVal rift_array_binop(RiftVal a, RiftVal b, int op) {
  const RiftList *sa = NULL, *da = NULL, *sb = NULL, *db = NULL;
  rift_arr_parts(a, &sa, &da);
  rift_arr_parts(b, &sb, &db);
  if (!rift_arr_shapes_equal(sa, sb)) rift_trap("array binary op: shapes do not match");
  int64_t len = da ? da->len : 0;
  double *tmp_b = NULL;
  const double *bp = rift_arr_f64_slice(db, &tmp_b);
  RiftRecord *rec = rift_record_pairord(a);
  RiftList *da_mut = (rec->fields[1].tag == RK_LIST) ? (RiftList *)rec->fields[1].data.p : NULL;
  bool inplace = (rift_count(rec) == 1 && da_mut && rift_count(da_mut) == 1 && (da_mut->kind == LK_F64 || len == 0));
  double *dst = NULL;
  RiftList *fresh = NULL;
  double *tmp_a = NULL;
  const double *ap = NULL;
  if (inplace) {
    dst = len > 0 ? (double *)da_mut->data : NULL;
    ap = dst;
  } else {
    ap = rift_arr_f64_slice(da, &tmp_a);
    fresh = rift_list_alloc(LK_F64, len);
    fresh->len = len;
    dst = len > 0 ? (double *)fresh->data : NULL;
  }
  switch (op) {
    case RAB_ADD: RIFT_INDEPENDENT for (int64_t i = 0; i < len; i++) dst[i] = ap[i] + bp[i]; break;
    case RAB_SUB: RIFT_INDEPENDENT for (int64_t i = 0; i < len; i++) dst[i] = ap[i] - bp[i]; break;
    case RAB_MUL: RIFT_INDEPENDENT for (int64_t i = 0; i < len; i++) dst[i] = ap[i] * bp[i]; break;
    case RAB_DIV: RIFT_INDEPENDENT for (int64_t i = 0; i < len; i++) dst[i] = ap[i] / bp[i]; break;
    case RAB_MIN: for (int64_t i = 0; i < len; i++) dst[i] = rift_arr_min_f64(ap[i], bp[i]); break;
    case RAB_MAX: for (int64_t i = 0; i < len; i++) dst[i] = rift_arr_max_f64(ap[i], bp[i]); break;
    default: break;
  }
  free(tmp_b);
  free(tmp_a);
  if (inplace) return a;
  RiftVal shape_dup = rift_dup(rec->fields[0]);
  rift_drop(a);
  return rift_record_pair(shape_dup, rift_val_list(fresh));
}

enum {
  RAS_ADD = 0, RAS_MUL = 1, RAS_DIV = 2, RAS_POW = 3
};

static RiftVal rift_array_scalar_op(RiftVal a, double s, int op) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  RiftRecord *rec = rift_record_pairord(a);
  RiftList *da_mut = (rec->fields[1].tag == RK_LIST) ? (RiftList *)rec->fields[1].data.p : NULL;
  bool inplace = (rift_count(rec) == 1 && da_mut && rift_count(da_mut) == 1 && (da_mut->kind == LK_F64 || len == 0));
  double *dst = NULL;
  RiftList *fresh = NULL;
  double *tmp_a = NULL;
  const double *ap = NULL;
  if (inplace) {
    dst = len > 0 ? (double *)da_mut->data : NULL;
    ap = dst;
  } else {
    ap = rift_arr_f64_slice(da, &tmp_a);
    fresh = rift_list_alloc(LK_F64, len);
    fresh->len = len;
    dst = len > 0 ? (double *)fresh->data : NULL;
  }
  switch (op) {
    case RAS_ADD: RIFT_INDEPENDENT for (int64_t i = 0; i < len; i++) dst[i] = ap[i] + s; break;
    case RAS_MUL: RIFT_INDEPENDENT for (int64_t i = 0; i < len; i++) dst[i] = ap[i] * s; break;
    case RAS_DIV: RIFT_INDEPENDENT for (int64_t i = 0; i < len; i++) dst[i] = ap[i] / s; break;
    case RAS_POW: for (int64_t i = 0; i < len; i++) dst[i] = rift_pow(ap[i], s); break;
    default: break;
  }
  free(tmp_a);
  if (inplace) return a;
  RiftVal shape_dup = rift_dup(rec->fields[0]);
  rift_drop(a);
  return rift_record_pair(shape_dup, rift_val_list(fresh));
}

enum {
  RAU_NEG = 0, RAU_ABS = 1, RAU_SQRT = 2, RAU_EXP = 3, RAU_LOG = 4,
  RAU_SIN = 5, RAU_COS = 6, RAU_TANH = 7, RAU_FLOOR = 8, RAU_CEIL = 9, RAU_ROUND = 10
};

static RiftVal rift_array_unary_op(RiftVal a, int op) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  RiftRecord *rec = rift_record_pairord(a);
  RiftList *da_mut = (rec->fields[1].tag == RK_LIST) ? (RiftList *)rec->fields[1].data.p : NULL;
  bool inplace = (rift_count(rec) == 1 && da_mut && rift_count(da_mut) == 1 && (da_mut->kind == LK_F64 || len == 0));
  double *dst = NULL;
  RiftList *fresh = NULL;
  double *tmp_a = NULL;
  const double *ap = NULL;
  if (inplace) {
    dst = len > 0 ? (double *)da_mut->data : NULL;
    ap = dst;
  } else {
    ap = rift_arr_f64_slice(da, &tmp_a);
    fresh = rift_list_alloc(LK_F64, len);
    fresh->len = len;
    dst = len > 0 ? (double *)fresh->data : NULL;
  }
  switch (op) {
    case RAU_NEG:   for (int64_t i = 0; i < len; i++) dst[i] = -ap[i]; break;
    case RAU_ABS:   for (int64_t i = 0; i < len; i++) dst[i] = fabs(ap[i]); break;
    case RAU_SQRT:  for (int64_t i = 0; i < len; i++) dst[i] = sqrt(ap[i]); break;
    case RAU_EXP:   for (int64_t i = 0; i < len; i++) dst[i] = exp(ap[i]); break;
    case RAU_LOG:   for (int64_t i = 0; i < len; i++) dst[i] = log(ap[i]); break;
    case RAU_SIN:   for (int64_t i = 0; i < len; i++) dst[i] = sin(ap[i]); break;
    case RAU_COS:   for (int64_t i = 0; i < len; i++) dst[i] = cos(ap[i]); break;
    case RAU_TANH:  for (int64_t i = 0; i < len; i++) dst[i] = tanh(ap[i]); break;
    case RAU_FLOOR: for (int64_t i = 0; i < len; i++) dst[i] = floor(ap[i]); break;
    case RAU_CEIL:  for (int64_t i = 0; i < len; i++) dst[i] = ceil(ap[i]); break;
    case RAU_ROUND: for (int64_t i = 0; i < len; i++) dst[i] = round(ap[i]); break;
    default: break;
  }
  free(tmp_a);
  if (inplace) return a;
  RiftVal shape_dup = rift_dup(rec->fields[0]);
  rift_drop(a);
  return rift_record_pair(shape_dup, rift_val_list(fresh));
}

#if defined(_MSC_VER)
#pragma fp_contract(off)
#else
#pragma STDC FP_CONTRACT OFF
#endif

static double rift_array_sum(RiftVal a) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  double *tmp = NULL;
  const double *p = rift_arr_f64_slice(da, &tmp);
  double acc = 0.0;
  for (int64_t i = 0; i < len; i++) acc += p[i];
  free(tmp);
  return acc;
}

static double rift_array_product(RiftVal a) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  double *tmp = NULL;
  const double *p = rift_arr_f64_slice(da, &tmp);
  double acc = 1.0;
  for (int64_t i = 0; i < len; i++) acc *= p[i];
  free(tmp);
  return acc;
}

static RiftVal rift_array_min(RiftVal a) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  if (len == 0) return rift_val_variant_unit(1);
  double *tmp = NULL;
  const double *p = rift_arr_f64_slice(da, &tmp);
  double best = p[0];
  for (int64_t i = 1; i < len; i++) best = rift_arr_min_f64(best, p[i]);
  free(tmp);
  return rift_val_some(rift_val_f64(best));
}

static RiftVal rift_array_max(RiftVal a) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  if (len == 0) return rift_val_variant_unit(1);
  double *tmp = NULL;
  const double *p = rift_arr_f64_slice(da, &tmp);
  double best = p[0];
  for (int64_t i = 1; i < len; i++) best = rift_arr_max_f64(best, p[i]);
  free(tmp);
  return rift_val_some(rift_val_f64(best));
}

static RiftVal rift_array_argmin(RiftVal a) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  if (len == 0) return rift_val_variant_unit(1);
  double *tmp = NULL;
  const double *p = rift_arr_f64_slice(da, &tmp);
  if (isnan(p[0])) { free(tmp); return rift_val_some(rift_val_int(0)); }
  int64_t best_idx = 0;
  double best_val = p[0];
  for (int64_t i = 1; i < len; i++) {
    double x = p[i];
    if (isnan(x)) { free(tmp); return rift_val_some(rift_val_int(i)); }
    if (x < best_val) { best_val = x; best_idx = i; }
  }
  free(tmp);
  return rift_val_some(rift_val_int(best_idx));
}

static RiftVal rift_array_argmax(RiftVal a) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  if (len == 0) return rift_val_variant_unit(1);
  double *tmp = NULL;
  const double *p = rift_arr_f64_slice(da, &tmp);
  if (isnan(p[0])) { free(tmp); return rift_val_some(rift_val_int(0)); }
  int64_t best_idx = 0;
  double best_val = p[0];
  for (int64_t i = 1; i < len; i++) {
    double x = p[i];
    if (isnan(x)) { free(tmp); return rift_val_some(rift_val_int(i)); }
    if (x > best_val) { best_val = x; best_idx = i; }
  }
  free(tmp);
  return rift_val_some(rift_val_int(best_idx));
}

static double rift_array_dot(RiftVal a, RiftVal b) {
  const RiftList *sa = NULL, *da = NULL, *sb = NULL, *db = NULL;
  rift_arr_parts(a, &sa, &da);
  rift_arr_parts(b, &sb, &db);
  if (!sa || !sb || sa->len != 1 || sb->len != 1) rift_trap("array_dot: expected two rank-1 arrays");
  int64_t len = rift_arr_i64_at(sa, 0);
  if (len != rift_arr_i64_at(sb, 0)) rift_trap("array_dot: shapes do not match");
  double *ta = NULL, *tb = NULL;
  const double *ap = rift_arr_f64_slice(da, &ta);
  const double *bp = rift_arr_f64_slice(db, &tb);
  double acc = 0.0;
  for (int64_t i = 0; i < len; i++) acc += ap[i] * bp[i];
  free(ta);
  free(tb);
  return acc;
}

static double rift_array_norm(RiftVal a) {
  const RiftList *sa = NULL, *da = NULL;
  rift_arr_parts(a, &sa, &da);
  int64_t len = da ? da->len : 0;
  double *tmp = NULL;
  const double *p = rift_arr_f64_slice(da, &tmp);
  double acc = 0.0;
  for (int64_t i = 0; i < len; i++) acc += p[i] * p[i];
  free(tmp);
  return sqrt(acc);
}

static RiftVal rift_array_sum_or_mean_axis(RiftVal a, int64_t axis, bool is_mean) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  int64_t rank = shape ? shape->len : 0;
  if (axis < 0 || axis >= rank) {
    rift_trap(is_mean ? "array_mean_axis: axis out of bounds" : "array_sum_axis: axis out of bounds");
  }
  int64_t axis_len = rift_arr_i64_at(shape, axis);
  int64_t outer = 1, inner = 1;
  int64_t out_rank = (rank == 1) ? 1 : (rank - 1);
  int64_t sbuf[16];
  int64_t *heap = (out_rank > 16) ? (int64_t *)malloc((size_t)out_rank * sizeof(int64_t)) : NULL;
  if (out_rank > 16 && !heap) rift_trap("out of memory");
  int64_t *out_shape = heap ? heap : sbuf;
  if (rank == 1) {
    out_shape[0] = 1;
  } else {
    int64_t pos = 0;
    for (int64_t k = 0; k < rank; k++) {
      int64_t d = rift_arr_i64_at(shape, k);
      if (k < axis) { outer *= d; out_shape[pos++] = d; }
      else if (k > axis) { inner *= d; out_shape[pos++] = d; }
    }
  }
  int64_t out_len = outer * inner;
  double *tmp = NULL;
  const double *src = rift_arr_f64_slice(data, &tmp);
  RiftList *out = rift_list_alloc(LK_F64, out_len);
  out->len = out_len;
  if (out_len > 0) {
    memset(out->data, 0, (size_t)out_len * sizeof(double));
    double *dst = (double *)out->data;
    for (int64_t o = 0; o < outer; o++) {
      double *drow = dst + o * inner;
      for (int64_t k = 0; k < axis_len; k++) {
        const double *srow = src + (o * axis_len + k) * inner;
        for (int64_t j = 0; j < inner; j++) drow[j] += srow[j];
      }
    }
    if (is_mean) {
      double denom = (double)axis_len;
      for (int64_t i = 0; i < out_len; i++) dst[i] /= denom;
    }
  }
  free(tmp);
  RiftVal res = rift_arr_make(out_shape, out_rank, out);
  free(heap);
  return res;
}

// As in array::narrow_product, each call supplies a constant row width.
static inline void rift_arr_narrow(const double *a, const double *b, double *c,
                                   int64_t n, int64_t k, int64_t m) {
  for (int64_t i = 0; i < n; i++) {
    double sums[8] = {0};
    for (int64_t p = 0; p < k; p++) {
      double x = a[i * k + p];
      for (int64_t j = 0; j < m; j++) sums[j] += x * b[p * m + j];
    }
    for (int64_t j = 0; j < m; j++) c[i * m + j] = sums[j];
  }
}

// Match array::tiled_product. A and B can alias. C is a fresh allocation.
static void rift_arr_tiled(const double *a, const double *b, double *c,
                           int64_t n, int64_t k, int64_t m) {
  for (int64_t i = 0; i < n; i += 4) {
    for (int64_t start = 0; start < k; start += 128) {
      int64_t end = start + 128 < k ? start + 128 : k;
      for (int64_t j = 0; j < m; j += 8) {
        double sums[4][8] = {{0}};
        if (start != 0) {
          for (int r = 0; r < 4; r++) memcpy(sums[r], c + (i+r)*m + j, sizeof sums[r]);
        }
        for (int64_t p = start; p < end; p++) {
          const double *weights = b + p*m + j;
          for (int r = 0; r < 4; r++) {
            double x = a[(i+r)*k + p];
            for (int col = 0; col < 8; col++) sums[r][col] += x * weights[col];
          }
        }
        for (int r = 0; r < 4; r++) memcpy(c + (i+r)*m + j, sums[r], sizeof sums[r]);
      }
    }
  }
}

static RiftVal rift_array_matmul(RiftVal a, RiftVal b) {
  const RiftList *sa = NULL, *da = NULL, *sb = NULL, *db = NULL;
  rift_arr_parts(a, &sa, &da);
  rift_arr_parts(b, &sb, &db);
  if (!sa || !sb || sa->len != 2 || (sb->len != 1 && sb->len != 2)) {
    rift_trap("array_matmul: expected shapes [n, k] and [k, m] or [k]");
  }
  int64_t n = rift_arr_i64_at(sa, 0);
  int64_t k = rift_arr_i64_at(sa, 1);
  int64_t k2 = rift_arr_i64_at(sb, 0);
  if (k != k2) rift_trap("array_matmul: inner dimensions do not match");
  bool is_vec = (sb->len == 1);
  int64_t m = is_vec ? 1 : rift_arr_i64_at(sb, 1);
  if (m > 0 && n > (INT64_MAX / 8) / m) rift_trap("array_matmul needs more memory than there is");
  int64_t out_len = n * m;
  double *ta = NULL, *tb = NULL;
  const double *ad = rift_arr_f64_slice(da, &ta);
  const double *bd = rift_arr_f64_slice(db, &tb);
  RiftList *out = rift_list_alloc(LK_F64, out_len);
  out->len = out_len;
  if (out_len > 0) {
    memset(out->data, 0, (size_t)out_len * sizeof(double));
    double *cd = (double *)out->data;
    if (m == 1) rift_arr_narrow(ad, bd, cd, n, k, 1);
    else if (m == 2) rift_arr_narrow(ad, bd, cd, n, k, 2);
    else if (m == 3) rift_arr_narrow(ad, bd, cd, n, k, 3);
    else if (m == 4) rift_arr_narrow(ad, bd, cd, n, k, 4);
    else if (m == 8) rift_arr_narrow(ad, bd, cd, n, k, 8);
    else if (n % 4 == 0 && m % 8 == 0) rift_arr_tiled(ad, bd, cd, n, k, m);
    else {
      const int64_t BI = 32, BP = 64, BJ = 128;
      for (int64_t i0 = 0; i0 < n; i0 += BI) {
        int64_t i_end = (i0 + BI < n) ? (i0 + BI) : n;
        for (int64_t j0 = 0; j0 < m; j0 += BJ) {
          int64_t j_end = (j0 + BJ < m) ? (j0 + BJ) : m;
          for (int64_t p0 = 0; p0 < k; p0 += BP) {
            int64_t p_end = (p0 + BP < k) ? (p0 + BP) : k;
            for (int64_t i = i0; i < i_end; i++) {
              const double *arow = ad + i * k;
              double *crow = cd + i * m;
              for (int64_t p = p0; p < p_end; p++) {
                double a_ip = arow[p];
                const double *brow = bd + p * m;
                for (int64_t j = j0; j < j_end; j++) {
                  crow[j] += a_ip * brow[j];
                }
              }
            }
          }
        }
      }
    }
  }
  free(ta);
  free(tb);
  if (is_vec) return rift_arr_make(&n, 1, out);
  int64_t dims[2] = { n, m };
  return rift_arr_make(dims, 2, out);
}

#if defined(_MSC_VER)
#pragma fp_contract(on)
#endif

static bool rift_array_equal(RiftVal a, RiftVal b) {
  const RiftList *sa = NULL, *da = NULL, *sb = NULL, *db = NULL;
  rift_arr_parts(a, &sa, &da);
  rift_arr_parts(b, &sb, &db);
  if (!rift_arr_shapes_equal(sa, sb)) return false;
  int64_t len = da ? da->len : 0;
  double *ta = NULL, *tb = NULL;
  const double *ap = rift_arr_f64_slice(da, &ta);
  const double *bp = rift_arr_f64_slice(db, &tb);
  bool eq = true;
  for (int64_t i = 0; i < len; i++) {
    if (!(ap[i] == bp[i])) { eq = false; break; }
  }
  free(ta);
  free(tb);
  return eq;
}

static bool rift_array_close(RiftVal a, RiftVal b, double tol) {
  if (isnan(tol) || tol < 0.0) rift_trap("array_close: tolerance must be non-negative");
  const RiftList *sa = NULL, *da = NULL, *sb = NULL, *db = NULL;
  rift_arr_parts(a, &sa, &da);
  rift_arr_parts(b, &sb, &db);
  if (!rift_arr_shapes_equal(sa, sb)) return false;
  int64_t len = da ? da->len : 0;
  double *ta = NULL, *tb = NULL;
  const double *ap = rift_arr_f64_slice(da, &ta);
  const double *bp = rift_arr_f64_slice(db, &tb);
  bool ok = true;
  for (int64_t i = 0; i < len; i++) {
    if (!(fabs(ap[i] - bp[i]) <= tol)) { ok = false; break; }
  }
  free(ta);
  free(tb);
  return ok;
}

static void rift_strbuf_append(char **buf, size_t *len, size_t *cap, const char *s, size_t n) {
  if (*len + n + 1 > *cap) {
    size_t ncap = *cap ? *cap : 64;
    while (ncap < *len + n + 1) ncap *= 2;
    char *nb = (char *)realloc(*buf, ncap);
    if (!nb) rift_trap("out of memory");
    *buf = nb;
    *cap = ncap;
  }
  if (n > 0) memcpy(*buf + *len, s, n);
  *len += n;
  (*buf)[*len] = '\0';
}

static RiftVal rift_text_of_array(RiftVal a) {
  const RiftList *shape = NULL, *data = NULL;
  rift_arr_parts(a, &shape, &data);
  int64_t rank = shape ? shape->len : 0;
  int64_t len = data ? data->len : 0;
  double *tmp = NULL;
  const double *p = rift_arr_f64_slice(data, &tmp);
  char *buf = NULL;
  size_t blen = 0, bcap = 0;
  char num[64];
  rift_strbuf_append(&buf, &blen, &bcap, "Array([", 7);
  for (int64_t i = 0; i < rank; i++) {
    if (i > 0) rift_strbuf_append(&buf, &blen, &bcap, ", ", 2);
    int n = snprintf(num, sizeof(num), "%" PRId64, rift_arr_i64_at(shape, i));
    rift_strbuf_append(&buf, &blen, &bcap, num, n > 0 ? (size_t)n : 0);
  }
  rift_strbuf_append(&buf, &blen, &bcap, "], [", 4);
  for (int64_t i = 0; i < len; i++) {
    if (i > 0) rift_strbuf_append(&buf, &blen, &bcap, ", ", 2);
    double x = p[i];
    if (isnan(x)) {
      rift_strbuf_append(&buf, &blen, &bcap, "NaN", 3);
    } else if (isinf(x)) {
      if (signbit(x)) rift_strbuf_append(&buf, &blen, &bcap, "-inf", 4);
      else rift_strbuf_append(&buf, &blen, &bcap, "inf", 3);
    } else {
      size_t n = rift_format_f64(x, num, false);
      rift_strbuf_append(&buf, &blen, &bcap, num, n);
    }
  }
  rift_strbuf_append(&buf, &blen, &bcap, "])", 2);
  free(tmp);
  RiftVal out = rift_text_new(buf ? buf : "", blen);
  free(buf);
  return out;
}

/* --- Checked ints & narrow conversions -------------------------------------------------- */

static inline RiftVal rift_val_result_ok(RiftVal v) {
  return rift_val_some(v);
}

static inline RiftVal rift_val_result_err(RiftVal msg) {
  RiftVariant *vr = (RiftVariant *)malloc(sizeof(RiftVariant) + sizeof(RiftVal));
  if (!vr) rift_trap("out of memory");
  vr->rc = 1;
  vr->len = 1;
  vr->fields[0] = msg;
  RiftVal v;
  v.tag = RK_VARIANT;
  v.vtag = 1;
  v.data.p = vr;
  return v;
}

static RiftVal rift_int_add_checked(int64_t a, int64_t b) {
  int64_t r = 0;
  if (__builtin_add_overflow(a, b, &r)) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(r));
}

static RiftVal rift_int_sub_checked(int64_t a, int64_t b) {
  int64_t r = 0;
  if (__builtin_sub_overflow(a, b, &r)) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(r));
}

static RiftVal rift_int_mul_checked(int64_t a, int64_t b) {
  int64_t r = 0;
  if (__builtin_mul_overflow(a, b, &r)) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(r));
}

static RiftVal rift_int_div_checked(int64_t a, int64_t b) {
  if (b == 0 || (a == INT64_MIN && b == -1)) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(a / b));
}

static RiftVal rift_int_rem_checked(int64_t a, int64_t b) {
  if (b == 0 || (a == INT64_MIN && b == -1)) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(a % b));
}

static RiftVal rift_int_of_u64(uint64_t x) {
  if (x > (uint64_t)INT64_MAX) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int((int64_t)x));
}

static RiftVal rift_u8_of_int(int64_t x) {
  if (x < 0 || x > 255) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(x));
}

static RiftVal rift_i32_of_int(int64_t x) {
  if (x < INT32_MIN || x > INT32_MAX) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(x));
}

static RiftVal rift_u32_of_int(int64_t x) {
  if (x < 0 || x > (int64_t)UINT32_MAX) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(x));
}

static RiftVal rift_u64_of_int(int64_t x) {
  if (x < 0) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(x));
}

/* --- Extended Text helpers -------------------------------------------------------------- */

/* A negative skip keeps every byte. Otherwise parse as if all matches
   of the specified ASCII byte had been removed, even before the sign. */
static inline bool rift_parse_i64(const uint8_t *s, size_t len, bool allow_plus, int skip, int64_t *out) {
  size_t i = 0;
  while (i < len && s[i] == skip) i++;
  if (i == len) return false;
  bool neg = s[i] == '-';
  if (neg || (allow_plus && s[i] == '+')) i++;
  uint64_t acc = 0;
  uint64_t limit = (uint64_t)INT64_MAX + neg;
  bool digits = false;
  for (; i < len; i++) {
    uint8_t c = s[i];
    if (c == skip) continue;
    if (c < '0' || c > '9') return false;
    uint64_t d = (uint64_t)(c - '0');
    if (acc > (limit - d) / 10ULL) return false;
    acc = acc * 10ULL + d;
    digits = true;
  }
  *out = neg ? (acc == (uint64_t)INT64_MAX + 1ULL ? INT64_MIN : -(int64_t)acc) : (int64_t)acc;
  return digits;
}

static RiftVal rift_parse_i64_slice(const uint8_t *s, size_t len, bool allow_plus) {
  int64_t value;
  if (!rift_parse_i64(s, len, allow_plus, -1, &value)) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int(value));
}

static RiftVal rift_int_of_text(RiftVal v) {
  return rift_parse_i64_slice((const uint8_t *)rift_text_str(v), rift_text_byte_len(v), true);
}

static RiftVal rift_int_of_bytes(RiftVal v) {
  return rift_parse_i64_slice(rift_bytes_ptr(v), (size_t)rift_bytes_len(v), false);
}

/* Keep the common one- and two-byte paths small enough to inline. */
static __attribute__((noinline)) size_t rift_utf8_decode_long(const uint8_t *s, size_t len, uint32_t *cp_out) {
  uint8_t b0 = s[0];
  if ((b0 & 0xF0) == 0xE0 && len >= 3) {
    uint8_t b1 = s[1], b2 = s[2];
    if ((b1 & 0xC0) == 0x80 && (b2 & 0xC0) == 0x80) {
      uint32_t cp = ((uint32_t)(b0 & 0x0F) << 12) | ((uint32_t)(b1 & 0x3F) << 6) | (uint32_t)(b2 & 0x3F);
      if (cp >= 0x800 && !(cp >= 0xD800 && cp <= 0xDFFF)) { *cp_out = cp; return 3; }
    }
  } else if ((b0 & 0xF8) == 0xF0 && len >= 4) {
    uint8_t b1 = s[1], b2 = s[2], b3 = s[3];
    if ((b1 & 0xC0) == 0x80 && (b2 & 0xC0) == 0x80 && (b3 & 0xC0) == 0x80) {
      uint32_t cp = ((uint32_t)(b0 & 0x07) << 18) | ((uint32_t)(b1 & 0x3F) << 12) | ((uint32_t)(b2 & 0x3F) << 6) | (uint32_t)(b3 & 0x3F);
      if (cp >= 0x10000 && cp <= 0x10FFFF) { *cp_out = cp; return 4; }
    }
  }
  return 0;
}

static inline size_t rift_utf8_decode_one(const uint8_t *s, size_t len, uint32_t *cp_out) {
  uint8_t b0 = s[0];
  if (b0 < 0x80) { *cp_out = b0; return 1; }
  if (b0 >= 0xe0) return rift_utf8_decode_long(s, len, cp_out);
  if (b0 < 0xc2 || len < 2 || (s[1] & 0xc0) != 0x80) return 0;
  *cp_out = ((uint32_t)(b0 & 0x1f) << 6) | (s[1] & 0x3f);
  return 2;
}

static bool rift_utf8_valid(const uint8_t *s, size_t len) {
  size_t i = 0;
#ifdef __aarch64__
  /* Check 16 bytes at a time. Each lead byte requires one to three
     continuation bytes. Adding the masks also rejects overlaps. */
  if (len >= 32) {
    uint8x16_t prev = vdupq_n_u8(0), bad = prev;
    while (len - i >= 16) {
      uint8x16_t x = vld1q_u8(s + i);
      uint8x16_t a = vextq_u8(prev, x, 15);
      uint8x16_t b = vextq_u8(prev, x, 14);
      uint8x16_t c = vextq_u8(prev, x, 13);
      uint8x16_t need = vaddq_u8(vcgeq_u8(a, vdupq_n_u8(0xc0)),
          vaddq_u8(vcgeq_u8(b, vdupq_n_u8(0xe0)), vcgeq_u8(c, vdupq_n_u8(0xf0))));
      uint8x16_t cont = vceqq_u8(vandq_u8(x, vdupq_n_u8(0xc0)), vdupq_n_u8(0x80));
      bad = vorrq_u8(bad, veorq_u8(need, cont));
      /* Reject C0, C1, F5..FF and the four restricted second bytes. */
      bad = vorrq_u8(bad, vcgeq_u8(x, vdupq_n_u8(0xf5)));
      bad = vorrq_u8(bad, vceqq_u8(vandq_u8(x, vdupq_n_u8(0xfe)), vdupq_n_u8(0xc0)));
      uint8x16_t lo = vcltq_u8(x, vdupq_n_u8(0xa0));
      uint8x16_t hi = vcltq_u8(x, vdupq_n_u8(0x90));
      bad = vorrq_u8(bad, vandq_u8(vceqq_u8(a, vdupq_n_u8(0xe0)), lo));
      bad = vorrq_u8(bad, vbicq_u8(vceqq_u8(a, vdupq_n_u8(0xed)), lo));
      bad = vorrq_u8(bad, vandq_u8(vceqq_u8(a, vdupq_n_u8(0xf0)), hi));
      bad = vorrq_u8(bad, vbicq_u8(vceqq_u8(a, vdupq_n_u8(0xf4)), hi));
      prev = x;
      i += 16;
    }
    if (vmaxvq_u8(bad)) return false;
    /* Recheck the last character in case it crosses the boundary or
       the input ends before all of its continuation bytes arrive. */
    do { --i; } while (i && (s[i] & 0xc0) == 0x80);
  }
#endif
  while (i < len) {
    uint32_t cp = 0;
    size_t step = rift_utf8_decode_one(s + i, len - i, &cp);
    if (step == 0) return false;
    i += step;
  }
  return true;
}

static size_t rift_utf8_encode_one(uint32_t cp, uint8_t out[4]) {
  if (cp < 0x80) { out[0] = (uint8_t)cp; return 1; }
  if (cp < 0x800) {
    out[0] = (uint8_t)(0xC0 | (cp >> 6));
    out[1] = (uint8_t)(0x80 | (cp & 0x3F));
    return 2;
  }
  if (cp < 0x10000) {
    out[0] = (uint8_t)(0xE0 | (cp >> 12));
    out[1] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
    out[2] = (uint8_t)(0x80 | (cp & 0x3F));
    return 3;
  }
  out[0] = (uint8_t)(0xF0 | (cp >> 18));
  out[1] = (uint8_t)(0x80 | ((cp >> 12) & 0x3F));
  out[2] = (uint8_t)(0x80 | ((cp >> 6) & 0x3F));
  out[3] = (uint8_t)(0x80 | (cp & 0x3F));
  return 4;
}

static RiftVal rift_search_find(RiftSearch *s, const RiftVal *source, RiftVal needle_v, int64_t from_cp) {
  const uint8_t *hay = (const uint8_t *)rift_text_str(*source);
  size_t hlen = rift_text_byte_len(*source);
  if (from_cp < 0) rift_trap("text_find_from: start out of range");
  bool ascii = rift_text_ascii(*source);
  size_t byte_pos = ascii ? ((uint64_t)from_cp < hlen ? (size_t)from_cp : hlen) : 0;
  int64_t cp_idx = (int64_t)byte_pos;
  while (byte_pos < hlen && cp_idx < from_cp) {
    uint32_t cp = 0;
    size_t step = rift_utf8_decode_one(hay + byte_pos, hlen - byte_pos, &cp);
    byte_pos += step ? step : 1;
    cp_idx++;
  }
  if (cp_idx < from_cp) rift_trap("text_find_from: start out of range");
  size_t at = rift_search_lookup(s, source, needle_v, byte_pos);
  if (at == SIZE_MAX) return rift_val_variant_unit(1);
  /* A valid UTF-8 pattern can only match at a character boundary. */
  if (ascii) return rift_val_some(rift_val_int((int64_t)at));
  cp_idx += rift_count_characters(hay + byte_pos, at - byte_pos);
  return rift_val_some(rift_val_int(cp_idx));
}

static RiftVal rift_text_find_from(RiftVal hay_v, RiftVal needle_v, int64_t from_cp) {
  return rift_search_find(NULL, &hay_v, needle_v, from_cp);
}

static RiftVal rift_text_find(RiftVal hay_v, RiftVal needle_v) {
  return rift_text_find_from(hay_v, needle_v, 0);
}

static RiftVal rift_text_find_last(RiftVal text, RiftVal part) {
  const uint8_t *s = (const uint8_t *)rift_text_str(text);
  const uint8_t *needle = (const uint8_t *)rift_text_str(part);
  size_t n = rift_text_byte_len(text), width = rift_text_byte_len(part);
  if (width > n) return rift_val_variant_unit(1);
  /* UTF-8 patterns cannot start in a continuation byte. The empty
     pattern matches the boundary after the final character. */
  size_t at = n - width;
  while (width && (s[at] != needle[0] || memcmp(s + at, needle, width) != 0)) {
    if (at == 0) return rift_val_variant_unit(1);
    --at;
  }
  int64_t position = rift_text_ascii(text) ? (int64_t)at : rift_count_characters(s, at);
  return rift_val_some(rift_val_int(position));
}

/* Search only positions where the whole pattern can fit. A match
   consumes the pattern, including when it overlaps another candidate. */
static size_t rift_replace_find(const char *s, size_t len, size_t pos,
                                RiftNeedle *needle) {
  size_t at = rift_search_next(s + pos, len - pos, needle);
  return at == SIZE_MAX ? len : pos + at;
}

static RiftVal rift_text_replace(RiftVal s_v, RiftVal from_v, RiftVal to_v) {
  const char *s = rift_text_str(s_v);
  size_t slen = rift_text_byte_len(s_v);
  const char *from = rift_text_str(from_v);
  size_t flen = rift_text_byte_len(from_v);
  const char *to = rift_text_str(to_v);
  size_t tlen = rift_text_byte_len(to_v);
  if (flen == 0) rift_trap("text_replace: `from` must not be empty");
  /* A single ASCII byte cannot match inside a multibyte character.
     Bound the unused space when the replacement removes bytes. */
  if (flen == 1 && (tlen == 1 || (tlen == 0 && slen <= 256))) {
    RiftText *out = rift_text_alloc_in(NULL, slen);
    size_t used = 0;
    for (size_t i = 0; i < slen; i++) {
      if (s[i] != from[0]) out->data[used++] = s[i];
      else if (tlen) out->data[used++] = to[0];
    }
    rift_text_end(out, used);
    return (RiftVal){ .tag = RK_TEXT, .vtag = 1, .data.p = out };
  }
  RiftNeedle needle = {from, flen, NULL};
  size_t first = rift_replace_find(s, slen, 0, &needle);
  if (first == slen) {
    if (needle.back) free(needle.back);
    return rift_dup(s_v);
  }
  /* Each match is searched for once. Its place is kept until the length of
     the result is known. */
  size_t few[64], *places = few, room = 64, n = 0, len = slen;
  for (size_t at = first; at < slen; at = rift_replace_find(s, slen, at + flen, &needle)) {
    if (n == room) {
      size_t *more = (size_t *)malloc(room * 2 * sizeof(size_t));
      if (!more) rift_trap("out of memory");
      memcpy(more, places, n * sizeof(size_t));
      if (places != few) free(places);
      places = more;
      room *= 2;
    }
    places[n++] = at;
    len -= flen;
    if (tlen > SIZE_MAX - len) rift_trap("out of memory");
    len += tlen;
  }
  if (needle.back) free(needle.back);
  RiftText *out = rift_text_alloc_in(NULL, len);
  size_t pos = 0, used = 0;
  for (size_t k = 0; k < n; k++) {
    memcpy(out->data + used, s + pos, places[k] - pos);
    used += places[k] - pos;
    memcpy(out->data + used, to, tlen);
    used += tlen;
    pos = places[k] + flen;
  }
  if (places != few) free(places);
  memcpy(out->data + used, s + pos, slen - pos);
  return (RiftVal){ .tag = RK_TEXT, .vtag = 1, .data.p = out };
}

static bool rift_cp_in_text(uint32_t cp, const uint8_t *set, size_t slen) {
  size_t i = 0;
  while (i < slen) {
    uint32_t c = 0;
    size_t step = rift_utf8_decode_one(set + i, slen - i, &c);
    if (c == cp) return true;
    i += step ? step : 1;
  }
  return false;
}

/* The characters with the property White_Space, as `char::is_whitespace`. */
static inline bool rift_is_space(uint32_t c) {
  if (c < 128) return c == ' ' || (c >= 9 && c <= 13);
  return c == 0x85 || c == 0xA0 || c == 0x1680 || (c >= 0x2000 && c <= 0x200A) || c == 0x2028 ||
         c == 0x2029 || c == 0x202F || c == 0x205F || c == 0x3000;
}

static RiftVal rift_text_trim(RiftVal s_v) {
  const unsigned char *s = (const unsigned char *)rift_text_str(s_v);
  size_t len = rift_text_byte_len(s_v);
  size_t a = 0, b = len;
  while (a < b) {
    uint32_t c = 0;
    size_t step = rift_utf8_decode_one(s + a, b - a, &c);
    if (!step || !rift_is_space(c)) break;
    a += step;
  }
  while (b > a) {
    size_t prev = b - 1;
    while (prev > a && (s[prev] & 0xC0) == 0x80) prev--;
    uint32_t c = 0;
    if (!rift_utf8_decode_one(s + prev, b - prev, &c) || !rift_is_space(c)) break;
    b = prev;
  }
  if (b - a == len) return rift_dup(s_v);
  return rift_text_new((const char *)(s + a), b - a);
}

static RiftVal rift_text_trim_set(RiftVal s_v, RiftVal set_v) {
  const uint8_t *s = (const uint8_t *)rift_text_str(s_v);
  size_t slen = rift_text_byte_len(s_v);
  const uint8_t *set = (const uint8_t *)rift_text_str(set_v);
  size_t set_len = rift_text_byte_len(set_v);
  if (slen == 0 || set_len == 0) return rift_dup(s_v);
  size_t start = 0;
  while (start < slen) {
    uint32_t cp = 0;
    size_t step = rift_utf8_decode_one(s + start, slen - start, &cp);
    if (!step || !rift_cp_in_text(cp, set, set_len)) break;
    start += step;
  }
  size_t end = slen;
  while (end > start) {
    size_t prev = end - 1;
    while (prev > start && (s[prev] & 0xC0) == 0x80) prev--;
    uint32_t cp = 0;
    size_t step = rift_utf8_decode_one(s + prev, end - prev, &cp);
    if (!step || !rift_cp_in_text(cp, set, set_len)) break;
    end = prev;
  }
  if (end - start == slen) return rift_dup(s_v);
  return rift_text_new((const char *)(s + start), end - start);
}

static bool rift_eq_ignore_ascii_bytes(const uint8_t *a, size_t la, const uint8_t *b, size_t lb) {
  if (la != lb) return false;
  for (size_t i = 0; i < la; i++) {
    uint8_t ca = a[i], cb = b[i];
    if (ca >= 'A' && ca <= 'Z') ca = (uint8_t)(ca + 32);
    if (cb >= 'A' && cb <= 'Z') cb = (uint8_t)(cb + 32);
    if (ca != cb) return false;
  }
  return true;
}

static bool rift_text_eq_ignore_ascii(RiftVal a, RiftVal b) {
  return rift_eq_ignore_ascii_bytes(
      (const uint8_t *)rift_text_str(a), rift_text_byte_len(a),
      (const uint8_t *)rift_text_str(b), rift_text_byte_len(b));
}

static RiftVal rift_text_chars(RiftVal s_v) {
  const uint8_t *s = (const uint8_t *)rift_text_str(s_v);
  size_t slen = rift_text_byte_len(s_v);
  RiftList *out = rift_list_alloc(LK_VAL, 4);
  size_t i = 0;
  while (i < slen) {
    uint32_t cp = 0;
    size_t step = rift_utf8_decode_one(s + i, slen - i, &cp);
    if (!step) step = 1;
    rift_list_grow(out);
    ((RiftVal *)out->data)[out->len++] = rift_text_new((const char *)(s + i), step);
    i += step;
  }
  return rift_val_list(out);
}

/* The loop test guarantees that at least one byte remains. The common
   characters of two and three bytes are read here, and the others, the last
   bytes of the text and invalid bytes by the function for one character. */
static inline int64_t rift_next_code(const uint8_t *s, size_t len, size_t *i) {
  const uint8_t *p = s + *i;
  uint32_t lead = p[0];
  if (lead < 0x80) { *i += 1; return lead; }
  if (len - *i >= 3) {
    uint32_t b = p[1] ^ 0x80u, c = p[2] ^ 0x80u;
    if (lead - 0xc2 < 0x1e && b < 0x40) { *i += 2; return ((lead & 0x1f) << 6) | b; }
    /* E0 and ED restrict the second byte. */
    if (lead - 0xe1 < 0x0f && lead != 0xed && (b | c) < 0x40) {
      *i += 3;
      return ((lead & 0x0f) << 12) | (b << 6) | c;
    }
  }
  uint32_t cp = 0;
  size_t step = rift_utf8_decode_one(p, len - *i, &cp);
  if (!step) { cp = p[0]; step = 1; }
  *i += step;
  return (int64_t)cp;
}

static RiftVal rift_text_codes(RiftVal s_v) {
  const uint8_t *s = (const uint8_t *)rift_text_str(s_v);
  size_t slen = rift_text_byte_len(s_v);
  int64_t count = rift_text_length(s_v);
  if ((uint64_t)count > SIZE_MAX / sizeof(int64_t)) rift_trap("out of memory");
  RiftList *out = rift_list_alloc(LK_INT, count);
  if ((size_t)count == slen) {
    int64_t *codes = (int64_t *)out->data;
    for (size_t j = 0; j < slen; j++) codes[j] = s[j];
    out->len = count;
    return rift_val_list(out);
  }
  /* Keep the growth check for malformed input. An invalid continuation
     byte can produce a code even though it did not contribute to count. */
  size_t i = 0;
  while (i < slen) {
    rift_list_grow(out);
    ((int64_t *)out->data)[out->len++] = rift_next_code(s, slen, &i);
  }
  return rift_val_list(out);
}

/* A local code list can keep the text itself for ASCII. Non-ASCII
   inputs use the ordinary list so repeated indexing stays constant time. */
static RiftVal rift_code_view(RiftVal text, RiftSpan *ascii) {
  RiftSpan span = rift_span(text);
  for (size_t i = 0; i < span.len; i++) {
    if ((uint8_t)span.data[i] >= 128) {
      *ascii = (RiftSpan){ NULL, 0 };
      return rift_text_codes(text);
    }
  }
  *ascii = span;
  return rift_dup(text);
}

static inline int64_t rift_code_at(RiftVal codes, RiftSpan ascii, int64_t i) {
  if (!ascii.data) return (int64_t)rift_list_get_word(codes, i);
  if ((uint64_t)i >= ascii.len) rift_trap("list index out of range");
  return ascii.data[i];
}

static RiftVal rift_text_of_codes(RiftVal codes_v) {
  const RiftList *l = (codes_v.tag == RK_LIST) ? (const RiftList *)codes_v.data.p : NULL;
  int64_t len = l ? l->len : 0;
  /* Validate before allocating. Each scalar adds at most three extra bytes. */
  if ((uint64_t)len > SIZE_MAX / 4) rift_trap("out of memory");
  size_t bytes = (size_t)len;
  for (int64_t i = 0; i < len; i++) {
    int64_t c = rift_arr_i64_at(l, i);
    if (c < 0 || c > 0x10FFFF || (c >= 0xD800 && c <= 0xDFFF)) {
      rift_trap("text_of_codes: invalid Unicode code point");
    }
    bytes += (c >= 0x80) + (c >= 0x800) + (c >= 0x10000);
  }
  RiftText *t = rift_text_alloc_in(NULL, bytes);
  if (bytes == (size_t)len) {
    for (int64_t i = 0; i < len; i++) t->data[i] = (char)rift_arr_i64_at(l, i);
  } else {
    uint8_t *dst = (uint8_t *)t->data;
    for (int64_t i = 0; i < len; i++) {
      dst += rift_utf8_encode_one((uint32_t)rift_arr_i64_at(l, i), dst);
    }
  }
  return (RiftVal){ .tag = RK_TEXT, .vtag = 1, .data.p = t };
}

static RiftVal rift_text_of_bytes(RiftVal b_v) {
  const uint8_t *p = rift_bytes_ptr(b_v);
  size_t len = (size_t)rift_bytes_len(b_v);
  if (!rift_utf8_valid(p, len)) return rift_val_variant_unit(1);
  return rift_val_some(rift_text_new((const char *)p, len));
}

static RiftVal rift_decode_lossy(const uint8_t *p, size_t len) {
  if (rift_utf8_valid(p, len)) return rift_text_new((const char *)p, len);
  RiftStrBuf sb = { NULL, 0, 0 };
  size_t i = 0;
  while (i < len) {
    uint32_t cp = 0;
    size_t step = rift_utf8_decode_one(p + i, len - i, &cp);
    if (step > 0) {
      rift_sb_putn(&sb, (const char *)(p + i), step);
      i += step;
    } else {
      rift_sb_putn(&sb, "\xEF\xBF\xBD", 3);
      /* One replacement per maximal valid prefix of a broken sequence.
         A restricted second byte can invalidate the lead by itself. */
      uint8_t lead = p[i++];
      if (lead >= 0xe0 && lead <= 0xf4 && i < len) {
        uint8_t low = lead == 0xe0 ? 0xa0 : lead == 0xf0 ? 0x90 : 0x80;
        uint8_t high = lead == 0xed ? 0x9f : lead == 0xf4 ? 0x8f : 0xbf;
        if (p[i] >= low && p[i] <= high) {
          i++;
          if (lead >= 0xf0 && i < len && (p[i] & 0xc0) == 0x80) i++;
        }
      }
    }
  }
  RiftVal out = rift_text_new(sb.buf ? sb.buf : "", sb.len);
  free(sb.buf);
  return out;
}

static RiftVal rift_text_of_bytes_lossy(RiftVal v) {
  return rift_decode_lossy(rift_bytes_ptr(v), (size_t)rift_bytes_len(v));
}

static RiftVal rift_decode_slice(RiftVal bytes, int64_t start, int64_t end) {
  if (start < 0 || start > end || end > rift_bytes_len(bytes)) rift_trap("bytes_slice out of range");
  return rift_decode_lossy(rift_bytes_ptr(bytes) + start, (size_t)(end - start));
}

static int rift_hex_val(uint8_t c) {
  if (c >= '0' && c <= '9') return c - '0';
  if (c >= 'a' && c <= 'f') return c - 'a' + 10;
  if (c >= 'A' && c <= 'F') return c - 'A' + 10;
  return -1;
}

static RiftVal rift_percent_encode(RiftVal b_v) {
  static const char hex[] = "0123456789ABCDEF";
  const uint8_t *p = rift_bytes_ptr(b_v);
  size_t len = (size_t)rift_bytes_len(b_v);
  RiftStrBuf sb = { NULL, 0, 0 };
  for (size_t i = 0; i < len; i++) {
    uint8_t c = p[i];
    if ((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') ||
        c == '-' || c == '.' || c == '_' || c == '~') {
      rift_sb_putc(&sb, (char)c);
    } else {
      char enc[3] = { '%', hex[c >> 4], hex[c & 0x0F] };
      rift_sb_putn(&sb, enc, 3);
    }
  }
  RiftVal out = rift_text_new(sb.buf ? sb.buf : "", sb.len);
  free(sb.buf);
  return out;
}

static RiftVal rift_percent_decode(RiftVal b_v) {
  const uint8_t *p = rift_bytes_ptr(b_v);
  size_t len = (size_t)rift_bytes_len(b_v);
  RiftBytes *out = rift_bytes_alloc((int64_t)len);
  for (size_t i = 0; i < len; i++) {
    if (p[i] == '%') {
      if (i + 2 >= len) { rift_drop(rift_val_bytes(out)); return rift_val_variant_unit(1); }
      int hi = rift_hex_val(p[i + 1]), lo = rift_hex_val(p[i + 2]);
      if (hi < 0 || lo < 0) { rift_drop(rift_val_bytes(out)); return rift_val_variant_unit(1); }
      out->data[out->len++] = (uint8_t)((hi << 4) | lo);
      i += 2;
    } else {
      out->data[out->len++] = p[i];
    }
  }
  return rift_val_some(rift_val_bytes(out));
}

/* --- Extended Bytes helpers ------------------------------------------------------------- */

static RiftVal rift_bytes_concat(RiftVal a_v, RiftVal b_v) {
  int64_t lb = rift_bytes_len(b_v);
  if (lb == 0) return a_v;
  RiftBytes *a = (a_v.tag == RK_BYTES) ? (RiftBytes *)a_v.data.p : NULL;
  int64_t la = a ? a->len : 0;
  int64_t need = la + lb;
  if (a && rift_count(a) == 1) {
    if (need > a->cap) {
      int64_t ncap = a->cap < 4 ? 4 : a->cap;
      while (ncap < need) ncap *= 2;
      uint8_t *nd = (uint8_t *)realloc(a->data, (size_t)ncap);
      if (!nd) rift_trap("out of memory");
      a->data = nd;
      a->cap = ncap;
    }
    memcpy(a->data + la, rift_bytes_ptr(b_v), (size_t)lb);
    a->len = need;
    return a_v;
  }
  RiftBytes *n = rift_bytes_alloc(need);
  if (la > 0) memcpy(n->data, rift_bytes_ptr(a_v), (size_t)la);
  memcpy(n->data + la, rift_bytes_ptr(b_v), (size_t)lb);
  n->len = need;
  rift_drop(a_v);
  return rift_val_bytes(n);
}

static RiftVal rift_bytes_set(RiftVal b_v, int64_t idx, uint8_t byte) {
  RiftBytes *b = (b_v.tag == RK_BYTES) ? (RiftBytes *)b_v.data.p : NULL;
  if (!b || idx < 0 || idx >= b->len) rift_trap("bytes index out of range");
  if (rift_count(b) == 1) {
    b->data[idx] = byte;
    return b_v;
  }
  RiftBytes *n = rift_bytes_alloc(b->len);
  n->len = b->len;
  memcpy(n->data, b->data, (size_t)b->len);
  n->data[idx] = byte;
  rift_drop(b_v);
  return rift_val_bytes(n);
}

static RiftVal rift_bytes_find(RiftVal b_v, RiftVal part_v, int64_t from) {
  const uint8_t *b = rift_bytes_ptr(b_v);
  int64_t blen = rift_bytes_len(b_v);
  const uint8_t *p = rift_bytes_ptr(part_v);
  int64_t plen = rift_bytes_len(part_v);
  if (from < 0 || from > blen) rift_trap("bytes_find: start out of range");
  size_t at = rift_search_scan((const char *)b + from, (size_t)(blen - from),
                               (const char *)p, (size_t)plen);
  return at == SIZE_MAX ? rift_val_variant_unit(1) : rift_val_some(rift_val_int(from + (int64_t)at));
}

static RiftVal rift_bytes_find_byte(RiftVal b_v, uint8_t byte, int64_t from) {
  const uint8_t *b = rift_bytes_ptr(b_v);
  int64_t blen = rift_bytes_len(b_v);
  if (from < 0 || from > blen) rift_trap("bytes_find_byte: start out of range");
  if (from == blen) return rift_val_variant_unit(1);
  const uint8_t *hit = (const uint8_t *)memchr(b + from, byte, (size_t)(blen - from));
  if (!hit) return rift_val_variant_unit(1);
  return rift_val_some(rift_val_int((int64_t)(hit - b)));
}

static bool rift_bytes_starts_with(RiftVal b_v, RiftVal pre_v) {
  int64_t bl = rift_bytes_len(b_v), pl = rift_bytes_len(pre_v);
  if (pl > bl) return false;
  return pl == 0 || memcmp(rift_bytes_ptr(b_v), rift_bytes_ptr(pre_v), (size_t)pl) == 0;
}

static bool rift_bytes_ends_with(RiftVal b_v, RiftVal suf_v) {
  int64_t bl = rift_bytes_len(b_v), sl = rift_bytes_len(suf_v);
  if (sl > bl) return false;
  return sl == 0 || memcmp(rift_bytes_ptr(b_v) + (bl - sl), rift_bytes_ptr(suf_v), (size_t)sl) == 0;
}

static RiftVal rift_bytes_split(RiftVal b_v, RiftVal sep_v) {
  return rift_split_values(b_v, (const char *)rift_bytes_ptr(b_v), (size_t)rift_bytes_len(b_v),
                           (const char *)rift_bytes_ptr(sep_v), (size_t)rift_bytes_len(sep_v), true);
}

static RiftVal rift_bytes_trim(RiftVal b_v) {
  const uint8_t *b = rift_bytes_ptr(b_v);
  int64_t len = rift_bytes_len(b_v);
  int64_t s = 0, e = len;
  while (s < e && (b[s] == ' ' || b[s] == '\t')) s++;
  while (e > s && (b[e - 1] == ' ' || b[e - 1] == '\t')) e--;
  return rift_bytes_from_slice(b + s, e - s);
}

static RiftVal rift_bytes_trim_set(RiftVal b_v, RiftVal set_v) {
  const uint8_t *b = rift_bytes_ptr(b_v);
  int64_t len = rift_bytes_len(b_v);
  const uint8_t *set = rift_bytes_ptr(set_v);
  int64_t set_len = rift_bytes_len(set_v);
  bool mask[256];
  memset(mask, 0, sizeof(mask));
  for (int64_t i = 0; i < set_len; i++) mask[set[i]] = true;
  int64_t s = 0, e = len;
  while (s < e && mask[b[s]]) s++;
  while (e > s && mask[b[e - 1]]) e--;
  return rift_bytes_from_slice(b + s, e - s);
}

static RiftVal rift_bytes_case_ascii(RiftVal b_v, bool upper) {
  RiftBytes *b = (b_v.tag == RK_BYTES) ? (RiftBytes *)b_v.data.p : NULL;
  int64_t len = b ? b->len : 0;
  if (len == 0) return b_v;
  uint8_t *dst = NULL;
  RiftBytes *out = NULL;
  if (rift_count(b) == 1) {
    dst = b->data;
  } else {
    out = rift_bytes_alloc(len);
    out->len = len;
    memcpy(out->data, b->data, (size_t)len);
    dst = out->data;
  }
  if (upper) {
    for (int64_t i = 0; i < len; i++) if (dst[i] >= 'a' && dst[i] <= 'z') dst[i] = (uint8_t)(dst[i] - 32);
  } else {
    for (int64_t i = 0; i < len; i++) if (dst[i] >= 'A' && dst[i] <= 'Z') dst[i] = (uint8_t)(dst[i] + 32);
  }
  if (!out) return b_v;
  rift_drop(b_v);
  return rift_val_bytes(out);
}

static bool rift_bytes_eq_ignore_ascii(RiftVal a, RiftVal b) {
  return rift_eq_ignore_ascii_bytes(
      rift_bytes_ptr(a), (size_t)rift_bytes_len(a),
      rift_bytes_ptr(b), (size_t)rift_bytes_len(b));
}

static RiftVal rift_bytes_of_list(RiftVal l_v) {
  const RiftList *l = (l_v.tag == RK_LIST) ? (const RiftList *)l_v.data.p : NULL;
  int64_t len = l ? l->len : 0;
  RiftBytes *out = rift_bytes_alloc(len);
  out->len = len;
  for (int64_t i = 0; i < len; i++) out->data[i] = (uint8_t)rift_arr_i64_at(l, i);
  return rift_val_bytes(out);
}

static RiftVal rift_list_of_bytes(RiftVal b_v) {
  const uint8_t *p = rift_bytes_ptr(b_v);
  int64_t len = rift_bytes_len(b_v);
  RiftList *out = rift_list_alloc(LK_U8, len);
  out->len = len;
  if (len > 0) memcpy(out->data, p, (size_t)len);
  return rift_val_list(out);
}

static RiftVal rift_bytes_pack_f32_le(RiftVal items) {
  const RiftList *l = (const RiftList *)items.data.p;
  int64_t n = l ? l->len : 0;
  RiftBytes *out = rift_bytes_alloc(4 * n);
  out->len = 4 * n;
  for (int64_t i = 0; i < n; i++) {
    float x = (float)rift_arr_f64_at(l, i);
    uint32_t bits = 0x7fc00000;
    if (!isnan(x)) memcpy(&bits, &x, sizeof(bits));
    for (int j = 0; j < 4; j++) out->data[4*i+j] = (uint8_t)(bits >> (8*j));
  }
  return rift_val_bytes(out);
}

static RiftVal rift_bytes_unpack_f32_le(RiftVal b) {
  int64_t len = rift_bytes_len(b);
  if (len % 4) return rift_val_variant_unit(1);
  RiftList *out = rift_list_alloc(LK_F64, len / 4);
  out->len = len / 4;
  for (int64_t i = 0; i < out->len; i++) {
    uint32_t bits = (uint32_t)rift_bytes_read(b, 4*i, 4, false);
    float x;
    memcpy(&x, &bits, sizeof(x));
    ((double *)out->data)[i] = (double)x;
  }
  return rift_val_some(rift_val_list(out));
}

static RiftVal rift_bytes_of_hex(RiftVal s_v) {
  const uint8_t *s = (const uint8_t *)rift_text_str(s_v);
  size_t len = rift_text_byte_len(s_v);
  if (len % 2 != 0) return rift_val_variant_unit(1);
  int64_t blen = (int64_t)(len / 2);
  RiftBytes *out = rift_bytes_alloc(blen);
  for (int64_t i = 0; i < blen; i++) {
    int hi = rift_hex_val(s[i * 2]), lo = rift_hex_val(s[i * 2 + 1]);
    if (hi < 0 || lo < 0) { rift_drop(rift_val_bytes(out)); return rift_val_variant_unit(1); }
    out->data[out->len++] = (uint8_t)((hi << 4) | lo);
  }
  return rift_val_some(rift_val_bytes(out));
}

static RiftVal rift_base64_encode_impl(RiftVal b_v, const char *alpha, bool pad) {
  const uint8_t *src = rift_bytes_ptr(b_v);
  int64_t len = rift_bytes_len(b_v);
  int64_t full = len / 3;
  int64_t rem = len % 3;
  size_t tail = (rem == 0) ? 0 : (pad ? 4 : (size_t)(rem + 1));
  size_t out_len = (size_t)full * 4 + tail;
  RiftText *t = rift_text_alloc_in(NULL, out_len);
  char *dst = t->data;
  size_t pos = 0;
  for (int64_t i = 0; i < full; i++) {
    uint8_t b0 = src[i * 3], b1 = src[i * 3 + 1], b2 = src[i * 3 + 2];
    dst[pos++] = alpha[b0 >> 2];
    dst[pos++] = alpha[((b0 & 0x03) << 4) | (b1 >> 4)];
    dst[pos++] = alpha[((b1 & 0x0f) << 2) | (b2 >> 6)];
    dst[pos++] = alpha[b2 & 0x3f];
  }
  if (rem == 1) {
    uint8_t b0 = src[full * 3];
    dst[pos++] = alpha[b0 >> 2];
    dst[pos++] = alpha[(b0 & 0x03) << 4];
    if (pad) { dst[pos++] = '='; dst[pos++] = '='; }
  } else if (rem == 2) {
    uint8_t b0 = src[full * 3], b1 = src[full * 3 + 1];
    dst[pos++] = alpha[b0 >> 2];
    dst[pos++] = alpha[((b0 & 0x03) << 4) | (b1 >> 4)];
    dst[pos++] = alpha[(b1 & 0x0f) << 2];
    if (pad) { dst[pos++] = '='; }
  }
  RiftVal v;
  v.tag = RK_TEXT;
  v.vtag = 1;
  v.data.p = t;
  return v;
}

static RiftVal rift_base64_encode(RiftVal b_v) {
  static const char ALPHA[65] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  return rift_base64_encode_impl(b_v, ALPHA, true);
}

static RiftVal rift_base64url_encode(RiftVal b_v) {
  static const char ALPHA[65] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
  return rift_base64_encode_impl(b_v, ALPHA, false);
}

static inline int rift_b64_val(uint8_t c, bool url) {
  if (c >= 'A' && c <= 'Z') return (int)(c - 'A');
  if (c >= 'a' && c <= 'z') return (int)(c - 'a' + 26);
  if (c >= '0' && c <= '9') return (int)(c - '0' + 52);
  if (!url && c == '+') return 62;
  if (!url && c == '/') return 63;
  if (url && c == '-') return 62;
  if (url && c == '_') return 63;
  return -1;
}

static RiftVal rift_base64_decode_impl(RiftVal s_v, bool url) {
  const uint8_t *src = (const uint8_t *)rift_text_str(s_v);
  size_t len = rift_text_byte_len(s_v);
  if (len == 0) return rift_val_some(rift_bytes_from_slice(NULL, 0));
  size_t body_len = len;
  if (!url) {
    if (len % 4 != 0) return rift_val_variant_unit(1);
    if (len >= 2 && src[len - 1] == '=' && src[len - 2] == '=') body_len = len - 2;
    else if (src[len - 1] == '=') body_len = len - 1;
  } else if (src[len - 1] == '=') {
    if (len % 4 != 0) return rift_val_variant_unit(1);
    if (len >= 2 && src[len - 2] == '=') body_len = len - 2;
    else body_len = len - 1;
  }
  size_t rem = body_len % 4;
  if (rem == 1) return rift_val_variant_unit(1);
  size_t full = body_len / 4;
  int64_t cap = (int64_t)(full * 3 + (rem > 0 ? rem - 1 : 0));
  RiftBytes *out = rift_bytes_alloc(cap);
  for (size_t i = 0; i < full; i++) {
    int v0 = rift_b64_val(src[i * 4], url);
    int v1 = rift_b64_val(src[i * 4 + 1], url);
    int v2 = rift_b64_val(src[i * 4 + 2], url);
    int v3 = rift_b64_val(src[i * 4 + 3], url);
    if (v0 < 0 || v1 < 0 || v2 < 0 || v3 < 0) {
      rift_drop(rift_val_bytes(out));
      return rift_val_variant_unit(1);
    }
    out->data[out->len++] = (uint8_t)((v0 << 2) | (v1 >> 4));
    out->data[out->len++] = (uint8_t)(((v1 & 0x0f) << 4) | (v2 >> 2));
    out->data[out->len++] = (uint8_t)(((v2 & 0x03) << 6) | v3);
  }
  if (rem == 2) {
    int v0 = rift_b64_val(src[full * 4], url);
    int v1 = rift_b64_val(src[full * 4 + 1], url);
    if (v0 < 0 || v1 < 0 || (v1 & 0x0f) != 0) {
      rift_drop(rift_val_bytes(out));
      return rift_val_variant_unit(1);
    }
    out->data[out->len++] = (uint8_t)((v0 << 2) | (v1 >> 4));
  } else if (rem == 3) {
    int v0 = rift_b64_val(src[full * 4], url);
    int v1 = rift_b64_val(src[full * 4 + 1], url);
    int v2 = rift_b64_val(src[full * 4 + 2], url);
    if (v0 < 0 || v1 < 0 || v2 < 0 || (v2 & 0x03) != 0) {
      rift_drop(rift_val_bytes(out));
      return rift_val_variant_unit(1);
    }
    out->data[out->len++] = (uint8_t)((v0 << 2) | (v1 >> 4));
    out->data[out->len++] = (uint8_t)(((v1 & 0x0f) << 4) | (v2 >> 2));
  }
  return rift_val_some(rift_val_bytes(out));
}

static RiftVal rift_base64_decode(RiftVal s_v) {
  return rift_base64_decode_impl(s_v, false);
}

static RiftVal rift_base64url_decode(RiftVal s_v) {
  return rift_base64_decode_impl(s_v, true);
}

typedef struct {
  uint32_t h[8];
  uint8_t buf[64];
  size_t buf_len;
  uint64_t total_len;
} RiftSha256;

static inline uint32_t rift_rotr32(uint32_t x, unsigned n) {
  return (x >> n) | (x << (32u - n));
}

static void rift_sha256_init(RiftSha256 *s) {
  s->h[0] = 0x6a09e667u; s->h[1] = 0xbb67ae85u; s->h[2] = 0x3c6ef372u; s->h[3] = 0xa54ff53au;
  s->h[4] = 0x510e527fu; s->h[5] = 0x9b05688cu; s->h[6] = 0x1f83d9abu; s->h[7] = 0x5be0cd19u;
  s->buf_len = 0;
  s->total_len = 0;
}

static void rift_sha256_compress(uint32_t h[8], const uint8_t block[64]) {
  static const uint32_t K[64] = {
    0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u, 0x923f82a4u, 0xab1c5ed5u,
    0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u, 0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u,
    0xe49b69c1u, 0xefbe4786u, 0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
    0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u, 0x06ca6351u, 0x14292967u,
    0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u, 0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u,
    0xa2bfe8a1u, 0xa81a664bu, 0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
    0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au, 0x5b9cca4fu, 0x682e6ff3u,
    0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u, 0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u
  };
  uint32_t w[64];
  for (int i = 0; i < 16; i++) {
    w[i] = ((uint32_t)block[i * 4] << 24) | ((uint32_t)block[i * 4 + 1] << 16)
         | ((uint32_t)block[i * 4 + 2] << 8) | (uint32_t)block[i * 4 + 3];
  }
  for (int i = 16; i < 64; i++) {
    uint32_t s0 = rift_rotr32(w[i - 15], 7) ^ rift_rotr32(w[i - 15], 18) ^ (w[i - 15] >> 3);
    uint32_t s1 = rift_rotr32(w[i - 2], 17) ^ rift_rotr32(w[i - 2], 19) ^ (w[i - 2] >> 10);
    w[i] = w[i - 16] + s0 + w[i - 7] + s1;
  }
  uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
  for (int i = 0; i < 64; i++) {
    uint32_t s1 = rift_rotr32(e, 6) ^ rift_rotr32(e, 11) ^ rift_rotr32(e, 25);
    uint32_t ch = (e & f) ^ ((~e) & g);
    uint32_t t1 = hh + s1 + ch + K[i] + w[i];
    uint32_t s0 = rift_rotr32(a, 2) ^ rift_rotr32(a, 13) ^ rift_rotr32(a, 22);
    uint32_t maj = (a & b) ^ (a & c) ^ (b & c);
    uint32_t t2 = s0 + maj;
    hh = g; g = f; f = e; e = d + t1;
    d = c; c = b; b = a; a = t1 + t2;
  }
  h[0] += a; h[1] += b; h[2] += c; h[3] += d;
  h[4] += e; h[5] += f; h[6] += g; h[7] += hh;
}

static void rift_sha256_update(RiftSha256 *s, const uint8_t *data, size_t len) {
  s->total_len += (uint64_t)len;
  size_t off = 0;
  if (s->buf_len > 0) {
    size_t take = 64 - s->buf_len;
    if (take > len) take = len;
    if (take > 0) memcpy(s->buf + s->buf_len, data, take);
    s->buf_len += take;
    off += take;
    if (s->buf_len == 64) {
      rift_sha256_compress(s->h, s->buf);
      s->buf_len = 0;
    }
  }
  while (off + 64 <= len) {
    rift_sha256_compress(s->h, data + off);
    off += 64;
  }
  if (off < len) {
    memcpy(s->buf, data + off, len - off);
    s->buf_len = len - off;
  }
}

static void rift_sha256_final(RiftSha256 *s, uint8_t out[32]) {
  uint64_t bit_len = s->total_len * 8ULL;
  s->buf[s->buf_len++] = 0x80;
  if (s->buf_len > 56) {
    memset(s->buf + s->buf_len, 0, 64 - s->buf_len);
    rift_sha256_compress(s->h, s->buf);
    s->buf_len = 0;
  }
  memset(s->buf + s->buf_len, 0, 56 - s->buf_len);
  for (int i = 0; i < 8; i++) {
    s->buf[56 + i] = (uint8_t)(bit_len >> (56 - i * 8));
  }
  rift_sha256_compress(s->h, s->buf);
  for (int i = 0; i < 8; i++) {
    out[i * 4] = (uint8_t)(s->h[i] >> 24);
    out[i * 4 + 1] = (uint8_t)(s->h[i] >> 16);
    out[i * 4 + 2] = (uint8_t)(s->h[i] >> 8);
    out[i * 4 + 3] = (uint8_t)(s->h[i]);
  }
}

static RiftVal rift_sha256(RiftVal b_v) {
  const uint8_t *p = rift_bytes_ptr(b_v);
  int64_t len = rift_bytes_len(b_v);
  RiftSha256 st;
  uint8_t out[32];
  rift_sha256_init(&st);
  if (len > 0) rift_sha256_update(&st, p, (size_t)len);
  rift_sha256_final(&st, out);
  return rift_bytes_from_slice(out, 32);
}

static RiftVal rift_hmac_sha256(RiftVal key_v, RiftVal data_v) {
  const uint8_t *kp = rift_bytes_ptr(key_v);
  int64_t klen = rift_bytes_len(key_v);
  const uint8_t *dp = rift_bytes_ptr(data_v);
  int64_t dlen = rift_bytes_len(data_v);
  uint8_t k_block[64];
  memset(k_block, 0, sizeof(k_block));
  if (klen > 64) {
    RiftSha256 ks;
    rift_sha256_init(&ks);
    rift_sha256_update(&ks, kp, (size_t)klen);
    rift_sha256_final(&ks, k_block);
  } else if (klen > 0) {
    memcpy(k_block, kp, (size_t)klen);
  }
  uint8_t ipad[64], opad[64];
  for (int i = 0; i < 64; i++) {
    ipad[i] = (uint8_t)(k_block[i] ^ 0x36);
    opad[i] = (uint8_t)(k_block[i] ^ 0x5c);
  }
  RiftSha256 inner;
  uint8_t inner_digest[32];
  rift_sha256_init(&inner);
  rift_sha256_update(&inner, ipad, 64);
  if (dlen > 0) rift_sha256_update(&inner, dp, (size_t)dlen);
  rift_sha256_final(&inner, inner_digest);

  RiftSha256 outer;
  uint8_t mac[32];
  rift_sha256_init(&outer);
  rift_sha256_update(&outer, opad, 64);
  rift_sha256_update(&outer, inner_digest, 32);
  rift_sha256_final(&outer, mac);
  return rift_bytes_from_slice(mac, 32);
}

static bool rift_bytes_eq_const(RiftVal a_v, RiftVal b_v) {
  int64_t la = rift_bytes_len(a_v), lb = rift_bytes_len(b_v);
  if (la != lb) return false;
  const uint8_t *pa = rift_bytes_ptr(a_v), *pb = rift_bytes_ptr(b_v);
  volatile uint8_t diff = 0;
  for (int64_t i = 0; i < la; i++) {
    diff = (uint8_t)(diff | (uint8_t)(pa[i] ^ pb[i]));
  }
  return diff == 0;
}

/* --- Extended List helpers -------------------------------------------------------------- */

static RiftVal rift_list_index_of(RiftVal lv, RiftVal needle) {
  int64_t n = rift_list_len(lv);
  for (int64_t i = 0; i < n; i++) {
    if (rift_val_eq(rift_list_borrow_val(lv, i), needle)) return rift_val_some(rift_val_int(i));
  }
  return rift_val_variant_unit(1);
}

static RiftVal rift_list_insert(RiftVal lv, int64_t idx, RiftVal item) {
  RiftList *l = (lv.tag == RK_LIST) ? (RiftList *)lv.data.p : NULL;
  int64_t len = l ? l->len : 0;
  if (idx < 0 || idx > len) rift_trap("list_insert: index out of range");
  uint8_t want = (l && l->kind != LK_EMPTY) ? l->kind : rift_list_kind_for_val(item);
  l = rift_list_unique(l, want);
  rift_list_grow(l);
  if (l->kind == LK_VAL) {
    RiftVal *arr = (RiftVal *)l->data;
    if (idx < l->len) memmove(arr + idx + 1, arr + idx, (size_t)(l->len - idx) * sizeof(RiftVal));
    arr[idx] = item;
  } else if (l->kind == LK_BOOL || l->kind == LK_U8) {
    uint8_t *arr = (uint8_t *)l->data;
    if (idx < l->len) memmove(arr + idx + 1, arr + idx, (size_t)(l->len - idx));
    arr[idx] = (uint8_t)item.data.u;
  } else {
    uint64_t *arr = (uint64_t *)l->data;
    if (idx < l->len) memmove(arr + idx + 1, arr + idx, (size_t)(l->len - idx) * sizeof(uint64_t));
    arr[idx] = item.data.u;
  }
  l->len += 1;
  return rift_val_list(l);
}

static RiftVal rift_list_remove(RiftVal lv, int64_t idx) {
  RiftList *l = (lv.tag == RK_LIST) ? (RiftList *)lv.data.p : NULL;
  if (!l || idx < 0 || idx >= l->len) rift_trap("list_remove: index out of range");
  l = rift_list_unique(l, l->kind);
  if (l->kind == LK_VAL) {
    RiftVal *arr = (RiftVal *)l->data;
    rift_drop(arr[idx]);
    if (idx + 1 < l->len) memmove(arr + idx, arr + idx + 1, (size_t)(l->len - idx - 1) * sizeof(RiftVal));
  } else if (l->kind == LK_BOOL || l->kind == LK_U8) {
    uint8_t *arr = (uint8_t *)l->data;
    if (idx + 1 < l->len) memmove(arr + idx, arr + idx + 1, (size_t)(l->len - idx - 1));
  } else {
    uint64_t *arr = (uint64_t *)l->data;
    if (idx + 1 < l->len) memmove(arr + idx, arr + idx + 1, (size_t)(l->len - idx - 1) * sizeof(uint64_t));
  }
  l->len -= 1;
  return rift_val_list(l);
}

static int rift_cmp_key_at(RiftVal keys_v, int64_t ia, int64_t ib, bool unsigned_int) {
  RiftList *l = (RiftList *)keys_v.data.p;
  if (l->kind == LK_INT) {
    if (unsigned_int) {
      uint64_t a = ((uint64_t *)l->data)[ia], b = ((uint64_t *)l->data)[ib];
      return (a > b) - (a < b);
    }
    int64_t a = ((int64_t *)l->data)[ia], b = ((int64_t *)l->data)[ib];
    return (a > b) - (a < b);
  }
  if (l->kind == LK_F64) {
    return rift_cmp_f64(&((double *)l->data)[ia], &((double *)l->data)[ib]);
  }
  if (l->kind == LK_BOOL || l->kind == LK_U8) {
    uint8_t a = ((uint8_t *)l->data)[ia], b = ((uint8_t *)l->data)[ib];
    return (a > b) - (a < b);
  }
  RiftVal a = ((RiftVal *)l->data)[ia], b = ((RiftVal *)l->data)[ib];
  if (a.tag == RK_INT && b.tag == RK_INT && unsigned_int) {
    return (a.data.u > b.data.u) - (a.data.u < b.data.u);
  }
  return rift_cmp_val_order(&a, &b);
}

static void rift_msort_idx(int64_t *idx, int64_t *tmp, int64_t lo, int64_t hi, RiftVal keys_v, bool unsigned_int) {
  if (hi - lo <= 1) return;
  int64_t mid = lo + (hi - lo) / 2;
  rift_msort_idx(idx, tmp, lo, mid, keys_v, unsigned_int);
  rift_msort_idx(idx, tmp, mid, hi, keys_v, unsigned_int);
  int64_t i = lo, j = mid, k = lo;
  while (i < mid && j < hi) {
    if (rift_cmp_key_at(keys_v, idx[i], idx[j], unsigned_int) <= 0) tmp[k++] = idx[i++];
    else tmp[k++] = idx[j++];
  }
  while (i < mid) tmp[k++] = idx[i++];
  while (j < hi) tmp[k++] = idx[j++];
  memcpy(idx + lo, tmp + lo, (size_t)(hi - lo) * sizeof(int64_t));
}

static RiftVal rift_list_sort_by_keys(RiftVal items_v, RiftVal keys_v, bool unsigned_int) {
  int64_t n = rift_list_len(items_v);
  int64_t kn = rift_list_len(keys_v);
  if (n != kn) rift_trap("list_sort_by_keys: lists must have the same length");
  if (n < 2) return rift_dup(items_v);
  int64_t *idx = (int64_t *)malloc((size_t)n * sizeof(int64_t));
  int64_t *tmp = (int64_t *)malloc((size_t)n * sizeof(int64_t));
  if (!idx || !tmp) { free(idx); free(tmp); rift_trap("out of memory"); }
  for (int64_t i = 0; i < n; i++) idx[i] = i;
  rift_msort_idx(idx, tmp, 0, n, keys_v, unsigned_int);
  free(tmp);
  RiftList *src = (RiftList *)items_v.data.p;
  RiftList *out = rift_list_alloc(src->kind, n);
  out->len = n;
  if (src->kind == LK_VAL) {
    RiftVal *sa = (RiftVal *)src->data, *da = (RiftVal *)out->data;
    for (int64_t i = 0; i < n; i++) da[i] = rift_dup(sa[idx[i]]);
  } else if (src->kind == LK_BOOL || src->kind == LK_U8) {
    uint8_t *sa = (uint8_t *)src->data, *da = (uint8_t *)out->data;
    for (int64_t i = 0; i < n; i++) da[i] = sa[idx[i]];
  } else {
    uint64_t *sa = (uint64_t *)src->data, *da = (uint64_t *)out->data;
    for (int64_t i = 0; i < n; i++) da[i] = sa[idx[i]];
  }
  free(idx);
  return rift_val_list(out);
}

/* --- CLI / IO / Env / Clock / Random / Filesystem helpers ------------------------------- */

static void rift_set_exit_status(int64_t status) {
  if (status < 0 || status > 255) rift_trap("exit status must be from 0 to 255");
  #if defined(_MSC_VER) && !defined(__clang__)
  InterlockedExchange64(&rift_exit_status, status);
#else
  __atomic_store_n(&rift_exit_status, status, __ATOMIC_RELAXED);
#endif
}

/* Keep one line together even when several tasks write to the stream.
   The text may contain zero bytes. Only the optional prefix is a C string. */
static void rift_write_line(FILE *stream, const char *prefix, RiftVal text) {
#ifdef _WIN32
  _lock_file(stream);
#else
  flockfile(stream);
#endif
  if (prefix) fputs(prefix, stream);
  fwrite(rift_text_str(text), 1, rift_text_byte_len(text), stream);
  fputc('\n', stream);
#ifdef _WIN32
  _unlock_file(stream);
#else
  funlockfile(stream);
#endif
}

static void rift_print_raw(RiftVal text_v) {
  const char *s = rift_text_str(text_v);
  size_t len = rift_text_byte_len(text_v);
#ifndef _WIN32
  /* Take a SIGPIPE of this write, so that a closed pipe is an error of the program. A
     signal can be pending from before only where it was blocked already. */
  sigset_t pipe_set, old_set, pending;
  sigemptyset(&pipe_set);
  sigaddset(&pipe_set, SIGPIPE);
  bool masked = pthread_sigmask(SIG_BLOCK, &pipe_set, &old_set) == 0;
  bool had_pipe = masked && sigismember(&old_set, SIGPIPE) == 1 &&
                  sigpending(&pending) == 0 && sigismember(&pending, SIGPIPE) == 1;
#endif
  bool bad = (len > 0 && fwrite(s, 1, len, stdout) != len) || fflush(stdout) != 0;
#ifndef _WIN32
  if (masked) {
    if (bad && !had_pipe && sigpending(&pending) == 0 && sigismember(&pending, SIGPIPE) == 1) {
      int sig = 0;
      (void)sigwait(&pipe_set, &sig);
    }
    (void)pthread_sigmask(SIG_SETMASK, &old_set, NULL);
  }
#endif
  rift_drop(text_v);
  if (bad) rift_trap("cannot write output");
}

static RiftVal rift_term_size(void) {
#ifdef _WIN32
  HANDLE h = GetStdHandle(STD_OUTPUT_HANDLE);
  CONSOLE_SCREEN_BUFFER_INFO info;
  if (h == NULL || h == INVALID_HANDLE_VALUE || !GetConsoleScreenBufferInfo(h, &info)) {
    return rift_val_variant_unit(1);
  }
  int64_t cols = (int64_t)info.srWindow.Right - (int64_t)info.srWindow.Left + 1;
  int64_t rows = (int64_t)info.srWindow.Bottom - (int64_t)info.srWindow.Top + 1;
  if (cols <= 0 || rows <= 0) return rift_val_variant_unit(1);
  return rift_val_some(rift_record_pair(rift_val_int(cols), rift_val_int(rows)));
#else
  if (!isatty(STDOUT_FILENO)) return rift_val_variant_unit(1);
  struct winsize ws;
  memset(&ws, 0, sizeof(ws));
  if (ioctl(STDOUT_FILENO, TIOCGWINSZ, &ws) != 0 || ws.ws_col == 0 || ws.ws_row == 0) {
    return rift_val_variant_unit(1);
  }
  return rift_val_some(rift_record_pair(rift_val_int((int64_t)ws.ws_col), rift_val_int((int64_t)ws.ws_row)));
#endif
}

#ifdef _WIN32
static volatile LONG rift_tty_spin = 0;
static void rift_tty_lock_acquire(void) {
  while (InterlockedExchange(&rift_tty_spin, 1) != 0) Sleep(0);
}
static void rift_tty_lock_release(void) {
  InterlockedExchange(&rift_tty_spin, 0);
}
static DWORD rift_saved_console_in_mode = 0;
static HANDLE rift_saved_console_in_handle = NULL;
static bool rift_saved_console_out_active = false;
static DWORD rift_saved_console_out_mode = 0;
static HANDLE rift_saved_console_out_handle = NULL;
#else
static pthread_mutex_t rift_tty_lock = PTHREAD_MUTEX_INITIALIZER;
static void rift_tty_lock_acquire(void) { pthread_mutex_lock(&rift_tty_lock); }
static void rift_tty_lock_release(void) { pthread_mutex_unlock(&rift_tty_lock); }
static int rift_saved_tty_fd = -1;
static struct termios rift_saved_termios;
#endif
static bool rift_raw_mode_active = false;
static bool rift_raw_mode_atexit_set = false;
static bool rift_raw_mode_shutting_down = false;

static bool rift_term_raw_restore_locked(void) {
#ifdef _WIN32
  bool ok = true;
  if (rift_saved_console_out_active &&
      rift_saved_console_out_handle != NULL &&
      rift_saved_console_out_handle != INVALID_HANDLE_VALUE) {
    if (SetConsoleMode(rift_saved_console_out_handle, rift_saved_console_out_mode)) {
      rift_saved_console_out_active = false;
      rift_saved_console_out_handle = NULL;
    } else {
      ok = false;
    }
  }
  if (rift_raw_mode_active) {
    if (rift_saved_console_in_handle != NULL &&
        rift_saved_console_in_handle != INVALID_HANDLE_VALUE) {
      if (SetConsoleMode(rift_saved_console_in_handle, rift_saved_console_in_mode)) {
        rift_raw_mode_active = false;
        rift_saved_console_in_handle = NULL;
      } else {
        ok = false;
      }
    } else {
      rift_raw_mode_active = false;
    }
  }
  return ok;
#else
  if (!rift_raw_mode_active) return true;
  int fd = (rift_saved_tty_fd >= 0) ? rift_saved_tty_fd : STDIN_FILENO;
  if (tcsetattr(fd, TCSANOW, &rift_saved_termios) != 0) {
    return false;
  }
  if (rift_saved_tty_fd >= 0) {
    close(rift_saved_tty_fd);
    rift_saved_tty_fd = -1;
  }
  rift_raw_mode_active = false;
  return true;
#endif
}

static void rift_term_raw_restore_atexit(void) {
  rift_tty_lock_acquire();
  rift_raw_mode_shutting_down = true;
  (void)rift_term_raw_restore_locked();
  rift_tty_lock_release();
}

static RiftVal rift_term_raw_enter(void) {
  rift_tty_lock_acquire();
  if (rift_raw_mode_shutting_down) {
    rift_tty_lock_release();
    return rift_val_result_err(rift_val_text_lit("process is exiting"));
  }
  if (rift_raw_mode_active) {
    rift_tty_lock_release();
    return rift_val_result_ok(rift_val_unit());
  }
  if (!rift_raw_mode_atexit_set) {
    if (atexit(rift_term_raw_restore_atexit) != 0) {
      rift_tty_lock_release();
      return rift_val_result_err(rift_val_text_lit("cannot register terminal cleanup"));
    }
    rift_raw_mode_atexit_set = true;
  }
#ifdef _WIN32
  HANDLE h_in = GetStdHandle(STD_INPUT_HANDLE);
  DWORD mode = 0;
  if (h_in == NULL || h_in == INVALID_HANDLE_VALUE || !GetConsoleMode(h_in, &mode)) {
    rift_tty_lock_release();
    return rift_val_result_err(rift_val_text_lit("standard input is not a terminal"));
  }
  DWORD raw = (mode & ~(DWORD)(ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT)) | 0x0200u;
  if (!SetConsoleMode(h_in, raw)) {
    rift_tty_lock_release();
    return rift_val_result_err(rift_val_text_lit("cannot set raw terminal mode"));
  }
  rift_saved_console_in_handle = h_in;
  rift_saved_console_in_mode = mode;
  rift_raw_mode_active = true;
  HANDLE h_out = GetStdHandle(STD_OUTPUT_HANDLE);
  DWORD out_mode = 0;
  if (h_out != NULL && h_out != INVALID_HANDLE_VALUE &&
      GetConsoleMode(h_out, &out_mode) &&
      (out_mode & 0x0004u) == 0 &&
      SetConsoleMode(h_out, out_mode | 0x0004u)) {
    rift_saved_console_out_handle = h_out;
    rift_saved_console_out_mode = out_mode;
    rift_saved_console_out_active = true;
  }
#else
  if (!isatty(STDIN_FILENO)) {
    rift_tty_lock_release();
    return rift_val_result_err(rift_val_text_lit("standard input is not a terminal"));
  }
  int fd = fcntl(STDIN_FILENO, F_DUPFD_CLOEXEC, 0);
  if (fd < 0) {
    rift_tty_lock_release();
    return rift_val_result_err(rift_val_text_lit("cannot duplicate terminal descriptor"));
  }
  struct termios orig;
  if (tcgetattr(fd, &orig) != 0) {
    close(fd);
    rift_tty_lock_release();
    return rift_val_result_err(rift_val_text_lit("cannot read terminal mode"));
  }
  struct termios raw = orig;
  raw.c_iflag &= ~(tcflag_t)(IGNBRK | BRKINT | PARMRK | ISTRIP | INLCR | IGNCR | ICRNL | IXON);
  raw.c_oflag &= ~(tcflag_t)(OPOST);
  raw.c_lflag &= ~(tcflag_t)(ECHO | ECHONL | ICANON | ISIG | IEXTEN);
  raw.c_cflag &= ~(tcflag_t)(CSIZE | PARENB);
  raw.c_cflag |= (tcflag_t)(CS8);
  raw.c_cc[VMIN] = 1;
  raw.c_cc[VTIME] = 0;
  if (tcsetattr(fd, TCSANOW, &raw) != 0) {
    close(fd);
    rift_tty_lock_release();
    return rift_val_result_err(rift_val_text_lit("cannot set raw terminal mode"));
  }
  rift_saved_tty_fd = fd;
  rift_saved_termios = orig;
  rift_raw_mode_active = true;
#endif
  rift_tty_lock_release();
  return rift_val_result_ok(rift_val_unit());
}

static RiftVal rift_term_raw_exit(void) {
  rift_tty_lock_acquire();
#ifdef _WIN32
  if (!rift_raw_mode_active && !rift_saved_console_out_active) {
    rift_tty_lock_release();
    return rift_val_result_ok(rift_val_unit());
  }
#else
  if (!rift_raw_mode_active) {
    rift_tty_lock_release();
    return rift_val_result_ok(rift_val_unit());
  }
#endif
  bool ok = rift_term_raw_restore_locked();
  rift_tty_lock_release();
  if (!ok) {
    return rift_val_result_err(rift_val_text_lit("cannot restore terminal mode"));
  }
  return rift_val_result_ok(rift_val_unit());
}

static int rift_get_exit_status(void) {
#if defined(_MSC_VER) && !defined(__clang__)
  return (int)InterlockedCompareExchange64(&rift_exit_status, 0, 0);
#else
  return (int)__atomic_load_n(&rift_exit_status, __ATOMIC_RELAXED);
#endif
}

static RiftVal rift_env_get(RiftVal name_v) {
  const char *val = getenv(rift_text_str(name_v));
#ifndef _WIN32
  if (val && !rift_utf8_valid((const uint8_t *)val, strlen(val))) val = NULL;
#endif
  RiftVal out = val ? rift_val_some(rift_text_new(val, strlen(val))) : rift_val_variant_unit(1);
  rift_drop(name_v);
  return out;
}

static int64_t rift_now_ms(void) {
#ifdef _WIN32
  FILETIME ft;
  GetSystemTimeAsFileTime(&ft);
  uint64_t t = ((uint64_t)ft.dwHighDateTime << 32) | (uint64_t)ft.dwLowDateTime;
  return (int64_t)((t - 116444736000000000ULL) / 10000ULL);
#else
  struct timeval tv;
  gettimeofday(&tv, NULL);
  return (int64_t)tv.tv_sec * 1000 + (int64_t)(tv.tv_usec / 1000);
#endif
}

static void rift_sleep_ms(int64_t ms) {
  if (ms <= 0) return;
  if (fflush(stdout) != 0) rift_trap("cannot write output");
#ifdef _WIN32
  Sleep((DWORD)ms);
#else
  struct timespec ts;
  ts.tv_sec = (time_t)(ms / 1000);
  ts.tv_nsec = (long)((ms % 1000) * 1000000L);
  while (nanosleep(&ts, &ts) < 0 && errno == EINTR) {}
#endif
}

/* Fills `out` from the random source of the operating system. */
static void rift_os_random(void *out, size_t len) {
#if defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__)
  arc4random_buf(out, len);
#elif defined(__linux__)
  for (size_t got = 0; got < len;) {
    ssize_t n = getrandom((char *)out + got, len - got, 0);
    if (n > 0) got += (size_t)n;
    else if (n == 0 || errno != EINTR) rift_trap("cannot read random bytes from the operating system");
  }
#elif !defined(_WIN32)
  int fd = open("/dev/urandom", O_RDONLY);
  if (fd < 0) rift_trap("cannot open /dev/urandom");
  for (size_t got = 0; got < len;) {
    ssize_t n = read(fd, (char *)out + got, len - got);
    if (n > 0) got += (size_t)n;
    else if (n == 0 || errno != EINTR) rift_trap("cannot read /dev/urandom");
  }
  close(fd);
#else
  typedef long (__stdcall *RiftGenRandom)(void *, unsigned char *, unsigned long, unsigned long);
  static RiftGenRandom gen = NULL;
  if (!gen) {
    HMODULE lib = LoadLibraryA("bcrypt.dll");
    if (lib) gen = (RiftGenRandom)(void *)GetProcAddress(lib, "BCryptGenRandom");
  }
  if (!gen || gen(NULL, (unsigned char *)out, (unsigned long)len, 0x00000002UL) < 0)
    rift_trap("cannot read random bytes from the operating system");
#endif
}

static uint64_t rift_rand_u64(void) {
  uint64_t v;
  rift_os_random(&v, sizeof(v));
  return v;
}

static int64_t rift_random_below(int64_t limit) {
  if (limit <= 0) rift_trap("random_below: limit must be above 0");
  uint64_t ulim = (uint64_t)limit;
  uint64_t zone = UINT64_MAX - (UINT64_MAX % ulim);
  for (;;) {
    uint64_t r = rift_rand_u64();
    if (r < zone) return (int64_t)(r % ulim);
  }
}

static RiftVal rift_random_bytes(int64_t count) {
  if (count < 0 || count > 1048576) {
    char msg[128];
    snprintf(msg, sizeof(msg), "`random_bytes` needs a count from 0 to 1048576, but got %" PRId64, count);
    rift_trap(msg);
  }
  RiftBytes *out = rift_bytes_alloc(count);
  out->len = count;
  if (count > 0) rift_os_random(out->data, (size_t)count);
  return rift_val_bytes(out);
}

static RiftVal rift_file_read_raw(const char *path, bool as_text) {
  FILE *fp = fopen(path, "rb");
  if (!fp) {
    const char *e = strerror(errno);
    return rift_val_result_err(rift_text_new(e, strlen(e)));
  }
  /* Read into the final allocation. A regular file's size is only a
     hint. The stream may shrink or grow, or report no size at all. */
  size_t len = 0, cap = 8192;
#ifndef _WIN32
  struct stat st;
  if (fstat(fileno(fp), &st) == 0 && S_ISREG(st.st_mode) && st.st_size > 0) {
    cap = st.st_size > 64 * 1024 * 1024 ? 64 * 1024 * 1024 : (size_t)st.st_size;
  }
#endif
  size_t extra = as_text ? sizeof(RiftText) + RIFT_TEXT_END : 0;
  void *storage = malloc(cap + extra);
  if (!storage) rift_trap("out of memory");
  for (;;) {
    uint8_t *buf = as_text ? (uint8_t *)((RiftText *)storage)->data : (uint8_t *)storage;
    len += fread(buf + len, 1, cap - len, fp);
    if (len < cap) break;
    /* Avoid doubling the buffer just to discover EOF. */
    int next = fgetc(fp);
    if (next == EOF) break;
    if (cap > (SIZE_MAX - extra) / 2 || cap > INT64_MAX / 2) rift_trap("out of memory");
    cap = cap < 4096 ? 8192 : cap * 2;
    storage = realloc(storage, cap + extra);
    if (!storage) rift_trap("out of memory");
    buf = as_text ? (uint8_t *)((RiftText *)storage)->data : (uint8_t *)storage;
    buf[len++] = (uint8_t)next;
  }
  if (ferror(fp)) {
    free(storage);
    fclose(fp);
    return rift_val_result_err(rift_val_text_lit("file read failed"));
  }
  fclose(fp);
  if (len < cap / 2) {
    cap = len ? len : 1;
    void *shrunk = realloc(storage, cap + extra);
    if (shrunk) storage = shrunk;
  }
  if (as_text) {
    RiftText *t = (RiftText *)storage;
    if (!rift_utf8_valid((const uint8_t *)t->data, len)) {
      free(t);
      return rift_val_result_err(rift_val_text_lit("file is not valid UTF-8"));
    }
    t->rc = 1;
    rift_text_end(t, len);
    return rift_val_result_ok((RiftVal){ .tag = RK_TEXT, .vtag = 1, .data.p = t });
  }
  RiftBytes *b = (RiftBytes *)malloc(sizeof(RiftBytes));
  if (!b) rift_trap("out of memory");
  b->rc = 1;
  b->len = (int64_t)len;
  b->cap = (int64_t)cap;
  b->data = (uint8_t *)storage;
  return rift_val_result_ok(rift_val_bytes(b));
}

static RiftVal rift_file_read(RiftVal path_v) {
  RiftVal res = rift_file_read_raw(rift_text_str(path_v), true);
  rift_drop(path_v);
  return res;
}

static RiftVal rift_file_read_bytes(RiftVal path_v) {
  RiftVal res = rift_file_read_raw(rift_text_str(path_v), false);
  rift_drop(path_v);
  return res;
}

static RiftVal rift_file_write_raw(RiftVal path_v, const uint8_t *data, size_t len, const char *mode) {
  FILE *fp = fopen(rift_text_str(path_v), mode);
  if (!fp) {
    const char *e = strerror(errno);
    RiftVal err = rift_val_result_err(rift_text_new(e, strlen(e)));
    rift_drop(path_v);
    return err;
  }
  bool ok = (len == 0) || (fwrite(data, 1, len, fp) == len);
  if (fclose(fp) != 0) ok = false;
  rift_drop(path_v);
  if (!ok) return rift_val_result_err(rift_val_text_lit("file write failed"));
  return rift_val_result_ok(rift_val_unit());
}

static RiftVal rift_file_write(RiftVal path_v, RiftVal text_v) {
  RiftVal res = rift_file_write_raw(path_v, (const uint8_t *)rift_text_str(text_v), rift_text_byte_len(text_v), "wb");
  rift_drop(text_v);
  return res;
}

static RiftVal rift_file_append(RiftVal path_v, RiftVal text_v) {
  RiftVal res = rift_file_write_raw(path_v, (const uint8_t *)rift_text_str(text_v), rift_text_byte_len(text_v), "ab");
  rift_drop(text_v);
  return res;
}

static RiftVal rift_file_append_bytes(RiftVal path_v, RiftVal data_v) {
  RiftVal res = rift_file_write_raw(path_v, rift_bytes_ptr(data_v), (size_t)rift_bytes_len(data_v), "ab");
  rift_drop(data_v);
  return res;
}

static bool rift_file_exists(RiftVal path_v) {
  struct stat st;
  bool ex = (stat(rift_text_str(path_v), &st) == 0);
  rift_drop(path_v);
  return ex;
}

static RiftVal rift_file_remove(RiftVal path_v) {
  int r = remove(rift_text_str(path_v));
  RiftVal res;
  if (r == 0) {
    res = rift_val_result_ok(rift_val_unit());
  } else {
    const char *e = strerror(errno);
    res = rift_val_result_err(rift_text_new(e, strlen(e)));
  }
  rift_drop(path_v);
  return res;
}

static RiftVal rift_dir_create(RiftVal path_v) {
  const char *p = rift_text_str(path_v);
  size_t len = rift_text_byte_len(path_v);
  if (len == 0) {
    rift_drop(path_v);
    return rift_val_result_err(rift_val_text_lit("empty path"));
  }
  char *buf = (char *)malloc(len + 1);
  if (!buf) rift_trap("out of memory");
  memcpy(buf, p, len + 1);
  for (size_t i = 1; i <= len; i++) {
    if (buf[i] == '/' || buf[i] == '\\' || buf[i] == '\0') {
      char saved = buf[i];
      buf[i] = '\0';
      if (buf[0] != '\0') {
#ifdef _WIN32
        int r = _mkdir(buf);
#else
        int r = mkdir(buf, 0777);
#endif
        if (r != 0 && errno != EEXIST) {
          struct stat st;
          if (stat(buf, &st) != 0) {
            const char *e = strerror(errno);
            RiftVal err = rift_val_result_err(rift_text_new(e, strlen(e)));
            free(buf);
            rift_drop(path_v);
            return err;
          }
        }
      }
      buf[i] = saved;
    }
  }
  free(buf);
  rift_drop(path_v);
  return rift_val_result_ok(rift_val_unit());
}

static RiftVal rift_dir_list(RiftVal path_v) {
#ifdef _WIN32
  const char *p = rift_text_str(path_v);
  size_t plen = rift_text_byte_len(path_v);
  char *pat = (char *)malloc(plen + 3);
  if (!pat) rift_trap("out of memory");
  memcpy(pat, p, plen);
  pat[plen] = '\\'; pat[plen + 1] = '*'; pat[plen + 2] = '\0';
  WIN32_FIND_DATAA fd;
  HANDLE h = FindFirstFileA(pat, &fd);
  free(pat);
  if (h == INVALID_HANDLE_VALUE) {
    rift_drop(path_v);
    return rift_val_result_err(rift_val_text_lit("cannot list directory"));
  }
  RiftList *out = rift_list_alloc(LK_VAL, 8);
  do {
    if (strcmp(fd.cFileName, ".") == 0 || strcmp(fd.cFileName, "..") == 0) continue;
    rift_list_grow(out);
    ((RiftVal *)out->data)[out->len++] = rift_text_new(fd.cFileName, strlen(fd.cFileName));
  } while (FindNextFileA(h, &fd));
  FindClose(h);
  if (out->len > 1) qsort(out->data, (size_t)out->len, sizeof(RiftVal), rift_cmp_val_order);
  rift_drop(path_v);
  return rift_val_result_ok(rift_val_list(out));
#else
  DIR *d = opendir(rift_text_str(path_v));
  if (!d) {
    const char *e = strerror(errno);
    RiftVal err = rift_val_result_err(rift_text_new(e, strlen(e)));
    rift_drop(path_v);
    return err;
  }
  RiftList *out = rift_list_alloc(LK_VAL, 8);
  struct dirent *ent = NULL;
  while ((ent = readdir(d)) != NULL) {
    if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
    if (!rift_utf8_valid((const uint8_t *)ent->d_name, strlen(ent->d_name))) {
      RiftVal name = rift_decode_lossy((const uint8_t *)ent->d_name, strlen(ent->d_name));
      RiftVal message = rift_concat3(rift_val_text_lit("the name `"), name, rift_val_text_lit("` is not UTF-8 text"));
      rift_drop(name);
      closedir(d);
      rift_drop(rift_val_list(out));
      rift_drop(path_v);
      return rift_val_result_err(message);
    }
    rift_list_grow(out);
    ((RiftVal *)out->data)[out->len++] = rift_text_new(ent->d_name, strlen(ent->d_name));
  }
  closedir(d);
  if (out->len > 1) qsort(out->data, (size_t)out->len, sizeof(RiftVal), rift_cmp_val_order);
  rift_drop(path_v);
  return rift_val_result_ok(rift_val_list(out));
#endif
}
"#;

fn box_expr(kind: Kind, v: Val) -> String {
    let n = vname(v);
    match kind {
        Kind::Int(_) => format!("rift_val_int((int64_t){n})"),
        Kind::F64 => format!("rift_val_f64({n})"),
        Kind::Bool => format!("rift_val_bool({n})"),
        Kind::Unit => "rift_val_unit()".into(),
        Kind::Value => n,
    }
}

fn box_expr_raw(kind: Kind, expr: &str) -> String {
    match kind {
        Kind::Int(_) => format!("rift_val_int((int64_t)({expr}))"),
        Kind::F64 => format!("rift_val_f64({expr})"),
        Kind::Bool => format!("rift_val_bool({expr})"),
        Kind::Unit => "rift_val_unit()".into(),
        Kind::Value => expr.to_string(),
    }
}

fn unbox_expr(kind: Kind, val_expr: &str) -> String {
    match kind {
        Kind::Int(k) => format!("({})({val_expr}).data.i", c_type_of_kind(Kind::Int(k))),
        Kind::F64 => format!("({val_expr}).data.f"),
        Kind::Bool => format!("(({val_expr}).data.u != 0)"),
        Kind::Unit => "0".into(),
        Kind::Value => val_expr.to_string(),
    }
}

fn is_byte_kind(k: Kind) -> bool {
    matches!(k, Kind::Bool | Kind::Int(IntKind::U8))
}

fn emit_int_arith(
    out: &mut String,
    dst: Val,
    kind: IntKind,
    op: Arith,
    a: Val,
    b: Val,
    proved: tir::Proved,
) {
    let d = vname(dst);
    let va = vname(a);
    let vb = vname(b);
    let cty = c_type_of_kind(Kind::Int(kind));
    match op {
        Arith::Add => {
            if proved.overflow {
                let _ = writeln!(out, "  {d} = ({cty})({va} + {vb});");
            } else {
                let _ = writeln!(
                    out,
                    "  if (__builtin_add_overflow({va}, {vb}, &{d})) rift_trap(\"integer overflow\");"
                );
            }
        }
        Arith::Sub => {
            if proved.overflow {
                let _ = writeln!(out, "  {d} = ({cty})({va} - {vb});");
            } else {
                let _ = writeln!(
                    out,
                    "  if (__builtin_sub_overflow({va}, {vb}, &{d})) rift_trap(\"integer overflow\");"
                );
            }
        }
        Arith::Mul => {
            if proved.overflow {
                let _ = writeln!(out, "  {d} = ({cty})({va} * {vb});");
            } else {
                let _ = writeln!(
                    out,
                    "  if (__builtin_mul_overflow({va}, {vb}, &{d})) rift_trap(\"integer overflow\");"
                );
            }
        }
        Arith::Div | Arith::Rem => {
            if !proved.zero {
                let _ = writeln!(out, "  if ({vb} == 0) rift_trap(\"division by zero\");");
            }
            if !proved.overflow && kind.signed() {
                let min_expr = match kind {
                    IntKind::I64 => "INT64_MIN",
                    IntKind::I32 => "INT32_MIN",
                    _ => unreachable!(),
                };
                let _ = writeln!(
                    out,
                    "  if ({va} == {min_expr} && {vb} == -1) rift_trap(\"integer overflow\");"
                );
            }
            let sym = if matches!(op, Arith::Div) { "/" } else { "%" };
            let _ = writeln!(out, "  {d} = ({cty})({va} {sym} {vb});");
        }
    }
}

/// `copy` is the second copy of a loop that the jump is in.
fn emit_jump(
    out: &mut String,
    func: &Func,
    plan: Option<&opt::Plan>,
    copy: Option<&opt::Bounded>,
    from: usize,
    target: &Target,
    indent: &str,
) {
    let edge = plan.and_then(|p| p.edges.get(&(from, target.block.0 as usize)));
    if let Some(edge) = edge.filter(|e| !e.before.is_empty()) {
        let _ = writeln!(out, "{indent}{}", edge.before.trim_end());
    }
    let params = &func.blocks[target.block.0 as usize].params;
    if !params.is_empty() {
        let mut reads = String::new();
        let mut writes = String::new();
        let mut n = 0;
        for (&p, &a) in params.iter().zip(&target.args) {
            let moves = plan.map_or_else(
                || vec![(vname(a), vname(p), c_type_of_kind(func.kind(p)))],
                |plan| plan.moved(func, a, p),
            );
            for (from, to, ty) in moves {
                let _ = writeln!(reads, "{indent}  {ty} _arg_{n} = {from};");
                let _ = writeln!(writes, "{indent}  {to} = _arg_{n};");
                n += 1;
            }
        }
        let _ = writeln!(out, "{indent}{{\n{reads}{writes}{indent}}}");
    }
    if let Some(edge) = edge.filter(|e| !e.after.is_empty()) {
        let _ = writeln!(out, "{indent}{}", edge.after.trim_end());
    }
    let to = target.block.0 as usize;
    if copy.is_some_and(|c| c.blocks.contains(&to)) {
        let _ = writeln!(out, "{indent}goto bb_{to}_bounded;");
        return;
    }
    if let Some(next) = plan.and_then(|p| p.copy_of(to))
        && !next.blocks.contains(&from)
    {
        let _ = writeln!(
            out,
            "{indent}{{ {} if ({}) {{{} goto bb_{to}_bounded; }} }}",
            next.setup, next.test, next.enter
        );
    }
    let _ = writeln!(out, "{indent}goto bb_{to};");
}

/// The call of the runtime that appends to a list of the value's kind.
fn push_call(f: &Func, d: Val, list: Val, value: Val) -> String {
    let kind = f.kind(value);
    if kind == Kind::Value {
        format!("{d} = rift_list_push_val({list}, {value});")
    } else if is_byte_kind(kind) {
        format!(
            "{d} = rift_list_push_byte({list}, (uint8_t){value}, {});",
            list_kind_of(kind)
        )
    } else {
        format!(
            "{d} = rift_list_push_word({list}, {}, {});",
            list_word_in(kind, value),
            list_kind_of(kind)
        )
    }
}

fn emit_list(out: &mut String, f: &Func, d: Val, items: &[Val]) {
    let n = items.len();
    if n == 0 {
        let _ = writeln!(out, "  {d} = rift_val_list(rift_list_alloc(LK_EMPTY, 0));");
    } else {
        let k0 = f.kind(items[0]);
        if k0 == Kind::Value {
            let _ = writeln!(
                out,
                "  {{ RiftList *_l = rift_list_alloc(LK_VAL, {n}); _l->len = {n}; RiftVal *_a = (RiftVal *)_l->data;"
            );
            for (i, &it) in items.iter().enumerate() {
                let _ = writeln!(out, "    _a[{i}] = {};", vname(it));
            }
            let _ = writeln!(out, "    {d} = rift_val_list(_l); }}");
        } else if is_byte_kind(k0) {
            let lk = list_kind_of(k0);
            let _ = writeln!(
                out,
                "  {{ RiftList *_l = rift_list_alloc({lk}, {n}); _l->len = {n}; uint8_t *_a = (uint8_t *)_l->data;"
            );
            for (i, &it) in items.iter().enumerate() {
                let _ = writeln!(out, "    _a[{i}] = (uint8_t){};", vname(it));
            }
            let _ = writeln!(out, "    {d} = rift_val_list(_l); }}");
        } else {
            let lk = list_kind_of(k0);
            let _ = writeln!(
                out,
                "  {{ RiftList *_l = rift_list_alloc({lk}, {n}); _l->len = {n}; uint64_t *_a = (uint64_t *)_l->data;"
            );
            for (i, &it) in items.iter().enumerate() {
                let _ = writeln!(out, "    _a[{i}] = {};", list_word_in(f.kind(it), it));
            }
            let _ = writeln!(out, "    {d} = rift_val_list(_l); }}");
        }
    }
}

fn list_word_in(kind: Kind, v: Val) -> String {
    let n = vname(v);
    match kind {
        Kind::Int(_) => format!("(uint64_t){n}"),
        Kind::Bool => format!("(uint64_t)({n} ? 1 : 0)"),
        Kind::F64 => format!("rift_f64_to_bits({n})"),
        Kind::Unit => "0ULL".into(),
        Kind::Value => unreachable!("handled in value branch"),
    }
}

fn list_word_out(kind: Kind, expr: &str) -> String {
    match kind {
        Kind::Int(k) => format!("({})({expr})", c_type_of_kind(Kind::Int(k))),
        Kind::Bool => format!("(({expr}) != 0)"),
        Kind::F64 => format!("rift_bits_to_f64({expr})"),
        Kind::Unit => "0".into(),
        Kind::Value => unreachable!("handled in value branch"),
    }
}

fn rel_op(rel: Rel) -> &'static str {
    match rel {
        Rel::Eq => "==",
        Rel::Ne => "!=",
        Rel::Lt => "<",
        Rel::Le => "<=",
        Rel::Gt => ">",
        Rel::Ge => ">=",
    }
}

/// TLS clients by Apple's Network framework, which `NET_RUNTIME` uses without OpenSSL.
const APPLE_TLS_RUNTIME: &str = include_str!("aot_c/tls_apple.c");

const CLOCK_RUNTIME: &str = r#"
#ifndef _WIN32
/* Without the signal mask, which costs a system call to save on macOS. */
#ifdef __APPLE__
#define RIFT_SETJMP _setjmp
#define RIFT_LONGJMP _longjmp
#else
#define RIFT_SETJMP setjmp
#define RIFT_LONGJMP longjmp
#endif

static int64_t rift_mono_ns(void) {
  struct timespec ts;
  clock_gettime(CLOCK_MONOTONIC, &ts);
  return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static int64_t rift_mono_ms(void) { return rift_mono_ns() / 1000000; }

/* -1 is an unlimited deadline. Callers normalize Rift timeouts below zero. A time that
   is not zero is over after at least `ms`, so the start is rounded up. */
static int64_t rift_deadline(int64_t ms) {
  if (ms < 0) return -1;
  int64_t now = (rift_mono_ns() + (ms ? 999999 : 0)) / 1000000;
  return ms > INT64_MAX - now ? INT64_MAX : now + ms;
}

"#;

/// The end of the program. The generated `main` adds how the entry runs.
const MAIN_RUNTIME: &str = r#"static int rift_exit_code(RiftVal result) {
  bool failed = result.tag == RK_VARIANT && result.vtag == 1;
  if (failed) {
    RiftVariant *v = result.data.p;
    if (v && v->len > 0 && v->fields[0].tag == RK_TEXT) rift_write_line(stderr, "error: ", v->fields[0]);
  }
  rift_drop(result);
  return failed ? 1 : rift_get_exit_status();
}

int main(int argc, char **argv) {
  rift_argc = argc; rift_argv = argv;
  rift_hash_key(rift_rand_u64(), rift_rand_u64());
"#;

/// Events of descriptors, between `CLOCK_RUNTIME` and `TASK_RUNTIME`.
const POLLER_RUNTIME: &str = include_str!("aot_c/poller.c");

/// Tasks, channels, and timers, before `NET_RUNTIME`.
const TASK_RUNTIME: &str = include_str!("aot_c/tasks.c");

const NET_RUNTIME: &str = r#"
/* OpenSSL owns the session and context. SSL_set_fd leaves the fd with Rift. */
typedef struct ssl_st SSL;
typedef struct ssl_ctx_st SSL_CTX;
typedef struct ssl_method_st SSL_METHOD;
typedef struct X509_VERIFY_PARAM_st X509_VERIFY_PARAM;
typedef struct x509_store_ctx_st X509_STORE_CTX;

enum {
  RIFT_SSL_VERIFY_PEER = 1, RIFT_SSL_FILETYPE_PEM = 1,
  RIFT_SSL_CTRL_MODE = 33, RIFT_SSL_CTRL_SET_TLSEXT_HOSTNAME = 55,
  RIFT_SSL_CTRL_SET_GROUPS_LIST = 92, RIFT_SSL_CTRL_SET_MIN_PROTO_VERSION = 123,
  RIFT_SSL_CTRL_GET_NEGOTIATED_GROUP = 134, RIFT_TLS1_2_VERSION = 0x0303,
  RIFT_SSL_PARTIAL_WRITE = 1, RIFT_SSL_MOVING_WRITE_BUFFER = 2,
  RIFT_SSL_WANT_READ = 2, RIFT_SSL_WANT_WRITE = 3, RIFT_SSL_SYSCALL = 5, RIFT_SSL_ZERO_RETURN = 6
};

#define RIFT_SSL_FUNCTIONS(F) \
  F(const SSL_METHOD *, TLS_client_method, (void)) \
  F(const SSL_METHOD *, TLS_server_method, (void)) \
  F(SSL_CTX *, SSL_CTX_new, (const SSL_METHOD *)) \
  F(void, SSL_CTX_free, (SSL_CTX *)) \
  F(long, SSL_CTX_ctrl, (SSL_CTX *, int, long, void *)) \
  F(void, SSL_CTX_set_verify, (SSL_CTX *, int, int (*)(int, X509_STORE_CTX *))) \
  F(int, SSL_CTX_set_default_verify_paths, (SSL_CTX *)) \
  F(int, SSL_CTX_load_verify_locations, (SSL_CTX *, const char *, const char *)) \
  F(int, SSL_CTX_use_certificate_chain_file, (SSL_CTX *, const char *)) \
  F(int, SSL_CTX_use_PrivateKey_file, (SSL_CTX *, const char *, int)) \
  F(int, SSL_CTX_check_private_key, (const SSL_CTX *)) \
  F(SSL *, SSL_new, (SSL_CTX *)) \
  F(void, SSL_free, (SSL *)) \
  F(int, SSL_set_fd, (SSL *, int)) \
  F(long, SSL_ctrl, (SSL *, int, long, void *)) \
  F(X509_VERIFY_PARAM *, SSL_get0_param, (SSL *)) \
  F(int, X509_VERIFY_PARAM_set1_ip_asc, (X509_VERIFY_PARAM *, const char *)) \
  F(int, X509_VERIFY_PARAM_set1_host, (X509_VERIFY_PARAM *, const char *, size_t)) \
  F(long, SSL_get_verify_result, (const SSL *)) \
  F(const char *, X509_verify_cert_error_string, (long)) \
  F(int, SSL_accept, (SSL *)) \
  F(int, SSL_connect, (SSL *)) \
  F(int, SSL_read, (SSL *, void *, int)) \
  F(int, SSL_write, (SSL *, const void *, int)) \
  F(int, SSL_shutdown, (SSL *)) \
  F(int, SSL_get_error, (const SSL *, int)) \
  F(const char *, SSL_get_version, (const SSL *)) \
  F(void, ERR_clear_error, (void)) \
  F(unsigned long, ERR_get_error, (void)) \
  F(void, ERR_error_string_n, (unsigned long, char *, size_t))

#define RIFT_SSL_FIELD(type, name, args) type (*name) args;
static struct {
  RIFT_SSL_FUNCTIONS(RIFT_SSL_FIELD)
  const char *(*SSL_group_to_name)(SSL *, int);
  const char *(*OBJ_nid2sn)(int);
} tls;
#undef RIFT_SSL_FIELD
static pthread_once_t rift_ssl_once = PTHREAD_ONCE_INIT;
static const char *rift_ssl_load_error;

static void *rift_library(const char *override, const char **names) {
  void *h = override && *override ? dlopen(override, RTLD_LAZY | RTLD_LOCAL) : NULL;
  for (; !h && *names; names++) h = dlopen(*names, RTLD_LAZY | RTLD_LOCAL);
  return h;
}

static void rift_load_ssl(void) {
#ifdef __APPLE__
#define RIFT_LIBS(n) "/opt/homebrew/opt/openssl@4/lib/" n ".4.dylib", \
  "/opt/homebrew/lib/" n ".4.dylib", "/opt/homebrew/opt/openssl@3/lib/" n ".3.dylib", \
  "/opt/homebrew/opt/openssl/lib/" n ".dylib", "/opt/homebrew/lib/" n ".3.dylib", \
  "/opt/homebrew/lib/" n ".dylib", "/usr/local/opt/openssl@4/lib/" n ".4.dylib", \
  "/usr/local/lib/" n ".4.dylib", "/usr/local/opt/openssl@3/lib/" n ".3.dylib", \
  "/usr/local/opt/openssl/lib/" n ".dylib", "/usr/local/lib/" n ".dylib", \
  n ".4.dylib", n ".3.dylib", NULL /* macOS ends a program that loads n ".dylib" of its own */
#else
#define RIFT_LIBS(n) n ".so.4", n ".so.3", n ".so.1.1", n ".so", NULL
#endif
  const char *ssl_names[] = {RIFT_LIBS("libssl")}, *crypto_names[] = {RIFT_LIBS("libcrypto")};
#undef RIFT_LIBS
  void *ssl = rift_library(getenv("RIFT_LIBSSL"), ssl_names);
  if (!ssl) { rift_ssl_load_error = "TLS requires OpenSSL (libssl); install OpenSSL or set RIFT_LIBSSL"; return; }
  void *crypto = rift_library(getenv("RIFT_LIBCRYPTO"), crypto_names);
#define RIFT_SSL_LOAD(type, name, args) \
  tls.name = (type (*) args)dlsym(ssl, #name); \
  if (!tls.name && crypto) tls.name = (type (*) args)dlsym(crypto, #name); \
  if (!tls.name) { rift_ssl_load_error = "OpenSSL library is missing symbol " #name; return; }
  RIFT_SSL_FUNCTIONS(RIFT_SSL_LOAD)
#undef RIFT_SSL_LOAD
#undef RIFT_SSL_FUNCTIONS
  tls.SSL_group_to_name = (const char *(*)(SSL *, int))dlsym(ssl, "SSL_group_to_name");
  tls.OBJ_nid2sn = (const char *(*)(int))dlsym(ssl, "OBJ_nid2sn");
  if (!tls.OBJ_nid2sn && crypto) tls.OBJ_nid2sn = (const char *(*)(int))dlsym(crypto, "OBJ_nid2sn");
}

/* OpenSSL writes through a socket BIO. Linux has no SO_NOSIGPIPE. Block the
   signal for this call and consume only a signal that the call produced. */
typedef struct {
#ifndef SO_NOSIGPIPE
  sigset_t pipe, old;
  bool pending;
#else
  int unused;
#endif
} RiftPipeMask;

static void rift_tls_begin(RiftPipeMask *mask) {
#ifndef SO_NOSIGPIPE
  sigset_t pending;
  sigemptyset(&mask->pipe);
  sigaddset(&mask->pipe, SIGPIPE);
  pthread_sigmask(SIG_BLOCK, &mask->pipe, &mask->old);
  sigpending(&pending);
  mask->pending = sigismember(&pending, SIGPIPE);
#else
  (void)mask;
#endif
  tls.ERR_clear_error();
  errno = 0;
}

static void rift_tls_end(RiftPipeMask *mask) {
#ifndef SO_NOSIGPIPE
  if (!mask->pending) {
    struct timespec zero = {0};
    while (sigtimedwait(&mask->pipe, NULL, &zero) < 0 && errno == EINTR) {}
  }
  pthread_sigmask(SIG_SETMASK, &mask->old, NULL);
#else
  (void)mask;
#endif
}

enum { RIFT_LISTENER, RIFT_CONN, RIFT_UDP };

/* The state of a socket is one word. A task that has a direction has its bit. While no
   bit but those two is set, a task takes and gives back a direction with one change of
   the word, without the lock. While RIFT_WATCHED is set, only a thread with the lock
   changes the word, so each function that takes the lock sets it first. */
enum {
  RIFT_BUSY = 1, /* To read, and twice as much to write. */
  RIFT_CLOSED = 4,
  RIFT_HALF_CLOSED = 8, /* For writing. */
  RIFT_WATCHED = 16,
};
#define RIFT_ALL_BUSY (RIFT_BUSY * 3)

typedef struct {
  RiftHandle handle;
  int fd, kind;
  unsigned state;
  int pins;           /* Of tasks in a `select`, which keep the descriptor too. */
  bool wanted;        /* Such a task found the direction to read busy. */
  bool drained;       /* The last read got less than it asked for, */
  uint64_t read_seen; /* and what `rift_seen` was before it. */
  unsigned waiters;
  RiftFiber *turns; /* Tasks that wait for a busy direction. */
  SSL *ssl;
  SSL_CTX *ctx;
  bool notify;
#ifdef RIFT_NW_TLS
  RiftNwTls *nw;
#endif
} RiftSocket;

static unsigned rift_state(RiftSocket *s) { return __atomic_load_n(&s->state, __ATOMIC_ACQUIRE); }
static void rift_set_state(RiftSocket *s, unsigned bits) { __atomic_fetch_or(&s->state, bits, __ATOMIC_ACQ_REL); }
static void rift_clear_state(RiftSocket *s, unsigned bits) { __atomic_fetch_and(&s->state, ~bits, __ATOMIC_ACQ_REL); }

/* Takes the lock, and leaves the state of the socket to its holder. */
static void rift_lock_socket(RiftSocket *s) {
  rift_lock();
  rift_set_state(s, RIFT_WATCHED);
}

/* When no task waits for a direction, none has to be woken as one is given back. */
static void rift_unwatch(RiftSocket *s) {
  if (!s->waiters && !s->pins) rift_clear_state(s, RIFT_WATCHED);
}

static void rift_unlock_socket(RiftSocket *s) {
  rift_unwatch(s);
  rift_unlock();
}

static bool rift_is_tls(RiftSocket *s) {
#ifdef RIFT_NW_TLS
  if (s->nw) return true;
#endif
  return s->ssl != NULL;
}

static RiftVal rift_net_error(const char *message) {
  return rift_val_result_err(rift_text_new(message, strlen(message)));
}

static RiftVal rift_os_error(int code) {
  return rift_net_error(strerror(code));
}

static const char *rift_closed(RiftSocket *s) {
  if (s->kind == RIFT_LISTENER) return "the listener is closed";
  if (s->kind == RIFT_UDP) return "the UDP socket is closed";
  return "the connection is closed";
}

static void rift_tls_shutdown(RiftSocket *s) {
  if (s->notify && s->ssl) {
    RiftPipeMask mask;
    rift_tls_begin(&mask);
    tls.SSL_shutdown(s->ssl);
    rift_tls_end(&mask);
    s->notify = false;
  }
}

static void rift_socket_dispose(RiftSocket *s) {
  rift_tls_shutdown(s);
#ifdef RIFT_NW_TLS
  if (s->nw) rift_nw_close(s->nw, s->notify);
  s->nw = NULL;
#endif
  if (s->ssl) tls.SSL_free(s->ssl);
  if (s->ctx) tls.SSL_CTX_free(s->ctx);
  s->ssl = NULL;
  s->ctx = NULL;
  close(s->fd);
  s->fd = -1;
}

static void rift_socket_destroy(RiftHandle *handle, int depth, RiftDead *dead) {
  (void)depth, (void)dead;
  RiftSocket *s = (RiftSocket *)handle;
  if (s->fd >= 0) rift_socket_dispose(s);
  free(s);
}

static int rift_prepare_fd(int fd) {
  int flags = fcntl(fd, F_GETFL);
  if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0 ||
      fcntl(fd, F_SETFD, FD_CLOEXEC) < 0) return -1;
#ifdef SO_NOSIGPIPE
  int one = 1;
  if (setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one)) < 0) return -1;
#endif
  rift_new_fd(fd);
  return 0;
}

static RiftVal rift_socket_result(int fd, int kind) {
  RiftSocket *s = calloc(1, sizeof(*s));
  if (!s) rift_trap("out of memory");
  s->handle.rc = 1;
  s->handle.destroy = rift_socket_destroy;
  s->fd = fd;
  s->kind = kind;
  return rift_val_result_ok(rift_handle(&s->handle));
}

/* A busy direction keeps the descriptor, and so does a pin. */
static void rift_release_fd(RiftSocket *s) {
  if ((rift_state(s) & (RIFT_CLOSED | RIFT_ALL_BUSY)) == RIFT_CLOSED && !s->pins && s->fd >= 0) {
    rift_socket_dispose(s);
  }
}

/* Has each task that waits for the socket look at it again. One that is about to wait
   finds the direction ready. The caller holds the lock and changed the socket. */
static void rift_wake_socket(RiftSocket *s) {
  if ((rift_state(s) & RIFT_ALL_BUSY) || s->pins) {
    rift_fd_ready(s->fd, RIFT_READABLE);
    rift_fd_ready(s->fd, RIFT_WRITABLE);
#ifdef RIFT_NW_TLS
    if (s->nw) rift_fd_ready(s->nw->plain[0], RIFT_READABLE);
#endif
  }
  rift_wake_all(&s->turns);
}

static int rift_socket_close(RiftVal sock, bool half) {
  RiftSocket *s = sock.data.p;
  rift_lock_socket(s);
  if (!(rift_state(s) & RIFT_CLOSED)) {
    if (half) {
      rift_tls_shutdown(s);
      rift_set_state(s, RIFT_HALF_CLOSED);
      shutdown(s->fd, SHUT_WR);
    } else {
      rift_set_state(s, RIFT_CLOSED);
    }
    rift_wake_socket(s);
    rift_release_fd(s);
  }
  rift_unlock_socket(s);
  return 0;
}

static RiftVal rift_format_address(struct sockaddr_storage *addr, socklen_t len) {
  if (addr->ss_family == AF_UNIX) {
    struct sockaddr_un *un = (struct sockaddr_un *)addr;
    size_t offset = offsetof(struct sockaddr_un, sun_path);
    return rift_text_new(un->sun_path, len > offset ? strnlen(un->sun_path, len - offset) : 0);
  }
  char host[128], port[8], text[144];
  if (getnameinfo((struct sockaddr *)addr, len, host, sizeof(host), port, sizeof(port),
                  NI_NUMERICHOST | NI_NUMERICSERV)) return rift_val_text_lit("");
  snprintf(text, sizeof(text), addr->ss_family == AF_INET6 ? "[%s]:%s" : "%s:%s", host, port);
  return rift_text_new(text, strlen(text));
}

static RiftVal rift_socket_name(RiftVal sock, bool peer) {
  RiftSocket *s = sock.data.p;
  struct sockaddr_storage addr = {0};
  socklen_t len = sizeof(addr);
  rift_lock();
  int rc = -1;
  if (!(rift_state(s) & RIFT_CLOSED)) {
    rc = peer ? getpeername(s->fd, (struct sockaddr *)&addr, &len)
              : getsockname(s->fd, (struct sockaddr *)&addr, &len);
  }
  rift_unlock();
  return rc < 0 ? rift_val_text_lit("") : rift_format_address(&addr, len);
}

/* What a task waits for: `fd` to be ready in `dir`, after `rift_seen` was `seen`. */
typedef struct {
  int fd, dir;
  uint64_t seen;
  /* The descriptor can have been ready all the time. After a call that found it not ready,
     an event follows. */
  bool unsure;
} RiftNeed;

/* Has the poller report what a task needs. */
static int rift_poll_for(RiftNeed need) {
  RiftWatch *known = need.unsure ? NULL : rift_watch_at(need.fd);
  if (known && __atomic_load_n(&known->polled[need.dir], __ATOMIC_ACQUIRE)) return 0;
  rift_lock();
  int err = rift_open_poller();
  RiftWatch *w = err ? NULL : rift_watch_of(need.fd);
  if (!err && !w) err = ENOMEM;
  if (!err && (need.unsure || !w->polled[need.dir])) {
    err = rift_poll_fd(need.fd, need.dir, w->polled[need.dir], w->polled[!need.dir]);
    if (!err) __atomic_store_n(&w->polled[need.dir], true, __ATOMIC_RELEASE);
  }
  rift_unlock();
  return err;
}

/* Waits for what the task needs. Another task can end the wait for a socket that it
   changed, so the caller looks at the socket and tries again. */
static int rift_ready(RiftNeed need, int64_t end) {
  int err = rift_poll_for(need);
  if (err) return err;
  RiftArm arm = { .op = RIFT_READY, .fd = need.fd, .dir = need.dir, .seen = need.seen,
                  .target = rift_val_unit(), .value = rift_val_unit() };
  int64_t selected = rift_choose_until(&arm, 1, RIFT_FOR_SOCKET, end).selected;
  if (selected < 0) return ECANCELED;
  return selected == 0 ? 0 : ETIMEDOUT;
}

typedef struct {
  RiftHandle handle;
  struct addrinfo *addresses;
} RiftAddresses;

static void rift_addresses_destroy(RiftHandle *handle, int depth, RiftDead *dead) {
  (void)depth, (void)dead;
  RiftAddresses *a = (RiftAddresses *)handle;
  freeaddrinfo(a->addresses);
  free(a);
}

static RiftVal rift_resolve(RiftVal text, int type, bool literal) {
  const char *address = rift_text_str(text);
  const char *colon = strrchr(address, ':');
  size_t size = rift_text_byte_len(text);
  char *buf = malloc(size + 128);
  if (!buf) rift_trap("out of memory");
  struct addrinfo *addresses = NULL;
  if (!colon || colon == address || !colon[1] || strlen(address) != size ||
      strspn(colon + 1, "0123456789") != strlen(colon + 1) || strtoul(colon + 1, NULL, 10) > 65535) {
    snprintf(buf, size + 128, "`%s` is not an address of the form host:port", address);
  } else {
    size_t n = colon - address;
    const char *host = address;
    if (n >= 2 && host[0] == '[' && host[n-1] == ']') { host++; n -= 2; }
    memcpy(buf, host, n);
    buf[n] = 0;
    struct addrinfo hints = {0};
    hints.ai_socktype = type;
    hints.ai_flags = AI_NUMERICSERV | (literal ? AI_NUMERICHOST : 0);
    int err = getaddrinfo(buf, colon + 1, &hints, &addresses);
    if (err && literal) { free(buf); return rift_val_unit(); }
    if (err) snprintf(buf, size + 128, "cannot find `%s`: %s", address, gai_strerror(err));
  }
  if (!addresses) {
    RiftVal error = rift_net_error(buf);
    free(buf);
    return error;
  }
  free(buf);
  RiftAddresses *found = malloc(sizeof(*found));
  if (!found) rift_trap("out of memory");
  found->handle.rc = 1;
  found->handle.destroy = rift_addresses_destroy;
  found->addresses = addresses;
  return rift_handle(&found->handle);
}

static RiftVal rift_dns_worker(RiftVal *caps, int64_t nc, RiftVal *args, int64_t na) {
  RiftVal result = rift_resolve(args[0], (int)args[1].data.i, false);
  rift_drop(args[0]);
  return result;
}

static RiftVal rift_lookup(RiftVal text, int type, int64_t end) {
  if (end < 0 && !(RIFT_CAN_CANCEL && rift_current())) return rift_resolve(text, type, false);
  RiftVal found = rift_resolve(text, type, true);
  if (found.tag != RK_UNIT) return found;
  int64_t left = end - rift_mono_ms();
  if (end >= 0 && left <= 0) return rift_net_error("timed out");
  RiftVal args[] = {rift_dup(text), rift_val_int(type)};
  RiftVal task = rift_start(rift_dns_worker, args, 2, NULL, true);
  RiftArm arm = { .op = RIFT_WAIT, .target = task, .value = rift_val_unit() };
  int64_t selected;
  left = end - rift_mono_ms();
  rift_select(&arm, 1, end < 0 ? -1 : left > 0 ? left : 0, &selected);
  found = selected == 0 ? rift_wait(task) : rift_net_error("timed out");
  rift_drop(task);
  return found;
}

static int rift_open_at(struct sockaddr *addr, socklen_t len, int kind, int64_t end) {
  int fd = socket(addr->sa_family, kind == RIFT_UDP ? SOCK_DGRAM : SOCK_STREAM, 0);
  if (fd < 0) return -1;
  if (rift_prepare_fd(fd) == 0) {
    if (kind == RIFT_CONN) {
      RiftNeed need = { .fd = fd, .dir = RIFT_WRITABLE, .seen = rift_seen(fd, RIFT_WRITABLE) };
      if (!connect(fd, addr, len)) return fd;
      if (errno == EINPROGRESS || errno == EINTR) {
        int err = rift_ready(need, end);
        socklen_t n = sizeof(err);
        if (!err && getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &n) < 0) err = errno;
        if (!err) return fd;
        errno = err;
      }
    } else {
      int one = 1;
      if (kind == RIFT_LISTENER) setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
      if (!bind(fd, addr, len) && (kind != RIFT_LISTENER || !listen(fd, SOMAXCONN))) return fd;
    }
  }
  int err = errno;
  close(fd);
  errno = err;
  return -1;
}

static RiftVal rift_socket_open(RiftVal address, int kind, bool local, int64_t end) {
  int fd = -1, err = EINVAL;
  if (local) {
    struct sockaddr_un un = {0};
    size_t n = rift_text_byte_len(address);
    if (!n) return rift_net_error("Unix socket path must not be empty");
    if (strlen(rift_text_str(address)) != n) return rift_net_error("Unix socket path must not contain a NUL byte");
    if (n >= sizeof(un.sun_path)) {
      char msg[120];
      snprintf(msg, sizeof(msg), "Unix socket path is too long (%zu bytes, max %zu)", n, sizeof(un.sun_path)-1);
      return rift_net_error(msg);
    }
    un.sun_family = AF_UNIX;
    memcpy(un.sun_path, rift_text_str(address), n);
    socklen_t len = offsetof(struct sockaddr_un, sun_path) + n + 1;
    fd = rift_open_at((struct sockaddr *)&un, len, kind, end);
    err = errno;
  } else {
    RiftVal found = rift_lookup(address, kind == RIFT_UDP ? SOCK_DGRAM : SOCK_STREAM, end);
    if (found.tag != RK_HANDLE) return found;
    RiftAddresses *a = found.data.p;
    for (struct addrinfo *p = a->addresses; p; p = p->ai_next) {
      fd = rift_open_at(p->ai_addr, p->ai_addrlen, kind, end);
      err = errno;
      if (fd >= 0 || err == ETIMEDOUT || err == ECANCELED) break;
    }
    rift_drop(found);
  }
  if (fd >= 0) return rift_socket_result(fd, kind);
  return err == ETIMEDOUT ? rift_net_error("timed out") : rift_os_error(err);
}

enum { RIFT_ACCEPT, RIFT_READ, RIFT_WRITE, RIFT_DATAGRAM, RIFT_SENDTO };
#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0
#endif

static RiftVal rift_tls_error(SSL *ssl, const char *message) {
  char buf[512];
  long verify = ssl ? tls.SSL_get_verify_result(ssl) : 0;
  if (verify) {
    snprintf(buf, sizeof(buf), "TLS certificate verification failed: %s",
             tls.X509_verify_cert_error_string(verify));
  } else {
    unsigned long code = tls.ERR_get_error();
    if (!code) return rift_net_error(message);
    char reason[256];
    tls.ERR_error_string_n(code, reason, sizeof(reason));
    snprintf(buf, sizeof(buf), "%s: %s", message, reason);
  }
  return rift_net_error(buf);
}

enum { RIFT_TLS_CONNECT = RIFT_SENDTO + 1, RIFT_TLS_ACCEPT, RIFT_TLS_UPGRADE };

/* Why an operation cannot go on with the socket. */
static const char *rift_refused(RiftSocket *s, bool write) {
  unsigned state = rift_state(s);
  if (state & RIFT_CLOSED) return rift_closed(s);
  return write && (state & RIFT_HALF_CLOSED) ? "the connection is closed for writing" : NULL;
}

static const char *rift_stopped(RiftSocket *s, bool write) {
  return rift_cancelled() ? "task cancelled" : rift_refused(s, write);
}

#define RIFT_READ_MOST 65536

/* Room for the bytes of one call, which the caller copies before its task can wait. On the
   stack of the task it would keep memory for as long as the task waits. */
static uint8_t *rift_receive_buffer(void) {
  RiftThread *me = rift_me();
  if (!me->received && !(me->received = malloc(RIFT_READ_MOST))) rift_trap("out of memory");
  return me->received;
}

/* An operation on a socket: what it reads into or writes from, and how far it is. */
typedef struct {
  int op;
  uint8_t *bytes; /* Of a read, set for each try. */
  size_t len, at;
  struct addrinfo *to; /* Of RIFT_SENDTO. */
} RiftIo;

static bool rift_writes(int op) { return op == RIFT_WRITE || op == RIFT_SENDTO; }

#ifdef RIFT_NW_TLS
/* As `rift_tls_try`, with a session of `tls_apple.c`. */
static bool rift_nw_try(RiftSocket *s, RiftIo *io, RiftVal *result, RiftNeed *need) {
  bool read = io->op == RIFT_READ, write = io->op == RIFT_WRITE;
  for (;;) {
    char why[600];
    ssize_t n = -1;
    rift_lock();
    const char *stopped = rift_stopped(s, write);
    if (stopped) {
      rift_unlock();
      *result = rift_net_error(stopped);
      return true;
    }
    need->fd = write ? s->fd : s->nw->plain[0];
    need->dir = write ? RIFT_WRITABLE : RIFT_READABLE;
    need->seen = rift_seen(need->fd, need->dir);
    need->unsure = write; /* The framework writes to the socket, so no call here found it full. */
    if (read) n = rift_nw_read(s->nw, io->bytes, io->len, why, sizeof(why));
    else if (!write) n = rift_nw_handshake(s->nw, why, sizeof(why));
    else if (io->at < io->len) n = rift_nw_write(s->nw, io->bytes + io->at, io->len - io->at, why, sizeof(why));
    else n = rift_nw_flushed(s->nw) ? 0 : (errno = EAGAIN, -1);
    int code = errno;
    if (n >= 0 && !read && !write) s->notify = true;
    if (n < 0 && !code) s->notify = false;
    rift_unlock();
    if (n < 0 && code == EAGAIN) return false;
    if (n < 0) *result = code ? rift_os_error(code) : rift_net_error(why);
    else if (read) *result = rift_val_result_ok(rift_bytes_from_slice(io->bytes, n));
    else if (write && io->at < io->len) { io->at += (size_t)n; continue; }
    else *result = rift_val_result_ok(rift_val_unit());
    return true;
  }
}
#endif

/* As `rift_try_io`, for a socket with TLS. Serializes one OpenSSL call with close and
   with the other direction. */
static bool rift_tls_try(RiftSocket *s, RiftIo *io, RiftVal *result, RiftNeed *need) {
#ifdef RIFT_NW_TLS
  if (s->nw) return rift_nw_try(s, io, result, need);
#endif
  bool read = io->op == RIFT_READ, write = io->op == RIFT_WRITE;
  for (;;) {
    rift_lock();
    const char *stopped = rift_stopped(s, write);
    if (stopped || (write && io->at == io->len)) {
      rift_unlock();
      *result = stopped ? rift_net_error(stopped) : rift_val_result_ok(rift_val_unit());
      return true;
    }
    uint64_t seen[] = { rift_seen(s->fd, RIFT_READABLE), rift_seen(s->fd, RIFT_WRITABLE) };
    RiftPipeMask mask;
    rift_tls_begin(&mask);
    int n;
    if (read) n = tls.SSL_read(s->ssl, io->bytes, (int)io->len);
    else if (write) n = tls.SSL_write(s->ssl, io->bytes + io->at,
                                      io->len - io->at > INT_MAX ? INT_MAX : (int)(io->len - io->at));
    else if (io->op == RIFT_TLS_ACCEPT) n = tls.SSL_accept(s->ssl);
    else n = tls.SSL_connect(s->ssl);
    int os_error = errno;
    int error = n > 0 ? 0 : tls.SSL_get_error(s->ssl, n);
    rift_tls_end(&mask);
    bool eof = read && (error == RIFT_SSL_ZERO_RETURN || (error == RIFT_SSL_SYSCALL && !n));
    bool waits = error == RIFT_SSL_WANT_READ || error == RIFT_SSL_WANT_WRITE;
    if (eof || (read && n > 0)) {
      *result = rift_val_result_ok(rift_bytes_from_slice(io->bytes, eof ? 0 : n));
    } else if (n > 0 && write) {
      io->at += (size_t)n;
    } else if (n > 0) {
      s->notify = true;
      *result = rift_val_result_ok(rift_val_unit());
    } else if (waits) {
      int dir = error == RIFT_SSL_WANT_READ ? RIFT_READABLE : RIFT_WRITABLE;
      *need = (RiftNeed){ .fd = s->fd, .dir = dir, .seen = seen[dir] };
    } else {
      s->notify = false;
      *result = error == RIFT_SSL_SYSCALL && os_error ? rift_os_error(os_error) :
          rift_tls_error(s->ssl, read ? "TLS read failed" : write ? "TLS write failed" : "TLS handshake failed");
    }
    rift_unlock();
    if (waits) return false;
    if (n <= 0 || !write) return true;
  }
}

/* Goes on with the operation as far as it can without a wait. True when it is over, and
   else `need` says what it waits for. With `sure`, it asks the system also when the last
   read took all there was and no event came. The caller has the direction. */
static bool rift_try_io(RiftSocket *s, RiftIo *io, bool sure, RiftVal *result, RiftNeed *need) {
  if (io->op == RIFT_READ || io->op == RIFT_DATAGRAM) io->bytes = rift_receive_buffer();
  if (rift_is_tls(s)) return rift_tls_try(s, io, result, need);
  int dir = rift_writes(io->op) ? RIFT_WRITABLE : RIFT_READABLE;
  for (;;) {
    *need = (RiftNeed){ .fd = s->fd, .dir = dir, .seen = rift_seen(s->fd, dir) };
    /* After `seen`: a close that is not seen here counts an event that `seen` lacks. */
    const char *stopped = rift_stopped(s, dir);
    if (stopped) {
      *result = rift_net_error(stopped);
      return true;
    }
    ssize_t n = -1;
    switch (io->op) {
      case RIFT_ACCEPT: {
        int fd = accept(s->fd, NULL, NULL);
        if (fd < 0) break;
        if (rift_prepare_fd(fd) == 0) *result = rift_socket_result(fd, RIFT_CONN);
        else {
          *result = rift_os_error(errno);
          close(fd);
        }
        return true;
      }
      case RIFT_READ:
        if (s->drained && !sure && s->read_seen == need->seen) return false;
        n = recv(s->fd, io->bytes, io->len, 0);
        if (n < 0) break;
        /* After the end of the stream no event follows. */
        s->drained = n && (size_t)n < io->len && !rift_ended(s->fd);
        s->read_seen = need->seen;
        *result = rift_val_result_ok(rift_bytes_from_slice(io->bytes, n));
        return true;
      case RIFT_DATAGRAM: {
        struct sockaddr_storage from = {0};
        socklen_t size = sizeof(from);
        n = recvfrom(s->fd, io->bytes, io->len, 0, (struct sockaddr *)&from, &size);
        if (n < 0) break;
        RiftVal data = rift_bytes_from_slice(io->bytes, n);
        *result = rift_val_result_ok(rift_record_pair(data, rift_format_address(&from, size)));
        return true;
      }
      case RIFT_SENDTO:
        n = sendto(s->fd, io->bytes, io->len, MSG_NOSIGNAL, io->to->ai_addr, io->to->ai_addrlen);
        if (n < 0) break;
        *result = rift_val_result_ok(rift_val_int(n));
        return true;
      default:
        if (io->at < io->len) n = send(s->fd, io->bytes + io->at, io->len - io->at, MSG_NOSIGNAL);
        if (n > 0) io->at += (size_t)n;
        if (io->at == io->len) {
          *result = rift_val_result_ok(rift_val_unit());
          return true;
        }
        if (n > 0) continue;
        if (!n) errno = EPIPE;
    }
    if (errno == EINTR) continue;
    if (errno == EAGAIN || errno == EWOULDBLOCK) return false;
    *result = rift_os_error(errno);
    return true;
  }
}

/* Does the operation, and waits until `end` for what it needs. */
static RiftVal rift_do_io(RiftSocket *s, RiftIo *io, int64_t end) {
  for (;;) {
    RiftVal result;
    RiftNeed need;
    bool over = end >= 0 && rift_mono_ms() >= end;
    if (rift_try_io(s, io, over, &result, &need)) return result;
    if (over) return rift_net_error("timed out");
    int err = rift_ready(need, end);
    if (err && err != ETIMEDOUT) return rift_os_error(err);
  }
}

static RiftIo rift_reading(int op, int64_t max) {
  return (RiftIo){ .op = op, .len = max < RIFT_READ_MOST ? (size_t)max : RIFT_READ_MOST };
}

static void rift_check_max(int op, int64_t max, const char *name) {
  if ((op != RIFT_READ && op != RIFT_DATAGRAM) || max >= 1) return;
  char msg[128];
  snprintf(msg, sizeof(msg), "`%s` needs a `max` of at least 1, but got %" PRId64, name, max);
  rift_trap(msg);
}

/* Takes the direction, after the tasks that have it. Returns why it cannot, or NULL. */
static const char *rift_claim(RiftSocket *s, int dir, int64_t end) {
  unsigned busy = RIFT_BUSY << dir, state = rift_state(s) & (RIFT_ALL_BUSY & ~busy);
  if (!rift_cancelled() && __atomic_compare_exchange_n(&s->state, &state, state | busy, false,
                                                       __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) return NULL;
  rift_lock_socket(s);
  const char *error;
  while (!(error = rift_stopped(s, dir)) && (rift_state(s) & busy)) {
    if (end >= 0 && rift_mono_ms() >= end) {
      error = "timed out";
      break;
    }
    s->waiters++;
    rift_sleep_in(&s->turns, RIFT_FOR_SOCKET, end);
    s->waiters--;
  }
  if (!error) rift_set_state(s, busy);
  rift_unlock_socket(s);
  return error;
}

/* Ends an operation that had the direction. Returns why its result does not count, when
   the socket was closed meanwhile, or NULL. */
static const char *rift_give_back(RiftSocket *s, int dir) {
  unsigned busy = RIFT_BUSY << dir, state = rift_state(s) & RIFT_ALL_BUSY;
  if (__atomic_compare_exchange_n(&s->state, &state, state & ~busy, false,
                                  __ATOMIC_RELEASE, __ATOMIC_RELAXED)) return NULL;
  rift_lock_socket(s);
  const char *closed = rift_refused(s, dir);
  rift_clear_state(s, busy);
  rift_release_fd(s);
  rift_wake_all(&s->turns);
  if (s->wanted && dir == RIFT_READABLE) {
    s->wanted = false;
    if (s->pins) rift_fd_ready(s->fd, dir);
  }
  rift_unlock_socket(s);
  return closed;
}

static RiftVal rift_socket_io(RiftVal sock, int op, int64_t max, RiftVal data,
                              RiftVal address, int64_t end, const char *name) {
  RiftSocket *s = sock.data.p;
  rift_check_max(op, max, name);
  RiftVal dest = rift_val_unit();
  struct addrinfo *to = NULL;
  if (op == RIFT_SENDTO) {
    dest = rift_lookup(address, SOCK_DGRAM, end);
    if (dest.tag != RK_HANDLE) return dest;
    to = ((RiftAddresses *)dest.data.p)->addresses;
  }
  int dir = rift_writes(op) ? RIFT_WRITABLE : RIFT_READABLE;
  const char *error = rift_claim(s, dir, end);
  RiftVal result;
  if (error) result = rift_net_error(error);
  else {
    RiftIo io = dir ? (RiftIo){ op, (uint8_t *)rift_bytes_ptr(data), (size_t)rift_bytes_len(data), 0, to }
                    : rift_reading(op, max);
    result = rift_do_io(s, &io, end);
    error = rift_give_back(s, dir);
    if (error) {
      rift_drop(result);
      result = rift_net_error(error);
    }
  }
  rift_drop(dest);
  return result;
}

/* Tries the operation of a socket arm, whose socket is pinned. True when the arm is taken,
   and else the arm has what it waits for. */
static bool rift_try_socket_arm(RiftArm *a, bool sure, RiftVal *result) {
  RiftSocket *s = a->target.data.p;
  RiftNeed need = { .fd = s->fd, .dir = RIFT_READABLE };
  rift_lock();
  const char *stopped = rift_stopped(s, false);
  bool busy = rift_state(s) & (RIFT_BUSY << RIFT_READABLE);
  if (busy) {
    s->wanted = true;
    need.seen = rift_seen(s->fd, RIFT_READABLE);
  } else if (!stopped) rift_set_state(s, RIFT_BUSY << RIFT_READABLE);
  rift_unlock();
  if (stopped) {
    *result = rift_net_error(stopped);
    return true;
  }
  if (!busy) {
    RiftIo io = rift_reading(a->io, a->value.data.i);
    bool taken = rift_try_io(s, &io, sure, result, &need);
    stopped = rift_give_back(s, RIFT_READABLE);
    if (stopped) {
      if (taken) rift_drop(*result);
      *result = rift_net_error(stopped);
    }
    if (taken || stopped) return true;
  }
  int err = rift_poll_for(need);
  if (err) *result = rift_os_error(err);
  a->fd = need.fd;
  a->dir = need.dir;
  a->seen = need.seen;
  return err != 0;
}

static void rift_pin_sockets(RiftArm *arms, int64_t count, int by) {
  rift_lock();
  for (int64_t i = 0; i < count; i++) {
    if (arms[i].op != RIFT_READY) continue;
    RiftSocket *s = arms[i].target.data.p;
    rift_set_state(s, RIFT_WATCHED);
    s->pins += by;
    if (by < 0) rift_release_fd(s);
    rift_unwatch(s);
  }
  rift_unlock();
}

/* Does the first arm that can go on, without a wait. Returns its place as `rift_choose`
   gives it, or -1. */
static int64_t rift_try_arms(RiftArm *arms, int64_t count, bool sure, RiftVal *result) {
  for (int64_t i = 0; i < count; i++) {
    if (arms[i].op == RIFT_READY) {
      if (rift_try_socket_arm(&arms[i], sure, result)) return i;
      continue;
    }
    RiftChoice choice = rift_choose_kept(&arms[i], 1, RIFT_FOR_TASK, 0);
    if (choice.selected < 0 || choice.selected == 1) continue;
    *result = rift_chosen_value(&choice);
    return choice.selected == 0 ? i : count + 1 + i;
  }
  return -1;
}

/* As rift_select, with arms that are operations of sockets: `io` is the operation, and
   `value` holds the most bytes it reads. Such an arm sleeps until its socket can have
   changed, and then every arm is tried again, in order. */
static RiftVal rift_select_sockets(RiftArm *arms, int64_t count, int64_t ms, int64_t *selected) {
  for (int64_t i = 0; i < count; i++)
    if (arms[i].op == RIFT_READY)
      rift_check_max(arms[i].io, arms[i].value.data.i, arms[i].io == RIFT_READ ? "net_read" : "udp_recv");
  int64_t end = ms ? rift_deadline(ms) : 0;
  RiftVal result = rift_val_unit();
  *selected = -1;
  rift_pin_sockets(arms, count, 1);
  while (!rift_cancelled()) {
    *selected = rift_try_arms(arms, count, ms == 0, &result);
    if (*selected >= 0) break;
    RiftChoice choice = rift_choose_kept(arms, count, RIFT_FOR_SOCKET, end);
    int64_t at = choice.selected;
    if (at >= 0 && at < count && arms[at].op == RIFT_READY) continue;
    *selected = at;
    result = rift_chosen_value(&choice);
    break;
  }
  rift_pin_sockets(arms, count, -1);
  for (int64_t i = 0; i < count; i++) rift_drop(arms[i].value);
  return result;
}

static RiftVal rift_take_for_tls(RiftSocket *s) {
  rift_lock_socket(s);
  const char *error = rift_refused(s, true);
  if (!error && (s->waiters || s->pins || (rift_state(s) & RIFT_ALL_BUSY))) error = "the connection is in use";
  if (!error && rift_is_tls(s)) error = "the connection already uses TLS";
  int fd = -1, err = 0;
  if (!error) {
    fd = fcntl(s->fd, F_DUPFD_CLOEXEC, 0);
    if (fd < 0) err = errno;
    else {
      rift_unpoll_fd(s->fd);
      rift_set_state(s, RIFT_CLOSED);
      rift_release_fd(s);
    }
  }
  rift_unlock_socket(s);
  if (error) return rift_net_error(error);
  if (fd < 0) return rift_os_error(err);
  rift_new_fd(fd);
  return rift_socket_result(fd, RIFT_CONN);
}

#ifdef RIFT_NW_TLS
/* OpenSSL is preferred on macOS, where it can send the end of a stream and go on reading.
   A server needs it, since the framework takes a server's key from a keychain only. */
static bool rift_tls_uses_nw(void) {
#if TARGET_OS_IPHONE
  return true;
#else
  const char *chosen = getenv("RIFT_TLS");
  if (chosen && !strcmp(chosen, "apple")) return true;
  if (chosen && !strcmp(chosen, "openssl")) return false;
  pthread_once(&rift_ssl_once, rift_load_ssl);
  return rift_ssl_load_error != NULL;
#endif
}
#endif

static RiftVal rift_tls_setup(RiftSocket *s, bool server, RiftVal name, RiftVal file) {
  const char *first = rift_text_str(name);
  const char *path = file.tag == RK_UNIT ? NULL : rift_text_str(file);
  if (strlen(first) != (size_t)rift_text_byte_len(name) ||
      (path && strlen(path) != (size_t)rift_text_byte_len(file)))
    return rift_net_error("TLS name or path contains a NUL byte");
  if (!server && !*first) return rift_net_error("TLS server name cannot be empty");
#ifdef RIFT_NW_TLS
  if (!server && rift_tls_uses_nw()) {
    const char *error;
    s->nw = rift_nw_client(s->fd, first, path, &error);
    if (!s->nw) return rift_net_error(error);
    rift_new_fd(s->nw->plain[0]);
    return rift_val_unit();
  }
#endif
  pthread_once(&rift_ssl_once, rift_load_ssl);
  if (rift_ssl_load_error) return rift_net_error(rift_ssl_load_error);
  tls.ERR_clear_error();
  s->ctx = tls.SSL_CTX_new(server ? tls.TLS_server_method() : tls.TLS_client_method());
  if (!s->ctx) return rift_tls_error(NULL, "failed to create TLS context");
  tls.SSL_CTX_ctrl(s->ctx, RIFT_SSL_CTRL_MODE, RIFT_SSL_PARTIAL_WRITE | RIFT_SSL_MOVING_WRITE_BUFFER, NULL);
  tls.SSL_CTX_ctrl(s->ctx, RIFT_SSL_CTRL_SET_MIN_PROTO_VERSION, RIFT_TLS1_2_VERSION, NULL);
  if (tls.SSL_CTX_ctrl(s->ctx, RIFT_SSL_CTRL_SET_GROUPS_LIST, 0, (void *)"*X25519MLKEM768:*X25519:P-256:P-384") != 1) {
    tls.ERR_clear_error();
    if (tls.SSL_CTX_ctrl(s->ctx, RIFT_SSL_CTRL_SET_GROUPS_LIST, 0, (void *)"X25519MLKEM768:X25519:P-256:P-384") != 1)
      tls.ERR_clear_error();
  }
  if (server) {
    if (tls.SSL_CTX_use_certificate_chain_file(s->ctx, first) != 1)
      return rift_tls_error(NULL, "cannot load TLS certificate");
    if (tls.SSL_CTX_use_PrivateKey_file(s->ctx, path, RIFT_SSL_FILETYPE_PEM) != 1 || tls.SSL_CTX_check_private_key(s->ctx) != 1)
      return rift_tls_error(NULL, "cannot load TLS private key");
  } else {
    tls.SSL_CTX_set_verify(s->ctx, RIFT_SSL_VERIFY_PEER, NULL);
    int ok = path ? tls.SSL_CTX_load_verify_locations(s->ctx, path, NULL) :
                    tls.SSL_CTX_set_default_verify_paths(s->ctx);
    if (ok != 1) return rift_tls_error(NULL, path ? "cannot load CA file" : "cannot load system CA certificates");
  }
  s->ssl = tls.SSL_new(s->ctx);
  if (!s->ssl || tls.SSL_set_fd(s->ssl, s->fd) != 1)
    return rift_tls_error(NULL, "failed to attach socket to TLS session");
  if (!server) {
    X509_VERIFY_PARAM *param = tls.SSL_get0_param(s->ssl);
    if (!param) return rift_net_error("failed to obtain TLS verification parameters");
    struct in6_addr ip;
    if (inet_pton(AF_INET, first, &ip) || inet_pton(AF_INET6, first, &ip)) {
      if (tls.X509_VERIFY_PARAM_set1_ip_asc(param, first) != 1)
        return rift_tls_error(NULL, "failed to set TLS IP verification");
    } else if (tls.SSL_ctrl(s->ssl, RIFT_SSL_CTRL_SET_TLSEXT_HOSTNAME, 0, (void *)first) != 1 ||
               tls.X509_VERIFY_PARAM_set1_host(param, first, strlen(first)) != 1) {
      return rift_tls_error(NULL, "failed to set TLS hostname verification");
    }
  }
  return rift_val_unit();
}

static RiftVal rift_tls_info(RiftVal sock, bool want_group) {
  RiftSocket *s = sock.data.p;
  rift_lock();
  bool closed = rift_state(s) & RIFT_CLOSED;
  const char *out = NULL;
#ifdef RIFT_NW_TLS
  if (!closed && s->nw) out = rift_nw_info(s->nw, want_group);
#endif
  if (!closed && s->ssl) {
    if (!want_group) {
      out = tls.SSL_get_version(s->ssl);
    } else {
      int id = (int)tls.SSL_ctrl(s->ssl, RIFT_SSL_CTRL_GET_NEGOTIATED_GROUP, 0, NULL);
      if (id > 0) {
        if (tls.SSL_group_to_name) out = tls.SSL_group_to_name(s->ssl, id);
        else if (tls.OBJ_nid2sn) out = tls.OBJ_nid2sn(id);
      }
    }
  }
  RiftVal v = out ? rift_text_new(out, strlen(out)) : rift_val_text_lit("");
  rift_unlock();
  return v;
}

static RiftVal rift_tls_open(int op, RiftVal source, RiftVal name, RiftVal file, int64_t end) {
  RiftVal conn, unit = rift_val_unit();
  if (op == RIFT_TLS_UPGRADE) conn = rift_take_for_tls(source.data.p);
  else if (op == RIFT_TLS_ACCEPT)
    conn = rift_socket_io(source, RIFT_ACCEPT, 0, unit, unit, end, "tls_accept");
  else conn = rift_socket_open(source, RIFT_CONN, false, end);
  if (conn.vtag != 0) return conn;
  RiftSocket *s = ((RiftVariant *)conn.data.p)->fields[0].data.p;
  RiftVal result = rift_tls_setup(s, op == RIFT_TLS_ACCEPT, name, file);
  if (result.tag == RK_UNIT) result = rift_do_io(s, &(RiftIo){ .op = op }, end);
  if (result.vtag != 0) { rift_drop(conn); return result; }
  rift_drop(result);
  return conn;
}
#endif
"#;

const STDIN_RUNTIME: &str = r#"
#ifdef _WIN32
static volatile LONG rift_stdin_spin = 0;
static volatile LONG rift_stdin_line_spin = 0;
static void rift_stdin_lock_acquire(void) {
  while (InterlockedExchange(&rift_stdin_spin, 1) != 0) Sleep(0);
}
static void rift_stdin_lock_release(void) {
  InterlockedExchange(&rift_stdin_spin, 0);
}
static void rift_stdin_line_lock_acquire(void) {
  while (InterlockedExchange(&rift_stdin_line_spin, 1) != 0) Sleep(0);
}
static void rift_stdin_line_lock_release(void) {
  InterlockedExchange(&rift_stdin_line_spin, 0);
}
static uint16_t rift_stdin_high_surrogate = 0;
#else
static pthread_mutex_t rift_stdin_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t rift_stdin_line_lock = PTHREAD_MUTEX_INITIALIZER;
static void rift_stdin_lock_acquire(void) { pthread_mutex_lock(&rift_stdin_lock); }
static void rift_stdin_lock_release(void) { pthread_mutex_unlock(&rift_stdin_lock); }
static void rift_stdin_line_lock_acquire(void) { pthread_mutex_lock(&rift_stdin_line_lock); }
static void rift_stdin_line_lock_release(void) { pthread_mutex_unlock(&rift_stdin_line_lock); }
#endif

static uint8_t *rift_stdin_buf = NULL;
static size_t rift_stdin_pos = 0;
static size_t rift_stdin_len = 0;
static size_t rift_stdin_cap = 0;
static uint64_t rift_stdin_head_seq = 0;

static void rift_stdin_buf_push(const uint8_t *src, size_t n) {
  if (n == 0) return;
  if (rift_stdin_pos == rift_stdin_len) {
    rift_stdin_pos = 0;
    rift_stdin_len = 0;
  } else if (rift_stdin_pos > 0 && rift_stdin_len + n > rift_stdin_cap) {
    size_t rem = rift_stdin_len - rift_stdin_pos;
    memmove(rift_stdin_buf, rift_stdin_buf + rift_stdin_pos, rem);
    rift_stdin_pos = 0;
    rift_stdin_len = rem;
  }
  if (rift_stdin_len + n > rift_stdin_cap) {
    size_t new_cap = rift_stdin_cap ? rift_stdin_cap : 1024;
    while (new_cap < rift_stdin_len + n) new_cap *= 2;
    uint8_t *nb = (uint8_t *)realloc(rift_stdin_buf, new_cap);
    if (!nb) rift_trap("out of memory");
    rift_stdin_buf = nb;
    rift_stdin_cap = new_cap;
  }
  memcpy(rift_stdin_buf + rift_stdin_len, src, n);
  rift_stdin_len += n;
}

static size_t rift_stdin_buf_take(uint8_t *dst, size_t cap) {
  size_t avail = rift_stdin_len - rift_stdin_pos;
  size_t take = (avail < cap) ? avail : cap;
  if (take > 0) {
    memcpy(dst, rift_stdin_buf + rift_stdin_pos, take);
    rift_stdin_pos += take;
    rift_stdin_head_seq++;
    if (rift_stdin_pos == rift_stdin_len) {
      rift_stdin_pos = 0;
      rift_stdin_len = 0;
    }
  }
  return take;
}

#ifdef _WIN32
static void rift_stdin_pop_line_char(void) {
  bool removed = false;
  while (rift_stdin_len > rift_stdin_pos) {
    uint8_t last = rift_stdin_buf[rift_stdin_len - 1];
    if (last == '\n' || last == '\r') break;
    rift_stdin_len--;
    removed = true;
    if ((last & 0xC0u) != 0x80u) break;
  }
  if (removed) rift_stdin_head_seq++;
  if (rift_stdin_pos == rift_stdin_len) {
    rift_stdin_pos = 0;
    rift_stdin_len = 0;
  }
}

static void rift_stdin_push_codepoint(uint32_t cp) {
  uint8_t u[4];
  size_t n = 0;
  if (cp <= 0x7Fu) {
    u[0] = (uint8_t)cp; n = 1;
  } else if (cp <= 0x7FFu) {
    u[0] = (uint8_t)(0xC0u | (cp >> 6));
    u[1] = (uint8_t)(0x80u | (cp & 0x3Fu));
    n = 2;
  } else if (cp <= 0xFFFFu) {
    u[0] = (uint8_t)(0xE0u | (cp >> 12));
    u[1] = (uint8_t)(0x80u | ((cp >> 6) & 0x3Fu));
    u[2] = (uint8_t)(0x80u | (cp & 0x3Fu));
    n = 3;
  } else if (cp <= 0x10FFFFu) {
    u[0] = (uint8_t)(0xF0u | (cp >> 18));
    u[1] = (uint8_t)(0x80u | ((cp >> 12) & 0x3Fu));
    u[2] = (uint8_t)(0x80u | ((cp >> 6) & 0x3Fu));
    u[3] = (uint8_t)(0x80u | (cp & 0x3Fu));
    n = 4;
  }
  if (n > 0) rift_stdin_buf_push(u, n);
}

static bool rift_stdin_drain_console(HANDLE h_in) {
  DWORD avail = 0;
  if (!GetNumberOfConsoleInputEvents(h_in, &avail)) return false;
  while (avail > 0) {
    INPUT_RECORD recs[32];
    DWORD want = (avail < 32u) ? avail : 32u;
    DWORD got = 0;
    if (!ReadConsoleInputW(h_in, recs, want, &got)) return false;
    if (got == 0) break;
    for (DWORD i = 0; i < got; i++) {
      if (recs[i].EventType == KEY_EVENT &&
          recs[i].Event.KeyEvent.bKeyDown &&
          recs[i].Event.KeyEvent.uChar.UnicodeChar != 0) {
        uint16_t unit = (uint16_t)recs[i].Event.KeyEvent.uChar.UnicodeChar;
        WORD rep = recs[i].Event.KeyEvent.wRepeatCount;
        if (rep == 0) rep = 1;
        for (WORD r = 0; r < rep; r++) {
          if (unit == 0x0008u && !rift_raw_mode_active) {
            rift_stdin_high_surrogate = 0;
            rift_stdin_pop_line_char();
          } else if (unit >= 0xD800u && unit <= 0xDBFFu) {
            rift_stdin_high_surrogate = unit;
          } else if (unit >= 0xDC00u && unit <= 0xDFFFu) {
            if (rift_stdin_high_surrogate != 0) {
              uint32_t cp = 0x10000u + ((((uint32_t)rift_stdin_high_surrogate - 0xD800u) << 10) | ((uint32_t)unit - 0xDC00u));
              rift_stdin_high_surrogate = 0;
              rift_stdin_push_codepoint(cp);
            }
          } else {
            rift_stdin_high_surrogate = 0;
            rift_stdin_push_codepoint((uint32_t)unit);
          }
        }
      }
    }
    avail = (avail > got) ? (avail - got) : 0;
  }
  return true;
}

typedef enum { RIFT_WIN_PIPE = 1, RIFT_WIN_DISK = 2, RIFT_WIN_CONSOLE = 3, RIFT_WIN_OTHER = 4 } RiftWinStdinKind;

static bool rift_win_stdin_kind(HANDLE *h_out, RiftWinStdinKind *k_out) {
  HANDLE h = GetStdHandle(STD_INPUT_HANDLE);
  if (h == NULL || h == INVALID_HANDLE_VALUE) return false;
  *h_out = h;
  DWORD ft = GetFileType(h);
  if (ft == FILE_TYPE_PIPE) { *k_out = RIFT_WIN_PIPE; return true; }
  if (ft == FILE_TYPE_DISK) { *k_out = RIFT_WIN_DISK; return true; }
  DWORD cmode = 0;
  if (GetConsoleMode(h, &cmode)) { *k_out = RIFT_WIN_CONSOLE; return true; }
  *k_out = RIFT_WIN_OTHER;
  return true;
}

/* Called while holding `rift_stdin_lock`. Returns 1 on data, 2 on EOF, 0 if would block, -1 on error. */
static int rift_stdin_try_fill_locked(HANDLE h_in, RiftWinStdinKind kind) {
  if (kind == RIFT_WIN_PIPE) {
    DWORD avail = 0;
    if (!PeekNamedPipe(h_in, NULL, 0, NULL, &avail, NULL)) {
      if (GetLastError() == ERROR_BROKEN_PIPE) return 2;
      return -1;
    }
    if (avail == 0) return 0;
    uint8_t chunk[4096];
    DWORD want = (avail < (DWORD)sizeof(chunk)) ? avail : (DWORD)sizeof(chunk);
    DWORD n = 0;
    if (!ReadFile(h_in, chunk, want, &n, NULL)) {
      if (GetLastError() == ERROR_BROKEN_PIPE) return 2;
      return -1;
    }
    if (n == 0) return 2;
    rift_stdin_buf_push(chunk, (size_t)n);
    return 1;
  }
  if (kind == RIFT_WIN_DISK) {
    uint8_t chunk[4096];
    DWORD n = 0;
    if (!ReadFile(h_in, chunk, (DWORD)sizeof(chunk), &n, NULL)) return -1;
    if (n == 0) return 2;
    rift_stdin_buf_push(chunk, (size_t)n);
    return 1;
  }
  if (kind == RIFT_WIN_CONSOLE) {
    size_t before = rift_stdin_len - rift_stdin_pos;
    if (!rift_stdin_drain_console(h_in)) return -1;
    return ((rift_stdin_len - rift_stdin_pos) != before) ? 1 : 0;
  }
  return -1;
}
#else
/* Called while holding `rift_stdin_lock`. Returns 1 on data, 2 on EOF, 0 if EAGAIN, -1 on error. */
static int rift_stdin_try_fill_locked(int *err_out) {
  int orig_flags = fcntl(STDIN_FILENO, F_GETFL);
  if (orig_flags < 0) {
    if (err_out) *err_out = errno;
    return -1;
  }
  bool toggled = ((orig_flags & O_NONBLOCK) == 0);
  if (toggled && fcntl(STDIN_FILENO, F_SETFL, orig_flags | O_NONBLOCK) < 0) {
    if (err_out) *err_out = errno;
    return -1;
  }
  uint8_t chunk[4096];
  ssize_t n;
  int read_err = 0;
  do {
    n = read(STDIN_FILENO, chunk, sizeof(chunk));
    read_err = (n < 0) ? errno : 0;
  } while (n < 0 && read_err == EINTR);
  if (toggled) (void)fcntl(STDIN_FILENO, F_SETFL, orig_flags);
  if (n == 0) return 2;
  if (n > 0) {
    rift_stdin_buf_push(chunk, (size_t)n);
    return 1;
  }
  if (read_err == EAGAIN || read_err == EWOULDBLOCK) return 0;
  if (err_out) *err_out = read_err;
  return -1;
}
#endif

static RiftVal rift_read_line(void) {
  rift_stdin_line_lock_acquire();
  RiftStrBuf sb = { NULL, 0, 0 };
  bool got_any = false;
  bool have_head = false;
  uint64_t last_head = 0;
  size_t scan_off = 0;
#ifdef _WIN32
  HANDLE h_in = NULL;
  RiftWinStdinKind kind = RIFT_WIN_OTHER;
  if (!rift_win_stdin_kind(&h_in, &kind)) {
    rift_stdin_line_lock_release();
    return rift_val_variant_unit(1);
  }
#endif
  for (;;) {
    bool done = false;
    bool progressed = false;
    rift_stdin_lock_acquire();
    size_t avail = rift_stdin_len - rift_stdin_pos;
    if (!have_head || last_head != rift_stdin_head_seq || scan_off > avail) {
      have_head = true;
      last_head = rift_stdin_head_seq;
      scan_off = 0;
    }
    size_t scan = rift_stdin_pos + scan_off;
    bool found_nl = false;
    uint8_t delim = 0;
    while (scan < rift_stdin_len) {
      uint8_t b = rift_stdin_buf[scan];
      if (b == '\n'
#ifdef _WIN32
          || (kind == RIFT_WIN_CONSOLE && b == '\r')
#endif
      ) {
        found_nl = true;
        delim = b;
        break;
      }
      scan++;
    }
    if (found_nl) {
      for (size_t i = rift_stdin_pos; i < scan; i++) {
        rift_sb_putc(&sb, (char)rift_stdin_buf[i]);
      }
      got_any = true;
      rift_stdin_pos = scan + 1;
#ifdef _WIN32
      if (kind == RIFT_WIN_CONSOLE && delim == '\r' &&
          rift_stdin_pos < rift_stdin_len && rift_stdin_buf[rift_stdin_pos] == '\n') {
        rift_stdin_pos++;
      }
#endif
      (void)delim;
      rift_stdin_head_seq++;
      if (rift_stdin_pos == rift_stdin_len) {
        rift_stdin_pos = 0;
        rift_stdin_len = 0;
      }
      done = true;
    } else {
      scan_off = rift_stdin_len - rift_stdin_pos;
#ifdef _WIN32
      int fr = rift_stdin_try_fill_locked(h_in, kind);
#else
      int rerr = 0;
      int fr = rift_stdin_try_fill_locked(&rerr);
#endif
      if (fr == 2 || fr < 0) {
        if (rift_stdin_pos < rift_stdin_len) {
          for (size_t i = rift_stdin_pos; i < rift_stdin_len; i++) {
            rift_sb_putc(&sb, (char)rift_stdin_buf[i]);
          }
          got_any = true;
          rift_stdin_pos = 0;
          rift_stdin_len = 0;
          rift_stdin_head_seq++;
        }
        done = true;
      } else if (fr == 1) {
        progressed = true;
      }
    }
    rift_stdin_lock_release();
    if (done) break;
    if (progressed) continue;
    if (fflush(stdout) != 0) {
      free(sb.buf);
      rift_stdin_line_lock_release();
      rift_trap("cannot write output");
    }
    /* Wait outside `rift_stdin_lock` until stdin becomes readable. */
#ifdef _WIN32
    if (kind == RIFT_WIN_PIPE) {
      Sleep(5);
    } else if (kind == RIFT_WIN_CONSOLE) {
      DWORD w = WaitForSingleObject(h_in, 50);
      if (w != WAIT_OBJECT_0 && w != WAIT_TIMEOUT) break;
    } else {
      break;
    }
#else
    struct pollfd pfd;
    pfd.fd = STDIN_FILENO;
    pfd.events = POLLIN;
    pfd.revents = 0;
    int r = poll(&pfd, 1, 50);
    if (r < 0 && errno != EINTR) break;
    if (r > 0 && (pfd.revents & (POLLERR | POLLNVAL))) break;
#endif
  }
  rift_stdin_line_lock_release();
  if (!got_any) {
    free(sb.buf);
    return rift_val_variant_unit(1);
  }
  if (sb.len > 0 && sb.buf[sb.len - 1] == '\r') sb.len--;
  RiftVal out = rift_text_outside(sb.buf ? sb.buf : "", sb.len,
                                  "cannot read standard input: stream did not contain valid UTF-8");
  free(sb.buf);
  return rift_val_some(out);
}

static RiftVal rift_read_stdin_within(int64_t max, int64_t ms) {
  if (max < 1) {
    char msg[96];
    snprintf(msg, sizeof(msg), "`read_stdin_within` needs a `max` of at least 1, but got %" PRId64, max);
    rift_trap(msg);
  }
  if (fflush(stdout) != 0) rift_trap("cannot write output");
  size_t cap = (max > 65536) ? 65536u : (size_t)max;
#ifdef _WIN32
  HANDLE h_in = NULL;
  RiftWinStdinKind kind = RIFT_WIN_OTHER;
  if (!rift_win_stdin_kind(&h_in, &kind) || kind == RIFT_WIN_OTHER) {
    return rift_val_result_err(rift_val_text_lit("cannot read standard input"));
  }
  ULONGLONG start = GetTickCount64();
  bool has_deadline = (ms <= 0) || ((uint64_t)ms <= UINT64_MAX - (uint64_t)start);
  ULONGLONG end = (ms <= 0) ? start : (has_deadline ? start + (ULONGLONG)ms : 0);
  uint8_t *buf = (uint8_t *)malloc(cap);
  if (!buf) rift_trap("out of memory");
  for (;;) {
    rift_stdin_lock_acquire();
    size_t take = rift_stdin_buf_take(buf, cap);
    if (take > 0) {
      rift_stdin_lock_release();
      RiftVal out = rift_bytes_from_slice(buf, (int64_t)take);
      free(buf);
      return rift_val_result_ok(out);
    }
    int fr = rift_stdin_try_fill_locked(h_in, kind);
    if (fr < 0) {
      rift_stdin_lock_release();
      free(buf);
      return rift_val_result_err(rift_val_text_lit("cannot read standard input"));
    }
    if (fr == 2) {
      rift_stdin_lock_release();
      free(buf);
      return rift_val_result_ok(rift_bytes_from_slice(NULL, 0));
    }
    take = rift_stdin_buf_take(buf, cap);
    rift_stdin_lock_release();
    if (take > 0) {
      RiftVal out = rift_bytes_from_slice(buf, (int64_t)take);
      free(buf);
      return rift_val_result_ok(out);
    }
    if (ms <= 0 || (has_deadline && GetTickCount64() >= end)) {
      rift_stdin_lock_acquire();
      take = rift_stdin_buf_take(buf, cap);
      rift_stdin_lock_release();
      if (take > 0) {
        RiftVal out = rift_bytes_from_slice(buf, (int64_t)take);
        free(buf);
        return rift_val_result_ok(out);
      }
      free(buf);
      return rift_val_result_err(rift_val_text_lit("timed out"));
    }
    if (kind == RIFT_WIN_PIPE) {
      Sleep(5);
    } else if (kind == RIFT_WIN_CONSOLE) {
      DWORD wait_ms = 50u;
      if (has_deadline) {
        ULONGLONG now = GetTickCount64();
        if (now >= end) continue;
        ULONGLONG rem = end - now;
        wait_ms = (rem < 50u) ? (DWORD)rem : 50u;
      }
      DWORD w = WaitForSingleObject(h_in, wait_ms);
      if (w != WAIT_OBJECT_0 && w != WAIT_TIMEOUT) {
        free(buf);
        return rift_val_result_err(rift_val_text_lit("cannot read standard input"));
      }
    }
  }
#else
  struct timespec ts_start;
  clock_gettime(CLOCK_MONOTONIC, &ts_start);
  int64_t start_ms = (int64_t)ts_start.tv_sec * 1000 + (int64_t)(ts_start.tv_nsec / 1000000);
  int64_t has_deadline = (ms <= 0) ? 1 : ((ms <= INT64_MAX - start_ms) ? 1 : 0);
  int64_t end_ms = (ms <= 0) ? start_ms : (has_deadline ? start_ms + ms : 0);
  int stop_fd = -1;
#if defined(RIFT_CAN_CANCEL) && RIFT_CAN_CANCEL
  if (rift_current()) {
    rift_lock();
    if (rift_cancelled()) {
      rift_unlock();
      return rift_val_result_err(rift_val_text_lit("task cancelled"));
    }
    if (rift_current()->wake[0] < 0) {
      int werr = rift_wake_pipe(rift_current()->wake);
      if (werr != 0) {
        rift_unlock();
        return rift_val_result_err(rift_val_text_lit("cannot prepare task wake"));
      }
    }
    stop_fd = rift_current()->wake[0];
    rift_unlock();
  }
#endif
  uint8_t *buf = (uint8_t *)malloc(cap);
  if (!buf) rift_trap("out of memory");
  for (;;) {
#if defined(RIFT_CAN_CANCEL) && RIFT_CAN_CANCEL
    if (rift_cancelled()) {
      free(buf);
      return rift_val_result_err(rift_val_text_lit("task cancelled"));
    }
#endif
    rift_stdin_lock_acquire();
#if defined(RIFT_CAN_CANCEL) && RIFT_CAN_CANCEL
    if (rift_cancelled()) {
      rift_stdin_lock_release();
      free(buf);
      return rift_val_result_err(rift_val_text_lit("task cancelled"));
    }
#endif
    size_t take = rift_stdin_buf_take(buf, cap);
    if (take > 0) {
      rift_stdin_lock_release();
      RiftVal out = rift_bytes_from_slice(buf, (int64_t)take);
      free(buf);
      return rift_val_result_ok(out);
    }
    int rerr = 0;
    int fr = rift_stdin_try_fill_locked(&rerr);
    if (fr < 0) {
      rift_stdin_lock_release();
      free(buf);
      const char *e = strerror(rerr);
      return rift_val_result_err(rift_text_new(e, strlen(e)));
    }
    if (fr == 2) {
      rift_stdin_lock_release();
      free(buf);
      return rift_val_result_ok(rift_bytes_from_slice(NULL, 0));
    }
#if defined(RIFT_CAN_CANCEL) && RIFT_CAN_CANCEL
    /* If cancellation arrived during refill, leave newly read bytes buffered for surviving readers. */
    if (rift_cancelled()) {
      rift_stdin_lock_release();
      free(buf);
      return rift_val_result_err(rift_val_text_lit("task cancelled"));
    }
#endif
    take = rift_stdin_buf_take(buf, cap);
    rift_stdin_lock_release();
    if (take > 0) {
      RiftVal out = rift_bytes_from_slice(buf, (int64_t)take);
      free(buf);
      return rift_val_result_ok(out);
    }
    int timeout = 50;
    if (ms <= 0) {
      free(buf);
      return rift_val_result_err(rift_val_text_lit("timed out"));
    }
    if (has_deadline) {
      struct timespec ts_now;
      clock_gettime(CLOCK_MONOTONIC, &ts_now);
      int64_t now_ms = (int64_t)ts_now.tv_sec * 1000 + (int64_t)(ts_now.tv_nsec / 1000000);
      int64_t rem = end_ms - now_ms;
      if (rem <= 0) {
        /* One final buffer check before reporting timeout. */
        rift_stdin_lock_acquire();
        take = rift_stdin_buf_take(buf, cap);
        rift_stdin_lock_release();
        if (take > 0) {
          RiftVal out = rift_bytes_from_slice(buf, (int64_t)take);
          free(buf);
          return rift_val_result_ok(out);
        }
        free(buf);
        return rift_val_result_err(rift_val_text_lit("timed out"));
      }
      timeout = (rem < 50) ? (int)rem : 50;
    }
    struct pollfd pfds[2];
    pfds[0].fd = STDIN_FILENO;
    pfds[0].events = POLLIN;
    pfds[0].revents = 0;
    nfds_t nfds = 1;
    if (stop_fd >= 0) {
      pfds[1].fd = stop_fd;
      pfds[1].events = POLLIN;
      pfds[1].revents = 0;
      nfds = 2;
    }
    int r = poll(pfds, nfds, timeout);
    if (r > 0 && (pfds[0].revents & (POLLERR | POLLNVAL))) {
      free(buf);
      return rift_val_result_err(rift_val_text_lit("cannot read standard input"));
    }
    if (r < 0 && errno != EINTR) {
      const char *e = strerror(errno);
      free(buf);
      return rift_val_result_err(rift_text_new(e, strlen(e)));
    }
  }
#endif
}
"#;

fn require_posix() -> Result<(), String> {
    if cfg!(unix) {
        Ok(())
    } else {
        Err("standalone sockets and tasks require POSIX".into())
    }
}

fn collect_func_refs(f: &Func, refs: &mut BTreeSet<SymbolId>) {
    for block in &f.blocks {
        for inst in &block.insts {
            if let Op::FuncRef(sym) | Op::Spawn { func: sym, .. } = inst.op {
                refs.insert(sym);
            }
        }
    }
}

fn emit_func_sig(out: &mut String, cname: &str, f: &Func) {
    let ret = c_type_of_kind(f.ret);
    let mut params = Vec::with_capacity(f.params.len() + 1);
    params.push("bool _proved".to_string());
    for &p in &f.params {
        params.push(format!("{} {}", c_type_of_kind(f.kind(p)), vname(p)));
    }
    let _ = writeln!(out, "static {ret} {cname}({});", params.join(", "));
}

fn emit_func_def(
    out: &mut String,
    ws: &Workspace,
    owner: SymbolId,
    cname: &str,
    f: &Func,
    funcs: &BTreeMap<SymbolId, &Func>,
    plan: Option<&opt::Plan>,
) -> Result<(), String> {
    let can_cancel = plan.is_none();
    let ret = c_type_of_kind(f.ret);
    let mut sig_params = Vec::with_capacity(f.params.len() + 1);
    sig_params.push("bool _proved".to_string());
    for &p in &f.params {
        sig_params.push(format!("{} {}", c_type_of_kind(f.kind(p)), vname(p)));
    }
    let pooled = cname == fn_cname(owner) && opt::builder(f);
    if plan.is_some_and(|p| p.tree_builder) {
        let _ = writeln!(
            out,
            "static {ret} {cname}(RiftRegion **_pool, {}) {{",
            sig_params.join(", ")
        );
    } else if pooled {
        let mut args = String::from("NULL, _proved");
        for v in &f.params {
            let _ = write!(args, ", {v}");
        }
        let _ = writeln!(
            out,
            "static {ret} {cname}({}) {{ return {cname}_in({args}); }}",
            sig_params.join(", ")
        );
        let _ = writeln!(
            out,
            "static {ret} {cname}_in(RiftRegion **_pool, {}) {{",
            sig_params.join(", ")
        );
    } else if let Some(shape) = plan.and_then(opt::Plan::returns) {
        let (parts, code) = (shape.c_type(), opt::parts_name(cname));
        let mut args = String::from("_proved");
        for v in &f.params {
            let _ = write!(args, ", {v}");
        }
        let params = sig_params.join(", ");
        let _ = writeln!(
            out,
            "static {ret} {cname}({params}) {{ {parts} _parts = {code}({args}); {} }}",
            shape.close()
        );
        let _ = writeln!(out, "static {parts} {code}({params}) {{");
    } else {
        let _ = writeln!(out, "static {ret} {cname}({}) {{", sig_params.join(", "));
    }
    if !can_cancel
        && cname == fn_cname(owner)
        && let Some(code) = opt::tail_sum(f, cname)
    {
        out.push_str(&code);
        return Ok(());
    }
    let _ = writeln!(out, "  (void)_proved;");
    out.push_str("  bool _received = false; int64_t _selected = 0;\n");
    let param_set: BTreeSet<u32> = f.params.iter().map(|v| v.0).collect();
    for (i, &k) in f.kinds.iter().enumerate() {
        let vi = i as u32;
        if param_set.contains(&vi) {
            continue;
        }
        let init = match k {
            Kind::Value => "rift_val_unit()",
            Kind::F64 => "0.0",
            Kind::Bool => "false",
            Kind::Int(_) | Kind::Unit => "0",
        };
        let _ = writeln!(out, "  {} v{vi} = {init};", c_type_of_kind(k));
    }

    // A use can occur in a block printed before its definition.
    if let Some(plan) = plan {
        out.push_str(&plan.declarations);
    }
    let json_pool = plan.is_some_and(|p| p.json_pool);
    if json_pool {
        out.push_str("  RiftRegion *_json_pool = NULL;\n");
    }
    // A cancelled callee returns through each C frame. Drop only values
    // that the frame still owns at the call site or block entry.
    let live = can_cancel.then(|| (tir::liveness(f), f.borrowed()));
    let check_cancel = |out: &mut String, owned: &BTreeSet<Val>| {
        out.push_str("  if (rift_cancelled()) {\n");
        for &v in owned {
            let _ = writeln!(out, "    rift_drop({});", vname(v));
        }
        let zero = if f.ret == Kind::Value {
            "rift_val_unit()"
        } else {
            "0"
        };
        let _ = writeln!(out, "    return {zero};\n  }}");
    };
    let copies = (0..f.blocks.len()).filter_map(|bi| plan?.copy_of(bi));
    let blocks = (0..f.blocks.len())
        .map(|bi| (bi, None))
        .chain(copies.flat_map(|copy| copy.blocks.iter().map(move |&bi| (bi, Some(copy)))));
    for (bi, copy) in blocks {
        let block = &f.blocks[bi];
        let suffix = if copy.is_some() { "_bounded" } else { "" };
        let _ = writeln!(out, "bb_{bi}{suffix}:;");
        let mut owned = BTreeSet::new();
        if let Some((live, borrowed)) = &live {
            owned.extend(
                live.live_in[bi]
                    .iter()
                    .chain(block.params.iter().copied())
                    .filter(|&v| f.kind(v) == Kind::Value && !borrowed.contains(v)),
            );
            check_cancel(out, &owned);
        }
        if let Some(v) = tir::late::lone_remainder(block) {
            let _ = writeln!(out, "  RIFT_STAY({});", vname(v));
        }
        for (at, inst) in block.insts.iter().enumerate() {
            if let Op::Drop { .. } = inst.op
                && let Some(code) = plan.and_then(|p| p.code_of_drop(bi, at))
            {
                if !code.is_empty() {
                    let _ = writeln!(out, "  {code}");
                }
                continue;
            }
            if let Some(code) = copy.and_then(|c| c.code.get(&inst.dst?)) {
                out.push_str(code);
            } else if plan.is_some_and(|p| p.emit(out, inst)) {
                // The plan has written its own code.
            } else if let (Op::Concat { a, b }, Some(d)) = (&inst.op, inst.dst)
                && f.drops_next(bi, at, *a)
                && plan.is_none_or(|p| p.drops(*a))
            {
                let _ = writeln!(out, "  {d} = rift_append(&{a}, {});", vname(*b));
            } else {
                emit_inst(out, ws, owner, f, inst, funcs, pooled)?;
            }
            if let Some((_, borrowed)) = &live {
                inst.op.each_operand(|v, how| {
                    if how == tir::Use::Take {
                        owned.remove(&v);
                    }
                });
                if let Some(v) = inst.dst
                    && f.kind(v) == Kind::Value
                    && !borrowed.contains(v)
                {
                    owned.insert(v);
                }
                if matches!(
                    &inst.op,
                    Op::Call { .. }
                        | Op::CallLambda { .. }
                        | Op::CallValue { .. }
                        | Op::CallExtern { .. }
                        | Op::Channel { .. }
                        | Op::Select { .. }
                        | Op::Wait { .. }
                        | Op::Receive { .. }
                ) {
                    check_cancel(out, &owned);
                }
            }
        }
        match &block.end {
            End::Entry { checked, proved } => {
                let _ = writeln!(out, "  if (_proved) {{");
                emit_jump(out, f, plan, copy, bi, proved, "    ");
                let _ = writeln!(out, "  }} else {{");
                emit_jump(out, f, plan, copy, bi, checked, "    ");
                let _ = writeln!(out, "  }}");
            }
            End::Jump(t) => emit_jump(out, f, plan, copy, bi, t, "  "),
            End::Branch { cond, then, els } => {
                let _ = writeln!(out, "  if ({}) {{", vname(*cond));
                emit_jump(out, f, plan, copy, bi, then, "    ");
                let _ = writeln!(out, "  }} else {{");
                emit_jump(out, f, plan, copy, bi, els, "    ");
                let _ = writeln!(out, "  }}");
            }
            End::Return(v) => {
                if plan.is_some_and(|p| !p.searches.is_empty()) {
                    out.push_str("  rift_search_reset(&_search);\n");
                }
                if json_pool {
                    out.push_str("  rift_region_free(_json_pool);\n");
                }
                match plan.and_then(|p| p.return_parts(*v)) {
                    Some(code) => out.push_str(&code),
                    None => {
                        let _ = writeln!(out, "  return {};", vname(*v));
                    }
                }
            }
            End::Stop { message, .. } => {
                let _ = writeln!(out, "  rift_trap({});", c_escape(message));
            }
        }
    }
    out.push_str("}\n\n");
    Ok(())
}

/// Emits a boxed trampoline `static RiftVal <box_name>(RiftVal *caps, int64_t n_caps, RiftVal *args, int64_t n_args)`
/// that unboxes arguments & captures, calls `<target_cname>(false, ...)`, drops borrowed arguments
/// (since `CallValue` transfers ownership of args to the callee), and boxes the return value.
fn emit_boxed_trampoline(out: &mut String, box_name: &str, target_cname: &str, f: &Func) {
    let _ = writeln!(
        out,
        "static RiftVal {box_name}(RiftVal *caps, int64_t n_caps, RiftVal *args, int64_t n_args) {{"
    );
    let _ = writeln!(out, "  (void)caps; (void)n_caps; (void)args; (void)n_args;");
    let mut call_args = Vec::with_capacity(f.params.len() + 1);
    call_args.push("false".to_string());
    let mut drop_after = Vec::new();
    for (i, &p) in f.params.iter().enumerate() {
        let pk = f.kind(p);
        let borrowed = f.borrows.has(i);
        let _ = writeln!(
            out,
            "  RiftVal _raw_{i} = ({i} < n_args) ? args[{i}] : caps[{i} - n_args];"
        );
        if pk == Kind::Value {
            if borrowed {
                // `args[i]` was taken by `CallValue`; target borrows it so drop after call.
                // `caps[...]` stays owned by the closure until `rift_call_value` drops `fv`.
                drop_after.push(i);
                call_args.push(format!("_raw_{i}"));
            } else {
                // Target takes ownership: `args[i]` is already owned; a capture needs a dup.
                let _ = writeln!(
                    out,
                    "  RiftVal _own_{i} = ({i} < n_args) ? _raw_{i} : rift_dup(_raw_{i});"
                );
                call_args.push(format!("_own_{i}"));
            }
        } else {
            call_args.push(unbox_expr(pk, &format!("_raw_{i}")));
        }
    }
    let ret_ty = c_type_of_kind(f.ret);
    let _ = writeln!(
        out,
        "  {ret_ty} _ret = {target_cname}({});",
        call_args.join(", ")
    );
    for i in drop_after {
        let _ = writeln!(out, "  if ({i} < n_args) rift_drop(args[{i}]);");
    }
    let _ = writeln!(out, "  return {};", box_expr_raw(f.ret, "_ret"));
    out.push_str("}\n\n");
}

/// Emits a self-contained C99 source file for `entry` and its reachable call graph.
pub fn emit_c(ws: &Workspace, entry: SymbolId) -> Result<EmitResult, String> {
    // The shared specializer follows ordinary calls when it prunes its output.
    // Keep each spawn target as a root, including targets of nested spawns.
    let mut roots = BTreeSet::from([entry]);
    let mut seen = BTreeSet::new();
    let mut pending = vec![entry];
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let f = ws
            .typed(id)
            .map_err(|why| format!("missing typed function {id}: {why:?}"))?;
        pending.extend(f.callees.iter().map(|c| c.symbol));
        for body in std::iter::once(f).chain(&f.lambdas) {
            for inst in body.blocks.iter().flat_map(|block| &block.insts) {
                if let Op::Spawn { func, .. } = inst.op {
                    roots.insert(func);
                }
            }
        }
    }
    let specialized = tir::specialize::specialize(ws, &roots.into_iter().collect::<Vec<_>>())
        .map_err(|e| format!("{e} (cannot compile with `--aot-c`; use default `rift build`)"))?;
    let funcs: BTreeMap<SymbolId, &Func> =
        specialized.funcs.iter().map(|(&id, f)| (id, f)).collect();
    let mut extern_c_syms: BTreeSet<SymbolId> = BTreeSet::new();
    let mut libs: BTreeSet<String> = BTreeSet::new();

    for f in funcs.values() {
        for e in &f.externs {
            if let Some(Iface::Function(sig)) = &ws.ifaces[e.symbol as usize]
                && let Some(ext) = &sig.extern_c
            {
                extern_c_syms.insert(e.symbol);
                if !ext.lib.is_empty() && &*ext.lib != "libc" && &*ext.lib != "libm" {
                    libs.insert(ext.lib.to_string());
                }
            }
        }
    }

    let mut func_refs: BTreeSet<SymbolId> = BTreeSet::new();
    for f in funcs.values() {
        collect_func_refs(f, &mut func_refs);
        for lam in &f.lambdas {
            if !lam.blocks.is_empty() {
                collect_func_refs(lam, &mut func_refs);
            }
        }
    }

    let mut out = String::with_capacity(32768);
    let calls = |names: &[&str]| {
        (funcs
            .values()
            .flat_map(|f| std::iter::once(*f).chain(&f.lambdas)))
        .flat_map(|body| &body.externs)
        .filter_map(|callee| ws.headers[callee.symbol as usize].as_ref())
        .any(|h| names.contains(&h.name.as_ref()))
    };
    let can_cancel = calls(&["cancel"]);
    let needs_threads = can_cancel
        || funcs.values().any(|f| {
            std::iter::once(*f).chain(&f.lambdas).any(|body| {
                body.blocks
                    .iter()
                    .flat_map(|b| &b.insts)
                    .any(|i| match &i.op {
                        Op::Spawn { .. }
                        | Op::Wait { .. }
                        | Op::MakeChannel { .. }
                        | Op::Channel { .. }
                        | Op::Receive { .. }
                        | Op::Select { .. } => true,
                        Op::CallExtern { func, .. } => {
                            ws.headers[*func as usize].as_ref().is_some_and(|h| {
                                &*h.name == "receive_within" || crate::net::is_net(&h.name)
                            })
                        }
                        _ => false,
                    })
            })
        });
    if !needs_threads {
        out.push_str("#define RIFT_SINGLE_THREADED 1\n");
    }
    out.push_str(RUNTIME_HEADER);
    out.push_str(BLOCK_RUNTIME);
    out.push_str(DECIMAL_RUNTIME);
    out.push_str(CORE_RUNTIME);
    if calls(&["text_upper", "text_lower"]) {
        case::write_tables(&mut out);
        out.push_str(case::RUNTIME);
    }
    if needs_threads {
        let _ = writeln!(out, "#define RIFT_CAN_CANCEL {}", u8::from(can_cancel));
        if !extern_c_syms.is_empty() {
            out.push_str("#define RIFT_CALLS_C\n");
        }
        out.push_str(APPLE_TLS_RUNTIME);
        out.push_str(CLOCK_RUNTIME);
        out.push_str(POLLER_RUNTIME);
        out.push_str(TASK_RUNTIME);
        out.push_str(NET_RUNTIME);
    }
    out.push_str(STDIN_RUNTIME);
    out.push('\n');

    let mut emitted_c_decls: BTreeSet<SymbolId> = BTreeSet::new();
    for &id in &extern_c_syms {
        let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
            continue;
        };
        let Some(ext) = &sig.extern_c else {
            continue;
        };
        if !emitted_c_decls.insert(id) {
            continue;
        }
        let ret = c_ret_type(&sig.ret)
            .ok_or_else(|| format!("unsupported `extern \"C\"` return type on `{}`", ext.symbol))?;
        let mut plist = Vec::new();
        for (_, ty) in &sig.params {
            let ct = c_param_type(ty).ok_or_else(|| {
                format!(
                    "unsupported `extern \"C\"` parameter type on `{}`",
                    ext.symbol
                )
            })?;
            plist.push(c_param_decl(ct));
        }
        let params_str = if plist.is_empty() {
            "void".to_string()
        } else {
            plist.join(", ")
        };
        let alias = format!("rift_c_{id}");
        let sym = &ext.symbol;
        let _ = writeln!(out, "#ifdef __APPLE__");
        let _ = writeln!(
            out,
            "extern {} {alias}({params_str}) __asm__(\"_{sym}\");",
            c_ret_decl(ret)
        );
        let _ = writeln!(out, "#else");
        let _ = writeln!(
            out,
            "extern {} {alias}({params_str}) __asm__(\"{sym}\");",
            c_ret_decl(ret)
        );
        let _ = writeln!(out, "#endif");
    }
    if !emitted_c_decls.is_empty() {
        out.push('\n');
    }

    // Forward declarations for all functions, lambdas, and boxed trampolines.
    let calls = if can_cancel {
        opt::Calls::default()
    } else {
        opt::Calls::of(ws, &funcs)
    };
    let structs: BTreeSet<usize> = calls.shapes.values().map(opt::Shape::values).collect();
    for n in structs {
        let _ = writeln!(
            out,
            "typedef struct {{ int64_t tag; RiftVal values[{n}]; }} RiftParts{n};"
        );
    }
    for (&id, f) in &funcs {
        emit_func_sig(&mut out, &fn_cname(id), f);
        if let Some(shape) = calls.shapes.get(&id) {
            let _ = write!(
                out,
                "static {} {}(bool",
                shape.c_type(),
                opt::parts_name(&fn_cname(id))
            );
            for &v in &f.params {
                let _ = write!(out, ", {}", c_type_of_kind(f.kind(v)));
            }
            out.push_str(");\n");
        }
        if opt::builder(f) {
            let _ = write!(
                out,
                "static RiftVal {}_in(RiftRegion **, bool",
                fn_cname(id)
            );
            for &v in &f.params {
                let _ = write!(out, ", {}", c_type_of_kind(f.kind(v)));
            }
            out.push_str(");\n");
        }
        for (li, lam) in f.lambdas.iter().enumerate() {
            if lam.blocks.is_empty() {
                continue;
            }
            emit_func_sig(&mut out, &lam_cname(id, li as u32), lam);
            let _ = writeln!(
                out,
                "static RiftVal {}(RiftVal *caps, int64_t n_caps, RiftVal *args, int64_t n_args);",
                box_lam_cname(id, li as u32)
            );
        }
    }
    for &id in &func_refs {
        if !funcs.contains_key(&id) {
            return Err(format!(
                "`--aot-c` does not yet support function reference to extern `{}`; use default `rift build`",
                ws.qualified_name(id)
            ));
        }
        let _ = writeln!(
            out,
            "static RiftVal {}(RiftVal *caps, int64_t n_caps, RiftVal *args, int64_t n_args);",
            box_fn_cname(id)
        );
        let _ = writeln!(
            out,
            "static RiftFunc {} = {{ -1, {}, 0 }};",
            funcref_gname(id),
            box_fn_cname(id)
        );
    }
    out.push('\n');

    // Emit each private tree layout once, before its first caller.
    let mut trees = BTreeSet::new();
    let mut fixed_rows = false;
    let last = tir::ending::last_functions(ws, &funcs, entry);
    let mut emit = |out: &mut String, id, name: &str, f: &Func| -> Result<(), String> {
        let sums = if can_cancel || ws.audits_proofs() {
            None
        } else {
            tir::sums::defer(f)
        };
        let mut f = sums.as_ref().unwrap_or(f);
        let audit = ws.audits_proofs();
        // A function value has no type of its own to return in parts.
        let returns = calls.shapes.get(&id).filter(|_| name == fn_cname(id));
        let new_plan = |f: &Func| opt::Plan::new(f, id, &funcs, &calls, returns, audit);
        let mut plan = (!can_cancel).then(|| new_plan(f));
        // A plan with rows or trees of its own has no records to change in place.
        let (moves, inline, cases, elements);
        if plan.as_ref().is_none_or(opt::Plan::keeps_records) {
            moves = tir::moves::lower(f, audit);
            let moved = moves.as_ref().unwrap_or(f);
            // A small function stands in place of its call only where that takes a case or
            // a record away. The C compiler puts the others in place itself.
            inline = tir::inline::lower(moved, |id| funcs.get(&id).copied(), audit)
                .map(|body| tir::moves::lower(&body, audit).unwrap_or(body));
            cases = tir::cases::lower(inline.as_ref().unwrap_or(moved), audit);
            let split = cases.as_ref().unwrap_or(moved);
            elements = tir::elements::lower(split, audit);
            if let Some(changed) = elements.as_ref().or(cases.as_ref()).or(moves.as_ref()) {
                f = changed;
                plan = plan.map(|_| new_plan(f));
            }
        }
        // Last, because the plans above find sums by the remainder in the loop.
        let late = if can_cancel || audit {
            None
        } else {
            let reduced = |v| plan.as_ref().is_some_and(|p| p.has_code(v));
            tir::late::lower_except(f, reduced)
        };
        if let Some((changed, origin)) = &late {
            f = changed;
            plan = plan.map(|before| {
                let mut plan = new_plan(f);
                plan.keep_reserved(&before, origin);
                plan
            });
        }
        if let Some(plan) = &mut plan
            && last.contains(&id)
            && name == fn_cname(id)
        {
            plan.end_of_program(ws, f);
        }
        if let Some(plan) = &plan {
            fixed_rows |= plan.fixed_rows;
            for &tree in &plan.trees {
                if trees.insert(tree) {
                    let body = funcs[&tree.func];
                    emit_func_def(
                        out,
                        ws,
                        tree.func,
                        &tree.name(),
                        body,
                        &funcs,
                        Some(&tree.plan(body)),
                    )?;
                }
            }
        }
        emit_func_def(out, ws, id, name, f, &funcs, plan.as_ref())
    };
    for (&id, f) in &funcs {
        emit(&mut out, id, &fn_cname(id), f)?;
        for (li, lam) in f.lambdas.iter().enumerate() {
            if lam.blocks.is_empty() {
                continue;
            }
            let lname = lam_cname(id, li as u32);
            emit(&mut out, id, &lname, lam)?;
            emit_boxed_trampoline(&mut out, &box_lam_cname(id, li as u32), &lname, lam);
        }
    }
    for &id in &func_refs {
        emit_boxed_trampoline(&mut out, &box_fn_cname(id), &fn_cname(id), funcs[&id]);
    }

    let entry_fn = &funcs[&entry];
    if !entry_fn.params.is_empty() {
        return Err("entry function for `--aot-c` must take no parameters".into());
    }
    let entry_returns_result = matches!(
        &ws.ifaces[entry as usize],
        Some(Iface::Function(sig)) if matches!(sig.ret, Ty::Result(_, _))
    );
    // The entry as a function of a RiftVal, and the exit status for its result. The
    // runtime of tasks calls both.
    let entry_fn = fn_cname(entry);
    if entry_returns_result {
        let _ = writeln!(
            out,
            "static RiftVal rift_entry(void) {{ return {entry_fn}(false); }}"
        );
    } else {
        let _ = writeln!(
            out,
            "static RiftVal rift_entry(void) {{ (void){entry_fn}(false); return rift_val_unit(); }}"
        );
    }
    out.push_str(MAIN_RUNTIME);
    let run = if needs_threads {
        "rift_run_program();"
    } else {
        "return rift_exit_code(rift_entry());"
    };
    let _ = writeln!(out, "  {run}\n}}");

    Ok(EmitResult {
        c_source: out,
        libs: libs.into_iter().collect(),
        fixed_rows,
    })
}

/// An operation of a map on one key.
struct MapOp {
    dst: Val,
    /// The C function that runs it.
    name: &'static str,
    map: Val,
    key: Val,
    /// The value to store, or to give for a key that is not in the map.
    value: Option<Val>,
}

impl MapOp {
    fn of(inst: &tir::Inst) -> Option<Self> {
        use vm::Builtin as B;
        let (name, map, key, value) = match &inst.op {
            &Op::MapTakeAt { map, key, default } => ("rift_map_take_at", map, key, Some(default)),
            &Op::MapPutAt { map, key, value } => ("rift_map_set", map, key, Some(value)),
            Op::CallExtern {
                builtin: Some(builtin),
                args,
                ..
            } => {
                let name = match builtin {
                    B::MapHas => "rift_map_has",
                    B::MapGet => "rift_map_get",
                    B::MapGetOr => "rift_map_get_or",
                    B::MapSet => "rift_map_set",
                    B::MapRemove => "rift_map_remove",
                    _ => return None,
                };
                (name, args[0], args[1], args.get(2).copied())
            }
            _ => return None,
        };
        Some(Self {
            dst: inst.dst?,
            name,
            map,
            key,
            value,
        })
    }

    /// The statement that runs the operation, where `hash` is the hash of the key.
    fn code(&self, f: &Func, hash: &str) -> String {
        let boxed = |v: Val| box_expr(f.kind(v), v);
        let Self { dst, name, map, .. } = self;
        // A take leaves `Unit` in the map, which it copies first when it is shared.
        let slot = if *name == "rift_map_take_at" { "&" } else { "" };
        let mut call = format!("{name}({slot}{map}, {}, {hash}", boxed(self.key));
        if let Some(v) = self.value {
            let _ = write!(call, ", {}", boxed(v));
        }
        call.push(')');
        // `map_has` gives a C `bool`.
        if *name != "rift_map_has" {
            call = unbox_expr(f.kind(*dst), &call);
        }
        format!("{dst} = {call};")
    }

    /// Whether the operation gives a map with other entries.
    fn changes_entries(&self) -> bool {
        matches!(self.name, "rift_map_set" | "rift_map_remove")
    }

    /// The statement that runs the operation on the entry `at`, an expression that is -1
    /// when the key is not in the map. Only an operation that changes entries reads `hash`.
    fn code_at(&self, f: &Func, hash: &str, at: &str) -> String {
        let boxed = |v: Val| box_expr(f.kind(v), v);
        let Self { dst, map, .. } = self;
        let value = self.value.map(boxed).unwrap_or_default();
        let call = match self.name {
            // `map_has` gives a C `bool`.
            "rift_map_has" => return format!("{dst} = {at} >= 0;"),
            "rift_map_get" => format!("rift_map_found({map}, {at})"),
            "rift_map_get_or" => format!("rift_map_lookup({map}, {at}, {value})"),
            "rift_map_take_at" => format!("rift_map_take_found(&{map}, {at}, {value})"),
            "rift_map_remove" => format!("rift_map_remove_at({map}, {hash}, {at})"),
            "rift_map_set" => {
                let key = boxed(self.key);
                format!("rift_map_replace({map}, {key}, {hash}, {value}, {at})")
            }
            name => unreachable!("`{name}` is no operation on a key"),
        };
        format!("{dst} = {};", unbox_expr(f.kind(*dst), &call))
    }
}

fn emit_inst(
    out: &mut String,
    ws: &Workspace,
    owner: SymbolId,
    f: &Func,
    inst: &tir::Inst,
    funcs: &BTreeMap<SymbolId, &Func>,
    pooled: bool,
) -> Result<(), String> {
    let dst = inst.dst;
    if let Some(op) = MapOp::of(inst) {
        let hash = format!("rift_hash_val({})", box_expr(f.kind(op.key), op.key));
        let _ = writeln!(out, "  {}", op.code(f, &hash));
        return Ok(());
    }
    match &inst.op {
        Op::MapTakeAt { .. } | Op::MapPutAt { .. } => unreachable!("`MapOp` writes them"),
        Op::ElementUpdate {
            list,
            index,
            values,
            positions,
        } => {
            let _ = writeln!(
                out,
                "  {{ RiftRecord *_r = rift_list_own_record(&{}, {});",
                vname(*list),
                vname(*index)
            );
            for (&val, &pos) in values.iter().zip(positions) {
                let _ = writeln!(
                    out,
                    "    _r->fields[{pos}] = {};",
                    box_expr(f.kind(val), val)
                );
            }
            let _ = writeln!(out, "    {} = {}; }}", vname(dst.unwrap()), vname(*list));
        }
        Op::DivideBy { .. } => unreachable!("only machine code divides by an inverse"),
        Op::EntryAt { .. } | Op::EntryNumber { .. } | Op::EntrySet { .. } => {
            unreachable!("only machine code reads and writes an entry")
        }
        Op::Step | Op::Enter(_) | Op::Leave(_) | Op::ErrMade { .. } | Op::ErrPassed { .. } => {}
        Op::Const(c) => {
            let d = vname(dst.expect("const has dst"));
            match *c {
                Const::Int(n) => {
                    let k = f.kind(dst.unwrap());
                    match k {
                        Kind::Int(IntKind::I64) => {
                            if n == i64::MIN {
                                let _ = writeln!(out, "  {d} = INT64_MIN;");
                            } else {
                                let _ = writeln!(out, "  {d} = {n}LL;");
                            }
                        }
                        Kind::Int(IntKind::I32) => {
                            let _ = writeln!(out, "  {d} = (int32_t)({n}LL);");
                        }
                        Kind::Int(IntKind::U8) => {
                            let _ = writeln!(out, "  {d} = (uint8_t)({}ULL);", n as u8);
                        }
                        Kind::Int(IntKind::U32) => {
                            let _ = writeln!(out, "  {d} = (uint32_t)({}ULL);", n as u32);
                        }
                        Kind::Int(IntKind::U64) => {
                            let _ = writeln!(out, "  {d} = (uint64_t)({}ULL);", n as u64);
                        }
                        _ => {
                            let _ = writeln!(out, "  {d} = {n}LL;");
                        }
                    }
                }
                Const::F64(x) => {
                    if x.is_nan() {
                        let _ = writeln!(out, "  {d} = NAN;");
                    } else if x.is_infinite() {
                        let sign = if x.is_sign_negative() { "-" } else { "" };
                        let _ = writeln!(out, "  {d} = {sign}INFINITY;");
                    } else {
                        let _ = writeln!(out, "  {d} = {x:?};");
                    }
                }
                Const::Bool(b) => {
                    let _ = writeln!(out, "  {d} = {};", if b { "true" } else { "false" });
                }
                Const::Unit => {
                    let _ = writeln!(out, "  {d} = 0;");
                }
            }
        }
        Op::ConstValue(idx) => {
            let d = vname(dst.expect("const_value has dst"));
            match &f.values[*idx as usize] {
                Value::Text(t) => {
                    let text = t.as_str();
                    let lit = c_escape(text);
                    let len = text.len();
                    // The length of a literal has 31 bits.
                    if len < 1 << 31 {
                        let ascii = text.is_ascii();
                        let _ =
                            writeln!(out, "  {d} = rift_val_text_const({lit}, {len}, {ascii});");
                    } else {
                        let _ = writeln!(out, "  {d} = rift_text_new({lit}, {len});");
                    }
                }
                Value::Bytes(b) => {
                    let slice = b.as_slice();
                    if slice.is_empty() {
                        let _ = writeln!(out, "  {d} = rift_bytes_from_slice(NULL, 0);");
                    } else {
                        let bytes_lit: Vec<String> =
                            slice.iter().map(|x| format!("{x}U")).collect();
                        let _ = writeln!(
                            out,
                            "  {{ static const uint8_t _b[] = {{ {} }}; {d} = rift_bytes_from_slice(_b, {}); }}",
                            bytes_lit.join(", "),
                            slice.len()
                        );
                    }
                }
                Value::Unit => {
                    let _ = writeln!(out, "  {d} = rift_val_unit();");
                }
                Value::Int(n) => {
                    if *n == i64::MIN {
                        let _ = writeln!(out, "  {d} = rift_val_int(INT64_MIN);");
                    } else {
                        let _ = writeln!(out, "  {d} = rift_val_int({n}LL);");
                    }
                }
                Value::Bool(b) => {
                    let _ = writeln!(
                        out,
                        "  {d} = rift_val_bool({});",
                        if *b { "true" } else { "false" }
                    );
                }
                Value::F64(x) => {
                    let _ = writeln!(out, "  {d} = rift_val_f64({x:?});");
                }
                other => {
                    return Err(format!(
                        "`--aot-c` does not yet support constant value `{other:?}` in `{}`; use default `rift build`",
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
            emit_int_arith(out, dst.unwrap(), *kind, *op, *a, *b, *proved);
        }
        Op::IntBit {
            kind,
            op,
            a,
            b,
            proved,
        } => {
            let d = vname(dst.unwrap());
            let va = vname(*a);
            let vb = vname(*b);
            let cty = c_type_of_kind(Kind::Int(*kind));
            let bits = match kind {
                IntKind::U8 => 8,
                IntKind::I32 | IntKind::U32 => 32,
                IntKind::I64 | IntKind::U64 => 64,
            };
            match op {
                BitOp::And => {
                    let _ = writeln!(out, "  {d} = ({cty})({va} & {vb});");
                }
                BitOp::Or => {
                    let _ = writeln!(out, "  {d} = ({cty})({va} | {vb});");
                }
                BitOp::Xor => {
                    let _ = writeln!(out, "  {d} = ({cty})({va} ^ {vb});");
                }
                BitOp::Shl => {
                    if !*proved {
                        let _ = writeln!(
                            out,
                            "  if ({vb} < 0 || {vb} >= {bits}) rift_trap(\"shift count out of range\");"
                        );
                    }
                    let _ = writeln!(out, "  {d} = ({cty})((uint64_t){va} << {vb});");
                }
                BitOp::Shr => {
                    if !*proved {
                        let _ = writeln!(
                            out,
                            "  if ({vb} < 0 || {vb} >= {bits}) rift_trap(\"shift count out of range\");"
                        );
                    }
                    let _ = writeln!(out, "  {d} = ({cty})({va} >> {vb});");
                }
            }
        }
        Op::IntNot { kind, a } => {
            let d = vname(dst.unwrap());
            let cty = c_type_of_kind(Kind::Int(*kind));
            let _ = writeln!(out, "  {d} = ({cty})(~{});", vname(*a));
        }
        Op::IntNeg { kind, a, proved } => {
            let d = vname(dst.unwrap());
            let va = vname(*a);
            let cty = c_type_of_kind(Kind::Int(*kind));
            if !*proved {
                let min_expr = match kind {
                    IntKind::I64 => "INT64_MIN",
                    IntKind::I32 => "INT32_MIN",
                    _ => "0",
                };
                let _ = writeln!(
                    out,
                    "  if ({va} == {min_expr}) rift_trap(\"integer overflow\");"
                );
            }
            let _ = writeln!(out, "  {d} = ({cty})(-{va});");
        }
        Op::F64Arith { op, a, b } => {
            let d = vname(dst.unwrap());
            let va = vname(*a);
            let vb = vname(*b);
            match op {
                Arith::Add => {
                    let _ = writeln!(out, "  {d} = {va} + {vb};");
                }
                Arith::Sub => {
                    let _ = writeln!(out, "  {d} = {va} - {vb};");
                }
                Arith::Mul => {
                    let _ = writeln!(out, "  {d} = {va} * {vb};");
                }
                Arith::Div => {
                    let _ = writeln!(out, "  {d} = {va} / {vb};");
                }
                Arith::Rem => {
                    let _ = writeln!(out, "  {d} = fmod({va}, {vb});");
                }
            }
        }
        Op::F64Neg { a } => {
            let _ = writeln!(out, "  {} = -{};", vname(dst.unwrap()), vname(*a));
        }
        Op::Compare { rel, a, b, .. } => {
            let _ = writeln!(
                out,
                "  {} = ({} {} {});",
                vname(dst.unwrap()),
                vname(*a),
                rel_op(*rel),
                vname(*b)
            );
        }
        Op::Not { a } => {
            let _ = writeln!(out, "  {} = !{};", vname(dst.unwrap()), vname(*a));
        }
        Op::Box { a } => {
            let _ = writeln!(
                out,
                "  {} = {};",
                vname(dst.unwrap()),
                box_expr(f.kind(*a), *a)
            );
        }
        Op::Unbox { a, kind } => {
            let _ = writeln!(
                out,
                "  {} = {};",
                vname(dst.unwrap()),
                unbox_expr(*kind, &vname(*a))
            );
        }
        Op::Call {
            func, args, proved, ..
        } => {
            let mut call_args = Vec::with_capacity(args.len() + 1);
            call_args.push(if *proved {
                "true".into()
            } else {
                "false".into()
            });
            for &a in args {
                call_args.push(vname(a));
            }
            let expr = if pooled && *func == owner {
                format!("{}_in(_pool, {})", fn_cname(*func), call_args.join(", "))
            } else {
                format!("{}({})", fn_cname(*func), call_args.join(", "))
            };
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = {expr};", vname(d));
            } else {
                let _ = writeln!(out, "  (void){expr};");
            }
        }
        Op::Spawn { func, args, .. } => {
            require_posix()?;
            let boxed = args
                .iter()
                .map(|&a| box_expr(f.kind(a), a))
                .collect::<Vec<_>>();
            let array = if boxed.is_empty() {
                "NULL".into()
            } else {
                format!("(RiftVal[]){{ {} }}", boxed.join(", "))
            };
            let _ = writeln!(
                out,
                "  {} = rift_spawn({}, {array}, {}, rift_current());",
                vname(dst.unwrap()),
                box_fn_cname(*func),
                args.len()
            );
        }
        Op::Wait { task } => {
            require_posix()?;
            let d = dst.unwrap();
            let _ = writeln!(
                out,
                "  {{ RiftVal _result = rift_wait({}); {} = {}; }}",
                vname(*task),
                vname(d),
                unbox_expr(f.kind(d), "_result")
            );
        }
        Op::MakeChannel { capacity } => {
            require_posix()?;
            let _ = writeln!(
                out,
                "  {} = rift_channel({});",
                vname(dst.unwrap()),
                vname(*capacity)
            );
        }
        Op::Channel { op, chan, value } => {
            use crate::compile::ChannelOp;
            let c = vname(*chan);
            let expr = match op {
                ChannelOp::Close => format!("rift_channel_close({c})"),
                ChannelOp::Send => format!("rift_send({c}, {})", vname(value.unwrap())),
                ChannelOp::Receive => format!("rift_recv({c}, NULL)"),
                ChannelOp::Make => unreachable!(),
            };
            require_posix()?;
            let _ = writeln!(out, "  {} = {expr};", vname(dst.unwrap()));
        }
        Op::Receive { chan } => {
            require_posix()?;
            let _ = writeln!(
                out,
                "  {} = rift_recv({}, &_received);",
                vname(dst.unwrap()),
                vname(*chan)
            );
        }
        Op::Received => {
            let _ = writeln!(out, "  {} = _received;", vname(dst.unwrap()));
        }
        Op::Selected => {
            let _ = writeln!(out, "  {} = _selected;", vname(dst.unwrap()));
        }
        Op::Select { arms, last, .. } => {
            require_posix()?;
            let timeout = match last {
                tir::SelectLast::None => "-1".into(),
                tir::SelectLast::Otherwise => "0".into(),
                tir::SelectLast::After(v) => format!("({0} < 0 ? 0 : {0})", vname(*v)),
            };
            let mut select = "rift_select";
            let _ = writeln!(out, "  {{ RiftArm arms[{}];", arms.len().max(1));
            for (i, arm) in arms.iter().enumerate() {
                let (op, target, value) = match arm {
                    tir::SelectArm::Receive { chan } => ("RIFT_RECV", chan, None),
                    tir::SelectArm::Send { chan, value } => ("RIFT_SEND", chan, Some(*value)),
                    tir::SelectArm::Wait { task } => ("RIFT_WAIT", task, None),
                    tir::SelectArm::NetAccept { sock } => {
                        ("RIFT_READY, .io = RIFT_ACCEPT", sock, None)
                    }
                    tir::SelectArm::NetRead { sock, max } => {
                        ("RIFT_READY, .io = RIFT_READ", sock, Some(*max))
                    }
                    tir::SelectArm::UdpRecv { sock, max } => {
                        ("RIFT_READY, .io = RIFT_DATAGRAM", sock, Some(*max))
                    }
                };
                if op.starts_with("RIFT_READY") {
                    select = "rift_select_sockets";
                }
                let _ = writeln!(
                    out,
                    "    arms[{i}] = (RiftArm){{ .op = {op}, .target = {}, .value = {} }};",
                    vname(*target),
                    value.map(vname).unwrap_or_else(|| "rift_val_unit()".into())
                );
            }
            let _ = writeln!(
                out,
                "    {} = {select}(arms, {}, {timeout}, &_selected); }}",
                vname(dst.unwrap()),
                arms.len()
            );
        }
        Op::CallLambda { index, args, .. } => {
            let mut call_args = Vec::with_capacity(args.len() + 1);
            call_args.push("false".into());
            for &a in args {
                call_args.push(vname(a));
            }
            let expr = format!("{}({})", lam_cname(owner, *index), call_args.join(", "));
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = {expr};", vname(d));
            } else {
                let _ = writeln!(out, "  (void){expr};");
            }
        }
        Op::FuncRef(sym) => {
            if !funcs.contains_key(sym) {
                return Err(format!(
                    "`--aot-c` does not yet support function reference to extern `{}`; use default `rift build`",
                    ws.qualified_name(*sym)
                ));
            }
            let _ = writeln!(
                out,
                "  {} = rift_val_func(&{});",
                vname(dst.unwrap()),
                funcref_gname(*sym)
            );
        }
        Op::MakeClosure { index, captures } => {
            let d = vname(dst.unwrap());
            let n = captures.len();
            let bname = box_lam_cname(owner, *index);
            let _ = writeln!(
                out,
                "  {{ RiftFunc *_fn = (RiftFunc *)malloc(sizeof(RiftFunc) + {n} * sizeof(RiftVal)); if (!_fn) rift_trap(\"out of memory\"); _fn->rc = 1; _fn->call = {bname}; _fn->n_caps = {n};"
            );
            for (i, &c) in captures.iter().enumerate() {
                let _ = writeln!(out, "    _fn->caps[{i}] = {};", box_expr(f.kind(c), c));
            }
            let _ = writeln!(out, "    {d} = rift_val_func(_fn); }}");
        }
        Op::CallValue { f: fv, args, .. } => {
            let d = vname(dst.unwrap());
            if args.is_empty() {
                let _ = writeln!(out, "  {d} = rift_call_value({}, NULL, 0);", vname(*fv));
            } else {
                let boxed: Vec<String> = args.iter().map(|&a| box_expr(f.kind(a), a)).collect();
                let _ = writeln!(
                    out,
                    "  {{ RiftVal _cv_args[] = {{ {} }}; {d} = rift_call_value({}, _cv_args, {}); }}",
                    boxed.join(", "),
                    vname(*fv),
                    args.len()
                );
            }
        }
        Op::CallBuiltin { builtin, args } => {
            let d = vname(dst.unwrap());
            let a0 = vname(args[0]);
            match builtin {
                Builtin::F64Round => {
                    let _ = writeln!(out, "  {d} = round({a0});");
                }
                Builtin::F64Floor => {
                    let _ = writeln!(out, "  {d} = floor({a0});");
                }
                Builtin::F64Ceil => {
                    let _ = writeln!(out, "  {d} = ceil({a0});");
                }
                Builtin::F64Abs => {
                    let _ = writeln!(out, "  {d} = fabs({a0});");
                }
                Builtin::F64Sqrt => {
                    let _ = writeln!(out, "  {d} = sqrt({a0});");
                }
                Builtin::F64OfInt => {
                    let _ = writeln!(out, "  {d} = (double){a0};");
                }
                Builtin::IntOfF64 => {
                    let _ = writeln!(out, "  {d} = rift_int_of_f64({a0});");
                }
                Builtin::Convert { to, .. } => {
                    let cty = c_type_of_kind(Kind::Int(*to));
                    let _ = writeln!(out, "  {d} = ({cty}){a0};");
                }
                Builtin::Wrapping { kind, op } => {
                    let a1 = vname(args[1]);
                    let uty = match kind {
                        IntKind::I64 | IntKind::U64 => "uint64_t",
                        IntKind::I32 | IntKind::U32 => "uint32_t",
                        IntKind::U8 => "uint8_t",
                    };
                    let cty = c_type_of_kind(Kind::Int(*kind));
                    let sym = match op {
                        Arith::Add => "+",
                        Arith::Sub => "-",
                        Arith::Mul => "*",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(out, "  {d} = ({cty})(({uty}){a0} {sym} ({uty}){a1});");
                }
            }
        }
        Op::CallExtern {
            builtin: Some(vm::Builtin::ListPart),
            args,
            ..
        } => {
            let _ = writeln!(
                out,
                "  {} = rift_list_slice(rift_dup({}), {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        Op::CallExtern {
            func, args, types, ..
        } => {
            emit_extern(out, ws, f, *func, args, types, dst)?;
        }
        Op::Concat { a, b } => {
            let _ = writeln!(
                out,
                "  {} = rift_concat({}, {});",
                vname(dst.unwrap()),
                vname(*a),
                vname(*b)
            );
        }
        Op::CompareText {
            rel: rel @ (Rel::Eq | Rel::Ne),
            a,
            b,
        } => {
            let not = if *rel == Rel::Ne { "!" } else { "" };
            let _ = writeln!(
                out,
                "  {} = {not}rift_val_eq({}, {});",
                vname(dst.unwrap()),
                vname(*a),
                vname(*b)
            );
        }
        Op::CompareText { rel, a, b } => {
            let _ = writeln!(
                out,
                "  {} = (rift_cmp_text_or_bytes({}, {}) {} 0);",
                vname(dst.unwrap()),
                vname(*a),
                vname(*b),
                rel_op(*rel)
            );
        }
        Op::CompareValue { rel, a, b } => {
            let eq = format!("rift_val_eq({}, {})", vname(*a), vname(*b));
            let expr = if matches!(rel, Rel::Ne) {
                format!("!{eq}")
            } else {
                eq
            };
            let _ = writeln!(out, "  {} = {expr};", vname(dst.unwrap()));
        }
        Op::MakeList { items } => emit_list(out, f, dst.unwrap(), items),
        Op::BytesLen { bytes } => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_len({});",
                vname(dst.unwrap()),
                vname(*bytes)
            );
        }
        Op::ListLen { list } => {
            let _ = writeln!(
                out,
                "  {} = rift_list_len({});",
                vname(dst.unwrap()),
                vname(*list)
            );
        }
        Op::Index { list, index } => {
            let _ = writeln!(
                out,
                "  {} = rift_list_get_val({}, {});",
                vname(dst.unwrap()),
                vname(*list),
                vname(*index)
            );
        }
        Op::ListGet { list, index } => {
            let d = dst.unwrap();
            let dk = f.kind(d);
            if is_byte_kind(dk) {
                let raw = format!("rift_list_get_byte({}, {})", vname(*list), vname(*index));
                let expr = if dk == Kind::Bool {
                    format!("({raw} != 0)")
                } else {
                    raw
                };
                let _ = writeln!(out, "  {} = {expr};", vname(d));
            } else {
                let raw = format!("rift_list_get_word({}, {})", vname(*list), vname(*index));
                let _ = writeln!(out, "  {} = {};", vname(d), list_word_out(dk, &raw));
            }
        }
        Op::ListSet { list, index, value } => {
            let vk = f.kind(*value);
            if vk == Kind::Value {
                let _ = writeln!(
                    out,
                    "  {} = rift_list_set_val({}, {}, {});",
                    vname(dst.unwrap()),
                    vname(*list),
                    vname(*index),
                    vname(*value)
                );
            } else if is_byte_kind(vk) {
                let _ = writeln!(
                    out,
                    "  {} = rift_list_set_byte({}, {}, (uint8_t){}, {});",
                    vname(dst.unwrap()),
                    vname(*list),
                    vname(*index),
                    vname(*value),
                    list_kind_of(vk)
                );
            } else {
                let _ = writeln!(
                    out,
                    "  {} = rift_list_set_word({}, {}, {}, {});",
                    vname(dst.unwrap()),
                    vname(*list),
                    vname(*index),
                    list_word_in(vk, *value),
                    list_kind_of(vk)
                );
            }
        }
        Op::ListPush { list, value } => {
            let _ = writeln!(out, "  {}", push_call(f, dst.unwrap(), *list, *value));
        }
        Op::ListTakeAt { list, index } => {
            let _ = writeln!(
                out,
                "  {} = rift_list_take_at(&{}, {});",
                vname(dst.unwrap()),
                vname(*list),
                vname(*index)
            );
        }
        Op::ListPutAt { list, index, value } => {
            let _ = writeln!(
                out,
                "  {} = rift_list_put_at({}, {}, {});",
                vname(dst.unwrap()),
                vname(*list),
                vname(*index),
                box_expr(f.kind(*value), *value)
            );
        }
        Op::BytesGet { bytes, index } => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_get({}, {});",
                vname(dst.unwrap()),
                vname(*bytes),
                vname(*index)
            );
        }
        Op::BytesRead {
            bytes,
            at,
            width,
            big,
        } => {
            let d = dst.unwrap();
            let w: i64 = match width {
                vm::Width::U16 => 2,
                vm::Width::U32 => 4,
                vm::Width::U64 => 8,
            };
            let raw = format!(
                "rift_bytes_read({}, {}, {w}, {})",
                vname(*bytes),
                vname(*at),
                if *big { "true" } else { "false" }
            );
            let _ = writeln!(
                out,
                "  {} = ({})({raw});",
                vname(d),
                c_type_of_kind(f.kind(d))
            );
        }
        Op::BytesPush { bytes, byte } => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_push({}, {});",
                vname(dst.unwrap()),
                vname(*bytes),
                vname(*byte)
            );
        }
        Op::MakeRecord { fields } => {
            let d = vname(dst.unwrap());
            let n = fields.len();
            let _ = writeln!(
                out,
                "  {{ RiftRecord *_r = (RiftRecord *)malloc(sizeof(RiftRecord) + {n} * sizeof(RiftVal)); if (!_r) rift_trap(\"out of memory\"); _r->rc = 1; _r->len = {n};"
            );
            for (i, &fv) in fields.iter().enumerate() {
                let _ = writeln!(out, "    _r->fields[{i}] = {};", box_expr(f.kind(fv), fv));
            }
            let _ = writeln!(
                out,
                "    {d}.tag = RK_RECORD; {d}.vtag = 0; {d}.data.p = _r; }}"
            );
        }
        Op::Field { record, index } => {
            let _ = writeln!(
                out,
                "  {} = rift_dup(((RiftRecord *){}.data.p)->fields[{index}]);",
                vname(dst.unwrap()),
                vname(*record)
            );
        }
        Op::FieldNumber { record, index } => {
            let d = dst.unwrap();
            let field_expr = format!("((RiftRecord *){}.data.p)->fields[{index}]", vname(*record));
            let _ = writeln!(
                out,
                "  {} = {};",
                vname(d),
                unbox_expr(f.kind(d), &field_expr)
            );
        }
        Op::TakeField { record, index } => {
            let _ = writeln!(
                out,
                "  {} = rift_take_field(&{}, {index});",
                vname(dst.unwrap()),
                vname(*record)
            );
        }
        Op::UpdateRecord {
            base,
            values,
            positions,
        } => {
            let d = vname(dst.unwrap());
            let _ = writeln!(
                out,
                "  {{ RiftRecord *_r = rift_record_unique((RiftRecord *){}.data.p);",
                vname(*base)
            );
            for (&val, &pos) in values.iter().zip(positions.iter()) {
                let vk = f.kind(val);
                if vk == Kind::Value {
                    let _ = writeln!(out, "    rift_drop(_r->fields[{pos}]);");
                }
                let _ = writeln!(out, "    _r->fields[{pos}] = {};", box_expr(vk, val));
            }
            let _ = writeln!(
                out,
                "    {d}.tag = RK_RECORD; {d}.vtag = 0; {d}.data.p = _r; }}"
            );
        }
        Op::MakeVariant { tag, values } => {
            let d = vname(dst.unwrap());
            let n = values.len();
            if n == 0 {
                let _ = writeln!(out, "  {d} = rift_val_variant_unit({tag});");
            } else {
                let alloc = if pooled {
                    "rift_region_alloc(_pool, "
                } else {
                    "malloc("
                };
                let _ = writeln!(
                    out,
                    "  {{ RiftVariant *_vr = (RiftVariant *){alloc}sizeof(RiftVariant) + {n} * sizeof(RiftVal)); if (!_vr) rift_trap(\"out of memory\"); _vr->rc = 1; _vr->len = {n};"
                );
                for (i, &vv) in values.iter().enumerate() {
                    let _ = writeln!(out, "    _vr->fields[{i}] = {};", box_expr(f.kind(vv), vv));
                }
                let _ = writeln!(
                    out,
                    "    {d}.tag = RK_VARIANT; {d}.vtag = {tag}; {d}.data.p = _vr; }}"
                );
            }
        }
        Op::TagIs { a, tag } => {
            let _ = writeln!(
                out,
                "  {} = ({}.tag == RK_VARIANT && {}.vtag == {tag});",
                vname(dst.unwrap()),
                vname(*a),
                vname(*a)
            );
        }
        Op::Payload { a, index } => {
            let _ = writeln!(
                out,
                "  {} = rift_dup(((RiftVariant *){}.data.p)->fields[{index}]);",
                vname(dst.unwrap()),
                vname(*a)
            );
        }
        Op::PayloadNumber { a, index } => {
            let d = dst.unwrap();
            let field_expr = format!("((RiftVariant *){}.data.p)->fields[{index}]", vname(*a));
            let _ = writeln!(
                out,
                "  {} = {};",
                vname(d),
                unbox_expr(f.kind(d), &field_expr)
            );
        }
        Op::Borrow { holder, part } => {
            let d = vname(dst.unwrap());
            let h = vname(*holder);
            match part {
                Part::Entry(_) => unreachable!("only machine code reads an entry"),
                Part::Element(idx) => {
                    let _ = writeln!(out, "  {d} = rift_list_borrow_val({h}, {});", vname(*idx));
                }
                Part::Field(index) => {
                    let _ = writeln!(out, "  {d} = ((RiftRecord *){h}.data.p)->fields[{index}];");
                }
                Part::Payload(index) => {
                    let _ = writeln!(out, "  {d} = ((RiftVariant *){h}.data.p)->fields[{index}];");
                }
            }
        }
        Op::Dup { a } => {
            let _ = writeln!(out, "  {} = rift_dup({});", vname(dst.unwrap()), vname(*a));
        }
        Op::Drop { a } => {
            let _ = writeln!(out, "  rift_drop({});", vname(*a));
        }
        Op::Check {
            cond,
            message,
            proved,
        } => {
            if !*proved {
                let _ = writeln!(
                    out,
                    "  if (!{}) rift_trap({});",
                    vname(*cond),
                    c_escape(message)
                );
            }
        }
    }
    Ok(())
}

fn emit_extern(
    out: &mut String,
    ws: &Workspace,
    f: &Func,
    func: SymbolId,
    args: &[Val],
    types: &[Ty],
    dst: Option<Val>,
) -> Result<(), String> {
    let Some(Iface::Function(sig)) = &ws.ifaces[func as usize] else {
        return Err(format!("`{}` is not a function", ws.qualified_name(func)));
    };
    if let Some(ext) = &sig.extern_c {
        let ret = c_ret_type(&sig.ret)
            .ok_or_else(|| format!("unsupported `extern \"C\"` return type on `{}`", ext.symbol))?;
        let mut c_args = Vec::with_capacity(args.len());
        let mut owned_drop = Vec::new();
        for (&v, (_, ty)) in args.iter().zip(&sig.params) {
            let ct = c_param_type(ty).ok_or_else(|| {
                format!(
                    "unsupported `extern \"C\"` parameter type on `{}`",
                    ext.symbol
                )
            })?;
            match ct {
                CType::Text => {
                    c_args.push(format!("rift_text_str({})", vname(v)));
                    owned_drop.push(v);
                }
                CType::Bytes => {
                    c_args.push(format!("rift_bytes_ptr({})", vname(v)));
                    owned_drop.push(v);
                }
                _ => c_args.push(vname(v)),
            }
        }
        let call = format!("rift_c_{func}({})", c_args.join(", "));
        match ret {
            CRet::Unit => {
                let _ = writeln!(out, "  {call};");
                for v in owned_drop {
                    let _ = writeln!(out, "  rift_drop({});", vname(v));
                }
                if let Some(d) = dst {
                    let _ = writeln!(out, "  {} = 0;", vname(d));
                }
            }
            CRet::Text | CRet::OptionText => {
                let d = vname(dst.unwrap());
                let _ = writeln!(out, "  {{ const char *_s = {call};");
                let ty = if ret == CRet::Text {
                    "Text"
                } else {
                    "Option<Text>"
                };
                let symbol = &ext.symbol;
                let message = c_escape(&format!(
                    "C function `{symbol}` returned non-UTF-8 bytes for `{ty}`"
                ));
                if ret == CRet::Text {
                    out.push_str("    if (!_s) rift_trap(\"C function returned NULL\");\n");
                    let _ = writeln!(
                        out,
                        "    {d} = rift_text_outside(_s, strlen(_s), {message});"
                    );
                } else {
                    let _ = writeln!(out, "    {d} = rift_val_opt_text(_s, {message});");
                }
                // The result can point into an argument, so the arguments go after the copy.
                for v in owned_drop {
                    let _ = writeln!(out, "    rift_drop({});", vname(v));
                }
                out.push_str("  }\n");
            }
            _ => {
                let d = vname(dst.unwrap());
                let _ = writeln!(out, "  {d} = {call};");
                for v in owned_drop {
                    let _ = writeln!(out, "  rift_drop({});", vname(v));
                }
            }
        }
        return Ok(());
    }

    let name = ws.headers[func as usize].as_ref().map_or("?", |h| &*h.name);
    match name {
        "print" | "eprint" => {
            let a = vname(args[0]);
            let stream = if name == "print" { "stdout" } else { "stderr" };
            let _ = writeln!(out, "  rift_write_line({stream}, NULL, {a});");
            let _ = writeln!(out, "  rift_drop({a});");
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = 0;", vname(d));
            }
        }
        "print_raw" => {
            let a = vname(args[0]);
            let _ = writeln!(out, "  rift_print_raw({a});");
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = 0;", vname(d));
            }
        }
        "text_of_int" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_of_int({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_of_f64" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_of_f64({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_of_f64_fixed" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_of_f64_fixed({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_length" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_length({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_contains" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_contains({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_starts_with" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_starts_with({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_ends_with" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_ends_with({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_join" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_join({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_split" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_split({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "list_range" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_range({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "list_sort" => {
            let unsigned = types.first().is_some_and(|t| is_unsigned_sort_ty(ws, t));
            let _ = writeln!(
                out,
                "  {} = rift_list_sort({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                if unsigned { "true" } else { "false" }
            );
        }
        "list_slice" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_slice({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "list_concat" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_concat({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "list_reverse" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_reverse({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "list_contains" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_contains({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                box_expr(f.kind(args[1]), args[1])
            );
        }
        "map_empty" => {
            let _ = writeln!(out, "  {} = rift_map_empty();", vname(dst.unwrap()));
        }
        "map_size" => {
            let _ = writeln!(
                out,
                "  {} = rift_map_size({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "map_keys" => {
            let _ = writeln!(
                out,
                "  {} = rift_map_keys({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "map_values" => {
            let _ = writeln!(
                out,
                "  {} = rift_map_values({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "bytes_empty" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_from_slice(NULL, 0);",
                vname(dst.unwrap())
            );
        }
        "bytes_length" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_len({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "bytes_of_text" => {
            let a = vname(args[0]);
            let _ = writeln!(
                out,
                "  {} = rift_bytes_from_slice((const uint8_t *)rift_text_str({a}), (int64_t)rift_text_byte_len({a}));",
                vname(dst.unwrap())
            );
        }
        "bytes_slice" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_slice({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "bytes_push_u16_le" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_push_u16({}, {}, false);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_push_u16_be" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_push_u16({}, {}, true);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_push_u32_le" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_push_int({}, (uint64_t){}, 4, false);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_push_u32_be" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_push_int({}, (uint64_t){}, 4, true);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_push_u64_le" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_push_int({}, (uint64_t){}, 8, false);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_push_u64_be" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_push_int({}, (uint64_t){}, 8, true);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "hex_of_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_hex_of_bytes({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_slice" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_slice({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "text_upper" | "text_lower" | "text_upper_ascii" | "text_lower_ascii" => {
            let rules = if name.ends_with("_ascii") {
                "rift_text_case"
            } else {
                "rift_text_unicode_case"
            };
            let _ = writeln!(
                out,
                "  {} = {rules}({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                name.starts_with("text_upper")
            );
        }
        "text_trim" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_trim({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "program_args" => {
            let _ = writeln!(out, "  {} = rift_program_args();", vname(dst.unwrap()));
        }
        "file_write_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_file_write_bytes({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "c_alloc" => {
            let _ = writeln!(
                out,
                "  {} = rift_c_alloc({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "c_free" => {
            let _ = writeln!(out, "  rift_c_free({});", vname(args[0]));
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = 0;", vname(d));
            }
        }
        "c_read_u64" => {
            let _ = writeln!(
                out,
                "  {} = rift_c_read_u64({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "c_write_u64" => {
            let _ = writeln!(
                out,
                "  rift_c_write_u64({}, {}, {});",
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = 0;", vname(d));
            }
        }
        "c_read_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_c_read_bytes({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "c_write_bytes" => {
            let _ = writeln!(
                out,
                "  rift_c_write_bytes({}, {}, {});",
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = 0;", vname(d));
            }
        }
        "c_read_text" => {
            let _ = writeln!(
                out,
                "  {} = rift_c_read_text({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "json_text" => {
            let _ = writeln!(
                out,
                "  {} = rift_json_text({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "json_parse" => {
            let _ = writeln!(
                out,
                "  {} = rift_json_parse({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "f64_exp" => {
            let _ = writeln!(out, "  {} = exp({});", vname(dst.unwrap()), vname(args[0]));
        }
        "f64_log" => {
            let _ = writeln!(out, "  {} = log({});", vname(dst.unwrap()), vname(args[0]));
        }
        "f64_sin" => {
            let _ = writeln!(out, "  {} = sin({});", vname(dst.unwrap()), vname(args[0]));
        }
        "f64_cos" => {
            let _ = writeln!(out, "  {} = cos({});", vname(dst.unwrap()), vname(args[0]));
        }
        "f64_tanh" => {
            let _ = writeln!(out, "  {} = tanh({});", vname(dst.unwrap()), vname(args[0]));
        }
        "f64_pow" => {
            let _ = writeln!(
                out,
                "  {} = rift_pow({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "f64_is_nan" => {
            let _ = writeln!(
                out,
                "  {} = (isnan({}) != 0);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "f64_is_finite" => {
            let _ = writeln!(
                out,
                "  {} = (isfinite({}) != 0);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "f64_min" => {
            let _ = writeln!(
                out,
                "  {} = rift_arr_min_f64({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "f64_max" => {
            let _ = writeln!(
                out,
                "  {} = rift_arr_max_f64({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "f64_atan2" => {
            let _ = writeln!(
                out,
                "  {} = atan2({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "f64_of_text" => {
            let _ = writeln!(
                out,
                "  {} = rift_f64_of_text({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_zeros" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_zeros({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_full" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_full({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_of_list" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_of_list({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_of_rows" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_of_rows({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_range" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_range({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "array_linspace" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_linspace({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "array_identity" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_identity({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_reshape" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_reshape({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_transpose" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_transpose({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_rows" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_rows({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_at1" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_at1({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_at2" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_at2({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "array_get" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_get({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_put1" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_put1({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "array_put2" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_put2({}, {}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2]),
                vname(args[3])
            );
        }
        "array_put" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_put({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "array_row" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_row({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_column" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_column({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_slice" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_slice({}, {}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2]),
                vname(args[3])
            );
        }
        "array_add" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_binop({}, {}, RAB_ADD);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_sub" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_binop({}, {}, RAB_SUB);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_mul" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_binop({}, {}, RAB_MUL);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_div" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_binop({}, {}, RAB_DIV);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_min_of" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_binop({}, {}, RAB_MIN);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_max_of" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_binop({}, {}, RAB_MAX);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_add_number" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_scalar_op({}, {}, RAS_ADD);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_scale" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_scalar_op({}, {}, RAS_MUL);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_div_number" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_scalar_op({}, {}, RAS_DIV);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_power" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_scalar_op({}, {}, RAS_POW);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_neg" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_NEG);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_abs" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_ABS);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_sqrt" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_SQRT);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_exp" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_EXP);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_log" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_LOG);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_sin" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_SIN);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_cos" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_COS);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_tanh" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_TANH);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_floor" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_FLOOR);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_ceil" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_CEIL);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_round" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_unary_op({}, RAU_ROUND);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_sum" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_sum({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_product" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_product({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_min" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_min({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_max" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_max({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_argmin" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_argmin({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_argmax" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_argmax({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_dot" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_dot({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_norm" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_norm({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "array_sum_axis" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_sum_or_mean_axis({}, {}, false);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_mean_axis" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_sum_or_mean_axis({}, {}, true);",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_matmul" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_matmul({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_equal" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_equal({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "array_close" => {
            let _ = writeln!(
                out,
                "  {} = rift_array_close({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "text_of_array" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_of_array({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "int_add_checked" => {
            let _ = writeln!(
                out,
                "  {} = rift_int_add_checked({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "int_sub_checked" => {
            let _ = writeln!(
                out,
                "  {} = rift_int_sub_checked({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "int_mul_checked" => {
            let _ = writeln!(
                out,
                "  {} = rift_int_mul_checked({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "int_div_checked" => {
            let _ = writeln!(
                out,
                "  {} = rift_int_div_checked({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "int_rem_checked" => {
            let _ = writeln!(
                out,
                "  {} = rift_int_rem_checked({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "int_of_u64" => {
            let _ = writeln!(
                out,
                "  {} = rift_int_of_u64({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "u8_of_int" => {
            let _ = writeln!(
                out,
                "  {} = rift_u8_of_int({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "i32_of_int" => {
            let _ = writeln!(
                out,
                "  {} = rift_i32_of_int({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "u32_of_int" => {
            let _ = writeln!(
                out,
                "  {} = rift_u32_of_int({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "u64_of_int" => {
            let _ = writeln!(
                out,
                "  {} = rift_u64_of_int({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "int_of_text" => {
            let _ = writeln!(
                out,
                "  {} = rift_int_of_text({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "int_of_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_int_of_bytes({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_find" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_find({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_find_last" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_find_last({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_find_from" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_find_from({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "text_replace" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_replace({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "text_trim_set" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_trim_set({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_equal_ignore_ascii_case" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_eq_ignore_ascii({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "text_chars" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_chars({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_codes" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_codes({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_of_codes" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_of_codes({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_of_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_of_bytes({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "text_of_bytes_lossy" => {
            let _ = writeln!(
                out,
                "  {} = rift_text_of_bytes_lossy({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "percent_encode" => {
            let _ = writeln!(
                out,
                "  {} = rift_percent_encode({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "percent_decode" => {
            let _ = writeln!(
                out,
                "  {} = rift_percent_decode({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "bytes_concat" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_concat({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_set" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_set({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "bytes_find" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_find({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "bytes_find_byte" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_find_byte({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                vname(args[2])
            );
        }
        "bytes_starts_with" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_starts_with({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_ends_with" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_ends_with({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_split" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_split({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_trim" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_trim({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "bytes_trim_set" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_trim_set({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_lower_ascii" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_case_ascii({}, false);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "bytes_upper_ascii" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_case_ascii({}, true);",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "bytes_equal_ignore_ascii_case" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_eq_ignore_ascii({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_of_list" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_of_list({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "list_of_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_of_bytes({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "bytes_pack_f32_le" | "bytes_unpack_f32_le" => {
            let _ = writeln!(
                out,
                "  {} = rift_{name}({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "bytes_of_hex" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_of_hex({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "base64_encode" => {
            let _ = writeln!(
                out,
                "  {} = rift_base64_encode({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "base64_decode" => {
            let _ = writeln!(
                out,
                "  {} = rift_base64_decode({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "base64url_encode" => {
            let _ = writeln!(
                out,
                "  {} = rift_base64url_encode({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "base64url_decode" => {
            let _ = writeln!(
                out,
                "  {} = rift_base64url_decode({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "sha256" => {
            let _ = writeln!(
                out,
                "  {} = rift_sha256({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "hmac_sha256" => {
            let _ = writeln!(
                out,
                "  {} = rift_hmac_sha256({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "bytes_eq_const" => {
            let _ = writeln!(
                out,
                "  {} = rift_bytes_eq_const({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "list_index_of" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_index_of({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                box_expr(f.kind(args[1]), args[1])
            );
        }
        "list_insert" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_insert({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                box_expr(f.kind(args[2]), args[2])
            );
        }
        "list_remove" => {
            let _ = writeln!(
                out,
                "  {} = rift_list_remove({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "list_sort_by_keys" => {
            let unsigned = types.get(1).is_some_and(|t| is_unsigned_sort_ty(ws, t));
            let _ = writeln!(
                out,
                "  {} = rift_list_sort_by_keys({}, {}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1]),
                if unsigned { "true" } else { "false" }
            );
        }
        "set_exit_status" => {
            let _ = writeln!(out, "  rift_set_exit_status({});", vname(args[0]));
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = 0;", vname(d));
            }
        }
        "read_line" => {
            let _ = writeln!(out, "  {} = rift_read_line();", vname(dst.unwrap()));
        }
        "term_size" => {
            let _ = writeln!(out, "  {} = rift_term_size();", vname(dst.unwrap()));
        }
        "term_raw_enter" => {
            let _ = writeln!(out, "  {} = rift_term_raw_enter();", vname(dst.unwrap()));
        }
        "term_raw_exit" => {
            let _ = writeln!(out, "  {} = rift_term_raw_exit();", vname(dst.unwrap()));
        }
        "read_stdin_within" => {
            let _ = writeln!(
                out,
                "  {} = rift_read_stdin_within({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "env_get" => {
            let _ = writeln!(
                out,
                "  {} = rift_env_get({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "now_ms" => {
            let _ = writeln!(out, "  {} = rift_now_ms();", vname(dst.unwrap()));
        }
        "cancel" => {
            require_posix()?;
            let task = vname(args[0]);
            let _ = writeln!(out, "  {} = rift_cancel({task});", vname(dst.unwrap()));
            let _ = writeln!(out, "  rift_drop({task});");
        }
        "receive_within" => {
            require_posix()?;
            let chan = vname(args[0]);
            let _ = writeln!(
                out,
                "  {} = rift_receive_within({chan}, {});",
                vname(dst.unwrap()),
                vname(args[1])
            );
            let _ = writeln!(out, "  rift_drop({chan});");
        }
        name if crate::net::is_net(name) => {
            require_posix()?;
            let a = vname(args[0]);
            let timeout = if name.ends_with("_within") {
                let ms = vname(*args.last().unwrap());
                format!("({ms} < 0 ? 0 : {ms})")
            } else {
                "-1".into()
            };
            let deadline = format!("rift_deadline({timeout})");
            let base = name.strip_suffix("_within").unwrap_or(name);
            let call = match base {
                "net_listen" | "net_connect" | "unix_listen" | "unix_connect" | "udp_bind" => {
                    let kind = if base == "udp_bind" {
                        "RIFT_UDP"
                    } else if base.ends_with("listen") {
                        "RIFT_LISTENER"
                    } else {
                        "RIFT_CONN"
                    };
                    format!(
                        "rift_socket_open({a}, {kind}, {}, {deadline})",
                        base.starts_with("unix")
                    )
                }
                "tls_connect"
                | "tls_connect_with_ca"
                | "tls_upgrade"
                | "tls_upgrade_with_ca"
                | "tls_accept" => {
                    let op = if base == "tls_accept" {
                        "RIFT_TLS_ACCEPT"
                    } else if base.starts_with("tls_upgrade") {
                        "RIFT_TLS_UPGRADE"
                    } else {
                        "RIFT_TLS_CONNECT"
                    };
                    let name = vname(args[1]);
                    let file = if base.ends_with("_ca") || base == "tls_accept" {
                        vname(args[2])
                    } else {
                        "rift_val_unit()".into()
                    };
                    format!("rift_tls_open({op}, {a}, {name}, {file}, {deadline})")
                }
                "net_listener_address" | "net_peer_address" | "udp_address" => {
                    format!("rift_socket_name({a}, {})", base == "net_peer_address")
                }
                "tls_protocol" | "tls_group" => {
                    format!("rift_tls_info({a}, {})", base == "tls_group")
                }
                "net_close" | "net_close_listener" | "net_close_write" | "udp_close" => {
                    format!("rift_socket_close({a}, {})", base == "net_close_write")
                }
                _ => {
                    let unit = "rift_val_unit()".to_string();
                    let (op, max, data, address) = match base {
                        "net_accept" => ("RIFT_ACCEPT", "0".into(), unit.clone(), unit),
                        "net_read" => ("RIFT_READ", vname(args[1]), unit.clone(), unit),
                        "udp_recv" => ("RIFT_DATAGRAM", vname(args[1]), unit.clone(), unit),
                        "net_write" => ("RIFT_WRITE", "0".into(), vname(args[1]), unit),
                        "udp_send" => ("RIFT_SENDTO", "0".into(), vname(args[2]), vname(args[1])),
                        _ => return Err(format!("unsupported --aot-c socket operation {name}")),
                    };
                    format!(
                        "rift_socket_io({a}, {op}, {max}, {data}, {address}, {deadline}, {})",
                        c_escape(name)
                    )
                }
            };
            let _ = writeln!(out, "  {} = {call};", vname(dst.unwrap()));
            // Effect calls transfer ownership of every boxed argument.
            for &arg in args {
                if f.kind(arg) == Kind::Value {
                    let _ = writeln!(out, "  rift_drop({});", vname(arg));
                }
            }
        }
        "sleep_ms" => {
            let ms = vname(args[0]);
            let _ = writeln!(
                out,
                "#ifndef RIFT_SINGLE_THREADED\n  if ({ms} > 0) rift_select(NULL, 0, {ms}, &_selected);\n#else\n  rift_sleep_ms({ms});\n#endif"
            );
            if let Some(d) = dst {
                let _ = writeln!(out, "  {} = 0;", vname(d));
            }
        }
        "random_below" => {
            let _ = writeln!(
                out,
                "  {} = rift_random_below({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "random_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_random_bytes({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "file_read" => {
            let _ = writeln!(
                out,
                "  {} = rift_file_read({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "file_read_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_file_read_bytes({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "file_write" => {
            let _ = writeln!(
                out,
                "  {} = rift_file_write({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "file_append" => {
            let _ = writeln!(
                out,
                "  {} = rift_file_append({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "file_append_bytes" => {
            let _ = writeln!(
                out,
                "  {} = rift_file_append_bytes({}, {});",
                vname(dst.unwrap()),
                vname(args[0]),
                vname(args[1])
            );
        }
        "file_exists" => {
            let _ = writeln!(
                out,
                "  {} = rift_file_exists({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "file_remove" => {
            let _ = writeln!(
                out,
                "  {} = rift_file_remove({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "dir_create" => {
            let _ = writeln!(
                out,
                "  {} = rift_dir_create({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        "dir_list" => {
            let _ = writeln!(
                out,
                "  {} = rift_dir_list({});",
                vname(dst.unwrap()),
                vname(args[0])
            );
        }
        other => {
            let _ = vm::Builtin::of(other);
            return Err(format!(
                "`--aot-c` does not yet support built-in `{other}` in `{}`; use default `rift build` for full Rift support",
                f.name
            ));
        }
    }
    Ok(())
}

/// Picks a C compiler binary: `$CC` if set, otherwise `cc` on Unix or the first available
/// of `clang`, `gcc`, `cc`, `cl` on Windows.
pub fn pick_c_compiler() -> String {
    if let Ok(cc) = std::env::var("CC")
        && !cc.trim().is_empty()
    {
        return cc;
    }
    #[cfg(windows)]
    {
        for cand in ["clang", "gcc", "cc", "cl"] {
            if Command::new(cand)
                .arg(if cand == "cl" { "/?" } else { "--version" })
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok()
            {
                return cand.to_string();
            }
        }
        "clang".to_string()
    }
    #[cfg(not(windows))]
    {
        "cc".to_string()
    }
}

pub(crate) fn is_msvc_cl(cc: &str) -> bool {
    let lower = Path::new(cc)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(cc)
        .to_ascii_lowercase();
    lower == "cl" || lower == "cl.exe"
}

/// Compiles generated C99 source to a native executable at `out_path` via the host C compiler.
pub fn compile_c(emitted: &EmitResult, out_path: &Path) -> Result<(), String> {
    link_c(emitted, out_path, false)
}

/// Ask the configured C compiler for a static executable. Do not retry with dynamic linking.
pub fn compile_c_static(emitted: &EmitResult, out_path: &Path) -> Result<(), String> {
    link_c(emitted, out_path, true)
}

/// A path for a temporary C file that no other call returns. The clock separates
/// processes that reuse an id. The counter separates calls, since two threads can read
/// the same time.
pub(crate) fn temp_c_path(prefix: &str) -> PathBuf {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("{prefix}-{}-{stamp}-{call}.c", std::process::id()))
}

/// The largest loop, in the compiler's own count of instructions, that is written out in full
/// for rows of a fixed count. In clang the five bodies of `nbody` need at most 600. A limit of
/// 20,000 made clang take over 25 seconds for a program of two loops, so keep it low.
const UNROLL_LIMIT: u32 = 1000;

/// The arguments that raise the compiler's limit on writing out a loop of few passes. The
/// name `cc` does not say which compiler it is, so ask it. No argument for one not known.
fn unroll_args(cc: &str) -> Vec<String> {
    let Ok(output) = Command::new(cc).arg("--version").output() else {
        return Vec::new();
    };
    let version = String::from_utf8_lossy(&output.stdout);
    if version.contains("clang") {
        vec!["-mllvm".into(), format!("-unroll-threshold={UNROLL_LIMIT}")]
    } else if version.contains("Free Software Foundation") {
        vec![
            "--param".into(),
            format!("max-completely-peeled-insns={UNROLL_LIMIT}"),
        ]
    } else {
        Vec::new()
    }
}

fn link_c(emitted: &EmitResult, out_path: &Path, static_link: bool) -> Result<(), String> {
    let EmitResult {
        c_source,
        libs,
        fixed_rows,
    } = emitted;
    let cc = pick_c_compiler();
    if static_link && is_msvc_cl(&cc) {
        return Err("`--static` requires a C compiler that supports `-static`".into());
    }
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let tmp_c = temp_c_path("rift-aot");
    std::fs::write(&tmp_c, c_source)
        .map_err(|e| format!("cannot write temporary C source {}: {e}", tmp_c.display()))?;

    let mut cmd = Command::new(&cc);
    if is_msvc_cl(&cc) {
        cmd.arg("/nologo")
            .arg("/O2")
            .arg("/std:c11")
            .arg(&tmp_c)
            .arg(format!("/Fe:{}", out_path.display()));
        for lib in libs {
            cmd.arg(lib);
        }
    } else {
        if static_link {
            cmd.arg("-static");
        }
        if *fixed_rows {
            cmd.args(unroll_args(&cc));
        }
        cmd.arg("-O3")
            .arg("-std=c99")
            .arg("-Wno-unused-variable")
            .arg("-Wno-unused-label")
            .arg(&tmp_c)
            .arg("-o")
            .arg(out_path);
        #[cfg(not(windows))]
        cmd.arg("-lm");
        #[cfg(unix)]
        cmd.arg("-pthread");
        #[cfg(target_os = "linux")]
        cmd.arg("-ldl");
        for lib in libs {
            if lib.contains('/')
                || lib.contains('\\')
                || lib.ends_with(".dylib")
                || lib.ends_with(".so")
                || lib.ends_with(".a")
                || lib.ends_with(".lib")
                || lib.ends_with(".dll")
            {
                cmd.arg(lib);
            } else {
                let stripped = lib.strip_prefix("lib").unwrap_or(lib);
                cmd.arg(format!("-l{stripped}"));
            }
        }
    }
    let output = cmd.output().map_err(|e| {
        let _ = std::fs::remove_file(&tmp_c);
        format!("cannot invoke C compiler `{cc}`: {e}")
    })?;
    let _ = std::fs::remove_file(&tmp_c);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "`{cc}` failed to compile generated C:\n{stderr}{stdout}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `c` without its comments.
    fn code(c: &str) -> String {
        let mut parts = c.split("/*");
        let first = parts.next().unwrap_or_default().to_string();
        parts.fold(first, |code, part| {
            code + " " + part.split_once("*/").map_or("", |(_, after)| after)
        })
    }

    #[test]
    fn the_runtime_has_no_name_that_the_headers_of_windows_define() {
        for part in [
            RUNTIME_HEADER,
            BLOCK_RUNTIME,
            DECIMAL_RUNTIME,
            CORE_RUNTIME,
            case::RUNTIME,
            CLOCK_RUNTIME,
            MAIN_RUNTIME,
            POLLER_RUNTIME,
            TASK_RUNTIME,
            NET_RUNTIME,
            STDIN_RUNTIME,
        ] {
            let code = code(part);
            let words = code.split(|c: char| !c.is_alphanumeric() && c != '_');
            for word in words {
                assert!(
                    !["near", "far", "small", "interface"].contains(&word),
                    "{word}"
                );
            }
        }
    }

    /// A natural number, its lowest 32 bits first.
    #[derive(Clone, PartialEq, Eq)]
    struct Natural(Vec<u32>);

    impl Natural {
        fn times(mut self, factor: u32) -> Self {
            let mut carry = 0;
            for word in &mut self.0 {
                let product = u64::from(*word) * u64::from(factor) + carry;
                *word = product as u32;
                carry = product >> 32;
            }
            self.0.push(carry as u32);
            self
        }

        fn times_ten_to(self, power: i32) -> Self {
            (0..power).fold(self, |n, _| n.times(10))
        }

        fn times_two_to(mut self, power: i32) -> Self {
            self.0.splice(0..0, (0..power / 32).map(|_| 0));
            self.times(1 << (power % 32))
        }

        fn at_most(&self, other: &Self) -> bool {
            let word = |n: &Self, i: usize| n.0.get(i).copied().unwrap_or(0);
            (0..self.0.len().max(other.0.len()))
                .rev()
                .map(|i| word(self, i).cmp(&word(other, i)))
                .find(|order| order.is_ne())
                .is_none_or(|order| order.is_lt())
        }
    }

    #[test]
    fn each_power_of_ten_for_decimals_is_rounded_up_to_128_bits() {
        let rows: Vec<u128> = DECIMAL_RUNTIME
            .lines()
            .filter_map(|line| line.strip_prefix("  { 0x")?.strip_suffix(" },"))
            .map(|row| u128::from_str_radix(&row.replace(", 0x", ""), 16).unwrap())
            .collect();
        assert_eq!(rows.len(), 617);
        let natural = |n: u128| Natural((0..4).map(|i| (n >> (32 * i)) as u32).collect());
        for (power, row) in (-292..).zip(rows) {
            assert!(row >> 127 == 1, "10^{power} has fewer bits");
            // The power of two that the row leaves out, as `rift_shortest` finds it.
            let two = ((power * 1_741_647) >> 19) - 127;
            // `row` and the number below it are at the two sides of 10^power / 2^two.
            let row_times = |row: u128| {
                natural(row)
                    .times_ten_to(-power.min(0))
                    .times_two_to(two.max(0))
            };
            let exact = natural(1)
                .times_ten_to(power.max(0))
                .times_two_to(-two.min(0));
            assert!(exact.at_most(&row_times(row)), "10^{power} is too low");
            assert!(
                !exact.at_most(&row_times(row - 1)),
                "10^{power} is too high"
            );
        }
    }
}
