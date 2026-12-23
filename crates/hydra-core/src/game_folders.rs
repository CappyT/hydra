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

/// The folder of the program of a game.
fn install(game: &Value, download: Option<&Value>) -> Option<PathBuf> {
    let program = Path::new(text(game, "executablePath")?);
    Some(game_dir::resolve(program, download.and_then(folder)))
}

/// Whether a downloads folder of the launcher or the download of another game than
/// `key` is in `folder`, or a program in or around it that runs without the sandbox. A
/// contained game below it does not count: a launcher in the top folder of a game
/// is often an entry of its own.
pub fn holds_other_downloads(db: &Db, key: &str, folder: &Path) -> bool {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
    let own = real(folder);
    let preferences: Value = db.get(keys::USER_PREFERENCES).unwrap_or_default();
    let inside = |path: &str| real(path.as_ref()).starts_with(&own);
    let added = preferences.get("downloadDirectories");
    let added = added.and_then(Value::as_array).into_iter().flatten();
    let mut chosen = added
        .filter_map(|directory| text(directory, "path"))
        .chain(text(&preferences, "downloadsPath"));
    if chosen.any(inside) {
        return true;
    }
    let downloads = db.entries::<Value>(keys::DOWNLOADS).unwrap_or_default();
    let mut others = downloads.iter().filter(|(id, _)| id != key);
    if others.any(|(_, download)| text(download, "downloadPath").is_some_and(inside)) {
        return true;
    }
    let below = |path: &Path| path.exists() && real(path) != own && real(path).starts_with(&own);
    let free = |game: &Value| !Settings::resolve(&preferences, game).sandbox;
    let ports = db.entries::<String>(keys::RECOMPILATION_INSTALLS);
    let mut ports = ports.unwrap_or_default().into_iter();
    if free(&Value::Null) && ports.any(|(_, path)| below(path.as_ref())) {
        return true;
    }
    let downloads: std::collections::HashMap<_, _> = downloads.into_iter().collect();
    let games = db.entries::<Value>(keys::GAMES).unwrap_or_default();
    let program = |game: &Value| text(game, "executablePath").map(|path| real(path.as_ref()));
    let this = games.iter().find(|(id, _)| id == key);
    let this = this.and_then(|(_, game)| program(game));
    games.iter().any(|(id, game)| {
        let prefix = text(game, "winePrefixPath").map(PathBuf::from);
        let mut folders = install(game, downloads.get(id)).into_iter().chain(prefix);
        id != key
            && game.get("isDeleted") != Some(&Value::Bool(true))
            && free(game)
            // two entries can be one program
            && folders.any(|folder| {
                // it also loads what is below its folder
                below(&folder) || (own.starts_with(real(&folder)) && program(game) != this)
            })
    })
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
        let shared = |key, folder: &Path| holds_other_downloads(&db, key, folder);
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
        db.delete_in(keys::GAMES, "custom:launcher").unwrap();
        game(true);
        std::fs::remove_dir_all(top.join("bin")).unwrap();
        assert!(!shared("custom:launcher", &top));
        let added = json!({ "downloadDirectories": [{ "path": "/mnt/more" }] });
        db.put(keys::USER_PREFERENCES, &added).unwrap();
        assert!(shared("custom:a", Path::new("/mnt/more")));
        assert!(!shared("custom:a", Path::new("/mnt/more/A")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
