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

/// Holds the first folder or file of `name` below `base`, and removes what can
/// redirect the engine there. An error when a game that can write there runs.
#[cfg(target_os = "linux")]
pub fn enter(base: &Path, name: &Path) -> Result<Hold, String> {
    let path = crate::removal::inside(base, name).ok_or("The download has an invalid name")?;
    let Some(Component::Normal(first)) = name.components().next() else {
        return Err("The download has an invalid name".into());
    };
    let top = base.join(first);
    let hold = hydra_sandbox::registry::quiet(std::slice::from_ref(&top))
        .ok_or("A game that can change this download runs. Close it first.")?;
    // a game that ran before can have put a link in the way to the folder
    let state = hydra_db::paths::native_user_data().ok_or("The data folder is not known")?;
    let granted = hydra_sandbox::grants::all(&state).map_err(|error| error.to_string())?;
    let granted: Vec<_> = granted
        .iter()
        .filter_map(|folder| folder.canonicalize().ok())
        .collect();
    hydra_sandbox::paths::resolve(base, &granted).map_err(|error| error.to_string())?;
    match top.symlink_metadata() {
        Ok(found) if found.is_dir() => {
            hydra_sandbox::links::sanitize(&top).map_err(|error| error.to_string())?;
        }
        Ok(found) if !found.is_file() => {
            return Err(format!("{} is not a folder or a file", top.display()));
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("{}: {error}", path.display()));
        }
        _ => {}
    }
    Ok(hold)
}

#[cfg(not(target_os = "linux"))]
pub fn enter(_base: &Path, _name: &Path) -> Result<Hold, String> {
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
        std::os::unix::fs::symlink(dir.join("secret"), game.join("data.bin")).unwrap();
        let hold = enter(&dir.join("downloads"), Path::new("game/part.rar")).unwrap();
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
