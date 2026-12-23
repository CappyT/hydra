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
        let target = executable.canonicalize().ok()?;
        // A game can replace a folder of its install with a link to a folder of
        // the user. The parent of the executable is then that folder, so the
        // install stays the answer, and the start fails inside the sandbox.
        (strictly_inside(&root.canonicalize().ok()?, &real)
            && (strictly_inside(&real, &target)
                || strictly_inside(&install, &normalize(executable))))
        .then_some(install)
    };
    install().unwrap_or(own)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_planted_link_does_not_move_the_game_folder() {
        let dir = crate::test_dir("game-dir");
        let (root, user) = (dir.join("Downloads"), dir.join("Projects"));
        std::fs::create_dir_all(root.join("g")).unwrap();
        std::fs::create_dir(&user).unwrap();
        std::fs::write(user.join("run"), "").unwrap();
        std::os::unix::fs::symlink(&user, root.join("g/bin")).unwrap();
        let found = resolve(&root.join("g/bin/run"), Some((&root, "g")));
        assert_eq!(found, root.join("g"));
    }
}
