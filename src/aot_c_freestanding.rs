//! Freestanding C11 ahead-of-time backend (`rift build --aot-c --freestanding` /
//! `rift build --emit-c FILE --freestanding`).
//!
//! Compiles `profile system` modules directly from the checked AST (`Def` + `Annotations`)
//! and stop proofs (`ws.proofs(id)`) into pure freestanding C11:
//! - Includes ONLY `<stdint.h>`, `<stdbool.h>`, and `<stddef.h>` (ISO C11 §4p6 freestanding).
//! - ZERO `<stdio.h>`, ZERO `<stdlib.h>`, ZERO `malloc`/`free`, ZERO GC / runtime heap.
//! - Every `repr(C)` record lowers to an exact C `typedef struct` accompanied by
//!   `_Static_assert` checks on `sizeof` and every `offsetof` against `check::c_layout`.
//! - `Bytes` lowers to a zero-copy `RiftSlice` (`{ const uint8_t *ptr; int64_t len; }`).
//! - `Option<T>`, `Result<T, E>`, records, and tagged unions lower to by-value C structs.
//! - Proved overflow, division-by-zero, shift, index, and contract sites emit zero trap checks;
//!   unproved sites call `RIFT_TRAP()` (default `__builtin_trap()`, overridable by embedders).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use crate::ast::{
    BinOp, Block, DefKind, Else, Expr, ExprId, ExprKind, FnDef, PatKind, Pattern, Profile, Stmt,
    UnOp,
};
use crate::check::{Annotations, FnSig, Iface, IntKind, Res, SymbolId, Ty, c_layout};
use crate::ffi::{CRet, CType, c_param_type, c_ret_type};
use crate::stops::Kind as StopKind;
use crate::store::Workspace;
use crate::tir::Proofs;

/// Canonical structural key for every C type emitted in a freestanding translation unit.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum CTy {
    Unit,
    Bool,
    U8,
    I32,
    U32,
    I64,
    U64,
    F64,
    Bytes,
    Record(SymbolId),
    Union(SymbolId),
    Option(Box<CTy>),
    Result(Box<CTy>, Box<CTy>),
}

impl CTy {
    fn is_primitive(&self) -> bool {
        matches!(
            self,
            CTy::Unit | CTy::Bool | CTy::U8 | CTy::I32 | CTy::U32 | CTy::I64 | CTy::U64 | CTy::F64
        )
    }
}

struct TypeReg<'a> {
    ws: &'a Workspace,
    /// Ordered list of composite C types to emit (dependencies before dependents).
    order: Vec<CTy>,
    seen: BTreeSet<CTy>,
    /// Assigned C identifier for each composite `CTy`.
    names: BTreeMap<CTy, String>,
    /// Count of `repr(C)` records sharing an unqualified name, to avoid C collisions.
    repr_c_name_counts: HashMap<String, usize>,
}

impl<'a> TypeReg<'a> {
    fn new(ws: &'a Workspace) -> Self {
        let mut repr_c_name_counts = HashMap::new();
        for (i, iface) in ws.ifaces.iter().enumerate() {
            if let (Some(h), Some(Iface::Record { repr_c: true, .. })) = (&ws.headers[i], iface) {
                *repr_c_name_counts.entry(h.name.to_string()).or_insert(0) += 1;
            }
        }
        Self {
            ws,
            order: Vec::new(),
            seen: BTreeSet::new(),
            names: BTreeMap::new(),
            repr_c_name_counts,
        }
    }

    fn lower_ty(&mut self, ty: &Ty) -> Result<CTy, String> {
        match ty {
            Ty::Unit => Ok(CTy::Unit),
            Ty::Bool => Ok(CTy::Bool),
            Ty::Int(IntKind::U8) => Ok(CTy::U8),
            Ty::Int(IntKind::I32) => Ok(CTy::I32),
            Ty::Int(IntKind::U32) => Ok(CTy::U32),
            Ty::Int(IntKind::I64) => Ok(CTy::I64),
            Ty::Int(IntKind::U64) => Ok(CTy::U64),
            Ty::F64 => Ok(CTy::F64),
            Ty::Bytes => Ok(CTy::Bytes),
            Ty::Option(inner) => {
                let inner_c = self.lower_ty(inner)?;
                let cty = CTy::Option(Box::new(inner_c));
                self.register(cty.clone());
                Ok(cty)
            }
            Ty::Result(ok, err) => {
                let ok_c = self.lower_ty(ok)?;
                let err_c = self.lower_ty(err)?;
                let cty = CTy::Result(Box::new(ok_c), Box::new(err_c));
                self.register(cty.clone());
                Ok(cty)
            }
            Ty::Named(id, args) if args.is_empty() => match &self.ws.ifaces[*id as usize] {
                Some(Iface::Nominal { inner, .. }) => self.lower_ty(inner),
                Some(Iface::Record { fields, .. }) => {
                    let cty = CTy::Record(*id);
                    if !self.seen.contains(&cty) {
                        let fields_owned: Vec<Ty> = fields.iter().map(|(_, t)| t.clone()).collect();
                        for fty in &fields_owned {
                            self.lower_ty(fty)?;
                        }
                        self.register(cty.clone());
                    }
                    Ok(cty)
                }
                Some(Iface::Union { variants, .. }) => {
                    let cty = CTy::Union(*id);
                    if !self.seen.contains(&cty) {
                        let payloads: Vec<Vec<Ty>> =
                            variants.iter().map(|(_, ts)| ts.clone()).collect();
                        for ts in &payloads {
                            for t in ts {
                                self.lower_ty(t)?;
                            }
                        }
                        self.register(cty.clone());
                    }
                    Ok(cty)
                }
                _ => Err(format!(
                    "`--freestanding` does not support named type `{}`",
                    self.ws.qualified_name(*id)
                )),
            },
            other => Err(format!(
                "`--freestanding` does not support type `{other:?}` (must be a `profile system` value type)"
            )),
        }
    }

    fn register(&mut self, cty: CTy) {
        if !self.seen.insert(cty.clone()) {
            return;
        }
        let cname = match &cty {
            CTy::Record(id) => {
                let is_repr_c = matches!(
                    self.ws.ifaces[*id as usize],
                    Some(Iface::Record { repr_c: true, .. })
                );
                let h = self.ws.headers[*id as usize].as_ref();
                if is_repr_c && let Some(h) = h {
                    let short = h.name.to_string();
                    if self.repr_c_name_counts.get(&short).copied().unwrap_or(0) == 1 {
                        sanitize_c_ident(&short)
                    } else {
                        let m = &self.ws.modules.names[h.module as usize];
                        sanitize_c_ident(&format!("{m}_{short}"))
                    }
                } else {
                    format!("RiftRec_{id}")
                }
            }
            CTy::Union(id) => format!("RiftUnion_{id}"),
            CTy::Option(inner) => format!("RiftOpt_{}", self.c_name(inner)),
            CTy::Result(ok, err) => format!("RiftRes_{}_{}", self.c_name(ok), self.c_name(err)),
            _ => return,
        };
        self.names.insert(cty.clone(), cname);
        self.order.push(cty);
    }

    fn c_name(&self, cty: &CTy) -> String {
        match cty {
            CTy::Unit => "uint8_t".into(),
            CTy::Bool => "bool".into(),
            CTy::U8 => "uint8_t".into(),
            CTy::I32 => "int32_t".into(),
            CTy::U32 => "uint32_t".into(),
            CTy::I64 => "int64_t".into(),
            CTy::U64 => "uint64_t".into(),
            CTy::F64 => "double".into(),
            CTy::Bytes => "RiftSlice".into(),
            other => self
                .names
                .get(other)
                .cloned()
                .expect("composite type registered"),
        }
    }

    fn emit_typedefs(&self, out: &mut String) {
        for cty in &self.order {
            let name = self.c_name(cty);
            match cty {
                CTy::Record(id) => {
                    let Some(Iface::Record { repr_c, fields, .. }) = &self.ws.ifaces[*id as usize]
                    else {
                        continue;
                    };
                    let _ = writeln!(out, "typedef struct {{");
                    if fields.is_empty() {
                        let _ = writeln!(out, "  uint8_t _empty;");
                    } else {
                        for (fname, fty) in fields {
                            let ft = self.lower_ty_ro(fty);
                            let _ = writeln!(
                                out,
                                "  {} {};",
                                self.c_name(&ft),
                                sanitize_field_ident(fname)
                            );
                        }
                    }
                    let _ = writeln!(out, "}} {name};");
                    if *repr_c && let Some(layout) = c_layout(&self.ws.ifaces, *id) {
                        let _ = writeln!(
                            out,
                            "_Static_assert(sizeof({name}) == {}, \"repr(C) sizeof mismatch for {name}\");",
                            layout.size
                        );
                        let _ = writeln!(
                            out,
                            "_Static_assert(_Alignof({name}) == {}, \"repr(C) alignof mismatch for {name}\");",
                            layout.align
                        );
                        for ((fname, _), &off) in fields.iter().zip(&layout.offsets) {
                            let cf = sanitize_field_ident(fname);
                            let _ = writeln!(
                                out,
                                "_Static_assert(offsetof({name}, {cf}) == {off}, \"repr(C) offsetof mismatch for {name}.{cf}\");"
                            );
                        }
                    }
                    let _ = writeln!(out);
                }
                CTy::Union(id) => {
                    let Some(Iface::Union { variants, .. }) = &self.ws.ifaces[*id as usize] else {
                        continue;
                    };
                    let has_payload = variants.iter().any(|(_, ps)| !ps.is_empty());
                    let _ = writeln!(out, "typedef struct {{");
                    let _ = writeln!(out, "  uint16_t tag;");
                    if has_payload {
                        let _ = writeln!(out, "  union {{");
                        for (vi, (_, ps)) in variants.iter().enumerate() {
                            if ps.is_empty() {
                                continue;
                            }
                            let _ = writeln!(out, "    struct {{");
                            for (pi, pty) in ps.iter().enumerate() {
                                let pt = self.lower_ty_ro(pty);
                                let _ = writeln!(out, "      {} f{pi};", self.c_name(&pt));
                            }
                            let _ = writeln!(out, "    }} v{vi};");
                        }
                        let _ = writeln!(out, "  }} u;");
                    }
                    let _ = writeln!(out, "}} {name};\n");
                }
                CTy::Option(inner) => {
                    let _ = writeln!(out, "typedef struct {{");
                    let _ = writeln!(out, "  uint8_t tag;");
                    let _ = writeln!(out, "  {} val;", self.c_name(inner));
                    let _ = writeln!(out, "}} {name};\n");
                }
                CTy::Result(ok, err) => {
                    let _ = writeln!(out, "typedef struct {{");
                    let _ = writeln!(out, "  uint8_t tag;");
                    let _ = writeln!(out, "  union {{");
                    let _ = writeln!(out, "    {} ok;", self.c_name(ok));
                    let _ = writeln!(out, "    {} err;", self.c_name(err));
                    let _ = writeln!(out, "  }} u;");
                    let _ = writeln!(out, "}} {name};\n");
                }
                _ => {}
            }
        }
    }

