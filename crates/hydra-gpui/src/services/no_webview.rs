//! The web page windows of a build without the feature `webview`: the launcher
//! does not link WebKitGTK, and each function reports "not available". The
//! signatures are the ones of the modules that `services` declares under the
//! feature.

const MISSING: &str = "this build has no web view";

pub mod auth_window {
    use gpui::App;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Page {
        SignIn,
        UpdateEmail,
        UpdatePassword,
        TwoFactor,
        TwoFactorSetup,
    }

    pub fn open(page: Page, _: &mut App) {
        log::warn!("auth window {page:?}: {}", super::MISSING);
    }

    pub fn dev_sign_in_again(_: &mut App) {
        log::warn!("auth window: {}", super::MISSING);
    }
}

pub mod epic_auth_window {
    use gpui::App;

    #[allow(dead_code)]
    pub enum Outcome {
        Code(String),
        Cancelled,
        Failed(&'static str),
    }

    pub fn open(
        operation: &str,
        on_outcome: impl Fn(String, Outcome, &mut App) + 'static,
        cx: &mut App,
    ) {
        log::warn!("epic sign-in: {}", super::MISSING);
        on_outcome(operation.to_string(), Outcome::Failed("auth-failed"), cx);
    }

    pub fn current_page() -> Option<String> {
        None
    }

    pub fn dev_load_redirect() {}

    pub fn is_open() -> bool {
        false
    }

    pub fn close_soon() {}

    pub fn dev_open(_: &mut App) {
        log::warn!("epic sign-in: {}", super::MISSING);
    }
}

#[cfg(not(target_os = "linux"))]
pub mod hoster_browser {
    use gpui::App;

    /// No browser is set, so the hoster answers with its page error.
    pub fn init(_: &std::path::Path) {}

    pub fn run_if_requested() {}

    pub fn dev_probe(_: String, _: &mut App) {
        log::warn!("hoster page: {}", super::MISSING);
    }
}

pub mod hydra_cloud_page {
    use std::sync::Arc;

    use gpui::{App, RenderImage, Window};

    pub fn exists() -> bool {
        false
    }

    pub fn loaded() -> bool {
        false
    }

    pub fn create(_: String, _: String, on_failed: fn(&mut App), cx: &mut App) {
        log::warn!("Hydra Cloud page: {}", super::MISSING);
        on_failed(cx);
    }

    pub fn reset(_: &mut App) {}

    pub fn set_frame(_: (f32, f32, f32, f32), _: &mut Window) {}

    pub fn main_moved() {}

    pub fn sync(_: &str, _: &str) {}

    pub fn show() {}

    pub fn hide(_: &mut App) {}

    pub fn capture() -> Option<Arc<RenderImage>> {
        None
    }
}

pub mod steam_openid {
    use gpui::App;
    use hydra_core::integrations::OpenIdReturn;

    pub fn open(_: &str, cx: &mut App) {
        log::warn!(target: "steam-sync", "Steam sign-in: {}", super::MISSING);
        crate::pages::settings::integrations::on_steam_openid_return(
            OpenIdReturn::Error("generic"),
            cx,
        );
    }

    pub fn close(_: &mut App) {}
}

pub mod steam_page_helper {
    use std::path::PathBuf;

    use serde_json::Value;

    use crate::services::steam_browser::PageRead;

    pub struct Session;

    impl Session {
        pub fn open(
            _: &str,
            _: Option<PathBuf>,
            _: &str,
            _: &dyn Fn() -> bool,
        ) -> Result<Self, String> {
            Err(super::MISSING.into())
        }

        pub fn evaluate(&mut self, _: &str, _: &dyn Fn() -> bool) -> Result<Value, String> {
            Err(super::MISSING.into())
        }
    }

    pub fn read(
        _: &str,
        _: &str,
        _: &[&str],
        _: Option<PathBuf>,
        _: &str,
        _: &dyn Fn() -> bool,
    ) -> Result<PageRead, String> {
        Err(super::MISSING.into())
    }

    pub fn run_if_requested() {}
}
