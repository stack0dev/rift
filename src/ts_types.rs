//! TypeScript declarations for a checked workspace.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use crate::check::{Iface, IntKind, SymbolId, Ty};
use crate::store::Workspace;

const RESULT: &str =
    "export type RiftResult<T, E> = { ok: true; value: T } | { ok: false; error: E };\n\n";
const RESERVED: [&str; 5] = ["Array", "Map", "Record", "Uint8Array", "RiftResult"];

fn generic(name: &str, args: &[String]) -> String {
    if args.is_empty() {
        name.to_owned()
    } else {
        format!("{name}<{}>", args.join(", "))
    }
}

// JSON uses strings for both Text and Bytes. A generic map must keep the Rift
// key kind when another declaration passes a type argument to it.
type Parameter = (SymbolId, usize);

#[derive(Default)]
struct MapKeys {
    direct: Vec<Parameter>,
    forwarded: HashMap<Parameter, Vec<Parameter>>,
}

impl MapKeys {
    fn visit(&mut self, id: SymbolId, ty: &Ty) {
        match ty {
            Ty::Map(k, v) => {
                if let Ty::Param(i) = **k {
                    self.direct.push((id, i as usize));
                }
                self.visit(id, k);
                self.visit(id, v);
            }
            Ty::Result(t, e) => {
                self.visit(id, t);
                self.visit(id, e);
            }
            Ty::List(t) | Ty::Option(t) => self.visit(id, t),
            Ty::Named(target, args) => {
                for (index, arg) in args.iter().enumerate() {
                    if let Ty::Param(i) = arg {
                        self.forwarded
                            .entry((*target, index))
                            .or_default()
                            .push((id, *i as usize));
                    }
                    self.visit(id, arg);
                }
            }
            _ => (),
        }
    }

    fn parameters(ws: &Workspace) -> HashSet<Parameter> {
        let mut keys = Self::default();
        for (id, iface) in ws.ifaces.iter().enumerate() {
            let id = id as SymbolId;
            match iface {
                Some(Iface::Record { fields, .. }) => {
                    for (_, ty) in fields {
                        keys.visit(id, ty);
                    }
                }
                Some(Iface::Union { variants, .. }) => {
                    for (_, payload) in variants {
                        for ty in payload {
                            keys.visit(id, ty);
                        }
                    }
                }
                _ => (),
            }
        }
        let mut used = HashSet::new();
        while let Some(param) = keys.direct.pop() {
            if used.insert(param)
                && let Some(next) = keys.forwarded.remove(&param)
            {
                keys.direct.extend(next);
            }
        }
        used
    }
}

struct Generator<'a> {
    ws: &'a Workspace,
    json: bool,
    names: &'a HashMap<SymbolId, String>,
    // A prelude type needs a private declaration only if a project type refers to it.
    needed: BTreeSet<SymbolId>,
    result: bool,
    key_params: HashSet<Parameter>,
}

