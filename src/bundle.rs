//! Self-contained Rift executable bundles (`rift build`).
//!
//! Appends a checked project bundle plus a 24-byte trailer (`[len: u64][fnv: u64][MAGIC]`)
//! to a copy of the `rift` binary. The resulting standalone executable needs no external
//! `.rift` files or `rift` installation, runs in `typed` native mode, passes its CLI
//! arguments to `program_args()`, and supports `RIFT_RECORD` / `RIFT_REPLAY`.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"RIFTBND1";
const TRAILER_LEN: u64 = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub entry: String,
    pub files: Vec<(String, String)>,
}

fn fnv64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn push_str(buf: &mut Vec<u8>, s: &str) -> Result<(), String> {
    let len: u32 = s
        .len()
        .try_into()
        .map_err(|_| "bundle entry exceeds 4 GiB".to_string())?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn read_str(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    if *pos + 4 > bytes.len() {
        return Err("truncated Rift bundle".into());
    }
    let len = u32::from_le_bytes(bytes[*pos..*pos + 4].try_into().unwrap()) as usize;
    *pos += 4;
    if *pos + len > bytes.len() {
        return Err("truncated Rift bundle string".into());
    }
    let s = std::str::from_utf8(&bytes[*pos..*pos + len])
        .map_err(|_| "invalid UTF-8 in Rift bundle".to_string())?
        .to_string();
    *pos += len;
    Ok(s)
}

pub fn encode(bundle: &Bundle) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    push_str(&mut out, &bundle.entry)?;
    let count: u32 = bundle
        .files
        .len()
        .try_into()
        .map_err(|_| "too many files in bundle".to_string())?;
    out.extend_from_slice(&count.to_le_bytes());
    for (path, text) in &bundle.files {
        push_str(&mut out, path)?;
        push_str(&mut out, text)?;
    }
    Ok(out)
}

pub fn decode(bytes: &[u8]) -> Result<Bundle, String> {
    let mut pos = 0;
    let entry = read_str(bytes, &mut pos)?;
    if pos + 4 > bytes.len() {
        return Err("truncated Rift bundle file count".into());
    }
    let count = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    let mut files = Vec::with_capacity(count);
    for _ in 0..count {
        let path = read_str(bytes, &mut pos)?;
        let text = read_str(bytes, &mut pos)?;
        files.push((path, text));
    }
    if pos != bytes.len() {
        return Err("trailing bytes in Rift bundle".into());
    }
    Ok(Bundle { entry, files })
}

/// Checks whether `exe_path` has an embedded Rift bundle at EOF.
/// Returns `Ok(None)` immediately (one 24-byte read) for an ordinary `rift` binary.
pub fn read_embedded(exe_path: &Path) -> Result<Option<Bundle>, String> {
    let mut f = File::open(exe_path)
        .map_err(|e| format!("cannot open executable {}: {e}", exe_path.display()))?;
    let total = f
        .metadata()
        .map_err(|e| format!("cannot stat executable {}: {e}", exe_path.display()))?
        .len();
    if total < TRAILER_LEN {
        return Ok(None);
    }
    f.seek(SeekFrom::End(-(TRAILER_LEN as i64)))
        .map_err(|e| format!("cannot seek executable: {e}"))?;
    let mut trailer = [0u8; 24];
    f.read_exact(&mut trailer)
        .map_err(|e| format!("cannot read executable trailer: {e}"))?;
    if &trailer[16..24] != MAGIC {
        return Ok(None);
    }
    let len = u64::from_le_bytes(trailer[0..8].try_into().unwrap());
    let want_hash = u64::from_le_bytes(trailer[8..16].try_into().unwrap());
    if len == 0 || len + TRAILER_LEN > total {
        return Err("embedded Rift bundle has an invalid length".into());
    }
    let start = total - TRAILER_LEN - len;
    f.seek(SeekFrom::Start(start))
        .map_err(|e| format!("cannot seek to embedded bundle: {e}"))?;
    let mut payload = vec![0u8; len as usize];
    f.read_exact(&mut payload)
        .map_err(|e| format!("cannot read embedded bundle: {e}"))?;
    if fnv64(&payload) != want_hash {
        return Err("embedded Rift bundle failed checksum verification".into());
    }
    Ok(Some(decode(&payload)?))
}

/// Writes a standalone executable at `out_path` by copying `base_exe` (without any prior
/// embedded bundle) and appending `bundle` plus its 24-byte trailer.
pub fn write_executable(base_exe: &Path, out_path: &Path, bundle: &Bundle) -> Result<(), String> {
    let mut base_bytes = fs::read(base_exe)
        .map_err(|e| format!("cannot read base executable {}: {e}", base_exe.display()))?;
    // If `base_exe` is itself a bundled binary, strip its payload before re-bundling.
    if base_bytes.len() as u64 >= TRAILER_LEN {
        let tail = &base_bytes[base_bytes.len() - TRAILER_LEN as usize..];
        if &tail[16..24] == MAGIC {
            let old_len = u64::from_le_bytes(tail[0..8].try_into().unwrap());
            let strip = old_len.saturating_add(TRAILER_LEN);
            if strip <= base_bytes.len() as u64 {
                base_bytes.truncate(base_bytes.len() - strip as usize);
            }
        }
    }
    let payload = encode(bundle)?;
    let hash = fnv64(&payload);
    let len = payload.len() as u64;

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let mut out =
        File::create(out_path).map_err(|e| format!("cannot create {}: {e}", out_path.display()))?;
    out.write_all(&base_bytes)
        .and_then(|()| out.write_all(&payload))
        .and_then(|()| out.write_all(&len.to_le_bytes()))
        .and_then(|()| out.write_all(&hash.to_le_bytes()))
        .and_then(|()| out.write_all(MAGIC))
        .and_then(|()| out.flush())
        .map_err(|e| format!("cannot write {}: {e}", out_path.display()))?;
    drop(out);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(out_path, perms)
            .map_err(|e| format!("cannot mark {} executable: {e}", out_path.display()))?;
    }
    Ok(())
}
