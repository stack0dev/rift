//! Plan 069: a map keeps its entries in insertion order with each key's hash, scans them
//! up to a small size, and past it keeps an index of entry numbers with no key copies.
//! The JSON reader shares one text for each repeated key.
//!
//! This test binary counts the allocations of each thread (`common/counting.rs`).

mod common;
#[path = "common/counting.rs"]
mod counting;

use common::*;
use counting::made_by;
use rift::host::LiveHost;
use rift::json_value;
use rift::value::{Key, Map, Value};
use rift::vm::{self, Limits};

/// A small generator with a fixed seed (xorshift64*), so a failure repeats.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The kinds of key a map can have.
#[derive(Clone, Copy)]
enum Kind {
    Int,
    Text,
    Bool,
}

/// Key number `n` of `kind`. Texts have lengths from 1 to more than 40 bytes, some not
/// ASCII, so every length the hash reads in its own way is covered; each call makes a
/// new text, so keys are compared by their bytes, not by their allocation.
fn key(kind: Kind, n: u64) -> Value {
    match kind {
        Kind::Int => {
            let n = n as i64;
            Value::Int(if n % 3 == 0 {
                -n
            } else {
                n.wrapping_mul(0x1_0000_0001)
            })
        }
        Kind::Text => {
            let s = format!(
                "{}{n}{}",
                "é".repeat((n % 4) as usize),
                "x".repeat((n % 37) as usize)
            );
            Value::text(&s)
        }
        Kind::Bool => Value::Bool(n % 2 == 1),
    }
}

/// The reference: entries in insertion order, found by a scan.
#[derive(Clone, Default)]
struct Model(Vec<(Value, Value)>);

impl Model {
    fn find(&self, k: &Value) -> Option<usize> {
        self.0.iter().position(|(x, _)| x == k)
    }

    fn get(&self, k: &Value) -> Option<&Value> {
        self.find(k).map(|i| &self.0[i].1)
    }

    fn set(&mut self, k: Value, v: Value) {
        match self.find(&k) {
            Some(i) => self.0[i].1 = v,
            None => self.0.push((k, v)),
        }
    }

    fn remove(&mut self, k: &Value) {
        if let Some(i) = self.find(k) {
            self.0.remove(i);
        }
    }

    fn equal(&self, other: &Model) -> bool {
        self.0.len() == other.0.len() && self.0.iter().all(|(k, v)| other.get(k) == Some(v))
    }
}

/// Checks every entry, the order, and the size of `map` against `model`.
fn assert_same(map: &Map, model: &Model, at: usize) {
    assert_eq!(map.len(), model.0.len(), "op {at}: size");
    let got: Vec<(Value, Value)> = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    assert!(
        got == model.0,
        "op {at}: entries {got:?}, expected {:?}",
        model.0
    );
}

/// `map_remove` as the built-in does it: a missing key leaves the map without a copy.
fn remove(map: &mut Map, k: &Value) {
    let key = Key(k.clone());
    if map.get(&key).is_some() {
        map.make_mut().remove(&key);
    }
}