    /// Read-only lowering for types already registered during the collection pass.
    fn lower_ty_ro(&self, ty: &Ty) -> CTy {
        match ty {
            Ty::Unit => CTy::Unit,
            Ty::Bool => CTy::Bool,
            Ty::Int(IntKind::U8) => CTy::U8,
            Ty::Int(IntKind::I32) => CTy::I32,
            Ty::Int(IntKind::U32) => CTy::U32,
            Ty::Int(IntKind::I64) => CTy::I64,
            Ty::Int(IntKind::U64) => CTy::U64,
            Ty::F64 => CTy::F64,
            Ty::Bytes => CTy::Bytes,
            Ty::Option(inner) => CTy::Option(Box::new(self.lower_ty_ro(inner))),
            Ty::Result(ok, err) => CTy::Result(
                Box::new(self.lower_ty_ro(ok)),
                Box::new(self.lower_ty_ro(err)),
            ),
            Ty::Named(id, _) => match &self.ws.ifaces[*id as usize] {
                Some(Iface::Nominal { inner, .. }) => self.lower_ty_ro(inner),
                Some(Iface::Record { .. }) => CTy::Record(*id),
                Some(Iface::Union { .. }) => CTy::Union(*id),
                _ => CTy::Unit,
            },
            _ => CTy::Unit,
        }
    }
}

fn sanitize_c_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for (i, ch) in s.chars().enumerate() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if i == 0 && ch.is_ascii_digit() {
                out.push('_');
            }
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if is_c_keyword(&out) {
        out.push('_');
    }
    out
}

fn sanitize_field_ident(s: &str) -> String {
    sanitize_c_ident(s)
}

fn is_c_keyword(s: &str) -> bool {
    matches!(
        s,
        "auto"
            | "break"
            | "case"
            | "char"
            | "const"
            | "continue"
            | "default"
            | "do"
            | "double"
            | "else"
            | "enum"
            | "extern"
            | "float"
            | "for"
            | "goto"
            | "if"
            | "inline"
            | "int"
            | "long"
            | "register"
            | "restrict"
            | "return"
            | "short"
            | "signed"
            | "sizeof"
            | "static"
            | "struct"
            | "switch"
            | "typedef"
            | "union"
            | "unsigned"
            | "void"
            | "volatile"
            | "while"
            | "bool"
            | "true"
            | "false"
    )
}

fn exported_fn_cname(ws: &Workspace, id: SymbolId) -> String {
    let h = ws.headers[id as usize].as_ref().expect("function header");
    let module = &ws.modules.names[h.module as usize];
    sanitize_c_ident(&format!("{module}_{}", h.name))
}

fn c_ffi_param(ty: CType) -> &'static str {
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

fn c_ffi_ret(ret: CRet) -> &'static str {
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

/// Emits freestanding C11 source for `roots` and every function they reach.
///
/// Every reachable non-prelude function must belong to a `profile system` module.
pub fn emit_c_freestanding(ws: &Workspace, roots: &[SymbolId]) -> Result<String, String> {
    if roots.is_empty() {
        return Err("`--freestanding` found no `profile system` functions to compile".into());
    }

    // 1. Discover reachable functions from `roots` and verify all non-prelude functions
    //    belong to `profile system`.
    let root_set: BTreeSet<SymbolId> = roots.iter().copied().collect();
    let mut reachable: BTreeSet<SymbolId> = BTreeSet::new();
    let mut extern_cs: BTreeSet<SymbolId> = BTreeSet::new();
    let mut queue: Vec<SymbolId> = roots.to_vec();

    while let Some(id) = queue.pop() {
        if !reachable.insert(id) {
            continue;
        }
        let h = ws.headers[id as usize]
            .as_ref()
            .ok_or_else(|| format!("missing header for symbol {id}"))?;
        let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
            return Err(format!("`{}` is not a function", ws.qualified_name(id)));
        };
        let is_prelude = Some(h.module) == ws.prelude;
        if !is_prelude && h.profile != Profile::System {
            return Err(format!(
                "`--freestanding` requires `profile system`, but `{}` is in an `app` module",
                ws.qualified_name(id)
            ));
        }
        if !sig.tparams.is_empty() {
            return Err(format!(
                "`--freestanding` cannot export generic function `{}` directly",
                ws.qualified_name(id)
            ));
        }
        if sig.extern_c.is_some() {
            extern_cs.insert(id);
            continue;
        }
        if sig.is_extern {
            // Handled inline as a zero-allocation system prelude builtin.
            continue;
        }
        let Some(entry) = &ws.defs[id as usize] else {
            return Err(format!("missing body for `{}`", ws.qualified_name(id)));
        };
        let Some(ann) = &entry.ann else {
            return Err(format!(
                "missing annotations for `{}`",
                ws.qualified_name(id)
            ));
        };
        for res in &ann.res {
            if let Res::Call(callee) = res {
                let callee_h = ws.headers[*callee as usize].as_ref();
                let callee_is_prelude = callee_h.is_some_and(|ch| Some(ch.module) == ws.prelude);
                if callee_is_prelude {
                    if let Some(Iface::Function(csig)) = &ws.ifaces[*callee as usize]
                        && !csig.is_extern
                    {
                        queue.push(*callee);
                    }
                } else {
                    queue.push(*callee);
                }
            }
        }
    }

    // 2. Register all C types used in signatures and bodies.
    let mut reg = TypeReg::new(ws);
    let mut user_fns: Vec<SymbolId> = Vec::new();
    for &id in &reachable {
        let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
            continue;
        };
        if sig.is_extern {
            continue;
        }
        user_fns.push(id);
        for (_, pty) in &sig.params {
            reg.lower_ty(pty)?;
        }
        reg.lower_ty(&sig.ret)?;
        let Some(entry) = &ws.defs[id as usize] else {
            continue;
        };
        if let Some(ann) = &entry.ann {
            for ty in &ann.tys {
                if *ty != Ty::Error {
                    reg.lower_ty(ty)?;
                }
            }
            for ty in ann.bindings.values() {
                if *ty != Ty::Error {
                    reg.lower_ty(ty)?;
                }
            }
        }
    }

    // 3. Emit freestanding C11 header & runtime helpers (zero libc, zero heap).
    let mut out = String::with_capacity(8192);
    out.push_str(FREESTANDING_HEADER);

    // 4. Emit composite typedefs (`repr(C)` structs with `_Static_assert`, records, unions, Option, Result).
    reg.emit_typedefs(&mut out);

    // 5. Emit equality helpers for composite types that appear in `==` / `!=`.
    let mut eq_helpers = String::new();
    let mut needed_eq: BTreeSet<CTy> = BTreeSet::new();

    // 6. Emit `extern "C"` declarations.
    for &id in &extern_cs {
        let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
            continue;
        };
        let Some(ec) = &sig.extern_c else {
            continue;
        };
        let ret_ty = c_ret_type(&sig.ret).ok_or_else(|| {
            format!(
                "unsupported `extern \"C\"` return type on `{}`",
                ws.qualified_name(id)
            )
        })?;
        let mut params_c = Vec::new();
        for (_, pty) in &sig.params {
            let ct = c_param_type(pty).ok_or_else(|| {
                format!(
                    "unsupported `extern \"C\"` param type on `{}`",
                    ws.qualified_name(id)
                )
            })?;
            params_c.push(c_ffi_param(ct));
        }
        let params_str = if params_c.is_empty() {
            "void".to_string()
        } else {
            params_c.join(", ")
        };
        let _ = writeln!(
            out,
            "extern {} {}({params_str});",
            c_ffi_ret(ret_ty),
            ec.symbol
        );
    }
    if !extern_cs.is_empty() {
        out.push('\n');
    }

    // 7. Forward declarations for all user/prelude functions.
    for &id in &user_fns {
        let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
            continue;
        };
        let vis = if root_set.contains(&id) {
            ""
        } else {
            "static "
        };
        let proto = fn_prototype(ws, &reg, id, sig);
        let _ = writeln!(out, "{vis}{proto};");
    }
    out.push('\n');

    // 8. Emit function bodies (collecting any structural equality helpers needed).
    let mut reserved_names: HashSet<String> = reg.names.values().cloned().collect();
    for &id in &extern_cs {
        if let Some(Iface::Function(sig)) = &ws.ifaces[id as usize]
            && let Some(ec) = &sig.extern_c
        {
            reserved_names.insert(ec.symbol.to_string());
        }
    }
    for &id in &user_fns {
        reserved_names.insert(exported_fn_cname(ws, id));
    }
    let mut bodies = String::with_capacity(8192);
    for &id in &user_fns {
        let Some(Iface::Function(sig)) = &ws.ifaces[id as usize] else {
            continue;
        };
        let entry = ws.defs[id as usize]
            .as_ref()
            .ok_or_else(|| format!("missing entry for `{}`", ws.qualified_name(id)))?;
        let parsed = entry
            .parsed
            .as_ref()
            .ok_or_else(|| format!("missing AST for `{}`", ws.qualified_name(id)))?;
        let DefKind::Function(fdef) = &parsed.kind else {
            continue;
        };
        let ann = entry
            .ann
            .as_ref()
            .ok_or_else(|| format!("missing annotations for `{}`", ws.qualified_name(id)))?;
        let proofs = ws.proofs(id);
        let vis = if root_set.contains(&id) {
            ""
        } else {
            "static "
        };
        let mut emitter = FnEmitter {
            ws,
            reg: &reg,
            fdef,
            sig,
            ann,
            proofs,
            reserved_names: &reserved_names,
            out: &mut bodies,
            needed_eq: &mut needed_eq,
            scopes: vec![HashMap::new()],
            next_tmp: 0,
            indent: 1,
        };
        emitter.emit_function(id, vis)?;
    }

    // Emit any structural equality helpers before the function bodies.
    emit_eq_helpers(&reg, &needed_eq, &mut eq_helpers);
    out.push_str(&eq_helpers);
    out.push_str(&bodies);
    Ok(out)
}

