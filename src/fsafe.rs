//! File access inside the project without following links.
//!
//! The project root is opened once. Every other file and directory is reached from an
//! open directory handle, one path component at a time, with `O_NOFOLLOW`. Creating,
//! renaming, and removing use the `*at` calls on the handle of the directory that holds
//! the name. A directory that another process replaces with a link after Rift opened it
//! therefore cannot send a write outside the project.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;

/// An open directory.
pub struct Dir {
    fd: OwnedFd,
}

/// What a name in a directory is, without following links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Link,
    Other,
}

fn check(ret: libc::c_int) -> io::Result<libc::c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

/// One path component as a C string. Refuses empty names, `.`, `..`, and names with `/`.
fn component(name: &str) -> io::Result<CString> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("`{name}` is not a file name"),
        ));
    }
    CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a NUL byte"))
}

fn link_error(name: &str) -> io::Error {
    io::Error::other(format!(
        "`{name}` is a symbolic link or not a directory; Rift does not follow links"
    ))
}

const DIR_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

impl Dir {
    /// Opens a directory by path. Use this only for the project root.
    pub fn open(path: &Path) -> io::Result<Dir> {
        let c = CString::new(path.as_os_str().as_encoded_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a NUL byte"))?;
        // SAFETY: `c` is a valid C string; the returned descriptor is owned below.
        let fd = check(unsafe { libc::open(c.as_ptr(), DIR_FLAGS & !libc::O_NOFOLLOW) })?;
        // SAFETY: `fd` is a new descriptor that nothing else owns.
        Ok(Dir {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
        })
    }

    fn raw(&self) -> libc::c_int {
        self.fd.as_raw_fd()
    }

    /// Opens the directory `name` inside this one. With `create`, makes it first if it
    /// does not exist.
    pub fn child(&self, name: &str, create: bool) -> io::Result<Dir> {
        let c = component(name)?;
        loop {
            // SAFETY: valid descriptor and C string.
            let fd = unsafe { libc::openat(self.raw(), c.as_ptr(), DIR_FLAGS) };
            if fd >= 0 {
                // SAFETY: `fd` is a new descriptor that nothing else owns.
                return Ok(Dir {
                    fd: unsafe { OwnedFd::from_raw_fd(fd) },
                });
            }
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::ENOENT) if create => {
                    // SAFETY: valid descriptor and C string.
                    let made = unsafe { libc::mkdirat(self.raw(), c.as_ptr(), 0o777) };
                    if made < 0 {
                        let e = io::Error::last_os_error();
                        if e.raw_os_error() != Some(libc::EEXIST) {
                            return Err(e);
                        }
                    }
                }
                Some(libc::ELOOP | libc::ENOTDIR) => return Err(link_error(name)),
                _ => return Err(err),
            }
        }
    }

    /// Opens the directory at `rel` (components separated by `/`) below this one.
    pub fn walk(&self, rel: &str, create: bool) -> io::Result<Dir> {
        let mut dir = self.dup()?;
        for part in rel.split('/').filter(|p| !p.is_empty()) {
            dir = dir.child(part, create)?;
        }
        Ok(dir)
    }

    /// The directory that holds `rel`, and the last component of `rel`.
    pub fn parent_of<'a>(&self, rel: &'a str, create: bool) -> io::Result<(Dir, &'a str)> {
        match rel.rsplit_once('/') {
            Some((dirs, name)) => Ok((self.walk(dirs, create)?, name)),
            None => Ok((self.dup()?, rel)),
        }
    }

    fn dup(&self) -> io::Result<Dir> {
        Ok(Dir {
            fd: self.fd.try_clone()?,
        })
    }

    fn open_at(&self, name: &str, flags: libc::c_int) -> io::Result<File> {
        let c = component(name)?;
        // SAFETY: valid descriptor and C string.
        let fd = unsafe {
            libc::openat(
                self.raw(),
                c.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o666 as libc::c_uint,
            )
        };
        if fd < 0 {
            let e = io::Error::last_os_error();
            return Err(if e.raw_os_error() == Some(libc::ELOOP) {
                io::Error::other(format!(
                    "`{name}` is a symbolic link; Rift does not follow links"
                ))
            } else {
                e
            });
        }
        // SAFETY: `fd` is a new descriptor that nothing else owns.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    /// Creates `name` as a new file. Fails if anything exists at that name.
    pub fn create_new(&self, name: &str) -> io::Result<File> {
        self.open_at(name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)
    }

    /// Creates `name` as a new file, first removing a file or link already there.
    pub fn create_fresh(&self, name: &str) -> io::Result<File> {
        match self.kind(name)? {
            Some(Kind::Dir) => {
                return Err(io::Error::other(format!("`{name}` is a directory")));
            }
            Some(_) => self.remove(name)?,
            None => {}
        }
        self.create_new(name)
    }

    /// Opens an existing regular file. A link, FIFO, device, or directory is refused,
    /// and opening never blocks.
    pub fn open_regular(&self, name: &str, write: bool, create: bool) -> io::Result<File> {
        let mut flags = libc::O_NONBLOCK | if write { libc::O_RDWR } else { libc::O_RDONLY };
        if create {
            flags |= libc::O_CREAT;
        }
        let f = self.open_at(name, flags)?;
        check_regular(&f, name, write)?;
        // Back to blocking reads and writes.
        // SAFETY: valid descriptor.
        unsafe {
            let fl = libc::fcntl(f.as_raw_fd(), libc::F_GETFL);
            if fl >= 0 {
                libc::fcntl(f.as_raw_fd(), libc::F_SETFL, fl & !libc::O_NONBLOCK);
            }
        }
        Ok(f)
    }

    /// Opens a regular file for appending, creating it if needed.
    pub fn open_append(&self, name: &str) -> io::Result<File> {
        let f = self.open_at(
            name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_APPEND | libc::O_NONBLOCK,
        )?;
        check_regular(&f, name, true)?;
        Ok(f)
    }

    pub fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.open_regular(name, false, false)?
            .read_to_end(&mut out)?;
        Ok(out)
    }

    pub fn read_text(&self, name: &str) -> io::Result<String> {
        String::from_utf8(self.read(name)?).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, format!("`{name}` is not UTF-8"))
        })
    }

    /// What `name` is, or `None` if nothing has that name.
    pub fn kind(&self, name: &str) -> io::Result<Option<Kind>> {
        let c = component(name)?;
        // SAFETY: `stat` is plain data; zeroed is a valid value.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: valid descriptor, C string, and out pointer.
        let ret =
            unsafe { libc::fstatat(self.raw(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
        if ret < 0 {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(libc::ENOENT) {
                Ok(None)
            } else {
                Err(e)
            };
        }
        Ok(Some(match st.st_mode & libc::S_IFMT {
            libc::S_IFREG => Kind::File,
            libc::S_IFDIR => Kind::Dir,
            libc::S_IFLNK => Kind::Link,
            _ => Kind::Other,
        }))
    }

    /// Renames `from` to `to`, both in this directory.
    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let (a, b) = (component(from)?, component(to)?);
        // SAFETY: valid descriptors and C strings.
        check(unsafe { libc::renameat(self.raw(), a.as_ptr(), self.raw(), b.as_ptr()) })?;
        Ok(())
    }

    /// Removes the file or link `name`.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        let c = component(name)?;
        // SAFETY: valid descriptor and C string.
        check(unsafe { libc::unlinkat(self.raw(), c.as_ptr(), 0) })?;
        Ok(())
    }

    /// Whether the entry `name` in this directory is the directory `other` is open on. A
    /// missing entry or a link is not.
    pub fn is_child(&self, name: &str, other: &Dir) -> io::Result<bool> {
        let c = component(name)?;
        // SAFETY: `stat` is plain data; zeroed is a valid value.
        let mut entry: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: as above.
        let mut open: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: valid descriptor, C string, and out pointer.
        let found = unsafe {
            libc::fstatat(
                self.raw(),
                c.as_ptr(),
                &mut entry,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if found < 0 {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(libc::ENOENT) {
                Ok(false)
            } else {
                Err(e)
            };
        }
        // SAFETY: valid descriptor and out pointer.
        check(unsafe { libc::fstat(other.raw(), &mut open) })?;
        Ok(entry.st_dev == open.st_dev && entry.st_ino == open.st_ino)
    }

    /// Pushes this directory's entries to the disk (see `wal::flush`).
    pub fn flush(&self) -> io::Result<()> {
        // SAFETY: valid descriptor.
        check(unsafe { libc::fsync(self.raw()) })?;
        Ok(())
    }

    /// Flushes this directory and every directory on the way to `rel`'s parent.
    pub fn flush_path(&self, rel: &str) -> io::Result<()> {
        self.flush()?;
        let mut dir = self.dup()?;
        if let Some((dirs, _)) = rel.rsplit_once('/') {
            for part in dirs.split('/').filter(|p| !p.is_empty()) {
                dir = dir.child(part, false)?;
                dir.flush()?;
            }
        }
        Ok(())
    }
}

/// Refuses anything but a regular file. A file opened for writing must also have one
/// name: a hard link from outside the project would let a write reach that file.
fn check_regular(f: &File, name: &str, write: bool) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = f.metadata()?;
    if !meta.file_type().is_file() {
        return Err(io::Error::other(format!("`{name}` is not a regular file")));
    }
    if write && meta.nlink() > 1 {
        return Err(io::Error::other(format!(
            "`{name}` has more than one name (a hard link); Rift does not write to it"
        )));
    }
    Ok(())
}

/// Holds an exclusive lock on a file for as long as it lives. The lock ends when the
/// process ends, so a crash never leaves the project locked.
///
/// Each holder writes a line that names it (process id, time, and a count) into the file
/// after it takes the lock. A process that waits for the lock reads the line to see
/// whether the lock passed to another holder while it waited.
pub struct Lock {
    file: File,
}

/// The result of `Lock::take`.
pub enum Taken {
    Got(Lock),
    /// Another process holds the lock, and `wait` said to stop trying.
    Held,
    /// The lock passed to another holder after the first try. The lock is not taken.
    Passed,
}

/// The most bytes of a holder's line that are compared.
const HOLDER_BYTES: usize = 64;

impl Lock {
    /// Takes the lock on `name` in `dir`. While another process holds it, `wait` is
    /// called after each try; it returns whether to try again (and may sleep first).
    /// `|| false` fails at once.
    pub fn take(dir: &Dir, name: &str, mut wait: impl FnMut() -> bool) -> io::Result<Taken> {
        use std::os::unix::fs::FileExt;
        let f = dir.open_regular(name, true, true)?;
        let holder = |f: &File| -> io::Result<Vec<u8>> {
            let mut buf = vec![0; HOLDER_BYTES];
            let n = f.read_at(&mut buf, 0)?;
            buf.truncate(n);
            Ok(buf)
        };
        let first = holder(&f)?;
        loop {
            // SAFETY: valid descriptor.
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                break;
            }
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EWOULDBLOCK) {
                return Err(e);
            }
            if holder(&f)? != first {
                return Ok(Taken::Passed);
            }
            if !wait() {
                return Ok(Taken::Held);
            }
        }
        // Another process may have held the lock between two tries. Dropping `f`
        // lets the lock go.
        if holder(&f)? != first {
            return Ok(Taken::Passed);
        }
        // The time tells apart two processes that had the same id; the count tells apart
        // two takes in one process.
        static TAKES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let count = TAKES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let line = format!("{} {nanos} {count}\n", std::process::id());
        f.set_len(0)?;
        f.write_all_at(line.as_bytes(), 0)?;
        Ok(Taken::Got(Lock { file: f }))
    }

    /// Whether `name` in `dir` is still the file this lock holds. Another process can
    /// remove or replace the name; then a new lock on it would not exclude this one.
    pub fn still_held(&self, dir: &Dir, name: &str) -> io::Result<bool> {
        use std::os::unix::fs::MetadataExt;
        let ours = self.file.metadata()?;
        let now = match dir.open_regular(name, false, false) {
            Ok(f) => f.metadata()?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        Ok(ours.ino() == now.ino() && ours.dev() == now.dev())
    }
}
