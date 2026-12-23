//! Downloads and seeds against the sandboxes that can write their files.
//!
//! The download engines work by path. A program in a sandbox could put a link in
//! the place of a file: the engine would write outside the folder, or send a
//! file of the user to a peer. So the two never work on one folder together.

use std::path::{Path, PathBuf};

use super::*;

/// The folder of a download. A single file directly in the downloads folder
/// has no folder that a game gets.
fn folder(download: &Download) -> Option<PathBuf> {
    torrent::target_path(download, None)
}

/// Before an engine opens the files of a download.
#[cfg(target_os = "linux")]
pub(super) fn prepare(download: &Download) -> Result<(), String> {
    let Some(folder) = folder(download) else {
        return Ok(());
    };
    let _quiet = hydra_sandbox::registry::quiet(std::slice::from_ref(&folder))
        .ok_or("The game runs. Close it first.")?;
    if folder.is_dir() {
        hydra_sandbox::links::sanitize(&folder).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub(super) fn prepare(download: &Download) -> Result<(), String> {
    let _ = folder(download);
    Ok(())
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[cfg(target_os = "linux")]
impl Manager {
    /// Called before a sandbox starts that can write `writable`. Refuses while a
    /// download writes there, and stops the seeds of these files.
    pub fn before_sandbox(&self, writable: &Path) -> Result<(), String> {
        let active = {
            let core = self.core();
            core.downloading_id.clone()
        };
        let shares =
            |download: &Download| folder(download).is_some_and(|folder| overlap(&folder, writable));
        if let Some(download) = active.and_then(|id| layout::get(&self.db, &id))
            && shares(&download)
        {
            return Err(
                "Hydra downloads into the folder of this game. Pause the download first.".into(),
            );
        }
        for download in layout::all(&self.db) {
            if layout::status(&download) != "seeding" || !shares(&download) {
                continue;
            }
            let id = layout::id(&download);
            self.pause_seeding(&id)?;
            let mut suspended = self
                .suspended_seeds
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            suspended.insert(id);
        }
        Ok(())
    }

    /// Seeds again what waited for a sandbox that ended.
    pub(super) fn resume_suspended_seeds(&self) {
        let waiting: Vec<String> = {
            let suspended = self
                .suspended_seeds
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            suspended.iter().cloned().collect()
        };
        for id in waiting {
            let download = layout::get(&self.db, &id);
            let seeds = download.filter(|download| layout::status(download) == "seeding");
            let busy = seeds.as_ref().and_then(folder);
            if busy.is_some_and(|folder| hydra_sandbox::registry::holds(&folder)) {
                continue;
            }
            let mut suspended = self
                .suspended_seeds
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            suspended.remove(&id);
            drop(suspended);
            if let Some(download) = seeds
                && let Err(error) = self.resume_seeding(&download)
            {
                log::warn!("[DownloadManager] {id} does not seed again: {error}");
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn planted_links_go_before_an_engine_starts() {
        let dir = std::env::temp_dir().join(format!("hydra-engine-{}", std::process::id()));
        let game = dir.join("downloads/game");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(dir.join("secret"), "x").unwrap();
        std::os::unix::fs::symlink(dir.join("secret"), game.join("data.bin")).unwrap();
        let download =
            serde_json::json!({"downloadPath": dir.join("downloads"), "folderName": "game"});
        let download = download.as_object().unwrap().clone();
        prepare(&download).unwrap();
        assert!(!game.join("data.bin").is_symlink() && dir.join("secret").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
