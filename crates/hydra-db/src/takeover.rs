//! The one-way takeover of an Electron profile.
//!
//! The database is copied and the source stays as it is. Games, prefixes, sandbox
//! homes and backups are used in their place, so the Electron app must not run
//! on them any more. A marker is written first and another one last: a start that
//! finds only the first one repeats the import.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::import::{self, Origin};
use crate::{Db, Error, Result, keys};

const STARTED: &str = "electron-import.started";
const DONE: &str = "electron-import.done";

/// The profile of a finished import.
pub fn imported_from(native: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(native.join(DONE)).ok()?;
    let path = PathBuf::from(text.trim_end_matches('\n'));
    path.is_absolute().then_some(path)
}

/// Whether the Electron app uses the profile now. Chromium keeps a link to its
/// socket and a link that names its host and pid.
pub fn is_in_use(profile: &Path) -> bool {
    #[cfg(unix)]
    if std::os::unix::net::UnixStream::connect(profile.join("SingletonSocket")).is_ok() {
        return true;
    }
    let Ok(lock) = std::fs::read_link(profile.join("SingletonLock")) else {
        return false;
    };
    let lock = lock.to_string_lossy().into_owned();
    let pid = lock
        .rsplit('-')
        .next()
        .and_then(|pid| pid.parse::<u32>().ok());
    // a pid can belong to another program after a crash
    pid.and_then(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok())
        .is_some_and(|line| {
            String::from_utf8_lossy(&line)
                .to_lowercase()
                .contains("hydra")
        })
}

/// What the start must do about an Electron profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Need {
    Nothing,
    /// Ask the user, then call [`take_over`].
    Import(PathBuf),
    /// The Electron app runs on this profile.
    InUse(PathBuf),
}

/// Reads only. `candidate` is where an Electron profile can be.
pub fn need(native: &Path, candidate: Option<&Path>, db_name: &str) -> Need {
    if let Some(profile) = imported_from(native) {
        return match is_in_use(&profile) {
            true => Need::InUse(profile),
            false => Need::Nothing,
        };
    }
    let own = native.join(db_name).join("CURRENT").exists();
    let interrupted = native.join(STARTED).exists();
    let source = candidate.filter(|dir| dir.join(db_name).join("CURRENT").exists());
    match source {
        Some(profile) if !own || interrupted => match is_in_use(profile) {
            true => Need::InUse(profile.into()),
            false => Need::Import(profile.into()),
        },
        _ => Need::Nothing,
    }
}

