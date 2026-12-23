//! Key and sublevel names. The ones the Electron app also uses match its
//! database, so an imported database reads as is.

pub const GAMES: &str = "games";
pub const USER: &str = "user";
pub const AUTH: &str = "auth";
pub const GAME_SHOP_ASSETS: &str = "gameShopAssets";
pub const ARTWORK_SELECTION: &str = "artworkSelection";
pub const GAME_STATS_CACHE: &str = "gameStatsAssets";
pub const CATALOGUE_NAMES_CACHE: &str = "catalogueNamesCache";
pub const GAME_SHOP_CACHE: &str = "gameShopCache";
pub const DOWNLOADS: &str = "downloads";
pub const DOWNLOAD_LAYOUT_STATE: &str = "downloadLayoutState";
pub const USER_PREFERENCES: &str = "userPreferences";
pub const LANGUAGE: &str = "language";
pub const SCREEN_STATE: &str = "screenState";
pub const DOWNLOAD_SOURCES: &str = "downloadSources";
pub const DOWNLOAD_SOURCES_CHECK_BASELINE: &str = "downloadSourcesCheckBaseline";
pub const DOWNLOAD_SOURCES_SINCE_VALUE: &str = "downloadSourcesSinceValue";
pub const LOCAL_NOTIFICATIONS: &str = "localNotifications";
pub const COMMON_REDIST_PASSED: &str = "commonRedistPassed";
/// The app version that last installed the WebView2 runtime on its own
/// (once per version).
pub const WEBVIEW2_AUTO_INSTALL: &str = "webview2AutoInstall";
pub const EMULATORS: &str = "emulators";
pub const RETROARCH: &str = "retroarch";
pub const RETROACHIEVEMENTS_EMULATOR_ACCOUNT: &str = "retroachievements-emulator-account";
pub const SOCIAL_WINDOWS_SESSION: &str = "social-windows-session";
pub const SOCIAL_WINDOWS_BOUNDS: &str = "social-windows-bounds";
pub const PENDING_ACHIEVEMENT_SOUVENIRS: &str = "pending-achievement-souvenirs";
pub const PENDING_GROUPED_ACHIEVEMENT_SOUVENIRS: &str = "pending-grouped-achievement-souvenirs";
pub const LOCAL_SOUVENIR_ASSETS: &str = "local-souvenir-assets";
pub const SCREENSHOTS: &str = "screenshots";
pub const SCREENSHOTS_FEATURE_ENABLED: &str = "screenshotsFeatureEnabled";
pub const GLOBAL_TRACKERS_URL_CACHE: &str = "globalTrackersUrlCache";
pub const PS2_MEMORY_CARD_SAVES: &str = "ps2MemoryCardSaves";
pub const PS1_MEMORY_CARD_SAVES: &str = "ps1MemoryCardSaves";
pub const CLOUD_SAVE_LOCAL_HASH_CACHE: &str = "cloud-save-local-hash-cache";
pub const CLOUD_SAVE_PREFIX_GENERATIONS: &str = "cloud-save-prefix-generations";
pub const CLOUD_SAVE_SYNC_ANCHORS: &str = "cloud-save-sync-anchors";
pub const CLOUD_SAVE_AUTOMATIC_SYNC_SETTINGS: &str = "cloud-save-automatic-sync-settings";
pub const CLOUD_SAVE_CUSTOM_PATHS: &str = "cloud-save-custom-paths";
pub const CLOUD_SAVE_EMULATOR_DESTINATIONS: &str = "cloud-save-emulator-destinations";
pub const CLOUD_SAVE_RETROARCH_BINDINGS: &str = "cloud-save-retroarch-bindings";
pub const CLOUD_SAVE_PENDING_DELETIONS: &str = "cloud-save-pending-deletions";
/// Per "userId:shop:objectId": the save files and document of the last save
/// stats run (`hydra-gpui` services::save_stats).
pub const SAVE_STATS_SENT: &str = "save-stats-sent";
/// Per user id: the account ids (SteamID64) that decrypted save files in
/// earlier save stats runs, most recent first (`hydra-gpui`
/// services::save_stats). Parser hints only; never sent anywhere.
pub const SAVE_STATS_ACCOUNTS: &str = "save-stats-accounts";
/// Per user id: key fingerprints of encrypted save files that no account id
/// opened in a search of the whole account space (an Epic copy), most recent
/// first (`hydra-gpui` services::save_stats). Parser hints that skip that
/// search next time; never sent anywhere.
pub const SAVE_STATS_KEYLESS: &str = "save-stats-keyless";
pub const STEAM_SYNC_RUN: &str = "steamSyncRun";
pub const CHAT_NOTIFICATION_CURSOR: &str = "chatNotificationCursor";
pub const LEADERBOARD_NOTIFICATIONS_SHOWN: &str = "leaderboardNotificationsShown";
pub const RECOMPILATION_INSTALLS: &str = "recompilationInstalls";
/// Definitions and unlocks by game, as the Electron fork stores them.
pub const GAME_ACHIEVEMENTS: &str = "gameAchievements";
/// The collections of the user, by id. Upstream keeps them on the server.
pub const GAME_COLLECTIONS: &str = "gameCollections";
/// Game, name and icon of an installed port. The marker in its folder is not
/// trusted, because the port can write it.
pub const RECOMPILATION_DETAILS: &str = "recompilationDetails";
/// The ROM choice of a port by its install folder. It is not in that folder,
/// because the port could change which file the launcher gives it.
pub const RECOMPILATION_ROM_CHOICES: &str = "recompilationRomChoices";
/// Trophies to take out of the files of a port before its next start.
pub const RECOMPILATION_TROPHY_RESETS: &str = "recompilationTrophyResets";
pub const THEMES: &str = "themes";

/// The Electron app's `localStorage` (sidebar width, filters, …), imported
/// once from Chromium's storage and kept here afterwards.
pub const LOCAL_STORAGE: &str = "localStorage";
pub const DATABASE_COMPACTED_SIZE: &str = "neoDatabaseCompactedSize";

/// A game's key: `<shop>:<objectId>`.
/// Whether an id can be one part of a path or of a line in a file. The ids come
/// from a server, and prefixes, icons and shortcuts are named after them.
pub fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id != "."
        && id != ".."
        && !id
            .chars()
            .any(|c| matches!(c, '/' | '\\') || c.is_control())
}

/// Whether a record with this key may be in the library.
pub(crate) fn is_safe_game_key(key: &str) -> bool {
    match key.split_once(':') {
        Some((shop, id)) => is_safe_id(shop) && is_safe_id(id),
        None => is_safe_id(key),
    }
}

pub fn game(shop: &str, object_id: &str) -> String {
    format!("{shop}:{object_id}")
}

/// A game's shop cache key: `<shop>:<objectId>:<language>`.
pub fn game_shop_cache_item(shop: &str, object_id: &str, language: &str) -> String {
    format!("{shop}:{object_id}:{language}")
}
