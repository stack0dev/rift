//! Operand depths: how many operands are on a frame's stack before each instruction.
//! The compiler computes them for every chunk, so the interpreter can give each frame a
//! fixed size.

use crate::compile::{Chunk, Op};

/// The depth recorded for an instruction that no path from the first instruction reaches.
pub const UNREACHABLE: u16 = u16::MAX;

/// The operand depths of one chunk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Depths {
    /// For each instruction, the number of operands before it runs, or `UNREACHABLE`.
    pub before: Box<[u16]>,
    /// The most operands the chunk ever holds.
    pub max: u16,
}

/// How many operands `op` needs on the stack and how many it leaves in their place.
/// Each case mirrors the arm of the same instruction in the interpreter (`src/vm.rs`).
/// An instruction that reads operands below the ones it changes counts them in both
/// numbers, so the walk checks that they are there.
///
/// `Return` needs at least one operand: it takes the top one as the result and drops
/// the frame's other operands and its locals. A `?` inside an argument list returns
/// with the arguments already computed still on the stack.
pub fn effect(op: Op, chunk: &Chunk) -> (u32, u32) {
    match op {
        // Push one value: constants, locals, and values read from a local.
        Op::Const(_)
        | Op::Unit
        | Op::True
        | Op::False
        | Op::Load(_)
        | Op::Take(_)
        | Op::TakeField { .. }
        | Op::TagIsLocal { .. }
        | Op::PayloadLocal { .. }
        | Op::FieldLocal { .. }
        | Op::FuncRef(_) => (0, 1),
        Op::Store(_) | Op::Pop => (1, 0),
        // Drops every operand, however many there are; `depths` sets the depth after it to 0.
        Op::DropOperands => (0, 0),
        Op::Dup => (1, 2),
        // Two operands in, one out.
        Op::Add(_)
        | Op::Sub(_)
        | Op::Mul(_)
        | Op::Div(_)
        | Op::Rem(_)
        | Op::Lt(_)
        | Op::Le(_)
        | Op::Gt(_)
        | Op::Ge(_)
        | Op::Eq
        | Op::Ne
        | Op::Concat
        | Op::CompareText(_)
        | Op::EqInt
        | Op::NeInt
        | Op::Bit(..)
        | Op::Index => (2, 1),
        // One operand in, one out.
        Op::Neg(_)
        | Op::BitNot(_)
        | Op::Not
        | Op::Field(_)
        | Op::TagIs(_)
        | Op::Payload(_)
        | Op::ListLen => (1, 1),
        // Jumps, steps, and the typed number instructions work on locals only.
        Op::Step
        | Op::Jump(_)
        | Op::JumpUnlessTag { .. }
        | Op::AddLocal { .. }
        | Op::I64Bin { .. }
        | Op::F64Bin { .. }
        | Op::I64Neg { .. }
        | Op::F64Neg { .. }
        | Op::MoveNum { .. }
        | Op::JumpUnlessI64L { .. }
        | Op::JumpUnlessF64L { .. }
        | Op::Trap(_) => (0, 0),
        // They read the `Err` on top and leave it there.
        Op::ErrMade | Op::ErrPassed => (1, 1),
        Op::JumpIfFalse(_) | Op::JumpIfTrue(_) => (1, 0),
        Op::JumpUnlessI64 { .. } => (2, 0),
        // A call pops its arguments and pushes the result.
        Op::Call { argc, .. } | Op::CallExtern { argc, .. } | Op::Spawn { argc, .. } => {
            (argc as u32, 1)
        }
        // `Wait` takes a task and gives its result; `JobReturned` takes the result of a
        // job and gives it to the frame that waits.
        Op::JobReturned | Op::CountedJobReturned | Op::Wait => (1, 1),
        Op::Channel(op) => (op.args() as u32, 1),
        // The operands of every arm; what a `receive` arm got and the number of the arm.
        Op::Select(i) => (chunk.selects[i as usize].args() as u32, 2),
        // The function value is below the arguments.
        Op::CallValue(argc) => (argc as u32 + 1, 1),
        Op::Return => (1, 0),
        Op::MakeRecord(n) => (n as u32, 1),
        Op::MakeVariant { n, .. } => (n as u32, 1),
        Op::MakeList(n) => (n, 1),
        Op::MakeClosure { captures, .. } => (captures as u32, 1),
        // The record, then a value per written field.
        Op::UpdateRecord { table, .. } => (chunk.updates[table as usize].len() as u32 + 1, 1),
        // A list, an index, and a function value; pushes the element.
        Op::ListTakeAt => (3, 4),
        // A list, an index, and a value; leaves the list.
        Op::ListPutAt => (3, 1),
        // A map, a key, a default, and a function value; leaves the map, the key, the
        // function value, and the value.
        Op::MapTakeAt => (4, 4),
        // A map, a key, and a value; leaves the map.
        Op::MapPutAt => (3, 1),
    }
}

