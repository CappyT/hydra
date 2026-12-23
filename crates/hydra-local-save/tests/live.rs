//! Backups with the real ludusavi in the real sandbox. See `tools/dev/matrix.sh`.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use hydra_local_save::{
    BackedUp, Engine, Error, Game, GameId, LaunchSync, LocalFolder, Ludusavi, SaveLocation,
    SyncState,
};
use hydra_sandbox::paths::HostDirs;

const MANIFEST: &str = r#"
"1":
  files:
    <home>/.local/share/Game: { tags: [save] }
    <winLocalAppData>/Game: { tags: [save] }
"#;

/// One device. Devices of a test share the storage.
struct Device {
    engine: Engine,
    game: Game,
    saves: PathBuf,
}

fn setup() -> Option<PathBuf> {
    if std::env::var_os("HYDRA_LIVE_TEST").is_none() {
        eprintln!("skipped: HYDRA_LIVE_TEST is not set");
        return None;
    }
    let root = PathBuf::from(std::env::var_os("HYDRA_USER_DATA").unwrap());
    fs::write(root.join("manifest.yaml"), MANIFEST).unwrap();
    Some(root)
}

fn device(root: &Path, name: &str, wine: bool) -> Device {
    let user_data = root.join(name).join("data");
    let (location, saves) = if wine {
        let prefix = user_data.join("wine-prefixes/1");
        let profile = prefix.join("drive_c/users/steamuser");
        fs::create_dir_all(&profile).unwrap();
        let registry = "WINE REGISTRY Version 2\n\n[Volatile Environment] 1\n\"USERPROFILE\"=\"C:\\\\users\\\\steamuser\"\n";
        fs::write(prefix.join("user.reg"), registry).unwrap();
        (
            SaveLocation::Wine { prefix },
            profile.join("AppData/Local/Game"),
        )
    } else {
        let home = user_data.join("sandbox-homes/steam_1");
        let saves = home.join(".local/share/Game");
        (SaveLocation::Native { home }, saves)
    };
    fs::create_dir_all(&saves).unwrap();
    let backups = user_data.join("Backups");
    fs::create_dir_all(&backups).unwrap();
    let program = std::env::current_exe().unwrap().with_file_name("ludusavi");
    Device {
        engine: Engine {
            storage: Box::new(LocalFolder {
                root: root.join("storage"),
            }),
            ludusavi: Ludusavi::new(
                program,
                root.join("manifest.yaml"),
                user_data.join("config.yaml"),
            ),
            backups,
            device_id: name.into(),
            hostname: name.into(),
            dirs: HostDirs {
                home: std::env::var_os("HOME").unwrap().into(),
                user_data: vec![user_data],
                runtime: None,
                games: Vec::new(),
            },
        },
        game: Game {
            id: GameId {
                shop: "steam".into(),
                object_id: "1".into(),
            },
            saves: location,
        },
        saves,
    }
}

impl Device {
    fn save(&self, text: &str) {
        fs::write(self.saves.join("slot"), text).unwrap();
    }

    fn slot(&self) -> String {
        fs::read_to_string(self.saves.join("slot")).unwrap_or_default()
    }

    fn back_up(&self, marker: Option<&str>) -> Result<BackedUp, Error> {
        self.engine.back_up(&self.game, marker, None, None, 10)
    }

    fn sync(&self, marker: Option<&str>, unsynced: bool) -> LaunchSync {
        let state = SyncState {
            marker: marker.map(Into::into),
            unsynced,
        };
        self.engine
            .sync_before_launch(&self.game, &state, "conflict")
            .unwrap()
    }
}

fn exchange(wine: bool) {
    let Some(root) = setup() else { return };
    let (desktop, deck) = (device(&root, "desktop", wine), device(&root, "deck", wine));
    // no save yet
    assert!(matches!(desktop.back_up(None), Err(Error::NoSaves)));

    desktop.save("one");
    let first = desktop.back_up(None).unwrap().artifact.created_at;
    // A new device takes the backup. Without a prefix an empty scan proves
    // nothing, so a native game changes no file until the user restores.
    let started = deck.sync(None, false);
    if wine {
        assert!(
            matches!(started, LaunchSync::Restored { .. }),
            "{started:?}"
        );
    } else {
        assert!(matches!(started, LaunchSync::Adopted { .. }), "{started:?}");
        assert_eq!(deck.slot(), "");
        let listed = deck.engine.storage.list(&deck.game.id).unwrap();
        deck.engine.restore(&deck.game, &listed[0]).unwrap();
    }
    assert_eq!(deck.slot(), "one");

    // the deck plays on, and the desktop follows
    deck.save("two");
    let second = deck.back_up(Some(&first)).unwrap().artifact.created_at;
    assert!(matches!(
        desktop.sync(Some(&first), false),
        LaunchSync::Restored { .. }
    ));
    assert_eq!(desktop.slot(), "two");

    // both played: both versions exist afterwards
    deck.save("three");
    deck.back_up(Some(&second)).unwrap();
    desktop.save("mine");
    assert!(matches!(
        desktop.sync(Some(&second), true),
        LaunchSync::KeptBoth { .. }
    ));
    assert_eq!(desktop.slot(), "three");
    let listed = desktop.engine.storage.list(&desktop.game.id).unwrap();
    let kept: Vec<_> = listed
        .iter()
        .filter(|artifact| artifact.is_frozen)
        .collect();
    assert_eq!(kept.len(), 1);
    desktop.engine.restore(&desktop.game, kept[0]).unwrap();
    assert_eq!(desktop.slot(), "mine");

    // a device with saves and no marker keeps them
    let other = device(&root, "other", wine);
    other.save("own");
    other.sync(None, false);
    assert_eq!(other.slot(), "own");
}

#[test]
fn two_devices_with_a_native_game() {
    exchange(false);
}

#[test]
fn two_devices_with_a_windows_game() {
    exchange(true);
}

#[test]
fn a_linked_secret_is_not_in_a_backup() {
    let Some(root) = setup() else { return };
    let device = device(&root, "victim", false);
    let secrets = root.join("secrets");
    fs::create_dir_all(&secrets).unwrap();
    fs::write(secrets.join("key"), "TOPSECRET").unwrap();
    device.save("one");
    symlink(secrets.join("key"), device.saves.join("file")).unwrap();
    symlink(&secrets, device.saves.join("folder")).unwrap();
    // the backup is refused, or it holds only the real save
    let result = device.back_up(None);
    println!(
        "measure: backup with links: {}",
        if result.is_ok() {
            "without them"
        } else {
            "refused"
        }
    );
    let mut folders = vec![root.join("storage"), root.join("victim/data/Backups")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            } else {
                let bytes = fs::read(entry.path()).unwrap();
                let found = bytes.windows(9).any(|part| part == b"TOPSECRET");
                assert!(!found, "the secret is in {}", entry.path().display());
            }
        }
    }
}
