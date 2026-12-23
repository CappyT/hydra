//! The ludusavi run. It reads folders that a game writes, so it runs in the scan
//! profile: it sees the save folders and the manifest read-only and one scratch
//! folder, and has no network. A link to another place finds nothing.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use hydra_sandbox::env;
use hydra_sandbox::launch::{self, Output};
use hydra_sandbox::profile::{Bind, Closed};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::artifact::{GameId, write_atomic};
use crate::error::{Error, Result};
use crate::location::{Folder, SaveLocation, text};

const LIMIT: Duration = Duration::from_secs(600);
const MAX_REPORT: u64 = 64 << 20;

/// What ludusavi found, from its JSON output.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Report {
    pub overall: Overall,
    pub games: BTreeMap<String, GameReport>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Overall {
    pub total_games: Option<u64>,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GameReport {
    /// By path. `None` when the output does not say.
    pub files: Option<BTreeMap<String, FileReport>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FileReport {
    pub bytes: u64,
}

type Start = Box<dyn Fn(Closed, String) -> Result<Vec<u8>> + Send + Sync>;

pub struct Ludusavi {
    program: PathBuf,
    manifest: PathBuf,
    config: PathBuf,
    /// [`start`], or a replacement in a test.
    pub(crate) start: Start,
}

/// Starts ludusavi in the sandbox and returns its output.
fn start(profile: Closed, id: String) -> Result<Vec<u8>> {
    let (reader, writer) = io::pipe()?;
    let output = Output::Streams {
        stdout: writer.into(),
        stderr: File::options().write(true).open("/dev/null")?.into(),
    };
    let running = launch::spawn_closed(profile, id, output)?;
    let output = thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = reader.take(MAX_REPORT).read_to_end(&mut bytes);
        result.map(|_| bytes)
    });
    let Some(code) = running.wait_timeout(LIMIT) else {
        running.kill();
        running.wait();
        return Err(Error::refused("The save scan took too long"));
    };
    let output = output
        .join()
        .map_err(|_| Error::refused("The save scan has no output"))??;
    if code != 0 {
        let text = String::from_utf8_lossy(&output[..output.len().min(1000)]);
        log::warn!("ludusavi ended with {code}: {text}");
        return Err(Error::refused(format!(
            "The save scan failed with code {code}"
        )));
    }
    Ok(output)
}

impl Ludusavi {
    /// `manifest` is the downloaded list of save locations. `config` is the
    /// `config.yaml` of the user: only the entry of the scanned game counts.
    pub fn new(program: PathBuf, manifest: PathBuf, config: PathBuf) -> Self {
        Self {
            program,
            manifest,
            config,
            start: Box::new(start),
        }
    }

    /// Scans the folders of the game. With `copy` it also writes a backup into
    /// `scratch/out/<object id>`. `scratch` is a new empty folder.
    pub(crate) fn scan(
        &self,
        game: &GameId,
        saves: &SaveLocation,
        folders: &[Folder],
        scratch: &Path,
        copy: bool,
    ) -> Result<Report> {
        let id = game.folder()?;
        let config = scratch.join("config");
        fs::create_dir(&config)?;
        let custom = custom_game(&self.config, &game.object_id)?
            .map(|entry| use_real_paths(entry, folders))
            .transpose()?;
        // JSON is YAML
        let settings = json!({
            "manifest": {
                "enable": false,
                "secondary": [{ "path": text(&self.manifest)?, "enable": true }],
            },
            "customGames": Vec::from_iter(custom),
        });
        fs::write(config.join("config.yaml"), settings.to_string())?;

        let mut args: Vec<&str> = vec![
            "--config",
            text(&config)?,
            "--no-manifest-update",
            "backup",
            "--api",
            "--force",
        ];
        if !copy {
            args.push("--preview");
        }
        let out = scratch.join("out");
        args.extend(["--path", text(&out)?]);
        // In a Windows game the home of the user is not a save location. The
        // replacement does not exist.
        let home = match saves {
            SaveLocation::Wine { .. } => text(scratch)?.to_string() + "/home",
            _ => saves.home()?,
        };
        let mut variables = vec![("HOME".to_string(), home.clone())];
        match saves {
            SaveLocation::Wine { .. } => {
                args.extend(["--wine-prefix", text(&folders[0].real)?]);
            }
            // The variables of the host do not apply in the home of the game.
            SaveLocation::Native { .. } => variables.extend([
                ("XDG_DATA_HOME".into(), format!("{home}/.local/share")),
                ("XDG_CONFIG_HOME".into(), format!("{home}/.config")),
            ]),
            SaveLocation::Classic { .. } => {}
        }
        args.extend(["--", &game.object_id]);
        let args: Vec<_> = args.into_iter().map(Into::into).collect();

        let mut binds: Vec<Bind> = [&self.program, &self.manifest]
            .into_iter()
            .chain(folders.iter().map(|folder| &folder.real))
            .filter(|path| path.exists())
            .map(|path| Bind {
                path: path.clone(),
                writable: false,
            })
            .collect();
        binds.push(Bind {
            path: scratch.into(),
            writable: true,
        });
        let profile = Closed {
            payload: env::into_payload(&variables, self.program.as_os_str(), &args)?,
            binds,
            chdir: scratch.into(),
        };
        Ok(serde_json::from_slice(&(self.start)(profile, id)?)?)
    }
}

