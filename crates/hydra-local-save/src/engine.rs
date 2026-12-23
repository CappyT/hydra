//! Backup, restore and the sync before a launch.

use std::path::{Path, PathBuf};

use hydra_sandbox::hostile_fs::Root;
use hydra_sandbox::paths::HostDirs;

use crate::artifact::{Artifact, GameId};
use crate::error::{Error, Result};
use crate::location::{Folder, SaveLocation, text};
use crate::planner::{self, Plan};
use crate::restore::{self, Rule};
use crate::scan::{Ludusavi, Report, check_sources};
use crate::scratch::{self, Scratch, Use};
use crate::storage::Storage;

#[derive(Debug, Clone)]
pub struct Game {
    pub id: GameId,
    pub saves: SaveLocation,
}

/// The sync fields of the game record.
#[derive(Debug, Clone, Default)]
pub struct SyncState {
    /// `lastSyncedBackupAt`: the date of the backup that this device holds.
    pub marker: Option<String>,
    /// `unsyncedSince` is set: a session ran and no backup followed.
    pub unsynced: bool,
}

/// The caller stores `marker` as `lastSyncedBackupAt`.
#[derive(Debug, Clone, PartialEq)]
pub enum LaunchSync {
    Unchanged,
    /// First run with saves on this device, or with an unknown state. Nothing
    /// was restored.
    Adopted {
        marker: String,
    },
    Restored {
        marker: String,
    },
    /// Both devices had progress. The local saves are a protected backup now and
    /// the ones of `other` are restored. The caller clears `unsyncedSince` and
    /// tells the user.
    KeptBoth {
        marker: String,
        other: Artifact,
    },
    /// The protected backup failed, so nothing was restored. The next launch
    /// tries again. The caller tells the user.
    KeptLocal {
        other: Artifact,
    },
}

/// After a backup the caller stores `artifact.created_at` as
/// `lastSyncedBackupAt` and clears `unsyncedSince`.
#[derive(Debug, Clone, PartialEq)]
pub struct BackedUp {
    pub artifact: Artifact,
    /// A backup that another device made during the session. It is protected, and
    /// the caller tells the user.
    pub superseded: Option<Artifact>,
}

pub struct Engine {
    pub storage: Box<dyn Storage>,
    pub ludusavi: Ludusavi,
    /// The backup folder in the data folder of the launcher, for temporary files.
    pub backups: PathBuf,
    /// The stable random id of this installation.
    pub device_id: String,
    pub hostname: String,
    pub dirs: HostDirs,
}

/// What the new metadata says about the backup.
#[derive(Debug, Default)]
struct Note {
    label: Option<String>,
    download_option_title: Option<String>,
    conflict_safety: bool,
}

impl Engine {
    /// The saves that a backup would hold now.
    pub fn preview(&self, game: &Game) -> Result<Report> {
        let folders = game.saves.folders(&self.dirs)?;
        let scratch = Scratch::new(&self.backups, Use::Backup, &game.id)?;
        self.ludusavi
            .scan(&game.id, &game.saves, &folders, &scratch, false)
    }

    /// Makes a backup, then deletes old ones: see
    /// [`crate::backups_to_keep`] for `keep`. The game must not run. `marker` is
    /// the one from before the backup. [`Error::NoSaves`] when there is nothing
    /// to back up.
    pub fn back_up(
        &self,
        game: &Game,
        marker: Option<&str>,
        label: Option<String>,
        download_option_title: Option<String>,
        keep: usize,
    ) -> Result<BackedUp> {
        let artifact = self.store(
            game,
            Note {
                label,
                download_option_title,
                conflict_safety: false,
            },
        )?;
        let superseded = self.protect_and_prune(&artifact, marker, keep);
        Ok(BackedUp {
            artifact,
            superseded,
        })
    }

    fn store(&self, game: &Game, note: Note) -> Result<Artifact> {
        let folders = game.saves.folders(&self.dirs)?;
        // a prefix without a profile fails before the scan
        let home_dir = game.saves.home()?;
        let wine_prefix_path = match game.saves.is_wine() {
            true => Some(text(&folders[0].real)?.to_string()),
            false => None,
        };
        let scratch = Scratch::new(&self.backups, Use::Backup, &game.id)?;
        let tar = scratch.join("backup.tar");
        self.bundle(game, &folders, &scratch.join("scan"), &tar)?;
        let artifact = Artifact {
            id: Artifact::new_id(),
            shop: game.id.shop.clone(),
            object_id: game.id.object_id.clone(),
            label: note.label,
            hostname: self.hostname.clone(),
            device_id: self.device_id.clone(),
            platform: "linux".into(),
            home_dir,
            wine_prefix_path,
            download_option_title: note.download_option_title,
            size_bytes: std::fs::metadata(&tar)?.len(),
            // protected from the first moment
            is_frozen: note.conflict_safety,
            conflict_safety: note.conflict_safety,
            created_at: Artifact::now(),
            ..Artifact::default()
        };
        self.storage.upload(&tar, &artifact)?;
        Ok(artifact)
    }

