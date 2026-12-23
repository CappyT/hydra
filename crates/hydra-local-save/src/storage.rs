use std::path::{Path, PathBuf};

use crate::artifact::{Artifact, GameId};
use crate::error::Result;
use crate::scratch::Scratch;

/// The tar of a backup on this computer. A copy that was made for the caller is
/// removed with this value.
#[derive(Debug)]
pub struct Tar {
    pub path: PathBuf,
    pub(crate) _copy: Option<Scratch>,
}

/// Where backups are kept: `<shop>-<objectId>/<uuid>.tar` and `.json`.
pub trait Storage: Send + Sync {
    /// An error means that the backups are unknown. A game without backups is an
    /// empty list. A file that does not describe a backup of the game is skipped.
    fn list(&self, game: &GameId) -> Result<Vec<Artifact>>;

    /// Stores the tar, then the metadata: a listed backup always has its tar.
    fn upload(&self, tar: &Path, artifact: &Artifact) -> Result<()>;

    fn download(&self, artifact: &Artifact) -> Result<Tar>;

    /// Removes the metadata, then the tar.
    fn delete(&self, artifact: &Artifact) -> Result<()>;

    /// Changes the stored metadata.
    fn update(&self, artifact: &Artifact, change: &dyn Fn(&mut Artifact)) -> Result<()>;

    /// Checks that the storage works. Returns its name for the user.
    fn test(&self) -> Result<String>;

    fn rename(&self, artifact: &Artifact, label: &str) -> Result<()> {
        self.update(artifact, &|artifact| artifact.label = Some(label.into()))
    }

    /// Protects a backup from retention, or ends the protection.
    fn set_frozen(&self, artifact: &Artifact, frozen: bool) -> Result<()> {
        self.update(artifact, &|artifact| artifact.is_frozen = frozen)
    }
}
