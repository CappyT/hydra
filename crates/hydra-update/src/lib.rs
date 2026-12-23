//! Hydra's auto-updater.
//!
//! - **Release feed**: hydra-api's `GET /neo/releases` ([`releases`]) is off
//!   in the fork.
//! - **Rollback** ([`health`]): the old files stay until the new build ran a
//!   minute or quit cleanly; one that keeps dying is undone.
//! - **Feed**: [`FEED_URL`], the newest full release of the fork on GitHub,
//!   with electron-builder's update info file `latest-linux.yml`, next to the
//!   release files it names. Nothing at run time changes it.
//! - **Check**: the platform's file, its version against ours (semver, no
//!   downgrades, no prereleases), the release file for this platform.
//! - **Verify**: the info file's Ed25519 signature (`<file>.sig`) by the main
//!   or the spare key of the build, and the download's sha512 against the info
//!   file. A build without a key never updates. The signed info file stays with
//!   the staged update and is verified again before the install.
//! - **Download** into `updater/pending` in Hydra's data folder
//!   (`update-info.json`: a finished download is reused), then **stage**:
//!   the Windows zip is unpacked into `updater/staged/<version>`; a Linux
//!   AppImage is staged as it is.
//! - **Install** when the app quits or restarts: Windows swaps the app
//!   folder's files (the running files are renamed out of the way, then
//!   removed by the next start), Linux replaces the AppImage. A restart
//!   starts the new build with `--updated-from <pid>`, which waits for this
//!   process to exit before it takes the single-instance lock.

pub mod apply;
pub mod download;
pub mod health;
pub mod manifest;
pub mod releases;
pub mod stage;
pub mod verify;

use std::path::{Path, PathBuf};

/// The folder with the update info file and the release files. GitHub's
/// `latest` leaves out drafts and prereleases.
pub const FEED_URL: &str = "https://github.com/CappyT/hydra/releases/latest/download";

/// The feed and the keys it is trusted by.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub feed_url: Option<String>,
    /// The main and the spare key; empty: no update.
    pub public_keys: Vec<Vec<u8>>,
    /// hydra-api's `/neo/releases`.
    pub releases_feed: Option<String>,
}

impl Config {
    /// The build's values. The environment is not read: a program that changes
    /// it must not choose what gets installed.
    pub fn built() -> Result<Config, String> {
        let mut public_keys = Vec::new();
        for key in [
            env!("HYDRA_BUILD_HYDRA_UPDATE_PUBLIC_KEY"),
            env!("HYDRA_BUILD_HYDRA_UPDATE_SPARE_PUBLIC_KEY"),
        ] {
            public_keys.extend(verify::public_key(key)?);
        }
        Ok(Config {
            feed_url: Some(FEED_URL.to_string()),
            public_keys,
            releases_feed: None,
        })
    }

    /// The page the manual-only card opens: the GitHub release page behind a
    /// `releases/latest/download` feed.
    pub fn releases_page(&self) -> Option<String> {
        let feed = self.feed_url.as_deref()?.trim_end_matches('/');
        feed.strip_suffix("/download")
            .filter(|page| page.contains("github.com/") && page.ends_with("/releases/latest"))
            .map(str::to_string)
    }
}

/// This platform's update info file: `latest` plus the platform suffix
/// electron-builder publishes.
pub fn channel_file() -> &'static str {
    if cfg!(windows) {
        "latest.yml"
    } else if cfg!(target_os = "macos") {
        "latest-mac.yml"
    } else if cfg!(target_arch = "aarch64") {
        "latest-linux-arm64.yml"
    } else {
        "latest-linux.yml"
    }
}

/// How this copy of the app can be updated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Windows: the app folder (`hydra.exe` and its DLLs) is replaced from
    /// the release zip.
    Folder { dir: PathBuf, exe_name: String },
    /// Linux: the AppImage file the app runs from (`$APPIMAGE`).
    AppImage { path: PathBuf },
    /// Only a link to the release page: macOS, a read-only Windows install,
    /// Linux outside an AppImage (.deb, Flatpak), and Hydra's dev builds.
    /// Everything else installs every update: they aren't optional.
    Manual { reason: String },
}

impl Target {
    pub fn can_install(&self) -> bool {
        !matches!(self, Target::Manual { .. })
    }

