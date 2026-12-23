//! File access in folders that a sandboxed process can write.
//!
//! Such a process can put a link, a pipe or an endless file in the place of any
//! file, also between a check and an open. So every path is resolved by the
//! kernel below an open folder (`openat2` with `RESOLVE_BENEATH`), and the
//! checks use the open descriptor.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags, ResolveFlags};

/// An open folder. The path up to it must not be under the control of the
/// sandboxed process: pass the game folder or the prefix, not a folder inside.
#[derive(Debug)]
pub struct Root(OwnedFd);

/// Opens a regular file by its full path: no wait on a pipe, no device. Links
/// are followed, so use it only for data that the launcher parses. A write or a
/// removal needs a [`Root`].
pub fn open_path(path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = rfs::open(path, flags, Mode::empty())?;
    match FileType::from_raw_mode(rfs::fstat(&file)?.st_mode) {
        FileType::RegularFile => Ok(file.into()),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        )),
    }
}

/// The content of a file as [`open_path`] opens it, of at most `limit` bytes.
pub fn read_path(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    read_limited(open_path(path)?, limit)
}

fn read_limited(file: File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "the file is too large",
        ));
    }
    Ok(bytes)
}

/// Removes a file or a folder when its real folder is inside one of `roots`. A
/// link on the way to another place refuses the removal; a link in the place of
/// the file goes, and what it points to stays.
pub fn remove_inside(path: &Path, roots: &[std::path::PathBuf]) -> io::Result<()> {
    let refuse = |why| io::Error::new(io::ErrorKind::PermissionDenied, why);
    let name = path.file_name().ok_or_else(|| refuse("no file name"))?;
    let folder = path.parent().unwrap_or(Path::new("/")).canonicalize()?;
    for root in roots.iter().filter_map(|root| root.canonicalize().ok()) {
        if let Ok(inside) = folder.strip_prefix(&root) {
            return Root::open(&root)?.remove(&inside.join(name));
        }
    }
    Err(refuse("the file is outside the folders of the game"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: std::ffi::OsString,
    pub kind: FileType,
}

fn relative(path: &Path) -> io::Result<&Path> {
    let inside = path
        .components()
        .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    match inside {
        true => Ok(path),
        false => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path must stay inside the folder",
        )),
    }
}

impl Root {
    pub fn open(dir: &Path) -> io::Result<Root> {
        let flags = OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::RDONLY;
        Ok(Root(rfs::open(dir, flags, Mode::empty())?))
    }

    fn open_below(&self, path: &Path, flags: OFlags) -> io::Result<OwnedFd> {
        let path = relative(path)?;
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS;
        let flags = flags | OFlags::CLOEXEC | OFlags::NONBLOCK;
        loop {
            // EAGAIN: a rename happened during the walk
            match rfs::openat2(&self.0, path, flags, Mode::empty(), resolve) {
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
                result => return Ok(result?),
            }
        }
    }

