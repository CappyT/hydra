//! Every child process the app starts goes through here.
//!
//! In a test run (`test_mode::account_writes_blocked`) [`command`] refuses
//! the program: the `Command` it gives back can't start (its program name
//! holds a nul byte, so `spawn`, `output` and `status` fail with
//! `InvalidInput` before any path search), and the refusal is logged once
//! per program ("test mode: blocked process <name>"). That covers game and
//! emulator executables, installers, version probes, `--help` calls,
//! scanners, Wine / umu / Proton queries, shells, openers and anything
//! else found in the user's folders or on PATH. A normal run gets the plain
//! `Command`.
//!
//! [`shipped`] is for the programs the app itself ships and runs headless
//! (7-Zip), and [`system`] for the operating system's
//! own read-only tools at an absolute path (Windows' `reg.exe` and
//! `attrib.exe`): neither is refused.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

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

#[cfg(target_os = "linux")]
fn xdg_open(target: &OsStr) -> std::io::Result<std::process::Child> {
    if crate::test_mode::block("open with the desktop") {
        return Err(std::io::Error::other("test mode"));
    }
    let opener = hydra_sandbox::trusted_bin::resolve("xdg-open")
        .ok_or_else(|| std::io::Error::other("xdg-open is not installed"))?;
    let mut command = Command::new(opener);
    remove_hydra_appimage_environment(&mut command);
    command
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
}

/// Opens a web page in the browser. Any other scheme is refused: the desktop
/// can start a program for it.
#[cfg(target_os = "linux")]
pub fn open_web_link(url: &str) -> std::io::Result<std::process::Child> {
    let url = crate::external_url::external_url_to_open(url)
        .ok_or_else(|| std::io::Error::other("not a web address"))?;
    xdg_open(url.as_ref())
}

/// Opens an existing folder in the file manager. A file is refused: its default
/// handler can run it outside the sandbox.
#[cfg(target_os = "linux")]
pub fn open_folder(path: &Path) -> std::io::Result<std::process::Child> {
    let folder = path.canonicalize()?;
    if !folder.is_dir() {
        return Err(std::io::ErrorKind::NotADirectory.into());
    }
    xdg_open(folder.as_os_str())
}

/// A program the app ships and runs headless (7-Zip): runs in
/// test mode too.
pub fn shipped(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

/// One of the operating system's own read-only tools, at an absolute
/// path (`%SystemRoot%\System32\reg.exe`): runs in test mode too.
pub fn system(program: impl AsRef<Path>) -> Command {
    debug_assert!(program.as_ref().is_absolute());
    Command::new(program.as_ref())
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
}
