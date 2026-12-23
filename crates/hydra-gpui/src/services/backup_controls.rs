//! The save backups on the screen: the form of the settings page, the values of
//! one game, and the shown backup list with its actions. The desktop and Big
//! Picture share this state. The work itself is in `local_saves`.

use std::cell::RefCell;
use std::path::PathBuf;

use gpui::{App, SharedString};
use hydra_core::library_actions::update_game_record;
use hydra_db::{Db, keys};
use hydra_local_save::{Artifact, DEFAULT_BACKUPS_TO_KEEP, backups_to_keep};
use serde_json::{Map, Value, json};

use super::{local_saves, prefs};
use crate::app::{self, tr};
use crate::ui_thread;

type Obj = Map<String, Value>;

fn text(record: &Obj, key: &str) -> String {
    let text = record.get(key).and_then(Value::as_str);
    text.unwrap_or_default().to_string()
}

/// A number of backups to keep: `None` when the text is not one. Empty means the
/// default and is stored as null.
fn parse_keep(text: &str) -> Option<Value> {
    match text.trim() {
        "" => Some(Value::Null),
        text => match text.parse::<u32>() {
            Ok(keep) if keep > 0 => Some(json!(keep)),
            _ => None,
        },
    }
}

/// Whether the text is a number of backups that `set_keep` stores.
pub fn is_keep(text: &str) -> bool {
    parse_keep(text).is_some()
}

/// The backup settings while the user edits them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Form {
    pub rclone: bool,
    /// Empty for the folder of the launcher.
    pub local_path: String,
    pub remote: String,
    pub new_games: bool,
    pub keep: String,
}

impl Form {
    pub fn stored(preferences: &Obj) -> Self {
        let keep = preferences.get("defaultBackupsToKeep");
        Self {
            rclone: text(preferences, "backupBackend") == "rclone",
            local_path: text(preferences, "backupLocalPath"),
            remote: text(preferences, "rcloneRemote"),
            new_games: prefs::flag(preferences, "autoBackupNewGames"),
            keep: keep
                .and_then(Value::as_i64)
                .map(|keep| keep.to_string())
                .unwrap_or_default(),
        }
    }

    /// The storage part, for a test before the form is saved.
    pub fn storage(&self) -> Obj {
        let text = |text: &str| match text.trim() {
            "" => Value::Null,
            text => json!(text),
        };
        Map::from_iter([
            (
                "backupBackend".into(),
                json!(if self.rclone { "rclone" } else { "local" }),
            ),
            ("backupLocalPath".into(), text(&self.local_path)),
            ("rcloneRemote".into(), text(&self.remote)),
        ])
    }

    /// What to store, or `None` when the number of backups is not valid.
    pub fn patch(&self) -> Option<Obj> {
        let mut patch = self.storage();
        patch.insert("autoBackupNewGames".into(), json!(self.new_games));
        patch.insert("defaultBackupsToKeep".into(), parse_keep(&self.keep)?);
        Some(patch)
    }
}

pub fn default_keep_placeholder() -> SharedString {
    DEFAULT_BACKUPS_TO_KEEP.to_string().into()
}

/// The backup values of one game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameValues {
    pub automatic: bool,
    /// Nothing starts the backup of a game without an executable. A classic
    /// starts from its disc.
    pub can_automatic: bool,
    pub keep: String,
    /// What an empty `keep` means.
    pub default_keep: usize,
}

pub fn game_values(preferences: &Obj, game: &Obj) -> GameValues {
    let number = |record: &Obj, key: &str| record.get(key).and_then(Value::as_i64);
    GameValues {
        automatic: prefs::flag(game, "automaticCloudSync"),
        can_automatic: text(game, "shop") == "launchbox"
            || !text(game, "executablePath").is_empty(),
        keep: number(game, "backupsToKeep")
            .map(|keep| keep.to_string())
            .unwrap_or_default(),
        default_keep: backups_to_keep(None, number(preferences, "defaultBackupsToKeep")),
    }
}

fn store(db: &Db, key: &str, name: &str, value: Value) {
    let stored = update_game_record(db, key, |game| {
        game.insert(name.into(), value);
    });
    if let Err(error) = stored {
        log::error!("cannot store {name} of {key}: {error}");
    }
}