/// Compiles freestanding C11 source into a freestanding object file (`-std=c11 -O3 -ffreestanding -c`).
pub fn compile_c_freestanding(c_source: &str, out_obj: &Path) -> Result<(), String> {
    if let Some(parent) = out_obj.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp_c = std::env::temp_dir().join(format!(
        "rift_freestanding_{}_{stamp}.c",
        std::process::id()
    ));
    std::fs::write(&tmp_c, c_source)
        .map_err(|e| format!("cannot write {}: {e}", tmp_c.display()))?;
    let cc = crate::aot_c::pick_c_compiler();
    let mut cmd = Command::new(&cc);
    if crate::aot_c::is_msvc_cl(&cc) {
        cmd.arg("/nologo")
            .arg("/O2")
            .arg("/std:c11")
            .arg("/c")
            .arg(&tmp_c)
            .arg(format!("/Fo:{}", out_obj.display()));
    } else {
        cmd.arg("-std=c11")
            .arg("-O3")
            .arg("-ffreestanding")
            .arg("-Wall")
            .arg("-Wextra")
            .arg("-c")
            .arg(&tmp_c)
            .arg("-o")
            .arg(out_obj);
    }
    let output = cmd.output();
    let _ = std::fs::remove_file(&tmp_c);
    let output = output.map_err(|e| format!("cannot run C compiler `{cc}`: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "freestanding C compilation failed ({cc} -std=c11 -O3 -ffreestanding -c):\n{stderr}"
        ));
    }
    Ok(())
}

