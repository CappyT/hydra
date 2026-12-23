//! The restore of a backup. The metadata names the files in the backup. It never
//! chooses the folder that is written.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use hydra_sandbox::hostile_fs::Root;
use rustix::fs::{self as rfs, Mode, OFlags, ResolveFlags};
use serde_yaml_ng::{Mapping, Value};

use crate::artifact::Artifact;
use crate::error::{Error, Result};

const MAX_MAPPING: u64 = 64 << 20;

/// How a path of the device that made the backup becomes a path here.
#[derive(Debug)]
pub(crate) enum Rule<'a> {
    Wine {
        old_home: &'a str,
        old_prefix: &'a str,
        home: &'a str,
    },
    Native {
        old_home: &'a str,
    },
    Classic {
        old_home: &'a str,
        home: &'a str,
        folders: &'a [&'a str],
    },
}

/// One file: `source` in the backup, `target` below the save folder `folder`.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(crate) struct Move {
    pub source: String,
    pub folder: usize,
    pub target: String,
}

fn normalized(path: &str) -> Result<String> {
    if path.contains('\0') {
        return Err(Error::refused("Invalid backup path"));
    }
    let path = path.replace('\\', "/");
    if path.split('/').any(|part| part == ".." || part == ".") {
        return Err(Error::refused("Backup path traversal refused"));
    }
    Ok(path.trim_end_matches('/').to_string())
}

/// The part of `file` below `root`. An empty `root` holds nothing.
fn below<'a>(file: &'a str, root: &str) -> Option<&'a str> {
    file.strip_prefix(root)
        .filter(|_| !root.is_empty())?
        .strip_prefix('/')
}

fn relative(path: &str) -> Result<&str> {
    let valid = path
        .split('/')
        .all(|part| !matches!(part, "" | "." | "..") && !part.contains(':'));
    match valid {
        true => Ok(path),
        false => Err(Error::refused("Invalid relative backup path")),
    }
}

/// The part after `C:/`.
fn on_drive_c(path: &str) -> Option<&str> {
    let (drive, rest) = path.split_at_checked(3)?;
    drive.eq_ignore_ascii_case("c:/").then_some(rest)
}

fn mapping(value: Option<&Value>) -> Result<&Mapping> {
    value
        .and_then(Value::as_mapping)
        .ok_or_else(|| Error::refused("Invalid backup mapping"))
}

fn name(value: &Value) -> Result<&str> {
    value
        .as_str()
        .ok_or_else(|| Error::refused("Invalid backup path"))
}

fn is_drive(name: &str) -> bool {
    name.strip_prefix("drive-").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    })
}

impl Rule<'_> {
    fn target(&self, file: &str) -> Result<(usize, String)> {
        let (folder, target) = match self {
            Rule::Wine {
                old_home,
                old_prefix,
                home,
            } => {
                let in_prefix = below(file, &normalized(old_prefix)?);
                let windows = match in_prefix.and_then(|path| path.strip_prefix("drive_c/")) {
                    Some(path) => format!("C:/{path}"),
                    None => file.to_string(),
                };
                let target = if let Some(rest) = below(&windows, &normalized(old_home)?) {
                    let home = normalized(home)?;
                    let home = on_drive_c(&home)
                        .ok_or_else(|| Error::refused("Invalid Wine user home"))?;
                    format!("drive_c/{home}/{rest}")
                } else if let Some(rest) = on_drive_c(&windows) {
                    format!("drive_c/{rest}")
                } else {
                    in_prefix
                        .ok_or_else(|| {
                            Error::refused("Backup destination is outside the game prefix")
                        })?
                        .to_string()
                };
                (0, target)
            }
            Rule::Native { old_home } => {
                let rest = below(file, &normalized(old_home)?).ok_or_else(|| {
                    Error::refused("Native backup destination is outside the game home")
                })?;
                (0, rest.to_string())
            }
            Rule::Classic {
                old_home,
                home,
                folders,
            } => {
                let path = match below(file, &normalized(old_home)?) {
                    Some(rest) => format!("{home}/{rest}"),
                    None => file.to_string(),
                };
                folders
                    .iter()
                    .enumerate()
                    .find_map(|(index, folder)| Some((index, below(&path, folder)?.to_string())))
                    .ok_or_else(|| {
                        Error::refused("Backup destination is outside the save folders")
                    })?
            }
        };
        relative(&target)?;
        Ok((folder, target))
    }
}

