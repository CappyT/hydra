//! Every folder that a game of the library can write.

use std::path::{Path, PathBuf};

use hydra_db::{Db, keys};
use hydra_sandbox::{game_dir, settings::Settings};
use serde_json::Value;

fn text<'a>(record: &'a Value, key: &str) -> Option<&'a str> {
    let text = record.get(key).and_then(Value::as_str);
    text.filter(|text| !text.is_empty())
}

/// The folders of all games, prefixes and ports, also of those that do not run.
/// One of them can have left a link there, so a link in these folders is not
/// trusted.
pub fn all(db: &Db) -> Vec<PathBuf> {
    let preferences: Value = db.get(keys::USER_PREFERENCES).unwrap_or_default();
    let records = |store| db.entries::<Value>(store).unwrap_or_default();
    let downloads: std::collections::HashMap<String, Value> =
        records(keys::DOWNLOADS).into_iter().collect();
    let mut folders = Vec::new();
    let home = crate::wine::home();
    let mut add = |path: &str| folders.push(crate::wine::named_prefix_path(path, &home));
    text(&preferences, "defaultWinePrefixPath").map(&mut add);
    for (key, game) in records(keys::GAMES) {
        let named = ["winePrefixPath", "sandboxHome"].into_iter();
        named
            .filter_map(|name| text(&game, name))
            .for_each(&mut add);
        let extra = game.get("sandboxExtraPaths").and_then(Value::as_array);
        let extra = extra.into_iter().flatten().filter_map(Value::as_str);
        extra.for_each(&mut add);
        if let Some(own) = install(&game, downloads.get(&key)) {
            add(&own.to_string_lossy());
        }
    }
    for (root, name) in downloads.values().filter_map(folder) {
        add(&root.join(name).to_string_lossy());
    }
    let ports = db.entries::<String>(keys::RECOMPILATION_INSTALLS);
    ports
        .unwrap_or_default()
        .iter()
        .for_each(|(_, path)| add(path));
    folders
}

/// What the download records name: the first folder or the file of each, and the
/// archive that it came from.
pub fn downloaded(db: &Db) -> Vec<PathBuf> {
    let downloads = db.entries::<Value>(keys::DOWNLOADS).unwrap_or_default();
    let top = |download: &Value, name: &str| {
        let root = text(download, "downloadPath").map(Path::new)?;
        match Path::new(text(download, name)?).components().next()? {
            std::path::Component::Normal(first) => Some(root.join(first)),
            _ => None,
        }
    };
    let names = ["folderName", "sourceArchiveName"];
    let tops = downloads
        .iter()
        .flat_map(|(_, download)| names.map(|name| top(download, name)));
    tops.flatten().collect()
}

/// The prefix that a start of the game uses, also the default one.
pub fn prefix(preferences: &Value, key: &str, game: &Value) -> Option<PathBuf> {
    let id = text(game, "objectId").or_else(|| Some(key.split_once(':')?.1));
    let own = text(game, "winePrefixPath");
    let roots = crate::wine::Roots::current()?;
    let prefix = crate::wine::effective_prefix(&roots, preferences.as_object(), own, id)?;
    Some(crate::wine::named_prefix_path(
        &prefix.to_string_lossy(),
        &crate::wine::home(),
    ))
}

/// The folder of the program of a game.
fn install(game: &Value, download: Option<&Value>) -> Option<PathBuf> {
    let program = Path::new(text(game, "executablePath")?);
    Some(game_dir::resolve(program, download.and_then(folder)))
}

/// Whether a move of `folder` would take a download or a game without the sandbox
/// with it that is not the one of `key`.
pub fn holds_other_downloads(db: &Db, key: &str, folder: &Path) -> bool {
    conflict(db, key, folder, false).is_some()
}

