//! Environment of a sandboxed launch: an allowlist, because the variables that
//! a game needs are known and the secrets that a user exports are not. The game
//! can read its whole environment.

use std::ffi::{OsStr, OsString};

use crate::error::{Result, SandboxError};

const ALLOWED: [&str; 16] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "TERM",
    "LANG",
    "PWD",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    // pressure-vessel needs it; the socket in the sandbox is a dead placeholder
    "DBUS_SESSION_BUS_ADDRESS",
];

/// Families of display, audio, driver, Wine and toolkit variables.
const ALLOWED_PREFIXES: [&str; 35] = [
    "LC_",
    "WINE",
    "PROTON",
    "STEAM",
    "UMU",
    "DXVK",
    "VKD3D",
    "MANGOHUD",
    "GAMESCOPE",
    "GAMEID",
    "SDL_",
    "PULSE",
    "PIPEWIRE",
    "VK_",
    "VULKAN",
    "MESA",
    "DRI",
    "LIBGL",
    "__GL_",
    "__NV_",
    "__VK_",
    "NV_",
    "NVIDIA",
    "RADV",
    "AMD_",
    "ACO_",
    "GALLIUM",
    "WAYLAND",
    "GDK_",
    "QT_",
    "FREETYPE",
    "FONTCONFIG",
    "ENABLE_",
    "DISABLE_",
    "HYDRA_UMU_",
];

pub fn is_allowed(name: &str) -> bool {
    ALLOWED.contains(&name)
        || ALLOWED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// Keeps the allowlisted variables of `base`.
pub fn filter(base: impl IntoIterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    base.into_iter()
        .filter(|(name, _)| name.to_str().is_some_and(is_allowed))
        .collect()
}

fn is_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Puts the variables of the launch options in front of the command, as
/// `/usr/bin/env NAME=VALUE... <command>`. bwrap, the network wrapper and pasta
/// inherit the environment of the spawn, so an `LD_PRELOAD` of a game must
/// reach only the last program, after the capabilities are gone.
pub fn into_payload(
    variables: &[(String, String)],
    command: &OsStr,
    args: &[OsString],
) -> Result<Vec<OsString>> {
    let mut payload = Vec::with_capacity(args.len() + variables.len() + 6);
    if !variables.is_empty() {
        payload.push("/usr/bin/env".into());
        for (name, value) in variables {
            if !is_name(name) {
                return Err(SandboxError::refused(format!(
                    "Invalid launch environment variable name: {name:?}"
                )));
            }
            payload.push(format!("{name}={value}").into());
        }
        // env(1) reads a command with "=" as one more variable
        if command.as_encoded_bytes().contains(&b'=') {
            payload.extend(["/usr/bin/nice", "-n", "0", "--"].map(OsString::from));
        }
    }
    payload.push(command.into());
    payload.extend(args.iter().cloned());
    Ok(payload)
}