/// Reads the `mapping.yaml` of ludusavi.
pub(crate) fn plan(manifest: &Value, rule: &Rule) -> Result<Vec<Move>> {
    let mut drives = Vec::new();
    for (drive, root) in mapping(manifest.get("drives"))? {
        let drive = name(drive)?;
        if !is_drive(drive) {
            return Err(Error::refused("Invalid backup drive"));
        }
        drives.push((drive, normalized(name(root)?)?));
    }
    drives.sort_by_key(|(_, root)| std::cmp::Reverse(root.len()));

    let backup = match manifest.get("backups").and_then(Value::as_sequence) {
        Some(backups) if backups.len() == 1 => mapping(backups.first())?,
        _ => return Err(Error::refused("Expected one full backup")),
    };
    if backup.get("name").is_some_and(|name| name != ".") {
        return Err(Error::refused("Unsupported incremental backup"));
    }
    let children = backup.get("children").and_then(Value::as_sequence);
    if children.is_some_and(|children| !children.is_empty()) {
        return Err(Error::refused(
            "Incremental backups require a full snapshot",
        ));
    }

    let mut targets = HashSet::new();
    let mut moves = Vec::new();
    for file in mapping(backup.get("files"))?.keys() {
        let file = normalized(name(file)?)?;
        let source = drives
            .iter()
            .find_map(|(drive, root)| {
                let rest = match root.is_empty() {
                    true => file.strip_prefix('/')?,
                    false => below(&file, root)?,
                };
                Some(format!("{drive}/{rest}"))
            })
            .ok_or_else(|| Error::refused("Backup file does not belong to a declared drive"))?;
        relative(&source)?;
        let (folder, target) = rule.target(&file)?;
        if !targets.insert((folder, target.clone())) {
            return Err(Error::refused("Duplicate backup destination"));
        }
        moves.push(Move {
            source,
            folder,
            target,
        });
    }
    Ok(moves)
}

/// `hostile_fs` replaces one file at a time. A restore must not replace a save
/// before every new file is on the disk, so it needs this second step.
fn rename(folder: &Path, dir: &Path, from: &str, to: &Path) -> io::Result<()> {
    let flags = OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::RDONLY;
    let root = rfs::open(folder, flags, Mode::empty())?;
    let dir = match dir.as_os_str().is_empty() {
        true => Path::new("."),
        false => dir,
    };
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS;
    let dir = loop {
        // EAGAIN: a rename happened during the walk
        match rfs::openat2(&root, dir, flags, Mode::empty(), resolve) {
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
            result => break result?,
        }
    };
    rfs::renameat(&dir, from, &dir, to)?;
    Ok(rfs::fsync(&dir)?)
}

/// Copies the files into the save folders. An error before the last step leaves
/// every save as it was. A link, a pipe or a folder in the place of a file stops
/// the restore, and so does a link out of the save folder on the way.
pub(crate) fn write(source: &Root, folders: &[PathBuf], moves: &[Move]) -> Result<()> {
    let roots = folders
        .iter()
        .map(|folder| Root::open(folder))
        .collect::<io::Result<Vec<_>>>()?;
    let files: Vec<_> = moves
        .iter()
        .map(|item| {
            let path = Path::new(&item.target);
            let dir = path.parent().unwrap_or(Path::new(""));
            let name = Path::new(path.file_name().unwrap_or_default());
            let temporary = format!(".hydra-restore-{}", Artifact::new_id());
            (item, dir, name, temporary)
        })
        .collect();
    for (item, dir, name, _) in &files {
        source.file(Path::new(&item.source))?;
        match roots[item.folder].create_dir(dir)?.file(name) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(Error::refused(format!(
                    "Safe backup restore refused: {}: {error}",
                    item.target
                )));
            }
            _ => {}
        }
    }

    let copy_and_replace = || -> io::Result<()> {
        for (item, dir, _, temporary) in &files {
            let mut input = source.file(Path::new(&item.source))?;
            let dir = roots[item.folder].dir(dir)?;
            dir.replace(Path::new(temporary), 0o600, |file| {
                io::copy(&mut input, file).map(drop)
            })?;
        }
        for (item, dir, name, temporary) in &files {
            rename(&folders[item.folder], dir, temporary, name)?;
        }
        Ok(())
    };
    let result = copy_and_replace();
    if result.is_err() {
        for (item, dir, _, temporary) in &files {
            let _ = roots[item.folder].remove(&dir.join(temporary));
        }
    }
    Ok(result?)
}

