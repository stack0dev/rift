//! The runtime functions that function code calls, and the one call into function code.
//!
//! Each runtime function runs one instruction on the `Machine` with the method the
//! interpreter uses, so no instruction's behavior is written twice. It takes the
//! machine pointer and the instruction's index `k`, sets the machine's `pc` to `k + 1`
//! as the interpreter has it at that point, and returns a status, and for a jump to
//! another place an address, in `x0` and `x1`.
//!
//! A run-time error becomes a `Trap`, built at once while the frames are intact. A
//! panic is caught here, because it must not unwind through machine code; `run`
//! raises it again after machine code has returned.
//!
//! Each runtime function sets the machine's frame address before it returns, because
//! the code reads and writes the current frame's slots through it between calls.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use super::func::FuncCode;
use crate::compile::{Arith, Num, Op};
use crate::value::Value;
use crate::vm::{Machine, NativeExit, Trap};

/// A `Machine` as machine code holds it: an opaque pointer.
///
/// The invariant that makes turning it back into `&mut Machine` sound: function code
/// runs only inside `run_functions`, which holds `&mut Machine` for the whole call of
/// the code and does not use it until the call returns. The pointer is made from that
/// `&mut Machine`. Only the runtime functions in this file use the pointer while the
/// code runs, one at a time, since the code is one thread that calls them one after
/// another, and none of them keeps a reference past its own return. Between those
/// calls the code itself loads the machine's frame address through the pointer, and in
/// a debug build stores its frame register there, and it reads and writes number slots
/// of the current frame at that address; no reference to the machine is live then. The pointer's type has no lifetimes; nothing outlives the `Machine`'s, because
/// the code returns before `run_functions` does.
pub enum RawMachine {}

/// Continue with the next instruction, or at the address returned with it.
pub const CONTINUE: u64 = 0;
/// The entry returned; its value is in the machine.
pub const RETURNED: u64 = 1;
/// The program stopped with a run-time error; the `Trap` is in the machine.
pub const TRAPPED: u64 = 2;
/// A runtime function caught a panic; the payload is in the machine.
pub const PANICKED: u64 = 3;
/// A chunk has no function code: the interpreter continues at the machine's `pc`.
pub const INTERPRET: u64 = 4;

/// What a runtime function returns, in `x0` and `x1`: a status, and an address or
/// whether a conditional jump jumps.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Out {
    pub status: u64,
    pub value: u64,
}

const NEXT: Out = Out {
    status: CONTINUE,
    value: 0,
};

/// Runs `f` on the machine behind `raw`.
///
/// # Safety
///
/// `raw` is the pointer `run_functions` passed to the code, and the code is still
/// running; see `RawMachine`.
#[inline(always)]
unsafe fn with_machine<R>(raw: *mut RawMachine, f: impl FnOnce(&mut Machine<'_, '_>) -> R) -> R {
    // SAFETY: by the invariant on `RawMachine`, `raw` comes from the `&mut Machine` that
    // `run_functions` holds and does not use while the code runs, and no other
    // reference to the machine is live. The closure's lifetimes are its own, so no
    // reference made here outlives this call.
    f(unsafe { &mut *(raw as *mut Machine<'_, '_>) })
}

/// Runs instruction `k` of the current frame with `f`. A run-time error is stored as a
/// `Trap` and a panic as its payload, and each gives its status.
///
/// # Safety
///
/// As for `with_machine`.
#[inline(always)]
unsafe fn step(
    raw: *mut RawMachine,
    k: u64,
    f: impl FnOnce(&mut Machine<'_, '_>, usize) -> Result<Out, String>,
) -> Out {
    let k = k as usize;
    let caught = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller keeps the contract of `with_machine`.
        unsafe {
            with_machine(raw, |m| {
                m.check_frame_address();
                m.check_depth(k);
                m.set_pc(k + 1);
                let out = match f(m, k) {
                    Ok(out) => out,
                    Err(message) => {
                        let trap = m.trap(message);
                        m.set_native_exit(NativeExit::Trapped(trap));
                        Out {
                            status: TRAPPED,
                            value: 0,
                        }
                    }
                };
                m.sync_frame_address();
                out
            })
        }
    }));
    caught.unwrap_or_else(|payload| {
        // SAFETY: as above; the reference made inside the closure ended with the panic.
        unsafe { with_machine(raw, |m| m.set_native_exit(NativeExit::Panicked(payload))) };
        Out {
            status: PANICKED,
            value: 0,
        }
    })
}

/// Where the code continues: the current frame's next instruction in its chunk's
/// code, or `INTERPRET` when the chunk has none.
fn resume(m: &Machine<'_, '_>) -> Out {
    match FuncCode::of(m.chunk()) {
        Some(code) => Out {
            status: CONTINUE,
            value: code.address(m.pc()) as u64,
        },
        None => Out {
            status: INTERPRET,
            value: 0,
        },
    }
}