    /// The release files this target installs, in order of preference.
    pub fn extensions(&self) -> &'static [&'static str] {
        match self {
            // a folder update, else an NSIS-style installer
            Target::Folder { .. } => &["zip", "exe"],
            Target::AppImage { .. } => &["AppImage"],
            Target::Manual { .. } => {
                if cfg!(windows) {
                    &["zip", "exe"]
                } else if cfg!(target_os = "macos") {
                    &["dmg", "zip"]
                } else {
                    &["AppImage", "deb", "rpm"]
                }
            }
        }
    }
}

/// A cargo output folder (`target/debug`): never installed over.
pub fn is_cargo_output(dir: &Path) -> bool {
    dir.join(".fingerprint").is_dir() && dir.join("deps").is_dir()
}

fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".hydra-update-probe-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Where this copy installs updates. `HYDRA_UPDATE_INSTALL_DIR` (Windows)
/// and `APPIMAGE` (Linux) point the install at a fixture in tests.
pub fn detect_target() -> Target {
    let manual = |reason: &str| Target::Manual {
        reason: reason.into(),
    };
    if cfg!(target_os = "macos") {
        return manual("macOS installs updates from the release page");
    }
    if cfg!(windows) {
        let exe = std::env::current_exe().ok();
        let exe_name = exe
            .as_ref()
            .and_then(|e| e.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "hydra.exe".into());
        let (dir, overridden) = match std::env::var_os("HYDRA_UPDATE_INSTALL_DIR") {
            Some(dir) => (PathBuf::from(dir), true),
            None => match exe.as_ref().and_then(|e| e.parent()) {
                Some(dir) => (dir.to_path_buf(), false),
                None => return manual("no executable path"),
            },
        };
        if !overridden && is_cargo_output(&dir) {
            return manual("development build");
        }
        if !writable(&dir) {
            return manual("the install folder is read-only");
        }
        return Target::Folder { dir, exe_name };
    }
    match std::env::var_os("APPIMAGE") {
        Some(path) if !path.is_empty() => Target::AppImage {
            path: PathBuf::from(path),
        },
        _ => manual("not running from an AppImage"),
    }
}

/// An update the feed offers.
#[derive(Clone, Debug)]
pub struct Release {
    pub info: manifest::UpdateInfo,
    pub file: manifest::FileInfo,
    /// The file's resolved URL.
    pub url: String,
    pub file_name: String,
    /// The update info file as the feed signed it.
    pub signed: Option<releases::Signed>,
}

impl Release {
    pub fn version(&self) -> &str {
        &self.info.version
    }
}

/// The HTTP client for the feed and the downloads: no total timeout (a
/// download can take minutes), 30 s per read and connect.
pub fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent(concat!("HydraNeo-Updater/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(30))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_else(|_| reqwest::blocking::Client::new())
}

/// The feed's newer release for this target, if any.
pub fn check(
    client: &reqwest::blocking::Client,
    config: &Config,
    target: &Target,
    current_version: &str,
) -> Result<Option<Release>, String> {
    let feed = config
        .feed_url
        .as_deref()
        .ok_or_else(|| "no update feed configured".to_string())?;
    if config.public_keys.is_empty() {
        return Err("this build has no update key".to_string());
    }
    let info_url = manifest::resolve(feed, channel_file());
    let bytes = download::fetch(client, &info_url)?;
    let signature = download::fetch(client, &format!("{info_url}.sig"))?;
    let signature = String::from_utf8_lossy(&signature).into_owned();
    verify::check_signature(&bytes, &signature, &config.public_keys)?;
    let text = String::from_utf8(bytes).map_err(|_| "update info is not UTF-8".to_string())?;
    let info = manifest::parse(&text)?;
    if !manifest::is_newer(&info.version, current_version) {
        log::info!(
            "Update for version {current_version} is not available (latest version: {})",
            info.version
        );
        return Ok(None);
    }
    if manifest::version(&info.version).is_some_and(|v| !v.pre.is_empty()) {
        log::info!("Version {} is a prerelease, not offered", info.version);
        return Ok(None);
    }
    let files = info.file_list();
    let file = manifest::pick(&files, target.extensions(), cfg!(target_arch = "aarch64"))
        .cloned()
        .ok_or_else(|| format!("no release file for this platform in {}", info.version))?;
    let ext = file
        .url
        .rsplit('.')
        .next()
        .filter(|e| e.len() <= 8)
        .unwrap_or("bin");
    let file_name = manifest::safe_file_name(&file.url, ext);
    Ok(Some(Release {
        url: manifest::resolve(feed, &file.url),
        file,
        file_name,
        info,
        signed: Some(releases::Signed {
            manifest: text,
            signature,
        }),
    }))
}
