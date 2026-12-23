//! Removes the symbolic links that leave a folder.
//!
//! An archive can plant a link to the home folder and then write through it,
//! also from a nested archive. The sandbox stops 7-Zip; this sweep stops the
//! launcher and every later step.

use std::io;
use std::path::{Component, Path, PathBuf};

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
    )
}

/// Resolves the target as the kernel does: existing parts through the real
/// path, the first missing part and the rest by name. By name alone,
/// `dot/../x` with `dot -> .` looks as if it stays inside.
fn resolve(link: &Path, target: &Path) -> io::Result<PathBuf> {
    let mut current = link.parent().unwrap_or(Path::new("/")).to_path_buf();
    let mut missing = false;
    for part in target.components() {
        match part {
            Component::ParentDir => drop(current.pop()),
            Component::Normal(name) if missing => current.push(name),
            Component::Normal(name) => {
                let next = current.join(name);
                current = match next.canonicalize() {
                    Ok(real) => real,
                    Err(error) if is_missing(&error) => {
                        missing = true;
                        next
                    }
                    Err(error) => return Err(error),
                };
            }
            _ => {}
        }
    }
    Ok(current)
}

fn escapes(root: &Path, link: &Path) -> io::Result<bool> {
    let target = link.read_link()?;
    if target.is_absolute() {
        return Ok(true);
    }
    match link.canonicalize() {
        Ok(real) => Ok(!real.starts_with(root)),
        Err(error) if is_missing(&error) => Ok(!resolve(link, &target)?.starts_with(root)),
        Err(error) => Err(error),
    }
}

/// Read-only system folders that a release can link to, as `/usr/lib`.
const SYSTEM: [&str; 2] = ["/usr", "/etc"];

/// Whether the link ends at an existing file inside `root` or a system folder.
fn is_harmless(root: &Path, link: &Path) -> bool {
    link.canonicalize().is_ok_and(|real| {
        real.starts_with(root) || SYSTEM.iter().any(|folder| real.starts_with(folder))
    })
}

/// Everything below `root`, without the folders themselves, that `remove`
/// picks.
fn pass(
    root: &Path,
    remove: &dyn Fn(&Path, std::fs::FileType) -> io::Result<bool>,
) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = match folder.read_dir() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if remove(&entry.path(), kind)? {
                found.push(entry.path());
            }
        }
    }
    // Removed at the end: a link through another one would otherwise be judged
    // by the order of the folder.
    for link in &found {
        std::fs::remove_file(link)?;
    }
    Ok(found)
}

/// Removes every link below `root` that is absolute or resolves outside it, and
/// nothing else. It never follows a link. Passes repeat, because the end of a
/// chain can change when one of its links goes.
pub fn remove_escaping(root: &Path) -> io::Result<Vec<PathBuf>> {
    sweep(root, |root, path, kind| {
        Ok(kind.is_symlink() && escapes(root, path)?)
    })
}

/// Removes everything that can redirect or stall the launcher in a folder that
/// a sandboxed program wrote: links that do not end inside it or in a system
/// folder, pipes, sockets and devices. Call it while no such program runs.
pub fn sanitize(root: &Path) -> io::Result<Vec<PathBuf>> {
    sweep(root, |root, path, kind| {
        Ok(!kind.is_file() && !(kind.is_symlink() && is_harmless(root, path)))
    })
}

