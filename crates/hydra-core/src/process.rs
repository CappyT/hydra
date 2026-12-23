//! Every program that starts outside the sandbox on Linux goes through here.
//!
//! An untrusted program starts through `hydra_sandbox::launch`. The programs in
//! this module are the exceptions: tools of the system ([`host_tool`]),
//! emulators ([`emulator`]), the launcher itself ([`relaunch_self`]), and the
//! desktop for web pages and folders. Only this module can make a [`Trusted`],
//! and `clippy.toml` refuses a start in any other place.
//!
//! In a test run (`test_mode::account_writes_blocked`) nothing starts, except the
//! screenshot tool of its script.
//!
//! [`command`], [`shipped`] and [`system`] are upstream's. On Linux they give a
//! command that cannot start: only code that the fork turns off uses them.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;
#[cfg(target_os = "linux")]
use std::process::{Child, ExitStatus, Output, Stdio};

/// The program name a refused command carries: never a file.
const REFUSED: &str = "hydra-test-mode-blocked\0";

/// True when `program` must not run in this process (test mode), logged
/// once per program name.
pub fn refused(program: &OsStr) -> bool {
    refused_in(crate::test_mode::account_writes_blocked(), program)
}

fn refused_in(test_mode: bool, program: &OsStr) -> bool {
    if !test_mode {
        return false;
    }
    let name = Path::new(program)
        .file_name()
        .unwrap_or(program)
        .to_string_lossy()
        .into_owned();
    crate::test_mode::block(&format!("process {name}"));
    true
}

/// `Command::new(program)`, refused in test mode (see the module header).
pub fn command(program: impl AsRef<OsStr>) -> Command {
    command_in(crate::test_mode::account_writes_blocked(), program.as_ref())
}

fn command_in(test_mode: bool, program: &OsStr) -> Command {
    if cfg!(target_os = "linux") {
        log::error!("refused an unreviewed start of {}", program.display());
        return Command::new(REFUSED);
    }
    if refused_in(test_mode, program) {
        Command::new(REFUSED)
    } else {
        Command::new(program)
    }
}

#[cfg(target_os = "linux")]
pub fn remove_hydra_appimage_environment(command: &mut Command) {
    let Some(app_dir) = std::env::var_os("APPDIR").filter(|dir| Path::new(dir).is_absolute())
    else {
        return;
    };
    let Ok(app_dir) = std::fs::canonicalize(app_dir) else {
        return;
    };
    if !std::env::current_exe().is_ok_and(|exe| exe.starts_with(&app_dir))
        || !app_dir.join("hydra-neo.desktop").is_file()
    {
        return;
    }
    for name in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
        command.env_remove(name);
    }
}

/// A program that may run outside the sandbox. It has the builder functions of
/// `Command` that the callers need.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub struct Trusted(Command);

#[cfg(target_os = "linux")]
#[allow(
    clippy::disallowed_methods,
    reason = "the one place that starts a program outside the sandbox"
)]
impl Trusted {
    fn new(program: &OsStr) -> Trusted {
        let refused = refused(program);
        Trusted(Command::new(if refused {
            OsStr::new(REFUSED)
        } else {
            program
        }))
    }

    pub fn arg(&mut self, arg: impl AsRef<OsStr>) -> &mut Self {
        self.0.arg(arg);
        self
    }

    pub fn args<S: AsRef<OsStr>>(&mut self, args: impl IntoIterator<Item = S>) -> &mut Self {
        self.0.args(args);
        self
    }

    pub fn env(&mut self, name: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> &mut Self {
        self.0.env(name, value);
        self
    }

    pub fn env_remove(&mut self, name: impl AsRef<OsStr>) -> &mut Self {
        self.0.env_remove(name);
        self
    }

    pub fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        self.0.current_dir(dir);
        self
    }

    pub fn stdin(&mut self, stdio: Stdio) -> &mut Self {
        self.0.stdin(stdio);
        self
    }

    pub fn stdout(&mut self, stdio: Stdio) -> &mut Self {
        self.0.stdout(stdio);
        self
    }

    pub fn stderr(&mut self, stdio: Stdio) -> &mut Self {
        self.0.stderr(stdio);
        self
    }

