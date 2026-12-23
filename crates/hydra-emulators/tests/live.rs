//! The route matrix of recompiled ports. See `tools/dev/matrix.sh`.

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use hydra_db::Db;
use hydra_emulators::recompilation_port::Port;
use hydra_launch::args::LaunchCommand;
use hydra_sandbox::launch::Output;
use hydra_sandbox::matrix::{Policy, violations};
use serde_json::Value;

fn setup() -> Option<(Db, PathBuf)> {
    if std::env::var_os("HYDRA_LIVE_TEST").is_none() {
        eprintln!("skipped: HYDRA_LIVE_TEST is not set");
        return None;
    }
    let root = PathBuf::from(std::env::var_os("HYDRA_USER_DATA").unwrap());
    let install = root.join("Downloads/recompilations/port");
    std::fs::create_dir_all(&install).unwrap();
    let canary = std::env::current_exe()
        .unwrap()
        .with_file_name("hydra-sandbox-canary");
    std::fs::copy(canary, install.join("canary")).unwrap();
    Some((Db::open(root.join("db")).unwrap(), install))
}

fn report(folder: &Path) -> Value {
    let mut files = std::fs::read_dir(folder).unwrap().flatten();
    let file = files
        .find(|file| file.file_name().to_string_lossy().starts_with("canary-"))
        .unwrap_or_else(|| panic!("no report in {}", folder.display()));
    serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap()
}

fn command(program: &Path, args: &[&str]) -> LaunchCommand {
    LaunchCommand {
        command: program.to_string_lossy().into_owned(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        env: Default::default(),
    }
}

#[test]
fn a_port_and_its_rom_tool() {
    let Some((db, install)) = setup() else { return };
    let port = Port::new(&db, "port", &install);
    let canary = command(&install.join("canary"), &[]);
    let running = port.start(canary, &install, &[], Output::Null).unwrap();
    running.wait();
    let found = violations(&report(&install), Policy::Game);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_port_sees_its_own_home_and_a_read_only_rom() {
    let Some((db, install)) = setup() else { return };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let rom = home.join("roms/game.z64");
    std::fs::create_dir_all(rom.parent().unwrap()).unwrap();
    std::fs::write(&rom, "rom").unwrap();
    let port = Port::new(&db, "port", &install);
    let config = port.resolve("<xdgConfig>/Port/settings.ini", "");
    port.quiet()
        .unwrap()
        .write(&config, b"set by hydra")
        .unwrap();
    let script = format!(
        "cat ~/.config/Port/settings.ini > seen; echo x >> '{0}'; cat '{0}' > rom; echo own > ~/.config/Port/save",
        rom.display()
    );
    let bash = Path::new("/usr/bin/bash");
    let running = port
        .start(
            command(bash, &["-c", &script]),
            &install,
            &[rom.clone()],
            Output::Null,
        )
        .unwrap();
    running.wait();
    let read = |name: &str| std::fs::read_to_string(install.join(name)).unwrap();
    assert_eq!(
        (read("seen").as_str(), read("rom").as_str()),
        ("set by hydra", "rom")
    );
    assert_eq!(std::fs::read(&rom).unwrap(), b"rom");
    assert_eq!(port.read(&config.with_file_name("save")).unwrap(), b"own\n");
    assert!(!home.join(".config/Port").exists());

    let refused = port.start(
        command(bash, &["-c", "true"]),
        &install,
        &[home.join(".ssh/id_ed25519")],
        Output::Null,
    );
    assert!(refused.unwrap_err().is_refusal());
}

#[test]
fn a_running_port_is_not_touched_and_closes_softly() {
    let Some((db, install)) = setup() else { return };
    let port = Port::new(&db, "port", &install);
    let script = install.join("run.sh");
    std::fs::write(
        &script,
        "#!/bin/bash\ntrap 'echo saved > save; exit 0' TERM\ntouch up\nwhile :; do sleep 0.1; done\n",
    )
    .unwrap();
    let bash = Path::new("/usr/bin/bash");
    let start = command(bash, &[script.to_str().unwrap()]);
    let running = port.start(start, &install, &[], Output::Null).unwrap();
    while !install.join("up").exists() {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(port.quiet().is_err(), "the launcher must not write now");
    running.terminate(vec![install.clone()], Duration::from_secs(10));
    assert!(running.wait_timeout(Duration::from_secs(5)).is_some());
    assert_eq!(std::fs::read(install.join("save")).unwrap(), b"saved\n");
    assert!(port.quiet().is_ok());
}

#[test]
fn a_release_that_unpacks_itself() {
    let Some((db, install)) = setup() else { return };
    let staging = install.with_file_name("port.partial");
    std::fs::create_dir_all(&staging).unwrap();
    let archive = std::env::temp_dir().join("hydra-live-release.AppImage");
    std::fs::copy(install.join("canary"), &archive).unwrap();
    Port::unpack(&db, "port", &archive, &staging, Duration::from_secs(20)).unwrap();
    let report = report(&staging);
    assert!(report["args"].to_string().contains("--appimage-extract"));
    let found = violations(&report, Policy::Game);
    assert!(found.is_empty(), "{found:?}");
}
