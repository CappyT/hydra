//! Playback-only PulseAudio endpoint for games without the microphone
//! permission.
//!
//! The sockets of the session give a client the whole audio server: it records
//! the microphone, loads modules and sees the streams of other programs. This
//! endpoint is a second `pipewire-pulse` that refuses record streams, modules
//! and volume changes for every client.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::{spawner, trusted_bin};

const CONFIG: &str = include_str!("filtered-pulse.conf");
const SOCKET_WAIT: Duration = Duration::from_secs(3);

static INSTANCE: Mutex<Option<(Child, PathBuf)>> = Mutex::new(None);

fn start(dir: &Path, runtime: &Path) -> io::Result<Child> {
    let program = trusted_bin::resolve("pipewire-pulse")
        .ok_or_else(|| io::Error::other("pipewire-pulse is missing"))?;
    let config = dir.join("hydra-sandbox-pulse.conf");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    fs::write(&config, CONFIG)?;
    // a launcher that crashed leaves a socket without a server
    if let Err(error) = fs::remove_file(dir.join("native"))
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    let mut command = Command::new(program);
    command
        .arg("-c")
        .arg(config)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .envs(std::env::var_os("HOME").map(|home| ("HOME", home)))
        .env("XDG_RUNTIME_DIR", runtime)
        .env("PULSE_RUNTIME_PATH", dir)
        .env("PIPEWIRE_REMOTE", runtime.join("pipewire-0"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    spawner::end_with_launcher(&mut command);
    spawner::spawn(command, Vec::new())
}

/// The socket of the live endpoint, started when needed. An error must refuse
/// the launch, never fall back to the sockets of the session.
pub fn filtered_socket(dir: &Path, runtime: &Path) -> io::Result<PathBuf> {
    let mut instance = INSTANCE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((child, socket)) = instance.as_mut()
        && matches!(child.try_wait(), Ok(None))
    {
        return Ok(socket.clone());
    }
    *instance = None;

    let mut child = start(dir, runtime)?;
    let socket = dir.join("native");
    let deadline = Instant::now() + SOCKET_WAIT;
    while !fs::metadata(&socket).is_ok_and(|meta| meta.file_type().is_socket()) {
        let ended = child.try_wait()?.is_some();
        if ended || Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(
                "the filtered PulseAudio socket did not appear",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    *instance = Some((child, socket.clone()));
    Ok(socket)
}
