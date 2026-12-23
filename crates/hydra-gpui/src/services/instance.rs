//! One app per data folder. A second launch hands its arguments (a
//! `hydralauncher://` link, `--hidden`) to the running app over a local
//! socket and exits.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;

#[cfg(target_os = "linux")]
pub use linux::{acquire, pass_to};

#[cfg(not(target_os = "linux"))]
use interprocess::local_socket::{GenericNamespaced, ListenerOptions, Stream, prelude::*};

/// The socket name for a data folder, so test instances on other folders
/// (HYDRA_USER_DATA) run side by side.
fn socket_name(user_data: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    user_data.to_string_lossy().to_lowercase().hash(&mut hasher);
    format!("hydra-native-{:016x}.sock", hasher.finish())
}

pub enum Lock {
    /// This is the only instance; `on_args` gets later launches' arguments.
    Acquired,
    /// Another instance took the arguments; exit now.
    Forwarded,
    /// Nobody can tell whether another instance runs; do not start.
    #[cfg(target_os = "linux")]
    Refused(String),
}

/// Call before opening the database. `on_args` runs on the listener thread.
#[cfg(not(target_os = "linux"))]
pub fn acquire(
    user_data: &Path,
    args: &[String],
    on_args: impl Fn(Vec<String>) + Send + 'static,
) -> Lock {
    // The X11 retry after a Wayland failure runs while the failed process
    // (which holds the lock) waits for it: it is the one instance.
    if std::env::var_os("HYDRA_X11_RETRY").is_some() {
        return Lock::Acquired;
    }
    let name = socket_name(user_data);
    let Ok(ns_name) = name.as_str().to_ns_name::<GenericNamespaced>() else {
        return Lock::Acquired;
    };
    // Someone is listening: hand over the arguments, and let it take the
    // foreground (Windows only lets the foreground process do that).
    if let Ok(mut stream) = Stream::connect(ns_name.clone()) {
        #[cfg(windows)]
        {
            #[link(name = "user32")]
            unsafe extern "system" {
                fn AllowSetForegroundWindow(process_id: u32) -> i32;
            }
            const ASFW_ANY: u32 = u32::MAX;
            unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        }
        let payload = serde_json::to_string(args).unwrap_or_else(|_| "[]".into());
        let _ = stream.write_all(payload.as_bytes());
        let _ = stream.write_all(b"\n");
        let _ = stream.flush();
        return Lock::Forwarded;
    }
    let listener = match ListenerOptions::new().name(ns_name).create_sync() {
        Ok(listener) => listener,
        Err(error) => {
            log::error!("single instance: {error}");
            return Lock::Acquired;
        }
    };
    std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            for stream in listener.incoming().filter_map(Result::ok) {
                let mut line = String::new();
                if BufReader::new(stream).read_line(&mut line).is_ok()
                    && let Ok(args) = serde_json::from_str::<Vec<String>>(line.trim())
                {
                    on_args(args);
                }
            }
        })
        .ok();
    Lock::Acquired
}

