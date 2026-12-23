//! What this fork turns off. Each constant is checked at the entry function of
//! its feature. The code stays, so that upstream merges stay small.

/// No Hydra account: signed out everywhere, no account request, no account
/// screen.
pub const ACCOUNTLESS: bool = true;

/// Screens and actions that upstream shows only to a signed-in user, and that
/// this fork serves from the disk.
pub fn local_features(signed_in: bool) -> bool {
    signed_in || ACCOUNTLESS
}

/// The flags of `GET /features` that may turn something on. A flag that
/// upstream adds later is off until a review puts it here.
const ALLOWED_FEATURES: [&str; 7] = [
    "ALLDEBRID",
    "CHECK_DOWNLOAD_WRITE_PERMISSION",
    "IN_PLACE_ARCHIVE_EXTRACTION",
    "MULTIPART_HOSTER_DOWNLOADS",
    "PREMIUMIZE",
    "RECOMPILATIONS",
    "TORBOX",
];

/// Flags whose local part needs no server. The upload, the comments and the
/// community of the screenshots stay off.
pub fn feature_is_local(name: &str) -> bool {
    ACCOUNTLESS && name == "SCREENSHOTS"
}

pub fn feature_allowed(name: &str) -> bool {
    !ACCOUNTLESS || ALLOWED_FEATURES.contains(&name)
}

/// The answer of `path`, without the flags that are not allowed.
pub(crate) fn filter_answer(path: &str, mut answer: serde_json::Value) -> serde_json::Value {
    if path.split('?').next() == Some("/features")
        && let Some(names) = answer.as_array_mut()
    {
        names.retain(|name| name.as_str().is_some_and(feature_allowed));
    }
    answer
}

/// The in-game overlay and its Vulkan layer: a channel from the game back into
/// the launcher.
pub const OVERLAY: bool = false;
/// The achievement hook and its Wine helper: code that Hydra puts into a game.
pub const ACHIEVEMENT_HOOK: bool = false;
/// Replaces files of a game with a downloaded library and runs its server.
pub const UNIVERSELAN: bool = false;
/// Writes the settings of the Uplay and EA emulators into a game folder.
pub const STORE_EMULATOR_SETUP: bool = false;
/// Epic through Legendary: its own runtime, without a sandbox.
pub const EPIC: bool = false;
/// `steam://` hands the game to the Steam client, which has no sandbox.
pub const STEAM_PROTOCOL: bool = false;
/// A Steam shortcut starts the game itself, without a sandbox. Without this it
/// starts Hydra with the link of the game.
pub const STEAM_STARTS_GAMES: bool = false;
/// Installs and updates remote code as root without a signature.
pub const DECKY_PLUGIN: bool = false;
/// Replaces the pinned umu with a newer release at run time.
pub const UMU_UPDATES: bool = false;
/// pkexec to end a process.
pub const ELEVATION: bool = false;
/// Usage analytics and update health reports.
pub const TELEMETRY: bool = false;
/// The Hydra Recap advertisement.
pub const RECAP: bool = false;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Each gate reads one of these. A merge must not turn one on by accident.
    #[test]
    fn the_disabled_features_are_off() {
        let off = [
            OVERLAY,
            ACHIEVEMENT_HOOK,
            UNIVERSELAN,
            STORE_EMULATOR_SETUP,
            EPIC,
            STEAM_PROTOCOL,
            STEAM_STARTS_GAMES,
            DECKY_PLUGIN,
            UMU_UPDATES,
            ELEVATION,
            TELEMETRY,
            RECAP,
        ];
        assert_eq!(off, [false; 12]);
    }

    #[test]
    fn only_reviewed_flags_pass() {
        // every flag of v5.0.3 and one of the future, all served as on
        let served = json!([
            "ALLDEBRID",
            "CHAT_IMAGES",
            "CHECK_DOWNLOAD_WRITE_PERMISSION",
            "GAMIFICATION",
            "GAMIFICATION_SHOP",
            "GAME_LEADERBOARDS_EXTENDED",
            "GLOBAL_LEADERBOARDS",
            "IN_PLACE_ARCHIVE_EXTRACTION",
            "LEADERBOARD_BADGES",
            "LEADERBOARD_REPORTS",
            "MULTIPART_HOSTER_DOWNLOADS",
            "PREMIUMIZE",
            "RECAP_2026_TAKEOVER",
            "RECOMPILATIONS",
            "RECOMPILATION_CLOUD_SAVES",
            "SCREENSHOTS",
            "SCREENSHOT_COMMENTS",
            "SOMETHING_NEW",
            "TORBOX",
            5
        ]);
        let passed = filter_answer("/features", served.clone());
        assert_eq!(passed, json!(ALLOWED_FEATURES));
        assert_eq!(filter_answer("/features?x=1", served.clone()), passed);
        assert_eq!(filter_answer("/other", served.clone()), served);
    }
}
