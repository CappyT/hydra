use std::path::Path;
use std::sync::{Arc, OnceLock};

use gpui::App;
use hydra_downloads::hosters::fuckingfast::{self, Browser};
use hydra_downloads::hosters::page::{self, PageBrowser};

static BROWSER: OnceLock<Arc<PageBrowser>> = OnceLock::new();

/// The page itself runs in `hydra-webview`, in the sandbox.
pub fn init(_user_data: &Path) {
    let browser = hydra_launch::contain::host_dirs_without_games()
        .map_err(std::io::Error::other)
        .and_then(page::browser);
    match browser {
        Ok(browser) => {
            let _ = BROWSER.set(browser.clone());
            fuckingfast::set_browser(browser);
        }
        Err(error) => log::error!("[FuckingFast] no page for this host: {error}"),
    }
}

pub fn dev_probe(url: String, cx: &mut App) {
    let Some(browser) = BROWSER.get() else {
        return;
    };
    cx.spawn(async move |_| {
        let loaded = browser.load(url).await;
        eprintln!("[hoster-browser] probe: load {loaded:?}");
        if matches!(loaded, Ok(Ok(()))) {
            eprintln!(
                "[hoster-browser] probe: title {:?}",
                browser.eval("document.title".into()).await
            );
        }
        browser.close();
    })
    .detach();
}
