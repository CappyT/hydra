//! The engine with a peer on the loopback interface. See `tools/dev/matrix.sh`.

#![cfg(target_os = "linux")]
// the peer is a program of this repository
#![allow(clippy::disallowed_methods)]

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hydra_torrent::{set_folder_guard, Torrent};
use serde_json::{json, Value};

static HELD: AtomicUsize = AtomicUsize::new(0);
static ASKED: AtomicUsize = AtomicUsize::new(0);
static REFUSE: AtomicBool = AtomicBool::new(true);

struct Hold;

impl Drop for Hold {
    fn drop(&mut self) {
        HELD.fetch_sub(1, Ordering::SeqCst);
    }
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let begin = Instant::now();
    while !ready() {
        assert!(begin.elapsed() < Duration::from_secs(40), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("measure: {what} after {} ms", begin.elapsed().as_millis());
}

/// The files of `folder` that this process has open.
fn open_files(folder: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
    let targets = files.filter_map(|file| std::fs::read_link(file.path()).ok());
    targets.filter(|file| file.starts_with(folder)).collect()
}

#[test]
fn the_engine_holds_the_folder_while_it_works_there() {
    let Some(peer) = std::env::var_os("HYDRA_TORRENT_PEER") else {
        eprintln!("skipped: HYDRA_TORRENT_PEER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("hydra-engine-live-{}", std::process::id()));
    let out = root.join("out");
    std::fs::create_dir_all(root.join("seed/Game")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let data: Vec<u8> = (0..3_000_000u32).flat_map(|n| n.to_le_bytes()).collect();
    std::fs::write(root.join("seed/Game/data.bin"), &data).unwrap();
    let mut peer = Command::new(peer)
        .arg("seed")
        .arg(root.join("seed"))
        .arg("Game")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut magnet = String::new();
    let mut lines = std::io::BufReader::new(peer.stdout.take().unwrap());
    lines.read_line(&mut magnet).unwrap();

    let place = out.clone();
    set_folder_guard(move |base, name| {
        assert_eq!((base, name), (place.as_path(), Path::new("Game")));
        if ASKED.fetch_add(1, Ordering::SeqCst) == 0 {
            assert!(!place.join("Game").exists(), "written before the question");
        }
        if REFUSE.load(Ordering::SeqCst) {
            return Err("the game runs".into());
        }
        HELD.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Hold))
    });
    let engine = Torrent::start(0).unwrap();
    let action = |name: &str, indices: Value| {
        let params = json!({
            "action": name, "game_id": "g", "url": magnet.trim(), "save_path": out,
            "file_indices": indices, "metadata_timeout_ms": 30_000, "trackers": null,
        });
        engine.request("action", params)
    };
    let status = || engine.request("status", Value::Null).unwrap();
    let held = || HELD.load(Ordering::SeqCst);

    // a refusal ends the download, and nothing is written
    action("start", Value::Null).unwrap();
    let mut last = Value::Null;
    wait_until("the refusal", || {
        last = status();
        last.get("error").is_some()
    });
    assert_eq!(last["error"], "the game runs");
    assert!(status().is_null() && !out.join("Game").exists() && held() == 0);
    let refused = action("start", json!([0]));
    assert_eq!(refused, Err("the game runs".to_string()));

    REFUSE.store(false, Ordering::SeqCst);
    for (round, indices) in [Value::Null, json!([0])].into_iter().enumerate() {
        action("start", indices.clone()).unwrap();
        wait_until("the download", || status()["progress"] == 1.0);
        assert_eq!(held(), 1, "round {round}");
        action("pause", Value::Null).unwrap();
        assert_eq!(held(), 0, "round {round}");
        assert_eq!(open_files(&out.join("Game")), Vec::<PathBuf>::new());
        assert_eq!(std::fs::read(out.join("Game/data.bin")).unwrap(), data);
        // the folder is asked for again
        let before = ASKED.load(Ordering::SeqCst);
        action("start", indices).unwrap();
        wait_until("the resume", || held() == 1);
        assert_eq!(ASKED.load(Ordering::SeqCst), before + 1);
        action("cancel", Value::Null).unwrap();
        assert_eq!(held(), 0);
        std::fs::remove_file(out.join("Game/data.bin")).unwrap();
    }

    std::fs::write(out.join("Game/data.bin"), &data).unwrap();
    action("resume_seeding", Value::Null).unwrap();
    wait_until("the seed", || {
        let seeds = engine.request("seed_status", Value::Null).unwrap();
        held() == 1 && seeds.as_array().is_some_and(|seeds| seeds.len() == 1)
    });
    action("pause_seeding", Value::Null).unwrap();
    assert_eq!(held(), 0);
    assert_eq!(open_files(&out.join("Game")), Vec::<PathBuf>::new());
    engine.shutdown();
    drop(peer.stdin.take());
    peer.wait().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

/// A game that could write the downloads folder left a link in the place of
/// the file in which libtorrent keeps the pieces of the other files.
#[test]
fn a_planted_part_file_gets_no_data() {
    let Some(peer) = std::env::var_os("HYDRA_TORRENT_PEER") else {
        eprintln!("skipped: HYDRA_TORRENT_PEER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("hydra-part-live-{}", std::process::id()));
    let out = root.join("out");
    std::fs::create_dir_all(root.join("seed/Game")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(root.join("seed/Game/a.bin"), vec![b'a'; 100_000]).unwrap();
    std::fs::write(root.join("seed/Game/b.bin"), vec![b'b'; 100_000]).unwrap();
    std::fs::write(root.join("letter"), "text").unwrap();
    let mut peer = Command::new(peer)
        .arg("seed")
        .arg(root.join("seed"))
        .arg("Game")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut magnet = String::new();
    let mut lines = std::io::BufReader::new(peer.stdout.take().unwrap());
    lines.read_line(&mut magnet).unwrap();
    let hash = &magnet.split("btih:").nth(1).unwrap()[..40];
    let part = out.join(format!(".{hash}.parts"));
    std::os::unix::fs::symlink(root.join("letter"), &part).unwrap();
    // the guard of the launcher
    set_folder_guard(|base, name| Ok(Box::new(hydra_downloads::folder_hold::enter(base, name)?)));
    let engine = Torrent::start(0).unwrap();
    let action = |name: &str| {
        let params = json!({
            "action": name, "game_id": "g", "url": magnet.trim(), "save_path": out,
            "file_indices": [0], "metadata_timeout_ms": 30_000, "trackers": null,
        });
        engine.request("action", params).unwrap()
    };
    action("start");
    wait_until("the download", || {
        engine.request("status", Value::Null).unwrap()["progress"] == 1.0
    });
    action("pause");
    engine.shutdown();
    assert!(part.symlink_metadata().unwrap().is_file(), "no part file");
    assert_eq!(std::fs::read(root.join("letter")).unwrap(), b"text");
    drop(peer.stdin.take());
    peer.wait().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

/// Runs one torrent of the peer to its end. Returns the error of the engine.
fn run_torrent(engine: &Torrent, kind: &str, work: &Path, out: &Path) -> Option<String> {
    let mut peer = Command::new(std::env::var_os("HYDRA_TORRENT_PEER").unwrap())
        .args(["evil".as_ref(), work.as_os_str(), kind.as_ref()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut magnet = String::new();
    let mut lines = std::io::BufReader::new(peer.stdout.take().unwrap());
    lines.read_line(&mut magnet).unwrap();
    let action = |name: &str| {
        let params = json!({
            "action": name, "game_id": kind, "url": magnet.trim(), "save_path": out,
            "file_indices": Value::Null, "metadata_timeout_ms": 30_000, "trackers": null,
        });
        engine.request("action", params)
    };
    action("start").unwrap();
    let mut last = Value::Null;
    wait_until("the end of the torrent", || {
        last = engine.request("status", Value::Null).unwrap();
        last.get("error").is_some() || last["progress"] == 1.0
    });
    let _ = action("cancel");
    drop(peer.stdin.take());
    peer.wait().unwrap();
    last["error"].as_str().map(str::to_string)
}

/// A link of the torrent, made through a link that stays in the folder, leads a
/// later file outside. The first link is from a game, or from an older torrent.
#[test]
fn a_torrent_with_links_writes_nothing_outside() {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("HYDRA_TORRENT_PEER").is_none() {
        eprintln!("skipped: HYDRA_TORRENT_PEER is not set");
        return;
    }
    let root = std::env::temp_dir().join(format!("hydra-links-live-{}", std::process::id()));
    set_folder_guard(|base, name| Ok(Box::new(hydra_downloads::folder_hold::enter(base, name)?)));
    let engine = Torrent::start(0).unwrap();
    for kinds in [&["game"][..], &["twice1", "twice2"]] {
        let home = root.join(kinds[0]);
        let out = home.join("Games/dl");
        std::fs::create_dir_all(out.join("Game")).unwrap();
        std::fs::create_dir_all(home.join(".config/autostart")).unwrap();
        if kinds[0] == "game" {
            for name in ["p", "q", "r"] {
                std::os::unix::fs::symlink(".", out.join("Game").join(name)).unwrap();
            }
            let state = hydra_sandbox::grants::own_state().unwrap();
            hydra_sandbox::grants::remember(&state, &[out.join("Game")]).unwrap();
        }
        for kind in kinds {
            let error = run_torrent(&engine, kind, &root.join("peer").join(kind), &out);
            let refused = error
                .as_deref()
                .is_some_and(|error| error.contains("has links"));
            assert!(refused, "{kind}: {error:?}");
        }
        let autostart = home.join(".config/autostart");
        assert_eq!(std::fs::read_dir(autostart).unwrap().count(), 0);
    }
    // a torrent with the name of an emulator in the downloads folder
    let out = root.join("dl");
    let app = out.join("RetroArch/RetroArch-Linux-x86_64/RetroArch-Linux-x86_64.AppImage");
    std::fs::create_dir_all(app.parent().unwrap()).unwrap();
    std::fs::write(&app, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(hydra_core::process::emulator(&app, &[]).is_ok());
    let retro = || run_torrent(&engine, "retro", &root.join("peer/retro"), &out);
    assert!(retro().is_some_and(|error| error.contains("not from Hydra")));
    assert_eq!(std::fs::read_to_string(&app).unwrap(), "#!/bin/sh\n");
    std::fs::remove_dir_all(out.join("RetroArch")).unwrap();
    assert_eq!(retro(), None);
    let refused = hydra_core::process::emulator(&app, &[]).err().unwrap();
    assert!(
        refused.to_string().contains("changed this emulator"),
        "{refused}"
    );
    engine.shutdown();
    std::fs::remove_dir_all(&root).unwrap();
}

/// Only the lists of files are asked for. Two torrents with one name could lead
/// each other out of a lookup folder, so the lookup has no folder at all.
#[test]
fn a_lookup_writes_nothing() {
    let Some(peer) = std::env::var_os("HYDRA_TORRENT_PEER") else {
        eprintln!("skipped: HYDRA_TORRENT_PEER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("hydra-lookup-live-{}", std::process::id()));
    let home = root.join("home");
    std::fs::create_dir_all(home.join(".config/autostart")).unwrap();
    std::env::set_current_dir(&home).unwrap();
    let temp = root.join("temp");
    std::fs::create_dir_all(&temp).unwrap();
    // SAFETY: this test has its own process and no other thread yet.
    unsafe { std::env::set_var("TMPDIR", &temp) };
    let engine = Torrent::start(0).unwrap();
    for kind in ["look1", "look2"] {
        let mut peer = Command::new(&peer)
            .args(["evil".as_ref(), root.join(kind).as_os_str(), kind.as_ref()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut magnet = String::new();
        let mut lines = std::io::BufReader::new(peer.stdout.take().unwrap());
        lines.read_line(&mut magnet).unwrap();
        let params = json!({"magnet": magnet.trim(), "trackers": null, "timeout_ms": 20_000});
        let error = engine.request("torrent_files", params).unwrap_err();
        assert!(error.contains("has links"), "{kind}: {error}");
        std::thread::sleep(Duration::from_secs(1));
        drop(peer.stdin.take());
        peer.wait().unwrap();
    }
    let autostart = std::fs::read_dir(home.join(".config/autostart")).unwrap();
    assert_eq!(autostart.count(), 0);
    let left = std::fs::read_dir(&temp).unwrap().count();
    assert_eq!(left, 0, "the lookup left something");
    assert!(!Path::new("/hydra-finder").exists());
    engine.shutdown();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_pause_during_the_lookup_holds() {
    let Some(peer) = std::env::var_os("HYDRA_TORRENT_PEER") else {
        eprintln!("skipped: HYDRA_TORRENT_PEER is not set");
        return;
    };
    let root = std::env::temp_dir().join(format!("hydra-pause-live-{}", std::process::id()));
    let out = root.join("out");
    std::fs::create_dir_all(root.join("seed/Game")).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(root.join("seed/Game/data.bin"), vec![7u8; 8_000_000]).unwrap();
    set_folder_guard(|_, _| {
        HELD.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Hold))
    });
    let mut peer = Command::new(peer)
        .arg("seed")
        .arg(root.join("seed"))
        .arg("Game")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut magnet = String::new();
    let mut lines = std::io::BufReader::new(peer.stdout.take().unwrap());
    lines.read_line(&mut magnet).unwrap();
    let engine = Torrent::start(0).unwrap();
    let action = |name: &str| {
        let params = json!({
            "action": name, "game_id": "g", "url": magnet.trim(), "save_path": out,
            "file_indices": Value::Null, "metadata_timeout_ms": 30_000, "trackers": null,
        });
        engine.request("action", params).unwrap()
    };
    let begin = Instant::now();
    let mut early = 0;
    for round in 0u64.. {
        if begin.elapsed() > Duration::from_secs(15) {
            break;
        }
        action("start");
        std::thread::sleep(Duration::from_millis(round * 7 % 140));
        action("pause");
        if !out.join("Game").exists() {
            early += 1;
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(HELD.load(Ordering::SeqCst), 0, "round {round}");
        action("cancel");
        let _ = std::fs::remove_dir_all(out.join("Game"));
    }
    println!("measure: {early} pauses during the lookup");
    assert!(early > 5);
    engine.shutdown();
    drop(peer.stdin.take());
    peer.wait().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}
