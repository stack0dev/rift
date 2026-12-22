//! ES module (`.mjs`) and TypeScript declaration (`.d.ts`) generator for `rift build --wasm --js`.
//!
//! Generates a zero-dependency wrapper that runs identically in Node.js, Deno, Bun, and browsers:
//! - Automatic `Text` ↔ `string`, `Bytes` ↔ `Uint8Array`, `I64`/`U64` ↔ `bigint`,
//!   `I32`/`U32`/`U8`/`F64` ↔ `number`, `Bool` ↔ `boolean`, `List<T>` ↔ `T[]`,
//!   `Option<T>` ↔ `T | null`, `Result<T, E>` ↔ `{ ok: true; value: T } | { ok: false; error: E }`,
//!   and `record` ↔ plain JS object marshaling across linear memory.
//! - Built-in WASI `fd_write` shim (when `print`/`eprint` is reachable) so CLI/logging Rift
//!   modules work in browsers with zero external WASI polyfills.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::check::{FnSig, Iface, IntKind, SymbolId, Ty};
use crate::ffi::CRet;
use crate::store::Workspace;

use super::encode::*;
use super::{CImport, Module};

pub struct ExportedFn<'a> {
    pub export_name: String,
    pub sig: &'a FnSig,
    /// Whether each parameter crosses as the address of a value.
    pub values: Vec<bool>,
    pub returns_value: bool,
}

fn unwrap_nominal<'a>(ws: &'a Workspace, ty: &'a Ty) -> &'a Ty {
    nominal_base(ws, ty).0
}

fn nominal_base<'a>(ws: &'a Workspace, ty: &'a Ty) -> (&'a Ty, Option<crate::ast::IntRange>) {
    let mut cur = ty;
    for _ in 0..8 {
        if let Ty::Named(id, args) = cur
            && args.is_empty()
            && let Some(Iface::Nominal { inner, range }) = &ws.ifaces[*id as usize]
        {
            if range.is_some() {
                return (inner, *range);
            }
            cur = inner;
            continue;
        }
        break;
    }
    (cur, None)
}

fn collect_named(
    ws: &Workspace,
    ty: &Ty,
    records: &mut BTreeSet<SymbolId>,
    unions: &mut BTreeSet<SymbolId>,
) {
    let ty = unwrap_nominal(ws, ty);
    match ty {
        Ty::Named(id, args) if args.is_empty() => match &ws.ifaces[*id as usize] {
            Some(Iface::Record { params, fields, .. })
                if params.is_empty() && records.insert(*id) =>
            {
                for (_, fty) in fields {
                    collect_named(ws, fty, records, unions);
                }
            }
            Some(Iface::Union { params, variants }) if params.is_empty() && unions.insert(*id) => {
                for (_, payload) in variants {
                    for fty in payload {
                        collect_named(ws, fty, records, unions);
                    }
                }
            }
            _ => {}
        },
        Ty::Option(inner) | Ty::List(inner) => collect_named(ws, inner, records, unions),
        Ty::Result(ok, err) => {
            collect_named(ws, ok, records, unions);
            collect_named(ws, err, records, unions);
        }
        Ty::Map(k, v) => {
            collect_named(ws, k, records, unions);
            collect_named(ws, v, records, unions);
        }
        _ => {}
    }
}

fn contains_bytes_rec(ws: &Workspace, ty: &Ty, seen: &mut BTreeSet<SymbolId>) -> bool {
    let ty = unwrap_nominal(ws, ty);
    match ty {
        Ty::Bytes => true,
        Ty::Option(inner) | Ty::List(inner) => contains_bytes_rec(ws, inner, seen),
        Ty::Result(ok, err) => {
            contains_bytes_rec(ws, ok, seen) || contains_bytes_rec(ws, err, seen)
        }
        Ty::Map(k, v) => contains_bytes_rec(ws, k, seen) || contains_bytes_rec(ws, v, seen),
        Ty::Named(id, args) if args.is_empty() && seen.insert(*id) => {
            match &ws.ifaces[*id as usize] {
                Some(Iface::Record { params, fields, .. }) if params.is_empty() => fields
                    .iter()
                    .any(|(_, fty)| contains_bytes_rec(ws, fty, seen)),
                Some(Iface::Union { params, variants }) if params.is_empty() => {
                    variants.iter().any(|(_, payload)| {
                        payload.iter().any(|fty| contains_bytes_rec(ws, fty, seen))
                    })
                }
                _ => false,
            }
        }
        _ => false,
    }
}

fn contains_bytes(ws: &Workspace, ty: &Ty) -> bool {
    let mut seen = BTreeSet::new();
    contains_bytes_rec(ws, ty, &mut seen)
}

fn js_snapshot(ws: &Workspace, ty: &Ty, expr: &str) -> String {
    let ty = unwrap_nominal(ws, ty);
    if !contains_bytes(ws, ty) {
        return expr.to_string();
    }
    match ty {
        Ty::Bytes => format!("$snapshotBytes({expr})"),
        Ty::List(inner) => {
            let inner_s = js_snapshot(ws, inner, "_el");
            format!("$snapList({expr}, (_el) => {inner_s})")
        }
        Ty::Option(inner) => {
            let inner_s = js_snapshot(ws, inner, "_ov");
            format!("$snapOption({expr}, (_ov) => {inner_s})")
        }
        Ty::Result(ok, err) => {
            let ok_s = js_snapshot(ws, ok, "_rv");
            let err_s = js_snapshot(ws, err, "_ev");
            format!("$snapResult({expr}, (_rv) => {ok_s}, (_ev) => {err_s})")
        }
        Ty::Map(k, v) => {
            let ks = js_snapshot(ws, k, "_mk");
            let vs = js_snapshot(ws, v, "_mv");
            format!("$snapMap({expr}, (_mk) => {ks}, (_mv) => {vs})")
        }
        Ty::Named(id, args) if args.is_empty() => match &ws.ifaces[*id as usize] {
            Some(Iface::Record { params, .. }) if params.is_empty() => {
                format!("$snapRec_{id}({expr})")
            }
            Some(Iface::Union { params, .. }) if params.is_empty() => {
                format!("$snapUnion_{id}({expr})")
            }
            _ => expr.to_string(),
        },
        _ => expr.to_string(),
    }
}

