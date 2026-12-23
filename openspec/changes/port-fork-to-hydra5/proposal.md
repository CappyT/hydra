# Proposal

## Why

Upstream ended the Electron app and continues as Hydra 5, a Rust/GPUI app. Hydra 5.0.3 starts games, installers, recompiled ports and archive tools with the full rights of the user: it has no sandbox of any kind. The fork needs its containment, local saves and accountless mode on the new code base, or it stays on a code base that gets no upstream fixes.

## What Changes

- The fork moves to the code of tag `v5.0.3`, on branch `hydra5`. `main` stays on Electron until the acceptance gate of this change passes.
- Every program that a download or a remote server controls runs in the fork's sandbox: games, installers, recompiled ports and their tools, prefix tools, 7-Zip.
- **BREAKING** (against upstream 5.0.3): code surface that the Electron fork does not have stays off. This covers the in-game overlay and its Vulkan layer, the achievement hook and Wine helper, UniverseLAN, the Uplay and EA emulator setup, Epic and Legendary, the `steam://` launch, runtime umu updates, analytics, update health reports and the Recap advertisement.
- The Decky plugin update at startup, which runs remote code as root without a signature, stays off.
- Video, AVIF and in-place archive extraction move out of the launcher process into a helper that runs in the sandbox without network and without the home folder.
- Account features stay in the code and are gated. Collections, achievements, RetroAchievements, SteamGridDB and pins work without an account.
- Save backups use the fork's format and rules, so backups made by the Electron fork stay usable.
- Updates come from the releases of `CappyT/hydra`, with a mandatory signature.
- **BREAKING**: the migration goes one way. Hydra 5 takes over games, prefixes, sandbox homes and backups of the Electron profile, and the Electron app is not used after it.

## Capabilities

### New Capabilities

- `game-sandbox`: what a sandboxed process can see and do, the permissions a game can hold, and the refusal of a launch when a protection cannot be set up.
- `launch-routing`: which programs must run in the sandbox and which entry points exist.
- `extraction-isolation`: how archives are listed and extracted.
- `launcher-trust`: what the launcher accepts from files, processes and links that a hostile program controls.
- `media-isolation`: where remote images and video are decoded.
- `accountless-mode`: what is hidden, what stays available and what the launcher sends without an account.
- `local-saves`: save backup, restore and cross-device rules.
- `local-achievements`: achievement detection, storage and RetroAchievements without an account.
- `release-integrity`: bundled binaries, runtime downloads and launcher updates.
- `profile-migration`: one-way import of the Electron profile.

### Modified Capabilities

None. The repository has no specs yet.

## Impact

- New crates: `hydra-sandbox` (profile, seccomp, egress, audio, spawn), `hydra-local-save` (backups), `hydra-helper` (isolated decode and extraction), `hydra-webview` (browser engine for one download host). Removed: the calls to `hydra-save-stats`, whose source upstream deleted.
- Changed crates: `hydra-launch`, `hydra-emulators`, `hydra-archive`, `hydra-core`, `hydra-gpui`, `hydra-media`, `hydra-update`, `hydra-downloads`.
- Host tools: bwrap, pasta, iproute2, nftables, util-linux, pipewire-pulse and gamescope, as in the Electron fork.
- `hydra-sandbox-probe` stays the external judge of the sandbox. Its contract does not change.
- License: Apache-2.0 with the Commons Clause in place of MIT.
