//! Pure-Wasm runtime helper function bodies (linear-memory allocator, COW lists,
//! LSD radix `list_sort`, Boyer-Moore-Horspool text ops, `Bytes`, COW hash `Map`,
//! structural value equality/hashing, and WASI I/O).

use super::array::{
    ArrayDeps, ArrayHelpers, MathDeps, MathHelpers, emit_array_helpers, emit_math_helpers,
};
use super::encode::*;
use super::f64_fmt::{F64FmtDeps, emit_f64_fmt_helpers};
use super::json::{JsonDeps, emit_json_helpers};
use super::text_ext::{TextExtDeps, TextExtHelpers, emit_text_ext_helpers};

/// Feature flags determined by scanning the reachable call graph so small programs
/// (like `fib`) emit tiny `.wasm` binaries without unused runtime helpers.
#[derive(Default, Clone, Copy)]
pub struct Features {
    pub wasi_io: bool,
    pub wasi_clock: bool,
    pub wasi_random: bool,
    pub wasi_args: bool,
    pub wasi_exit: bool,
    pub text_fmt: bool,
    pub parse_int: bool,
    pub f64_fmt: bool,
    pub text_ops: bool,
    pub text_ext: bool,
    pub list_sort: bool,
    pub list_extra: bool,
    pub list_remove: bool,
    pub list_insert: bool,
    pub bytes: bool,
    pub float_bytes: bool,
    pub map: bool,
    /// Whether a map key is hashed, which needs `random_get`.
    pub map_key: bool,
    pub val_eq: bool,
    pub closures: bool,
    pub json: bool,
    pub math: bool,
    pub array: bool,
    pub tasks: bool,
}

impl Features {
    pub fn needs_wasi(&self) -> bool {
        self.wasi_io
            || self.wasi_clock
            || self.wasi_random
            || self.map_key
            || self.wasi_args
            || self.wasi_exit
    }
}

/// Indices of imported `wasi_snapshot_preview1` functions, present only when used.
#[derive(Default, Clone, Copy)]
pub struct WasiImports {
    pub fd_write: Option<u32>,
    pub clock_time_get: Option<u32>,
    pub random_get: Option<u32>,
    pub args_sizes_get: Option<u32>,
    pub args_get: Option<u32>,
    pub proc_exit: Option<u32>,
}

/// Indices of internal runtime helper functions emitted in the `.wasm` module.
pub struct Helpers {
    pub alloc: u32,
    pub dup: u32,
    pub drop: u32,
    pub box_i64: u32,
    pub print: Option<u32>,
    pub print_raw: Option<u32>,
    pub eprint: Option<u32>,
    pub now_ms: Option<u32>,
    pub random_below: Option<u32>,
    pub program_args: Option<u32>,
    pub set_exit_status: Option<u32>,
    pub concat: u32,
    pub cmp_text: u32,
    pub text_of_int: Option<u32>,
    pub parse_int: Option<u32>,
    pub text_of_f64_fixed: Option<u32>,
    pub text_length: Option<u32>,
    pub text_slice: Option<u32>,
    pub text_join: Option<u32>,
    pub text_contains: Option<u32>,
    pub text_starts_with: Option<u32>,
    pub text_ends_with: Option<u32>,
    pub text_upper: Option<u32>,
    pub text_lower: Option<u32>,
    pub text_split: Option<u32>,
    pub list_alloc: u32,
    pub list_unique: u32,
    pub list_grow: u32,
    pub list_range: u32,
    pub list_get_boxed: u32,
    pub list_set_boxed: u32,
    pub list_push_boxed: u32,
    pub list_remove: Option<u32>,
    pub list_insert: Option<u32>,
    pub list_sort: Option<u32>,
    pub list_slice: Option<u32>,
    pub list_concat: Option<u32>,
    pub list_reverse: Option<u32>,
    pub list_contains: Option<u32>,
    pub record_unique: u32,
    pub bytes_alloc: Option<u32>,
    pub bytes_unique: Option<u32>,
    pub bytes_reserve: Option<u32>,
    pub bytes_slice: Option<u32>,
    pub bytes_concat: Option<u32>,
    pub hex_of_bytes: Option<u32>,
    pub bytes_eq_const: Option<u32>,
    pub bytes_of_text: Option<u32>,
    pub bytes_of_list: Option<u32>,
    pub list_of_bytes: Option<u32>,
    pub float_bytes: Option<(u32, u32)>,
    pub val_eq: Option<u32>,
    pub map_empty: Option<u32>,
    pub map_set: Option<u32>,
    pub map_get: Option<u32>,
    pub map_get_or: Option<u32>,
    pub map_has: Option<u32>,
    pub map_remove: Option<u32>,
    pub map_keys: Option<u32>,
    pub map_values: Option<u32>,
    pub map_take_at: Option<u32>,
    pub map_put_at: Option<u32>,
    pub json_text: Option<u32>,
    pub json_parse: Option<u32>,
    pub text_of_f64: Option<u32>,
    pub math: Option<MathHelpers>,
    pub array: Option<ArrayHelpers>,
    pub text_ext: Option<TextExtHelpers>,
}

struct HelperEmitter<'a> {
    types: &'a mut TypePool,
    func_types: &'a mut Vec<u32>,
    func_bodies: &'a mut Vec<Vec<u8>>,
    next_fn_idx: &'a mut u32,
}

impl<'a> HelperEmitter<'a> {
    fn add(&mut self, params: Vec<u8>, results: Vec<u8>, body: Vec<u8>) -> u32 {
        let ty_idx = self.types.intern(params, results);
        self.func_types.push(ty_idx);
        self.func_bodies.push(body);
        let idx = *self.next_fn_idx;
        *self.next_fn_idx += 1;
        idx
    }

    fn add_self(
        &mut self,
        params: Vec<u8>,
        results: Vec<u8>,
        make: impl FnOnce(u32) -> Vec<u8>,
    ) -> u32 {
        let idx = *self.next_fn_idx;
        let body = make(idx);
        self.add(params, results, body)
    }
}

/// Emits helper functions for the enabled features and returns their function indices.
pub fn emit_helpers(
    feat: Features,
    wasi: WasiImports,
    types: &mut TypePool,
    data: &mut DataPool,
    func_types: &mut Vec<u32>,
    func_bodies: &mut Vec<Vec<u8>>,
    next_fn_idx: &mut u32,
) -> Helpers {
    let mut e = HelperEmitter {
        types,
        func_types,
        func_bodies,
        next_fn_idx,
    };

    let alloc = e.add(vec![TY_I32], vec![TY_I32], build_alloc_body());
    let free = e.add(vec![TY_I32], vec![], build_free_body());
    let memcpy = e.add(vec![TY_I32, TY_I32, TY_I32], vec![], build_memcpy_body());
    let dup = e.add(vec![TY_I32], vec![TY_I32], build_dup_body());
    let drop = e.add_self(vec![TY_I32], vec![], |idx| build_drop_body(idx, free));
    let box_i64 = e.add(vec![TY_I64], vec![TY_I32], build_box_i64_body(alloc));
    let print = wasi
        .fd_write
        .map(|fdw| e.add(vec![TY_I32], vec![], build_print_body(1, fdw, true)));
    let print_raw = wasi
        .fd_write
        .map(|fdw| e.add(vec![TY_I32], vec![], build_print_body(1, fdw, false)));
    let eprint = wasi
        .fd_write
        .map(|fdw| e.add(vec![TY_I32], vec![], build_print_body(2, fdw, true)));
    let now_ms = wasi
        .clock_time_get
        .map(|ctg| e.add(vec![], vec![TY_I64], build_now_ms_body(ctg)));
    let random_below = wasi
        .random_get
        .filter(|_| feat.wasi_random)
        .map(|rg| e.add(vec![TY_I64], vec![TY_I64], build_random_below_body(rg)));
    let set_exit_status = if feat.wasi_exit {
        Some(e.add(vec![TY_I64], vec![], build_set_exit_status_body()))
    } else {
        None
    };
    let concat = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_concat_body(alloc, memcpy),
    );
    let cmp_text = e.add(vec![TY_I32, TY_I32], vec![TY_I32], build_cmp_text_body());

    let f64_fmt = if feat.f64_fmt || feat.json || feat.math || feat.array {
        Some(emit_f64_fmt_helpers(
            F64FmtDeps {
                alloc,
                free,
                memcpy,
            },
            e.types,
            e.func_types,
            e.func_bodies,
            e.next_fn_idx,
        ))
    } else {
        None
    };

    let parse_int = feat.parse_int.then(|| {
        e.add(
            vec![TY_I32, TY_I32, TY_I32],
            vec![TY_I32],
            super::integer::build_parse_int(alloc, box_i64),
        )
    });
    let text_of_int = if feat.text_fmt {
        Some(e.add(
            vec![TY_I64],
            vec![TY_I32],
            build_text_of_int_body(alloc, memcpy),
        ))
    } else {
        None
    };
    let text_of_f64_fixed = if feat.f64_fmt {
        Some(
            f64_fmt
                .expect("f64_fmt for text_of_f64_fixed")
                .text_of_f64_fixed,
        )
    } else {
        None
    };

    let list_elem_size = e.add(vec![TY_I32], vec![TY_I32], build_list_elem_size_body());
    let list_alloc = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_list_alloc_body(alloc, list_elem_size),
    );
    let program_args = match (wasi.args_sizes_get, wasi.args_get) {
        (Some(asg), Some(ag)) => Some(e.add(
            vec![],
            vec![TY_I32],
            build_program_args_body(asg, ag, alloc, memcpy, list_alloc),
        )),
        _ => None,
    };
    let list_unique = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_list_unique_body(list_alloc, list_elem_size, memcpy, dup),
    );
    let list_grow = e.add(
        vec![TY_I32],
        vec![],
        build_list_grow_body(alloc, free, list_elem_size, memcpy),
    );
    let list_range = e.add(
        vec![TY_I64, TY_I64],
        vec![TY_I32],
        build_list_range_body(list_alloc),
    );
    let list_get_boxed = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_list_get_boxed_body(box_i64, dup),
    );
    let list_set_boxed = e.add(
        vec![TY_I32, TY_I32, TY_I32],
        vec![TY_I32],
        build_list_set_boxed_body(list_unique, drop),
    );
    let list_push_boxed = e.add(
        vec![TY_I32, TY_I32],
        vec![TY_I32],
        build_list_push_boxed_body(list_unique, list_grow, drop),
    );
    let list_remove = feat.list_remove.then(|| {
        e.add(
            vec![TY_I32, TY_I64],
            vec![TY_I32],
            build_list_edit_body(
                list_unique,
                list_elem_size,
                ListEdit::Remove { drop, copy: memcpy },
            ),
        )
    });
    let list_insert = feat.list_insert.then(|| {
        e.add(
            vec![TY_I32, TY_I64, TY_I32],
            vec![TY_I32],
            build_list_edit_body(
                list_unique,
                list_elem_size,
                ListEdit::Insert {
                    grow: list_grow,
                    set: list_set_boxed,
                },
            ),
        )
    });
    let record_unique = e.add(
        vec![TY_I32],
        vec![TY_I32],
        build_record_unique_body(alloc, memcpy, dup),
    );

    let (
        text_length,
        text_slice,
        text_join,
        text_contains,
        text_starts_with,
        text_ends_with,
        text_upper,
        text_lower,
        text_split,
    ) = if feat.text_ops {
        (
            Some(e.add(vec![TY_I32], vec![TY_I64], build_text_length_body())),
            Some(e.add(
                vec![TY_I32, TY_I64, TY_I64],
                vec![TY_I32],
                build_text_slice_body(alloc, memcpy),
            )),
            Some(e.add(
                vec![TY_I32, TY_I32],
                vec![TY_I32],
                build_text_join_body(alloc, memcpy),
            )),
            Some(e.add(
                vec![TY_I32, TY_I32],
                vec![TY_I32],
                build_text_contains_body(),
            )),
            Some(e.add(
                vec![TY_I32, TY_I32],
                vec![TY_I32],
                build_text_starts_with_body(),
            )),
            Some(e.add(
                vec![TY_I32, TY_I32],
                vec![TY_I32],
                build_text_ends_with_body(),
            )),
            Some(e.add(
                vec![TY_I32],
                vec![TY_I32],
                build_text_case_body(alloc, true),
            )),
            Some(e.add(
                vec![TY_I32],
                vec![TY_I32],
                build_text_case_body(alloc, false),
            )),
            Some(e.add(
                vec![TY_I32, TY_I32],
                vec![TY_I32],
                build_text_split_body(alloc, memcpy, list_alloc, list_grow),
            )),
        )
    } else {
        (None, None, None, None, None, None, None, None, None)
    };

    let list_sort = if feat.list_sort {
        let sort_i64 = e.add(
            vec![TY_I32, TY_I32],
            vec![TY_I32],
            build_list_sort_i64_body(alloc, free, list_unique),
        );
        let sort_shell = e.add(
            vec![TY_I32, TY_I32],
            vec![TY_I32],
            build_list_sort_shell_body(list_unique, cmp_text),
        );
        Some(e.add(
            vec![TY_I32, TY_I32],
            vec![TY_I32],
            build_list_sort_dispatch_body(sort_i64, sort_shell),
        ))
    } else {
        None
    };

    let (val_eq, val_hash) = if feat.val_eq || feat.map || feat.list_extra {
        let eq_idx = e.add_self(vec![TY_I32, TY_I32], vec![TY_I32], |idx| {
            build_val_eq_body(idx, cmp_text, list_get_boxed, drop)
        });
        let hash_idx = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_val_hash_body(wasi.random_get),
        );
        (Some(eq_idx), Some(hash_idx))
    } else {
        (None, None)
    };

    let (list_slice, list_concat, list_reverse, list_contains) = if feat.list_extra {
        (
            Some(e.add(
                vec![TY_I32, TY_I64, TY_I64],
                vec![TY_I32],
                build_list_slice_body(list_alloc, list_elem_size, memcpy, dup, drop),
            )),
            Some(e.add(
                vec![TY_I32, TY_I32],
                vec![TY_I32],
                build_list_concat_body(
                    list_alloc,
                    list_elem_size,
                    memcpy,
                    list_get_boxed,
                    dup,
                    drop,
                ),
            )),
            Some(e.add(
                vec![TY_I32],
                vec![TY_I32],
                build_list_reverse_body(list_alloc, list_elem_size, memcpy, dup, drop),
            )),
            Some(e.add(
                vec![TY_I32, TY_I32],
                vec![TY_I32],
                build_list_contains_body(list_get_boxed, val_eq.unwrap(), drop),
            )),
        )
    } else {
        (None, None, None, None)
    };

    let (
        bytes_alloc,
        bytes_unique,
        bytes_reserve,
        bytes_slice,
        bytes_concat,
        hex_of_bytes,
        bytes_eq_const,
        bytes_of_text,
        bytes_of_list,
        list_of_bytes,
    ) = if feat.bytes {
        let ba = e.add(vec![TY_I32], vec![TY_I32], build_bytes_alloc_body(alloc));
        let bu = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_bytes_unique_body(ba, memcpy),
        );
        let br = e.add(
            vec![TY_I32, TY_I32],
            vec![],
            build_bytes_reserve_body(alloc, free, memcpy),
        );
        let bs = e.add(
            vec![TY_I32, TY_I64, TY_I64],
            vec![TY_I32],
            build_bytes_slice_body(ba, memcpy),
        );
        let bc = e.add(
            vec![TY_I32, TY_I32],
            vec![TY_I32],
            build_bytes_concat_body(bu, br, memcpy),
        );
        let hx = e.add(vec![TY_I32], vec![TY_I32], build_hex_of_bytes_body(alloc));
        let eqc = e.add(
            vec![TY_I32, TY_I32],
            vec![TY_I32],
            build_bytes_eq_const_body(),
        );
        let bot = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_bytes_of_text_body(ba, memcpy),
        );
        let bol = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_bytes_of_list_body(ba, memcpy),
        );
        let lob = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_list_of_bytes_body(list_alloc, memcpy),
        );
        (
            Some(ba),
            Some(bu),
            Some(br),
            Some(bs),
            Some(bc),
            Some(hx),
            Some(eqc),
            Some(bot),
            Some(bol),
            Some(lob),
        )
    } else {
        (None, None, None, None, None, None, None, None, None, None)
    };

    let (
        map_empty,
        map_set,
        map_get,
        map_get_or,
        map_has,
        map_remove,
        map_keys,
        map_values,
        map_take_at,
        map_put_at,
    ) = if feat.map {
        let eq = val_eq.unwrap();
        let vh = val_hash.unwrap();
        let me = e.add(vec![], vec![TY_I32], build_map_empty_body(alloc));
        let mf = e.add(
            vec![TY_I32, TY_I32, TY_I32],
            vec![TY_I32],
            build_map_find_body(eq),
        );
        let mrehash = e.add(
            vec![TY_I32, TY_I32],
            vec![],
            build_map_rehash_body(alloc, free),
        );
        let muniq = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_map_unique_body(alloc, memcpy, dup),
        );
        let mset = e.add(
            vec![TY_I32, TY_I32, TY_I32],
            vec![TY_I32],
            build_map_set_body(alloc, free, drop, memcpy, muniq, mrehash, mf, vh),
        );
        let mget = e.add(
            vec![TY_I32, TY_I32],
            vec![TY_I32],
            build_map_get_body(alloc, mf, vh, dup),
        );
        let mgetor = e.add(
            vec![TY_I32, TY_I32, TY_I32],
            vec![TY_I32],
            build_map_get_or_body(mf, vh, dup, drop),
        );
        let mhas = e.add(
            vec![TY_I32, TY_I32],
            vec![TY_I32],
            build_map_has_body(mf, vh),
        );
        let mrem = e.add(
            vec![TY_I32, TY_I32],
            vec![TY_I32],
            build_map_remove_body(muniq, eq, vh, drop),
        );
        let mkeys = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_map_collect_body(list_alloc, dup, 0),
        );
        let mvals = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_map_collect_body(list_alloc, dup, 4),
        );
        let mtake = e.add(
            vec![TY_I32, TY_I32, TY_I32],
            vec![TY_I32],
            build_map_take_at_body(mf, vh, dup, drop),
        );
        let mput = e.add(
            vec![TY_I32, TY_I32, TY_I32],
            vec![TY_I32],
            build_map_put_at_body(mset),
        );
        (
            Some(me),
            Some(mset),
            Some(mget),
            Some(mgetor),
            Some(mhas),
            Some(mrem),
            Some(mkeys),
            Some(mvals),
            Some(mtake),
            Some(mput),
        )
    } else {
        (None, None, None, None, None, None, None, None, None, None)
    };

    let (json_text, json_parse, text_of_f64) = if feat.json {
        let err_msg_addr = data.intern_text("invalid json");
        let ff = f64_fmt.expect("f64_fmt for json");
        let jh = emit_json_helpers(
            JsonDeps {
                alloc,
                drop,
                memcpy,
                box_i64,
                list_alloc,
                list_grow,
                bytes_alloc: bytes_alloc.expect("bytes_alloc for json"),
                bytes_reserve: bytes_reserve.expect("bytes_reserve for json"),
                map_empty: map_empty.expect("map_empty for json"),
                map_set: map_set.expect("map_set for json"),
                format_f64_to_mem: ff.format_f64_to_mem,
                parse_f64_bytes: ff.parse_f64_bytes,
                err_msg_addr,
            },
            e.types,
            e.func_types,
            e.func_bodies,
            e.next_fn_idx,
        );
        (
            Some(jh.json_text),
            Some(jh.json_parse),
            Some(jh.text_of_f64),
        )
    } else {
        (None, None, None)
    };

    let math = if feat.math || feat.array {
        let ff = f64_fmt.expect("f64_fmt for math");
        Some(emit_math_helpers(
            MathDeps {
                alloc,
                box_i64,
                parse_f64_bytes: ff.parse_f64_bytes,
            },
            e.types,
            e.func_types,
            e.func_bodies,
            e.next_fn_idx,
        ))
    } else {
        None
    };

    let arr_f64_at = (feat.array || feat.float_bytes).then(|| {
        e.add(
            vec![TY_I32, TY_I32],
            vec![TY_F64],
            super::array::build_arr_f64_at(),
        )
    });
    let float_bytes = feat.float_bytes.then(|| {
        let pack = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_pack_f32(bytes_alloc.expect("bytes"), arr_f64_at.expect("F64 list")),
        );
        let unpack = e.add(
            vec![TY_I32],
            vec![TY_I32],
            build_unpack_f32(alloc, list_alloc),
        );
        (pack, unpack)
    });
    let array = if feat.array {
        Some(emit_array_helpers(
            ArrayDeps {
                alloc,
                dup,
                drop,
                memcpy,
                box_i64,
                list_alloc,
                concat,
                text_of_int: text_of_int.expect("text_of_int for array"),
                text_of_f64: text_of_f64.expect("text_of_f64 for array"),
                math: math.expect("math for array"),
                arr_f64_at: arr_f64_at.expect("F64 list"),
            },
            e.types,
            data,
            e.func_types,
            e.func_bodies,
            e.next_fn_idx,
        ))
    } else {
        None
    };

    let text_ext = if feat.text_ext {
        Some(emit_text_ext_helpers(
            TextExtDeps {
                alloc,
                drop,
                memcpy,
                box_i64,
                list_alloc,
                bytes_alloc: bytes_alloc.expect("bytes_alloc for text_ext"),
            },
            e.types,
            e.func_types,
            e.func_bodies,
            e.next_fn_idx,
        ))
    } else {
        None
    };

    Helpers {
        alloc,
        dup,
        drop,
        box_i64,
        print,
        print_raw,
        eprint,
        now_ms,
        random_below,
        program_args,
        set_exit_status,
        concat,
        cmp_text,
        text_of_int,
        parse_int,
        text_of_f64_fixed,
        text_length,
        text_slice,
        text_join,
        text_contains,
        text_starts_with,
        text_ends_with,
        text_upper,
        text_lower,
        text_split,
        list_alloc,
        list_unique,
        list_grow,
        list_range,
        list_get_boxed,
        list_set_boxed,
        list_push_boxed,
        list_remove,
        list_insert,
        list_sort,
        list_slice,
        list_concat,
        list_reverse,
        list_contains,
        record_unique,
        bytes_alloc,
        bytes_unique,
        bytes_reserve,
        bytes_slice,
        bytes_concat,
        hex_of_bytes,
        bytes_eq_const,
        bytes_of_text,
        bytes_of_list,
        list_of_bytes,
        float_bytes,
        val_eq,
        map_empty,
        map_set,
        map_get,
        map_get_or,
        map_has,
        map_remove,
        map_keys,
        map_values,
        map_take_at,
        map_put_at,
        json_text,
        json_parse,
        text_of_f64,
        math,
        array,
        text_ext,
    }
}

