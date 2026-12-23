//! Where a call passes its arguments: the one table that the code of both backends
//! (`typed.rs`, `typed_x64.rs`), the start of a run (`typed_rt::run_on`), and a `spawn`
//! (`typed_rt::rt_spawn_job`) read.
//!
//! In order, the integers, `Bool`s, and addresses of owned values take the eight general
//! argument registers, the `F64`s take the eight argument registers for `F64`s, and a
//! `Unit` takes no place. An argument whose sort of register has none left goes in
//! memory: the words in memory, of both sorts, are numbered from 0 in the order of the
//! arguments, 8 bytes each, and word 0 is at the caller's `sp` when it calls. The caller
//! keeps room for them at the bottom of its frame (`most_words_passed`), so a call moves
//! no `sp`. The callee's prologue reads them at `INCOMING` bytes above its frame
//! pointer, past the frame pointer and the return address it keeps there. An owned value
//! in memory is passed as in a register: the word is the address of a slot, which the
//! callee empties, or leaves as it is for a parameter it borrows.

use crate::tir::{Func, Kind, Op};

/// The most parameters of a function with machine code, and for a function value its
/// parameters and its captures. A graph with a function that has more runs in the typed
/// interpreter. The bound keeps every offset of a value entry, which has 16 bytes for
/// each capture and 8 for each word it passes, below the 4,096 bytes that every form of
/// arm64 load, store, and addition reaches.
pub const MOST_PARAMS: usize = 128;

/// The bytes from a callee's frame pointer up to the first word its caller passed in
/// memory: the caller's frame pointer and the return address, on both platforms.
pub const INCOMING: u32 = 16;

/// The argument registers of each sort.
const REGISTERS: u32 = 8;

/// Where a call passes one argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// `Unit` is not passed.
    Nowhere,
    /// The general argument register with this number.
    General(u8),
    /// The argument register for `F64`s with this number.
    Float(u8),
    /// The word in memory with this number.
    Memory(u32),
}

/// Gives the arguments of one call their places, in order.
#[derive(Default)]
pub struct Places {
    general: u32,
    floats: u32,
    /// The words given in memory so far.
    pub memory: u32,
}

impl Places {
    /// The place of the next argument, of kind `kind`.
    pub fn place(&mut self, kind: Kind) -> Place {
        let (used, register): (_, fn(u8) -> Place) = match kind {
            Kind::Unit => return Place::Nowhere,
            Kind::F64 => (&mut self.floats, Place::Float),
            Kind::Int(_) | Kind::Bool | Kind::Value => (&mut self.general, Place::General),
        };
        if *used < REGISTERS {
            *used += 1;
            return register(*used as u8 - 1);
        }
        self.memory += 1;
        Place::Memory(self.memory - 1)
    }
}

/// The places of arguments of `kinds`.
pub fn places(kinds: &[Kind]) -> Vec<Place> {
    let mut places = Places::default();
    kinds.iter().map(|&k| places.place(k)).collect()
}

/// The words in memory of a call with arguments of `kinds`.
pub fn memory_words(kinds: impl IntoIterator<Item = Kind>) -> u32 {
    let mut places = Places::default();
    for k in kinds {
        places.place(k);
    }
    places.memory
}

/// The bytes of stack that `words` words in memory take, which keep `sp` aligned.
pub fn memory_bytes(words: u32) -> u32 {
    (8 * words).next_multiple_of(16)
}

/// The words in memory that a call of `f` passes.
pub fn words_taken(f: &Func) -> u32 {
    memory_words(f.params.iter().map(|&p| f.kind(p)))
}

/// The most words in memory that a call or a `spawn` in `f` passes, which `f` keeps at
/// the bottom of its frame. A call of a function value passes its arguments in the
/// argument area.
pub fn most_words_passed(f: &Func) -> u32 {
    (f.blocks.iter().flat_map(|b| &b.insts))
        .map(|i| match &i.op {
            Op::Call { args, .. } | Op::CallLambda { args, .. } | Op::Spawn { args, .. } => {
                memory_words(args.iter().map(|&a| f.kind(a)))
            }
            _ => 0,
        })
        .max()
        .unwrap_or(0)
}

/// Whether `f` has few enough parameters for machine code (`MOST_PARAMS`).
pub fn fits(f: &Func) -> bool {
    f.params.len() <= MOST_PARAMS
}

/// Whether `target` only reads its owned captures, its last `captures` parameters. Its
/// value entry then passes them in place. `value_entry` has the rule.
pub(super) fn reads_captures(target: &Func, captures: u32) -> bool {
    let first = target.params.len() - captures as usize;
    (first..target.params.len())
        .all(|i| target.kind(target.params[i]) != Kind::Value || target.borrows.has(i))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::IntKind;

    #[test]
    fn each_sort_takes_its_registers_and_then_shares_the_words_in_memory() {
        use Place::{Float, General, Memory, Nowhere};
        let int = Kind::Int(IntKind::I64);
        let mut kinds = Vec::new();
        for _ in 0..8 {
            kinds.extend([int, Kind::F64]);
        }
        kinds.extend([Kind::Unit, Kind::F64, Kind::Value, Kind::Bool, Kind::F64]);
        let found = places(&kinds);
        for i in 0..8 {
            assert_eq!(found[2 * i], General(i as u8));
            assert_eq!(found[2 * i + 1], Float(i as u8));
        }
        let rest = [Nowhere, Memory(0), Memory(1), Memory(2), Memory(3)];
        assert_eq!(found[16..], rest);
        assert_eq!(memory_words(kinds.iter().copied()), 4);
        // Nine of one sort leave the registers of the other free.
        let nine = [[int; 9].as_slice(), &[Kind::F64]].concat();
        assert_eq!(places(&nine)[8..], [Memory(0), Float(0)]);
    }

    #[test]
    fn the_words_in_memory_keep_the_stack_aligned() {
        assert_eq!([0, 1, 2, 3].map(memory_bytes), [0, 16, 16, 32]);
    }
}
