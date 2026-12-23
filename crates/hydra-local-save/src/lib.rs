//! Save backups without an account, in the format of the Electron fork.
//!
//! A backup is a tar of a ludusavi folder and a JSON file that describes it,
//! kept in a [`Storage`]. [`Engine`] makes backups, restores them and decides
//! what to do before a launch. It changes no game record and shows nothing: the
//! caller stores the marker that it returns and tells the user.
//!
//! Save folders are under the control of the game, and a backup can come from
//! anywhere. So ludusavi runs in the scan profile of the sandbox, and a restore
//! writes only below the folders of a [`SaveLocation`].

#![cfg(target_os = "linux")]

mod artifact;
mod engine;
mod error;
mod local;
mod location;
mod planner;
mod rclone;
mod restore;
mod scan;
mod scratch;
mod storage;

pub use artifact::{Artifact, GameId};
pub use engine::{BackedUp, Engine, Game, LaunchSync, SyncState};
pub use error::{Error, Result};
pub use local::LocalFolder;
pub use location::SaveLocation;
pub use planner::{DEFAULT_BACKUPS_TO_KEEP, backups_to_keep, later};
pub use rclone::Rclone;
pub use scan::{Ludusavi, Report, custom_path, set_custom_path};
pub use storage::{Storage, Tar};

/// A folder of one unit test, removed at its end.
#[cfg(test)]
pub(crate) struct TestDir(std::path::PathBuf);

#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> TestDir {
    let dir = std::env::temp_dir().join(format!("hydra-local-save-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    TestDir(dir.canonicalize().unwrap())
}

#[cfg(test)]
impl std::ops::Deref for TestDir {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
