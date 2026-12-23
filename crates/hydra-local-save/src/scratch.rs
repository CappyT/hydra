//! Temporary folders below the backup folder, and the tar of a backup.

use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Once;

use hydra_sandbox::hostile_fs::Root;
use rustix::fs::FileType;

use crate::artifact::{Artifact, GameId};
use crate::error::{Error, Result};

/// The names start with a dot, so they are never the folder of a game in a
/// [`crate::LocalFolder`] with the same root.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Use {
    Backup,
    Restore,
    Rclone,
}

impl Use {
    const ALL: [Use; 3] = [Use::Backup, Use::Restore, Use::Rclone];

    fn dir(self) -> &'static str {
        match self {
            Use::Backup => ".backup-tmp",
            Use::Restore => ".restore-tmp",
            Use::Rclone => ".rclone-tmp",
        }
    }
}

/// A new empty folder, removed with this value.
#[derive(Debug)]
pub(crate) struct Scratch(PathBuf);

fn purge(backups: &Path) {
    for kind in Use::ALL {
        match fs::remove_dir_all(backups.join(kind.dir())) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                log::warn!("old backup files stay in {}: {error}", kind.dir());
            }
            _ => {}
        }
    }
}

impl Scratch {
    pub fn new(backups: &Path, kind: Use, game: &GameId) -> Result<Scratch> {
        // What exists before the first use comes from a run that crashed.
        static PURGE: Once = Once::new();
        PURGE.call_once(|| purge(backups));
        let name = format!("{}-{}", game.folder()?, Artifact::new_id());
        let dir = backups.join(kind.dir()).join(name);
        fs::create_dir_all(&dir)?;
        // the kernel paths in a sandbox and in the scan result are real ones
        Ok(Scratch(dir.canonicalize()?))
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            log::error!("could not remove {}: {error}", self.0.display());
        }
    }
}

/// Packs the files of `source` into the new file `tar`. The sandboxed scan
/// filled the folder, so a link or a special file in it is an error.
pub(crate) fn pack(source: &Root, tar: &Path) -> Result<()> {
    fn add(source: &Root, dir: &Path, tar: &mut tar::Builder<File>) -> Result<()> {
        for entry in source.entries(dir)? {
            let path = dir.join(&entry.name);
            match entry.kind {
                FileType::Directory => add(source, &path, tar)?,
                FileType::RegularFile => tar.append_file(&path, &mut source.file(&path)?)?,
                _ => return Err(Error::refused("The backup holds a link or a special file")),
            }
        }
        Ok(())
    }
    let mut builder = tar::Builder::new(File::create_new(tar)?);
    // The Electron fork refuses a sparse entry, and could not read a file that
    // keeps the mode 000 of its source.
    builder.sparse(false);
    builder.mode(tar::HeaderMode::Deterministic);
    add(source, Path::new(""), &mut builder)?;
    builder.into_inner()?.sync_all()?;
    Ok(())
}