pub fn set_automatic(db: &Db, key: &str, automatic: bool) {
    store(db, key, "automaticCloudSync", json!(automatic));
}

/// False when the text is not a number of backups. Nothing is stored then.
pub fn set_keep(db: &Db, key: &str, keep: &str) -> bool {
    let Some(value) = parse_keep(keep) else {
        return false;
    };
    store(db, key, "backupsToKeep", value);
    true
}

/// What the buttons of the backup list do.
#[derive(Clone, Debug)]
pub enum Action {
    BackUp,
    Restore(Artifact),
    Rename(Artifact, String),
    Protect(Artifact, bool),
    Delete(Artifact),
    /// `None` for the known save locations.
    SaveFolder(Option<PathBuf>),
}

impl Action {
    /// Blocks. Returns the key of the text that reports the success.
    fn perform(&self, db: &Db, key: &str) -> Result<&'static str, String> {
        use local_saves::Change;
        match self {
            Self::BackUp => {
                return Ok(match local_saves::back_up(db, key, None)? {
                    true => "game_details.backup_uploaded",
                    false => "game_details.no_backup_preview",
                });
            }
            Self::Restore(backup) => local_saves::restore(db, key, backup)?,
            Self::Rename(backup, label) => {
                local_saves::change(db, backup, Change::Rename(label))?;
            }
            Self::Protect(backup, on) => local_saves::change(db, backup, Change::Protect(*on))?,
            Self::Delete(backup) => local_saves::change(db, backup, Change::Delete)?,
            Self::SaveFolder(folder) => {
                let folder = folder.as_ref().map(|folder| folder.to_string_lossy());
                local_saves::set_save_folder(key, folder.as_deref())?;
            }
        }
        Ok(match self {
            Self::BackUp | Self::Restore(_) => "game_details.backup_restored",
            Self::Rename(..) => "game_details.artifact_renamed",
            Self::Protect(_, true) => "game_details.backup_frozen",
            Self::Protect(_, false) => "game_details.backup_unfrozen",
            Self::Delete(_) => "game_details.backup_deleted",
            Self::SaveFolder(Some(_)) => "game_details.custom_backup_location_set",
            Self::SaveFolder(None) => "fork.save_folder_automatic_set",
        })
    }

    fn failed(&self) -> &'static str {
        match self {
            Self::BackUp => "game_details.backup_failed",
            Self::Restore(_) => "fork.restore_failed",
            Self::Delete(_) => "game_details.backup_deletion_failed",
            Self::Rename(..) | Self::Protect(..) | Self::SaveFolder(_) => "fork.change_failed",
        }
    }
}

/// The end of an action, for the toast of the screen that started it.
pub struct Done {
    pub ok: bool,
    pub title: SharedString,
    pub detail: Option<SharedString>,
}

/// The backups of the game that a screen shows.
#[derive(Clone, Default)]
pub struct Shown {
    pub key: String,
    /// Protected backups first, then the newest.
    pub backups: Vec<Artifact>,
    pub loading: bool,
    pub error: Option<SharedString>,
    pub busy: Option<Busy>,
    pub save_folder: Option<String>,
    /// The id of this installation in its backups.
    pub device: String,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    BackUp,
    Restore,
    Change,
}

thread_local! {
    static SHOWN: RefCell<Shown> = RefCell::default();
}

pub fn shown() -> Shown {
    SHOWN.with_borrow(Shown::clone)
}

fn protected_first(mut backups: Vec<Artifact>) -> Vec<Artifact> {
    backups.sort_by_key(|backup| !backup.is_frozen);
    backups
}

/// A screen shows `key`: loads its backups once.
pub fn show(key: &str) {
    if SHOWN.with_borrow(|shown| shown.key != key) {
        reload(key);
    }
}

/// Loads the backups again at the next `show`.
pub fn hide() {
    SHOWN.with_borrow_mut(|shown| shown.key.clear());
}

