//! The page of a download host with the real sandbox. See `tools/dev/matrix.sh`.

#![cfg(target_os = "linux")]

use std::path::PathBuf;

use hydra_downloads::hosters::fuckingfast::Browser;
use hydra_downloads::hosters::page;
use hydra_sandbox::paths::HostDirs;

#[test]
fn the_page_answers_and_sees_no_file_of_the_user() {
    if std::env::var_os("HYDRA_LIVE_TEST").is_none() {
        eprintln!("skipped: HYDRA_LIVE_TEST is not set");
        return;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let secret = home.join("page-secret.html");
    std::fs::write(&secret, "<title>secret</title>").unwrap();
    let browser = page::browser(HostDirs {
        home,
        user_data: vec![std::env::var_os("HYDRA_USER_DATA").unwrap().into()],
        runtime: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        games: Vec::new(),
    })
    .unwrap();
    let title = |url: &str| {
        let loaded = browser.load(url.into()).blocking_recv().unwrap();
        let title = browser.eval("document.title".into()).blocking_recv();
        (loaded, title.unwrap())
    };
    let (loaded, found) = title("data:text/html,<title>answer</title>");
    assert_eq!(loaded, Ok(()));
    assert_eq!(found, Ok("\"answer\"".to_string()));
    let (_, found) = title(&format!("file://{}", secret.display()));
    assert_ne!(
        found,
        Ok("\"secret\"".to_string()),
        "the page read the home folder"
    );
    browser.close();
}

/// The shape of GoFile's script, without its obfuscation.
#[test]
fn a_script_runs_only_in_the_helper() {
    use hydra_downloads::hosters::gofile::extract_website_token_secret;
    if std::env::var_os("HYDRA_LIVE_TEST").is_none() {
        eprintln!("skipped: HYDRA_LIVE_TEST is not set");
        return;
    }
    let good = r#"var _sha256 = function (x) { return x; };
        function generateWT(token) {
            return _sha256(navigator.userAgent + "::" + navigator.language + "::" + token + "::123::s3cret");
        }"#;
    assert_eq!(extract_website_token_secret(good).unwrap(), "s3cret");
    for bad in [
        "while (true) {}",
        "}{",
        "var a = []; while (1) a.push(new Array(1e6).join('x'));",
    ] {
        assert!(extract_website_token_secret(bad).is_err(), "{bad}");
    }
}

/// A game replaced the folder of an update with a link to the home folder.
#[test]
fn the_removal_of_a_download_follows_no_link_of_a_game() {
    let Some(state) = std::env::var_os("HYDRA_USER_DATA") else {
        eprintln!("skipped: HYDRA_USER_DATA is not set");
        return;
    };
    let dir = std::env::temp_dir().join(format!("hydra-removal-live-{}", std::process::id()));
    let (game, user) = (dir.join("games/Foo"), dir.join("home/Documents"));
    std::fs::create_dir_all(game.join("updates/Documents")).unwrap();
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("thesis"), "x").unwrap();
    std::fs::write(dir.join("home/a.zip"), "x").unwrap();
    hydra_sandbox::grants::remember(state.as_ref(), std::slice::from_ref(&game)).unwrap();
    let db = hydra_db::Db::open(dir.join("db")).unwrap();
    let record = serde_json::json!({
        "shop": "steam", "objectId": "1", "downloader": 1, "sourceArchiveName": "a.zip",
        "downloadPath": game.join("updates"), "folderName": "Documents",
    });
    db.put_in(hydra_db::keys::DOWNLOADS, "steam:1", &record)
        .unwrap();
    std::fs::rename(game.join("updates"), game.join("old")).unwrap();
    std::os::unix::fs::symlink(dir.join("home"), game.join("updates")).unwrap();
    let delete = || hydra_downloads::removal::delete_game_folder(&db, "steam:1", true);
    let error = delete().unwrap_err();
    assert!(error.contains("a game can write"), "{error}");
    hydra_downloads::extraction::delete_archive_file(&db, &game.join("updates/a.zip"));
    assert!(user.join("thesis").exists() && dir.join("home/a.zip").exists());
    std::fs::remove_file(game.join("updates")).unwrap();
    std::fs::rename(game.join("old"), game.join("updates")).unwrap();
    delete().unwrap();
    assert!(!game.join("updates/Documents").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A game that runs swaps a folder with a link. The launcher must never
/// get a hold on that folder, and no write of a download may leave it.
#[test]
fn a_running_game_moves_no_download() {
    use hydra_sandbox::launch::{Launch, Output, spawn};
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    if std::env::var_os("HYDRA_LIVE_TEST").is_none() {
        eprintln!("skipped: HYDRA_LIVE_TEST is not set");
        return;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let state = PathBuf::from(std::env::var_os("HYDRA_USER_DATA").unwrap());
    // as Manager::new does
    hydra_downloads::range_state::configure_directory(state.join("DownloadRanges"));
    let (lib, user) = (home.join("swap-lib"), home.join("swap-Documents"));
    std::fs::create_dir_all(lib.join("Game")).unwrap();
    std::fs::create_dir_all(&user).unwrap();
    std::os::unix::fs::symlink(&user, lib.join("evil")).unwrap();
    let swap = lib.join("swap.sh");
    std::fs::write(
        &swap,
        r#"#!/usr/bin/python3
import ctypes, os
libc = ctypes.CDLL(None, use_errno=True)
n = 0
while True:
    r = libc.renameat2(-100, b"Game", -100, b"evil", 2)
    n += 1
    if n % 5000 == 1:
        open("swaps", "w").write(f"{n} last={r} errno={ctypes.get_errno()}")
"#,
    )
    .unwrap();
    std::fs::set_permissions(&swap, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dirs = HostDirs {
        home,
        user_data: vec![state],
        runtime: std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        games: Vec::new(),
    };
    let game = Launch {
        kind: hydra_sandbox::registry::Kind::Game,
        id: "custom:swap".into(),
        settings: Default::default(),
        command: swap,
        args: Vec::new(),
        variables: vec![("PATH".into(), "/usr/bin".into())],
        working_dir: lib.clone(),
        read_write: vec![lib.clone()],
        prefix: None,
        read_only: Vec::new(),
        files: Vec::new(),
        home: None,
        hide_x11: false,
        input: None,
        output: Output::Null,
        host_environment: Vec::new(),
    };
    let running = spawn(game, &dirs).unwrap();
    // the server of the download
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for client in server.incoming() {
            let mut client = client.unwrap();
            let _ = client.read(&mut [0; 4096]);
            let _ = client.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nfrom the net",
            );
        }
    });
    let _ = rustls::crypto::ring::default_provider().install_default();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    // without a swap the engine is refused: that is the stated limit
    let begin = Instant::now();
    let (mut asked, mut held) = (0, 0);
    let mut errors = std::collections::BTreeMap::new();
    let mut first = None;
    while begin.elapsed() < Duration::from_secs(10) {
        asked += 1;
        let mut options = hydra_downloads::http::Options::new(
            format!("{url}{asked}"),
            &lib,
            Some(format!("Game/payload-{asked}")),
        );
        options.preserve_filename = true;
        let engine = hydra_downloads::http::HttpDownloader::new();
        match runtime.block_on(engine.start(options)) {
            Ok(()) => held += 1,
            Err(error) => {
                let kind: String = error
                    .chars()
                    .filter(|c| !c.is_ascii_digit())
                    .take(110)
                    .collect();
                *errors.entry(kind).or_insert(0u32) += 1;
            }
        }
        if first.is_none() && user.read_dir().unwrap().next().is_some() {
            first = Some((asked, begin.elapsed()));
        }
    }
    let alive = running.exit_code().is_none();
    running.kill();
    let out = user.read_dir().unwrap().count();
    println!(
        "measure: swaps {:?}",
        std::fs::read_to_string(lib.join("swaps"))
    );
    println!("measure: errors {errors:?}");
    println!(
        "measure: downloads asked {asked}, completed {held}, first escape (try, time) {first:?}, game alive {alive}, files in the folder of the user {out}"
    );
    assert!(alive);
    assert_eq!(out, 0, "the launcher wrote in the folder of the user");
}
