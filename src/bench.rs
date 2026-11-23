//! Measures check latency on a generated program: a cold check of everything, then
//! body edits, signature edits, and an edit to a type that other code matches on.

use std::fmt::Write;
use std::time::{Duration, Instant};

use crate::lexer::{Tok, lex};
use crate::store::{BuildTimings, EditStats, Workspace};
use crate::synth::{self, FUNCTIONS, Rng};

pub struct Report {
    pub text: String,
    /// False when the generated program had errors or an edit did more work than expected.
    pub ok: bool,
}

fn ms(d: Duration) -> String {
    format!("{:.3} ms", d.as_secs_f64() * 1000.0)
}

fn percentile(sorted: &[Duration], p: usize) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    sorted[((sorted.len() - 1) * p) / 100]
}

/// Changes the multiplier in `const base: I64 = x * N + y`.
pub fn bump_multiplier(text: &str) -> String {
    let marker = "x * ";
    let Some(at) = text.find(marker) else {
        return text.to_string();
    };
    let start = at + marker.len();
    let end = start + text[start..].bytes().take_while(u8::is_ascii_digit).count();
    let n: u64 = text[start..end].parse().unwrap_or(2);
    let next = if n >= 9 { 2 } else { n + 1 };
    format!("{}{next}{}", &text[..start], &text[end..])
}

/// Renames every identifier token `from` to `to`.
pub fn rename_ident(text: &str, from: &str, to: &str) -> String {
    let (toks, _) = lex(text);
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for t in toks {
        let (s, e) = (t.span.start as usize, t.span.end as usize);
        if t.tok == Tok::Ident && &text[s..e] == from {
            out.push_str(&text[last..s]);
            out.push_str(to);
            last = e;
        }
    }
    out.push_str(&text[last..]);
    out
}

struct Series {
    times: Vec<Duration>,
    stats: Vec<EditStats>,
}

impl Series {
    fn new() -> Series {
        Series {
            times: Vec::new(),
            stats: Vec::new(),
        }
    }

    /// Percentiles only, for series that do not count re-checked definitions.
    fn times_line(&mut self, label: &str) -> String {
        self.times.sort_unstable();
        format!(
            "{label:<22} n={:<5} p50 {:>10}  p99 {:>10}  max {:>10}\n",
            self.times.len(),
            ms(percentile(&self.times, 50)),
            ms(percentile(&self.times, 99)),
            ms(self.times.last().copied().unwrap_or_default()),
        )
    }

    fn line(&mut self, label: &str) -> String {
        self.times.sort_unstable();
        let n = self.stats.len().max(1);
        let bodies: usize = self.stats.iter().map(|s| s.bodies_checked).sum();
        let ifaces: usize = self.stats.iter().map(|s| s.ifaces_resolved).sum();
        format!(
            "{label:<22} n={:<5} p50 {:>10}  p99 {:>10}  max {:>10}  avg re-checked: {:.1} bodies, {:.1} signatures\n",
            self.times.len(),
            ms(percentile(&self.times, 50)),
            ms(percentile(&self.times, 99)),
            ms(self.times.last().copied().unwrap_or_default()),
            bodies as f64 / n as f64,
            ifaces as f64 / n as f64,
        )
    }
}

