//! Every folder that a sandbox ever got read-write.
//!
//! The records of the library change: a download record goes away, or the user
//! picks another executable. A link that a game left behind stays, so the list
//! only grows. It is in the launcher state, which no sandbox can write.

use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::registry;

fn file(state: &Path) -> PathBuf {
    state.join("sandbox/granted-folders")
}

/// The folders in the list of the launcher state `state`.
pub fn all(state: &Path) -> io::Result<Vec<PathBuf>> {
    let bytes = match std::fs::read(file(state)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        bytes => bytes?,
    };
    let names = bytes.split(|byte| *byte == 0);
    let paths = names.map(|name| PathBuf::from(std::ffi::OsString::from_vec(name.to_vec())));
    Ok(paths.filter(|path| path.is_absolute()).collect())
}

/// The state of this launcher. `hydra_db::paths::native_user_data` has the same
/// answer, and a test in hydra-core compares them.
pub fn own_state() -> Option<PathBuf> {
    if let Some(state) = std::env::var_os("HYDRA_USER_DATA") {
        return Some(state.into());
    }
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
    let config = config.filter(|path| path.is_absolute()).or_else(|| {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join(".config"))
    });
    Some(config?.join("hydralauncher-native"))
}

/// The real folders in the list of this launcher.
pub fn granted() -> io::Result<Vec<PathBuf>> {
    let state = own_state().ok_or_else(|| io::Error::other("the data folder is not known"))?;
    let folders = all(&state)?;
    let real = folders
        .iter()
        .filter_map(|folder| folder.canonicalize().ok());
    Ok(real.collect())
}

/// Refuses `path` when a link that a game left on the way, or in its last part,
/// leads out of the folder of that game.
pub fn check(path: &Path) -> Result<(), String> {
    let granted = granted().map_err(|error| error.to_string())?;
    crate::paths::resolve(path, &granted).map_err(|error| error.to_string())?;
    Ok(())
}

/// For work of the launcher by path on something that a game may have written:
/// [`check`], and until the result is dropped no sandbox runs that can write
/// `path` or the entries beside it.
pub fn enter(path: &Path) -> Result<registry::Held, String> {
    let held = hold(path)?;
    check(path)?;
    Ok(held)
}

/// [`enter`] for the removal of `path`: its last part can be a link, and the
/// caller must not follow it.
pub fn reach(path: &Path) -> Result<registry::Held, String> {
    let held = hold(path)?;
    check(path.parent().unwrap_or(Path::new("/")))?;
    Ok(held)
}

fn hold(path: &Path) -> Result<registry::Held, String> {
    registry::quiet(&[path.to_path_buf()])
        .ok_or_else(|| format!("A game that can change {} runs.", path.display()))
}

/// Adds `folders` to the list.
pub fn remember(state: &Path, folders: &[PathBuf]) -> io::Result<()> {
    let known: std::collections::HashSet<PathBuf> = all(state)?.into_iter().collect();
    // a write that a crash cut ends at the next separator
    let mut added = Vec::new();
    for folder in folders.iter().filter(|folder| !known.contains(*folder)) {
        added.push(0);
        added.extend_from_slice(folder.as_os_str().as_bytes());
        added.push(0);
    }
    if added.is_empty() {
        return Ok(());
    }
    let file = file(state);
    std::fs::create_dir_all(file.parent().unwrap_or(state))?;
    let mut list = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?;
    list.write_all(&added)?;
    list.sync_data()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_grows_and_survives_a_cut_write() {
        let state = crate::test_dir("grants");
        let path = |name: &str| PathBuf::from(name);
        assert!(all(&state).unwrap().is_empty());
        remember(&state, &[path("/a"), path("/b\nc")]).unwrap();
        remember(&state, &[path("/a")]).unwrap();
        let mut list = std::fs::OpenOptions::new()
            .append(true)
            .open(file(&state))
            .unwrap();
        list.write_all(b"\0/cut").unwrap();
        remember(&state, &[path("/d")]).unwrap();
        let found = all(&state).unwrap();
        assert_eq!(found, ["/a", "/b\nc", "/cut", "/d"].map(path));
    }
}
