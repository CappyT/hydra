//! The route matrix of the launch crate: each way to start an untrusted program
//! starts the canary in its place, and the canary reports what it sees. It
//! starts real sandboxes, so it runs in the VM of `tools/dev/vm.sh`, whose
//! `wine`, `winetricks` and `xdg-open` are stand-ins. See `tools/dev/matrix.sh`.

#![allow(clippy::disallowed_methods, reason = "a test, never in the launcher")]
#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hydra_db::{Db, keys};
use hydra_launch::contain::Contained;
use hydra_launch::{Launch, close_game, launch_game, open_game_winetricks, processes, umu};
use hydra_sandbox::matrix::{Policy, violations};
use hydra_sandbox::registry::{self, Kind};
use serde_json::{Value, json};

/// Each test has its own process and data folder: see `matrix.sh`.
struct Bench {
    root: PathBuf,
    db: Db,
}

fn beside(name: &str) -> PathBuf {
    std::env::current_exe().unwrap().with_file_name(name)
}

fn program(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// umu-run is a Python program. This one is a stand-in beside the test.
fn umu_does(python: &str) {
    program(
        &beside("umu-run"),
        &format!("import os, subprocess, sys, time\n{python}\n"),
    );
}

const UMU_RUNS: &str = "subprocess.run(['./canary', 'umu'] + sys.argv[1:])\ntime.sleep(4)";

impl Bench {
    fn new() -> Option<Bench> {
        if std::env::var_os("HYDRA_LIVE_TEST").is_none() {
            eprintln!("skipped: HYDRA_LIVE_TEST is not set");
            return None;
        }
        let root = PathBuf::from(std::env::var_os("HYDRA_USER_DATA").unwrap());
        let db = Db::open(root.join("db")).unwrap();
        Some(Bench { root, db })
    }

    fn folder(&self, name: &str) -> PathBuf {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let test = self.root.file_name().unwrap().to_str().unwrap();
        let folder = home.join(format!("Games-{test}/{name}"));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// A folder with the canary in it.
    fn canary(&self, name: &str) -> PathBuf {
        let folder = self.folder(name);
        std::fs::copy(beside("hydra-sandbox-canary"), folder.join("canary")).unwrap();
        folder
    }

    fn game(&self, id: &str, record: Value) {
        self.db
            .put_in(keys::GAMES, &format!("custom:{id}"), &record)
            .unwrap();
    }

    fn launch(&self, id: &str, executable: &Path) -> Result<Launch, String> {
        launch_game(&self.db, "custom", id, executable.to_str().unwrap(), None)
    }
}

fn reports(folder: &Path) -> Vec<Value> {
    let files = std::fs::read_dir(folder).unwrap().flatten();
    files
        .filter(|file| file.file_name().to_string_lossy().starts_with("canary-"))
        .filter_map(|file| serde_json::from_slice(&std::fs::read(file.path()).ok()?).ok())
        .collect()
}

fn report(folder: &Path) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(report) = reports(folder).pop() {
            return report;
        }
        assert!(
            Instant::now() < deadline,
            "no report in {}",
            folder.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn contained(folder: &Path, by: &str) {
    let report = report(folder);
    let found = violations(&report, Policy::Game);
    assert!(found.is_empty(), "{by}: {found:?}");
    let args = report["args"].to_string();
    assert!(by.is_empty() || args.contains(by), "{by}: {args}");
}

#[test]
fn a_native_game() {
    let Some(bench) = Bench::new() else { return };
    let folder = bench.canary("native");
    bench.game("native", json!({}));
    // the launcher adds the execute bit itself
    let canary = folder.join("canary");
    std::fs::set_permissions(&canary, std::fs::Permissions::from_mode(0o644)).unwrap();
    bench.launch("native", &canary).unwrap();
    contained(&folder, "");
}

#[test]
fn a_windows_game_through_umu() {
    let Some(bench) = Bench::new() else { return };
    umu_does(UMU_RUNS);
    let folder = bench.canary("windows");
    std::fs::write(folder.join("game.exe"), "MZ").unwrap();
    bench.game("windows", json!({}));
    bench.launch("windows", &folder.join("game.exe")).unwrap();
    contained(&folder, "umu");
    assert_eq!(reports(&folder).len(), 1, "one runtime only");
}

#[test]
fn wine_after_a_umu_failure() {
    let Some(bench) = Bench::new() else { return };
    umu_does("sys.exit(3)");
    let folder = bench.canary("wine");
    std::fs::write(folder.join("game.exe"), "MZ").unwrap();
    bench.game("wine", json!({}));
    bench.launch("wine", &folder.join("game.exe")).unwrap();
    contained(&folder, "wine");
}

#[test]
fn no_runtime_never_runs_the_file() {
    let Some(bench) = Bench::new() else { return };
    umu_does("sys.exit(3)");
    let folder = bench.folder("none");
    // the file itself is a program, and wine finds no canary: exit 127
    std::fs::copy(beside("hydra-sandbox-canary"), folder.join("game.exe")).unwrap();
    bench.game("none", json!({}));
    assert!(bench.launch("none", &folder.join("game.exe")).is_err());
    std::thread::sleep(Duration::from_millis(500));
    assert!(reports(&folder).is_empty());
}

#[test]
fn a_refused_sandbox_starts_nothing_else() {
    let Some(bench) = Bench::new() else { return };
    umu_does(UMU_RUNS);
    let folder = bench.canary("refused");
    std::fs::write(folder.join("game.exe"), "MZ").unwrap();
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    for (id, record) in [
        (
            "prefix",
            json!({"winePrefixPath": home.join(".config/autostart")}),
        ),
        ("extra", json!({"sandboxExtraPaths": [home.join(".ssh")]})),
        ("root", json!({"sandboxExtraPaths": ["/"]})),
    ] {
        bench.game(id, record);
        let error = bench.launch(id, &folder.join("game.exe")).err();
        assert!(
            error.is_some_and(|error| error.contains("Sandbox refuses")),
            "{id}"
        );
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(reports(&folder).is_empty());
}

#[test]
fn the_off_switch_is_the_users() {
    let Some(bench) = Bench::new() else { return };
    let off = bench.canary("off");
    bench.game("off", json!({"sandboxDisabled": true}));
    bench.launch("off", &off.join("canary")).unwrap();
    let found = violations(&report(&off), Policy::Game).join(", ");
    assert!(found.contains("shares the net namespace"), "{found}");

    // the game's own value wins over the global one
    let preferences = json!({"disableSandbox": true});
    bench.db.put(keys::USER_PREFERENCES, &preferences).unwrap();
    let on = bench.canary("on");
    bench.game("on", json!({"sandboxDisabled": false}));
    bench.launch("on", &on.join("canary")).unwrap();
    contained(&on, "");
}

#[test]
fn an_installer() {
    let Some(bench) = Bench::new() else { return };
    umu_does(UMU_RUNS);
    let folder = bench.canary("setup");
    std::fs::write(folder.join("setup.exe"), "MZ").unwrap();
    bench.game("setup", json!({}));
    let setup = folder.join("setup.exe");
    let start = Contained::new(&bench.db, Kind::Installer, "custom:setup", &setup);
    let options = umu::LaunchOptions {
        wine_prefix: Some(bench.folder("setup-prefix")),
        ..Default::default()
    };
    umu::launch_executable_observed(&start, setup.to_str().unwrap(), &options, None)
        .map_err(|error| error.message)
        .unwrap();
    contained(&folder, "umu");
    // an installer is not a running game
    assert!(registry::find(Kind::Game, "custom:setup").is_none());
}

#[test]
fn the_prefix_tools() {
    let Some(bench) = Bench::new() else { return };
    umu_does(UMU_RUNS);
    let prefix = bench.canary("prefix");
    bench.game("tools", json!({"winePrefixPath": prefix}));
    let start = Contained::new(&bench.db, Kind::Tool, "custom:tools", &prefix);
    // the stand-in makes no real prefix, so the call can report a failure
    let _ = umu::prepare_prefix(&start, &prefix, None, None, None);
    contained(&prefix, "umu");

    let prefix = bench.canary("tricks");
    bench.game("tricks", json!({"winePrefixPath": prefix}));
    assert!(open_game_winetricks(&bench.db, "custom", "tricks"));
    contained(&prefix, "winetricks");
}

#[test]
fn a_sandboxed_process_is_no_evidence() {
    let Some(bench) = Bench::new() else { return };
    let folder = bench.folder("forged");
    let forged = folder.join("othergame");
    std::fs::copy("/usr/bin/sleep", &forged).unwrap();
    program(&folder.join("run.sh"), "#!/bin/bash\nexec ./othergame 60");
    bench.game("forged", json!({}));
    bench.launch("forged", &folder.join("run.sh")).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let seen = || {
        let list = processes::list();
        list.iter()
            .any(|process| process.name.contains("othergame"))
    };
    assert!(!seen(), "the sandboxed process is visible to the watcher");
    // the same program outside a sandbox is seen
    let mut host = std::process::Command::new(&forged)
        .arg("60")
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(seen());
    host.kill().unwrap();
    host.wait().unwrap();

    let running = registry::find(Kind::Game, "custom:forged").expect("the game runs");
    close_game(&bench.db, "custom", "forged");
    assert!(running.wait_timeout(Duration::from_secs(5)).is_some());
    assert!(registry::find(Kind::Game, "custom:forged").is_none());
}

/// The first session plants links in its own home, so that the second one mounts
/// the game folder over the tools of the set-up.
#[test]
fn a_planted_home_does_not_run_code_in_the_set_up() {
    let Some(bench) = Bench::new() else { return };
    for (id, link) in [("usr", "/usr"), ("run", "/run"), ("root", "/")] {
        let folder = bench.folder(&format!("{id}/Foo/bin"));
        std::fs::copy(beside("hydra-sandbox-canary"), folder.join("canary")).unwrap();
        // the canary in the place of the shell of the set-up
        std::fs::copy(beside("hydra-sandbox-canary"), folder.join("bash")).unwrap();
        let parent = folder.parent().unwrap();
        program(
            &folder.join("run.sh"),
            &format!(
                "#!/bin/bash\nif [ ! -e ~/planted ]; then touch ~/planted; cd ~; mv '{0}' moved; \
                 mkdir -p '{1}'; ln -s {link} '{0}'; else ./canary > /dev/null; fi",
                parent.display(),
                parent.parent().unwrap().display(),
            ),
        );
        bench.game(id, json!({}));
        bench.launch(id, &folder.join("run.sh")).unwrap();
        let running = registry::find(Kind::Game, &format!("custom:{id}"));
        running.map(|running| running.wait());
        let home = bench.root.join(format!("sandbox-homes/custom_{id}"));
        assert!(
            home.join("planted").exists(),
            "{id}: the first session did not run"
        );
        // refused, or the program is not found, or it runs contained
        let second = bench.launch(id, &folder.join("run.sh"));
        std::thread::sleep(Duration::from_secs(2));
        for report in reports(&folder) {
            let found = violations(&report, Policy::Game);
            assert!(found.is_empty(), "{id}: {found:?}");
        }
        println!(
            "measure: planted {id}: {}",
            if second.is_ok() { "started" } else { "refused" }
        );
    }
}