pub fn run(defs: usize, edits: usize, threads: usize) -> Report {
    let files = synth::generate(defs, 1);
    let bytes: usize = files.iter().map(|(_, t)| t.len()).sum();
    let lines: usize = files
        .iter()
        .map(|(_, t)| t.bytes().filter(|&b| b == b'\n').count())
        .sum();
    let modules = files.len();
    let (mut ws, t): (Workspace, BuildTimings) = Workspace::build(files, threads);
    let mut ok = true;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Rift {} bench: {} definitions in {modules} modules, {lines} lines, {:.1} MB, {threads} threads\n",
        crate::VERSION,
        ws.definition_count(),
        bytes as f64 / 1e6
    );
    let errors = ws.error_count();
    if errors != 0 {
        ok = false;
        let _ = writeln!(out, "FAIL: the generated program has {errors} errors");
        for d in ws.diagnostics().iter().take(5) {
            let _ = writeln!(
                out,
                "  {}:{}: {} {}",
                d.at.file, d.at.line, d.code, d.message
            );
        }
    }
    let _ = writeln!(out, "Cold check");
    let _ = writeln!(out, "  split + parse   {:>12}", ms(t.split_parse));
    let _ = writeln!(out, "  register names  {:>12}", ms(t.register));
    let _ = writeln!(out, "  signatures      {:>12}", ms(t.ifaces));
    let _ = writeln!(out, "  bodies          {:>12}", ms(t.bodies));
    let _ = writeln!(out, "  dependency index{:>12}", ms(t.index));
    let _ = writeln!(out, "  total           {:>12}\n", ms(t.total()));

    let mut rng = Rng::new(7);
    let pick_f = |rng: &mut Rng| -> (usize, usize) {
        let m = rng.range(0, modules as u64) as usize;
        let i = (rng.range(0, (FUNCTIONS / 5) as u64) * 5) as usize;
        (m, i)
    };

    let _ = writeln!(
        out,
        "Incremental edits (time includes re-parse, re-check, and index update)"
    );
    let mut body = Series::new();
    for _ in 0..edits {
        let (m, i) = pick_f(&mut rng);
        let id = ws
            .lookup(&format!("m{m}"), &format!("f{i}"))
            .expect("generated function exists");
        let text = bump_multiplier(ws.def_text(id));
        let start = Instant::now();
        let s = ws.replace_def(id, text);
        body.times.push(start.elapsed());
        if s.bodies_checked != 1 || s.ifaces_resolved != 1 {
            ok = false;
        }
        body.stats.push(s);
    }
    out.push_str(&body.line("body edit"));

    let mut sig = Series::new();
    for _ in 0..edits {
        let (m, i) = pick_f(&mut rng);
        let id = ws
            .lookup(&format!("m{m}"), &format!("f{i}"))
            .expect("generated function exists");
        let text = ws.def_text(id).to_string();
        let renamed = if text.contains("y: I64") {
            rename_ident(&text, "y", "w")
        } else {
            rename_ident(&text, "w", "y")
        };
        let start = Instant::now();
        let s = ws.replace_def(id, renamed);
        sig.times.push(start.elapsed());
        sig.stats.push(s);
    }
    out.push_str(&sig.line("signature edit"));

    let mut wide = Series::new();
    let mut broke = 0;
    for k in 0..edits.min(50) {
        let m = rng.range(0, modules as u64) as usize;
        let u = k % synth::UNIONS;
        let id = ws
            .lookup(&format!("m{m}"), &format!("Kind{u}"))
            .expect("generated union exists");
        let start = Instant::now();
        let s = ws.replace_def(id, synth::union_text(u, true));
        wide.times.push(start.elapsed());
        wide.stats.push(s);
        broke += ws.error_count();
        let start = Instant::now();
        let s = ws.replace_def(id, synth::union_text(u, false));
        wide.times.push(start.elapsed());
        wide.stats.push(s);
    }
    out.push_str(&wide.line("union variant add/remove"));
    let _ = writeln!(
        out,
        "  (adding a variant made {broke} non-exhaustive matches in total; removing it fixed them)"
    );

    let after = ws.error_count();
    if after != 0 {
        ok = false;
        let _ = writeln!(
            out,
            "\nFAIL: {after} errors after edits that should leave the program clean"
        );
    }
    drop(ws);

    // A misspelled name makes the checker look for a suggestion among every name in
    // scope. Put all definitions in one module to measure the worst case.
    let mut one = String::from("module one\n\n");
    for i in 0..defs {
        let _ = write!(
            one,
            "function function_{i}() -> I64\n{{\n  return {i}\n}}\n\n"
        );
    }
    let (mut big, _) = Workspace::build(vec![("one.rift".into(), one)], threads);
    let target = big
        .lookup("one", "function_0")
        .expect("generated function exists");
    let mut typo = Series::new();
    for k in 0..edits {
        let text = format!("function function_0() -> I64\n{{\n  return text_lenght(\"{k}\")\n}}\n");
        let start = Instant::now();
        let s = big.replace_def(target, text);
        typo.times.push(start.elapsed());
        typo.stats.push(s);
        if big.error_count() != 1 {
            ok = false;
        }
    }
    let _ = writeln!(out, "\nWorst case: {defs} functions in one module");
    out.push_str(&typo.line("edit with a typo"));
    drop(big);

    for result in [
        project_edits(defs, edits, threads),
        one_file_edits(defs, edits, threads),
        old_version_edits(defs, edits, threads),
        saves_in_many_files(defs, edits, threads),
        saves_in_one_file(defs, edits, threads),
    ] {
        match result {
            Ok((text, good)) => {
                out.push_str(&text);
                ok &= good;
            }
            Err(e) => {
                ok = false;
                let _ = writeln!(out, "\nFAIL: project bench: {e}");
            }
        }
    }
    let _ = writeln!(out, "\n{}", if ok { "OK" } else { "FAIL" });
    Report { text: out, ok }
}

