//! Select the built-ins for one standalone run. A workspace for editing or
//! completion needs every name, even ones that no source file mentions.

use crate::PRELUDE;
use crate::lexer::Fnv;
use crate::parser::split_file;
use crate::span::count_newlines;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;

/// What a run looks up by a word of its source. The keys are names of the prelude and of
/// the standard modules, so no source can add keys that collide, and FNV is enough.
type ByName<V> = HashMap<&'static str, V, BuildHasherDefault<Fnv>>;

// The lexer uses ASCII letters, digits and underscores for identifiers.
// Scan comments and strings too. This includes interpolated expressions,
// and a false positive just keeps another definition.
fn words(text: &str) -> impl Iterator<Item = &str> {
    // A byte of a character outside ASCII is no letter, so each word is cut where a
    // character starts.
    let part = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || {
        let start = at + bytes[at..].iter().position(part)?;
        at = (bytes[start..].iter().position(|b| !part(b))).map_or(bytes.len(), |n| start + n);
        Some(&text[start..at])
    })
}

// Only omit plain function declarations. Keep all types (including their
// constructors), and keep anything whose header we do not recognize.
fn function_name(def: &str) -> Option<&str> {
    let line = def.lines().find(|line| !line.starts_with("///"))?;
    let rest = line
        .strip_prefix("extern ")
        .unwrap_or(line)
        .strip_prefix("function ")?;
    let name = rest.split_once(['(', '<'])?.0;
    (words(name).next() == Some(name)).then_some(name)
}

// These names can be introduced by interpolation (check::text_literal),
// the update operations (Workspace::call_kind) or the passes for machine code
// (tir::emptied, tir::ending and tir::fill name `list_push`).
const IMPLICIT: &[&str] = &[
    "text_of_int",
    "text_of_f64",
    "int_of_u8",
    "int_of_i32",
    "int_of_u32",
    "list_set",
    "map_get_or",
    "map_set",
    "list_push",
];

pub(super) fn select(source: &str) -> Option<String> {
    // Bound the extra scan. Large inputs already amortize the prelude cost.
    if source.len() > PRELUDE.len() {
        return None;
    }
    let split = split_file(PRELUDE);
    let mut names = ByName::with_capacity_and_hasher(split.defs.len(), Default::default());
    let mut pending = Vec::new();
    let mut keep = vec![false; split.defs.len()];
    for (i, range) in split.defs.iter().enumerate() {
        if let Some(name) = function_name(&PRELUDE[range.clone()]) {
            if names.insert(name, i).is_some() {
                return None;
            }
        } else {
            pending.push(i);
        }
    }
    // Every imported module is named in the source. Scan the whole module,
    // including any imports of its own. A comment or a shadowed name can
    // only cause extra definitions to be kept.
    let mut sources = vec![source];
    let mut modules: ByName<_> = crate::STD_MODULES.iter().copied().collect();
    while let Some(text) = sources.pop() {
        let imports = text.contains("import");
        for name in words(text) {
            if imports && let Some(module) = modules.remove(name) {
                sources.push(module);
            }
            if let Some(i) = names.remove(name) {
                pending.push(i);
            }
        }
    }
    for &name in IMPLICIT {
        if let Some(i) = names.remove(name) {
            pending.push(i);
        }
    }
    while let Some(i) = pending.pop() {
        keep[i] = true;
        for name in words(&PRELUDE[split.defs[i].clone()]) {
            if let Some(j) = names.remove(name) {
                pending.push(j);
            }
        }
    }
    let mut text = PRELUDE[split.preamble].to_owned();
    for (range, include) in split.defs.into_iter().zip(keep) {
        let def = &PRELUDE[range];
        if include {
            text.push_str(def);
        } else {
            // Preserve line numbers in stack traces and replay diagnostics.
            text.extend(std::iter::repeat_n('\n', count_newlines(def) as usize));
        }
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    #[test]
    fn every_prelude_name_keeps_its_definition_and_source_line() {
        let full = Workspace::build(Vec::new(), 1).0;
        for (id, header) in full.headers.iter().enumerate() {
            let name = &header.as_ref().unwrap().name;
            let reduced = select(name).unwrap();
            let ws = Workspace::standalone("test".into(), String::new(), reduced, 1).0;
            assert_eq!(ws.error_count(), 0, "{name}: {:?}", ws.errors());
            let kept = ws.lookup("prelude", name).unwrap();
            assert_eq!(full.first_line(id as u32), ws.first_line(kept), "{name}");
            assert_eq!(
                full.def_text(id as u32).trim_end(),
                ws.def_text(kept).trim_end()
            );
        }
    }

    #[test]
    fn imported_modules_keep_their_transitive_dependencies() {
        for &(name, _) in crate::STD_MODULES {
            let source = format!("import {name}\nprint(\"ok\")\n");
            let reduced = select(&source).unwrap();
            let ws = Workspace::standalone("test".into(), source, reduced, 1).0;
            assert_eq!(ws.error_count(), 0, "{name}: {:?}", ws.errors());
        }
    }

    #[test]
    fn standalone_runs_keep_implicit_calls_and_retry_errors_with_all_names() {
        let run = |text: &str| Workspace::standalone_run("demo".into(), text.into(), 1);
        let ws = run("print(\"hello\")");
        assert!(ws.lookup("prelude", "net_accept").is_none());
        for &name in IMPLICIT {
            assert!(ws.lookup("prelude", name).is_some(), "{name}");
        }
        let typo = "prnit(\"hello\")";
        let full = Workspace::build_standalone("demo".into(), typo.into(), 1).0;
        assert_eq!(full.errors(), run(typo).errors());
        assert!(!full.errors().is_empty());
        assert!(select(&" ".repeat(PRELUDE.len() + 1)).is_none());
    }
}