/// What else the game `key` could change when it can write `folder`: a downloads
/// folder, the download of another game, or a program that runs without the
/// sandbox. A contained game does not count: a launcher in the top folder of a
/// game is often an entry of its own. `around`: also a program above `folder`,
/// which loads what is below it.
pub fn conflict(db: &Db, key: &str, folder: &Path, around: bool) -> Option<String> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
    let own = real(folder);
    #[cfg(target_os = "linux")]
    if hydra_sandbox::grants::of_the_system(&own) {
        return None;
    }
    let preferences: Value = db.get(keys::USER_PREFERENCES).unwrap_or_default();
    let added = preferences.get("downloadDirectories");
    let added = added.and_then(Value::as_array).into_iter().flatten();
    let roots: Vec<PathBuf> = added
        .filter_map(|directory| text(directory, "path"))
        .chain(text(&preferences, "downloadsPath"))
        .map(|path| real(path.as_ref()))
        .collect();
    let downloads: std::collections::HashMap<String, Value> = db
        .entries::<Value>(keys::DOWNLOADS)
        .unwrap_or_default()
        .into_iter()
        .collect();
    let others = downloads.iter().filter(|(id, _)| *id != key);
    let others = others.filter_map(|(_, download)| text(download, "downloadPath"));
    let others = others.map(|path| real(path.as_ref()));
    if let Some(root) = roots
        .iter()
        .cloned()
        .chain(others)
        .find(|root| root.starts_with(&own))
    {
        return Some(format!("the downloads in {}", root.display()));
    }
    let below = |path: &Path| real(path) != own && real(path).starts_with(&own);
    let free = |game: &Value| !Settings::resolve(&preferences, game).sandbox;
    let ports = db.entries::<String>(keys::RECOMPILATION_INSTALLS);
    let mut ports = ports.unwrap_or_default().into_iter();
    if free(&Value::Null)
        && let Some((_, path)) = ports.find(|(_, path)| below(path.as_ref()))
    {
        return Some(format!(
            "the port in {path}, which runs without the sandbox"
        ));
    }
    let mut games = db.entries::<Value>(keys::GAMES).unwrap_or_default();
    games.retain(|(_, game)| game.get("isDeleted") != Some(&Value::Bool(true)));
    let program = |game: &Value| text(game, "executablePath").map(|path| real(path.as_ref()));
    let this = games.iter().find(|(id, _)| id == key);
    let this = this.and_then(|(_, game)| program(game));
    // A program in the home, in a downloads folder or at the top of a disk does
    // not load the games below it.
    let library = |top: &Path| {
        top == real(&crate::wine::home()) || roots.iter().any(|root| root == top) || is_mount(top)
    };
    let conflicts = |id: &String, game: &Value| {
        // two entries can be one program
        let other = || this.is_none() || program(game) != this;
        let shares = |path: &Path| {
            let path = real(path);
            // the game could make a missing program there
            below(&path) || (path == own && other())
        };
        let prefix = prefix(&preferences, id, game);
        let folder = install(game, downloads.get(id));
        let loads = |path: &PathBuf| {
            let path = real(path);
            around && own != path && own.starts_with(&path) && other() && !library(&path)
        };
        let there = program(game).is_some_and(|program| program.exists());
        folder.iter().chain(&prefix).any(|path| shares(path))
            || (there && folder.iter().chain(&prefix).any(loads))
    };
    let (_, game) = games
        .iter()
        .find(|(id, game)| id != key && free(game) && conflicts(id, game))?;
    let title = text(game, "title").unwrap_or("another game");
    Some(format!("\"{title}\", which runs without the sandbox"))
}

fn is_mount(folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &Path| path.metadata().map(|found| found.dev()).ok();
    let parent = folder.parent();
    parent.is_none_or(|parent| device(parent) != device(folder))
}

