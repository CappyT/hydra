//! Every folder that a game of the library can write.

use std::path::{Path, PathBuf};

use hydra_db::{Db, keys};
use hydra_sandbox::game_dir;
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
        let install = downloads.get(&key).and_then(folder);
        let install = install.as_ref().map(|(root, name)| (*root, *name));
        if let Some(program) = text(&game, "executablePath") {
            add(&game_dir::resolve(Path::new(program), install).to_string_lossy());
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

/// Whether the downloads folder of the launcher, or the download of another game
/// than `key`, is in `folder` or below it.
pub fn holds_other_downloads(db: &Db, key: &str, folder: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
    let own = real(folder);
    let preferences: Value = db.get(keys::USER_PREFERENCES).unwrap_or_default();
    let inside = |path: &str| real(path.as_ref()).starts_with(&own);
    let main = text(&preferences, "downloadsPath").is_some_and(inside);
    let downloads = db.entries::<Value>(keys::DOWNLOADS).unwrap_or_default();
    main || downloads
        .iter()
        .any(|(id, download)| id != key && text(download, "downloadPath").is_some_and(inside))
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
}