fn ts_type(ws: &Workspace, ty: &Ty) -> String {
    let ty = unwrap_nominal(ws, ty);
    match ty {
        Ty::Unit => "void".into(),
        Ty::Bool => "boolean".into(),
        Ty::Text => "string".into(),
        Ty::Bytes => "Uint8Array".into(),
        Ty::F64 | Ty::Int(IntKind::I32 | IntKind::U32 | IntKind::U8) => "number".into(),
        Ty::Int(IntKind::I64 | IntKind::U64) => "bigint".into(),
        Ty::List(inner) => format!("Array<{}>", ts_type(ws, inner)),
        Ty::Map(k, v) => format!("Map<{}, {}>", ts_type(ws, k), ts_type(ws, v)),
        Ty::Option(inner) => format!("{} | null", ts_type(ws, inner)),
        Ty::Result(ok, err) => format!(
            "{{ ok: true; value: {} }} | {{ ok: false; error: {} }}",
            ts_type(ws, ok),
            ts_type(ws, err)
        ),
        Ty::Named(id, args) if args.is_empty() => {
            let is_mono_named = matches!(
                &ws.ifaces[*id as usize],
                Some(Iface::Record { params, .. } | Iface::Union { params, .. }) if params.is_empty()
            );
            if is_mono_named && let Some(h) = &ws.headers[*id as usize] {
                return h.name.to_string();
            }
            "number".into()
        }
        _ => "number".into(),
    }
}

/// Returns true when every Wasm heap pointer reachable from `ty` is copied into standalone
/// JS values by `wasm_to_js` (and allocated fresh by `js_to_wasm`), so dropping `$res` after
/// decoding—or dropping borrowed inputs after an export call—cannot invalidate an opaque handle
/// (`Fn`, `Task`, `Channel`, generic `Named`, or any record/union containing one).
fn fully_decoded(ws: &Workspace, ty: &Ty) -> bool {
    fn go(ws: &Workspace, ty: &Ty, seen: &mut BTreeSet<SymbolId>) -> bool {
        let ty = unwrap_nominal(ws, ty);
        match ty {
            Ty::Unit | Ty::Bool | Ty::Int(_) | Ty::F64 | Ty::Text | Ty::Bytes => true,
            Ty::List(inner) | Ty::Option(inner) => go(ws, inner, seen),
            Ty::Map(k, v) | Ty::Result(k, v) => go(ws, k, seen) && go(ws, v, seen),
            Ty::Named(id, args) if args.is_empty() => {
                if !seen.insert(*id) {
                    return true;
                }
                match &ws.ifaces[*id as usize] {
                    Some(Iface::Record { params, fields, .. }) if params.is_empty() => {
                        fields.iter().all(|(_, fty)| go(ws, fty, seen))
                    }
                    Some(Iface::Union { params, variants }) if params.is_empty() => variants
                        .iter()
                        .all(|(_, payload)| payload.iter().all(|fty| go(ws, fty, seen))),
                    _ => false,
                }
            }
            _ => false,
        }
    }
    go(ws, ty, &mut BTreeSet::new())
}

/// Emits a JS expression converting a JS value `expr` into the raw Wasm argument type.
fn js_to_wasm(ws: &Workspace, ty: &Ty, expr: &str, boxed: bool) -> String {
    let (ty, range) = nominal_base(ws, ty);
    if let Some(range) = range {
        let checked = js_checked_int(range, expr);
        return if boxed {
            format!("__rift_box_i64({checked})")
        } else if !matches!(ty, Ty::Int(IntKind::I64)) {
            format!("Number({checked})")
        } else {
            checked
        };
    }
    if boxed {
        match ty {
            Ty::Unit => "__rift_box_i64(0n)".into(),
            Ty::Bool => format!("__rift_box_i64({expr} ? 1n : 0n)"),
            Ty::Int(IntKind::I64) => format!("__rift_box_i64(BigInt({expr}))"),
            Ty::Int(IntKind::U64) => format!("__rift_box_i64(BigInt.asIntN(64, BigInt({expr})))"),
            Ty::Int(IntKind::I32) => format!("__rift_box_i64(BigInt(({expr}) | 0))"),
            Ty::Int(IntKind::U32) => format!("__rift_box_i64(BigInt(({expr}) >>> 0))"),
            Ty::Int(IntKind::U8) => format!("__rift_box_i64(BigInt(({expr}) & 0xff))"),
            Ty::F64 => format!("__rift_box_f64(Number({expr}))"),
            _ => js_to_wasm(ws, ty, expr, false),
        }
    } else {
        match ty {
            Ty::Unit => "0".into(),
            Ty::Bool => format!("({expr} ? 1 : 0)"),
            Ty::Int(IntKind::I64) => format!("BigInt({expr})"),
            Ty::Int(IntKind::U64) => format!("BigInt.asIntN(64, BigInt({expr}))"),
            Ty::Int(IntKind::I32) => format!("(({expr}) | 0)"),
            Ty::Int(IntKind::U32) => format!("(({expr}) >>> 0)"),
            Ty::Int(IntKind::U8) => format!("(({expr}) & 0xff)"),
            Ty::F64 => format!("Number({expr})"),
            Ty::Text => format!("writeText({expr})"),
            Ty::Bytes => format!("writeBytes({expr})"),
            Ty::List(inner) => js_write_list(ws, inner, expr),
            Ty::Map(k, v) => {
                let ke = js_to_wasm(ws, k, "_mk", true);
                let ve = js_to_wasm(ws, v, "_mv", true);
                format!("writeMap({expr}, (_mk) => {ke}, (_mv) => {ve})")
            }
            Ty::Option(inner) => {
                let inner_expr = js_to_wasm(ws, inner, "_ov", true);
                format!("writeOption({expr}, (_ov) => {inner_expr})")
            }
            Ty::Result(ok, err) => {
                let ok_expr = js_to_wasm(ws, ok, "_rv", true);
                let err_expr = js_to_wasm(ws, err, "_ev", true);
                format!("writeResult({expr}, (_rv) => {ok_expr}, (_ev) => {err_expr})")
            }
            Ty::Named(id, args) if args.is_empty() => match &ws.ifaces[*id as usize] {
                Some(Iface::Record { params, .. }) if params.is_empty() => {
                    format!("writeRec_{id}({expr})")
                }
                Some(Iface::Union { params, .. }) if params.is_empty() => {
                    format!("writeUnion_{id}({expr})")
                }
                _ => format!("$handle({expr})"),
            },
            _ => format!("$handle({expr})"),
        }
    }
}

fn js_checked_int(range: crate::ast::IntRange, expr: &str) -> String {
    let (lo, hi) = (range.lo, range.hi);
    format!(
        "((x) => {{ if (x < {lo}n || x > {hi}n) throw new RangeError('expected {lo} to {hi}'); return x; }})(BigInt({expr}))"
    )
}