fn build_alloc_body() -> Vec<u8> {
    // param 0: size (i32) -> i32 (8-byte aligned ptr; [ptr - 8] holds size class 0..22 or -1)
    // locals: 1: cls, 2: bsize, 3: slot_addr, 4: ptr, 5: raw, 6: next, 7: cur_bytes
    let mut c = Code::new();
    c.i32_const(0);
    c.local_set(1);
    c.i32_const(16);
    c.local_set(2);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(2);
    c.local_get(0);
    c.op(OP_I32_GE_S);
    c.local_get(1);
    c.i32_const(FREELIST_CLASSES);
    c.op(OP_I32_GE_S);
    c.op(OP_I32_OR);
    c.br_if(1);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.local_set(2);
    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(1);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Try popping from size-class free list when size <= 32 MiB
    c.local_get(1);
    c.i32_const(FREELIST_CLASSES);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    {
        c.i32_const(SCRATCH_FREELIST);
        c.local_get(1);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_tee(3);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_tee(4);
        c.if_(TY_VOID);
        {
            c.local_get(3);
            c.local_get(4);
            c.load(OP_I32_LOAD, 2, 0);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(4);
            c.op(OP_RETURN);
        }
        c.op(OP_END);
    }
    c.op(OP_ELSE);
    {
        c.local_get(0);
        c.i32_const(7);
        c.op(OP_I32_ADD);
        c.i32_const(-8);
        c.op(OP_I32_AND);
        c.local_set(2);
        c.i32_const(-1);
        c.local_set(1);
    }
    c.op(OP_END);

    // Bump-allocate 8-byte header + bsize payload
    c.global_get(0);
    c.local_tee(5);
    c.i32_const(8);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.local_tee(6);
    c.op(OP_MEMORY_SIZE);
    c.buf.push(0x00);
    c.i32_const(16);
    c.op(OP_I32_SHL);
    c.local_tee(7);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    {
        c.local_get(6);
        c.local_get(7);
        c.op(OP_I32_SUB);
        c.i32_const(65535);
        c.op(OP_I32_ADD);
        c.i32_const(16);
        c.op(OP_I32_SHR_U);
        c.op(OP_MEMORY_GROW);
        c.buf.push(0x00);
        c.i32_const(-1);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.op(OP_UNREACHABLE);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(6);
    c.global_set(0);
    c.local_get(5);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(5);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(5);
    c.i32_const(8);
    c.op(OP_I32_ADD);
    c.finish_body(&[(7, TY_I32)])
}

fn build_free_body() -> Vec<u8> {
    // param 0: ptr (i32) -> ()
    // locals: 1: cls, 2: slot_addr
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(DATA_START as i32);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(8);
    c.op(OP_I32_SUB);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(1);
    c.i32_const(FREELIST_CLASSES);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    {
        c.i32_const(SCRATCH_FREELIST);
        c.local_get(1);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_tee(2);
        c.local_get(0);
        c.local_get(2);
        c.load(OP_I32_LOAD, 2, 0);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(0);
        c.store(OP_I32_STORE, 2, 0);
    }
    c.op(OP_END);
    c.finish_body(&[(2, TY_I32)])
}

fn build_drop_body(self_idx: u32, free_idx: u32) -> Vec<u8> {
    // param 0: ptr (i32) -> ()
    // locals: 1: rc, 2: tag, 3: n, 4: i, 5: dp, 6: off
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(DATA_START as i32);
    c.op(OP_I32_LT_U);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(1);
    c.i32_const(0);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // rc == 1 -> mark as freeing (-1) to prevent double-free / cycles from re-entering
    c.local_get(0);
    c.i32_const(-1);
    c.store(OP_I32_STORE, 2, 0);

    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_set(2);

    // TAG_TEXT | TAG_BOX: single allocation, no children
    c.local_get(2);
    c.i32_const(TAG_TEXT);
    c.op(OP_I32_EQ);
    c.local_get(2);
    c.i32_const(TAG_BOX);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.local_get(0);
    c.call(free_idx);
    c.op(OP_RETURN);
    c.op(OP_END);

    // TAG_BYTES: free backing buffer if non-zero, then header
    c.local_get(2);
    c.i32_const(TAG_BYTES);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_tee(5);
        c.if_(TY_VOID);
        c.local_get(5);
        c.call(free_idx);
        c.op(OP_END);
        c.local_get(0);
        c.call(free_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // TAG_LIST: drop LK_VAL elements, free backing buffer, then header
    c.local_get(2);
    c.i32_const(TAG_LIST);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_tee(5);
        c.if_(TY_VOID);
        {
            c.local_get(0);
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(LK_VAL);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            {
                c.local_get(0);
                c.load(OP_I32_LOAD, 2, 8);
                c.local_set(3);
                c.i32_const(0);
                c.local_set(4);
                c.block(TY_VOID);
                c.loop_(TY_VOID);
                c.local_get(4);
                c.local_get(3);
                c.op(OP_I32_GE_S);
                c.br_if(1);
                c.local_get(5);
                c.local_get(4);
                c.i32_const(2);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.load(OP_I32_LOAD, 2, 0);
                c.call(self_idx);
                c.local_get(4);
                c.i32_const(1);
                c.op(OP_I32_ADD);
                c.local_set(4);
                c.br(0);
                c.op(OP_END);
                c.op(OP_END);
            }
            c.op(OP_END);
            c.local_get(5);
            c.call(free_idx);
        }
        c.op(OP_END);
        c.local_get(0);
        c.call(free_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // TAG_RECORD: nfields at +8, ptrs at +16..
    c.local_get(2);
    c.i32_const(TAG_RECORD);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 8);
        c.local_set(3);
        c.i32_const(0);
        c.local_set(4);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(4);
        c.local_get(3);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(4);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 16);
        c.call(self_idx);
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(0);
        c.call(free_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // TAG_VARIANT | TAG_CLOSURE: n at +12, ptrs at +16..
    c.local_get(2);
    c.i32_const(TAG_VARIANT);
    c.op(OP_I32_EQ);
    c.local_get(2);
    c.i32_const(TAG_CLOSURE);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 12);
        c.local_set(3);
        c.i32_const(0);
        c.local_set(4);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(4);
        c.local_get(3);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(4);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 16);
        c.call(self_idx);
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(0);
        c.call(free_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // TAG_MAP: drop live (key, val) entries, free entries_ptr and buckets_ptr, then header
    c.local_get(2);
    c.i32_const(TAG_MAP);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 24);
        c.local_tee(5);
        c.if_(TY_VOID);
        {
            c.local_get(0);
            c.load(OP_I32_LOAD, 2, 12);
            c.local_set(3);
            c.i32_const(0);
            c.local_set(4);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(4);
            c.local_get(3);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(5);
            c.local_get(4);
            c.i32_const(4);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_tee(6);
            c.load(OP_I32_LOAD, 2, 12);
            c.if_(TY_VOID);
            {
                c.local_get(6);
                c.load(OP_I32_LOAD, 2, 0);
                c.call(self_idx);
                c.local_get(6);
                c.load(OP_I32_LOAD, 2, 4);
                c.call(self_idx);
            }
            c.op(OP_END);
            c.local_get(4);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(4);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
            c.local_get(5);
            c.call(free_idx);
        }
        c.op(OP_END);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 28);
        c.local_tee(5);
        c.if_(TY_VOID);
        c.local_get(5);
        c.call(free_idx);
        c.op(OP_END);
        c.local_get(0);
        c.call(free_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // TAG_TASK: if done, drop result_ptr (+12); if pending, drop n_args (+20) at +40..
    c.local_get(2);
    c.i32_const(TAG_TASK);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 8);
        c.if_(TY_VOID);
        {
            c.local_get(0);
            c.load(OP_I32_LOAD, 2, 12);
            c.call(self_idx);
        }
        c.op(OP_ELSE);
        {
            c.local_get(0);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_set(3);
            c.i32_const(0);
            c.local_set(4);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(4);
            c.local_get(3);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(0);
            c.local_get(4);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD, 2, 40);
            c.call(self_idx);
            c.local_get(4);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(4);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);
        c.local_get(0);
        c.call(free_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    c.local_get(0);
    c.call(free_idx);
    c.finish_body(&[(6, TY_I32)])
}

fn build_memcpy_body() -> Vec<u8> {
    // params: 0: dst, 1: src, 2: len -> ()
    // local: 3: i
    // Fast word-at-a-time copy (8 bytes per iter) followed by tail bytes.
    let mut c = Code::new();
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.i32_const(8);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.op(OP_I32_GT_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I64_LOAD, 0, 0);
    c.store(OP_I64_STORE, 0, 0);
    c.local_get(3);
    c.i32_const(8);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.finish_body(&[(1, TY_I32)])
}

fn build_dup_body() -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 0);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        {
            c.local_get(0);
            c.local_get(0);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);
        }
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(0);
    c.finish_body(&[])
}

pub(super) fn emit_opt_none(c: &mut Code, alloc: u32, tmp: u32) {
    c.i32_const(16);
    c.call(alloc);
    c.local_tee(tmp);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(tmp);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(tmp);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(tmp);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(tmp);
}

pub(super) fn emit_opt_some_ptr(c: &mut Code, alloc: u32, tmp: u32, ptr_local: u32) {
    c.i32_const(20);
    c.call(alloc);
    c.local_tee(tmp);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(tmp);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(tmp);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(tmp);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(tmp);
    c.local_get(ptr_local);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(tmp);
}

fn build_box_i64_body(alloc_idx: u32) -> Vec<u8> {
    // param 0: val (i64) -> i32 (TAG_BOX ptr)
    // local 1: ptr
    let mut c = Code::new();
    c.i32_const(16);
    c.call(alloc_idx);
    c.local_tee(1);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(1);
    c.i32_const(TAG_BOX);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(1);
    c.local_get(0);
    c.store(OP_I64_STORE, 3, 8);
    c.local_get(1);
    c.finish_body(&[(1, TY_I32)])
}

