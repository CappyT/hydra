//! Device nodes that a game may get. udev decides what a node is.

use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

fn flags(properties: &str) -> impl Iterator<Item = &str> {
    properties
        .lines()
        .map(|line| line.strip_prefix("E:").unwrap_or(line).trim())
}

/// A controller only. A composite node that is also a keyboard or a mouse
/// would let a game read what the user types.
pub fn is_controller(properties: &str) -> bool {
    let has = |flag: &str| flags(properties).any(|line| line == flag);
    has("ID_INPUT_JOYSTICK=1") && !has("ID_INPUT_KEYBOARD=1") && !has("ID_INPUT_MOUSE=1")
}

/// A video node that can capture. Metadata nodes do not have the flag.
pub fn is_camera(properties: &str) -> bool {
    flags(properties)
        .any(|line| line.starts_with("ID_V4L_CAPABILITIES=") && line.contains(":capture:"))
}

fn udev_properties(node: &Path) -> Option<String> {
    let meta = fs::metadata(node).ok()?;
    if !meta.file_type().is_char_device() {
        return None;
    }
    let (major, minor) = (
        rustix::fs::major(meta.rdev()),
        rustix::fs::minor(meta.rdev()),
    );
    fs::read_to_string(format!("/run/udev/data/c{major}:{minor}")).ok()
}

fn nodes(dir: &str, prefixes: &[&str], accept: fn(&str) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                prefixes.iter().any(|prefix| {
                    name.strip_prefix(prefix).is_some_and(|number| {
                        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                    })
                })
            })
        })
        .map(|entry| entry.path())
        .filter(|path| udev_properties(path).is_some_and(|text| accept(&text)))
        .collect();
    found.sort();
    found
}

pub fn controllers() -> Vec<PathBuf> {
    let mut found = nodes("/dev/input", &["event", "js"], is_controller);
    found.extend(nodes("/dev", &["hidraw"], is_controller));
    found
}

pub fn cameras() -> Vec<PathBuf> {
    nodes("/dev", &["video"], is_camera)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pure_controllers_pass() {
        assert!(is_controller("E:ID_INPUT=1\nE:ID_INPUT_JOYSTICK=1\n"));
        for other in ["E:ID_INPUT_KEYBOARD=1", "E:ID_INPUT_MOUSE=1"] {
            assert!(!is_controller(&format!("E:ID_INPUT_JOYSTICK=1\n{other}\n")));
        }
        assert!(!is_controller("E:ID_INPUT=1\nE:ID_INPUT_JOYSTICK=10\n"));
        assert!(!is_controller(""));
    }

    #[test]
    fn only_capture_nodes_are_cameras() {
        assert!(is_camera("E:ID_V4L_CAPABILITIES=:capture:\n"));
        assert!(!is_camera("E:ID_V4L_CAPABILITIES=:\n"));
        assert!(!is_camera("E:ID_V4L_PRODUCT=:capture:\n"));
    }
}