/// Extracts regular files and folders into `target`, a new empty folder. Any
/// other entry or a path out of the folder is an error.
pub(crate) fn unpack(tar: &Path, target: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(File::open(tar)?);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let kind = entry.header().entry_type();
        let inside = path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
        if !inside || !(kind.is_file() || kind.is_dir()) {
            return Err(Error::refused("Unsafe backup archive entry"));
        }
        let path = target.join(path);
        if kind.is_dir() {
            fs::create_dir_all(&path)?;
        } else {
            fs::create_dir_all(path.parent().unwrap_or(target))?;
            io::copy(&mut entry, &mut File::create_new(&path)?)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use std::os::unix::fs::symlink;

    fn game() -> GameId {
        GameId {
            shop: "steam".into(),
            object_id: "12345".into(),
        }
    }

    #[test]
    fn a_scratch_folder_is_new_reserved_and_removed() {
        let dir = test_dir("scratch");
        let stored = dir.join("steam-12345/x.tar");
        fs::create_dir_all(stored.parent().unwrap()).unwrap();
        fs::write(&stored, "tar").unwrap();
        for kind in Use::ALL {
            let one = Scratch::new(&dir, kind, &game()).unwrap();
            let two = Scratch::new(&dir, kind, &game()).unwrap();
            assert_ne!(*one, *two);
            let relative = one.strip_prefix(&*dir).unwrap().to_owned();
            assert!(relative.to_str().unwrap().starts_with('.'), "{relative:?}");
            fs::write(one.join("file"), "").unwrap();
            let path = one.to_path_buf();
            drop(one);
            assert!(!path.exists() && two.exists());
        }
        assert!(stored.exists());

        for name in ["../x", "..", ""] {
            let bad = GameId {
                object_id: name.into(),
                ..game()
            };
            assert!(Scratch::new(&dir, Use::Backup, &bad).is_err());
        }

        fs::create_dir_all(dir.join(".backup-tmp/steam-1-crashed")).unwrap();
        purge(&dir);
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 1, "only the storage");
    }

    #[test]
    fn a_tar_keeps_long_names_and_sparse_files() {
        let dir = test_dir("tar");
        let long = format!("drive-0/{}/save", "d".repeat(150));
        let source = dir.join("source");
        fs::create_dir_all(source.join(&long).parent().unwrap()).unwrap();
        fs::write(source.join(&long), "long").unwrap();
        File::create(source.join("sparse"))
            .unwrap()
            .set_len(1 << 20)
            .unwrap();
        let tar = dir.join("a.tar");
        pack(&Root::open(&source).unwrap(), &tar).unwrap();
        for entry in tar::Archive::new(File::open(&tar).unwrap())
            .entries()
            .unwrap()
        {
            let entry = entry.unwrap();
            assert_eq!(entry.header().entry_type(), tar::EntryType::Regular);
            assert_eq!(entry.header().mode().unwrap(), 0o644);
        }
        let target = dir.join("target");
        fs::create_dir(&target).unwrap();
        unpack(&tar, &target).unwrap();
        assert_eq!(fs::read(target.join(&long)).unwrap(), b"long");
        assert_eq!(fs::metadata(target.join("sparse")).unwrap().len(), 1 << 20);
        assert!(pack(&Root::open(&source).unwrap(), &tar).is_err(), "exists");
    }

    #[test]
    fn a_link_never_enters_a_tar() {
        let dir = test_dir("tar-link");
        fs::create_dir(dir.join("source")).unwrap();
        fs::write(dir.join("secret"), "secret").unwrap();
        symlink(dir.join("secret"), dir.join("source/save")).unwrap();
        let source = Root::open(&dir.join("source")).unwrap();
        assert!(pack(&source, &dir.join("a.tar")).is_err());
    }

    #[test]
    fn rejects_links_and_paths_out_of_the_folder() {
        let dir = test_dir("untar");
        let entry = |kind: tar::EntryType, name: &str| {
            let mut header = tar::Header::new_ustar();
            header.set_entry_type(kind);
            // written by hand: the crate refuses to build such a name
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            if !kind.is_file() {
                header.set_link_name("/tmp").unwrap();
            }
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            let tar = dir.join("a.tar");
            let mut builder = tar::Builder::new(File::create(&tar).unwrap());
            builder.append(&header, io::empty()).unwrap();
            builder.finish().unwrap();
            let target = dir.join("target");
            let _ = fs::remove_dir_all(&target);
            fs::create_dir(&target).unwrap();
            let result = unpack(&tar, &target);
            assert_eq!(fs::read_dir(&*dir).unwrap().count(), 2, "{name}");
            result
        };
        assert!(entry(tar::EntryType::Regular, "./file").is_ok());
        assert!(entry(tar::EntryType::Regular, "../out").is_err());
        assert!(entry(tar::EntryType::Regular, "a/../../out").is_err());
        assert!(entry(tar::EntryType::Regular, "/tmp/out").is_err());
        assert!(entry(tar::EntryType::Symlink, "escape").is_err());
        assert!(entry(tar::EntryType::Link, "escape").is_err());
        assert!(entry(tar::EntryType::Fifo, "pipe").is_err());
    }
}
