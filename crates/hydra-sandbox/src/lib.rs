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

/// Ends the loop of a second thread, also when the test fails.
#[cfg(test)]
pub(crate) struct Stop<'a>(pub &'a std::sync::atomic::AtomicBool);

#[cfg(test)]
impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A folder of one unit test, removed at its end.
#[cfg(test)]
pub(crate) struct TestDir(std::path::PathBuf);

#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> TestDir {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("hydra-sandbox-{}-{count}-{name}", std::process::id());
    let dir = std::env::temp_dir().join(name);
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
