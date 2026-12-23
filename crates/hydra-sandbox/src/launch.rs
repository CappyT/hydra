//! The one way to start an untrusted program.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, poll};
use sha2::{Digest, Sha256};

use crate::error::{Result, SandboxError};
use crate::network::NftLoad;
use crate::paths::HostDirs;
use crate::profile::{
    self, Audio, Bind, CONTROL_FD, Closed, Interactive, RealHost, SECCOMP_FD, STDERR_FD, Session,
};
use crate::registry::{self, Kind, Running};
use crate::seccomp::{self, Level, Mode};
use crate::settings::Settings;
use crate::{audio, egress_loader, env, grants, input, network, paths, spawner, tool, trusted_bin};

/// Longer than every bounded wait of the network wrapper together.
const READY_LIMIT: Duration = Duration::from_secs(60);
const MAX_REASON: usize = 4096;
/// Descriptors of the folders in bwrap: above the fixed ones, below those of the
/// spawner.
const FIRST_FOLDER_FD: i32 = 10;
const MAX_FOLDERS: usize = 100;

/// Where the output of the program goes. Its input is always `/dev/null`.
#[derive(Debug, Default)]
pub enum Output {
    #[default]
    Null,
    File(File),
    /// Separate streams for the caller.
    Streams {
        stdout: OwnedFd,
        stderr: OwnedFd,
    },
}

impl Output {
    fn split(self) -> io::Result<(OwnedFd, OwnedFd)> {
        match self {
            Output::Null => {
                let null = File::options().write(true).open("/dev/null")?;
                Ok((null.try_clone()?.into(), null.into()))
            }
            Output::File(file) => Ok((file.try_clone()?.into(), file.into())),
            Output::Streams { stdout, stderr } => Ok((stdout, stderr)),
        }
    }
}

/// A game, an installer, a prefix tool or a recompiled port.
#[derive(Debug)]
pub struct Launch {
    pub kind: Kind,
    /// Stable identity: names the home and the machine id. Game key or slug.
    pub id: String,
    pub settings: Settings,
    pub command: PathBuf,
    pub args: Vec<OsString>,
    /// Variables of the launcher and of the user's launch options. They reach
    /// only the program, never bwrap or the network wrapper.
    pub variables: Vec<(String, String)>,
    pub working_dir: PathBuf,
    /// The game folder and what else this kind of launch writes.
    pub read_write: Vec<PathBuf>,
    /// Created when it does not exist.
    pub prefix: Option<PathBuf>,
    /// Runtime files of the launcher, such as umu and Proton.
    pub read_only: Vec<PathBuf>,
    /// Files of the user that the program reads, such as a ROM. They get the
    /// checks of a writable folder.
    pub files: Vec<PathBuf>,
    /// The home stored in the game record, or `None` for the own one.
    pub home: Option<PathBuf>,
    /// The program runs in gamescope, which has its own X server.
    pub hide_x11: bool,
    /// The standard input, else `/dev/null`.
    pub input: Option<OwnedFd>,
    pub output: Output,
    /// Variables to set or remove when the user turned the sandbox off, where
    /// the program inherits the environment of the launcher.
    pub host_environment: Vec<(String, Option<OsString>)>,
}

/// The name of a folder or file of one game. The Electron fork uses the same
/// rule, so an imported game finds its home.
pub fn file_name(id: &str) -> String {
    // JavaScript replaces each UTF-16 unit
    id.encode_utf16()
        .map(|unit| match u8::try_from(unit).map(char::from) {
            Ok(c) if c.is_ascii_alphanumeric() || "._-".contains(c) => c,
            _ => '_',
        })
        .collect()
}

