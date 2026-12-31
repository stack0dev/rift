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

use crate::check::Iface;
use crate::ed25519;
use crate::json::{self, Json};
use crate::par::default_threads;
use crate::store::Workspace;

pub const MANIFEST_FILE: &str = "rift.json";
pub const LOCK_FILE: &str = "rift.lock";
pub const SIG_FILE: &str = "rift.sig";
pub const KEY_FILE: &str = "rift-signing.key";
pub const PUB_FILE: &str = "rift-signing.pub";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageSignature {
    pub hash: String,
    pub public_key: String,
    pub signature: String,
}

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

    /// Whether the source is on this machine: a directory, a `file://` URL, or a path that
    /// Git reads as a local repository. As in Git, `host:path` is an SSH address when no
    /// slash comes before the colon. On Windows one letter there is a drive.
    fn is_local(&self) -> bool {
        match self {
            DepSource::Path(_) => true,
            DepSource::Url(url) => is_file_url(url),
            DepSource::Git { url, .. } => {
                if url.contains("://") {
                    return is_file_url(url);
                }
                let Some((host, _)) = url.split_once(':') else {
                    return true;
                };
                let drive = cfg!(windows) && host.len() == 1;
                drive || host.contains('/')
            }
        }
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
    /// Optional pinned Ed25519 public key (64 hex chars) per dependency name.
    pub keys: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockedPackage {
    pub name: String,
    pub source: String,
    pub rev: Option<String>,
    pub hash: String,
    pub files: usize,
    pub direct: bool,
    pub public_key: Option<String>,
    pub signature: Option<String>,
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
    pub direct: bool,
    pub public_key: Option<String>,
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

/// Pure-Rust streaming SHA-256 (FIPS 180-4) so Rift keeps its single-dependency (`libc`) rule.
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    pub(crate) const INITIAL_STATE: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    pub(crate) const ROUND_CONSTANTS: [u32; 64] = [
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

    pub fn new() -> Self {
        Self {
            h: Self::INITIAL_STATE,
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(h: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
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
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for (&k, &wi) in Self::ROUND_CONSTANTS.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(wi);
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

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.h, &block);
                self.buf_len = 0;
            }
        }
        let (chunks, rem) = data.as_chunks::<64>();
        for chunk in chunks {
            Self::compress(&mut self.h, chunk);
        }
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            Self::compress(&mut self.h, &block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.h, &block);

        let mut out = [0u8; 32];
        for (i, word) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

/// Pure-Rust SHA-256 (FIPS 180-4) returning the 32-byte digest.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

/// Pure-Rust HMAC-SHA256 (RFC 2104) returning the 32-byte MAC.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        k_block[..32].copy_from_slice(&sha256(key));
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for i in 0..64 {
        ipad[i] = k_block[i] ^ 0x36;
        opad[i] = k_block[i] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_digest);
    outer.finalize()
}

/// Pure-Rust SHA-256 (FIPS 180-4) formatted as 64 lower-case hex digits.
pub fn sha256_hex(data: &[u8]) -> String {
    hex_of_digest(&sha256(data))
}

/// `digest` as 64 lower-case hex digits.
pub fn hex_of_digest(digest: &[u8; 32]) -> String {
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

/// The digest that `hex_of_digest` wrote as `hex`, or `None` for any other text.
pub fn digest_of_hex(hex: &str) -> Option<[u8; 32]> {
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let digits: &[u8; 64] = hex.as_bytes().try_into().ok()?;
    let mut digest = [0; 32];
    for (byte, pair) in digest.iter_mut().zip(digits.as_chunks::<2>().0) {
        let [high, low] = *pair;
        *byte = nibble(high)? << 4 | nibble(low)?;
    }
    Some(digest)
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
        if ws.headers[id].is_none() || ws.is_builtin_def(id as u32) {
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

/// Shared global content-addressed store (`$RIFT_STORE_DIR` if set, otherwise `~/.rift/store`).
pub fn global_store_root() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("RIFT_STORE_DIR")
        && !custom.is_empty()
    {
        return Some(PathBuf::from(custom));
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".rift").join("store"))
}

fn write_store_at(root: &Path, hash: &str, files: &[(String, String)]) -> Result<PathBuf, String> {
    let hex = hex_of_hash(hash)?;
    let entry_dir = root.join(hex);
    if entry_dir.exists() {
        // Verify existing content-addressed entry is intact.
        if let Ok(existing) = read_package_dir(&entry_dir)
            && hash_files(&existing) == hash
        {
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

/// Copies a package's `.rift` files into `.rift/store/<sha256>/` and best-effort mirrors
/// them into the shared global store (`~/.rift/store/<sha256>/`).
fn write_store_entry(
    project_dir: &Path,
    hash: &str,
    files: &[(String, String)],
) -> Result<PathBuf, String> {
    let entry_dir = write_store_at(&store_root(project_dir), hash, files)?;
    if let Some(global) = global_store_root() {
        let _ = write_store_at(&global, hash, files);
    }
    Ok(entry_dir)
}

/// Attempts to read and hash-verify a package from the shared global cache (`~/.rift/store/`).
fn read_from_global_store(hash: &str) -> Option<Vec<(String, String)>> {
    let hex = hex_of_hash(hash).ok()?;
    let global = global_store_root()?;
    let entry_dir = global.join(hex);
    if !entry_dir.is_dir() {
        return None;
    }
    let files = read_package_dir(&entry_dir).ok()?;
    if hash_files(&files) == hash {
        Some(files)
    } else {
        None
    }
}

/// Verifies every entry in the shared global cache and removes any corrupt or non-matching
/// directories, returning `(kept_count, removed_entries)`.
pub fn gc_global() -> Result<(usize, Vec<String>), String> {
    let Some(root) = global_store_root() else {
        return Ok((0, Vec::new()));
    };
    if !root.exists() {
        return Ok((0, Vec::new()));
    }
    let mut kept = 0usize;
    let mut removed = Vec::new();
    for entry in fs::read_dir(&root).map_err(|e| format!("cannot read global store: {e}"))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let expected = format!("sha256:{name}");
        let valid = hex_of_hash(&expected).is_ok()
            && read_package_dir(&p).is_ok_and(|f| hash_files(&f) == expected);
        if valid {
            kept += 1;
        } else {
            fs::remove_dir_all(&p).map_err(|e| format!("cannot remove `{}`: {e}", p.display()))?;
            removed.push(expected);
        }
    }
    removed.sort();
    Ok((kept, removed))
}

fn sig_message(hash: &str) -> Vec<u8> {
    format!("rift-pkg-sig-v1:{hash}").into_bytes()
}

/// Resolves a CLI `--key` argument (either a 64-hex-char public key or a path to a `.pub`
/// file containing one) into a canonical lowercase 64-char hex public key.
pub fn resolve_public_key(arg: &str) -> Result<String, String> {
    let trimmed = arg.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bytes: [u8; 32] = ed25519::from_hex(trimmed)?;
        return Ok(ed25519::to_hex(&bytes));
    }
    let path = Path::new(trimmed);
    let raw =
        fs::read_to_string(path).map_err(|e| format!("cannot read public key `{trimmed}`: {e}"))?;
    let bytes: [u8; 32] = ed25519::from_hex(raw.trim())
        .map_err(|e| format!("invalid public key in `{trimmed}`: {e}"))?;
    Ok(ed25519::to_hex(&bytes))
}

/// Generates a fresh Ed25519 signing keypair (`rift-signing.key` and `rift-signing.pub`)
/// inside `out_dir`, returning `(key_path, pub_path, public_key_hex)`.
pub fn keygen(out_dir: &Path) -> Result<(PathBuf, PathBuf, String), String> {
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("cannot create `{}`: {e}", out_dir.display()))?;
    let key_path = out_dir.join(KEY_FILE);
    let pub_path = out_dir.join(PUB_FILE);
    if key_path.exists() || pub_path.exists() {
        return Err(format!(
            "signing key files already exist in `{}`",
            out_dir.display()
        ));
    }
    let seed = ed25519::generate_seed()?;
    let pk = ed25519::public_key(&seed);
    let seed_hex = format!("{}\n", ed25519::to_hex(&seed));
    let pk_hex = ed25519::to_hex(&pk);
    fs::write(&key_path, seed_hex)
        .map_err(|e| format!("cannot write `{}`: {e}", key_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
    }
    fs::write(&pub_path, format!("{pk_hex}\n"))
        .map_err(|e| format!("cannot write `{}`: {e}", pub_path.display()))?;
    Ok((key_path, pub_path, pk_hex))
}

fn parse_sig_json(raw: &str, label: &str) -> Result<PackageSignature, String> {
    let j = json::parse(raw).map_err(|e| format!("invalid `{label}`: {e}"))?;
    let Json::Object(fields) = j else {
        return Err(format!("`{label}` must be a JSON object"));
    };
    let mut hash = String::new();
    let mut public_key = String::new();
    let mut signature = String::new();
    for (k, v) in fields {
        let Json::Str(s) = v else {
            return Err(format!("`{label}`: `{k}` must be a string"));
        };
        match k.as_str() {
            "hash" => hash = s,
            "public_key" => public_key = s,
            "signature" => signature = s,
            other => return Err(format!("`{label}`: unknown field `{other}`")),
        }
    }
    hex_of_hash(&hash)?;
    let pk: [u8; 32] =
        ed25519::from_hex(&public_key).map_err(|e| format!("`{label}`: bad `public_key`: {e}"))?;
    let sig: [u8; 64] =
        ed25519::from_hex(&signature).map_err(|e| format!("`{label}`: bad `signature`: {e}"))?;
    Ok(PackageSignature {
        hash,
        public_key: ed25519::to_hex(&pk),
        signature: ed25519::to_hex(&sig),
    })
}

fn read_sig_if_present(dir: &Path) -> Result<Option<PackageSignature>, String> {
    let path = dir.join(SIG_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let raw =
        fs::read_to_string(&path).map_err(|e| format!("cannot read `{}`: {e}", path.display()))?;
    Ok(Some(parse_sig_json(&raw, &path.display().to_string())?))
}

/// Signs the canonical `.rift` content hash of `pkg_dir` using the Ed25519 seed in
/// `key_file`, writing `<pkg_dir>/rift.sig`.
pub fn sign_package(pkg_dir: &Path, key_file: &Path) -> Result<PackageSignature, String> {
    let files = read_package_dir(pkg_dir)?;
    let hash = hash_files(&files);
    let raw_key = fs::read_to_string(key_file)
        .map_err(|e| format!("cannot read signing key `{}`: {e}", key_file.display()))?;
    let seed: [u8; 32] = ed25519::from_hex(raw_key.trim())
        .map_err(|e| format!("invalid signing key `{}`: {e}", key_file.display()))?;
    let pk = ed25519::public_key(&seed);
    let sig = ed25519::sign(&seed, &sig_message(&hash));
    let ps = PackageSignature {
        hash,
        public_key: ed25519::to_hex(&pk),
        signature: ed25519::to_hex(&sig),
    };
    let obj = Json::Object(vec![
        ("hash".into(), Json::Str(ps.hash.clone())),
        ("public_key".into(), Json::Str(ps.public_key.clone())),
        ("signature".into(), Json::Str(ps.signature.clone())),
    ]);
    let mut out = format_json(&obj, 0);
    out.push('\n');
    let sig_path = pkg_dir.join(SIG_FILE);
    fs::write(&sig_path, out).map_err(|e| format!("cannot write `{}`: {e}", sig_path.display()))?;
    Ok(ps)
}

fn verify_sig_against(
    pkg_name: &str,
    actual_hash: &str,
    sig: Option<&PackageSignature>,
    expected_pub_key: Option<&str>,
) -> Result<Option<PackageSignature>, String> {
    let Some(s) = sig else {
        if let Some(want_pk) = expected_pub_key {
            return Err(format!(
                "package `{pkg_name}` is missing `{SIG_FILE}` required by pinned public key `{want_pk}`"
            ));
        }
        return Ok(None);
    };
    if s.hash != actual_hash {
        return Err(format!(
            "signature hash mismatch for `{pkg_name}`: `{SIG_FILE}` signs {}, but package contents hash to {actual_hash}",
            s.hash
        ));
    }
    if let Some(want_pk) = expected_pub_key
        && s.public_key != want_pk
    {
        return Err(format!(
            "signature key mismatch for `{pkg_name}`: expected public key `{want_pk}`, found `{}`",
            s.public_key
        ));
    }
    let pk: [u8; 32] = ed25519::from_hex(&s.public_key)?;
    let sig_bytes: [u8; 64] = ed25519::from_hex(&s.signature)?;
    if !ed25519::verify(&pk, &sig_message(actual_hash), &sig_bytes) {
        return Err(format!(
            "Ed25519 signature verification failed for package `{pkg_name}`"
        ));
    }
    Ok(Some(s.clone()))
}

/// Verifies `<pkg_dir>/rift.sig` against the current `.rift` files in `pkg_dir`, and
/// optionally checks that the signer matches `expected_pub_key` (hex or `.pub` file).
pub fn verify_package(
    pkg_dir: &Path,
    expected_pub_key: Option<&str>,
) -> Result<PackageSignature, String> {
    let files = read_package_dir(pkg_dir)?;
    let actual_hash = hash_files(&files);
    let sig = read_sig_if_present(pkg_dir)?
        .ok_or_else(|| format!("no `{SIG_FILE}` found in `{}`", pkg_dir.display()))?;
    let want = match expected_pub_key {
        Some(k) => Some(resolve_public_key(k)?),
        None => None,
    };
    verify_sig_against(
        &pkg_dir.display().to_string(),
        &actual_hash,
        Some(&sig),
        want.as_deref(),
    )?
    .ok_or_else(|| format!("missing signature in `{}`", pkg_dir.display()))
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
    let mut keys = BTreeMap::new();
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
                        let (dep_src, pub_key) = match dep_val {
                            Json::Object(df) => {
                                let mut path = None;
                                let mut git = None;
                                let mut reference = None;
                                let mut url = None;
                                let mut pk = None;
                                for (dk, dv) in df {
                                    match (dk.as_str(), dv) {
                                        ("path", Json::Str(s)) => path = Some(s),
                                        ("git", Json::Str(s)) => git = Some(s),
                                        ("ref" | "rev", Json::Str(s)) => reference = Some(s),
                                        ("url", Json::Str(s)) => url = Some(s),
                                        ("public_key", Json::Str(s)) => {
                                            let bytes: [u8; 32] = ed25519::from_hex(&s).map_err(|e| {
                                                format!(
                                                    "`{MANIFEST_FILE}`: invalid `public_key` for `{dep_name}`: {e}"
                                                )
                                            })?;
                                            pk = Some(ed25519::to_hex(&bytes));
                                        }
                                        _ => {
                                            return Err(format!(
                                                "`{MANIFEST_FILE}`: invalid field `{dk}` for dependency `{dep_name}`"
                                            ));
                                        }
                                    }
                                }
                                let src = if let Some(p) = path {
                                    DepSource::Path(p)
                                } else if let Some(g) = git {
                                    DepSource::Git { url: g, reference }
                                } else if let Some(u) = url {
                                    DepSource::Url(u)
                                } else {
                                    return Err(format!(
                                        "`{MANIFEST_FILE}`: dependency `{dep_name}` must specify `path`, `git`, or `url`"
                                    ));
                                };
                                (src, pk)
                            }
                            Json::Str(s) => (DepSource::parse_arg(&s, None), None),
                            _ => {
                                return Err(format!(
                                    "`{MANIFEST_FILE}`: invalid dependency entry for `{dep_name}`"
                                ));
                            }
                        };
                        if let Some(pk) = pub_key {
                            keys.insert(dep_name.clone(), pk);
                        }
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
        keys,
    })
}

pub fn write_manifest(project_dir: &Path, m: &Manifest) -> Result<(), String> {
    let deps_json = Json::Object(
        m.dependencies
            .iter()
            .map(|(k, src)| {
                let mut fields = match src {
                    DepSource::Path(p) => vec![("path".into(), Json::Str(p.clone()))],
                    DepSource::Git { url, reference } => {
                        let mut f = vec![("git".into(), Json::Str(url.clone()))];
                        if let Some(r) = reference {
                            f.push(("ref".into(), Json::Str(r.clone())));
                        }
                        f
                    }
                    DepSource::Url(u) => vec![("url".into(), Json::Str(u.clone()))],
                };
                if let Some(pk) = m.keys.get(k) {
                    fields.push(("public_key".into(), Json::Str(pk.clone())));
                }
                (k.clone(), Json::Object(fields))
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
    let mut direct = true;
    let mut public_key = None;
    let mut signature = None;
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
            "direct" => match v {
                Json::Bool(b) => direct = b,
                _ => return Err(format!("`{LOCK_FILE}`: `direct` must be a boolean")),
            },
            "public_key" => public_key = Some(expect_str(v, "public_key")?),
            "signature" => signature = Some(expect_str(v, "signature")?),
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
        direct,
        public_key,
        signature,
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
                if !p.direct {
                    fields.push(("direct".into(), Json::Bool(false)));
                }
                if let Some(pk) = p.public_key {
                    fields.push(("public_key".into(), Json::Str(pk)));
                }
                if let Some(sig) = p.signature {
                    fields.push(("signature".into(), Json::Str(sig)));
                }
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
        keys: BTreeMap::new(),
    };
    write_manifest(project_dir, &m)?;
    Ok(m)
}

/// A directory for one download, removed on drop. The temporary directory can be shared
/// with other users, so the name is random, only this user can open the directory, and
/// creation fails when the path exists.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self, String> {
        let mut name = [0u8; 16];
        ed25519::fill_random_bytes(&mut name)?;
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", ed25519::to_hex(&name)));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(&dir)
            .map_err(|e| format!("cannot create temporary directory `{}`: {e}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The transports Git may use for a package. The list leaves out `ext::`, which runs a
/// command, and every other remote helper. It replaces the user's `protocol.*` settings.
const GIT_PROTOCOLS: &str = "https:http:ssh:git:file";

fn is_file_url(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
}

/// Refuses a manifest or lockfile value that `git` or `curl` could read as an option.
/// `git fetch` accepts options after its positional arguments, and `--upload-pack` runs a
/// command.
fn check_fetch_arg(what: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || value.starts_with('-') || value.contains(char::is_control) {
        return Err(format!("invalid package {what} {value:?}"));
    }
    Ok(())
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .args(args)
        .env("GIT_ALLOW_PROTOCOL", GIT_PROTOCOLS)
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

struct FetchedPkg {
    files: Vec<(String, String)>,
    rev: Option<String>,
    sig: Option<PackageSignature>,
    sub_deps: Vec<(String, DepSource, Option<String>)>,
}

fn read_sub_deps(pkg_dir: &Path) -> Result<Vec<(String, DepSource, Option<String>)>, String> {
    if !pkg_dir.join(MANIFEST_FILE).is_file() {
        return Ok(Vec::new());
    }
    let m = read_manifest(pkg_dir)?;
    let mut out = Vec::with_capacity(m.dependencies.len());
    for (dep_name, dep_src) in m.dependencies {
        let resolved_src = match dep_src {
            DepSource::Path(p) => {
                let joined = resolve_dep_path(pkg_dir, &p);
                let canon = fs::canonicalize(&joined).unwrap_or(joined);
                DepSource::Path(canon.to_string_lossy().into_owned())
            }
            other => other,
        };
        let pk = m.keys.get(&dep_name).cloned();
        out.push((dep_name, resolved_src, pk));
    }
    Ok(out)
}

fn fetch_git(
    url: &str,
    reference: Option<&str>,
    pinned_rev: Option<&str>,
) -> Result<FetchedPkg, String> {
    let target = pinned_rev.or(reference).unwrap_or("HEAD");
    check_fetch_arg("Git URL", url)?;
    check_fetch_arg("Git revision", target)?;
    let tmp = TempDirGuard::new("rift-pkg-git")?;
    run_git(&tmp.0, &["init", "-q"])?;
    run_git(&tmp.0, &["remote", "add", "--", "origin", url])?;
    let shallow = ["fetch", "-q", "--depth", "1", "--", "origin", target];
    if run_git(&tmp.0, &shallow).is_err() {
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
    let sig = read_sig_if_present(&tmp.0)?;
    let sub_deps = read_sub_deps(&tmp.0)?;
    Ok(FetchedPkg {
        files,
        rev: Some(rev),
        sig,
        sub_deps,
    })
}

fn fetch_url(url: &str) -> Result<FetchedPkg, String> {
    check_fetch_arg("URL", url)?;
    let tmp = TempDirGuard::new("rift-pkg-url")?;
    let clean = url.split('?').next().unwrap_or(url);
    let fname = clean.rsplit('/').next().unwrap_or("package");
    if fname.is_empty() || fname == "." || fname == ".." || fname.contains('\\') {
        return Err(format!("invalid package URL filename in `{url}`"));
    }
    let downloaded = tmp.0.join(fname);
    let out = Command::new("curl")
        .args(["-fsSL", "--globoff", "--max-time", "60"])
        .args(["--proto", "=https,http,file"])
        .args(["--proto-redir", "=https,http", "-o"])
        .arg(&downloaded)
        .arg("--url")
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
        return Ok(FetchedPkg {
            files: vec![(fname.to_string(), text)],
            rev: None,
            sig: None,
            sub_deps: Vec::new(),
        });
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
    let files = read_package_dir(&extract_dir)?;
    let sig = read_sig_if_present(&extract_dir)?;
    let sub_deps = read_sub_deps(&extract_dir)?;
    Ok(FetchedPkg {
        files,
        rev: None,
        sig,
        sub_deps,
    })
}

fn fetch_source(
    project_dir: &Path,
    src: &DepSource,
    pinned_rev: Option<&str>,
) -> Result<FetchedPkg, String> {
    match src {
        DepSource::Path(p) => {
            let abs = resolve_dep_path(project_dir, p);
            let files = read_package_dir(&abs)?;
            let sig = read_sig_if_present(&abs)?;
            let sub_deps = read_sub_deps(&abs)?;
            Ok(FetchedPkg {
                files,
                rev: None,
                sig,
                sub_deps,
            })
        }
        DepSource::Git { url, reference } => fetch_git(url, reference.as_deref(), pinned_rev),
        DepSource::Url(u) => fetch_url(u),
    }
}

struct ResolvedPkg {
    locked: LockedPackage,
    files: Vec<(String, String)>,
    auth: Authority,
}

#[allow(clippy::too_many_arguments)]
fn resolve_dep_recursive(
    project_dir: &Path,
    name: &str,
    src: &DepSource,
    expected_pub_key: Option<&str>,
    direct: bool,
    visiting: &mut BTreeSet<String>,
    resolved: &mut BTreeMap<String, ResolvedPkg>,
) -> Result<(), String> {
    if !visiting.insert(name.to_string()) {
        return Err(format!("dependency cycle involving `{name}`"));
    }
    let fetched = fetch_source(project_dir, src, None)?;
    let hash = hash_files(&fetched.files);
    let verified_sig = verify_sig_against(name, &hash, fetched.sig.as_ref(), expected_pub_key)?;

    if let Some(existing) = resolved.get_mut(name) {
        if existing.locked.hash != hash {
            visiting.remove(name);
            return Err(format!(
                "dependency conflict for `{name}`: resolved to both {} and {hash}",
                existing.locked.hash
            ));
        }
        if direct {
            existing.locked.direct = true;
        }
        if let Some(s) = verified_sig {
            existing.locked.public_key = Some(s.public_key);
            existing.locked.signature = Some(s.signature);
        }
        visiting.remove(name);
        return Ok(());
    }

    let auth = derive_authority(&fetched.files);
    let locked = LockedPackage {
        name: name.to_string(),
        source: src.canonical_source(),
        rev: fetched.rev,
        hash,
        files: fetched.files.len(),
        direct,
        public_key: verified_sig.as_ref().map(|s| s.public_key.clone()),
        signature: verified_sig.as_ref().map(|s| s.signature.clone()),
        effects: auth.effects.clone(),
        extern_c: auth.extern_c.clone(),
    };
    resolved.insert(
        name.to_string(),
        ResolvedPkg {
            locked,
            files: fetched.files,
            auth,
        },
    );

    for (sub_name, sub_src, sub_pk) in &fetched.sub_deps {
        if sub_src.is_local() && !src.is_local() {
            return Err(format!(
                "package `{name}` is remote and cannot use the local source `{}` for `{sub_name}`",
                sub_src.canonical_source()
            ));
        }
        resolve_dep_recursive(
            project_dir,
            sub_name,
            sub_src,
            sub_pk.as_deref(),
            false,
            visiting,
            resolved,
        )?;
    }

    visiting.remove(name);
    Ok(())
}

/// Adds or updates a dependency (`path`, `git+...`, or `https://...`) in `rift.json`,
/// resolves any transitive dependencies, verifies Ed25519 signatures if present or pinned,
/// copies `.rift` files into `.rift/store/<sha256>/` (and the global cache), and updates `rift.lock`.
pub fn add(project_dir: &Path, name: &str, source_arg: &str) -> Result<LockedPackage, String> {
    add_with_options(project_dir, name, source_arg, None, None)
}

/// Like `add`, with an optional `--rev <commit|tag|branch>` for git dependencies.
pub fn add_with_rev(
    project_dir: &Path,
    name: &str,
    source_arg: &str,
    rev: Option<&str>,
) -> Result<LockedPackage, String> {
    add_with_options(project_dir, name, source_arg, rev, None)
}

/// Like `add_with_rev`, with an optional `--key <hex|pub_file>` Ed25519 signer pin.
pub fn add_with_options(
    project_dir: &Path,
    name: &str,
    source_arg: &str,
    rev: Option<&str>,
    pub_key_arg: Option<&str>,
) -> Result<LockedPackage, String> {
    let mut m = if project_dir.join(MANIFEST_FILE).exists() {
        read_manifest(project_dir)?
    } else {
        init(project_dir, None)?
    };
    let dep_src = DepSource::parse_arg(source_arg, rev);
    let pinned_pk = match pub_key_arg {
        Some(arg) => Some(resolve_public_key(arg)?),
        None => m.keys.get(name).cloned(),
    };

    let mut visiting = BTreeSet::new();
    let mut resolved = BTreeMap::new();
    resolve_dep_recursive(
        project_dir,
        name,
        &dep_src,
        pinned_pk.as_deref(),
        true,
        &mut visiting,
        &mut resolved,
    )?;

    for rp in resolved.values() {
        write_store_entry(project_dir, &rp.locked.hash, &rp.files)?;
    }

    m.dependencies.insert(name.to_string(), dep_src);
    if let Some(pk) = pinned_pk {
        m.keys.insert(name.to_string(), pk);
    }
    write_manifest(project_dir, &m)?;

    let mut lock = if project_dir.join(LOCK_FILE).exists() {
        read_lockfile(project_dir)?
    } else {
        Lockfile {
            version: 1,
            packages: Vec::new(),
        }
    };
    for (dep_name, rp) in &resolved {
        let was_direct = lock
            .packages
            .iter()
            .find(|p| p.name == *dep_name)
            .is_some_and(|p| p.direct);
        let mut entry = rp.locked.clone();
        if was_direct {
            entry.direct = true;
        }
        lock.packages.retain(|p| p.name != *dep_name);
        lock.packages.push(entry);
    }
    write_lockfile(project_dir, &lock)?;
    Ok(resolved[name].locked.clone())
}

/// Synchronizes `.rift/store/` with `rift.lock` (or builds `rift.lock` from `rift.json`
/// if no lockfile exists yet), verifying every pinned content hash and Ed25519 signature
/// and restoring from the shared global cache (`~/.rift/store/`) before hitting network/git.
pub fn sync(project_dir: &Path) -> Result<Lockfile, String> {
    let lock_path = project_dir.join(LOCK_FILE);
    if lock_path.exists() {
        let lock = read_lockfile(project_dir)?;
        let manifest_keys = if project_dir.join(MANIFEST_FILE).exists() {
            read_manifest(project_dir)?.keys
        } else {
            BTreeMap::new()
        };
        for pkg in &lock.packages {
            // Verify locked Ed25519 signature if recorded or pinned in rift.json.
            let pinned_pk = manifest_keys
                .get(&pkg.name)
                .map(String::as_str)
                .or(pkg.public_key.as_deref());
            let locked_sig = match (&pkg.public_key, &pkg.signature) {
                (Some(pk), Some(sig)) => Some(PackageSignature {
                    hash: pkg.hash.clone(),
                    public_key: pk.clone(),
                    signature: sig.clone(),
                }),
                _ => None,
            };
            if pinned_pk.is_some() || locked_sig.is_some() {
                verify_sig_against(&pkg.name, &pkg.hash, locked_sig.as_ref(), pinned_pk)?;
            }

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
            } else if let Some(cached) = read_from_global_store(&pkg.hash) {
                // Instant offline hit from shared global cache (`~/.rift/store/`).
                write_store_at(&store_root(project_dir), &pkg.hash, &cached)?;
            } else {
                let dep_src = DepSource::parse_arg(&pkg.source, None);
                let fetched = fetch_source(project_dir, &dep_src, pkg.rev.as_deref())?;
                let actual = hash_files(&fetched.files);
                if actual != pkg.hash {
                    return Err(format!(
                        "source for `{}` at `{}` changed ({actual}) and does not match pinned hash {}; run `rift pkg upgrade {}` to review authority diff",
                        pkg.name, pkg.source, pkg.hash, pkg.name
                    ));
                }
                verify_sig_against(&pkg.name, &actual, fetched.sig.as_ref(), pinned_pk)?;
                write_store_entry(project_dir, &pkg.hash, &fetched.files)?;
            }
        }
        return Ok(lock);
    }

    let manifest = read_manifest(project_dir)?;
    let mut visiting = BTreeSet::new();
    let mut resolved = BTreeMap::new();
    for (name, dep_src) in &manifest.dependencies {
        resolve_dep_recursive(
            project_dir,
            name,
            dep_src,
            manifest.keys.get(name).map(String::as_str),
            true,
            &mut visiting,
            &mut resolved,
        )?;
    }
    let mut packages = Vec::with_capacity(resolved.len());
    for rp in resolved.into_values() {
        write_store_entry(project_dir, &rp.locked.hash, &rp.files)?;
        packages.push(rp.locked);
    }
    let lock = Lockfile {
        version: 1,
        packages,
    };
    write_lockfile(project_dir, &lock)?;
    Ok(lock)
}

/// Read-only dependency and authority audit result (never mutates disk).
#[derive(Clone, Debug, Default)]
pub struct DepAuditReport {
    pub manifest_present: bool,
    pub lockfile_present: bool,
    pub packages: Vec<(LockedPackage, Authority)>,
    pub issues: Vec<String>,
}

/// Read-only verification of `rift.json`, `rift.lock`, and `.rift/store/` content hashes
/// and signature-derived authorities. Never writes files or runs `sync`.
pub fn audit_readonly(project_dir: &Path) -> DepAuditReport {
    let manifest_present = project_dir.join(MANIFEST_FILE).exists();
    let lockfile_present = project_dir.join(LOCK_FILE).exists();
    let mut report = DepAuditReport {
        manifest_present,
        lockfile_present,
        packages: Vec::new(),
        issues: Vec::new(),
    };
    let manifest = if manifest_present {
        match read_manifest(project_dir) {
            Ok(m) => Some(m),
            Err(e) => {
                report.issues.push(e);
                None
            }
        }
    } else {
        None
    };
    let lock = if lockfile_present {
        match read_lockfile(project_dir) {
            Ok(l) => Some(l),
            Err(e) => {
                report.issues.push(e);
                None
            }
        }
    } else {
        None
    };
    if let Some(m) = &manifest
        && !m.dependencies.is_empty()
    {
        match &lock {
            None => report.issues.push(
                "rift.json declares dependencies, but rift.lock is missing (run `rift pkg sync`)"
                    .into(),
            ),
            Some(l) => {
                for (dep_name, dep_src) in &m.dependencies {
                    if !l.packages.iter().any(|p| p.name == *dep_name) {
                        report.issues.push(format!(
                            "dependency `{dep_name}` is declared in rift.json but missing from rift.lock (run `rift pkg add {dep_name} {}`)",
                            dep_src.canonical_source()
                        ));
                    }
                }
            }
        }
    }
    let manifest_keys = manifest.as_ref().map(|m| &m.keys);
    if let Some(l) = lock {
        let store = store_root(project_dir);
        for pkg in l.packages {
            let pinned_pk = manifest_keys
                .and_then(|keys| keys.get(&pkg.name))
                .map(String::as_str)
                .or(pkg.public_key.as_deref());
            let locked_sig = match (&pkg.public_key, &pkg.signature) {
                (Some(pk), Some(sig)) => Some(PackageSignature {
                    hash: pkg.hash.clone(),
                    public_key: pk.clone(),
                    signature: sig.clone(),
                }),
                _ => None,
            };
            if (pinned_pk.is_some() || locked_sig.is_some())
                && let Err(e) =
                    verify_sig_against(&pkg.name, &pkg.hash, locked_sig.as_ref(), pinned_pk)
            {
                report.issues.push(e);
            }
            let hex = match hex_of_hash(&pkg.hash) {
                Ok(h) => h,
                Err(e) => {
                    report
                        .issues
                        .push(format!("locked package `{}`: {e}", pkg.name));
                    continue;
                }
            };
            let pkg_dir = store.join(hex);
            if !pkg_dir.is_dir() {
                report.issues.push(format!(
                    "locked package `{}` ({}) is not materialized in .rift/store (run `rift pkg sync`)",
                    pkg.name, pkg.hash
                ));
                continue;
            }
            match read_package_dir(&pkg_dir) {
                Ok(files) => {
                    let actual_hash = hash_files(&files);
                    if actual_hash != pkg.hash {
                        report.issues.push(format!(
                            "locked package `{}` hash mismatch: lock has {}, store has {actual_hash}",
                            pkg.name, pkg.hash
                        ));
                    }
                    let auth = derive_authority(&files);
                    let diff = diff_authority(&pkg.effects, &pkg.extern_c, &auth);
                    if diff.escalates() {
                        report.issues.push(format!(
                            "locked package `{}` escalated authority beyond rift.lock (added effects: {:?}, added extern_c: {:?})",
                            pkg.name, diff.added_effects, diff.added_extern_c
                        ));
                    }
                    report.packages.push((pkg, auth));
                }
                Err(e) => report.issues.push(format!(
                    "cannot read locked package `{}` from .rift/store: {e}",
                    pkg.name
                )),
            }
        }
    }
    report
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

    if let Some(want) = only_name
        && !manifest.dependencies.contains_key(want)
    {
        return Err(format!("no dependency named `{want}` in `{MANIFEST_FILE}`"));
    }

    let mut visiting = BTreeSet::new();
    let mut resolved = BTreeMap::new();
    for (name, dep_src) in &manifest.dependencies {
        if only_name.is_some_and(|want| want != name) {
            continue;
        }
        resolve_dep_recursive(
            project_dir,
            name,
            dep_src,
            manifest.keys.get(name).map(String::as_str),
            true,
            &mut visiting,
            &mut resolved,
        )?;
    }

    let mut entries = Vec::new();
    let mut staged: Vec<(LockedPackage, Vec<(String, String)>)> = Vec::new();
    let mut any_blocked = false;

    for (name, rp) in resolved {
        let old = lock.packages.iter().find(|p| p.name == name);
        let (old_hash, old_rev, old_eff, old_ext) = match old {
            Some(o) => (
                o.hash.clone(),
                o.rev.as_deref(),
                o.effects.as_slice(),
                o.extern_c.as_slice(),
            ),
            None => (String::new(), None, &[][..], &[][..]),
        };
        let changed = old_hash != rp.locked.hash || old_rev != rp.locked.rev.as_deref();
        let diff = diff_authority(old_eff, old_ext, &rp.auth);
        let blocked = changed && diff.escalates() && !allow_new_authority;
        if blocked {
            any_blocked = true;
        }
        entries.push(UpgradeEntry {
            name: name.clone(),
            old_hash,
            new_hash: rp.locked.hash.clone(),
            changed,
            diff,
            blocked,
            functions: rp.auth.functions,
        });
        if changed && !blocked {
            staged.push((rp.locked, rp.files));
        }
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
                direct: p.direct,
                public_key: p.public_key.clone(),
                stored,
                effects: p.effects.clone(),
                extern_c: p.extern_c.clone(),
            });
        } else if let Some(src) = manifest.as_ref().and_then(|m| m.dependencies.get(&name)) {
            out.push(PackageListing {
                name: name.clone(),
                source: src.canonical_source(),
                rev: None,
                hash: None,
                files: 0,
                direct: true,
                public_key: manifest.as_ref().and_then(|m| m.keys.get(&name).cloned()),
                stored: false,
                effects: Vec::new(),
                extern_c: Vec::new(),
            });
        }
    }
    Ok(out)
}

/// Removes dependency `name` from `rift.json` and `rift.lock` (also pruning orphaned
/// transitive dependencies no longer needed by any remaining direct dependency),
/// optionally running [`gc`] to prune unreferenced `.rift/store/` entries immediately.
pub fn remove(project_dir: &Path, name: &str, run_gc: bool) -> Result<RemoveReport, String> {
    let manifest_path = project_dir.join(MANIFEST_FILE);
    let lock_path = project_dir.join(LOCK_FILE);

    let mut found = false;
    let mut remaining_manifest: Option<Manifest> = None;
    if manifest_path.exists() {
        let mut m = read_manifest(project_dir)?;
        if m.dependencies.remove(name).is_some() {
            m.keys.remove(name);
            found = true;
            write_manifest(project_dir, &m)?;
        }
        remaining_manifest = Some(m);
    }

    let mut removed_hash = None;
    if lock_path.exists() {
        let mut lock = read_lockfile(project_dir)?;
        if let Some(pos) = lock.packages.iter().position(|p| p.name == name) {
            removed_hash = Some(lock.packages.remove(pos).hash);
            found = true;
        }
        // Re-resolve remaining direct dependencies to prune any orphaned transitive deps.
        if let Some(m) = &remaining_manifest {
            let mut visiting = BTreeSet::new();
            let mut resolved = BTreeMap::new();
            let mut resolved_ok = true;
            for (dname, dsrc) in &m.dependencies {
                if resolve_dep_recursive(
                    project_dir,
                    dname,
                    dsrc,
                    m.keys.get(dname).map(String::as_str),
                    true,
                    &mut visiting,
                    &mut resolved,
                )
                .is_err()
                {
                    resolved_ok = false;
                    break;
                }
            }
            if resolved_ok {
                lock.packages.retain(|p| resolved.contains_key(&p.name));
            }
        }
        if found {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_on_this_machine_is_told_from_a_remote_one() {
        for local in [
            "../lib",
            "git+file:///srv/lib",
            "git+FILE:///srv/lib",
            "git+/srv/lib",
            "git+./a:b",
            "file:///srv/lib.tar.gz",
        ] {
            assert!(DepSource::parse_arg(local, None).is_local(), "{local}");
        }
        for remote in [
            "git+https://example.com/lib.git",
            "git+ssh://git@example.com/lib",
            "git+git@example.com:lib.git",
            "https://example.com/lib.tar.gz",
        ] {
            assert!(!DepSource::parse_arg(remote, None).is_local(), "{remote}");
        }
    }

    #[test]
    fn a_download_directory_has_a_new_name_and_is_removed_on_drop() {
        let a = TempDirGuard::new("rift-pkg-test").unwrap();
        let b = TempDirGuard::new("rift-pkg-test").unwrap();
        assert_ne!(a.0, b.0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&a.0).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let path = a.0.clone();
        drop(a);
        assert!(!path.exists());
        assert!(b.0.is_dir());
    }
}
