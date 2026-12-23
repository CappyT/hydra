//! Which host folders a sandbox may get as a writable bind.

use std::ffi::OsString;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{self as rfs, FileType, Mode, OFlags};
use rustix::io::Errno;

use crate::error::{Result, SandboxError};

/// The host folders that the guard protects.
#[derive(Debug, Clone)]
pub struct HostDirs {
    pub home: PathBuf,
    /// Launcher state. After the migration there are two: this launcher's own
    /// folder and the one of the Electron app, which holds the imported games.
    pub user_data: Vec<PathBuf>,
    pub runtime: Option<PathBuf>,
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

/// Resolves `path` one part after the other and creates what is missing. Each
/// part stays open while the next one is resolved. A link in one of the
/// `hostile` folders, which a sandboxed program can write, must end inside that
/// folder.
fn walk(path: &Path, hostile: &[PathBuf]) -> io::Result<(OwnedFd, PathBuf)> {
    const MAX_LINKS: usize = 40;
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let root = || rfs::open("/", flags | OFlags::DIRECTORY, Mode::empty());
    let refuse = |why| io::Error::new(io::ErrorKind::PermissionDenied, why);
    let parts = |path: &Path| -> Vec<OsString> {
        let parts = path.components().filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_owned()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        });
        parts.rev().collect()
    };
    let mut current = root()?;
    let mut pending = parts(path);
    let mut must_stay_in: Vec<&PathBuf> = Vec::new();
    let mut links = 0;
    while let Some(name) = pending.pop() {
        let next = match rfs::openat(&current, &name, flags, Mode::empty()) {
            Err(Errno::NOENT) => {
                // a link must not make the launcher create a folder elsewhere
                let here = location(&current)?;
                if must_stay_in.iter().any(|folder| !here.starts_with(folder)) {
                    return Err(refuse("a link leaves the folder of the game"));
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
            return Err(refuse("too many links"));
        }
        let here = location(&current)?;
        must_stay_in.extend(hostile.iter().filter(|folder| here.starts_with(folder)));
        let target = rfs::readlinkat(&next, "", Vec::new())?;
        let target = PathBuf::from(OsString::from_vec(target.into_bytes()));
        if target.is_absolute() {
            current = root()?;
        }
        pending.extend(parts(&target));
    }
    let real = location(&current)?;
    if must_stay_in.iter().any(|folder| !real.starts_with(folder)) {
        return Err(refuse("a link leaves the folder of the game"));
    }
    Ok((current, real))
}

/// Opens every folder that a sandbox gets read-write, and checks what it
/// opened. `others` are the real folders that running sandboxes can write.
pub fn open_writable(
    writable: &[PathBuf],
    others: &[PathBuf],
    dirs: &HostDirs,
) -> Result<Vec<Opened>> {
    let mut hostile = others.to_vec();
    for path in writable {
        check(path, dirs)?;
        hostile.extend(canonical(path));
    }
    writable
        .iter()
        .map(|path| {
            let (fd, real) = walk(path, &hostile).map_err(|error| {
                SandboxError::refused(format!("Sandbox refuses {}: {error}", path.display()))
            })?;
            check_real(&real, path, dirs)?;
            Ok(Opened {
                path: path.clone(),
                real,
                fd,
            })
        })
        .collect()
}

/// Refuses a path that is a broad mount, a runtime or kernel tree, a secret,
/// launcher state or an unknown hidden folder, also through a symlink.
pub fn check(target: &Path, dirs: &HostDirs) -> Result<()> {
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
    check_real(&real(target)?, target, dirs)
}

fn real(path: &Path) -> Result<PathBuf> {
    canonical(path).map_err(|_| {
        SandboxError::refused(format!("Sandbox cannot resolve path: {}", path.display()))
    })
}

/// [`check`] for a path without links. `target` is its name for the message.
fn check_real(candidate: &Path, target: &Path, dirs: &HostDirs) -> Result<()> {
    let shown = target.display();
    let refuse = |reason: &str| Err(SandboxError::refused(format!("{reason}: {shown}")));
    if candidate.parent().is_none() {
        return refuse("Sandbox refuses the filesystem root");
    }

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
    if system.iter().any(|tree| candidate.starts_with(tree))
        || (candidate.starts_with(&run) && !candidate.starts_with(real(Path::new(RUN_MEDIA))?))
    {
        return refuse("Sandbox refuses runtime or kernel path");
    }

    let mut broad = vec![home.clone(), real(Path::new("/tmp"))?, run];
    broad.extend(system);
    for state in &states {
        broad.push(state.clone());
        broad.extend(["sandbox-homes", "wine-prefixes", "Downloads"].map(|dir| state.join(dir)));
    }
    if broad.iter().any(|root| root.starts_with(candidate)) {
        return refuse("Sandbox refuses broad host directory");
    }

    for secret in SECRETS {
        let secret = real(&home.join(secret))?;
        if candidate.starts_with(&secret) || secret.starts_with(candidate) {
            return refuse("Sandbox refuses sensitive host path");
        }
    }

    let game_dirs: Vec<PathBuf> = states
        .iter()
        .flat_map(|state| LAUNCHER_GAME_DIRS.map(|dir| state.join(dir)))
        .collect();
    let is_game_dir = game_dirs.iter().any(|dir| candidate.starts_with(dir));
    if !is_game_dir && states.iter().any(|state| candidate.starts_with(state)) {
        return refuse("Sandbox refuses launcher state");
    }

    // Hidden entries of the home hold shell, session and tool configuration
    // where a writable bind could plant code. No list names them all.
    let hidden = candidate
        .strip_prefix(&home)
        .ok()
        .and_then(|rest| rest.components().next())
        .is_some_and(|first| first.as_os_str().as_encoded_bytes().starts_with(b"."));
    if hidden && !is_game_dir {
        for dir in HIDDEN_HOME_GAME_DIRS {
            if candidate.starts_with(real(&home.join(dir))?) {
                return Ok(());
            }
        }
        return refuse("Sandbox refuses hidden home path");
    }
    Ok(())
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
        };
        (dir, game, user, dirs)
    }

    #[test]
    fn a_link_cannot_leave_a_folder_of_a_sandbox() {
        let (_dir, game, user, dirs) = setup("walk");
        let open = |inner: &str| open_writable(&[game.clone(), game.join(inner)], &[], &dirs);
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
        let planted = [game.join("b/pfx")];
        assert!(open_writable(&planted, std::slice::from_ref(&game), &dirs).is_err());
        // a link that the user made, in a folder of the user, is fine
        let own = game.with_file_name("own");
        symlink(&user, &own).unwrap();
        assert_eq!(
            open_writable(&[own], &[game.clone()], &dirs).unwrap()[0].real,
            user
        );
    }

    #[test]
    fn a_swap_never_opens_a_folder_of_the_user() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (_dir, game, user, dirs) = setup("swap");
        std::fs::create_dir(game.join("x")).unwrap();
        symlink(&user, game.join("y")).unwrap();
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
            for _ in 0..3000 {
                match open_writable(&[game.clone(), game.join("x")], &[], &dirs) {
                    Ok(folders) => {
                        let real = location(&folders[1].fd).unwrap();
                        assert!(real.starts_with(&game), "{}", real.display());
                        opened += 1;
                    }
                    Err(_) => refused += 1,
                }
            }
            stop.store(true, Ordering::Relaxed);
        });
        assert!(
            opened > 0 && refused > 0,
            "{opened} opened, {refused} refused"
        );
    }
}