/// The instructions that can run after `code[pc]`: the next one, a jump's target, or
/// none after `Return` and `Trap`.
fn successors(op: Op, pc: usize) -> [Option<usize>; 2] {
    let next = Some(pc + 1);
    match op {
        Op::Return | Op::Trap(_) => [None, None],
        Op::Jump(t) => [Some(t as usize), None],
        Op::JumpIfFalse(t)
        | Op::JumpIfTrue(t)
        | Op::JumpUnlessI64 { target: t, .. }
        | Op::JumpUnlessTag { target: t, .. }
        | Op::JumpUnlessI64L { target: t, .. }
        | Op::JumpUnlessF64L { target: t, .. } => [next, Some(t as usize)],
        _ => [next, None],
    }
}

/// Walks `chunk` from its first instruction along every jump and records the number of
/// operands before each instruction. Fails when two paths reach an instruction with
/// different depths, when an instruction needs more operands than there are (`Return`
/// with none), or when the code runs off its end.
pub fn depths(chunk: &Chunk) -> Result<Depths, String> {
    let code = &chunk.code;
    let mut before = vec![UNREACHABLE; code.len()].into_boxed_slice();
    let mut max: u16 = 0;
    if code.is_empty() {
        return Ok(Depths { before, max });
    }
    before[0] = 0;
    let mut work = vec![0usize];
    while let Some(pc) = work.pop() {
        let op = code[pc];
        let depth = before[pc] as u32;
        let (pops, pushes) = effect(op, chunk);
        if pops > depth {
            return Err(format!(
                "instruction {pc} ({op:?}) needs {pops} operand(s), but there are {depth}"
            ));
        }
        let after = if op == Op::DropOperands {
            0
        } else {
            depth - pops + pushes
        };
        let after = u16::try_from(after)
            .ok()
            .filter(|&d| d != UNREACHABLE)
            .ok_or_else(|| format!("instruction {pc} ({op:?}) leaves {after} operands"))?;
        max = max.max(depth as u16).max(after);
        for next in successors(op, pc).into_iter().flatten() {
            let Some(seen) = before.get_mut(next) else {
                return Err(format!(
                    "instruction {pc} ({op:?}) continues at {next}, past the end of the code"
                ));
            };
            if *seen == UNREACHABLE {
                *seen = after;
                work.push(next);
            } else if *seen != after {
                return Err(format!(
                    "two paths reach instruction {next} with {seen} and {after} operands"
                ));
            }
        }
    }
    Ok(Depths { before, max })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::{Num, Rel};

    /// A chunk with two locals and one record update that writes two fields.
    fn chunk(code: Vec<Op>) -> Chunk {
        Chunk {
            symbol: 0,
            spans: vec![Default::default(); code.len()],
            code,
            consts: Vec::new(),
            messages: Vec::new(),
            types: Vec::new(),
            updates: vec![vec![0, 1].into_boxed_slice()],
            selects: Vec::new(),
            nparams: 0,
            nlocals: 2,
            lambdas: Vec::new(),
            examples: Vec::new(),
            depths: Depths::default(),
        }
    }

    fn before(code: Vec<Op>) -> Vec<u16> {
        depths(&chunk(code)).unwrap().before.to_vec()
    }

    #[test]
    fn a_straight_line_counts_each_push_and_pop() {
        let d = depths(&chunk(vec![
            Op::Const(0),
            Op::Const(1),
            Op::Add(Num::I64),
            Op::Return,
        ]))
        .unwrap();
        assert_eq!(&*d.before, &[0, 1, 2, 1]);
        assert_eq!(d.max, 2);
    }

    #[test]
    fn both_arms_of_an_if_reach_the_join_with_the_same_depth() {
        // if x { 1 } else { 2 }
        let code = vec![
            Op::Load(0),
            Op::JumpIfFalse(4),
            Op::Const(0),
            Op::Jump(5),
            Op::Const(1),
            Op::Return,
        ];
        assert_eq!(before(code), vec![0, 1, 0, 1, 0, 1]);
    }

    #[test]
    fn a_loop_keeps_its_depth_around_the_backward_jump() {
        // while i < n { i = i + 1 }
        let code = vec![
            Op::Load(0),
            Op::Load(1),
            Op::JumpUnlessI64 {
                rel: Rel::Lt,
                target: 7,
            },
            Op::AddLocal { slot: 0, konst: 0 },
            Op::Unit,
            Op::Pop,
            Op::Jump(0),
            Op::Unit,
            Op::Return,
        ];
        assert_eq!(before(code), vec![0, 1, 2, 0, 0, 1, 0, 0, 1]);
    }

    #[test]
    fn a_call_pops_its_arguments_and_pushes_one_result() {
        let code = vec![
            Op::Const(0),
            Op::Const(1),
            Op::Const(2),
            Op::Call { func: 7, argc: 3 },
            Op::Return,
        ];
        let d = depths(&chunk(code)).unwrap();
        assert_eq!(&*d.before, &[0, 1, 2, 3, 1]);
        assert_eq!(d.max, 3);
    }

    #[test]
    fn a_call_of_a_function_value_also_pops_the_value() {
        let code = vec![
            Op::FuncRef(3),
            Op::Const(0),
            Op::Const(1),
            Op::CallValue(2),
            Op::Return,
        ];
        assert_eq!(before(code), vec![0, 1, 2, 3, 1]);
    }

    #[test]
    fn a_record_update_pops_the_record_and_each_written_value() {
        let code = vec![
            Op::Load(0),
            Op::Const(0),
            Op::Const(1),
            Op::UpdateRecord {
                table: 0,
                base_last: false,
            },
            Op::Return,
        ];
        assert_eq!(before(code), vec![0, 1, 2, 3, 1]);
    }

    #[test]
    fn an_instruction_after_a_return_is_unreachable() {
        let code = vec![Op::Unit, Op::Return, Op::Unit, Op::Return];
        assert_eq!(before(code), vec![0, 1, UNREACHABLE, UNREACHABLE]);
    }

    #[test]
    fn dropping_the_operands_lets_paths_with_different_depths_meet() {
        // The jump at 1 arrives at 5 with nothing; the path through 2 and 3 arrives at 4
        // with two operands, which `DropOperands` drops.
        let code = vec![
            Op::Load(0),
            Op::JumpIfFalse(5),
            Op::Const(0),
            Op::Const(1),
            Op::DropOperands,
            Op::Unit,
            Op::Return,
        ];
        let d = depths(&chunk(code)).unwrap();
        assert_eq!(&*d.before, &[0, 1, 0, 1, 2, 0, 1]);
        assert_eq!(d.max, 2);
    }

    #[test]
    fn an_unbalanced_join_is_an_error() {
        // The `then` arm pushes two values, the `else` arm one.
        let code = vec![
            Op::Load(0),
            Op::JumpIfFalse(5),
            Op::Const(0),
            Op::Const(0),
            Op::Jump(6),
            Op::Const(1),
            Op::Return,
        ];
        let err = depths(&chunk(code)).unwrap_err();
        assert!(err.contains("two paths reach instruction 6"), "{err}");
    }

    #[test]
    fn a_pop_from_an_empty_stack_is_an_error() {
        let err = depths(&chunk(vec![Op::Pop, Op::Unit, Op::Return])).unwrap_err();
        assert!(
            err.contains("instruction 0 (Pop) needs 1 operand(s)"),
            "{err}"
        );
    }

    #[test]
    fn a_return_with_two_operands_takes_the_top_one() {
        let d = depths(&chunk(vec![Op::Unit, Op::Unit, Op::Return])).unwrap();
        assert_eq!(&*d.before, &[0, 1, 2]);
        assert_eq!(d.max, 2);
    }

    #[test]
    fn a_return_with_no_operand_is_an_error() {
        let err = depths(&chunk(vec![Op::Return])).unwrap_err();
        assert!(
            err.contains("instruction 0 (Return) needs 1 operand(s)"),
            "{err}"
        );
    }

    #[test]
    fn code_that_runs_off_its_end_is_an_error() {
        let err = depths(&chunk(vec![Op::Unit])).unwrap_err();
        assert!(err.contains("past the end of the code"), "{err}");
    }
}
