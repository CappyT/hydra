//! Whether the launcher can write in a folder that the user chose.

use std::path::Path;

/// Makes a file with a new name. A fixed name could be a link that a game left
/// there, and a write through it would empty a file of the user.
pub fn can_write(folder: &Path) -> bool {
    let time = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    let name = format!(
        ".hydra-write-test-{}-{}",
        std::process::id(),
        time.as_nanos()
    );
    let file = folder.join(name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).open(&file).is_ok() && std::fs::remove_file(&file).is_ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_probe_leaves_nothing() {
        let dir = std::env::temp_dir().join(format!("hydra-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(super::can_write(&dir));
        assert_eq!(dir.read_dir().unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
        assert!(!super::can_write(&dir));
    }
}
