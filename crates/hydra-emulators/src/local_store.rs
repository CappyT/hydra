//! The saves of the emulators, in the backup folder of the user. The layout is
//! the one of the Electron app, so its backups stay usable:
//!
//! ```text
//! <root>/emulation-saves/<platform>/<uuid>.<extension>
//! <root>/emulation-saves/<platform>/<uuid>.json
//! ```
//!
//! They stay on the local disk, also when the backups of the games go to rclone.

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

use hydra_db::{Db, keys};
use serde_json::Value;

use crate::emulation_saves::{CloudSave, UploadInput, iso};

/// The platforms and the extension of their files.
const PLATFORMS: [(&str, &str); 5] = [
    ("ps1", "mcs"),
    ("ps2", "psu"),
    ("psp", "zip"),
    ("gamecube", "gci"),
    ("wii", "bin"),
];
/// More than the largest save: a Wii export can have some MB.
const MAX_SAVE_BYTES: u64 = 512 << 20;

pub struct LocalStore {
    root: PathBuf,
}

impl LocalStore {
    /// In the folder that the user chose for backups, else in the launcher state.
    pub fn open(db: &Db) -> Result<LocalStore> {
        let preferences: Value = db.get(keys::USER_PREFERENCES).unwrap_or_default();
        let chosen = preferences.get("backupLocalPath").and_then(Value::as_str);
        let chosen = chosen.filter(|path| !path.trim().is_empty());
        let root = match chosen {
            Some(path) => path.into(),
            None => hydra_db::paths::native_user_data()
                .ok_or_else(|| Error::other("the data folder is not known"))?
                .join("Backups"),
        };
        Ok(LocalStore { root })
    }

    fn folder(&self, platform: &str) -> PathBuf {
        self.root.join("emulation-saves").join(platform)
    }

    /// The record and the data of a save.
    fn find(&self, id: &str) -> Result<(PathBuf, PathBuf)> {
        if uuid::Uuid::parse_str(id).is_err() {
            return Err(Error::new(ErrorKind::InvalidInput, "invalid save id"));
        }
        let files = PLATFORMS.iter().map(|(platform, extension)| {
            let file = |extension: &str| self.folder(platform).join(format!("{id}.{extension}"));
            (file("json"), file(extension))
        });
        let found = files.into_iter().find(|(record, _)| record.is_file());
        found.ok_or_else(|| Error::new(ErrorKind::NotFound, "the backup is not there"))
    }

    pub fn add(&self, input: UploadInput) -> Result<CloudSave> {
        let known = PLATFORMS.iter().find(|(name, _)| *name == input.platform);
        let (platform, extension) =
            known.ok_or_else(|| Error::new(ErrorKind::InvalidInput, "unknown platform"))?;
        let folder = self.folder(platform);
        std::fs::create_dir_all(&folder)?;
        let id = uuid::Uuid::new_v4().to_string();
        let now = iso(crate::config::now_ms());
        let save = CloudSave {
            id: id.clone(),
            platform: input.platform,
            emulator: input.emulator,
            save_identity: input.save_identity,
            artifact_length_in_bytes: input.bytes.len() as f64,
            file_name: input.file_name,
            hostname: Some(gethostname::gethostname().to_string_lossy().into_owned()),
            local_last_modified_at: Some(input.local_last_modified_at),
            label: Some(input.label),
            metadata: input.metadata,
            shop: input.object_id.is_some().then(|| "launchbox".into()),
            object_id: input.object_id,
            last_uploaded_at: Some(now.clone()),
            created_at: Some(now.clone()),
            updated_at: Some(now),
        };
        let mut record = serde_json::to_value(&save)?;
        record["saveKind"] = crate::emulation_saves::SAVE_KIND.into();
        // the record last: a save is in the list only when its data is there
        write(&folder.join(format!("{id}.{extension}")), &input.bytes)?;
        write(
            &folder.join(format!("{id}.json")),
            &serde_json::to_vec(&record)?,
        )?;
        Ok(save)
    }

    /// The saves of one platform, the newest first.
    pub fn list(&self, platform: &str, emulator: &str, object_id: Option<&str>) -> Vec<CloudSave> {
        let files = self.folder(platform).read_dir().into_iter().flatten();
        let records = files.flatten().map(|file| file.path());
        let records = records.filter(|path| path.extension().is_some_and(|end| end == "json"));
        let mut saves: Vec<CloudSave> = records
            .filter_map(|path| {
                let read = read_record(&path).and_then(|save| Ok(serde_json::from_value(save)?));
                read.inspect_err(|error| log::error!("{}: {error}", path.display()))
                    .ok()
            })
            .filter(|save: &CloudSave| save.emulator == emulator)
            .filter(|save| object_id.is_none() || save.object_id.as_deref() == object_id)
            .collect();
        saves.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        saves
    }

