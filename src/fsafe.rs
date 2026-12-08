//! File access inside the project without following links.
//!
//! The project root is opened once. Every other file and directory is reached from an
//! open directory handle, one path component at a time, with `O_NOFOLLOW`. Creating,
//! renaming, and removing use the `*at` calls on the handle of the directory that holds
//! the name. A directory that another process replaces with a link after Rift opened it
//! therefore cannot send a write outside the project.

#[cfg(unix)]
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;

/// An open directory.
pub struct Dir {
    #[cfg(unix)]
    fd: OwnedFd,
    #[cfg(windows)]
    path: PathBuf,
}

/// What a name in a directory is, without following links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Link,
    Other,
}

#[cfg(unix)]
fn check(ret: libc::c_int) -> io::Result<libc::c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

/// One path component as a C string. Refuses empty names, `.`, `..`, and names with `/`.
#[cfg(unix)]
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

#[cfg(unix)]
const DIR_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

#[cfg(unix)]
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

    /// Reads up to `max_bytes` of regular file `name` (without following symlinks).
    /// Returns `Ok(None)` if the file exceeds `max_bytes` without allocating beyond `max_bytes + 1`.
    pub fn read_text_capped(&self, name: &str, max_bytes: usize) -> io::Result<Option<String>> {
        let f = self.open_regular(name, false, false)?;
        let limit = (max_bytes as u64).saturating_add(1);
        let mut out = Vec::new();
        f.take(limit).read_to_end(&mut out)?;
        if out.len() > max_bytes {
            return Ok(None);
        }
        String::from_utf8(out).map(Some).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, format!("`{name}` is not UTF-8"))
        })
    }

    /// Reads the first line of regular file `name` (without following symlinks), capped at
    /// `max_bytes` bytes so callers can inspect a JSONL header before reading the full file.
    pub fn read_first_line_capped(&self, name: &str, max_bytes: usize) -> io::Result<String> {
        let f = self.open_regular(name, false, false)?;
        let mut out = Vec::new();
        f.take(max_bytes as u64).read_to_end(&mut out)?;
        if let Some(nl) = out.iter().position(|&b| b == b'\n') {
            out.truncate(nl);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// The device and the inode of `name`, without opening it and without following a
    /// link, or `None` if nothing has that name.
    pub fn file_id(&self, name: &str) -> io::Result<Option<(u64, u64)>> {
        let c = component(name)?;
        // SAFETY: `stat` is plain data; zeroed is a valid value.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: valid descriptor, C string, and out pointer.
        let ret =
            unsafe { libc::fstatat(self.raw(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
        if ret < 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(libc::ENOENT) => Ok(None),
                _ => Err(e),
            };
        }
        Ok(Some((st.st_dev as u64, st.st_ino as u64)))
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
#[cfg(unix)]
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

#[cfg(windows)]
mod win_fs {
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    pub const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    pub const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
    pub const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
    pub const ERROR_LOCK_VIOLATION: i32 = 33;

    #[repr(C)]
    pub struct Overlapped {
        pub internal: usize,
        pub internal_high: usize,
        pub offset: u32,
        pub offset_high: u32,
        pub h_event: *mut c_void,
    }

    #[repr(C)]
    pub struct ByHandleFileInformation {
        pub dw_file_attributes: u32,
        pub ft_creation_time: [u32; 2],
        pub ft_last_access_time: [u32; 2],
        pub ft_last_write_time: [u32; 2],
        pub dw_volume_serial_number: u32,
        pub n_file_size_high: u32,
        pub n_file_size_low: u32,
        pub n_number_of_links: u32,
        pub n_file_index_high: u32,
        pub n_file_index_low: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetFileInformationByHandle(
            h_file: *mut c_void,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
        pub fn LockFileEx(
            h_file: *mut c_void,
            dw_flags: u32,
            dw_reserved: u32,
            n_number_of_bytes_to_lock_low: u32,
            n_number_of_bytes_to_lock_high: u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
    }

    pub fn handle_info(f: &File) -> io::Result<ByHandleFileInformation> {
        let mut info = std::mem::MaybeUninit::<ByHandleFileInformation>::zeroed();
        // SAFETY: `f` keeps the handle alive and `info` is valid writable storage.
        let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), info.as_mut_ptr()) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `GetFileInformationByHandle` succeeded and initialized `info`.
        Ok(unsafe { info.assume_init() })
    }

    pub fn file_id_of_handle(f: &File) -> io::Result<(u64, u64)> {
        let info = handle_info(f)?;
        let ino = ((info.n_file_index_high as u64) << 32) | (info.n_file_index_low as u64);
        Ok((info.dw_volume_serial_number as u64, ino))
    }

    pub fn path_file_id(path: &Path) -> io::Result<Option<(u64, u64)>> {
        match OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(f) => Ok(Some(file_id_of_handle(&f)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn validate_component(name: &str) -> io::Result<()> {
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.contains(':')
            || name.contains('\0')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("`{name}` is not a file name"),
            ));
        }
        Ok(())
    }

    pub fn check_regular(f: &File, name: &str, write: bool) -> io::Result<()> {
        let meta = f.metadata()?;
        if !meta.file_type().is_file() {
            return Err(io::Error::other(format!("`{name}` is not a regular file")));
        }
        if write && handle_info(f)?.n_number_of_links > 1 {
            return Err(io::Error::other(format!(
                "`{name}` has more than one name (a hard link); Rift does not write to it"
            )));
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Dir {
    pub fn open(path: &Path) -> io::Result<Dir> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_dir() {
            return Err(io::Error::other(format!(
                "`{}` is not a directory",
                path.display()
            )));
        }
        Ok(Dir {
            path: path.to_path_buf(),
        })
    }

    pub fn child(&self, name: &str, create: bool) -> io::Result<Dir> {
        win_fs::validate_component(name)?;
        let p = self.path.join(name);
        match std::fs::symlink_metadata(&p) {
            Ok(m) => {
                if m.file_type().is_symlink() || !m.is_dir() {
                    return Err(link_error(name));
                }
                Ok(Dir { path: p })
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                match std::fs::create_dir(&p) {
                    Ok(()) => Ok(Dir { path: p }),
                    Err(ce) if ce.kind() == io::ErrorKind::AlreadyExists => {
                        let m = std::fs::symlink_metadata(&p)?;
                        if m.file_type().is_symlink() || !m.is_dir() {
                            return Err(link_error(name));
                        }
                        Ok(Dir { path: p })
                    }
                    Err(ce) => Err(ce),
                }
            }
            Err(e) => Err(e),
        }
    }

    pub fn walk(&self, rel: &str, create: bool) -> io::Result<Dir> {
        let mut dir = Dir {
            path: self.path.clone(),
        };
        for part in rel.split(['/', '\\']).filter(|p| !p.is_empty()) {
            dir = dir.child(part, create)?;
        }
        Ok(dir)
    }

    pub fn parent_of<'a>(&self, rel: &'a str, create: bool) -> io::Result<(Dir, &'a str)> {
        match rel.rsplit_once(['/', '\\']) {
            Some((dirs, name)) => Ok((self.walk(dirs, create)?, name)),
            None => Ok((
                Dir {
                    path: self.path.clone(),
                },
                rel,
            )),
        }
    }

    fn refuse_link(&self, name: &str) -> io::Result<PathBuf> {
        win_fs::validate_component(name)?;
        let p = self.path.join(name);
        if let Ok(m) = std::fs::symlink_metadata(&p)
            && m.file_type().is_symlink()
        {
            return Err(io::Error::other(format!(
                "`{name}` is a symbolic link; Rift does not follow links"
            )));
        }
        Ok(p)
    }

    pub fn create_new(&self, name: &str) -> io::Result<File> {
        let p = self.refuse_link(name)?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(p)
    }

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

    pub fn open_regular(&self, name: &str, write: bool, create: bool) -> io::Result<File> {
        let p = self.refuse_link(name)?;
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(write)
            .create(create)
            .open(p)?;
        win_fs::check_regular(&f, name, write)?;
        Ok(f)
    }

    pub fn open_append(&self, name: &str) -> io::Result<File> {
        let p = self.refuse_link(name)?;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)?;
        win_fs::check_regular(&f, name, true)?;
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

    /// Reads up to `max_bytes` of regular file `name` (without following symlinks).
    /// Returns `Ok(None)` if the file exceeds `max_bytes` without allocating beyond `max_bytes + 1`.
    pub fn read_text_capped(&self, name: &str, max_bytes: usize) -> io::Result<Option<String>> {
        let f = self.open_regular(name, false, false)?;
        let limit = (max_bytes as u64).saturating_add(1);
        let mut out = Vec::new();
        f.take(limit).read_to_end(&mut out)?;
        if out.len() > max_bytes {
            return Ok(None);
        }
        String::from_utf8(out).map(Some).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, format!("`{name}` is not UTF-8"))
        })
    }

    /// Reads the first line of regular file `name` (without following symlinks), capped at
    /// `max_bytes` bytes so callers can inspect a JSONL header before reading the full file.
    pub fn read_first_line_capped(&self, name: &str, max_bytes: usize) -> io::Result<String> {
        let f = self.open_regular(name, false, false)?;
        let mut out = Vec::new();
        f.take(max_bytes as u64).read_to_end(&mut out)?;
        if let Some(nl) = out.iter().position(|&b| b == b'\n') {
            out.truncate(nl);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    pub fn file_id(&self, name: &str) -> io::Result<Option<(u64, u64)>> {
        win_fs::validate_component(name)?;
        win_fs::path_file_id(&self.path.join(name))
    }

    pub fn kind(&self, name: &str) -> io::Result<Option<Kind>> {
        win_fs::validate_component(name)?;
        match std::fs::symlink_metadata(self.path.join(name)) {
            Ok(m) => {
                let ft = m.file_type();
                Ok(Some(if ft.is_symlink() {
                    Kind::Link
                } else if ft.is_file() {
                    Kind::File
                } else if ft.is_dir() {
                    Kind::Dir
                } else {
                    Kind::Other
                }))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        win_fs::validate_component(from)?;
        win_fs::validate_component(to)?;
        std::fs::rename(self.path.join(from), self.path.join(to))
    }

    pub fn remove(&self, name: &str) -> io::Result<()> {
        win_fs::validate_component(name)?;
        std::fs::remove_file(self.path.join(name))
    }

    pub fn is_child(&self, name: &str, other: &Dir) -> io::Result<bool> {
        let Some(entry_id) = self.file_id(name)? else {
            return Ok(false);
        };
        let Some(other_id) = win_fs::path_file_id(&other.path)? else {
            return Ok(false);
        };
        Ok(entry_id == other_id)
    }

    pub fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn flush_path(&self, _rel: &str) -> io::Result<()> {
        Ok(())
    }
}

/// Holds an exclusive lock on a file for as long as it lives. The lock ends when the
/// process ends, so a crash never leaves the project locked.
///
/// Each holder writes a line that names it (process id, time, and a count) into the file
/// after it takes the lock. A process that waits for the lock reads the line to see
/// whether the lock passed to another holder while it waited.
///
/// The lock is a record lock of the process on the whole file (`fcntl` with `F_SETLK`),
/// not `flock`. A `flock` belongs to the open file, which a child process shares from
/// its start until it calls `exec`: a process started while the lock was held kept it
/// for that moment after the holder had let it go, and a second open of the project was
/// refused though no Rift process had it open. A record lock belongs to the process, and
/// a child never has it. Between two processes it excludes as `flock` did, and it ends
/// with the process.
///
/// Two rules of record locks shape this code:
///
/// - A process's second lock on the same file does not conflict with its first. So the
///   locks this process holds are in a table (`HELD`, by device and inode), and a take
///   of a file that is in the table is refused as one held by another process.
/// - Closing any descriptor of the file in the process drops the process's lock on it.
///   So the file is opened in one place, `Lock::take`, under the table's lock and only
///   when the table does not have it; `still_held` asks the system about the name
///   without opening it; and the drop of a `Lock` closes its descriptor under the
///   table's lock before it takes the file out of the table. Nothing else in this
///   crate opens `.rift/lock`: `Project::write_rift_file` refuses the name, and the
///   project reads and writes the other files of `.rift` by their own names.
pub struct Lock {
    /// The descriptor that holds the lock: `None` only during the drop.
    file: Option<File>,
    id: FileId,
}

/// A file as the system names it: its device and its inode.
type FileId = (u64, u64);

/// The locks this process holds: each file, with the line its holder wrote.
static HELD: std::sync::Mutex<Vec<(FileId, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());

fn held() -> std::sync::MutexGuard<'static, Vec<(FileId, Vec<u8>)>> {
    HELD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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

/// One try of `Lock::take`.
enum Tried {
    Got(Lock),
    /// Another holder has it: its line.
    Held(Vec<u8>),
}

impl Lock {
    /// Takes the lock on `name` in `dir`. While another process holds it, `wait` is
    /// called after each try; it returns whether to try again (and may sleep first).
    /// `|| false` fails at once.
    pub fn take(dir: &Dir, name: &str, mut wait: impl FnMut() -> bool) -> io::Result<Taken> {
        // The line of the holder the first try found.
        let mut first: Option<Vec<u8>> = None;
        loop {
            match Lock::try_take(dir, name, first.as_deref())? {
                Some(Tried::Got(lock)) => return Ok(Taken::Got(lock)),
                // The lock was free, and its line is not the one the first try found:
                // another holder had it meanwhile.
                None => return Ok(Taken::Passed),
                Some(Tried::Held(line)) => match &first {
                    None => first = Some(line),
                    Some(f) if *f != line => return Ok(Taken::Passed),
                    Some(_) => {}
                },
            }
            if !wait() {
                return Ok(Taken::Held);
            }
        }
    }

    /// One try, under the table's lock. `None` when the lock is free but `first`, the
    /// line of the holder an earlier try found, is no longer the file's line.
    #[cfg(unix)]
    fn try_take(dir: &Dir, name: &str, first: Option<&[u8]>) -> io::Result<Option<Tried>> {
        use std::os::unix::fs::{FileExt, MetadataExt};
        let mut table = held();
        let line_of = |table: &[(FileId, Vec<u8>)], id: FileId| {
            (table.iter().find(|h| h.0 == id)).map(|h| h.1.clone())
        };
        // Held by this process: the file is not opened (see `Lock`).
        if let Some(id) = dir.file_id(name)?
            && let Some(line) = line_of(&table, id)
        {
            return Ok(Some(Tried::Held(line)));
        }
        let f = dir.open_regular(name, true, true)?;
        let meta = f.metadata()?;
        let id = (meta.dev(), meta.ino());
        if let Some(line) = line_of(&table, id) {
            // Another process gave the name to a file this process holds between the
            // two looks. Closing this descriptor would drop that lock, so it stays open
            // for the life of the process.
            std::mem::forget(f);
            return Ok(Some(Tried::Held(line)));
        }
        let holder = |f: &File| -> io::Result<Vec<u8>> {
            let mut buf = vec![0; HOLDER_BYTES];
            let n = f.read_at(&mut buf, 0)?;
            buf.truncate(n);
            Ok(buf)
        };
        // SAFETY: `flock` is a C struct of integers, for which all zeros is a value.
        let mut whole: libc::flock = unsafe { std::mem::zeroed() };
        whole.l_type = libc::F_WRLCK as _;
        whole.l_whence = libc::SEEK_SET as _;
        // SAFETY: valid descriptor, and `whole` lives for the call.
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLK, &whole) } != 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                // Another process holds it. This process holds no lock on the file, so
                // closing `f` drops none.
                Some(libc::EAGAIN | libc::EACCES) => Ok(Some(Tried::Held(holder(&f)?))),
                _ => Err(e),
            };
        }
        // Another process may have held the lock between two tries. Dropping `f` lets
        // the lock go: this process has no other lock on the file.
        if first.is_some_and(|first| holder(&f).is_ok_and(|now| now != first)) {
            return Ok(None);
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
        let mut kept = line.into_bytes();
        kept.truncate(HOLDER_BYTES);
        table.push((id, kept));
        Ok(Some(Tried::Got(Lock { file: Some(f), id })))
    }

    #[cfg(windows)]
    fn try_take(dir: &Dir, name: &str, first: Option<&[u8]>) -> io::Result<Option<Tried>> {
        use std::os::windows::fs::FileExt;
        use std::os::windows::io::AsRawHandle;

        let mut table = held();
        let line_of = |table: &[(FileId, Vec<u8>)], id: FileId| {
            (table.iter().find(|h| h.0 == id)).map(|h| h.1.clone())
        };
        if let Some(id) = dir.file_id(name)?
            && let Some(line) = line_of(&table, id)
        {
            return Ok(Some(Tried::Held(line)));
        }
        let f = dir.open_regular(name, true, true)?;
        let id = win_fs::file_id_of_handle(&f)?;
        if let Some(line) = line_of(&table, id) {
            return Ok(Some(Tried::Held(line)));
        }
        let holder = |f: &File| -> io::Result<Vec<u8>> {
            let mut buf = vec![0; HOLDER_BYTES];
            let n = f.seek_read(&mut buf, 0)?;
            buf.truncate(n);
            Ok(buf)
        };
        // Lock the byte region starting after `HOLDER_BYTES` so another process can still
        // read the holder line at byte 0 to detect `Taken::Passed`.
        let mut ov = win_fs::Overlapped {
            internal: 0,
            internal_high: 0,
            offset: HOLDER_BYTES as u32,
            offset_high: 0,
            h_event: std::ptr::null_mut(),
        };
        // SAFETY: `f` is a valid open file handle and `ov` lives for the duration of the call.
        let locked = unsafe {
            win_fs::LockFileEx(
                f.as_raw_handle(),
                win_fs::LOCKFILE_EXCLUSIVE_LOCK | win_fs::LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                0,
                &mut ov,
            )
        };
        if locked == 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(win_fs::ERROR_LOCK_VIOLATION) => Ok(Some(Tried::Held(holder(&f)?))),
                _ => Err(e),
            };
        }
        if first.is_some_and(|first| holder(&f).is_ok_and(|now| now != first)) {
            return Ok(None);
        }
        static TAKES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let count = TAKES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let line = format!("{} {nanos} {count}\n", std::process::id());
        f.set_len(0)?;
        let mut pos = 0;
        let bytes = line.as_bytes();
        while pos < bytes.len() {
            let n = f.seek_write(&bytes[pos..], pos as u64)?;
            pos += n;
        }
        let mut kept = line.into_bytes();
        kept.truncate(HOLDER_BYTES);
        table.push((id, kept));
        Ok(Some(Tried::Got(Lock { file: Some(f), id })))
    }

    /// Whether `name` in `dir` is still the file this lock holds. Another process can
    /// remove or replace the name; then a new lock on it would not exclude this one.
    /// The name is not opened (see `Lock`).
    pub fn still_held(&self, dir: &Dir, name: &str) -> io::Result<bool> {
        Ok(dir.file_id(name)? == Some(self.id))
    }
}

impl Drop for Lock {
    /// Closes the descriptor, which lets the lock go, and then takes the file out of the
    /// table, both under the table's lock: a take in this process that came between the
    /// two would open the file while this descriptor is open, and its close would drop
    /// the new lock.
    fn drop(&mut self) {
        let mut table = held();
        drop(self.file.take());
        table.retain(|h| h.0 != self.id);
    }
}
