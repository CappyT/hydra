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