/// 32 hex characters, the same for a game on every start and different between
/// games.
pub fn machine_id(id: &str) -> String {
    let digest = Sha256::digest(id.as_bytes());
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn session(dirs: &HostDirs) -> Session {
    let name = |key| std::env::var(key).ok().filter(|value| !value.is_empty());
    Session {
        home: dirs.home.clone(),
        runtime_dir: dirs.runtime.clone(),
        xauthority: std::env::var_os("XAUTHORITY").map(PathBuf::from),
        wayland_display: name("WAYLAND_DISPLAY"),
        gamescope_display: name("GAMESCOPE_WAYLAND_DISPLAY"),
    }
}

fn choose_audio(settings: &Settings, state: &Path, runtime: Option<&Path>) -> Result<Audio> {
    if settings.permissions.microphone {
        // the PipeWire socket also carries cameras and screen shares
        return Ok(match settings.permissions.camera {
            true => Audio::SessionAll,
            false => Audio::SessionPulse,
        });
    }
    runtime
        .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is missing"))
        .and_then(|runtime| audio::filtered_socket(&state.join("audio"), runtime))
        .map(Audio::Filtered)
        .map_err(|error| {
            SandboxError::refused(format!(
                "Could not start the filtered audio endpoint ({error}). It needs pipewire-pulse and a running PipeWire session: install pipewire-pulse. The microphone permission of the game bypasses the filter."
            ))
        })
}

fn prepare<T>(what: &str, result: io::Result<T>) -> Result<T> {
    result.map_err(|error| {
        log::error!("sandbox: {what}: {error}");
        SandboxError::refused(format!("Could not prepare {what}. Launch refused."))
    })
}

/// Starts the program and returns when every protection is active and the
/// program is about to run. An error means that it never ran.
pub fn spawn(launch: Launch, dirs: &HostDirs) -> Result<Arc<Running>> {
    spawn_with(launch, dirs, |_| {}, |_| {})
}

/// [`spawn`] with a defect, for the negative controls of the selftest.
#[cfg(feature = "selftest")]
pub fn spawn_altered(
    launch: Launch,
    dirs: &HostDirs,
    profile: impl FnOnce(&mut Interactive),
    start: impl FnOnce(&mut Prepared),
) -> Result<Arc<Running>> {
    spawn_with(launch, dirs, profile, start)
}

/// The folders that the program can write, and which of them is new when it does
/// not exist: only its prefix.
fn folders(launch: &Launch, settings: &Settings) -> Vec<(PathBuf, bool)> {
    let mut folders: Vec<(PathBuf, bool)> = Vec::new();
    let named = launch.read_write.iter().cloned();
    let added = settings.extra_paths.iter().map(PathBuf::from);
    for (path, create) in (launch.prefix.iter().map(|prefix| (prefix.clone(), true)))
        .chain(named.chain(added).map(|path| (path, false)))
    {
        if !folders.iter().any(|(other, _)| *other == path) {
            folders.push((path, create));
        }
    }
    folders
}

fn spawn_with(
    launch: Launch,
    dirs: &HostDirs,
    alter_profile: impl FnOnce(&mut Interactive),
    alter_start: impl FnOnce(&mut Prepared),
) -> Result<Arc<Running>> {
    // A helper is a part of the launcher: the switches of a game do not apply,
    // and it needs neither sound nor devices.
    let helper = launch.kind == Kind::Helper;
    if !helper && !launch.settings.sandbox {
        return spawn_on_host(launch);
    }
    let defaults = Settings::default();
    let settings = if helper { &defaults } else { &launch.settings };
    let own = dirs
        .user_data
        .first()
        .ok_or_else(|| SandboxError::refused("The launcher has no data folder"))?;
    let state = own.join("sandbox");
    let name = file_name(&launch.id);
    if name.is_empty() || name.starts_with('.') {
        return Err(SandboxError::refused("The launch has no valid identity"));
    }
    let home = launch
        .home
        .clone()
        .unwrap_or_else(|| own.join("sandbox-homes").join(&name));

    // the program would lose its home below the new /tmp or /run
    if ["/tmp", "/run"]
        .iter()
        .any(|tree| dirs.home.starts_with(tree))
    {
        return Err(SandboxError::refused(
            "The sandbox does not support a home folder below /tmp or /run",
        ));
    }

    let folders = folders(&launch, settings);
    if folders.len() + launch.files.len() + launch.read_only.len() >= MAX_FOLDERS {
        return Err(SandboxError::refused("The game has too many added paths"));
    }
    let running = registry::writable();
    let mut opened = paths::open_writable(&folders, &running, dirs)?;
    let writable: Vec<PathBuf> = opened.iter().map(|folder| folder.real.clone()).collect();
    // a folder inside another one is there already
    opened.retain(|folder| {
        let mut others = folders.iter().filter(|(other, _)| *other != folder.path);
        !others.any(|(other, _)| folder.path.starts_with(other))
    });
    let read_write: Vec<PathBuf> = opened.iter().map(|folder| folder.path.clone()).collect();
    let written = |path: &Path| read_write.iter().any(|folder| path.starts_with(folder));
    let mut own_home = paths::open_writable(&[(home.clone(), true)], &running, dirs)?;
    let writable: Vec<PathBuf> = own_home
        .iter()
        .map(|home| home.real.clone())
        .chain(writable)
        .collect();
    // before the program can leave a link there
    let mut granted = writable.clone();
    granted.push(home.clone());
    granted.extend(folders.iter().map(|(folder, _)| folder.clone()));
    prepare(
        "the list of the game folders",
        grants::remember(own, &granted),
    )?;
    let mut read_only = Vec::new();
    for file in &launch.files {
        if !written(file) && !read_only.contains(file) {
            opened.push(paths::open_readable(file, &running, dirs)?);
            read_only.push(file.clone());
        }
    }
    // Another game can write a folder with a Proton version in it. The bind keeps
    // the name, because the environment of the program holds that one.
    let hostile = paths::hostile(dirs, &running)?;
    for path in launch.read_only.iter().filter(|path| path.exists()) {
        let mut found = paths::open(path, &hostile)?;
        if path.components().any(|part| part == Component::ParentDir) {
            found.path = found.real.clone();
        }
        if !written(&found.path) && !read_only.contains(&found.path) {
            read_only.push(found.path.clone());
            opened.push(found);
        }
    }
    let open = opened.iter().map(|opened| opened.path.clone());
    let open = open.zip(FIRST_FOLDER_FD + 1..).collect();
    own_home.append(&mut opened);
    let folders = (FIRST_FOLDER_FD..)
        .zip(own_home.into_iter().map(|opened| opened.fd))
        .collect();
    let machine_id_file = state.join("machine-ids").join(&name);
    prepare(
        "the game sandbox identity",
        fs::create_dir_all(state.join("machine-ids"))
            .and_then(|()| fs::write(&machine_id_file, machine_id(&launch.id) + "\n")),
    )?;

    let (network, nft) = if settings.network_isolation {
        let file = state.join("resolv.conf");
        let content = format!("nameserver {}\noptions edns0\n", network::DNS_FORWARD);
        prepare("the sandbox resolver", fs::write(&file, content))?;
        let (network, nft) = network::plan(settings.permissions.local_network, &file)?;
        (Some(network), nft)
    } else {
        (None, None)
    };
    let audio = match helper {
        true => None,
        false => Some(choose_audio(settings, &state, dirs.runtime.as_deref())?),
    };

    let payload = env::into_payload(&launch.variables, launch.command.as_os_str(), &launch.args)?;
    // the /home tmpfs hides a gamescope of ~/.local/bin (SteamOS)
    read_only.extend(
        trusted_bin::resolve("gamescope")
            .filter(|gamescope| payload.iter().any(|word| word == gamescope.as_os_str())),
    );
    log::info!(
        "sandbox for {:?} {}: seccomp {}, network {}, permissions {:?}",
        launch.kind,
        launch.id,
        settings.seccomp.map_or("off".into(), |(level, mode)| {
            format!("{}/{}", level.name(), mode.name())
        }),
        if network.is_some() {
            "isolated"
        } else {
            "shared with the host"
        },
        settings.permissions,
    );

    let mut profile = Interactive {
        payload,
        session: session(dirs),
        read_write,
        read_only,
        open,
        chdir: Some(launch.working_dir.clone()),
        resolver: network::host_resolver_file(),
        home: Some(home),
        home_fd: Some(FIRST_FOLDER_FD),
        machine_id: Some(machine_id_file),
        share_ipc: settings.share_ipc,
        hide_x11: launch.hide_x11,
        seccomp: settings.seccomp.is_some(),
        network,
        audio,
        cameras: match settings.permissions.camera {
            true => input::cameras(),
            false => Vec::new(),
        },
        devices: !helper,
    };
    alter_profile(&mut profile);
    let mut prepared = Prepared {
        args: profile::interactive(&profile, &RealHost),
        filter: settings
            .seccomp
            .map(|(level, mode)| seccomp::build(level, mode)),
        nft,
        input: launch.input,
        home: Some(dirs.home.clone()),
        working_dir: launch.working_dir,
        writable,
        folders,
        by_launcher: false,
        output: launch.output,
    };
    alter_start(&mut prepared);
    start(prepared, launch.kind, launch.id)
}

/// Starts a program without network, home, session or devices, such as 7-Zip.
pub fn spawn_closed(profile: Closed, id: String, output: Output) -> Result<Arc<Running>> {
    spawn_closed_from(profile, id, None, output)
}

/// [`spawn_closed`] with data on the standard input.
pub fn spawn_closed_with_input(
    profile: Closed,
    id: String,
    input: OwnedFd,
    output: Output,
) -> Result<Arc<Running>> {
    spawn_closed_from(profile, id, Some(input), output)
}

fn spawn_closed_from(
    profile: Closed,
    id: String,
    input: Option<OwnedFd>,
    output: Output,
) -> Result<Arc<Running>> {
    // the launcher makes these paths, partly from names of a server
    let climbs = |path: &Path| path.components().any(|part| part == Component::ParentDir);
    if let Some(bind) = profile.binds.iter().find(|bind| climbs(&bind.path)) {
        return Err(SandboxError::refused(format!(
            "Sandbox refuses a path with '..': {}",
            bind.path.display()
        )));
    }
    let mut hostile = registry::writable();
    // a game that ended can have left a link; the list is long, so read it only
    // when there is a link
    let linked = |bind: &Bind| !bind.path.canonicalize().is_ok_and(|real| real == bind.path);
    if profile.binds.iter().any(linked) {
        hostile.extend(prepare("the list of the game folders", grants::granted())?);
    }
    let mut writable = Vec::new();
    let (mut open, mut folders) = (Vec::new(), Vec::new());
    let binds: Vec<Bind> = profile::order(&profile.binds)
        .into_iter()
        .cloned()
        .collect();
    for bind in &binds {
        let opened = paths::open(&bind.path, &hostile)?;
        if bind.writable {
            writable.push(opened.real);
        }
        let number = FIRST_FOLDER_FD + folders.len() as i32;
        // an archive can have more volumes than there are numbers
        if folders.len() < MAX_FOLDERS {
            open.push((bind.path.clone(), number));
            folders.push((number, opened.fd));
        } else if bind.writable {
            return Err(SandboxError::refused("Too many folders for the sandbox"));
        }
    }
    start(
        Prepared {
            args: profile::closed(&profile, &open),
            filter: Some(seccomp::build(Level::High, Mode::Enforce)),
            nft: None,
            input,
            home: None,
            working_dir: "/".into(),
            writable,
            folders,
            by_launcher: true,
            output,
        },
        Kind::Helper,
        id,
    )
}

/// The command line of bwrap and what the start must provide for it.
#[derive(Debug)]
pub struct Prepared {
    pub args: Vec<OsString>,
    pub filter: Option<Vec<u8>>,
    pub nft: Option<NftLoad>,
    /// The standard input, else `/dev/null`.
    input: Option<OwnedFd>,
    home: Option<PathBuf>,
    working_dir: PathBuf,
    writable: Vec<PathBuf>,
    /// The descriptors of `--bind-fd`.
    folders: Vec<(i32, OwnedFd)>,
    /// The launcher itself works in these folders, and can hold them.
    by_launcher: bool,
    output: Output,
}

/// The filter in anonymous memory that nobody can change after this.
fn filter_file(filter: &[u8]) -> io::Result<OwnedFd> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    let mut file: File = memfd_create(
        "hydra-seccomp",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?
    .into();
    file.write_all(filter)?;
    file.rewind()?;
    let seals = SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL;
    fcntl_add_seals(&file, seals)?;
    Ok(file.into())
}

/// Older versions follow a link in the place of a mount out of the sandbox.
const MIN_BWRAP: (u32, u32) = (0, 12);

/// "bubblewrap 0.12.0"
fn version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().strip_prefix("bubblewrap ")?.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// The bwrap that every sandbox uses. An error says why there is none.
pub fn bubblewrap() -> Result<PathBuf> {
    static FOUND: OnceLock<PathBuf> = OnceLock::new();
    if let Some(found) = FOUND.get() {
        return Ok(found.clone());
    }
    let mut old = None;
    for candidate in trusted_bin::resolve_all("bwrap") {
        let mut command = Command::new(&candidate);
        command.arg("--version").stdin(Stdio::null());
        let output = tool::run(command, None, Duration::from_secs(5));
        let text = output.map(|output| output.stdout).unwrap_or_default();
        if version(&text).is_some_and(|version| version >= MIN_BWRAP) {
            return Ok(FOUND.get_or_init(|| candidate).clone());
        }
        old.get_or_insert(format!("{} ({})", candidate.display(), text.trim()));
    }
    Err(SandboxError::refused(match old {
        Some(old) => format!(
            "bubblewrap {}.{} or later is needed: {old} lets a game leave the sandbox. Update the system or put a newer bwrap in ~/.local/bin.",
            MIN_BWRAP.0, MIN_BWRAP.1
        ),
        None => "bubblewrap (bwrap) is not available, but the sandbox is enabled. Install bubblewrap or disable the sandbox to launch this game.".into(),
    }))
}

/// Every descriptor of a folder must be the source of exactly one bind. bwrap
/// closes those that it uses. Any other one stays open in the program, which
/// then reaches the host through it.
fn check_descriptors(args: &[OsString], folders: &[(i32, OwnedFd)]) -> Result<()> {
    let options = args.split(|word| word == "--").next().unwrap_or_default();
    let mut used: Vec<i32> = options
        .windows(2)
        .filter(|pair| pair[0] == "--bind-fd" || pair[0] == "--ro-bind-fd")
        .filter_map(|pair| pair[1].to_str()?.parse().ok())
        .collect();
    used.sort_unstable();
    let mut given: Vec<i32> = folders.iter().map(|(number, _)| *number).collect();
    given.sort_unstable();
    if used != given || options.iter().any(|word| word == "--bind") {
        log::error!("sandbox: folders {given:?} do not match the binds {used:?}");
        return Err(SandboxError::refused(
            "The sandbox could not start: a folder has no bind of its own",
        ));
    }
    Ok(())
}

fn start(prepared: Prepared, kind: Kind, id: String) -> Result<Arc<Running>> {
    let bwrap = bubblewrap()?;
    check_descriptors(&prepared.args, &prepared.folders)?;
    let refused =
        |error: io::Error| SandboxError::refused(format!("The sandbox could not start: {error}"));

    let mut fds = prepared.folders;
    if let Some(filter) = &prepared.filter {
        let file = prepare("the required seccomp filter", filter_file(filter))?;
        fds.push((SECCOMP_FD, file));
    }
    let control = match &prepared.nft {
        Some(nft) => {
            let (ours, theirs) = UnixStream::pair().map_err(refused)?;
            fds.push((CONTROL_FD, theirs.into()));
            Some((ours, nft))
        }
        None => None,
    };
    let (stdout, stderr) = prepared.output.split().map_err(refused)?;
    fds.push((STDERR_FD, stderr));
    let (status, status_writer) = io::pipe().map_err(refused)?;

    let mut command = Command::new(bwrap);
    command
        .args(&prepared.args)
        .env_clear()
        .envs(env::filter(std::env::vars_os()))
        .envs(prepared.home.iter().map(|home| ("HOME", home)))
        .current_dir(&prepared.working_dir)
        .stdin(prepared.input.map_or_else(Stdio::null, Stdio::from))
        .stdout(stdout)
        .stderr(status_writer)
        .process_group(0);
    // real already; a second resolution could follow a link that is new
    let writable = prepared.writable;
    let held = match prepared.by_launcher {
        true => None,
        false => Some(registry::starting(&writable).ok_or_else(|| {
            SandboxError::refused(
                "Hydra is changing the files of this program. Try again in a moment.",
            )
        })?),
    };
    let child = spawner::spawn(command, fds).map_err(refused)?;
    let running = registry::add(child, kind, id, true, writable);
    drop(held);

    let loaded = match control {
        Some((socket, nft)) => egress_loader::serve(socket, running.pid(), nft),
        None => Ok(()),
    };
    match wait_ready(status) {
        Ok(()) => Ok(running),
        Err(reason) => {
            running.kill();
            running.wait();
            let detail = loaded.err().map(|e| format!(" ({e})")).unwrap_or_default();
            log::error!("sandbox did not start: {reason}{detail}");
            Err(SandboxError::refused(format!(
                "The sandbox could not start: {reason}{detail}"
            )))
        }
    }
}

/// Reads the status channel up to the line `ready`. Everything before it is the
/// reason when the sandbox ends first.
fn wait_ready(mut status: io::PipeReader) -> std::result::Result<(), String> {
    let deadline = Instant::now() + READY_LIMIT;
    let mut text = Vec::new();
    let reason = |text: &[u8]| {
        let text = String::from_utf8_lossy(text);
        match text.trim() {
            "" => "it ended without a reason".to_string(),
            text => text.to_string(),
        }
    };
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let timeout = rustix::event::Timespec {
            tv_sec: left.as_secs() as i64,
            tv_nsec: 0,
        };
        let mut wait = [PollFd::from_borrowed_fd(status.as_fd(), PollFlags::IN)];
        match poll(&mut wait, Some(&timeout)) {
            Ok(0) => return Err(format!("no answer in time. {}", reason(&text))),
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => return Err(error.to_string()),
            Ok(_) => {}
        }
        let mut chunk = [0; 512];
        match status.read(&mut chunk) {
            Ok(0) => return Err(reason(&text)),
            Ok(count) => text.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.to_string()),
        }
        if text
            .split_inclusive(|byte| *byte == b'\n')
            .any(|line| line == b"ready\n")
        {
            let before = String::from_utf8_lossy(&text);
            let before = before.trim().trim_end_matches("ready").trim();
            if !before.is_empty() {
                log::warn!("sandbox set-up: {before}");
            }
            return Ok(());
        }
        if text.len() > MAX_REASON {
            return Err(reason(&text[..MAX_REASON]));
        }
    }
}

