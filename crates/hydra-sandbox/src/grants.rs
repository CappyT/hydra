//! Every folder that a sandbox ever got read-write.
//!
//! The records of the library change: a download record goes away, or the user
//! picks another executable. A link that a game left behind stays, so the list
//! only grows. It is in the launcher state, which no sandbox can write.

use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::registry;

/// Below the launcher state: the folders that a sandbox got.
const GRANTED: &str = "sandbox/granted-folders";
/// The folders and files that a download or a port made.
const MADE: &str = "sandbox/made-folders";

/// The folders in the list of the launcher state `state`.
pub fn all(state: &Path) -> io::Result<Vec<PathBuf>> {
    read(&state.join(GRANTED))
}

fn read(list: &Path) -> io::Result<Vec<PathBuf>> {
    let bytes = match std::fs::read(list) {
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

/// The files that start the launcher the next time.
pub fn launcher_files() -> Vec<PathBuf> {
    let image = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let files = image.into_iter().chain(std::env::current_exe().ok());
    files.filter_map(|file| file.canonicalize().ok()).collect()
}

/// Whether `path` holds the launcher `file`, or has a name beside it that an
/// update, a rollback or an old shortcut starts.
fn starts_launcher(file: &Path, path: &Path) -> bool {
    let name = |path: &Path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.trim_start_matches('.').to_lowercase()
    };
    let beside = || {
        let other = name(path);
        let versioned = other.starts_with("hydralauncher") && other.contains(".appimage");
        file.parent() == path.parent() && (versioned || other.starts_with(&name(file)))
    };
    file.starts_with(path) || beside()
}

/// Whether `folder` belongs to the system and the user cannot change it. The
/// bind of a game is no more writable than that.
pub fn of_the_system(folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let own = rustix::process::getuid().as_raw();
    folder.starts_with("/usr")
        && folder.metadata().is_ok_and(|found| found.uid() != own)
        && rustix::fs::access(folder, rustix::fs::Access::WRITE_OK).is_err()
}

/// The real folders in the list of this launcher that a game could write.
pub fn granted() -> io::Result<Vec<PathBuf>> {
    let state = own_state().ok_or_else(|| io::Error::other("the data folder is not known"))?;
    let folders = all(&state)?;
    let real = folders
        .iter()
        .filter_map(|folder| folder.canonicalize().ok());
    Ok(real.filter(|folder| !of_the_system(folder)).collect())
}

/// Refuses `path` when a link that a game left on the way, or in its last part,
/// leads out of the folder of that game. Returns the real path.
pub fn check(path: &Path) -> Result<PathBuf, String> {
    let granted = granted().map_err(|error| error.to_string())?;
    crate::paths::resolve(path, &granted).map_err(|error| error.to_string())
}

/// For work of the launcher by path on something that a game may have written:
/// [`check`], and until the result is dropped no sandbox runs that can write
/// `path` or the entries beside it.
pub fn enter(path: &Path) -> Result<registry::Held, String> {
    hold(path, || check(path))
}

/// [`enter`] for the removal of `path`: its last part can be a link, and the
/// caller must not follow it.
pub fn reach(path: &Path) -> Result<registry::Held, String> {
    let parent = path.parent().unwrap_or(Path::new("/"));
    hold(path, || {
        Ok(check(parent)?.join(path.file_name().unwrap_or_default()))
    })
}

/// Holds the real path. A game that ran can have changed it before the hold.
fn hold(path: &Path, real: impl Fn() -> Result<PathBuf, String>) -> Result<registry::Held, String> {
    let before = real()?;
    if launcher_files()
        .iter()
        .any(|file| starts_launcher(file, &before))
    {
        return Err(format!("{} holds Hydra itself", path.display()));
    }
    let held = registry::quiet_real(vec![before.clone()])
        .ok_or_else(|| format!("A game that can change {} runs.", path.display()))?;
    match real()? == before {
        true => Ok(held),
        false => Err(format!("{} changed", path.display())),
    }
}

/// Whether nothing is at `path`, or something that Hydra made. The list of
/// [`all`] is no answer: it also has folders of the user that a game got.
pub fn is_ours(path: &Path) -> io::Result<bool> {
    let found = match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        found => found?,
    };
    if found.is_dir() && path.read_dir()?.next().is_none() {
        return Ok(true);
    }
    let state = own_state().ok_or_else(|| io::Error::other("the data folder is not known"))?;
    let real = path.canonicalize()?;
    Ok(read(&state.join(MADE))?.iter().any(|folder| {
        let known = folder.canonicalize();
        path == folder || known.is_ok_and(|known| real.starts_with(known))
    }))
}

/// Before the launcher writes to a name that a server or a torrent chose: it
/// must not be a folder of the user. A removal deletes only what [`is_ours`].
pub fn claim(path: &Path) -> Result<(), String> {
    let failed = |error: io::Error| format!("{}: {error}", path.display());
    if !is_ours(path).map_err(failed)? {
        return Err(format!(
            "{} is there already and is not from Hydra. Rename it or choose another folder.",
            path.display()
        ));
    }
    let state = own_state().ok_or("The data folder is not known")?;
    let path = [path.to_path_buf()];
    append(&state.join(MADE), &path).map_err(failed)?;
    remember(&state, &path).map_err(failed)
}

