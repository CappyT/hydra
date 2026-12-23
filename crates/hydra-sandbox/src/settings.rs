//! The protection settings of one launch, from the stored preferences and the
//! game record. A per-game value wins over the global one in both directions.
//! Every protection is on when nothing is stored.

use serde_json::Value;

use crate::seccomp::{Level, Mode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Permissions {
    pub local_network: bool,
    pub microphone: bool,
    pub camera: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// False only through the user's own off switch.
    pub sandbox: bool,
    /// `None`: the user turned the filter off.
    pub seccomp: Option<(Level, Mode)>,
    pub network_isolation: bool,
    pub permissions: Permissions,
    pub share_ipc: bool,
    pub extra_paths: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::resolve(&Value::Null, &Value::Null)
    }
}

impl Settings {
    pub fn resolve(preferences: &Value, game: &Value) -> Settings {
        let flag = |record: &Value, key: &str| record.get(key).and_then(Value::as_bool);
        // An off switch: the game's value, else the global one, else off.
        let switch = |game_key: &str, global_key: &str| {
            flag(game, game_key).unwrap_or_else(|| flag(preferences, global_key) == Some(true))
        };
        let level = |record: &Value| {
            record
                .get("seccompLevel")
                .and_then(Value::as_str)
                .and_then(Level::parse)
        };

        let mode = if flag(game, "seccompAudit") == Some(true) {
            Mode::Audit
        } else {
            Mode::Enforce
        };
        let game_off = game.get("seccompLevel").and_then(Value::as_str) == Some("off");
        let effective = if game_off {
            None
        } else if let Some(level) = level(game) {
            Some(level)
        } else if flag(preferences, "disableSeccomp") == Some(true) {
            None
        } else {
            Some(level(preferences).unwrap_or_default())
        };

        Settings {
            sandbox: !switch("sandboxDisabled", "disableSandbox"),
            seccomp: effective.map(|level| (level, mode)),
            network_isolation: !switch("networkIsolationDisabled", "disableNetworkIsolation"),
            permissions: Permissions {
                local_network: switch("allowLocalNetwork", "allowLocalNetwork"),
                microphone: switch("allowMicrophone", "allowMicrophone"),
                camera: switch("allowCamera", "allowCamera"),
            },
            share_ipc: flag(game, "sandboxShareIpc") == Some(true),
            extra_paths: game
                .get("sandboxExtraPaths")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|path| !path.is_empty())
                .map(str::to_string)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn everything_is_on_by_default() {
        for empty in [Value::Null, json!({}), json!([]), json!("x")] {
            let settings = Settings::resolve(&empty, &empty);
            assert!(settings.sandbox && settings.network_isolation && !settings.share_ipc);
            assert_eq!(settings.seccomp, Some((Level::Medium, Mode::Enforce)));
            assert_eq!(settings.permissions, Permissions::default());
        }
    }

    #[test]
    fn the_game_wins_in_both_directions() {
        for (game_key, global_key, value) in [
            (
                "sandboxDisabled",
                "disableSandbox",
                (|s: &Settings| !s.sandbox) as fn(&Settings) -> bool,
            ),
            ("networkIsolationDisabled", "disableNetworkIsolation", |s| {
                !s.network_isolation
            }),
            ("allowLocalNetwork", "allowLocalNetwork", |s| {
                s.permissions.local_network
            }),
            ("allowMicrophone", "allowMicrophone", |s| {
                s.permissions.microphone
            }),
            ("allowCamera", "allowCamera", |s| s.permissions.camera),
        ] {
            let on = json!({ global_key: true });
            let off = json!({ global_key: false });
            assert!(value(&Settings::resolve(&on, &Value::Null)), "{global_key}");
            assert!(
                !value(&Settings::resolve(&on, &json!({ game_key: false }))),
                "{game_key}"
            );
            assert!(
                value(&Settings::resolve(&off, &json!({ game_key: true }))),
                "{game_key}"
            );
            // a value of another type is not a switch
            assert!(!value(&Settings::resolve(
                &json!({ global_key: "true" }),
                &json!({ game_key: 1 })
            )));
        }
    }

    #[test]
    fn seccomp_precedence() {
        let seccomp =
            |preferences: Value, game: Value| Settings::resolve(&preferences, &game).seccomp;
        assert_eq!(seccomp(json!({"disableSeccomp": true}), Value::Null), None);
        assert_eq!(
            seccomp(
                json!({"disableSeccomp": true}),
                json!({"seccompLevel": "low"})
            ),
            Some((Level::Low, Mode::Enforce))
        );
        assert_eq!(
            seccomp(
                json!({"seccompLevel": "high"}),
                json!({"seccompLevel": "off"})
            ),
            None
        );
        assert_eq!(
            seccomp(
                json!({"seccompLevel": "high"}),
                json!({"seccompAudit": true})
            ),
            Some((Level::High, Mode::Audit))
        );
        // an unknown level never weakens the filter
        assert_eq!(
            seccomp(
                json!({"seccompLevel": "none"}),
                json!({"seccompLevel": "x"})
            ),
            Some((Level::Medium, Mode::Enforce))
        );
    }
}