/// Restores the extracted backup in `source`, the folder with `mapping.yaml`.
pub(crate) fn restore(source: &Root, rule: &Rule, folders: &[PathBuf]) -> Result<()> {
    let mapping = source.read(Path::new("mapping.yaml"), MAX_MAPPING)?;
    let mapping: Value = serde_yaml_ng::from_slice(&mapping)
        .map_err(|error| Error::refused(format!("Invalid backup mapping: {error}")))?;
    write(source, folders, &plan(&mapping, rule)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir;
    use std::fs;
    use std::os::unix::fs::symlink;

    const WINE: Rule = Rule::Wine {
        old_home: "C:/users/old",
        old_prefix: "/old/prefix",
        home: "C:/users/new",
    };
    const NATIVE: Rule = Rule::Native {
        old_home: "/home/old",
    };

    fn planned(manifest: &str, rule: &Rule) -> Result<Vec<Move>> {
        plan(&serde_yaml_ng::from_str(manifest).unwrap(), rule)
    }

    fn files(files: &[&str]) -> String {
        let files: String = files
            .iter()
            .map(|file| format!("{file:?}: {{}}, "))
            .collect();
        format!("drives: {{drive-0: \"\"}}\nbackups: [{{name: \".\", files: {{{files}}}}}]")
    }

    fn target(file: &str, rule: &Rule) -> Result<String> {
        Ok(planned(&files(&[file]), rule)?.remove(0).target)
    }

    #[test]
    fn maps_wine_saves_to_the_prefix_and_the_current_user() {
        let file = "/old/prefix/drive_c/users/old/save.dat";
        assert_eq!(
            planned(&files(&[file]), &WINE).unwrap(),
            [Move {
                source: format!("drive-0{file}"),
                folder: 0,
                target: "drive_c/users/new/save.dat".into(),
            }]
        );
        let program_data = "/old/prefix/drive_c/ProgramData/x";
        assert_eq!(
            target(program_data, &WINE).unwrap(),
            "drive_c/ProgramData/x"
        );
        assert_eq!(target("/old/prefix/drive_d/x", &WINE).unwrap(), "drive_d/x");
    }

    #[test]
    fn rejects_traversal_foreign_targets_unsafe_drives_and_incremental_backups() {
        for file in [
            "/old/prefix/../secret",
            "/host/.ssh/key",
            "/old/prefix-sibling/save.dat",
        ] {
            assert!(target(file, &WINE).is_err(), "{file}");
        }
        for manifest in [
            "drives: {../drive: \"\"}\nbackups: [{files: {}}]",
            "drives: {}\nbackups: [{name: diff, files: {}}]",
            "drives: {}\nbackups: [{files: {}, children: [{}]}]",
            "drives: {}\nbackups: []",
            "drives: {}\nbackups: [{files: {}}, {files: {}}]",
            "backups: [{files: {}}]",
            "[]",
        ] {
            assert!(planned(manifest, &WINE).is_err(), "{manifest}");
        }
    }

    #[test]
    fn maps_windows_drives_and_keeps_native_saves_in_the_home() {
        let manifest =
            "drives: {drive-C: \"C:\"}\nbackups: [{files: {\"C:/users/old/save.dat\": {}}}]";
        let moves = planned(manifest, &WINE).unwrap();
        assert_eq!(moves[0].source, "drive-C/users/old/save.dat");
        assert_eq!(moves[0].target, "drive_c/users/new/save.dat");
        assert_eq!(
            target("/home/old/.config/game/save.dat", &NATIVE).unwrap(),
            ".config/game/save.dat"
        );
        assert!(target("/etc/passwd", &NATIVE).is_err());
    }

    #[test]
    fn metadata_never_chooses_a_target_outside() {
        for home in ["", "/", "/etc", "C:/../..", "D:/x", "C:"] {
            for prefix in ["", "/", "/old", "/old/prefix/.."] {
                let rule = Rule::Wine {
                    old_home: home,
                    old_prefix: prefix,
                    home: "C:/users/new/../../..",
                };
                for file in [
                    "/etc/passwd",
                    "//etc/passwd",
                    "/old/prefix/x",
                    "C:/x",
                    "C://x",
                ] {
                    if let Ok(target) = target(file, &rule) {
                        assert!(relative(&target).is_ok(), "{file} {target}");
                    }
                }
            }
        }
        assert!(target("/x/a:b", &Rule::Native { old_home: "/x" }).is_err());
        assert!(target("/x//b", &Rule::Native { old_home: "/x" }).is_err());
        assert!(target("/x/b", &Rule::Native { old_home: "" }).is_err());
        let twice = files(&["/home/old/a", "/home/old\\a"]);
        assert!(planned(&twice, &NATIVE).is_err(), "duplicate");
    }

    #[test]
    fn a_classic_writes_only_into_its_save_folders() {
        let rule = Rule::Classic {
            old_home: "/home/old",
            home: "/home/new",
            folders: &["/home/new/.config/PCSX2/memcards", "/mnt/saves"],
        };
        let one = |file| planned(&files(&[file]), &rule).map(|mut moves| moves.remove(0));
        let card = one("/home/old/.config/PCSX2/memcards/a.ps2").unwrap();
        assert_eq!((card.folder, card.target.as_str()), (0, "a.ps2"));
        let other = one("/mnt/saves/b/c").unwrap();
        assert_eq!((other.folder, other.target.as_str()), (1, "b/c"));
        for file in [
            "/home/old/.bashrc",
            "/home/old/.config/PCSX2/memcards",
            "/home/old/.config/PCSX2/memcards-other/a",
            "/home/new/.ssh/authorized_keys",
            "/mnt/saves/../x",
            "/etc/passwd",
        ] {
            assert!(one(file).is_err(), "{file}");
        }
    }

    fn item(source: &str, target: &str) -> Move {
        Move {
            source: source.into(),
            folder: 0,
            target: target.into(),
        }
    }

    #[test]
    fn refuses_links_in_both_trees_before_it_replaces_a_save() {
        let dir = test_dir("restore");
        let (source, target, outside) =
            (dir.join("source"), dir.join("target"), dir.join("outside"));
        for folder in [&source, &target, &outside] {
            fs::create_dir(folder).unwrap();
        }
        fs::write(source.join("save"), "new").unwrap();
        fs::write(target.join("existing"), "keep").unwrap();
        fs::write(outside.join("secret"), "secret").unwrap();
        symlink(&outside, target.join("escape")).unwrap();
        symlink(outside.join("secret"), source.join("bad-source")).unwrap();
        symlink(outside.join("secret"), target.join("bad-leaf")).unwrap();
        fs::create_dir(target.join("folder")).unwrap();
        let folders = [target.clone()];
        let run = |moves: &[Move]| write(&Root::open(&source).unwrap(), &folders, moves);
        let read = |path: PathBuf| fs::read_to_string(path).unwrap();

        for bad in [
            item("save", "escape/secret"),
            item("save", "escape/new"),
            item("bad-source", "existing"),
            item("missing", "existing"),
            item("save", "bad-leaf"),
            item("save", "folder"),
        ] {
            assert!(run(&[item("save", "existing"), bad]).is_err());
            assert_eq!(read(target.join("existing")), "keep");
        }
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&target).unwrap().count(), 4, "no leftover");

        fs::hard_link(outside.join("secret"), target.join("hardlink")).unwrap();
        run(&[
            item("save", "hardlink"),
            item("save", "existing"),
            item("save", "new-directory/deep/save"),
        ])
        .unwrap();
        assert_eq!(read(outside.join("secret")), "secret");
        for file in ["hardlink", "existing", "new-directory/deep/save"] {
            assert_eq!(read(target.join(file)), "new", "{file}");
        }
        assert_eq!(fs::read_dir(&target).unwrap().count(), 6, "no leftover");
    }
}
