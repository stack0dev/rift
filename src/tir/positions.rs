//! Looks for a key where the program got it, in the private copies of machine code
//! (`native::store::private`) and in compiled programs (`Plan::near_keys`).
//!
//! In `for k in map_keys(m) { .. map_get_or(m, k, 0) .. }` the key at position `i` of the
//! list is that of entry `i` of the map while no key was removed. `Builtin::MapFindNear` and
//! `Builtin::MapGetOrNear` take the position too and compare the key there first, so such a
//! lookup hashes nothing and reads no index. When that entry has another key they are
//! `MapFind` and `MapGetOr`, so a position that is wrong costs one comparison.

use super::loops::Facts;
use super::{Func, Op, Part, Val};
use crate::vm::Builtin;
use std::collections::BTreeSet;

/// How many values of a map are followed, which bounds the work in a large function.
const MOST_FOLLOWED: usize = 64;

/// `f` with the position in each lookup of a key from `map_keys` of the same map, or `None`
/// when it has no such lookup.
#[cfg(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
pub(crate) fn lower(f: &Func, audited: bool) -> Option<Func> {
    let is_keys = |i: &super::Inst| keys_of(&i.op).is_some();
    if !f.blocks.iter().flat_map(|b| &b.insts).any(is_keys) {
        return None;
    }
    let facts = Facts::collect(f);
    let sources = Sources::new(f, &facts);
    let mut out: Option<Func> = None;
    for (bi, block) in f.blocks.iter().enumerate() {
        for (ii, inst) in block.insts.iter().enumerate() {
            let Op::CallExtern {
                builtin: Some(builtin),
                args,
                ..
            } = &inst.op
            else {
                continue;
            };
            let near = match builtin {
                Builtin::MapFind => Builtin::MapFindNear,
                Builtin::MapGetOr => Builtin::MapGetOrNear,
                _ => continue,
            };
            let Some(position) = sources.position(args[0], args[1]) else {
                continue;
            };
            let g = out.get_or_insert_with(|| f.clone());
            if let Op::CallExtern {
                builtin,
                args,
                borrows,
                ..
            } = &mut g.blocks[bi].insts[ii].op
            {
                *builtin = Some(near);
                args.push(position);
                *borrows = near.row().reads();
            }
        }
    }
    let out = out?;
    super::verify(&out, audited).ok()?;
    Some(out)
}

/// The map whose keys `op` lists.
fn keys_of(op: &Op) -> Option<Val> {
    match op {
        Op::CallExtern {
            builtin: Some(Builtin::MapKeys),
            args,
            ..
        } => Some(args[0]),
        _ => None,
    }
}

/// Where the values of a function come from.
pub(crate) struct Sources<'a> {
    facts: &'a Facts<'a>,
    /// For each parameter of a block, the values that jumps pass for it.
    passed: Vec<Vec<Val>>,
}

impl<'a> Sources<'a> {
    pub(crate) fn new(f: &Func, facts: &'a Facts<'a>) -> Self {
        let mut passed = vec![Vec::new(); f.kinds.len()];
        for (block, incoming) in f.blocks.iter().zip(facts.incoming.iter()) {
            for (_, target) in incoming {
                for (&param, &arg) in block.params.iter().zip(&target.args) {
                    passed[param.0 as usize].push(arg);
                }
            }
        }
        Self { facts, passed }
    }

    /// The position of `key` in the list of the keys of `map`, when it was read from that
    /// list.
    pub(crate) fn position(&self, map: Val, key: Val) -> Option<Val> {
        let (list, index) = match *self.facts.def(self.copied(key))? {
            Op::Index { list, index }
            | Op::ListGet { list, index }
            | Op::Borrow {
                holder: list,
                part: Part::Element(index),
            } => (list, index),
            _ => return None,
        };
        let listed = keys_of(self.facts.def(self.copied(list))?)?;
        self.comes_from(map, self.copied(listed)).then_some(index)
    }

    /// The value whose contents `v` has: a copy and a boxed number have those of their source.
    pub(crate) fn copied(&self, mut v: Val) -> Val {
        while let Some(&(Op::Dup { a } | Op::Box { a })) = self.facts.def(v) {
            v = a;
        }
        v
    }

    /// Whether `map` is `listed`, or a later value of the same variable.
    pub(crate) fn comes_from(&self, map: Val, listed: Val) -> bool {
        let mut seen = BTreeSet::new();
        let mut pending = vec![map];
        while let Some(v) = pending.pop() {
            let v = self.copied(v);
            if v == listed {
                return true;
            }
            if seen.len() > MOST_FOLLOWED {
                return false;
            }
            if !seen.insert(v) {
                continue;
            }
            match self.facts.def(v) {
                Some(Op::CallExtern {
                    builtin: Some(Builtin::MapSet),
                    args,
                    ..
                }) => pending.push(args[0]),
                Some(&Op::MapPutAt { map, .. }) => pending.push(map),
                Some(_) => {}
                // A parameter of a block, or of the function, which has none.
                None => pending.extend(&self.passed[v.0 as usize]),
            }
        }
        false
    }
}

#[cfg(all(
    test,
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "macos", target_os = "linux")
))]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// How many lookups of `run` take a position, with `body` in a loop over `map_keys(m)`.
    fn near(before: &str, body: &str) -> usize {
        let source = format!(
            "module t
function run(first: Map<Text, I64>, other: Map<Text, I64>) -> I64 {{
  var m = first
  var total = 0
  {before}
  for k in map_keys(m) {{
    {body}
  }}
  return total + map_size(m)
}}"
        );
        let (ws, _) = Workspace::build(vec![("t.rift".into(), source.clone())], 1);
        let f = ws.typed(ws.lookup("t", "run").unwrap()).expect(&source);
        lower(f, false).map_or(0, |g| {
            (g.blocks.iter().flat_map(|b| &b.insts))
                .filter(|i| {
                    matches!(
                        i.op,
                        Op::CallExtern {
                            builtin: Some(Builtin::MapFindNear | Builtin::MapGetOrNear),
                            ..
                        }
                    )
                })
                .count()
        })
    }

    #[test]
    fn only_lookups_of_a_key_in_the_map_that_listed_it_take_its_position() {
        for (before, body, expected) in [
            ("", "total += map_get_or(m, k, 0)", 1),
            (
                "m = map_set(m, \"a\", 1)",
                "total += map_get_or(m, k, 0)",
                1,
            ),
            ("", "m = map_set(m, k, map_get_or(m, k, 0) + 1)", 1),
            (
                "",
                "total += map_get_or(m, k, 0) + map_get_or(other, k, 0)",
                1,
            ),
            ("", "total += map_get_or(other, k, 0)", 0),
            ("", "total += map_get_or(m, k + \"x\", 0)", 0),
            ("", "total += map_get_or(m, \"a\", 0)", 0),
        ] {
            assert_eq!(near(before, body), expected, "{before} {body}");
        }
    }
}
