//! Save backups without an account: a restore before the start of a game, a
//! backup after its end, and the actions of the backup screens. The engine is
//! `hydra-local-save`; the backups have the format of the Electron fork.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use hydra_core::library_actions::{now_iso, update_game_record};
use hydra_db::{Db, keys};
use hydra_launch::contain::{self, Contained};
use hydra_launch::watcher::Lifecycle;
use hydra_local_save::{
    Artifact, Engine, Error, Game, GameId, LaunchSync, LocalFolder, Ludusavi, Rclone, SaveLocation,
    Storage, SyncState, backups_to_keep, custom_path,
};
use hydra_sandbox::registry::{self, Kind};
use serde_json::{Map, Value, json};

/// The save locations of all games: ludusavi's list with Hydra's additions, from
/// the server that the Electron fork uses too. It decides only what a backup
/// scans, and the scan sees only the save folders of the game.
const MANIFEST_URL: &str = "https://cdn.losbroxas.org/manifest.yaml";
const MANIFEST_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MANIFEST_LIMIT: u64 = 128 << 20;

type Outcome<T> = Result<T, String>;

/// The texts of the app on a worker thread, where `app::tr` panics.
fn tr_with(key: &str, args: &[(&str, hydra_i18n::Arg)]) -> String {
    let language = preferences(&crate::app::db());
    let language = text(&language, "language").unwrap_or("en");
    hydra_i18n::I18n::new(language).t_with(key, args)
}

fn tr(key: &str) -> String {
    tr_with(key, &[])
}

/// One backup or restore at a time: two would work on the same saves.
fn exclusive() -> MutexGuard<'static, ()> {
    static WORK: Mutex<()> = Mutex::new(());
    WORK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn text<'a>(record: &'a Value, key: &str) -> Option<&'a str> {
    let text = record.get(key)?.as_str()?.trim();
    (!text.is_empty()).then_some(text)
}

fn preferences(db: &Db) -> Value {
    db.get(keys::USER_PREFERENCES).unwrap_or_default()
}

fn game_id(key: &str) -> Option<GameId> {
    let (shop, object_id) = key.split_once(':')?;
    Some(GameId {
        shop: shop.into(),
        object_id: object_id.into(),
    })
}

fn data_dir() -> Outcome<PathBuf> {
    hydra_db::paths::native_user_data().ok_or_else(|| "The data folder is not known".into())
}

/// A random id that tells the backups of this installation from others. Games
/// never see it.
fn device_id(folder: &Path) -> std::io::Result<String> {
    let file = folder.join("device-id");
    let stored = std::fs::read_to_string(&file).unwrap_or_default();
    if !stored.trim().is_empty() {
        return Ok(stored.trim().to_string());
    }
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::write(&file, &id)?;
    Ok(id)
}

/// The list of save locations, at most a day old. An older copy is used when the
/// download fails.
fn manifest(folder: &Path) -> Outcome<PathBuf> {
    let file = folder.join("manifest.yaml");
    let age = file.metadata().and_then(|meta| meta.modified());
    if age.is_ok_and(|time| time.elapsed().is_ok_and(|age| age < MANIFEST_AGE)) {
        return Ok(file);
    }
    let download = || -> Result<(), Box<dyn std::error::Error>> {
        let client = reqwest::blocking::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(60))
            .build()?;
        let answer = client.get(MANIFEST_URL).send()?.error_for_status()?;
        let mut bytes = Vec::new();
        answer.take(MANIFEST_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MANIFEST_LIMIT || bytes.is_empty() {
            return Err("the manifest has a wrong size".into());
        }
        let partial = folder.join("manifest.yaml.partial");
        std::fs::write(&partial, bytes)?;
        std::fs::rename(partial, &file)?;
        Ok(())
    };
    match download() {
        Ok(()) => Ok(file),
        Err(error) if file.is_file() => {
            log::warn!("the save manifest stays as it is: {error}");
            Ok(file)
        }
        Err(error) => Err(format!(
            "The list of save locations is not available: {error}"
        )),
    }
}

