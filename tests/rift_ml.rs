mod common;

use std::process::Command;

const ML: &str = "packages/rift-ml";
const JEPA: &str = "packages/rift-ml-examples/jepa";

fn rift(args: &[&str]) -> String {
    let output = common::bounded("rift-ml", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(args)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap()
    });
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{args:?}\n{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    report
}

#[test]
fn reverse_mode_gradients_match_numerical_derivatives() {
    let report = rift(&["check", ML, JEPA]);
    assert!(
        report.contains("0 error(s), 0 lint(s), 0 of 3 example(s) failed"),
        "{report}"
    );
}

fn scores(entry: &str) -> Vec<[f64; 6]> {
    let report = rift(&["run", "--entry", entry, ML, JEPA]);
    report
        .lines()
        .skip(1)
        .map(|line| {
            let row: [f64; 6] = line
                .split(',')
                .map(|s| s.parse().unwrap())
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            assert!(row.iter().all(|x| x.is_finite()), "{line}");
            row
        })
        .collect()
}

#[test]
fn jepa_predicts_held_out_transitions_and_uses_both_dimensions() {
    let mut seeds = Vec::new();
    for [seed, steps, score, swapped, variance, balance] in scores("jepa.main") {
        if steps == 240.0 {
            seeds.push(seed);
            assert!((0.99..=1.0).contains(&score), "{seed}: {score}");
            assert!(swapped < 0.0, "{seed}: {swapped}");
            assert!((0.5..1.5).contains(&variance), "{seed}: {variance}");
            assert!((0.8..=1.0).contains(&balance), "{seed}: {balance}");
        }
    }
    assert_eq!(seeds, [7.0, 42.0, 2026.0]);
}

#[test]
fn one_frame_and_a_sequence_of_actions_predict_the_final_position() {
    let rows = scores("orbit.main");
    for seed in [7.0, 42.0, 2026.0] {
        let at_32 = |steps, penalty| {
            rows.iter()
                .find(|r| r[..4] == [seed, steps, penalty, 32.0])
                .unwrap()
        };
        let trained = at_32(400.0, 2.0);
        assert!((0.8..=1.0).contains(&trained[4]), "{trained:?}");
        assert!(trained[5] < 0.0, "{trained:?}");
        for control in [at_32(0.0, 0.0), at_32(400.0, 0.0)] {
            assert!(trained[4] > control[4] + 0.5, "{trained:?} {control:?}");
        }
    }
}