fn js_write_list(ws: &Workspace, inner: &Ty, expr: &str) -> String {
    let (inner, range) = nominal_base(ws, inner);
    if let Some(range) = range {
        let check = js_checked_int(range, "item");
        let check = if matches!(inner, Ty::Int(IntKind::I64)) {
            check
        } else {
            format!("Number({check})")
        };
        return js_write_list(ws, inner, &format!("Array.from({expr}, item => {check})"));
    }
    match inner {
        Ty::Int(IntKind::I64) => format!("writeListI64({expr}, false)"),
        Ty::Int(IntKind::U64) => format!("writeListI64({expr}, true)"),
        Ty::F64 => format!("writeListF64({expr})"),
        Ty::Int(IntKind::I32) => format!("writeListI32({expr}, false)"),
        Ty::Int(IntKind::U32) => format!("writeListI32({expr}, true)"),
        Ty::Bool => format!("writeListU8({expr}, {LK_BOOL}, true)"),
        Ty::Int(IntKind::U8) => format!("writeListU8({expr}, {LK_U8}, false)"),
        _ => {
            let elem = js_to_wasm(ws, inner, "_el", true);
            format!("writeListVal({expr}, (_el) => {elem})")
        }
    }
}

/// Emits a JS expression converting a raw Wasm value `expr` into an ergonomic JS value.
fn wasm_to_js(ws: &Workspace, ty: &Ty, expr: &str, boxed: bool) -> String {
    let ty = unwrap_nominal(ws, ty);
    if boxed {
        match ty {
            Ty::Unit => "undefined".into(),
            Ty::Bool => format!("(dv().getBigInt64(({expr}) + 8, true) !== 0n)"),
            Ty::Int(IntKind::I64) => format!("dv().getBigInt64(({expr}) + 8, true)"),
            Ty::Int(IntKind::U64) => format!("dv().getBigUint64(({expr}) + 8, true)"),
            Ty::Int(IntKind::I32) => format!("dv().getInt32(({expr}) + 8, true)"),
            Ty::Int(IntKind::U32) => format!("dv().getUint32(({expr}) + 8, true)"),
            Ty::Int(IntKind::U8) => format!("dv().getUint8(({expr}) + 8)"),
            Ty::F64 => format!("dv().getFloat64(({expr}) + 8, true)"),
            _ => wasm_to_js(ws, ty, expr, false),
        }
    } else {
        match ty {
            Ty::Unit => "undefined".into(),
            Ty::Bool => format!("(({expr}) !== 0)"),
            Ty::Int(IntKind::I64) => expr.to_string(),
            Ty::Int(IntKind::U64) => format!("BigInt.asUintN(64, {expr})"),
            Ty::Int(IntKind::I32) => format!("(({expr}) | 0)"),
            Ty::Int(IntKind::U32) => format!("(({expr}) >>> 0)"),
            Ty::Int(IntKind::U8) => format!("(({expr}) & 0xff)"),
            Ty::F64 => expr.to_string(),
            Ty::Text => format!("readText({expr})"),
            Ty::Bytes => format!("readBytes({expr})"),
            Ty::List(inner) => js_read_list(ws, inner, expr),
            Ty::Map(k, v) => {
                let ke = wasm_to_js(ws, k, "_mk", true);
                let ve = wasm_to_js(ws, v, "_mv", true);
                format!("readMap({expr}, (_mk) => {ke}, (_mv) => {ve})")
            }
            Ty::Option(inner) => {
                let inner_expr = wasm_to_js(ws, inner, "_op", true);
                format!("readOption({expr}, (_op) => {inner_expr})")
            }
            Ty::Result(ok, err) => {
                let ok_expr = wasm_to_js(ws, ok, "_rp", true);
                let err_expr = wasm_to_js(ws, err, "_ep", true);
                format!("readResult({expr}, (_rp) => {ok_expr}, (_ep) => {err_expr})")
            }
            Ty::Named(id, args) if args.is_empty() => match &ws.ifaces[*id as usize] {
                Some(Iface::Record { params, .. }) if params.is_empty() => {
                    format!("readRec_{id}({expr})")
                }
                Some(Iface::Union { params, .. }) if params.is_empty() => {
                    format!("readUnion_{id}({expr})")
                }
                _ => format!("$keep({expr})"),
            },
            _ => format!("$keep({expr})"),
        }
    }
}

fn js_read_list(ws: &Workspace, inner: &Ty, expr: &str) -> String {
    let inner = unwrap_nominal(ws, inner);
    let boxed_read = wasm_to_js(ws, inner, "_ep", true);
    match inner {
        Ty::Int(IntKind::I64) => {
            format!("readList({expr}, {LK_I64}, false, (_ep) => {boxed_read})")
        }
        Ty::Int(IntKind::U64) => format!("readList({expr}, {LK_I64}, true, (_ep) => {boxed_read})"),
        Ty::F64 => format!("readList({expr}, {LK_F64}, false, (_ep) => {boxed_read})"),
        Ty::Int(IntKind::I32) => {
            format!("readList({expr}, {LK_I32}, false, (_ep) => {boxed_read})")
        }
        Ty::Int(IntKind::U32) => format!("readList({expr}, {LK_I32}, true, (_ep) => {boxed_read})"),
        Ty::Bool => format!("readList({expr}, {LK_BOOL}, false, (_ep) => {boxed_read})"),
        Ty::Int(IntKind::U8) => format!("readList({expr}, {LK_U8}, false, (_ep) => {boxed_read})"),
        _ => format!("readList({expr}, {LK_VAL}, false, (_ep) => {boxed_read})"),
    }
}

/// The words that cannot name a parameter in a module, which is strict code.
const JS_WORDS: &[&str] = &[
    "arguments",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "eval",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

/// Names that the wrapper of a function uses.
const WRAPPER_NAMES: &[&str] = &["dv", "memory", "raw", "u8"];

/// The names of the parameters of a function: different, and none that JavaScript or the wrapper
/// uses.
fn js_params<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let ids: Vec<String> = names.map(js_ident).collect();
    let mut taken: BTreeSet<String> = ids.iter().cloned().collect();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for (i, id) in ids.into_iter().enumerate() {
        let free = !JS_WORDS.contains(&id.as_str())
            && !WRAPPER_NAMES.contains(&id.as_str())
            && !id.starts_with(['$', '_'])
            && !used.contains(&id);
        let name = if free {
            id
        } else {
            let mut cand = format!("{}_{i}", id.trim_start_matches(['$', '_']));
            while taken.contains(&cand) || cand.starts_with(|c: char| c.is_ascii_digit()) {
                cand.insert(0, 'p');
            }
            cand
        };
        taken.insert(name.clone());
        used.insert(name.clone());
        out.push(name);
    }
    out
}

