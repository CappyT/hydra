//! Where the saves of a game are. Only these folders are scanned and written.

use std::io;
use std::path::{Path, PathBuf};

use hydra_sandbox::hostile_fs::Root;
use hydra_sandbox::paths::{self, HostDirs};
use hydra_sandbox::registry;

use crate::error::{Error, Result};

const MAX_REGISTRY: u64 = 64 << 20;

#[derive(Debug, Clone)]
pub enum SaveLocation {
    /// A Windows game: its Wine prefix. A restore needs the `user.reg` that Wine
    /// writes at the first start.
    Wine { prefix: PathBuf },
    /// A Linux game: its sandbox home. A game without the sandbox saves in the
    /// home of the user, which must never be passed here.
    Native { home: PathBuf },
    /// A classic: the emulator runs on the host. `folders` are the save folders
    /// of that emulator and nothing broader, `home` is the home of the user.
    Classic {
        home: PathBuf,
        folders: Vec<PathBuf>,
    },
}

/// A save folder as the user knows it, and its real path.
#[derive(Debug, Clone)]
pub(crate) struct Folder {
    pub given: PathBuf,
    pub real: PathBuf,
}

/// Parts that do not exist yet are kept as they are.
fn canonical(path: &Path) -> io::Result<PathBuf> {
    match (path.canonicalize(), path.parent(), path.file_name()) {
        (Err(error), Some(parent), Some(name)) if error.kind() == io::ErrorKind::NotFound => {
            Ok(canonical(parent)?.join(name))
        }
        (result, ..) => result,
    }
}

pub(crate) fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::refused(format!("The path is not UTF-8: {}", path.display())))
}

impl SaveLocation {
    pub(crate) fn is_wine(&self) -> bool {
        matches!(self, Self::Wine { .. })
    }

    /// The checked folders. The one of a prefix or a sandbox home is created.
    pub(crate) fn folders(&self, dirs: &HostDirs) -> Result<Vec<Folder>> {
        let own = match self {
            Self::Wine { prefix } => prefix,
            Self::Native { home } => home,
            Self::Classic { folders, .. } => {
                return folders
                    .iter()
                    .map(|given| match given.is_absolute() {
                        true => Ok(Folder {
                            given: given.clone(),
                            real: canonical(given)?,
                        }),
                        false => Err(Error::refused("Save folders must be absolute")),
                    })
                    .collect();
            }
        };
        let own = [(own.clone(), true)];
        let opened = paths::open_writable(&own, &registry::writable(), dirs)?;
        let folders = opened.into_iter().map(|folder| Folder {
            given: folder.path,
            real: folder.real,
        });
        Ok(folders.collect())
    }

    /// The home that the paths of a backup refer to. A restore on another device
    /// replaces it with the home there.
    pub(crate) fn home(&self) -> Result<String> {
        match self {
            Self::Wine { prefix } => wine_user_home(prefix),
            Self::Native { home } | Self::Classic { home, .. } => {
                Ok(text(&canonical(home)?)?.to_string())
            }
        }
    }
}

/// `USERPROFILE` in the registry of the prefix, such as `C:/users/steamuser`.
fn wine_user_home(prefix: &Path) -> Result<String> {
    let bytes = Root::open(prefix)?.read(Path::new("user.reg"), MAX_REGISTRY)?;
    let registry = String::from_utf8_lossy(&bytes);
    let profile = registry
        .lines()
        .map(str::trim)
        .skip_while(|line| !line.starts_with("[Volatile Environment]"))
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| line.strip_prefix("\"USERPROFILE\"=\"")?.strip_suffix('"'))
        .unwrap_or_default();
    let parts: Vec<&str> = profile
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect();
    match parts.is_empty() {
        true => Err(Error::refused("User profile not found in user.reg")),
        false => Ok(parts.join("/")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn reads_the_profile_of_the_prefix() {
        let dir = test_dir("registry");
        let profile = |registry: &str| {
            fs::write(dir.join("user.reg"), registry).unwrap();
            wine_user_home(&dir)
        };
        let registry = "WINE REGISTRY Version 2\n\n[Environment] 17\n\"USERPROFILE\"=\"C:\\\\wrong\"\n\n[Volatile Environment] 1700000000\n#time=1d\n\"APPDATA\"=\"C:\\\\x\"\n\"USERPROFILE\"=\"C:\\\\users\\\\steamuser\"\n\n[Volatile Environment\\\\0] 1\n";
        assert_eq!(profile(registry).unwrap(), "C:/users/steamuser");
        assert_eq!(
            profile(&registry.replace('\n', "\r\n")).unwrap(),
            "C:/users/steamuser"
        );
        assert!(profile("[Environment]\n\"USERPROFILE\"=\"C:\\\\x\"\n").is_err());
        assert!(profile("[Volatile Environment]\n\"USERPROFILE\"=\"\"\n").is_err());

        fs::write(dir.join("outside"), registry).unwrap();
        fs::remove_file(dir.join("user.reg")).unwrap();
        symlink(dir.join("outside"), dir.join("user.reg")).unwrap();
        assert!(wine_user_home(&dir).is_err(), "a link");
    }

    #[test]
    fn a_missing_folder_keeps_its_real_parent() {
        let dir = test_dir("canonical");
        fs::create_dir(dir.join("real")).unwrap();
        symlink(dir.join("real"), dir.join("link")).unwrap();
        assert_eq!(
            canonical(&dir.join("link/a/b")).unwrap(),
            dir.join("real/a/b")
        );
    }
}
