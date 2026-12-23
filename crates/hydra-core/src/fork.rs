//! What this fork turns off. Each constant is checked at the entry function of
//! its feature. The code stays, so that upstream merges stay small.

/// No Hydra account: signed out everywhere, no account request, no account
/// screen.
pub const ACCOUNTLESS: bool = true;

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
/// Installs and updates remote code as root without a signature.
pub const DECKY_PLUGIN: bool = false;
/// Replaces the pinned umu with a newer release at run time.
pub const UMU_UPDATES: bool = false;
/// pkexec to end a process.
pub const ELEVATION: bool = false;