fn build_print_body(fd: i32, fd_write_idx: u32, newline: bool) -> Vec<u8> {
    let mut c = Code::new();
    c.i32_const(SCRATCH_IOV);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 0);
    c.i32_const(SCRATCH_IOV + 4);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.store(OP_I32_STORE, 2, 0);
    let iov_count = if newline {
        c.i32_const(SCRATCH_NL);
        c.i32_const(10);
        c.store(OP_I32_STORE8, 0, 0);
        c.i32_const(SCRATCH_IOV + 8);
        c.i32_const(SCRATCH_NL);
        c.store(OP_I32_STORE, 2, 0);
        c.i32_const(SCRATCH_IOV + 12);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        2
    } else {
        1
    };
    c.i32_const(fd);
    c.i32_const(SCRATCH_IOV);
    c.i32_const(iov_count);
    c.i32_const(SCRATCH_NWRITTEN);
    c.call(fd_write_idx);
    c.op(OP_DROP);
    c.finish_body(&[])
}

fn build_now_ms_body(clock_time_get_idx: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.i32_const(0); // CLOCKID_REALTIME
    c.i64_const(1_000_000);
    c.i32_const(SCRATCH_WASI);
    c.call(clock_time_get_idx);
    c.op(OP_DROP);
    c.i32_const(SCRATCH_WASI);
    c.load(OP_I64_LOAD, 3, 0);
    c.i64_const(1_000_000);
    c.op(OP_I64_DIV_U);
    c.finish_body(&[])
}

fn build_random_below_body(random_get_idx: u32) -> Vec<u8> {
    // param 0: limit (i64) -> i64
    let mut c = Code::new();
    c.local_get(0);
    c.i64_const(0);
    c.op(OP_I64_LE_S);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.i32_const(SCRATCH_WASI);
    c.i32_const(8);
    c.call(random_get_idx);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.i32_const(SCRATCH_WASI);
    c.load(OP_I64_LOAD, 3, 0);
    c.local_get(0);
    c.op(OP_I64_REM_U);
    c.finish_body(&[])
}

fn build_set_exit_status_body() -> Vec<u8> {
    // param 0: status (i64) -> void
    let mut c = Code::new();
    c.local_get(0);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(0);
    c.i64_const(255);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.i32_const(SCRATCH_EXIT_STATUS);
    c.local_get(0);
    c.op(OP_I32_WRAP_I64);
    c.store(OP_I32_STORE, 2, 0);
    c.finish_body(&[])
}

fn build_program_args_body(
    args_sizes_get_idx: u32,
    args_get_idx: u32,
    alloc_idx: u32,
    memcpy_idx: u32,
    list_alloc_idx: u32,
) -> Vec<u8> {
    // locals: 0: argc, 1: buf_size, 2: argv_ptr, 3: argv_buf, 4: list,
    //         5: data_ptr, 6: i, 7: s, 8: len, 9: txt
    let mut c = Code::new();
    c.i32_const(SCRATCH_WASI);
    c.i32_const(SCRATCH_WASI + 4);
    c.call(args_sizes_get_idx);
    c.op(OP_DROP);
    c.i32_const(SCRATCH_WASI);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.i32_const(LK_VAL);
    c.i32_const(0);
    c.call(list_alloc_idx);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.i32_const(SCRATCH_WASI + 4);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(1);

    c.local_get(0);
    c.i32_const(4);
    c.op(OP_I32_MUL);
    c.call(alloc_idx);
    c.local_set(2);

    c.local_get(1);
    c.call(alloc_idx);
    c.local_set(3);

    c.local_get(2);
    c.local_get(3);
    c.call(args_get_idx);
    c.op(OP_DROP);

    // Allocate list of `argc - 1` args (skipping argv[0], the program name).
    c.i32_const(LK_VAL);
    c.local_get(0);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.call(list_alloc_idx);
    c.local_tee(4);
    c.local_get(0);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(4);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);

    c.i32_const(1);
    c.local_set(6);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(6);
    c.local_get(0);
    c.op(OP_I32_GE_S);
    c.br_if(1);

    // s = argv_ptr[i]
    c.local_get(2);
    c.local_get(6);
    c.i32_const(4);
    c.op(OP_I32_MUL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_set(7);

    // len = strlen(s)
    c.i32_const(0);
    c.local_set(8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(7);
    c.local_get(8);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.op(OP_I32_EQZ);
    c.br_if(1);
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // txt = alloc(12 + len)
    c.i32_const(12);
    c.local_get(8);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(9);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(9);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(9);
    c.local_get(8);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(9);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(7);
    c.local_get(8);
    c.call(memcpy_idx);

    // data_ptr[i - 1] = txt
    c.local_get(5);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.i32_const(4);
    c.op(OP_I32_MUL);
    c.op(OP_I32_ADD);
    c.local_get(9);
    c.store(OP_I32_STORE, 2, 0);

    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(4);
    c.finish_body(&[(10, TY_I32)])
}

fn build_concat_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.i32_const(12);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(4);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(4);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(4);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(4);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.call(memcpy_idx);
    c.local_get(4);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(3);
    c.call(memcpy_idx);
    c.local_get(4);
    c.finish_body(&[(3, TY_I32)])
}

fn build_cmp_text_body() -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_LT_U);
    c.if_(TY_I32);
    c.local_get(2);
    c.op(OP_ELSE);
    c.local_get(3);
    c.op(OP_END);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(4);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(6);
    c.local_get(1);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(7);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.local_get(6);
    c.local_get(7);
    c.op(OP_I32_SUB);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.finish_body(&[(6, TY_I32)])
}

fn build_text_of_int_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.i32_const(SCRATCH_BUF + 64);
    c.local_set(1);
    c.local_get(0);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.if_(TY_VOID);
    {
        c.i32_const(1);
        c.local_set(4);
        c.i64_const(0);
        c.local_get(0);
        c.i64_const(1);
        c.op(OP_I64_ADD);
        c.op(OP_I64_SUB);
        c.i64_const(1);
        c.op(OP_I64_ADD);
        c.local_set(5);
    }
    c.op(OP_ELSE);
    {
        c.local_get(0);
        c.local_set(5);
    }
    c.op(OP_END);
    c.loop_(TY_VOID);
    {
        c.local_get(1);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(1);
        c.local_get(5);
        c.i64_const(10);
        c.op(OP_I64_REM_U);
        c.op(OP_I32_WRAP_I64);
        c.i32_const(48);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE8, 0, 0);
        c.local_get(5);
        c.i64_const(10);
        c.op(OP_I64_DIV_U);
        c.local_tee(5);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.br_if(0);
    }
    c.op(OP_END);
    c.local_get(4);
    c.if_(TY_VOID);
    {
        c.local_get(1);
        c.i32_const(1);
        c.op(OP_I32_SUB);
        c.local_tee(1);
        c.i32_const(45);
        c.store(OP_I32_STORE8, 0, 0);
    }
    c.op(OP_END);
    c.i32_const(SCRATCH_BUF + 64);
    c.local_get(1);
    c.op(OP_I32_SUB);
    c.local_set(2);
    c.i32_const(12);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(3);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(3);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(3);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(2);
    c.call(memcpy_idx);
    c.local_get(3);
    c.finish_body(&[(4, TY_I32), (1, TY_I64)])
}

fn build_text_length_body() -> Vec<u8> {
    // param 0: text_ptr -> i64 (UTF-8 char count)
    // locals: 1: blen, 2: i, 3: cnt
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(2);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.i32_const(0xc0);
    c.op(OP_I32_AND);
    c.i32_const(0x80);
    c.op(OP_I32_NE);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(2);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_U);
    c.finish_body(&[(3, TY_I32)])
}

fn build_text_slice_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // params: 0: text (i32), 1: start (i64), 2: end (i64) -> i32 (Text)
    // locals: 3: blen, 4: i, 5: cp, 6: sb, 7: eb, 8: s32, 9: e32, 10: slen, 11: out
    let mut c = Code::new();
    // Load byte length first: a UTF-8 string has at most `blen` code points, so rejecting
    // `end > blen` in 64-bit arithmetic prevents `i32.wrap_i64` from masking huge bounds.
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(1);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I64_LT_S);
    c.op(OP_I32_OR);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(8);
    c.local_get(2);
    c.op(OP_I32_WRAP_I64);
    c.local_set(9);
    c.i32_const(-1);
    c.local_set(6);
    c.i32_const(-1);
    c.local_set(7);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(8);
        c.op(OP_I32_EQ);
        c.local_get(6);
        c.i32_const(0);
        c.op(OP_I32_LT_S);
        c.op(OP_I32_AND);
        c.if_(TY_VOID);
        c.local_get(4);
        c.local_set(6);
        c.op(OP_END);

        c.local_get(5);
        c.local_get(9);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.local_get(4);
        c.local_set(7);
        c.br(2);
        c.op(OP_END);

        c.local_get(4);
        c.local_get(3);
        c.op(OP_I32_GE_U);
        c.br_if(1);

        // Advance one UTF-8 character
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(4);
        c.local_get(3);
        c.op(OP_I32_GE_U);
        c.br_if(1);
        c.local_get(0);
        c.local_get(4);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 12);
        c.i32_const(0xc0);
        c.op(OP_I32_AND);
        c.i32_const(0x80);
        c.op(OP_I32_NE);
        c.br_if(1);
        c.local_get(4);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(5);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    // Validate sb >= 0 && eb >= 0
    c.local_get(6);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    c.local_get(7);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(7);
    c.local_get(6);
    c.op(OP_I32_SUB);
    c.local_set(10);
    c.i32_const(12);
    c.local_get(10);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(11);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(11);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(11);
    c.local_get(10);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(11);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.local_get(10);
    c.call(memcpy_idx);
    c.local_get(11);
    c.finish_body(&[(9, TY_I32)])
}

fn build_text_join_body(alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // params: 0: list_ptr, 1: sep_ptr -> i32 (Text)
    // locals: 2: n, 3: sep_len, 4: data, 5: i, 6: total, 7: out, 8: pos, 9: item, 10: ilen
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    // Pass 1: total byte length
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_get(3);
    c.op(OP_I32_MUL);
    c.local_set(6);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(6);
    c.local_get(4);
    c.local_get(5);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 0);
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    // Allocate output Text
    c.i32_const(12);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(7);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(7);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(7);
    c.local_get(6);
    c.store(OP_I32_STORE, 2, 8);
    // Pass 2: copy pieces + separator
    c.local_get(7);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.i32_const(0);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(5);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.local_get(3);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(8);
        c.local_get(1);
        c.i32_const(12);
        c.op(OP_I32_ADD);
        c.local_get(3);
        c.call(memcpy_idx);
        c.local_get(8);
        c.local_get(3);
        c.op(OP_I32_ADD);
        c.local_set(8);
    }
    c.op(OP_END);
    c.local_get(4);
    c.local_get(5);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(9);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(10);
    c.local_get(8);
    c.local_get(9);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(10);
    c.call(memcpy_idx);
    c.local_get(8);
    c.local_get(10);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(7);
    c.finish_body(&[(9, TY_I32)])
}

/// Boyer-Moore-Horspool substring search in pure Wasm 1.0 (~10x faster than naive scan).
fn build_text_contains_body() -> Vec<u8> {
    // params: 0: hay, 1: needle -> i32 (0 or 1)
    // locals: 2: n, 3: m, 4: hptr, 5: nptr, 6: i, 7: last, 8: pos, 9: lim, 10: ch, 11: k
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(3);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.local_get(1);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_set(5);

    // Clamp skip value to <= 255 since SCRATCH_BMH stores bytes.
    // local 11 holds default_skip = min(m, 255)
    c.local_get(3);
    c.i32_const(255);
    c.op(OP_I32_GT_U);
    c.if_(TY_I32);
    c.i32_const(255);
    c.op(OP_ELSE);
    c.local_get(3);
    c.op(OP_END);
    c.local_set(11);

    // Fill SCRATCH_BMH[0..256] = default_skip
    c.i32_const(0);
    c.local_set(6);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(6);
    c.i32_const(256);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.i32_const(SCRATCH_BMH);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.local_get(11);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Populate skip table for needle[0 .. m-1]
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(7); // last = m - 1
    c.i32_const(0);
    c.local_set(6);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(6);
    c.local_get(7);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.i32_const(SCRATCH_BMH);
    c.local_get(5);
    c.local_get(6);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.op(OP_I32_ADD);
    // skip = min(last - i, 255)
    c.local_get(7);
    c.local_get(6);
    c.op(OP_I32_SUB);
    c.local_tee(10);
    c.i32_const(255);
    c.op(OP_I32_GT_U);
    c.if_(TY_I32);
    c.i32_const(255);
    c.op(OP_ELSE);
    c.local_get(10);
    c.op(OP_END);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    // Main BMH scan: pos = 0 ..= n - m
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.local_set(9); // lim = n - m
    c.local_get(5);
    c.local_get(7);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_set(6); // needle_last = needle[last]
    c.i32_const(0);
    c.local_set(8); // pos = 0

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(8);
    c.local_get(9);
    c.op(OP_I32_GT_U);
    c.br_if(1);
    c.local_get(4);
    c.local_get(8);
    c.op(OP_I32_ADD);
    c.local_get(7);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_tee(10); // ch = hay[pos + last]
    c.local_get(6);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        // Verify remaining bytes 0..last
        c.i32_const(0);
        c.local_set(11);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(11);
        c.local_get(7);
        c.op(OP_I32_GE_U);
        c.if_(TY_VOID);
        c.i32_const(1);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(4);
        c.local_get(8);
        c.op(OP_I32_ADD);
        c.local_get(11);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_get(5);
        c.local_get(11);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.op(OP_I32_NE);
        c.br_if(1);
        c.local_get(11);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(11);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(8);
    c.i32_const(SCRATCH_BMH);
    c.local_get(10);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(0);
    c.finish_body(&[(10, TY_I32)])
}

fn build_text_starts_with_body() -> Vec<u8> {
    // params: 0: text, 1: prefix -> i32 (0/1)
    // locals: 2: n, 3: m, 4: i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_get(1);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(1);
    c.finish_body(&[(3, TY_I32)])
}

fn build_text_ends_with_body() -> Vec<u8> {
    // params: 0: text, 1: suffix -> i32 (0/1)
    // locals: 2: n, 3: m, 4: off, 5: i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_SUB);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(3);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_get(1);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(1);
    c.finish_body(&[(4, TY_I32)])
}

fn build_text_case_body(alloc_idx: u32, to_upper: bool) -> Vec<u8> {
    // param 0: text -> i32 (new Text)
    // locals: 1: len, 2: out, 3: i, 4: ch
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.i32_const(12);
    c.local_get(1);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(2);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(2);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    c.local_get(0);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 12);
    c.local_tee(4);
    if to_upper {
        c.i32_const(b'a' as i32);
        c.op(OP_I32_GE_U);
        c.local_get(4);
        c.i32_const(b'z' as i32);
        c.op(OP_I32_LE_U);
        c.op(OP_I32_AND);
        c.if_(TY_VOID);
        c.local_get(4);
        c.i32_const(32);
        c.op(OP_I32_SUB);
        c.local_set(4);
        c.op(OP_END);
    } else {
        c.i32_const(b'A' as i32);
        c.op(OP_I32_GE_U);
        c.local_get(4);
        c.i32_const(b'Z' as i32);
        c.op(OP_I32_LE_U);
        c.op(OP_I32_AND);
        c.if_(TY_VOID);
        c.local_get(4);
        c.i32_const(32);
        c.op(OP_I32_ADD);
        c.local_set(4);
        c.op(OP_END);
    }
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.local_get(4);
    c.store(OP_I32_STORE8, 0, 12);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(4, TY_I32)])
}

