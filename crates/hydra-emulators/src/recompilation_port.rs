//! The folders of one recompiled port, and its starts in the sandbox.
//!
//! The Hydra API picks the program of a port, so it is as untrusted as a game.
//! It can write its install folder and its own home. The launcher writes there
//! too (ROM, settings, trophies): every access goes through [`Port`], which
//! never follows a link out of these folders, and a write needs [`Port::quiet`].

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hydra_db::Db;
use hydra_launch::args::LaunchCommand;
use hydra_launch::contain::{Contained, Run};
use hydra_sandbox::SandboxError;
use hydra_sandbox::grants;
use hydra_sandbox::hostile_fs::Root;
use hydra_sandbox::launch::Output;
use hydra_sandbox::registry::{self, Held, Running};

use crate::recompilation::{base_directory, resolve_path_in};

/// Trophy files, markers and settings are small.
const MAX_READ: u64 = 64 << 20;

#[derive(Clone, Debug)]
pub struct Port {
    pub install: PathBuf,
    /// The folder of the program.
    pub base: PathBuf,
    /// The port's own home on the host. `None` when the user turned the sandbox
    /// off: the port then uses the real one.
    home: Option<PathBuf>,
    contained: Contained,
}

fn busy() -> io::Error {
    io::Error::new(io::ErrorKind::ResourceBusy, "the port is running")
}

/// Reads a file that a port can write.
fn read_file(root: &Path, file: &Path) -> io::Result<Vec<u8>> {
    Root::open(root)?.read(file, MAX_READ)
}

/// The install marker or another file directly in the install folder.
pub fn read_in(install: &Path, name: &str) -> Option<Vec<u8>> {
    read_file(install, Path::new(name)).ok()
}

pub fn write_in(install: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    Root::open(install)?.write(Path::new(name), data)
}

impl Port {
    pub fn new(db: &Db, slug: &str, install: &Path) -> Port {
        let contained = Contained::port(db, slug, install);
        Port {
            install: install.to_path_buf(),
            base: base_directory(install),
            home: contained.sandboxed().then(|| contained.home()).flatten(),
            contained,
        }
    }

    /// A path of the port's metadata, on the host. `<home>` and the XDG folders
    /// are in the port's own home.
    pub fn resolve(&self, template: &str, rom_name: &str) -> PathBuf {
        resolve_path_in(template, &self.base, rom_name, self.home.as_deref())
    }

    /// The path as the port sees it.
    pub fn inside(&self, path: &Path) -> PathBuf {
        let own = self
            .home
            .as_ref()
            .and_then(|home| path.strip_prefix(home).ok());
        match own {
            Some(rest) => crate::paths::home().join(rest),
            None => path.to_path_buf(),
        }
    }

    /// The folder that is safe to open, and the path below it.
    fn split(&self, file: &Path) -> io::Result<(Root, PathBuf)> {
        let outside = || io::Error::new(io::ErrorKind::PermissionDenied, "not a file of the port");
        for root in [Some(&self.install), self.home.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Ok(rest) = file.strip_prefix(root) {
                return Ok((Root::open(root)?, rest.to_path_buf()));
            }
        }
        if self.home.is_some() {
            return Err(outside());
        }
        let folder = file.parent().ok_or_else(outside)?;
        let name = file.file_name().ok_or_else(outside)?;
        Ok((Root::open(folder)?, name.into()))
    }

    pub fn read(&self, file: &Path) -> io::Result<Vec<u8>> {
        let (root, file) = self.split(file)?;
        root.read(&file, MAX_READ)
    }

    /// Bytes that are not UTF-8 become U+FFFD.
    pub fn read_text(&self, file: &Path) -> Option<String> {
        let bytes = self.read(file).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// A regular file, for reading.
    pub fn open(&self, file: &Path) -> io::Result<File> {
        let (root, file) = self.split(file)?;
        root.file(&file)
    }

    /// At most `MAX_READ` bytes from `start`.
    pub fn read_from(file: &mut File, start: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(start))?;
        file.take(MAX_READ).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    pub fn is_file(&self, file: &Path) -> bool {
        self.open(file).is_ok()
    }

    /// Keeps the port from starting while the launcher writes, and removes what
    /// the port left there to redirect a write. An error when it runs.
    pub fn quiet(&self) -> io::Result<Quiet<'_>> {
        let folders: Vec<PathBuf> = [Some(self.install.clone()), self.home.clone()]
            .into_iter()
            .flatten()
            .collect();
        // the home is new before the first start
        if let Some(home) = &self.home {
            fs::create_dir_all(home)?;
        }
        let mut held = Vec::new();
        if !self.contained.sandboxed() {
            held.push(registry::quiet(&folders).ok_or_else(busy)?);
        } else {
            for folder in &folders {
                if registry::holds(folder) {
                    return Err(busy());
                }
                held.push(grants::enter(folder).map_err(io::Error::other)?);
                hydra_sandbox::links::sanitize(folder)?;
            }
        }
        Ok(Quiet {
            port: self,
            _held: held,
        })
    }