fn folder(download: &Value) -> Option<(&Path, &str)> {
    let root = text(download, "downloadPath").map(Path::new);
    root.zip(text(download, "folderName"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_sandbox_knows_the_state_of_the_launcher() {
        assert_eq!(
            hydra_sandbox::grants::own_state(),
            hydra_db::paths::native_user_data()
        );
    }

    #[test]
    fn every_folder_of_the_library_is_known() {
        let dir = std::env::temp_dir().join(format!("hydra-game-folders-{}", std::process::id()));
        let db = Db::open(dir.join("db")).unwrap();
        let game = json!({
            "executablePath": "/games/a/bin/a.exe",
            "winePrefixPath": "/prefixes/a",
            "sandboxExtraPaths": ["/mods"],
            "isDeleted": true,
        });
        db.put_in(keys::GAMES, "custom:a", &game).unwrap();
        let download = json!({ "downloadPath": "/downloads", "folderName": "B" });
        db.put_in(keys::DOWNLOADS, "steam:1", &download).unwrap();
        db.put_in(keys::RECOMPILATION_INSTALLS, "port", &"/ports/p")
            .unwrap();
        let preferences = json!({ "defaultWinePrefixPath": "/wine" });
        db.put(keys::USER_PREFERENCES, &preferences).unwrap();
        let found = all(&db);
        let shared = |key, folder| holds_other_downloads(&db, key, Path::new(folder));
        assert!(shared("custom:a", "/downloads") && !shared("steam:1", "/downloads"));
        assert!(!shared("custom:a", "/downloads/B"));
        assert!(shared("custom:a", "/"));
        std::fs::remove_dir_all(&dir).unwrap();
        for folder in [
            "/games/a/bin",
            "/prefixes/a",
            "/mods",
            "/downloads/B",
            "/ports/p",
            "/wine",
        ] {
            assert!(found.contains(&folder.into()), "{folder}: {found:?}");
        }
    }

    #[test]
    fn a_folder_with_other_games_is_shared() {
        let dir = std::env::temp_dir().join(format!("hydra-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(dir.join("db")).unwrap();
        let top = dir.join("Skyrim");
        std::fs::create_dir_all(top.join("bin")).unwrap();
        std::fs::write(top.join("L.exe"), "").unwrap();
        let shared = |key, folder: &Path| conflict(&db, key, folder, true).is_some();
        let game = |off: bool| {
            let program = top.join("bin/Skyrim.exe");
            let record = json!({ "executablePath": program, "sandboxDisabled": off });
            db.put_in(keys::GAMES, "steam:1", &record).unwrap();
        };
        // the launcher of a game above its program
        game(false);
        assert!(!shared("custom:launcher", &top));
        // it could change a program that runs without the sandbox
        game(true);
        assert!(shared("custom:launcher", &top));
        assert!(!shared("steam:1", &top));
        // the free program is in the same folder, or is the same program
        assert!(shared("custom:launcher", &top.join("bin")));
        let same = json!({ "executablePath": top.join("bin/Skyrim.exe") });
        db.put_in(keys::GAMES, "custom:same", &same).unwrap();
        assert!(!shared("custom:same", &top.join("bin")));
        // the free program is above
        let launcher = json!({ "executablePath": top.join("L.exe"), "sandboxDisabled": true });
        db.put_in(keys::GAMES, "custom:launcher", &launcher)
            .unwrap();
        game(false);
        assert!(shared("steam:1", &top.join("bin")));
        assert!(!holds_other_downloads(&db, "steam:1", &top.join("bin")));
        // the same prefix
        let prefix = dir.join("pfx");
        let free = json!({ "winePrefixPath": prefix, "sandboxDisabled": true, "title": "Free" });
        db.put_in(keys::GAMES, "custom:prefix", &free).unwrap();
        // one of the two has the default prefix
        let none = json!({ "objectId": "2" });
        let default = super::prefix(&Value::Null, "steam:2", &none);
        assert_eq!(
            default,
            super::prefix(&Value::Null, "steam:2", &Value::Null)
        );
        if let Some(default) = default {
            let named = json!({ "winePrefixPath": default, "sandboxDisabled": true });
            db.put_in(keys::GAMES, "custom:named", &named).unwrap();
            assert!(conflict(&db, "steam:2", &default, true).is_some());
            let named = json!({ "winePrefixPath": default });
            db.put_in(keys::GAMES, "custom:named", &named).unwrap();
            let free = json!({ "sandboxDisabled": true, "objectId": "2" });
            db.put_in(keys::GAMES, "steam:2", &free).unwrap();
            assert!(conflict(&db, "custom:named", &default, true).is_some());
            db.delete_in(keys::GAMES, "steam:2").unwrap();
            db.delete_in(keys::GAMES, "custom:named").unwrap();
        }
        assert!(
            conflict(&db, "steam:2", &prefix, true)
                .unwrap()
                .contains("Free")
        );
        db.delete_in(keys::GAMES, "custom:prefix").unwrap();
        // a loose program in the downloads folder does not load all games
        db.put(keys::USER_PREFERENCES, &json!({ "downloadsPath": dir }))
            .unwrap();
        for (id, folder) in [("custom:c", "C"), ("custom:d", "D")] {
            let game = json!({ "executablePath": dir.join(folder).join("g.exe") });
            db.put_in(keys::GAMES, id, &game).unwrap();
        }
        std::fs::write(dir.join("loose.exe"), "").unwrap();
        let loose = json!({ "executablePath": dir.join("loose.exe"), "sandboxDisabled": true });
        db.put_in(keys::GAMES, "custom:loose", &loose).unwrap();
        assert!(!shared("custom:c", &dir.join("C")) && shared("custom:d", &dir));
        // elsewhere it can be the launcher of what is below it
        db.put(keys::USER_PREFERENCES, &json!({})).unwrap();
        assert!(shared("custom:c", &dir.join("C")));
        db.delete_in(keys::GAMES, "custom:loose").unwrap();
        db.delete_in(keys::GAMES, "custom:launcher").unwrap();
        game(true);
        // it could make the missing program
        std::fs::remove_dir_all(top.join("bin")).unwrap();
        assert!(shared("custom:launcher", &top));
        let added = json!({ "downloadDirectories": [{ "path": "/mnt/more" }] });
        db.put(keys::USER_PREFERENCES, &added).unwrap();
        assert!(shared("custom:a", Path::new("/mnt/more")));
        assert!(!shared("custom:a", Path::new("/mnt/more/A")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