fn fn_prototype(ws: &Workspace, reg: &TypeReg<'_>, id: SymbolId, sig: &FnSig) -> String {
    let cname = exported_fn_cname(ws, id);
    let ret_cty = reg.lower_ty_ro(&sig.ret);
    let ret_decl = if ret_cty == CTy::Unit {
        "void".to_string()
    } else {
        reg.c_name(&ret_cty)
    };
    let params = if sig.params.is_empty() {
        "void".to_string()
    } else {
        sig.params
            .iter()
            .enumerate()
            .map(|(i, (pname, pty))| {
                let pt = reg.lower_ty_ro(pty);
                let ptr = if sig.inout.contains(&(i as u16)) {
                    "*"
                } else {
                    ""
                };
                format!("{} {ptr}p_{}_{i}", reg.c_name(&pt), sanitize_c_ident(pname))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("{ret_decl} {cname}({params})")
}

fn eq_helper_name(reg: &TypeReg<'_>, cty: &CTy) -> String {
    match cty {
        CTy::Bytes => "rift_slice_eq".into(),
        other => format!("rift_eq_{}", reg.c_name(other)),
    }
}

fn collect_eq_deps(reg: &TypeReg<'_>, cty: &CTy, out: &mut BTreeSet<CTy>) {
    if cty.is_primitive() || *cty == CTy::Bytes {
        return;
    }
    if !out.insert(cty.clone()) {
        return;
    }
    match cty {
        CTy::Record(id) => {
            if let Some(Iface::Record { fields, .. }) = &reg.ws.ifaces[*id as usize] {
                for (_, fty) in fields {
                    let ft = reg.lower_ty_ro(fty);
                    collect_eq_deps(reg, &ft, out);
                }
            }
        }
        CTy::Union(id) => {
            if let Some(Iface::Union { variants, .. }) = &reg.ws.ifaces[*id as usize] {
                for (_, ps) in variants {
                    for pty in ps {
                        let pt = reg.lower_ty_ro(pty);
                        collect_eq_deps(reg, &pt, out);
                    }
                }
            }
        }
        CTy::Option(inner) => collect_eq_deps(reg, inner, out),
        CTy::Result(ok, err) => {
            collect_eq_deps(reg, ok, out);
            collect_eq_deps(reg, err, out);
        }
        _ => {}
    }
}

fn emit_eq_expr(reg: &TypeReg<'_>, cty: &CTy, a: &str, b: &str) -> String {
    if cty.is_primitive() {
        format!("((bool)({a} == {b}))")
    } else {
        format!("{}({a}, {b})", eq_helper_name(reg, cty))
    }
}

fn emit_eq_helpers(reg: &TypeReg<'_>, requested: &BTreeSet<CTy>, out: &mut String) {
    let mut all = BTreeSet::new();
    for cty in requested {
        collect_eq_deps(reg, cty, &mut all);
    }
    for cty in &reg.order {
        if !all.contains(cty) {
            continue;
        }
        let cname = reg.c_name(cty);
        let hname = eq_helper_name(reg, cty);
        let _ = writeln!(out, "static inline bool {hname}({cname} a, {cname} b) {{");
        match cty {
            CTy::Record(id) => {
                if let Some(Iface::Record { fields, .. }) = &reg.ws.ifaces[*id as usize] {
                    if fields.is_empty() {
                        let _ = writeln!(out, "  (void)a; (void)b; return true;");
                    } else {
                        let parts: Vec<String> = fields
                            .iter()
                            .map(|(fname, fty)| {
                                let cf = sanitize_field_ident(fname);
                                let ft = reg.lower_ty_ro(fty);
                                emit_eq_expr(reg, &ft, &format!("a.{cf}"), &format!("b.{cf}"))
                            })
                            .collect();
                        let _ = writeln!(out, "  return {};", parts.join(" && "));
                    }
                }
            }
            CTy::Option(inner) => {
                let _ = writeln!(out, "  if (a.tag != b.tag) return false;");
                let _ = writeln!(
                    out,
                    "  if (a.tag == 0) return {};",
                    emit_eq_expr(reg, inner, "a.val", "b.val")
                );
                let _ = writeln!(out, "  return true;");
            }
            CTy::Result(ok, err) => {
                let _ = writeln!(out, "  if (a.tag != b.tag) return false;");
                let _ = writeln!(
                    out,
                    "  if (a.tag == 0) return {};",
                    emit_eq_expr(reg, ok, "a.u.ok", "b.u.ok")
                );
                let _ = writeln!(
                    out,
                    "  return {};",
                    emit_eq_expr(reg, err, "a.u.err", "b.u.err")
                );
            }
            CTy::Union(id) => {
                let _ = writeln!(out, "  if (a.tag != b.tag) return false;");
                if let Some(Iface::Union { variants, .. }) = &reg.ws.ifaces[*id as usize] {
                    let has_payload = variants.iter().any(|(_, ps)| !ps.is_empty());
                    if has_payload {
                        let _ = writeln!(out, "  switch (a.tag) {{");
                        for (vi, (_, ps)) in variants.iter().enumerate() {
                            if ps.is_empty() {
                                continue;
                            }
                            let parts: Vec<String> = ps
                                .iter()
                                .enumerate()
                                .map(|(pi, pty)| {
                                    let pt = reg.lower_ty_ro(pty);
                                    emit_eq_expr(
                                        reg,
                                        &pt,
                                        &format!("a.u.v{vi}.f{pi}"),
                                        &format!("b.u.v{vi}.f{pi}"),
                                    )
                                })
                                .collect();
                            let _ = writeln!(out, "    case {vi}: return {};", parts.join(" && "));
                        }
                        let _ = writeln!(out, "    default: return true;");
                        let _ = writeln!(out, "  }}");
                    } else {
                        let _ = writeln!(out, "  return true;");
                    }
                }
            }
            _ => {}
        }
        let _ = writeln!(out, "}}\n");
    }
}

struct FnEmitter<'a> {
    ws: &'a Workspace,
    reg: &'a TypeReg<'a>,
    fdef: &'a FnDef,
    sig: &'a FnSig,
    ann: &'a Annotations,
    proofs: &'a Proofs,
    reserved_names: &'a HashSet<String>,
    out: &'a mut String,
    needed_eq: &'a mut BTreeSet<CTy>,
    scopes: Vec<HashMap<String, String>>,
    next_tmp: usize,
    indent: usize,
}

impl<'a> FnEmitter<'a> {
    fn ind(&self) -> String {
        "  ".repeat(self.indent)
    }

    fn fresh(&mut self, prefix: &str) -> String {
        loop {
            let n = self.next_tmp;
            self.next_tmp += 1;
            let cand = format!("{prefix}{n}");
            if !self.reserved_names.contains(&cand)
                && !self
                    .scopes
                    .iter()
                    .any(|s| s.values().any(|used| used == &cand))
            {
                return cand;
            }
        }
    }

    fn const_bool(&self, id: ExprId) -> Option<bool> {
        match &self.ex(id).kind {
            ExprKind::Bool(b) => Some(*b),
            ExprKind::Unary(UnOp::Not, inner) => self.const_bool(*inner).map(|b| !b),
            ExprKind::Binary(BinOp::And, l, r) => match self.const_bool(*l) {
                Some(false) => Some(false),
                Some(true) => self.const_bool(*r),
                None => None,
            },
            ExprKind::Binary(BinOp::Or, l, r) => match self.const_bool(*l) {
                Some(true) => Some(true),
                Some(false) => self.const_bool(*r),
                None => None,
            },
            _ => None,
        }
    }

    fn materialize(&mut self, cty: &CTy, prefix: &str, expr_c: String) -> String {
        if *cty == CTy::Unit {
            return expr_c;
        }
        let tmp = self.fresh(prefix);
        let ind = self.ind();
        let tname = self.reg.c_name(cty);
        let _ = writeln!(self.out, "{ind}{tname} {tmp} = {expr_c};");
        tmp
    }

    fn bind_var(&mut self, rift_name: &str, c_name: String) {
        self.scopes
            .last_mut()
            .expect("scope stack non-empty")
            .insert(rift_name.to_string(), c_name);
    }

    fn lookup_var(&self, rift_name: &str) -> Option<&str> {
        for s in self.scopes.iter().rev() {
            if let Some(c) = s.get(rift_name) {
                return Some(c.as_str());
            }
        }
        None
    }

    fn ex(&self, id: ExprId) -> &'a Expr {
        &self.fdef.exprs[id.0 as usize]
    }

    fn ty_of(&self, id: ExprId) -> &'a Ty {
        &self.ann.tys[id.0 as usize]
    }

    fn cty_of(&self, id: ExprId) -> CTy {
        self.reg.lower_ty_ro(self.ty_of(id))
    }

    fn emit_function(&mut self, id: SymbolId, vis: &str) -> Result<(), String> {
        let proto = fn_prototype(self.ws, self.reg, id, self.sig);
        let _ = writeln!(self.out, "{vis}{proto} {{");
        for (i, (pname, _)) in self.sig.params.iter().enumerate() {
            let cname = if self.sig.inout.contains(&(i as u16)) {
                format!("(*p_{}_{i})", sanitize_c_ident(pname))
            } else {
                format!("p_{}_{i}", sanitize_c_ident(pname))
            };
            self.bind_var(pname, cname);
        }
        // Emit `requires` checks (omitted if proved by caller/contract — always checked at
        // freestanding entry boundaries so external C callers are guarded safely).
        for &req in &self.fdef.requires {
            let cond = self.emit_expr(req)?;
            let ind = self.ind();
            let _ = writeln!(self.out, "{ind}if (!({cond})) {{ RIFT_TRAP(); }}");
        }
        if let Some(body) = &self.fdef.body {
            self.emit_block_stmts(body)?;
        }
        let ret_cty = self.reg.lower_ty_ro(&self.sig.ret);
        if ret_cty == CTy::Unit {
            if !self.fdef.ensures.is_empty() {
                self.emit_return_val(&ret_cty, "((uint8_t)0)")?;
            }
        } else {
            // Unreachable fallback so `-Wall -Wextra -Werror` never warns about control reaching end.
            let _ = writeln!(self.out, "  RIFT_TRAP();");
            let _ = writeln!(
                self.out,
                "  {} _unreach = {{0}}; return _unreach;",
                self.reg.c_name(&ret_cty)
            );
        }
        let _ = writeln!(self.out, "}}\n");
        Ok(())
    }

    fn emit_block_stmts(&mut self, block: &Block) -> Result<(), String> {
        self.scopes.push(HashMap::new());
        for s in &block.stmts {
            self.emit_stmt(s)?;
        }
        self.scopes.pop();
        Ok(())
    }

    fn emit_stmt(&mut self, stmt: &Stmt) -> Result<(), String> {
        match stmt {
            Stmt::Let { name, value, .. } => {
                let cty = self.cty_of(*value);
                let val_c = self.emit_expr(*value)?;
                let ind = self.ind();
                if &*name.text == "_" || cty == CTy::Unit {
                    let _ = writeln!(self.out, "{ind}(void)({val_c});");
                } else {
                    let cname = self.fresh(&format!("l_{}_", sanitize_c_ident(&name.text)));
                    let _ = writeln!(
                        self.out,
                        "{ind}{} {cname} = {val_c};",
                        self.reg.c_name(&cty)
                    );
                    self.bind_var(&name.text, cname);
                }
                Ok(())
            }
            Stmt::Assign { target, value, .. } => {
                let val_c = self.emit_expr(*value)?;
                let cname = self
                    .lookup_var(&target.text)
                    .ok_or_else(|| format!("unbound variable `{}`", target.text))?
                    .to_string();
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}{cname} = {val_c};");
                Ok(())
            }
            Stmt::If {
                cond, then, els, ..
            } => {
                let c = self.emit_expr(*cond)?;
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}if ({c}) {{");
                self.indent += 1;
                self.emit_block_stmts(then)?;
                self.indent -= 1;
                match els.as_deref() {
                    Some(Else::Block(b)) => {
                        let _ = writeln!(self.out, "{ind}}} else {{");
                        self.indent += 1;
                        self.emit_block_stmts(b)?;
                        self.indent -= 1;
                        let _ = writeln!(self.out, "{ind}}}");
                    }
                    Some(Else::If(s)) => {
                        let _ = writeln!(self.out, "{ind}}} else {{");
                        self.indent += 1;
                        self.emit_stmt(s)?;
                        self.indent -= 1;
                        let _ = writeln!(self.out, "{ind}}}");
                    }
                    None => {
                        let _ = writeln!(self.out, "{ind}}}");
                    }
                }
                Ok(())
            }
            Stmt::While { cond, body, .. } => {
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}for (;;) {{");
                self.indent += 1;
                let c = self.emit_expr(*cond)?;
                let ind2 = self.ind();
                let _ = writeln!(self.out, "{ind2}if (!({c})) break;");
                self.emit_block_stmts(body)?;
                self.indent -= 1;
                let _ = writeln!(self.out, "{ind}}}");
                Ok(())
            }
            Stmt::Break { .. } => {
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}break;");
                Ok(())
            }
            Stmt::Continue { .. } => {
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}continue;");
                Ok(())
            }
            Stmt::Return { value, .. } => {
                let ret_cty = self.reg.lower_ty_ro(&self.sig.ret);
                if let Some(v) = value {
                    let val_c = self.emit_expr(*v)?;
                    self.emit_return_val(&ret_cty, &val_c)
                } else {
                    self.emit_return_val(&ret_cty, "0")
                }
            }
            Stmt::Expr { expr, .. } => {
                let e = self.emit_expr(*expr)?;
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}(void)({e});");
                Ok(())
            }
            Stmt::Match { scrut, arms, .. } => {
                let scty = self.cty_of(*scrut);
                let sval = self.emit_expr(*scrut)?;
                let svar = self.fresh("m_");
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}{} {svar} = {sval};", self.reg.c_name(&scty));
                for (i, arm) in arms.iter().enumerate() {
                    let cond = self.pat_cond(&arm.pat, &svar, &scty);
                    let prefix = if i == 0 { "if" } else { "} else if" };
                    let _ = writeln!(self.out, "{ind}{prefix} ({cond}) {{");
                    self.indent += 1;
                    self.scopes.push(HashMap::new());
                    self.emit_pat_binds(&arm.pat, &svar, &scty);
                    for s in &arm.body.stmts {
                        self.emit_stmt(s)?;
                    }
                    self.scopes.pop();
                    self.indent -= 1;
                }
                if !arms.is_empty() {
                    let _ = writeln!(self.out, "{ind}}}");
                }
                Ok(())
            }
            Stmt::Consume { .. } | Stmt::Lemma { .. } => Ok(()),
            Stmt::For { .. } | Stmt::Select { .. } => {
                Err("`for` and `select` are not supported in `--freestanding`".into())
            }
        }
    }

    fn emit_return_val(&mut self, ret_cty: &CTy, val_c: &str) -> Result<(), String> {
        let ind = self.ind();
        if self.fdef.ensures.is_empty() {
            if *ret_cty == CTy::Unit {
                let _ = writeln!(self.out, "{ind}(void)({val_c}); return;");
            } else {
                let _ = writeln!(self.out, "{ind}return {val_c};");
            }
            return Ok(());
        }
        let rvar = self.fresh("ret_");
        let _ = writeln!(
            self.out,
            "{ind}{} {rvar} = {val_c};",
            self.reg.c_name(ret_cty)
        );
        self.scopes.push(HashMap::new());
        self.bind_var("result", rvar.clone());
        for &ens in &self.fdef.ensures {
            let cond = self.emit_expr(ens)?;
            if self
                .proofs
                .is_proved(self.ex(ens).span, StopKind::Ensures, 0)
            {
                let _ = writeln!(self.out, "{ind}(void)({cond});");
            } else {
                let _ = writeln!(self.out, "{ind}if (!({cond})) {{ RIFT_TRAP(); }}");
            }
        }
        self.scopes.pop();
        if *ret_cty == CTy::Unit {
            let _ = writeln!(self.out, "{ind}(void){rvar}; return;");
        } else {
            let _ = writeln!(self.out, "{ind}return {rvar};");
        }
        Ok(())
    }

    fn pat_cond(&mut self, pat: &Pattern, val: &str, cty: &CTy) -> String {
        match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) => "true".into(),
            PatKind::Bool(b) => format!("({val} == {})", if *b { "true" } else { "false" }),
            PatKind::Int { value, negative } => {
                if *negative {
                    if *value == (i64::MAX as u64) + 1 {
                        format!("({val} == INT64_MIN)")
                    } else if *cty == CTy::I32 && *value == (i32::MAX as u64) + 1 {
                        format!("({val} == INT32_MIN)")
                    } else {
                        format!("({val} == -({value}LL))")
                    }
                } else {
                    match cty {
                        CTy::U64 => format!("({val} == {value}ULL)"),
                        CTy::U32 => format!("({val} == {value}U)"),
                        CTy::U8 => format!("({val} == (uint8_t){value}U)"),
                        CTy::I32 => format!("({val} == (int32_t){value})"),
                        _ => format!("({val} == {value}LL)"),
                    }
                }
            }
            PatKind::Ctor { args, .. } => {
                let tag = self.ann.patterns.get(&pat.span.start).copied().unwrap_or(0);
                let mut conds = vec![format!("({val}.tag == {tag})")];
                match cty {
                    CTy::Option(inner) => {
                        if let Some(sub) = args.first() {
                            let c = self.pat_cond(sub, &format!("{val}.val"), inner);
                            if c != "true" {
                                conds.push(c);
                            }
                        }
                    }
                    CTy::Result(ok, err) => {
                        if let Some(sub) = args.first() {
                            let (field, sub_cty) = if tag == 0 {
                                (format!("{val}.u.ok"), ok.as_ref())
                            } else {
                                (format!("{val}.u.err"), err.as_ref())
                            };
                            let c = self.pat_cond(sub, &field, sub_cty);
                            if c != "true" {
                                conds.push(c);
                            }
                        }
                    }
                    CTy::Union(uid) => {
                        if let Some(Iface::Union { variants, .. }) = &self.ws.ifaces[*uid as usize]
                            && let Some((_, ps)) = variants.get(tag as usize)
                        {
                            for (pi, (sub, pty)) in args.iter().zip(ps).enumerate() {
                                let pt = self.reg.lower_ty_ro(pty);
                                let field = format!("{val}.u.v{tag}.f{pi}");
                                let c = self.pat_cond(sub, &field, &pt);
                                if c != "true" {
                                    conds.push(c);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                conds.join(" && ")
            }
            PatKind::Or(alts) => {
                let parts: Vec<String> = alts
                    .iter()
                    .map(|p| format!("({})", self.pat_cond(p, val, cty)))
                    .collect();
                parts.join(" || ")
            }
            PatKind::Text(_) => "false".into(),
        }
    }

    fn emit_pat_binds(&mut self, pat: &Pattern, val: &str, cty: &CTy) {
        match &pat.kind {
            PatKind::Bind(ident) => {
                if &*ident.text == "_" || *cty == CTy::Unit {
                    return;
                }
                let cname = self.fresh(&format!("b_{}_", sanitize_c_ident(&ident.text)));
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}{} {cname} = {val};", self.reg.c_name(cty));
                self.bind_var(&ident.text, cname);
            }
            PatKind::Ctor { args, .. } => {
                let tag = self.ann.patterns.get(&pat.span.start).copied().unwrap_or(0);
                match cty {
                    CTy::Option(inner) => {
                        if let Some(sub) = args.first() {
                            self.emit_pat_binds(sub, &format!("{val}.val"), inner);
                        }
                    }
                    CTy::Result(ok, err) => {
                        if let Some(sub) = args.first() {
                            if tag == 0 {
                                self.emit_pat_binds(sub, &format!("{val}.u.ok"), ok);
                            } else {
                                self.emit_pat_binds(sub, &format!("{val}.u.err"), err);
                            }
                        }
                    }
                    CTy::Union(uid) => {
                        if let Some(Iface::Union { variants, .. }) = &self.ws.ifaces[*uid as usize]
                            && let Some((_, ps)) = variants.get(tag as usize)
                        {
                            for (pi, (sub, pty)) in args.iter().zip(ps).enumerate() {
                                let pt = self.reg.lower_ty_ro(pty);
                                let field = format!("{val}.u.v{tag}.f{pi}");
                                self.emit_pat_binds(sub, &field, &pt);
                            }
                        }
                    }
                    _ => {}
                }
            }
            PatKind::Wild
            | PatKind::Int { .. }
            | PatKind::Bool(_)
            | PatKind::Or(_)
            | PatKind::Text(_) => {}
        }
    }

    fn emit_expr(&mut self, id: ExprId) -> Result<String, String> {
        let e = self.ex(id);
        let cty = self.cty_of(id);
        match &e.kind {
            ExprKind::Unit => Ok("((uint8_t)0)".into()),
            ExprKind::Bool(b) => Ok(if *b { "true" } else { "false" }.into()),
            ExprKind::Byte(b) => Ok(format!("((uint8_t){b}U)")),
            ExprKind::Int(v) => Ok(match cty {
                CTy::U8 => format!("((uint8_t){v}U)"),
                CTy::I32 => format!("((int32_t){v}LL)"),
                CTy::U32 => format!("((uint32_t){v}ULL)"),
                CTy::U64 => format!("((uint64_t){v}ULL)"),
                _ => format!("((int64_t){v}ULL)"),
            }),
            ExprKind::Float(f) => {
                if f.is_nan() {
                    Ok("(0.0 / 0.0)".into())
                } else if f.is_infinite() {
                    Ok(if f.is_sign_positive() {
                        "(1.0 / 0.0)"
                    } else {
                        "(-1.0 / 0.0)"
                    }
                    .into())
                } else {
                    Ok(format!("({f:?})"))
                }
            }
            ExprKind::Bytes(bytes) => {
                if bytes.is_empty() {
                    return Ok("((RiftSlice){ NULL, 0 })".into());
                }
                let arr = self.fresh("bytes_");
                let ind = self.ind();
                let vals: Vec<String> = bytes.iter().map(|b| format!("{b}U")).collect();
                let _ = writeln!(
                    self.out,
                    "{ind}static const uint8_t {arr}[] = {{ {} }};",
                    vals.join(", ")
                );
                Ok(format!("((RiftSlice){{ {arr}, {}LL }})", bytes.len()))
            }
            ExprKind::Name(n) => {
                if let Res::Variant(tag) = self.ann.res[id.0 as usize] {
                    return Ok(self.emit_nullary_variant(&cty, tag));
                }
                let cname = self
                    .lookup_var(&n.text)
                    .ok_or_else(|| format!("unbound variable `{}`", n.text))?;
                Ok(cname.to_string())
            }
            ExprKind::Field(base, fname) => {
                if let Res::Variant(tag) = self.ann.res[id.0 as usize] {
                    return Ok(self.emit_nullary_variant(&cty, tag));
                }
                let b = self.emit_expr(*base)?;
                match self.ty_of(*base) {
                    Ty::Named(tid, _) => match &self.ws.ifaces[*tid as usize] {
                        Some(Iface::Nominal { .. }) => Ok(b),
                        Some(Iface::Record { .. }) => {
                            Ok(format!("({b}).{}", sanitize_field_ident(&fname.text)))
                        }
                        _ => Err(format!("unsupported field access `.{}`", fname.text)),
                    },
                    _ => Err(format!("unsupported field access `.{}`", fname.text)),
                }
            }
            ExprKind::Record { base, fields, .. } => {
                let tmp = self.fresh("rec_");
                let ind = self.ind();
                let cname = self.reg.c_name(&cty);
                if let Some(b) = base {
                    let bv = self.emit_expr(*b)?;
                    let _ = writeln!(self.out, "{ind}{cname} {tmp} = {bv};");
                } else {
                    let _ = writeln!(self.out, "{ind}{cname} {tmp} = {{0}};");
                }
                for (fname, fexpr) in fields {
                    let fv = self.emit_expr(*fexpr)?;
                    let _ = writeln!(
                        self.out,
                        "{ind}{tmp}.{} = {fv};",
                        sanitize_field_ident(&fname.text)
                    );
                }
                Ok(tmp)
            }
            ExprKind::Unary(op, x) => {
                if *op == UnOp::Neg
                    && let ExprKind::Int(v) = self.ex(*x).kind
                {
                    return Ok(match cty {
                        CTy::I32 if v == (i32::MAX as u64) + 1 => "INT32_MIN".into(),
                        CTy::I32 => format!("((int32_t)-({v}LL))"),
                        _ if v == (i64::MAX as u64) + 1 => "INT64_MIN".into(),
                        _ => format!("((int64_t)-({v}LL))"),
                    });
                }
                let xv = self.emit_expr(*x)?;
                match op {
                    UnOp::Not => Ok(format!("(!({xv}))")),
                    UnOp::BitNot => Ok(format!("(({})(~({xv})))", self.reg.c_name(&cty))),
                    UnOp::Neg => {
                        if cty == CTy::F64 {
                            return Ok(format!("(-({xv}))"));
                        }
                        let proved = self.proofs.is_proved(e.span, StopKind::Overflow, 0);
                        let tmp = self.fresh("neg_");
                        let ind = self.ind();
                        let tname = self.reg.c_name(&cty);
                        let _ = writeln!(self.out, "{ind}{tname} {tmp} = {xv};");
                        if !proved {
                            let min_const = if cty == CTy::I32 {
                                "INT32_MIN"
                            } else {
                                "INT64_MIN"
                            };
                            let _ = writeln!(
                                self.out,
                                "{ind}if ({tmp} == {min_const}) {{ RIFT_TRAP(); }}"
                            );
                        }
                        Ok(format!("(({tname})(-{tmp}))"))
                    }
                }
            }
            ExprKind::Binary(op, l, r) => self.emit_binary(e.span, *op, *l, *r, &cty),
            ExprKind::Index(base, index) => {
                let bv = self.emit_expr(*base)?;
                let bvar = self.materialize(&CTy::Bytes, "bs_", bv);
                let iv = self.emit_expr(*index)?;
                let ivar = self.materialize(&CTy::I64, "idx_", iv);
                let ind = self.ind();
                if !self.proofs.is_proved(e.span, StopKind::Index, 0) {
                    let _ = writeln!(
                        self.out,
                        "{ind}if ({ivar} < 0 || {ivar} >= {bvar}.len) {{ RIFT_TRAP(); }}"
                    );
                }
                Ok(format!("{bvar}.ptr[{ivar}]"))
            }
            ExprKind::If(c, a, b) => {
                let cv = self.emit_expr(*c)?;
                let tmp = self.fresh("ifv_");
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}{} {tmp} = {{0}};", self.reg.c_name(&cty));
                let _ = writeln!(self.out, "{ind}if ({cv}) {{");
                self.indent += 1;
                let av = self.emit_expr(*a)?;
                let ind2 = self.ind();
                let _ = writeln!(self.out, "{ind2}{tmp} = {av};");
                self.indent -= 1;
                let _ = writeln!(self.out, "{ind}}} else {{");
                self.indent += 1;
                let bv = self.emit_expr(*b)?;
                let _ = writeln!(self.out, "{ind2}{tmp} = {bv};");
                self.indent -= 1;
                let _ = writeln!(self.out, "{ind}}}");
                Ok(tmp)
            }
            ExprKind::Block(blk, val) => {
                let tmp = self.fresh("blk_");
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}{} {tmp} = {{0}};", self.reg.c_name(&cty));
                let _ = writeln!(self.out, "{ind}{{");
                self.indent += 1;
                self.scopes.push(HashMap::new());
                for s in &blk.stmts {
                    self.emit_stmt(s)?;
                }
                if let Some(v) = val {
                    let vv = self.emit_expr(*v)?;
                    let ind2 = self.ind();
                    let _ = writeln!(self.out, "{ind2}{tmp} = {vv};");
                }
                self.scopes.pop();
                self.indent -= 1;
                let _ = writeln!(self.out, "{ind}}}");
                Ok(tmp)
            }
            ExprKind::Match(scrut, arms) => {
                let scty = self.cty_of(*scrut);
                let sval = self.emit_expr(*scrut)?;
                let svar = self.fresh("mv_");
                let tmp = self.fresh("mres_");
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}{} {svar} = {sval};", self.reg.c_name(&scty));
                let _ = writeln!(self.out, "{ind}{} {tmp} = {{0}};", self.reg.c_name(&cty));
                for (i, (pat, body_expr)) in arms.iter().enumerate() {
                    let cond = self.pat_cond(pat, &svar, &scty);
                    let prefix = if i == 0 { "if" } else { "} else if" };
                    let _ = writeln!(self.out, "{ind}{prefix} ({cond}) {{");
                    self.indent += 1;
                    self.scopes.push(HashMap::new());
                    self.emit_pat_binds(pat, &svar, &scty);
                    let av = self.emit_expr(*body_expr)?;
                    let ind2 = self.ind();
                    let _ = writeln!(self.out, "{ind2}{tmp} = {av};");
                    self.scopes.pop();
                    self.indent -= 1;
                }
                if !arms.is_empty() {
                    let _ = writeln!(self.out, "{ind}}}");
                }
                Ok(tmp)
            }
            ExprKind::Try(inner) => {
                let icty = self.cty_of(*inner);
                let iv = self.emit_expr(*inner)?;
                let tmp = self.fresh("try_");
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}{} {tmp} = {iv};", self.reg.c_name(&icty));
                let ret_cty = self.reg.lower_ty_ro(&self.sig.ret);
                let _ = writeln!(self.out, "{ind}if ({tmp}.tag != 0) {{");
                self.indent += 1;
                match (&icty, &ret_cty) {
                    (CTy::Option(_), CTy::Option(_)) => {
                        let early = format!("(({}){{ .tag = 1 }})", self.reg.c_name(&ret_cty));
                        self.emit_return_val(&ret_cty, &early)?;
                    }
                    (CTy::Result(_, _), CTy::Result(_, _)) => {
                        let early = format!(
                            "(({}){{ .tag = 1, .u = {{ .err = {tmp}.u.err }} }})",
                            self.reg.c_name(&ret_cty)
                        );
                        self.emit_return_val(&ret_cty, &early)?;
                    }
                    _ => return Err("unsupported `?` carrier in `--freestanding`".into()),
                }
                self.indent -= 1;
                let _ = writeln!(self.out, "{ind}}}");
                match icty {
                    CTy::Option(_) => Ok(format!("{tmp}.val")),
                    CTy::Result(_, _) => Ok(format!("{tmp}.u.ok")),
                    _ => unreachable!(),
                }
            }
            ExprKind::Call { args, .. } => self.emit_call(id, e.span, args, &cty),
            ExprKind::Text(_)
            | ExprKind::Format(_)
            | ExprKind::List(_)
            | ExprKind::Lambda(_)
            | ExprKind::Spawn(_)
            | ExprKind::Select(_) => Err(
                "expression kind is not supported in `--freestanding` (must be `profile system`)"
                    .into(),
            ),
        }
    }

    fn emit_nullary_variant(&self, cty: &CTy, tag: u16) -> String {
        let cname = self.reg.c_name(cty);
        format!("(({cname}){{ .tag = {tag} }})")
    }

    fn emit_binary(
        &mut self,
        span: crate::span::Span,
        op: BinOp,
        l: ExprId,
        r: ExprId,
        cty: &CTy,
    ) -> Result<String, String> {
        let lcty = self.cty_of(l);
        if matches!(op, BinOp::And | BinOp::Or) {
            // Preserve short-circuit evaluation without lowering an unreachable RHS.
            if let Some(b) = self.const_bool(l)
                && ((op == BinOp::And && !b) || (op == BinOp::Or && b))
            {
                return Ok(if b { "true" } else { "false" }.into());
            }
            let lv = self.emit_expr(l)?;
            let tmp = self.fresh("sc_");
            let ind = self.ind();
            if op == BinOp::And {
                let _ = writeln!(self.out, "{ind}bool {tmp} = false;");
                let _ = writeln!(self.out, "{ind}if ({lv}) {{");
                self.indent += 1;
                let rv = self.emit_expr(r)?;
                let ind2 = self.ind();
                let _ = writeln!(self.out, "{ind2}{tmp} = {rv};");
                self.indent -= 1;
                let _ = writeln!(self.out, "{ind}}}");
            } else {
                let _ = writeln!(self.out, "{ind}bool {tmp} = true;");
                let _ = writeln!(self.out, "{ind}if (!({lv})) {{");
                self.indent += 1;
                let rv = self.emit_expr(r)?;
                let ind2 = self.ind();
                let _ = writeln!(self.out, "{ind2}{tmp} = {rv};");
                self.indent -= 1;
                let _ = writeln!(self.out, "{ind}}}");
            }
            return Ok(tmp);
        }

        let rcty = self.cty_of(r);
        let lv_raw = self.emit_expr(l)?;
        let lv = self.materialize(&lcty, "lhs_", lv_raw);
        let rv_raw = self.emit_expr(r)?;
        let rv = self.materialize(&rcty, "rhs_", rv_raw);

        match op {
            BinOp::Eq | BinOp::Ne => {
                if !lcty.is_primitive() && lcty != CTy::Bytes {
                    self.needed_eq.insert(lcty.clone());
                }
                let eq = emit_eq_expr(self.reg, &lcty, &lv, &rv);
                Ok(if op == BinOp::Eq {
                    eq
                } else {
                    format!("(!({eq}))")
                })
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                Ok(format!("(({lv}) {} ({rv}))", op.symbol()))
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                let t = self.reg.c_name(cty);
                Ok(format!("(({t})(({lv}) {} ({rv})))", op.symbol()))
            }
            BinOp::Shl | BinOp::Shr => {
                let width: i64 = match cty {
                    CTy::U8 => 8,
                    CTy::I32 | CTy::U32 => 32,
                    _ => 64,
                };
                let lvar = self.fresh("shl_");
                let rvar = self.fresh("shr_");
                let ind = self.ind();
                let t = self.reg.c_name(cty);
                let _ = writeln!(self.out, "{ind}{t} {lvar} = {lv};");
                let _ = writeln!(self.out, "{ind}int64_t {rvar} = {rv};");
                if !self.proofs.is_proved(span, StopKind::Shift, 0) {
                    let _ = writeln!(
                        self.out,
                        "{ind}if ({rvar} < 0 || {rvar} >= {width}) {{ RIFT_TRAP(); }}"
                    );
                }
                if op == BinOp::Shl {
                    let u = unsigned_c_type(cty);
                    Ok(format!("(({t})((({u}){lvar}) << {rvar}))"))
                } else {
                    Ok(format!("(({t})({lvar} >> {rvar}))"))
                }
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                if *cty == CTy::F64 {
                    return Ok(format!("(({lv}) {} ({rv}))", op.symbol()));
                }
                let t = self.reg.c_name(cty);
                if self.proofs.is_proved(span, StopKind::Overflow, 0) {
                    return Ok(format!("(({t})(({lv}) {} ({rv})))", op.symbol()));
                }
                let res = self.fresh("ov_");
                let ind = self.ind();
                let builtin = match op {
                    BinOp::Add => "__builtin_add_overflow",
                    BinOp::Sub => "__builtin_sub_overflow",
                    BinOp::Mul => "__builtin_mul_overflow",
                    _ => unreachable!(),
                };
                let _ = writeln!(self.out, "{ind}{t} {res} = 0;");
                let _ = writeln!(
                    self.out,
                    "{ind}if ({builtin}(({t})({lv}), ({t})({rv}), &{res})) {{ RIFT_TRAP(); }}"
                );
                Ok(res)
            }
            BinOp::Div | BinOp::Rem => {
                if *cty == CTy::F64 {
                    if op == BinOp::Rem {
                        return Err(
                            "freestanding C backend does not support floating-point remainder (`F64 % F64`)"
                                .into(),
                        );
                    }
                    return Ok(format!("(({lv}) / ({rv}))"));
                }
                let t = self.reg.c_name(cty);
                let lvar = self.fresh("dl_");
                let rvar = self.fresh("dr_");
                let ind = self.ind();
                let _ = writeln!(self.out, "{ind}{t} {lvar} = {lv};");
                let _ = writeln!(self.out, "{ind}{t} {rvar} = {rv};");
                if !self.proofs.is_proved(span, StopKind::ZeroDivision, 0) {
                    let _ = writeln!(self.out, "{ind}if ({rvar} == 0) {{ RIFT_TRAP(); }}");
                }
                if matches!(cty, CTy::I32 | CTy::I64)
                    && !self.proofs.is_proved(span, StopKind::Overflow, 0)
                {
                    let min_c = if *cty == CTy::I32 {
                        "INT32_MIN"
                    } else {
                        "INT64_MIN"
                    };
                    let _ = writeln!(
                        self.out,
                        "{ind}if ({lvar} == {min_c} && {rvar} == -1) {{ RIFT_TRAP(); }}"
                    );
                }
                Ok(format!("(({t})({lvar} {} {rvar}))", op.symbol()))
            }
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    fn emit_call(
        &mut self,
        id: ExprId,
        span: crate::span::Span,
        args: &[ExprId],
        ret_cty: &CTy,
    ) -> Result<String, String> {
        match self.ann.res[id.0 as usize] {
            Res::Nominal => self.emit_expr(args[0]),
            Res::Refine(range) => {
                let arg = self.emit_expr(args[0])?;
                let x = self.materialize(&self.cty_of(args[0]), "checked_", arg);
                let cname = self.reg.c_name(ret_cty);
                let bound = |n: i64| {
                    if n == i64::MIN {
                        "INT64_MIN".into()
                    } else {
                        format!("{n}LL")
                    }
                };
                let (lo, hi) = (bound(range.lo), bound(range.hi));
                Ok(format!(
                    "(({x} >= {lo} && {x} <= {hi}) ? ({cname}){{ .tag = 0, .val = {x} }} : ({cname}){{ .tag = 1 }})"
                ))
            }
            Res::Variant(tag) => {
                let mut vals = Vec::with_capacity(args.len());
                for &a in args {
                    let acty = self.cty_of(a);
                    let v = self.emit_expr(a)?;
                    vals.push(self.materialize(&acty, "varg_", v));
                }
                let cname = self.reg.c_name(ret_cty);
                match ret_cty {
                    CTy::Option(_) => {
                        if tag == 0 {
                            Ok(format!("(({cname}){{ .tag = 0, .val = {} }})", vals[0]))
                        } else {
                            Ok(format!("(({cname}){{ .tag = 1 }})"))
                        }
                    }
                    CTy::Result(_, _) => {
                        if tag == 0 {
                            Ok(format!(
                                "(({cname}){{ .tag = 0, .u = {{ .ok = {} }} }})",
                                vals[0]
                            ))
                        } else {
                            Ok(format!(
                                "(({cname}){{ .tag = 1, .u = {{ .err = {} }} }})",
                                vals[0]
                            ))
                        }
                    }
                    CTy::Union(_) => {
                        if vals.is_empty() {
                            Ok(format!("(({cname}){{ .tag = {tag} }})"))
                        } else {
                            let fields: Vec<String> = vals
                                .iter()
                                .enumerate()
                                .map(|(i, v)| format!(".f{i} = {v}"))
                                .collect();
                            Ok(format!(
                                "(({cname}){{ .tag = {tag}, .u = {{ .v{tag} = {{ {} }} }} }})",
                                fields.join(", ")
                            ))
                        }
                    }
                    _ => Err("invalid variant return type in `--freestanding`".into()),
                }
            }
            Res::Call(callee_id) => {
                let h = self.ws.headers[callee_id as usize]
                    .as_ref()
                    .ok_or("missing callee header")?;
                let Some(Iface::Function(csig)) = &self.ws.ifaces[callee_id as usize] else {
                    return Err("callee is not a function".into());
                };
                let mut eval_args = Vec::with_capacity(args.len());
                for (i, &a) in args.iter().enumerate() {
                    let v = self.emit_expr(a)?;
                    if csig.inout.contains(&(i as u16)) {
                        eval_args.push(v);
                    } else {
                        let acty = self.cty_of(a);
                        eval_args.push(self.materialize(&acty, "arg_", v));
                    }
                }
                if let Some(ec) = &csig.extern_c {
                    let call_args: Vec<String> = eval_args
                        .iter()
                        .zip(&csig.params)
                        .map(|(v, (_, pty))| {
                            if *pty == Ty::Bytes {
                                format!("({v}).ptr")
                            } else {
                                v.clone()
                            }
                        })
                        .collect();
                    let call = format!("{}({})", ec.symbol, call_args.join(", "));
                    if *ret_cty == CTy::Unit {
                        let ind = self.ind();
                        let _ = writeln!(self.out, "{ind}{call};");
                        return Ok("((uint8_t)0)".into());
                    }
                    return Ok(self.materialize(ret_cty, "call_", call));
                }
                if Some(h.module) == self.ws.prelude && csig.is_extern {
                    return self.emit_prelude_builtin(&h.name, span, &eval_args, ret_cty);
                }
                let cname = exported_fn_cname(self.ws, callee_id);
                let call_args: Vec<String> = eval_args
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        if csig.inout.contains(&(i as u16)) {
                            format!("&({v})")
                        } else {
                            v.clone()
                        }
                    })
                    .collect();
                let call = format!("{cname}({})", call_args.join(", "));
                if *ret_cty == CTy::Unit {
                    let ind = self.ind();
                    let _ = writeln!(self.out, "{ind}{call};");
                    Ok("((uint8_t)0)".into())
                } else {
                    Ok(self.materialize(ret_cty, "call_", call))
                }
            }
            _ => Err("unsupported call target in `--freestanding`".into()),
        }
    }

    fn emit_prelude_builtin(
        &mut self,
        name: &str,
        span: crate::span::Span,
        args: &[String],
        ret_cty: &CTy,
    ) -> Result<String, String> {
        let ind = self.ind();
        let ret_name = self.reg.c_name(ret_cty);
        match name {
            // Fixed-width conversions & wrapping ops
            "int_of_u8" | "int_of_i32" | "int_of_u32" => Ok(format!("((int64_t)({}))", args[0])),
            "u8_wrap" => Ok(format!("((uint8_t)({}))", args[0])),
            "i32_wrap" => Ok(format!("((int32_t)({}))", args[0])),
            "u32_wrap" => Ok(format!("((uint32_t)({}))", args[0])),
            "u64_bits" => Ok(format!("((uint64_t)({}))", args[0])),
            "int_bits" => Ok(format!("((int64_t)({}))", args[0])),
            "int_add_wrapping" => Ok(format!(
                "((int64_t)((uint64_t)({}) + (uint64_t)({})))",
                args[0], args[1]
            )),
            "int_sub_wrapping" => Ok(format!(
                "((int64_t)((uint64_t)({}) - (uint64_t)({})))",
                args[0], args[1]
            )),
            "int_mul_wrapping" => Ok(format!(
                "((int64_t)((uint64_t)({}) * (uint64_t)({})))",
                args[0], args[1]
            )),
            "u64_add_wrapping" => Ok(format!("((uint64_t)(({}) + ({})))", args[0], args[1])),
            "u64_sub_wrapping" => Ok(format!("((uint64_t)(({}) - ({})))", args[0], args[1])),
            "u64_mul_wrapping" => Ok(format!("((uint64_t)(({}) * ({})))", args[0], args[1])),
            "u32_add_wrapping" => Ok(format!("((uint32_t)(({}) + ({})))", args[0], args[1])),
            "u32_sub_wrapping" => Ok(format!("((uint32_t)(({}) - ({})))", args[0], args[1])),
            "u32_mul_wrapping" => Ok(format!("((uint32_t)(({}) * ({})))", args[0], args[1])),
            // Checked integer arithmetic -> Option<I64>
            "int_add_checked" | "int_sub_checked" | "int_mul_checked" => {
                let builtin = match name {
                    "int_add_checked" => "__builtin_add_overflow",
                    "int_sub_checked" => "__builtin_sub_overflow",
                    _ => "__builtin_mul_overflow",
                };
                let v = self.fresh("chk_");
                let r = self.fresh("opt_");
                let _ = writeln!(self.out, "{ind}int64_t {v} = 0;");
                let _ = writeln!(
                    self.out,
                    "{ind}{ret_name} {r} = {builtin}((int64_t)({}), (int64_t)({}), &{v}) ? ({ret_name}){{ .tag = 1 }} : ({ret_name}){{ .tag = 0, .val = {v} }};",
                    args[0], args[1]
                );
                Ok(r)
            }
            "int_div_checked" | "int_rem_checked" => {
                let op = if name == "int_div_checked" { "/" } else { "%" };
                let a = self.fresh("da_");
                let b = self.fresh("db_");
                let r = self.fresh("opt_");
                let _ = writeln!(self.out, "{ind}int64_t {a} = {};", args[0]);
                let _ = writeln!(self.out, "{ind}int64_t {b} = {};", args[1]);
                let _ = writeln!(
                    self.out,
                    "{ind}{ret_name} {r} = ({b} == 0 || ({a} == INT64_MIN && {b} == -1)) ? ({ret_name}){{ .tag = 1 }} : ({ret_name}){{ .tag = 0, .val = {a} {op} {b} }};"
                );
                Ok(r)
            }
            // Checked narrowing conversions -> Option<T>
            "int_of_u64" => {
                let a = self.fresh("cv_");
                let r = self.fresh("opt_");
                let _ = writeln!(self.out, "{ind}uint64_t {a} = {};", args[0]);
                let _ = writeln!(
                    self.out,
                    "{ind}{ret_name} {r} = ({a} > (uint64_t)INT64_MAX) ? ({ret_name}){{ .tag = 1 }} : ({ret_name}){{ .tag = 0, .val = (int64_t){a} }};"
                );
                Ok(r)
            }
            "u8_of_int" => {
                let a = self.fresh("cv_");
                let r = self.fresh("opt_");
                let _ = writeln!(self.out, "{ind}int64_t {a} = {};", args[0]);
                let _ = writeln!(
                    self.out,
                    "{ind}{ret_name} {r} = ({a} < 0 || {a} > 255) ? ({ret_name}){{ .tag = 1 }} : ({ret_name}){{ .tag = 0, .val = (uint8_t){a} }};"
                );
                Ok(r)
            }
            "i32_of_int" => {
                let a = self.fresh("cv_");
                let r = self.fresh("opt_");
                let _ = writeln!(self.out, "{ind}int64_t {a} = {};", args[0]);
                let _ = writeln!(
                    self.out,
                    "{ind}{ret_name} {r} = ({a} < (int64_t)INT32_MIN || {a} > (int64_t)INT32_MAX) ? ({ret_name}){{ .tag = 1 }} : ({ret_name}){{ .tag = 0, .val = (int32_t){a} }};"
                );
                Ok(r)
            }
            "u32_of_int" => {
                let a = self.fresh("cv_");
                let r = self.fresh("opt_");
                let _ = writeln!(self.out, "{ind}int64_t {a} = {};", args[0]);
                let _ = writeln!(
                    self.out,
                    "{ind}{ret_name} {r} = ({a} < 0 || {a} > (int64_t)UINT32_MAX) ? ({ret_name}){{ .tag = 1 }} : ({ret_name}){{ .tag = 0, .val = (uint32_t){a} }};"
                );
                Ok(r)
            }
            "u64_of_int" => {
                let a = self.fresh("cv_");
                let r = self.fresh("opt_");
                let _ = writeln!(self.out, "{ind}int64_t {a} = {};", args[0]);
                let _ = writeln!(
                    self.out,
                    "{ind}{ret_name} {r} = ({a} < 0) ? ({ret_name}){{ .tag = 1 }} : ({ret_name}){{ .tag = 0, .val = (uint64_t){a} }};"
                );
                Ok(r)
            }
            // Float builtins
            "f64_of_int" => Ok(format!("((double)({}))", args[0])),
            "int_of_f64" => {
                let a = self.fresh("fv_");
                let _ = writeln!(self.out, "{ind}double {a} = {};", args[0]);
                let _ = writeln!(
                    self.out,
                    "{ind}if ({a} != {a} || {a} < -9223372036854775808.0 || {a} >= 9223372036854775808.0) {{ RIFT_TRAP(); }}"
                );
                Ok(format!("((int64_t){a})"))
            }
            "f64_abs" => Ok(format!("(__builtin_fabs({}))", args[0])),
            "f64_floor" => Ok(format!("(__builtin_floor({}))", args[0])),
            "f64_ceil" => Ok(format!("(__builtin_ceil({}))", args[0])),
            "f64_round" => Ok(format!("(__builtin_round({}))", args[0])),
            "f64_sqrt" => Ok(format!("(__builtin_sqrt({}))", args[0])),
            // Zero-copy Bytes builtins
            "bytes_empty" => Ok("((RiftSlice){ NULL, 0 })".into()),
            "bytes_length" => Ok(format!("(({}).len)", args[0])),
            "bytes_slice" => {
                let b = self.fresh("bs_");
                let s = self.fresh("st_");
                let e = self.fresh("en_");
                let _ = writeln!(self.out, "{ind}RiftSlice {b} = {};", args[0]);
                let _ = writeln!(self.out, "{ind}int64_t {s} = {};", args[1]);
                let _ = writeln!(self.out, "{ind}int64_t {e} = {};", args[2]);
                if !self.proofs.is_proved(span, StopKind::Range, 0) {
                    let _ = writeln!(
                        self.out,
                        "{ind}if ({s} < 0 || {e} < {s} || {e} > {b}.len) {{ RIFT_TRAP(); }}"
                    );
                }
                Ok(format!(
                    "((RiftSlice){{ {b}.ptr ? {b}.ptr + {s} : NULL, {e} - {s} }})"
                ))
            }
            "bytes_starts_with" => Ok(format!("rift_slice_starts_with({}, {})", args[0], args[1])),
            "bytes_ends_with" => Ok(format!("rift_slice_ends_with({}, {})", args[0], args[1])),
            "bytes_equal_ignore_ascii_case" => {
                Ok(format!("rift_slice_eq_ascii_ci({}, {})", args[0], args[1]))
            }
            "bytes_find_byte" => {
                let b = self.fresh("bs_");
                let needle = self.fresh("nb_");
                let from = self.fresh("fr_");
                let res = self.fresh("opt_");
                let _ = writeln!(self.out, "{ind}RiftSlice {b} = {};", args[0]);
                let _ = writeln!(self.out, "{ind}uint8_t {needle} = {};", args[1]);
                let _ = writeln!(self.out, "{ind}int64_t {from} = {};", args[2]);
                if !self.proofs.is_proved(span, StopKind::Range, 0) {
                    let _ = writeln!(
                        self.out,
                        "{ind}if ({from} < 0 || {from} > {b}.len) {{ RIFT_TRAP(); }}"
                    );
                }
                let _ = writeln!(self.out, "{ind}{ret_name} {res} = {{ .tag = 1 }};");
                let _ = writeln!(
                    self.out,
                    "{ind}for (int64_t _i = {from}; _i < {b}.len; _i++) {{ if ({b}.ptr[_i] == {needle}) {{ {res}.tag = 0; {res}.val = _i; break; }} }}"
                );
                Ok(res)
            }
            "bytes_u16_le" | "bytes_u16_be" | "bytes_u32_le" | "bytes_u32_be" | "bytes_u64_le"
            | "bytes_u64_be" => {
                let width: i64 = if name.contains("u16") {
                    2
                } else if name.contains("u32") {
                    4
                } else {
                    8
                };
                let b = self.fresh("bs_");
                let at = self.fresh("at_");
                let _ = writeln!(self.out, "{ind}RiftSlice {b} = {};", args[0]);
                let _ = writeln!(self.out, "{ind}int64_t {at} = {};", args[1]);
                if !self.proofs.is_proved(span, StopKind::Index, 0) {
                    let _ = writeln!(
                        self.out,
                        "{ind}if ({at} < 0 || {b}.len < {width} || {at} > {b}.len - {width}) {{ RIFT_TRAP(); }}"
                    );
                }
                let helper = format!("rift_{name}_unchecked");
                Ok(format!("{helper}({b}.ptr + {at})"))
            }
            // Explicit C memory helpers (zero libc)
            "c_read_u64" => {
                let p = self.fresh("cp_");
                let o = self.fresh("co_");
                let _ = writeln!(self.out, "{ind}uint64_t {p} = {};", args[0]);
                let _ = writeln!(self.out, "{ind}int64_t {o} = {};", args[1]);
                let _ = writeln!(self.out, "{ind}if ({p} == 0 || {o} < 0) {{ RIFT_TRAP(); }}");
                Ok(format!(
                    "rift_read_u64_unaligned((const uint8_t *)(uintptr_t)({p} + (uint64_t){o}))"
                ))
            }
            "c_write_u64" => {
                let p = self.fresh("cp_");
                let o = self.fresh("co_");
                let v = self.fresh("cv_");
                let _ = writeln!(self.out, "{ind}uint64_t {p} = {};", args[0]);
                let _ = writeln!(self.out, "{ind}int64_t {o} = {};", args[1]);
                let _ = writeln!(self.out, "{ind}uint64_t {v} = {};", args[2]);
                let _ = writeln!(self.out, "{ind}if ({p} == 0 || {o} < 0) {{ RIFT_TRAP(); }}");
                let _ = writeln!(
                    self.out,
                    "{ind}rift_write_u64_unaligned((uint8_t *)(uintptr_t)({p} + (uint64_t){o}), {v});"
                );
                Ok("((uint8_t)0)".into())
            }
            "c_read_bytes" => {
                let p = self.fresh("cp_");
                let l = self.fresh("cl_");
                let _ = writeln!(self.out, "{ind}uint64_t {p} = {};", args[0]);
                let _ = writeln!(self.out, "{ind}int64_t {l} = {};", args[1]);
                let _ = writeln!(
                    self.out,
                    "{ind}if ({l} < 0 || ({l} > 0 && {p} == 0)) {{ RIFT_TRAP(); }}"
                );
                Ok(format!(
                    "((RiftSlice){{ (const uint8_t *)(uintptr_t){p}, {l} }})"
                ))
            }
            "c_write_bytes" => {
                let p = self.fresh("cp_");
                let o = self.fresh("co_");
                let d = self.fresh("cd_");
                let _ = writeln!(self.out, "{ind}uint64_t {p} = {};", args[0]);
                let _ = writeln!(self.out, "{ind}int64_t {o} = {};", args[1]);
                let _ = writeln!(self.out, "{ind}RiftSlice {d} = {};", args[2]);
                let _ = writeln!(
                    self.out,
                    "{ind}if ({o} < 0 || ({d}.len > 0 && {p} == 0)) {{ RIFT_TRAP(); }}"
                );
                let _ = writeln!(
                    self.out,
                    "{ind}for (int64_t _i = 0; _i < {d}.len; _i++) {{ ((uint8_t *)(uintptr_t)({p} + (uint64_t){o}))[_i] = {d}.ptr[_i]; }}"
                );
                Ok("((uint8_t)0)".into())
            }
            other => Err(format!(
                "prelude function `{other}` is not supported in `--freestanding`"
            )),
        }
    }
}