    /// Starts a program of the port. `roms` are read-only for it, unless they
    /// are in its own folders.
    pub fn start(
        &self,
        command: LaunchCommand,
        working_dir: &Path,
        roms: &[PathBuf],
        output: Output,
    ) -> Result<Arc<Running>, SandboxError> {
        let own = [Some(&self.install), self.home.as_ref()];
        let foreign = roms
            .iter()
            .filter(|rom| !own.iter().flatten().any(|folder| rom.starts_with(folder)));
        let mut command = command;
        if self.contained.sandboxed() {
            // the values of the session can name folders that do not exist here
            let home = crate::paths::home();
            for (name, folder) in [
                ("XDG_DATA_HOME", ".local/share"),
                ("XDG_CONFIG_HOME", ".config"),
                ("XDG_CACHE_HOME", ".cache"),
            ] {
                let folder = home.join(folder).to_string_lossy().into_owned();
                command.env.insert(name.into(), folder);
            }
        }
        self.contained.start(Run {
            command,
            working_dir: working_dir.to_path_buf(),
            prefix: None,
            read_only: Vec::new(),
            files: foreign.cloned().collect(),
            output,
        })
    }

    /// Unpacks a release that brings its own extractor: only `staging` is
    /// writable, besides the home of the port.
    pub fn unpack(
        db: &Db,
        slug: &str,
        archive: &Path,
        staging: &Path,
        limit: Duration,
    ) -> Result<(), String> {
        let command = LaunchCommand {
            command: archive.to_string_lossy().into_owned(),
            args: vec!["--appimage-extract".into()],
            env: Default::default(),
        };
        let running = Contained::port(db, slug, staging)
            .start(Run {
                command,
                working_dir: staging.to_path_buf(),
                prefix: None,
                read_only: vec![archive.to_path_buf()],
                files: Vec::new(),
                output: Output::Null,
            })
            .map_err(|error| error.to_string())?;
        match running.wait_timeout(limit) {
            Some(0) => Ok(()),
            Some(code) => Err(format!("--appimage-extract exited with {code}")),
            None => {
                running.kill();
                running.wait();
                Err("--appimage-extract timed out".into())
            }
        }
    }
}

/// The port does not run and cannot start: the launcher may write.
pub struct Quiet<'a> {
    port: &'a Port,
    _held: Vec<Held>,
}

