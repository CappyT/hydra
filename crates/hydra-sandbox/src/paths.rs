//! Which host folders a sandbox may get as a writable bind.

use std::io;
use std::path::{Component, Path, PathBuf};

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

/// Refuses a folder that is inside another writable one by its name, and
/// outside it by its real path. The program of the last session can have put a
/// link there, and [`check`] accepts ordinary folders of the user.
pub fn check_nested(writable: &[PathBuf]) -> Result<()> {
    for inner in writable {
        for outer in writable.iter().filter(|outer| *outer != inner) {
            if !inner.starts_with(outer) {
                continue;
            }
            let real = |path: &Path| {
                canonical(path).map_err(|_| {
                    SandboxError::refused(format!(
                        "Sandbox cannot resolve path: {}",
                        path.display()
                    ))
                })
            };
            if !real(inner)?.starts_with(real(outer)?) {
                return Err(SandboxError::refused(format!(
                    "Sandbox refuses a link out of the game folder: {}",
                    inner.display()
                )));
            }
        }
    }
    Ok(())
}

/// Refuses a path that is a broad mount, a runtime or kernel tree, a secret,
/// launcher state or an unknown hidden folder, also through a symlink.
pub fn check(target: &Path, dirs: &HostDirs) -> Result<()> {
    let shown = target.display();
    let refuse = |reason: &str| Err(SandboxError::refused(format!("{reason}: {shown}")));

    if !target.is_absolute() || target.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(SandboxError::refused("Sandbox paths must be absolute"));
    }
    // The kernel resolves "link/.." through the link and a lexical check does
    // not, so the checked folder and the bound folder could differ.
    if target.components().any(|part| part == Component::ParentDir) {
        return refuse("Sandbox refuses a path with '..'");
    }
    let real = |path: &Path| {
        canonical(path).map_err(|_| {
            SandboxError::refused(format!("Sandbox cannot resolve path: {}", path.display()))
        })
    };
    let candidate = real(target)?;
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
    if broad.iter().any(|root| root.starts_with(&candidate)) {
        return refuse("Sandbox refuses broad host directory");
    }

    for secret in SECRETS {
        let secret = real(&home.join(secret))?;
        if candidate.starts_with(&secret) || secret.starts_with(&candidate) {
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

    #[test]
    fn a_nested_folder_cannot_leave_the_outer_one() {
        let dir = crate::test_dir("nested");
        let (game, user) = (dir.join("game"), dir.join("Projects"));
        std::fs::create_dir_all(game.join("a")).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        let folders = |inner: &str| vec![game.clone(), game.join(inner), user.clone()];
        assert!(check_nested(&folders("a/pfx")).is_ok());
        std::os::unix::fs::symlink(&user, game.join("b")).unwrap();
        assert!(check_nested(&folders("b/pfx")).unwrap_err().is_refusal());
        assert!(check_nested(&folders("b")).is_err());
    }
}