fn unsigned_c_type(cty: &CTy) -> &'static str {
    match cty {
        CTy::U8 => "uint8_t",
        CTy::I32 | CTy::U32 => "uint32_t",
        _ => "uint64_t",
    }
}

const FREESTANDING_HEADER: &str = r#"/* Generated by Stack0 Rift (`rift build --freestanding`).
 * Freestanding C11: zero libc, zero heap allocation, zero runtime. */
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

#ifndef RIFT_TRAP
#define RIFT_TRAP() __builtin_trap()
#endif

#if defined(__GNUC__) || defined(__clang__)
#define RIFT_UNUSED __attribute__((unused))
#else
#define RIFT_UNUSED
#endif

typedef struct {
  const uint8_t *ptr;
  int64_t len;
} RiftSlice;

RIFT_UNUSED static inline bool rift_slice_eq(RiftSlice a, RiftSlice b) {
  if (a.len != b.len) return false;
  for (int64_t i = 0; i < a.len; i++) {
    if (a.ptr[i] != b.ptr[i]) return false;
  }
  return true;
}

RIFT_UNUSED static inline bool rift_slice_starts_with(RiftSlice a, RiftSlice prefix) {
  if (prefix.len > a.len) return false;
  for (int64_t i = 0; i < prefix.len; i++) {
    if (a.ptr[i] != prefix.ptr[i]) return false;
  }
  return true;
}