/// Times `rift_edit` transactions on a generated project on disk: revision checks, the
/// edit, error comparison, writing the file, and the journal entry.
fn project_edits(defs: usize, edits: usize, threads: usize) -> Result<(String, bool), String> {
    use crate::project::{Op, Project, TxOptions};
    let dir = std::env::temp_dir().join(format!("rift-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let files = synth::generate(defs, 1);
    for (name, text) in &files {
        std::fs::write(dir.join(name), text).map_err(|e| e.to_string())?;
    }
    let start = Instant::now();
    let mut project = Project::load(&dir, threads)?;
    let load = start.elapsed();
    let opts = TxOptions {
        author: "bench".into(),
        ..TxOptions::default()
    };
    let mut rng = Rng::new(11);
    let mut series = Series::new();
    let mut ok = true;
    for _ in 0..edits {
        let m = rng.range(0, files.len() as u64);
        let i = rng.range(0, (FUNCTIONS / 5) as u64) * 5;
        let symbol = format!("m{m}.f{i}");
        let id = project
            .resolve(&symbol)
            .ok_or("generated function is missing")?;
        let op = Op::Replace {
            text: bump_multiplier(project.ws.def_text(id)),
            expected: project.revision(&symbol).unwrap_or(0),
            symbol,
        };
        let start = Instant::now();
        let r = project.transact(vec![op], &opts)?;
        series.times.push(start.elapsed());
        ok &= r.committed && r.errors == 0;
    }
    let mut text = format!(
        "\nProject on disk ({} files): load {}\n",
        files.len(),
        ms(load)
    );
    text.push_str(&series.times_line("rift_edit transaction"));
    // Remove what the bench wrote, file by file.
    for (name, _) in &files {
        let _ = std::fs::remove_file(dir.join(name));
    }
    drop(project);
    for name in ["journal.jsonl", "state.json"] {
        let _ = std::fs::remove_file(dir.join(".rift").join(name));
    }
    let _ = std::fs::remove_dir(dir.join(".rift"));
    let _ = std::fs::remove_dir(&dir);
    Ok((text, ok))
}

/// Times `rift_edit` transactions when every definition is in one file, the worst case
/// for writing files back.
fn one_file_edits(defs: usize, edits: usize, threads: usize) -> Result<(String, bool), String> {
    use crate::project::{Op, Project, TxOptions};
    let dir = std::env::temp_dir().join(format!("rift-bench-one-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut text = String::from("module one\n\n");
    for i in 0..defs {
        let _ = write!(
            text,
            "function function_{i}() -> I64\n{{\n  return {i}\n}}\n\n"
        );
    }
    let file = dir.join("one.rift");
    std::fs::write(&file, &text).map_err(|e| e.to_string())?;
    let mut project = Project::load(&dir, threads)?;
    let opts = TxOptions {
        author: "bench".into(),
        ..TxOptions::default()
    };
    let mut rng = Rng::new(13);
    let mut series = Series::new();
    let mut ok = true;
    for k in 0..edits {
        let i = rng.range(0, defs as u64);
        let symbol = format!("one.function_{i}");
        let op = Op::Replace {
            text: format!("function function_{i}() -> I64\n{{\n  return {k}\n}}\n\n"),
            expected: project.revision(&symbol).unwrap_or(0),
            symbol,
        };
        let start = Instant::now();
        let r = project.transact(vec![op], &opts)?;
        series.times.push(start.elapsed());
        ok &= r.committed && r.errors == 0;
    }
    let mut out = format!(
        "\nProject on disk, {defs} functions in one file ({:.1} MB)\n",
        text.len() as f64 / 1e6
    );
    out.push_str(&series.times_line("rift_edit transaction"));
    drop(project);
    let _ = std::fs::remove_file(&file);
    for name in ["journal.jsonl", "state.json"] {
        let _ = std::fs::remove_file(dir.join(".rift").join(name));
    }
    let _ = std::fs::remove_dir(dir.join(".rift"));
    let _ = std::fs::remove_dir(&dir);
    Ok((out, ok))
}

/// Times `rift_edit` transactions when half of all functions are old versions, so the
/// rule against new calls to old versions has much to look at.
fn old_version_edits(defs: usize, edits: usize, threads: usize) -> Result<(String, bool), String> {
    use crate::project::{Op, Project, TxOptions};
    let dir = std::env::temp_dir().join(format!("rift-bench-old-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let files = 500.min(defs / 2).max(1);
    let pairs_per_file = defs / 2 / files;
    let mut names = Vec::new();
    for f in 0..files {
        let mut text = format!("module m{f}\n\n");
        for i in 0..pairs_per_file {
            let _ = write!(
                text,
                "function f{i}(n: I64) -> I64\n{{\n  return n + {i}\n}}\n\nfunction f{i}_old() -> I64\nreplaced_by f{i}\n{{\n  return {i}\n}}\n\n"
            );
        }
        names.push(format!("m{f}.rift"));
        std::fs::write(dir.join(format!("m{f}.rift")), text).map_err(|e| e.to_string())?;
    }
    let mut project = Project::load(&dir, threads)?;
    let opts = TxOptions {
        author: "bench".into(),
        ..TxOptions::default()
    };
    let mut rng = Rng::new(17);
    let mut series = Series::new();
    let mut ok = true;
    for k in 0..edits {
        let f = rng.range(0, files as u64);
        let i = rng.range(0, pairs_per_file as u64);
        let symbol = format!("m{f}.f{i}");
        let op = Op::Replace {
            text: format!("function f{i}(n: I64) -> I64\n{{\n  return n + {k}\n}}\n\n"),
            expected: project.revision(&symbol).unwrap_or(0),
            symbol,
        };
        let start = Instant::now();
        let r = project.transact(vec![op], &opts)?;
        series.times.push(start.elapsed());
        ok &= r.committed && r.errors == 0;
    }
    let mut out = format!(
        "\nProject on disk, {} functions, half of them old versions\n",
        files * pairs_per_file * 2
    );
    out.push_str(&series.times_line("rift_edit transaction"));
    drop(project);
    for name in &names {
        let _ = std::fs::remove_file(dir.join(name));
    }
    for name in ["journal.jsonl", "state.json"] {
        let _ = std::fs::remove_file(dir.join(".rift").join(name));
    }
    let _ = std::fs::remove_dir(dir.join(".rift"));
    let _ = std::fs::remove_dir(&dir);
    Ok((out, ok))
}

/// The project directory of a benchmark of saves, in the system's temporary directory.
/// Dropping it removes the files the benchmark wrote and the files Rift keeps in
/// `.rift`, one by one, then the two directories, also when the benchmark fails.
struct SavesDir {
    path: std::path::PathBuf,
    files: Vec<String>,
}

impl SavesDir {
    fn new(label: &str) -> Result<SavesDir, String> {
        let path = std::env::temp_dir().join(format!("rift-bench-{label}-{}", std::process::id()));
        std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
        Ok(SavesDir {
            path,
            files: Vec::new(),
        })
    }

    /// Writes `text` to the file `name` the way an editor or an agent's own file tool
    /// does: straight to the disk, without Rift.
    fn write(&mut self, name: &str, text: &str) -> Result<(), String> {
        if !self.files.iter().any(|f| f == name) {
            self.files.push(name.to_string());
        }
        std::fs::write(self.path.join(name), text).map_err(|e| e.to_string())
    }
}

impl Drop for SavesDir {
    fn drop(&mut self) {
        for name in &self.files {
            let _ = std::fs::remove_file(self.path.join(name));
        }
        let rift = self.path.join(".rift");
        for name in ["journal.jsonl", "state.json", "wal.log", "lock"] {
            let _ = std::fs::remove_file(rift.join(name));
        }
        let _ = std::fs::remove_dir(&rift);
        let _ = std::fs::remove_dir(&self.path);
    }
}

/// Asks for the diagnostics of the project, as a session does after a save: the request
/// first picks up what changed on disk (`Project::sync`). Returns how long the answer
/// took and how many errors it counts.
fn diagnostics_after_a_save(
    project: &mut crate::project::Project,
) -> Result<(Duration, u64), String> {
    use crate::json::Json;
    let start = Instant::now();
    let answer = crate::tools::call(
        project,
        "rift_diagnostics",
        &Json::Object(Vec::new()),
        "bench",
    )?;
    let took = start.elapsed();
    let errors = match answer.get("errors") {
        Some(Json::Num(n)) => n.parse().unwrap_or(u64::MAX),
        _ => u64::MAX,
    };
    Ok((took, errors))
}

/// How the syncs of the project took the saves: in place or by a rebuild, and what the
/// syncs in place checked again.
fn in_place_line(project: &crate::project::Project) -> String {
    let did = project.sync_stats();
    format!(
        "  ({} syncs in place changed {} definitions and checked {} bodies and {} signatures again; {} syncs rebuilt)\n",
        did.in_place, did.definitions, did.bodies, did.signatures, did.rebuilds
    )
}

/// How long it takes to read one file and cut it into definitions: the least a save of
/// that file can cost.
fn read_and_split(path: &std::path::Path, times: usize) -> Result<Series, String> {
    let mut series = Series::new();
    for _ in 0..times {
        let start = Instant::now();
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let split = crate::parser::split_file(&text);
        series.times.push(start.elapsed());
        std::hint::black_box(split);
    }
    Ok(series)
}

/// Times saves made outside Rift on a generated project in many files: a file is
/// rewritten on disk, and the time runs from the end of the write to the answer of the
/// next `rift_diagnostics` request. Each kind of save runs `saves` times, and the save
/// of 50 files a tenth of that.
fn saves_in_many_files(
    defs: usize,
    saves: usize,
    threads: usize,
) -> Result<(String, bool), String> {
    use crate::project::{Op, Project, TxOptions};
    let mut dir = SavesDir::new("saves")?;
    let files = synth::generate(defs, 1);
    let names: Vec<String> = files.iter().map(|(name, _)| name.clone()).collect();
    let mut texts: Vec<String> = files.into_iter().map(|(_, text)| text).collect();
    for (name, text) in names.iter().zip(&texts) {
        dir.write(name, text)?;
    }
    let mut project = Project::load(&dir.path, threads)?;
    let mut ok = true;
    let mut rng = Rng::new(19);
    let pick = |rng: &mut Rng| -> (usize, String) {
        let m = rng.range(0, names.len() as u64) as usize;
        let i = rng.range(0, (FUNCTIONS / 5) as u64) * 5;
        (m, format!("m{m}.f{i}"))
    };
    // The file `m` with `change` applied to the definition `symbol`.
    let changed = |project: &Project,
                   texts: &[String],
                   m: usize,
                   symbol: &str,
                   change: &dyn Fn(&str) -> String|
     -> Result<String, String> {
        let id = project
            .resolve(symbol)
            .ok_or("generated function is missing")?;
        let old = project.ws.def_text(id);
        Ok(texts[m].replacen(old, &change(old), 1))
    };
    let same = |project: &Project, name: &str, text: &str| {
        project
            .ws
            .file_id(name)
            .is_some_and(|f| project.ws.file_text(f) == text)
    };

    let mut idle = Series::new();
    for _ in 0..saves {
        let start = Instant::now();
        ok &= !project.sync()?;
        idle.times.push(start.elapsed());
    }
    // The request alone: on a project of this size most of it is the search for
    // imports that are not used, which looks at every definition.
    let mut asked = Series::new();
    for _ in 0..saves {
        let (took, errors) = diagnostics_after_a_save(&mut project)?;
        asked.times.push(took);
        ok &= errors == 0;
    }

    let mut body = Series::new();
    for _ in 0..saves {
        let (m, symbol) = pick(&mut rng);
        texts[m] = changed(&project, &texts, m, &symbol, &bump_multiplier)?;
        dir.write(&names[m], &texts[m])?;
        let (took, errors) = diagnostics_after_a_save(&mut project)?;
        body.times.push(took);
        ok &= errors == 0 && same(&project, &names[m], &texts[m]);
    }

    // The same change of a signature, first as a save and then back through `rift_edit`.
    let swap = |t: &str| {
        if t.contains("y: I64") {
            rename_ident(t, "y", "w")
        } else {
            rename_ident(t, "w", "y")
        }
    };
    let opts = TxOptions {
        author: "bench".into(),
        ..TxOptions::default()
    };
    let mut signature = Series::new();
    let mut signature_edit = Series::new();
    for _ in 0..saves {
        let (m, symbol) = pick(&mut rng);
        texts[m] = changed(&project, &texts, m, &symbol, &swap)?;
        dir.write(&names[m], &texts[m])?;
        let (took, errors) = diagnostics_after_a_save(&mut project)?;
        signature.times.push(took);
        ok &= errors == 0 && same(&project, &names[m], &texts[m]);

        let id = project
            .resolve(&symbol)
            .ok_or("generated function is missing")?;
        let op = Op::Replace {
            text: swap(project.ws.def_text(id)),
            expected: project.revision(&symbol).unwrap_or(0),
            symbol,
        };
        let start = Instant::now();
        let r = project.transact(vec![op], &opts)?;
        signature_edit.times.push(start.elapsed());
        ok &= r.committed && r.errors == 0;
        let fid = project.ws.file_id(&names[m]).ok_or("a file is missing")?;
        texts[m] = project.ws.file_text(fid);
    }

    let mut added = Series::new();
    let mut removed = Series::new();
    for k in 0..saves {
        let m = rng.range(0, names.len() as u64) as usize;
        let before = texts[m].clone();
        let _ = write!(
            texts[m],
            "function added_{k}() -> I64\n{{\n  return {k}\n}}\n"
        );
        dir.write(&names[m], &texts[m])?;
        let (took, errors) = diagnostics_after_a_save(&mut project)?;
        added.times.push(took);
        ok &= errors == 0 && same(&project, &names[m], &texts[m]);
        ok &= project.resolve(&format!("m{m}.added_{k}")).is_some();

        texts[m] = before;
        dir.write(&names[m], &texts[m])?;
        let (took, errors) = diagnostics_after_a_save(&mut project)?;
        removed.times.push(took);
        ok &= errors == 0 && same(&project, &names[m], &texts[m]);
        ok &= project.resolve(&format!("m{m}.added_{k}")).is_none();
    }

    // A branch switch: one function's body changes in each of 50 files.
    let mut many = Series::new();
    let at_once = 50.min(names.len());
    for round in 0..saves.div_ceil(10) {
        let first = (round * at_once) % names.len();
        let picked: Vec<usize> = (0..at_once).map(|k| (first + k) % names.len()).collect();
        for &m in &picked {
            let i = rng.range(0, (FUNCTIONS / 5) as u64) * 5;
            let symbol = format!("m{m}.f{i}");
            texts[m] = changed(&project, &texts, m, &symbol, &bump_multiplier)?;
            dir.write(&names[m], &texts[m])?;
        }
        let (took, errors) = diagnostics_after_a_save(&mut project)?;
        many.times.push(took);
        ok &= errors == 0 && picked.iter().all(|&m| same(&project, &names[m], &texts[m]));
    }

    let mut split = read_and_split(&dir.path.join(&names[0]), saves)?;
    let mut out = format!(
        "\nSaves outside Rift, {} definitions in {} files (from the end of the write to the answer of rift_diagnostics)\n",
        project.ws.definition_count(),
        names.len()
    );
    out.push_str(&idle.times_line("sync, nothing changed"));
    out.push_str(&asked.times_line("rift_diagnostics alone"));
    out.push_str(&body.times_line("body change"));
    out.push_str(&signature.times_line("signature change"));
    out.push_str(&signature_edit.times_line("  same by rift_edit"));
    out.push_str(&added.times_line("definition added"));
    out.push_str(&removed.times_line("definition removed"));
    out.push_str(&many.times_line(&format!("{at_once} files at once")));
    out.push_str(&split.times_line("read + split one file"));
    out.push_str(&in_place_line(&project));
    // Every save here is of a kind that is taken in place.
    ok &= project.sync_stats().rebuilds == 0;
    drop(project);
    Ok((out, ok))
}

/// Times a save made outside Rift when every definition is in one file: the file is
/// rewritten whole with one function's body changed.
fn saves_in_one_file(defs: usize, saves: usize, threads: usize) -> Result<(String, bool), String> {
    use crate::project::Project;
    let mut dir = SavesDir::new("saves-one")?;
    let mut text = String::from("module one\n\n");
    for i in 0..defs {
        let _ = write!(
            text,
            "function function_{i}() -> I64\n{{\n  return {i}\n}}\n\n"
        );
    }
    dir.write("one.rift", &text)?;
    let mut project = Project::load(&dir.path, threads)?;
    let file = project.ws.file_id("one.rift").ok_or("a file is missing")?;
    let mut rng = Rng::new(23);
    let mut body = Series::new();
    let mut ok = true;
    for k in 0..saves {
        let i = rng.range(0, defs as u64);
        let id = project
            .resolve(&format!("one.function_{i}"))
            .ok_or("generated function is missing")?;
        let new = format!("function function_{i}() -> I64\n{{\n  return {k}\n}}\n\n");
        text = text.replacen(project.ws.def_text(id), &new, 1);
        dir.write("one.rift", &text)?;
        let (took, errors) = diagnostics_after_a_save(&mut project)?;
        body.times.push(took);
        ok &= errors == 0 && project.ws.file_text(file) == text;
    }
    let mut split = read_and_split(&dir.path.join("one.rift"), saves)?;
    let mut out = format!(
        "\nSaves outside Rift, {defs} functions in one file ({:.1} MB)\n",
        text.len() as f64 / 1e6
    );
    out.push_str(&body.times_line("body change"));
    out.push_str(&split.times_line("read + split the file"));
    out.push_str(&in_place_line(&project));
    ok &= project.sync_stats().rebuilds == 0;
    drop(project);
    Ok((out, ok))
}
