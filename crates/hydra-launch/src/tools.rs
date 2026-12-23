//! The optional Linux gaming tools Hydra can wrap a launch with, and
//! winetricks.

use std::process::Stdio;

use hydra_core::process::{Tool, host_tool};

fn succeeds(tool: Tool, args: &[&str]) -> bool {
    let run = |mut tool: hydra_core::process::Trusted| {
        tool.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    };
    host_tool(tool)
        .and_then(run)
        .is_ok_and(|status| status.success())
}

/// Whether GameMode works: gamemoderun is installed, both libgamemode libraries
/// are in the linker cache, and a trial run succeeds.
pub fn gamemode_available() -> bool {
    let cache = host_tool(Tool::Ldconfig)
        .and_then(|mut tool| {
            tool.arg("-p")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
        })
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    ["libgamemode.so", "libgamemodeauto.so"]
        .iter()
        .all(|library| cache.contains(library))
        && succeeds(Tool::GameMode, &["/bin/sh", "-c", "exit 0"])
}

/// Whether `mangohud --version` runs.
pub fn mangohud_available() -> bool {
    succeeds(Tool::MangoHud, &["--version"])
}

/// Whether winetricks is installed. It runs only in the sandbox.
pub fn winetricks_available() -> bool {
    hydra_sandbox::trusted_bin::resolve("winetricks").is_some()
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
            files: Vec::new(),
            output: hydra_sandbox::launch::Output::Null,
        })
        .map(drop)
        .map_err(|error| format!("Failed to launch winetricks: {error}"))
}
