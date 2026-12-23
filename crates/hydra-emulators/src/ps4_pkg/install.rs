//! A PKG written into a game folder.
//!
//! - A game PKG goes to `<the PKG's folder>/<TITLE ID>`: extracted next to
//!   it (`.<name>.hydra-install`) and renamed in at the end, so an existing
//!   folder is never left half overwritten. A folder that already has this
//!   game is kept; a folder with anything else is never replaced.
//! - An update PKG must fit the game folder (a game there, the same TITLE
//!   ID, a newer APP_VER). It is extracted next to it
//!   (`.<name>.hydra-update`) and moved over it, the version file last, so a
//!   cancel or a failure leaves the game as it was and stopping halfway
//!   still reads as the old version.
//! - Up to 4 worker threads split the files (one fewer than the CPUs);
//!   decrypting is CPU bound. The first worker checks the free space against
//!   the whole PKG. Workers stop at their next block when one fails or the
//!   install is cancelled, closing their files, and the install waits for
//!   all of them.
//! - Installs run one at a time: a download finishing while an update is
//!   applied could otherwise write the same folder.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::extract::{self, Shard};
use super::info::{Error, ErrorCode, Info, Kind, read_info};
use super::keys;

/// Workers that split the files of a PKG: on the Crash Team Racing PKG
/// (14 GB) 4 workers took 96 s against 247 s for one.
const MAX_EXTRACTION_WORKERS: usize = 4;
/// The workers' progress, at most this often.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// An install's cancel signal: cancel stops its workers at their next
/// block.
#[derive(Clone, Default, Debug)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Cancel {
        Cancel::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// The same token (a clone of it).
    pub(crate) fn same_as(&self, other: &Cancel) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub struct InstallOptions<'a> {
    pub pkg_path: &'a Path,
    /// The game folder an update goes to (else the folder beside the PKG).
    pub game_directory: Option<&'a Path>,
    /// 0..1 over the whole PKG.
    pub on_progress: &'a (dyn Fn(f64) + Sync),
    pub cancel: &'a Cancel,
    /// Only for PKGs Hydra downloaded; a PKG the user picked is kept.
    pub delete_pkg: bool,
}

#[derive(Clone, Debug)]
pub struct InstallResult {
    pub info: Info,
    pub game_directory: PathBuf,
}

const PARAM_SFO: [&str; 2] = ["sce_sys", "param.sfo"];

fn param_sfo(directory: &Path) -> PathBuf {
    directory.join(PARAM_SFO[0]).join(PARAM_SFO[1])
}

fn has_game_files(directory: &Path) -> bool {
    directory.join("eboot.bin").exists() && directory.join("sce_sys").exists()
}

pub fn is_pkg_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pkg"))
}

/// "01.09" and "0109" both read as 109.
fn version_number(version: Option<&str>) -> Option<u64> {
    let digits: String = version?.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    // a huge version is a huge number, never an error
    Some(digits.parse().unwrap_or(u64::MAX))
}

/// A value of the folder's `sce_sys/param.sfo` (normalized like
/// `param_sfo::value`).
pub fn read_folder_param(directory: &Path, key: &str) -> Option<String> {
    crate::param_sfo::read_value(&param_sfo(directory), key)
}

/// `CUSA-00552` and `CUSA00552` are the same game.
pub(crate) fn same_title_id(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| {
        // only letters, digits and `_`
        let squashed: String = a
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        squashed.to_uppercase() == b.to_uppercase()
    })
}

/// An error when the update PKG does not fit the extracted game folder.
pub fn assert_update_fits(info: &Info, game_directory: &Path) -> Result<(), Error> {
    if !has_game_files(game_directory) {
        return Err(Error::new(
            ErrorCode::MissingBaseGame,
            format!("No extracted game for update {}", info.title_id),
        ));
    }
    let folder_title = read_folder_param(game_directory, "TITLE_ID");
    if let Some(folder) = folder_title.as_deref()
        && !same_title_id(Some(folder), &info.title_id)
    {
        return Err(Error::new(
            ErrorCode::OtherGame,
            format!("Update {} is for another game than {folder}", info.title_id),
        ));
    }
    let installed = version_number(read_folder_param(game_directory, "APP_VER").as_deref());
    let update = version_number(info.app_version.as_deref());
    if let (Some(installed), Some(update)) = (installed, update)
        && update <= installed
    {
        return Err(Error::new(
            ErrorCode::NotNewer,
            format!(
                "Update {} is not newer than the installed game",
                info.app_version.as_deref().unwrap_or_default()
            ),
        ));
    }
    Ok(())
}

