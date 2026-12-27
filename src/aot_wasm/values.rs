//! Freeing and comparing values, of any depth.
//!
//! Both go into a container by recursion, up to [`DEPTH`] containers deep. What is deeper
//! waits on a list, and the outermost call takes it from there, so that the call stack that
//! a value needs is bounded.

use super::encode::*;

/// How deep a drop frees containers by recursion, and a comparison compares them.
const DEPTH: i32 = 64;

/// Writes `body` for each `i` from 0 below `n`, both of which are locals.
fn each(c: &mut Code, i: u32, n: u32, body: impl FnOnce(&mut Code)) {
    c.i32_const(0);
    c.local_set(i);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(i);
    c.local_get(n);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    body(c);
    c.local_get(i);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(i);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
}

/// Pushes `base + (i << shift)`.
fn item(c: &mut Code, base: u32, i: u32, shift: i32) {
    c.local_get(base);
    c.local_get(i);
    c.i32_const(shift);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
}

/// Writes `body` for a value whose tag, in the local `tag`, is one of `tags`.
fn when_tag(c: &mut Code, tag: u32, tags: &[i32], body: impl FnOnce(&mut Code)) {
    for (at, t) in tags.iter().enumerate() {
        c.local_get(tag);
        c.i32_const(*t);
        c.op(OP_I32_EQ);
        if at > 0 {
            c.op(OP_I32_OR);
        }
    }
    c.if_(TY_VOID);
    body(c);
    c.op(OP_END);
}

fn load_word(c: &mut Code, address: i32) {
    c.i32_const(address);
    c.load(OP_I32_LOAD, 2, 0);
}

/// Returns 0 when the two `i32` on the stack differ.
fn return_unless_same(c: &mut Code) {
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
}

/// Returns 0 when the `i32` on the stack is 0.
fn return_unless(c: &mut Code) {
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
}

/// Gives up one reference of a value, and frees it when that was the last. What is deeper
/// than `DEPTH` containers waits on the list at `SCRATCH_DROP_LIST`, which is freed here.
pub(super) fn build_drop_body(drop_at: u32) -> Vec<u8> {
    const PTR: u32 = 0;
    const RC: u32 = 1;
    let mut c = Code::new();
    c.local_get(PTR);
    c.i32_const(DATA_START as i32);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(PTR);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(RC);
    c.i32_const(1);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(PTR);
    c.local_get(RC);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(PTR);
    c.i32_const(0);
    c.call(drop_at);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    load_word(&mut c, SCRATCH_DROP_LIST);
    c.local_tee(PTR);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.i32_const(SCRATCH_DROP_LIST);
    c.local_get(PTR);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(PTR);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(PTR);
    c.i32_const(0);
    c.call(drop_at);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.finish_body(&[(1, TY_I32)])
}