fn build_text_split_body(
    alloc_idx: u32,
    memcpy_idx: u32,
    list_alloc_idx: u32,
    list_grow_idx: u32,
) -> Vec<u8> {
    // params: 0: text, 1: sep -> i32 (List<Text>)
    // locals: 2: n, 3: m, 4: out, 5: start, 6: pos, 7: k, 8: matched, 9: piece, 10: plen, 11: lidx
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(3);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.i32_const(LK_VAL);
    c.i32_const(16);
    c.call(list_alloc_idx);
    c.local_set(4);

    // Loop while pos + m <= n
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(6);
        c.local_get(3);
        c.op(OP_I32_ADD);
        c.local_get(2);
        c.op(OP_I32_GT_U);
        c.br_if(1);

        // Check if text[pos..pos+m] == sep[0..m]
        c.i32_const(1);
        c.local_set(8);
        c.i32_const(0);
        c.local_set(7);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(7);
        c.local_get(3);
        c.op(OP_I32_GE_U);
        c.br_if(1);
        c.local_get(0);
        c.local_get(6);
        c.op(OP_I32_ADD);
        c.local_get(7);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 12);
        c.local_get(1);
        c.local_get(7);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 12);
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.local_set(8);
        c.br(2);
        c.op(OP_END);
        c.local_get(7);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(7);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);

        c.local_get(8);
        c.if_(TY_VOID);
        {
            // Push slice text[start..pos]
            c.local_get(6);
            c.local_get(5);
            c.op(OP_I32_SUB);
            c.local_set(10);
            c.i32_const(12);
            c.local_get(10);
            c.op(OP_I32_ADD);
            c.call(alloc_idx);
            c.local_tee(9);
            c.i32_const(1);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(9);
            c.i32_const(TAG_TEXT);
            c.store(OP_I32_STORE, 2, 4);
            c.local_get(9);
            c.local_get(10);
            c.store(OP_I32_STORE, 2, 8);
            c.local_get(9);
            c.i32_const(12);
            c.op(OP_I32_ADD);
            c.local_get(0);
            c.i32_const(12);
            c.op(OP_I32_ADD);
            c.local_get(5);
            c.op(OP_I32_ADD);
            c.local_get(10);
            c.call(memcpy_idx);

            // Append piece to out (inline cap check)
            c.local_get(4);
            c.load(OP_I32_LOAD, 2, 8);
            c.local_tee(11);
            c.local_get(4);
            c.load(OP_I32_LOAD, 2, 12);
            c.op(OP_I32_GE_S);
            c.if_(TY_VOID);
            c.local_get(4);
            c.call(list_grow_idx);
            c.op(OP_END);
            c.local_get(4);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(11);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_get(9);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(4);
            c.local_get(11);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 8);

            c.local_get(6);
            c.local_get(3);
            c.op(OP_I32_ADD);
            c.local_tee(5);
            c.local_set(6);
        }
        c.op(OP_ELSE);
        {
            c.local_get(6);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(6);
        }
        c.op(OP_END);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Push final slice text[start..n]
    c.local_get(2);
    c.local_get(5);
    c.op(OP_I32_SUB);
    c.local_set(10);
    c.i32_const(12);
    c.local_get(10);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(9);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(9);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(9);
    c.local_get(10);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(9);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.i32_const(12);
    c.op(OP_I32_ADD);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.local_get(10);
    c.call(memcpy_idx);
    c.local_get(4);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(11);
    c.local_get(4);
    c.load(OP_I32_LOAD, 2, 12);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    c.local_get(4);
    c.call(list_grow_idx);
    c.op(OP_END);
    c.local_get(4);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(11);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(9);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(4);
    c.local_get(11);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);

    c.local_get(4);
    c.finish_body(&[(10, TY_I32)])
}

fn build_list_elem_size_body() -> Vec<u8> {
    // param 0: ek (LK_*) -> i32 (0, 1, 4, or 8)
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(LK_I64);
    c.op(OP_I32_EQ);
    c.local_get(0);
    c.i32_const(LK_F64);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(8);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(LK_I32);
    c.op(OP_I32_EQ);
    c.local_get(0);
    c.i32_const(LK_VAL);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(4);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.i32_const(LK_BOOL);
    c.op(OP_I32_EQ);
    c.local_get(0);
    c.i32_const(LK_U8);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.i32_const(0);
    c.finish_body(&[])
}

fn build_list_alloc_body(alloc_idx: u32, elem_size_idx: u32) -> Vec<u8> {
    // params: 0: elem_kind (LK_*), 1: cap -> i32 (List ptr)
    // locals: 2: hdr, 3: es
    let mut c = Code::new();
    c.i32_const(24);
    c.call(alloc_idx);
    c.local_tee(2);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(2);
    c.i32_const(TAG_LIST);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(2);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(2);
    c.local_get(0);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(0);
    c.call(elem_size_idx);
    c.local_set(3);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.local_get(3);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(1);
        c.local_get(3);
        c.op(OP_I32_MUL);
        c.call(alloc_idx);
        c.store(OP_I32_STORE, 2, 20);
    }
    c.op(OP_ELSE);
    {
        c.local_get(2);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 20);
    }
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(2, TY_I32)])
}

fn build_list_unique_body(
    list_alloc_idx: u32,
    elem_size_idx: u32,
    memcpy_idx: u32,
    dup_idx: u32,
) -> Vec<u8> {
    // params: 0: list_ptr, 1: want_ek -> i32
    // locals: 2: len, 3: cap, 4: ek, 5: nl, 6: es, 7: i, 8: ndata
    let mut c = Code::new();
    c.local_get(0);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(1);
    c.i32_const(4);
    c.call(list_alloc_idx);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(4);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.local_get(0);
        c.local_get(1);
        c.store(OP_I32_STORE, 2, 16);
        c.op(OP_END);
        c.local_get(0);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(4);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(1);
    c.local_set(4);
    c.op(OP_END);
    c.local_get(2);
    c.i32_const(4);
    c.op(OP_I32_LT_S);
    c.if_(TY_I32);
    c.i32_const(4);
    c.op(OP_ELSE);
    c.local_get(2);
    c.op(OP_END);
    c.local_set(3);
    c.local_get(4);
    c.local_get(3);
    c.call(list_alloc_idx);
    c.local_tee(5);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.call(elem_size_idx);
        c.local_set(6);
        c.local_get(5);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_tee(8);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(2);
        c.local_get(6);
        c.op(OP_I32_MUL);
        c.call(memcpy_idx);
        c.local_get(4);
        c.i32_const(LK_VAL);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            c.i32_const(0);
            c.local_set(7);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(7);
            c.local_get(2);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(8);
            c.local_get(7);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD, 2, 0);
            c.call(dup_idx);
            c.op(OP_DROP);
            c.local_get(7);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(7);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(5);
    c.finish_body(&[(7, TY_I32)])
}

fn build_list_grow_body(
    alloc_idx: u32,
    free_idx: u32,
    elem_size_idx: u32,
    memcpy_idx: u32,
) -> Vec<u8> {
    // param 0: list_ptr -> ()
    // locals: 1: len, 2: cap, 3: es, 4: ncap, 5: ndata, 6: old_data
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 12);
    c.local_tee(2);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.call(elem_size_idx);
    c.local_set(3);
    c.local_get(2);
    c.i32_const(4);
    c.op(OP_I32_LT_S);
    c.if_(TY_I32);
    c.i32_const(4);
    c.op(OP_ELSE);
    c.local_get(2);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.op(OP_END);
    c.local_set(4);
    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_MUL);
    c.call(alloc_idx);
    c.local_set(5);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(6);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(6);
        c.local_get(1);
        c.local_get(3);
        c.op(OP_I32_MUL);
        c.call(memcpy_idx);
    }
    c.op(OP_END);
    c.local_get(6);
    c.if_(TY_VOID);
    c.local_get(6);
    c.call(free_idx);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(0);
    c.local_get(5);
    c.store(OP_I32_STORE, 2, 20);
    c.finish_body(&[(6, TY_I32)])
}

fn build_list_range_body(list_alloc_idx: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(1);
    c.local_get(0);
    c.op(OP_I64_GT_S);
    c.if_(TY_I32);
    // Unsigned 64-bit difference cannot overflow; trap if n * 8 + header would exceed
    // signed i32::MAX in WASM32 linear memory before narrowing to i32.
    c.local_get(1);
    c.local_get(0);
    c.op(OP_I64_SUB);
    c.i64_const(268_435_447);
    c.op(OP_I64_GT_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.local_get(0);
    c.op(OP_I64_SUB);
    c.op(OP_I32_WRAP_I64);
    c.op(OP_ELSE);
    c.i32_const(0);
    c.op(OP_END);
    c.local_set(2);
    c.i32_const(LK_I64);
    c.local_get(2);
    c.call(list_alloc_idx);
    c.local_tee(3);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.local_get(5);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.local_get(5);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_I64_ADD);
    c.store(OP_I64_STORE, 3, 0);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(3);
    c.finish_body(&[(4, TY_I32)])
}

/// Reads element `idx` from any list (flat or boxed) and returns a `Value` ptr (dupped if `LK_VAL`).
fn build_list_get_boxed_body(box_i64_idx: u32, dup_idx: u32) -> Vec<u8> {
    // params: 0: list, 1: idx (i32) -> i32 (Value ptr)
    // locals: 2: ek, 3: data
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(2);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.local_get(2);
    c.i32_const(LK_VAL);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(1);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 0);
        c.call(dup_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(2);
    c.i32_const(LK_I64);
    c.op(OP_I32_EQ);
    c.local_get(2);
    c.i32_const(LK_F64);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(1);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I64_LOAD, 3, 0);
        c.call(box_i64_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(2);
    c.i32_const(LK_I32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(1);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 0);
        c.op(OP_I64_EXTEND_I32_U);
        c.call(box_i64_idx);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    // LK_BOOL / LK_U8 (1 byte)
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.op(OP_I64_EXTEND_I32_U);
    c.call(box_i64_idx);
    c.finish_body(&[(2, TY_I32)])
}

/// Sets element `idx` in any list from a boxed `Value` ptr, unboxing if the list is flat.
fn build_list_set_boxed_body(list_unique_idx: u32, drop_idx: u32) -> Vec<u8> {
    // params: 0: list, 1: idx (i32), 2: val (Value ptr) -> i32 (List)
    // locals: 3: l, 4: ek, 5: data, 6: slot
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(LK_VAL);
    c.call(list_unique_idx);
    c.local_tee(3);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(4);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    c.local_get(4);
    c.i32_const(LK_VAL);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(1);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_tee(6);
        c.load(OP_I32_LOAD, 2, 0);
        c.call(drop_idx);
        c.local_get(6);
        c.local_get(2);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(3);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(4);
    c.i32_const(LK_I64);
    c.op(OP_I32_EQ);
    c.local_get(4);
    c.i32_const(LK_F64);
    c.op(OP_I32_EQ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(1);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_get(2);
        c.load(OP_I64_LOAD, 3, 8);
        c.store(OP_I64_STORE, 3, 0);
        c.local_get(2);
        c.call(drop_idx);
        c.local_get(3);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(4);
    c.i32_const(LK_I32);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(1);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_get(2);
        c.load(OP_I64_LOAD, 3, 8);
        c.op(OP_I32_WRAP_I64);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(2);
        c.call(drop_idx);
        c.local_get(3);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    // 1 byte
    c.local_get(5);
    c.local_get(1);
    c.op(OP_I32_ADD);
    c.local_get(2);
    c.load(OP_I64_LOAD, 3, 8);
    c.op(OP_I32_WRAP_I64);
    c.store(OP_I32_STORE8, 0, 0);
    c.local_get(2);
    c.call(drop_idx);
    c.local_get(3);
    c.finish_body(&[(4, TY_I32)])
}

/// Pushes a boxed `Value` ptr onto any list (flat or `LK_VAL`).
fn build_list_push_boxed_body(list_unique_idx: u32, list_grow_idx: u32, drop_idx: u32) -> Vec<u8> {
    // params: 0: list, 1: val (Value ptr) -> i32 (List)
    // locals: 2: l, 3: len, 4: ek, 5: data
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(LK_VAL);
    c.call(list_unique_idx);
    c.local_tee(2);
    c.call(list_grow_idx);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(4);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    c.local_get(4);
    c.i32_const(LK_VAL);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(3);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_get(1);
        c.store(OP_I32_STORE, 2, 0);
    }
    c.op(OP_ELSE);
    {
        c.local_get(4);
        c.i32_const(LK_I64);
        c.op(OP_I32_EQ);
        c.local_get(4);
        c.i32_const(LK_F64);
        c.op(OP_I32_EQ);
        c.op(OP_I32_OR);
        c.if_(TY_VOID);
        {
            c.local_get(5);
            c.local_get(3);
            c.i32_const(3);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_get(1);
            c.load(OP_I64_LOAD, 3, 8);
            c.store(OP_I64_STORE, 3, 0);
        }
        c.op(OP_ELSE);
        {
            c.local_get(4);
            c.i32_const(LK_I32);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            {
                c.local_get(5);
                c.local_get(3);
                c.i32_const(2);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.local_get(1);
                c.load(OP_I64_LOAD, 3, 8);
                c.op(OP_I32_WRAP_I64);
                c.store(OP_I32_STORE, 2, 0);
            }
            c.op(OP_ELSE);
            {
                c.local_get(5);
                c.local_get(3);
                c.op(OP_I32_ADD);
                c.local_get(1);
                c.load(OP_I64_LOAD, 3, 8);
                c.op(OP_I32_WRAP_I64);
                c.store(OP_I32_STORE8, 0, 0);
            }
            c.op(OP_END);
        }
        c.op(OP_END);
        c.local_get(1);
        c.call(drop_idx);
    }
    c.op(OP_END);
    c.local_get(2);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(2);
    c.finish_body(&[(4, TY_I32)])
}

/// 8-bit LSD radix sort for flat `LK_I64` lists, skipping zero-variance byte passes.
fn build_list_sort_i64_body(alloc_idx: u32, free_idx: u32, list_unique_idx: u32) -> Vec<u8> {
    // params: 0: list, 1: unsigned (0/1) -> i32 (List)
    // locals i32: 2: l, 3: n, 4: src, 5: dst, 6: counts, 7: pass, 8: i, 9: b, 10: acc, 11: cnt, 12: tmp_ptr
    // locals i64: 13: first, 14: diff, 15: val
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(LK_I64);
    c.call(list_unique_idx);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(3);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.local_get(2);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4); // src
    // Compute diff = OR_i (src[i] ^ src[0]) to skip invariant byte passes
    c.local_get(4);
    c.load(OP_I64_LOAD, 3, 0);
    c.local_set(13);
    c.i32_const(1);
    c.local_set(8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(8);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(14);
    c.local_get(4);
    c.local_get(8);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I64_LOAD, 3, 0);
    c.local_get(13);
    c.op(OP_I64_XOR);
    c.op(OP_I64_OR);
    c.local_set(14);
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(14);
    c.i64_const(0);
    c.op(OP_I64_EQ);
    c.if_(TY_VOID);
    c.local_get(2);
    c.op(OP_RETURN);
    c.op(OP_END);

    // Allocate counts (1024 bytes) and dst (n * 8 bytes)
    c.i32_const(1024);
    c.call(alloc_idx);
    c.local_set(6);
    c.local_get(3);
    c.i32_const(3);
    c.op(OP_I32_SHL);
    c.call(alloc_idx);
    c.local_set(5);

    // For pass = 0..8
    c.i32_const(0);
    c.local_set(7);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(7);
        c.i32_const(8);
        c.op(OP_I32_GE_S);
        c.br_if(1);

        // Skip pass if ((diff >> (pass * 8)) & 0xff) == 0
        c.local_get(14);
        c.local_get(7);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I64_EXTEND_I32_U);
        c.op(OP_I64_SHR_U);
        c.i64_const(0xff);
        c.op(OP_I64_AND);
        c.i64_const(0);
        c.op(OP_I64_NE);
        c.if_(TY_VOID);
        {
            // Zero counts[0..256]
            c.i32_const(0);
            c.local_set(8);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(8);
            c.i32_const(1024);
            c.op(OP_I32_GE_U);
            c.br_if(1);
            c.local_get(6);
            c.local_get(8);
            c.op(OP_I32_ADD);
            c.i64_const(0);
            c.store(OP_I64_STORE, 3, 0);
            c.local_get(8);
            c.i32_const(8);
            c.op(OP_I32_ADD);
            c.local_set(8);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);

            // flip_mask in local 12: (pass == 7 && unsigned == 0) ? 0x80 : 0
            c.local_get(7);
            c.i32_const(7);
            c.op(OP_I32_EQ);
            c.local_get(1);
            c.op(OP_I32_EQZ);
            c.op(OP_I32_AND);
            c.if_(TY_I32);
            c.i32_const(0x80);
            c.op(OP_ELSE);
            c.i32_const(0);
            c.op(OP_END);
            c.local_set(12);

            // Count occurrences using byte load directly at src + i*8 + pass!
            c.i32_const(0);
            c.local_set(8);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(8);
            c.local_get(3);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(4);
            c.local_get(8);
            c.i32_const(3);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_get(7);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_get(12);
            c.op(OP_I32_XOR);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.local_get(6);
            c.op(OP_I32_ADD);
            c.local_tee(9);
            c.local_get(9);
            c.load(OP_I32_LOAD, 2, 0);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(8);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(8);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);

            // Prefix sums in counts[0..256]
            c.i32_const(0);
            c.local_set(10); // acc = 0
            c.i32_const(0);
            c.local_set(8);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(8);
            c.i32_const(256);
            c.op(OP_I32_GE_U);
            c.br_if(1);
            c.local_get(6);
            c.local_get(8);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_tee(9);
            c.load(OP_I32_LOAD, 2, 0);
            c.local_set(11); // cnt
            c.local_get(9);
            c.local_get(10);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(10);
            c.local_get(11);
            c.op(OP_I32_ADD);
            c.local_set(10);
            c.local_get(8);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(8);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);

            // Scatter src -> dst
            c.i32_const(0);
            c.local_set(8);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(8);
            c.local_get(3);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(4);
            c.local_get(8);
            c.i32_const(3);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_tee(11); // elem_addr
            c.load(OP_I64_LOAD, 3, 0);
            c.local_set(15);
            c.local_get(11);
            c.local_get(7);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.local_get(12);
            c.op(OP_I32_XOR);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.local_get(6);
            c.op(OP_I32_ADD);
            c.local_tee(9); // &counts[b]
            c.load(OP_I32_LOAD, 2, 0);
            c.local_tee(10); // pos
            c.i32_const(3);
            c.op(OP_I32_SHL);
            c.local_get(5);
            c.op(OP_I32_ADD);
            c.local_get(15);
            c.store(OP_I64_STORE, 3, 0);
            c.local_get(9);
            c.local_get(10);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.store(OP_I32_STORE, 2, 0);
            c.local_get(8);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(8);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);

            // Swap src and dst
            c.local_get(4);
            c.local_set(12);
            c.local_get(5);
            c.local_set(4);
            c.local_get(12);
            c.local_set(5);
        }
        c.op(OP_END);

        c.local_get(7);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(7);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    // Point list.data at final sorted buffer `src` and set cap = n if swapped.
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(4);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.local_get(2);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 20);
    c.local_get(2);
    c.local_get(3);
    c.store(OP_I32_STORE, 2, 12);
    c.op(OP_END);

    // Free the unused ping-pong buffer (`dst`) and the 1024-byte `counts` buffer.
    c.local_get(5);
    c.call(free_idx);
    c.local_get(6);
    c.call(free_idx);

    c.local_get(2);
    c.finish_body(&[(11, TY_I32), (3, TY_I64)])
}