    /// Its own process group, so that the whole group can be closed.
    pub fn own_group(&mut self) -> &mut Self {
        use std::os::unix::process::CommandExt;
        self.0.process_group(0);
        self
    }

    /// Its own session: it outlives the terminal and the launcher.
    pub fn own_session(&mut self) -> &mut Self {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and touches no Rust state.
        unsafe {
            self.0.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        self
    }

    /// Lets the child inherit an open descriptor of this process.
    pub fn pass_fd(&mut self, fd: std::os::fd::RawFd) -> &mut Self {
        use std::os::unix::process::CommandExt;
        // SAFETY: fcntl is async-signal-safe.
        unsafe {
            self.0
                .pre_exec(move || match libc::fcntl(fd, libc::F_SETFD, 0) {
                    -1 => Err(std::io::Error::last_os_error()),
                    _ => Ok(()),
                });
        }
        self
    }

    pub fn spawn(&mut self) -> std::io::Result<Child> {
        self.0.spawn()
    }

    pub fn status(&mut self) -> std::io::Result<ExitStatus> {
        self.0.status()
    }

    pub fn output(&mut self) -> std::io::Result<Output> {
        self.0.output()
    }
}

/// The programs of the system that the launcher uses.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Only for the check of the user namespaces.
    Bwrap,
    Flatpak,
    FontMatch,
    GameMode,
    /// ImageMagick, for the screenshots of a development script.
    Import,
    Kdialog,
    Ldconfig,
    MangoHud,
    Python,
    Systemctl,
    Xmessage,
    Xrandr,
    XdgSettings,
    Zenity,
}

#[cfg(target_os = "linux")]
impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Bwrap => "bwrap",
            Tool::Flatpak => "flatpak",
            Tool::FontMatch => "fc-match",
            Tool::GameMode => "gamemoderun",
            Tool::Import => "import",
            Tool::Kdialog => "kdialog",
            Tool::Ldconfig => "ldconfig",
            Tool::MangoHud => "mangohud",
            Tool::Python => "python3",
            Tool::Systemctl => "systemctl",
            Tool::Xmessage => "xmessage",
            Tool::Xrandr => "xrandr",
            Tool::XdgSettings => "xdg-settings",
            Tool::Zenity => "zenity",
        }
    }
}

#[cfg(target_os = "linux")]
pub fn host_tool(tool: Tool) -> std::io::Result<Trusted> {
    let name = tool.name();
    let missing = || std::io::Error::new(std::io::ErrorKind::NotFound, format!("no {name}"));
    let program = hydra_sandbox::trusted_bin::resolve(name).ok_or_else(missing)?;
    let mut command = match tool {
        // the scripts that use it run only in test mode
        Tool::Import => Trusted(Command::new(program.as_os_str())),
        _ => Trusted::new(program.as_os_str()),
    };
    remove_hydra_appimage_environment(&mut command.0);
    Ok(command)
}

/// Emulators are the exemption of the sandbox, because their origin is known:
/// Hydra installed it, a system folder has it, or the user chose the file.
/// Refuses one that a game or a download could write, or a library of it.
#[cfg(target_os = "linux")]
pub fn check_emulator(file: &Path) -> std::io::Result<()> {
    let refuse = |reason: &str| {
        let text = format!("{}: {reason}", file.display());
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            text,
        ))
    };
    file.canonicalize()?;
    // a link in such a folder can lead to any program
    let real = match hydra_sandbox::grants::check(file) {
        Ok(real) => real,
        Err(error) => return refuse(&error),
    };
    let states = [
        hydra_db::paths::native_user_data(),
        hydra_db::paths::electron_profile(),
    ];
    for state in states.into_iter().flatten() {
        for folder in hydra_sandbox::paths::LAUNCHER_GAME_DIRS {
            let folder = state.join(folder);
            if real.starts_with(folder.canonicalize().unwrap_or(folder)) {
                return refuse("an emulator cannot be in a folder of games or downloads");
            }
        }
    }
    // what a game or a download could write, in any folder that the user chose
    let granted = hydra_sandbox::grants::granted()?;
    if granted.iter().any(|folder| real.starts_with(folder)) {
        return refuse("a game or a download can have changed this emulator");
    }
    Ok(())
}