fn sweep(
    root: &Path,
    remove: impl Fn(&Path, &Path, std::fs::FileType) -> io::Result<bool>,
) -> io::Result<Vec<PathBuf>> {
    let root = match root.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        root => root?,
    };
    let mut removed = Vec::new();
    loop {
        let found = pass(&root, &|path, kind| remove(&root, path, kind))?;
        if found.is_empty() {
            if !removed.is_empty() {
                log::warn!("removed from {}: {removed:?}", root.display());
            }
            return Ok(removed);
        }
        removed.extend(found);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn setup(name: &str) -> (crate::TestDir, PathBuf, PathBuf) {
        let dir = crate::test_dir(name);
        let (root, outside) = (dir.join("root"), dir.join("outside"));
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret"), "x").unwrap();
        (dir, root, outside)
    }

    fn swept(root: &Path) -> Vec<PathBuf> {
        let mut removed = remove_escaping(root).unwrap();
        removed.sort();
        removed
    }

    #[test]
    fn absolute_links_go() {
        let (_dir, root, outside) = setup("links-absolute");
        symlink(&outside, root.join("out")).unwrap();
        symlink(root.join("sub"), root.join("in")).unwrap();
        assert_eq!(swept(&root), [root.join("in"), root.join("out")]);
        assert!(outside.join("secret").exists());
    }

    #[test]
    fn climbing_links_go_at_any_depth() {
        let (_dir, root, _) = setup("links-climb");
        symlink("../outside", root.join("up")).unwrap();
        symlink("../../../outside", root.join("sub/deep/up")).unwrap();
        symlink("../../autostart-missing", root.join("sub/gone")).unwrap();
        assert_eq!(swept(&root).len(), 3);
    }

    #[test]
    fn chains_are_followed() {
        let (_dir, root, _) = setup("links-chain");
        symlink("../outside", root.join("hop")).unwrap();
        symlink("hop/secret", root.join("chain")).unwrap();
        remove_escaping(&root).unwrap();
        assert!(!root.join("hop").is_symlink() && !root.join("chain").is_symlink());
    }

    #[test]
    fn a_dangling_link_through_an_inner_link_goes() {
        let (_dir, root, _) = setup("links-dangling");
        symlink(".", root.join("dot")).unwrap();
        symlink("dot/../escaped-new", root.join("sneaky")).unwrap();
        assert_eq!(swept(&root), [root.join("sneaky")]);
        assert!(root.join("dot").is_symlink());
    }

    #[test]
    fn inner_links_stay() {
        let (_dir, root, _) = setup("links-inner");
        std::fs::write(root.join("sub/file"), "data").unwrap();
        for (target, link) in [
            ("sub/file", "ok"),
            ("deep/../file", "sub/ok"),
            ("sub/not-yet", "dangling"),
            (".", "loop"),
            ("ring-b", "ring-a"),
            ("ring-a", "ring-b"),
        ] {
            symlink(target, root.join(link)).unwrap();
        }
        assert!(swept(&root).is_empty());
    }

    #[test]
    fn files_stay_and_links_are_not_entered() {
        let (_dir, root, outside) = setup("links-files");
        std::fs::write(root.join("game.exe"), "binary").unwrap();
        symlink(outside.join("secret"), outside.join("absolute")).unwrap();
        symlink("../outside", root.join("into")).unwrap();
        assert_eq!(swept(&root), [root.join("into")]);
        assert_eq!(std::fs::read(root.join("game.exe")).unwrap(), b"binary");
        assert!(root.join("sub/deep").is_dir() && outside.join("absolute").is_symlink());
    }

    #[test]
    fn a_port_folder_keeps_only_files_and_harmless_links() {
        let (_dir, root, outside) = setup("links-port");
        std::fs::write(root.join("sub/libport.so.1"), "").unwrap();
        let real = root.join("sub/libport.so.1");
        symlink(&real, root.join("sub/libport.so")).unwrap();
        symlink("/usr", root.join("system")).unwrap();
        for (target, link) in [
            (outside.join("secret"), "rc"),
            (outside.clone(), "sub/deep/data"),
            (outside.join("new"), "dangling"),
            ("/".into(), "host"),
            ("system/../../outside/x".into(), "lexical"),
        ] {
            symlink(target, root.join(link)).unwrap();
        }
        std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
        assert_eq!(sanitize(&root).unwrap().len(), 6);
        assert!(root.join("sub/libport.so").exists() && root.join("system").exists());
        assert!(outside.join("secret").exists());
    }

    #[test]
    fn the_root_can_be_a_link_or_missing() {
        let (dir, root, _) = setup("links-root");
        let alias = dir.join("alias");
        symlink(&root, &alias).unwrap();
        symlink("sub", root.join("in")).unwrap();
        symlink("../outside", root.join("out")).unwrap();
        assert_eq!(swept(&alias), [root.join("out")]);
        assert!(alias.is_symlink() && root.join("in").is_symlink());
        assert!(swept(&dir.join("missing")).is_empty());
    }
}
