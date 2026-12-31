//! Opt-in persistence for standalone C builds. Each launch reads the source again.
//! Only the executable is reusable. Arguments and effects belong to this launch.

use super::{Args, RunSources, checked_run, default_threads, vm};
use rift::aot_c;
use rift::crypto::{hex_of_digest, own};
use std::env;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn private(path: &Path, directory: bool, mask: u32) -> Result<(), String> {
    let m = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() };
    let kind = if directory { m.is_dir() } else { m.is_file() };
    if !kind || m.uid() != uid || m.mode() & mask != 0 {
        return Err(format!("refusing unsafe cache path {}", path.display()));
    }
    Ok(())
}

fn root() -> Result<PathBuf, String> {
    let home = env::home_dir()
        .filter(|p| p.is_absolute())
        .ok_or("need an absolute home directory")?;
    private(&home, true, 0o022)?;
    let root = home.join(".rift-run-cache");
    if let Err(e) = DirBuilder::new().mode(0o700).create(&root)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(format!("cannot create {}: {e}", root.display()));
    }
    private(&root, true, 0o077)?;
    Ok(root)
}

fn compiler() -> Result<PathBuf, String> {
    let cc = aot_c::pick_c_compiler();
    if cc.contains('/') {
        return Ok(PathBuf::from(cc));
    }
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .map(|dir| dir.join(&cc))
        .find(|p| p.is_file() && p.metadata().is_ok_and(|m| m.mode() & 0o111 != 0))
        .ok_or_else(|| format!("cannot find C compiler {cc}"))
}

fn key(sources: &RunSources, entry: Option<&str>) -> Result<String, String> {
    let mut hash = own::Sha256::new();
    let mut field = |bytes: &[u8]| {
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    field(b"rift-run-v1");
    field(env::consts::ARCH.as_bytes());
    field(env::consts::OS.as_bytes());
    for path in [env::current_exe().map_err(|e| e.to_string())?, compiler()?] {
        field(path.as_os_str().as_encoded_bytes());
        let m = path
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        // Replacement changes the inode. An in-place update changes ctime.
        field(&m.dev().to_le_bytes());
        field(&m.ino().to_le_bytes());
        field(&m.len().to_le_bytes());
        field(&m.ctime().to_le_bytes());
        field(&m.ctime_nsec().to_le_bytes());
    }
    for var in [
        "CC",
        "PATH",
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
        "CPATH",
        "LIBRARY_PATH",
    ] {
        field(env::var_os(var).unwrap_or_default().as_encoded_bytes());
    }
    field(&[sources.standalone as u8, entry.is_some() as u8]);
    field(entry.unwrap_or_default().as_bytes());
    for file in &sources.files {
        field(file.name.as_bytes());
        field(file.text.as_bytes());
    }
    Ok(hex_of_digest(&hash.finalize()))
}

fn digest(path: &Path) -> Result<String, String> {
    private(path, false, 0o022)?;
    fs::read(path)
        .map(|b| hex_of_digest(&own::sha256(&b)))
        .map_err(|e| e.to_string())
}

fn publish(dir: &Path, emitted: &aot_c::EmitResult) -> Result<(), String> {
    let temp = dir.with_extension(format!("{}.tmp", std::process::id()));
    DirBuilder::new()
        .mode(0o700)
        .create(&temp)
        .map_err(|e| format!("{}: {e}", temp.display()))?;
    let exe = temp.join("program");
    let checksum = temp.join("sha256");
    let result = (|| {
        aot_c::compile_c(emitted, &exe)?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        fs::write(&checksum, digest(&exe)?).map_err(|e| e.to_string())?;
        fs::set_permissions(&checksum, fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
        // A racing launch may already have installed a complete, nonempty directory.
        if let Err(e) = fs::rename(&temp, dir)
            && !matches!(
                e.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty
            )
        {
            return Err(format!("cannot publish {}: {e}", dir.display()));
        }
        Ok(())
    })();
    let _ = fs::remove_file(exe);
    let _ = fs::remove_file(checksum);
    let _ = fs::remove_dir(temp);
    result
}

pub(super) fn run(args: &Args) -> Result<ExitCode, String> {
    for (name, _) in &args.flags {
        if !matches!(
            name.as_str(),
            "cached-aot" | "entry" | "script" | "eval" | "threads"
        ) {
            return Err(format!("--cached-aot cannot be combined with --{name}"));
        }
    }
    if env::var_os("RIFT_AUDIT_PROOFS").is_some_and(|s| s == "1") {
        return Err("--cached-aot cannot audit proofs".into());
    }
    let threads = args.num("threads", default_threads())?;
    let sources = RunSources::read(args)?;
    let entry = args.value("entry");
    let dir = root()?.join(key(&sources, entry)?);
    if !dir.try_exists().map_err(|e| e.to_string())? {
        let mut ws = checked_run(sources, threads, args)?;
        let symbol = vm::find_entry(&ws, entry)?;
        ws.prove_stops();
        let emitted = aot_c::emit_c(&ws, symbol)?;
        if !emitted.libs.is_empty() {
            return Err("--cached-aot cannot cache external libraries".into());
        }
        publish(&dir, &emitted)?;
    }
    private(&dir, true, 0o077)?;
    let exe = dir.join("program");
    let checksum = dir.join("sha256");
    private(&checksum, false, 0o022)?;
    if digest(&exe)? != fs::read_to_string(checksum).map_err(|e| e.to_string())? {
        return Err(format!(
            "invalid checksum. Clear the cache entry {}",
            dir.display()
        ));
    }
    Err(format!(
        "cannot run {}: {}",
        exe.display(),
        Command::new(&exe).args(&args.rest).exec()
    ))
}