/// The program that the release brings, or the one of the system.
fn ludusavi() -> Outcome<PathBuf> {
    if let Some(system) = hydra_sandbox::trusted_bin::resolve("ludusavi") {
        return Ok(system);
    }
    let shipped = hydra_archive::seven_zip::binary();
    let folder = shipped.parent().unwrap_or(Path::new("/"));
    [folder.join("ludusavi/ludusavi"), folder.join("ludusavi")]
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| "ludusavi is missing from this release".into())
}

fn storage(preferences: &Value, backups: &Path) -> Box<dyn Storage> {
    if text(preferences, "backupBackend") == Some("rclone") {
        let remote = text(preferences, "rcloneRemote").unwrap_or_default();
        return Box::new(Rclone::new(remote, backups.to_path_buf()));
    }
    let root = text(preferences, "backupLocalPath").map(PathBuf::from);
    Box::new(LocalFolder {
        root: root.unwrap_or_else(|| backups.to_path_buf()),
    })
}

fn engine(db: &Db) -> Outcome<Engine> {
    let data = data_dir()?;
    let backups = data.join("Backups");
    let config = data.join("ludusavi");
    std::fs::create_dir_all(&backups).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&config).map_err(|error| error.to_string())?;
    Ok(Engine {
        storage: storage(&preferences(db), &backups),
        ludusavi: Ludusavi::new(ludusavi()?, manifest(&config)?, config.join("config.yaml")),
        device_id: device_id(&data).map_err(|error| error.to_string())?,
        hostname: gethostname::gethostname().to_string_lossy().into_owned(),
        dirs: contain::host_dirs(db).map_err(|error| error.to_string())?,
        backups,
    })
}

fn is_windows_game(game: &Value) -> bool {
    text(game, "executablePath").is_none_or(|path| path.to_lowercase().ends_with(".exe"))
}

fn save_location(db: &Db, key: &str, id: &GameId, game: &Value) -> Outcome<SaveLocation> {
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default()
    };
    if id.shop == "launchbox" {
        // The emulator runs without a sandbox, so only the folder that the user
        // chose for this game may be read and written.
        let config = data_dir()?.join("ludusavi/config.yaml");
        let folder = custom_path(&config, &id.object_id).map_err(|error| error.to_string())?;
        let folder = folder.ok_or_else(|| tr("fork.classic_needs_save_folder"))?;
        return Ok(SaveLocation::Classic {
            home: home(),
            folders: vec![folder.into()],
        });
    }
    if is_windows_game(game) {
        let preferences = preferences(db);
        let prefix = hydra_launch::compatibility_context(
            game.as_object(),
            preferences.as_object(),
            &id.object_id,
        )
        .wine_prefix;
        let prefix = prefix.ok_or("The game has no Wine prefix")?;
        return Ok(SaveLocation::Wine { prefix });
    }
    let executable = text(game, "executablePath").unwrap_or_default();
    let contained = Contained::new(db, Kind::Game, key, Path::new(executable));
    match contained.home().filter(|_| contained.sandboxed()) {
        Some(home) => Ok(SaveLocation::Native { home }),
        // it saves in the real home, which a restore must never write
        None => Err(tr("fork.backup_needs_sandbox")),
    }
}

struct Subject {
    key: String,
    record: Value,
    game: Game,
    engine: Engine,
}

fn subject(db: &Db, key: &str) -> Outcome<Subject> {
    let id = game_id(key).ok_or("Invalid game")?;
    let record: Value = db.get_in(keys::GAMES, key).ok_or("Unknown game")?;
    let saves = save_location(db, key, &id, &record)?;
    Ok(Subject {
        key: key.into(),
        game: Game { id, saves },
        engine: engine(db)?,
        record,
    })
}

fn patch(db: &Db, key: &str, change: impl FnOnce(&mut Map<String, Value>)) {
    if let Err(error) = update_game_record(db, key, change) {
        log::error!("cannot store the backup state of {key}: {error}");
    }
}