fn reload(key: &str) {
    let generation = SHOWN.with_borrow_mut(|shown| {
        if shown.key != key {
            *shown = Shown {
                key: key.into(),
                generation: shown.generation,
                // an action still works on the saves of another game
                busy: shown.busy,
                ..Shown::default()
            };
        }
        shown.loading = true;
        shown.generation += 1;
        shown.generation
    });
    let (db, key) = (app::db(), key.to_string());
    ui_thread::spawn(
        "local-save-list",
        move || {
            let backups = local_saves::list(&db, &key);
            let folder = local_saves::save_folder(&key);
            (backups, folder, local_saves::this_device())
        },
        move |(backups, folder, device), cx| {
            SHOWN.with_borrow_mut(|shown| {
                if shown.generation != generation {
                    return;
                }
                shown.loading = false;
                shown.save_folder = folder;
                shown.device = device;
                (shown.backups, shown.error) = match backups {
                    Ok(backups) => (protected_first(backups), None),
                    Err(error) => (Vec::new(), Some(error.into())),
                };
            });
            cx.refresh_windows();
        },
    );
}

/// Runs one action on a worker, one at a time.
pub fn run(key: &str, action: Action, done: fn(Done, &mut App), cx: &mut App) {
    let busy = match action {
        Action::BackUp => Busy::BackUp,
        Action::Restore(_) => Busy::Restore,
        _ => Busy::Change,
    };
    let free = SHOWN.with_borrow_mut(|shown| {
        let free = shown.busy.is_none();
        shown.busy.get_or_insert(busy);
        free
    });
    if !free {
        return;
    }
    let (db, key) = (app::db(), key.to_string());
    ui_thread::spawn(
        "local-save-action",
        move || {
            let result = action.perform(&db, &key);
            (key, result, action.failed())
        },
        move |(key, result, failed), cx| {
            let shows_key = SHOWN.with_borrow_mut(|shown| {
                shown.busy = None;
                shown.key == key
            });
            if shows_key {
                reload(&key);
            }
            let result = match result {
                Ok(title) => Done {
                    ok: true,
                    title: tr(title),
                    detail: None,
                },
                Err(error) => {
                    log::error!("save backup action for {key}: {error}");
                    Done {
                        ok: false,
                        title: tr(failed),
                        detail: Some(error.into()),
                    }
                }
            };
            done(result, cx);
            cx.refresh_windows();
        },
    );
    cx.refresh_windows();
}

/// Checks the storage of the form, also before it is saved.
pub fn test_storage(form: &Form, done: impl FnOnce(Done, &mut App) + Send + 'static) {
    let storage = form.storage();
    ui_thread::spawn(
        "local-save-test",
        move || local_saves::test_storage(&storage),
        move |result, cx| {
            let (ok, title, detail) = match result {
                Ok(name) => (true, "settings.backup_test_ok", name),
                Err(error) => (false, "settings.backup_test_failed", error),
            };
            let detail = (!detail.is_empty()).then(|| detail.into());
            let title = tr(title);
            done(Done { ok, title, detail }, cx);
        },
    );
}