/// Shellsort fallback for `LK_F64`, `LK_I32`, `LK_BOOL`, `LK_U8`, and `LK_VAL` (Text/boxed ints).
fn build_list_sort_shell_body(list_unique_idx: u32, cmp_text_idx: u32) -> Vec<u8> {
    // params: 0: list, 1: unsigned -> i32 (List)
    // locals i32: 2: l, 3: n, 4: ek, 5: data, 6: gap, 7: i, 8: j, 9: key32, 10: cur32, 11: cmp
    // locals i64: 12: key64, 13: cur64
    // locals f64: 14: keyf, 15: curf
    let mut c = Code::new();
    c.local_get(0);
    c.i32_const(LK_VAL);
    c.call(list_unique_idx);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(3);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.local_get(2);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(4);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);

    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_SHR_U);
    c.local_set(6); // gap = n >> 1

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(6);
        c.op(OP_I32_EQZ);
        c.br_if(1);

        c.local_get(6);
        c.local_set(7); // i = gap
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        {
            c.local_get(7);
            c.local_get(3);
            c.op(OP_I32_GE_S);
            c.br_if(1);

            c.local_get(7);
            c.local_set(8); // j = i

            c.local_get(4);
            c.i32_const(LK_F64);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            {
                c.local_get(5);
                c.local_get(7);
                c.i32_const(3);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.load(OP_F64_LOAD, 3, 0);
                c.local_set(14);
                c.block(TY_VOID);
                c.loop_(TY_VOID);
                c.local_get(8);
                c.local_get(6);
                c.op(OP_I32_LT_S);
                c.br_if(1);
                c.local_get(5);
                c.local_get(8);
                c.local_get(6);
                c.op(OP_I32_SUB);
                c.i32_const(3);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.load(OP_F64_LOAD, 3, 0);
                c.local_tee(15);
                c.local_get(14);
                c.op(OP_F64_LE);
                c.br_if(1);
                c.local_get(5);
                c.local_get(8);
                c.i32_const(3);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.local_get(15);
                c.store(OP_F64_STORE, 3, 0);
                c.local_get(8);
                c.local_get(6);
                c.op(OP_I32_SUB);
                c.local_set(8);
                c.br(0);
                c.op(OP_END);
                c.op(OP_END);
                c.local_get(5);
                c.local_get(8);
                c.i32_const(3);
                c.op(OP_I32_SHL);
                c.op(OP_I32_ADD);
                c.local_get(14);
                c.store(OP_F64_STORE, 3, 0);
            }
            c.op(OP_ELSE);
            {
                c.local_get(4);
                c.i32_const(LK_VAL);
                c.op(OP_I32_EQ);
                c.if_(TY_VOID);
                {
                    // Value pointers: Text or Box
                    c.local_get(5);
                    c.local_get(7);
                    c.i32_const(2);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_ADD);
                    c.load(OP_I32_LOAD, 2, 0);
                    c.local_set(9);
                    c.block(TY_VOID);
                    c.loop_(TY_VOID);
                    c.local_get(8);
                    c.local_get(6);
                    c.op(OP_I32_LT_S);
                    c.br_if(1);
                    c.local_get(5);
                    c.local_get(8);
                    c.local_get(6);
                    c.op(OP_I32_SUB);
                    c.i32_const(2);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_ADD);
                    c.load(OP_I32_LOAD, 2, 0);
                    c.local_tee(10);
                    c.load(OP_I32_LOAD, 2, 4);
                    c.i32_const(TAG_TEXT);
                    c.op(OP_I32_EQ);
                    c.if_(TY_I32);
                    {
                        c.local_get(10);
                        c.local_get(9);
                        c.call(cmp_text_idx);
                        c.i32_const(0);
                        c.op(OP_I32_GT_S);
                    }
                    c.op(OP_ELSE);
                    {
                        c.local_get(10);
                        c.load(OP_I64_LOAD, 3, 8);
                        c.local_set(13);
                        c.local_get(9);
                        c.load(OP_I64_LOAD, 3, 8);
                        c.local_set(12);
                        c.local_get(1);
                        c.if_(TY_I32);
                        c.local_get(13);
                        c.local_get(12);
                        c.op(OP_I64_GT_U);
                        c.op(OP_ELSE);
                        c.local_get(13);
                        c.local_get(12);
                        c.op(OP_I64_GT_S);
                        c.op(OP_END);
                    }
                    c.op(OP_END);
                    c.op(OP_I32_EQZ);
                    c.br_if(1);
                    c.local_get(5);
                    c.local_get(8);
                    c.i32_const(2);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_ADD);
                    c.local_get(10);
                    c.store(OP_I32_STORE, 2, 0);
                    c.local_get(8);
                    c.local_get(6);
                    c.op(OP_I32_SUB);
                    c.local_set(8);
                    c.br(0);
                    c.op(OP_END);
                    c.op(OP_END);
                    c.local_get(5);
                    c.local_get(8);
                    c.i32_const(2);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_ADD);
                    c.local_get(9);
                    c.store(OP_I32_STORE, 2, 0);
                }
                c.op(OP_ELSE);
                {
                    c.local_get(4);
                    c.i32_const(LK_I32);
                    c.op(OP_I32_EQ);
                    c.if_(TY_VOID);
                    {
                        c.local_get(5);
                        c.local_get(7);
                        c.i32_const(2);
                        c.op(OP_I32_SHL);
                        c.op(OP_I32_ADD);
                        c.load(OP_I32_LOAD, 2, 0);
                        c.local_set(9);
                        c.block(TY_VOID);
                        c.loop_(TY_VOID);
                        c.local_get(8);
                        c.local_get(6);
                        c.op(OP_I32_LT_S);
                        c.br_if(1);
                        c.local_get(5);
                        c.local_get(8);
                        c.local_get(6);
                        c.op(OP_I32_SUB);
                        c.i32_const(2);
                        c.op(OP_I32_SHL);
                        c.op(OP_I32_ADD);
                        c.load(OP_I32_LOAD, 2, 0);
                        c.local_set(10);
                        c.local_get(1);
                        c.if_(TY_I32);
                        c.local_get(10);
                        c.local_get(9);
                        c.op(OP_I32_GT_U);
                        c.op(OP_ELSE);
                        c.local_get(10);
                        c.local_get(9);
                        c.op(OP_I32_GT_S);
                        c.op(OP_END);
                        c.op(OP_I32_EQZ);
                        c.br_if(1);
                        c.local_get(5);
                        c.local_get(8);
                        c.i32_const(2);
                        c.op(OP_I32_SHL);
                        c.op(OP_I32_ADD);
                        c.local_get(10);
                        c.store(OP_I32_STORE, 2, 0);
                        c.local_get(8);
                        c.local_get(6);
                        c.op(OP_I32_SUB);
                        c.local_set(8);
                        c.br(0);
                        c.op(OP_END);
                        c.op(OP_END);
                        c.local_get(5);
                        c.local_get(8);
                        c.i32_const(2);
                        c.op(OP_I32_SHL);
                        c.op(OP_I32_ADD);
                        c.local_get(9);
                        c.store(OP_I32_STORE, 2, 0);
                    }
                    c.op(OP_ELSE);
                    {
                        // 1 byte (LK_BOOL / LK_U8)
                        c.local_get(5);
                        c.local_get(7);
                        c.op(OP_I32_ADD);
                        c.load(OP_I32_LOAD8_U, 0, 0);
                        c.local_set(9);
                        c.block(TY_VOID);
                        c.loop_(TY_VOID);
                        c.local_get(8);
                        c.local_get(6);
                        c.op(OP_I32_LT_S);
                        c.br_if(1);
                        c.local_get(5);
                        c.local_get(8);
                        c.local_get(6);
                        c.op(OP_I32_SUB);
                        c.op(OP_I32_ADD);
                        c.load(OP_I32_LOAD8_U, 0, 0);
                        c.local_tee(10);
                        c.local_get(9);
                        c.op(OP_I32_LE_U);
                        c.br_if(1);
                        c.local_get(5);
                        c.local_get(8);
                        c.op(OP_I32_ADD);
                        c.local_get(10);
                        c.store(OP_I32_STORE8, 0, 0);
                        c.local_get(8);
                        c.local_get(6);
                        c.op(OP_I32_SUB);
                        c.local_set(8);
                        c.br(0);
                        c.op(OP_END);
                        c.op(OP_END);
                        c.local_get(5);
                        c.local_get(8);
                        c.op(OP_I32_ADD);
                        c.local_get(9);
                        c.store(OP_I32_STORE8, 0, 0);
                    }
                    c.op(OP_END);
                }
                c.op(OP_END);
            }
            c.op(OP_END);

            c.local_get(7);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(7);
            c.br(0);
        }
        c.op(OP_END);
        c.op(OP_END);

        c.local_get(6);
        c.i32_const(1);
        c.op(OP_I32_SHR_U);
        c.local_set(6);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);

    let _ = 11; // unused placeholder avoided
    c.local_get(2);
    c.finish_body(&[(10, TY_I32), (2, TY_I64), (2, TY_F64)])
}

fn build_list_sort_dispatch_body(sort_i64_idx: u32, sort_shell_idx: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.i32_const(LK_I64);
    c.op(OP_I32_EQ);
    c.if_(TY_I32);
    c.local_get(0);
    c.local_get(1);
    c.call(sort_i64_idx);
    c.op(OP_ELSE);
    c.local_get(0);
    c.local_get(1);
    c.call(sort_shell_idx);
    c.op(OP_END);
    c.finish_body(&[])
}

enum ListEdit {
    Insert { grow: u32, set: u32 },
    Remove { drop: u32, copy: u32 },
}

/// Consume a list and edit it at a checked index. Move the tail in its
/// existing representation. Only the inserted or removed item changes
/// ownership. A shared list gets its own references from list_unique.
fn build_list_edit_body(unique: u32, elem_size: u32, edit: ListEdit) -> Vec<u8> {
    let mut c = Code::new();
    let (list, index, value) = (0, 1, 2);
    let insert = matches!(edit, ListEdit::Insert { .. });
    let len = if insert { 3 } else { 2 };
    let (width, slot, tail) = (len + 1, len + 2, len + 3);
    c.local_get(list);
    c.i32_const(LK_VAL);
    c.call(unique);
    c.local_tee(list);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(len);
    c.local_get(index);
    c.local_get(len);
    c.op(OP_I64_EXTEND_I32_U);
    c.op(if insert { OP_I64_GT_U } else { OP_I64_GE_U });
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    if let ListEdit::Insert { grow, .. } = edit {
        c.local_get(list);
        c.call(grow);
    }
    c.local_get(list);
    c.load(OP_I32_LOAD, 2, 16);
    c.call(elem_size);
    c.local_set(width);
    c.local_get(list);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(index);
    c.op(OP_I32_WRAP_I64);
    c.local_get(width);
    c.op(OP_I32_MUL);
    c.op(OP_I32_ADD);
    c.local_set(slot);
    c.local_get(list);
    c.local_get(len);
    c.i32_const(1);
    c.op(if insert { OP_I32_ADD } else { OP_I32_SUB });
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(len);
    c.local_get(index);
    c.op(OP_I32_WRAP_I64);
    c.op(OP_I32_SUB);
    if !insert {
        c.i32_const(1);
        c.op(OP_I32_SUB);
    }
    c.local_get(width);
    c.op(OP_I32_MUL);
    c.local_set(tail);
    match edit {
        ListEdit::Remove { drop, copy } => {
            c.local_get(list);
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(LK_VAL);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(slot);
            c.load(OP_I32_LOAD, 2, 0);
            c.call(drop);
            c.op(OP_END);
            // The runtime copy reads forward, so a left shift can overlap.
            c.local_get(tail);
            c.if_(TY_VOID);
            c.local_get(slot);
            c.local_get(slot);
            c.local_get(width);
            c.op(OP_I32_ADD);
            c.local_get(tail);
            c.call(copy);
            c.op(OP_END);
            c.local_get(list);
        }
        ListEdit::Insert { set, .. } => {
            // A right shift must start with the last byte of the tail.
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(tail);
            c.op(OP_I32_EQZ);
            c.br_if(1);
            c.local_get(slot);
            c.local_get(tail);
            c.i32_const(1);
            c.op(OP_I32_SUB);
            c.local_tee(tail);
            c.op(OP_I32_ADD);
            c.local_get(width);
            c.op(OP_I32_ADD);
            c.local_get(slot);
            c.local_get(tail);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD8_U, 0, 0);
            c.store(OP_I32_STORE8, 0, 0);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
            // The old reference moved with the tail. The setter must
            // find an empty slot so it cannot drop that reference.
            c.local_get(list);
            c.load(OP_I32_LOAD, 2, 16);
            c.i32_const(LK_VAL);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            c.local_get(slot);
            c.i32_const(0);
            c.store(OP_I32_STORE, 2, 0);
            c.op(OP_END);
            c.local_get(list);
            c.local_get(index);
            c.op(OP_I32_WRAP_I64);
            c.local_get(value);
            c.call(set);
        }
    }
    c.finish_body(&[(4, TY_I32)])
}

