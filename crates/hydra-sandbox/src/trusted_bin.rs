//! The only lookup of host programs. `PATH` is never used.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const SYSTEM_DIRS: [&str; 6] = [
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
    "/usr/local/bin",
    "/usr/local/sbin",
];

/// An executable file below `root` whose whole path belongs to root or `owner`
/// and is writable by nobody else.
fn is_trusted(candidate: &Path, root: &Path, owner: u32) -> bool {
    let (Ok(root), Ok(file)) = (root.canonicalize(), candidate.canonicalize()) else {
        return false;
    };
    let executable = file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0);
    file != root
        && file.starts_with(&root)
        && executable
        && rustix::fs::access(&file, rustix::fs::Access::EXEC_OK).is_ok()
        && file.ancestors().all(|path| {
            path.metadata().is_ok_and(|meta| {
                (meta.uid() == 0 || meta.uid() == owner) && meta.mode() & 0o022 == 0
            })
        })
}

fn resolve_in(name: &str, roots: &[(PathBuf, u32)]) -> Vec<PathBuf> {
    if name.is_empty() || name.contains(['/', '\0']) {
        return Vec::new();
    }
    roots
        .iter()
        .map(|(root, owner)| (root.join(name), root, *owner))
        .filter(|(candidate, root, owner)| is_trusted(candidate, root, *owner))
        .map(|(candidate, ..)| candidate)
        .collect()
}

/// The host program `name`. System folders win. `~/.local/bin` is last, for
/// SteamOS, whose system image is read-only.
pub fn resolve(name: &str) -> Option<PathBuf> {
    // the test of a host without this tool in the system folders
    #[cfg(feature = "selftest")]
    if std::env::var("HYDRA_TEST_OWN_TOOL").is_ok_and(|tool| tool == name) {
        return resolve_all(name).pop();
    }
    resolve_all(name).into_iter().next()
}

/// Every trusted program with this name, in the same order.
pub fn resolve_all(name: &str) -> Vec<PathBuf> {
    let mut roots: Vec<(PathBuf, u32)> = SYSTEM_DIRS.map(|dir| (dir.into(), 0)).into();
    if let Some(home) = std::env::var_os("HOME") {
        let own = rustix::process::getuid().as_raw();
        roots.push((Path::new(&home).join(".local/bin"), own));
    }
    resolve_in(name, &roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn finds_system_tools_by_name_only() {
        assert_eq!(resolve("env"), Some("/usr/bin/env".into()));
        for name in [
            "",
            "/usr/bin/env",
            "../bin/env",
            "a\0b",
            "no-such-tool-here",
        ] {
            assert_eq!(resolve(name), None, "{name:?}");
        }
    }

    #[test]
    fn rejects_files_that_others_can_change() {
        let own = rustix::process::getuid().as_raw();
        let dir = crate::test_dir("trusted-bin");
        let root = dir.join("bin");
        std::fs::create_dir(&root).unwrap();
        let file = root.join("tool");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        let mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        mode(&file, 0o644);
        assert!(!is_trusted(&file, &root, own), "not executable");
        mode(&file, 0o777);
        assert!(!is_trusted(&file, &root, own), "writable by others");
        mode(&file, 0o755);
        // an ancestor such as /tmp can be writable by others, so only the
        // negative cases are certain here
        let link = root.join("link");
        std::os::unix::fs::symlink("/usr/bin/env", &link).unwrap();
        assert!(!is_trusted(&link, &root, own), "leaves the root");
        mode(&root, 0o777);
        assert!(!is_trusted(&file, &root, own), "folder writable by others");
    }
}
