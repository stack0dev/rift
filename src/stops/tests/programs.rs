//! The programs of the repository: every program under `examples/`, the programs of
//! `bench/lang/rift`, the prelude, and the Rift code of the guide. Each is checked, its
//! sites are decided, and then it runs: every `example` line and every law, and its
//! `main` with a host that gives no input and refuses the world. A stop at a proved
//! site, or at a place without a site, fails the test.

use std::path::{Path, PathBuf};

use super::*;
use crate::host::Host;
use crate::store::{ExampleOutcome, Found, LawFailure};
use crate::tasks::TaskId;

/// A host without a world: output goes nowhere, there is no input, no argument, no
/// file, no network, and no process. Each answer has the type of its function.
struct NoWorld;

impl Host for NoWorld {
    fn effect(&mut self, _: &TaskId, name: &str, _: &[Value]) -> Result<Value, String> {
        let refused = || Value::variant(1, [Value::text("this test has no world")]);
        Ok(match name {
            "print" | "print_raw" | "eprint" | "set_exit_status" | "net_close"
            | "net_close_listener" => Value::Unit,
            "read_line" | "env_get" | "term_size" => Value::variant(1, []),
            "program_args" => Value::List(crate::items::Items::new()),
            "file_exists" => Value::Bool(false),
            "now_ms" | "random_below" => Value::Int(0),
            "net_listener_address" | "net_peer_address" | "tls_protocol" | "tls_group" => {
                Value::text("")
            }
            _ => refused(),
        })
    }
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub(super) fn rift_files(dir: &Path, out: &mut Vec<(String, String)>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rift_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rift") {
            let text = std::fs::read_to_string(&path).unwrap();
            out.push((path.display().to_string(), text));
        }
    }
}

/// What the runs of one program showed.
#[derive(Default)]
struct Shown {
    counts: Counts,
    /// Stops of examples, laws, and `main`, each judged.
    stops: usize,
    wrong: Vec<String>,
}

/// Decides the sites of a checked program and runs it. `main_steps` is the step limit
/// of `main`, or `None` to leave `main` alone.
fn show(p: &mut Program, main_steps: Option<u64>, native: Native) -> Shown {
    let mut shown = Shown::default();
    p.ws.run_examples();
    p.ws.prove_stops();
    let mut traps: Vec<(String, Trap)> = Vec::new();
    for id in 0..p.ws.defs.len() as SymbolId {
        let Some(e) = p.ws.defs[id as usize].as_ref() else {
            continue;
        };
        if let Some(r) = &e.stops {
            for site in &r.sites {
                shown.counts.add(site);
            }
        }
        let name = p.ws.qualified_name(id);
        let trap = |message: &str, frames: &[crate::store::Frame]| Trap {
            message: message.to_string(),
            frames: frames
                .iter()
                .filter_map(|f| Some((p.ws.frame_definition(f)?, f.span)))
                .collect(),
            omitted: 0,
            spawns: Vec::new(),
            waiting: crate::vm::Waited::none(),
        };
        match e.results.as_ref().map(|r| &r.found) {
            Some(Found::Examples { failures, .. }) => {
                for f in failures {
                    if let ExampleOutcome::Stopped(message, frames) = &f.outcome {
                        traps.push((format!("example of {name}"), trap(message, frames)));
                    }
                }
            }
            Some(Found::Law(Some(LawFailure::Stopped(_, message, frames)))) => {
                traps.push((format!("law {name}"), trap(message, frames)));
            }
            _ => {}
        }
    }
    if let (Some(steps), Ok(entry)) = (main_steps, vm::find_entry(&p.ws, None)) {
        let limits = Limits {
            max_steps: Some(steps),
            native,
            tasks: 1,
        };
        if let Err(t) = vm::run(&p.ws, entry, Vec::new(), &mut NoWorld, limits) {
            traps.push(("main".to_string(), t));
        }
    }
    for (what, trap) in traps {
        shown.stops += 1;
        // An example or a law that stops inside a function called through its
        // `requires` has the function's frame alone: the inputs were not allowed.
        if trap.frames.is_empty() {
            continue;
        }
        match p.judge(&trap) {
            Judged::Fine => {}
            other => shown.wrong.push(format!("{what}: {other:?}")),
        }
    }
    shown
}

