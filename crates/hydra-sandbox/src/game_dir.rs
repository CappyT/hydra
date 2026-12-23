//! The folder that a game gets read-write.

use std::path::{Component, Path, PathBuf};

pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn strictly_inside(parent: &Path, child: &Path) -> bool {
    child != parent && child.starts_with(parent)
}

/// An executable inside the folder of its download gets that whole folder, so
/// `Binaries/Win64/game.exe` sees the assets beside `Binaries`. Any other
/// executable gets its own folder. The downloads root holds other games, so it
/// is never the answer.
pub fn resolve(executable: &Path, download: Option<(&Path, &str)>) -> PathBuf {
    let own = executable.parent().unwrap_or(Path::new("/")).to_path_buf();
    let install = || {
        let (root, folder) = download?;
        if root.as_os_str().is_empty() || folder.is_empty() || !root.is_absolute() {
            return None;
        }
        let root = normalize(root);
        let install = normalize(&root.join(folder));
        if !strictly_inside(&root, &install) {
            return None;
        }
        let real = install.canonicalize().ok()?;
        (strictly_inside(&root.canonicalize().ok()?, &real)
            && strictly_inside(&real, &executable.canonicalize().ok()?))
        .then_some(install)
    };
    install().unwrap_or(own)
}
