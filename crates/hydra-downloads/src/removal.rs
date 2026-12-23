//! Removing a download's files (not an Epic install), optionally with the
//! archive it was extracted from.

use std::path::{Path, PathBuf};

use hydra_db::{Db, keys};
use serde_json::{Map, Value};

use crate::layout;

fn text(download: &Map<String, Value>, key: &str) -> Option<String> {
    download
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `name` below `base`, or `None` for a name that could leave it. A torrent or a
/// server gives the names, and files below the result are written and deleted.
pub fn inside(base: &Path, name: &Path) -> Option<PathBuf> {
    let mut parts = name.components().peekable();
    parts.peek()?;
    parts
        .all(|part| matches!(part, std::path::Component::Normal(_)))
        .then(|| base.join(name))
}

pub fn folder_path(download: &Map<String, Value>) -> Option<PathBuf> {
    let folder = text(download, "folderName")?;
    let base = text(download, "downloadPath").unwrap_or_default();
    inside(Path::new(&base), Path::new(&folder))
}

/// `sourceArchiveName` inside the download path, never the folder itself or
/// anything outside it.
fn source_archive_path(download: &Map<String, Value>) -> Option<PathBuf> {
    let name = text(download, "sourceArchiveName")?;
    let base = PathBuf::from(text(download, "downloadPath").unwrap_or_default());
    let archive = base.join(&name);
    if Some(&archive) == folder_path(download).as_ref() {
        return None;
    }
    let relative = Path::new(&name);
    if relative.is_absolute()
        || relative
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    Some(archive)
}

pub fn source_archive(download: &Map<String, Value>) -> Option<PathBuf> {
    source_archive_path(download).filter(|p| p.is_file())
}

pub fn has_source_archive(db: &Db, id: &str) -> bool {
    db.get_in::<Map<String, Value>>(keys::DOWNLOADS, id)
        .as_ref()
        .and_then(source_archive)
        .is_some()
}

/// (pattern index, base name) for multi-volume names.
fn archive_volume(name: &str) -> Option<(usize, String)> {
    let lower = name.to_lowercase();
    let key = |base: &str| {
        if cfg!(windows) {
            base.to_lowercase()
        } else {
            base.to_string()
        }
    };
    // /^(.*)\.part\d+\.rar$/i
    if let Some(stem) = lower.strip_suffix(".rar")
        && let Some(index) = stem.rfind(".part")
        && stem.len() > index + 5
        && stem[index + 5..].chars().all(|c| c.is_ascii_digit())
    {
        return Some((0, key(&name[..index])));
    }
    // /^(.*\.(?:7z|zip|rar))\.\d{3}$/i
    if lower.len() > 4 {
        let (head, tail) = lower.split_at(lower.len() - 4);
        if tail.starts_with('.')
            && tail[1..].chars().all(|c| c.is_ascii_digit())
            && (head.ends_with(".7z") || head.ends_with(".zip") || head.ends_with(".rar"))
        {
            return Some((1, key(&name[..name.len() - 4])));
        }
    }
    // /^(.*)\.(?:rar|r\d{2})$/i
    if let Some(stem) = lower.strip_suffix(".rar") {
        return Some((2, key(&name[..stem.len()])));
    }
    if lower.len() > 4 {
        let (head, tail) = lower.split_at(lower.len() - 4);
        if tail.starts_with(".r") && tail[2..].chars().all(|c| c.is_ascii_digit()) {
            return Some((2, key(&name[..head.len()])));
        }
    }
    None
}

/// Every volume of the same multi-part set.
pub fn archive_volumes(archive: &Path) -> Vec<PathBuf> {
    let Some(name) = archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
    else {
        return vec![archive.to_path_buf()];
    };
    let Some(volume) = archive_volume(&name) else {
        return vec![archive.to_path_buf()];
    };
    let directory = archive.parent().unwrap_or(Path::new("."));
    let volumes: Vec<PathBuf> = std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| archive_volume(&e.file_name().to_string_lossy()).as_ref() == Some(&volume))
        .map(|e| e.path())
        .collect();
    if volumes.is_empty() {
        vec![archive.to_path_buf()]
    } else {
        volumes
    }
}

fn is_within(path: &str, folder: &Path) -> bool {
    let (path, folder) = (Path::new(path), folder);
    if cfg!(windows) {
        let p = path.to_string_lossy().to_lowercase().replace('/', "\\");
        let f = folder.to_string_lossy().to_lowercase().replace('/', "\\");
        p == f || p.starts_with(&format!("{}\\", f.trim_end_matches('\\')))
    } else {
        path.starts_with(folder)
    }
}

