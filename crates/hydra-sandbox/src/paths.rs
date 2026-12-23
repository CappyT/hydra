//! Which host folders a sandbox may get as a writable bind.

use std::ffi::OsString;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{self as rfs, FileType, Mode, OFlags};
use rustix::io::Errno;

use crate::error::{Result, SandboxError};
use crate::grants;

/// The host folders that the guard protects.
#[derive(Debug, Clone)]
pub struct HostDirs {
    pub home: PathBuf,
    /// Launcher state. After the migration there are two: this launcher's own
    /// folder and the one of the Electron app, which holds the imported games.
    pub user_data: Vec<PathBuf>,
    pub runtime: Option<PathBuf>,
    /// Every folder that a game of the library can write. A link in one of them
    /// can come from the game, also when that game does not run now.
    pub games: Vec<PathBuf>,
}

/// Removable media mounts (udisks, the SD card of a Steam Deck) hold games.
const RUN_MEDIA: &str = "/run/media";

/// The folders inside the launcher state that hold game data.
pub const LAUNCHER_GAME_DIRS: [&str; 4] =
    ["sandbox-homes", "wine-prefixes", "wine-prefix", "Downloads"];

/// The only hidden home folders that a game may get: where the stores keep
/// games and prefixes. Their client trees stay out: the Steam root holds the
/// client's programs and `steam.pipe`, a command channel to the client, which
/// runs without a sandbox.
const HIDDEN_HOME_GAME_DIRS: [&str; 8] = [
    ".wine",
    ".steam/steam/steamapps",
    ".steam/root/steamapps",
    ".local/share/Steam/steamapps",
    ".local/share/lutris",
    ".local/share/bottles/bottles",
    ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps",
    ".var/app/com.valvesoftware.Steam/data/Steam/steamapps",
];

const SECRETS: [&str; 19] = [
    ".ssh",
    ".gnupg",
    ".aws",
    ".kube",
    ".mozilla",
    ".netrc",
    ".git-credentials",
    ".bashrc",
    ".profile",
    ".zshrc",
    ".local/bin",
    "bin",
    ".local/share/umu",
    ".local/share/lutris/runners",
    ".local/share/lutris/runtime",
    ".config/systemd",
    ".config/autostart",
    ".config/gh",
    ".config/rclone",
];

/// The real path. Components that do not exist yet are kept as they are.
fn canonical(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match (path.parent(), path.file_name()) {
                (Some(parent), Some(name)) => Ok(canonical(parent)?.join(name)),
                _ => Err(error),
            }
        }
        result => result,
    }
}

/// A folder that stays open from its check to its bind. A name could point to
/// another folder a moment later, a descriptor cannot.
#[derive(Debug)]
pub struct Opened {
    /// The name that the program sees.
    pub path: PathBuf,
    pub real: PathBuf,
    pub fd: OwnedFd,
}

/// Where an open file is.
fn location(fd: &OwnedFd) -> io::Result<PathBuf> {
    std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd()))
}

/// What to do with a part of a path that does not exist.
#[derive(Clone, Copy, PartialEq)]
enum Missing {
    Create,
    Keep,
    Fail,
}