fn worker_count() -> usize {
    let parallelism = std::thread::available_parallelism().map_or(1, |n| n.get());
    parallelism
        .saturating_sub(1)
        .clamp(1, MAX_EXTRACTION_WORKERS)
}

/// The closest folder that exists, for the space check.
fn find_existing_path(target: &Path) -> Option<&Path> {
    let mut current = target;
    while !current.exists() {
        current = current.parent()?;
    }
    Some(current)
}

fn has_free_space(target: &Path, bytes: u64) -> bool {
    let Some(existing) = find_existing_path(target) else {
        return true;
    };
    fs2::available_space(existing).map_or(true, |free| free >= bytes)
}

/// The PKG's files into `output`, split between the workers.
fn run_workers(
    pkg_path: &Path,
    output: &Path,
    on_progress: &(dyn Fn(f64) + Sync),
    cancel: &Cancel,
) -> Result<(), Error> {
    let keys = keys::get()?;
    if cancel.is_cancelled() {
        return Err(Error::cancelled());
    }
    let count = worker_count();
    let written: Vec<AtomicU64> = (0..count).map(|_| AtomicU64::new(0)).collect();
    let pkg_bytes = AtomicU64::new(0);
    // Workers stop themselves at the next block when this is set, closing
    // their files.
    let stop = AtomicBool::new(false);
    let first_error: Mutex<Option<Error>> = Mutex::new(None);
    let report = |progress: f64| on_progress(progress.min(1.0));
    // HYDRA_DEV_PS4_PKG_DELAY_MS: a pause after every block written, so a
    // small fixture PKG extracts slowly enough to watch (test runs only)
    let dev_delay = std::env::var("HYDRA_DEV_PS4_PKG_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map(Duration::from_millis);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..count)
            .map(|index| {
                let (keys, written, pkg_bytes, stop, first_error) =
                    (&keys, &written, &pkg_bytes, &stop, &first_error);
                std::thread::Builder::new()
                    .name(format!("ps4-pkg-worker-{index}"))
                    .spawn_scoped(scope, move || {
                        let mut checked_space = false;
                        let mut last_report: Option<Instant> = None;
                        let result = extract::extract(extract::Options {
                            pkg_path,
                            output_directory: output,
                            keys,
                            shard: Shard { index, count },
                            on_progress: &mut |p| {
                                if let Some(delay) = dev_delay {
                                    std::thread::sleep(delay);
                                }
                                if stop.load(Ordering::SeqCst) || cancel.is_cancelled() {
                                    return Err(Error::cancelled());
                                }
                                if !checked_space {
                                    checked_space = true;
                                    // Only the first worker checks, against the whole PKG.
                                    if index == 0 && !has_free_space(output, p.pkg_bytes) {
                                        return Err(Error::new(
                                            ErrorCode::NoSpace,
                                            "Not enough disk space",
                                        ));
                                    }
                                }
                                let now = Instant::now();
                                if p.written_bytes < p.total_bytes
                                    && last_report.is_some_and(|at| now - at < PROGRESS_INTERVAL)
                                {
                                    return Ok(());
                                }
                                last_report = Some(now);
                                written[index].store(p.written_bytes, Ordering::SeqCst);
                                pkg_bytes.store(p.pkg_bytes, Ordering::SeqCst);
                                if p.pkg_bytes > 0 {
                                    let sum: u64 =
                                        written.iter().map(|w| w.load(Ordering::SeqCst)).sum();
                                    report(sum as f64 / p.pkg_bytes as f64);
                                }
                                Ok(())
                            },
                        });
                        if let Err(error) = result {
                            let mut first = first_error.lock().unwrap_or_else(|e| e.into_inner());
                            if first.is_none() {
                                *first = Some(error);
                            }
                            stop.store(true, Ordering::SeqCst);
                        }
                    })
            })
            .collect();
        for handle in handles {
            match handle {
                Ok(handle) => {
                    if handle.join().is_err() {
                        let mut first = first_error.lock().unwrap_or_else(|e| e.into_inner());
                        first.get_or_insert_with(|| Error::failed("PKG worker stopped early"));
                        stop.store(true, Ordering::SeqCst);
                    }
                }
                Err(error) => {
                    let mut first = first_error.lock().unwrap_or_else(|e| e.into_inner());
                    first.get_or_insert_with(|| {
                        Error::failed(format!("PKG worker could not start: {error}"))
                    });
                    stop.store(true, Ordering::SeqCst);
                }
            }
        }
    });
    match first_error.into_inner().unwrap_or_else(|e| e.into_inner()) {
        Some(error) => {
            if error.code == ErrorCode::BadKeys {
                keys::forget();
            }
            Err(error)
        }
        None => Ok(()),
    }
}

