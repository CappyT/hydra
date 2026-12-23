//! What the updater accepts, against a feed on localhost and with test keys.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hydra_update::releases::Signed;
use hydra_update::stage::{Kind, Staged};
use hydra_update::{Config, Release, Target, apply, download, stage};
use ring::signature::{Ed25519KeyPair, KeyPair};
use sha2::{Digest, Sha512};

const CURRENT: &str = "5.0.0";
const APP: &[u8] = b"the new AppImage";

fn key() -> Ed25519KeyPair {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
}

fn public(key: &Ed25519KeyPair) -> Vec<u8> {
    key.public_key().as_ref().to_vec()
}

fn sign(key: &Ed25519KeyPair, text: &str) -> String {
    STANDARD.encode(key.sign(text.as_bytes()))
}

fn manifest(version: &str) -> String {
    let sha512 = STANDARD.encode(Sha512::digest(APP));
    format!(
        "version: {version}\nfiles:\n  - url: hydra.AppImage\n    sha512: {sha512}\n    size: {}\n",
        APP.len()
    )
}

/// Serves `files` by path and counts the requests.
struct Feed {
    url: String,
    requests: Arc<AtomicUsize>,
}

fn feed(files: &[(&str, &[u8])]) -> Feed {
    let files: HashMap<String, Vec<u8>> = files
        .iter()
        .map(|(name, body)| (format!("/{name}"), body.to_vec()))
        .collect();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            let lines: Vec<String> = BufReader::new(stream.try_clone().unwrap())
                .lines()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .collect();
            let path = lines[0].split(' ').nth(1).unwrap();
            let (status, body) = match files.get(path) {
                Some(body) => ("200 OK", body.as_slice()),
                None => ("404 Not Found", b"".as_slice()),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    Feed { url, requests }
}

fn config(feed: &Feed, public_keys: Vec<Vec<u8>>) -> Config {
    Config {
        feed_url: Some(feed.url.clone()),
        public_keys,
        releases_feed: None,
    }
}

fn target() -> Target {
    Target::AppImage {
        path: PathBuf::from("/nonexistent/hydra.AppImage"),
    }
}

fn check(config: &Config) -> Result<Option<Release>, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    hydra_update::check(&hydra_update::client(), config, &target(), CURRENT)
}

/// An empty folder of its own below the system's temporary folder.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("hydra-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn each_trusted_key_is_accepted() {
    let (main, spare) = (key(), key());
    let text = manifest("5.0.1");
    for signer in [&main, &spare] {
        let feed = feed(&[
            ("latest-linux.yml", text.as_bytes()),
            ("latest-linux.yml.sig", sign(signer, &text).as_bytes()),
        ]);
        let release = check(&config(&feed, vec![public(&main), public(&spare)]))
            .unwrap()
            .expect("the update is offered");
        assert_eq!(release.version(), "5.0.1");
        assert_eq!(release.url, format!("{}/hydra.AppImage", feed.url));
    }
}

#[test]
fn a_missing_signature_is_refused() {
    let main = key();
    let text = manifest("5.0.1");
    let feed = feed(&[("latest-linux.yml", text.as_bytes())]);
    let error = check(&config(&feed, vec![public(&main)])).unwrap_err();
    assert!(error.contains(".sig: HTTP 404"), "{error}");
}

#[test]
fn an_unknown_key_is_refused() {
    let text = manifest("5.0.1");
    let feed = feed(&[
        ("latest-linux.yml", text.as_bytes()),
        ("latest-linux.yml.sig", sign(&key(), &text).as_bytes()),
    ]);
    let error = check(&config(&feed, vec![public(&key()), public(&key())])).unwrap_err();
    assert_eq!(error, "update signature does not match");
}

#[test]
fn a_changed_manifest_is_refused() {
    let main = key();
    let signature = sign(&main, &manifest("5.0.1"));
    let feed = feed(&[
        ("latest-linux.yml", manifest("5.0.2").as_bytes()),
        ("latest-linux.yml.sig", signature.as_bytes()),
    ]);
    let error = check(&config(&feed, vec![public(&main)])).unwrap_err();
    assert_eq!(error, "update signature does not match");
}

#[test]
fn a_build_without_a_key_asks_nothing() {
    let text = manifest("5.0.1");
    let feed = feed(&[
        ("latest-linux.yml", text.as_bytes()),
        ("latest-linux.yml.sig", sign(&key(), &text).as_bytes()),
    ]);
    let error = check(&config(&feed, Vec::new())).unwrap_err();
    assert_eq!(error, "this build has no update key");
    assert_eq!(feed.requests.load(Ordering::SeqCst), 0);
}

#[test]
fn a_prerelease_and_an_old_version_are_not_offered() {
    let main = key();
    for version in ["5.1.0-beta.1", "5.0.0", "4.4.4"] {
        let text = manifest(version);
        let feed = feed(&[
            ("latest-linux.yml", text.as_bytes()),
            ("latest-linux.yml.sig", sign(&main, &text).as_bytes()),
        ]);
        let found = check(&config(&feed, vec![public(&main)])).unwrap();
        assert!(found.is_none(), "{version}");
    }
}

#[test]
fn a_signed_update_installs_and_a_changed_file_does_not() {
    let main = key();
    let text = manifest("5.0.1");
    let feed = feed(&[
        ("latest-linux.yml", text.as_bytes()),
        ("latest-linux.yml.sig", sign(&main, &text).as_bytes()),
        ("hydra.AppImage", APP),
    ]);
    let config = config(&feed, vec![public(&main)]);
    let release = check(&config).unwrap().unwrap();
    for changed in [false, true] {
        let folder = Folder::new(if changed { "changed" } else { "signed" });
        let updater = folder.path().join("updater");
        let installed = folder.path().join("hydra.AppImage");
        std::fs::write(&installed, b"old").unwrap();
        let target = Target::AppImage {
            path: installed.clone(),
        };
        let file = download::download(
            &hydra_update::client(),
            &release,
            &updater,
            &mut |_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        stage::stage(&updater, &release, &file, &target).unwrap();
        if changed {
            std::fs::write(&file, b"another AppImage").unwrap();
        }
        let staged = stage::read(&updater).unwrap();
        let result = apply::apply(&updater, &staged, &target, false, CURRENT, &config);
        assert_eq!(result.is_err(), changed);
        let expected = if changed { b"old".as_slice() } else { APP };
        assert_eq!(std::fs::read(&installed).unwrap(), expected);
    }
}

#[test]
fn a_staged_update_of_another_build_is_dropped() {
    let (main, other) = (key(), key());
    let text = manifest("5.0.1");
    let config = Config {
        public_keys: vec![public(&main)],
        ..Config::default()
    };
    let foreign = Signed {
        signature: sign(&other, &text),
        manifest: text,
    };
    for signed in [None, Some(foreign)] {
        let folder = Folder::new("foreign");
        let file = folder.path().join("staged.AppImage");
        std::fs::write(&file, APP).unwrap();
        let staged = Staged {
            version: "5.0.1".into(),
            kind: Kind::AppImage,
            path: file,
            signed,
        };
        let record = folder.path().join("staged.json");
        std::fs::write(&record, serde_json::to_vec(&staged).unwrap()).unwrap();
        assert!(apply::waiting(folder.path(), CURRENT, &config).is_none());
        assert!(!record.exists());
        assert!(apply::apply(folder.path(), &staged, &target(), false, CURRENT, &config).is_err());
    }
}
