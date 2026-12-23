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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// Ends the whole tree. The first process of the pid namespace is a child of
    /// bwrap, and the kernel ends the namespace with it.
    pub fn kill(&self) {
        let exit = lock(&self.exit);
        if exit.is_some() {
            return;
        }
        let pid = self.pid();
        if self.sandboxed {
            let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"));
            for child in children.unwrap_or_default().split_whitespace() {
                if let Some(child) = child.parse().ok().and_then(Pid::from_raw) {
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

/// Whether a running sandbox can write in `path` or below it.
pub fn holds(path: &Path) -> bool {
    let real = path.canonicalize().unwrap_or_else(|_| path.into());
    all().iter().any(|entry| {
        entry
            .writable
            .iter()
            .any(|bind| bind.starts_with(&real) || real.starts_with(bind))
    })
}
