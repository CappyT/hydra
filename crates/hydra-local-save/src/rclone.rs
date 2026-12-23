use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use hydra_sandbox::trusted_bin;
use serde::Deserialize;

use crate::artifact::{Artifact, GameId};
use crate::error::{Error, Result};
use crate::scratch::{Scratch, Use};
use crate::storage::{Storage, Tar};

const COPY_LIMIT: Duration = Duration::from_secs(600);
const METADATA_LIMIT: Duration = Duration::from_secs(60);
const MAX_OUTPUT: u64 = 64 << 20;

// Exit codes of rclone. `cat` of a missing file gives the one of a folder.
const NO_FOLDER: i32 = 3;
const NO_FILE: i32 = 4;

/// Backups on an rclone remote. The credentials stay in the `rclone.conf` of the
/// user: the launcher knows the name of the remote only.
#[derive(Debug, Clone)]
pub struct Rclone {
    program: Option<PathBuf>,
    remote: String,
    /// The backup folder of the launcher, for temporary files.
    backups: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Entry {
    name: String,
    is_dir: bool,
}

/// One `/` before the next part. A bare `name:` becomes `name:/`, where the
/// Electron fork writes: `name:` alone is another folder on some remotes.
fn base(remote: &str) -> String {
    match remote.ends_with('/') {
        true => remote.into(),
        false => format!("{remote}/"),
    }
}

fn reader(stream: impl Read + Send + 'static) -> thread::JoinHandle<io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        stream.take(MAX_OUTPUT).read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

fn output(reader: thread::JoinHandle<io::Result<Vec<u8>>>) -> io::Result<Vec<u8>> {
    reader
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("no output")))
}

impl Rclone {
    /// `remote` is a remote with a folder, such as `drive:saves`.
    pub fn new(remote: &str, backups: PathBuf) -> Self {
        Self {
            program: trusted_bin::resolve("rclone"),
            remote: remote.trim().into(),
            backups,
        }
    }

    fn remote(&self) -> Result<&str> {
        match self.remote.as_str() {
            "" => Err(Error::refused(
                "No rclone remote configured. Enter one like `myremote:games-saves`.",
            )),
            remote => Ok(remote),
        }
    }

    fn folder(&self, game: &GameId) -> Result<String> {
        Ok(base(self.remote()?) + &game.folder()?)
    }

    fn file(&self, artifact: &Artifact, extension: &str) -> Result<String> {
        artifact.check()?;
        let folder = self.folder(&artifact.game())?;
        Ok(format!("{folder}/{}", artifact.file(extension)))
    }

    /// Runs one command with paths as its arguments. The program is a tool of
    /// the host with the configuration of the user, so it keeps the environment.
    #[allow(
        clippy::disallowed_methods,
        reason = "rclone from a system folder, with a list of arguments"
    )]
    fn run(&self, command: &str, paths: &[&OsStr], limit: Duration) -> Result<Vec<u8>> {
        let program = self.program.as_ref().ok_or_else(|| {
            Error::refused(
                "rclone was not found on your system. Install it and configure a remote with `rclone config`.",
            )
        })?;
        let mut child = Command::new(program)
            .args([command, "--"])
            .args(paths)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = reader(child.stdout.take().expect("stdout is piped"));
        let stderr = reader(child.stderr.take().expect("stderr is piped"));
        let deadline = Instant::now() + limit;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                child.kill()?;
                child.wait()?;
                return Err(Error::Rclone {
                    code: None,
                    message: "no answer in time".into(),
                });
            }
            thread::sleep(Duration::from_millis(20));
        };
        let (stdout, stderr) = (output(stdout)?, output(stderr)?);
        match status.success() {
            true => Ok(stdout),
            false => Err(Error::Rclone {
                code: status.code(),
                message: String::from_utf8_lossy(&stderr).trim().to_string(),
            }),
        }
    }

    fn read(&self, game: &GameId, name: &str) -> Result<Vec<u8>> {
        let path = format!("{}/{name}", self.folder(game)?);
        self.run("cat", &[path.as_ref()], METADATA_LIMIT)
    }

    fn write(&self, artifact: &Artifact) -> Result<()> {
        let target = self.file(artifact, "json")?;
        let scratch = Scratch::new(&self.backups, Use::Rclone, &artifact.game())?;
        artifact.write(&scratch)?;
        let source = scratch.join(artifact.file("json"));
        let paths = [source.as_os_str(), target.as_ref()];
        self.run("copyto", &paths, METADATA_LIMIT).map(drop)
    }
}

