//! Containment of untrusted programs on Linux.
//!
//! Everything that a download, a game folder, a prefix or a remote server
//! controls starts through this crate. It knows nothing about the launcher's
//! interface or database, so it can be read and tested alone.

#![cfg(target_os = "linux")]

mod audio;
pub mod egress;
mod egress_loader;
pub mod env;
pub mod error;
pub mod game_dir;
pub mod grants;
pub mod helper;
pub mod hostile_fs;
pub mod input;
pub mod launch;
pub mod links;
#[cfg(feature = "selftest")]
pub mod matrix;
pub mod network;
pub mod paths;
pub mod profile;
pub mod registry;
pub mod seccomp;
pub mod settings;
mod spawner;
mod tool;
pub mod trusted_bin;

pub use error::{Result, SandboxError};

/// A folder of one unit test, removed at its end.
#[cfg(test)]
pub(crate) struct TestDir(std::path::PathBuf);

#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> TestDir {
    let dir = std::env::temp_dir().join(format!("hydra-sandbox-{}-{name}", std::process::id()));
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