fn build_list_slice_body(
    list_alloc_idx: u32,
    elem_size_idx: u32,
    memcpy_idx: u32,
    dup_idx: u32,
    drop_idx: u32,
) -> Vec<u8> {
    // Consumes the list. The only reference to a list keeps its allocation, unless less
    // than a quarter of it would stay in use.
    // params: 0: list (Take), 1: start (i64), 2: end (i64) -> i32 (List)
    // locals: 3: len, 4: s, 5: e, 6: nlen, 7: ek, 8: es, 9: out, 10: i, 11: odata
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(1);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I64_LT_S);
    c.op(OP_I32_OR);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(4);
    c.local_get(2);
    c.op(OP_I32_WRAP_I64);
    c.local_set(5);
    c.local_get(5);
    c.local_get(4);
    c.op(OP_I32_SUB);
    c.local_set(6);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(7);
    // The only reference, and `nlen` is above 0 and at least a quarter of the capacity.
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.local_get(6);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.op(OP_I32_AND);
    c.local_get(6);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 12);
    c.i32_const(2);
    c.op(OP_I32_SHR_U);
    c.op(OP_I32_GE_S);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_set(11);
        c.local_get(7);
        c.i32_const(LK_VAL);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        for (from, to) in [(None, 4), (Some(5), 3)] {
            // Drops the elements before `s`, then those from `e` on.
            match from {
                Some(local) => c.local_get(local),
                None => c.i32_const(0),
            }
            c.local_set(10);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(10);
            c.local_get(to);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(11);
            c.local_get(10);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD, 2, 0);
            c.call(drop_idx);
            c.local_get(10);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(10);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);
        // The runtime copy reads forward, so a left shift can overlap.
        c.local_get(4);
        c.if_(TY_VOID);
        c.local_get(7);
        c.call(elem_size_idx);
        c.local_set(8);
        c.local_get(11);
        c.local_get(11);
        c.local_get(4);
        c.local_get(8);
        c.op(OP_I32_MUL);
        c.op(OP_I32_ADD);
        c.local_get(6);
        c.local_get(8);
        c.op(OP_I32_MUL);
        c.call(memcpy_idx);
        c.op(OP_END);
        c.local_get(0);
        c.local_get(6);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(0);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    c.local_get(7);
    c.local_get(6);
    c.call(list_alloc_idx);
    c.local_tee(9);
    c.local_get(6);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(6);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(7);
        c.call(elem_size_idx);
        c.local_set(8);
        c.local_get(9);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_tee(11);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(4);
        c.local_get(8);
        c.op(OP_I32_MUL);
        c.op(OP_I32_ADD);
        c.local_get(6);
        c.local_get(8);
        c.op(OP_I32_MUL);
        c.call(memcpy_idx);
        c.local_get(7);
        c.i32_const(LK_VAL);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            c.i32_const(0);
            c.local_set(10);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(10);
            c.local_get(6);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(11);
            c.local_get(10);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD, 2, 0);
            c.call(dup_idx);
            c.op(OP_DROP);
            c.local_get(10);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(10);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(0);
    c.call(drop_idx);
    c.local_get(9);
    c.finish_body(&[(9, TY_I32)])
}

fn build_list_concat_body(
    list_alloc_idx: u32,
    elem_size_idx: u32,
    memcpy_idx: u32,
    list_get_boxed_idx: u32,
    dup_idx: u32,
    drop_idx: u32,
) -> Vec<u8> {
    // params: 0: a (Take), 1: b (Read) -> i32 (List)
    // locals: 2: la, 3: lb, 4: eka, 5: ekb, 6: es, 7: out, 8: i, 9: odata, 10: tot
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(4);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(5);
    c.local_get(4);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(5);
    c.local_set(4);
    c.op(OP_END);
    c.local_get(5);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(4);
    c.local_set(5);
    c.op(OP_END);

    // Same kind fast path
    c.local_get(4);
    c.local_get(5);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(4);
        c.local_get(2);
        c.local_get(3);
        c.op(OP_I32_ADD);
        c.local_tee(10);
        c.call(list_alloc_idx);
        c.local_tee(7);
        c.local_get(10);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(4);
        c.call(elem_size_idx);
        c.local_set(6);
        c.local_get(7);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_set(9);
        c.local_get(2);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        c.local_get(9);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(2);
        c.local_get(6);
        c.op(OP_I32_MUL);
        c.call(memcpy_idx);
        c.op(OP_END);
        c.local_get(3);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        c.local_get(9);
        c.local_get(2);
        c.local_get(6);
        c.op(OP_I32_MUL);
        c.op(OP_I32_ADD);
        c.local_get(1);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(3);
        c.local_get(6);
        c.op(OP_I32_MUL);
        c.call(memcpy_idx);
        c.op(OP_END);
        c.local_get(4);
        c.i32_const(LK_VAL);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            c.i32_const(0);
            c.local_set(8);
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(8);
            c.local_get(10);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(9);
            c.local_get(8);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD, 2, 0);
            c.call(dup_idx);
            c.op(OP_DROP);
            c.local_get(8);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(8);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);
        c.local_get(0);
        c.call(drop_idx);
        c.local_get(7);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Mixed flat/boxed fallback: produce LK_VAL list
    c.i32_const(LK_VAL);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.call(list_alloc_idx);
    c.local_tee(7);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(8);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(7);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(8);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.local_get(8);
    c.call(list_get_boxed_idx);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(0);
    c.local_set(8);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(8);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(7);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(2);
    c.local_get(8);
    c.op(OP_I32_ADD);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(1);
    c.local_get(8);
    c.call(list_get_boxed_idx);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(8);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.call(drop_idx);
    c.local_get(7);
    c.finish_body(&[(9, TY_I32)])
}

fn build_list_reverse_body(
    list_alloc_idx: u32,
    elem_size_idx: u32,
    memcpy_idx: u32,
    dup_idx: u32,
    drop_idx: u32,
) -> Vec<u8> {
    // param 0: list (Take) -> i32
    // locals: 1: n, 2: ek, 3: es, 4: out, 5: i, 6: odata
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(2);
    c.local_get(2);
    c.local_get(1);
    c.call(list_alloc_idx);
    c.local_tee(4);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(4);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(6);
    c.local_get(2);
    c.call(elem_size_idx);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(6);
    c.local_get(5);
    c.local_get(3);
    c.op(OP_I32_MUL);
    c.op(OP_I32_ADD);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_get(5);
    c.op(OP_I32_SUB);
    c.local_get(3);
    c.op(OP_I32_MUL);
    c.op(OP_I32_ADD);
    c.local_get(3);
    c.call(memcpy_idx);
    c.local_get(2);
    c.i32_const(LK_VAL);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(6);
    c.local_get(5);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 0);
    c.call(dup_idx);
    c.op(OP_DROP);
    c.op(OP_END);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(0);
    c.call(drop_idx);
    c.local_get(4);
    c.finish_body(&[(6, TY_I32)])
}

fn build_list_contains_body(list_get_boxed_idx: u32, val_eq_idx: u32, drop_idx: u32) -> Vec<u8> {
    // params: 0: list, 1: item (boxed Value ptr) -> i32 (0/1)
    // locals: 2: n, 3: i, 4: elem, 5: eq
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(2);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(0);
    c.local_get(3);
    c.call(list_get_boxed_idx);
    c.local_tee(4);
    c.local_get(1);
    c.call(val_eq_idx);
    c.local_set(5);
    c.local_get(4);
    c.call(drop_idx);
    c.local_get(5);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.i32_const(0);
    c.finish_body(&[(4, TY_I32)])
}

fn build_record_unique_body(alloc_idx: u32, memcpy_idx: u32, dup_idx: u32) -> Vec<u8> {
    // param 0: rec -> i32
    // locals: 1: nfields, 2: bytes, 3: nr, 4: i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.i32_const(16);
    c.local_get(1);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_tee(2);
    c.call(alloc_idx);
    c.local_set(3);
    c.local_get(3);
    c.local_get(0);
    c.local_get(2);
    c.call(memcpy_idx);
    c.local_get(3);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.i32_const(0);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(3);
    c.local_get(4);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 16);
    c.call(dup_idx);
    c.op(OP_DROP);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(3);
    c.finish_body(&[(4, TY_I32)])
}

// ---------------------------------------------------------------------------
// Bytes runtime helpers
// Layout: [0: rc][4: TAG_BYTES][8: len][12: cap][16: 0][20: data_ptr]
// ---------------------------------------------------------------------------

fn build_bytes_alloc_body(alloc_idx: u32) -> Vec<u8> {
    // param 0: cap -> i32 (Bytes ptr)
    // local 1: hdr
    let mut c = Code::new();
    c.i32_const(24);
    c.call(alloc_idx);
    c.local_tee(1);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(1);
    c.i32_const(TAG_BYTES);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(1);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.local_get(0);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(1);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(0);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(1);
    c.local_get(0);
    c.call(alloc_idx);
    c.store(OP_I32_STORE, 2, 20);
    c.op(OP_ELSE);
    c.local_get(1);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 20);
    c.op(OP_END);
    c.local_get(1);
    c.finish_body(&[(1, TY_I32)])
}

fn build_bytes_unique_body(bytes_alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // param 0: b -> i32
    // locals: 1: len, 2: cap, 3: nb, 4: rc
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.local_tee(4);
    c.i32_const(1);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    // A constant has the count 0: it is copied, and its count stays 0.
    c.local_get(4);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.i32_const(16);
    c.op(OP_I32_LT_S);
    c.if_(TY_I32);
    c.i32_const(16);
    c.op(OP_ELSE);
    c.local_get(1);
    c.op(OP_END);
    c.local_set(2);
    c.local_get(2);
    c.call(bytes_alloc_idx);
    c.local_tee(3);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(1);
    c.call(memcpy_idx);
    c.op(OP_END);
    c.local_get(3);
    c.finish_body(&[(4, TY_I32)])
}

fn build_bytes_reserve_body(alloc_idx: u32, free_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // params: 0: b, 1: extra -> ()
    // locals: 2: len, 3: need, 4: cap, 5: ndata, 6: old_data
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(2);
    c.local_get(1);
    c.op(OP_I32_ADD);
    c.local_tee(3);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 12);
    c.local_tee(4);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(4);
    c.i32_const(16);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.i32_const(16);
    c.local_set(4);
    c.op(OP_END);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(3);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.call(alloc_idx);
    c.local_set(5);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(6);
    c.local_get(2);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(5);
    c.local_get(6);
    c.local_get(2);
    c.call(memcpy_idx);
    c.op(OP_END);
    c.local_get(6);
    c.if_(TY_VOID);
    c.local_get(6);
    c.call(free_idx);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(0);
    c.local_get(5);
    c.store(OP_I32_STORE, 2, 20);
    c.finish_body(&[(5, TY_I32)])
}

fn build_bytes_slice_body(bytes_alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // params: 0: b, 1: start (i64), 2: end (i64) -> i32
    // locals: 3: len, 4: s, 5: e, 6: nlen, 7: out
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(1);
    c.i64_const(0);
    c.op(OP_I64_LT_S);
    c.local_get(2);
    c.local_get(1);
    c.op(OP_I64_LT_S);
    c.op(OP_I32_OR);
    c.local_get(2);
    c.local_get(3);
    c.op(OP_I64_EXTEND_I32_S);
    c.op(OP_I64_GT_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.local_get(1);
    c.op(OP_I32_WRAP_I64);
    c.local_set(4);
    c.local_get(2);
    c.op(OP_I32_WRAP_I64);
    c.local_set(5);
    c.local_get(5);
    c.local_get(4);
    c.op(OP_I32_SUB);
    c.local_set(6);
    c.local_get(6);
    c.call(bytes_alloc_idx);
    c.local_tee(7);
    c.local_get(6);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(6);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    c.local_get(7);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.local_get(6);
    c.call(memcpy_idx);
    c.op(OP_END);
    c.local_get(7);
    c.finish_body(&[(5, TY_I32)])
}

fn build_bytes_concat_body(
    bytes_unique_idx: u32,
    bytes_reserve_idx: u32,
    memcpy_idx: u32,
) -> Vec<u8> {
    // params: 0: a, 1: b -> i32
    // locals: 2: out, 3: la, 4: lb
    let mut c = Code::new();
    c.local_get(0);
    c.call(bytes_unique_idx);
    c.local_set(2);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(3);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(4);
    c.local_get(4);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.local_get(4);
        c.call(bytes_reserve_idx);
        c.local_get(2);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(3);
        c.op(OP_I32_ADD);
        c.local_get(1);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(4);
        c.call(memcpy_idx);
        c.local_get(2);
        c.local_get(3);
        c.local_get(4);
        c.op(OP_I32_ADD);
        c.store(OP_I32_STORE, 2, 8);
    }
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(3, TY_I32)])
}

fn build_bytes_eq_const_body() -> Vec<u8> {
    // params: 0: a (i32), 1: b (i32) -> i32 (bool)
    // locals: 2: len, 3: pa, 4: pb, 5: i, 6: diff
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 8);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(4);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(5);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(6);
    c.local_get(3);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_get(4);
    c.local_get(5);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.op(OP_I32_XOR);
    c.op(OP_I32_OR);
    c.local_set(6);
    c.local_get(5);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(5);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(6);
    c.op(OP_I32_EQZ);
    c.finish_body(&[(5, TY_I32)])
}

fn build_bytes_of_text_body(bytes_alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // param 0: text (i32) -> i32 (Bytes)
    // locals: 1: len, 2: out
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.call(bytes_alloc_idx);
    c.local_tee(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(0);
        c.i32_const(12);
        c.op(OP_I32_ADD);
        c.local_get(1);
        c.call(memcpy_idx);
    }
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(2, TY_I32)])
}

// Local 1 holds the number of floats. Local 2 holds the output container.
// The index in local 3 starts at zero. Only the conversion differs by direction.
fn emit_float_loop(c: &mut Code, convert: impl FnOnce(&mut Code)) {
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_U);
    c.br_if(1);
    convert(c);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
}

fn build_pack_f32(bytes_alloc: u32, f64_at: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.call(bytes_alloc);
    c.local_tee(2);
    c.local_get(1);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.store(OP_I32_STORE, 2, 8);
    emit_float_loop(&mut c, |c| {
        c.local_get(2);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(3);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_get(0);
        c.local_get(3);
        c.call(f64_at);
        c.local_tee(4);
        c.local_get(4);
        c.op(OP_F64_NE);
        c.if_(TY_I32);
        c.i32_const(0x7fc0_0000);
        c.op(OP_ELSE);
        c.local_get(4);
        c.op(OP_F32_DEMOTE_F64);
        c.op(OP_I32_REINTERPRET_F32);
        c.op(OP_END);
        c.store(OP_I32_STORE, 2, 0);
    });
    c.local_get(2);
    c.finish_body(&[(3, TY_I32), (1, TY_F64)])
}

fn build_unpack_f32(alloc: u32, list_alloc: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.i32_const(3);
    c.op(OP_I32_AND);
    c.if_(TY_VOID);
    emit_opt_none(&mut c, alloc, 4);
    c.op(OP_RETURN);
    c.op(OP_END);
    // The output buffer uses twice as many bytes as the input.
    c.local_get(1);
    c.i32_const(i32::MAX / 2);
    c.op(OP_I32_GT_U);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.i32_const(LK_F64);
    c.local_get(1);
    c.i32_const(2);
    c.op(OP_I32_SHR_U);
    c.local_tee(1);
    c.call(list_alloc);
    c.local_tee(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    emit_float_loop(&mut c, |c| {
        for (container, shift) in [(2, 3), (0, 2)] {
            c.local_get(container);
            c.load(OP_I32_LOAD, 2, 20);
            c.local_get(3);
            c.i32_const(shift);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
        }
        c.load(OP_F32_LOAD, 2, 0);
        c.op(OP_F64_PROMOTE_F32);
        c.store(OP_F64_STORE, 3, 0);
    });
    emit_opt_some_ptr(&mut c, alloc, 4, 2);
    c.finish_body(&[(4, TY_I32)])
}

fn build_bytes_of_list_body(bytes_alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // param 0: list (i32, List<U8>) -> i32 (Bytes)
    // locals: 1: len, 2: out, 3: dst, 4: src, 5: i
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_tee(1);
    c.call(bytes_alloc_idx);
    c.local_tee(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_set(3);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_set(4);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 16);
        c.i32_const(LK_U8);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        {
            c.local_get(3);
            c.local_get(4);
            c.local_get(1);
            c.call(memcpy_idx);
        }
        c.op(OP_ELSE);
        {
            // Boxed LK_VAL fallback (generic list of U8): each slot holds a TAG_BOX ptr
            c.block(TY_VOID);
            c.loop_(TY_VOID);
            c.local_get(5);
            c.local_get(1);
            c.op(OP_I32_GE_S);
            c.br_if(1);
            c.local_get(3);
            c.local_get(5);
            c.op(OP_I32_ADD);
            c.local_get(4);
            c.local_get(5);
            c.i32_const(2);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.load(OP_I32_LOAD, 2, 0);
            c.load(OP_I32_LOAD8_U, 0, 8);
            c.store(OP_I32_STORE8, 0, 0);
            c.local_get(5);
            c.i32_const(1);
            c.op(OP_I32_ADD);
            c.local_set(5);
            c.br(0);
            c.op(OP_END);
            c.op(OP_END);
        }
        c.op(OP_END);
    }
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(5, TY_I32)])
}

