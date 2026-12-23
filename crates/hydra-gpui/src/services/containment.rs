//! The controls of the sandbox: what each one shows, when it has no effect and
//! what it stores. The desktop and the Big Picture settings draw these lists.
//! The keys are the ones that `hydra_sandbox::settings` reads.

use std::path::Path;

use hydra_db::Db;
use hydra_launch::contain;
use hydra_sandbox::seccomp::Level;
use hydra_sandbox::{paths, trusted_bin};
use serde_json::{Map, Value, json};

type Obj = Map<String, Value>;

/// The host programs that a protection needs.
#[derive(Clone, Copy)]
pub struct Tools {
    pub sandbox: bool,
    pub network: bool,
    pub gamescope: bool,
}

impl Tools {
    pub fn installed() -> Self {
        let has = |name| trusted_bin::resolve(name).is_some();
        Self {
            sandbox: has("bwrap"),
            network: has("pasta"),
            gamescope: has("gamescope"),
        }
    }
}

/// How the value of a control is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Store {
    /// The checkbox as it is.
    On,
    /// The key says that the protection is off.
    Off,
    /// The chosen text, null for "follow global".
    Text,
    /// A permission of a game: null, true or false.
    Permission,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Toggle(bool),
    /// The selected value and each value with the key of its text.
    Choice(&'static str, Vec<(&'static str, &'static str)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Why the control is disabled, when a program is missing.
    pub tip: Option<&'static str>,
    pub disabled: bool,
    pub kind: Kind,
    store: Store,
}

impl Control {
    /// What a click on the checkbox stores.
    pub fn toggled(&self) -> Option<(&'static str, Value)> {
        match self.kind {
            Kind::Toggle(on) if !self.disabled => {
                Some((self.key, json!(on == (self.store == Store::Off))))
            }
            _ => None,
        }
    }

    /// What the choice of an option stores.
    pub fn chosen(&self, value: &str) -> Option<(&'static str, Value)> {
        let Kind::Choice(_, options) = &self.kind else {
            return None;
        };
        if self.disabled || !options.iter().any(|(option, _)| *option == value) {
            return None;
        }
        let stored = match (self.store, value) {
            (Store::Permission, "allow") => json!(true),
            (Store::Permission, "block") => json!(false),
            (Store::Permission, _) | (_, "") => Value::Null,
            (_, level) => json!(level),
        };
        Some((self.key, stored))
    }
}

fn flag(record: &Obj, key: &str) -> Option<bool> {
    record.get(key).and_then(Value::as_bool)
}

fn level(record: &Obj) -> Option<&'static str> {
    let level = record.get("seccompLevel").and_then(Value::as_str)?;
    Level::parse(level).map(Level::name)
}

/// The controls of the settings page: the protections, then the permissions.
pub fn global_controls(preferences: &Obj, tools: Tools) -> (Vec<Control>, Vec<Control>) {
    let off = |key| flag(preferences, key) == Some(true);
    let sandbox = tools.sandbox && !off("disableSandbox");
    let seccomp = !off("disableSeccomp");
    let network = tools.network && !off("disableNetworkIsolation");
    let protections = vec![
        Control {
            key: "disableSandbox",
            label: "settings.enable_sandbox",
            description: "settings.sandbox_description",
            tip: (!tools.sandbox).then_some("settings.sandbox_unavailable_tooltip"),
            disabled: !tools.sandbox,
            kind: Kind::Toggle(!off("disableSandbox")),
            store: Store::Off,
        },
        Control {
            key: "disableSeccomp",
            label: "settings.enable_seccomp",
            description: "settings.seccomp_description",
            tip: None,
            disabled: !sandbox,
            kind: Kind::Toggle(seccomp && !off("disableSandbox")),
            store: Store::Off,
        },
        Control {
            key: "seccompLevel",
            label: "settings.seccomp_level",
            description: "settings.seccomp_level_description",
            tip: None,
            disabled: !sandbox || !seccomp,
            kind: Kind::Choice(
                level(preferences).unwrap_or("medium"),
                vec![
                    ("low", "settings.seccomp_level_low"),
                    ("medium", "settings.seccomp_level_medium"),
                    ("high", "settings.seccomp_level_high"),
                ],
            ),
            store: Store::Text,
        },
        Control {
            key: "disableNetworkIsolation",
            label: "settings.enable_network_isolation",
            description: "settings.network_isolation_description",
            tip: (!tools.network).then_some("settings.network_isolation_unavailable_tooltip"),
            disabled: !sandbox || !tools.network,
            kind: Kind::Toggle(network && !off("disableSandbox")),
            store: Store::Off,
        },
    ];
    let permission = |key, label, description| {
        // without network isolation there is nothing to filter
        let no_network = key == "allowLocalNetwork" && !network;
        Control {
            key,
            label,
            description: match no_network {
                true => "settings.allow_local_network_no_isolation",
                false => description,
            },
            tip: None,
            disabled: !sandbox || no_network,
            kind: Kind::Toggle(flag(preferences, key) == Some(true)),
            store: Store::On,
        }
    };
    let permissions = vec![
        permission(
            "allowLocalNetwork",
            "settings.allow_local_network",
            "settings.allow_local_network_description",
        ),
        permission(
            "allowMicrophone",
            "settings.allow_microphone",
            "settings.allow_microphone_description",
        ),
        permission(
            "allowCamera",
            "settings.allow_camera",
            "settings.allow_camera_description",
        ),
    ];
    (protections, permissions)
}