fn is_code(error: &Error, expected: i32) -> bool {
    matches!(error, Error::Rclone { code: Some(code), .. } if *code == expected)
}

fn is_missing(error: &Error) -> bool {
    is_code(error, NO_FOLDER) || is_code(error, NO_FILE)
}

impl Storage for Rclone {
    fn list(&self, game: &GameId) -> Result<Vec<Artifact>> {
        let folder = self.folder(game)?;
        let entries = match self.run("lsjson", &[folder.as_ref()], METADATA_LIMIT) {
            // Only a missing folder means "no backups". After any other failure
            // an empty list would let the game start on old saves.
            Err(error) if is_code(&error, NO_FOLDER) => return Ok(Vec::new()),
            result => result?,
        };
        let entries: Vec<Entry> = serde_json::from_slice(&entries)?;
        let mut artifacts = Vec::new();
        for Entry { name, is_dir } in entries {
            if is_dir || name.contains('/') || !name.ends_with(".json") {
                continue;
            }
            let bytes = match self.read(game, &name) {
                // deleted since the listing
                Err(error) if is_missing(&error) => continue,
                result => result?,
            };
            match Artifact::parse(&bytes, game, &name) {
                Ok(artifact) => artifacts.push(artifact),
                Err(error) => log::error!("remote backup metadata {name:?}: {error}"),
            }
        }
        Ok(artifacts)
    }

    fn upload(&self, tar: &Path, artifact: &Artifact) -> Result<()> {
        let target = self.file(artifact, "tar")?;
        self.run("copyto", &[tar.as_ref(), target.as_ref()], COPY_LIMIT)?;
        self.write(artifact)
    }

    fn download(&self, artifact: &Artifact) -> Result<Tar> {
        let source = self.file(artifact, "tar")?;
        let copy = Scratch::new(&self.backups, Use::Rclone, &artifact.game())?;
        let path = copy.join(artifact.file("tar"));
        self.run("copyto", &[source.as_ref(), path.as_ref()], COPY_LIMIT)?;
        Ok(Tar {
            path,
            _copy: Some(copy),
        })
    }

    fn delete(&self, artifact: &Artifact) -> Result<()> {
        for extension in ["json", "tar"] {
            let path = self.file(artifact, extension)?;
            match self.run("deletefile", &[path.as_ref()], METADATA_LIMIT) {
                Err(error) if is_missing(&error) => {}
                // a tar without metadata is not listed
                Err(error) if extension == "tar" => log::error!("backup tar stays: {error}"),
                result => drop(result?),
            }
        }
        Ok(())
    }

    fn update(&self, artifact: &Artifact, change: &dyn Fn(&mut Artifact)) -> Result<()> {
        artifact.check()?;
        let (game, name) = (artifact.game(), artifact.file("json"));
        let mut stored = Artifact::parse(&self.read(&game, &name)?, &game, &name)?;
        change(&mut stored);
        self.write(&stored)
    }