    /// `scan` is the folder that the sandbox can write, so `tar` is outside it.
    fn bundle(&self, game: &Game, folders: &[Folder], scan: &Path, tar: &Path) -> Result<()> {
        std::fs::create_dir(scan)?;
        let report = self
            .ludusavi
            .scan(&game.id, &game.saves, folders, scan, true)?;
        let files = match report.games.get(&game.id.object_id) {
            Some(found) => found.files.as_ref(),
            None if report.overall.total_games == Some(0) => return Err(Error::NoSaves),
            None => None,
        };
        let files = files.ok_or_else(|| Error::refused("The save scan has no clear result"))?;
        if files.is_empty() {
            return Err(Error::NoSaves);
        }
        let real: Vec<&Path> = folders.iter().map(|folder| folder.real.as_path()).collect();
        check_sources(files.keys(), &real)?;
        let out = Root::open(scan)?.dir(Path::new("out"))?;
        // without it no restore works
        out.dir(Path::new(&game.id.object_id))?
            .file(Path::new("mapping.yaml"))?;
        scratch::pack(&out, tar)
    }

    /// Never fails: the backup exists already.
    fn protect_and_prune(
        &self,
        uploaded: &Artifact,
        marker: Option<&str>,
        keep: usize,
    ) -> Option<Artifact> {
        let artifacts = match self.storage.list(&uploaded.game()) {
            Ok(artifacts) => artifacts,
            Err(error) => {
                log::error!("could not list backups after a backup: {error}");
                return None;
            }
        };
        let superseded =
            planner::superseded(marker, &artifacts, &self.device_id, &uploaded.id).cloned();
        if let Some(other) = superseded.as_ref().filter(|other| !other.is_frozen)
            && let Err(error) = self.storage.set_frozen(other, true)
        {
            // retention could delete it now
            log::error!("could not protect backup {}: {error}", other.id);
            return superseded;
        }
        for artifact in planner::to_prune(&artifacts, keep) {
            if superseded
                .as_ref()
                .is_some_and(|other| other.id == artifact.id)
            {
                continue;
            }
            match self.storage.delete(artifact) {
                Ok(()) => log::info!("deleted old backup {}", artifact.id),
                Err(error) => log::error!("could not delete backup {}: {error}", artifact.id),
            }
        }
        superseded
    }

    /// Replaces the saves of the game with the ones of a listed backup. The game
    /// must not run. The caller stores `artifact.created_at` as the marker.
    pub fn restore(&self, game: &Game, artifact: &Artifact) -> Result<()> {
        if artifact.game() != game.id {
            return Err(Error::refused("Backup game identity mismatch"));
        }
        let folders = game.saves.folders(&self.dirs)?;
        let home = game.saves.home()?;
        let names = folders
            .iter()
            .map(|folder| text(&folder.real))
            .collect::<Result<Vec<_>>>()?;
        let old_home = artifact.home_dir.as_str();
        let rule = match game.saves {
            SaveLocation::Wine { .. } => Rule::Wine {
                old_home,
                old_prefix: artifact.wine_prefix_path.as_deref().unwrap_or_default(),
                home: &home,
            },
            SaveLocation::Native { .. } => Rule::Native { old_home },
            SaveLocation::Classic { .. } => Rule::Classic {
                old_home,
                home: &home,
                folders: &names,
            },
        };
        let tar = self.storage.download(artifact)?;
        let scratch = Scratch::new(&self.backups, Use::Restore, &game.id)?;
        scratch::unpack(&tar.path, &scratch)?;
        let source = Root::open(&scratch)?.dir(Path::new(&game.id.object_id))?;
        let real: Vec<PathBuf> = folders.iter().map(|folder| folder.real.clone()).collect();
        restore::restore(&source, &rule, &real)
    }

    /// `None` when the scan failed.
    fn has_local_saves(&self, game: &Game) -> Option<bool> {
        let report = self
            .preview(game)
            .inspect_err(|error| log::error!("save scan of {:?}: {error}", game.id))
            .ok()?;
        let wine = game.saves.is_wine();
        Some(planner::has_local_saves(&report, &game.id.object_id, wine))
    }