/// What an update moved into the game folder, so a failed one can be undone.
#[derive(Default)]
struct Moved {
    /// Each file moved in, with where the file it replaced was put aside.
    files: Vec<(PathBuf, Option<PathBuf>)>,
    /// The folders it created, outermost first.
    folders: Vec<PathBuf>,
}

impl Moved {
    /// Puts every replaced file back and removes what the update added, last
    /// move first. False when something could not be restored.
    fn undo(self) -> bool {
        let mut restored = true;
        for (to, replaced) in self.files.into_iter().rev() {
            restored &= match replaced {
                Some(backup) => std::fs::rename(&backup, &to).is_ok(),
                None => std::fs::remove_file(&to).is_ok(),
            };
        }
        for folder in self.folders.into_iter().rev() {
            let _ = std::fs::remove_dir(&folder);
        }
        restored
    }
}

/// `from` over `to`; a file already at `to` is first moved to `backup`.
fn replace_file(from: &Path, to: &Path, backup: &Path, moved: &mut Moved) -> Result<(), Error> {
    let replaced = match std::fs::symlink_metadata(to) {
        Ok(_) => {
            if let Some(parent) = backup.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::rename(to, backup)?;
            Some(backup.to_path_buf())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if let Err(error) = std::fs::rename(from, to) {
        if let Some(backup) = &replaced {
            let _ = std::fs::rename(backup, to);
        }
        return Err(error.into());
    }
    moved.files.push((to.to_path_buf(), replaced));
    Ok(())
}

/// Every file of `source` over `target`, replacing what is there, except
/// `last`. Each replaced file is kept under `backup` (the same relative
/// path) and every move is recorded in `moved`, so a failure part way can
/// restore the game as it was.
fn move_into(
    source: &Path,
    target: &Path,
    last: &Path,
    backup: &Path,
    moved: &mut Moved,
) -> Result<(), Error> {
    if !target.exists() {
        std::fs::create_dir(target)?;
        moved.folders.push(target.to_path_buf());
    }
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        if from == last {
            continue;
        }
        let aside = backup.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            move_into(&from, &to, last, &aside, moved)?;
        } else {
            replace_file(&from, &to, &aside, moved)?;
        }
    }
    Ok(())
}

/// Removes a file or a folder with everything in it; a missing path is
/// fine.
fn remove_all(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            let _ = std::fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(path);
        }
        Err(_) => {}
    }
}

/// `.<name>.<suffix>` next to `directory`.
fn staging_beside(directory: &Path, suffix: &str) -> PathBuf {
    let name = directory
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    directory
        .parent()
        .unwrap_or(Path::new(""))
        .join(format!(".{name}.{suffix}"))
}