    fn test(&self) -> Result<String> {
        let remote = self.remote()?;
        self.run("lsd", &[remote.as_ref()], METADATA_LIMIT)?;
        Ok(remote.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use std::fs;

    #[test]
    fn joins_a_remote_as_the_electron_fork_does() {
        assert_eq!(base("myremote:games"), "myremote:games/");
        assert_eq!(base("myremote:games/"), "myremote:games/");
        assert_eq!(base("myremote:"), "myremote:/");
        assert_eq!(base("/srv/saves"), "/srv/saves/");
        assert_eq!(base("myremote:") + "steam-1", "myremote:/steam-1");
    }

    /// The remote is a folder, and the program is a script with the exit codes
    /// of rclone.
    fn fake(name: &str) -> (crate::TestDir, Rclone, Artifact) {
        let dir = test_dir(name);
        let remote = dir.join("$(touch x); remote");
        fs::create_dir(&remote).unwrap();
        let rclone = Rclone {
            program: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-rclone.sh")),
            remote: remote.to_str().unwrap().into(),
            backups: dir.join("Backups"),
        };
        let artifact = Artifact {
            id: Artifact::new_id(),
            shop: "steam".into(),
            object_id: "1".into(),
            created_at: Artifact::now(),
            ..Artifact::default()
        };
        fs::write(dir.join("bundle.tar"), "tar").unwrap();
        (dir, rclone, artifact)
    }

    #[test]
    fn stores_lists_changes_and_deletes() {
        let (dir, rclone, artifact) = fake("rclone");
        let game = artifact.game();
        assert_eq!(rclone.list(&game).unwrap(), []);
        rclone.upload(&dir.join("bundle.tar"), &artifact).unwrap();
        let remote = Path::new(&rclone.remote).join("steam-1");
        assert!(remote.join(format!("{}.tar", artifact.id)).is_file());
        fs::write(remote.join("broken.json"), "{").unwrap();
        fs::create_dir(remote.join("folder.json")).unwrap();
        assert_eq!(rclone.list(&game).unwrap(), std::slice::from_ref(&artifact));

        rclone.rename(&artifact, "label").unwrap();
        rclone.set_frozen(&artifact, true).unwrap();
        let changed = rclone.list(&game).unwrap().remove(0);
        assert_eq!(changed.label.as_deref(), Some("label"));
        assert!(changed.is_frozen);

        let tar = rclone.download(&artifact).unwrap();
        assert_eq!(fs::read(&tar.path).unwrap(), b"tar");
        drop(tar);
        assert_eq!(
            fs::read_dir(dir.join("Backups/.rclone-tmp"))
                .unwrap()
                .count(),
            0
        );
        assert!(rclone.test().is_ok());
        rclone.delete(&artifact).unwrap();
        rclone.delete(&artifact).unwrap();
        assert_eq!(rclone.list(&game).unwrap(), []);
        assert!(rclone.download(&artifact).is_err());
        assert_eq!(fs::read_dir(&*dir).unwrap().count(), 3, "no shell ran");
    }

    #[test]
    fn an_unknown_state_is_an_error_and_not_an_empty_list() {
        let (dir, mut rclone, artifact) = fake("rclone-offline");
        let game = artifact.game();
        rclone.upload(&dir.join("bundle.tar"), &artifact).unwrap();
        let metadata = Path::new(&rclone.remote).join(format!("steam-1/{}.json", artifact.id));
        fs::write(metadata.with_extension("fail"), "").unwrap();
        assert!(rclone.list(&game).is_err(), "one file cannot be read");
        fs::rename(
            metadata.with_extension("fail"),
            metadata.with_extension("gone"),
        )
        .unwrap();
        assert_eq!(rclone.list(&game).unwrap(), [], "deleted since the listing");
        rclone.remote = "offline".into();
        let error = rclone.list(&game).unwrap_err();
        assert!(is_code(&error, 1), "{error}");
        assert!(rclone.test().is_err());
        rclone.remote = String::new();
        assert!(rclone.list(&game).is_err());
        rclone.program = None;
        rclone.remote = "x:".into();
        assert!(
            rclone
                .list(&game)
                .unwrap_err()
                .to_string()
                .contains("Install")
        );
    }
}
