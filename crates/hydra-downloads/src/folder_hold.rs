//! Downloads and seeds against the sandboxes that can write their files.
//!
//! The download engines work by path. A program in a sandbox could put a link in
//! the place of a file: the engine would write outside the folder, or send a
//! file of the user to a peer. So an engine holds the folder as long as it can
//! have a file open there, and no sandbox that can write it runs meanwhile.

use std::path::{Component, Path};

#[cfg(target_os = "linux")]
pub type Hold = hydra_sandbox::registry::Held;
#[cfg(not(target_os = "linux"))]
pub type Hold = ();

/// Holds `name` below `base`. An error when a game that can write there runs, or
/// when a game left a link on the way.
#[cfg(target_os = "linux")]
pub fn reach(base: &Path, name: &Path) -> Result<Hold, String> {
    let path = crate::removal::inside(base, name).ok_or("The download has an invalid name")?;
    hydra_sandbox::grants::reach(&path)
}

/// Holds the first folder or file of `name` below `base`, and removes what can
/// redirect the engine there.
#[cfg(target_os = "linux")]
pub fn enter(base: &Path, name: &Path) -> Result<Hold, String> {
    crate::removal::inside(base, name).ok_or("The download has an invalid name")?;
    let Some(Component::Normal(first)) = name.components().next() else {
        return Err("The download has an invalid name".into());
    };
    let top = base.join(first);
    let hold = reach(base, Path::new(first))?;
    // The content comes from a server or a peer, so it is as little trusted as
    // the folder of a game: no emulator starts from there.
    hydra_sandbox::grants::claim(&top)?;
    remove_part_links(base)?;
    match top.symlink_metadata() {
        Ok(found) if found.is_dir() => {
            hydra_sandbox::links::sanitize(&top).map_err(|error| error.to_string())?;
        }
        Ok(found) if !found.is_file() => {
            return Err(format!("{} is not a folder or a file", top.display()));
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("{}: {error}", top.display()));
        }
        _ => {}
    }
    Ok(hold)
}

/// libtorrent keeps the pieces of files that the user did not select in
/// `.<info hash>.parts` beside the torrent, and follows a link there.
#[cfg(target_os = "linux")]
fn remove_part_links(base: &Path) -> Result<(), String> {
    let entries = match base.read_dir() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries.map_err(|error| format!("{}: {error}", base.display()))?,
    };
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let part = name.starts_with('.') && name.ends_with(".parts");
        // libtorrent cannot open a folder, and stops with an error
        let harmless = |kind: std::fs::FileType| kind.is_file() || kind.is_dir();
        if part && !entry.file_type().is_ok_and(harmless) {
            std::fs::remove_file(entry.path())
                .map_err(|error| format!("{}: {error}", entry.path().display()))?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn enter(_base: &Path, _name: &Path) -> Result<Hold, String> {
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn reach(_base: &Path, _name: &Path) -> Result<Hold, String> {
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use hydra_sandbox::registry;

    #[test]
    fn planted_links_go_and_the_folder_stays_held() {
        let dir = std::env::temp_dir().join(format!("hydra-hold-{}", std::process::id()));
        let game = dir.join("downloads/game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(dir.join("secret"), "x").unwrap();
        let first = || enter(&dir.join("downloads"), Path::new("game/part.rar"));
        std::fs::write(game.join("save"), "of the user").unwrap();
        assert!(first().unwrap_err().contains("not from Hydra"));
        let state = hydra_sandbox::grants::own_state().unwrap();
        hydra_sandbox::grants::remember(&state, std::slice::from_ref(&game)).unwrap();
        assert!(first().is_err(), "a game got it, Hydra did not make it");
        std::fs::remove_file(game.join("save")).unwrap();
        hydra_sandbox::grants::claim(&game).unwrap();
        std::os::unix::fs::symlink(dir.join("secret"), game.join("data.bin")).unwrap();
        let parts = dir.join("downloads/.0123456789abcdef.parts");
        std::os::unix::fs::symlink(dir.join("secret"), &parts).unwrap();
        let hold = enter(&dir.join("downloads"), Path::new("game/part.rar")).unwrap();
        assert!(!parts.is_symlink());
        assert!(!game.join("data.bin").is_symlink() && dir.join("secret").exists());
        assert!(registry::held(&[dir.join("downloads")]));
        assert!(!registry::held(&[dir.join("downloads/other")]));
        drop(hold);
        assert!(!registry::held(&[game]));
        std::os::unix::fs::symlink(&dir, dir.join("downloads/planted")).unwrap();
        for bad in ["planted", "planted/x", "../secret", "/etc", "", "."] {
            assert!(
                enter(&dir.join("downloads"), Path::new(bad)).is_err(),
                "{bad}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
