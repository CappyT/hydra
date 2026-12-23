//! Tells the user why a game or an installer did not start.

use gpui::App;

use crate::app::tr;
use crate::components::toast;

/// Long enough to read which tool is missing.
const DURATION_MS: u64 = 15_000;

/// Shows the reason on the desktop and in Big Picture.
pub fn show(reason: &str, cx: &mut App) {
    log::error!("not started: {reason}");
    let title = tr("fork.launch_refused_title");
    toast::error_with(title.clone(), reason.to_string(), DURATION_MS, cx);
    crate::big_picture::launch_refused(title, reason, cx);
}

/// [`show`] from a worker thread.
pub fn report(reason: String) {
    crate::ui_thread::invoke(move |cx| show(&reason, cx));
}
