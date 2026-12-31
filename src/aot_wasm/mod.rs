//! Zero-dependency pure-Rust WebAssembly 1.0 (`.wasm`) AOT backend (`rift build --wasm`).
//!
//! Compiles the reachable typed-IR (`crate::tir`) call graph from `entry` directly into a
//! standalone WebAssembly 1.0 binary with zero external toolchains:
//! - Eliminates proved overflow/divide-by-zero/contract checks from `src/stops/`.
//! - Emits structured nested `block`/`loop` Wasm control flow for reducible CFGs (with
//!   automatic `br_table` fallback for irreducible CFGs) and inline fast paths for RC
//!   `Dup`/`Drop`, flat `ListGet`/`ListSet`/`ListPush`, `UpdateRecord`, and `BytesPush`.
//! - Exports every reachable user function directly (omitting internal `_proved` flags so
//!   JavaScript/TypeScript can call `instance.exports.fib(35n)` cleanly), plus WASI `_start`
//!   when the entry takes no arguments.
//! - Imports `wasi_snapshot_preview1.fd_write` only when `print`/`eprint` is reachable,
//!   so pure Rift libraries require zero host imports in browsers and Node.js. A module that
//!   hashes a map key imports `random_get`, for the key of the hash.
//! - Turns each reachable `extern "C"` function into an import: the module is the name of the
//!   library, and the name is the C symbol (`CImport`). The host that starts the module gives it.
//! - Supports `Text` (Boyer-Moore-Horspool `text_contains`, `text_join`, `text_split`,
//!   `text_slice`, `text_upper`/`text_lower`, `text_length`), COW `List<T>` (flat & generic
//!   boxed interop, LSD radix `list_sort`, `list_range`), `Bytes` (`BytesGet`, `BytesRead`,
//!   `BytesPush`, `bytes_slice`, `bytes_push_u*`, `hex_of_bytes`), insertion-ordered COW
//!   hash `Map<K, V>`, records, tagged unions (`Option`/`Result`), closures & first-class
//!   functions (`Table` + `call_indirect`), `CompareValue`, `Borrow`, and `Box`/`Unbox`.

mod array;
mod encode;
mod f64_fmt;
mod integer;
mod js;
mod json;
mod json_parse;
mod runtime;
mod sha256;
mod text_case;
mod text_chars;
mod text_ext;
mod values;

use std::collections::{BTreeMap, BTreeSet};

use crate::check::{FnSig, Iface, IntKind, SymbolId, Ty};
use crate::compile::{Arith, BitOp, Rel};
use crate::ffi::{self, CRet, CType};
use crate::store::Workspace;
use crate::tir::{self, Builtin, Const, End, Func, Kind, Op, Part, Target, Val};
use crate::value::Value;
use crate::vm::{self, Width};

use encode::*;
use runtime::{Features, Helpers, WasiImports, emit_helpers};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum BoxedTarget {
    Func(SymbolId),
    Lambda(SymbolId, u32),
}

struct EmitCtx<'a> {
    ws: &'a Workspace,
    owner: SymbolId,
    funcs: &'a BTreeMap<SymbolId, &'a Func>,
    fn_indices: &'a BTreeMap<SymbolId, u32>,
    lam_indices: &'a BTreeMap<(SymbolId, u32), u32>,
    c_functions: &'a BTreeMap<SymbolId, (u32, CRet)>,
    boxed_targets: &'a BTreeMap<BoxedTarget, i32>,
    task_run: Option<u32>,
    boxed_fn_ty: Option<u32>,
    helpers: &'a Helpers,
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

/// Which functions the module exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exports {
    /// Every user function that the roots can call.
    Reachable,
    /// The roots alone.
    Roots,
}

/// A C function that the module imports.
struct CImport<'a> {
    lib: &'a str,
    name: &'a str,
    sig: &'a FnSig,
    params: Vec<CType>,
    ret: CRet,
    ty_idx: u32,
}

/// A module, and what its JavaScript wrapper is made from.
struct Module<'a> {
    wasm: Vec<u8>,
    exported: Vec<js::ExportedFn<'a>>,
    imported: Vec<CImport<'a>>,
    has_start: bool,
    feat: Features,
}

/// Output of `rift build --wasm --js`: the `.wasm` binary plus its typed ESM/TS wrapper.
pub struct WasmBundle {
    pub wasm: Vec<u8>,
    pub js: String,
    pub dts: String,
}

/// Emits a standalone WebAssembly 1.0 (`.wasm`) binary for `entry` and its reachable call graph.
pub fn emit_wasm(ws: &Workspace, entry: SymbolId) -> Result<Vec<u8>, String> {
    emit_wasm_roots(ws, &[entry], Some(entry), Exports::Reachable)
}

/// Emits a standalone WebAssembly 1.0 (`.wasm`) binary for one or more root functions and
/// their reachable call graphs. If `start_entry` is `Some(id)` and takes no parameters, a
/// WASI `_start` export is emitted for it.
pub fn emit_wasm_roots(
    ws: &Workspace,
    roots: &[SymbolId],
    start_entry: Option<SymbolId>,
    exports: Exports,
) -> Result<Vec<u8>, String> {
    Ok(emit_wasm_inner(ws, roots, start_entry, exports, false)?.wasm)
}

/// Emits a `.wasm` binary (with internal JS-marshaling ABI exports) together with a
/// zero-dependency ES module (`.mjs`) and TypeScript declarations (`.d.ts`).
pub fn emit_wasm_with_js(
    ws: &Workspace,
    roots: &[SymbolId],
    start_entry: Option<SymbolId>,
    wasm_filename: &str,
    exports: Exports,
) -> Result<WasmBundle, String> {
    let module = emit_wasm_inner(ws, roots, start_entry, exports, true)?;
    let (js, dts) = js::emit_js_and_dts(ws, wasm_filename, &module);
    Ok(WasmBundle {
        wasm: module.wasm,
        js,
        dts,
    })
}

fn ty_mentions_map(ws: &Workspace, ty: &crate::check::Ty, seen: &mut BTreeSet<SymbolId>) -> bool {
    use crate::check::Ty;
    match ty {
        Ty::Map(..) => true,
        Ty::Option(inner) | Ty::List(inner) => ty_mentions_map(ws, inner, seen),
        Ty::Result(ok, err) => ty_mentions_map(ws, ok, seen) || ty_mentions_map(ws, err, seen),
        Ty::Named(id, args) if args.is_empty() => {
            if !seen.insert(*id) {
                return false;
            }
            match &ws.ifaces[*id as usize] {
                Some(Iface::Nominal { inner, .. }) => ty_mentions_map(ws, inner, seen),
                Some(Iface::Record { params, fields, .. }) if params.is_empty() => {
                    fields.iter().any(|(_, t)| ty_mentions_map(ws, t, seen))
                }
                Some(Iface::Union { params, variants }) if params.is_empty() => variants
                    .iter()
                    .any(|(_, ts)| ts.iter().any(|t| ty_mentions_map(ws, t, seen))),
                _ => false,
            }
        }
        _ => false,
    }
}