fn install_update(
    pkg_path: &Path,
    game_directory: &Path,
    on_progress: &(dyn Fn(f64) + Sync),
    cancel: &Cancel,
) -> Result<(), Error> {
    let staging = staging_beside(game_directory, "hydra-update");
    remove_all(&staging);
    std::fs::create_dir(&staging)?;
    // A backup left by an update that couldn't be undone holds the game's
    // old files: never reuse or remove it.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let backup = staging_beside(game_directory, &format!("hydra-update-backup-{stamp}"));
    // new, so that no old file moves through a link that a game left
    if let Err(error) = std::fs::create_dir(&backup) {
        remove_all(&staging);
        return Err(error.into());
    }
    let mut moved = Moved::default();
    let result = (|| {
        run_workers(pkg_path, &staging, on_progress, cancel)?;
        let staged_param = param_sfo(&staging);
        move_into(&staging, game_directory, &staged_param, &backup, &mut moved)?;
        if staged_param.exists() {
            replace_file(
                &staged_param,
                &param_sfo(game_directory),
                &param_sfo(&backup),
                &mut moved,
            )?;
        }
        Ok(())
    })();
    if result.is_ok() || moved.undo() {
        remove_all(&backup);
    } else {
        log::error!(
            "[ps4-pkg] A failed update could not restore every file it replaced in {}; the old files are in {}",
            game_directory.display(),
            backup.display()
        );
    }
    remove_all(&staging);
    result
}

fn has_title(directory: &Path, title_id: &str) -> bool {
    has_game_files(directory)
        && same_title_id(
            read_folder_param(directory, "TITLE_ID").as_deref(),
            title_id,
        )
}

fn install_game(
    pkg_path: &Path,
    info: &Info,
    target: &Path,
    on_progress: &(dyn Fn(f64) + Sync),
    cancel: &Cancel,
) -> Result<(), Error> {
    if has_title(target, &info.title_id) {
        return Ok(());
    }
    if target.exists() {
        return Err(Error::failed(format!(
            "{} already exists and is not {}",
            target.display(),
            info.title_id
        )));
    }
    let staging = staging_beside(target, "hydra-install");
    remove_all(&staging);
    std::fs::create_dir(&staging)?;
    let result = run_workers(pkg_path, &staging, on_progress, cancel)
        .and_then(|()| std::fs::rename(&staging, target).map_err(Error::from));
    remove_all(&staging);
    result
}

/// Two PKGs written at once could land in the same game folder, so installs
/// run one at a time.
static INSTALL_QUEUE: Mutex<()> = Mutex::new(());

/// Blocks until this install ran (after the ones before it).
pub fn install(options: InstallOptions<'_>) -> Result<InstallResult, Error> {
    let _turn = INSTALL_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    install_now(options)
}