/// The controls of one game.
pub struct GameControls {
    pub gamescope: Control,
    /// Empty for a classic: its emulator runs without the sandbox.
    pub protections: Vec<Control>,
    /// `None` while the sandbox is off.
    pub extra_paths: Option<Vec<String>>,
    pub permissions: Vec<Control>,
    pub sandboxed: bool,
}

pub fn extra_paths(game: &Obj) -> Vec<String> {
    let paths = game.get("sandboxExtraPaths").and_then(Value::as_array);
    let paths = paths.into_iter().flatten().filter_map(Value::as_str);
    paths.map(str::to_string).collect()
}

pub fn game_controls(shop: &str, preferences: &Obj, game: &Obj, tools: Tools) -> GameControls {
    // the value of the game, else the global one
    let on =
        |key, global| !flag(game, key).unwrap_or_else(|| flag(preferences, global) == Some(true));
    let gamescope = Control {
        key: "useGamescope",
        label: "game_details.run_with_gamescope",
        description: match tools.gamescope {
            true => "game_details.gamescope_description",
            false => "game_details.gamescope_unavailable_description",
        },
        tip: (!tools.gamescope).then_some("game_details.gamescope_not_available_tooltip"),
        disabled: !tools.gamescope,
        kind: Kind::Toggle(tools.gamescope && flag(game, "useGamescope") != Some(false)),
        store: Store::On,
    };
    if shop == "launchbox" {
        return GameControls {
            gamescope,
            protections: Vec::new(),
            extra_paths: None,
            permissions: Vec::new(),
            sandboxed: false,
        };
    }
    let sandboxed = tools.sandbox && on("sandboxDisabled", "disableSandbox");
    let network = tools.network && on("networkIsolationDisabled", "disableNetworkIsolation");
    let seccomp_off = game.get("seccompLevel").and_then(Value::as_str) == Some("off");
    let mut protections = vec![Control {
        key: "sandboxDisabled",
        label: "game_details.enable_sandbox",
        description: "game_details.sandbox_description",
        tip: (!tools.sandbox).then_some("game_details.sandbox_unavailable_tooltip"),
        disabled: !tools.sandbox,
        kind: Kind::Toggle(sandboxed),
        store: Store::Off,
    }];
    if sandboxed {
        protections.extend([
            Control {
                key: "sandboxShareIpc",
                label: "game_details.sandbox_share_ipc",
                description: "game_details.sandbox_share_ipc_description",
                tip: None,
                disabled: false,
                kind: Kind::Toggle(flag(game, "sandboxShareIpc") == Some(true)),
                store: Store::On,
            },
            Control {
                key: "networkIsolationDisabled",
                label: "game_details.enable_network_isolation",
                description: "game_details.network_isolation_description",
                tip: (!tools.network)
                    .then_some("game_details.network_isolation_unavailable_tooltip"),
                disabled: !tools.network,
                kind: Kind::Toggle(network),
                store: Store::Off,
            },
            Control {
                key: "seccompLevel",
                label: "game_details.seccomp_level",
                description: "game_details.seccomp_level_description",
                tip: None,
                disabled: false,
                kind: Kind::Choice(
                    match seccomp_off {
                        true => "off",
                        false => level(game).unwrap_or(""),
                    },
                    vec![
                        ("", "game_details.seccomp_level_follow_global"),
                        ("off", "game_details.seccomp_level_off"),
                        ("low", "game_details.seccomp_level_low"),
                        ("medium", "game_details.seccomp_level_medium"),
                        ("high", "game_details.seccomp_level_high"),
                    ],
                ),
                store: Store::Text,
            },
            Control {
                key: "seccompAudit",
                label: "game_details.seccomp_audit",
                description: "game_details.seccomp_audit_description",
                tip: None,
                disabled: seccomp_off,
                kind: Kind::Toggle(flag(game, "seccompAudit") == Some(true)),
                store: Store::On,
            },
        ]);
    }
    let permission = |key, label, description| {
        let no_network = key == "allowLocalNetwork" && !network;
        Control {
            key,
            label,
            description: match sandboxed && no_network {
                true => "game_details.permission_local_network_no_isolation",
                false => description,
            },
            tip: None,
            disabled: !sandboxed || no_network,
            kind: Kind::Choice(
                match flag(game, key) {
                    None => "default",
                    Some(true) => "allow",
                    Some(false) => "block",
                },
                vec![
                    (
                        "default",
                        match flag(preferences, key) {
                            Some(true) => "game_details.permission_default_allowed",
                            _ => "game_details.permission_default_blocked",
                        },
                    ),
                    ("allow", "game_details.permission_allow"),
                    ("block", "game_details.permission_block"),
                ],
            ),
            store: Store::Permission,
        }
    };
    GameControls {
        gamescope,
        protections,
        extra_paths: sandboxed.then(|| extra_paths(game)),
        permissions: vec![
            permission(
                "allowLocalNetwork",
                "game_details.permission_local_network",
                "game_details.permission_local_network_description",
            ),
            permission(
                "allowMicrophone",
                "game_details.permission_microphone",
                "game_details.permission_microphone_description",
            ),
            permission(
                "allowCamera",
                "game_details.permission_camera",
                "game_details.permission_camera_description",
            ),
        ],
        sandboxed,
    }
}

