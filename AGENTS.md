# AGENTS.md

Context file for coding agents working on this repository. Read this first;
deep operational detail lives in [docs/FORK.md](docs/FORK.md).

## What this project is

A **personal, Linux-only fork** of [hydralauncher/hydra](https://github.com/hydralauncher/hydra)
(Electron game launcher). Upstream replaced the Electron app with Hydra 5, a
native Rust/GPUI app, in v5.0. The fork's Hydra 5 line is on branch `main`.
This branch, `electron`, maintains the Electron code base from upstream's last
Electron state (see "Upstream status and releases" below). This fork layers on
top, in priority order:

1. **Sandboxing of launched games** (bubblewrap) — the owner runs untrusted
   Windows games via Wine/Proton and treats every game binary as hostile.
2. **Local save backups** (ludusavi artifact store) replacing Hydra Cloud,
   with Steam-Cloud-like sync semantics across devices.
3. **Local achievements** — detection was already client-side; metadata comes
   from anonymous endpoints.
4. **Linux-only packaging** — AppImage only; Windows/macOS code paths stay in
   the tree as dead code but are not built or shipped.
5. **De-account, NOT full offline** — everything requiring a Hydra *account*
   (auth, friends, profile sync, subscription gates, cloud artwork sync) is
   disabled behind the `ACCOUNTLESS` flag (`src/shared/`). Anonymous Hydra API
   calls (catalogue, download sources, assets CDN) stay.

Target hardware: Fedora desktop (AMD/Wayland/GNOME) and a Steam Deck
(gaming mode via `--big-picture --no-tray` launch options).

## Non-negotiable policies

- **Paranoia-first security defaults.** Every protection (sandbox, seccomp,
  network isolation, env scrub) ships **ON by default, opt-out**. Never
  disable a protection by default to dodge a regression — fix the regression.
- **Nothing may bypass the sandbox.** Every game-launch entry point (UI, tray,
  sidebar double-click, Steam shortcuts via deep link, CLI) must route through
  `launchGame` → `wrapWithSandbox`. When merging upstream, audit any new or
  changed launch path for bypasses (a raw `shell.openPath(exe)` in the tray
  was a real security hole once; upstream's `steam://rungameid` launch for
  Steam-library games is another bypass and stays disabled). **Emulator
  launches are the one intentional exemption** (owner decision): classics discs
  and RetroArch ROMs spawn the emulator unsandboxed like upstream, because
  emulator binaries have verifiable provenance and are mostly open source. The
  sandbox covers game executables launched through `launchGame`, and recompiled
  ports (`spawnSandboxedRecompilation`): the Hydra API picks the port binary, so
  the port and its ROM tool run sandboxed and are not an emulator exemption.
- **Gate, don't delete.** Account-only features are guarded behind
  `ACCOUNTLESS`, never removed — deleting diverges harder than gating.
  Cloud/subscription upsell UI (buttons, banners, "Hydra Cloud benefit"
  advertising) must be hidden under `ACCOUNTLESS`.
- **New Hydra-Cloud functionality requires owner sign-off.** If an upstream
  release introduces *new* logged-in/subscription functionality, stop and
  discuss with the owner before merging or releasing it. Inert code (guarded
  by `isLoggedIn()`/`hasActiveSubscription()`) is acceptable to merge after
  review; new upsell surfaces must be gated.
- **Trusted binaries only.** Third-party tools (umu-run, ludusavi, 7zzs,
  rclone, bwrap, pasta, gamescope) come from system packages when available,
  else pinned-sha256 official upstream releases — never Hydra mirrors or
  committed blobs. System binaries are resolved from trusted paths
  (`resolveSystemBinary`, with `~/.local/bin` last for SteamOS).
- **Stay close to upstream's Electron code**, so that upstream Electron fixes
  cherry-pick cleanly. New behavior in new files; surgical edits at choke
  points; no reformatting of upstream code; `win32`/`darwin` branches left
  untouched as dead code. See "Divergence principles" in docs/FORK.md.

## What the fork has implemented

All of this is on `electron` and shipped; docs/FORK.md has the operational detail.

- **bwrap sandbox** per game: isolated home per game
  (`<userData>/sandbox-homes/`), env-var scrub allowlist (no host secrets leak
  into game env), per-game spoofed `/etc/machine-id`, `--die-with-parent`,
  fail-closed launch guard. Per-game and global toggles (default ON). Applies
  to game executables launched through `launchGame`, and to recompiled ports,
  their ROM tools and self-extracting AppImage releases
  (`recompilation-sandbox.ts`); emulator launches (classics + RetroArch) are
  intentionally NOT sandboxed — see the policy above.
- **seccomp filter** (pure-Node cBPF assembler, `sandbox-seccomp.ts`):
  cumulative levels low/medium(default)/high, per-rule errno, multi-arch
  (x86_64 + i386), per-game override + audit mode (blocks → kernel log,
  decode via `journalctl -k --grep=SECCOMP`). Medium filters the socket
  families (unix, inet, inet6, netlink route/uevent); i386 `socketcall` stays
  open below high, because 32-bit glibc needs it.
- **Network isolation** via pasta, podman-style single-userns (pasta runs
  *inside* bwrap as outermost command) so nested user namespaces
  (Proton pressure-vessel, gamescope) keep working. Host loopback unreachable,
  DNS forwarded. Default ON when pasta present; per-game/global opt-out. An
  egress policy inside the game's namespace (`sandbox-egress.ts`) always
  rejects the host's own addresses. The launcher loads the nft ruleset from
  outside the sandbox (`sandbox-egress-loader.ts`, control socket on fd 4);
  `ip rule` runs in the wrapper only on hosts without nft.
- **Sandbox permissions** (`sandbox-permissions.ts`), denied by default, global
  default plus per-game tri-state: local network (the egress policy rejects
  private ranges and attached subnets), microphone (denied = a filtered,
  playback-only `pipewire-pulse` socket from `sandbox-audio.ts`; allowed = the
  session PulseAudio socket), camera (V4L2 capture nodes; with the microphone
  as well, the session PipeWire socket).
- **Extraction hardening**: 7-Zip runs in bwrap with only the destination
  writable and no network (`extraction-sandbox.ts`), and symlinks that leave
  the destination are removed before and after every extraction step,
  hatchzip included (`extraction-symlinks.ts`). Without bwrap, extraction
  fails.
- **Launcher trust rules**: windows that carry the preload bridge cannot
  navigate away from the app page, and `registerEvent` serves only the top
  frame of an app page (`navigation-guard.ts`). The process watcher never
  learns an executable or a Wine prefix from a process inside a sandbox.
  Writable binds under a hidden home directory are refused, except the known
  game locations (`sandbox-paths.ts`). docs/FORK.md has the exact rules.
- **gamescope integration**: per-game tri-state (default ON when binary
  detected), native resolution + refresh detection (xrandr fallback on
  Wayland), X11 socket hiding, auto-disabled inside a gamescope session
  (Deck gaming mode) to avoid nested compositors.
- **Steam-Cloud-like save sync** (ludusavi): restore-before-launch,
  backup-on-close, marker-based decisions (`sync-planner.ts`, unit-tested),
  retention with per-game keep-count, per-install device id, cross-device
  conflict detection with keep-both resolution (frozen safety backup, never
  destructive), fresh-device restore only on positive zero-local-saves
  determination. Backends: local directory (default) or system rclone.
- **Accountless features**: local game collections (custom order stored
  locally), achievements with local identity + reset, RetroAchievements via
  direct RA Web API (key in global settings), local desktop notifications,
  PS1/PS2 emulation saves stored locally, auto-backup pref for new games.
- **Big Picture parity**: all fork controls (hardening, backups, collections,
  RA credentials, toasts) exist in the Big Picture UI with gamepad
  navigation. BP i18n caveat: the DOM-walk `exact` dicts in
  `src/big-picture/src/locales/` cannot interpolate — never put `{{var}}`
  strings there; use the main i18next namespaces.
- **Steam Deck / gaming mode**: afterPack wrapper strips
  `gameoverlayrenderer.so` from `LD_PRELOAD` (Steam's overlay segfaults
  Electron's zygote), `--big-picture` / `--no-tray` CLI flags, Chromium
  Vulkan disabled under gamescope sessions, "Add to Steam" uses
  `$APPIMAGE` so shortcuts survive remounts. Launch options on Steam
  shortcuts must be bare flags — **no `%command%`** (Steam substitutes it
  with an empty string on non-Steam shortcuts).
- **Launcher-owned downloads dir** (`<userData>/Downloads`) so the sandbox
  game-dir bind never exposes user data.
- **CI**: `build.yml` single smoke job; `release.yml` on `release/**`
  branches → AppImage-only draft release, with AppImage update info
  (`.upd_info` section, for Gear Lever/AppImageUpdate) embedded post-build
  and a `.zsync` asset. Signing/telemetry removed.

## Working in this repo

- Package manager: `npx yarn <script>` (`yarn` may not be on PATH).
  Gates before any push: `npx yarn typecheck`, `npx yarn lint` (0 errors;
  warnings are pre-existing), `npx yarn test` (trust the previous commit's
  passing count as the baseline — it grows as features land).
- Husky hooks are broken in this environment: commit and push with
  `--no-verify`. Run **one commit per shell invocation** (the commit-msg hook
  environment rejects chained/multi-line commit commands).
- Commits: conventional-commits, entirely lowercase, subject line only,
  in English, atomic. No co-author trailers.
- Work directly on `electron` (single-owner fork). Use a detached worktree only
  for isolated local AppImage builds (recipe in docs/FORK.md; never symlink
  extraResources — electron-builder packages dangling symlinks).
- The committed `.env` is intentional (public endpoints, no secrets).

## Upstream status and releases

Upstream replaced the Electron app with Hydra 5, a native Rust/GPUI app, in
commit `d8f48f2e6` (tags `v5.0.1` and later; the license also changed from MIT
to Apache-2.0 with the Commons Clause). This branch merged `d8f48f2e6~1`, the
last Electron state of upstream `main`. The fork's port to Hydra 5 is on branch
`main` and has its own history.

- **Never merge `main`, `upstream/main` or a `v5.x` tag**: the merge deletes
  `src/`.
- **Do not merge the `release/v4.4.x` branches.** Upstream adds there the
  neo-migration screen, which takes over the launcher at every start and
  installs Hydra 5, and a Hydra Recap banner.
- An upstream Electron fix that lands later on a `release/v4.4.x` branch
  comes in with `git cherry-pick -x <sha>`, after the screening below. Find
  candidates with `git fetch upstream` and
  `git log --oneline --no-merges electron..upstream/release/v4.4.3`; the list
  keeps the skipped neo-migration and Recap commits.

**Release policy.** The fork releases its own patch versions above the last
upstream Electron tag `v4.4.3`: `4.4.4`, `4.4.5`, and on. Release only when
the owner asks. Use plain semver, never a suffix: semver ranks `4.4.4-1` as a
pre-release below `4.4.4`, and the auto-updater never offers it. Upstream can
still tag an Electron `v4.4.x` that carries the neo-migration screen: the fork
does not follow it, and `git fetch upstream --tags` refuses to overwrite a
fork tag of the same name.

Screening for each upstream commit that comes in:

1. **Screen for account/cloud features first.** Grep the diff for
   `hasActiveSubscription`, `isLoggedIn`, `needsSubscription`,
   `showHydraCloudModal`, new upsell strings. *New* logged-in functionality →
   stop and discuss with the owner before proceeding. Existing-feature fixes
   and inert (auth-guarded) additions can proceed, but any new upsell UI
   must be gated behind `ACCOUNTLESS` in a follow-up commit on `electron`.
   Also diff the `Feature` enums (`src/renderer/src/hooks/use-feature.ts`,
   `src/big-picture/src/hooks/use-feature.hook.ts`) and read the live
   `GET /features` response: a flag the API serves as on ships the feature
   after the merge. Account-only flags go into `ACCOUNT_ONLY_FEATURES`
   (`src/shared/accountless-features.ts`).
2. **Screen fork-sensitive surfaces** in the incoming diff:
   - game-launch paths (anything calling `openGame`/`launchGame`/
     `shell.openPath`, tray, sidebar, shortcuts) — no sandbox bypass;
   - `create-steam-shortcut.ts` — shortcut must keep targeting the AppImage/
     deep link;
   - app startup (`src/main/index.ts`) — CLI flags (`--big-picture`,
     `--no-tray`), tray behavior, host-deps check must survive;
   - launcher reads and writes in folders a sandboxed port can write
     (recompilation trophies, configs, settings, ROM copies): they must go
     through `portFs` (`recompilation-port-fs.ts`), or run inside
     `withSanitizedPort` while no process of the port runs; new path
     templates in `recompilation-meta.json` become read-write binds;
   - archive extraction (`7zip.ts`, `archive-extraction.ts`,
     `archive-entry.ts`, `game-files-manager.ts`, any new extractor): every
     7-Zip spawn, listing included, runs in the extraction sandbox
     (`createSevenZipSandbox` / `buildExtractionSandboxArgs`), and every
     extractor output goes through `removeEscapingSymlinks`;
   - code that reads other processes (`process-watcher.ts`,
     `native-addon.ts`): a value from a process inside a sandbox (path, cwd,
     environment) must never reach a game record;
   - new IPC handlers and windows: handlers go through `registerEvent` (it
     checks the sender frame), and a window with the preload must load only
     the app page;
   - new host sockets or devices bound into the sandbox
     (`sandbox-command-builder.ts`): each one needs a permission or a reason,
     and a probe check in `sandbox:selftest`;
   - anything under our fork files (`sandbox-*.ts`, `cloud-sync`/backup,
     `resolve-*-wrapper.ts`) — usually untouched by upstream but verify;
   - preload/IPC surface used by Big Picture parity.
Release procedure:

1. Bump the version in `package.json` (`chore: bump version to X.Y.Z`).
2. Run the gates (typecheck, lint, test). Verify that `ACCOUNTLESS`
   branches still compile and behave in every file that changed.
3. Push `electron`, then cut the release:
   `git push origin electron:release/X.Y.Z` → CI builds a **draft** release
   tagged `vX.Y.Z` with AppImage + `latest-linux.yml` + blockmap.
4. Publish: `gh release edit vX.Y.Z -R CappyT/hydra --draft=false --latest=false`.
   The latest release is the Hydra 5 line. With `--latest`, the updaters would
   offer the Electron version again.
   To replace a bad release: `gh release delete vX.Y.Z --yes` +
   `git push origin :refs/tags/vX.Y.Z`, fast-forward the `release/X.Y.Z`
   branch, let CI rebuild.
5. Smoke-test the AppImage on real hardware when the release touches launch,
   sandbox, or save-sync paths (unit tests don't cover Wine/Proton flows).
