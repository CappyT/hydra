//! The manager's part of [`crate::folder_hold`]: seeds make place for a game.

use std::path::PathBuf;

use hydra_sandbox::registry;

use super::*;

/// The folder of a download. A single file directly in the downloads folder
/// has no folder that a game gets.
fn folder(download: &Download) -> Option<PathBuf> {
    torrent::target_path(download, None)
}

impl Manager {
    /// Called before a sandbox starts that can write `writable`. Stops the seeds
    /// of these files, and refuses while a download works there.
    pub fn before_sandbox(&self, writable: &[PathBuf]) -> Result<(), String> {
        let shares = |download: &Download| {
            folder(download)
                .is_some_and(|folder| writable.iter().any(|other| registry::share(&folder, other)))
        };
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
        match registry::held(writable) {
            true => Err(
                "Hydra works on the files of this game. Pause the download or wait until the work ends.".into(),
            ),
            false => Ok(()),
        }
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
            if busy.is_some_and(|folder| registry::holds(&folder)) {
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
