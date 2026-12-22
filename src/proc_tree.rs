//! The processes a program started, for a run that must end with all of them.
//!
//! A child that calls `setsid` or `setpgid` leaves the process group of the run, so a
//! signal to the group misses it. `kill_descendants` finds such a child through its parent.
//! A process whose parent already ended has the system's first process as its parent and is
//! found only through its group: one that left both its group and its parent (a daemon that
//! forks twice) is not found. Only a boundary of the operating system (a container or a
//! cgroup) holds such a process.

use std::collections::BTreeSet;
use std::sync::Mutex;

/// How often `kill_descendants` looks again for processes that started meanwhile.
const MOST_ROUNDS: usize = 64;

/// Kills every process that descends from process `root`, and not `root` itself. Each one
/// is stopped when it is found, so that it starts no other while the rest are looked for.
pub fn kill_descendants(root: u32) {
    let mut found: BTreeSet<u32> = BTreeSet::new();
    for _ in 0..MOST_ROUNDS {
        // From the start each time: a process can have started another between the look at
        // its children and the signal that stopped it.
        let new: Vec<u32> = found
            .iter()
            .copied()
            .chain([root])
            .flat_map(sys::children)
            .filter(|pid| *pid > 1 && *pid != root && !found.contains(pid))
            .collect();
        if new.is_empty() {
            break;
        }
        for pid in new {
            sys::stop(pid);
            found.insert(pid);
        }
    }
    for &pid in &found {
        sys::kill(pid);
    }
}

/// The process groups that a program's finished children left processes in. The leader of
/// each is kept unreaped, so no other process can get its id and the id still names the
/// group when it is killed.
#[derive(Default)]
pub struct LeftBehind(Mutex<Vec<u32>>);

impl LeftBehind {
    /// Whether the group that ended process `leader` led has other processes.
    pub fn has_others(leader: u32) -> bool {
        sys::group(leader).iter().any(|&pid| pid != leader)
    }

    /// Keeps the group of `leader`, a child of this process that ended and is not reaped.
    pub fn keep(&self, leader: u32) {
        self.lock().push(leader);
    }

    /// Kills every process of the groups, and reaps their leaders.
    pub fn kill(&self) {
        for leader in std::mem::take(&mut *self.lock()) {
            for pid in sys::group(leader) {
                kill_descendants(pid);
            }
            sys::kill_group(leader);
            sys::reap(leader);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<u32>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A run that ends in time leaves the processes running and only reaps the leaders.
impl Drop for LeftBehind {
    fn drop(&mut self) {
        for leader in std::mem::take(&mut *self.lock()) {
            sys::reap(leader);
        }
    }
}

#[cfg(unix)]
mod sys {
    pub use super::list::{children, group};

    fn signal(pid: libc::pid_t, sig: libc::c_int) {
        // SAFETY: `kill` takes two integers and reads no memory. A process that ended
        // meanwhile is an error that changes nothing.
        unsafe {
            libc::kill(pid, sig);
        }
    }

    pub fn stop(pid: u32) {
        signal(pid as libc::pid_t, libc::SIGSTOP);
    }

    pub fn kill(pid: u32) {
        signal(pid as libc::pid_t, libc::SIGKILL);
    }

    pub fn kill_group(leader: u32) {
        signal(-(leader as libc::pid_t), libc::SIGKILL);
    }

    pub fn reap(pid: u32) {
        // SAFETY: a null status is allowed; the child ended, so the call does not wait.
        unsafe {
            libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), 0);
        }
    }
}

/// Without Unix processes no child is ever kept, and `taskkill /T` ends a child's tree.
#[cfg(not(unix))]
mod sys {
    pub use super::list::{children, group};

    pub fn stop(_pid: u32) {}
    pub fn kill(_pid: u32) {}
    pub fn kill_group(_leader: u32) {}
    pub fn reap(_pid: u32) {}
}

#[cfg(target_os = "macos")]
mod list {
    type List = unsafe extern "C" fn(libc::pid_t, *mut libc::c_void, libc::c_int) -> libc::c_int;

    /// The ids that `call` lists for `id`.
    fn list(call: List, id: u32) -> Vec<u32> {
        let mut pids: Vec<libc::pid_t> = vec![0; 256];
        loop {
            let bytes = std::mem::size_of_val(pids.as_slice()) as libc::c_int;
            // SAFETY: `pids` has room for `bytes` bytes, and the call writes no more.
            let n = unsafe { call(id as libc::pid_t, pids.as_mut_ptr().cast(), bytes) };
            let n = usize::try_from(n).unwrap_or(0);
            if n < pids.len() {
                pids.truncate(n);
                return pids.into_iter().map(|p| p as u32).collect();
            }
            // The list filled the room, so it can be longer.
            pids.resize(pids.len() * 2, 0);
        }
    }

    pub fn children(pid: u32) -> Vec<u32> {
        list(libc::proc_listchildpids, pid)
    }

    pub fn group(leader: u32) -> Vec<u32> {
        list(libc::proc_listpgrppids, leader)
    }
}

#[cfg(target_os = "linux")]
mod list {
    /// The processes whose `/proc/PID/stat` has `id` in the field `field` places after the
    /// state, but for those that ended and are not reaped.
    fn list(field: usize, id: u32) -> Vec<u32> {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        dir.flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .filter(|pid| {
                let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                    return false;
                };
                // The name before the last `)` can hold spaces and parentheses.
                let Some((_, rest)) = stat.rsplit_once(')') else {
                    return false;
                };
                let mut fields = rest.split_whitespace();
                fields.next().is_some_and(|state| state != "Z")
                    && fields.nth(field - 1).and_then(|v| v.parse().ok()) == Some(id)
            })
            .collect()
    }

    pub fn children(pid: u32) -> Vec<u32> {
        list(1, pid)
    }

    pub fn group(leader: u32) -> Vec<u32> {
        list(2, leader)
    }
}

/// Elsewhere only the process group of a child is ended.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod list {
    pub fn children(_pid: u32) -> Vec<u32> {
        Vec::new()
    }

    pub fn group(_leader: u32) -> Vec<u32> {
        Vec::new()
    }
}