/// After Hydra deleted or moved `path`: a later folder there is not from Hydra.
pub fn forget(path: &Path) -> io::Result<()> {
    let _list = LIST.lock().unwrap_or_else(|error| error.into_inner());
    let state = own_state().ok_or_else(|| io::Error::other("the data folder is not known"))?;
    let file = state.join(MADE);
    let mut made = read(&file)?;
    let before = made.len();
    made.retain(|known| known != path);
    if made.len() == before {
        return Ok(());
    }
    let new = file.with_extension("new");
    let bytes = made
        .iter()
        .flat_map(|known| [b"\0", known.as_os_str().as_bytes(), b"\0"].concat());
    std::fs::write(&new, bytes.collect::<Vec<u8>>())?;
    std::fs::rename(new, file)
}

/// What an earlier version made, known from its records. Only the first call
/// has an effect: later the records can name a folder of the user.
pub fn adopt(state: &Path, folders: &[PathBuf]) -> io::Result<()> {
    match state.join(MADE).exists() {
        true => Ok(()),
        false => append(&state.join(MADE), folders),
    }
}

/// Adds `folders` to the list.
pub fn remember(state: &Path, folders: &[PathBuf]) -> io::Result<()> {
    append(&state.join(GRANTED), folders)
}

static LIST: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn append(file: &Path, folders: &[PathBuf]) -> io::Result<()> {
    let _list = LIST.lock().unwrap_or_else(|error| error.into_inner());
    let known: std::collections::HashSet<PathBuf> = read(file)?.into_iter().collect();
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
    std::fs::create_dir_all(file.parent().unwrap_or(file))?;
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
    fn no_download_gets_a_name_of_the_launcher() {
        let file = Path::new("/apps/hydralauncher-5.0.4.AppImage");
        let taken = |path: &str| starts_launcher(file, Path::new(path));
        assert!(taken("/apps") && taken("/apps/hydralauncher-5.0.4.AppImage"));
        assert!(taken("/apps/hydralauncher-5.0.3.AppImage"));
        assert!(taken("/apps/.hydralauncher-5.0.4.AppImage.hydra-old"));
        assert!(!taken("/apps/hydralauncher-notes") && !taken("/apps/Game"));
        assert!(!taken("/dl/hydralauncher-5.0.3.AppImage"));
    }

    #[test]
    fn the_list_grows_and_survives_a_cut_write() {
        let state = crate::test_dir("grants");
        let path = |name: &str| PathBuf::from(name);
        assert!(all(&state).unwrap().is_empty());
        remember(&state, &[path("/a"), path("/b\nc")]).unwrap();
        remember(&state, &[path("/a")]).unwrap();
        let mut list = std::fs::OpenOptions::new()
            .append(true)
            .open(state.join(GRANTED))
            .unwrap();
        list.write_all(b"\0/cut").unwrap();
        remember(&state, &[path("/d")]).unwrap();
        let found = all(&state).unwrap();
        assert_eq!(found, ["/a", "/b\nc", "/cut", "/d"].map(path));
    }

    /// A game that RUNS swaps a folder with a link while the launcher asks for
    /// it. No answer may be a hold: the game can still change the folder.
    #[test]
    fn a_swap_gets_no_hold() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let Some(state) = std::env::var_os("HYDRA_USER_DATA") else {
            return;
        };
        let dir = crate::test_dir("swap");
        let (game, user) = (dir.join("games/a"), dir.join("Documents"));
        std::fs::create_dir_all(game.join("port")).unwrap();
        std::fs::create_dir_all(user.join("mine")).unwrap();
        remember(state.as_ref(), std::slice::from_ref(&game)).unwrap();
        std::os::unix::fs::symlink(&user, game.join("other")).unwrap();
        // what `launch::start` takes for a sandbox with this folder
        let _running = registry::starting(std::slice::from_ref(&game)).unwrap();
        assert!(
            enter(&game.join("port")).is_err(),
            "without a swap it is refused"
        );
        let stop = AtomicBool::new(false);
        let (mut entered, mut reached, mut refused) = (0, 0, 0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    rustix::fs::renameat_with(
                        rustix::fs::CWD,
                        game.join("port"),
                        rustix::fs::CWD,
                        game.join("other"),
                        rustix::fs::RenameFlags::EXCHANGE,
                    )
                    .unwrap();
                }
            });
            let _stop = crate::Stop(&stop);
            for _ in 0..5000 {
                match enter(&game.join("port")) {
                    Ok(_) => entered += 1,
                    Err(_) => refused += 1,
                }
                if reach(&game.join("port")).is_ok() {
                    reached += 1;
                }
            }
        });
        println!("enter: {entered} holds, {refused} refused; reach: {reached} holds");
        assert_eq!((entered, reached), (0, 0), "a hold beside a running game");
    }
}
