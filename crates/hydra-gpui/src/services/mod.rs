//! Background work: each module drives a hydra-* crate and reports to the
//! UI through `ui_thread`.

pub mod achievement_export;
pub mod achievement_setup;
pub mod achievements;
pub mod analytics;
pub mod app_update;
pub mod auth;
#[cfg(all(feature = "webview", target_os = "linux"))]
pub mod auth_gtk;
#[cfg(feature = "webview")]
pub mod auth_window;
pub mod autolaunch;
pub mod backup_controls;
pub mod chat;
pub mod checkout;
pub mod classics;
pub mod classics_scan;
pub mod cloud_saves;
pub mod collection_modals;
pub mod collections;
pub mod common_redist;
pub mod containment;
pub mod decky;
pub mod deeplink;
pub mod deleting;
pub mod download_indicator;
pub mod downloads;
pub mod electron_cleanup;
pub mod epic;
pub mod epic_artwork_queue;
#[cfg(feature = "webview")]
pub mod epic_auth_window;
pub mod epic_launch;
pub mod epic_linux;
pub mod epic_managed;
pub mod error_screen;
pub mod favorites;
pub mod features;
pub mod feedback;
pub mod file_dialog;
pub mod file_icon;
pub mod game_assets;
pub mod game_menu;
pub mod game_shortcuts;
pub mod game_transfer;
pub mod games;
pub mod gamification;
pub mod help;
// Linux: the page runs in hydra-webview, so it needs no engine here
#[cfg(any(target_os = "linux", feature = "webview"))]
#[cfg_attr(target_os = "linux", path = "hoster_browser/linux.rs")]
pub mod hoster_browser;
pub mod installer;
pub mod instance;
pub mod launch_error;
pub mod leaderboard_notifications;
pub mod leaderboards;
pub mod library_sync;
pub mod local_saves;
pub mod main_window;
pub mod mem_stats;
pub mod network_watch;
#[cfg(not(feature = "webview"))]
mod no_webview;
pub mod notifications;
pub mod notify;
pub mod package_probe;
pub mod power_save;
pub mod prefs;
pub mod ps4_pkg;
pub mod quit;
pub mod realtime;
pub mod rendering;
pub mod social;
pub mod steam_browser;
pub mod steam_executable_check;
pub mod steam_install_watch;
#[cfg(feature = "webview")]
pub mod steam_openid;
#[cfg(all(feature = "webview", target_os = "linux"))]
pub mod steam_page_helper;
pub mod steam_sessions;
pub mod steam_shortcuts;
pub mod steam_sync;
pub mod support;
pub mod taskbar_badge;
pub mod taskbar_identity;
pub mod torrent;
pub mod tray;
#[cfg(windows)]
pub mod tray_menu;
#[cfg(feature = "webview")]
pub mod webview_host;
#[cfg(windows)]
pub mod webview_runtime;

#[cfg(all(not(feature = "webview"), not(target_os = "linux")))]
pub use no_webview::hoster_browser;
#[cfg(not(feature = "webview"))]
pub use no_webview::{
    auth_window, epic_auth_window, hydra_cloud_page, steam_openid, steam_page_helper,
};