/// [`crate::folder_hold::reach`] for a whole path.
pub(crate) fn reach(path: &Path) -> Result<crate::folder_hold::Hold, String> {
    let parts = path.parent().zip(path.file_name());
    let (folder, name) = parts.ok_or("The download has an invalid name")?;
    crate::folder_hold::reach(folder, Path::new(name))
}

/// A recursive remove for a folder, which also removes a download that is a
/// single file (an archive never extracted, a ROM) or a link.
fn remove(path: &Path, directory: bool) -> Result<(), String> {
    // a link counts, also one that leads nowhere
    if path.symlink_metadata().is_err() {
        return Ok(());
    }
    // up to 5 retries, 200 ms apart
    let mut last = None;
    for _ in 0..6 {
        let is_folder = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
        let result = if directory && is_folder {
            std::fs::remove_dir_all(path)
        } else {
            // a Windows folder link or junction goes with remove_dir
            std::fs::remove_file(path).or_else(|error| {
                if directory && path.is_dir() {
                    std::fs::remove_dir(path).map_err(|_| error)
                } else {
                    Err(error)
                }
            })
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => last = Some(error),
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Err(format!(
        "{}: {}",
        path.display(),
        last.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// Whether the download made its folder. A torrent or a server chooses the name,
/// and a folder of the user can have it.
fn owned(download: &Map<String, Value>, folder: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return hydra_sandbox::grants::is_ours(&top(download, folder)).unwrap_or(false);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (download, folder);
        true
    }
}

/// The folder or file directly in the downloads folder.
#[cfg(target_os = "linux")]
fn top(download: &Map<String, Value>, folder: &Path) -> PathBuf {
    let base = download.get("downloadPath").and_then(Value::as_str);
    let first = base
        .and_then(|base| folder.strip_prefix(base).ok())
        .and_then(|inside| inside.components().next());
    let top = base
        .zip(first)
        .map(|(base, first)| Path::new(base).join(first));
    top.unwrap_or_else(|| folder.to_path_buf())
}

#[cfg(target_os = "linux")]
fn forget(path: &Path) {
    if path.symlink_metadata().is_err()
        && let Err(error) = hydra_sandbox::grants::forget(path)
    {
        log::error!("{}: {error}", path.display());
    }
}

#[cfg(not(target_os = "linux"))]
fn forget(_path: &Path) {}

/// Removes a Hydra download's files (Epic installs are a TODO).
pub fn delete_game_folder(db: &Db, id: &str, delete_source_archive: bool) -> Result<(), String> {
    // a PS4 PKG extraction of these files stops first
    crate::ps4_pkg::cancel(id);
    let Some(download) = db.get_in::<Map<String, Value>>(keys::DOWNLOADS, id) else {
        return Ok(());
    };
    if download.get("downloader").and_then(Value::as_i64)
        == Some(hydra_core::repacks::Downloader::Epic as i64)
    {
        return Err("TODO(downloads): removing Epic installations".into());
    }
    let folder = folder_path(&download);
    let mut foreign = None;
    if let Some(folder) = &folder {
        // a game can have put a link in the way to it
        let _held = reach(folder)?;
        if owned(&download, folder) {
            remove(folder, true)?;
            remove(Path::new(&format!("{}.meta", folder.display())), false)?;
            forget(folder);
        } else {
            foreign = Some(folder.clone());
        }
    }
    let removed = folder.as_ref().filter(|_| foreign.is_none());
    let volumes = if delete_source_archive {
        source_archive(&download)
            .map(|a| archive_volumes(&a))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    for volume in volumes {
        let held = reach(&volume);
        if let Err(error) = held.and_then(|_held| remove(&volume, false)) {
            log::error!("[deleteGameFolder] Failed to delete source archive {error}");
        }
        forget(&volume);
    }
    let _ = db.delete_in(keys::DOWNLOADS, id);
    // the layout forgets it
    let downloads = layout::all(db);
    layout::remove(db, id, &downloads);

    let _ = hydra_core::library_actions::update_game_record(db, id, |game| {
        game.insert("installerSizeInBytes".into(), Value::Null);
        let executable = game
            .get("executablePath")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let removed = executable.is_empty() || removed.is_some_and(|f| is_within(&executable, f));
        if removed {
            game.insert("executablePath".into(), Value::Null);
            game.insert("installedSizeInBytes".into(), Value::Null);
        }
        if let (Some(folder), Some(discs)) = (
            &folder,
            game.get("discs").and_then(Value::as_array).cloned(),
        ) {
            let remaining: Vec<Value> = discs
                .iter()
                .filter(|d| {
                    !d.get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|p| is_within(p, folder))
                })
                .cloned()
                .collect();
            if remaining.len() != discs.len() {
                let selected = game
                    .get("selectedDiscPath")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let keeps = remaining
                    .iter()
                    .any(|d| d.get("path").and_then(Value::as_str) == selected.as_deref());
                game.insert("discs".into(), Value::Array(remaining));
                if !keeps {
                    game.insert("selectedDiscPath".into(), Value::Null);
                }
                // TODO(classics): refresh the RetroArch library stats
            }
        }
    });
    match foreign {
        Some(folder) => Err(format!(
            "{} is not from Hydra, so its files stay.",
            folder.display()
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod fork_tests {
    use super::*;
    use crate::filename::sanitize_filename;
    use serde_json::json;

    #[test]
    fn a_name_never_reaches_the_folder_above() {
        for bad in ["..", "../x", "/etc", "", "a/../../b", "."] {
            assert_eq!(inside(Path::new("/d"), Path::new(bad)), None, "{bad}");
        }
        assert_eq!(
            inside(Path::new("/d"), Path::new("a/b")),
            Some("/d/a/b".into())
        );
        for name in [
            "...zip",
            "..zip",
            "..",
            " ...zip",
            "\u{1}...zip",
            "../../x.zip",
        ] {
            let name = sanitize_filename(name);
            let folder = Path::new(&name).with_extension("");
            assert!(inside(Path::new("/d"), &folder).is_some(), "{name:?}");
        }
        assert_eq!(sanitize_filename("game v1.2.zip"), "game v1.2.zip");
        assert_eq!(sanitize_filename(""), "");
    }

    #[test]
    fn a_removal_never_deletes_the_folder_above() {
        let dir = std::env::temp_dir().join(format!("hydra-removal-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Downloads")).unwrap();
        std::fs::create_dir_all(dir.join("saves")).unwrap();
        let db = Db::open(dir.join("db")).unwrap();
        for folder in ["..", "../saves", "."] {
            let record = json!({"downloadPath": dir.join("Downloads"), "folderName": folder});
            db.put_in(keys::DOWNLOADS, "steam:1", &record).unwrap();
            delete_game_folder(&db, "steam:1", true).unwrap();
            assert!(
                dir.join("saves").is_dir() && dir.join("Downloads").is_dir(),
                "{folder}"
            );
        }
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A refused download has the name of a folder of the user.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_removal_keeps_a_folder_of_the_user() {
        if hydra_sandbox::grants::own_state().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("hydra-foreign-{}", std::process::id()));
        let own = dir.join("Games/Hades");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("save"), "x").unwrap();
        let db = Db::open(dir.join("db")).unwrap();
        let record = json!({"downloadPath": dir.join("Games"), "folderName": "Hades"});
        db.put_in(keys::DOWNLOADS, "steam:1", &record).unwrap();
        let error = delete_game_folder(&db, "steam:1", false).unwrap_err();
        assert!(error.contains("not from Hydra") && own.join("save").exists());
        assert!(db.get_in::<Value>(keys::DOWNLOADS, "steam:1").is_none());
        // a game that got the folder does not make it one of Hydra
        let state = hydra_sandbox::grants::own_state().unwrap();
        hydra_sandbox::grants::remember(&state, &[dir.join("Games"), own.clone()]).unwrap();
        assert!(!owned(record.as_object().unwrap(), &own));
        assert!(crate::folder_hold::enter(&dir.join("Games"), Path::new("Hades")).is_err());
        // the same folder from a download
        std::fs::remove_file(own.join("save")).unwrap();
        drop(crate::folder_hold::enter(&dir.join("Games"), Path::new("Hades")).unwrap());
        std::fs::write(own.join("save"), "x").unwrap();
        db.put_in(keys::DOWNLOADS, "steam:1", &record).unwrap();
        delete_game_folder(&db, "steam:1", false).unwrap();
        assert!(!own.exists());
        // the user puts an own copy there later
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("save"), "x").unwrap();
        assert!(!owned(record.as_object().unwrap(), &own));
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