/// Gives up one reference of a value that is `LEVEL` containers deep in the value that is
/// dropped.
///
/// A container `DEPTH` deep that nothing holds any more goes on the list, linked through its
/// count: the address of the next one, which is a multiple of 8, is kept halved with the top
/// bit set, so the count stays below zero.
pub(super) fn build_drop_at_body(drop_at: u32, free: u32) -> Vec<u8> {
    const PTR: u32 = 0;
    const LEVEL: u32 = 1;
    const RC: u32 = 2;
    const TAG: u32 = 3;
    const LEN: u32 = 4;
    const AT: u32 = 5;
    const DATA: u32 = 6;
    const ENTRY: u32 = 7;
    // Drops the value whose address is on the stack, which is in this one.
    let drop_part = |c: &mut Code| {
        c.local_get(LEVEL);
        c.call(drop_at);
    };
    // Drops the pointers from `offset` on, as many as the word at `count` says.
    let drop_fields = |c: &mut Code, count: u32, offset: u32| {
        c.local_get(PTR);
        c.load(OP_I32_LOAD, 2, count);
        c.local_set(LEN);
        each(c, AT, LEN, |c| {
            item(c, PTR, AT, 2);
            c.load(OP_I32_LOAD, 2, offset);
            drop_part(c);
        });
    };
    // Loads the address of a part's memory from `offset`. When it has one, writes `body` and
    // frees it.
    fn with_data(c: &mut Code, offset: u32, free: u32, body: impl FnOnce(&mut Code)) {
        c.local_get(PTR);
        c.load(OP_I32_LOAD, 2, offset);
        c.local_tee(DATA);
        c.if_(TY_VOID);
        body(c);
        c.local_get(DATA);
        c.call(free);
        c.op(OP_END);
    }
    let end = |c: &mut Code| {
        c.local_get(PTR);
        c.call(free);
        c.op(OP_RETURN);
    };

    let mut c = Code::new();
    c.local_get(PTR);
    c.i32_const(DATA_START as i32);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(PTR);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(RC);
    c.i32_const(1);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    // A static value has the count 0, and one that is being freed a count below it.
    c.local_get(RC);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(PTR);
    c.local_get(RC);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_END);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(PTR);
    c.i32_const(-1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(PTR);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_set(TAG);
    when_tag(&mut c, TAG, &[TAG_TEXT, TAG_BOX, TAG_F64], end);

    c.local_get(LEVEL);
    c.i32_const(DEPTH);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(PTR);
    load_word(&mut c, SCRATCH_DROP_LIST);
    c.i32_const(1);
    c.op(OP_I32_SHR_U);
    c.i32_const(i32::MIN);
    c.op(OP_I32_OR);
    c.store(OP_I32_STORE, 2, 0);
    c.i32_const(SCRATCH_DROP_LIST);
    c.local_get(PTR);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(LEVEL);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(LEVEL);

    when_tag(&mut c, TAG, &[TAG_VARIANT, TAG_CLOSURE], |c| {
        drop_fields(c, 12, 16);
        end(c);
    });
    when_tag(&mut c, TAG, &[TAG_RECORD], |c| {
        drop_fields(c, 8, 16);
        end(c);
    });
    when_tag(&mut c, TAG, &[TAG_LIST], |c| {
        with_data(c, 20, free, |c| {
            c.local_get(PTR);
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(LK_VAL);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(PTR);
            c.load(OP_I32_LOAD, 2, 8);
            c.local_set(LEN);
            each(c, AT, LEN, |c| {
                item(c, DATA, AT, 2);
                c.load(OP_I32_LOAD, 2, 0);
                drop_part(c);
            });
            c.op(OP_END);
        });
        end(c);
    });
    when_tag(&mut c, TAG, &[TAG_BYTES], |c| {
        with_data(c, 20, free, |_| {});
        end(c);
    });
    when_tag(&mut c, TAG, &[TAG_MAP], |c| {
        with_data(c, 24, free, |c| {
            c.local_get(PTR);
            c.load(OP_I32_LOAD, 2, 12);
            c.local_set(LEN);
            each(c, AT, LEN, |c| {
                item(c, DATA, AT, 4);
                c.local_tee(ENTRY);
                c.load(OP_I32_LOAD, 2, 12);
                c.if_(TY_VOID);
                for part in [0, 4] {
                    c.local_get(ENTRY);
                    c.load(OP_I32_LOAD, 2, part);
                    drop_part(c);
                }
                c.op(OP_END);
            });
        });
        with_data(c, 28, free, |_| {});
        end(c);
    });
    // The result of a task that ended, else the arguments of its call.
    when_tag(&mut c, TAG, &[TAG_TASK], |c| {
        c.local_get(PTR);
        c.load(OP_I32_LOAD, 2, 8);
        c.if_(TY_VOID);
        c.local_get(PTR);
        c.load(OP_I32_LOAD, 2, 12);
        drop_part(c);
        c.op(OP_ELSE);
        drop_fields(c, 20, 40);
        c.op(OP_END);
    });
    c.local_get(PTR);
    c.call(free);
    c.finish_body(&[(6, TY_I32)])
}

/// `a == b` by structure, as `value::equal` decides it. The pairs deeper than `DEPTH`
/// containers wait on the list at `SCRATCH_EQ_LIST`, and are compared here.
pub(super) fn build_val_eq_body(eq_at: u32, free: u32) -> Vec<u8> {
    const A: u32 = 0;
    const B: u32 = 1;
    const SAME: u32 = 2;
    const NODE: u32 = 3;
    let compare = |c: &mut Code| {
        c.local_get(A);
        c.local_get(B);
        c.i32_const(0);
        c.call(eq_at);
        c.local_set(SAME);
    };
    let mut c = Code::new();
    compare(&mut c);
    // Every pair leaves the list, and is compared while all before it were equal.
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    load_word(&mut c, SCRATCH_EQ_LIST);
    c.local_tee(NODE);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.i32_const(SCRATCH_EQ_LIST);
    c.local_get(NODE);
    c.load(OP_I32_LOAD, 2, 0);
    c.store(OP_I32_STORE, 2, 0);
    for (value, offset) in [(A, 4), (B, 8)] {
        c.local_get(NODE);
        c.load(OP_I32_LOAD, 2, offset);
        c.local_set(value);
    }
    c.local_get(NODE);
    c.call(free);
    c.local_get(SAME);
    c.if_(TY_VOID);
    compare(&mut c);
    c.op(OP_END);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(SAME);
    c.finish_body(&[(2, TY_I32)])
}