/// Adds a folder that the game may write. The sandbox refuses the same folders
/// at the start, so a refused one is never stored.
pub fn add_extra_path(db: &Db, key: &str, folder: &Path) -> Result<(), String> {
    let dirs = contain::host_dirs(db).map_err(|error| error.to_string())?;
    add_checked_path(db, key, folder, &dirs)
}

fn add_checked_path(
    db: &Db,
    key: &str,
    folder: &Path,
    dirs: &paths::HostDirs,
) -> Result<(), String> {
    paths::check(folder, dirs).map_err(|error| error.to_string())?;
    let folder = folder.to_str().ok_or("The path is not UTF-8")?.to_string();
    store_paths(db, key, |paths| {
        if !paths.contains(&folder) {
            paths.push(folder);
        }
    })
}

pub fn remove_extra_path(db: &Db, key: &str, folder: &str) -> Result<(), String> {
    store_paths(db, key, |paths| paths.retain(|path| path != folder))
}

fn store_paths(db: &Db, key: &str, change: impl FnOnce(&mut Vec<String>)) -> Result<(), String> {
    let stored = hydra_core::library_actions::update_game_record(db, key, |game| {
        let mut paths = extra_paths(game);
        change(&mut paths);
        game.insert("sandboxExtraPaths".into(), json!(paths));
    });
    match stored {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err("Unknown game".into()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hydra_sandbox::seccomp::Mode;
    use hydra_sandbox::settings::Settings;

    const ALL: Tools = Tools {
        sandbox: true,
        network: true,
        gamescope: true,
    };

    fn object(value: Value) -> Obj {
        value.as_object().cloned().unwrap()
    }

    fn resolve(preferences: &Obj, game: &Obj) -> Settings {
        Settings::resolve(&json!(preferences), &json!(game))
    }

    fn global(preferences: &Obj, key: &str) -> Control {
        let (mut controls, permissions) = global_controls(preferences, ALL);
        controls.extend(permissions);
        controls
            .into_iter()
            .find(|control| control.key == key)
            .unwrap()
    }

    fn of_game(preferences: &Obj, game: &Obj, key: &str) -> Control {
        let controls = game_controls("steam", preferences, game, ALL);
        let mut all = controls.protections;
        all.extend(controls.permissions);
        all.push(controls.gamescope);
        all.into_iter().find(|control| control.key == key).unwrap()
    }

    fn store(record: &mut Obj, change: Option<(&'static str, Value)>) {
        let (key, value) = change.unwrap();
        record.insert(key.into(), value);
    }

    #[test]
    fn every_global_switch_changes_the_settings_and_changes_them_back() {
        let default = Settings::default();
        let changed: [(&str, fn(&mut Settings)); 6] = [
            ("disableSandbox", |s| s.sandbox = false),
            ("disableSeccomp", |s| s.seccomp = None),
            ("disableNetworkIsolation", |s| s.network_isolation = false),
            ("allowLocalNetwork", |s| s.permissions.local_network = true),
            ("allowMicrophone", |s| s.permissions.microphone = true),
            ("allowCamera", |s| s.permissions.camera = true),
        ];
        for (key, change) in changed {
            let mut preferences = Obj::new();
            let before = global(&preferences, key);
            store(&mut preferences, before.toggled());
            let mut expected = default.clone();
            change(&mut expected);
            assert_eq!(resolve(&preferences, &Obj::new()), expected, "{key}");
            assert_ne!(global(&preferences, key).kind, before.kind, "{key}");
            let back = global(&preferences, key).toggled();
            store(&mut preferences, back);
            assert_eq!(resolve(&preferences, &Obj::new()), default, "{key}");
        }
    }

    #[test]
    fn the_global_level_changes_the_filter() {
        for (value, level) in [
            ("low", Level::Low),
            ("medium", Level::Medium),
            ("high", Level::High),
        ] {
            let mut preferences = Obj::new();
            let change = global(&preferences, "seccompLevel").chosen(value);
            store(&mut preferences, change);
            let settings = resolve(&preferences, &Obj::new());
            assert_eq!(settings.seccomp, Some((level, Mode::Enforce)));
            let shown = global(&preferences, "seccompLevel").kind;
            assert!(matches!(shown, Kind::Choice(selected, _) if selected == value));
        }
        assert_eq!(global(&Obj::new(), "seccompLevel").chosen("off"), None);
    }

    #[test]
    fn every_game_switch_overrides_the_global_value() {
        for (key, global_key, read) in [
            (
                "sandboxDisabled",
                "disableSandbox",
                (|s: &Settings| s.sandbox) as fn(&Settings) -> bool,
            ),
            ("networkIsolationDisabled", "disableNetworkIsolation", |s| {
                s.network_isolation
            }),
        ] {
            for off in [false, true] {
                let preferences = object(json!({ global_key: off }));
                let mut game = Obj::new();
                let change = of_game(&preferences, &game, key).toggled();
                store(&mut game, change);
                assert_eq!(read(&resolve(&preferences, &game)), off, "{key}");
            }
        }
    }

    #[test]
    fn ipc_audit_and_gamescope_reach_the_start() {
        let none = Obj::new();
        let mut game = Obj::new();
        store(
            &mut game,
            of_game(&none, &none, "sandboxShareIpc").toggled(),
        );
        store(&mut game, of_game(&none, &none, "seccompAudit").toggled());
        let settings = resolve(&none, &game);
        assert!(settings.share_ipc);
        assert_eq!(settings.seccomp, Some((Level::Medium, Mode::Audit)));

        // on without a value, so the first click turns it off
        store(&mut game, of_game(&none, &none, "useGamescope").toggled());
        assert_eq!(game["useGamescope"], json!(false));
        assert_eq!(
            of_game(&none, &game, "useGamescope").kind,
            Kind::Toggle(false)
        );
    }

    #[test]
    fn the_game_level_has_off_and_follow_global() {
        let preferences = object(json!({ "seccompLevel": "high" }));
        let mut game = Obj::new();
        for (value, expected) in [
            ("off", None),
            ("low", Some(Level::Low)),
            ("medium", Some(Level::Medium)),
            ("", Some(Level::High)),
        ] {
            let change = of_game(&preferences, &game, "seccompLevel").chosen(value);
            store(&mut game, change);
            let seccomp = resolve(&preferences, &game).seccomp;
            assert_eq!(seccomp.map(|(level, _)| level), expected, "{value}");
            let audit = of_game(&preferences, &game, "seccompAudit");
            assert_eq!(audit.disabled, value == "off");
        }
    }

    #[test]
    fn every_permission_has_three_states() {
        for (key, read) in [
            (
                "allowLocalNetwork",
                (|s: &Settings| s.permissions.local_network) as fn(&Settings) -> bool,
            ),
            ("allowMicrophone", |s| s.permissions.microphone),
            ("allowCamera", |s| s.permissions.camera),
        ] {
            for default in [false, true] {
                let preferences = object(json!({ key: default }));
                let mut game = Obj::new();
                for (value, expected) in [("allow", true), ("block", false), ("default", default)] {
                    let change = of_game(&preferences, &game, key).chosen(value);
                    store(&mut game, change);
                    assert_eq!(read(&resolve(&preferences, &game)), expected, "{key}");
                }
            }
        }
    }

    #[test]
    fn a_control_without_effect_is_disabled() {
        let off = object(json!({ "disableSandbox": true }));
        let (protections, permissions) = global_controls(&off, ALL);
        assert!(!protections[0].disabled);
        assert!(protections[1..].iter().all(|control| control.disabled));
        assert!(permissions.iter().all(|control| control.disabled));
        assert_eq!(permissions[1].toggled(), None);

        let game = game_controls("steam", &off, &Obj::new(), ALL);
        assert_eq!(game.protections.len(), 1);
        assert!(game.extra_paths.is_none() && !game.sandboxed);
        assert!(game.permissions.iter().all(|control| control.disabled));
        assert_eq!(game.permissions[1].chosen("allow"), None);

        let missing = Tools {
            sandbox: false,
            network: false,
            gamescope: false,
        };
        // a missing program stores nothing: the start is refused instead
        let (protections, _) = global_controls(&Obj::new(), missing);
        assert!(
            protections
                .iter()
                .all(|control| control.toggled().is_none())
        );
        let game = game_controls("steam", &Obj::new(), &Obj::new(), missing);
        assert!(game.protections[0].toggled().is_none() && game.gamescope.toggled().is_none());

        let classic = game_controls("launchbox", &Obj::new(), &Obj::new(), ALL);
        assert!(classic.protections.is_empty() && classic.permissions.is_empty());
    }

    #[test]
    fn a_refused_path_is_not_stored() {
        let dir = std::env::temp_dir().join(format!("hydra-extra-paths-{}", std::process::id()));
        let home = dir.join("home");
        for folder in ["mods", ".ssh"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        let dirs = paths::HostDirs {
            home: home.clone(),
            user_data: vec![dir.join("data")],
            runtime: None,
            games: Vec::new(),
        };
        let db = Db::open(dir.join("db")).unwrap();
        let games = hydra_db::keys::GAMES;
        db.put_in(games, "steam:1", &json!({ "title": "A" }))
            .unwrap();
        let settings = || {
            let game: Value = db.get_in(games, "steam:1").unwrap();
            Settings::resolve(&Value::Null, &game).extra_paths
        };
        for refused in [home.join(".ssh"), home.clone(), "/".into(), "mods".into()] {
            let result = add_checked_path(&db, "steam:1", &refused, &dirs);
            assert!(result.is_err(), "{}", refused.display());
        }
        assert!(settings().is_empty());
        let mods = home.join("mods");
        for _ in 0..2 {
            add_checked_path(&db, "steam:1", &mods, &dirs).unwrap();
        }
        assert_eq!(settings(), [mods.to_str().unwrap()]);
        remove_extra_path(&db, "steam:1", mods.to_str().unwrap()).unwrap();
        assert!(settings().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
