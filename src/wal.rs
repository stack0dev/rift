//! The write-ahead log, `.rift/wal.log`.
//!
//! A commit appends one record holding the new text of every file it changes and its
//! journal entry, then flushes the log to the disk. That flush is the commit point. The
//! files are put in place after it without flushing them. After a crash or a power loss,
//! `Project::load` reads the log and writes any file that did not reach the disk.
//!
//! A checkpoint flushes the files and the journal, then empties the log.
//!
//! One record:
//!
//! ```text
//! RIFT-WAL {"tag":…,"entry":{…},"files":[{"path":…,"old":hash|null,"len":n},…]}\n
//! <the bytes of each file, one after the other>
//! {"head":hash,"hashes":[hash,…]}\n
//! ```
//!
//! `head` is the hash of the first line. `hashes` holds the hash of each file's bytes,
//! so a record that the disk saved only in part is found and ignored.

use std::fs::File;
use std::hash::Hasher;
use std::io::{self, Write};

use crate::json::{self, Json};
use crate::lexer::Fnv;

const MAGIC: &str = "RIFT-WAL ";

/// One file in a record.
#[derive(Clone, Debug)]
pub struct WalFile {
    pub path: String,
    /// The hash of the file's text before the commit; `None` for a new file or an
    /// unknown text.
    pub old: Option<u64>,
    pub new: u64,
    pub text: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Record {
    pub tag: String,
    pub entry: Json,
    pub files: Vec<WalFile>,
}

/// The header of a record, before its file bytes are written.
pub struct Header<'a> {
    pub tag: &'a str,
    pub entry: &'a Json,
    /// Path, old hash, and length of each file.
    pub files: Vec<(&'a str, Option<u64>, u64)>,
}

fn num(n: u64) -> Json {
    Json::Num(n.to_string())
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut h = Fnv::new();
    h.write(bytes);
    h.finish()
}

/// Writes one record. `write_file(i, out)` writes the bytes of file `i` and returns
/// their hash. Returns the number of bytes written.
pub fn write_record(
    out: &mut impl Write,
    header: &Header,
    mut write_file: impl FnMut(usize, &mut dyn Write) -> io::Result<u64>,
) -> io::Result<u64> {
    let files = header
        .files
        .iter()
        .map(|(path, old, len)| {
            Json::Object(vec![
                ("path".into(), Json::Str((*path).into())),
                ("old".into(), old.map_or(Json::Null, num)),
                ("len".into(), num(*len)),
            ])
        })
        .collect();
    let head_line = format!(
        "{MAGIC}{}\n",
        Json::Object(vec![
            ("tag".into(), Json::Str(header.tag.into())),
            ("entry".into(), header.entry.clone()),
            ("files".into(), Json::Array(files)),
        ])
    );
    out.write_all(head_line.as_bytes())?;
    let mut written = head_line.len() as u64;
    let mut hashes = Vec::with_capacity(header.files.len());
    for (i, (_, _, len)) in header.files.iter().enumerate() {
        let mut counted = Counter {
            inner: &mut *out,
            n: 0,
        };
        hashes.push(num(write_file(i, &mut counted)?));
        if counted.n != *len {
            return Err(io::Error::other(format!(
                "file {i} has {} bytes, not the {len} announced",
                counted.n
            )));
        }
        written += len;
    }
    let tail = format!(
        "{}\n",
        Json::Object(vec![
            ("head".into(), num(hash_bytes(head_line.as_bytes()))),
            ("hashes".into(), Json::Array(hashes)),
        ])
    );
    out.write_all(tail.as_bytes())?;
    Ok(written + tail.len() as u64)
}

struct Counter<'a> {
    inner: &'a mut dyn Write,
    n: u64,
}

impl Write for Counter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.n += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// What a log holds.
pub struct LogRead {
    /// Every complete record from the start of the log, in order.
    pub records: Vec<Record>,
    /// The length of the log those records fill.
    pub valid: u64,
    /// Where the next complete record starts, when the bytes after `valid` do not parse
    /// but a complete record follows them: the log is damaged in the middle. `None` when
    /// nothing complete follows, so what is left is a record a crash cut short.
    pub next_complete: Option<u64>,
}