/// Refuses a backup when a file is a link or is not in one of `folders`. The
/// sandbox hides such files already. This also covers what every sandbox holds,
/// such as `/usr`.
pub(crate) fn check_sources<'a>(
    files: impl IntoIterator<Item = &'a String>,
    folders: &[&Path],
) -> Result<()> {
    let folders = folders
        .iter()
        .filter(|folder| folder.exists())
        .map(|folder| folder.canonicalize())
        .collect::<io::Result<Vec<_>>>()?;
    for file in files {
        if fs::symlink_metadata(file)?.is_symlink() {
            return Err(Error::refused(format!(
                "Backup refused: save file is a symlink: {file}"
            )));
        }
        let real = Path::new(file).canonicalize()?;
        if !folders
            .iter()
            .any(|folder| real != *folder && real.starts_with(folder))
        {
            return Err(Error::refused(format!(
                "Backup refused: save file is outside the save folder: {file}"
            )));
        }
    }
    Ok(())
}

fn read_config(path: &Path) -> Result<Map<String, Value>> {
    let text = match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        result => result?,
    };
    let config: Option<Map<String, Value>> = serde_yaml_ng::from_str(&text)
        .map_err(|error| Error::refused(format!("{}: {error}", path.display())))?;
    Ok(config.unwrap_or_default())
}

fn custom_game(config: &Path, object_id: &str) -> Result<Option<Value>> {
    let config = read_config(config)?;
    let games = config.get("customGames").and_then(Value::as_array);
    Ok(games
        .into_iter()
        .flatten()
        .find(|game| game["name"] == object_id)
        .cloned())
}

/// The sandbox holds the real folders only. A path outside them would find
/// nothing, and "no saves" is not true then.
fn use_real_paths(mut game: Value, folders: &[Folder]) -> Result<Value> {
    let files = game.get_mut("files").and_then(Value::as_array_mut);
    for file in files.into_iter().flatten() {
        let Some(path) = file.as_str().filter(|path| path.starts_with('/')) else {
            continue;
        };
        let real = folders
            .iter()
            .flat_map(|folder| [(&folder.given, folder), (&folder.real, folder)])
            .find_map(|(root, folder)| {
                let rest = Path::new(path).strip_prefix(root).ok()?;
                Some(folder.real.join(rest))
            })
            .ok_or_else(|| {
                Error::refused(format!(
                    "The custom save folder is outside the save location of the game: {path}"
                ))
            })?;
        *file = text(&real)?.into();
    }
    Ok(game)
}

/// The save folder that the user chose for a game.
pub fn custom_path(config: &Path, object_id: &str) -> Result<Option<String>> {
    Ok(custom_game(config, object_id)?
        .and_then(|game| game["files"][0].as_str().map(str::to_string)))
}

