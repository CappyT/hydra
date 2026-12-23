//! The optional Linux gaming tools Hydra can wrap a launch with, and
//! winetricks.

use std::process::Stdio;

fn succeeds(program: &str, args: &[&str]) -> bool {
    hydra_core::process::command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether GameMode works: gamemoderun on PATH, both libgamemode libraries in
/// the linker cache, and a trial run that succeeds.
pub fn gamemode_available() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    if !succeeds("/bin/sh", &["-c", "command -v gamemoderun"]) {
        return false;
    }
    let has_libraries = ["/usr/sbin/ldconfig", "/sbin/ldconfig", "ldconfig"]
        .iter()
        .any(|ldconfig| {
            hydra_core::process::command(ldconfig)
                .arg("-p")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .is_ok_and(|o| {
                    let text = String::from_utf8_lossy(&o.stdout);
                    o.status.success()
                        && text.contains("libgamemode.so")
                        && text.contains("libgamemodeauto.so")
                })
        });
    has_libraries && succeeds("gamemoderun", &["/bin/sh", "-c", "exit 0"])
}

/// Whether `mangohud --version` runs (Linux).
pub fn mangohud_available() -> bool {
    cfg!(target_os = "linux") && succeeds("mangohud", &["--version"])
}

/// Whether `winetricks --version` runs (Linux).
pub fn winetricks_available() -> bool {
    cfg!(target_os = "linux") && succeeds("winetricks", &["--version"])
}

/// Winetricks' own window on the game's prefix, in the sandbox of the game: the
/// prefix holds the programs of the game, and winetricks runs some of them.
#[cfg(target_os = "linux")]
pub fn open_winetricks(
    contained: &crate::contain::Contained,
    prefix: &std::path::Path,
) -> Result<(), String> {
    let mut contained = contained.clone();
    contained.game_dir = prefix.to_path_buf();
    let variables = [(
        "WINEPREFIX".to_string(),
        prefix.to_string_lossy().into_owned(),
    )];
    contained
        .start(crate::contain::Run {
            command: crate::args::LaunchCommand {
                command: "winetricks".into(),
                args: Vec::new(),
                env: variables.into(),
            },
            working_dir: prefix.to_path_buf(),
            prefix: Some(prefix.to_path_buf()),
            read_only: Vec::new(),
            output: hydra_sandbox::launch::Output::Null,
        })
        .map(drop)
        .map_err(|error| format!("Failed to launch winetricks: {error}"))
}