/// Any instruction without a function of its own.
unsafe extern "C" fn rt_do_op(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: function code passes the pointer it was entered with (see `RawMachine`).
    unsafe {
        step(raw, k, |m, k| {
            m.do_op(m.chunk().code[k])?;
            Ok(NEXT)
        })
    }
}

unsafe extern "C" fn rt_load(raw: *mut RawMachine, k: u64, slot: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, _| {
            m.load(slot as u32);
            Ok(NEXT)
        })
    }
}

unsafe extern "C" fn rt_store(raw: *mut RawMachine, k: u64, slot: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, _| {
            m.store(slot as u32);
            Ok(NEXT)
        })
    }
}

unsafe extern "C" fn rt_take(raw: *mut RawMachine, k: u64, slot: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, _| {
            m.take(slot as u32);
            Ok(NEXT)
        })
    }
}

unsafe extern "C" fn rt_const(raw: *mut RawMachine, k: u64, index: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, _| {
            m.konst(index as u32);
            Ok(NEXT)
        })
    }
}

unsafe extern "C" fn rt_field_local(raw: *mut RawMachine, k: u64, slot: u64, index: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, _| {
            m.field_local(slot as u32, index as u16);
            Ok(NEXT)
        })
    }
}

/// `I64Bin`, `F64Bin`, and arithmetic on the top two operands for `Add(I64)`,
/// `Add(F64)`, and `Sub(F64)`.
unsafe extern "C" fn rt_arith(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, k| {
            match m.chunk().code[k] {
                Op::I64Bin { op, dst, a, b } => m.i64_bin(op, dst, a, b)?,
                Op::F64Bin { op, dst, a, b } => m.f64_bin(op, dst, a, b),
                Op::Add(Num::I64) => m.i64_top(Arith::Add)?,
                Op::Add(Num::F64) => m.f64_top(Arith::Add),
                Op::Sub(Num::F64) => m.f64_top(Arith::Sub),
                other => unreachable!("{other:?} has no arithmetic function"),
            }
            Ok(NEXT)
        })
    }
}

unsafe extern "C" fn rt_index(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, _| {
            m.index()?;
            Ok(NEXT)
        })
    }
}

unsafe extern "C" fn rt_call_extern(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, k| {
            let Op::CallExtern { func, argc, types } = m.chunk().code[k] else {
                unreachable!("rt_call_extern runs only `CallExtern`");
            };
            m.call_builtin(func, argc, types)?;
            Ok(NEXT)
        })
    }
}

/// A backward `Jump`: counts a step. The code then jumps to the target itself.
unsafe extern "C" fn rt_jump(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, k| {
            let Op::Jump(target) = m.chunk().code[k] else {
                unreachable!("rt_jump runs only `Jump`");
            };
            m.jump(target)?;
            Ok(NEXT)
        })
    }
}

/// `JumpNative`: counts a step and runs the number loop as native code when it has
/// it. Returns the address where the loop stopped.
unsafe extern "C" fn rt_jump_native(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, k| {
            let Op::JumpNative(target) = m.chunk().code[k] else {
                unreachable!("rt_jump_native runs only `JumpNative`");
            };
            m.jump_native(target)?;
            Ok(resume(m))
        })
    }
}

/// A conditional jump: pops what it pops and returns 1 as the value to jump.
unsafe extern "C" fn rt_branch(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, k| {
            let jumps = m.branch(m.chunk().code[k]);
            Ok(Out {
                status: CONTINUE,
                value: jumps as u64,
            })
        })
    }
}

/// `Call`: starts the callee's frame and returns the address of its first
/// instruction, building its code first when needed.
unsafe extern "C" fn rt_call(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, k| {
            let Op::Call { func, argc } = m.chunk().code[k] else {
                unreachable!("rt_call runs only `Call`");
            };
            m.call(func, argc)?;
            Ok(resume(m))
        })
    }
}

/// `CallValue`: returns the address of the callee's first instruction, or of the next
/// instruction when a prelude function ran at once.
unsafe extern "C" fn rt_call_value(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, k| {
            let Op::CallValue(argc) = m.chunk().code[k] else {
                unreachable!("rt_call_value runs only `CallValue`");
            };
            m.call_value(argc)?;
            Ok(resume(m))
        })
    }
}

/// `Return`: returns the address where the caller continues, or `RETURNED` when the
/// entry returned.
unsafe extern "C" fn rt_ret(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |m, _| match m.ret()? {
            Some(v) => {
                m.set_native_exit(NativeExit::Returned(v));
                Ok(Out {
                    status: RETURNED,
                    value: 0,
                })
            }
            None => Ok(resume(m)),
        })
    }
}