fn set_marker(db: &Db, key: &str, marker: &str, synced: bool) {
    patch(db, key, |game| {
        game.insert("lastSyncedBackupAt".into(), json!(marker));
        if synced {
            game.insert("unsyncedSince".into(), Value::Null);
        }
    });
}

fn mark_unsynced(db: &Db, key: &str) {
    patch(db, key, |game| {
        if game.get("unsyncedSince").is_none_or(Value::is_null) {
            game.insert("unsyncedSince".into(), json!(now_iso()));
        }
    });
}

fn is_automatic(game: &Value) -> bool {
    game.get("automaticCloudSync").and_then(Value::as_bool) == Some(true)
}

fn title(game: &Value) -> String {
    text(game, "title").unwrap_or_default().to_string()
}

/// A desktop notification: it stays visible while the game takes the screen.
fn tell(title: String, body: String) {
    super::notify::show_silent(title, body);
}

fn device(artifact: &Artifact) -> &str {
    match artifact.hostname.as_str() {
        "" => "?",
        name => name,
    }
}

fn label(key: &str) -> String {
    let language = preferences(&crate::app::db());
    let language = text(&language, "language").unwrap_or("en");
    let date = hydra_core::library::parse_iso_millis(&now_iso())
        .map(|ms| hydra_i18n::date::format_date_time(language, ms))
        .unwrap_or_default();
    let device = gethostname::gethostname().to_string_lossy().into_owned();
    tr_with(
        key,
        &[
            ("date", date.as_str().into()),
            ("device", device.as_str().into()),
        ],
    )
}

/// A restore into a new prefix needs the registry that Wine writes first.
fn prepare_prefix(db: &Db, subject: &Subject) {
    let SaveLocation::Wine { prefix } = &subject.game.saves else {
        return;
    };
    if prefix.join("user.reg").is_file() {
        return;
    }
    let preferences = preferences(db);
    let id = &subject.game.id.object_id;
    let context = hydra_launch::compatibility_context(
        subject.record.as_object(),
        preferences.as_object(),
        id,
    );
    // a file in it, so that the program gets the prefix and not its parent
    let program = prefix.join("user.reg");
    let contained = Contained::new(db, Kind::Tool, &subject.key, &program);
    let proton = context.proton_path.as_deref();
    let key = Some(subject.key.as_str());
    let made = hydra_launch::umu::prepare_prefix(&contained, prefix, proton, Some(id), key);
    if let Err(error) = made {
        log::warn!(
            "the prefix of {} is not ready for a restore: {error}",
            subject.key
        );
    }
}

/// Before the start of a game with automatic backups. It never stops the start.
pub fn before_launch(db: &Db, key: &str) {
    let Some(record) = db.get_in::<Value>(keys::GAMES, key) else {
        return;
    };
    if !is_automatic(&record) || !has_save_folder(key, &record) || emulator_runs(key) {
        return;
    }
    let _work = exclusive();
    let sync = || -> Outcome<LaunchSync> {
        let subject = subject(db, key)?;
        let error = |error: Error| error.to_string();
        let listed = subject
            .engine
            .storage
            .list(&subject.game.id)
            .map_err(error)?;
        if listed.is_empty() {
            return Ok(LaunchSync::Unchanged);
        }
        prepare_prefix(db, &subject);
        let state = SyncState {
            marker: text(&subject.record, "lastSyncedBackupAt").map(str::to_string),
            unsynced: text(&subject.record, "unsyncedSince").is_some(),
        };
        let conflict = label("game_details.conflict_backup_from");
        let done = subject
            .engine
            .sync_before_launch(&subject.game, &state, &conflict);
        done.map_err(error)
    };
    let name = title(&record);
    match sync() {
        Ok(LaunchSync::Unchanged) => {}
        Ok(LaunchSync::Adopted { marker }) => {
            set_marker(db, key, &marker, false);
            // no backup holds the local saves
            mark_unsynced(db, key);
        }
        Ok(LaunchSync::Restored { marker }) => set_marker(db, key, &marker, false),
        Ok(LaunchSync::KeptBoth { marker, other }) => {
            set_marker(db, key, &marker, true);
            let body = tr_with("fork.saves_kept_both", &[("device", device(&other).into())]);
            tell(name, body);
        }
        Ok(LaunchSync::KeptLocal { other }) => {
            let body = tr_with(
                "fork.saves_kept_local",
                &[("device", device(&other).into())],
            );
            tell(name, body);
        }
        Err(error) => {
            log::error!("save sync before the start of {key}: {error}");
            // the next start treats a newer backup as a conflict
            mark_unsynced(db, key);
            let title = tr("game_details.cloud_save_v2_auto_sync_failed_title");
            tell(title, format!("{name}: {error}"));
        }
    }
}

