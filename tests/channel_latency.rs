//! Measure elapsed time from immediately before a send to after its receive.
//! The two clock effects include host dispatch and any wait for the host.
use rift::host::Host;
use rift::store::Workspace;
use rift::tasks::TaskId;
use rift::value::Value;
use rift::vm::{self, Limits, Native};
use std::time::Instant;

struct Clock(Instant);
impl Host for Clock {
    fn effect(&mut self, _: &TaskId, name: &str, _: &[Value]) -> Result<Value, String> {
        assert_eq!(name, "now_ms");
        Ok(Value::Int(self.0.elapsed().as_nanos() as i64))
    }
}

fn run(rounds: usize, n: i64) {
    let src = include_str!("../bench/lang/controls/latency.rift");
    let (ws, _) = Workspace::build(vec![("latency.rift".into(), src.into())], 1);
    let entry = ws.lookup("latency", "measure").unwrap();
    for round in 0..=rounds {
        for capacity in [0, 64] {
            let limits = Limits {
                max_steps: None,
                native: Native::Typed,
                tasks: 8,
            };
            let mut clock = Clock(Instant::now());
            let value = vm::run(
                &ws,
                entry,
                vec![Value::Int(capacity), Value::Int(n)],
                &mut clock,
                limits,
            )
            .unwrap();
            let mut samples = value.as_list().as_ints().unwrap().to_vec();
            assert_eq!(samples.len(), 4 * n as usize);
            samples.sort_unstable();
            assert!(samples[0] >= 0);
            if round > 0 {
                let at = |p: usize| samples[(samples.len() * p).div_ceil(1000) - 1];
                println!(
                    "latency,{round},{capacity},{},{},{},{},{}",
                    samples.len(),
                    at(500),
                    at(950),
                    at(990),
                    at(999)
                );
            }
        }
    }
}

#[test]
fn every_message_has_a_monotonic_time() {
    run(0, 64);
}

#[test]
#[ignore = "timing measurement"]
fn shared_channel_percentiles_in_nanoseconds() {
    run(9, 10000);
}