pub fn record(key: &str) -> Obj {
    app::db().get_in(keys::GAMES, key).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Obj {
        value.as_object().cloned().unwrap()
    }

    const ONE: &str = "0b0e7c1a-3a51-4c55-9d5e-0f2f1b6a7c01";
    const TWO: &str = "0b0e7c1a-3a51-4c55-9d5e-0f2f1b6a7c02";

    struct Setup {
        dir: PathBuf,
        db: Db,
    }

    impl Setup {
        /// One backup of a game in a local folder, as the Electron fork writes it.
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hydra-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let db = Db::open(dir.join("db")).unwrap();
            let form = Form {
                local_path: dir.join("backups").to_str().unwrap().into(),
                ..Form::default()
            };
            db.put(keys::USER_PREFERENCES, &form.patch().unwrap())
                .unwrap();
            let game = json!({ "title": "A", "shop": "steam", "objectId": "1" });
            db.put_in(keys::GAMES, "steam:1", &game).unwrap();
            Self { dir, db }
        }

        fn add_backup(&self, id: &str) {
            use hydra_local_save::{LocalFolder, Storage};
            let tar = self.dir.join("a.tar");
            std::fs::write(&tar, "x").unwrap();
            let artifact: Artifact = serde_json::from_value(json!({
                "id": id, "shop": "steam", "objectId": "1", "homeDir": "/home/a",
                "winePrefixPath": null, "downloadOptionTitle": null,
                "createdAt": "2026-01-01T00:00:00.000Z",
            }))
            .unwrap();
            let storage = LocalFolder {
                root: self.dir.join("backups"),
            };
            storage.upload(&tar, &artifact).unwrap();
        }

        fn list(&self) -> Vec<Artifact> {
            local_saves::list(&self.db, "steam:1").unwrap()
        }

        fn game(&self) -> Obj {
            self.db.get_in(keys::GAMES, "steam:1").unwrap()
        }
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn the_form_stores_what_it_shows() {
        let form = Form {
            rclone: true,
            local_path: "/mnt/saves".into(),
            remote: "drive:saves".into(),
            new_games: true,
            keep: "3".into(),
        };
        let stored = form.patch().unwrap();
        assert_eq!(Form::stored(&stored), form);
        assert_eq!(stored["defaultBackupsToKeep"], json!(3));
        assert_eq!(game_values(&stored, &Obj::new()).default_keep, 3);

        let empty = Form::stored(&Obj::new());
        assert_eq!(empty, Form::default());
        let stored = empty.patch().unwrap();
        assert_eq!(stored["backupBackend"], "local");
        assert!(stored["backupLocalPath"].is_null() && stored["defaultBackupsToKeep"].is_null());
        for keep in ["0", "-1", "1.5", "x"] {
            let form = Form {
                keep: keep.into(),
                ..Form::default()
            };
            assert_eq!(form.patch(), None, "{keep}");
        }
    }

    #[test]
    fn the_storage_test_uses_the_form() {
        let setup = Setup::new("backup-test");
        let mut form = Form {
            local_path: setup.dir.join("other").to_str().unwrap().into(),
            ..Form::default()
        };
        assert!(local_saves::test_storage(&form.storage()).is_ok());
        form.rclone = true;
        let error = local_saves::test_storage(&form.storage()).unwrap_err();
        assert!(error.contains("rclone"), "{error}");
    }

    #[test]
    fn the_values_of_a_game_are_stored() {
        let setup = Setup::new("backup-values");
        let values = || game_values(&Obj::new(), &setup.game());
        assert!(!values().automatic && values().keep.is_empty());
        assert!(!values().can_automatic);
        let playable = object(json!({ "shop": "steam", "executablePath": "/g/a.exe" }));
        let classic = object(json!({ "shop": "launchbox" }));
        for game in [playable, classic] {
            assert!(game_values(&Obj::new(), &game).can_automatic);
        }
        set_automatic(&setup.db, "steam:1", true);
        assert!(set_keep(&setup.db, "steam:1", "2"));
        assert!(!set_keep(&setup.db, "steam:1", "0"));
        assert!(values().automatic);
        assert_eq!(values().keep, "2");
        assert_eq!(values().default_keep, DEFAULT_BACKUPS_TO_KEEP);
        assert!(set_keep(&setup.db, "steam:1", ""));
        assert_eq!(values().keep, "");
    }

    #[test]
    fn the_list_actions_reach_the_storage() {
        let setup = Setup::new("backup-actions");
        let perform = |action: Action| action.perform(&setup.db, "steam:1").unwrap();
        setup.add_backup(ONE);
        perform(Action::Rename(setup.list().remove(0), "Boss".into()));
        assert_eq!(setup.list()[0].label.as_deref(), Some("Boss"));
        perform(Action::Protect(setup.list().remove(0), true));
        assert!(setup.list()[0].is_frozen);
        perform(Action::Protect(setup.list().remove(0), false));
        assert!(!setup.list()[0].is_frozen);
        perform(Action::Delete(setup.list().remove(0)));
        assert!(setup.list().is_empty());
    }

    #[test]
    fn backup_and_restore_reach_the_service() {
        let setup = Setup::new("backup-service");
        setup.add_backup(ONE);
        let restore = Action::Restore(setup.list().remove(0));
        for action in [Action::BackUp, restore] {
            let result = action.perform(&setup.db, "steam:unknown");
            assert_eq!(result, Err("Unknown game".into()));
        }
    }

    #[test]
    fn protected_backups_come_first() {
        let setup = Setup::new("backup-order");
        for id in [ONE, TWO] {
            setup.add_backup(id);
        }
        let last = setup.list().remove(1);
        let id = last.id.clone();
        Action::Protect(last, true)
            .perform(&setup.db, "steam:1")
            .unwrap();
        assert_eq!(protected_first(setup.list())[0].id, id);
    }
}