/// The start and the end of a game. The hook runs on the thread of the watcher.
pub fn on_lifecycle(db: &std::sync::Arc<Db>, event: Lifecycle, key: &str) {
    // Stays set when the session ends without a backup. Also with the automatic
    // backup off: the user can turn it on later.
    if event == Lifecycle::Opened {
        mark_unsynced(db, key);
    }
    let record: Value = db.get_in(keys::GAMES, key).unwrap_or_default();
    if !is_automatic(&record) || classic_folder(key).is_some_and(|folder| folder.is_none()) {
        return;
    }
    match event {
        Lifecycle::Opened => {}
        Lifecycle::Closed => {
            let (db, key) = (db.clone(), key.to_string());
            std::thread::spawn(move || {
                let label = label("game_details.automatic_backup_from");
                if let Err(error) = back_up(&db, &key, Some(label)) {
                    log::error!("backup after the end of {key}: {error}");
                    let title = tr("game_details.backup_failed");
                    tell(title, format!("{}: {error}", title_of(&db, &key)));
                }
            });
        }
    }
}

fn title_of(db: &Db, key: &str) -> String {
    title(&db.get_in::<Value>(keys::GAMES, key).unwrap_or_default())
}

fn refuse_while_running(key: &str) -> Outcome<()> {
    match registry::find(Kind::Game, key).is_some() || emulator_runs(key) {
        true => Err(tr("fork.backup_game_runs")),
        false => Ok(()),
    }
}

fn emulator_runs(key: &str) -> bool {
    hydra_emulators::session::is_running(key)
}

/// The save folder that the user chose for a classic. `None` for other games.
fn classic_folder(key: &str) -> Option<Option<String>> {
    let id = key.strip_prefix("launchbox:")?;
    let config = data_dir().ok()?.join("ludusavi/config.yaml");
    Some(custom_path(&config, id).ok().flatten())
}

/// A classic without a save folder has no automatic backup. The user hears it
/// once per run of the launcher.
fn has_save_folder(key: &str, record: &Value) -> bool {
    static TOLD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    if classic_folder(key).is_none_or(|folder| folder.is_some()) {
        return true;
    }
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    if !told.iter().any(|other| other == key) {
        told.push(key.to_string());
        let name = title(record);
        let reason = tr("fork.classic_needs_save_folder");
        let heading = tr("game_details.cloud_save_v2_auto_sync_failed_title");
        tell(heading, format!("{name}: {reason}"));
    }
    false
}

