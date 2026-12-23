//! Starts the programs of a game through the sandbox: the game itself, its
//! installer and the tools that work on its prefix.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use hydra_db::{Db, keys};
use hydra_sandbox::launch::{self, Launch, Output};
use hydra_sandbox::paths::{self, HostDirs};
use hydra_sandbox::registry::{self, Kind, Running};
use hydra_sandbox::settings::Settings;
use hydra_sandbox::{SandboxError, game_dir, hostile_fs, trusted_bin};
use serde_json::Value;

use crate::args::LaunchCommand;
use crate::gamescope;

/// The host folders that the path guard protects, and the ones of the games.
pub fn host_dirs(db: &Db) -> Result<HostDirs, SandboxError> {
    host_dirs_with(hydra_core::game_folders::all(db))
}

/// For a program that gets no folder of the user.
pub fn host_dirs_without_games() -> Result<HostDirs, SandboxError> {
    host_dirs_with(Vec::new())
}

/// Adds the folders of the library to those in which a link is never trusted.
/// Games that the Electron app started could write them.
pub fn remember_library(db: &Db) -> Result<(), SandboxError> {
    let dirs = host_dirs(db)?;
    let mut folders = dirs.games;
    // the Electron app had such folders too
    for state in &dirs.user_data {
        folders.extend(paths::LAUNCHER_GAME_DIRS.map(|dir| state.join(dir)));
    }
    // everything in these folders is from a download or a game too
    let states = dirs.user_data.iter();
    let own = states.flat_map(|state| paths::LAUNCHER_GAME_DIRS.map(|dir| state.join(dir)));
    let made: Vec<PathBuf> = own
        .chain(hydra_core::game_folders::downloaded(db))
        .collect();
    let stored = |error| SandboxError::Refused(format!("Cannot store the downloads: {error}"));
    if let Some(state) = hydra_sandbox::grants::own_state() {
        hydra_sandbox::grants::adopt(&state, &made).map_err(stored)?;
    }
    remember(folders)
}

/// Adds folders that a game could write to that list.
pub fn remember(folders: Vec<PathBuf>) -> Result<(), SandboxError> {
    let own = hydra_db::paths::native_user_data()
        .ok_or_else(|| SandboxError::Refused("The data folder is not known".into()))?;
    hydra_sandbox::grants::remember(&own, &folders)
        .map_err(|error| SandboxError::Refused(format!("Cannot store the game folders: {error}")))
}

fn host_dirs_with(mut games: Vec<PathBuf>) -> Result<HostDirs, SandboxError> {
    let missing = |what: &str| SandboxError::Refused(format!("{what} is not known"));
    let home = std::env::var_os("HOME").ok_or_else(|| missing("The home folder"))?;
    let own = hydra_db::paths::native_user_data().ok_or_else(|| missing("The data folder"))?;
    let mut user_data = vec![own];
    // imported games stay in the folder of the Electron app
    user_data.extend(hydra_db::paths::electron_profile().filter(|dir| dir.is_dir()));
    let mut dirs = HostDirs {
        home: home.into(),
        user_data,
        runtime: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        games: Vec::new(),
    };
    // no game ever got a folder that the guard refuses, such as the whole home
    games.sort();
    games.dedup();
    dirs.games = paths::allowed(games, &dirs)?;
    Ok(dirs)
}

type StartGuard = Box<dyn Fn(&[PathBuf]) -> Result<(), String> + Send + Sync>;

static START_GUARD: std::sync::OnceLock<StartGuard> = std::sync::OnceLock::new();

/// Asked before each start with the folders that the program can write. The
/// download manager uses it: an engine must not work on the same files.
pub fn set_start_guard(guard: impl Fn(&[PathBuf]) -> Result<(), String> + Send + Sync + 'static) {
    let _ = START_GUARD.set(Box::new(guard));
}

/// Who runs, with which settings and in which folder.
#[derive(Clone, Debug)]
pub struct Contained {
    pub kind: Kind,
    /// The game key, "shop:objectId".
    pub key: String,
    pub settings: Settings,
    pub game_dir: PathBuf,
    home: Option<PathBuf>,
    use_gamescope: Option<bool>,
    /// The folders of all games.
    library: Vec<PathBuf>,
    /// [`hydra_core::game_folders::conflict`], and the folder of it.
    shared: Option<(PathBuf, String)>,
}

/// One start of a [`Contained`].
pub struct Run {
    pub command: LaunchCommand,
    pub working_dir: PathBuf,
    pub prefix: Option<PathBuf>,
    pub read_only: Vec<PathBuf>,
    /// Files of the user that the program reads.
    pub files: Vec<PathBuf>,
    pub output: Output,
}

impl Contained {
    /// `program` is the executable that the user starts.
    pub fn new(db: &Db, kind: Kind, key: &str, program: &Path) -> Contained {
        let record = |store, key: &str| db.get_in::<Value>(store, key).unwrap_or_default();
        let game = record(keys::GAMES, key);
        let download = record(keys::DOWNLOADS, key);
        let preferences: Value = db.get(keys::USER_PREFERENCES).unwrap_or_default();
        let text = |value: &Value, key: &str| {
            let text = value.get(key).and_then(Value::as_str);
            text.filter(|text| !text.is_empty()).map(str::to_string)
        };
        let download = text(&download, "downloadPath").zip(text(&download, "folderName"));
        let game_dir = game_dir::resolve(
            program,
            download
                .as_ref()
                .map(|(root, folder)| (Path::new(root), folder.as_str())),
        );
        let prefix = hydra_core::game_folders::prefix(&preferences, key, &game);
        let shared = std::iter::once(&game_dir)
            .chain(&prefix)
            .find_map(|folder| {
                let other = hydra_core::game_folders::conflict(db, key, folder, true)?;
                Some((folder.clone(), other))
            });
        Contained {
            shared,
            kind,
            key: key.to_string(),
            settings: Settings::resolve(&preferences, &game),
            game_dir,
            home: text(&game, "sandboxHome").map(PathBuf::from),
            use_gamescope: game.get("useGamescope").and_then(Value::as_bool),
            library: hydra_core::game_folders::all(db),
        }
    }