#[test]
fn a_map_agrees_with_a_list_of_entries_over_200_000_operations() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    // Each phase has a key kind, a number of distinct keys, a share of removals in
    // percent, and a number of operations. The sizes cross the small size both ways,
    // grow the index several times, and remove enough to compact the entries.
    let phases: [(Kind, u64, u64, usize); 12] = [
        (Kind::Int, 4, 20, 10_000),
        (Kind::Text, 12, 30, 15_000),
        (Kind::Int, 40, 10, 20_000),
        (Kind::Text, 300, 5, 25_000),
        (Kind::Int, 300, 70, 15_000),
        (Kind::Bool, 2, 30, 5_000),
        (Kind::Text, 20, 50, 15_000),
        (Kind::Int, 3_000, 5, 30_000),
        (Kind::Int, 3_000, 90, 20_000),
        (Kind::Text, 17, 45, 15_000),
        (Kind::Text, 1_000, 20, 20_000),
        (Kind::Int, 9, 40, 10_000),
    ];
    let mut done = 0;
    for (kind, keys, removes, ops) in phases {
        // Up to four handles, which may share one map until one of them changes.
        let mut maps: Vec<(Map, Model)> = vec![(Map::default(), Model::default())];
        for _ in 0..ops {
            done += 1;
            let h = rng.below(maps.len() as u64) as usize;
            let k = key(kind, rng.below(keys));
            let roll = rng.below(100);
            let (map, model) = &mut maps[h];
            if roll < removes {
                remove(map, &k);
                model.remove(&k);
                continue;
            }
            match rng.below(16) {
                0..=5 => {
                    let v = Value::Int(rng.next() as i64);
                    map.make_mut().insert(Key(k.clone()), v.clone());
                    model.set(k, v);
                }
                6..=8 => assert_eq!(map.get(&Key(k.clone())), model.get(&k), "op {done}: get"),
                9 => {
                    // `map_get_or`.
                    let got = map.get(&Key(k.clone())).cloned().unwrap_or(Value::Int(-1));
                    let want = model.get(&k).cloned().unwrap_or(Value::Int(-1));
                    assert!(got == want, "op {done}: get_or");
                }
                10..=11 => {
                    // `map_update`: take the value, then put the new one back.
                    let key = Key(k.clone());
                    let old = match map.make_mut().value_mut(&key) {
                        Some(slot) => std::mem::replace(slot, Value::Unit),
                        None => Value::Int(0),
                    };
                    let new = Value::Int(old.as_int().wrapping_add(1));
                    map.make_mut().insert(key, new.clone());
                    model.set(k, new);
                }
                12 => assert_same(map, model, done),
                13 => {
                    let o = rng.below(maps.len() as u64) as usize;
                    let want = maps[h].1.equal(&maps[o].1);
                    assert_eq!(maps[h].0 == maps[o].0, want, "op {done}: equality");
                    assert_eq!(maps[o].0 == maps[h].0, want, "op {done}: equality");
                }
                14 => {
                    let copy = maps[h].clone();
                    if maps.len() < 4 {
                        maps.push(copy);
                    } else {
                        maps[(h + 1) % 4] = copy;
                    }
                }
                _ => {
                    // The map's own clone, as a set of a shared map makes.
                    let mut data = map.clone();
                    data.make_mut();
                    assert_same(&data, model, done);
                }
            }
        }
        for (map, model) in &maps {
            assert_same(map, model, done);
        }
    }
    assert_eq!(done, 200_000);
}

#[test]
fn removing_every_key_and_setting_them_again_keeps_insertion_order() {
    for n in [3, 8, 9, 16, 17, 100, 1_000] {
        let mut map = Map::default();
        for i in 0..n {
            map.make_mut().insert(Key(Value::Int(i)), Value::Int(i));
        }
        for i in (0..n).step_by(2) {
            remove(&mut map, &Value::Int(i));
        }
        for i in (0..n).step_by(2) {
            map.make_mut().insert(Key(Value::Int(i)), Value::Int(-i));
        }
        let keys: Vec<i64> = map.iter().map(|(k, _)| k.as_int()).collect();
        let want: Vec<i64> = (1..n).step_by(2).chain((0..n).step_by(2)).collect();
        assert_eq!(keys, want, "{n} keys");
        for i in 0..n {
            let v = if i % 2 == 0 { -i } else { i };
            assert_eq!(map.get(&Key(Value::Int(i))), Some(&Value::Int(v)));
        }
    }
}

/// A map of `n` integer keys, each set once.
fn int_map(n: i64) -> Map {
    let mut map = Map::default();
    for i in 0..n {
        map.make_mut().insert(Key(Value::Int(i)), Value::Int(i));
    }
    map
}

#[test]
fn a_map_of_four_entries_makes_two_allocations() {
    // The shared map and its entries.
    let (map, made) = made_by(|| int_map(4));
    assert_eq!(made, 2, "made by map_set");
    drop(map);
    let (map, made) = made_by(|| {
        let mut map = Map::default();
        for k in ["id", "name", "price", "tags"] {
            map.make_mut().insert(Key(Value::text(k)), Value::Int(0));
        }
        map
    });
    // Four texts for the keys, the shared map, and its entries; the index made no copy
    // of a key.
    assert_eq!(made, 6, "made with text keys");
    drop(map);
}