fn emit_wasm_inner<'a>(
    ws: &'a Workspace,
    roots: &[SymbolId],
    start_entry: Option<SymbolId>,
    exports_of: Exports,
    export_abi: bool,
) -> Result<Module<'a>, String> {
    if roots.is_empty() {
        return Err("`--wasm` found no functions to compile".into());
    }
    let specialized = tir::specialize::specialize(ws, roots)
        .map_err(|e| format!("`--wasm` cannot compile: {e}"))?;
    let funcs: BTreeMap<SymbolId, &Func> =
        specialized.funcs.iter().map(|(&id, f)| (id, f)).collect();
    let mut feat = Features::default();
    let mut boxed_set: BTreeSet<BoxedTarget> = BTreeSet::new();

    let mut c_symbols: BTreeSet<SymbolId> = BTreeSet::new();

    for (&id, &f) in &funcs {
        for e in &f.externs {
            if let Some(Iface::Function(sig)) = &ws.ifaces[e.symbol as usize]
                && sig.extern_c.is_some()
            {
                c_symbols.insert(e.symbol);
                continue;
            }
            let name = ws.headers[e.symbol as usize]
                .as_ref()
                .map_or("", |h| &*h.name);
            scan_extern_feature(name, &mut feat);
        }
        scan_func_features(ws, id, f, &mut feat, &mut boxed_set);
        for lam in &f.lambdas {
            if !lam.blocks.is_empty() {
                scan_func_features(ws, id, lam, &mut feat, &mut boxed_set);
            }
        }
    }

    if export_abi {
        let mut seen = BTreeSet::new();
        for &root in roots {
            if let Some(Iface::Function(sig)) = &ws.ifaces[root as usize]
                && (sig
                    .params
                    .iter()
                    .any(|(_, t)| ty_mentions_map(ws, t, &mut seen))
                    || ty_mentions_map(ws, &sig.ret, &mut seen))
            {
                feat.map = true;
                feat.map_key = true;
                feat.val_eq = true;
                break;
            }
        }
    }

    let mut types = TypePool::new();
    let mut data = DataPool::new();
    let mut func_types: Vec<u32> = Vec::new();
    let mut func_bodies: Vec<Vec<u8>> = Vec::new();

    // 1. Optional WASI preview1 imports (emitted only when used; pure libs have zero imports).
    let mut next_fn_idx = 0u32;
    let mut wasi_imports: Vec<(&'static str, u32)> = Vec::new();
    let mut wasi = WasiImports::default();

    let mut add_wasi = |name: &'static str, params: Vec<u8>, results: Vec<u8>| -> u32 {
        let ty_idx = types.intern(params, results);
        wasi_imports.push((name, ty_idx));
        let idx = next_fn_idx;
        next_fn_idx += 1;
        idx
    };

    if feat.wasi_io {
        wasi.fd_write = Some(add_wasi(
            "fd_write",
            vec![TY_I32, TY_I32, TY_I32, TY_I32],
            vec![TY_I32],
        ));
    }
    if feat.wasi_clock {
        wasi.clock_time_get = Some(add_wasi(
            "clock_time_get",
            vec![TY_I32, TY_I64, TY_I32],
            vec![TY_I32],
        ));
    }
    if feat.wasi_random || feat.map_key {
        wasi.random_get = Some(add_wasi("random_get", vec![TY_I32, TY_I32], vec![TY_I32]));
    }
    if feat.wasi_args {
        wasi.args_sizes_get = Some(add_wasi(
            "args_sizes_get",
            vec![TY_I32, TY_I32],
            vec![TY_I32],
        ));
        wasi.args_get = Some(add_wasi("args_get", vec![TY_I32, TY_I32], vec![TY_I32]));
    }
    if feat.wasi_exit {
        wasi.proc_exit = Some(add_wasi("proc_exit", vec![TY_I32], vec![]));
    }

    // 1b. The C functions, which the host of the module gives.
    let mut c_imports: Vec<CImport<'a>> = Vec::new();
    let mut c_functions: BTreeMap<SymbolId, (u32, CRet)> = BTreeMap::new();
    let first_c = next_fn_idx;
    for id in c_symbols {
        let (new, at) = c_import(ws, id, &mut types, &c_imports)?;
        c_functions.insert(id, (first_c + at as u32, new.ret));
        if at == c_imports.len() {
            c_imports.push(new);
        }
    }
    next_fn_idx += c_imports.len() as u32;

    let helpers = emit_helpers(
        feat,
        wasi,
        &mut types,
        &mut data,
        &mut func_types,
        &mut func_bodies,
        &mut next_fn_idx,
    );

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

    // 3. Assign closure table indices & boxed-trampoline type if closures/FuncRef are used.
    let mut boxed_targets: BTreeMap<BoxedTarget, i32> = BTreeMap::new();
    let mut ordered_boxed: Vec<BoxedTarget> = Vec::new();
    let boxed_fn_ty = if feat.closures || !boxed_set.is_empty() {
        for target in boxed_set {
            let tidx = ordered_boxed.len() as i32;
            boxed_targets.insert(target, tidx);
            ordered_boxed.push(target);
        }
        Some(types.intern(vec![TY_I32, TY_I32], vec![TY_I32]))
    } else {
        None
    };

    // 3b. Reserve indices for `task_run(task)` and `task_drain()` when tasks are used.
    let (task_run, task_drain) = if feat.tasks {
        let run_ty = types.intern(vec![TY_I32], vec![]);
        func_types.push(run_ty);
        let run_idx = next_fn_idx;
        next_fn_idx += 1;

        let drain_ty = types.intern(vec![], vec![]);
        func_types.push(drain_ty);
        let drain_idx = next_fn_idx;
        next_fn_idx += 1;

        (Some(run_idx), Some(drain_idx))
    } else {
        (None, None)
    };

    // 4. Compile each TIR function body.
    for (owner, _lam, f) in &ordered_fns {
        let ctx = EmitCtx {
            ws,
            owner: *owner,
            funcs: &funcs,
            fn_indices: &fn_indices,
            lam_indices: &lam_indices,
            c_functions: &c_functions,
            boxed_targets: &boxed_targets,
            task_run,
            boxed_fn_ty,
            helpers: &helpers,
        };
        let body = compile_func(&ctx, f, &mut data)?;
        func_bodies.push(body);
    }

    // 4b. Emit `task_run` and `task_drain` bodies (matching the types reserved in 3b).
    if let Some(run_idx) = task_run {
        let bty = boxed_fn_ty.expect("boxed fn type for tasks");
        // task_run(param 0: task_ptr):
        //   TAG_TASK layout:
        //     [+0: rc][+4: tag][+8: state (0=pending, 1=done)][+12: result_ptr]
        //     [+16: table_idx][+20: n_args][+24: next_task][+28: pad]
        //     [+32: borrow_mask: i64][+40..: boxed args (i32 each)]
        let mut c = Code::new();
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 8);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        // Execute the deferred task via its boxed trampoline (which also releases borrowed
        // and boxed-primitive arguments) and cache its result.
        c.local_get(0);
        c.i32_const(0); // caps_ptr (unused for Func trampolines)
        c.local_get(0);
        c.i32_const(40);
        c.op(OP_I32_ADD); // args_ptr = task + 40
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 16); // table_idx
        c.call_indirect(bty);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(0);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 8);
        c.op(OP_END);
        func_bodies.push(c.finish_body(&[]));

        // task_drain(): run every pending task in FIFO spawn order before entry returns,
        // then release the FIFO queue's reference on each task.
        // locals: 0: cur (i32), 1: next (i32)
        let mut d = Code::new();
        d.block(TY_VOID);
        d.loop_(TY_VOID);
        d.i32_const(SCRATCH_TASK_HEAD);
        d.load(OP_I32_LOAD, 2, 0);
        d.local_tee(0);
        d.op(OP_I32_EQZ);
        d.br_if(1);
        d.local_get(0);
        d.load(OP_I32_LOAD, 2, 24);
        d.local_tee(1);
        d.i32_const(SCRATCH_TASK_HEAD);
        d.local_get(1);
        d.store(OP_I32_STORE, 2, 0);
        d.op(OP_I32_EQZ);
        d.if_(TY_VOID);
        d.i32_const(SCRATCH_TASK_TAIL);
        d.i32_const(0);
        d.store(OP_I32_STORE, 2, 0);
        d.op(OP_END);
        d.local_get(0);
        d.i32_const(0);
        d.store(OP_I32_STORE, 2, 24);
        d.local_get(0);
        d.call(run_idx);
        d.local_get(0);
        d.call(helpers.drop);
        d.br(0);
        d.op(OP_END);
        d.op(OP_END);
        func_bodies.push(d.finish_body(&[(2, TY_I32)]));
    }

    // 5. Emit boxed closure/FuncRef trampolines for the Wasm function table.
    let mut table_funcs: Vec<u32> = Vec::with_capacity(ordered_boxed.len());
    if let Some(bty) = boxed_fn_ty {
        for target in &ordered_boxed {
            let (cal_fn_idx, cal_f, n_caps) = match *target {
                BoxedTarget::Func(sym) => {
                    let Some(&fidx) = fn_indices.get(&sym) else {
                        return Err(format!(
                            "`--wasm` does not yet support function reference to extern `{}`",
                            ws.qualified_name(sym)
                        ));
                    };
                    (fidx, funcs[&sym], 0usize)
                }
                BoxedTarget::Lambda(owner, li) => {
                    let fidx = lam_indices[&(owner, li)];
                    let lam = &funcs[&owner].lambdas[li as usize];
                    // Determine capture count: captures are at the end of `lam.params`.
                    // We find the exact capture count from `MakeClosure` or infer via `n_caps` passed
                    // at call time? Wait: `caps_ptr` is `f + 16`, and `load(f + 12)` is `n_caps`!
                    // Even better, each lambda has a fixed number of declared args and captures!
                    let n_caps = find_lambda_captures(funcs[&owner], li);
                    (fidx, lam, n_caps)
                }
            };
            let body = build_boxed_trampoline(cal_fn_idx, cal_f, n_caps, &helpers);
            func_types.push(bty);
            func_bodies.push(body);
            table_funcs.push(next_fn_idx);
            next_fn_idx += 1;
        }
    }

    // 6. Build clean JS/WASI export wrappers (omitting internal `_proved` parameter).
    let mut exports: Vec<(String, u8, u32)> = vec![("memory".into(), 0x02, 0)];
    let mut used_short_names: BTreeSet<String> = BTreeSet::new();
    let mut exported_fns: Vec<js::ExportedFn<'a>> = Vec::new();
    let mut has_start = false;

    if export_abi {
        exports.push(("__rift_alloc".into(), 0x00, helpers.alloc));
        exports.push(("__rift_drop".into(), 0x00, helpers.drop));
        exports.push(("__rift_box_i64".into(), 0x00, helpers.box_i64));
        exports.push(("__rift_box_f64".into(), 0x00, helpers.box_f64));

        // `__rift_alloc_text(len: i32) -> i32`
        let mut c = Code::new();
        c.i32_const(12);
        c.local_get(0);
        c.op(OP_I32_ADD);
        c.call(helpers.alloc);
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
        let ty_idx = types.intern(vec![TY_I32], vec![TY_I32]);
        func_types.push(ty_idx);
        func_bodies.push(c.finish_body(&[(1, TY_I32)]));
        exports.push(("__rift_alloc_text".into(), 0x00, next_fn_idx));
        next_fn_idx += 1;

        // `__rift_alloc_bytes(len: i32) -> i32`
        let mut c = Code::new();
        c.i32_const(24);
        c.call(helpers.alloc);
        c.local_tee(1);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(1);
        c.i32_const(TAG_BYTES);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(1);
        c.local_get(0);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(1);
        c.local_get(0);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(1);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(0);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        c.local_get(1);
        c.local_get(0);
        c.call(helpers.alloc);
        c.store(OP_I32_STORE, 2, 20);
        c.op(OP_ELSE);
        c.local_get(1);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 20);
        c.op(OP_END);
        c.local_get(1);
        let ty_idx = types.intern(vec![TY_I32], vec![TY_I32]);
        func_types.push(ty_idx);
        func_bodies.push(c.finish_body(&[(1, TY_I32)]));
        exports.push(("__rift_alloc_bytes".into(), 0x00, next_fn_idx));
        next_fn_idx += 1;

        // `__rift_alloc_list(ek: i32, len: i32) -> i32`
        let mut c = Code::new();
        c.local_get(0);
        c.local_get(1);
        c.call(helpers.list_alloc);
        c.local_tee(2);
        c.local_get(1);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(2);
        let ty_idx = types.intern(vec![TY_I32, TY_I32], vec![TY_I32]);
        func_types.push(ty_idx);
        func_bodies.push(c.finish_body(&[(1, TY_I32)]));
        exports.push(("__rift_alloc_list".into(), 0x00, next_fn_idx));
        next_fn_idx += 1;

        if let (Some(me), Some(ms)) = (helpers.map_empty, helpers.map_set) {
            exports.push(("__rift_map_empty".into(), 0x00, me));
            exports.push(("__rift_map_set".into(), 0x00, ms));
        }
    }

    if let Some(entry) = start_entry
        && funcs[&entry].params.is_empty()
    {
        let mut c = Code::new();
        c.i32_const(0);
        c.call(fn_indices[&entry]);
        if funcs[&entry].ret == Kind::Value {
            c.call(helpers.drop);
        } else {
            c.op(OP_DROP);
        }
        if let Some(drain_idx) = task_drain {
            c.call(drain_idx);
        }
        if let Some(pe) = wasi.proc_exit {
            c.i32_const(SCRATCH_EXIT_STATUS);
            c.load(OP_I32_LOAD, 2, 0);
            c.if_(TY_VOID);
            c.i32_const(SCRATCH_EXIT_STATUS);
            c.load(OP_I32_LOAD, 2, 0);
            c.call(pe);
            c.op(OP_END);
        }
        let ty_idx = types.intern(vec![], vec![]);
        func_types.push(ty_idx);
        func_bodies.push(c.finish_body(&[]));
        let start_idx = next_fn_idx;
        next_fn_idx += 1;
        exports.push(("_start".into(), 0x00, start_idx));
        has_start = true;
    }

    for (&id, &f) in &funcs {
        let Some(hdr) = ws.headers.get(id as usize).and_then(Option::as_ref) else {
            continue;
        };
        // Compile embedded helpers for calls from user code. Only an
        // explicit entry can request an export from a standard module.
        if Some(hdr.module) == ws.prelude || (ws.is_std_def(id) && !roots.contains(&id)) {
            continue;
        }
        if exports_of == Exports::Roots && !roots.contains(&id) {
            continue;
        }
        let short_name = hdr.name.to_string();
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
        // The caller of an export gives every value away, whether the function takes it or not.
        let drop_borrowed = |i: usize, p: Val| f.kind(p) == Kind::Value && f.borrows.has(i);
        let has_borrowed_val = f
            .params
            .iter()
            .enumerate()
            .any(|(i, &p)| drop_borrowed(i, p));
        let mut wrap_locals: Vec<(u32, u8)> = Vec::new();
        if f.ret == Kind::Unit {
            c.op(OP_DROP);
            for (i, &p) in f.params.iter().enumerate() {
                if drop_borrowed(i, p) {
                    c.local_get(i as u32);
                    c.call(helpers.drop);
                }
            }
            if let Some(drain_idx) = task_drain {
                c.call(drain_idx);
            }
        } else if task_drain.is_some() || has_borrowed_val {
            let ret_local = f.params.len() as u32;
            wrap_locals.push((1, wasm_ty(f.ret)));
            c.local_set(ret_local);
            for (i, &p) in f.params.iter().enumerate() {
                if drop_borrowed(i, p) {
                    c.local_get(i as u32);
                    c.call(helpers.drop);
                }
            }
            if let Some(drain_idx) = task_drain {
                c.call(drain_idx);
            }
            c.local_get(ret_local);
        }
        let ty_idx = types.intern(params, results);
        func_types.push(ty_idx);
        func_bodies.push(c.finish_body(&wrap_locals));
        let wrap_idx = next_fn_idx;
        next_fn_idx += 1;

        let export_name = if short_name != "_start" && used_short_names.insert(short_name.clone()) {
            short_name
        } else {
            ws.qualified_name(id)
        };
        exports.push((export_name.clone(), 0x00, wrap_idx));
        if let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] {
            exported_fns.push(js::ExportedFn {
                export_name,
                sig,
                values: f.params.iter().map(|&p| f.kind(p) == Kind::Value).collect(),
                returns_value: f.ret == Kind::Value,
            });
        }
    }

    // 7. Assemble the Wasm 1.0 binary!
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

    // Section 2: Import section (only for the WASI and C functions that are used)
    if !wasi_imports.is_empty() || !c_imports.is_empty() {
        let mut sec = Vec::new();
        push_uleb(&mut sec, (wasi_imports.len() + c_imports.len()) as u32);
        for &(name, ty_idx) in &wasi_imports {
            push_str(&mut sec, "wasi_snapshot_preview1");
            push_str(&mut sec, name);
            sec.push(0x00); // func import
            push_uleb(&mut sec, ty_idx);
        }
        for import in &c_imports {
            push_str(&mut sec, import.lib);
            push_str(&mut sec, import.name);
            sec.push(0x00); // func import
            push_uleb(&mut sec, import.ty_idx);
        }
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

    // Section 4: Table section. Every `call_indirect` names table 0, also in a program that
    // calls a function value and makes none, whose table is empty.
    if boxed_fn_ty.is_some() {
        let mut sec = Vec::new();
        push_uleb(&mut sec, 1); // 1 table
        sec.push(0x70); // funcref
        sec.push(0x01); // min + max
        push_uleb(&mut sec, table_funcs.len() as u32);
        push_uleb(&mut sec, table_funcs.len() as u32);
        push_section(&mut wasm, 4, &sec);
    }

    // Section 5: Memory section (16 pages = 1 MiB initial, unbounded growth)
    {
        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        sec.push(0x00); // no max
        push_uleb(&mut sec, 16);
        push_section(&mut wasm, 5, &sec);
    }

    // Section 6: Global section
    //   global 0: mutable i32 heap pointer
    //   global 1 (if closures): mutable i32 call-value argument stack pointer
    {
        let mut sec = Vec::new();
        let n_globals = if boxed_fn_ty.is_some() { 2 } else { 1 };
        push_uleb(&mut sec, n_globals);
        sec.push(TY_I32);
        sec.push(0x01);
        sec.push(OP_I32_CONST);
        push_sleb32(&mut sec, data.heap_start());
        sec.push(OP_END);
        if boxed_fn_ty.is_some() {
            sec.push(TY_I32);
            sec.push(0x01);
            sec.push(OP_I32_CONST);
            push_sleb32(&mut sec, CALL_STACK_BASE);
            sec.push(OP_END);
        }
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

    // Section 9: Element section (populates table 0 at offset 0)
    if !table_funcs.is_empty() {
        let mut sec = Vec::new();
        push_uleb(&mut sec, 1); // 1 segment
        push_uleb(&mut sec, 0); // table 0
        sec.push(OP_I32_CONST);
        push_sleb32(&mut sec, 0);
        sec.push(OP_END);
        push_uleb(&mut sec, table_funcs.len() as u32);
        for &fidx in &table_funcs {
            push_uleb(&mut sec, fidx);
        }
        push_section(&mut wasm, 9, &sec);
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

    Ok(Module {
        wasm,
        exported: exported_fns,
        imported: c_imports,
        has_start,
        feat,
    })
}

fn scan_extern_feature(name: &str, feat: &mut Features) {
    match name {
        "print" | "print_raw" | "eprint" => feat.wasi_io = true,
        "now_ms" => feat.wasi_clock = true,
        "random_below" => feat.wasi_random = true,
        "program_args" => feat.wasi_args = true,
        "set_exit_status" => feat.wasi_exit = true,
        "text_of_int" => feat.text_fmt = true,
        "int_of_text" | "int_of_bytes" => feat.parse_int = true,
        "text_of_f64_fixed" => feat.f64_fmt = true,
        "text_length" | "text_slice" | "text_join" | "text_contains" | "text_starts_with"
        | "text_ends_with" | "text_upper_ascii" | "text_lower_ascii" | "text_split" => {
            feat.text_ops = true
        }
        "text_upper" | "text_lower" => {
            feat.text_ops = true;
            feat.unicode_case = true;
        }
        "text_find"
        | "text_find_last"
        | "text_trim"
        | "text_trim_set"
        | "text_replace"
        | "text_equal_ignore_ascii_case"
        | "text_codes"
        | "text_of_codes"
        | "text_of_bytes"
        | "text_of_bytes_lossy"
        | "percent_decode"
        | "base64_encode" => {
            feat.text_ext = true;
            feat.bytes = true;
        }
        "list_sort" => feat.list_sort = true,
        "bytes_pack_f32_le" | "bytes_unpack_f32_le" => {
            feat.bytes = true;
            feat.float_bytes = true;
        }
        "sha256" | "hmac_sha256" => {
            feat.bytes = true;
            feat.sha256 = true;
        }
        "list_remove" => feat.list_remove = true,
        "list_insert" => feat.list_insert = true,
        "list_slice" | "list_concat" | "list_reverse" | "list_contains" => feat.list_extra = true,
        "bytes_empty" | "bytes_length" | "bytes_push" | "bytes_set" | "bytes_slice"
        | "bytes_concat" | "bytes_push_u16_le" | "bytes_push_u16_be" | "bytes_push_u32_le"
        | "bytes_push_u32_be" | "bytes_push_u64_le" | "bytes_push_u64_be" | "hex_of_bytes"
        | "bytes_eq_const" | "bytes_of_text" | "bytes_of_list" | "list_of_bytes" => {
            feat.bytes = true
        }
        "map_empty" | "map_size" | "map_keys" | "map_values" => {
            feat.map = true;
            feat.val_eq = true;
        }
        "map_get" | "map_get_or" | "map_has" | "map_set" | "map_remove" => {
            feat.map = true;
            feat.map_key = true;
            feat.val_eq = true;
        }
        "json_text" | "json_parse" | "text_of_f64" => {
            feat.map_key |= name == "json_parse";
            feat.json = true;
            feat.bytes = true;
            feat.map = true;
            feat.val_eq = true;
        }
        "f64_exp" | "f64_log" | "f64_sin" | "f64_cos" | "f64_tanh" | "f64_pow" | "f64_atan2"
        | "f64_of_text" => {
            feat.math = true;
        }
        "text_of_array" => {
            feat.array = true;
            feat.math = true;
            feat.text_fmt = true;
            feat.json = true;
            feat.bytes = true;
            feat.map = true;
            feat.val_eq = true;
        }
        s if s.starts_with("array_") => {
            feat.array = true;
            feat.math = true;
            feat.text_fmt = true;
            feat.json = true;
            feat.bytes = true;
            feat.map = true;
            feat.val_eq = true;
        }
        _ => {}
    }
}

/// The import of the C function `id`, and its place among `known`. Two declarations of one C
/// function share an import, so they must have the same types.
fn c_import<'a>(
    ws: &'a Workspace,
    id: SymbolId,
    types: &mut TypePool,
    known: &[CImport<'a>],
) -> Result<(CImport<'a>, usize), String> {
    let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
        unreachable!("a C function has a signature");
    };
    let ext = sig.extern_c.as_ref().expect("a C function has a library");
    // The checker lets only these types pass.
    let params: Vec<CType> = sig
        .params
        .iter()
        .map(|(_, ty)| ffi::c_param_type(ty).expect("a type of a C parameter"))
        .collect();
    let ret = ffi::c_ret_type(&sig.ret).expect("a type of a C result");
    let ty_idx = types.intern(
        params.iter().map(|&p| c_param_ty(p)).collect(),
        c_ret_ty(ret).into_iter().collect(),
    );
    let new = CImport {
        lib: &ext.lib,
        name: &ext.symbol,
        sig,
        params,
        ret,
        ty_idx,
    };
    let at = known
        .iter()
        .position(|k| k.lib == new.lib && k.name == new.name)
        .unwrap_or(known.len());
    if let Some(old) = known.get(at)
        && (old.params != new.params || old.ret != new.ret)
    {
        return Err(format!(
            "`--wasm` found two declarations of the C function `{}` of `{}` with different types",
            new.name, new.lib
        ));
    }
    Ok((new, at))
}

fn c_param_ty(ty: CType) -> u8 {
    match ty {
        CType::I64 | CType::U64 => TY_I64,
        CType::F64 => TY_F64,
        CType::I32 | CType::U32 | CType::U8 | CType::Bool | CType::Text | CType::Bytes => TY_I32,
    }
}

fn c_ret_ty(ret: CRet) -> Option<u8> {
    match ret {
        CRet::Unit => None,
        CRet::I64 | CRet::U64 => Some(TY_I64),
        CRet::F64 => Some(TY_F64),
        CRet::I32 | CRet::U32 | CRet::U8 | CRet::Bool | CRet::Text | CRet::OptionText => {
            Some(TY_I32)
        }
    }
}

/// Calls an imported C function. A `Text` or a `Bytes` passes as the address of the value, which
/// stays the caller's. A `Text` result is a new value that the host made with
/// `__rift_alloc_text`, and 0 is NULL.
fn emit_c_call(
    c: &mut Code,
    ctx: &EmitCtx<'_>,
    f: &Func,
    lay: &LocalLayout,
    (index, ret): (u32, CRet),
    args: &[Val],
    dst: Option<Val>,
) {
    let helpers = ctx.helpers;
    for &a in args {
        c.local_get(lay.loc(a));
    }
    c.call(index);
    match ret {
        CRet::Unit => c.i32_const(0),
        CRet::U8 => {
            c.i32_const(0xff);
            c.op(OP_I32_AND);
        }
        CRet::Bool => {
            c.i32_const(0);
            c.op(OP_I32_NE);
        }
        CRet::Text => {
            c.local_tee(lay.tmp_i32_a);
            c.op(OP_I32_EQZ);
            c.if_(TY_VOID);
            c.op(OP_UNREACHABLE);
            c.op(OP_END);
            c.local_get(lay.tmp_i32_a);
        }
        CRet::OptionText => {
            // Some is the variant 0 with one value, and None is the variant 1 with none.
            c.local_set(lay.tmp_i32_b);
            c.i32_const(20);
            c.i32_const(16);
            c.local_get(lay.tmp_i32_b);
            c.op(OP_SELECT);
            c.call(helpers.alloc);
            c.local_set(lay.tmp_i32_a);
            let store = |c: &mut Code, at: u32, value: &dyn Fn(&mut Code)| {
                c.local_get(lay.tmp_i32_a);
                value(c);
                c.store(OP_I32_STORE, 2, at);
            };
            store(c, 0, &|c| c.i32_const(1));
            store(c, 4, &|c| c.i32_const(TAG_VARIANT));
            store(c, 8, &|c| {
                c.local_get(lay.tmp_i32_b);
                c.op(OP_I32_EQZ);
            });
            store(c, 12, &|c| {
                c.local_get(lay.tmp_i32_b);
                c.i32_const(0);
                c.op(OP_I32_NE);
            });
            c.local_get(lay.tmp_i32_b);
            c.if_(TY_VOID);
            store(c, 16, &|c| c.local_get(lay.tmp_i32_b));
            c.op(OP_END);
            c.local_get(lay.tmp_i32_a);
        }
        CRet::I64 | CRet::I32 | CRet::U32 | CRet::U64 | CRet::F64 => {}
    }
    match dst {
        Some(d) => c.local_set(lay.loc(d)),
        None => c.op(OP_DROP),
    }
    for &a in args {
        if f.kind(a) == Kind::Value {
            emit_inline_drop(c, lay, lay.loc(a), helpers.drop);
        }
    }
}

fn scan_func_features(
    ws: &Workspace,
    owner: SymbolId,
    f: &Func,
    feat: &mut Features,
    boxed: &mut BTreeSet<BoxedTarget>,
) {
    for blk in &f.blocks {
        for inst in &blk.insts {
            match &inst.op {
                Op::BytesLen { .. }
                | Op::BytesGet { .. }
                | Op::BytesRead { .. }
                | Op::BytesPush { .. } => {
                    feat.bytes = true;
                }
                Op::CompareValue { .. } => feat.val_eq = true,
                Op::MapTakeAt { .. } | Op::MapPutAt { .. } => {
                    feat.map = true;
                    feat.map_key = true;
                    feat.val_eq = true;
                }
                Op::MakeClosure { index, .. } => {
                    feat.closures = true;
                    boxed.insert(BoxedTarget::Lambda(owner, *index));
                }
                Op::FuncRef(sym) => {
                    feat.closures = true;
                    boxed.insert(BoxedTarget::Func(*sym));
                }
                Op::CallValue { .. } => {
                    feat.closures = true;
                }
                Op::Wait { .. } => {
                    feat.closures = true;
                    feat.tasks = true;
                }
                Op::Spawn { func, .. } => {
                    feat.closures = true;
                    feat.tasks = true;
                    boxed.insert(BoxedTarget::Func(*func));
                }
                Op::CallExtern { func, .. } => {
                    let is_c = matches!(&ws.ifaces[*func as usize], Some(Iface::Function(sig)) if sig.extern_c.is_some());
                    if !is_c && let Some(h) = &ws.headers[*func as usize] {
                        scan_extern_feature(&h.name, feat);
                    }
                }
                _ => {}
            }
        }
    }
}

fn find_lambda_captures(owner: &Func, target_idx: u32) -> usize {
    for blk in &owner.blocks {
        for inst in &blk.insts {
            if let Op::MakeClosure { index, captures } = &inst.op
                && *index == target_idx
            {
                return captures.len();
            }
        }
    }
    for lam in &owner.lambdas {
        for blk in &lam.blocks {
            for inst in &blk.insts {
                if let Op::MakeClosure { index, captures } = &inst.op
                    && *index == target_idx
                {
                    return captures.len();
                }
            }
        }
    }
    0
}

/// Generates a uniform `(caps_ptr: i32, args_ptr: i32) -> i32` trampoline for `call_indirect`.
fn build_boxed_trampoline(
    cal_fn_idx: u32,
    cal_f: &Func,
    n_caps: usize,
    helpers: &Helpers,
) -> Vec<u8> {
    // params: 0: caps_ptr, 1: args_ptr -> i32 (boxed Value ptr)
    // local 2 (when needed): res (i32)
    let mut c = Code::new();
    let n_declared = cal_f.params.len() - n_caps;
    c.i32_const(0); // _proved = false
    for (i, &p) in cal_f.params.iter().enumerate() {
        let pk = cal_f.kind(p);
        if i < n_declared {
            c.local_get(1); // args_ptr
            c.load(OP_I32_LOAD, 2, (i as u32) * 4);
        } else {
            let ci = i - n_declared;
            c.local_get(0); // caps_ptr
            c.load(OP_I32_LOAD, 2, (ci as u32) * 4);
            if pk == Kind::Value && !cal_f.borrows.has(i) {
                c.call(helpers.dup);
            }
        }
        if pk != Kind::Value {
            c.load(OP_I64_LOAD, 3, 8);
            pop_i64_as_kind(&mut c, pk);
        }
    }
    c.call(cal_fn_idx);
    // Box return value if not already Kind::Value
    match cal_f.ret {
        Kind::Value => {}
        Kind::Int(IntKind::I64 | IntKind::U64) => {
            c.call(helpers.box_i64);
        }
        Kind::F64 => {
            c.call(helpers.box_f64);
        }
        Kind::Int(IntKind::I32) => {
            c.op(OP_I64_EXTEND_I32_S);
            c.call(helpers.box_i64);
        }
        Kind::Int(IntKind::U32 | IntKind::U8) | Kind::Bool | Kind::Unit => {
            c.op(OP_I64_EXTEND_I32_U);
            c.call(helpers.box_i64);
        }
    }
    // Release boxed primitive args (created by CallValue/Spawn) and borrowed Kind::Value args.
    let needs_arg_drop =
        (0..n_declared).any(|i| cal_f.kind(cal_f.params[i]) != Kind::Value || cal_f.borrows.has(i));
    if needs_arg_drop {
        c.local_set(2);
        for i in 0..n_declared {
            if cal_f.kind(cal_f.params[i]) != Kind::Value || cal_f.borrows.has(i) {
                c.local_get(1);
                c.load(OP_I32_LOAD, 2, (i as u32) * 4);
                c.call(helpers.drop);
            }
        }
        c.local_get(2);
        c.finish_body(&[(1, TY_I32)])
    } else {
        c.finish_body(&[])
    }
}

/// Maps every TIR `Val` to a Wasm local index, plus scratch locals for jumps and overflow checks.
struct LocalLayout {
    val_local: Vec<u32>,
    pc: u32,
    tmp_i32_a: u32,
    tmp_i32_b: u32,
    tmp_i32_c: u32,
    tmp_i64_a: u32,
    tmp_f64_a: u32,
    jump_i32: Vec<u32>,
    jump_i64: Vec<u32>,
    jump_f64: Vec<u32>,
    extra_locals: Vec<(u32, u8)>,
}

impl LocalLayout {
    fn build(f: &Func) -> Self {
        let mut val_local = vec![u32::MAX; f.kinds.len()];
        for (i, &p) in f.params.iter().enumerate() {
            val_local[p.0 as usize] = (i + 1) as u32;
        }
        let mut next = (f.params.len() + 1) as u32;
        let mut extra_locals = Vec::new();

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
        let tmp_i32_c = next;
        next += 1;
        let mut jump_i32 = Vec::with_capacity(max_j32);
        for _ in 0..max_j32 {
            jump_i32.push(next);
            next += 1;
        }
        let total_i32 = i32_vals.len() as u32 + 4 + max_j32 as u32;
        if total_i32 > 0 {
            extra_locals.push((total_i32, TY_I32));
        }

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

        for vi in &f64_vals {
            val_local[*vi] = next;
            next += 1;
        }
        let tmp_f64_a = next;
        next += 1;
        let mut jump_f64 = Vec::with_capacity(max_jf64);
        for _ in 0..max_jf64 {
            jump_f64.push(next);
            next += 1;
        }
        let total_f64 = f64_vals.len() as u32 + 1 + max_jf64 as u32;
        if total_f64 > 0 {
            extra_locals.push((total_f64, TY_F64));
        }

        Self {
            val_local,
            pc,
            tmp_i32_a,
            tmp_i32_b,
            tmp_i32_c,
            tmp_i64_a,
            tmp_f64_a,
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

fn emit_jump_args(c: &mut Code, f: &Func, lay: &LocalLayout, target: &Target) {
    let params = &f.blocks[target.block.0 as usize].params;
    if params.is_empty() {
        return;
    }
    // Check if any arg overlaps with a param of the target block (excluding self-copies).
    let mut needs_temps = false;
    for (i, (&p, &a)) in params.iter().zip(&target.args).enumerate() {
        if p == a {
            continue;
        }
        if target.args[i + 1..].contains(&p) {
            needs_temps = true;
            break;
        }
    }
    if !needs_temps {
        for (&p, &a) in params.iter().zip(&target.args) {
            if p != a {
                c.local_get(lay.loc(a));
                c.local_set(lay.loc(p));
            }
        }
        return;
    }
    let (mut i32_n, mut i64_n, mut f64_n) = (0, 0, 0);
    let mut temps = Vec::with_capacity(params.len());
    for (&p, &a) in params.iter().zip(&target.args) {
        if p == a {
            continue;
        }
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

fn emit_dispatch_jump(c: &mut Code, f: &Func, lay: &LocalLayout, target: &Target, loop_depth: u32) {
    emit_jump_args(c, f, lay, target);
    c.i32_const(target.block.0 as i32);
    c.local_set(lay.pc);
    c.br(loop_depth);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Label {
    Block(usize),
    Loop(usize),
    Anonymous,
}

/// Checks if the CFG has strictly nested loops in block-index order (true for all structured
/// Rift functions). Returns `Some(loop_end)` where `loop_end[h] = Some(tail)` for loop headers.
fn analyze_structured_loops(f: &Func) -> Option<Vec<Option<usize>>> {
    let n = f.blocks.len();
    let mut edges: Vec<(usize, usize)> = Vec::new();
    let mut loop_end: Vec<Option<usize>> = vec![None; n];
    for (u, blk) in f.blocks.iter().enumerate() {
        let mut add = |v: usize| {
            edges.push((u, v));
            if v <= u {
                loop_end[v] = Some(loop_end[v].map_or(u, |cur| cur.max(u)));
            }
        };
        match &blk.end {
            End::Jump(t) => add(t.block.0 as usize),
            End::Branch { then, els, .. } => {
                add(then.block.0 as usize);
                add(els.block.0 as usize);
            }
            End::Entry { checked, proved } => {
                add(checked.block.0 as usize);
                add(proved.block.0 as usize);
            }
            End::Return(_) | End::Stop { .. } => {}
        }
    }
    let loops: Vec<(usize, usize)> = loop_end
        .iter()
        .enumerate()
        .filter_map(|(h, t)| t.map(|tail| (h, tail)))
        .collect();
    // 1. Every pair of loops must be disjoint or strictly nested.
    for (i, &(_h1, t1)) in loops.iter().enumerate() {
        for &(h2, t2) in &loops[i + 1..] {
            // h1 < h2 guaranteed
            if !(t1 < h2 || t2 <= t1) {
                return None;
            }
        }
    }
    // 2. No forward edge from outside a loop may enter strictly inside `(h..=tail]`.
    for &(u, v) in &edges {
        if v > u {
            for &(h, t) in &loops {
                if v > h && v <= t && !(u >= h && u <= t) {
                    return None;
                }
            }
        }
    }
    Some(loop_end)
}

fn find_label_depth(labels: &[Label], want: Label) -> Option<u32> {
    for (depth, &lbl) in labels.iter().rev().enumerate() {
        if lbl == want {
            return Some(depth as u32);
        }
    }
    None
}

fn emit_structured_jump(
    c: &mut Code,
    f: &Func,
    lay: &LocalLayout,
    cur_bi: usize,
    target: &Target,
    labels: &[Label],
    fallthrough: Option<usize>,
) {
    emit_jump_args(c, f, lay, target);
    let dst = target.block.0 as usize;
    if fallthrough == Some(dst) {
        return;
    }
    let want = if dst <= cur_bi {
        Label::Loop(dst)
    } else {
        Label::Block(dst)
    };
    let depth = find_label_depth(labels, want).expect("structured CFG label must exist");
    c.br(depth);
}

/// Emits halfway-away-from-zero `f64_round` for the value in `input_local`, using
/// `scratch_local` to hold `trunc(x)` and leaving the rounded `f64` on the Wasm stack.
/// Matches Rust `f64::round` / native / TIR / C (`f64.nearest` rounds ties to even).
pub(super) fn emit_f64_round_away_from_zero(c: &mut Code, input_local: u32, scratch_local: u32) {
    c.local_get(input_local);
    c.op(OP_F64_TRUNC);
    c.local_set(scratch_local);
    c.local_get(input_local);
    c.local_get(scratch_local);
    c.op(OP_F64_SUB);
    c.op(OP_F64_ABS);
    c.f64_const(0.5);
    c.op(OP_F64_GE);
    c.if_(TY_F64);
    c.local_get(scratch_local);
    c.f64_const(1.0);
    c.local_get(input_local);
    c.op(OP_F64_COPYSIGN);
    c.op(OP_F64_ADD);
    c.op(OP_ELSE);
    c.local_get(scratch_local);
    c.op(OP_END);
}

#[allow(clippy::too_many_arguments)]
fn emit_structured_region(
    c: &mut Code,
    ctx: &EmitCtx<'_>,
    f: &Func,
    lay: &LocalLayout,
    loop_end: &[Option<usize>],
    lo: usize,
    hi: usize,
    is_loop: bool,
    labels: &mut Vec<Label>,
    data: &mut DataPool,
) -> Result<(), String> {
    if is_loop {
        c.loop_(TY_VOID);
        labels.push(Label::Loop(lo));
    }

    // Partition [lo..=hi] into top-level blocks and nested loops.
    let mut items: Vec<(usize, usize, bool)> = Vec::new();
    let mut cur = lo;
    while cur <= hi {
        if !(is_loop && cur == lo)
            && let Some(tail) = loop_end[cur]
        {
            items.push((cur, tail, true));
            cur = tail + 1;
            continue;
        }
        items.push((cur, cur, false));
        cur += 1;
    }

    // Open forward target blocks for items[1..].
    for j in (1..items.len()).rev() {
        c.block(TY_VOID);
        labels.push(Label::Block(items[j].0));
    }

    for j in 0..items.len() {
        if j > 0 {
            c.op(OP_END);
            labels.pop();
        }
        let next_start = items.get(j + 1).map(|it| it.0);
        let (ilo, ihi, iloop) = items[j];
        if iloop {
            emit_structured_region(c, ctx, f, lay, loop_end, ilo, ihi, true, labels, data)?;
        } else {
            let bi = ilo;
            let blk = &f.blocks[bi];
            for inst in &blk.insts {
                emit_inst(c, ctx, f, lay, inst, data)?;
            }
            match &blk.end {
                End::Jump(t) => {
                    emit_structured_jump(c, f, lay, bi, t, labels, next_start);
                }
                End::Entry { checked, proved } => {
                    c.local_get(0);
                    c.if_(TY_VOID);
                    labels.push(Label::Anonymous);
                    emit_structured_jump(c, f, lay, bi, proved, labels, next_start);
                    c.op(OP_ELSE);
                    emit_structured_jump(c, f, lay, bi, checked, labels, next_start);
                    labels.pop();
                    c.op(OP_END);
                }
                End::Branch { cond, then, els } => {
                    let then_dst = then.block.0 as usize;
                    let els_dst = els.block.0 as usize;
                    if next_start == Some(then_dst) && then.args.is_empty() && els.args.is_empty() {
                        // Single `br_if` hot loop pattern!
                        let want = if els_dst <= bi {
                            Label::Loop(els_dst)
                        } else {
                            Label::Block(els_dst)
                        };
                        let depth = find_label_depth(labels, want).unwrap();
                        c.local_get(lay.loc(*cond));
                        c.op(OP_I32_EQZ);
                        c.br_if(depth);
                    } else if next_start == Some(els_dst)
                        && then.args.is_empty()
                        && els.args.is_empty()
                    {
                        let want = if then_dst <= bi {
                            Label::Loop(then_dst)
                        } else {
                            Label::Block(then_dst)
                        };
                        let depth = find_label_depth(labels, want).unwrap();
                        c.local_get(lay.loc(*cond));
                        c.br_if(depth);
                    } else if next_start == Some(then_dst) && then.args.is_empty() {
                        c.local_get(lay.loc(*cond));
                        c.op(OP_I32_EQZ);
                        c.if_(TY_VOID);
                        labels.push(Label::Anonymous);
                        emit_structured_jump(c, f, lay, bi, els, labels, None);
                        labels.pop();
                        c.op(OP_END);
                    } else if next_start == Some(els_dst) && els.args.is_empty() {
                        c.local_get(lay.loc(*cond));
                        c.if_(TY_VOID);
                        labels.push(Label::Anonymous);
                        emit_structured_jump(c, f, lay, bi, then, labels, None);
                        labels.pop();
                        c.op(OP_END);
                    } else {
                        c.local_get(lay.loc(*cond));
                        c.if_(TY_VOID);
                        labels.push(Label::Anonymous);
                        emit_structured_jump(c, f, lay, bi, then, labels, next_start);
                        c.op(OP_ELSE);
                        emit_structured_jump(c, f, lay, bi, els, labels, next_start);
                        labels.pop();
                        c.op(OP_END);
                    }
                }
                End::Return(v) => {
                    c.local_get(lay.loc(*v));
                    c.op(OP_RETURN);
                }
                End::Stop { .. } => c.op(OP_UNREACHABLE),
            }
        }
    }

    if is_loop {
        c.op(OP_END);
        labels.pop();
    }
    Ok(())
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

fn push_val_boxed(c: &mut Code, f: &Func, lay: &LocalLayout, helpers: &Helpers, v: Val) {
    if f.kind(v) == Kind::Value {
        c.local_get(lay.loc(v));
    } else {
        push_number_boxed(c, f, lay, helpers, v);
    }
}

/// Pushes the box of a number, a `Bool`, or a `Unit`.
fn push_number_boxed(c: &mut Code, f: &Func, lay: &LocalLayout, helpers: &Helpers, v: Val) {
    if f.kind(v) == Kind::F64 {
        c.local_get(lay.loc(v));
        c.call(helpers.box_f64);
    } else {
        push_val_as_i64(c, f, lay, v);
        c.call(helpers.box_i64);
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

fn emit_inline_dup(c: &mut Code, lay: &LocalLayout, src_local: u32) {
    // Leaves `src_local` unchanged on stack after incrementing rc if > 0.
    c.local_get(src_local);
    c.if_(TY_VOID);
    c.local_get(src_local);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(lay.tmp_i32_c);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(src_local);
    c.local_get(lay.tmp_i32_c);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_END);
    c.op(OP_END);
}

fn emit_inline_drop(c: &mut Code, lay: &LocalLayout, src_local: u32, drop_idx: u32) {
    c.local_get(src_local);
    c.if_(TY_VOID);
    c.local_get(src_local);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(lay.tmp_i32_c);
    c.i32_const(1);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(src_local);
    c.local_get(lay.tmp_i32_c);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_ELSE);
    c.local_get(lay.tmp_i32_c);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(src_local);
    c.call(drop_idx);
    c.op(OP_END);
    c.op(OP_END);
    c.op(OP_END);
}

fn compile_func(ctx: &EmitCtx<'_>, f: &Func, data: &mut DataPool) -> Result<Vec<u8>, String> {
    let lay = LocalLayout::build(f);
    let mut c = Code::new();
    let n = f.blocks.len();

    if n == 1 {
        for inst in &f.blocks[0].insts {
            emit_inst(&mut c, ctx, f, &lay, inst, data)?;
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

    if let Some(loop_end) = analyze_structured_loops(f) {
        let mut labels = Vec::new();
        emit_structured_region(
            &mut c,
            ctx,
            f,
            &lay,
            &loop_end,
            0,
            n - 1,
            false,
            &mut labels,
            data,
        )?;
        c.op(OP_UNREACHABLE);
        return Ok(c.finish_body(&lay.extra_locals));
    }

    // Fallback general CFG dispatcher for any irreducible CFG.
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
    push_uleb(&mut c.buf, 0);

    for (bi, blk) in f.blocks.iter().enumerate() {
        c.op(OP_END);
        let loop_depth = (n - 1 - bi) as u32;
        for inst in &blk.insts {
            emit_inst(&mut c, ctx, f, &lay, inst, data)?;
        }
        match &blk.end {
            End::Entry { checked, proved } => {
                c.local_get(0);
                c.if_(TY_VOID);
                emit_dispatch_jump(&mut c, f, &lay, proved, loop_depth + 1);
                c.op(OP_ELSE);
                emit_dispatch_jump(&mut c, f, &lay, checked, loop_depth + 1);
                c.op(OP_END);
            }
            End::Jump(t) => emit_dispatch_jump(&mut c, f, &lay, t, loop_depth),
            End::Branch { cond, then, els } => {
                c.local_get(lay.loc(*cond));
                c.if_(TY_VOID);
                emit_dispatch_jump(&mut c, f, &lay, then, loop_depth + 1);
                c.op(OP_ELSE);
                emit_dispatch_jump(&mut c, f, &lay, els, loop_depth + 1);
                c.op(OP_END);
            }
            End::Return(v) => {
                c.local_get(lay.loc(*v));
                c.op(OP_RETURN);
            }
            End::Stop { .. } => c.op(OP_UNREACHABLE),
        }
    }
    c.op(OP_END);
    c.op(OP_UNREACHABLE);
    Ok(c.finish_body(&lay.extra_locals))
}

fn emit_inst(
    c: &mut Code,
    ctx: &EmitCtx<'_>,
    f: &Func,
    lay: &LocalLayout,
    inst: &tir::Inst,
    data: &mut DataPool,
) -> Result<(), String> {
    let helpers = ctx.helpers;
    let dst = inst.dst;
    match &inst.op {
        Op::Step | Op::Enter(_) | Op::Leave(_) | Op::ErrMade { .. } | Op::ErrPassed { .. } => {}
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
                Value::Bytes(b) => {
                    let addr = data.intern_bytes(b.as_slice());
                    c.i32_const(addr);
                    c.local_set(lay.loc(d));
                }
                Value::Unit => {
                    c.i32_const(0);
                    c.local_set(lay.loc(d));
                }
                Value::Int(n) => {
                    c.i64_const(*n);
                    c.call(helpers.box_i64);
                    c.local_set(lay.loc(d));
                }
                Value::Bool(b) => {
                    c.i64_const(i64::from(*b));
                    c.call(helpers.box_i64);
                    c.local_set(lay.loc(d));
                }
                Value::F64(x) => {
                    c.f64_const(*x);
                    c.call(helpers.box_f64);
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
        Op::CompareValue { rel, a, b } => {
            c.local_get(lay.loc(*a));
            c.local_get(lay.loc(*b));
            c.call(helpers.val_eq.expect("val_eq helper emitted"));
            if *rel == Rel::Ne {
                c.op(OP_I32_EQZ);
            }
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Not { a } => {
            c.local_get(lay.loc(*a));
            c.op(OP_I32_EQZ);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Box { a } => {
            push_number_boxed(c, f, lay, helpers, *a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Unbox { a, kind } => {
            let la = lay.loc(*a);
            c.local_get(la);
            c.load(OP_I64_LOAD, 3, 8);
            pop_i64_as_kind(c, *kind);
            c.local_set(lay.loc(dst.unwrap()));
            emit_inline_drop(c, lay, la, helpers.drop);
        }
        Op::Call {
            func, args, proved, ..
        } => {
            c.i32_const(i32::from(*proved));
            for &a in args {
                c.local_get(lay.loc(a));
            }
            c.call(ctx.fn_indices[func]);
            if let Some(d) = dst {
                c.local_set(lay.loc(d));
            } else {
                c.op(OP_DROP);
            }
        }
        Op::Spawn { func, args, .. } => {
            // Single-threaded deterministic task lowering for Wasm 1.0:
            // Defer execution until first `wait` (or FIFO drain when the entry returns),
            // so a failing task never traps the spawning caller before `wait`, while
            // unawaited tasks still run before program exit.
            // TAG_TASK layout:
            //   [+0: rc=1][+4: tag=TAG_TASK][+8: state (0=pending, 1=done)]
            //   [+12: boxed_result_ptr][+16: table_idx][+20: n_args]
            //   [+24: next_task][+28: pad][+32: borrow_mask: i64][+40..: boxed args]
            let tidx = ctx.boxed_targets[&BoxedTarget::Func(*func)];
            let n = args.len() as i32;
            let mut borrow_mask: u64 = 0;
            if let Some(callee) = ctx.funcs.get(func) {
                for (i, &av) in args.iter().enumerate() {
                    if i < 64 && f.kind(av) == Kind::Value && (callee.borrows.0 & (1u64 << i)) != 0
                    {
                        borrow_mask |= 1u64 << i;
                    }
                }
            }
            c.i32_const(40 + n * 4);
            c.call(helpers.alloc);
            c.local_tee(lay.tmp_i32_a);
            c.i32_const(if dst.is_some() { 2 } else { 1 });
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(TAG_TASK);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, 12);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(tidx);
            c.store(OP_I32_STORE, 2, 16);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(n);
            c.store(OP_I32_STORE, 2, 20);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, 24);
            c.local_get(lay.tmp_i32_a);
            c.i64_const(borrow_mask as i64);
            c.store(OP_I64_STORE, 3, 32);
            for (i, &av) in args.iter().enumerate() {
                c.local_get(lay.tmp_i32_a);
                push_val_boxed(c, f, lay, helpers, av);
                c.store(OP_I32_STORE, 2, 40 + (i as u32) * 4);
            }
            // Append to FIFO pending queue (`SCRATCH_TASK_HEAD` / `SCRATCH_TASK_TAIL`).
            c.i32_const(SCRATCH_TASK_TAIL);
            c.load(OP_I32_LOAD, 2, 0);
            c.local_tee(lay.tmp_i32_b);
            c.if_(TY_VOID);
            c.local_get(lay.tmp_i32_b);
            c.local_get(lay.tmp_i32_a);
            c.store(OP_I32_STORE, 2, 24);
            c.op(OP_ELSE);
            c.i32_const(SCRATCH_TASK_HEAD);
            c.local_get(lay.tmp_i32_a);
            c.store(OP_I32_STORE, 2, 0);
            c.op(OP_END);
            c.i32_const(SCRATCH_TASK_TAIL);
            c.local_get(lay.tmp_i32_a);
            c.store(OP_I32_STORE, 2, 0);

            if let Some(d) = dst {
                c.local_get(lay.tmp_i32_a);
                c.local_set(lay.loc(d));
            }
        }
        Op::Wait { task } => {
            c.local_get(lay.loc(*task));
            c.call(ctx.task_run.expect("task_run helper"));
            if let Some(d) = dst {
                let dk = f.kind(d);
                c.local_get(lay.loc(*task));
                c.load(OP_I32_LOAD, 2, 12);
                if dk == Kind::Value {
                    c.local_set(lay.loc(d));
                    emit_inline_dup(c, lay, lay.loc(d));
                } else {
                    c.load(OP_I64_LOAD, 3, 8);
                    pop_i64_as_kind(c, dk);
                    c.local_set(lay.loc(d));
                }
            }
        }
        Op::CallLambda { index, args, .. } => {
            c.i32_const(0);
            for &a in args {
                c.local_get(lay.loc(a));
            }
            c.call(ctx.lam_indices[&(ctx.owner, *index)]);
            if let Some(d) = dst {
                c.local_set(lay.loc(d));
            } else {
                c.op(OP_DROP);
            }
        }
        Op::MakeClosure { index, captures } => {
            let tidx = ctx.boxed_targets[&BoxedTarget::Lambda(ctx.owner, *index)];
            let n = captures.len() as i32;
            c.i32_const(16 + n * 4);
            c.call(helpers.alloc);
            c.local_tee(lay.tmp_i32_a);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(TAG_CLOSURE);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(tidx);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(n);
            c.store(OP_I32_STORE, 2, 12);
            for (i, &cv) in captures.iter().enumerate() {
                c.local_get(lay.tmp_i32_a);
                push_val_boxed(c, f, lay, helpers, cv);
                c.store(OP_I32_STORE, 2, 16 + (i as u32) * 4);
            }
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::FuncRef(sym) => {
            let tidx = ctx.boxed_targets[&BoxedTarget::Func(*sym)];
            c.i32_const(16);
            c.call(helpers.alloc);
            c.local_tee(lay.tmp_i32_a);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(TAG_CLOSURE);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(tidx);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, 12);
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::CallValue { f: fv, args, .. } => {
            // Save call_sp (global 1), write boxed args on stack, call_indirect, restore call_sp.
            let bytes = (args.len() as i32) * 4;
            c.global_get(1);
            c.local_set(lay.tmp_i32_a); // old sp
            if bytes > 0 {
                c.local_get(lay.tmp_i32_a);
                c.i32_const(bytes);
                c.op(OP_I32_ADD);
                c.global_set(1);
                for (i, &av) in args.iter().enumerate() {
                    c.local_get(lay.tmp_i32_a);
                    push_val_boxed(c, f, lay, helpers, av);
                    c.store(OP_I32_STORE, 2, (i as u32) * 4);
                }
            }
            // caps_ptr = fv + 16, args_ptr = old sp, table_idx = load(fv + 8)
            c.local_get(lay.loc(*fv));
            c.i32_const(16);
            c.op(OP_I32_ADD);
            c.local_get(lay.tmp_i32_a);
            c.local_get(lay.loc(*fv));
            c.load(OP_I32_LOAD, 2, 8);
            c.call_indirect(ctx.boxed_fn_ty.expect("boxed fn type"));
            if bytes > 0 {
                c.local_get(lay.tmp_i32_a);
                c.global_set(1);
            }
            if let Some(d) = dst {
                c.local_set(lay.loc(d));
            } else {
                c.call(helpers.drop);
            }
            emit_inline_drop(c, lay, lay.loc(*fv), helpers.drop);
        }
        Op::CallBuiltin { builtin, args } => {
            let d = lay.loc(dst.unwrap());
            let a0 = lay.loc(args[0]);
            match builtin {
                Builtin::F64Round => {
                    emit_f64_round_away_from_zero(c, a0, lay.tmp_f64_a);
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
        Op::CallExtern {
            builtin: Some(vm::Builtin::ListPart),
            args,
            ..
        } => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.dup);
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.list_slice.expect("list_slice"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::CallExtern {
            func, args, types, ..
        } => {
            emit_call_extern(c, ctx, f, lay, *func, args, types, dst, data)?;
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
                c.i32_const(LK_EMPTY);
                c.i32_const(0);
                c.call(helpers.list_alloc);
                c.local_set(d);
            } else {
                let k0 = f.kind(items[0]);
                let ek = list_kind_of(k0);
                let es = list_elem_size(k0);
                c.i32_const(ek);
                c.i32_const(n);
                c.call(helpers.list_alloc);
                c.local_tee(lay.tmp_i32_a);
                c.i32_const(n);
                c.store(OP_I32_STORE, 2, 8);
                c.local_get(lay.tmp_i32_a);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_set(lay.tmp_i32_b);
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
        // A `Bytes` has a list's header, so its length is at the same place.
        Op::ListLen { list } | Op::BytesLen { bytes: list } => {
            c.local_get(lay.loc(*list));
            c.load(OP_I32_LOAD, 2, 8);
            c.op(OP_I64_EXTEND_I32_S);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::ListGet { list, index } => {
            let d = dst.unwrap();
            let dk = f.kind(d);
            let ek = list_kind_of(dk);
            let es = list_elem_size(dk);
            let ll = lay.loc(*list);
            emit_list_bounds_check(c, lay, *list, *index);
            // Fast path: flat list of expected kind; slow path: LK_VAL (from generic list_map).
            c.local_get(ll);
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(ek);
            c.op(OP_I32_EQ);
            c.if_(wasm_ty(dk));
            {
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.tmp_i32_a);
                match es {
                    1 => {}
                    4 => {
                        c.i32_const(2);
                        c.op(OP_I32_SHL);
                    }
                    8 => {
                        c.i32_const(3);
                        c.op(OP_I32_SHL);
                    }
                    _ => unreachable!(),
                }
                c.op(OP_I32_ADD);
                match es {
                    1 => c.load(OP_I32_LOAD8_U, 0, 0),
                    4 => c.load(OP_I32_LOAD, 2, 0),
                    8 => match dk {
                        Kind::F64 => c.load(OP_F64_LOAD, 3, 0),
                        _ => c.load(OP_I64_LOAD, 3, 0),
                    },
                    _ => unreachable!(),
                }
            }
            c.op(OP_ELSE);
            {
                // Unbox from LK_VAL
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.tmp_i32_a);
                c.i32_const(2);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.load(OP_I32_LOAD, 2, 0);
                c.load(OP_I64_LOAD, 3, 8);
                pop_i64_as_kind(c, dk);
            }
            c.op(OP_END);
            c.local_set(lay.loc(d));
        }
        Op::Index { list, index } => {
            let d = dst.unwrap();
            let ll = lay.loc(*list);
            emit_list_bounds_check(c, lay, *list, *index);
            c.local_get(ll);
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(LK_VAL);
            c.op(OP_I32_EQ);
            c.if_(TY_I32);
            {
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.tmp_i32_a);
                c.i32_const(2);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.load(OP_I32_LOAD, 2, 0);
                c.local_set(lay.tmp_i32_b);
                emit_inline_dup(c, lay, lay.tmp_i32_b);
                c.local_get(lay.tmp_i32_b);
            }
            c.op(OP_ELSE);
            {
                c.local_get(ll);
                c.local_get(lay.tmp_i32_a);
                c.call(helpers.list_get_boxed);
            }
            c.op(OP_END);
            c.local_set(lay.loc(d));
        }
        Op::ListSet { list, index, value } => {
            let vk = f.kind(*value);
            let ek = list_kind_of(vk);
            let es = list_elem_size(vk);
            let ll = lay.loc(*list);
            emit_list_bounds_check(c, lay, *list, *index);
            // Inline COW check: only call list_unique when rc > 1.
            c.local_get(ll);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_GT_S);
            c.if_(TY_I32);
            c.local_get(ll);
            c.i32_const(ek);
            c.call(helpers.list_unique);
            c.op(OP_ELSE);
            c.local_get(ll);
            c.op(OP_END);
            c.local_tee(lay.tmp_i32_b);
            // Fast path: list elem_kind == expected kind
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(ek);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            {
                c.local_get(lay.tmp_i32_b);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.tmp_i32_a);
                match es {
                    1 => {}
                    4 => {
                        c.i32_const(2);
                        c.op(OP_I32_SHL);
                    }
                    8 => {
                        c.i32_const(3);
                        c.op(OP_I32_SHL);
                    }
                    _ => unreachable!(),
                }
                c.op(OP_I32_ADD);
                if ek == LK_VAL {
                    c.local_tee(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD, 2, 0);
                    c.call(helpers.drop);
                    c.local_get(lay.tmp_i32_a);
                }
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
            }
            c.op(OP_ELSE);
            {
                // Cross-kind slow path (flat list mutated by generic function or vice versa).
                c.local_get(lay.tmp_i32_b);
                c.local_get(lay.tmp_i32_a);
                push_val_boxed(c, f, lay, helpers, *value);
                c.call(helpers.list_set_boxed);
                c.local_set(lay.tmp_i32_b);
            }
            c.op(OP_END);
            c.local_get(lay.tmp_i32_b);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::ListPush { list, value } => {
            let vk = f.kind(*value);
            let ek = list_kind_of(vk);
            let es = list_elem_size(vk);
            let ll = lay.loc(*list);
            // Inline fast path: list != 0 && rc <= 1 && ek == expected && len < cap
            c.local_get(ll);
            c.i32_const(0);
            c.op(OP_I32_NE);
            c.if_(TY_I32);
            {
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 0);
                c.i32_const(1);
                c.op(OP_I32_LE_S);
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 16);
                c.i32_const(ek);
                c.op(OP_I32_EQ);
                c.op(OP_I32_AND);
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 8);
                c.local_tee(lay.tmp_i32_b);
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 12);
                c.op(OP_I32_LT_S);
                c.op(OP_I32_AND);
            }
            c.op(OP_ELSE);
            c.i32_const(0);
            c.op(OP_END);

            c.if_(TY_I32);
            {
                // Zero-call inline push!
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.tmp_i32_b);
                match es {
                    1 => {}
                    4 => {
                        c.i32_const(2);
                        c.op(OP_I32_SHL);
                    }
                    8 => {
                        c.i32_const(3);
                        c.op(OP_I32_SHL);
                    }
                    _ => unreachable!(),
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
                c.local_get(ll);
                c.local_get(lay.tmp_i32_b);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.store(OP_I32_STORE, 2, 8);
                c.local_get(ll);
            }
            c.op(OP_ELSE);
            {
                // Cold path: make unique, grow, and push (handling cross-kind if needed).
                c.local_get(ll);
                c.i32_const(ek);
                c.call(helpers.list_unique);
                c.local_tee(lay.tmp_i32_a);
                c.load(OP_I32_LOAD, 2, 16);
                c.i32_const(ek);
                c.op(OP_I32_EQ);
                c.if_(TY_I32);
                {
                    c.local_get(lay.tmp_i32_a);
                    c.call(helpers.list_grow);
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD, 2, 8);
                    c.local_set(lay.tmp_i32_b);
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD, 2, 20);
                    c.local_get(lay.tmp_i32_b);
                    match es {
                        1 => {}
                        4 => {
                            c.i32_const(2);
                            c.op(OP_I32_SHL);
                        }
                        8 => {
                            c.i32_const(3);
                            c.op(OP_I32_SHL);
                        }
                        _ => unreachable!(),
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
                    c.local_get(lay.tmp_i32_a);
                    c.local_get(lay.tmp_i32_b);
                    c.i32_const(1);
                    c.op(OP_I32_ADD);
                    c.store(OP_I32_STORE, 2, 8);
                    c.local_get(lay.tmp_i32_a);
                }
                c.op(OP_ELSE);
                {
                    c.local_get(lay.tmp_i32_a);
                    push_val_boxed(c, f, lay, helpers, *value);
                    c.call(helpers.list_push_boxed);
                }
                c.op(OP_END);
            }
            c.op(OP_END);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::ListTakeAt { list, index } => {
            let ll = lay.loc(*list);
            emit_list_bounds_check(c, lay, *list, *index);
            c.local_get(ll);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_GT_S);
            c.if_(TY_VOID);
            c.local_get(ll);
            c.i32_const(LK_VAL);
            c.call(helpers.list_unique);
            c.local_set(ll);
            c.op(OP_END);
            c.local_get(ll);
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(LK_VAL);
            c.op(OP_I32_EQ);
            c.if_(TY_I32);
            {
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.tmp_i32_a);
                c.i32_const(2);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.local_tee(lay.tmp_i32_b);
                c.load(OP_I32_LOAD, 2, 0);
                c.local_get(lay.tmp_i32_b);
                c.i32_const(0);
                c.store(OP_I32_STORE, 2, 0);
            }
            c.op(OP_ELSE);
            {
                c.local_get(ll);
                c.local_get(lay.tmp_i32_a);
                c.call(helpers.list_get_boxed);
            }
            c.op(OP_END);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::ListPutAt { list, index, value } => {
            let ll = lay.loc(*list);
            c.local_get(ll);
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(LK_VAL);
            c.op(OP_I32_EQ);
            c.if_(TY_I32);
            {
                c.local_get(ll);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.loc(*index));
                c.op(OP_I32_WRAP_I64);
                c.i32_const(2);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.local_tee(lay.tmp_i32_a);
                c.load(OP_I32_LOAD, 2, 0);
                c.call(helpers.drop);
                c.local_get(lay.tmp_i32_a);
                c.local_get(lay.loc(*value));
                c.store(OP_I32_STORE, 2, 0);
                c.local_get(ll);
            }
            c.op(OP_ELSE);
            {
                c.local_get(ll);
                c.local_get(lay.loc(*index));
                c.op(OP_I32_WRAP_I64);
                c.local_get(lay.loc(*value));
                c.call(helpers.list_set_boxed);
            }
            c.op(OP_END);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::BytesGet { bytes, index } => {
            let lb = lay.loc(*bytes);
            emit_list_bounds_check(c, lay, *bytes, *index);
            c.local_get(lb);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(lay.tmp_i32_a);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::BytesRead {
            bytes,
            at,
            width,
            big,
        } => {
            let lb = lay.loc(*bytes);
            let w = width.bytes() as i64;
            // Overflow-safe bounds check: len < w || (at as u64) > ((len - w) as u64).
            // Since len >= 0 and w > 0, len >= w implies len - w >= 0, and any negative `at`
            // becomes >= 2^63 when compared unsigned.
            c.local_get(lb);
            c.load(OP_I32_LOAD, 2, 8);
            c.i32_const(w as i32);
            c.op(OP_I32_LT_S);
            c.local_get(lay.loc(*at));
            c.local_get(lb);
            c.load(OP_I32_LOAD, 2, 8);
            c.i32_const(w as i32);
            c.op(OP_I32_SUB);
            c.op(OP_I64_EXTEND_I32_S);
            c.op(OP_I64_GT_U);
            c.op(OP_I32_OR);
            c.if_(TY_VOID);
            c.op(OP_UNREACHABLE);
            c.op(OP_END);
            // ptr = data + (at as i32)
            c.local_get(lb);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(lay.loc(*at));
            c.op(OP_I32_WRAP_I64);
            c.op(OP_I32_ADD);
            c.local_set(lay.tmp_i32_a);
            match (width, big) {
                (Width::U16, false) => {
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD8_U, 0, 0);
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD8_U, 0, 1);
                    c.i32_const(8);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_OR);
                    c.op(OP_I64_EXTEND_I32_U);
                }
                (Width::U16, true) => {
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD8_U, 0, 0);
                    c.i32_const(8);
                    c.op(OP_I32_SHL);
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD8_U, 0, 1);
                    c.op(OP_I32_OR);
                    c.op(OP_I64_EXTEND_I32_U);
                }
                (Width::U32, false) => {
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD, 0, 0);
                }
                (Width::U32, true) => {
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD8_U, 0, 0);
                    c.i32_const(24);
                    c.op(OP_I32_SHL);
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD8_U, 0, 1);
                    c.i32_const(16);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_OR);
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD8_U, 0, 2);
                    c.i32_const(8);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_OR);
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD8_U, 0, 3);
                    c.op(OP_I32_OR);
                }
                (Width::U64, false) => {
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I64_LOAD, 0, 0);
                }
                (Width::U64, true) => {
                    for i in 0u32..8 {
                        c.local_get(lay.tmp_i32_a);
                        c.load(OP_I32_LOAD8_U, 0, i);
                        c.op(OP_I64_EXTEND_I32_U);
                        let sh = (7 - i) * 8;
                        if sh > 0 {
                            c.i64_const(i64::from(sh));
                            c.op(OP_I64_SHL);
                        }
                        if i > 0 {
                            c.op(OP_I64_OR);
                        }
                    }
                }
            }
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::BytesPush { bytes, byte } => {
            let lb = lay.loc(*bytes);
            // Inline fast path: rc <= 1 && len < cap
            c.local_get(lb);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_LE_S);
            c.local_get(lb);
            c.load(OP_I32_LOAD, 2, 8);
            c.local_tee(lay.tmp_i32_b);
            c.local_get(lb);
            c.load(OP_I32_LOAD, 2, 12);
            c.op(OP_I32_LT_S);
            c.op(OP_I32_AND);
            c.if_(TY_I32);
            {
                c.local_get(lb);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.tmp_i32_b);
                c.op(OP_I32_ADD);
                c.local_get(lay.loc(*byte));
                c.store(OP_I32_STORE8, 0, 0);
                c.local_get(lb);
                c.local_get(lay.tmp_i32_b);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.store(OP_I32_STORE, 2, 8);
                c.local_get(lb);
            }
            c.op(OP_ELSE);
            {
                c.local_get(lb);
                c.call(helpers.bytes_unique.expect("bytes_unique"));
                c.local_tee(lay.tmp_i32_a);
                c.i32_const(1);
                c.call(helpers.bytes_reserve.expect("bytes_reserve"));
                c.local_get(lay.tmp_i32_a);
                c.load(OP_I32_LOAD, 2, 8);
                c.local_set(lay.tmp_i32_b);
                c.local_get(lay.tmp_i32_a);
                c.load(OP_I32_LOAD, 2, 20);
                c.local_get(lay.tmp_i32_b);
                c.op(OP_I32_ADD);
                c.local_get(lay.loc(*byte));
                c.store(OP_I32_STORE8, 0, 0);
                c.local_get(lay.tmp_i32_a);
                c.local_get(lay.tmp_i32_b);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.store(OP_I32_STORE, 2, 8);
                c.local_get(lay.tmp_i32_a);
            }
            c.op(OP_END);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::MapTakeAt { map, key, default } => {
            c.local_get(lay.loc(*map));
            push_val_boxed(c, f, lay, helpers, *key);
            if f.kind(*key) != Kind::Value {
                c.local_tee(lay.tmp_i32_a);
            }
            push_val_boxed(c, f, lay, helpers, *default);
            c.call(helpers.map_take_at.expect("map_take_at"));
            let d = dst.unwrap();
            if f.kind(d) != Kind::Value {
                c.local_tee(lay.tmp_i32_b);
                c.load(OP_I64_LOAD, 3, 8);
                pop_i64_as_kind(c, f.kind(d));
                c.local_set(lay.loc(d));
                c.local_get(lay.tmp_i32_b);
                c.call(helpers.drop);
            } else {
                c.local_set(lay.loc(d));
            }
            if f.kind(*key) != Kind::Value {
                c.local_get(lay.tmp_i32_a);
                c.call(helpers.drop);
            }
        }
        Op::MapPutAt { map, key, value } => {
            c.local_get(lay.loc(*map));
            push_val_boxed(c, f, lay, helpers, *key);
            push_val_boxed(c, f, lay, helpers, *value);
            c.call(helpers.map_put_at.expect("map_put_at"));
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
            c.local_set(lay.tmp_i32_a);
            emit_inline_dup(c, lay, lay.tmp_i32_a);
            c.local_get(lay.tmp_i32_a);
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
            let lr = lay.loc(*record);
            let ld = lay.loc(dst.unwrap());
            c.local_get(lr);
            c.load(OP_I32_LOAD, 2, off);
            c.local_set(ld);
            c.local_get(lr);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_LE_S);
            c.if_(TY_VOID);
            c.local_get(lr);
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, off);
            c.op(OP_ELSE);
            emit_inline_dup(c, lay, ld);
            c.op(OP_END);
        }
        Op::UpdateRecord {
            base,
            values,
            positions,
        } => {
            let lb = lay.loc(*base);
            // Inline rc <= 1 check so unshared updates make zero function calls.
            c.local_get(lb);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_GT_S);
            c.if_(TY_I32);
            c.local_get(lb);
            c.call(helpers.record_unique);
            c.op(OP_ELSE);
            c.local_get(lb);
            c.op(OP_END);
            c.local_set(lay.tmp_i32_a);
            for (&val, &pos) in values.iter().zip(positions.iter()) {
                let off = 16 + u32::from(pos) * 4;
                if f.kind(val) == Kind::Value {
                    c.local_get(lay.tmp_i32_a);
                    c.load(OP_I32_LOAD, 2, off);
                    c.call(helpers.drop);
                    c.local_get(lay.tmp_i32_a);
                    c.local_get(lay.loc(val));
                    c.store(OP_I32_STORE, 2, off);
                } else {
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
                            c.local_get(lay.tmp_i32_b);
                            c.call(helpers.drop);
                            c.local_get(lay.tmp_i32_a);
                            push_number_boxed(c, f, lay, helpers, val);
                            c.store(OP_I32_STORE, 2, off);
                        }
                        c.op(OP_END);
                    }
                    c.op(OP_ELSE);
                    {
                        c.local_get(lay.tmp_i32_a);
                        push_number_boxed(c, f, lay, helpers, val);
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
            c.local_set(lay.tmp_i32_a);
            emit_inline_dup(c, lay, lay.tmp_i32_a);
            c.local_get(lay.tmp_i32_a);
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
                Part::Entry(_) => unreachable!("only machine code reads an entry"),
                Part::Element(idx) => {
                    let lh = lay.loc(*holder);
                    emit_list_bounds_check(c, lay, *holder, *idx);
                    c.local_get(lh);
                    c.load(OP_I32_LOAD, 2, 16);
                    c.i32_const(LK_VAL);
                    c.op(OP_I32_EQ);
                    c.if_(TY_I32);
                    {
                        c.local_get(lh);
                        c.load(OP_I32_LOAD, 2, 20);
                        c.local_get(lay.tmp_i32_a);
                        c.i32_const(2);
                        c.op(OP_I32_SHL);
                        c.op(OP_I32_ADD);
                        c.load(OP_I32_LOAD, 2, 0);
                    }
                    c.op(OP_ELSE);
                    {
                        c.local_get(lh);
                        c.local_get(lay.tmp_i32_a);
                        c.call(helpers.list_get_boxed);
                    }
                    c.op(OP_END);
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
            let la = lay.loc(*a);
            emit_inline_dup(c, lay, la);
            c.local_get(la);
            c.local_set(lay.loc(dst.unwrap()));
        }
        Op::Drop { a } => {
            emit_inline_drop(c, lay, lay.loc(*a), helpers.drop);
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

#[allow(clippy::too_many_arguments)]
fn emit_call_extern(
    c: &mut Code,
    ctx: &EmitCtx<'_>,
    f: &Func,
    lay: &LocalLayout,
    func: SymbolId,
    args: &[Val],
    types: &[Ty],
    dst: Option<Val>,
    data: &mut DataPool,
) -> Result<(), String> {
    if let Some(&import) = ctx.c_functions.get(&func) {
        emit_c_call(c, ctx, f, lay, import, args, dst);
        return Ok(());
    }
    let helpers = ctx.helpers;
    let name = ctx.ws.headers[func as usize]
        .as_ref()
        .map_or("?", |h| &*h.name);
    match name {
        "print" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.print.expect("print helper emitted"));
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            if let Some(d) = dst {
                c.i32_const(0);
                c.local_set(lay.loc(d));
            }
        }
        "print_raw" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.print_raw.expect("print_raw helper emitted"));
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            if let Some(d) = dst {
                c.i32_const(0);
                c.local_set(lay.loc(d));
            }
        }
        "eprint" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.eprint.expect("eprint helper emitted"));
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            if let Some(d) = dst {
                c.i32_const(0);
                c.local_set(lay.loc(d));
            }
        }
        "program_args" => {
            c.call(helpers.program_args.expect("program_args helper emitted"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "now_ms" => {
            c.call(helpers.now_ms.expect("now_ms helper emitted"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "random_below" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.random_below.expect("random_below helper emitted"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "set_exit_status" => {
            c.local_get(lay.loc(args[0]));
            c.call(
                helpers
                    .set_exit_status
                    .expect("set_exit_status helper emitted"),
            );
            if let Some(d) = dst {
                c.i32_const(0);
                c.local_set(lay.loc(d));
            }
        }
        "file_write_bytes" | "file_write" | "file_append" | "file_append_bytes" | "file_read"
        | "file_read_bytes" | "file_remove" | "dir_list" | "dir_create" => {
            for &a in args {
                if f.kind(a) == Kind::Value {
                    emit_inline_drop(c, lay, lay.loc(a), helpers.drop);
                }
            }
            // Return Result.Err("fs unsupported in wasm") (tag 1, 1 field).
            let msg = data.intern_text("fs unsupported in wasm");
            c.i32_const(20);
            c.call(helpers.alloc);
            c.local_tee(lay.tmp_i32_a);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(TAG_VARIANT);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 12);
            c.local_get(lay.tmp_i32_a);
            c.i32_const(msg);
            c.store(OP_I32_STORE, 2, 16);
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        // `f"..."` calls these for a narrow integer.
        "int_of_u8" | "int_of_u32" | "int_of_i32" => {
            c.local_get(lay.loc(args[0]));
            c.op(if name == "int_of_i32" {
                OP_I64_EXTEND_I32_S
            } else {
                OP_I64_EXTEND_I32_U
            });
            c.local_set(lay.loc(dst.unwrap()));
        }
        "int_of_text" | "int_of_bytes" => {
            let text = name == "int_of_text";
            c.local_get(lay.loc(args[0]));
            if text {
                c.i32_const(12);
                c.op(OP_I32_ADD);
            } else {
                c.load(OP_I32_LOAD, 2, 20);
            }
            c.local_get(lay.loc(args[0]));
            c.load(OP_I32_LOAD, 2, 8);
            c.i32_const(i32::from(text));
            c.call(helpers.parse_int.expect("decimal parser"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "int_add_checked" | "int_sub_checked" | "int_mul_checked" | "int_div_checked"
        | "int_rem_checked" => {
            let op = match name {
                "int_add_checked" => Arith::Add,
                "int_sub_checked" => Arith::Sub,
                "int_mul_checked" => Arith::Mul,
                "int_div_checked" => Arith::Div,
                "int_rem_checked" => Arith::Rem,
                _ => unreachable!(),
            };
            integer::emit_checked(c, lay, helpers, op, lay.loc(args[0]), lay.loc(args[1]));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_of_int" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_of_int.expect("text_of_int"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_of_f64_fixed" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.text_of_f64_fixed.expect("text_of_f64_fixed"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_of_f64" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_of_f64.expect("text_of_f64"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "json_text" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.json_text.expect("json_text"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "json_parse" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.json_parse.expect("json_parse"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_length" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_length.expect("text_length"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_slice" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.text_slice.expect("text_slice"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_join" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.text_join.expect("text_join"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_contains" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.text_contains.expect("text_contains"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_starts_with" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.text_starts_with.expect("text_starts_with"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_ends_with" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.text_ends_with.expect("text_ends_with"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_upper" | "text_lower" => {
            c.local_get(lay.loc(args[0]));
            c.i32_const(i32::from(name == "text_upper"));
            c.call(helpers.text_unicode_case.expect("text_unicode_case"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_upper_ascii" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_upper_ascii.expect("text_upper_ascii"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_lower_ascii" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_lower_ascii.expect("text_lower_ascii"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_split" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.text_split.expect("text_split"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_find" | "text_find_last" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.i32_const(i32::from(name == "text_find_last"));
            c.call(helpers.text_ext.as_ref().expect("text_ext").text_find);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_trim" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_ext.as_ref().expect("text_ext").text_trim);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_trim_set" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.text_ext.as_ref().expect("text_ext").text_trim_set);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_replace" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.text_ext.as_ref().expect("text_ext").text_replace);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_equal_ignore_ascii_case" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(
                helpers
                    .text_ext
                    .as_ref()
                    .expect("text_ext")
                    .text_equal_ignore_ascii_case,
            );
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_codes" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_ext.as_ref().expect("text_ext").text_codes);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_of_codes" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_ext.as_ref().expect("text_ext").text_of_codes);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_of_bytes" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_ext.as_ref().expect("text_ext").text_of_bytes);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_of_bytes_lossy" => {
            c.local_get(lay.loc(args[0]));
            c.call(
                helpers
                    .text_ext
                    .as_ref()
                    .expect("text_ext")
                    .text_of_bytes_lossy,
            );
            c.local_set(lay.loc(dst.unwrap()));
        }
        "percent_decode" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_ext.as_ref().expect("text_ext").percent_decode);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "base64_encode" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.text_ext.as_ref().expect("text_ext").base64_encode);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "list_range" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.list_range);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "list_sort" => {
            let unsigned = types
                .first()
                .is_some_and(|t| is_unsigned_sort_ty(ctx.ws, t));
            c.local_get(lay.loc(args[0]));
            c.i32_const(i32::from(unsigned));
            c.call(helpers.list_sort.expect("list_sort"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "list_insert" | "list_remove" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            if name == "list_insert" {
                push_val_boxed(c, f, lay, helpers, args[2]);
                c.call(helpers.list_insert.expect("list_insert"));
            } else {
                c.call(helpers.list_remove.expect("list_remove"));
            }
            c.local_set(lay.loc(dst.unwrap()));
        }
        "list_slice" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.list_slice.expect("list_slice"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "list_concat" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.list_concat.expect("list_concat"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "list_reverse" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.list_reverse.expect("list_reverse"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "list_contains" => {
            c.local_get(lay.loc(args[0]));
            push_val_boxed(c, f, lay, helpers, args[1]);
            if f.kind(args[1]) != Kind::Value {
                c.local_tee(lay.tmp_i32_a);
            }
            c.call(helpers.list_contains.expect("list_contains"));
            c.local_set(lay.loc(dst.unwrap()));
            if f.kind(args[1]) != Kind::Value {
                c.local_get(lay.tmp_i32_a);
                c.call(helpers.drop);
            }
        }
        "bytes_empty" => {
            c.i32_const(0);
            c.call(helpers.bytes_alloc.expect("bytes_alloc"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_length" => {
            c.local_get(lay.loc(args[0]));
            c.load(OP_I32_LOAD, 2, 8);
            c.op(OP_I64_EXTEND_I32_S);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_set" => {
            // bytes_set(bytes: Bytes, index: I64, byte: U8) -> Bytes
            // Bounds-check index against len (unsigned compare catches index < 0 too).
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[0]));
            c.load(OP_I32_LOAD, 2, 8);
            c.op(OP_I64_EXTEND_I32_U);
            c.op(OP_I64_GE_U);
            c.if_(TY_VOID);
            c.op(OP_UNREACHABLE);
            c.op(OP_END);
            c.local_get(lay.loc(args[0]));
            c.call(helpers.bytes_unique.expect("bytes_unique"));
            c.local_tee(lay.tmp_i32_a);
            c.load(OP_I32_LOAD, 2, 20); // data_ptr
            c.local_get(lay.loc(args[1]));
            c.op(OP_I32_WRAP_I64);
            c.op(OP_I32_ADD);
            c.local_get(lay.loc(args[2]));
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_slice" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.bytes_slice.expect("bytes_slice"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_concat" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.bytes_concat.expect("bytes_concat"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "hex_of_bytes" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.hex_of_bytes.expect("hex_of_bytes"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_eq_const" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.bytes_eq_const.expect("bytes_eq_const"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "sha256" => {
            let (sha256, _) = helpers.sha256.expect("sha256");
            c.local_get(lay.loc(args[0]));
            c.call(sha256);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "hmac_sha256" => {
            let (_, hmac_sha256) = helpers.sha256.expect("hmac_sha256");
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(hmac_sha256);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_of_text" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.bytes_of_text.expect("bytes_of_text"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_pack_f32_le" | "bytes_unpack_f32_le" => {
            let (pack, unpack) = helpers.float_bytes.expect("float bytes");
            c.local_get(lay.loc(args[0]));
            c.call(if name == "bytes_pack_f32_le" {
                pack
            } else {
                unpack
            });
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_of_list" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.bytes_of_list.expect("bytes_of_list"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "list_of_bytes" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.list_of_bytes.expect("list_of_bytes"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_push_u16_le" | "bytes_push_u16_be" => {
            // Range check: 0 <= val <= 65535 (unsigned comparison catches negative values too).
            c.local_get(lay.loc(args[1]));
            c.i64_const(65535);
            c.op(OP_I64_GT_U);
            c.if_(TY_VOID);
            c.op(OP_UNREACHABLE);
            c.op(OP_END);
            let be = name.ends_with("_be");
            emit_bytes_push_int(c, lay, helpers, args[0], args[1], 2, be, true);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_push_u32_le" | "bytes_push_u32_be" => {
            let be = name.ends_with("_be");
            emit_bytes_push_int(c, lay, helpers, args[0], args[1], 4, be, false);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "bytes_push_u64_le" | "bytes_push_u64_be" => {
            let be = name.ends_with("_be");
            emit_bytes_push_int(c, lay, helpers, args[0], args[1], 8, be, true);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "map_empty" => {
            c.call(helpers.map_empty.expect("map_empty"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "map_size" => {
            c.local_get(lay.loc(args[0]));
            c.load(OP_I32_LOAD, 2, 8);
            c.op(OP_I64_EXTEND_I32_S);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "map_has" => {
            c.local_get(lay.loc(args[0]));
            push_val_boxed(c, f, lay, helpers, args[1]);
            if f.kind(args[1]) != Kind::Value {
                c.local_tee(lay.tmp_i32_a);
            }
            c.call(helpers.map_has.expect("map_has"));
            c.local_set(lay.loc(dst.unwrap()));
            if f.kind(args[1]) != Kind::Value {
                c.local_get(lay.tmp_i32_a);
                c.call(helpers.drop);
            }
        }
        "map_get" => {
            c.local_get(lay.loc(args[0]));
            push_val_boxed(c, f, lay, helpers, args[1]);
            if f.kind(args[1]) != Kind::Value {
                c.local_tee(lay.tmp_i32_a);
            }
            c.call(helpers.map_get.expect("map_get"));
            c.local_set(lay.loc(dst.unwrap()));
            if f.kind(args[1]) != Kind::Value {
                c.local_get(lay.tmp_i32_a);
                c.call(helpers.drop);
            }
        }
        "map_get_or" => {
            let d = dst.unwrap();
            c.local_get(lay.loc(args[0]));
            push_val_boxed(c, f, lay, helpers, args[1]);
            if f.kind(args[1]) != Kind::Value {
                c.local_tee(lay.tmp_i32_a);
            }
            push_val_boxed(c, f, lay, helpers, args[2]);
            c.call(helpers.map_get_or.expect("map_get_or"));
            if f.kind(d) != Kind::Value {
                c.local_tee(lay.tmp_i32_b);
                c.load(OP_I64_LOAD, 3, 8);
                pop_i64_as_kind(c, f.kind(d));
                c.local_set(lay.loc(d));
                c.local_get(lay.tmp_i32_b);
                c.call(helpers.drop);
            } else {
                c.local_set(lay.loc(d));
            }
            if f.kind(args[1]) != Kind::Value {
                c.local_get(lay.tmp_i32_a);
                c.call(helpers.drop);
            }
        }
        "map_set" => {
            c.local_get(lay.loc(args[0]));
            push_val_boxed(c, f, lay, helpers, args[1]);
            push_val_boxed(c, f, lay, helpers, args[2]);
            c.call(helpers.map_set.expect("map_set"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "map_remove" => {
            c.local_get(lay.loc(args[0]));
            push_val_boxed(c, f, lay, helpers, args[1]);
            if f.kind(args[1]) != Kind::Value {
                c.local_tee(lay.tmp_i32_a);
            }
            c.call(helpers.map_remove.expect("map_remove"));
            c.local_set(lay.loc(dst.unwrap()));
            if f.kind(args[1]) != Kind::Value {
                c.local_get(lay.tmp_i32_a);
                c.call(helpers.drop);
            }
        }
        "map_keys" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.map_keys.expect("map_keys"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "map_values" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.map_values.expect("map_values"));
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_exp" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.math.expect("math").f64_exp);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_log" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.math.expect("math").f64_log);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_sin" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.math.expect("math").f64_sin);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_cos" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.math.expect("math").f64_cos);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_tanh" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.math.expect("math").f64_tanh);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_pow" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.math.expect("math").f64_pow);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_atan2" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.math.expect("math").f64_atan2);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_is_nan" => {
            let x = lay.loc(args[0]);
            c.local_get(x);
            c.local_get(x);
            c.op(OP_F64_NE);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_is_finite" => {
            c.local_get(lay.loc(args[0]));
            c.op(OP_F64_ABS);
            c.f64_const(f64::INFINITY);
            c.op(OP_F64_LT);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_min" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.op(OP_F64_MIN);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_max" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.op(OP_F64_MAX);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "f64_of_text" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.math.expect("math").f64_of_text);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_zeros" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").zeros);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_full" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").full);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_of_list" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").of_list);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_of_rows" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").of_rows);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_range" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.array.expect("array").range);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_linspace" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.array.expect("array").linspace);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_identity" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").identity);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_reshape" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").reshape);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_transpose" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").transpose);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_rows" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").rows);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_at1" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").at1);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_at2" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.array.expect("array").at2);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_get" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").get);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_put1" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.array.expect("array").put1);
            c.local_tee(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
            c.local_get(lay.tmp_i32_a);
            c.local_get(lay.loc(args[0]));
            c.op(OP_I32_NE);
            c.if_(TY_VOID);
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            c.op(OP_END);
        }
        "array_put2" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.local_get(lay.loc(args[3]));
            c.call(helpers.array.expect("array").put2);
            c.local_tee(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
            c.local_get(lay.tmp_i32_a);
            c.local_get(lay.loc(args[0]));
            c.op(OP_I32_NE);
            c.if_(TY_VOID);
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            c.op(OP_END);
        }
        "array_put" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.array.expect("array").put);
            c.local_tee(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
            c.local_get(lay.tmp_i32_a);
            c.local_get(lay.loc(args[0]));
            c.op(OP_I32_NE);
            c.if_(TY_VOID);
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            c.op(OP_END);
        }
        "array_row" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").row);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_column" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").column);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_slice" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.local_get(lay.loc(args[3]));
            c.call(helpers.array.expect("array").slice);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_add" | "array_sub" | "array_mul" | "array_div" | "array_min_of" | "array_max_of" => {
            let op = match name {
                "array_add" => array::WAB_ADD,
                "array_sub" => array::WAB_SUB,
                "array_mul" => array::WAB_MUL,
                "array_div" => array::WAB_DIV,
                "array_min_of" => array::WAB_MIN,
                _ => array::WAB_MAX,
            };
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.i32_const(op);
            c.call(helpers.array.expect("array").binop);
            c.local_tee(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
            c.local_get(lay.tmp_i32_a);
            c.local_get(lay.loc(args[0]));
            c.op(OP_I32_NE);
            c.if_(TY_VOID);
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            c.op(OP_END);
        }
        "array_add_number" | "array_scale" | "array_div_number" | "array_power" => {
            let op = match name {
                "array_add_number" => array::WAS_ADD,
                "array_scale" => array::WAS_MUL,
                "array_div_number" => array::WAS_DIV,
                _ => array::WAS_POW,
            };
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.i32_const(op);
            c.call(helpers.array.expect("array").scalar_op);
            c.local_tee(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
            c.local_get(lay.tmp_i32_a);
            c.local_get(lay.loc(args[0]));
            c.op(OP_I32_NE);
            c.if_(TY_VOID);
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            c.op(OP_END);
        }
        "array_neg" | "array_abs" | "array_sqrt" | "array_exp" | "array_log" | "array_sin"
        | "array_cos" | "array_tanh" | "array_floor" | "array_ceil" | "array_round" => {
            let op = match name {
                "array_neg" => array::WAU_NEG,
                "array_abs" => array::WAU_ABS,
                "array_sqrt" => array::WAU_SQRT,
                "array_exp" => array::WAU_EXP,
                "array_log" => array::WAU_LOG,
                "array_sin" => array::WAU_SIN,
                "array_cos" => array::WAU_COS,
                "array_tanh" => array::WAU_TANH,
                "array_floor" => array::WAU_FLOOR,
                "array_ceil" => array::WAU_CEIL,
                _ => array::WAU_ROUND,
            };
            c.local_get(lay.loc(args[0]));
            c.i32_const(op);
            c.call(helpers.array.expect("array").unary_op);
            c.local_tee(lay.tmp_i32_a);
            c.local_set(lay.loc(dst.unwrap()));
            c.local_get(lay.tmp_i32_a);
            c.local_get(lay.loc(args[0]));
            c.op(OP_I32_NE);
            c.if_(TY_VOID);
            emit_inline_drop(c, lay, lay.loc(args[0]), helpers.drop);
            c.op(OP_END);
        }
        "array_sum" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").sum);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_product" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").product);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_min" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").min);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_max" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").max);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_argmin" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").argmin);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_argmax" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").argmax);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_dot" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").dot);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_norm" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").norm);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_sum_axis" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.i32_const(0);
            c.call(helpers.array.expect("array").sum_or_mean_axis);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_mean_axis" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.i32_const(1);
            c.call(helpers.array.expect("array").sum_or_mean_axis);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_matmul" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").matmul);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_equal" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.call(helpers.array.expect("array").equal);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "array_close" => {
            c.local_get(lay.loc(args[0]));
            c.local_get(lay.loc(args[1]));
            c.local_get(lay.loc(args[2]));
            c.call(helpers.array.expect("array").close);
            c.local_set(lay.loc(dst.unwrap()));
        }
        "text_of_array" => {
            c.local_get(lay.loc(args[0]));
            c.call(helpers.array.expect("array").text_of_array);
            c.local_set(lay.loc(dst.unwrap()));
        }
        other => {
            return Err(format!(
                "`--wasm` does not yet support built-in `{other}` in `{}`",
                f.name
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_bytes_push_int(
    c: &mut Code,
    lay: &LocalLayout,
    helpers: &Helpers,
    bytes: Val,
    val: Val,
    width: i32,
    big: bool,
    val_is_i64: bool,
) {
    c.local_get(lay.loc(bytes));
    c.call(helpers.bytes_unique.expect("bytes_unique"));
    c.local_tee(lay.tmp_i32_a);
    c.i32_const(width);
    c.call(helpers.bytes_reserve.expect("bytes_reserve"));
    c.local_get(lay.tmp_i32_a);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(lay.tmp_i32_b); // old len
    c.local_get(lay.tmp_i32_a);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(lay.tmp_i32_b);
    c.op(OP_I32_ADD);
    c.local_set(lay.tmp_i32_c); // dst ptr
    for i in 0..width {
        let shift = if big { (width - 1 - i) * 8 } else { i * 8 };
        c.local_get(lay.tmp_i32_c);
        c.local_get(lay.loc(val));
        if val_is_i64 {
            if shift > 0 {
                c.i64_const(i64::from(shift));
                c.op(OP_I64_SHR_U);
            }
            c.op(OP_I32_WRAP_I64);
        } else if shift > 0 {
            c.i32_const(shift);
            c.op(OP_I32_SHR_U);
        }
        c.store(OP_I32_STORE8, 0, i as u32);
    }
    c.local_get(lay.tmp_i32_a);
    c.local_get(lay.tmp_i32_b);
    c.i32_const(width);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(lay.tmp_i32_a);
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
            Arith::Add | Arith::Sub | Arith::Mul => {
                if proved.overflow {
                    integer::emit_binary(c, op, la, lb);
                } else {
                    integer::emit_overflow(c, op, la, lb, lay.tmp_i64_a);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                    c.local_get(lay.tmp_i64_a);
                }
                c.local_set(d);
            }
            Arith::Div | Arith::Rem => {
                if !proved.zero {
                    c.local_get(lb);
                    c.i64_const(0);
                    c.op(OP_I64_EQ);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                }
                if !proved.overflow {
                    integer::emit_div_overflow(c, la, lb);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                }
                integer::emit_binary(c, op, la, lb);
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
            Arith::Div | Arith::Rem => {
                if !proved.zero {
                    c.local_get(lb);
                    c.i64_const(0);
                    c.op(OP_I64_EQ);
                    c.if_(TY_VOID);
                    c.op(OP_UNREACHABLE);
                    c.op(OP_END);
                }
                c.local_get(la);
                c.local_get(lb);
                c.op(if op == Arith::Div {
                    OP_I64_DIV_U
                } else {
                    OP_I64_REM_U
                });
                c.local_set(d);
            }
        },
        IntKind::I32 | IntKind::U32 | IntKind::U8 => {
            let signed = kind.signed();
            let (min_v, max_v): (i64, i64) = match kind {
                IntKind::I32 => (i64::from(i32::MIN), i64::from(i32::MAX)),
                IntKind::U32 => (0, i64::from(u32::MAX)),
                IntKind::U8 => (0, 255),
                _ => unreachable!(),
            };
            if matches!(op, Arith::Div | Arith::Rem) && !proved.zero {
                c.local_get(lb);
                c.op(OP_I32_EQZ);
                c.if_(TY_VOID);
                c.op(OP_UNREACHABLE);
                c.op(OP_END);
            }
            if kind == IntKind::I32 && op == Arith::Rem && !proved.overflow {
                // `I32_MIN % -1` overflows (plan 009), even though `i64.rem_s` returns 0.
                c.local_get(la);
                c.i32_const(i32::MIN);
                c.op(OP_I32_EQ);
                c.local_get(lb);
                c.i32_const(-1);
                c.op(OP_I32_EQ);
                c.op(OP_I32_AND);
                c.if_(TY_VOID);
                c.op(OP_UNREACHABLE);
                c.op(OP_END);
            }
            c.local_get(la);
            c.op(if signed {
                OP_I64_EXTEND_I32_S
            } else {
                OP_I64_EXTEND_I32_U
            });
            c.local_get(lb);
            c.op(if signed {
                OP_I64_EXTEND_I32_S
            } else {
                OP_I64_EXTEND_I32_U
            });
            c.op(match (op, signed) {
                (Arith::Add, _) => OP_I64_ADD,
                (Arith::Sub, _) => OP_I64_SUB,
                (Arith::Mul, _) => OP_I64_MUL,
                (Arith::Div, true) => OP_I64_DIV_S,
                (Arith::Div, false) => OP_I64_DIV_U,
                (Arith::Rem, true) => OP_I64_REM_S,
                (Arith::Rem, false) => OP_I64_REM_U,
            });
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
            if kind == IntKind::U8 {
                c.i32_const(0xff);
                c.op(OP_I32_AND);
            }
            c.local_set(d);
        }
    }
}