/// An emulator, or a wrapper such as `gamemoderun` in front of it. `files` are the
/// emulator and the libraries that it gets as arguments, see [`check_emulator`].
#[cfg(target_os = "linux")]
pub fn emulator(program: impl AsRef<OsStr>, files: &[&str]) -> std::io::Result<Trusted> {
    let program = Path::new(program.as_ref());
    for file in files
        .iter()
        .map(Path::new)
        .filter(|file| file.is_absolute())
    {
        check_emulator(file)?;
    }
    if !program.is_absolute() {
        let found = hydra_sandbox::trusted_bin::resolve(&program.to_string_lossy());
        let found = found.ok_or_else(|| {
            let text = format!("{}: no such system program", program.display());
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, text)
        })?;
        return Ok(Trusted::new(found.as_os_str()));
    }
    check_emulator(program)?;
    Ok(Trusted::new(program.as_os_str()))
}

/// The launcher again: for an update, after a crash and for the X11 retry.
#[cfg(target_os = "linux")]
pub fn relaunch_self(program: &Path) -> Trusted {
    Trusted::new(program.as_os_str())
}

/// Sends a signal to a process, or with `group` to its process group.
#[cfg(target_os = "linux")]
pub fn signal(pid: u32, group: bool, signal: i32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // 0, 1 and -1 would reach other processes
    if pid < 2 || crate::test_mode::block("signal to a process") {
        return false;
    }
    // SAFETY: plain system call.
    unsafe { libc::kill(if group { -pid } else { pid }, signal) == 0 }
}

#[cfg(target_os = "linux")]
fn xdg_open(target: &OsStr) -> std::io::Result<Child> {
    if crate::test_mode::block("open with the desktop") {
        return Err(std::io::Error::other("test mode"));
    }
    let opener = hydra_sandbox::trusted_bin::resolve("xdg-open")
        .ok_or_else(|| std::io::Error::other("xdg-open is not installed"))?;
    let mut command = Trusted::new(opener.as_os_str());
    remove_hydra_appimage_environment(&mut command.0);
    command
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// Opens a web page in the browser. Any other scheme is refused: the desktop
/// can start a program for it.
#[cfg(target_os = "linux")]
pub fn open_web_link(url: &str) -> std::io::Result<Child> {
    let url = crate::external_url::external_url_to_open(url)
        .ok_or_else(|| std::io::Error::other("not a web address"))?;
    xdg_open(url.as_ref())
}

/// Opens an existing folder in the file manager. A file is refused: its default
/// handler can run it outside the sandbox.
#[cfg(target_os = "linux")]
pub fn open_folder(path: &Path) -> std::io::Result<Child> {
    let folder = path.canonicalize()?;
    if !folder.is_dir() {
        return Err(std::io::ErrorKind::NotADirectory.into());
    }
    xdg_open(folder.as_os_str())
}

/// A program the app ships and runs headless (7-Zip): runs in
/// test mode too.
pub fn shipped(program: impl AsRef<OsStr>) -> Command {
    command(program)
}

/// One of the operating system's own read-only tools, at an absolute
/// path (`%SystemRoot%\System32\reg.exe`): runs in test mode too.
pub fn system(program: impl AsRef<Path>) -> Command {
    debug_assert!(program.as_ref().is_absolute());
    command(program.as_ref())
}

/// `%SystemRoot%\System32\<name>` (Windows).
pub fn system32(name: &str) -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&root).join("System32").join(name)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn only_web_pages_and_folders_open() {
        for url in [
            "file:///home/u/x.desktop",
            "steam://run/1",
            "/bin/sh",
            "javascript:1",
            "",
        ] {
            assert!(open_web_link(url).is_err(), "{url}");
        }
        for path in ["/bin/sh", "/etc/passwd", "/nonexistent"] {
            assert!(open_folder(Path::new(path)).is_err(), "{path}");
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods, reason = "proves that the start fails")]
    fn an_unreviewed_command_cannot_start() {
        assert!(command("/usr/bin/true").status().is_err());
        assert!(shipped("/usr/bin/true").status().is_err());
        assert!(system("/usr/bin/true").status().is_err());
        assert!(emulator("true", &[]).unwrap().status().unwrap().success());
        assert!(emulator("no-such-emulator", &[]).is_err());
        assert!(!signal(1, true, 0) && !signal(0, false, 0));
    }
}
