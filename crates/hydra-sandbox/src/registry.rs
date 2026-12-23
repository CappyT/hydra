//! The sandboxes that run now. The launcher asks here whether a game runs: a
//! hostile program chooses its own process names.

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, kill_process, kill_process_group, waitid,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Game,
    Installer,
    /// Prefix creation and prefix tools.
    Tool,
    /// A recompiled port.
    Port,
    /// 7-Zip, ludusavi, the decoder and the web view.
    Helper,
}

#[derive(Debug)]
pub struct Running {
    pub kind: Kind,
    /// Game key or slug of the port.
    pub id: String,
    /// False when the user turned the sandbox off for the game.
    pub sandboxed: bool,
    pub started: Instant,
    writable: Vec<PathBuf>,
    pid: Pid,
    exit: Mutex<Option<i32>>,
    ended: Condvar,
}

static RUNNING: Mutex<Vec<Arc<Running>>> = Mutex::new(Vec::new());

/// Folders that a starting sandbox or the launcher itself holds.
struct Hold {
    number: u64,
    folders: Vec<PathBuf>,
    by_launcher: bool,
}

static HOLDS: Mutex<(u64, Vec<Hold>)> = Mutex::new((0, Vec::new()));

/// Ends the hold when it is dropped.
#[derive(Debug)]
pub struct Held(u64);

impl Drop for Held {
    fn drop(&mut self) {
        lock(&HOLDS).1.retain(|hold| hold.number != self.0);
    }
}

pub(crate) fn real(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.iter().map(|path| real_name(path)).collect()
}

/// The real path, also when the last parts do not exist yet.
fn real_name(path: &Path) -> PathBuf {
    for folder in path.ancestors() {
        if let Ok(real) = folder.canonicalize() {
            let rest = path.strip_prefix(folder).unwrap_or(Path::new(""));
            return match rest.as_os_str().is_empty() {
                true => real,
                false => real.join(rest),
            };
        }
    }
    path.into()
}

/// Whether one of the two paths is inside the other.
pub fn share(a: &Path, b: &Path) -> bool {
    overlap(&[real_name(a)], &[real_name(b)])
}

fn overlap(a: &[PathBuf], b: &[PathBuf]) -> bool {
    a.iter()
        .any(|a| b.iter().any(|b| a.starts_with(b) || b.starts_with(a)))
}

fn hold(folders: Vec<PathBuf>, by_launcher: bool) -> Option<Held> {
    let mut holds = lock(&HOLDS);
    let (last, held) = &mut *holds;
    // sandboxes can share a folder; the launcher shares with nobody
    let taken = held
        .iter()
        .any(|hold| hold.by_launcher != by_launcher && overlap(&hold.folders, &folders));
    if taken || (by_launcher && folders.iter().any(|folder| holds_running(folder))) {
        return None;
    }
    *last += 1;
    held.push(Hold {
        number: *last,
        folders,
        by_launcher,
    });
    Some(Held(*last))
}

/// Keeps every sandbox out of these folders while the launcher writes there.
/// `None` when a sandbox can write there now.
pub fn quiet(folders: &[PathBuf]) -> Option<Held> {
    hold(real(folders), true)
}

/// [`quiet`] for folders that the caller resolved. A second resolution could
/// follow a link that a running game puts there in between.
pub fn quiet_real(folders: Vec<PathBuf>) -> Option<Held> {
    hold(folders, true)
}

/// Whether the launcher keeps sandboxes out of one of these folders now.
pub fn held(folders: &[PathBuf]) -> bool {
    let folders = real(folders);
    let holds = lock(&HOLDS);
    let mut own = holds.1.iter().filter(|hold| hold.by_launcher);
    own.any(|hold| overlap(&hold.folders, &folders))
}

/// Taken before a sandbox starts with these real folders, until the registry has its entry.
pub(crate) fn starting(writable: &[PathBuf]) -> Option<Held> {
    hold(writable.to_vec(), false)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn children(pid: u32) -> Vec<u32> {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|child| child.parse().ok())
        .collect()
}

/// The program of a process and the script that it runs.
fn programs(pid: u32) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let words = line.split(|byte| *byte == 0).take(2);
    words
        .map(|word| PathBuf::from(std::ffi::OsStr::from_bytes(word)))
        .chain(std::fs::read_link(format!("/proc/{pid}/exe")))
        .filter(|path| path.is_absolute())
        .collect()
}