/// The user turned the sandbox off for this game.
fn spawn_on_host(launch: Launch) -> Result<Arc<Running>> {
    log::warn!("{:?} {} runs without a sandbox", launch.kind, launch.id);
    let failed =
        |error: io::Error| SandboxError::Start(format!("{}: {error}", launch.command.display()));
    let (stdout, stderr) = launch.output.split().map_err(failed)?;
    let mut command = Command::new(&launch.command);
    for (name, value) in &launch.host_environment {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command
        .args(&launch.args)
        .envs(launch.variables.iter().map(|(name, value)| (name, value)))
        .current_dir(&launch.working_dir)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0);
    let child = spawner::spawn(command, Vec::new()).map_err(failed)?;
    Ok(registry::add(
        child,
        launch.kind,
        launch.id,
        false,
        Vec::new(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(bytes: &[u8]) -> std::result::Result<(), String> {
        let (reader, mut writer) = io::pipe().unwrap();
        let bytes = bytes.to_vec();
        // the reader stops early on a long text, so the write can fail
        std::thread::spawn(move || writer.write_all(&bytes));
        wait_ready(reader)
    }

    #[test]
    fn only_the_ready_line_is_a_success() {
        assert_eq!(status(b"ready\n"), Ok(()));
        assert_eq!(status(b"bash: warning: setlocale\nready\n"), Ok(()));
        assert_eq!(
            status(b"bwrap: no such file\n"),
            Err("bwrap: no such file".into())
        );
        for bad in [
            &b""[..],
            b"ready",
            b"not ready\n",
            b"already\n",
            &[b'x'; 9000],
        ] {
            assert!(status(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn every_descriptor_has_one_bind() {
        let fd = || File::open("/dev/null").unwrap().into();
        let check = |line: &str, numbers: &[i32]| {
            let args: Vec<OsString> = line.split(' ').map(Into::into).collect();
            let folders: Vec<_> = numbers.iter().map(|number| (*number, fd())).collect();
            check_descriptors(&args, &folders).is_ok()
        };
        assert!(check("--bind-fd 10 /a --ro-bind-fd 11 /b -- x", &[10, 11]));
        assert!(check("--ro-bind /usr /usr -- --bind", &[]));
        assert!(!check("--bind-fd 10 /a -- x", &[10, 11]));
        assert!(!check("--bind-fd 10 /a -- --bind-fd 11 /b", &[10, 11]));
        assert!(!check("--bind-fd 10 /a --bind-fd 10 /b -- x", &[10]));
        assert!(!check("--bind /a /a -- x", &[]));
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert_eq!(version("bubblewrap 0.12.0\n"), Some((0, 12)));
        assert!(version("bubblewrap 0.9.0").unwrap() < MIN_BWRAP);
        assert!(version("bubblewrap 1.0").unwrap() > MIN_BWRAP);
        assert_eq!(version("0.13"), None);
    }

    #[test]
    fn identities_match_the_electron_fork() {
        assert_eq!(file_name("steam:1091500"), "steam_1091500");
        assert_eq!(file_name("custom:a/../b \u{1f3ae}"), "custom_a_.._b___");
        // sha256("steam:1091500"), first 32 characters
        assert_eq!(machine_id("steam:1091500").len(), 32);
        assert_ne!(machine_id("steam:1"), machine_id("steam:2"));
    }
}