/// Sets the save folder of a game in the ludusavi configuration, or removes it.
pub fn set_custom_path(config: &Path, object_id: &str, folder: Option<&str>) -> Result<()> {
    let mut content = read_config(config)?;
    let games = content.entry("customGames").or_insert_with(|| json!([]));
    if games.is_null() {
        *games = json!([]);
    }
    let games = games
        .as_array_mut()
        .ok_or_else(|| Error::refused("customGames is not a list"))?;
    games.retain(|game| game["name"] != object_id);
    games.extend(folder.map(|path| json!({ "name": object_id, "files": [path], "registry": [] })));
    let content = serde_yaml_ng::to_string(&content)
        .map_err(|error| Error::refused(format!("ludusavi configuration: {error}")))?;
    write_atomic(config, content.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use std::os::unix::fs::symlink;

    /// `prefix` with one save and links, and a secret in `outside`.
    fn sources(name: &str) -> crate::TestDir {
        let base = test_dir(name);
        for dir in ["prefix/saves", "outside", "prefix-other"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        for file in [
            "prefix/saves/slot1.sav",
            "outside/id_ed25519",
            "prefix-other/slot.sav",
        ] {
            fs::write(base.join(file), "x").unwrap();
        }
        let outside = base.join("outside");
        symlink(
            outside.join("id_ed25519"),
            base.join("prefix/saves/link.sav"),
        )
        .unwrap();
        symlink(outside, base.join("prefix/saves/dirlink")).unwrap();
        symlink(base.join("prefix"), base.join("prefix-link")).unwrap();
        base
    }

    fn check(base: &Path, files: &[&str], root: &str) -> std::result::Result<(), String> {
        let files: Vec<String> = files
            .iter()
            .map(|file| base.join(file).to_str().unwrap().to_string())
            .collect();
        check_sources(&files, &[&base.join(root)]).map_err(|error| error.to_string())
    }

    #[test]
    fn accepts_regular_files_in_the_save_folder() {
        let base = sources("source-ok");
        assert_eq!(check(&base, &["prefix/saves/slot1.sav"], "prefix"), Ok(()));
    }

    #[test]
    fn accepts_files_of_a_linked_save_folder() {
        let base = sources("source-root");
        let file = "prefix-link/saves/slot1.sav";
        assert_eq!(check(&base, &[file], "prefix-link"), Ok(()));
    }

    #[test]
    fn refuses_a_linked_save_file() {
        let base = sources("source-link");
        let files = ["prefix/saves/slot1.sav", "prefix/saves/link.sav"];
        assert!(
            check(&base, &files, "prefix")
                .unwrap_err()
                .contains("symlink")
        );
    }

    #[test]
    fn refuses_files_outside_the_save_folder() {
        let base = sources("source-outside");
        for file in [
            // through a linked folder
            "prefix/saves/dirlink/id_ed25519",
            // the resolved path that ludusavi reports for a link
            "outside/id_ed25519",
            // a folder whose name starts with the name of the save folder
            "prefix-other/slot.sav",
            // the save folder itself
            "prefix",
        ] {
            let error = check(&base, &[file], "prefix").unwrap_err();
            assert!(error.contains("outside"), "{file}: {error}");
        }
    }

    #[test]
    fn the_scan_sees_only_the_save_folder() {
        let dir = test_dir("scan-profile");
        let (prefix, scratch) = (dir.join("prefix"), dir.join("scratch"));
        fs::create_dir(&prefix).unwrap();
        fs::write(dir.join("manifest.yaml"), "{}").unwrap();
        fs::write(dir.join("ludusavi"), "").unwrap();
        let (base, expected) = (dir.to_path_buf(), scratch.clone());
        let mut ludusavi = Ludusavi::new(
            dir.join("ludusavi"),
            dir.join("manifest.yaml"),
            dir.join("no-config.yaml"),
        );
        ludusavi.start = Box::new(move |profile, id| {
            assert_eq!(id, "steam-1");
            let binds: Vec<_> = profile
                .binds
                .iter()
                .map(|bind| (bind.path.clone(), bind.writable))
                .collect();
            assert_eq!(
                binds,
                [
                    (base.join("ludusavi"), false),
                    (base.join("manifest.yaml"), false),
                    (base.join("prefix"), false),
                    (expected.clone(), true),
                ]
            );
            let payload = profile.payload.join(" ".as_ref()).into_string().unwrap();
            assert!(payload.starts_with("/usr/bin/env HOME="), "{payload}");
            assert!(payload.contains(" --no-manifest-update backup "));
            assert!(payload.contains(" --preview "));
            assert!(payload.ends_with("/prefix -- 1"), "{payload}");
            let config = fs::read_to_string(expected.join("config/config.yaml"))?;
            assert!(!config.contains("url"), "{config}");
            Ok(b"{}".into())
        });
        fs::create_dir(&scratch).unwrap();
        let game = GameId {
            shop: "steam".into(),
            object_id: "1".into(),
        };
        let folders = [Folder {
            given: prefix.clone(),
            real: prefix.clone(),
        }];
        let saves = SaveLocation::Wine { prefix };
        ludusavi
            .scan(&game, &saves, &folders, &scratch, false)
            .unwrap();
    }

    #[test]
    fn a_custom_folder_is_kept_with_the_rest_of_the_configuration() {
        let dir = test_dir("custom");
        let config = dir.join("config.yaml");
        assert_eq!(custom_path(&config, "1").unwrap(), None);
        // the file that the Electron fork ships
        fs::write(
            &config,
            "manifest:\n  enable: false\n  secondary:\n    - url: https://x/manifest.yaml\n      enable: true\ncustomGames: []\n",
        )
        .unwrap();
        set_custom_path(&config, "1", Some("/a")).unwrap();
        set_custom_path(&config, "2", Some("/b")).unwrap();
        set_custom_path(&config, "1", Some("/c")).unwrap();
        assert_eq!(custom_path(&config, "1").unwrap().as_deref(), Some("/c"));
        set_custom_path(&config, "1", None).unwrap();
        assert_eq!(custom_path(&config, "1").unwrap(), None);
        assert_eq!(custom_path(&config, "2").unwrap().as_deref(), Some("/b"));
        let text = fs::read_to_string(&config).unwrap();
        assert!(text.contains("url: https://x/manifest.yaml"), "{text}");
        fs::write(&config, "{").unwrap();
        assert!(custom_path(&config, "1").is_err());
    }

    #[test]
    fn a_custom_folder_must_be_in_the_save_location() {
        let folders = [Folder {
            given: "/link/prefix".into(),
            real: "/real/prefix".into(),
        }];
        let files = |path: &str| {
            use_real_paths(json!({ "files": [path] }), &folders)
                .map(|game| game["files"][0].clone())
        };
        assert_eq!(files("/link/prefix/a/*").unwrap(), "/real/prefix/a/*");
        assert_eq!(files("/real/prefix/a").unwrap(), "/real/prefix/a");
        assert_eq!(files("<home>/a").unwrap(), "<home>/a");
        assert!(files("/link/prefix-other/a").is_err());
        assert!(files("/home/user/.ssh").is_err());
    }
}