    /// Runs before the start of a game with automatic backups. A Wine prefix must
    /// be ready, because a restore needs its `user.reg`.
    ///
    /// On an error the state of the storage is unknown and the game can start.
    /// The caller then sets `unsyncedSince` if it is not set, so that the next
    /// launch treats a newer backup as a conflict, and tells the user.
    pub fn sync_before_launch(
        &self,
        game: &Game,
        state: &SyncState,
        conflict_label: &str,
    ) -> Result<LaunchSync> {
        let marker = state.marker.as_deref().filter(|marker| !marker.is_empty());
        let artifacts = self.storage.list(&game.id)?;
        // the scan is slow, and only a first run with backups needs it
        let local = match marker.is_none() && !artifacts.is_empty() {
            true => self.has_local_saves(game),
            false => None,
        };
        match planner::decide(marker, &artifacts, &self.device_id, state.unsynced, local) {
            Plan::Nothing => Ok(LaunchSync::Unchanged),
            Plan::AdoptBaseline(latest) => Ok(LaunchSync::Adopted {
                marker: latest.created_at.clone(),
            }),
            Plan::Restore(latest) => {
                self.restore(game, latest)?;
                Ok(LaunchSync::Restored {
                    marker: latest.created_at.clone(),
                })
            }
            Plan::Conflict(latest) => self.keep_both(game, latest, conflict_label),
        }
    }

    fn keep_both(&self, game: &Game, latest: &Artifact, label: &str) -> Result<LaunchSync> {
        let other = latest.clone();
        let note = Note {
            label: Some(label.into()),
            conflict_safety: true,
            ..Note::default()
        };
        let marker = match self.store(game, note) {
            // The marker covers the protected backup: it is newer and from this
            // device, so the next launch would restore it.
            Ok(own) => planner::later(&latest.created_at, &own.created_at).to_string(),
            Err(Error::NoSaves) => latest.created_at.clone(),
            Err(error) => {
                log::error!("no backup of the local saves, so nothing is restored: {error}");
                return Ok(LaunchSync::KeptLocal { other });
            }
        };
        self.restore(game, latest)?;
        Ok(LaunchSync::KeptBoth { marker, other })
    }
}

#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    reason = "a stand-in for ludusavi in a test"
)]
mod tests {
    use super::*;
    use crate::{LocalFolder, TestDir, test_dir};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::{Arc, Mutex};

    const REGISTRY: &str = "[Volatile Environment] 1\n\"USERPROFILE\"=\"C:\\\\users\\\\";