impl Generator<'_> {
    fn types(&mut self, types: &[Ty], params: &[String]) -> Vec<String> {
        types.iter().map(|ty| self.ty(ty, params)).collect()
    }

    fn ty(&mut self, ty: &Ty, params: &[String]) -> String {
        match ty {
            Ty::Unit => "void".into(),
            Ty::Bool => "boolean".into(),
            Ty::Text => "string".into(),
            Ty::Bytes if self.json => "string".into(),
            Ty::Bytes => "Uint8Array".into(),
            Ty::Int(IntKind::I64 | IntKind::U64) if !self.json => "bigint".into(),
            Ty::Int(_) | Ty::F64 => "number".into(),
            Ty::List(t) => format!("Array<{}>", self.ty(t, params)),
            Ty::Option(t) => format!("{} | null", self.ty(t, params)),
            Ty::Map(k, v) => {
                let value = self.ty(v, params);
                if self.json && **k == Ty::Text {
                    return format!("Record<string, {value}>");
                }
                let key = self.ty(k, params);
                if self.json {
                    let pairs = format!("Array<[{key}, {value}]>");
                    if matches!(**k, Ty::Param(_)) {
                        format!("({key}$TextKey extends true ? Record<string, {value}> : {pairs})")
                    } else {
                        pairs
                    }
                } else {
                    format!("Map<{key}, {value}>")
                }
            }
            Ty::Result(ok, err) => {
                self.result = true;
                format!(
                    "RiftResult<{}, {}>",
                    self.ty(ok, params),
                    self.ty(err, params)
                )
            }
            Ty::Named(id, args) => {
                self.needed.insert(*id);
                let mut arguments = self.types(args, params);
                for (i, arg) in args.iter().enumerate() {
                    if self.key_params.contains(&(*id, i)) {
                        arguments.push(match arg {
                            Ty::Text => "true".into(),
                            Ty::Param(n) => format!("{}$TextKey", params[*n as usize]),
                            _ => "false".into(),
                        });
                    }
                }
                generic(&self.names[id], &arguments)
            }
            Ty::Param(i) => params[*i as usize].clone(),
            Ty::Fn(_) | Ty::Task(_) | Ty::Channel(_) | Ty::Listener | Ty::Conn | Ty::UdpSocket => {
                "unknown".into()
            }
            Ty::Error => unreachable!("ts-types needs a checked workspace"),
        }
    }

    fn declaration(&mut self, id: SymbolId, occupied: &HashSet<&str>) -> String {
        let iface = self.ws.ifaces[id as usize].as_ref().unwrap();
        let params = match iface {
            Iface::Record { params, .. } | Iface::Union { params, .. } => params.as_slice(),
            _ => &[],
        };
        let params: Vec<_> = params
            .iter()
            .map(|p| {
                if occupied.contains(p.as_ref()) {
                    format!("{p}$")
                } else {
                    p.to_string()
                }
            })
            .collect();
        let mut parameters = params.clone();
        for (i, p) in params.iter().enumerate() {
            if self.key_params.contains(&(id, i)) {
                parameters.push(format!(
                    "{p}$TextKey extends boolean = [{p}] extends [string] ? true : false"
                ));
            }
        }
        let name = generic(&self.names[&id], &parameters);
        let mut out = String::new();
        let header = self.ws.headers[id as usize].as_ref().unwrap();
        if Some(header.module) != self.ws.prelude {
            out.push_str("export ");
        }
        match iface {
            Iface::Record { fields, .. } => {
                writeln!(out, "interface {name} {{").unwrap();
                for (field, ty) in fields {
                    writeln!(out, "  {field}: {};", self.ty(ty, &params)).unwrap();
                }
                out.push_str("}\n");
            }
            Iface::Union { variants, .. } => {
                write!(out, "type {name} =").unwrap();
                if variants.is_empty() {
                    out.push_str(" never");
                }
                for (tag, payload) in variants {
                    write!(out, "\n  | {{ tag: \"{tag}\"").unwrap();
                    match self.types(payload, &params).as_slice() {
                        [] => (),
                        [ty] => write!(out, "; value: {ty}").unwrap(),
                        many => write!(out, "; values: [{}]", many.join(", ")).unwrap(),
                    }
                    out.push_str(" }");
                }
                out.push_str(";\n");
            }
            Iface::Nominal { inner, .. } => {
                writeln!(out, "type {name} = {};", self.ty(inner, &params)).unwrap()
            }
            _ => unreachable!("only data types have declarations"),
        }
        out
    }
}

/// Generates declarations for project types and types from locked packages.
pub fn generate(ws: &Workspace, json: bool) -> String {
    let mut seen = HashSet::new();
    let mut duplicates = HashSet::new();
    let mut types = Vec::new();
    let mut needed = BTreeSet::new();
    for (id, iface) in ws.ifaces.iter().enumerate() {
        if !matches!(
            iface,
            Some(Iface::Record { .. } | Iface::Union { .. } | Iface::Nominal { .. })
        ) {
            continue;
        }
        let h = ws.headers[id].as_ref().unwrap();
        let builtin = ws.is_builtin_def(id as SymbolId);
        if !builtin {
            needed.insert(id as SymbolId);
            if !seen.insert(&*h.name) {
                duplicates.insert(&*h.name);
            }
        }
        types.push((id as SymbolId, h, builtin));
    }
    let names: HashMap<_, _> = types
        .into_iter()
        .map(|(id, h, prelude)| {
            let name = if prelude
                || duplicates.contains(&*h.name)
                || RESERVED.contains(&h.name.as_ref())
            {
                format!("{}_{}", ws.modules.names[h.module as usize], h.name)
            } else {
                h.name.to_string()
            };
            (id, name)
        })
        .collect();
    let occupied: HashSet<_> = names.values().map(String::as_str).chain(RESERVED).collect();
    let mut g = Generator {
        ws,
        json,
        names: &names,
        needed,
        result: false,
        key_params: if json {
            MapKeys::parameters(ws)
        } else {
            HashSet::new()
        },
    };
    let mut declarations = BTreeMap::new();
    while let Some(id) = g.needed.pop_first() {
        declarations
            .entry(&names[&id])
            .or_insert_with(|| g.declaration(id, &occupied));
    }
    let mut output = if g.result {
        RESULT.into()
    } else {
        String::new()
    };
    for declaration in declarations.into_values() {
        output.push_str(&declaration);
        output.push('\n');
    }
    output.pop();
    output
}