/// An instruction that no path from the first instruction reaches.
unsafe extern "C" fn rt_unreachable(raw: *mut RawMachine, k: u64) -> Out {
    // SAFETY: as in `rt_do_op`.
    unsafe {
        step(raw, k, |_, k| {
            Err(format!(
                "internal error: the code reached instruction {k}, which no path reaches"
            ))
        })
    }
}

type Op1 = unsafe extern "C" fn(*mut RawMachine, u64) -> Out;
type Op2 = unsafe extern "C" fn(*mut RawMachine, u64, u64) -> Out;
type Op3 = unsafe extern "C" fn(*mut RawMachine, u64, u64, u64) -> Out;

/// The addresses of the runtime functions. Function code keeps this table's address in
/// a register and calls entry `Rt::X as usize` of it.
#[repr(C)]
struct Table {
    do_op: Op1,
    load: Op2,
    store: Op2,
    take: Op2,
    konst: Op2,
    field_local: Op3,
    arith: Op1,
    index: Op1,
    call_extern: Op1,
    jump: Op1,
    jump_native: Op1,
    branch: Op1,
    call: Op1,
    call_value: Op1,
    ret: Op1,
    unreachable: Op1,
}

static TABLE: Table = Table {
    do_op: rt_do_op,
    load: rt_load,
    store: rt_store,
    take: rt_take,
    konst: rt_const,
    field_local: rt_field_local,
    arith: rt_arith,
    index: rt_index,
    call_extern: rt_call_extern,
    jump: rt_jump,
    jump_native: rt_jump_native,
    branch: rt_branch,
    call: rt_call,
    call_value: rt_call_value,
    ret: rt_ret,
    unreachable: rt_unreachable,
};

/// The entries of `Table`, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rt {
    DoOp,
    Load,
    Store,
    Take,
    Const,
    FieldLocal,
    Arith,
    Index,
    CallExtern,
    Jump,
    JumpNative,
    Branch,
    Call,
    CallValue,
    Ret,
    Unreachable,
}

/// The address of the table of runtime functions.
pub fn table_address() -> u64 {
    &TABLE as *const Table as u64
}

/// Runs the machine as function code from its next instruction. `None` when the chunk
/// has no function code, or when the code stopped at a chunk without it: the
/// interpreter then continues at the machine's `pc`.
pub fn run_functions(m: &mut Machine<'_, '_>) -> Option<Result<Value, Trap>> {
    let code = FuncCode::of(m.chunk())?;
    let enter = code.enter();
    let at = code.address(m.pc());
    m.sync_frame_address();
    let raw = m as *mut Machine<'_, '_> as *mut RawMachine;
    // SAFETY: `raw` comes from `m`, which this function holds and does not use until
    // the code returns, as `RawMachine` requires. The code follows the `Enter`
    // contract: `func.rs` generated it, it saves and restores every callee-saved
    // register it uses, keeps `sp` 16-byte aligned, calls only the functions in
    // `TABLE`, and returns a status. Its memory belongs to chunks of the workspace,
    // which outlive `m`.
    let status = unsafe { enter(raw, at) };
    match (status, m.take_native_exit()) {
        (RETURNED, Some(NativeExit::Returned(v))) => Some(Ok(v)),
        (TRAPPED, Some(NativeExit::Trapped(trap))) => Some(Err(trap)),
        (PANICKED, Some(NativeExit::Panicked(payload))) => resume_unwind(payload),
        (INTERPRET, None) => None,
        (status, _) => unreachable!("function code returned status {status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[test]
    fn each_entry_is_at_its_place_in_the_table() {
        let places = [
            (Rt::DoOp, offset_of!(Table, do_op)),
            (Rt::Load, offset_of!(Table, load)),
            (Rt::Store, offset_of!(Table, store)),
            (Rt::Take, offset_of!(Table, take)),
            (Rt::Const, offset_of!(Table, konst)),
            (Rt::FieldLocal, offset_of!(Table, field_local)),
            (Rt::Arith, offset_of!(Table, arith)),
            (Rt::Index, offset_of!(Table, index)),
            (Rt::CallExtern, offset_of!(Table, call_extern)),
            (Rt::Jump, offset_of!(Table, jump)),
            (Rt::JumpNative, offset_of!(Table, jump_native)),
            (Rt::Branch, offset_of!(Table, branch)),
            (Rt::Call, offset_of!(Table, call)),
            (Rt::CallValue, offset_of!(Table, call_value)),
            (Rt::Ret, offset_of!(Table, ret)),
            (Rt::Unreachable, offset_of!(Table, unreachable)),
        ];
        for (rt, offset) in places {
            assert_eq!(offset, 8 * rt as usize, "{rt:?}");
        }
        assert_eq!(std::mem::size_of::<Table>(), 8 * places.len());
    }
}