/// Resolves `path` one part after the other. Each part stays open while the next
/// one is resolved. A link in one of the `hostile` folders, which a sandboxed
/// program can write, must end inside that folder. Returns the last part that
/// exists and the real path.
fn walk(path: &Path, hostile: &[PathBuf], missing: Missing) -> io::Result<(OwnedFd, PathBuf)> {
    const MAX_LINKS: usize = 40;
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let root = || rfs::open("/", flags | OFlags::DIRECTORY, Mode::empty());
    let refuse = |why: String| io::Error::new(io::ErrorKind::PermissionDenied, why);
    let parts = |path: &Path| -> Vec<OsString> {
        let parts = path.components().filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_owned()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        });
        parts.rev().collect()
    };
    // O_PATH does not mount what systemd or autofs mounts at the first use
    let _ = path.join(".").metadata();
    let mut current = root()?;
    let mut pending = parts(path);
    let mut must_stay_in: Vec<(&PathBuf, PathBuf)> = Vec::new();
    let stays = |real: &Path, limits: &[(&PathBuf, PathBuf)]| match limits
        .iter()
        .find(|(folder, _)| !real.starts_with(folder))
    {
        Some((folder, link)) => Err(refuse(format!(
            "the link {} leaves {}, which a game can write",
            link.display(),
            folder.display()
        ))),
        None => Ok(()),
    };
    let mut links = 0;
    while let Some(name) = pending.pop() {
        let next = match rfs::openat(&current, &name, flags, Mode::empty()) {
            Err(Errno::NOENT) if missing != Missing::Fail => {
                // a link must not make the launcher create a folder elsewhere
                let mut here = location(&current)?;
                stays(&here, &must_stay_in)?;
                if missing == Missing::Keep {
                    here.push(name);
                    if pending.iter().any(|part| part == "..") {
                        return Err(Errno::NOENT.into());
                    }
                    here.extend(pending.iter().rev());
                    return Ok((current, here));
                }
                match rfs::mkdirat(&current, &name, Mode::from_raw_mode(0o755)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
                rfs::openat(&current, &name, flags, Mode::empty())?
            }
            next => next?,
        };
        if FileType::from_raw_mode(rfs::fstat(&next)?.st_mode) != FileType::Symlink {
            current = next;
            continue;
        }
        links += 1;
        if links > MAX_LINKS {
            return Err(Errno::LOOP.into());
        }
        let here = location(&current)?;
        let limits = hostile.iter().filter(|folder| here.starts_with(folder));
        must_stay_in.extend(limits.map(|folder| (folder, here.join(&name))));
        let target = rfs::readlinkat(&next, "", Vec::new())?;
        let target = PathBuf::from(OsString::from_vec(target.into_bytes()));
        if target.is_absolute() {
            current = root()?;
        }
        pending.extend(parts(&target));
    }
    let real = location(&current)?;
    stays(&real, &must_stay_in)?;
    Ok((current, real))
}

fn refused(path: &Path) -> impl Fn(io::Error) -> SandboxError {
    move |error| SandboxError::refused(format!("Sandbox refuses {}: {error}", path.display()))
}

/// The real path. An error when a link in one of the `hostile` folders leaves
/// that folder.
pub fn resolve(path: &Path, hostile: &[PathBuf]) -> Result<PathBuf> {
    match walk(path, hostile, Missing::Keep) {
        Ok((_, real)) => Ok(real),
        Err(error) if error.get_ref().is_some() => Err(refused(path)(error)),
        Err(_) => Err(SandboxError::refused(format!(
            "Sandbox cannot resolve path: {}",
            path.display()
        ))),
    }
}

/// Opens a file or folder that must exist. `hostile` are real folders.
pub fn open(path: &Path, hostile: &[PathBuf]) -> Result<Opened> {
    let (fd, real) = walk(path, hostile, Missing::Fail).map_err(refused(path))?;
    Ok(Opened {
        path: path.into(),
        real,
        fd,
    })
}

/// The real folders in which a link is not trusted: those of the library, those
/// that a sandbox ever got, those in the launcher state and `others`, which
/// running sandboxes can write.
pub fn hostile(dirs: &HostDirs, others: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut known = dirs.games.clone();
    for state in &dirs.user_data {
        known.extend(LAUNCHER_GAME_DIRS.map(|dir| state.join(dir)));
        known.extend(grants::all(state).map_err(|error| {
            SandboxError::refused(format!("Cannot read the folders of the games: {error}"))
        })?);
    }
    known.sort();
    known.dedup();
    let known = known.iter().filter_map(|path| canonical(path).ok());
    let mut all: Vec<PathBuf> = known.chain(others.iter().cloned()).collect();
    all.sort();
    all.dedup();
    Ok(all)
}