fn js_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, ch) in s.chars().enumerate() {
        if (i == 0 && (ch.is_ascii_alphabetic() || ch == '_' || ch == '$'))
            || (i > 0 && (ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'))
        {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() { "_v".into() } else { out }
}

pub(super) fn emit_js_and_dts(
    ws: &Workspace,
    wasm_filename: &str,
    module: &Module<'_>,
) -> (String, String) {
    let (exports, has_start) = (&module.exported, module.has_start);
    let mut records: BTreeSet<SymbolId> = BTreeSet::new();
    let mut unions: BTreeSet<SymbolId> = BTreeSet::new();
    for ef in exports {
        for (_, ty) in &ef.sig.params {
            collect_named(ws, ty, &mut records, &mut unions);
        }
        collect_named(ws, &ef.sig.ret, &mut records, &mut unions);
    }

    // -----------------------------------------------------------------------
    // 1. Emit ES Module (.mjs)
    // -----------------------------------------------------------------------
    let mut js = String::with_capacity(4096);
    let _ = writeln!(
        js,
        "// Generated by Stack0 Rift (`rift build --wasm --js`)."
    );
    let _ = writeln!(
        js,
        "// Zero-dependency ESM wrapper for Node.js, Deno, Bun, and browsers.\n"
    );
    let _ = writeln!(js, "const _enc = new TextEncoder();");
    let _ = writeln!(js, "const _dec = new TextDecoder();\n");

    let _ = writeln!(
        js,
        r#"async function loadWasmBytes(source) {{
  if (source instanceof WebAssembly.Module) return source;
  if (source instanceof ArrayBuffer || ArrayBuffer.isView(source)) return source;
  if (typeof Response !== "undefined" && source instanceof Response) {{
    return await source.arrayBuffer();
  }}
  const isNode = typeof process !== "undefined" && Boolean(process.versions && process.versions.node);
  const isFileUrl = source instanceof URL && source.protocol === "file:";
  const isLocalPath = typeof source === "string" && !/^https?:\/\//.test(source);
  if (isNode && (isFileUrl || isLocalPath)) {{
    const fsMod = "node:" + "fs/promises";
    const fs = await import(fsMod);
    return await fs.readFile(source);
  }}
  const res = await fetch(source);
  if (!res.ok) throw new Error(`Failed to fetch Wasm module: ${{res.status}}`);
  return await res.arrayBuffer();
}}
"#
    );

    let _ = writeln!(
        js,
        "export async function instantiate(source = new URL({wasm_filename:?}, import.meta.url), options = {{}}) {{"
    );
    let _ = writeln!(js, "  let memory;");
    let _ = writeln!(js, "  const dv = () => new DataView(memory.buffer);");
    let _ = writeln!(js, "  const u8 = () => new Uint8Array(memory.buffer);");
    let _ = writeln!(js, "  const imports = {{ ...(options.imports || {{}}) }};");

    if module.feat.needs_wasi() {
        let _ = writeln!(
            js,
            r#"  if (!imports.wasi_snapshot_preview1) {{
    const onStdout = options.onStdout ?? ((s) => {{
      if (typeof process !== "undefined" && process.stdout) process.stdout.write(s);
      else console.log(s.replace(/\n$/, ""));
    }});
    const onStderr = options.onStderr ?? ((s) => {{
      if (typeof process !== "undefined" && process.stderr) process.stderr.write(s);
      else console.error(s.replace(/\n$/, ""));
    }});
    const argv = ["rift", ...(options.args ?? [])].map((a) => _enc.encode(String(a)));
    imports.wasi_snapshot_preview1 = {{
      fd_write(fd, iovsPtr, iovsLen, nwrittenPtr) {{
        const view = dv();
        const mem = u8();
        let written = 0;
        let out = "";
        for (let i = 0; i < iovsLen; i++) {{
          const ptr = view.getUint32(iovsPtr + i * 8, true);
          const len = view.getUint32(iovsPtr + i * 8 + 4, true);
          out += _dec.decode(mem.subarray(ptr, ptr + len));
          written += len;
        }}
        if (fd === 1) onStdout(out);
        else if (fd === 2) onStderr(out);
        view.setUint32(nwrittenPtr, written, true);
        return 0;
      }},
      clock_time_get(_clockId, _precision, timePtr) {{
        dv().setBigUint64(timePtr, BigInt(Date.now()) * 1000000n, true);
        return 0;
      }},
      random_get(bufPtr, bufLen) {{
        const slice = u8().subarray(bufPtr, bufPtr + bufLen);
        if (globalThis.crypto && globalThis.crypto.getRandomValues) {{
          globalThis.crypto.getRandomValues(slice);
        }} else {{
          for (let i = 0; i < bufLen; i++) slice[i] = (Math.random() * 256) | 0;
        }}
        return 0;
      }},
      args_sizes_get(argcPtr, bufSizePtr) {{
        let total = 0;
        for (const b of argv) total += b.length + 1;
        const view = dv();
        view.setUint32(argcPtr, argv.length, true);
        view.setUint32(bufSizePtr, total, true);
        return 0;
      }},
      args_get(argvPtr, argvBufPtr) {{
        const view = dv();
        const mem = u8();
        let off = argvBufPtr;
        for (let i = 0; i < argv.length; i++) {{
          view.setUint32(argvPtr + i * 4, off, true);
          mem.set(argv[i], off);
          mem[off + argv[i].length] = 0;
          off += argv[i].length + 1;
        }}
        return 0;
      }},
      proc_exit(code) {{
        if (options.onExit) {{
          options.onExit(code);
          return;
        }}
        const err = new Error(`WASI proc_exit(${{code}})`);
        err.code = code;
        throw err;
      }},
    }};
  }}"#
        );
    }

    write_libraries(&mut js, ws, &module.imported);

    let _ = writeln!(
        js,
        r#"  const loaded = await loadWasmBytes(source);
  const inst = loaded instanceof WebAssembly.Module
    ? await WebAssembly.instantiate(loaded, imports)
    : (await WebAssembly.instantiate(loaded, imports)).instance;
  const raw = inst.exports;
  memory = raw.memory;
  const {{ __rift_alloc, __rift_drop, __rift_box_i64, __rift_alloc_text, __rift_alloc_bytes, __rift_alloc_list, __rift_map_empty, __rift_map_set }} = raw;

  const _f64Buf = new ArrayBuffer(8);
  const _f64View = new DataView(_f64Buf);
  function __rift_box_f64(x) {{
    _f64View.setFloat64(0, x, true);
    return __rift_box_i64(_f64View.getBigInt64(0, true));
  }}

  // A value that JavaScript cannot hold, such as a function or a generic record, is a handle: its
  // address. JavaScript has its own reference to the value until `$release` or `$give`.
  function $keep(handle) {{
    const count = handle === 0 ? 0 : dv().getInt32(handle, true);
    if (count > 0) dv().setInt32(handle, count + 1, true);
    return handle;
  }}

  function $handle(arg) {{
    if (typeof arg === "object" && arg !== null && "$given" in arg) return arg.$given;
    if (typeof arg !== "number") throw new TypeError("expected a handle that a function of the module returned");
    return $keep(arg);
  }}

  function writeText(str) {{
    const bytes = _enc.encode(String(str));
    const ptr = __rift_alloc_text(bytes.length);
    u8().set(bytes, ptr + 12);
    return ptr;
  }}

  function readText(ptr) {{
    const len = dv().getInt32(ptr + 8, true);
    return _dec.decode(u8().subarray(ptr + 12, ptr + 12 + len));
  }}

  function $snapshotBytes(arr) {{
    if (arr instanceof Uint8Array) {{
      return arr.buffer === memory.buffer ? new Uint8Array(arr) : arr;
    }}
    return new Uint8Array(arr);
  }}

  function $snapList(arr, snapElem) {{
    return Array.from(arr, snapElem);
  }}

  function $snapOption(val, snapInner) {{
    return val === null || val === undefined ? val : snapInner(val);
  }}

  function $snapResult(val, snapOk, snapErr) {{
    return val && val.ok
      ? {{ ok: true, value: snapOk(val.value) }}
      : {{ ok: false, error: snapErr(val.error) }};
  }}

  function $snapMap(val, snapKey, snapVal) {{
    const entries = val instanceof Map ? val.entries() : Object.entries(val);
    const out = new Map();
    for (const [k, v] of entries) out.set(snapKey(k), snapVal(v));
    return out;
  }}

  function writeBytes(arr) {{
    const bytes = $snapshotBytes(arr);
    const ptr = __rift_alloc_bytes(bytes.length);
    const dataPtr = dv().getInt32(ptr + 20, true);
    if (bytes.length > 0) u8().set(bytes, dataPtr);
    return ptr;
  }}

  function readBytes(ptr) {{
    const len = dv().getInt32(ptr + 8, true);
    const dataPtr = dv().getInt32(ptr + 20, true);
    return len > 0 ? u8().slice(dataPtr, dataPtr + len) : new Uint8Array(0);
  }}

  function writeListI64(arr, unsigned) {{
    const ptr = __rift_alloc_list({LK_I64}, arr.length);
    const dataPtr = dv().getInt32(ptr + 20, true);
    const view = dv();
    for (let i = 0; i < arr.length; i++) {{
      const v = BigInt(arr[i]);
      if (unsigned) view.setBigUint64(dataPtr + i * 8, v, true);
      else view.setBigInt64(dataPtr + i * 8, v, true);
    }}
    return ptr;
  }}

  function writeListF64(arr) {{
    const ptr = __rift_alloc_list({LK_F64}, arr.length);
    const dataPtr = dv().getInt32(ptr + 20, true);
    const view = dv();
    for (let i = 0; i < arr.length; i++) view.setFloat64(dataPtr + i * 8, Number(arr[i]), true);
    return ptr;
  }}

  function writeListI32(arr, unsigned) {{
    const ptr = __rift_alloc_list({LK_I32}, arr.length);
    const dataPtr = dv().getInt32(ptr + 20, true);
    const view = dv();
    for (let i = 0; i < arr.length; i++) {{
      if (unsigned) view.setUint32(dataPtr + i * 4, Number(arr[i]) >>> 0, true);
      else view.setInt32(dataPtr + i * 4, Number(arr[i]) | 0, true);
    }}
    return ptr;
  }}

  function writeListU8(arr, ek, asBool) {{
    const ptr = __rift_alloc_list(ek, arr.length);
    const dataPtr = dv().getInt32(ptr + 20, true);
    const mem = u8();
    for (let i = 0; i < arr.length; i++) mem[dataPtr + i] = asBool ? (arr[i] ? 1 : 0) : (Number(arr[i]) & 0xff);
    return ptr;
  }}

  function writeListVal(arr, writeElem) {{
    const ptr = __rift_alloc_list({LK_VAL}, arr.length);
    for (let i = 0; i < arr.length; i++) {{
      const ep = writeElem(arr[i]);
      const dataPtr = dv().getInt32(ptr + 20, true);
      dv().setInt32(dataPtr + i * 4, ep, true);
    }}
    return ptr;
  }}

  function readList(ptr, expectedEk, unsigned, readBoxed) {{
    const view = dv();
    const len = view.getInt32(ptr + 8, true);
    const ek = view.getInt32(ptr + 16, true);
    const dataPtr = view.getInt32(ptr + 20, true);
    const out = new Array(len);
    if (ek === {LK_VAL}) {{
      for (let i = 0; i < len; i++) out[i] = readBoxed(dv().getInt32(dataPtr + i * 4, true));
      return out;
    }}
    if (expectedEk === {LK_I64}) {{
      for (let i = 0; i < len; i++) out[i] = unsigned ? view.getBigUint64(dataPtr + i * 8, true) : view.getBigInt64(dataPtr + i * 8, true);
    }} else if (expectedEk === {LK_F64}) {{
      for (let i = 0; i < len; i++) out[i] = view.getFloat64(dataPtr + i * 8, true);
    }} else if (expectedEk === {LK_I32}) {{
      for (let i = 0; i < len; i++) out[i] = unsigned ? view.getUint32(dataPtr + i * 4, true) : view.getInt32(dataPtr + i * 4, true);
    }} else if (expectedEk === {LK_BOOL}) {{
      const mem = u8();
      for (let i = 0; i < len; i++) out[i] = mem[dataPtr + i] !== 0;
    }} else if (expectedEk === {LK_U8}) {{
      const mem = u8();
      for (let i = 0; i < len; i++) out[i] = mem[dataPtr + i];
    }}
    return out;
  }}

  function writeOption(val, writeInner) {{
    if (val === null || val === undefined) {{
      const p = __rift_alloc(16);
      const view = dv();
      view.setInt32(p, 1, true);
      view.setInt32(p + 4, {TAG_VARIANT}, true);
      view.setInt32(p + 8, 1, true);
      view.setInt32(p + 12, 0, true);
      return p;
    }}
    const inner = writeInner(val);
    const p = __rift_alloc(20);
    const view = dv();
    view.setInt32(p, 1, true);
    view.setInt32(p + 4, {TAG_VARIANT}, true);
    view.setInt32(p + 8, 0, true);
    view.setInt32(p + 12, 1, true);
    view.setInt32(p + 16, inner, true);
    return p;
  }}

  function readOption(ptr, readInner) {{
    const tag = dv().getInt32(ptr + 8, true);
    if (tag !== 0) return null;
    return readInner(dv().getInt32(ptr + 16, true));
  }}

  function writeResult(val, writeOk, writeErr) {{
    const isOk = Boolean(val && val.ok);
    const inner = isOk ? writeOk(val.value) : writeErr(val.error);
    const p = __rift_alloc(20);
    const view = dv();
    view.setInt32(p, 1, true);
    view.setInt32(p + 4, {TAG_VARIANT}, true);
    view.setInt32(p + 8, isOk ? 0 : 1, true);
    view.setInt32(p + 12, 1, true);
    view.setInt32(p + 16, inner, true);
    return p;
  }}

  function readResult(ptr, readOk, readErr) {{
    const tag = dv().getInt32(ptr + 8, true);
    const inner = dv().getInt32(ptr + 16, true);
    return tag === 0 ? {{ ok: true, value: readOk(inner) }} : {{ ok: false, error: readErr(inner) }};
  }}

  function writeMap(val, writeKey, writeVal) {{
    let m = __rift_map_empty();
    const entries = val instanceof Map ? val.entries() : Object.entries(val);
    for (const [k, v] of entries) {{
      const kp = writeKey(k);
      const vp = writeVal(v);
      m = __rift_map_set(m, kp, vp);
    }}
    return m;
  }}

  function readMap(ptr, readKey, readVal) {{
    const view = dv();
    const entriesLen = view.getInt32(ptr + 12, true);
    const entriesPtr = view.getInt32(ptr + 24, true);
    const out = new Map();
    for (let i = 0; i < entriesLen; i++) {{
      const off = entriesPtr + i * 16;
      if (dv().getInt32(off + 12, true) !== 0) {{
        const k = readKey(dv().getInt32(off, true));
        const v = readVal(dv().getInt32(off + 4, true));
        out.set(k, v);
      }}
    }}
    return out;
  }}"#
    );

    // Emit record marshalers for all monomorphic records in exported signatures.
    for &rid in &records {
        let Some(Iface::Record { fields, .. }) = &ws.ifaces[rid as usize] else {
            continue;
        };
        let n = fields.len();
        let _ = writeln!(js, "\n  function writeRec_{rid}(obj) {{");
        for (i, (fname, fty)) in fields.iter().enumerate() {
            let access = format!("obj[{fname:?}]");
            let conv = js_to_wasm(ws, fty, &access, true);
            let _ = writeln!(js, "    const _f{i} = {conv};");
        }
        let _ = writeln!(js, "    const p = __rift_alloc({});", 16 + n * 4);
        let _ = writeln!(js, "    const view = dv();");
        let _ = writeln!(js, "    view.setInt32(p, 1, true);");
        let _ = writeln!(js, "    view.setInt32(p + 4, {TAG_RECORD}, true);");
        let _ = writeln!(js, "    view.setInt32(p + 8, {n}, true);");
        let _ = writeln!(js, "    view.setInt32(p + 12, 0, true);");
        for i in 0..n {
            let _ = writeln!(js, "    view.setInt32(p + {}, _f{i}, true);", 16 + i * 4);
        }
        let _ = writeln!(js, "    return p;");
        let _ = writeln!(js, "  }}");

        let _ = writeln!(js, "  function readRec_{rid}(ptr) {{");
        let _ = writeln!(js, "    return {{");
        for (i, (fname, fty)) in fields.iter().enumerate() {
            let load = format!("dv().getInt32(ptr + {}, true)", 16 + i * 4);
            let conv = wasm_to_js(ws, fty, &load, true);
            let _ = writeln!(js, "      {fname:?}: {conv},");
        }
        let _ = writeln!(js, "    }};");
        let _ = writeln!(js, "  }}");
        if fields.iter().any(|(_, fty)| contains_bytes(ws, fty)) {
            let _ = writeln!(js, "  function $snapRec_{rid}(obj) {{");
            let _ = writeln!(js, "    return {{");
            for (fname, fty) in fields {
                let access = format!("obj[{fname:?}]");
                let snap = js_snapshot(ws, fty, &access);
                let _ = writeln!(js, "      [{fname:?}]: {snap},");
            }
            let _ = writeln!(js, "    }};");
            let _ = writeln!(js, "  }}");
        }
    }

    // Emit tagged union marshalers for all monomorphic unions in exported signatures.
    for &uid in &unions {
        let Some(Iface::Union { variants, .. }) = &ws.ifaces[uid as usize] else {
            continue;
        };
        let _ = writeln!(js, "\n  function writeUnion_{uid}(obj) {{");
        let _ = writeln!(js, "    switch (obj.tag) {{");
        for (tag, (vname, payload)) in variants.iter().enumerate() {
            let _ = writeln!(js, "      case {vname:?}: {{");
            let n = payload.len();
            if n == 1 {
                let conv = js_to_wasm(ws, &payload[0], "obj.value", true);
                let _ = writeln!(js, "        const _f0 = {conv};");
            } else {
                for (i, fty) in payload.iter().enumerate() {
                    let access = format!("obj.values[{i}]");
                    let conv = js_to_wasm(ws, fty, &access, true);
                    let _ = writeln!(js, "        const _f{i} = {conv};");
                }
            }
            let _ = writeln!(js, "        const p = __rift_alloc({});", 16 + n * 4);
            let _ = writeln!(js, "        const view = dv();");
            let _ = writeln!(js, "        view.setInt32(p, 1, true);");
            let _ = writeln!(js, "        view.setInt32(p + 4, {TAG_VARIANT}, true);");
            let _ = writeln!(js, "        view.setInt32(p + 8, {tag}, true);");
            let _ = writeln!(js, "        view.setInt32(p + 12, {n}, true);");
            for i in 0..n {
                let _ = writeln!(
                    js,
                    "        view.setInt32(p + {}, _f{i}, true);",
                    16 + i * 4
                );
            }
            let _ = writeln!(js, "        return p;");
            let _ = writeln!(js, "      }}");
        }
        let _ = writeln!(
            js,
            "      default: throw new Error(`Unknown union tag: ${{obj && obj.tag}}`);"
        );
        let _ = writeln!(js, "    }}");
        let _ = writeln!(js, "  }}");

        let _ = writeln!(js, "  function readUnion_{uid}(ptr) {{");
        let _ = writeln!(js, "    const tag = dv().getInt32(ptr + 8, true);");
        let _ = writeln!(js, "    switch (tag) {{");
        for (tag, (vname, payload)) in variants.iter().enumerate() {
            let n = payload.len();
            if n == 0 {
                let _ = writeln!(js, "      case {tag}: return {{ tag: {vname:?} }};");
            } else if n == 1 {
                let load = "dv().getInt32(ptr + 16, true)";
                let conv = wasm_to_js(ws, &payload[0], load, true);
                let _ = writeln!(
                    js,
                    "      case {tag}: return {{ tag: {vname:?}, value: {conv} }};"
                );
            } else {
                let mut items = Vec::with_capacity(n);
                for (i, fty) in payload.iter().enumerate() {
                    let load = format!("dv().getInt32(ptr + {}, true)", 16 + i * 4);
                    items.push(wasm_to_js(ws, fty, &load, true));
                }
                let _ = writeln!(
                    js,
                    "      case {tag}: return {{ tag: {vname:?}, values: [{}] }};",
                    items.join(", ")
                );
            }
        }
        let _ = writeln!(
            js,
            "      default: throw new Error(`Invalid union tag: ${{tag}}`);"
        );
        let _ = writeln!(js, "    }}");
        let _ = writeln!(js, "  }}");
        if variants
            .iter()
            .any(|(_, payload)| payload.iter().any(|fty| contains_bytes(ws, fty)))
        {
            let _ = writeln!(js, "  function $snapUnion_{uid}(obj) {{");
            let _ = writeln!(js, "    switch (obj && obj.tag) {{");
            for (vname, payload) in variants {
                if !payload.iter().any(|fty| contains_bytes(ws, fty)) {
                    continue;
                }
                if payload.len() == 1 {
                    let snap = js_snapshot(ws, &payload[0], "obj.value");
                    let _ = writeln!(
                        js,
                        "      case {vname:?}: return {{ tag: {vname:?}, value: {snap} }};"
                    );
                } else {
                    let items: Vec<String> = payload
                        .iter()
                        .enumerate()
                        .map(|(i, fty)| js_snapshot(ws, fty, &format!("obj.values[{i}]")))
                        .collect();
                    let _ = writeln!(
                        js,
                        "      case {vname:?}: return {{ tag: {vname:?}, values: [{}] }};",
                        items.join(", ")
                    );
                }
            }
            let _ = writeln!(js, "      default: return obj;");
            let _ = writeln!(js, "    }}");
            let _ = writeln!(js, "  }}");
        }
    }

    // Exported API object
    let _ = writeln!(js, "\n  return {{");
    let _ = writeln!(js, "    memory,");
    let _ = writeln!(js, "    raw,");
    let _ = writeln!(js, "    $give: (handle) => ({{ $given: handle }}),");
    let _ = writeln!(js, "    $release: (handle) => __rift_drop(handle),");
    if has_start {
        let _ = writeln!(js, "    _start() {{ raw._start(); }},");
    }
    for ef in exports {
        let pnames = js_params(ef.sig.params.iter().map(|(n, _)| &**n));
        let _ = writeln!(js, "    {:?}({}) {{", ef.export_name, pnames.join(", "));
        let mut snap_params = Vec::with_capacity(ef.sig.params.len());
        for (i, ((_, ty), pname)) in ef.sig.params.iter().zip(&pnames).enumerate() {
            if contains_bytes(ws, ty) {
                let mut tmp = format!("$b{i}");
                while pnames.contains(&tmp) {
                    tmp.insert(0, '$');
                }
                let snap_expr = js_snapshot(ws, ty, pname);
                let _ = writeln!(js, "      const {tmp} = {snap_expr};");
                snap_params.push(tmp);
            } else {
                snap_params.push(pname.clone());
            }
        }
        let mut arg_vars = Vec::with_capacity(ef.sig.params.len());
        for (i, ((_, ty), expr)) in ef.sig.params.iter().zip(&snap_params).enumerate() {
            // A type parameter that became a number crosses as that number.
            let conv = if ef.values[i] || fully_decoded(ws, ty) {
                js_to_wasm(ws, ty, expr, false)
            } else {
                expr.clone()
            };
            let _ = writeln!(js, "      const _a{i} = {conv};");
            arg_vars.push(format!("_a{i}"));
        }
        let call = format!("raw[{:?}]({})", ef.export_name, arg_vars.join(", "));
        let unwrapped_ret = unwrap_nominal(ws, &ef.sig.ret);
        if *unwrapped_ret == Ty::Unit {
            let _ = writeln!(js, "      {call};");
        } else if ef.returns_value {
            let _ = writeln!(js, "      const $res = {call};");
            let ret_conv = wasm_to_js(ws, &ef.sig.ret, "$res", false);
            let _ = writeln!(js, "      try {{");
            let _ = writeln!(js, "        return {ret_conv};");
            let _ = writeln!(js, "      }} finally {{");
            let _ = writeln!(js, "        __rift_drop($res);");
            let _ = writeln!(js, "      }}");
        } else {
            let _ = writeln!(js, "      const $res = {call};");
            let ret_conv = if fully_decoded(ws, unwrapped_ret) {
                wasm_to_js(ws, &ef.sig.ret, "$res", false)
            } else {
                "$res".into()
            };
            let _ = writeln!(js, "      return {ret_conv};");
        }
        let _ = writeln!(js, "    }},");
    }
    let _ = writeln!(js, "  }};");
    let _ = writeln!(js, "}}");

    // -----------------------------------------------------------------------
    // 2. Emit TypeScript Declarations (.d.ts)
    // -----------------------------------------------------------------------
    let mut dts = String::with_capacity(1024);
    let _ = writeln!(
        dts,
        "// Generated by Stack0 Rift (`rift build --wasm --js`).\n"
    );

    for &rid in &records {
        let Some(Iface::Record { fields, .. }) = &ws.ifaces[rid as usize] else {
            continue;
        };
        let Some(h) = &ws.headers[rid as usize] else {
            continue;
        };
        let _ = writeln!(dts, "export interface {} {{", h.name);
        for (fname, fty) in fields {
            let _ = writeln!(dts, "  {}: {};", fname, ts_type(ws, fty));
        }
        let _ = writeln!(dts, "}}\n");
    }

    for &uid in &unions {
        let Some(Iface::Union { variants, .. }) = &ws.ifaces[uid as usize] else {
            continue;
        };
        let Some(h) = &ws.headers[uid as usize] else {
            continue;
        };
        let _ = writeln!(dts, "export type {} =", h.name);
        for (i, (vname, payload)) in variants.iter().enumerate() {
            let semi = if i + 1 == variants.len() { ";" } else { "" };
            if payload.is_empty() {
                let _ = writeln!(dts, "  | {{ tag: {vname:?} }}{semi}");
            } else if payload.len() == 1 {
                let _ = writeln!(
                    dts,
                    "  | {{ tag: {vname:?}; value: {} }}{semi}",
                    ts_type(ws, &payload[0])
                );
            } else {
                let elems: Vec<String> = payload.iter().map(|t| ts_type(ws, t)).collect();
                let _ = writeln!(
                    dts,
                    "  | {{ tag: {vname:?}; values: [{}] }}{semi}",
                    elems.join(", ")
                );
            }
        }
        let _ = writeln!(dts);
    }

    declare_libraries(&mut dts, ws, &module.imported);

    let _ = writeln!(
        dts,
        r#"export interface InstantiateOptions {{
  imports?: WebAssembly.Imports;
  args?: string[];
  onStdout?: (text: string) => void;
  onStderr?: (text: string) => void;
  onExit?: (code: number) => void;{libraries}
}}