/// A lock file says who owns the socket file. Upstream uses an abstract socket,
/// which every game without network isolation can reach.
#[cfg(target_os = "linux")]
mod linux {
    use std::fs::{self, File, TryLockError};
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, RawFd};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::os::unix::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use super::*;

    /// The descriptor of the lock, for the X11 retry.
    const LOCK_FD: &str = "HYDRA_INSTANCE_LOCK_FD";
    /// A start needs this long at most from its lock to its socket.
    const HANDOVER_LIMIT: Duration = Duration::from_secs(5);

    static LOCK: OnceLock<File> = OnceLock::new();

    fn set_inherited(fd: RawFd, inherited: bool) -> io::Result<()> {
        let flags = if inherited { 0 } else { libc::FD_CLOEXEC };
        // SAFETY: changes one flag of a descriptor.
        match unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    /// The X11 retry runs while the failed process waits for it: the child gets
    /// the open lock of its parent.
    pub fn pass_to(command: &mut Command) {
        let Some(lock) = LOCK.get() else { return };
        let fd = lock.as_raw_fd();
        command.env(LOCK_FD, fd.to_string());
        // SAFETY: fcntl is async-signal-safe, and the lock lives as long as the
        // process.
        unsafe { command.pre_exec(move || set_inherited(fd, true)) };
    }

    /// The lock of the parent, when the descriptor is open on this lock file.
    fn inherited(path: &Path) -> Option<File> {
        let fd: RawFd = std::env::var(LOCK_FD).ok()?.parse().ok()?;
        let expected = fs::metadata(path).ok()?;
        let open = fs::metadata(format!("/proc/self/fd/{fd}")).ok()?;
        if fd < 3 || (open.dev(), open.ino()) != (expected.dev(), expected.ino()) {
            return None;
        }
        set_inherited(fd, false).ok()?;
        // SAFETY: the parent opened this descriptor for this process.
        Some(unsafe { File::from_raw_fd(fd) })
    }

    pub fn acquire(
        user_data: &Path,
        args: &[String],
        on_args: impl Fn(Vec<String>) + Send + 'static,
    ) -> Lock {
        // without a runtime folder: launcher state, which no sandbox sees
        let folder = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(|| user_data.to_path_buf());
        let socket = folder.join(socket_name(user_data));
        match take(&socket, args, on_args) {
            Ok(Some(lock)) => {
                let _ = LOCK.set(lock);
                Lock::Acquired
            }
            Ok(None) => Lock::Forwarded,
            Err(error) => Lock::Refused(format!(
                "Hydra cannot check whether it runs already ({}): {error}",
                socket.display()
            )),
        }
    }

    /// The lock, or `None` when a running instance took the arguments.
    fn take(
        socket: &Path,
        args: &[String],
        on_args: impl Fn(Vec<String>) + Send + 'static,
    ) -> io::Result<Option<File>> {
        let path = socket.with_extension("lock");
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
        let deadline = Instant::now() + HANDOVER_LIMIT;
        let lock = loop {
            match file.try_lock() {
                Ok(()) => break file,
                Err(TryLockError::Error(error)) => return Err(error),
                Err(TryLockError::WouldBlock) => {}
            }
            if let Some(lock) = inherited(&path) {
                break lock;
            }
            match UnixStream::connect(socket) {
                Ok(mut stream) => {
                    let payload = serde_json::to_string(args)?;
                    stream.write_all(format!("{payload}\n").as_bytes())?;
                    return Ok(None);
                }
                Err(error) if Instant::now() > deadline => return Err(error),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        // only the owner of the lock gets here, so an existing socket is stale
        match fs::remove_file(socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(socket)?;
        fs::set_permissions(socket, fs::Permissions::from_mode(0o600))?;
        std::thread::Builder::new()
            .name("single-instance".into())
            .spawn(move || {
                for stream in listener.incoming().filter_map(Result::ok) {
                    let _ = stream.set_read_timeout(Some(HANDOVER_LIMIT));
                    let mut line = String::new();
                    if BufReader::new(stream).read_line(&mut line).is_ok()
                        && let Ok(args) = serde_json::from_str::<Vec<String>>(line.trim())
                    {
                        on_args(args);
                    }
                }
            })?;
        Ok(Some(lock))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::mpsc::channel;

        #[test]
        fn one_instance_and_a_handover() {
            let dir = std::env::temp_dir().join(format!("hydra-instance-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let socket = dir.join("hydra.sock");
            // a crash left a socket without an owner
            drop(UnixListener::bind(&socket).unwrap());
            let (sender, received) = channel();
            let first = take(&socket, &[], move |args| sender.send(args).unwrap());
            let first = first.unwrap().expect("the stale socket is replaced");
            assert_eq!(socket.metadata().unwrap().mode() & 0o777, 0o600);
            let abstract_sockets = fs::read_to_string("/proc/net/unix").unwrap();
            assert!(!abstract_sockets.contains("@hydra-native"));

            let args = ["hydralauncher://x".to_string()];
            let second = take(&socket, &args, |_| panic!("not the owner"));
            assert!(second.unwrap().is_none());
            let limit = Duration::from_secs(5);
            assert_eq!(received.recv_timeout(limit).unwrap(), args);

            // the owner holds the lock but does not answer
            fs::remove_file(&socket).unwrap();
            assert!(take(&socket, &args, |_| {}).is_err());
            drop(first);
            fs::remove_dir_all(&dir).unwrap();
        }
    }
}
