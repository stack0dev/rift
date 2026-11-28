//! Content-addressed packages (`rift pkg`, `rift.json`, `rift.lock`).
//!
//! Design guarantees:
//! - **Zero install-time code execution**: only `.rift` source files are copied into the
//!   content-addressed store (`.rift/store/<sha256>/`), never scripts or build hooks.
//! - **Content-hash pins**: every locked package is pinned by the SHA-256 digest of its
//!   sorted `(relative_path, file_bytes)` pairs. Any tampering in `.rift/store/` fails
//!   closed before checking, running, or building.
//! - **Signature-derived authority**: each package's capabilities (`effects` and
//!   `extern "C"` symbols) are extracted directly from checked Rift signatures, never
//!   from self-declared metadata.
//! - **Authority diffs on upgrade**: `rift pkg upgrade` computes the exact diff of effects
//!   and `extern "C"` bindings and refuses any authority escalation unless the user
//!   explicitly passes `--allow-new-authority`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::check::Iface;
use crate::json::{self, Json};
use crate::par::default_threads;
use crate::store::Workspace;

pub const MANIFEST_FILE: &str = "rift.json";
pub const LOCK_FILE: &str = "rift.lock";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DepSource {
    Path(String),
    Git {
        url: String,
        reference: Option<String>,
    },
    Url(String),
}

impl DepSource {
    /// Parses a CLI source argument (`../lib`, `git+https://...#ref`, `https://.../pkg.tar.gz`)
    /// with an optional `--rev <ref>` override.
    pub fn parse_arg(spec: &str, rev_override: Option<&str>) -> Self {
        if let Some(rest) = spec.strip_prefix("git+") {
            let (url, frag) = match rest.split_once('#') {
                Some((u, r)) if !r.is_empty() => (u.to_string(), Some(r.to_string())),
                Some((u, _)) => (u.to_string(), None),
                None => (rest.to_string(), None),
            };
            return DepSource::Git {
                url,
                reference: rev_override.map(str::to_string).or(frag),
            };
        }
        if spec.starts_with("https://")
            || spec.starts_with("http://")
            || spec.starts_with("file://")
        {
            let (base, frag) = match spec.split_once('#') {
                Some((u, r)) if !r.is_empty() => (u, Some(r.to_string())),
                Some((u, _)) => (u, None),
                None => (spec, None),
            };
            if base.ends_with(".git") || frag.is_some() || rev_override.is_some() {
                return DepSource::Git {
                    url: base.to_string(),
                    reference: rev_override.map(str::to_string).or(frag),
                };
            }
            return DepSource::Url(base.to_string());
        }
        if let Some(r) = rev_override {
            return DepSource::Git {
                url: spec.to_string(),
                reference: Some(r.to_string()),
            };
        }
        DepSource::Path(spec.to_string())
    }