/// Compares two values that are `LEVEL` containers deep in the values that are compared.
///
/// A container is compared by its parts also with itself, because a NaN in it is not equal
/// to itself. Two containers `DEPTH` deep go on the list, and count as equal until then:
/// each node has the address of the next and the two values, which the values compared hold.
pub(super) fn build_eq_at_body(alloc: u32, cmp_text: u32, parts_eq: u32) -> Vec<u8> {
    const A: u32 = 0;
    const B: u32 = 1;
    const LEVEL: u32 = 2;
    const TAG: u32 = 3;
    const NODE: u32 = 4;
    let mut c = Code::new();

    // `Unit` is the address 0, or a box where a type parameter holds it.
    c.local_get(A);
    c.op(OP_I32_EQZ);
    c.local_get(B);
    c.op(OP_I32_EQZ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.local_get(A);
    c.local_get(B);
    c.op(OP_I32_OR);
    c.local_tee(NODE);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(NODE);
    c.load(OP_I32_LOAD, 2, 4);
    c.i32_const(TAG_BOX);
    c.op(OP_I32_EQ);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(A);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_tee(TAG);
    c.local_get(B);
    c.load(OP_I32_LOAD, 2, 4);
    return_unless_same(&mut c);
    when_tag(&mut c, TAG, &[TAG_TEXT], |c| {
        c.local_get(A);
        c.local_get(B);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.i32_const(1);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(A);
        c.local_get(B);
        c.call(cmp_text);
        c.op(OP_I32_EQZ);
        c.op(OP_RETURN);
    });
    for (tag, load, equal) in [
        (TAG_BOX, OP_I64_LOAD, OP_I64_EQ),
        (TAG_F64, OP_F64_LOAD, OP_F64_EQ),
    ] {
        when_tag(&mut c, TAG, &[tag], |c| {
            c.local_get(A);
            c.load(load, 3, 8);
            c.local_get(B);
            c.load(load, 3, 8);
            c.op(equal);
            c.op(OP_RETURN);
        });
    }

    c.local_get(LEVEL);
    c.i32_const(DEPTH);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(12);
    c.call(alloc);
    c.local_set(NODE);
    c.local_get(NODE);
    load_word(&mut c, SCRATCH_EQ_LIST);
    c.store(OP_I32_STORE, 2, 0);
    for (value, offset) in [(A, 4), (B, 8)] {
        c.local_get(NODE);
        c.local_get(value);
        c.store(OP_I32_STORE, 2, offset);
    }
    c.i32_const(SCRATCH_EQ_LIST);
    c.local_get(NODE);
    c.store(OP_I32_STORE, 2, 0);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(A);
    c.local_get(B);
    c.local_get(LEVEL);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.call(parts_eq);
    c.finish_body(&[(2, TY_I32)])
}

/// The functions that comparing the parts of two containers calls.
pub(super) struct PartsEq {
    pub eq_at: u32,
    pub list_get_boxed: u32,
    pub drop: u32,
    /// Absent in a module without maps.
    pub map_find: Option<u32>,
}

/// Whether the parts, which are `LEVEL` deep, of two containers with one tag are equal.
pub(super) fn build_parts_eq_body(calls: &PartsEq) -> Vec<u8> {
    const A: u32 = 0;
    const B: u32 = 1;
    const LEVEL: u32 = 2;
    const TAG: u32 = 3;
    const LEN: u32 = 4;
    const AT: u32 = 5;
    const KIND: u32 = 6;
    const DATA_A: u32 = 7;
    const DATA_B: u32 = 8;
    const SAME: u32 = 9;
    // Returns 0 unless both have the same word at `offset`, which is kept in `LEN`.
    fn same_word(c: &mut Code, offset: u32) {
        c.local_get(A);
        c.load(OP_I32_LOAD, 2, offset);
        c.local_tee(LEN);
        c.local_get(B);
        c.load(OP_I32_LOAD, 2, offset);
        return_unless_same(c);
    }
    // Returns whether the `LEN` items of `1 << shift` bytes at `bases` have equal values.
    fn same_items(
        c: &mut Code,
        bases: [u32; 2],
        offset: u32,
        shift: i32,
        load: u8,
        equal: impl FnOnce(&mut Code),
    ) {
        each(c, AT, LEN, |c| {
            for base in bases {
                item(c, base, AT, shift);
                c.load(load, 0, offset);
            }
            equal(c);
            return_unless(c);
        });
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    let equal = |c: &mut Code| {
        c.local_get(LEVEL);
        c.call(calls.eq_at);
    };
    let data = |c: &mut Code| {
        for (value, base) in [(A, DATA_A), (B, DATA_B)] {
            c.local_get(value);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_set(base);
        }
    };

    let mut c = Code::new();
    c.local_get(A);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_set(TAG);
    when_tag(&mut c, TAG, &[TAG_RECORD], |c| {
        same_word(c, 8);
        same_items(c, [A, B], 16, 2, OP_I32_LOAD, equal);
    });
    when_tag(&mut c, TAG, &[TAG_VARIANT], |c| {
        same_word(c, 8);
        same_word(c, 12);
        same_items(c, [A, B], 16, 2, OP_I32_LOAD, equal);
    });
    when_tag(&mut c, TAG, &[TAG_BYTES], |c| {
        same_word(c, 8);
        data(c);
        same_items(c, [DATA_A, DATA_B], 0, 0, OP_I32_LOAD8_U, |c| {
            c.op(OP_I32_EQ);
        });
    });
    when_tag(&mut c, TAG, &[TAG_LIST], |c| {
        same_word(c, 8);
        data(c);
        c.local_get(A);
        c.load(OP_I32_LOAD, 2, 16);
        c.local_tee(KIND);
        c.local_get(B);
        c.load(OP_I32_LOAD, 2, 16);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        when_tag(c, KIND, &[LK_VAL], |c| {
            same_items(c, [DATA_A, DATA_B], 0, 2, OP_I32_LOAD, equal);
        });
        when_tag(c, KIND, &[LK_I64], |c| {
            same_items(c, [DATA_A, DATA_B], 0, 3, OP_I64_LOAD, |c| c.op(OP_I64_EQ));
        });
        when_tag(c, KIND, &[LK_F64], |c| {
            same_items(c, [DATA_A, DATA_B], 0, 3, OP_F64_LOAD, |c| c.op(OP_F64_EQ));
        });
        when_tag(c, KIND, &[LK_I32], |c| {
            same_items(c, [DATA_A, DATA_B], 0, 2, OP_I32_LOAD, |c| c.op(OP_I32_EQ));
        });
        when_tag(c, KIND, &[LK_BOOL, LK_U8], |c| {
            same_items(c, [DATA_A, DATA_B], 0, 0, OP_I32_LOAD8_U, |c| {
                c.op(OP_I32_EQ);
            });
        });
        c.op(OP_END);
        // A generic function can make a list of numbers that keeps them boxed.
        each(c, AT, LEN, |c| {
            for (list, boxed) in [(A, DATA_A), (B, DATA_B)] {
                c.local_get(list);
                c.local_get(AT);
                c.call(calls.list_get_boxed);
                c.local_set(boxed);
            }
            c.local_get(DATA_A);
            c.local_get(DATA_B);
            equal(c);
            c.local_set(SAME);
            for boxed in [DATA_A, DATA_B] {
                c.local_get(boxed);
                c.call(calls.drop);
            }
            c.local_get(SAME);
            return_unless(c);
        });
        c.i32_const(1);
        c.op(OP_RETURN);
    });
    // The same keys with equal values, in any order.
    if let Some(map_find) = calls.map_find {
        when_tag(&mut c, TAG, &[TAG_MAP], |c| {
            same_word(c, 8);
            c.local_get(A);
            c.load(OP_I32_LOAD, 2, 12);
            c.local_set(LEN);
            c.local_get(A);
            c.load(OP_I32_LOAD, 2, 24);
            c.local_set(DATA_A);
            c.local_get(B);
            c.load(OP_I32_LOAD, 2, 24);
            c.local_set(DATA_B);
            each(c, AT, LEN, |c| {
                item(c, DATA_A, AT, 4);
                c.local_tee(TAG);
                c.load(OP_I32_LOAD, 2, 12);
                c.if_(TY_VOID);
                c.local_get(B);
                c.local_get(TAG);
                c.load(OP_I32_LOAD, 2, 0);
                c.local_get(TAG);
                c.load(OP_I32_LOAD, 2, 8);
                c.call(map_find);
                c.local_tee(KIND);
                c.i32_const(0);
                c.op(OP_I32_LT_S);
                c.if_(TY_VOID);
                c.i32_const(0);
                c.op(OP_RETURN);
                c.op(OP_END);
                c.local_get(TAG);
                c.load(OP_I32_LOAD, 2, 4);
                item(c, DATA_B, KIND, 4);
                c.load(OP_I32_LOAD, 2, 4);
                equal(c);
                return_unless(c);
                c.op(OP_END);
            });
            c.i32_const(1);
            c.op(OP_RETURN);
        });
    }
    // The checker refuses `==` on a function or a task.
    c.local_get(A);
    c.local_get(B);
    c.op(OP_I32_EQ);
    c.finish_body(&[(7, TY_I32)])
}