    /// A regular file, for reading. A link as the last part is refused.
    pub fn file(&self, path: &Path) -> io::Result<File> {
        let file = self.open_below(path, OFlags::RDONLY | OFlags::NOFOLLOW)?;
        if FileType::from_raw_mode(rfs::fstat(&file)?.st_mode) != FileType::RegularFile {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a regular file",
            ));
        }
        Ok(file.into())
    }

    /// The content of a file of at most `limit` bytes.
    pub fn read(&self, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
        read_limited(self.file(path)?, limit)
    }

    pub fn read_to_string(&self, path: &Path, limit: u64) -> io::Result<String> {
        String::from_utf8(self.read(path, limit)?)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
    }

    /// The folder `path`, opened below this one.
    pub fn dir(&self, path: &Path) -> io::Result<Root> {
        Ok(Root(
            self.open_below(path, OFlags::RDONLY | OFlags::DIRECTORY)?,
        ))
    }

    /// As [`Root::dir`], and creates what is missing.
    pub fn create_dir(&self, path: &Path) -> io::Result<Root> {
        let mut dir = self.dir(Path::new(""))?;
        for part in relative(path)?.components() {
            let part = Path::new(part.as_os_str());
            match rfs::mkdirat(&dir.0, part, Mode::from_raw_mode(0o755)) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => dir = dir.dir(part)?,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(dir)
    }

    fn parent<'a>(&self, path: &'a Path) -> io::Result<(Root, &'a Path)> {
        let name = relative(path)?
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
        let parent = path.parent().unwrap_or(Path::new(""));
        Ok((self.dir(parent)?, Path::new(name)))
    }

    /// Replaces the file, never what a link in its place points to. The folder
    /// must exist.
    pub fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.replace(path, 0o644, |file| file.write_all(bytes))
    }

    /// As [`Root::write`], with the content from `fill`.
    pub fn replace(
        &self,
        path: &Path,
        mode: u32,
        fill: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (dir, name) = self.parent(path)?;
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let temporary = format!(".hydra-{}-{number}", std::process::id());
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut file: File =
            rfs::openat(&dir.0, &temporary, flags, Mode::from_raw_mode(mode))?.into();
        let result = fill(&mut file)
            .and_then(|()| file.sync_all())
            .and_then(|()| Ok(rfs::renameat(&dir.0, &temporary, &dir.0, name)?));
        if result.is_err() {
            let _ = rfs::unlinkat(&dir.0, &temporary, AtFlags::empty());
        }
        result
    }

    /// Changes the mode of a regular file through its descriptor.
    pub fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        Ok(rfs::fchmod(self.file(path)?, Mode::from_raw_mode(mode))?)
    }

    /// Adds the owner execute bit to a regular file.
    pub fn add_execute(&self, path: &Path) -> io::Result<()> {
        let file = self.file(path)?;
        let mode = rfs::fstat(&file)?.st_mode & 0o7777;
        if mode & 0o100 == 0 {
            rfs::fchmod(&file, Mode::from_raw_mode(mode | 0o100))?;
        }
        Ok(())
    }

    /// Files, links and folders of `path`, without following a link.
    pub fn entries(&self, path: &Path) -> io::Result<Vec<Entry>> {
        let dir = self.dir(path)?;
        let mut entries = Vec::new();
        for entry in rfs::Dir::read_from(&dir.0)? {
            let entry = entry?;
            let name = std::ffi::OsStr::from_bytes(entry.file_name().to_bytes()).to_owned();
            if name == "." || name == ".." {
                continue;
            }
            let kind = match entry.file_type() {
                FileType::Unknown => {
                    let stat = rfs::statat(&dir.0, &name, AtFlags::SYMLINK_NOFOLLOW)?;
                    FileType::from_raw_mode(stat.st_mode)
                }
                kind => kind,
            };
            entries.push(Entry { name, kind });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    /// Removes a file, a link itself or a folder with its content.
    pub fn remove(&self, path: &Path) -> io::Result<()> {
        let (dir, name) = self.parent(path)?;
        match rfs::unlinkat(&dir.0, name, AtFlags::empty()) {
            Err(rustix::io::Errno::ISDIR | rustix::io::Errno::PERM) => {}
            result => return Ok(result?),
        }
        for entry in dir.entries(name)? {
            dir.dir(name)?.remove(Path::new(&entry.name))?;
        }
        Ok(rfs::unlinkat(&dir.0, name, AtFlags::REMOVEDIR)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    /// `root` is the folder of the game, `secret` is outside it.
    fn setup(name: &str) -> (crate::TestDir, Root, PathBuf, PathBuf) {
        let dir = crate::test_dir(name);
        let (root, secret) = (dir.join("root"), dir.join("secret"));
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir(&secret).unwrap();
        std::fs::write(secret.join("key"), "key").unwrap();
        (dir, Root::open(&root).unwrap(), root, secret)
    }

    #[test]
    fn links_out_are_refused() {
        let (_dir, fs, root, secret) = setup("links");
        symlink(secret.join("key"), root.join("file")).unwrap();
        symlink(&secret, root.join("folder")).unwrap();
        symlink("../secret", root.join("relative")).unwrap();
        symlink("/proc/self/root", root.join("magic")).unwrap();
        symlink("sub", root.join("inside")).unwrap();
        std::fs::write(root.join("sub/own"), "own").unwrap();
        for path in [
            "file",
            "folder/key",
            "relative/key",
            "magic/etc/passwd",
            "../secret/key",
        ] {
            assert!(fs.read(Path::new(path), 100).is_err(), "{path}");
        }
        assert!(fs.read(&secret.join("key"), 100).is_err(), "absolute");
        assert_eq!(fs.read(Path::new("inside/own"), 100).unwrap(), b"own");
        for path in ["folder/new", "relative/new"] {
            assert!(fs.write(Path::new(path), b"x").is_err(), "{path}");
            assert!(fs.create_dir(Path::new(path)).is_err(), "{path}");
        }
        assert_eq!(std::fs::read_dir(&secret).unwrap().count(), 1);
    }

    #[test]
    fn pipes_devices_and_large_files_do_not_block() {
        let (_dir, fs, root, _) = setup("special");
        rfs::mknodat(
            rfs::CWD,
            root.join("pipe"),
            FileType::Fifo,
            Mode::from_raw_mode(0o644),
            0,
        )
        .unwrap();
        std::os::unix::net::UnixListener::bind(root.join("socket")).unwrap();
        symlink("/dev/zero", root.join("zero")).unwrap();
        std::fs::write(root.join("big"), [0; 101]).unwrap();
        for path in ["pipe", "socket", "zero", "sub", "big"] {
            assert!(fs.read(Path::new(path), 100).is_err(), "{path}");
            assert!(read_path(&root.join(path), 100).is_err(), "{path}");
        }
        assert_eq!(fs.read(Path::new("big"), 101).unwrap().len(), 101);
        assert_eq!(read_path(&root.join("big"), 101).unwrap().len(), 101);
    }

    #[test]
    fn a_write_replaces_the_link() {
        let (_dir, fs, root, secret) = setup("write");
        symlink(secret.join("key"), root.join("config")).unwrap();
        fs.write(Path::new("config"), b"new").unwrap();
        assert_eq!(std::fs::read(secret.join("key")).unwrap(), b"key");
        assert_eq!(std::fs::read(root.join("config")).unwrap(), b"new");
        assert!(!root.join("config").is_symlink());

        let failed = fs.replace(Path::new("config"), 0o644, |_| Err(io::Error::other("x")));
        assert!(failed.is_err());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2, "no leftover");
    }

    #[test]
    fn a_swap_during_the_write_stays_inside() {
        let (_dir, fs, root, secret) = setup("swap");
        fs.replace(Path::new("sub/config"), 0o644, |file| {
            // the game moves the folder away and puts a link in its place
            std::fs::rename(root.join("sub"), root.join("moved"))?;
            symlink(&secret, root.join("sub"))?;
            file.write_all(b"new")
        })
        .unwrap();
        assert!(!secret.join("config").exists());
        assert_eq!(std::fs::read(root.join("moved/config")).unwrap(), b"new");
    }

    #[test]
    fn a_mode_change_does_not_follow() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, fs, root, secret) = setup("mode");
        symlink(secret.join("key"), root.join("run")).unwrap();
        assert!(fs.set_mode(Path::new("run"), 0o777).is_err());
        std::fs::write(root.join("own"), "").unwrap();
        fs.set_mode(Path::new("own"), 0o755).unwrap();
        let mode = |path: PathBuf| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(root.join("own")), 0o755);
        assert_ne!(mode(secret.join("key")), 0o777);
    }

    #[test]
    fn a_removal_does_not_follow() {
        let (_dir, fs, root, secret) = setup("remove");
        symlink(&secret, root.join("sub/link")).unwrap();
        symlink(&secret, root.join("top")).unwrap();
        std::fs::create_dir(root.join("sub/deep")).unwrap();
        std::fs::write(root.join("sub/deep/file"), "").unwrap();
        assert!(fs.remove(Path::new("top/key")).is_err());
        let roots = [root.clone()];
        assert!(remove_inside(&root.join("top/key"), &roots).is_err());
        assert!(remove_inside(&secret.join("key"), &roots).is_err());
        std::fs::write(root.join("sub/deep/gone"), "").unwrap();
        remove_inside(&root.join("sub/deep/gone"), &roots).unwrap();
        assert!(!root.join("sub/deep/gone").exists());
        fs.remove(Path::new("sub")).unwrap();
        fs.remove(Path::new("top")).unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        assert!(secret.join("key").exists());
    }
}