    /// Replaces the ludusavi of `engine`. It copies `files` in the way of
    /// ludusavi and reports them. `None` is a failed scan.
    fn fake_scan(engine: &mut Engine, files: Option<Vec<PathBuf>>) {
        engine.ludusavi.start = Box::new(move |profile, _| {
            let Some(files) = &files else {
                return Err(Error::refused("scan failed"));
            };
            let word = |index: usize| profile.payload[index].to_str().unwrap();
            let object_id = word(profile.payload.len() - 1);
            let files: Vec<&str> = files
                .iter()
                .filter(|file| file.exists())
                .map(|file| file.to_str().unwrap())
                .collect();
            if files.is_empty() {
                return Ok(br#"{"overall":{"totalGames":0},"games":{}}"#.into());
            }
            if !profile.payload.iter().any(|word| word == "--preview") {
                let path = profile.payload.iter().position(|word| word == "--path");
                let out = Path::new(word(path.unwrap() + 1)).join(object_id);
                fs::create_dir_all(&out)?;
                let mut mapping =
                    "drives: {drive-0: \"\"}\nbackups:\n- name: .\n  files:\n".to_string();
                for file in &files {
                    let copy = out.join(format!("drive-0{file}"));
                    fs::create_dir_all(copy.parent().unwrap())?;
                    fs::copy(file, copy)?;
                    mapping += &format!("    {file:?}: {{hash: x, size: 1}}\n");
                }
                fs::write(out.join("mapping.yaml"), mapping)?;
            }
            let files: serde_json::Map<_, _> = files
                .iter()
                .map(|file| (file.to_string(), serde_json::json!({ "bytes": 1 })))
                .collect();
            let report = serde_json::json!({
                "overall": { "totalGames": 1 },
                "games": { object_id: { "files": files } },
            });
            Ok(report.to_string().into_bytes())
        });
    }

    /// One device with a Wine game. Devices of a test share the storage.
    struct Device {
        engine: Engine,
        game: Game,
        save: PathBuf,
    }

    fn device(dir: &TestDir, name: &str) -> Device {
        let home = dir.join(name);
        let user_data = home.join(".config/hydralauncher-native");
        let prefix = user_data.join("wine-prefixes/1");
        let profile = prefix.join("drive_c/users").join(name);
        fs::create_dir_all(&profile).unwrap();
        fs::write(prefix.join("user.reg"), format!("{REGISTRY}{name}\"\n")).unwrap();
        let save = profile.join("save.dat");
        let mut engine = Engine {
            storage: Box::new(LocalFolder {
                root: dir.join("storage"),
            }),
            ludusavi: Ludusavi::new(
                dir.join("ludusavi"),
                dir.join("manifest.yaml"),
                dir.join("config.yaml"),
            ),
            backups: user_data.join("Backups"),
            device_id: name.into(),
            hostname: format!("{name}-host"),
            dirs: HostDirs {
                home,
                user_data: vec![user_data],
                runtime: None,
                games: Vec::new(),
            },
        };
        fake_scan(&mut engine, Some(vec![save.clone()]));
        let id = GameId {
            shop: "steam".into(),
            object_id: "1".into(),
        };
        Device {
            engine,
            game: Game {
                id,
                saves: SaveLocation::Wine { prefix },
            },
            save,
        }
    }

    impl Device {
        fn back_up(&self, content: &str, marker: Option<&str>, keep: usize) -> BackedUp {
            fs::write(&self.save, content).unwrap();
            // dates have a resolution of one millisecond
            std::thread::sleep(std::time::Duration::from_millis(3));
            self.engine
                .back_up(&self.game, marker, None, None, keep)
                .unwrap()
        }

        fn sync(&self, marker: Option<&str>, unsynced: bool) -> Result<LaunchSync> {
            let state = SyncState {
                marker: marker.map(str::to_string),
                unsynced,
            };
            self.engine
                .sync_before_launch(&self.game, &state, "conflict")
        }

        fn saved(&self) -> String {
            fs::read_to_string(&self.save).unwrap()
        }

        fn list(&self) -> Vec<Artifact> {
            self.engine.storage.list(&self.game.id).unwrap()
        }
    }

    #[test]
    fn a_backup_of_one_device_is_restored_on_another() {
        let dir = test_dir("engine");
        let (deck, desktop) = (device(&dir, "deck"), device(&dir, "desktop"));
        let made = deck.back_up("deck 1", None, 10).artifact;
        assert_eq!(made.home_dir, "C:/users/deck");
        assert_eq!(made.device_name(), "deck-host");
        assert_eq!((made.is_frozen, made.conflict_safety), (false, false));
        assert_eq!(deck.list(), std::slice::from_ref(&made));

        // first run without saves
        let marker = made.created_at.clone();
        let restored = LaunchSync::Restored {
            marker: marker.clone(),
        };
        assert_eq!(desktop.sync(None, false).unwrap(), restored);
        assert_eq!(desktop.saved(), "deck 1");
        assert_eq!(
            desktop.sync(Some(&marker), false).unwrap(),
            LaunchSync::Unchanged
        );

        // a newer backup, no unsynced play
        let newer = deck.back_up("deck 2", Some(&marker), 10).artifact;
        let restored = LaunchSync::Restored {
            marker: newer.created_at,
        };
        assert_eq!(desktop.sync(Some(&marker), false).unwrap(), restored);
        assert_eq!(desktop.saved(), "deck 2");
        for name in [".backup-tmp", ".restore-tmp"] {
            for one in [&deck, &desktop] {
                let left = fs::read_dir(one.engine.backups.join(name));
                assert!(left.map_or(0, Iterator::count) == 0, "{name}");
            }
        }
    }

    #[test]
    fn a_first_run_with_local_saves_restores_nothing() {
        let dir = test_dir("engine-local");
        let (deck, desktop) = (device(&dir, "deck"), device(&dir, "desktop"));
        let marker = deck.back_up("deck", None, 10).artifact.created_at;
        fs::write(&desktop.save, "local").unwrap();
        let adopted = LaunchSync::Adopted { marker };
        assert_eq!(desktop.sync(None, false).unwrap(), adopted);
        assert_eq!(desktop.saved(), "local");
    }

    #[test]
    fn a_failed_scan_on_a_first_run_restores_nothing() {
        let dir = test_dir("engine-scan");
        let (deck, mut desktop) = (device(&dir, "deck"), device(&dir, "desktop"));
        let marker = deck.back_up("deck", None, 10).artifact.created_at;
        fake_scan(&mut desktop.engine, None);
        let adopted = LaunchSync::Adopted { marker };
        assert_eq!(desktop.sync(None, false).unwrap(), adopted);
        assert!(!desktop.save.exists());
    }

    #[test]
    fn a_conflict_keeps_both_versions() {
        let dir = test_dir("engine-conflict");
        let (deck, desktop) = (device(&dir, "deck"), device(&dir, "desktop"));
        let old = desktop.back_up("synced", None, 10).artifact.created_at;
        let theirs = deck.back_up("deck", Some(&old), 10).artifact;
        fs::write(&desktop.save, "crashed session").unwrap();

        let LaunchSync::KeptBoth { marker, other } = desktop.sync(Some(&old), true).unwrap() else {
            panic!("no conflict");
        };
        assert_eq!(other, theirs);
        assert_eq!(desktop.saved(), "deck");
        let own = desktop
            .list()
            .into_iter()
            .find(|artifact| artifact.conflict_safety)
            .unwrap();
        assert!(own.is_frozen);
        assert_eq!(own.label.as_deref(), Some("conflict"));
        assert_eq!(marker, own.created_at);
        assert_eq!(
            desktop.sync(Some(&marker), true).unwrap(),
            LaunchSync::Unchanged
        );
        // retention keeps it, and it holds the crashed session
        desktop.back_up("later", Some(&marker), 1);
        assert_eq!(desktop.list().len(), 2);
        desktop.engine.restore(&desktop.game, &own).unwrap();
        assert_eq!(desktop.saved(), "crashed session");
    }

    #[test]
    fn a_conflict_without_local_files_restores() {
        let dir = test_dir("engine-empty-conflict");
        let (deck, desktop) = (device(&dir, "deck"), device(&dir, "desktop"));
        let theirs = deck.back_up("deck", None, 10).artifact;
        let marker = theirs.created_at.clone();
        assert_eq!(
            desktop
                .sync(Some("2020-01-01T00:00:00.000Z"), true)
                .unwrap(),
            LaunchSync::KeptBoth {
                marker,
                other: theirs
            }
        );
        assert_eq!(desktop.saved(), "deck");
    }

    /// Refuses uploads, or changes, or everything.
    struct Broken(LocalFolder, &'static str, Arc<Mutex<u32>>);

    impl Broken {
        fn check(&self, action: &str) -> Result<()> {
            if self.1 == action {
                *self.2.lock().unwrap() += 1;
                return Err(Error::refused("offline"));
            }
            Ok(())
        }
    }

    impl Storage for Broken {
        fn list(&self, game: &GameId) -> Result<Vec<Artifact>> {
            self.check("list")?;
            self.0.list(game)
        }
        fn upload(&self, tar: &Path, artifact: &Artifact) -> Result<()> {
            self.check("upload")?;
            self.0.upload(tar, artifact)
        }
        fn download(&self, artifact: &Artifact) -> Result<crate::Tar> {
            self.0.download(artifact)
        }
        fn delete(&self, artifact: &Artifact) -> Result<()> {
            self.0.delete(artifact)
        }
        fn update(&self, artifact: &Artifact, change: &dyn Fn(&mut Artifact)) -> Result<()> {
            self.check("update")?;
            self.0.update(artifact, change)
        }
        fn test(&self) -> Result<String> {
            self.0.test()
        }
    }

    fn break_storage(dir: &TestDir, device: &mut Device, action: &'static str) -> Arc<Mutex<u32>> {
        let calls = Arc::new(Mutex::new(0));
        let root = dir.join("storage");
        device.engine.storage = Box::new(Broken(LocalFolder { root }, action, calls.clone()));
        calls
    }

    #[test]
    fn a_failed_protected_backup_stops_the_restore() {
        let dir = test_dir("engine-protect");
        let (deck, mut desktop) = (device(&dir, "deck"), device(&dir, "desktop"));
        let old = desktop.back_up("synced", None, 10).artifact.created_at;
        let other = deck.back_up("deck", Some(&old), 10).artifact;
        fs::write(&desktop.save, "crashed session").unwrap();
        let kept = LaunchSync::KeptLocal { other };

        let calls = break_storage(&dir, &mut desktop, "upload");
        assert_eq!(desktop.sync(Some(&old), true).unwrap(), kept);
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(desktop.saved(), "crashed session");

        break_storage(&dir, &mut desktop, "nothing");
        fake_scan(&mut desktop.engine, None);
        assert_eq!(desktop.sync(Some(&old), true).unwrap(), kept);
        assert_eq!(desktop.saved(), "crashed session");
        assert_eq!(desktop.list().len(), 2);
    }

    #[test]
    fn an_offline_storage_is_an_error() {
        let dir = test_dir("engine-offline");
        let mut desktop = device(&dir, "desktop");
        fs::write(&desktop.save, "local").unwrap();
        break_storage(&dir, &mut desktop, "list");
        assert!(desktop.sync(None, false).is_err());
        assert_eq!(desktop.saved(), "local");
        // the backup itself works
        assert_eq!(desktop.back_up("new", None, 1).superseded, None);
    }

    #[test]
    fn retention_and_the_backup_of_another_device() {
        let dir = test_dir("engine-retention");
        let (deck, mut desktop) = (device(&dir, "deck"), device(&dir, "desktop"));
        let first = desktop.back_up("1", None, 2).artifact.created_at;
        desktop.back_up("2", Some(&first), 2);
        let marker = desktop.back_up("3", Some(&first), 2).artifact.created_at;
        assert_eq!(desktop.list().len(), 2);

        // the deck uploads while a session runs here
        let theirs = deck.back_up("deck", Some(&marker), 10).artifact;
        break_storage(&dir, &mut desktop, "update");
        let done = desktop.back_up("4", Some(&marker), 1);
        assert_eq!(done.superseded.unwrap().id, theirs.id);
        assert_eq!(desktop.list().len(), 4, "no protection, no retention");

        break_storage(&dir, &mut desktop, "nothing");
        let done = desktop.back_up("5", Some(&marker), 1);
        assert_eq!(done.superseded.unwrap().id, theirs.id);
        let mut left = desktop.list();
        left.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        assert_eq!(left.len(), 2);
        assert!(left[0].id == theirs.id && left[0].is_frozen);
        assert_eq!(left[1].id, done.artifact.id);
    }

    #[test]
    fn a_backup_without_files_is_refused() {
        let dir = test_dir("engine-none");
        let desktop = device(&dir, "desktop");
        let result = desktop.engine.back_up(&desktop.game, None, None, None, 10);
        assert!(matches!(result, Err(Error::NoSaves)));
        assert_eq!(desktop.list(), []);
    }

    #[test]
    fn a_linked_secret_is_not_in_a_backup() {
        let dir = test_dir("engine-secret");
        let mut desktop = device(&dir, "desktop");
        let secret = dir.join("desktop/.ssh/id_ed25519");
        fs::create_dir_all(secret.parent().unwrap()).unwrap();
        fs::write(&secret, "secret").unwrap();
        symlink(&secret, &desktop.save).unwrap();
        // the path of the link, and the target that ludusavi reports for it
        for reported in [desktop.save.clone(), secret.clone()] {
            fake_scan(&mut desktop.engine, Some(vec![reported]));
            let result = desktop.engine.back_up(&desktop.game, None, None, None, 10);
            assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
        }
        assert!(!dir.join("storage").exists());
    }

    /// Puts a backup with this mapping and one file into the storage.
    fn plant(dir: &TestDir, device: &Device, file: &str, artifact: Artifact) -> Artifact {
        let tree = dir.join("tree");
        let _ = fs::remove_dir_all(&tree);
        let game = tree.join("1");
        fs::create_dir_all(game.join("drive-0")).unwrap();
        // a source for each spelling of the path
        let source = game.join("drive-0").join(file.trim_start_matches('/'));
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        let _ = fs::write(&source, "planted");
        let mapping =
            format!("drives: {{drive-0: \"\"}}\nbackups: [{{files: {{{file:?}: {{}}}}}}]");
        fs::write(game.join("mapping.yaml"), mapping).unwrap();
        let tar = dir.join(format!("{}.tar", Artifact::new_id()));
        scratch::pack(&Root::open(&tree).unwrap(), &tar).unwrap();
        let artifact = Artifact {
            id: Artifact::new_id(),
            shop: "steam".into(),
            object_id: "1".into(),
            created_at: Artifact::now(),
            ..artifact
        };
        device.engine.storage.upload(&tar, &artifact).unwrap();
        fs::remove_file(tar).unwrap();
        artifact
    }

    #[test]
    fn hostile_metadata_writes_nothing_outside() {
        let dir = test_dir("engine-hostile");
        let desktop = device(&dir, "desktop");
        let outside = dir.join("outside");
        fs::create_dir(&outside).unwrap();
        let file = outside.join("file");
        let file = file.to_str().unwrap();
        let native = Game {
            id: desktop.game.id.clone(),
            saves: SaveLocation::Native {
                home: desktop.engine.dirs.user_data[0].join("sandbox-homes/steam_1"),
            },
        };
        let classic = Game {
            id: desktop.game.id.clone(),
            saves: SaveLocation::Classic {
                home: desktop.engine.dirs.home.clone(),
                folders: vec![dir.join("desktop/memcards")],
            },
        };
        let traversal = "/old/../../../../../../../../tmp/file".to_string();
        for (path, old_home) in [
            (file.to_string(), "/nowhere"),
            (file.to_string(), ""),
            (format!("/old/../..{file}"), "/old"),
            (traversal, "/old"),
        ] {
            for game in [&desktop.game, &native, &classic] {
                let artifact = plant(
                    &dir,
                    &desktop,
                    &path,
                    Artifact {
                        home_dir: old_home.into(),
                        wine_prefix_path: Some("/old".into()),
                        ..Artifact::default()
                    },
                );
                assert!(desktop.engine.restore(game, &artifact).is_err(), "{path}");
            }
        }
        let left = fs::read_dir(desktop.engine.backups.join(".restore-tmp")).unwrap();
        assert_eq!(left.count(), 0);
        for artifact in desktop.list() {
            assert!(desktop.engine.storage.download(&artifact).is_ok(), "stored");
        }
        assert_eq!(desktop.list().len(), 12);
        // a home that covers the path keeps the file in the home of the game
        let whole = Artifact {
            home_dir: dir.to_str().unwrap().into(),
            ..Artifact::default()
        };
        let artifact = plant(&dir, &desktop, file, whole);
        desktop.engine.restore(&native, &artifact).unwrap();
        let home = desktop.engine.dirs.user_data[0].join("sandbox-homes/steam_1");
        assert!(home.join("outside/file").is_file());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert!(!dir.join("desktop/memcards").exists());
    }

    #[test]
    fn a_classic_uses_the_folders_of_its_emulator() {
        let dir = test_dir("engine-classic");
        let mut one = device(&dir, "one");
        let mut two = device(&dir, "two");
        for (device, name) in [(&mut one, "one"), (&mut two, "two")] {
            let home = dir.join(name);
            let folder = home.join(".config/PCSX2/memcards");
            fs::create_dir_all(home.join(".config/PCSX2")).unwrap();
            device.save = folder.join("card.ps2");
            device.game.saves = SaveLocation::Classic {
                home,
                folders: vec![folder],
            };
            fake_scan(&mut device.engine, Some(vec![device.save.clone()]));
        }
        fs::create_dir(one.save.parent().unwrap()).unwrap();
        let made = one.back_up("card", None, 10).artifact;
        assert_eq!(made.wine_prefix_path, None);
        // an empty scan proves nothing for a classic
        assert!(matches!(
            two.sync(None, false).unwrap(),
            LaunchSync::Adopted { .. }
        ));
        fs::create_dir(two.save.parent().unwrap()).unwrap();
        two.engine.restore(&two.game, &made).unwrap();
        assert_eq!(two.saved(), "card");
    }

    #[test]
    fn a_prefix_that_is_not_a_game_folder_is_refused() {
        let dir = test_dir("engine-prefix");
        let desktop = device(&dir, "desktop");
        let made = desktop.back_up("x", None, 10).artifact;
        let home = desktop.engine.dirs.home.clone();
        for folder in [home.clone(), home.join(".ssh"), "/etc/..".into()] {
            for saves in [
                SaveLocation::Wine {
                    prefix: folder.clone(),
                },
                SaveLocation::Native { home: folder },
            ] {
                let game = Game {
                    id: desktop.game.id.clone(),
                    saves,
                };
                let result = desktop.engine.restore(&game, &made);
                assert!(matches!(result, Err(Error::Sandbox(_))), "{result:?}");
                assert!(desktop.engine.preview(&game).is_err());
            }
        }
        assert!(!home.join(".ssh").exists());
    }

    /// `tests/golden/generate.mjs` made the backup with the tar library of the
    /// Electron fork.
    #[test]
    fn restores_a_backup_of_the_electron_fork() {
        let dir = test_dir("engine-electron");
        let desktop = device(&dir, "desktop");
        let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/steam-1");
        fs::create_dir_all(dir.join("storage/steam-1")).unwrap();
        for file in fs::read_dir(golden).unwrap() {
            let file = file.unwrap();
            fs::copy(
                file.path(),
                dir.join("storage/steam-1").join(file.file_name()),
            )
            .unwrap();
        }
        let listed = desktop.list();
        assert_eq!(listed[0].device_name(), "steamdeck");
        let marker = listed[0].created_at.clone();
        let restored = LaunchSync::Restored { marker };
        assert_eq!(desktop.sync(None, false).unwrap(), restored);
        let folder = "AppData/Roaming/Game With A Rather Long Folder Name/slot one.sav";
        let save = desktop.save.with_file_name(folder);
        assert_eq!(fs::read_to_string(save).unwrap(), "saved on the deck");
    }

    /// Runs the pinned ludusavi without the sandbox, which the build container
    /// cannot start: `tools/fetch-binaries.sh`, then `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs binaries/ludusavi/ludusavi"]
    fn the_real_ludusavi_accepts_the_command() {
        let dir = test_dir("engine-real");
        let program =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../binaries/ludusavi/ludusavi");
        let mut manifest =
            "'1':\n  files:\n    <winAppData>/Game: {}\n    <xdgData>/game: {}\n".to_string();
        manifest += "'2':\n  files:\n    <winAppData>/Other: {}\n";
        fs::write(dir.join("manifest.yaml"), manifest).unwrap();
        let (mut deck, mut desktop) = (device(&dir, "deck"), device(&dir, "desktop"));
        for one in [&mut deck, &mut desktop] {
            one.save = one.save.with_file_name("AppData/Roaming/Game/saves/1.sav");
            one.engine.ludusavi = Ludusavi::new(
                program.clone(),
                dir.join("manifest.yaml"),
                dir.join("config.yaml"),
            );
            one.engine.ludusavi.start = Box::new(|profile, _| {
                let output = std::process::Command::new(&profile.payload[0])
                    .args(&profile.payload[1..])
                    .current_dir(&profile.chdir)
                    .output()?;
                match output.status.success() {
                    true => Ok(output.stdout),
                    false => Err(Error::refused(format!("{output:?}"))),
                }
            });
        }
        fs::create_dir_all(deck.save.parent().unwrap()).unwrap();
        let made = deck.back_up("deck", None, 10).artifact;
        let files = deck.engine.preview(&deck.game).unwrap().games["1"]
            .files
            .clone();
        let found: Vec<String> = files.unwrap().into_keys().collect();
        assert_eq!(found, [deck.save.to_str().unwrap()]);
        // positive: the prefix has no save
        assert!(matches!(
            desktop.sync(None, false).unwrap(),
            LaunchSync::Restored { .. }
        ));
        assert_eq!(desktop.saved(), "deck");

        // a link to a secret: without the sandbox the check of the sources stops it
        let secret = dir.join("secret");
        fs::write(&secret, "secret").unwrap();
        symlink(&secret, deck.save.with_file_name("2.sav")).unwrap();
        let result = deck.engine.back_up(&deck.game, None, None, None, 10);
        assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
        assert_eq!(deck.list(), [made]);

        // a game that the manifest does not know
        let unknown = Game {
            id: GameId {
                shop: "steam".into(),
                object_id: "3".into(),
            },
            saves: deck.game.saves.clone(),
        };
        assert!(deck.engine.preview(&unknown).is_err());

        // a Linux game in its sandbox home, and a folder that the user chose
        let home = deck.engine.dirs.user_data[0].join("sandbox-homes/steam_1");
        for folder in [".local/share/game", "custom"] {
            fs::create_dir_all(home.join(folder)).unwrap();
            fs::write(home.join(folder).join("save"), folder).unwrap();
        }
        let mut native = Game {
            id: deck.game.id.clone(),
            saves: SaveLocation::Native { home: home.clone() },
        };
        let files = |game: &Game| {
            let report = deck.engine.preview(game).unwrap();
            let files = report.games[&game.id.object_id].files.clone().unwrap();
            files.into_keys().collect::<Vec<_>>()
        };
        let save = home.join(".local/share/game/save");
        assert_eq!(files(&native), [save.to_str().unwrap()]);
        native.id.object_id = "custom-1".into();
        let custom = home.join("custom");
        crate::set_custom_path(&dir.join("config.yaml"), "custom-1", custom.to_str()).unwrap();
        assert_eq!(files(&native), [custom.join("save").to_str().unwrap()]);
        let result = deck.engine.back_up(&native, None, None, None, 10);
        let made = result.unwrap().artifact;
        fs::write(custom.join("save"), "changed").unwrap();
        deck.engine.restore(&native, &made).unwrap();
        assert_eq!(fs::read_to_string(custom.join("save")).unwrap(), "custom");
    }
}