    /// A recompiled port, which has only the global settings.
    pub fn port(db: &Db, slug: &str, install: &Path) -> Contained {
        let preferences: Value = db.get(keys::USER_PREFERENCES).unwrap_or_default();
        Contained {
            kind: Kind::Port,
            key: format!("recompilation:{slug}"),
            settings: Settings::resolve(&preferences, &Value::Null),
            game_dir: install.to_path_buf(),
            home: None,
            use_gamescope: None,
            library: hydra_core::game_folders::all(db),
            shared: None,
        }
    }

    /// A port with the default settings, for the tests of other crates.
    #[doc(hidden)]
    pub fn for_test() -> Contained {
        Contained {
            kind: Kind::Port,
            key: "recompilation:test".into(),
            settings: Settings::default(),
            game_dir: PathBuf::from("/nonexistent"),
            home: None,
            use_gamescope: None,
            library: Vec::new(),
            shared: None,
        }
    }

    /// The program's own home on the host: the stored one, the one of the
    /// Electron app when it exists, else a new one.
    pub fn home(&self) -> Option<PathBuf> {
        let name = launch::file_name(&self.key);
        let homes = |dir: PathBuf| dir.join("sandbox-homes").join(&name);
        let imported = || {
            hydra_db::paths::electron_profile()
                .map(homes)
                .filter(|home| home.is_dir())
        };
        self.home
            .clone()
            .or_else(imported)
            .or_else(|| hydra_db::paths::native_user_data().map(homes))
    }

    pub fn host_dirs(&self) -> Result<HostDirs, SandboxError> {
        host_dirs_with(self.library.clone())
    }

    pub fn sandboxed(&self) -> bool {
        self.settings.sandbox
    }

    /// Starts the command and returns when it runs with every protection.
    pub fn start(&self, run: Run) -> Result<Arc<Running>, SandboxError> {
        if hydra_core::test_mode::block("sandboxed start") {
            return Err(SandboxError::Start(
                "Big Picture test run: no launch".into(),
            ));
        }
        if let Some((folder, other)) = &self.shared
            && self.sandboxed()
        {
            return Err(SandboxError::Refused(format!(
                "This game could change {other}, because it gets the whole folder {}. \
                 Each of the two needs a folder of its own and a prefix of its own, or turn the \
                 sandbox on for both.",
                folder.display()
            )));
        }
        // a second start of a game replaces the first
        if self.kind == Kind::Game
            && let Some(old) = registry::find(Kind::Game, &self.key)
        {
            old.kill();
            old.wait();
        }
        if let Some(guard) = START_GUARD.get() {
            let mut writable = vec![self.game_dir.clone()];
            writable.extend(run.prefix.clone());
            writable.extend(self.home());
            writable.extend(self.settings.extra_paths.iter().map(PathBuf::from));
            guard(&writable).map_err(SandboxError::Refused)?;
        }
        let mut command = run.command;
        let mut hide_x11 = false;
        // An installer is as hostile as the game, and has no switch of its own:
        // with gamescope it does not see the X server of the session.
        let nested = match self.kind {
            Kind::Game => gamescope::wanted(self.use_gamescope),
            Kind::Installer => gamescope::wayland_session() && gamescope::wanted(None),
            _ => false,
        };
        if nested && let Some(wrapper) = gamescope::wrapper() {
            command = gamescope::wrap(wrapper, command);
            hide_x11 = gamescope::wayland_session();
        }
        launch::spawn(
            Launch {
                kind: self.kind,
                id: self.key.clone(),
                settings: self.settings.clone(),
                command: command.command.into(),
                args: command.args.into_iter().map(Into::into).collect(),
                variables: command.env.into_iter().collect(),
                working_dir: run.working_dir,
                read_write: vec![self.game_dir.clone()],
                prefix: run.prefix,
                read_only: run.read_only,
                files: run.files,
                home: self.home(),
                hide_x11,
                input: None,
                output: run.output,
                host_environment: host_environment(),
            },
            &self.host_dirs()?,
        )
    }

    /// Adds the owner execute bit. The game can put a link to any file of the
    /// user in the place of its executable, so the change stays in its folder.
    pub fn make_executable(&self, program: &Path) {
        let change = || -> std::io::Result<()> {
            let inside = program
                .strip_prefix(&self.game_dir)
                .map_err(std::io::Error::other)?;
            hostile_fs::Root::open(&self.game_dir)?.add_execute(inside)
        };
        if let Err(error) = change() {
            log::warn!("cannot make {} executable: {error}", program.display());
        }
    }
}

/// What a program without a sandbox gets instead of the launcher's own values.
fn host_environment() -> Vec<(String, Option<std::ffi::OsString>)> {
    let mut command = Command::new("");
    crate::restore_startup_environment(&mut command);
    command
        .get_envs()
        .filter_map(|(name, value)| Some((name.to_str()?.into(), value.map(Into::into))))
        .collect()
}

/// A host program by name, or the name itself: the sandbox has only `/usr`.
pub fn program(name: &str) -> String {
    trusted_bin::resolve(name).map_or_else(
        || name.to_string(),
        |path| path.to_string_lossy().into_owned(),
    )
}