fn install_now(options: InstallOptions<'_>) -> Result<InstallResult, Error> {
    let InstallOptions {
        pkg_path,
        game_directory,
        on_progress,
        cancel,
        delete_pkg,
    } = options;
    let info = read_info(pkg_path)?;
    if info.is_delta_patch {
        return Err(Error::unsupported("Delta updates are not supported"));
    }
    let beside_pkg = pkg_path
        .parent()
        .unwrap_or(Path::new(""))
        .join(&info.title_id);
    // the folder can be one that a sandboxed game wrote
    #[cfg(target_os = "linux")]
    let _held = {
        let target = game_directory.unwrap_or(&beside_pkg);
        let enter = |path| hydra_sandbox::grants::enter(path).map_err(Error::failed);
        let held = (enter(pkg_path)?, enter(target)?);
        // a dump of the user can have the same title id: it stays the user's
        if target == beside_pkg && !target.exists() {
            hydra_sandbox::grants::claim(target).map_err(Error::failed)?;
        }
        hydra_sandbox::links::sanitize(target)?;
        held
    };
    let target = match info.kind {
        Kind::Game => {
            install_game(pkg_path, &info, &beside_pkg, on_progress, cancel)?;
            beside_pkg
        }
        Kind::Patch => {
            let target = game_directory.map_or(beside_pkg, Path::to_path_buf);
            assert_update_fits(&info, &target)?;
            install_update(pkg_path, &target, on_progress, cancel)?;
            target
        }
        kind => {
            return Err(Error::unsupported(format!(
                "PKG of kind {} is not supported",
                kind.as_str()
            )));
        }
    };
    if delete_pkg {
        match std::fs::remove_file(pkg_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(InstallResult {
        info,
        game_directory: target,
    })
}

#[cfg(test)]
mod planted {
    use super::*;
    use std::os::unix::fs::symlink;

    /// <title id> beside the PKG is a link that a game left in its own folder.
    #[test]
    fn a_link_beside_the_pkg_is_not_swept() {
        let Some(state) = std::env::var_os("HYDRA_USER_DATA") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("hydra-planted-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (game, user) = (dir.join("games/a"), dir.join("Documents"));
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(dir.join("disk")).unwrap();
        symlink(dir.join("disk"), user.join("my-disk")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(user.join("agent.sock")).unwrap();
        let mut header = vec![0u8; 0x2000];
        header[..4].copy_from_slice(&[0x7f, b'C', b'N', b'T']);
        header[0x40..0x64].copy_from_slice(b"EP0000-CUSA00001_00-0000000000000000");
        let pkg = game.join("update.pkg");
        std::fs::write(&pkg, header).unwrap();
        symlink(&user, game.join("CUSA00001")).unwrap();
        // the start of the game put its folder in the list
        hydra_sandbox::grants::remember(state.as_ref(), std::slice::from_ref(&game)).unwrap();
        let result = install(InstallOptions {
            pkg_path: &pkg,
            game_directory: None,
            on_progress: &|_| {},
            cancel: &Cancel::new(),
            delete_pkg: false,
        });
        assert!(result.is_err());
        let kept = (
            user.join("my-disk").is_symlink(),
            user.join("agent.sock").exists(),
        );
        assert_eq!(kept, (true, true), "the link and the socket of the user");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A PKG that `keys_file` opens, with the one file `eboot.bin`.
    fn synthetic_pkg(data: &[u8]) -> Vec<u8> {
        use aes::cipher::{BlockEncrypt, KeyInit};
        use cbc::cipher::{BlockEncryptMut, KeyIvInit};
        use hmac::Mac;
        use sha2::Digest;
        fn put(to: &mut [u8], at: usize, bytes: &[u8]) {
            to[at..at + bytes.len()].copy_from_slice(bytes);
        }
        // with the exponent 1 the RSA block is its own cipher text
        let block = |key: &[u8; 32]| {
            let mut block = vec![1u8; 256];
            (block[0], block[1]) = (0, 2);
            block[256 - 33] = 0;
            put(&mut block, 256 - 32, key);
            block
        };
        let (dk3, ekpfs) = ([5u8; 32], [6u8; 32]);
        const IMAGE: usize = 0x10000;
        const PFSC: usize = 0x20000;
        let mut pkg = vec![0u8; IMAGE + PFSC + 0x6000];
        put(&mut pkg, 0, &[0x7f, b'C', b'N', b'T']);
        put(&mut pkg, 0x10, &3u32.to_be_bytes());
        put(&mut pkg, 0x18, &0x1000u32.to_be_bytes());
        put(&mut pkg, 0x40, b"EP0000-CUSA00001_00-0000000000000000");
        put(&mut pkg, 0x410, &(IMAGE as u64).to_be_bytes());
        put(&mut pkg, 0x418, &((PFSC + 0x6000) as u64).to_be_bytes());
        // CATEGORY = gd
        let mut sfo = vec![0u8; 0x40];
        put(&mut sfo, 0, b"\0PSF");
        put(&mut sfo, 4, &0x101u32.to_le_bytes());
        put(&mut sfo, 8, &0x24u32.to_le_bytes());
        put(&mut sfo, 12, &0x30u32.to_le_bytes());
        put(&mut sfo, 16, &1u32.to_le_bytes());
        put(&mut sfo, 22, &0x204u16.to_le_bytes());
        put(&mut sfo, 24, &3u32.to_le_bytes());
        put(&mut sfo, 28, &4u32.to_le_bytes());
        put(&mut sfo, 0x24, b"CATEGORY\0");
        put(&mut sfo, 0x30, b"gd\0");
        let table = [
            (0x10u32, 0x2000u32, 1280u32),
            (0x20, 0x3000, 256),
            (0x1000, 0x4000, 0x40),
        ];
        for (n, (id, offset, size)) in table.into_iter().enumerate() {
            let at = 0x1000 + n * 32;
            put(&mut pkg, at, &id.to_be_bytes());
            put(&mut pkg, at + 16, &offset.to_be_bytes());
            put(&mut pkg, at + 20, &size.to_be_bytes());
        }
        put(&mut pkg, 0x2000 + 32 + 7 * 32 + 3 * 256, &block(&dk3));
        put(&mut pkg, 0x4000, &sfo);
        let mut hash = sha2::Sha256::new();
        hash.update(&pkg[0x1020..0x1040]);
        hash.update(dk3);
        let hash = hash.finalize();
        let mut wrapped = block(&ekpfs);
        cbc::Encryptor::<aes::Aes128>::new_from_slices(&hash[16..], &hash[..16])
            .unwrap()
            .encrypt_padded_mut::<cbc::cipher::block_padding::NoPadding>(&mut wrapped, 256)
            .unwrap();
        put(&mut pkg, 0x3000, &wrapped);
        // the image: superblock, inodes, two folders, the file
        let mut inner = vec![0u8; 0x6000];
        put(&mut inner, 0, &0x4353_4650u32.to_le_bytes());
        put(&mut inner, 0x10, &0x1000u64.to_le_bytes());
        put(&mut inner, 0x18, &0x400u64.to_le_bytes());
        put(&mut inner, 0x28, &0x5000u64.to_le_bytes());
        for n in 0..6usize {
            put(
                &mut inner,
                0x400 + n * 8,
                &((n as u64 + 1) * 0x1000).to_le_bytes(),
            );
        }
        let fs = &mut inner[0x1000..];
        put(fs, 8, &20130315u64.to_le_bytes());
        put(fs, 0x20, &0x1000u32.to_le_bytes());
        for (n, size) in [0x1000, 0x1000, data.len() as u64].into_iter().enumerate() {
            let at = 0x1000 + n * 0xa8;
            put(fs, at + 8, &size.to_le_bytes());
            put(fs, at + 0x60, &1u32.to_le_bytes());
            put(fs, at + 0x64, &(n as u32 + 2).to_le_bytes());
        }
        for (at, inode, kind, name) in [(0x2000, 1u32, 3u32, "uroot"), (0x3000, 2, 2, "eboot.bin")]
        {
            put(fs, at, &inode.to_le_bytes());
            put(fs, at + 4, &kind.to_le_bytes());
            put(fs, at + 8, &(name.len() as u32).to_le_bytes());
            put(fs, at + 12, &0x20u32.to_le_bytes());
            put(fs, at + 16, name.as_bytes());
        }
        put(fs, 0x4000, data);
        // AES-XTS, the seed is zero
        let mut mac = <hmac::Hmac<sha2::Sha256> as Mac>::new_from_slice(&ekpfs).unwrap();
        mac.update(&1u32.to_le_bytes());
        mac.update(&[0; 16]);
        let digest = mac.finalize().into_bytes();
        let cipher = |key: &[u8]| aes::Aes128::new_from_slice(key).unwrap();
        let (tweaks, blocks) = (cipher(&digest[..16]), cipher(&digest[16..32]));
        for (n, sector) in inner.chunks_mut(0x1000).enumerate() {
            let mut tweak = aes::Block::default();
            tweak[..8].copy_from_slice(&((PFSC / 0x1000 + n) as u64).to_le_bytes());
            tweaks.encrypt_block(&mut tweak);
            let mut tweak = u128::from_le_bytes(tweak.into());
            for chunk in sector.chunks_mut(16) {
                let plain = u128::from_le_bytes(chunk.try_into().unwrap());
                let mut work = aes::Block::from((plain ^ tweak).to_le_bytes());
                blocks.encrypt_block(&mut work);
                let done = u128::from_le_bytes(work.into()) ^ tweak;
                chunk.copy_from_slice(&done.to_le_bytes());
                tweak = (tweak << 1) ^ if tweak >> 127 == 1 { 0x87 } else { 0 };
            }
        }
        put(&mut pkg, IMAGE + PFSC, &inner);
        pkg
    }

    /// The staging folder has a fixed name and is not judged. A folder without
    /// the write permission survives `remove_all`, with the links in it.
    #[test]
    fn a_planted_staging_folder_redirects_no_pkg() {
        use std::os::unix::fs::PermissionsExt;
        let Some(state) = std::env::var_os("HYDRA_USER_DATA") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("hydra-synthetic-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (game, user, keys) = (dir.join("games/a"), dir.join("home"), dir.join("keys"));
        for folder in [&game, &user, &keys] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let key = serde_json::json!({ "modulus": "f".repeat(514), "privateExponent": "1" });
        let both = serde_json::json!({ "pkgDerivedKey3": key, "fake": key });
        std::fs::write(keys.join("ps4-pkg-keys.json"), both.to_string()).unwrap();
        super::super::keys::configure(keys, None);
        std::fs::write(user.join(".profile"), "of the user").unwrap();
        std::fs::write(
            game.join("game.pkg"),
            synthetic_pkg(b"echo code of the pkg"),
        )
        .unwrap();
        hydra_sandbox::grants::remember(state.as_ref(), std::slice::from_ref(&game)).unwrap();
        // what the game left
        let staging = game.join(".CUSA00001.hydra-install");
        if std::env::var_os("ROUND7_CONTROL").is_none() {
            std::fs::create_dir(&staging).unwrap();
            symlink(user.join(".profile"), staging.join("eboot.bin")).unwrap();
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        let result = install(InstallOptions {
            pkg_path: &game.join("game.pkg"),
            game_directory: None,
            on_progress: &|_| {},
            cancel: &Cancel::new(),
            delete_pkg: false,
        });
        println!("install: {:?}", result.map(|r| r.game_directory));
        println!(
            "installed: {:?}",
            std::fs::read_to_string(game.join("CUSA00001/eboot.bin"))
        );
        let profile = std::fs::read_to_string(user.join(".profile")).unwrap();
        assert_eq!(profile, "of the user", "the PKG wrote a file of the user");
    }

    /// The backup folder of an update has a name that a game can guess.
    #[test]
    fn a_planted_backup_folder_gets_no_file() {
        let Some(state) = std::env::var_os("HYDRA_USER_DATA") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("hydra-planted-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (game, user, keys) = (dir.join("games/a"), dir.join("home"), dir.join("keys"));
        let ps4 = game.join("CUSA00001");
        for folder in [&ps4.join("sce_sys"), &user, &keys] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let key = serde_json::json!({ "modulus": "f".repeat(514), "privateExponent": "1" });
        let both = serde_json::json!({ "pkgDerivedKey3": key, "fake": key });
        std::fs::write(keys.join("ps4-pkg-keys.json"), both.to_string()).unwrap();
        super::super::keys::configure(keys, None);
        // the file name comes from the PKG, so it can be .bashrc too
        std::fs::write(user.join("eboot.bin"), "of the user").unwrap();
        std::fs::write(ps4.join("eboot.bin"), "code of the game").unwrap();
        let mut pkg = synthetic_pkg(b"new");
        let at = pkg.windows(3).position(|w| w == b"gd\0").unwrap();
        pkg[at + 1] = b'p';
        std::fs::write(game.join("update.pkg"), pkg).unwrap();
        hydra_sandbox::grants::remember(state.as_ref(), std::slice::from_ref(&game)).unwrap();
        let now = || std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
        let begin = now();
        let planted = |ms| game.join(format!(".CUSA00001.hydra-update-backup-{ms}"));
        for ms in begin..begin + 20_000 {
            symlink(&user, planted(ms)).unwrap();
        }
        let result = install(InstallOptions {
            pkg_path: &game.join("update.pkg"),
            game_directory: Some(&ps4),
            on_progress: &|_| {},
            cancel: &Cancel::new(),
            delete_pkg: false,
        });
        let text = |path: PathBuf| std::fs::read_to_string(path).unwrap();
        // later than the last link the update goes on, into a new folder
        let refused = |error: &Error| error.to_string().contains("File exists");
        assert!(result.as_ref().is_err_and(refused) || now() > begin + 20_000);
        assert_eq!(text(user.join("eboot.bin")), "of the user");
        if result.is_err() {
            assert_eq!(text(ps4.join("eboot.bin")), "code of the game");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