impl Quiet<'_> {
    pub fn write(&self, file: &Path, data: &[u8]) -> io::Result<()> {
        self.replace(file, |out| out.write_all(data))
    }

    fn replace(
        &self,
        file: &Path,
        fill: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.port.home.is_none()
            && let Some(folder) = file.parent()
        {
            fs::create_dir_all(folder)?;
        }
        let (root, file) = self.port.split(file)?;
        let folder = file.parent().unwrap_or(Path::new(""));
        let name = Path::new(file.file_name().unwrap_or_default());
        root.create_dir(folder)?.replace(name, 0o644, fill)
    }

    /// Copies a file, with shared blocks where the file system can. Never a
    /// hard link: the port could then change the file of the user.
    pub fn copy(&self, source: &mut File, target: &Path) -> io::Result<()> {
        self.replace(target, |out| io::copy(source, out).map(drop))
    }

    /// Removes a file or a link itself. A missing file is fine.
    pub fn remove(&self, file: &Path) -> io::Result<()> {
        let removed = self
            .port
            .split(file)
            .and_then(|(root, file)| root.remove(&file));
        match removed {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// Names that a disc index lists. Only plain file names count.
fn listed_names(index: &Path) -> Vec<String> {
    let extension = index
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let text = || match hydra_sandbox::hostile_fs::open_path(index) {
        Ok(file) => {
            let mut bytes = Vec::new();
            let _ = file.take(1 << 20).read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        }
        Err(_) => String::new(),
    };
    // the name is quoted, or one word
    let name = |rest: &str| {
        let rest = rest.trim_start();
        match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').map(|(name, _)| name.to_string()),
            None => rest.split_whitespace().next().map(str::to_string),
        }
    };
    let mut names: Vec<String> = match extension.as_str() {
        "cue" => text()
            .lines()
            .filter_map(|line| {
                let line = line.trim_start();
                let word = line.get(..4)?.eq_ignore_ascii_case("file");
                name(line.get(4..)?.strip_prefix([' ', '\t'])?).filter(|_| word)
            })
            .collect(),
        "gdi" => text()
            .lines()
            .filter_map(|line| {
                // number, start, type, sector size, name
                let mut rest = line.trim_start();
                for _ in 0..4 {
                    let end = rest.find(char::is_whitespace)?;
                    rest[..end].parse::<u64>().ok()?;
                    rest = rest[end..].trim_start();
                }
                name(rest)
            })
            .collect(),
        "m3u" => text()
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    let sidecars: &[&str] = match extension.as_str() {
        "cue" => &["sbi", "sub"],
        "ccd" => &["img", "sub"],
        "mds" => &["mdf"],
        _ => &[],
    };
    let stem = index.file_stem().unwrap_or_default().to_string_lossy();
    names.extend(
        sidecars
            .iter()
            .map(|extension| format!("{stem}.{extension}")),
    );
    names.retain(|name| !name.is_empty() && Path::new(name).file_name() == Some(name.as_ref()));
    names
}

/// The files of a ROM: a game folder as a whole, or the file and what its disc
/// index lists in the same folder. A name with a folder part, or a track that
/// is a link to another folder, is left out: a downloaded index must not pull a
/// file of the user into the sandbox.
pub fn rom_files(rom: &Path) -> Vec<PathBuf> {
    let is_eboot = rom
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("eboot.bin"));
    let game = if is_eboot {
        rom.parent().unwrap_or(rom)
    } else {
        rom
    };
    if game.is_dir() {
        return vec![game.to_path_buf()];
    }
    let folder = rom.parent().unwrap_or(Path::new("/"));
    let real_folder = folder.canonicalize().ok();
    let entries: Vec<OsString> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    let find = |name: &str| -> Option<PathBuf> {
        let entry = entries
            .iter()
            .find(|entry| entry.to_string_lossy().to_lowercase() == name.to_lowercase())?;
        let file = folder.join(entry);
        let real = file.canonicalize().ok()?;
        (real.is_file() && real.parent() == real_folder.as_deref()).then_some(file)
    };
    let mut files: Vec<PathBuf> = rom
        .is_file()
        .then(|| rom.to_path_buf())
        .into_iter()
        .collect();
    let mut indexes = vec![(rom.to_path_buf(), true)];
    while let Some((index, playlist)) = indexes.pop() {
        for file in listed_names(&index).iter().filter_map(|name| find(name)) {
            if !files.contains(&file) {
                // a playlist lists discs, and a disc lists tracks
                if playlist {
                    indexes.push((file.clone(), false));
                }
                files.push(file);
            }
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Dir {
        fn new(name: &str) -> Dir {
            let dir =
                std::env::temp_dir().join(format!("hydra-port-{}-{name}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Dir(dir.canonicalize().unwrap())
        }

        fn file(&self, name: &str, content: &str) -> PathBuf {
            let file = self.0.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, content).unwrap();
            file
        }

        fn port(&self) -> Port {
            let (install, home) = (self.0.join("install"), self.0.join("home"));
            fs::create_dir_all(&install).unwrap();
            fs::create_dir_all(&home).unwrap();
            Port {
                base: install.clone(),
                install,
                home: Some(home),
                contained: Contained::for_test(),
            }
        }
    }

    fn sorted(mut files: Vec<PathBuf>) -> Vec<PathBuf> {
        files.sort();
        files
    }

    #[test]
    fn a_rom_brings_only_its_own_files() {
        let dir = Dir::new("roms");
        let single = dir.file("single/mm.z64", "");
        dir.file("single/other.txt", "");
        assert_eq!(rom_files(&single), [single]);

        let eboot = dir.file("ps4/CUSA1/EBOOT.BIN", "");
        assert_eq!(rom_files(&eboot), [dir.0.join("ps4/CUSA1")]);
        assert_eq!(
            rom_files(&dir.0.join("ps4/CUSA1")),
            [dir.0.join("ps4/CUSA1")]
        );

        let tracks = [dir.file("cue/GAME (1).BIN", ""), dir.file("cue/b.bin", "")];
        let sidecar = dir.file("cue/Game.sbi", "");
        dir.file("cue/other.bin", "");
        let text = "FILE \"game (1).bin\" BINARY\n  TRACK 01\nFILE b.bin BINARY\n";
        let cue = dir.file("cue/Game.cue", text);
        let expected = sorted(vec![
            cue.clone(),
            tracks[0].clone(),
            tracks[1].clone(),
            sidecar,
        ]);
        assert_eq!(sorted(rom_files(&cue)), expected);

        let track = dir.file("gdi/track 01.bin", "");
        let gdi = dir.file("gdi/disc.gdi", "1\n1 0 4 2352 \"track 01.bin\" 0\n");
        assert_eq!(rom_files(&gdi), [gdi.clone(), track]);

        let disc = dir.file("m3u/d.cue", "FILE \"d.bin\" BINARY\n");
        let bin = dir.file("m3u/d.bin", "");
        let list = dir.file("m3u/g.m3u", "# discs\nd.cue\n");
        assert_eq!(
            sorted(rom_files(&list)),
            sorted(vec![list.clone(), disc, bin])
        );
    }

    #[test]
    fn a_disc_index_cannot_name_a_file_of_the_user() {
        let dir = Dir::new("evil");
        let secret = dir.file("secret/id_ed25519", "key");
        fs::create_dir(dir.0.join("rom")).unwrap();
        symlink(&secret, dir.0.join("rom/track.bin")).unwrap();
        let text = format!(
            "FILE \"../secret/id_ed25519\" BINARY\nFILE \"{}\" BINARY\nFILE \"track.bin\" BINARY\n",
            secret.display()
        );
        let cue = dir.file("rom/Game.cue", &text);
        assert_eq!(rom_files(&cue), [cue]);
    }

    #[test]
    fn the_launcher_writes_only_in_the_folders_of_the_port() {
        let dir = Dir::new("guard");
        let port = dir.port();
        let victim = dir.file("user/.bashrc", "mine");
        let config = port.resolve("<xdgConfig>/Port/settings.json", "");
        assert!(config.starts_with(dir.0.join("home")));
        assert_eq!(
            port.inside(&config),
            crate::paths::home().join(".config/Port/settings.json")
        );
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        symlink(&victim, &config).unwrap();
        symlink(dir.0.join("user"), port.install.join("data")).unwrap();
        assert!(port.read(&config).is_err());
        {
            let quiet = port.quiet().unwrap();
            quiet.write(&config, b"new").unwrap();
            quiet
                .write(&port.install.join("data/.bashrc"), b"new")
                .unwrap();
            assert!(quiet.write(&victim, b"new").is_err());
            assert!(quiet.remove(&victim).is_err());
            quiet.remove(&port.install.join("missing")).unwrap();
        }
        assert_eq!(fs::read(&victim).unwrap(), b"mine");
        assert_eq!(port.read(&config).unwrap(), b"new");
    }

    #[test]
    fn a_copied_rom_does_not_share_the_file() {
        use std::os::unix::fs::MetadataExt;
        let dir = Dir::new("copy");
        let port = dir.port();
        let rom = dir.file("user/game.z64", "rom");
        let target = port.install.join("roms/game.z64");
        let mut source = File::open(&rom).unwrap();
        port.quiet().unwrap().copy(&mut source, &target).unwrap();
        fs::write(&target, "changed").unwrap();
        assert_eq!(fs::read(&rom).unwrap(), b"rom");
        assert_eq!(rom.metadata().unwrap().nlink(), 1);
    }

    /// The metadata comes from upstream: a path outside the two folders of a
    /// port must fail here and get a review.
    #[test]
    fn every_path_of_the_metadata_is_in_the_folders_of_the_port() {
        let dir = Dir::new("meta");
        let port = dir.port();
        let text = include_str!("../data/recompilation-meta.json");
        let mut count = 0;
        for word in text.split('"').filter(|word| word.starts_with('<')) {
            if word.contains("<win") {
                continue;
            }
            let path = port.resolve(word, "rom.z64");
            assert!(port.split(&path).is_ok(), "{word}: {}", path.display());
            assert!(!path.to_string_lossy().contains(".."), "{word}");
            count += 1;
        }
        assert!(count > 10, "{count}");
    }
}