export interface RiftWasmExports {{
  readonly memory: WebAssembly.Memory;
  readonly raw: WebAssembly.Exports;
  /** Passes a handle without keeping it, so that the function can change its value in place. */
  $give(handle: number): {{ $given: number }};
  /** Gives up a handle. */
  $release(handle: number): void;"#,
        libraries = if module.imported.is_empty() {
            ""
        } else {
            "\n  /** The functions that take the place of the C libraries. */\n  libraries?: Libraries;"
        }
    );
    if has_start {
        let _ = writeln!(dts, "  _start(): void;");
    }
    for ef in exports {
        let params: Vec<String> = ef
            .sig
            .params
            .iter()
            .zip(js_params(ef.sig.params.iter().map(|(n, _)| &**n)))
            .zip(&ef.values)
            .map(|(((_, ty), name), &value)| match ts_type(ws, ty).as_str() {
                "number" if value => format!("{name}: number | {{ $given: number }}"),
                ty => format!("{name}: {ty}"),
            })
            .collect();
        let ret = ts_type(ws, &ef.sig.ret);
        let _ = writeln!(
            dts,
            "  {:?}({}): {};",
            ef.export_name,
            params.join(", "),
            ret
        );
    }
    let _ = writeln!(dts, "}}\n");
    let _ = writeln!(
        dts,
        "export function instantiate(\n  source?: BufferSource | WebAssembly.Module | Response | URL | string,\n  options?: InstantiateOptions,\n): Promise<RiftWasmExports>;"
    );