/// Opens every folder that a sandbox gets read-write, and checks what it
/// opened. A folder that does not exist is created when its flag says so, else
/// left out. `others` are the real folders that running sandboxes can write.
pub fn open_writable(
    writable: &[(PathBuf, bool)],
    others: &[PathBuf],
    dirs: &HostDirs,
) -> Result<Vec<Opened>> {
    let guard = Guard::new(dirs)?;
    let mut hostile = hostile(dirs, others)?;
    hostile.extend(writable.iter().filter_map(|(path, _)| canonical(path).ok()));
    for (path, _) in writable {
        guard.check(path, &hostile)?;
    }
    let mut opened = Vec::new();
    for (path, create) in writable {
        let missing = match create {
            true => Missing::Create,
            false => Missing::Fail,
        };
        let (fd, real) = match walk(path, &hostile, missing) {
            Err(error) if !create && error.kind() == io::ErrorKind::NotFound => continue,
            result => result.map_err(refused(path))?,
        };
        guard.check_real(&real, path)?;
        opened.push(Opened {
            path: path.clone(),
            real,
            fd,
        });
    }
    Ok(opened)
}

/// Opens a file of the user that the program may read, with the checks of a
/// writable folder.
pub fn open_readable(path: &Path, others: &[PathBuf], dirs: &HostDirs) -> Result<Opened> {
    let guard = Guard::new(dirs)?;
    let hostile = hostile(dirs, others)?;
    guard.check(path, &hostile)?;
    let opened = open(path, &hostile)?;
    guard.check_real(&opened.real, path)?;
    Ok(opened)
}

/// Refuses a path that is a broad mount, a runtime or kernel tree, a secret,
/// launcher state or an unknown hidden folder, also through a symlink. Refuses a
/// link that a game of the library can have made too.
pub fn check(target: &Path, dirs: &HostDirs) -> Result<()> {
    Guard::new(dirs)?.check(target, &hostile(dirs, &[])?)
}

/// The desktop folder: its usual name and the one that the user set.
fn desktop_folders(home: &Path) -> Vec<PathBuf> {
    let mut folders = vec![home.join("Desktop")];
    let settings = std::fs::read_to_string(home.join(".config/user-dirs.dirs"));
    let settings = settings.unwrap_or_default();
    let own = settings
        .lines()
        .filter_map(|line| line.trim().strip_prefix("XDG_DESKTOP_DIR="));
    for name in own.map(|value| value.trim_matches('"')) {
        match name.strip_prefix("$HOME") {
            Some(rest) => folders.push(home.join(rest.trim_start_matches('/'))),
            None => folders.push(name.into()),
        }
    }
    folders.retain(|folder| folder.is_absolute());
    folders
}

/// The folders that pass [`check`].
pub fn allowed(folders: Vec<PathBuf>, dirs: &HostDirs) -> Result<Vec<PathBuf>> {
    let (mut guard, hostile) = (Guard::new(dirs)?, hostile(dirs, &[])?);
    // the Electron app gave such a folder to a game
    guard.launcher.clear();
    let allowed = |folder: &PathBuf| guard.check(folder, &hostile).is_ok();
    Ok(folders.into_iter().filter(allowed).collect())
}

fn real(path: &Path) -> Result<PathBuf> {
    canonical(path).map_err(|_| {
        SandboxError::refused(format!("Sandbox cannot resolve path: {}", path.display()))
    })
}

/// The real protected folders, resolved once for many checks.
struct Guard {
    home: PathBuf,
    states: Vec<PathBuf>,
    run: PathBuf,
    run_media: PathBuf,
    system: Vec<PathBuf>,
    broad: Vec<PathBuf>,
    secrets: Vec<PathBuf>,
    game_dirs: Vec<PathBuf>,
    hidden_game_dirs: Vec<PathBuf>,
    launcher: Vec<PathBuf>,
}