    /// Canonical string stored in `rift.lock`'s `source` field.
    pub fn canonical_source(&self) -> String {
        match self {
            DepSource::Path(p) => p.clone(),
            DepSource::Git { url, reference } => match reference {
                Some(r) => format!("git+{url}#{r}"),
                None => format!("git+{url}"),
            },
            DepSource::Url(u) => u.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub dependencies: BTreeMap<String, DepSource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedPackage {
    pub name: String,
    pub source: String,
    pub rev: Option<String>,
    pub hash: String,
    pub files: usize,
    pub effects: Vec<String>,
    pub extern_c: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lockfile {
    pub version: u64,
    pub packages: Vec<LockedPackage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authority {
    pub effects: Vec<String>,
    pub extern_c: Vec<String>,
    /// Per-function attribution: `(qualified_name, effects, extern_c_binding)`.
    pub functions: Vec<(String, Vec<String>, Option<String>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorityDiff {
    pub added_effects: Vec<String>,
    pub removed_effects: Vec<String>,
    pub added_extern_c: Vec<String>,
    pub removed_extern_c: Vec<String>,
}

impl AuthorityDiff {
    pub fn escalates(&self) -> bool {
        !self.added_effects.is_empty() || !self.added_extern_c.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct UpgradeEntry {
    pub name: String,
    pub old_hash: String,
    pub new_hash: String,
    pub changed: bool,
    pub diff: AuthorityDiff,
    pub blocked: bool,
    pub functions: Vec<(String, Vec<String>, Option<String>)>,
}

#[derive(Clone, Debug)]
pub struct UpgradeReport {
    pub entries: Vec<UpgradeEntry>,
    pub committed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageListing {
    pub name: String,
    pub source: String,
    pub rev: Option<String>,
    pub hash: Option<String>,
    pub files: usize,
    pub stored: bool,
    pub effects: Vec<String>,
    pub extern_c: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoveReport {
    pub name: String,
    pub removed_hash: Option<String>,
    pub gc_removed: Vec<String>,
}

/// Pure-Rust SHA-256 (FIPS 180-4) so Rift keeps its single-dependency (`libc`) rule.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

/// Computes the canonical content hash of a package's sorted `.rift` files.
pub fn hash_files(files: &[(String, String)]) -> String {
    let mut sorted: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    sorted.sort_by_key(|(p, _)| *p);
    let mut buf = Vec::new();
    buf.extend_from_slice(b"rift-pkg-v1\0");
    for (rel, text) in sorted {
        buf.extend_from_slice(&(rel.len() as u64).to_le_bytes());
        buf.extend_from_slice(rel.as_bytes());
        buf.extend_from_slice(&(text.len() as u64).to_le_bytes());
        buf.extend_from_slice(text.as_bytes());
    }
    format!("sha256:{}", sha256_hex(&buf))
}

fn hex_of_hash(hash: &str) -> Result<&str, String> {
    let hex = hash
        .strip_prefix("sha256:")
        .ok_or_else(|| format!("invalid package hash `{hash}` (expected `sha256:...`)"))?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid package hash `{hash}`"));
    }
    Ok(hex)
}

/// Reads all regular `.rift` files under `dir` (skipping hidden entries, `target`, and symlinks).
pub fn read_package_dir(dir: &Path) -> Result<Vec<(String, String)>, String> {
    if !dir.is_dir() {
        return Err(format!(
            "package path `{}` is not a directory",
            dir.display()
        ));
    }
    let mut rels = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel_dir) = stack.pop() {
        let abs = if rel_dir.as_os_str().is_empty() {
            dir.to_path_buf()
        } else {
            dir.join(&rel_dir)
        };
        let entries =
            fs::read_dir(&abs).map_err(|e| format!("cannot read `{}`: {e}", abs.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str == "target" {
                continue;
            }
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_symlink() {
                continue;
            }
            let child_rel = if rel_dir.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                rel_dir.join(&name)
            };
            if kind.is_dir() {
                stack.push(child_rel);
            } else if kind.is_file() && child_rel.extension().is_some_and(|e| e == "rift") {
                let rel_posix = child_rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                rels.push((dir.join(&child_rel), rel_posix));
            }
        }
    }
    rels.sort_by(|a, b| a.1.cmp(&b.1));
    if rels.is_empty() {
        return Err(format!(
            "package directory `{}` contains no `.rift` files",
            dir.display()
        ));
    }
    let mut out = Vec::with_capacity(rels.len());
    for (abs, rel) in rels {
        let text = fs::read_to_string(&abs)
            .map_err(|e| format!("cannot read `{}`: {e}", abs.display()))?;
        out.push((rel, text));
    }
    Ok(out)
}

/// Derives a package's authority (effects and `extern "C"` bindings) directly from its
/// parsed and checked Rift signatures — zero code runs.
pub fn derive_authority(files: &[(String, String)]) -> Authority {
    let (ws, _) = Workspace::build(files.to_vec(), default_threads());
    let mut effects: BTreeSet<String> = BTreeSet::new();
    let mut extern_c: BTreeSet<String> = BTreeSet::new();
    let mut functions = Vec::new();

    for (id, iface) in ws.ifaces.iter().enumerate() {
        let Some(h) = &ws.headers[id] else {
            continue;
        };
        if Some(h.module) == ws.prelude {
            continue;
        }
        if let Some(Iface::Function(sig)) = iface {
            let eff_names: Vec<String> = sig
                .effects
                .without_spread()
                .names()
                .into_iter()
                .map(str::to_string)
                .collect();
            let ext_binding = sig
                .extern_c
                .as_ref()
                .map(|e| format!("{}:{}", e.lib, e.symbol));
            for e in &eff_names {
                effects.insert(e.clone());
            }
            if let Some(b) = &ext_binding {
                extern_c.insert(b.clone());
            }
            if !eff_names.is_empty() || ext_binding.is_some() {
                functions.push((ws.qualified_name(id as u32), eff_names, ext_binding));
            }
        }
    }
    functions.sort_by(|a, b| a.0.cmp(&b.0));

    Authority {
        effects: effects.into_iter().collect(),
        extern_c: extern_c.into_iter().collect(),
        functions,
    }
}

pub fn diff_authority(
    old_effects: &[String],
    old_extern_c: &[String],
    new_auth: &Authority,
) -> AuthorityDiff {
    let old_e: BTreeSet<&str> = old_effects.iter().map(String::as_str).collect();
    let new_e: BTreeSet<&str> = new_auth.effects.iter().map(String::as_str).collect();
    let old_x: BTreeSet<&str> = old_extern_c.iter().map(String::as_str).collect();
    let new_x: BTreeSet<&str> = new_auth.extern_c.iter().map(String::as_str).collect();

    AuthorityDiff {
        added_effects: new_e.difference(&old_e).map(|s| (*s).to_string()).collect(),
        removed_effects: old_e.difference(&new_e).map(|s| (*s).to_string()).collect(),
        added_extern_c: new_x.difference(&old_x).map(|s| (*s).to_string()).collect(),
        removed_extern_c: old_x.difference(&new_x).map(|s| (*s).to_string()).collect(),
    }
}

fn store_root(project_dir: &Path) -> PathBuf {
    project_dir.join(".rift").join("store")
}

/// Copies a package's `.rift` files into `.rift/store/<sha256>/`.
fn write_store_entry(
    project_dir: &Path,
    hash: &str,
    files: &[(String, String)],
) -> Result<PathBuf, String> {
    let hex = hex_of_hash(hash)?;
    let entry_dir = store_root(project_dir).join(hex);
    if entry_dir.exists() {
        // Verify existing content-addressed entry is intact.
        let existing = read_package_dir(&entry_dir)?;
        if hash_files(&existing) == hash {
            return Ok(entry_dir);
        }
        fs::remove_dir_all(&entry_dir)
            .map_err(|e| format!("cannot replace corrupt store entry: {e}"))?;
    }
    fs::create_dir_all(&entry_dir)
        .map_err(|e| format!("cannot create store dir `{}`: {e}", entry_dir.display()))?;
    for (rel, text) in files {
        let dest = entry_dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create `{}`: {e}", parent.display()))?;
        }
        fs::write(&dest, text).map_err(|e| format!("cannot write `{}`: {e}", dest.display()))?;
    }
    Ok(entry_dir)
}

pub fn read_manifest(project_dir: &Path) -> Result<Manifest, String> {
    let path = project_dir.join(MANIFEST_FILE);
    let raw =
        fs::read_to_string(&path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    let j = json::parse(&raw).map_err(|e| format!("invalid `{MANIFEST_FILE}`: {e}"))?;
    let Json::Object(fields) = j else {
        return Err(format!("`{MANIFEST_FILE}` must be a JSON object"));
    };
    let mut name = String::new();
    let mut version = "0.1.0".to_string();
    let mut dependencies = BTreeMap::new();
    for (k, v) in fields {
        match k.as_str() {
            "name" => match v {
                Json::Str(s) => name = s,
                _ => return Err(format!("`{MANIFEST_FILE}`: `name` must be a string")),
            },
            "version" => match v {
                Json::Str(s) => version = s,
                _ => return Err(format!("`{MANIFEST_FILE}`: `version` must be a string")),
            },
            "dependencies" => match v {
                Json::Object(deps) => {
                    for (dep_name, dep_val) in deps {
                        let dep_src = match dep_val {
                            Json::Object(df) => {
                                let mut path = None;
                                let mut git = None;
                                let mut reference = None;
                                let mut url = None;
                                for (dk, dv) in df {
                                    match (dk.as_str(), dv) {
                                        ("path", Json::Str(s)) => path = Some(s),
                                        ("git", Json::Str(s)) => git = Some(s),
                                        ("ref" | "rev", Json::Str(s)) => reference = Some(s),
                                        ("url", Json::Str(s)) => url = Some(s),
                                        _ => {
                                            return Err(format!(
                                                "`{MANIFEST_FILE}`: invalid field `{dk}` for dependency `{dep_name}`"
                                            ));
                                        }
                                    }
                                }
                                if let Some(p) = path {
                                    DepSource::Path(p)
                                } else if let Some(g) = git {
                                    DepSource::Git { url: g, reference }
                                } else if let Some(u) = url {
                                    DepSource::Url(u)
                                } else {
                                    return Err(format!(
                                        "`{MANIFEST_FILE}`: dependency `{dep_name}` must specify `path`, `git`, or `url`"
                                    ));
                                }
                            }
                            Json::Str(s) => DepSource::parse_arg(&s, None),
                            _ => {
                                return Err(format!(
                                    "`{MANIFEST_FILE}`: invalid dependency entry for `{dep_name}`"
                                ));
                            }
                        };
                        dependencies.insert(dep_name, dep_src);
                    }
                }
                _ => {
                    return Err(format!(
                        "`{MANIFEST_FILE}`: `dependencies` must be a JSON object"
                    ));
                }
            },
            other => {
                return Err(format!("`{MANIFEST_FILE}`: unknown field `{other}`"));
            }
        }
    }
    if name.is_empty() {
        return Err(format!("`{MANIFEST_FILE}` must specify a non-empty `name`"));
    }
    Ok(Manifest {
        name,
        version,
        dependencies,
    })
}

pub fn write_manifest(project_dir: &Path, m: &Manifest) -> Result<(), String> {
    let deps_json = Json::Object(
        m.dependencies
            .iter()
            .map(|(k, src)| {
                let val = match src {
                    DepSource::Path(p) => Json::Object(vec![("path".into(), Json::Str(p.clone()))]),
                    DepSource::Git { url, reference } => {
                        let mut fields = vec![("git".into(), Json::Str(url.clone()))];
                        if let Some(r) = reference {
                            fields.push(("ref".into(), Json::Str(r.clone())));
                        }
                        Json::Object(fields)
                    }
                    DepSource::Url(u) => Json::Object(vec![("url".into(), Json::Str(u.clone()))]),
                };
                (k.clone(), val)
            })
            .collect(),
    );
    let obj = Json::Object(vec![
        ("name".into(), Json::Str(m.name.clone())),
        ("version".into(), Json::Str(m.version.clone())),
        ("dependencies".into(), deps_json),
    ]);
    let mut out = format_json(&obj, 0);
    out.push('\n');
    let path = project_dir.join(MANIFEST_FILE);
    fs::write(&path, out).map_err(|e| format!("cannot write `{}`: {e}", path.display()))
}

pub fn read_lockfile(project_dir: &Path) -> Result<Lockfile, String> {
    let path = project_dir.join(LOCK_FILE);
    let raw =
        fs::read_to_string(&path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    let j = json::parse(&raw).map_err(|e| format!("invalid `{LOCK_FILE}`: {e}"))?;
    let Json::Object(fields) = j else {
        return Err(format!("`{LOCK_FILE}` must be a JSON object"));
    };
    let mut version = 1u64;
    let mut packages = Vec::new();
    for (k, v) in fields {
        match k.as_str() {
            "version" => match v {
                Json::Num(n) => {
                    version = n
                        .parse()
                        .map_err(|_| format!("`{LOCK_FILE}`: invalid `version`"))?;
                }
                _ => return Err(format!("`{LOCK_FILE}`: `version` must be a number")),
            },
            "packages" => match v {
                Json::Array(items) => {
                    for item in items {
                        packages.push(parse_locked_pkg(item)?);
                    }
                }
                _ => return Err(format!("`{LOCK_FILE}`: `packages` must be an array")),
            },
            other => return Err(format!("`{LOCK_FILE}`: unknown field `{other}`")),
        }
    }
    Ok(Lockfile { version, packages })
}

fn parse_locked_pkg(j: Json) -> Result<LockedPackage, String> {
    let Json::Object(fields) = j else {
        return Err(format!("`{LOCK_FILE}`: package entry must be an object"));
    };
    let mut name = String::new();
    let mut source = String::new();
    let mut rev = None;
    let mut hash = String::new();
    let mut files = 0usize;
    let mut effects = Vec::new();
    let mut extern_c = Vec::new();
    for (k, v) in fields {
        match k.as_str() {
            "name" => name = expect_str(v, "name")?,
            "source" => source = expect_str(v, "source")?,
            "rev" => rev = Some(expect_str(v, "rev")?),
            "hash" => hash = expect_str(v, "hash")?,
            "files" => match v {
                Json::Num(n) => {
                    files = n
                        .parse()
                        .map_err(|_| format!("`{LOCK_FILE}`: invalid `files` count"))?;
                }
                _ => return Err(format!("`{LOCK_FILE}`: `files` must be a number")),
            },
            "effects" => effects = expect_str_list(v, "effects")?,
            "extern_c" => extern_c = expect_str_list(v, "extern_c")?,
            other => return Err(format!("`{LOCK_FILE}`: unknown package field `{other}`")),
        }
    }
    hex_of_hash(&hash)?;
    if name.is_empty() {
        return Err(format!("`{LOCK_FILE}`: package entry missing `name`"));
    }
    Ok(LockedPackage {
        name,
        source,
        rev,
        hash,
        files,
        effects,
        extern_c,
    })
}

fn expect_str(v: Json, field: &str) -> Result<String, String> {
    match v {
        Json::Str(s) => Ok(s),
        _ => Err(format!("`{LOCK_FILE}`: `{field}` must be a string")),
    }
}

fn expect_str_list(v: Json, field: &str) -> Result<Vec<String>, String> {
    let Json::Array(items) = v else {
        return Err(format!("`{LOCK_FILE}`: `{field}` must be an array"));
    };
    items.into_iter().map(|i| expect_str(i, field)).collect()
}

pub fn write_lockfile(project_dir: &Path, lock: &Lockfile) -> Result<(), String> {
    let mut pkgs = lock.packages.clone();
    pkgs.sort_by(|a, b| a.name.cmp(&b.name));
    let arr = Json::Array(
        pkgs.into_iter()
            .map(|p| {
                let mut fields = vec![
                    ("name".into(), Json::Str(p.name)),
                    ("source".into(), Json::Str(p.source)),
                ];
                if let Some(r) = p.rev {
                    fields.push(("rev".into(), Json::Str(r)));
                }
                fields.push(("hash".into(), Json::Str(p.hash)));
                fields.push(("files".into(), Json::Num(p.files.to_string())));
                fields.push((
                    "effects".into(),
                    Json::Array(p.effects.into_iter().map(Json::Str).collect()),
                ));
                fields.push((
                    "extern_c".into(),
                    Json::Array(p.extern_c.into_iter().map(Json::Str).collect()),
                ));
                Json::Object(fields)
            })
            .collect(),
    );
    let obj = Json::Object(vec![
        ("version".into(), Json::Num(lock.version.to_string())),
        ("packages".into(), arr),
    ]);
    let mut out = format_json(&obj, 0);
    out.push('\n');
    let path = project_dir.join(LOCK_FILE);
    fs::write(&path, out).map_err(|e| format!("cannot write `{}`: {e}", path.display()))
}

fn format_json(j: &Json, indent: usize) -> String {
    let pad = " ".repeat(indent);
    let inner = " ".repeat(indent + 2);
    match j {
        Json::Object(fields) => {
            if fields.is_empty() {
                return "{}".into();
            }
            let mut out = String::from("{\n");
            for (i, (k, v)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&inner);
                out.push_str(&Json::Str(k.clone()).to_string());
                out.push_str(": ");
                out.push_str(&format_json(v, indent + 2));
            }
            out.push('\n');
            out.push_str(&pad);
            out.push('}');
            out
        }
        Json::Array(items) => {
            if items.is_empty() {
                return "[]".into();
            }
            let simple = items
                .iter()
                .all(|v| matches!(v, Json::Str(_) | Json::Num(_)));
            if simple {
                let parts: Vec<String> = items.iter().map(ToString::to_string).collect();
                return format!("[{}]", parts.join(", "));
            }
            let mut out = String::from("[\n");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                out.push_str(&inner);
                out.push_str(&format_json(item, indent + 2));
            }
            out.push('\n');
            out.push_str(&pad);
            out.push(']');
            out
        }
        other => other.to_string(),
    }
}

fn resolve_dep_path(project_dir: &Path, dep_path: &str) -> PathBuf {
    let p = Path::new(dep_path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        project_dir.join(p)
    }
}

/// Initializes a new `rift.json` in `project_dir`.
pub fn init(project_dir: &Path, name: Option<&str>) -> Result<Manifest, String> {
    let path = project_dir.join(MANIFEST_FILE);
    if path.exists() {
        return Err(format!("`{}` already exists", path.display()));
    }
    let pkg_name = name
        .map(str::to_string)
        .or_else(|| {
            project_dir
                .canonicalize()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| "app".to_string());
    let m = Manifest {
        name: pkg_name,
        version: "0.1.0".into(),
        dependencies: BTreeMap::new(),
    };
    write_manifest(project_dir, &m)?;
    Ok(m)
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{n}", std::process::id()));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create temporary directory `{}`: {e}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("protocol.file.allow=always")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("cannot invoke `git`: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "`git {}` failed: {}",
            args.join(" "),
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn fetch_git(
    url: &str,
    reference: Option<&str>,
    pinned_rev: Option<&str>,
) -> Result<(Vec<(String, String)>, String), String> {
    let tmp = TempDirGuard::new("rift-pkg-git")?;
    run_git(&tmp.0, &["init", "-q"])?;
    run_git(&tmp.0, &["remote", "add", "origin", url])?;
    let target = pinned_rev.or(reference).unwrap_or("HEAD");
    if run_git(&tmp.0, &["fetch", "-q", "--depth", "1", "origin", target]).is_err() {
        // Fallback when server refuses shallow fetch by commit SHA.
        run_git(&tmp.0, &["fetch", "-q", "origin"])?;
        run_git(&tmp.0, &["checkout", "-q", "--detach", target])?;
    } else {
        run_git(&tmp.0, &["checkout", "-q", "--detach", "FETCH_HEAD"])?;
    }
    let rev = run_git(&tmp.0, &["rev-parse", "HEAD"])?;
    if let Some(want) = pinned_rev
        && rev != want
    {
        return Err(format!(
            "git revision mismatch for `{url}`: expected `{want}`, checked out `{rev}`"
        ));
    }
    let files = read_package_dir(&tmp.0)?;
    Ok((files, rev))
}

fn fetch_url(url: &str) -> Result<Vec<(String, String)>, String> {
    let tmp = TempDirGuard::new("rift-pkg-url")?;
    let clean = url.split('?').next().unwrap_or(url);
    let fname = clean.rsplit('/').next().unwrap_or("package");
    if fname.is_empty() || fname == "." || fname == ".." || fname.contains('\\') {
        return Err(format!("invalid package URL filename in `{url}`"));
    }
    let downloaded = tmp.0.join(fname);
    let out = Command::new("curl")
        .args(["-fsSL", "--max-time", "60", "-o"])
        .arg(&downloaded)
        .arg(url)
        .output()
        .map_err(|e| format!("cannot invoke `curl`: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("cannot download `{url}`: {}", stderr.trim()));
    }
    if fname.ends_with(".rift") {
        let text = fs::read_to_string(&downloaded)
            .map_err(|e| format!("downloaded `{url}` is not valid UTF-8: {e}"))?;
        return Ok(vec![(fname.to_string(), text)]);
    }
    let is_tar = fname.ends_with(".tar.gz") || fname.ends_with(".tgz") || fname.ends_with(".tar");
    if !is_tar {
        return Err(format!(
            "unsupported URL package format `{url}` (expected `.rift`, `.tar.gz`, `.tgz`, or `.tar`)"
        ));
    }
    // Inspect archive entries before extracting: refuse absolute paths, `..`, and symlinks.
    let list_flag = if fname.ends_with(".tar") {
        "-tvf"
    } else {
        "-tzvf"
    };
    let inspect = Command::new("tar")
        .arg(list_flag)
        .arg(&downloaded)
        .output()
        .map_err(|e| format!("cannot invoke `tar`: {e}"))?;
    if !inspect.status.success() {
        return Err(format!("cannot inspect archive `{url}`"));
    }
    for line in String::from_utf8_lossy(&inspect.stdout).lines() {
        if line.starts_with('l') || line.starts_with('h') {
            return Err(format!(
                "refusing archive `{url}` containing symlink or hardlink"
            ));
        }
    }
    let names_flag = if fname.ends_with(".tar") {
        "-tf"
    } else {
        "-tzf"
    };
    let names = Command::new("tar")
        .arg(names_flag)
        .arg(&downloaded)
        .output()
        .map_err(|e| format!("cannot invoke `tar`: {e}"))?;
    if !names.status.success() {
        return Err(format!("cannot list archive `{url}`"));
    }
    for entry in String::from_utf8_lossy(&names.stdout).lines() {
        if entry.starts_with('/') || entry.split('/').any(|c| c == "..") || entry.contains('\\') {
            return Err(format!(
                "refusing archive `{url}` with unsafe path `{entry}`"
            ));
        }
    }
    let extract_dir = tmp.0.join("extracted");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("cannot create extract directory: {e}"))?;
    let x_flag = if fname.ends_with(".tar") {
        "-xf"
    } else {
        "-xzf"
    };
    let extract = Command::new("tar")
        .arg(x_flag)
        .arg(&downloaded)
        .arg("-C")
        .arg(&extract_dir)
        .output()
        .map_err(|e| format!("cannot invoke `tar`: {e}"))?;
    if !extract.status.success() {
        let stderr = String::from_utf8_lossy(&extract.stderr);
        return Err(format!("cannot extract `{url}`: {}", stderr.trim()));
    }
    read_package_dir(&extract_dir)
}

type Fetched = (Vec<(String, String)>, Option<String>);

fn fetch_source(
    project_dir: &Path,
    src: &DepSource,
    pinned_rev: Option<&str>,
) -> Result<Fetched, String> {
    match src {
        DepSource::Path(p) => {
            let abs = resolve_dep_path(project_dir, p);
            Ok((read_package_dir(&abs)?, None))
        }
        DepSource::Git { url, reference } => {
            let (files, rev) = fetch_git(url, reference.as_deref(), pinned_rev)?;
            Ok((files, Some(rev)))
        }
        DepSource::Url(u) => Ok((fetch_url(u)?, None)),
    }
}

/// Adds or updates a dependency (`path`, `git+...`, or `https://...`) in `rift.json`,
/// copies its `.rift` files into `.rift/store/<sha256>/`, derives its signature authority,
/// and updates `rift.lock`.
pub fn add(project_dir: &Path, name: &str, source_arg: &str) -> Result<LockedPackage, String> {
    add_with_rev(project_dir, name, source_arg, None)
}

/// Like `add`, with an optional `--rev <commit|tag|branch>` for git dependencies.
pub fn add_with_rev(
    project_dir: &Path,
    name: &str,
    source_arg: &str,
    rev: Option<&str>,
) -> Result<LockedPackage, String> {
    let mut m = if project_dir.join(MANIFEST_FILE).exists() {
        read_manifest(project_dir)?
    } else {
        init(project_dir, None)?
    };
    let dep_src = DepSource::parse_arg(source_arg, rev);
    let (files, resolved_rev) = fetch_source(project_dir, &dep_src, None)?;
    let hash = hash_files(&files);
    let auth = derive_authority(&files);
    write_store_entry(project_dir, &hash, &files)?;

    m.dependencies.insert(name.to_string(), dep_src.clone());
    write_manifest(project_dir, &m)?;

    let mut lock = if project_dir.join(LOCK_FILE).exists() {
        read_lockfile(project_dir)?
    } else {
        Lockfile {
            version: 1,
            packages: Vec::new(),
        }
    };
    let entry = LockedPackage {
        name: name.to_string(),
        source: dep_src.canonical_source(),
        rev: resolved_rev,
        hash,
        files: files.len(),
        effects: auth.effects,
        extern_c: auth.extern_c,
    };
    lock.packages.retain(|p| p.name != name);
    lock.packages.push(entry.clone());
    write_lockfile(project_dir, &lock)?;
    Ok(entry)
}

/// Synchronizes `.rift/store/` with `rift.lock` (or builds `rift.lock` from `rift.json`
/// if no lockfile exists yet), verifying every pinned content hash.
pub fn sync(project_dir: &Path) -> Result<Lockfile, String> {
    let lock_path = project_dir.join(LOCK_FILE);
    if lock_path.exists() {
        let lock = read_lockfile(project_dir)?;
        for pkg in &lock.packages {
            let hex = hex_of_hash(&pkg.hash)?;
            let store_dir = store_root(project_dir).join(hex);
            if store_dir.exists() {
                let stored = read_package_dir(&store_dir)?;
                let actual = hash_files(&stored);
                if actual != pkg.hash {
                    return Err(format!(
                        "content-hash mismatch for locked package `{}` in `{}`: expected {}, found {}",
                        pkg.name,
                        store_dir.display(),
                        pkg.hash,
                        actual
                    ));
                }
            } else {
                let dep_src = DepSource::parse_arg(&pkg.source, None);
                let (files, _) = fetch_source(project_dir, &dep_src, pkg.rev.as_deref())?;
                let actual = hash_files(&files);
                if actual != pkg.hash {
                    return Err(format!(
                        "source for `{}` at `{}` changed ({actual}) and does not match pinned hash {}; run `rift pkg upgrade {}` to review authority diff",
                        pkg.name, pkg.source, pkg.hash, pkg.name
                    ));
                }
                write_store_entry(project_dir, &pkg.hash, &files)?;
            }
        }
        return Ok(lock);
    }

    let manifest = read_manifest(project_dir)?;
    let mut packages = Vec::new();
    for (name, dep_src) in &manifest.dependencies {
        let (files, resolved_rev) = fetch_source(project_dir, dep_src, None)?;
        let hash = hash_files(&files);
        let auth = derive_authority(&files);
        write_store_entry(project_dir, &hash, &files)?;
        packages.push(LockedPackage {
            name: name.clone(),
            source: dep_src.canonical_source(),
            rev: resolved_rev,
            hash,
            files: files.len(),
            effects: auth.effects,
            extern_c: auth.extern_c,
        });
    }
    let lock = Lockfile {
        version: 1,
        packages,
    };
    write_lockfile(project_dir, &lock)?;
    Ok(lock)
}

/// Audits every locked package in `.rift/store/`, verifying its content hash and deriving
/// its live authority directly from its Rift signatures.
pub fn audit(project_dir: &Path) -> Result<Vec<(LockedPackage, Authority)>, String> {
    let lock = sync(project_dir)?;
    let mut rows = Vec::with_capacity(lock.packages.len());
    for pkg in lock.packages {
        let hex = hex_of_hash(&pkg.hash)?;
        let files = read_package_dir(&store_root(project_dir).join(hex))?;
        let auth = derive_authority(&files);
        rows.push((pkg, auth));
    }
    Ok(rows)
}

/// Re-hashes dependencies from their sources, computes signature-derived authority diffs
/// against `rift.lock`, and blocks any authority escalation unless `allow_new_authority`
/// is true.
pub fn upgrade(
    project_dir: &Path,
    only_name: Option<&str>,
    allow_new_authority: bool,
) -> Result<UpgradeReport, String> {
    upgrade_with_options(project_dir, only_name, allow_new_authority, false)
}

/// Like [`upgrade`], with optional `dry_run` preview (computes hashes and authority diffs
/// without modifying `.rift/store/` or `rift.lock`).
pub fn upgrade_with_options(
    project_dir: &Path,
    only_name: Option<&str>,
    allow_new_authority: bool,
    dry_run: bool,
) -> Result<UpgradeReport, String> {
    let manifest = read_manifest(project_dir)?;
    let mut lock = if project_dir.join(LOCK_FILE).exists() {
        read_lockfile(project_dir)?
    } else {
        Lockfile {
            version: 1,
            packages: Vec::new(),
        }
    };

    let mut entries = Vec::new();
    let mut staged: Vec<(LockedPackage, Vec<(String, String)>)> = Vec::new();
    let mut any_blocked = false;

    for (name, dep_src) in &manifest.dependencies {
        if only_name.is_some_and(|want| want != name) {
            continue;
        }
        let (files, resolved_rev) = fetch_source(project_dir, dep_src, None)?;
        let new_hash = hash_files(&files);
        let new_auth = derive_authority(&files);
        let old = lock.packages.iter().find(|p| p.name == *name);
        let (old_hash, old_rev, old_eff, old_ext) = match old {
            Some(o) => (
                o.hash.clone(),
                o.rev.as_deref(),
                o.effects.as_slice(),
                o.extern_c.as_slice(),
            ),
            None => (String::new(), None, &[][..], &[][..]),
        };
        let changed = old_hash != new_hash || old_rev != resolved_rev.as_deref();
        let diff = diff_authority(old_eff, old_ext, &new_auth);
        let blocked = changed && diff.escalates() && !allow_new_authority;
        if blocked {
            any_blocked = true;
        }
        entries.push(UpgradeEntry {
            name: name.clone(),
            old_hash,
            new_hash: new_hash.clone(),
            changed,
            diff,
            blocked,
            functions: new_auth.functions,
        });
        if changed && !blocked {
            staged.push((
                LockedPackage {
                    name: name.clone(),
                    source: dep_src.canonical_source(),
                    rev: resolved_rev,
                    hash: new_hash,
                    files: files.len(),
                    effects: new_auth.effects,
                    extern_c: new_auth.extern_c,
                },
                files,
            ));
        }
    }

    if let Some(want) = only_name
        && entries.is_empty()
    {
        return Err(format!("no dependency named `{want}` in `{MANIFEST_FILE}`"));
    }

    if any_blocked || dry_run {
        return Ok(UpgradeReport {
            entries,
            committed: false,
        });
    }

    for (pkg, files) in staged {
        write_store_entry(project_dir, &pkg.hash, &files)?;
        lock.packages.retain(|p| p.name != pkg.name);
        lock.packages.push(pkg);
    }
    write_lockfile(project_dir, &lock)?;
    Ok(UpgradeReport {
        entries,
        committed: true,
    })
}

/// Lists all declared and/or locked packages in `project_dir` along with their pinned
/// hashes, store presence, and signature-derived authority.
pub fn list(project_dir: &Path) -> Result<Vec<PackageListing>, String> {
    let manifest = if project_dir.join(MANIFEST_FILE).exists() {
        Some(read_manifest(project_dir)?)
    } else {
        None
    };
    let lock = if project_dir.join(LOCK_FILE).exists() {
        Some(read_lockfile(project_dir)?)
    } else {
        None
    };

    let mut locked_by_name: BTreeMap<String, LockedPackage> = BTreeMap::new();
    if let Some(l) = lock {
        for p in l.packages {
            locked_by_name.insert(p.name.clone(), p);
        }
    }

    let mut names: BTreeSet<String> = locked_by_name.keys().cloned().collect();
    if let Some(m) = &manifest {
        names.extend(m.dependencies.keys().cloned());
    }

    let mut out = Vec::with_capacity(names.len());
    for name in names {
        if let Some(p) = locked_by_name.get(&name) {
            let stored = hex_of_hash(&p.hash)
                .map(|hex| store_root(project_dir).join(hex).is_dir())
                .unwrap_or(false);
            out.push(PackageListing {
                name,
                source: p.source.clone(),
                rev: p.rev.clone(),
                hash: Some(p.hash.clone()),
                files: p.files,
                stored,
                effects: p.effects.clone(),
                extern_c: p.extern_c.clone(),
            });
        } else if let Some(src) = manifest.as_ref().and_then(|m| m.dependencies.get(&name)) {
            out.push(PackageListing {
                name,
                source: src.canonical_source(),
                rev: None,
                hash: None,
                files: 0,
                stored: false,
                effects: Vec::new(),
                extern_c: Vec::new(),
            });
        }
    }
    Ok(out)
}

/// Removes dependency `name` from `rift.json` and `rift.lock`, optionally running [`gc`]
/// to prune unreferenced `.rift/store/` entries immediately.
pub fn remove(project_dir: &Path, name: &str, run_gc: bool) -> Result<RemoveReport, String> {
    let manifest_path = project_dir.join(MANIFEST_FILE);
    let lock_path = project_dir.join(LOCK_FILE);

    let mut found = false;
    if manifest_path.exists() {
        let mut m = read_manifest(project_dir)?;
        if m.dependencies.remove(name).is_some() {
            found = true;
            write_manifest(project_dir, &m)?;
        }
    }

    let mut removed_hash = None;
    if lock_path.exists() {
        let mut lock = read_lockfile(project_dir)?;
        if let Some(pos) = lock.packages.iter().position(|p| p.name == name) {
            removed_hash = Some(lock.packages.remove(pos).hash);
            found = true;
            write_lockfile(project_dir, &lock)?;
        }
    }

    if !found {
        return Err(format!(
            "no dependency named `{name}` in `{MANIFEST_FILE}` or `{LOCK_FILE}`"
        ));
    }

    let gc_removed = if run_gc { gc(project_dir)? } else { Vec::new() };
    Ok(RemoveReport {
        name: name.to_string(),
        removed_hash,
        gc_removed,
    })
}

/// Removes unreferenced `.rift/store/<sha256>/` directories no longer pinned in `rift.lock`.
pub fn gc(project_dir: &Path) -> Result<Vec<String>, String> {
    let keep: BTreeSet<String> = if project_dir.join(LOCK_FILE).exists() {
        let lock = read_lockfile(project_dir)?;
        lock.packages
            .iter()
            .filter_map(|p| hex_of_hash(&p.hash).ok().map(str::to_string))
            .collect()
    } else {
        BTreeSet::new()
    };
    let root = store_root(project_dir);
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut removed = Vec::new();
    for entry in fs::read_dir(&root).map_err(|e| format!("cannot read store: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !keep.contains(&name) {
            let p = entry.path();
            if p.is_dir() {
                fs::remove_dir_all(&p)
                    .map_err(|e| format!("cannot remove `{}`: {e}", p.display()))?;
                removed.push(format!("sha256:{name}"));
            }
        }
    }
    removed.sort();
    Ok(removed)
}

/// Loads and hash-verifies all `.rift` files for locked packages in `project_dir`,
/// returning `(display_path, relative_path, text)` tuples for `rift check/run/build`.
pub fn load_locked_sources(project_dir: &Path) -> Result<Vec<(String, String, String)>, String> {
    if !project_dir.join(LOCK_FILE).exists() {
        return Ok(Vec::new());
    }
    let lock = read_lockfile(project_dir)?;
    let mut out = Vec::new();
    for pkg in &lock.packages {
        let hex = hex_of_hash(&pkg.hash)?;
        let store_dir = store_root(project_dir).join(hex);
        if !store_dir.is_dir() {
            return Err(format!(
                "locked package `{}` ({}) is missing from `.rift/store/`; run `rift pkg sync`",
                pkg.name, pkg.hash
            ));
        }
        let files = read_package_dir(&store_dir)?;
        let actual = hash_files(&files);
        if actual != pkg.hash {
            return Err(format!(
                "content-hash verification failed for `{}` in `.rift/store/{hex}`: expected {}, found {}",
                pkg.name, pkg.hash, actual
            ));
        }
        for (rel, text) in files {
            let disp = format!(".rift/store/{hex}/{rel}");
            let rel_key = format!("pkg/{}/{rel}", pkg.name);
            out.push((disp, rel_key, text));
        }
    }
    Ok(out)
}