/// `Ok(false)` when the game has no saves yet.
pub fn back_up(db: &Db, key: &str, label: Option<String>) -> Outcome<bool> {
    let _work = exclusive();
    // after the lock: a game can start while another backup runs
    refuse_while_running(key)?;
    let subject = subject(db, key)?;
    let number = |record: &Value, name: &str| record.get(name).and_then(Value::as_i64);
    let keep = backups_to_keep(
        number(&subject.record, "backupsToKeep"),
        number(&preferences(db), "defaultBackupsToKeep"),
    );
    let marker = text(&subject.record, "lastSyncedBackupAt");
    let label = label.or_else(|| Some(self::label("game_details.backup_from")));
    match subject
        .engine
        .back_up(&subject.game, marker, label, None, keep)
    {
        Ok(done) => {
            set_marker(db, key, &done.artifact.created_at, true);
            if let Some(other) = done.superseded {
                let body = tr_with(
                    "fork.saves_superseded",
                    &[("device", device(&other).into())],
                );
                tell(title(&subject.record), body);
            }
            Ok(true)
        }
        Err(Error::NoSaves) => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

pub fn restore(db: &Db, key: &str, artifact: &Artifact) -> Outcome<()> {
    let _work = exclusive();
    refuse_while_running(key)?;
    let subject = subject(db, key)?;
    prepare_prefix(db, &subject);
    let restored = subject.engine.restore(&subject.game, artifact);
    restored.map_err(|error| error.to_string())?;
    // The user chose this state over every newer backup, so the next start must
    // not restore one of them.
    let listed = subject.engine.storage.list(&subject.game.id);
    let listed = listed.unwrap_or_default();
    let marker = listed
        .iter()
        .fold(artifact.created_at.as_str(), |marker, other| {
            hydra_local_save::later(marker, &other.created_at)
        });
    set_marker(db, key, marker, true);
    Ok(())
}

fn own_storage(db: &Db) -> Outcome<Box<dyn Storage>> {
    storage_of(&preferences(db))
}

fn storage_of(preferences: &Value) -> Outcome<Box<dyn Storage>> {
    Ok(storage(preferences, &data_dir()?.join("Backups")))
}

/// Newest first.
pub fn list(db: &Db, key: &str) -> Outcome<Vec<Artifact>> {
    let id = game_id(key).ok_or("Invalid game")?;
    let listed = own_storage(db)?.list(&id);
    let mut artifacts = listed.map_err(|error| error.to_string())?;
    artifacts.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(artifacts)
}

pub enum Change<'a> {
    Delete,
    Rename(&'a str),
    Protect(bool),
}

pub fn change(db: &Db, artifact: &Artifact, change: Change) -> Outcome<()> {
    let storage = own_storage(db)?;
    let done = match change {
        Change::Delete => storage.delete(artifact),
        Change::Rename(label) => storage.rename(artifact, label),
        Change::Protect(frozen) => storage.set_frozen(artifact, frozen),
    };
    done.map_err(|error| error.to_string())
}

/// Checks the storage that `preferences` describe, also before they are stored.
pub fn test_storage(preferences: &Map<String, Value>) -> Outcome<String> {
    let storage = storage_of(&Value::Object(preferences.clone()))?;
    storage.test().map_err(|error| error.to_string())
}

/// A restore writes into the save folder of a classic, so the home of the user
/// and the folders above it are not save folders.
fn holds_home(folder: &Path, home: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
    real(home).starts_with(real(folder))
}

/// The id of this installation in its backups, empty when it is not known.
pub fn this_device() -> String {
    let id = data_dir().map(|folder| device_id(&folder));
    id.ok().and_then(Result::ok).unwrap_or_default()
}

/// The save folder that the user chose, instead of the known ones.
pub fn set_save_folder(key: &str, folder: Option<&str>) -> Outcome<()> {
    let id = game_id(key).ok_or("Invalid game")?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let (Some(folder), Some(home)) = (folder, home)
        && holds_home(Path::new(folder), &home)
    {
        return Err(tr("fork.save_folder_too_broad"));
    }
    let config = data_dir()?.join("ludusavi");
    std::fs::create_dir_all(&config).map_err(|error| error.to_string())?;
    hydra_local_save::set_custom_path(&config.join("config.yaml"), &id.object_id, folder)
        .map_err(|error| error.to_string())
}

pub fn save_folder(key: &str) -> Option<String> {
    let config = data_dir().ok()?.join("ludusavi/config.yaml");
    custom_path(&config, &game_id(key)?.object_id).ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_folder_never_holds_the_home() {
        let home = Path::new("/home/user");
        for folder in ["/", "/home", "/home/user", "/home/user/"] {
            assert!(holds_home(Path::new(folder), home), "{folder}");
        }
        for folder in ["/home/user/saves", "/home/user2", "/mnt/saves"] {
            assert!(!holds_home(Path::new(folder), home), "{folder}");
        }
    }
}
