//! The case of text by the rules of Unicode: the tables of `case_tables` as C, and the
//! functions that read them.
use crate::case_tables::{Mapping, Sigma};
use std::fmt::Write;

pub(super) const RUNTIME: &str = include_str!("case.c");

const TYPES: &str = "
#define RIFT_COUNT(a) (sizeof(a) / sizeof((a)[0]))
typedef struct { uint32_t first, last, step; int32_t delta; } RiftCaseRun;
typedef struct { uint32_t from, to[3]; } RiftCaseSeveral;
typedef struct { uint32_t first, last; } RiftCaseRange;
typedef struct {
  const RiftCaseRun *runs; size_t n_runs;
  const RiftCaseSeveral *several; size_t n_several;
} RiftCaseMap;
";

pub(super) fn write_tables(out: &mut String) {
    // Each reads every character, which takes some 30 ms.
    let (upper, lower, sigma) = std::thread::scope(|s| {
        let upper = s.spawn(Mapping::upper);
        let lower = s.spawn(Mapping::lower);
        let sigma = Sigma::new();
        let joined = "a table is made without a panic";
        (
            upper.join().expect(joined),
            lower.join().expect(joined),
            sigma,
        )
    });
    out.push_str(TYPES);
    for (name, map) in [("upper", upper), ("lower", lower)] {
        let runs =
            (map.runs.iter()).map(|r| format!("{{{},{},{},{}}}", r.first, r.last, r.step, r.delta));
        table(out, "RiftCaseRun", &format!("{name}_runs"), runs);
        let several =
            (map.several.iter()).map(|(from, [a, b, c])| format!("{{{from},{{{a},{b},{c}}}}}"));
        table(out, "RiftCaseSeveral", &format!("{name}_several"), several);
        let _ = writeln!(
            out,
            "static const RiftCaseMap rift_case_{name} = {{ rift_case_{name}_runs, \
             RIFT_COUNT(rift_case_{name}_runs), rift_case_{name}_several, \
             RIFT_COUNT(rift_case_{name}_several) }};"
        );
    }
    for (name, ranges) in [("ignorable", sigma.ignorable), ("cased", sigma.cased)] {
        let ranges = ranges.iter().map(|(a, b)| format!("{{{a},{b}}}"));
        table(out, "RiftCaseRange", name, ranges);
    }
}

fn table(out: &mut String, kind: &str, name: &str, rows: impl Iterator<Item = String>) {
    let _ = write!(out, "static const {kind} rift_case_{name}[] = {{");
    for (i, row) in rows.enumerate() {
        out.push_str(if i % 6 == 0 { "\n  " } else { " " });
        out.push_str(&row);
        out.push(',');
    }
    out.push_str("\n};\n");
}