fn code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// Takes over a started child: waits for it and removes its entry at the end.
pub(crate) fn add(
    child: Child,
    kind: Kind,
    id: String,
    sandboxed: bool,
    writable: Vec<PathBuf>,
) -> Arc<Running> {
    let running = Arc::new(Running {
        kind,
        id,
        sandboxed,
        started: Instant::now(),
        writable,
        pid: Pid::from_child(&child),
        exit: Mutex::new(None),
        ended: Condvar::new(),
    });
    lock(&RUNNING).push(running.clone());
    let entry = running.clone();
    let mut child = child;
    let wait = move || {
        // The child stays a zombie until the lock is held, so its pid cannot
        // belong to another process while `kill` uses it.
        while let Err(error) = waitid(
            WaitId::Pid(entry.pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            if error != rustix::io::Errno::INTR {
                break;
            }
        }
        let mut exit = lock(&entry.exit);
        *exit = Some(child.wait().map(code).unwrap_or(-1));
        drop(exit);
        lock(&RUNNING).retain(|other| !Arc::ptr_eq(other, &entry));
        entry.ended.notify_all();
    };
    std::thread::Builder::new()
        .name("sandbox-wait".into())
        .spawn(wait)
        .expect("a thread can start");
    running
}

impl Running {
    /// The pid of bwrap, or of the program without a sandbox.
    pub fn pid(&self) -> u32 {
        self.pid.as_raw_nonzero().get().unsigned_abs()
    }

    /// The exit code, or `None` while it runs.
    pub fn exit_code(&self) -> Option<i32> {
        *lock(&self.exit)
    }

    pub fn wait(&self) -> i32 {
        let mut exit = lock(&self.exit);
        loop {
            match *exit {
                Some(code) => return code,
                None => {
                    exit = self
                        .ended
                        .wait(exit)
                        .unwrap_or_else(PoisonError::into_inner)
                }
            }
        }
    }

    /// Waits at most `limit`. `None` when it still runs.
    pub fn wait_timeout(&self, limit: Duration) -> Option<i32> {
        let exit = lock(&self.exit);
        *self
            .ended
            .wait_timeout_while(exit, limit, |exit| exit.is_none())
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    /// Asks the programs from `folders` to end, so that they can save, and ends
    /// the whole tree after `grace`. bwrap, the network wrapper and pasta get no
    /// signal: the end of one of them kills the program at once.
    pub fn terminate(self: &Arc<Self>, folders: Vec<PathBuf>, grace: Duration) {
        let running = self.clone();
        let end = move || {
            let mut folders = folders;
            folders.extend(real(&folders));
            let mut pending = children(running.pid());
            while let Some(pid) = pending.pop() {
                pending.extend(children(pid));
                if programs(pid)
                    .iter()
                    .any(|path| folders.iter().any(|folder| path.starts_with(folder)))
                    && let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw)
                {
                    let _ = kill_process(pid, Signal::TERM);
                }
            }
            if running.wait_timeout(grace).is_none() {
                running.kill();
            }
        };
        if std::thread::Builder::new().spawn(end).is_err() {
            self.kill();
        }
    }

    /// Ends the whole tree. The first process of the pid namespace is a child of
    /// bwrap, and the kernel ends the namespace with it.
    pub fn kill(&self) {
        let exit = lock(&self.exit);
        if exit.is_some() {
            return;
        }
        let pid = self.pid();
        if self.sandboxed {
            for child in children(pid) {
                if let Some(child) = i32::try_from(child).ok().and_then(Pid::from_raw) {
                    let _ = kill_process(child, Signal::KILL);
                }
            }
        }
        let _ = kill_process_group(self.pid, Signal::KILL);
        let _ = kill_process(self.pid, Signal::KILL);
    }
}

pub fn all() -> Vec<Arc<Running>> {
    lock(&RUNNING).clone()
}

pub fn find(kind: Kind, id: &str) -> Option<Arc<Running>> {
    all()
        .into_iter()
        .find(|entry| entry.kind == kind && entry.id == id)
}

/// Every folder that a running sandbox can write.
pub fn writable() -> Vec<PathBuf> {
    let all = all();
    all.iter()
        .flat_map(|entry| entry.writable.clone())
        .collect()
}

fn holds_running(real: &Path) -> bool {
    let folder = [real.to_path_buf()];
    all().iter().any(|entry| overlap(&entry.writable, &folder))
}

/// Whether a running sandbox can write in `path` or below it.
pub fn holds(path: &Path) -> bool {
    holds_running(&real_name(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_and_a_sandbox_never_share_a_folder() {
        let dir = |path: &str| vec![PathBuf::from(path)];
        let port = starting(&dir("/hold/port")).unwrap();
        assert!(quiet(&dir("/hold/port/sub")).is_none());
        assert!(quiet(&dir("/hold")).is_none());
        assert!(
            starting(&dir("/hold/port")).is_some(),
            "sandboxes can share"
        );
        let other = quiet(&dir("/hold/port2")).unwrap();
        assert!(starting(&dir("/hold/port2/x")).is_none());
        drop((port, other));
        assert!(quiet(&dir("/hold/port/sub")).is_some());
    }
}