RIFT_UNUSED static inline bool rift_slice_ends_with(RiftSlice a, RiftSlice suffix) {
  if (suffix.len > a.len) return false;
  int64_t off = a.len - suffix.len;
  for (int64_t i = 0; i < suffix.len; i++) {
    if (a.ptr[off + i] != suffix.ptr[i]) return false;
  }
  return true;
}

RIFT_UNUSED static inline uint8_t rift_ascii_lower(uint8_t c) {
  return (c >= 'A' && c <= 'Z') ? (uint8_t)(c + 32) : c;
}

RIFT_UNUSED static inline bool rift_slice_eq_ascii_ci(RiftSlice a, RiftSlice b) {
  if (a.len != b.len) return false;
  for (int64_t i = 0; i < a.len; i++) {
    if (rift_ascii_lower(a.ptr[i]) != rift_ascii_lower(b.ptr[i])) return false;
  }
  return true;
}

RIFT_UNUSED static inline int64_t rift_bytes_u16_le_unchecked(const uint8_t *p) {
  return (int64_t)((uint16_t)p[0] | ((uint16_t)p[1] << 8));
}

RIFT_UNUSED static inline int64_t rift_bytes_u16_be_unchecked(const uint8_t *p) {
  return (int64_t)(((uint16_t)p[0] << 8) | (uint16_t)p[1]);
}