/// [`need`], but gives an Electron app that quits up to `limit` to do so.
pub fn need_once_free(
    native: &Path,
    candidate: Option<&Path>,
    db_name: &str,
    limit: Duration,
) -> Need {
    let end = Instant::now() + limit;
    loop {
        let found = need(native, candidate, db_name);
        if !matches!(found, Need::InUse(_)) || Instant::now() >= end {
            return found;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn io(what: &Path) -> impl Fn(std::io::Error) -> Error {
    move |error| Error(format!("{}: {error}", what.display()))
}

fn copy_if_there(from: &Path, to: &Path) -> Result<()> {
    if !from.is_file() {
        return Ok(());
    }
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder).map_err(io(folder))?;
    }
    std::fs::copy(from, to).map(drop).map_err(io(from))
}

/// Imports the profile. The user has confirmed it.
pub fn take_over(native: &Path, profile: &Path, db_name: &str) -> Result<Db> {
    std::fs::create_dir_all(native).map_err(io(native))?;
    let started = native.join(STARTED);
    let target = native.join(db_name);
    if started.exists() && target.exists() {
        // the part of an import that did not finish
        std::fs::remove_dir_all(&target).map_err(io(&target))?;
    }
    std::fs::write(&started, "").map_err(io(&started))?;
    let (db, origin) = import::open_or_import(native, Some(profile), db_name)?;
    if !matches!(origin, Origin::Imported { .. }) {
        return Err(Error("the Electron profile has no database".into()));
    }
    if is_in_use(profile) {
        return Err(Error("the Electron app started during the import".into()));
    }

    // the same device id and backup location keep the sync history valid
    copy_if_there(&profile.join("device-id"), &native.join("device-id"))?;
    let config = "ludusavi/config.yaml";
    copy_if_there(&profile.join(config), &native.join(config))?;
    let mut preferences: Map<String, Value> = db.get(keys::USER_PREFERENCES).unwrap_or_default();
    let backups = profile.join("Backups");
    let chosen = preferences.get("backupLocalPath").and_then(Value::as_str);
    if chosen.is_none_or(|path| path.trim().is_empty()) && backups.is_dir() {
        preferences.insert("backupLocalPath".into(), json!(backups));
        db.put(keys::USER_PREFERENCES, &preferences)?;
    }
    // the fork never signs in, so it keeps no session
    db.delete(keys::AUTH)?;
    db.delete(keys::USER)?;

    let done = native.join(DONE);
    let partial = native.join("electron-import.partial");
    std::fs::write(&partial, format!("{}\n", profile.display())).map_err(io(&partial))?;
    std::fs::rename(&partial, &done).map_err(io(&done))?;
    std::fs::remove_file(&started).map_err(io(&started))?;
    Ok(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "hydra-db";

    fn setup(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("hydra-takeover-{}-{name}", std::process::id()));
        let (native, profile) = (root.join("native"), root.join("electron"));
        std::fs::create_dir_all(profile.join("Backups/steam-1")).unwrap();
        std::fs::create_dir_all(profile.join("ludusavi")).unwrap();
        std::fs::write(profile.join("device-id"), "device").unwrap();
        std::fs::write(profile.join("ludusavi/config.yaml"), "customGames: []").unwrap();
        let db = Db::open(profile.join(NAME)).unwrap();
        db.put(
            keys::USER_PREFERENCES,
            &json!({"seccompLevel": "high", "allowCamera": true}),
        )
        .unwrap();
        db.put(keys::AUTH, &json!({"accessToken": "x"})).unwrap();
        let game = json!({
            "title": "G", "sandboxDisabled": false, "seccompLevel": "low", "seccompAudit": true,
            "networkIsolationDisabled": true, "allowMicrophone": true, "sandboxExtraPaths": ["/x"],
            "sandboxShareIpc": true, "useGamescope": false, "automaticCloudSync": true,
            "backupsToKeep": 3, "lastSyncedBackupAt": "2026-01-01T00:00:00.000Z",
            "collectionIds": ["c"],
        });
        db.put_in(keys::GAMES, "steam:1", &game).unwrap();
        db.put_in(
            keys::GAME_COLLECTIONS,
            "c",
            &json!({"id": "c", "name": "RPG"}),
        )
        .unwrap();
        (root, native, profile)
    }

    fn content(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().is_file())
            .map(|entry| (entry.path(), std::fs::read(entry.path()).unwrap()))
            .collect();
        files.sort();
        files
    }

    #[test]
    fn settings_and_history_survive_and_the_source_stays() {
        let (root, native, profile) = setup("all");
        assert_eq!(
            need(&native, Some(&profile), NAME),
            Need::Import(profile.clone())
        );
        assert!(!native.exists(), "the question writes nothing");
        let before = content(&profile.join(NAME));
        {
            let db = take_over(&native, &profile, NAME).unwrap();
            let copy = root.join("copy");
            crate::local_storage::copy_dir_without_lock(&profile.join(NAME), &copy).unwrap();
            let source = Db::open(&copy).unwrap();
            assert_eq!(
                db.get_in::<Value>(keys::GAMES, "steam:1"),
                source.get_in::<Value>(keys::GAMES, "steam:1"),
            );
            let preferences: Value = db.get(keys::USER_PREFERENCES).unwrap();
            assert_eq!(preferences["seccompLevel"], "high");
            assert_eq!(
                preferences["backupLocalPath"],
                json!(profile.join("Backups"))
            );
            assert!(db.get_in::<Value>(keys::GAME_COLLECTIONS, "c").is_some());
            assert!(db.get::<Value>(keys::AUTH).is_none(), "no session");
        }
        assert_eq!(content(&profile.join(NAME)), before);
        assert_eq!(std::fs::read(native.join("device-id")).unwrap(), b"device");
        assert!(native.join("ludusavi/config.yaml").is_file());
        assert_eq!(imported_from(&native), Some(profile.clone()));
        assert_eq!(need(&native, Some(&profile), NAME), Need::Nothing);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_interrupted_import_repeats() {
        let (root, native, profile) = setup("interrupted");
        drop(take_over(&native, &profile, NAME).unwrap());
        std::fs::remove_file(native.join(DONE)).unwrap();
        std::fs::write(native.join(STARTED), "").unwrap();
        std::fs::remove_file(native.join("device-id")).unwrap();
        assert_eq!(
            need(&native, Some(&profile), NAME),
            Need::Import(profile.clone())
        );
        drop(take_over(&native, &profile, NAME).unwrap());
        assert!(native.join("device-id").is_file() && !native.join(STARTED).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_running_electron_app_is_seen() {
        let (root, native, profile) = setup("running");
        let socket =
            std::os::unix::net::UnixListener::bind(profile.join("SingletonSocket")).unwrap();
        assert_eq!(
            need(&native, Some(&profile), NAME),
            Need::InUse(profile.clone())
        );
        drop(socket);
        // a crash leaves the links behind
        std::os::unix::fs::symlink("host-999999999", profile.join("SingletonLock")).unwrap();
        assert!(!is_in_use(&profile));
        drop(take_over(&native, &profile, NAME).unwrap());
        std::fs::remove_file(profile.join("SingletonSocket")).unwrap();
        let _socket =
            std::os::unix::net::UnixListener::bind(profile.join("SingletonSocket")).unwrap();
        assert_eq!(need(&native, None, NAME), Need::InUse(profile.clone()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_launcher_with_its_own_data_never_imports() {
        let (root, native, profile) = setup("own");
        drop(Db::open(native.join(NAME)).unwrap());
        assert_eq!(need(&native, Some(&profile), NAME), Need::Nothing);
        assert_eq!(need(&root.join("none"), Some(&root), NAME), Need::Nothing);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_update_waits_until_the_electron_app_has_quit() {
        let (root, native, profile) = setup("quits");
        let app = std::os::unix::net::UnixListener::bind(profile.join("SingletonSocket")).unwrap();
        let wait = |limit| need_once_free(&native, Some(&profile), NAME, limit);
        assert_eq!(wait(Duration::ZERO), Need::InUse(profile.clone()));
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(app);
            });
            assert_eq!(wait(Duration::from_secs(20)), Need::Import(profile.clone()));
        });
        let _ = std::fs::remove_dir_all(root);
    }
}
