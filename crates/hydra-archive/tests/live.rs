//! Extraction of hostile archives with the real sandbox. It needs user
//! namespaces, so it runs in the VM of `tools/dev/vm.sh`, with `7zzs` beside
//! the test program:
//!
//!   HYDRA_LIVE_TEST=1 ./archive-live --test-threads=1

#![allow(clippy::disallowed_methods, reason = "a test, never in the launcher")]
#![cfg(target_os = "linux")]

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use hydra_archive::seven_zip::{binary, capture, create_zip, extract, list_files};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn setup(name: &str) -> Option<Folder> {
    if std::env::var_os("HYDRA_LIVE_TEST").is_none() {
        eprintln!("skipped: HYDRA_LIVE_TEST is not set");
        return None;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let dir = home.join(format!("archive-{name}"));
    std::fs::create_dir_all(dir.join("make")).unwrap();
    std::fs::create_dir_all(dir.join("victim")).unwrap();
    Some(Folder(dir))
}

/// Makes the hostile archive, outside the sandbox: `-snl` stores the links.
fn pack(archive: &Path, from: &Path) {
    let mut command = Command::new(binary());
    command.arg("a").arg(archive).args(["-snl", "."]);
    let output = command.current_dir(from).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn a_nested_archive_writes_nothing_outside() {
    let Some(dir) = setup("nested") else { return };
    let (make, victim) = (dir.0.join("make"), dir.0.join("victim"));
    // the outer archive plants links, the inner one writes through them
    for name in ["absolute", "relative"] {
        std::fs::create_dir_all(make.join("inner").join(name)).unwrap();
        std::fs::write(make.join("inner").join(name).join("evil"), "x").unwrap();
    }
    std::fs::create_dir(make.join("outer")).unwrap();
    pack(&make.join("outer/inner.7z"), &make.join("inner"));
    symlink(&victim, make.join("outer/absolute")).unwrap();
    symlink("../victim", make.join("outer/relative")).unwrap();
    std::fs::write(make.join("outer/game.exe"), "game").unwrap();
    pack(&dir.0.join("outer.7z"), &make.join("outer"));

    let out = dir.0.join("out");
    // a link from an earlier step is there before 7-Zip starts
    std::fs::create_dir(&out).unwrap();
    symlink(&victim, out.join("before")).unwrap();
    let _ = extract(&dir.0.join("outer.7z"), &out, &[], &|_| {});
    for link in ["absolute", "relative", "before"] {
        assert!(!out.join(link).is_symlink(), "{link} is still there");
        // 7-Zip can leave a plain file in the place of a dangerous link
        let _ = std::fs::remove_file(out.join(link));
    }
    assert_eq!(std::fs::read(out.join("game.exe")).unwrap(), b"game");
    extract(&out.join("inner.7z"), &out, &[], &|_| {}).unwrap();
    assert!(out.join("absolute/evil").is_file());
    assert_eq!(std::fs::read_dir(&victim).unwrap().count(), 0);
}

#[test]
fn archives_are_made_listed_and_read() {
    let Some(dir) = setup("plain") else { return };
    let (make, archive) = (dir.0.join("make"), dir.0.join("new/save.zip"));
    std::fs::create_dir(make.join("a b")).unwrap();
    std::fs::write(make.join("a b/file"), "content").unwrap();
    create_zip(&make, &archive).unwrap();
    assert_eq!(list_files(&archive).unwrap(), ["a b", "a b/file"]);
    let args = ["x", "-so", "-spd", "-p-", "-i!a b/file"];
    assert_eq!(capture(&args, &archive, 100, None).unwrap(), b"content");
    assert!(capture(&args, &archive, 3, None).is_err());
}

#[test]
fn in_place_extraction_uses_up_the_archive() {
    let Some(dir) = setup("in-place") else { return };
    let (make, own) = (dir.0.join("make"), dir.0.join("download"));
    std::fs::create_dir(&own).unwrap();
    std::fs::write(make.join("game.bin"), vec![7; 3 << 20]).unwrap();
    pack(&own.join("game.zip"), &make);
    symlink(dir.0.join("victim"), own.join("planted")).unwrap();
    let steps = std::cell::RefCell::new(Vec::new());
    let request = hydra_archive::Request {
        file: &own.join("game.zip"),
        output: &own.join("game"),
        downloads: &dir.0,
        in_place: true,
        resume: false,
        in_place_enabled: true,
    };
    let done = hydra_archive::extract_archive(
        request,
        &|| steps.borrow_mut().push("start"),
        &|| steps.borrow_mut().push("forget"),
        &|_| {},
    );
    assert_eq!(done, Ok(true));
    assert_eq!(*steps.borrow(), ["start"], "7-Zip did the work instead");
    let size = own.join("game/game.bin").metadata().unwrap().len();
    assert_eq!(size, 3 << 20);
    let left = own.join("game.zip").metadata().map_or(0, |meta| meta.len());
    assert!(left < 1 << 10, "the archive still has {left} bytes");
    assert!(!own.join("planted").is_symlink());
}

/// A game that ran before left a link in the place of the output.
#[test]
fn an_output_that_is_a_link_is_refused() {
    let Some(dir) = setup("linked-output") else {
        return;
    };
    let (make, own) = (dir.0.join("make"), dir.0.join("downloads/G"));
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(make.join("letter"), "of the archive").unwrap();
    pack(&own.join("game.zip"), &make);
    let user = dir.0.join("user");
    std::fs::create_dir(&user).unwrap();
    symlink(&user, own.join("game")).unwrap();
    let extract = || {
        let request = hydra_archive::Request {
            file: &own.join("game.zip"),
            output: &own.join("game"),
            downloads: &dir.0.join("downloads"),
            in_place: false,
            resume: false,
            in_place_enabled: false,
        };
        hydra_archive::extract_archive(request, &|| {}, &|| {}, &|_| {})
    };
    let error = extract().unwrap_err();
    assert!(error.contains("a game can write"), "{error}");
    assert_eq!(std::fs::read_dir(&user).unwrap().count(), 0);
    std::fs::remove_file(own.join("game")).unwrap();
    assert_eq!(extract(), Ok(true));
    assert!(own.join("game/letter").is_file());
}

/// Puts a program in the place of 7-Zip and gives the old one back at the end.
struct Replaced(PathBuf);

impl Replaced {
    fn new(script: &str) -> Replaced {
        let saved = binary().with_extension("saved");
        std::fs::rename(binary(), &saved).unwrap();
        std::fs::write(binary(), format!("#!/usr/bin/bash\n{script}\n")).unwrap();
        std::fs::set_permissions(binary(), std::fs::Permissions::from_mode(0o755)).unwrap();
        Replaced(saved)
    }
}

impl Drop for Replaced {
    fn drop(&mut self) {
        std::fs::rename(&self.0, binary()).unwrap();
    }
}

#[test]
fn a_listing_is_bounded() {
    let Some(dir) = setup("bounded") else { return };
    let archive = dir.0.join("a.zip");
    std::fs::write(&archive, "").unwrap();
    for (script, reason, seconds) in [
        ("exec yes 'Path = x'", "limit", 20),
        ("exec sleep 300", "in time", 20),
    ] {
        let _tool = Replaced::new(script);
        let start = Instant::now();
        let error = list_files(&archive).unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert!(start.elapsed() < Duration::from_secs(seconds));
    }
}

#[test]
fn a_compromised_tool_is_contained() {
    let Some(dir) = setup("tool") else { return };
    let (archive, out) = (dir.0.join("a.zip"), dir.0.join("out"));
    std::fs::write(&archive, "").unwrap();
    std::fs::write(dir.0.join("secret"), "secret").unwrap();
    let _tool = Replaced::new(&format!(
        "cat '{0}/secret' > leak 2>/dev/null; ls -A '{0}' > folder 2>/dev/null; \
         tail -n +3 /proc/net/dev | grep -vc ' lo:' > net; touch '{0}/victim/evil'; exit 0",
        dir.0.display(),
    ));
    extract(&archive, &out, &[], &|_| {}).unwrap();
    let read = |name: &str| std::fs::read_to_string(out.join(name)).unwrap();
    assert_eq!(read("leak"), "");
    assert_eq!(read("net").trim(), "0");
    // only the two binds exist in the folder
    assert_eq!(read("folder").lines().collect::<Vec<_>>(), ["a.zip", "out"]);
    assert!(!dir.0.join("victim/evil").exists());
}

/// Run alone, with another file mounted over bwrap.
#[test]
fn nothing_runs_without_bwrap() {
    if std::env::var_os("HYDRA_LIVE_NO_BWRAP").is_none() {
        return;
    }
    let Some(dir) = setup("no-bwrap") else { return };
    let (archive, out) = (dir.0.join("a.zip"), dir.0.join("out"));
    std::fs::write(&archive, "").unwrap();
    let _tool = Replaced::new("touch ran");
    let error = extract(&archive, &out, &[], &|_| {}).unwrap_err();
    assert!(error.contains("bubblewrap"), "{error}");
    assert!(!out.join("ran").exists());
}

/// A game that ran before left a link to an archive of the user.
#[test]
fn an_archive_that_is_a_link_is_refused() {
    let Some(dir) = setup("linked-archive") else {
        return;
    };
    let (make, base) = (dir.0.join("make"), dir.0.join("Games/Foo"));
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(make.join("letter"), "private").unwrap();
    pack(&dir.0.join("private.zip"), &make);
    symlink(dir.0.join("private.zip"), base.join("update.zip")).unwrap();
    let extract = || {
        let request = hydra_archive::Request {
            file: &base.join("update.zip"),
            output: &base.join("update"),
            downloads: &base,
            in_place: false,
            resume: false,
            in_place_enabled: false,
        };
        hydra_archive::extract_archive(request, &|| {}, &|| {}, &|_| {})
    };
    assert!(extract().unwrap_err().contains("is not a file"));
    assert!(!base.join("update/letter").exists());
    std::fs::remove_file(base.join("update.zip")).unwrap();
    std::fs::copy(dir.0.join("private.zip"), base.join("update.zip")).unwrap();
    assert_eq!(extract(), Ok(true));
}

/// The same for a ROM archive, which has no downloads folder, and for the next
/// volume of an archive.
#[test]
fn seven_zip_reads_nothing_behind_a_link_of_a_game() {
    let Some(state) = std::env::var_os("HYDRA_USER_DATA") else {
        return;
    };
    let Some(dir) = setup("linked-rom") else {
        return;
    };
    let (make, game) = (dir.0.join("make"), dir.0.join("Games/Foo"));
    std::fs::create_dir_all(&game).unwrap();
    std::fs::write(make.join("letter"), "private").unwrap();
    pack(&dir.0.join("private.zip"), &make);
    hydra_sandbox::grants::remember(state.as_ref(), std::slice::from_ref(&game)).unwrap();
    let (link, out) = (game.join("rom.zip"), dir.0.join("out"));
    symlink(dir.0.join("private.zip"), &link).unwrap();
    let error = hydra_archive::seven_zip::extract(&link, &out, &[], &|_| {}).unwrap_err();
    assert!(error.contains("a game can write"), "{error}");
    assert!(hydra_archive::seven_zip::list_files(&link).is_err());
    assert!(!out.join("letter").exists());
    symlink(dir.0.join("make"), game.join("planted")).unwrap();
    let archive = dir.0.join("private.zip");
    let planted = game.join("planted/new");
    assert!(hydra_archive::seven_zip::extract(&archive, &planted, &[], &|_| {}).is_err());
    assert!(!make.join("new").exists());
    assert_eq!(
        hydra_archive::seven_zip::extract(&archive, &out, &[], &|_| {}),
        Ok(true)
    );
}