impl Guard {
    fn new(dirs: &HostDirs) -> Result<Guard> {
        let home = real(&dirs.home)?;
        let states = dirs
            .user_data
            .iter()
            .map(|dir| real(dir))
            .collect::<Result<Vec<_>>>()?;
        let run = real(Path::new("/run"))?;
        // These trees hold the session and system buses, agent and display sockets
        // and the roots of other processes.
        let mut system = ["/proc", "/sys", "/dev"]
            .iter()
            .map(|tree| real(Path::new(tree)))
            .collect::<Result<Vec<_>>>()?;
        if let Some(runtime) = &dirs.runtime {
            system.push(real(runtime)?);
        }
        let mut broad = vec![home.clone(), real(Path::new("/tmp"))?, run.clone()];
        broad.extend(system.iter().cloned());
        // shortcuts are here, and a click starts them without a sandbox
        for desktop in desktop_folders(&home) {
            broad.push(real(&desktop)?);
        }
        for state in &states {
            broad.push(state.clone());
            broad
                .extend(["sandbox-homes", "wine-prefixes", "Downloads"].map(|dir| state.join(dir)));
        }
        let below_home = |names: &[&str]| -> Result<Vec<PathBuf>> {
            names.iter().map(|name| real(&home.join(name))).collect()
        };
        let own = states.iter();
        Ok(Guard {
            run_media: real(Path::new(RUN_MEDIA))?,
            secrets: below_home(&SECRETS)?,
            hidden_game_dirs: below_home(&HIDDEN_HOME_GAME_DIRS)?,
            game_dirs: own
                .flat_map(|state| LAUNCHER_GAME_DIRS.map(|dir| state.join(dir)))
                .collect(),
            launcher: grants::launcher_files(),
            home,
            states,
            run,
            system,
            broad,
        })
    }