RIFT_UNUSED static inline uint32_t rift_bytes_u32_le_unchecked(const uint8_t *p) {
  return (uint32_t)p[0]
       | ((uint32_t)p[1] << 8)
       | ((uint32_t)p[2] << 16)
       | ((uint32_t)p[3] << 24);
}

RIFT_UNUSED static inline uint32_t rift_bytes_u32_be_unchecked(const uint8_t *p) {
  return ((uint32_t)p[0] << 24)
       | ((uint32_t)p[1] << 16)
       | ((uint32_t)p[2] << 8)
       | (uint32_t)p[3];
}

RIFT_UNUSED static inline uint64_t rift_bytes_u64_le_unchecked(const uint8_t *p) {
  return (uint64_t)p[0]
       | ((uint64_t)p[1] << 8)
       | ((uint64_t)p[2] << 16)
       | ((uint64_t)p[3] << 24)
       | ((uint64_t)p[4] << 32)
       | ((uint64_t)p[5] << 40)
       | ((uint64_t)p[6] << 48)
       | ((uint64_t)p[7] << 56);
}

RIFT_UNUSED static inline uint64_t rift_bytes_u64_be_unchecked(const uint8_t *p) {
  return ((uint64_t)p[0] << 56)
       | ((uint64_t)p[1] << 48)
       | ((uint64_t)p[2] << 40)
       | ((uint64_t)p[3] << 32)
       | ((uint64_t)p[4] << 24)
       | ((uint64_t)p[5] << 16)
       | ((uint64_t)p[6] << 8)
       | (uint64_t)p[7];
}

RIFT_UNUSED static inline uint64_t rift_read_u64_unaligned(const uint8_t *p) {
  return rift_bytes_u64_le_unchecked(p);
}

RIFT_UNUSED static inline void rift_write_u64_unaligned(uint8_t *p, uint64_t v) {
  p[0] = (uint8_t)(v & 0xffU);
  p[1] = (uint8_t)((v >> 8) & 0xffU);
  p[2] = (uint8_t)((v >> 16) & 0xffU);
  p[3] = (uint8_t)((v >> 24) & 0xffU);
  p[4] = (uint8_t)((v >> 32) & 0xffU);
  p[5] = (uint8_t)((v >> 40) & 0xffU);
  p[6] = (uint8_t)((v >> 48) & 0xffU);
  p[7] = (uint8_t)((v >> 56) & 0xffU);
}

"#;