#[test]
fn a_thousand_sets_of_new_keys_make_one_allocation_per_index_size() {
    let (map, made) = made_by(|| int_map(1_000));
    assert_eq!(map.len(), 1_000);
    // The shared map and its entries (which grow in place), and the index, made again
    // at each power of two from 32 to 2,048 slots.
    assert!(made <= 2 + 7, "made {made}");
}

/// A JSON document of `n` objects with the same four keys.
fn objects(n: usize) -> String {
    let items: Vec<String> = (0..n)
        .map(|i| format!(r#"{{"id":{i},"name":"x","price":{i}.5,"ok":true}}"#))
        .collect();
    format!("[{}]", items.join(","))
}

#[test]
fn a_document_of_a_thousand_objects_makes_four_key_texts() {
    let text = objects(1000);
    let (value, made) = made_by(|| json_value::parse(&text));
    let Value::Variant(0, Some(f)) = &value else {
        panic!("the document parses");
    };
    let Value::Variant(_, Some(f)) = &f[0] else {
        panic!("an array");
    };
    let items = f[0].as_list();
    assert_eq!(items.len(), 1000);
    let first = items.get(0).unwrap();
    let Value::Variant(_, Some(f)) = &first else {
        panic!("an object");
    };
    let keys: Vec<Value> = f[0].as_map().iter().map(|(k, _)| k.clone()).collect();
    for item in items.iter() {
        let Value::Variant(_, Some(f)) = &item else {
            panic!("an object");
        };
        for ((k, _), first) in f[0].as_map().iter().zip(&keys) {
            assert_eq!(k.as_text().as_ptr(), first.as_text().as_ptr(), "{k:?}");
        }
    }
    // Per object: the map, its entries, the cases of its four values and the text "x",
    // and the object's case. Then the four key texts, the list and its case, and the
    // result's case; the reader's table of keys and its stack of items are made and
    // freed once.
    let per_object = 2 + 5 + 1;
    assert!(
        made <= 1000 * per_object + 4 + 3 + 2,
        "made {made}, expected {}",
        1000 * per_object + 4 + 3 + 2
    );
}

fn run(body: &str) -> String {
    let src = format!("module t\nfunction main() -> Unit\neffects {{ io }}\n{{\n{body}\n}}\n");
    let ws = build(&[("t.rift", &src)]);
    let mut out = Vec::new();
    let mut host = LiveHost::new(&mut out, false);
    vm::run(
        &ws,
        ws.lookup("t", "main").unwrap(),
        Vec::new(),
        &mut host,
        Limits::default(),
    )
    .unwrap();
    drop(host);
    String::from_utf8(out).unwrap()
}

#[test]
fn a_million_get_or_calls_take_linear_time() {
    assert_cpu_linear("map_get_or", 250_000, 8, |n| {
        let body = format!(
            "  var m = map_empty<Text, I64>()\n  var i = 0\n  while i < 1000 {{\n    m = map_set<Text, I64>(m, text_of_int(i), i)\n    i = i + 1\n  }}\n  var sum = 0\n  i = 0\n  while i < {n} {{\n    sum = sum + map_get_or<Text, I64>(m, text_of_int(i % 2000), 1)\n    i = i + 1\n  }}\n  print(text_of_int(sum))"
        );
        let out = run(&body);
        assert!(!out.is_empty());
    });
}

#[test]
fn a_document_with_more_distinct_keys_than_the_table_holds_reads_each_one() {
    // 600 distinct keys in one object, with a repeat of the last, then the same keys
    // again in a second object: keys past the table's 256 make their own texts.
    let first: Vec<String> = (0..600).map(|i| format!(r#""k{i}":{i}"#)).collect();
    let second: Vec<String> = (0..600).rev().map(|i| format!(r#""k{i}":{i}"#)).collect();
    let doc = format!(
        r#"[{{{},"k599":-1}},{{{}}}]"#,
        first.join(","),
        second.join(",")
    );
    let text = match json_value::parse(&doc) {
        Value::Variant(0, Some(f)) => json_value::to_text(&f[0]),
        other => panic!("{other:?}"),
    };
    let first: Vec<String> = (0..600)
        .map(|i| format!(r#""k{i}":{}"#, if i == 599 { -1 } else { i }))
        .collect();
    assert_eq!(
        text.as_text(),
        format!("[{{{}}},{{{}}}]", first.join(","), second.join(","))
    );
}