    fn check(&self, target: &Path, hostile: &[PathBuf]) -> Result<()> {
        if !target.is_absolute() || target.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(SandboxError::refused("Sandbox paths must be absolute"));
        }
        // The kernel resolves "link/.." through the link and a lexical check does
        // not, so the checked folder and the bound folder could differ.
        if target.components().any(|part| part == Component::ParentDir) {
            return Err(SandboxError::refused(format!(
                "Sandbox refuses a path with '..': {}",
                target.display()
            )));
        }
        self.check_real(&resolve(target, hostile)?, target)
    }

    /// [`Guard::check`] for a path without links. `target` is its name for the
    /// message.
    fn check_real(&self, candidate: &Path, target: &Path) -> Result<()> {
        let shown = target.display();
        let refuse = |reason: &str| Err(SandboxError::refused(format!("{reason}: {shown}")));
        if candidate.parent().is_none() {
            return refuse("Sandbox refuses the filesystem root");
        }

        if self.system.iter().any(|tree| candidate.starts_with(tree))
            || (candidate.starts_with(&self.run) && !candidate.starts_with(&self.run_media))
        {
            return refuse("Sandbox refuses runtime or kernel path");
        }

        if self.broad.iter().any(|root| root.starts_with(candidate)) {
            return refuse("Sandbox refuses broad host directory");
        }

        if self.launcher.iter().any(|file| file.starts_with(candidate)) {
            return refuse(
                "Hydra itself is in this folder, and a game could replace it. \
                 Move the game to a folder of its own",
            );
        }

        for secret in &self.secrets {
            if candidate.starts_with(secret) || secret.starts_with(candidate) {
                return refuse("Sandbox refuses sensitive host path");
            }
        }

        let is_game_dir = self.game_dirs.iter().any(|dir| candidate.starts_with(dir));
        if !is_game_dir && self.states.iter().any(|state| candidate.starts_with(state)) {
            return refuse("Sandbox refuses launcher state");
        }

        // Hidden entries of the home hold shell, session and tool configuration
        // where a writable bind could plant code. No list names them all.
        let hidden = candidate
            .strip_prefix(&self.home)
            .ok()
            .and_then(|rest| rest.components().next())
            .is_some_and(|first| first.as_os_str().as_encoded_bytes().starts_with(b"."));
        if hidden && !is_game_dir {
            if self
                .hidden_game_dirs
                .iter()
                .any(|dir| candidate.starts_with(dir))
            {
                return Ok(());
            }
            return refuse("Sandbox refuses hidden home path");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn setup(name: &str) -> (crate::TestDir, PathBuf, PathBuf, HostDirs) {
        let dir = crate::test_dir(name);
        let (game, user) = (dir.join("game"), dir.join("Documents"));
        std::fs::create_dir_all(game.join("a")).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        let dirs = HostDirs {
            home: dir.join("home"),
            user_data: vec![dir.join("home/.config/data")],
            runtime: None,
            games: Vec::new(),
        };
        (dir, game, user, dirs)
    }

    #[test]
    fn a_link_cannot_leave_a_folder_of_a_sandbox() {
        let (_dir, game, user, dirs) = setup("walk");
        let new = |path: PathBuf| (path, true);
        let open =
            |inner: &str| open_writable(&[new(game.clone()), new(game.join(inner))], &[], &dirs);
        let opened = open("a/new/pfx").unwrap();
        assert_eq!(opened[1].real, game.join("a/new/pfx"));
        assert!(game.join("a/new/pfx").is_dir());
        symlink("a", game.join("inside")).unwrap();
        assert_eq!(open("inside").unwrap()[1].real, game.join("a"));
        symlink(&user, game.join("b")).unwrap();
        symlink("../Documents", game.join("c")).unwrap();
        for bad in ["b", "b/pfx", "c/x"] {
            assert!(open(bad).unwrap_err().is_refusal(), "{bad}");
        }
        assert_eq!(std::fs::read_dir(&user).unwrap().count(), 0);
        // the link is in a folder that another running sandbox writes
        let planted = [new(game.join("b"))];
        assert!(open_writable(&planted, std::slice::from_ref(&game), &dirs).is_err());
        // the game that made the link does not run
        let library = HostDirs {
            games: vec![game.clone()],
            ..dirs.clone()
        };
        let refusal = open_writable(&planted, &[], &library).unwrap_err();
        let link = game.join("b").display().to_string();
        assert!(refusal.to_string().contains(&link), "{refusal}");
        assert!(check(&game.join("b/pfx"), &library).is_err());
        assert!(check(&game.join("b"), &dirs).is_ok());
        assert!(check(&game.join("inside/new"), &library).is_ok());
        assert!(open_readable(&game.join("b"), &[], &library).is_err());
        // a missing folder is not made without the flag
        let missing = [(game.join("a/none"), false)];
        assert!(open_writable(&missing, &[], &dirs).unwrap().is_empty());
        assert!(!game.join("a/none").exists());
        // a link that the user made, in a folder of the user, is fine
        let own = game.with_file_name("own");
        symlink(&user, &own).unwrap();
        assert_eq!(
            open_writable(&[new(own)], &[game.clone()], &library).unwrap()[0].real,
            user
        );
    }

    #[test]
    fn a_swap_never_opens_a_folder_of_the_user() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (_dir, game, user, dirs) = setup("swap");
        std::fs::create_dir(game.join("x")).unwrap();
        symlink(&user, game.join("y")).unwrap();
        let folders = [(game.clone(), false), (game.join("x"), false)];
        let stop = AtomicBool::new(false);
        let (mut opened, mut refused) = (0, 0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let flags = rfs::RenameFlags::EXCHANGE;
                while !stop.load(Ordering::Relaxed) {
                    let (x, y) = (game.join("x"), game.join("y"));
                    rfs::renameat_with(rfs::CWD, x, rfs::CWD, y, flags).unwrap();
                }
            });
            let _stop = crate::Stop(&stop);
            for _ in 0..3000 {
                match open_writable(&folders, &[], &dirs) {
                    Ok(opened_now) => {
                        let real = location(&opened_now[1].fd).unwrap();
                        assert!(real.starts_with(&game), "{}", real.display());
                        opened += 1;
                    }
                    Err(_) => refused += 1,
                }
            }
        });
        assert!(
            opened > 0 && refused > 0,
            "{opened} opened, {refused} refused"
        );
    }

    #[test]
    fn a_loose_program_on_the_desktop_does_not_get_it() {
        let dir = crate::test_dir("desktop");
        let home = dir.join("home");
        for name in ["Desktop", "Scrivania/Game", ".config"] {
            std::fs::create_dir_all(home.join(name)).unwrap();
        }
        let setting = "# made by xdg\nXDG_DESKTOP_DIR=\"$HOME/Scrivania\"\n";
        std::fs::write(home.join(".config/user-dirs.dirs"), setting).unwrap();
        let dirs = HostDirs {
            home: home.clone(),
            user_data: vec![home.join(".config/data")],
            runtime: None,
            games: Vec::new(),
        };
        assert!(check(&home.join("Desktop"), &dirs).is_err());
        assert!(check(&home.join("Scrivania"), &dirs).is_err());
        assert!(check(&home.join("Scrivania/Game"), &dirs).is_ok());
    }
}