fn build_list_of_bytes_body(list_alloc_idx: u32, memcpy_idx: u32) -> Vec<u8> {
    // param 0: bytes (i32) -> i32 (List<U8>)
    // locals: 1: len, 2: out
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.i32_const(LK_U8);
    c.local_get(1);
    c.call(list_alloc_idx);
    c.local_tee(2);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(1);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(1);
        c.call(memcpy_idx);
    }
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(2, TY_I32)])
}

fn build_hex_of_bytes_body(alloc_idx: u32) -> Vec<u8> {
    // param 0: b -> i32 (Text)
    // locals: 1: len, 2: out, 3: data, 4: i, 5: byte, 6: nib
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.i32_const(12);
    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.call(alloc_idx);
    c.local_tee(2);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(2);
    c.i32_const(TAG_TEXT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(2);
    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(4);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(3);
    c.local_get(4);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD8_U, 0, 0);
    c.local_set(5);
    // High nibble
    c.local_get(5);
    c.i32_const(4);
    c.op(OP_I32_SHR_U);
    c.local_tee(6);
    c.i32_const(10);
    c.op(OP_I32_LT_U);
    c.if_(TY_I32);
    c.local_get(6);
    c.i32_const(48);
    c.op(OP_I32_ADD);
    c.op(OP_ELSE);
    c.local_get(6);
    c.i32_const(87); // 'a' - 10
    c.op(OP_I32_ADD);
    c.op(OP_END);
    c.local_set(6);
    c.local_get(2);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(6);
    c.store(OP_I32_STORE8, 0, 12);
    // Low nibble
    c.local_get(5);
    c.i32_const(15);
    c.op(OP_I32_AND);
    c.local_tee(6);
    c.i32_const(10);
    c.op(OP_I32_LT_U);
    c.if_(TY_I32);
    c.local_get(6);
    c.i32_const(48);
    c.op(OP_I32_ADD);
    c.op(OP_ELSE);
    c.local_get(6);
    c.i32_const(87);
    c.op(OP_I32_ADD);
    c.op(OP_END);
    c.local_set(6);
    c.local_get(2);
    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(6);
    c.store(OP_I32_STORE8, 0, 13);

    c.local_get(4);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(4);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(6, TY_I32)])
}

// ---------------------------------------------------------------------------
// Value equality & hashing
// ---------------------------------------------------------------------------

fn build_val_eq_body(
    self_idx: u32,
    cmp_text_idx: u32,
    list_get_boxed_idx: u32,
    drop_idx: u32,
) -> Vec<u8> {
    // params: 0: a, 1: b -> i32 (0 or 1)
    // locals: 2: ta, 3: tb, 4: n, 5: i, 6: ea, 7: eb, 8: eq
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.i32_const(1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.op(OP_I32_EQZ);
    c.local_get(1);
    c.op(OP_I32_EQZ);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_tee(2);
    c.local_get(1);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_tee(3);
    c.op(OP_I32_NE);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    // TAG_TEXT
    c.local_get(2);
    c.i32_const(TAG_TEXT);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(0);
    c.local_get(1);
    c.call(cmp_text_idx);
    c.op(OP_I32_EQZ);
    c.op(OP_RETURN);
    c.op(OP_END);

    // TAG_BOX
    c.local_get(2);
    c.i32_const(TAG_BOX);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    c.local_get(0);
    c.load(OP_I64_LOAD, 3, 8);
    c.local_get(1);
    c.load(OP_I64_LOAD, 3, 8);
    c.op(OP_I64_EQ);
    c.op(OP_RETURN);
    c.op(OP_END);

    // TAG_LIST
    c.local_get(2);
    c.i32_const(TAG_LIST);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 8);
        c.local_tee(4);
        c.local_get(1);
        c.load(OP_I32_LOAD, 2, 8);
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(5);
        c.local_get(4);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(5);
        c.call(list_get_boxed_idx);
        c.local_tee(6);
        c.local_get(1);
        c.local_get(5);
        c.call(list_get_boxed_idx);
        c.local_tee(7);
        c.call(self_idx);
        c.local_set(8);
        c.local_get(6);
        c.call(drop_idx);
        c.local_get(7);
        c.call(drop_idx);
        c.local_get(8);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(5);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // TAG_RECORD
    c.local_get(2);
    c.i32_const(TAG_RECORD);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 8);
        c.local_tee(4);
        c.local_get(1);
        c.load(OP_I32_LOAD, 2, 8);
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(5);
        c.local_get(4);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(5);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 16);
        c.local_get(1);
        c.local_get(5);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 16);
        c.call(self_idx);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(5);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // TAG_VARIANT
    c.local_get(2);
    c.i32_const(TAG_VARIANT);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 8);
        c.local_get(1);
        c.load(OP_I32_LOAD, 2, 8);
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 12);
        c.local_tee(4);
        c.local_get(1);
        c.load(OP_I32_LOAD, 2, 12);
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(5);
        c.local_get(4);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.local_get(5);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 16);
        c.local_get(1);
        c.local_get(5);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 16);
        c.call(self_idx);
        c.op(OP_I32_EQZ);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(5);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // TAG_BYTES
    c.local_get(2);
    c.i32_const(TAG_BYTES);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 8);
        c.local_tee(4);
        c.local_get(1);
        c.load(OP_I32_LOAD, 2, 8);
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(5);
        c.local_get(4);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(5);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.local_get(1);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_get(5);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD8_U, 0, 0);
        c.op(OP_I32_NE);
        c.if_(TY_VOID);
        c.i32_const(0);
        c.op(OP_RETURN);
        c.op(OP_END);
        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(5);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.i32_const(1);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    c.i32_const(0);
    c.finish_body(&[(7, TY_I32)])
}

/// The hash of a map key: the low half of SipHash-1-3 of its bytes, as in `src/hash.rs`,
/// under a key that the module reads from `random_get` the first time it hashes. A module
/// that never hashes a key has no such import, and its copy of this function is a trap.
fn build_val_hash_body(random_get: Option<u32>) -> Vec<u8> {
    // param 0: v -> i32
    // locals: 1: tag, 2: len, 3: at, 4: end of the whole words, 5 to 8: v0..v3, 9: word
    const TAG: u32 = 1;
    const LEN: u32 = 2;
    const AT: u32 = 3;
    const END: u32 = 4;
    const V: [u32; 4] = [5, 6, 7, 8];
    const WORD: u32 = 9;

    let mut c = Code::new();
    let Some(random_get) = random_get else {
        c.op(OP_UNREACHABLE);
        return c.finish_body(&[]);
    };

    c.local_get(0);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(0);
    c.op(OP_RETURN);
    c.op(OP_END);

    c.i32_const(SCRATCH_HASH_KEY_SET);
    c.load(OP_I32_LOAD, 2, 0);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(SCRATCH_HASH_KEY);
    c.i32_const(16);
    c.call(random_get);
    c.if_(TY_VOID);
    c.op(OP_UNREACHABLE);
    c.op(OP_END);
    c.i32_const(SCRATCH_HASH_KEY_SET);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.op(OP_END);

    let start = [
        (0, 0x736f_6d65_7073_6575_u64),
        (8, 0x646f_7261_6e64_6f6d),
        (0, 0x6c79_6765_6e65_7261),
        (8, 0x7465_6462_7974_6573),
    ];
    for (v, (key, constant)) in V.into_iter().zip(start) {
        c.i32_const(SCRATCH_HASH_KEY);
        c.load(OP_I64_LOAD, 3, key);
        c.i64_const(constant as i64);
        c.op(OP_I64_XOR);
        c.local_set(v);
    }

    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_tee(TAG);
    c.i32_const(TAG_BOX);
    c.op(OP_I32_EQ);
    c.if_(TY_VOID);
    {
        c.local_get(0);
        c.load(OP_I64_LOAD, 3, 8);
        c.local_set(WORD);
        sip_word(&mut c, V, WORD);
        c.i64_const(8 << 56);
        c.local_set(WORD);
    }
    c.op(OP_ELSE);
    {
        // The bytes of a text follow its header. A `Bytes` points to its own.
        c.local_get(TAG);
        c.i32_const(TAG_TEXT);
        c.op(OP_I32_EQ);
        c.if_(TY_I32);
        c.local_get(0);
        c.i32_const(12);
        c.op(OP_I32_ADD);
        c.op(OP_ELSE);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 20);
        c.op(OP_END);
        c.local_tee(AT);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 8);
        c.local_tee(LEN);
        c.i32_const(-8);
        c.op(OP_I32_AND);
        c.op(OP_I32_ADD);
        c.local_set(END);

        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(AT);
        c.local_get(END);
        c.op(OP_I32_EQ);
        c.br_if(1);
        c.local_get(AT);
        c.load(OP_I64_LOAD, 0, 0);
        c.local_set(WORD);
        sip_word(&mut c, V, WORD);
        c.local_get(AT);
        c.i32_const(8);
        c.op(OP_I32_ADD);
        c.local_set(AT);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);

        // The last word: the length in its top byte, and the bytes left, which are the
        // top of the 8 bytes that end with the key. Memory lies before every value, so
        // the load is in bounds; the shift takes out what is not of the key.
        c.local_get(LEN);
        c.op(OP_I64_EXTEND_I32_U);
        c.i64_const(56);
        c.op(OP_I64_SHL);
        c.local_set(WORD);
        c.local_get(LEN);
        c.i32_const(7);
        c.op(OP_I32_AND);
        c.if_(TY_VOID);
        c.local_get(AT);
        c.local_get(LEN);
        c.i32_const(7);
        c.op(OP_I32_AND);
        c.op(OP_I32_ADD);
        c.i32_const(8);
        c.op(OP_I32_SUB);
        c.load(OP_I64_LOAD, 0, 0);
        // The shift, 64 - 8 * (len & 7), is taken modulo 64.
        c.i32_const(0);
        c.local_get(LEN);
        c.op(OP_I32_SUB);
        c.i32_const(3);
        c.op(OP_I32_SHL);
        c.op(OP_I64_EXTEND_I32_U);
        c.op(OP_I64_SHR_U);
        c.local_get(WORD);
        c.op(OP_I64_OR);
        c.local_set(WORD);
        c.op(OP_END);
    }
    c.op(OP_END);

    sip_word(&mut c, V, WORD);
    c.local_get(V[2]);
    c.i64_const(0xff);
    c.op(OP_I64_XOR);
    c.local_set(V[2]);
    for _ in 0..3 {
        sip_round(&mut c, V);
    }
    c.local_get(V[0]);
    for v in &V[1..] {
        c.local_get(*v);
        c.op(OP_I64_XOR);
    }
    c.op(OP_I32_WRAP_I64);
    c.finish_body(&[(4, TY_I32), (5, TY_I64)])
}

/// Takes the word in the local `word` into the state `v` with one round.
fn sip_word(c: &mut Code, v: [u32; 4], word: u32) {
    let mix = |c: &mut Code, into: u32| {
        c.local_get(into);
        c.local_get(word);
        c.op(OP_I64_XOR);
        c.local_set(into);
    };
    mix(c, v[3]);
    sip_round(c, v);
    mix(c, v[0]);
}

/// SipRound on the four locals `v`.
fn sip_round(c: &mut Code, [v0, v1, v2, v3]: [u32; 4]) {
    fn turn(c: &mut Code, v: u32, by: i64) {
        c.local_get(v);
        c.i64_const(by);
        c.op(OP_I64_ROTL);
    }
    // a += b; b = rotl(b, by) ^ a
    fn half(c: &mut Code, a: u32, b: u32, by: i64) {
        c.local_get(a);
        c.local_get(b);
        c.op(OP_I64_ADD);
        c.local_set(a);
        turn(c, b, by);
        c.local_get(a);
        c.op(OP_I64_XOR);
        c.local_set(b);
    }
    half(c, v0, v1, 13);
    turn(c, v0, 32);
    c.local_set(v0);
    half(c, v2, v3, 16);
    half(c, v0, v3, 21);
    half(c, v2, v1, 17);
    turn(c, v2, 32);
    c.local_set(v2);
}

// ---------------------------------------------------------------------------
// Insertion-ordered COW hash Map<K, V>
// Header (32B): [0: rc][4: TAG_MAP][8: len][12: entries_len][16: entries_cap]
//               [20: buckets_cap][24: entries_ptr][28: buckets_ptr]
// Entry (16B):  [0: key][4: val][8: hash][12: used (0/1)]
// Bucket (4B):  i32 entry index, -1 = empty, -2 = tombstone
// ---------------------------------------------------------------------------

fn build_map_empty_body(alloc_idx: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.i32_const(32);
    c.call(alloc_idx);
    c.local_tee(0);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(0);
    c.i32_const(TAG_MAP);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(0);
    c.i64_const(0);
    c.store(OP_I64_STORE, 3, 8);
    c.local_get(0);
    c.i64_const(0);
    c.store(OP_I64_STORE, 3, 16);
    c.local_get(0);
    c.i64_const(0);
    c.store(OP_I64_STORE, 3, 24);
    c.local_get(0);
    c.finish_body(&[(1, TY_I32)])
}

fn build_map_find_body(val_eq_idx: u32) -> Vec<u8> {
    // params: 0: m, 1: key, 2: hash -> i32 (entry index or -1)
    // locals: 3: bcap, 4: mask, 5: slot, 6: bptr, 7: eptr, 8: eidx, 9: eoff
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(3);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.i32_const(-1);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(4);
    c.local_get(2);
    c.local_get(4);
    c.op(OP_I32_AND);
    c.local_set(5);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 28);
    c.local_set(6);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 24);
    c.local_set(7);

    c.loop_(TY_VOID);
    {
        c.local_get(6);
        c.local_get(5);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_tee(8);
        c.i32_const(-1);
        c.op(OP_I32_EQ);
        c.if_(TY_VOID);
        c.i32_const(-1);
        c.op(OP_RETURN);
        c.op(OP_END);

        c.local_get(8);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.if_(TY_VOID);
        {
            c.local_get(7);
            c.local_get(8);
            c.i32_const(4);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_tee(9);
            c.load(OP_I32_LOAD, 2, 8); // entry.hash
            c.local_get(2);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            {
                c.local_get(9);
                c.load(OP_I32_LOAD, 2, 0); // entry.key
                c.local_get(1);
                c.call(val_eq_idx);
                c.if_(TY_VOID);
                c.local_get(8);
                c.op(OP_RETURN);
                c.op(OP_END);
            }
            c.op(OP_END);
        }
        c.op(OP_END);

        c.local_get(5);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_get(4);
        c.op(OP_I32_AND);
        c.local_set(5);
        c.br(0);
    }
    c.op(OP_END);
    c.i32_const(-1);
    c.finish_body(&[(7, TY_I32)])
}

fn build_map_rehash_body(alloc_idx: u32, free_idx: u32) -> Vec<u8> {
    // params: 0: m, 1: new_bcap -> ()
    // locals: 2: nb, 3: i, 4: mask, 5: elen, 6: eptr, 7: eoff, 8: slot, 9: old_bptr
    let mut c = Code::new();
    c.local_get(1);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.call(alloc_idx);
    c.local_set(2);
    // Fill buckets with -1
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(1);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(2);
    c.local_get(3);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.i32_const(-1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(1);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(4);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 12);
    c.local_set(5);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 24);
    c.local_set(6);
    c.i32_const(0);
    c.local_set(3);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(3);
    c.local_get(5);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(6);
    c.local_get(3);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_tee(7);
    c.load(OP_I32_LOAD, 2, 12); // used
    c.if_(TY_VOID);
    {
        c.local_get(7);
        c.load(OP_I32_LOAD, 2, 8); // hash
        c.local_get(4);
        c.op(OP_I32_AND);
        c.local_set(8);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(2);
        c.local_get(8);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 0);
        c.i32_const(-1);
        c.op(OP_I32_EQ);
        c.br_if(1);
        c.local_get(8);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_get(4);
        c.op(OP_I32_AND);
        c.local_set(8);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
        c.local_get(2);
        c.local_get(8);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_get(3);
        c.store(OP_I32_STORE, 2, 0);
    }
    c.op(OP_END);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(3);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);

    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 28);
    c.local_tee(9);
    c.if_(TY_VOID);
    c.local_get(9);
    c.call(free_idx);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 20);
    c.local_get(0);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 28);
    c.finish_body(&[(8, TY_I32)])
}

