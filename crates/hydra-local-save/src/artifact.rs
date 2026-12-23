//! The metadata of a backup, the JSON file beside its tar.

use std::fs;
use std::path::Path;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Result};

/// The shop and the id of a game in it, as in the game record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameId {
    pub shop: String,
    pub object_id: String,
}

fn check_component(value: &str) -> Result<()> {
    let valid = (1..=200).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    match valid {
        true => Ok(()),
        false => Err(Error::refused("Invalid backup identifier")),
    }
}

fn check_id(value: &str) -> Result<()> {
    let valid = value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    match valid {
        true => Ok(()),
        false => Err(Error::refused("Invalid artifact id")),
    }
}

impl GameId {
    /// The folder name of the game in a storage.
    pub(crate) fn folder(&self) -> Result<String> {
        check_component(&self.shop)?;
        check_component(&self.object_id)?;
        Ok(format!("{}-{}", self.shop, self.object_id))
    }
}

/// Old files can lack a field or hold `null` in it.
fn or_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    pub id: String,
    pub shop: String,
    pub object_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    pub hostname: String,
    /// The device that made the backup, empty in old backups.
    #[serde(default, deserialize_with = "or_default")]
    pub device_id: String,
    #[serde(default, deserialize_with = "or_default")]
    pub platform: String,
    /// The home that the paths in the backup refer to.
    pub home_dir: String,
    pub wine_prefix_path: Option<String>,
    pub download_option_title: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    pub size_bytes: u64,
    /// Protected: retention never deletes it.
    #[serde(default, deserialize_with = "or_default")]
    pub is_frozen: bool,
    /// The saves of one device from before a conflict restore. Never the newest
    /// backup of the game for a launch.
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub conflict_safety: bool,
    #[serde(default, deserialize_with = "or_default")]
    pub created_at: String,
    /// Fields of another version, kept when the file is written again.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Artifact {
    pub fn game(&self) -> GameId {
        GameId {
            shop: self.shop.clone(),
            object_id: self.object_id.clone(),
        }
    }

    /// The device for a message to the user.
    pub fn device_name(&self) -> &str {
        [self.hostname.as_str(), &self.device_id]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or("unknown device")
    }

    pub(crate) fn new_id() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    /// The form of JavaScript's `toISOString`.
    pub(crate) fn now() -> String {
        Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    /// Milliseconds since the epoch, 0 for an unreadable date.
    pub(crate) fn millis(date: &str) -> i64 {
        DateTime::parse_from_rfc3339(date).map_or(0, |date| date.timestamp_millis())
    }

    pub(crate) fn check(&self) -> Result<()> {
        check_id(&self.id)?;
        self.game().folder().map(drop)
    }

    /// The metadata in `bytes`, when it describes the backup `file` of `game`.
    pub(crate) fn parse(bytes: &[u8], game: &GameId, file: &str) -> Result<Artifact> {
        let artifact: Artifact = serde_json::from_slice(bytes)?;
        artifact.check()?;
        if artifact.game() != *game {
            return Err(Error::refused("Backup game identity mismatch"));
        }
        if file != artifact.file("json") {
            return Err(Error::refused("Backup filename mismatch"));
        }
        Ok(artifact)
    }

    pub(crate) fn file(&self, extension: &str) -> String {
        format!("{}.{extension}", self.id)
    }

    /// Writes the metadata so that a reader never sees a part of it.
    pub(crate) fn write(&self, dir: &Path) -> Result<()> {
        let path = dir.join(self.file("json"));
        write_atomic(&path, &serde_json::to_vec_pretty(self)?)
    }
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let result = fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "00000000-0000-4000-8000-000000000000";

    fn parse(json: &str, object_id: &str) -> Result<Artifact> {
        let game = GameId {
            shop: "steam".into(),
            object_id: object_id.into(),
        };
        Artifact::parse(json.as_bytes(), &game, &format!("{ID}.json"))
    }

    #[test]
    fn rejects_traversal_identifiers_and_metadata_of_another_game() {
        for name in ["..", "../../state", "/tmp/file", "", "a/b", "a\\b"] {
            assert!(check_component(name).is_err(), "{name:?}");
        }
        assert!(check_component(&"a".repeat(201)).is_err());
        assert!(check_id("../../state").is_err());
        let json = format!(
            r#"{{"id":"{ID}","shop":"steam","objectId":"123","homeDir":"C:/users/player","winePrefixPath":null}}"#
        );
        assert!(parse(&json, "123").is_ok());
        assert!(parse(&json, "456").is_err());
        assert!(parse(&json.replace(r#""C:/users/player""#, "{}"), "123").is_err());
        assert!(parse(&json.replace("null", "7"), "123").is_err());
        assert!(parse(&json.replace(ID, "../x"), "123").is_err());
        let other = ID.replace('8', "9");
        assert!(
            parse(&json.replace(ID, &other), "123").is_err(),
            "file name"
        );
    }

    #[test]
    fn keeps_the_json_of_the_electron_fork() {
        let json = format!(
            r#"{{
  "id": "{ID}",
  "shop": "steam",
  "objectId": "123",
  "label": "x",
  "hostname": "deck",
  "deviceId": "d",
  "platform": "linux",
  "homeDir": "C:/users/steamuser",
  "winePrefixPath": "/p",
  "downloadOptionTitle": null,
  "sizeBytes": 10240,
  "isFrozen": false,
  "conflictSafety": true,
  "createdAt": "2026-10-01T10:00:00.000Z",
  "later": 1
}}"#
        );
        let artifact = parse(&json, "123").unwrap();
        assert!(artifact.conflict_safety);
        assert_eq!(serde_json::to_string_pretty(&artifact).unwrap(), json);
    }

    #[test]
    fn dates_have_the_form_of_javascript() {
        let now = Artifact::now();
        assert_eq!((now.len(), now.ends_with('Z')), (24, true), "{now}");
        assert!(Artifact::millis(&now) > 0);
        assert_eq!(Artifact::millis("no date"), 0);
    }
}
