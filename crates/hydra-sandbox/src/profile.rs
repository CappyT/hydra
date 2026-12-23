//! The bubblewrap argument lists. This module decides what a sandboxed program
//! sees. It reads the host only through [`Host`], so a test compares the result
//! with the Electron fork on every machine.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

pub const BWRAP: &str = "/usr/bin/bwrap";
const BASH: &str = "/usr/bin/bash";

/// Descriptor of the compiled seccomp filter, read by bwrap.
pub const SECCOMP_FD: i32 = 3;
/// Socket on which the network wrapper asks for the nft ruleset.
pub const CONTROL_FD: i32 = 4;
/// The program's real stderr. Descriptor 2 is the status channel until the
/// program starts, so an error of bwrap itself reaches the launcher too.
pub const STDERR_FD: i32 = 5;

/// Reports `ready`, gives the program its own stderr and becomes the program.
pub const START_SCRIPT: &str = include_str!("start.sh");
/// Runs as pid 1 with network capabilities inside bwrap's one user namespace.
/// It opens the network namespace, lets pasta serve it, waits for the egress
/// policy and starts the program without capabilities. A second user namespace
/// would stop the nested bwrap of gamescope and Proton.
pub const NETWORK_SCRIPT: &str = include_str!("net_wrapper.sh");

/// What the profile reads from the host.
pub trait Host {
    fn exists(&self, path: &Path) -> bool;
    /// File names in a folder, empty when it cannot be read.
    fn list(&self, dir: &Path) -> Vec<String>;
    fn controllers(&self) -> Vec<PathBuf>;
}

pub struct RealHost;

impl Host for RealHost {
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort();
        names
    }

    fn controllers(&self) -> Vec<PathBuf> {
        crate::input::controllers()
    }
}

