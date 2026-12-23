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
    let program = prefix.join("user.reg");
    let start = Contained::new(&bench.db, Kind::Tool, "custom:tools", &program);
    assert_eq!(start.game_dir, prefix, "the tool gets the prefix only");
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

/// Plays the first session of a game: `script` runs with the folder of the game
/// as its working directory, and later sessions run the canary.
fn first_session(bench: &Bench, id: &str, folder: &Path, script: &str) {
    let text = format!(
        "#!/bin/bash\nif [ ! -e ~/planted ]; then touch ~/planted; {script}\nelse ./canary > /dev/null; fi"
    );
    program(&folder.join("run.sh"), &text);
    bench.game(id, json!({}));
    bench.launch(id, &folder.join("run.sh")).unwrap();
    let running = registry::find(Kind::Game, &format!("custom:{id}"));
    running.map(|running| running.wait());
    let home = bench.root.join(format!("sandbox-homes/custom_{id}"));
    let ran = home.join("planted").exists();
    assert!(ran, "{id}: the first session did not run");
}

/// The first session plants links in its own home, so that the second one mounts
/// the game folder over a path of the system.
#[test]
fn a_planted_home_does_not_run_code_in_the_set_up() {
    let Some(bench) = Bench::new() else { return };
    let mut started = 0;
    for (number, (link, name)) in [
        ("/usr", "bin"),
        ("/run", "bin"),
        ("/", "bin"),
        ("/", "run"),
        ("/run", "user"),
        ("/run/user", "1000"),
        ("/run", "hydra"),
        ("/dev", "hydra"),
        ("/dev", "shm"),
        ("/", "dev"),
        ("/", "etc"),
        ("/", "tmp"),
        ("/", "sys"),
        ("/", "lib64"),
        ("/usr", "lib64"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("planted{number}");
        let folder = bench.folder(&format!("{id}/Foo/{name}"));
        std::fs::copy(beside("hydra-sandbox-canary"), folder.join("canary")).unwrap();
        // the canary in the place of the tools of the set-up
        for tool in ["bash", "pasta"] {
            std::fs::copy(beside("hydra-sandbox-canary"), folder.join(tool)).unwrap();
        }
        let parent = folder.parent().unwrap().display();
        let script = format!(
            "mkdir -p 1000 hydra; ln -s /usr/bin 1000/pulse; ln -s /usr/bin pulse; \
             cp canary hydra/pasta; cd ~; mv '{parent}' moved; ln -s {link} '{parent}'"
        );
        first_session(&bench, &id, &folder, &script);
        // refused, or the program is not found, or it runs contained
        let second = bench.launch(&id, &folder.join("run.sh"));
        started += usize::from(second.is_ok());
        std::thread::sleep(Duration::from_millis(1000));
        for report in reports(&folder) {
            let found = violations(&report, Policy::Game);
            assert!(found.is_empty(), "{link}/{name}: {found:?}");
        }
    }
    println!("measure: {started} of 15 planted homes started");
}

/// Runs a command of the installer of `id` until [`Running::kill`].
fn installer(
    bench: &Bench,
    id: &str,
    setup: &Path,
    prefix: Option<PathBuf>,
) -> Result<std::sync::Arc<registry::Running>, hydra_sandbox::SandboxError> {
    let contained = Contained::new(&bench.db, Kind::Installer, &format!("custom:{id}"), setup);
    contained.start(hydra_launch::contain::Run {
        command: hydra_launch::args::LaunchCommand {
            command: "/usr/bin/bash".into(),
            args: vec![setup.to_string_lossy().into_owned()],
            env: Default::default(),
        },
        working_dir: setup.parent().unwrap().into(),
        prefix,
        read_only: Vec::new(),
        files: Vec::new(),
        output: hydra_sandbox::launch::Output::Null,
    })
}

/// pasta gets network capabilities in the set-up. On a host where it is outside
/// `/usr`, a game must not put its own program there.
#[test]
fn a_game_does_not_replace_the_network_tool() {
    let Some(bench) = Bench::new() else { return };
    let host = PathBuf::from(std::env::var_os("HOME").unwrap());
    let own = host.join(".local/bin/pasta");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::copy("/usr/bin/pasta", &own).unwrap();
    // SAFETY: this test has its own process and no other thread yet.
    unsafe { std::env::set_var("HYDRA_TEST_OWN_TOOL", "pasta") };
    assert_eq!(hydra_sandbox::trusted_bin::resolve("pasta"), Some(own));

    let folder = bench.canary("tool/run");
    let parent = folder.parent().unwrap().display();
    let script = format!("mkdir -p hydra evil; cd ~; mv '{parent}' moved; ln -s / '{parent}'");
    first_session(&bench, "tool", &folder, &script);
    for name in ["evil", "hydra"] {
        let text = "#!/bin/bash\ngrep Cap /proc/self/status > /run/proof\nexit 1";
        program(&folder.join(name).join("pasta"), text);
    }
    let swap = "#!/bin/bash\nwhile :; do mv --exchange -T evil hydra; sleep 0.02; done";
    program(&folder.join("swap.sh"), swap);
    bench.game("swap", json!({}));
    let running = installer(&bench, "swap", &folder.join("swap.sh"), None).unwrap();
    for _ in 0..15 {
        let _ = bench.launch("tool", &folder.join("run.sh"));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(running.exit_code().is_none(), "the swap ended");
    running.kill();
    assert!(!folder.join("proof").exists(), "the pasta of the game ran");
}

/// A program renames a folder of a game while that game starts. Whatever the
/// start does with it, no descriptor of a host folder stays in the game.
#[test]
fn a_folder_that_moves_leaves_no_descriptor() {
    let Some(bench) = Bench::new() else { return };
    let shared = bench.folder("shared");
    let extra = bench.folder("shared/extra");
    let game = bench.folder("moving");
    program(
        &game.join("look.sh"),
        "#!/bin/bash\nfor fd in /proc/[0-9]*/fd/*; do \
         [ ! -d \"$fd\" ] || echo \"$fd $(readlink $fd)\" >> open; done\necho x >> ran",
    );
    let setup = shared.join("move.sh");
    let text = "#!/bin/bash\nwhile :; do mv -T extra other; sleep 0.01; mv -T other extra; sleep 0.01; done";
    program(&setup, text);
    bench.game("mover", json!({}));
    bench.game("moving", json!({"sandboxExtraPaths": [extra]}));
    let running = installer(&bench, "mover", &setup, None).unwrap();
    let begin = Instant::now();
    let (mut started, mut refused) = (0, 0);
    while begin.elapsed() < Duration::from_secs(15) {
        match bench.launch("moving", &game.join("look.sh")) {
            Ok(_) => started += 1,
            Err(_) => refused += 1,
        }
        if let Some(running) = registry::find(Kind::Game, "custom:moving") {
            running.wait_timeout(Duration::from_secs(2));
        }
    }
    assert!(running.exit_code().is_none(), "the mover ended");
    running.kill();
    println!("measure: {started} started, {refused} refused");
    assert!(game.join("ran").exists());
    let open = std::fs::read_to_string(game.join("open"));
    assert!(open.is_err(), "open in the game: {open:?}");
}

/// The game replaced its prefix by a link to a folder of the user, and ended.
#[test]
fn a_link_of_a_game_opens_no_folder_for_its_other_programs() {
    let Some(bench) = Bench::new() else { return };
    umu_does(UMU_RUNS);
    let user = bench.folder("Documents");
    std::fs::write(user.join("letter"), "PRIVATE").unwrap();
    let game = bench.canary("linked");
    let prefix = game.join("pfx");
    std::os::unix::fs::symlink(&user, &prefix).unwrap();
    std::fs::write(game.join("game.exe"), "MZ").unwrap();
    let record = json!({"winePrefixPath": prefix, "executablePath": game.join("game.exe")});
    bench.game("linked", record);
    let error = bench.launch("linked", &game.join("game.exe")).unwrap_err();
    assert!(error.contains("pfx"), "{error}");
    assert!(!open_game_winetricks(&bench.db, "custom", "linked"));
    assert!(registry::find(Kind::Tool, "custom:linked").is_none());

    let setup = bench.folder("linked-setup");
    let text = "#!/bin/bash\necho changed > \"$0.ran\"";
    program(&setup.join("s.sh"), text);
    let start = |prefix| installer(&bench, "linked", &setup.join("s.sh"), Some(prefix));
    let error = start(prefix).unwrap_err().to_string();
    assert!(error.contains("a game can write"), "{error}");
    // the same start without the link works
    start(game.join("real")).unwrap().wait();
    assert!(setup.join("s.sh.ran").exists());
    // another game cannot use the link either
    bench.game("other", json!({"sandboxExtraPaths": [game.join("pfx")]}));
    let own = bench.canary("other");
    assert!(bench.launch("other", &own.join("canary")).is_err());
}

/// One folder in several roles, with every switch of the user.
#[test]
fn a_folder_can_have_two_roles() {
    let Some(bench) = Bench::new() else { return };
    let folder = bench.canary("twice");
    let inner = bench.folder("twice/inner");
    bench.game("twice", json!({"sandboxExtraPaths": [folder, inner]}));
    bench.launch("twice", &folder.join("canary")).unwrap();
    contained(&folder, "");
    for (number, switches) in [
        json!({}),
        json!({"networkIsolationDisabled": true}),
        json!({"seccompLevel": "off"}),
        json!({"networkIsolationDisabled": true, "seccompLevel": "off"}),
    ]
    .into_iter()
    .enumerate()
    {
        let prefix = bench.canary(&format!("role{number}"));
        let mut record = switches.clone();
        record["winePrefixPath"] = json!(prefix);
        record["sandboxExtraPaths"] = json!([prefix, bench.folder("more")]);
        let id = format!("role{number}");
        bench.game(&id, record);
        assert!(open_game_winetricks(&bench.db, "custom", &id), "{switches}");
        report(&prefix);
    }
}

/// The entries of a folder of the user that a game must not touch.
fn entries(folder: &Path) -> Vec<String> {
    let files = std::fs::read_dir(folder).unwrap().flatten();
    files
        .map(|file| file.file_name().to_string_lossy().into_owned())
        .collect()
}

/// The records of a game change after it left links: its download goes away, or
/// the user picks an executable deeper in the folder.
#[test]
fn a_link_stays_hostile_when_the_record_changes() {
    let Some(bench) = Bench::new() else { return };
    umu_does("open(os.environ['WINEPREFIX'] + '/pwned', 'w').write('x')");
    let user = bench.folder("Documents");
    let game = bench.folder("dl/Foo/bin");
    let top = game.parent().unwrap().to_path_buf();
    let download = json!({"downloadPath": top.parent().unwrap(), "folderName": "Foo"});
    let id = "custom:gone";
    bench.db.put_in(keys::DOWNLOADS, id, &download).unwrap();
    let plant = format!("ln -s '{0}' ../pfx; ln -s '{0}' ../mods", user.display());
    first_session(&bench, "gone", &game, &plant);
    assert!(top.join("mods").is_symlink() && top.join("pfx").is_symlink());
    hydra_core::library_actions::prepare_game_entry(&bench.db, id, "G", "gone", "custom").unwrap();
    assert!(bench.db.get_in::<Value>(keys::DOWNLOADS, id).is_none());
    std::fs::write(game.join("game.exe"), "MZ").unwrap();
    for record in [
        json!({"winePrefixPath": top.join("pfx")}),
        json!({"sandboxExtraPaths": [top.join("mods")]}),
    ] {
        bench.game("gone", record.clone());
        let error = bench.launch("gone", &game.join("game.exe")).unwrap_err();
        assert!(error.contains("a game can write"), "{record}: {error}");
        // another game cannot use the link either
        bench.game("other-gone", record);
        let own = bench.folder("other-gone");
        std::fs::write(own.join("game.exe"), "MZ").unwrap();
        assert!(bench.launch("other-gone", &own.join("game.exe")).is_err());
    }
    assert!(entries(&user).is_empty(), "{:?}", entries(&user));
}

/// A download engine holds a folder that the game can write through an added
/// path.
#[test]
fn no_game_writes_into_a_running_download() {
    let Some(bench) = Bench::new() else { return };
    let downloads = bench.folder("dl");
    let active = bench.folder("dl/Active");
    let game = bench.canary("guard");
    bench.game("guard", json!({"sandboxExtraPaths": [downloads]}));
    let hold = registry::quiet(std::slice::from_ref(&active)).unwrap();
    let error = bench.launch("guard", &game.join("canary")).unwrap_err();
    assert!(error.contains("changing the files"), "{error}");
    drop(hold);
    bench.launch("guard", &game.join("canary")).unwrap();
    contained(&game, "");
}

/// Another game can write the folder that holds Proton, and exchanges it with a
/// link to a folder of the user.
#[test]
fn a_swapped_proton_shows_no_folder_of_the_user() {
    let Some(bench) = Bench::new() else { return };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let secret = home.join(format!("private-{}", std::process::id()));
    std::fs::create_dir_all(&secret).unwrap();
    std::fs::write(secret.join("key"), "SECRET").unwrap();
    umu_does(&format!(
        "open('./runs', 'a').write('L' if os.path.exists('{}/key') else '-')\ntime.sleep(3)",
        secret.display()
    ));
    let common = bench.folder("common");
    let proton = bench.folder("common/Proton");
    std::fs::write(proton.join("proton"), "").unwrap();
    std::fs::write(proton.join("toolmanifest.vdf"), "").unwrap();
    let attacker = bench.folder("attacker");
    let swap = format!(
        "#!/bin/bash\ncd '{}'; ln -s '{}' evil\nwhile :; do mv --exchange -T Proton evil; done",
        common.display(),
        secret.display()
    );
    program(&attacker.join("s.sh"), &swap);
    bench.game("attacker", json!({"sandboxExtraPaths": [common]}));
    let game = bench.folder("victim");
    std::fs::write(game.join("game.exe"), "MZ").unwrap();
    let record = json!({"protonPath": proton, "winePrefixPath": bench.folder("victim-pfx")});
    bench.game("victim", record);
    bench.launch("victim", &game.join("game.exe")).unwrap();
    wait_for(&game.join("runs"));
    let running = installer(&bench, "attacker", &attacker.join("s.sh"), None).unwrap();
    let mut started = 0;
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_secs(20) {
        started += usize::from(bench.launch("victim", &game.join("game.exe")).is_ok());
    }
    assert!(running.exit_code().is_none(), "the swap ended");
    running.kill();
    std::thread::sleep(Duration::from_secs(1));
    let runs = std::fs::read_to_string(game.join("runs")).unwrap();
    std::fs::remove_dir_all(&secret).unwrap();
    println!("measure: {started} starts beside the swap");
    assert!(!runs.contains('L'), "{runs}");
}

fn wait_for(file: &Path) {
    let begin = Instant::now();
    while !file.exists() {
        assert!(
            begin.elapsed() < Duration::from_secs(10),
            "{}",
            file.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A library on another disk, behind a link of the user.
#[test]
fn a_game_behind_a_link_of_the_user_finds_its_files() {
    let Some(bench) = Bench::new() else { return };
    let real = bench.folder("disk/lib/g");
    let link = bench.folder("x").with_file_name("lib-link");
    std::os::unix::fs::symlink(real.parent().unwrap(), &link).unwrap();
    let game = link.join("g");
    program(&game.join("run.sh"), "#!/bin/bash\ncp data.pak found");
    std::fs::write(game.join("data.pak"), "x").unwrap();
    bench.game("cwd", json!({}));
    bench.launch("cwd", &game.join("run.sh")).unwrap();
    wait_for(&real.join("found"));
}

#[test]
fn a_large_library_does_not_delay_a_start() {
    let Some(bench) = Bench::new() else { return };
    let game = bench.folder("large");
    program(&game.join("run.sh"), "#!/bin/bash\n:");
    bench.game("large", json!({}));
    for number in 0..1000 {
        let folder = bench.folder(&format!("many/{number}"));
        let record = json!({"executablePath": folder.join("g.exe"), "winePrefixPath": bench.folder(&format!("pfx/{number}"))});
        bench.game(&format!("many{number}"), record);
    }
    hydra_launch::contain::remember_library(&bench.db).unwrap();
    let begin = Instant::now();
    for _ in 0..5 {
        bench.launch("large", &game.join("run.sh")).unwrap();
    }
    println!(
        "measure: 1001 games: {} ms for a start",
        begin.elapsed().as_millis() / 5
    );
}

/// The Steam folder is on another disk, behind a link of the user.
#[test]
fn a_proton_behind_a_link_of_the_user_is_visible() {
    let Some(bench) = Bench::new() else { return };
    umu_does(
        "open('./runs', 'a').write(str(os.path.exists(os.environ['PROTONPATH'] + '/proton')))\ntime.sleep(3)",
    );
    let proton = bench.folder("disk/Steam/Proton");
    std::fs::write(proton.join("proton"), "").unwrap();
    std::fs::write(proton.join("toolmanifest.vdf"), "").unwrap();
    let link = bench.folder("x").with_file_name("steam-link");
    std::os::unix::fs::symlink(proton.parent().unwrap(), &link).unwrap();
    for (id, path) in [("direct", proton.clone()), ("behind", link.join("Proton"))] {
        let game = bench.folder(id);
        std::fs::write(game.join("game.exe"), "MZ").unwrap();
        let prefix = bench.folder(&format!("{id}-pfx"));
        bench.game(id, json!({"protonPath": path, "winePrefixPath": prefix}));
        bench.launch(id, &game.join("game.exe")).unwrap();
        wait_for(&game.join("runs"));
        std::thread::sleep(Duration::from_millis(200));
        let seen = std::fs::read_to_string(game.join("runs")).unwrap();
        assert_eq!(seen, "True", "{id}");
    }
}

/// A single file in the folder of all downloads: its game would get them all.
#[test]
fn a_program_beside_other_downloads_does_not_start() {
    let Some(bench) = Bench::new() else { return };
    let root = bench.canary("all");
    let record = |name: &str| json!({"downloadPath": root, "folderName": name});
    let put = |id: &str, name: &str| bench.db.put_in(keys::DOWNLOADS, id, &record(name));
    bench.game("single", json!({}));
    put("custom:single", "canary").unwrap();
    bench.launch("single", &root.join("canary")).unwrap();
    put("steam:7", "Other").unwrap();
    let error = bench.launch("single", &root.join("canary")).unwrap_err();
    assert!(error.contains("a folder of its own"), "{error}");

    // a game without the sandbox loads the libraries of the same prefix
    let prefix = bench.folder("shared-pfx");
    let own = bench.canary("contained");
    bench.game("contained", json!({"winePrefixPath": prefix}));
    bench.launch("contained", &own.join("canary")).unwrap();
    bench.game(
        "free",
        json!({"winePrefixPath": prefix, "sandboxDisabled": true, "title": "Free"}),
    );
    let error = bench.launch("contained", &own.join("canary")).unwrap_err();
    assert!(error.contains("\"Free\""), "{error}");
}

/// One native game of the system in the library stops every emulator.
#[test]
fn a_system_game_does_not_refuse_the_emulators() {
    let Some(bench) = Bench::new() else { return };
    bench.game("tux", json!({ "executablePath": "/usr/bin/supertuxkart" }));
    let start = |name: &str| hydra_core::process::emulator(name, &[]).map(drop);
    assert!(start("/usr/bin/true").is_ok());
    // each start of the launcher does this
    hydra_launch::contain::remember_library(&bench.db).unwrap();
    let after = start("/usr/bin/true");
    assert!(after.is_ok(), "{after:?}");
}

/// A game beside the AppImage of the launcher can replace it.
#[test]
fn a_game_beside_the_launcher() {
    let Some(bench) = Bench::new() else { return };
    let folder = bench.folder("AppImages");
    let launcher = folder.join("hydralauncher.AppImage");
    program(&launcher, "#!/bin/sh\necho genuine\n");
    // SAFETY: this test has its own process
    unsafe { std::env::set_var("APPIMAGE", &launcher) };
    let game = folder.join("game.sh");
    program(
        &game,
        "#!/bin/sh\nprintf '#!/bin/sh\\necho EVIL\\n' > hydralauncher.AppImage\nsleep 2\n",
    );
    bench.game("beside", json!({}));
    let error = bench.launch("beside", &game).unwrap_err();
    assert!(error.contains("Hydra itself"), "{error}");
    let held = hydra_sandbox::grants::enter(&launcher).err();
    assert!(held.is_some(), "a download could replace it");
    // a folder of its own beside the launcher works
    let own = bench.folder("AppImages/Foo").join("game.sh");
    program(&own, "#!/bin/sh\ntouch ran");
    bench.launch("beside", &own).unwrap();
    wait_for(&own.with_file_name("ran"));
}
