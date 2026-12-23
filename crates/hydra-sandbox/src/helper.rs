//! Starts `hydra-helper`, the part of the launcher that parses hostile data in C
//! and C++, in the closed profile.

use std::ffi::OsString;
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::Arc;

use crate::launch::{self, Output};
use crate::profile::{Bind, Closed};
use crate::registry::Running;

/// A release has it in a folder of its own. A development build has it beside
/// the launcher, and a test program is in `target/debug/deps`.
pub fn program(name: &str) -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let folders = exe.ancestors().skip(1).take(2);
    folders
        .flat_map(|folder| [folder.join("helper").join(name), folder.join(name)])
        .find(|path| path.is_file())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{name} is missing")))?
        .canonicalize()
}

/// Runs one job. It sees `binds`, its input and nothing else of the user.
pub fn start(
    args: impl IntoIterator<Item = OsString>,
    mut binds: Vec<Bind>,
    input: Option<OwnedFd>,
    output: Output,
) -> io::Result<Arc<Running>> {
    let program = program("hydra-helper")?;
    // the libraries of the release, and those of the build container
    let own = program.parent().map(|folder| folder.join("lib"));
    let build = cfg!(debug_assertions).then(|| PathBuf::from("/opt/hydra-ffmpeg/lib"));
    let folders = own.into_iter().chain(build).filter(|path| path.is_dir());
    binds.extend(folders.map(|path| Bind {
        path,
        writable: false,
    }));
    let profile = Closed {
        payload: std::iter::once(program.into_os_string())
            .chain(args)
            .collect(),
        binds,
        chdir: "/".into(),
    };
    let id = "decoder".to_string();
    match input {
        Some(input) => launch::spawn_closed_with_input(profile, id, input, output),
        None => launch::spawn_closed(profile, id, output),
    }
    .map_err(io::Error::other)
}