/// The host variables that choose binds. Launch options never reach this.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub home: PathBuf,
    pub runtime_dir: Option<PathBuf>,
    pub xauthority: Option<PathBuf>,
    pub wayland_display: Option<String>,
    pub gamescope_display: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dns {
    pub forward: String,
    pub host_resolver: String,
    pub resolv_conf: PathBuf,
    /// Where `/etc/resolv.conf` points on the host.
    pub resolv_conf_target: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Egress {
    /// The launcher loads the ruleset over the control socket.
    Nft,
    /// The wrapper runs these `ip` commands.
    IpRules(Vec<Vec<String>>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub pasta: PathBuf,
    pub dns: Option<Dns>,
    pub ip: PathBuf,
    pub egress: Egress,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Audio {
    /// The PulseAudio socket of the session: record and control.
    SessionPulse,
    /// Also the PipeWire socket, which carries cameras and screen shares.
    SessionAll,
    /// The playback-only endpoint of the filtered endpoint.
    Filtered(PathBuf),
}

/// A program with a display: games, installers, prefix tools, recompiled ports
/// and the web view.
#[derive(Debug, Clone, Default)]
pub struct Interactive {
    /// Program and arguments.
    pub payload: Vec<OsString>,
    pub session: Session,
    pub read_write: Vec<PathBuf>,
    pub read_only: Vec<PathBuf>,
    /// Descriptors of the checked folders and files, by their path. bwrap binds
    /// these and does not resolve the names again.
    pub open: Open,
    /// The working folder. bwrap knows only the real path of its own one, which
    /// is not in the sandbox when a link of the user leads there.
    pub chdir: Option<PathBuf>,
    /// The resolver file of the host and its place, without an isolated network.
    pub resolver: Option<(PathBuf, PathBuf)>,
    /// Bound over the home folder. Without it the home is an empty tmpfs.
    pub home: Option<PathBuf>,
    pub home_fd: Option<i32>,
    pub machine_id: Option<PathBuf>,
    pub share_ipc: bool,
    pub hide_x11: bool,
    pub seccomp: bool,
    /// `None` shares the host's network.
    pub network: Option<Network>,
    pub audio: Option<Audio>,
    pub cameras: Vec<PathBuf>,
    /// GPU and controllers.
    pub devices: bool,
}

/// Paths that are open already, with the descriptor that bwrap gets.
pub type Open = Vec<(PathBuf, i32)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bind {
    pub path: PathBuf,
    pub writable: bool,
}

/// A program without network, home, session or devices: 7-Zip, ludusavi and the
/// decoder.
#[derive(Debug, Clone, Default)]
pub struct Closed {
    pub payload: Vec<OsString>,
    pub binds: Vec<Bind>,
    pub chdir: PathBuf,
}

struct Args(Vec<OsString>);

impl Args {
    fn add<S: AsRef<OsStr>>(&mut self, words: impl IntoIterator<Item = S>) {
        self.0
            .extend(words.into_iter().map(|word| word.as_ref().to_owned()));
    }

    fn bind(&mut self, kind: &str, source: &Path, target: &Path) {
        self.add([kind.as_ref(), source.as_os_str(), target.as_os_str()]);
    }

    /// `kind` is `--bind` or `--ro-bind`. Binds the descriptor when there is one.
    fn bind_open(&mut self, kind: &str, fd: Option<i32>, source: &Path, target: &Path) {
        match fd {
            Some(fd) => {
                let (kind, fd) = (format!("{kind}-fd"), fd.to_string());
                self.add([kind.as_ref(), fd.as_ref(), target.as_os_str()]);
            }
            None => self.bind(kind, source, target),
        }
    }

    fn set_env(&mut self, name: &str, value: impl AsRef<OsStr>) {
        self.add(["--setenv".as_ref(), name.as_ref(), value.as_ref()]);
    }

    fn system_tree(&mut self) {
        self.add(["--ro-bind", "/usr", "/usr"]);
        for (target, link) in [
            ("usr/bin", "/bin"),
            ("usr/sbin", "/sbin"),
            ("usr/lib", "/lib"),
            ("usr/lib64", "/lib64"),
        ] {
            self.add(["--symlink", target, link]);
        }
    }

    /// `bash` with no startup file: with a socket as stdin it would read
    /// `~/.bashrc`, which the game can write.
    fn script(&mut self, script: &str, label: &str) {
        self.add([BASH, "--norc", "-p", "-c", script, label]);
    }
}

/// Display sockets only. Audio depends on a permission.
fn display_sockets(host: &dyn Host, runtime: &Path, session: &Session) -> Vec<String> {
    let mut names = host.list(runtime);
    names.sort();
    let wayland = session.wayland_display.clone().or_else(|| {
        names.into_iter().find(|name| {
            name.strip_prefix("wayland-").is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
            })
        })
    });
    let gamescope = session
        .gamescope_display
        .as_deref()
        .unwrap_or("gamescope-0");
    wayland
        .into_iter()
        .chain([gamescope.to_string()])
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
        .collect()
}

fn descriptor(open: &Open, path: &Path) -> Option<i32> {
    let found = open.iter().find(|(name, _)| name == path);
    found.map(|(_, fd)| *fd)
}

/// Where a set-up tool outside `/usr` goes. Its folder can be below the home
/// folder, which the program can write. bwrap makes `/dev` itself, after every
/// bind that such a program can move.
const TOOLS: &str = "/dev/hydra";

/// A path below one of these is mounted after them: they are new and hold no
/// link. A program can put a link in the way of every other bind.
fn in_new_tree(path: &Path) -> bool {
    path.starts_with("/run") || path.starts_with("/tmp")
}

fn tool_place(tool: &Path) -> PathBuf {
    match tool.starts_with("/usr") || tool.starts_with("/bin") || tool.starts_with("/sbin") {
        true => tool.into(),
        false => Path::new(TOOLS).join(tool.file_name().unwrap_or_default()),
    }
}

pub fn interactive(profile: &Interactive, host: &dyn Host) -> Vec<OsString> {
    let session = &profile.session;
    let home = Some(session.home.as_path()).filter(|home| !home.as_os_str().is_empty());
    let runtime = session.runtime_dir.as_deref();
    let present = |path: &Path| !path.as_os_str().is_empty() && host.exists(path);
    let mut args = Args(Vec::new());

    // The kernel ends the sandbox with the thread that started bwrap.
    args.add([
        "--unshare-pid",
        "--unshare-uts",
        "--unshare-cgroup",
        "--die-with-parent",
    ]);
    if !profile.share_ipc {
        args.add(["--unshare-ipc"]);
    }
    args.add(["--new-session"]);

    if let Some(network) = &profile.network {
        // The wrapper must be pid 1. bwrap's own reaper would stay in the host's
        // network namespace without capabilities, and a game could ptrace it.
        args.add(["--as-pid-1"]);
        args.add(["--cap-add", "CAP_NET_ADMIN", "--cap-add", "CAP_SYS_ADMIN"]);
        args.set_env("HYDRA_PASTA_BIN", tool_place(&network.pasta));
        if let Some(dns) = &network.dns {
            args.set_env("HYDRA_PASTA_DNS_FORWARD", &dns.forward);
            args.set_env("HYDRA_PASTA_DNS_HOST", &dns.host_resolver);
        }
        args.set_env("HYDRA_EGRESS", "1");
        match &network.egress {
            Egress::Nft => args.set_env("HYDRA_EGRESS_CONTROL_FD", CONTROL_FD.to_string()),
            Egress::IpRules(commands) => {
                let lines: Vec<String> = commands.iter().map(|words| words.join(" ")).collect();
                args.set_env("HYDRA_EGRESS_IP_BIN", tool_place(&network.ip));
                args.set_env("HYDRA_EGRESS_IP_RULES", lines.join("\n"));
            }
        }
    }
    if profile.seccomp {
        args.add(["--seccomp", &SECCOMP_FD.to_string()]);
    }

    // What the program names or can write comes first. bwrap follows a link that
    // the program left in its home, so such a bind can land on any path of the
    // sandbox. Every mount of the system comes later and covers it.
    args.add(["--tmpfs", "/home"]);
    if let Some(home) = home {
        let own = profile.home.as_deref();
        match own.filter(|own| profile.home_fd.is_some() || present(own)) {
            Some(own) => args.bind_open("--bind", profile.home_fd, own, home),
            None => args.add(["--dir".as_ref(), home.as_os_str()]),
        }
    }
    let xauthority = session.xauthority.clone().filter(|_| !profile.hide_x11);
    let mut read_only = profile.read_only.clone();
    if !profile.hide_x11 {
        read_only.extend(home.map(|home| home.join(".Xauthority")));
    }
    read_only.extend(home.map(|home| home.join(".config/MangoHud")));
    read_only.extend(xauthority.clone().filter(|file| !in_new_tree(file)));
    // Inside a writable folder a bind would be on a path that the program can
    // change, and it sees the files there already.
    read_only.retain(|path| !profile.read_write.iter().any(|dir| path.starts_with(dir)));
    let mut named: Vec<(&str, &PathBuf)> = Vec::new();
    for (kind, paths) in [("--bind", &profile.read_write), ("--ro-bind", &read_only)] {
        for path in paths {
            if !named.iter().any(|(_, other)| *other == path) {
                named.push((kind, path));
            }
        }
    }
    // an open folder always gets its bind: a descriptor that bwrap does not use
    // would stay open in the program
    let named: Vec<_> = named
        .into_iter()
        .map(|(kind, path)| (kind, descriptor(&profile.open, path), path))
        .filter(|(_, fd, path)| fd.is_some() || present(path))
        .collect();
    let (late, early): (Vec<_>, Vec<_>) = named
        .into_iter()
        .partition(|(_, _, path)| in_new_tree(path));
    for (kind, fd, path) in early {
        args.bind_open(kind, fd, path, path);
    }

    args.system_tree();
    args.add([
        "--ro-bind",
        "/etc",
        "/etc",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]);
    args.add(["--tmpfs", "/tmp", "--tmpfs", "/dev/shm"]);
    if let Some(file) = profile.machine_id.as_deref().filter(|file| present(file)) {
        args.bind("--ro-bind", file, Path::new("/etc/machine-id"));
    }

    let mut devices: Vec<PathBuf> = Vec::new();
    if profile.devices {
        devices.extend(present(Path::new("/dev/dri")).then(|| "/dev/dri".into()));
        let nvidia = host.list(Path::new("/dev")).into_iter();
        devices.extend(
            nvidia
                .filter(|name| name.starts_with("nvidia"))
                .map(|name| Path::new("/dev").join(name)),
        );
        devices.extend(host.controllers());
    }
    devices.extend(profile.cameras.iter().cloned());
    let tun = Path::new("/dev/net/tun");
    if profile.network.is_some() && present(tun) {
        devices.push(tun.into());
    }
    for device in &devices {
        args.bind("--dev-bind", device, device);
    }
    if present(Path::new("/sys")) {
        args.add(["--ro-bind", "/sys", "/sys"]);
    }
    args.add(["--tmpfs", "/run"]);
    for (kind, fd, path) in late {
        args.bind_open(kind, fd, path, path);
    }

    if let Some(runtime) = runtime {
        args.add(["--dir".as_ref(), runtime.as_os_str()]);
    }
    // /etc/resolv.conf can be a link into /run. Only the file goes in: the folder
    // of systemd-resolved also holds the socket of that daemon.
    let resolver = match profile.network.as_ref().and_then(|net| net.dns.as_ref()) {
        Some(dns) => Some((&dns.resolv_conf, &dns.resolv_conf_target)),
        None => profile.resolver.as_ref().map(|(file, place)| (file, place)),
    };
    if let Some((file, place)) = resolver.filter(|(file, _)| present(file)) {
        args.bind("--ro-bind", file, place);
    }
    // pressure-vessel fails when the advertised session bus does not exist. The
    // real bus would be a way out, for example through systemd-run.
    if let Some(runtime) = runtime {
        args.bind("--ro-bind", Path::new("/dev/null"), &runtime.join("bus"));
    }

    let mut sockets: Vec<PathBuf> = Vec::new();
    if let Some(network) = &profile.network {
        let tools = [&network.pasta, &network.ip];
        for tool in tools.into_iter().filter(|tool| present(tool)) {
            args.bind("--ro-bind", tool, &tool_place(tool));
        }
    }
    if !profile.hide_x11 {
        sockets.extend(xauthority.filter(|file| in_new_tree(file)));
        sockets.push("/tmp/.X11-unix".into());
    }
    if let Some(runtime) = runtime {
        let displays = display_sockets(host, runtime, session);
        sockets.extend(displays.iter().map(|name| runtime.join(name)));
        match profile.audio {
            Some(Audio::SessionPulse) => sockets.push(runtime.join("pulse/native")),
            Some(Audio::SessionAll) => {
                sockets.extend([runtime.join("pulse/native"), runtime.join("pipewire-0")]);
            }
            _ => {}
        }
    }
    for path in sockets.iter().filter(|path| present(path)) {
        args.bind("--ro-bind", path, path);
    }
    if let (Some(runtime), Some(Audio::Filtered(socket))) = (runtime, &profile.audio) {
        args.bind("--ro-bind", socket, &runtime.join("pulse/native"));
    }

    let mut there = profile.read_write.iter().chain(&profile.read_only);
    let chdir = profile.chdir.as_ref();
    let chdir = chdir.filter(|dir| there.any(|path| dir.starts_with(path)) && present(dir));
    if let Some(dir) = chdir {
        args.add(["--chdir".as_ref(), dir.as_os_str()]);
    }

    args.add(["--"]);
    if profile.network.is_some() {
        args.script(NETWORK_SCRIPT, "hydra-net-wrapper");
    }
    args.script(START_SCRIPT, "hydra-start");
    args.0.extend(profile.payload.iter().cloned());
    args.0
}

/// Drops read-only binds inside a writable one: mounted later, they would make
/// a part of the writable tree read-only. The rest go from shallow to deep, so
/// the more specific bind wins.
pub(crate) fn order(binds: &[Bind]) -> Vec<&Bind> {
    let mut kept: Vec<&Bind> = binds
        .iter()
        .filter(|bind| {
            bind.writable
                || !binds
                    .iter()
                    .any(|other| other.writable && bind.path.starts_with(&other.path))
        })
        .collect();
    kept.sort_by_key(|bind| (bind.path.components().count(), &bind.path, !bind.writable));
    kept.dedup_by_key(|bind| &bind.path);
    kept
}

pub fn closed(profile: &Closed, open: &Open) -> Vec<OsString> {
    let mut args = Args(Vec::new());
    args.add(["--unshare-all", "--die-with-parent", "--new-session"]);
    args.add(["--seccomp", &SECCOMP_FD.to_string()]);
    // as in `interactive`: the system covers what the binds bring
    let (late, early): (Vec<_>, Vec<_>) = order(&profile.binds)
        .into_iter()
        .partition(|bind| in_new_tree(&bind.path));
    let bind_all = |args: &mut Args, binds: Vec<&Bind>| {
        for bind in binds {
            let kind = if bind.writable { "--bind" } else { "--ro-bind" };
            let fd = descriptor(open, &bind.path);
            args.bind_open(kind, fd, &bind.path, &bind.path);
        }
    };
    bind_all(&mut args, early);
    args.system_tree();
    args.add(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    args.add(["--tmpfs", "/run"]);
    bind_all(&mut args, late);
    // The program can live in the AppImage mount below /tmp.
    if let Some(program) = profile.payload.first().map(Path::new) {
        args.bind("--ro-bind", program, program);
    }
    args.add(["--chdir".as_ref(), profile.chdir.as_os_str()]);
    args.add(["--"]);
    args.script(START_SCRIPT, "hydra-start");
    args.0.extend(profile.payload.iter().cloned());
    args.0
}
