// Use the standard library's multi-consumer channel so no extra lock guards recv.
#![feature(mpmc_channel)]

use std::sync::mpmc::sync_channel;
use std::thread;

fn main() {
    let mut args = std::env::args().skip(1);
    let shared = args.next().unwrap() == "shared";
    let (capacity, count) = if args.next().unwrap() == "buffered" {
        (64, 100_000_i64)
    } else {
        (0, 10_000_i64)
    };
    let common = sync_channel(capacity);
    let total = thread::scope(|scope| {
        let mut readers = Vec::new();
        for pair in 0..4 {
            let (tx, rx) = if shared {
                common.clone()
            } else {
                sync_channel(capacity)
            };
            scope.spawn(move || {
                for i in 0..count {
                    tx.send(pair * count + i).unwrap();
                }
            });
            readers.push(scope.spawn(move || (0..count).map(|_| rx.recv().unwrap()).sum::<i64>()));
        }
        readers.into_iter().map(|r| r.join().unwrap()).sum::<i64>()
    });
    println!("{total}");
}