fn build_map_unique_body(alloc_idx: u32, memcpy_idx: u32, dup_idx: u32) -> Vec<u8> {
    // param 0: m -> i32
    // locals: 1: nm, 2: ecap, 3: bcap, 4: nep, 5: nbp, 6: i, 7: elen, 8: eoff
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.local_get(0);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(0);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.store(OP_I32_STORE, 2, 0);

    c.i32_const(32);
    c.call(alloc_idx);
    c.local_set(1);
    c.local_get(1);
    c.local_get(0);
    c.i32_const(32);
    c.call(memcpy_idx);
    c.local_get(1);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);

    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_tee(2);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(2);
        c.i32_const(4);
        c.op(OP_I32_SHL);
        c.call(alloc_idx);
        c.local_set(4);
        c.local_get(4);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 24);
        c.local_get(2);
        c.i32_const(4);
        c.op(OP_I32_SHL);
        c.call(memcpy_idx);
        c.local_get(1);
        c.local_get(4);
        c.store(OP_I32_STORE, 2, 24);
        // Dup live (key, val) entries so dropping the original and clone stays balanced
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 12);
        c.local_set(7);
        c.i32_const(0);
        c.local_set(6);
        c.block(TY_VOID);
        c.loop_(TY_VOID);
        c.local_get(6);
        c.local_get(7);
        c.op(OP_I32_GE_S);
        c.br_if(1);
        c.local_get(4);
        c.local_get(6);
        c.i32_const(4);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_tee(8);
        c.load(OP_I32_LOAD, 2, 12);
        c.if_(TY_VOID);
        c.local_get(8);
        c.load(OP_I32_LOAD, 2, 0);
        c.call(dup_idx);
        c.op(OP_DROP);
        c.local_get(8);
        c.load(OP_I32_LOAD, 2, 4);
        c.call(dup_idx);
        c.op(OP_DROP);
        c.op(OP_END);
        c.local_get(6);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(6);
        c.br(0);
        c.op(OP_END);
        c.op(OP_END);
    }
    c.op(OP_END);

    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(3);
    c.i32_const(0);
    c.op(OP_I32_GT_S);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.call(alloc_idx);
        c.local_set(5);
        c.local_get(5);
        c.local_get(0);
        c.load(OP_I32_LOAD, 2, 28);
        c.local_get(3);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.call(memcpy_idx);
        c.local_get(1);
        c.local_get(5);
        c.store(OP_I32_STORE, 2, 28);
    }
    c.op(OP_END);

    c.local_get(1);
    c.finish_body(&[(8, TY_I32)])
}

#[allow(clippy::too_many_arguments)]
fn build_map_set_body(
    alloc_idx: u32,
    free_idx: u32,
    drop_idx: u32,
    memcpy_idx: u32,
    map_unique_idx: u32,
    map_rehash_idx: u32,
    map_find_idx: u32,
    val_hash_idx: u32,
) -> Vec<u8> {
    // params: 0: m, 1: key, 2: val -> i32 (Map)
    // locals: 3: nm, 4: h, 5: idx, 6: elen, 7: ecap, 8: bcap, 9: nep, 10: mask, 11: slot, 12: bptr, 13: old_ptr
    let mut c = Code::new();
    c.local_get(0);
    c.call(map_unique_idx);
    c.local_set(3);
    c.local_get(1);
    c.call(val_hash_idx);
    c.local_set(4);

    // Check if key already exists
    c.local_get(3);
    c.local_get(1);
    c.local_get(4);
    c.call(map_find_idx);
    c.local_tee(5);
    c.i32_const(0);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.load(OP_I32_LOAD, 2, 24);
        c.local_get(5);
        c.i32_const(4);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_tee(9);
        c.load(OP_I32_LOAD, 2, 4);
        c.call(drop_idx);
        c.local_get(1);
        c.call(drop_idx);
        c.local_get(9);
        c.local_get(2);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(3);
        c.op(OP_RETURN);
    }
    c.op(OP_END);

    // Ensure bucket capacity: if bcap == 0 || (entries_len + 1) * 4 >= bcap * 3
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 12);
    c.local_set(6); // elen
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(8);
    c.op(OP_I32_EQZ);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.i32_const(4);
    c.op(OP_I32_MUL);
    c.local_get(8);
    c.i32_const(3);
    c.op(OP_I32_MUL);
    c.op(OP_I32_GE_S);
    c.op(OP_I32_OR);
    c.if_(TY_VOID);
    {
        c.local_get(3);
        c.local_get(8);
        c.op(OP_I32_EQZ);
        c.if_(TY_I32);
        c.i32_const(16);
        c.op(OP_ELSE);
        c.local_get(8);
        c.i32_const(1);
        c.op(OP_I32_SHL);
        c.op(OP_END);
        c.call(map_rehash_idx);
        c.local_get(3);
        c.load(OP_I32_LOAD, 2, 20);
        c.local_set(8);
    }
    c.op(OP_END);

    // Ensure entries capacity
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 16);
    c.local_set(7);
    c.local_get(6);
    c.local_get(7);
    c.op(OP_I32_GE_S);
    c.if_(TY_VOID);
    {
        c.local_get(7);
        c.i32_const(8);
        c.op(OP_I32_LT_S);
        c.if_(TY_I32);
        c.i32_const(8);
        c.op(OP_ELSE);
        c.local_get(7);
        c.i32_const(1);
        c.op(OP_I32_SHL);
        c.op(OP_END);
        c.local_tee(7);
        c.i32_const(4);
        c.op(OP_I32_SHL);
        c.call(alloc_idx);
        c.local_set(9);
        c.local_get(3);
        c.load(OP_I32_LOAD, 2, 24);
        c.local_set(13);
        c.local_get(6);
        c.i32_const(0);
        c.op(OP_I32_GT_S);
        c.if_(TY_VOID);
        c.local_get(9);
        c.local_get(13);
        c.local_get(6);
        c.i32_const(4);
        c.op(OP_I32_SHL);
        c.call(memcpy_idx);
        c.op(OP_END);
        c.local_get(13);
        c.if_(TY_VOID);
        c.local_get(13);
        c.call(free_idx);
        c.op(OP_END);
        c.local_get(3);
        c.local_get(7);
        c.store(OP_I32_STORE, 2, 16);
        c.local_get(3);
        c.local_get(9);
        c.store(OP_I32_STORE, 2, 24);
    }
    c.op(OP_END);

    // Write entry at entries[elen]
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 24);
    c.local_get(6);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_tee(9);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(9);
    c.local_get(2);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(9);
    c.local_get(4);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(9);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 12);

    // Insert into buckets at first empty or tombstone slot
    c.local_get(8);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(10);
    c.local_get(4);
    c.local_get(10);
    c.op(OP_I32_AND);
    c.local_set(11);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 28);
    c.local_set(12);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(12);
    c.local_get(11);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    c.br_if(1);
    c.local_get(11);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_get(10);
    c.op(OP_I32_AND);
    c.local_set(11);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(12);
    c.local_get(11);
    c.i32_const(2);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_get(6);
    c.store(OP_I32_STORE, 2, 0);

    // len += 1, entries_len += 1
    c.local_get(3);
    c.local_get(3);
    c.load(OP_I32_LOAD, 2, 8);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.store(OP_I32_STORE, 2, 12);

    c.local_get(3);
    c.finish_body(&[(11, TY_I32)])
}

fn build_map_get_body(
    alloc_idx: u32,
    map_find_idx: u32,
    val_hash_idx: u32,
    dup_idx: u32,
) -> Vec<u8> {
    // params: 0: m, 1: key -> i32 (Option<V> variant)
    // locals: 2: idx, 3: vr
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.local_get(1);
    c.call(val_hash_idx);
    c.call(map_find_idx);
    c.local_tee(2);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    {
        // None (tag 1, 0 fields)
        c.i32_const(16);
        c.call(alloc_idx);
        c.local_tee(3);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(3);
        c.i32_const(TAG_VARIANT);
        c.store(OP_I32_STORE, 2, 4);
        c.local_get(3);
        c.i32_const(1);
        c.store(OP_I32_STORE, 2, 8);
        c.local_get(3);
        c.i32_const(0);
        c.store(OP_I32_STORE, 2, 12);
        c.local_get(3);
        c.op(OP_RETURN);
    }
    c.op(OP_END);
    // Some(val) (tag 0, 1 field)
    c.i32_const(20);
    c.call(alloc_idx);
    c.local_tee(3);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 0);
    c.local_get(3);
    c.i32_const(TAG_VARIANT);
    c.store(OP_I32_STORE, 2, 4);
    c.local_get(3);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(3);
    c.i32_const(1);
    c.store(OP_I32_STORE, 2, 12);
    c.local_get(3);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 24);
    c.local_get(2);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 4);
    c.call(dup_idx);
    c.store(OP_I32_STORE, 2, 16);
    c.local_get(3);
    c.finish_body(&[(2, TY_I32)])
}

fn build_map_get_or_body(
    map_find_idx: u32,
    val_hash_idx: u32,
    dup_idx: u32,
    drop_idx: u32,
) -> Vec<u8> {
    // params: 0: m, 1: key, 2: def (Take) -> i32 (Value)
    // local: 3: idx
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.local_get(1);
    c.call(val_hash_idx);
    c.call(map_find_idx);
    c.local_tee(3);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    c.if_(TY_I32);
    c.local_get(2);
    c.op(OP_ELSE);
    c.local_get(2);
    c.call(drop_idx);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 24);
    c.local_get(3);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.load(OP_I32_LOAD, 2, 4);
    c.call(dup_idx);
    c.op(OP_END);
    c.finish_body(&[(1, TY_I32)])
}

fn build_map_has_body(map_find_idx: u32, val_hash_idx: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.local_get(1);
    c.call(val_hash_idx);
    c.call(map_find_idx);
    c.i32_const(0);
    c.op(OP_I32_GE_S);
    c.finish_body(&[])
}

fn build_map_remove_body(
    map_unique_idx: u32,
    val_eq_idx: u32,
    val_hash_idx: u32,
    drop_idx: u32,
) -> Vec<u8> {
    // params: 0: m (Take), 1: key (Borrow) -> i32 (Map)
    // locals: 2: nm, 3: bcap, 4: mask, 5: h, 6: slot, 7: bptr, 8: eptr, 9: eidx, 10: eoff
    let mut c = Code::new();
    c.local_get(0);
    c.call(map_unique_idx);
    c.local_tee(2);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_tee(3);
    c.op(OP_I32_EQZ);
    c.if_(TY_VOID);
    c.local_get(2);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(3);
    c.i32_const(1);
    c.op(OP_I32_SUB);
    c.local_set(4);
    c.local_get(1);
    c.call(val_hash_idx);
    c.local_tee(5);
    c.local_get(4);
    c.op(OP_I32_AND);
    c.local_set(6);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 28);
    c.local_set(7);
    c.local_get(2);
    c.load(OP_I32_LOAD, 2, 24);
    c.local_set(8);

    c.block(TY_VOID);
    c.loop_(TY_VOID);
    {
        c.local_get(7);
        c.local_get(6);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.load(OP_I32_LOAD, 2, 0);
        c.local_tee(9);
        c.i32_const(-1);
        c.op(OP_I32_EQ);
        c.br_if(1);
        c.local_get(9);
        c.i32_const(0);
        c.op(OP_I32_GE_S);
        c.if_(TY_VOID);
        {
            c.local_get(8);
            c.local_get(9);
            c.i32_const(4);
            c.op(OP_I32_SHL);
            c.op(OP_I32_ADD);
            c.local_tee(10);
            c.load(OP_I32_LOAD, 2, 8);
            c.local_get(5);
            c.op(OP_I32_EQ);
            c.if_(TY_VOID);
            {
                c.local_get(10);
                c.load(OP_I32_LOAD, 2, 0);
                c.local_get(1);
                c.call(val_eq_idx);
                c.if_(TY_VOID);
                {
                    c.local_get(10);
                    c.i32_const(0);
                    c.store(OP_I32_STORE, 2, 12); // used = 0
                    c.local_get(10);
                    c.load(OP_I32_LOAD, 2, 0);
                    c.call(drop_idx);
                    c.local_get(10);
                    c.load(OP_I32_LOAD, 2, 4);
                    c.call(drop_idx);
                    c.local_get(7);
                    c.local_get(6);
                    c.i32_const(2);
                    c.op(OP_I32_SHL);
                    c.op(OP_I32_ADD);
                    c.i32_const(-2); // tombstone
                    c.store(OP_I32_STORE, 2, 0);
                    c.local_get(2);
                    c.local_get(2);
                    c.load(OP_I32_LOAD, 2, 8);
                    c.i32_const(1);
                    c.op(OP_I32_SUB);
                    c.store(OP_I32_STORE, 2, 8);
                    c.local_get(2);
                    c.op(OP_RETURN);
                }
                c.op(OP_END);
            }
            c.op(OP_END);
        }
        c.op(OP_END);
        c.local_get(6);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_get(4);
        c.op(OP_I32_AND);
        c.local_set(6);
        c.br(0);
    }
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(2);
    c.finish_body(&[(9, TY_I32)])
}

fn build_map_collect_body(list_alloc_idx: u32, dup_idx: u32, field_off: u32) -> Vec<u8> {
    // param 0: m -> i32 (List of keys [field_off=0] or values [field_off=4])
    // locals: 1: len, 2: elen, 3: eptr, 4: out, 5: odata, 6: i, 7: k, 8: eoff
    let mut c = Code::new();
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 8);
    c.local_set(1);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 12);
    c.local_set(2);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 24);
    c.local_set(3);
    c.i32_const(LK_VAL);
    c.local_get(1);
    c.call(list_alloc_idx);
    c.local_tee(4);
    c.local_get(1);
    c.store(OP_I32_STORE, 2, 8);
    c.local_get(4);
    c.load(OP_I32_LOAD, 2, 20);
    c.local_set(5);
    c.block(TY_VOID);
    c.loop_(TY_VOID);
    c.local_get(6);
    c.local_get(2);
    c.op(OP_I32_GE_S);
    c.br_if(1);
    c.local_get(3);
    c.local_get(6);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_tee(8);
    c.load(OP_I32_LOAD, 2, 12);
    c.if_(TY_VOID);
    {
        c.local_get(5);
        c.local_get(7);
        c.i32_const(2);
        c.op(OP_I32_SHL);
        c.op(OP_I32_ADD);
        c.local_get(8);
        c.load(OP_I32_LOAD, 2, field_off);
        c.call(dup_idx);
        c.store(OP_I32_STORE, 2, 0);
        c.local_get(7);
        c.i32_const(1);
        c.op(OP_I32_ADD);
        c.local_set(7);
    }
    c.op(OP_END);
    c.local_get(6);
    c.i32_const(1);
    c.op(OP_I32_ADD);
    c.local_set(6);
    c.br(0);
    c.op(OP_END);
    c.op(OP_END);
    c.local_get(4);
    c.finish_body(&[(8, TY_I32)])
}

fn build_map_take_at_body(
    map_find_idx: u32,
    val_hash_idx: u32,
    dup_idx: u32,
    drop_idx: u32,
) -> Vec<u8> {
    // params: 0: m (already unique or shared), 1: key, 2: def (Take) -> i32 (Value)
    // locals: 3: idx, 4: eoff, 5: val
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.local_get(1);
    c.call(val_hash_idx);
    c.call(map_find_idx);
    c.local_tee(3);
    c.i32_const(0);
    c.op(OP_I32_LT_S);
    c.if_(TY_VOID);
    c.local_get(2);
    c.op(OP_RETURN);
    c.op(OP_END);
    c.local_get(2);
    c.call(drop_idx);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 24);
    c.local_get(3);
    c.i32_const(4);
    c.op(OP_I32_SHL);
    c.op(OP_I32_ADD);
    c.local_tee(4);
    c.load(OP_I32_LOAD, 2, 4);
    c.local_set(5);
    c.local_get(0);
    c.load(OP_I32_LOAD, 2, 0);
    c.i32_const(1);
    c.op(OP_I32_LE_S);
    c.if_(TY_VOID);
    c.local_get(4);
    c.i32_const(0);
    c.store(OP_I32_STORE, 2, 4);
    c.op(OP_ELSE);
    c.local_get(5);
    c.call(dup_idx);
    c.op(OP_DROP);
    c.op(OP_END);
    c.local_get(5);
    c.finish_body(&[(3, TY_I32)])
}

fn build_map_put_at_body(map_set_idx: u32) -> Vec<u8> {
    let mut c = Code::new();
    c.local_get(0);
    c.local_get(1);
    c.local_get(2);
    c.call(map_set_idx);
    c.finish_body(&[])
}