/// Reads every complete record from the start of the log, up to the first bytes that
/// are not one. Then looks for a complete record after those bytes.
pub fn read_records(bytes: &[u8]) -> LogRead {
    let mut records = Vec::new();
    let mut at = 0usize;
    while at < bytes.len() {
        match read_one(&bytes[at..]) {
            Some((record, used)) => {
                records.push(record);
                at += used;
            }
            None => break,
        }
    }
    let next_complete = if at < bytes.len() {
        find_complete(bytes, at + 1)
    } else {
        None
    };
    LogRead {
        records,
        valid: at as u64,
        next_complete,
    }
}

/// The start of the first complete record at or after `from`. A record starts at the
/// beginning of a line with `MAGIC`. File text can hold such a line by chance, so a
/// candidate counts only when the whole record parses and its hashes match.
fn find_complete(bytes: &[u8], from: usize) -> Option<u64> {
    let mut start = from;
    while start < bytes.len() {
        if bytes[start..].starts_with(MAGIC.as_bytes())
            && bytes[start - 1] == b'\n'
            && read_one(&bytes[start..]).is_some()
        {
            return Some(start as u64);
        }
        // The next line start.
        start += bytes[start..].iter().position(|&b| b == b'\n')? + 1;
    }
    None
}

fn line(bytes: &[u8]) -> Option<(&str, usize)> {
    let end = bytes.iter().position(|&b| b == b'\n')?;
    Some((std::str::from_utf8(&bytes[..end]).ok()?, end + 1))
}

fn as_u64(j: Option<&Json>) -> Option<u64> {
    match j? {
        Json::Num(n) => n.parse().ok(),
        _ => None,
    }
}

fn read_one(bytes: &[u8]) -> Option<(Record, usize)> {
    let (head, mut used) = line(bytes)?;
    let header = json::parse(head.strip_prefix(MAGIC)?).ok()?;
    let head_hash = hash_bytes(&bytes[..used]);
    let Some(Json::Str(tag)) = header.get("tag") else {
        return None;
    };
    let entry = header.get("entry")?.clone();
    let Some(Json::Array(list)) = header.get("files") else {
        return None;
    };
    let mut files = Vec::with_capacity(list.len());
    for f in list {
        let Some(Json::Str(path)) = f.get("path") else {
            return None;
        };
        let len = usize::try_from(as_u64(f.get("len"))?).ok()?;
        let text = bytes.get(used..used.checked_add(len)?)?.to_vec();
        used += len;
        files.push(WalFile {
            path: path.clone(),
            old: as_u64(f.get("old")),
            new: hash_bytes(&text),
            text,
        });
    }
    let (tail, n) = line(&bytes[used..])?;
    used += n;
    let tail = json::parse(tail).ok()?;
    if as_u64(tail.get("head")) != Some(head_hash) {
        return None;
    }
    let Some(Json::Array(hashes)) = tail.get("hashes") else {
        return None;
    };
    if hashes.len() != files.len()
        || hashes
            .iter()
            .zip(&files)
            .any(|(h, f)| as_u64(Some(h)) != Some(f.new))
    {
        return None;
    }
    Some((
        Record {
            tag: tag.clone(),
            entry,
            files,
        },
        used,
    ))
}

/// Pushes a file's data from the operating system to the disk (`fsync`). On macOS this
/// does not wait for the disk's own cache; `barrier` does.
pub fn flush(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: `fsync` only reads the descriptor, which `file` keeps open.
        if unsafe { libc::fsync(file.as_raw_fd()) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        file.sync_data()
    }
}

/// Flushes a file and waits until the disk has stored everything written before it.
/// On macOS this is `F_FULLFSYNC`, which empties the whole disk cache.
pub fn barrier(file: &File) -> io::Result<()> {
    file.sync_all()
}