    pub fn read(&self, id: &str) -> Result<Vec<u8>> {
        read_limited(&self.find(id)?.1)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let (record, data) = self.find(id)?;
        // the record first, so that no listed save is without its data
        std::fs::remove_file(record)?;
        match std::fs::remove_file(data) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    pub fn rename(&self, id: &str, label: &str) -> Result<CloudSave> {
        let (path, _) = self.find(id)?;
        let mut record = read_record(&path)?;
        record["label"] = label.into();
        record["updatedAt"] = iso(crate::config::now_ms()).into();
        write(&path, &serde_json::to_vec(&record)?)?;
        Ok(serde_json::from_value(record)?)
    }
}

fn read_limited(path: &Path) -> Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    hydra_http::bytes_up_to(file, MAX_SAVE_BYTES).map_err(Error::other)
}

fn read_record(path: &Path) -> Result<Value> {
    let record: Value = serde_json::from_slice(&read_limited(path)?)?;
    match record.is_object() {
        true => Ok(record),
        false => Err(Error::new(ErrorKind::InvalidData, "not a record")),
    }
}

/// Complete or not at all, also after a crash.
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let part = path.with_extension("part");
    let mut file = std::fs::File::create(&part)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(part, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(platform: &str, object_id: Option<&str>) -> UploadInput {
        UploadInput {
            platform: platform.into(),
            emulator: "pcsx2".into(),
            object_id: object_id.map(Into::into),
            save_identity: "BESLES-1".into(),
            file_name: "save.psu".into(),
            label: "Save".into(),
            local_last_modified_at: "2025-01-01T00:00:00.000Z".into(),
            bytes: b"data".to_vec(),
            metadata: Some(json!({ "kind": "x" })),
        }
    }

    #[test]
    fn a_save_goes_through_its_life() {
        let root = std::env::temp_dir().join(format!("hydra-emu-saves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = LocalStore { root: root.clone() };
        assert!(store.list("ps2", "pcsx2", None).is_empty());
        let save = store.add(input("ps2", Some("7"))).unwrap();
        store.add(input("ps2", None)).unwrap();
        assert_eq!(store.list("ps2", "pcsx2", None).len(), 2);
        assert_eq!(store.list("ps2", "pcsx2", Some("7"))[0].id, save.id);
        assert!(store.list("ps2", "duckstation", None).is_empty());
        assert_eq!(store.read(&save.id).unwrap(), b"data");
        assert_eq!(store.rename(&save.id, "New").unwrap().label.unwrap(), "New");
        let kept = store.list("ps2", "pcsx2", Some("7")).remove(0);
        assert_eq!(kept.metadata.unwrap()["kind"], "x");
        store.delete(&save.id).unwrap();
        assert!(store.read(&save.id).is_err());
        assert_eq!(store.list("ps2", "pcsx2", None).len(), 1);
        for bad in ["../../x", "", "x"] {
            assert!(store.read(bad).is_err() && store.delete(bad).is_err());
        }
        assert!(store.add(input("../x", None)).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The files of the Electron app, version 4.4.4.
    #[test]
    fn a_backup_of_the_electron_app_is_usable() {
        let root = std::env::temp_dir().join(format!("hydra-emu-444-{}", std::process::id()));
        let folder = root.join("emulation-saves/ps1");
        std::fs::create_dir_all(&folder).unwrap();
        let id = "0b0f6d0e-6f0c-4c53-9f0e-0d6f6f1b2c3d";
        let record = json!({
            "id": id, "platform": "ps1", "emulator": "duckstation", "saveKind": "game_save",
            "saveIdentity": "BASLUS-1", "artifactLengthInBytes": 4, "fileName": "a.mcs",
            "hostname": "deck", "localLastModifiedAt": "2025-01-01T00:00:00.000Z",
            "label": "Old", "metadata": null, "shop": null, "objectId": null,
            "lastUploadedAt": "2025-01-01T00:00:00.000Z",
            "createdAt": "2025-01-01T00:00:00.000Z", "updatedAt": "2025-01-01T00:00:00.000Z"
        });
        std::fs::write(folder.join(format!("{id}.json")), record.to_string()).unwrap();
        std::fs::write(folder.join(format!("{id}.mcs")), "card").unwrap();
        std::fs::write(folder.join("broken.json"), "{").unwrap();
        let store = LocalStore { root: root.clone() };
        let saves = store.list("ps1", "duckstation", None);
        assert_eq!(saves.len(), 1);
        assert_eq!(saves[0].name(), "Old");
        assert_eq!(store.read(id).unwrap(), b"card");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
