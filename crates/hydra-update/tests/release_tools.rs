//! The scripts in tools/release write what the updater reads.
#![cfg(target_os = "linux")]
#![allow(clippy::disallowed_methods, reason = "a test, never in the launcher")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use hydra_update::{manifest, verify};

fn tool(name: &str) -> Command {
    Command::new(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/release")
            .join(name),
    )
}

fn succeeds(output: &Output) -> String {
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    String::from_utf8(output.stdout.clone()).unwrap()
}

/// The private key's PEM and the public key that the script prints.
fn new_keys(file: &Path) -> (String, String) {
    let printed = succeeds(&tool("new-keys.sh").arg(file).output().unwrap());
    let public = printed.lines().find_map(|l| l.strip_prefix("public key: "));
    (
        std::fs::read_to_string(file).unwrap(),
        public.unwrap().to_string(),
    )
}

#[test]
fn a_release_signed_with_new_keys_verifies() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("hydra-release-tools-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (main, main_public) = new_keys(&dir.join("main.pem"));
    let (spare, spare_public) = new_keys(&dir.join("spare.pem"));
    let (other, _) = new_keys(&dir.join("other.pem"));
    let again = tool("new-keys.sh")
        .arg(dir.join("main.pem"))
        .output()
        .unwrap();
    assert!(!again.status.success(), "an existing key is overwritten");

    let appimage = dir.join("hydralauncher-5.0.4.AppImage");
    std::fs::write(&appimage, b"an AppImage").unwrap();
    let env = dir.join("env");
    let text = format!(
        "HYDRA_UPDATE_PUBLIC_KEY={main_public}\nHYDRA_UPDATE_SPARE_PUBLIC_KEY={spare_public}\n"
    );
    std::fs::write(&env, text).unwrap();
    let sign = |key: &str| {
        tool("sign-release.sh")
            .arg(&appimage)
            .arg("5.0.4")
            .arg(&env)
            .env("HYDRA_UPDATE_PRIVATE_KEY", key)
            .output()
            .unwrap()
    };
    assert!(!sign(&other).status.success(), "a key of no build signs");
    let keys: Vec<Vec<u8>> = [&main_public, &spare_public]
        .iter()
        .map(|key| verify::public_key(key).unwrap().unwrap())
        .collect();
    for key in [&main, &spare] {
        succeeds(&sign(key));
        let text = std::fs::read_to_string(dir.join("latest-linux.yml")).unwrap();
        let signature = std::fs::read_to_string(dir.join("latest-linux.yml.sig")).unwrap();
        verify::check_signature(text.as_bytes(), &signature, &keys).unwrap();
        let info = manifest::parse(&text).unwrap();
        assert_eq!(info.version, "5.0.4");
        let file = manifest::pick(&info.files, &["AppImage"], false).unwrap();
        assert_eq!(file.url, "hydralauncher-5.0.4.AppImage");
        assert_eq!(file.size, Some(11));
        assert_eq!(file.sha512, verify::sha512_file(&appimage).unwrap());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
