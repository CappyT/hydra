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