#[test]
fn no_example_program_stops_at_a_proved_site() {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root().join("examples"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    dirs.sort();
    let mut total = Counts::default();
    for dir in dirs {
        let mut files = Vec::new();
        if dir.is_dir() {
            rift_files(&dir, &mut files);
        } else if dir.extension().is_some_and(|e| e == "rift") {
            files.push((
                dir.display().to_string(),
                std::fs::read_to_string(&dir).unwrap(),
            ));
        }
        if files.is_empty() {
            continue;
        }
        let mut p = Program::files(files);
        let shown = show(&mut p, Some(2_000_000), Native::Off);
        assert!(
            shown.wrong.is_empty(),
            "{}: {:#?}",
            dir.display(),
            shown.wrong
        );
        assert!(shown.counts.sites > 0, "{} has no site", dir.display());
        total.sites += shown.counts.sites;
        total.proved += shown.counts.proved;
    }
    assert!(total.proved * 2 > total.sites, "{total:?}");
}

#[test]
fn no_benchmark_program_stops_at_a_proved_site() {
    // The ten programs of the language benchmark, each run to its end as machine code
    // in a release build. A debug build runs their examples only: a whole run there
    // takes minutes.
    for name in [
        "fib", "loop", "sieve", "wordfreq", "sort", "json", "strings", "trees", "nbody", "records",
    ] {
        let path = root().join(format!("bench/lang/rift/{name}.rift"));
        let text = std::fs::read_to_string(&path).unwrap();
        let mut p = Program::files(vec![(path.display().to_string(), text)]);
        let steps = if cfg!(debug_assertions) {
            None
        } else {
            Some(u64::MAX)
        };
        let shown = show(&mut p, steps, Native::Typed);
        assert!(shown.wrong.is_empty(), "{name}: {:#?}", shown.wrong);
        assert_eq!(shown.stops, 0, "{name} stopped");
    }
}

#[test]
fn the_prelude_has_sites_and_none_of_them_fails() {
    let mut p = Program::files(Vec::new());
    let shown = show(&mut p, None, Native::Off);
    assert!(shown.counts.sites > 10, "{:?}", shown.counts);
    assert_eq!(shown.counts.fails, 0);
}

/// The blocks of the guide marked as Rift code.
pub(super) fn guide_blocks() -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for line in crate::GUIDE.lines() {
        match &mut current {
            None if line.trim() == "```rift" => current = Some(String::new()),
            None => {}
            Some(block) if line.trim() == "```" => {
                blocks.push(std::mem::take(block));
                current = None;
            }
            Some(block) => {
                block.push_str(line);
                block.push('\n');
            }
        }
    }
    blocks
}

#[test]
fn no_example_of_the_guide_stops_at_a_proved_site() {
    // A block of the guide is a file, some definitions, or some statements. Each is
    // tried as it is, after a `module` line, and inside a function; the first form
    // that checks is run. Blocks that show an error on purpose, or that use names
    // defined in the text around them, check in no form and are counted.
    let blocks = guide_blocks();
    let mut ran = 0;
    let mut sites = 0;
    for block in &blocks {
        let forms = [
            block.clone(),
            format!("module guide\n{block}"),
            format!(
                "module guide\nfunction block() -> Unit\neffects {{ io, fs, net, env, clock, random, process }}\n{{\n{block}}}\n"
            ),
        ];
        let Some(src) = forms.into_iter().find(|src| {
            let ws = Workspace::build(vec![("guide.rift".to_string(), src.clone())], 1).0;
            ws.errors().is_empty() && ws.definition_count() > 0
        }) else {
            continue;
        };
        let mut p = Program::files(vec![("guide.rift".to_string(), src.clone())]);
        let mut shown = show(&mut p, Some(200_000), Native::Off);
        // Every function without parameters runs too, with the same host.
        for id in 0..p.ws.defs.len() as SymbolId {
            let name = p.ws.qualified_name(id);
            let callable = matches!(
                p.ws.defs[id as usize].as_ref().and_then(|e| e.parsed.as_ref()).map(|d| &d.kind),
                Some(DefKind::Function(f)) if f.params.is_empty() && f.body.is_some() && f.tparams.is_empty()
            );
            if name.starts_with("prelude.") || !callable {
                continue;
            }
            let limits = Limits {
                max_steps: Some(200_000),
                native: Native::Off,
                tasks: 1,
            };
            if let Err(trap) = vm::run(&p.ws, id, Vec::new(), &mut NoWorld, limits)
                && !trap.frames.is_empty()
            {
                match p.judge(&trap) {
                    Judged::Fine => {}
                    other => shown.wrong.push(format!("{name}: {other:?}")),
                }
            }
        }
        assert!(shown.wrong.is_empty(), "{:#?}\n{src}", shown.wrong);
        ran += 1;
        sites += shown.counts.sites;
    }
    println!(
        "{ran} of {} blocks of the guide check and ran; {sites} sites with the prelude's",
        blocks.len()
    );
    // 10 of the 37 blocks checked when this was written; the others are parts of
    // programs that name what the text around them defines.
    assert!(ran >= 10, "{ran} of {}", blocks.len());
}