    (js, dts)
}

/// The imports of the C functions. Each calls the function of `options.libraries` with JavaScript
/// values, and gives its result back as a value of the module.
fn write_libraries(js: &mut String, ws: &Workspace, imported: &[CImport<'_>]) {
    if imported.is_empty() {
        return;
    }
    let _ = writeln!(
        js,
        r#"  const $missing = [];
  function $library(lib, name) {{
    const functions = options.libraries?.[lib];
    if (typeof functions?.[name] !== "function") $missing.push(`${{name}} of ${{lib}}`);
    return functions;
  }}
  // The bytes of the module, which are only valid until the function returns.
  function $viewBytes(ptr) {{
    const view = dv();
    return new Uint8Array(memory.buffer, view.getInt32(ptr + 20, true), view.getInt32(ptr + 8, true));
  }}"#
    );
    let libs: BTreeSet<&str> = imported.iter().map(|i| i.lib).collect();
    for lib in libs {
        let _ = writeln!(js, "  if (!imports[{lib:?}]) {{");
        let _ = writeln!(js, "    imports[{lib:?}] = {{");
        for import in imported.iter().filter(|i| i.lib == lib) {
            let args: Vec<String> = (0..import.params.len()).map(|i| format!("a{i}")).collect();
            let given: Vec<String> = import
                .sig
                .params
                .iter()
                .zip(&args)
                .map(|((_, ty), arg)| match ty {
                    Ty::Bytes => format!("$viewBytes({arg})"),
                    _ => wasm_to_js(ws, ty, arg, false),
                })
                .collect();
            let name = import.name;
            let call = format!("$lib[{name:?}]({})", given.join(", "));
            let body = match import.ret {
                CRet::Unit => format!("{call};"),
                CRet::OptionText => {
                    format!(
                        "const r = {call}; return r === null || r === undefined ? 0 : writeText(r);"
                    )
                }
                _ => {
                    let result = js_to_wasm(ws, &import.sig.ret, "r", false);
                    format!("const r = {call}; return {result};")
                }
            };
            let _ = writeln!(
                js,
                "      {name:?}: (($lib) => ({}) => {{ {body} }})($library({lib:?}, {name:?})),",
                args.join(", ")
            );
        }
        let _ = writeln!(js, "    }};");
        let _ = writeln!(js, "  }}");
    }
    let _ = writeln!(
        js,
        "  if ($missing.length > 0) throw new Error(`The module needs these functions in options.libraries: ${{$missing.join(\", \")}}.`);"
    );
}

fn declare_libraries(dts: &mut String, ws: &Workspace, imported: &[CImport<'_>]) {
    if imported.is_empty() {
        return;
    }
    let _ = writeln!(dts, "export interface Libraries {{");
    let libs: BTreeSet<&str> = imported.iter().map(|i| i.lib).collect();
    for lib in libs {
        let _ = writeln!(dts, "  {lib:?}: {{");
        for import in imported.iter().filter(|i| i.lib == lib) {
            let params: Vec<String> = import
                .sig
                .params
                .iter()
                .zip(js_params(import.sig.params.iter().map(|(n, _)| &**n)))
                .map(|((_, ty), name)| format!("{name}: {}", ts_type(ws, ty)))
                .collect();
            let ret = match import.ret {
                CRet::I64 | CRet::U64 => "bigint | number".into(),
                CRet::Unit => "void".into(),
                CRet::OptionText => "string | null | undefined".into(),
                _ => ts_type(ws, &import.sig.ret),
            };
            let _ = writeln!(dts, "    {:?}({}): {ret};", import.name, params.join(", "));
        }
        let _ = writeln!(dts, "  }};");
    }
    let _ = writeln!(dts, "}}\n");
}
