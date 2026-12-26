//! Which calls of `list_slice` take their list.
//!
//! `list_slice` takes its list, so that the last use of a list with one reference shortens
//! it in place (`Items::into_slice`). A call that takes a list something else holds would
//! add a reference and give it up for nothing, and tasks that slice one shared list would
//! all write its count. Such a call is `Builtin::ListPart`, which only reads the list:
//!
//! - when the list is used after the call;
//! - when the list was read from a record, a case, or another list, which still holds it;
//! - when the list is a capture, which the function value holds.
//!
//! A parameter whose last use is a slice is taken, so a function that shortens the list it
//! is given does it in place. This runs on the form `lower_body` builds, before `lend`
//! reads which parameters it takes.

use super::live::liveness;
use super::{Func, Op, Val};
use crate::vm::Builtin;

/// Makes each `list_slice` of `func` that need not take its list read it. `captures` are
/// the parameters that are captures of a function value.
pub(super) fn read_kept(func: &mut Func, captures: &[Val]) {
    let slice = |op: &Op| match op {
        Op::CallExtern {
            builtin: Some(Builtin::ListSlice),
            args,
            ..
        } => Some(args[0]),
        _ => None,
    };
    if !(func.blocks.iter().flat_map(|b| &b.insts)).any(|i| slice(&i.op).is_some()) {
        return;
    }
    let mut held = vec![false; func.kinds.len()];
    for v in captures {
        held[v.0 as usize] = true;
    }
    for inst in func.blocks.iter().flat_map(|b| &b.insts) {
        if let (Some(d), Op::Field { .. } | Op::Payload { .. } | Op::Index { .. }) =
            (inst.dst, &inst.op)
        {
            held[d.0 as usize] = true;
        }
    }
    let live = liveness(func);
    for (block, live_out) in func.blocks.iter_mut().zip(live.live_out) {
        // The values read after the current instruction.
        let mut after = live_out;
        block.end.each_operand(|v, _| after.insert(v));
        for inst in block.insts.iter_mut().rev() {
            if let Some(list) = slice(&inst.op)
                && (after.contains(list) || held[list.0 as usize])
                && let Op::CallExtern {
                    builtin, borrows, ..
                } = &mut inst.op
            {
                *builtin = Some(Builtin::ListPart);
                *borrows = Builtin::ListPart.row().reads();
            }
            inst.op.each_operand(|v, _| after.insert(v));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Workspace;

    /// For each `list_slice` of `t.f` and then of its function values, in order: whether
    /// the call takes its list.
    fn takes(src: &str) -> Vec<bool> {
        let src =
            format!("module t\n\ntype H = record {{\n  xs: List<I64>\n  n: I64\n}}\n\n{src}\n");
        let (ws, _) = Workspace::build(vec![("t.rift".into(), src)], 1);
        let f = ws.typed(ws.lookup("t", "f").unwrap()).unwrap();
        (std::iter::once(f).chain(&f.lambdas))
            .flat_map(|f| f.blocks.iter().flat_map(|b| &b.insts))
            .filter_map(|i| match &i.op {
                Op::CallExtern { builtin, .. } => match builtin {
                    Some(Builtin::ListSlice) => Some(true),
                    Some(Builtin::ListPart) => Some(false),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_slice_at_the_last_use_of_a_variable_or_a_parameter_takes_the_list() {
        for body in [
            "function f(xs: List<I64>) -> List<I64> { return list_slice(xs, 0, 1) }",
            "function f(n: I64) -> List<I64> {\n  var xs = list_range(0, n)\n  while list_length(xs) > 1 { xs = list_slice(xs, 1, list_length(xs)) }\n  return xs\n}",
            "function f(h: H) -> H { return H { ..h, xs: list_slice(h.xs, 0, 1) } }",
        ] {
            assert_eq!(takes(body), [true], "{body}");
        }
    }

    #[test]
    fn a_slice_of_a_list_that_something_else_holds_reads_it() {
        for (body, expected) in [
            // The second slice is the last use.
            (
                "function f(xs: List<I64>) -> List<I64> { return list_concat(list_slice(xs, 0, 1), list_slice(xs, 1, 2)) }",
                &[false, true][..],
            ),
            // The next pass of the loop reads the list again.
            (
                "function f(xs: List<I64>) -> I64 {\n  var n = 0\n  while n < 9 { n = n + list_length(list_slice(xs, 0, 1)) }\n  return n\n}",
                &[false],
            ),
            (
                "function f(h: H) -> List<I64> { return list_slice(h.xs, 0, 1) }",
                &[false],
            ),
            (
                "function f(xs: List<List<I64>>) -> List<I64> { return list_slice(xs[0], 0, 1) }",
                &[false],
            ),
            (
                "function f(xs: Option<List<I64>>) -> List<I64> { return match xs { Some(l) => list_slice(l, 0, 1) None => [] } }",
                &[false],
            ),
            (
                "function f(xs: List<I64>) -> fn(I64) -> List<I64> { return fn(n: I64) -> List<I64> { return list_slice(xs, 0, n) } }",
                &[false],
            ),
        ] {
            assert_eq!(takes(body), expected, "{body}");
        }
    }
}
