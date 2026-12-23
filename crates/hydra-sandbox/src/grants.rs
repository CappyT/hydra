//! Every folder that a sandbox ever got read-write.
//!
//! The records of the library change: a download record goes away, or the user
//! picks another executable. A link that a game left behind stays, so the list
//! only grows. It is in the launcher state, which no sandbox can write.

use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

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
