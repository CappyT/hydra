//! One permanent thread forks every child that has a parent-death signal.
//!
//! The kernel sends that signal when the thread that forked the child ends, not
//! the process (prctl(2)). Launches run on threads that end after the launch,
//! which would kill the game.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};
use std::thread;

type Job = Box<dyn FnOnce() + Send>;

fn on_thread<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    static SPAWNER: OnceLock<Option<Sender<Job>>> = OnceLock::new();
    let spawner = SPAWNER.get_or_init(|| {
        let (sender, jobs) = channel::<Job>();
        thread::Builder::new()
            .name("sandbox-spawner".into())
            .spawn(move || {
                for job in jobs {
                    // a panic must not end this thread: every sandbox would die
                    let _ = catch_unwind(AssertUnwindSafe(job));
                }
            })
            .ok()
            .map(|_| sender)
    });
    let (result, done) = channel();
    let job = Box::new(move || {
        let _ = result.send(job());
    });
    let gone = || io::Error::other("the sandbox spawner is not available");
    spawner
        .as_ref()
        .and_then(|jobs| jobs.send(job).ok())
        .ok_or_else(gone)?;
    done.recv().map_err(|_| gone())
}

/// First descriptor above every number that a child gets.
const FREE_FDS: RawFd = 128;

fn above_targets(fd: OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: the call takes an open descriptor and returns a new one.
    let copy = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, FREE_FDS) };
    if copy < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fcntl returned a descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

/// Starts `command` on the spawner thread. The child gets its three standard
/// streams and `fds` at the given numbers, and no other descriptor.
#[allow(clippy::disallowed_methods, reason = "the spawner of the sandbox")]
pub fn spawn(mut command: Command, fds: Vec<(RawFd, OwnedFd)>) -> io::Result<Child> {
    let fds = fds
        .into_iter()
        .map(|(target, fd)| Ok((target, above_targets(fd)?)))
        .collect::<io::Result<Vec<_>>>()?;
    on_thread(move || {
        let map: Vec<(RawFd, RawFd)> = fds.iter().map(|(to, fd)| (*to, fd.as_raw_fd())).collect();
        // SAFETY: only async-signal-safe system calls between fork and exec.
        unsafe {
            command.pre_exec(move || {
                // A library can leave a descriptor open without close-on-exec.
                let flags = libc::CLOSE_RANGE_CLOEXEC as libc::c_uint;
                if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, flags) != 0 {
                    return Err(io::Error::last_os_error());
                }
                for (target, source) in &map {
                    if libc::dup2(*source, *target) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let child = command.spawn();
        drop(fds);
        child
    })?
}

/// Asks the kernel to end the child with this process. For programs that do not
/// ask on their own, as bwrap does.
pub fn end_with_launcher(command: &mut Command) {
    // SAFETY: prctl is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    #[test]
    fn a_panic_does_not_end_the_thread() {
        let first = on_thread(|| thread::current().id()).unwrap();
        assert!(on_thread(|| panic!("expected by the test")).is_err());
        assert_eq!(on_thread(|| thread::current().id()).unwrap(), first);
    }

    #[test]
    fn the_child_gets_only_the_listed_descriptors() {
        let leak = std::fs::File::open("/dev/null").unwrap();
        // SAFETY: clears close-on-exec on a descriptor of this test.
        unsafe { libc::fcntl(leak.as_raw_fd(), libc::F_SETFD, 0) };
        let given = std::fs::File::open("/dev/zero").unwrap();
        let mut command = Command::new("/usr/bin/sleep");
        command
            .arg("20")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = spawn(command, vec![(4, given.into())]).unwrap();
        let mut open: Vec<String> = std::fs::read_dir(format!("/proc/{}/fd", child.id()))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        open.sort();
        let fourth = std::fs::read_link(format!("/proc/{}/fd/4", child.id())).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(open, ["0", "1", "2", "4"]);
        assert_eq!(fourth, std::path::Path::new("/dev/zero"));
        drop(leak);
    }
}
