# Design: port the fork to Hydra 5

## Context

Hydra is a game launcher. Upstream replaced its Electron app with Hydra 5, a Rust app on the GPUI framework. `CappyT/hydra` is a hardened, Linux-only fork that works without a Hydra account. [proposal.md](proposal.md) holds the motivation. The owner decided on the port: staying on Electron with cherry-picks keeps working today, but upstream sends no more fixes to that code.

Terms in this document:

- **Reference**: the Electron fork at commit `bbf5bba42` (4.4.4). Its containment is in `src/main/services/sandbox-*.ts` and `src/main/helpers/sandbox-*.ts`, and is described in `docs/FORK.md` of `main`.
- **Untrusted**: any program or file that comes from a download, a game folder, a Wine prefix, a recompiled port or a remote server.
- **Prefix**: the folder that holds the Windows environment of a game. **umu** is the tool that runs Proton in a prefix.
- **Recompiled port**: a console game rebuilt as a native program. The Hydra API chooses its binary. Some need a **ROM tool**, a downloaded program that converts the user's ROM.
- **Sandbox profile**: the bwrap arguments, environment and filter of one start. **User data**: the launcher's own folder.
- **Probe**: `hydra-sandbox-probe`, a separate repository beside this one. It runs as the game and reports what it can reach.

Facts read in the source of tag `v5.0.3`:

- No crate uses bwrap, seccomp or namespaces. `hydra_launch::launch_game` (`crates/hydra-launch/src/lib.rs:610`) is one of several places that start untrusted code. Installers (`hydra-gpui/src/services/installer.rs:611,632,645`), prefix tools (`hydra-launch/src/umu.rs:988`, `tools.rs:57`), recompiled ports (`hydra-emulators/src/recompilation.rs:914,2249,2678`), 7-Zip (`hydra-archive/src/seven_zip.rs:116,208,230`, `hydra-emulators/src/retroarch_import.rs:295,334`) and the tray (`hydra-gpui/src/services/tray.rs:103`) do not use it.
- When umu and Wine fail, `launch_game` runs the `.exe` directly (`lib.rs:809`).
- Launch work runs on short-lived threads (`hydra-gpui/src/ui_thread.rs:64`).
- The updater derives a feed from the API URL (`hydra-update/src/lib.rs:71`) and accepts an unsigned manifest when the build has no key (`releases.rs:109`).
- FFmpeg, dav1d, UnRAR and WebKitGTK are linked into the launcher.
- User data is a copy: `~/.config/hydralauncher-native`, imported once from `~/.config/hydralauncher` (`hydra-db/src/import.rs`).
- Upstream CI runs no tests, and no test covers a launch path.
- The tag does not build. `hydra-gpui` depends on `hydra-save-stats`, a crate that upstream removed from the repository.

## Goals / Non-Goals

**Goals:**

- Containment that is equal to the reference or stricter, verified by three independent checks (D3).
- One place in the code that can start an untrusted program.
- Upstream tags stay mergeable: new behaviour in new crates, small edits at entry functions.

**Non-Goals:**

- Windows and macOS. Their code stays as dead code and is not built.
- Epic, the in-game overlay, UniverseLAN and the other surface that proposal.md lists as off. Each one needs its own change.
- A sandbox around the launcher itself, or around emulators. The owner exempts emulators because their binaries have a known origin. This includes shadPS4, which runs the x86-64 code of a PS4 game directly on the CPU: a hostile PKG then runs with the rights of the user. The owner accepts this risk.
- Fixes for the known limits of the reference (i386 `socketcall` at level medium, the PulseAudio view of the session). `docs/FORK.md` of `main` records them.

## Containment policy

The table gives the policy of each sandbox profile. Every profile has: no capabilities, `no_new_privs`, private pid and IPC namespaces, an allowlisted environment, a private `/tmp` and `/dev/shm`, no session bus, and death with the launcher.

| Profile | Used by | Writable paths | Network | Session access | Seccomp |
| --- | --- | --- | --- | --- | --- |
| game | games, installers, Wine tools, prefix creation, recompiled ports, their ROM tools and AppImage unpack | own home, game folder, prefix, paths the user adds | private namespace, internet only | display, GPU, playback audio, input devices | medium |
| extraction | 7-Zip | destination only | none | none | high |
| helper | video, AVIF, sounds, in-place extraction, one script engine | job folder, or nothing | none | none | high |
| scan | ludusavi | scratch folder only | none | none | high |
| webview | FuckingFast page | own browser folder | private namespace, internet only | display | medium |

The game profile also gives each game a stable machine id that differs from the host's. The reference has no seccomp filter for 7-Zip; the filter here is a named parity exception.

The user can change the game profile per game and globally, as in the reference. Recompiled ports use the global values only.

- Local network, microphone and camera are off by default and can be allowed.
- Seccomp has the levels low, medium and high and an off switch. One game can also use the audit mode, which logs instead of blocking.
- One game can share the host's IPC namespace, and can get extra paths.
- Network isolation, gamescope and the sandbox itself have an off switch. All are on by default. The other profiles have no off switch.

## Decisions

### D1. Base on release tags, never on upstream `main`

The branch starts at `v5.0.3`. Later upstream tags come in by merge, after a review of new process starts, listeners, libraries, hosts and flags.

`hydra-save-stats` parses saves and uploads statistics for signed-in users. The fork removes the dependency, the module `services/save_stats.rs` and its two calls. This is the only account feature that is removed and not gated, because the source is gone. After the tag, upstream loads the same parsers as a closed library. The fork never takes that library: a merge drops it, and the review fails while `libloading` is a dependency of `hydra-gpui`.

Alternative: track `main`. Rejected: it changes too often to review each commit.

### D2. New crate `hydra-sandbox`

It holds the sandbox profiles, seccomp assembler, egress policy, audio endpoint, path guard, the only trusted-binary lookup, environment filter, spawner and registry. It depends on `libc`, `rustix`, `serde_json`, `sha2` and `log`, which are in the lock file already. It does not depend on GPUI or `hydra-core`. Its tests run in seconds, and a reviewer can read it alone.

Alternative: run the TypeScript code of the reference. Rejected: every launch then needs a Node runtime.

The crate differs from the reference in how it mounts folders, because the review of this change left the sandbox through the way of the reference:

- Folders that the program names or can write are mounted before the system folders. A link that a game leaves in its own home can move a mount, and the later system mounts cover it. `/tmp` and `/run` are new after that, so a folder below them is mounted last.
- The launcher opens each writable folder once, checks the open folder and gives bwrap the descriptor. A check by name leaves time for a swap. A descriptor without a bind would stay open in the program, so the start counts them, and the last script refuses any other open descriptor.
- A link in a folder of any game in the library must stay in that folder. The game that made the link does not have to run at that time. The launcher keeps a list of every folder that a sandbox ever got, because the library records change and the link stays. The cost: a link that the user made there to another disk is refused too.
- bwrap 0.12 or later is required. Older versions follow a link in the place of a mount out of the sandbox.
- Of the resolver folders only the file goes in, because the folder of systemd-resolved holds a socket of that daemon.

### D3. Three independent checks of containment

1. **Parity.** A generator runs the reference TypeScript once and writes fixtures, which are committed. They cover:
   - seccomp programs, compared byte for byte;
   - bwrap arguments for a matrix of options, compared as sets, plus the order that D2 needs;
   - nft rulesets and ip rules for recorded `ip -j` outputs;
   - results of the environment filter and the path guard.

   The generator records the host facts that the reference reads (device nodes, `/sys`, sockets, existing paths) as fixture input. The Rust code takes these facts as a value, so the comparison gives the same result on every machine.

   A deliberate difference is a named exception in the test, with its reason.
2. **Probe.** A Rust selftest builds its launches with the public launch function of the crate. It runs the probe with every negative control of `scripts/sandbox-selftest.mjs`.
   The negative controls that run without isolation never send datagrams and never bind to an interface. On a host with two interfaces on one network, such traffic announces the host's address from the second interface, and NetworkManager then removes the route. The selftest compares the routes of the host before and after.
3. **Route matrix.** A canary program replaces the game, the installer and the port. The other programs run for real or have a stand-in, and the selftest judges their closed profile. The test starts each entry point: library, deep link (the tray calls the same function), installer, prefix creation, winetricks, recompiled port, ROM tool, AppImage unpack, 7-Zip, ludusavi, helper and web view. The canary reports its namespaces, capabilities, seccomp mode, environment and visible home.

Check 1 finds porting errors. Check 2 finds errors that both implementations share. Check 3 finds a known route that lost its sandbox. The lint of D4 finds a route that nobody listed.

Checks 2 and 3 need user namespaces, so they run in the VM of D15 and not in the build container. The canary harness exists before the first route changes, and each route adds its case. CI runs checks 2 and 3 in the same VM. The owner runs check 2 on the desktop and on the Steam Deck before a release. A release needs all three.

### D4. One start function, enforced on the sink

`hydra_sandbox::launch` is the only module that starts an untrusted program: `spawn` for a game, `spawn_closed` for a tool that reads untrusted files.

`clippy.toml` disallows the calls that start a process: `spawn`, `output` and `status` of the std and tokio `Command`, `CommandExt::exec`, and GPUI's `open_url`. CI denies the lint. Trusted starts go through typed functions in `hydra_core::process`, except rclone (`hydra-local-save`) and the set-up tools of the sandbox (`hydra-sandbox/src/tool.rs`), which `starts.txt` lists:

- `open_web_link(url)` accepts `http` and `https`.
- `open_folder(path)` accepts an existing folder.
- `emulator(program, files)` takes a binary and the files that it loads, checks their origin against the launch-routing spec, and accepts arguments, environment and folder.
- `host_tool(tool)` takes a closed enum and uses the lookup of `hydra-sandbox`. The definition of the enum is the full list.
- `relaunch_self(program)` starts the launcher binary again, for an update and for the X11 retry.

Upstream's `command`, `shipped` and `system` give a command that cannot start on Linux. Only Windows, macOS and gated code still uses them, and a removal would touch many upstream files. `open_path` accepts folders only.

A CI script compares every exception from the lint with that list. It rejects exceptions for whole lint groups (`clippy::all`, `clippy::style`, `warnings`). A test file with one sample of each sink must fail the lint, because clippy ignores a wrong path without a message. The script also rejects the usual `libc` calls. The remaining gap is a start inside a dependency. The review of D1 covers them.

The user's launch options are resolved first and the sandbox wraps the result. A wrapper program from the launch options therefore also runs inside.

Alternative: wrap each place by hand. Rejected: the next upstream merge can add an unwrapped place, and no check reports it.

### D5. A permanent spawner thread

bwrap and the audio endpoint ask the kernel to end them with their parent (`PR_SET_PDEATHSIG`). The kernel sends that signal when the thread that created the child exits, even if the process continues (prctl(2)). Launch threads end after the launch.

One spawner thread starts every child that has a parent-death signal. It starts at the first launch and never ends. It does only the fork: argument building, audio set-up and the egress exchange run on the caller's thread. Each request runs in `catch_unwind`, so a panic returns an error and does not end the thread.

Alternative: a supervisor process. Rejected: it adds an IPC channel and a second process to protect.

### D6. A registry of running sandboxes

The registry holds, for each start: the game key or the slug of the recompiled port, a kind (game, installer, tool, recompiled port, helper), the bwrap pid, the writable binds and the exit event. One key can have several entries.

- Upstream has a hook for launches that own their process proof, `ManagedLaunches` (`hydra-launch/src/watcher.rs:62`). The code asks it after the process match, and only for Epic (`watcher.rs:476`). The fork asks the registry of the sandboxes first, and skips the match when it has an entry. Recompiled ports use upstream's external-session calls.
- A game that Hydra starts with the sandbox off is in the registry until its first process ends. After that upstream's match by name applies.
- The start and close events for backups come from upstream's watcher, which the fork extends to custom games and to games that the API does not know. A session that ends without a backup stays marked as not backed up.
- An open installer or winetricks window adds no playtime and starts no backup.
- Closing a game ends its sandbox through the first process of the pid namespace. Closing a recompiled port first sends SIGTERM to its own processes, so that it can save, as in the reference.
- As in the reference, a sandbox with network isolation ends when its first program ends.
- Writes to a recompiled port are refused while an entry holds its folder.

The watcher matches process names only for games that the user starts outside Hydra, and only in the launcher's own pid namespace. Upstream also stores the executable and the prefix that it sees in a process, and the next launch uses them. The fork removes that: a hostile game could choose what runs next.

### D7. Fail closed

- umu falls back to Wine with the same sandbox profile. When both fail, the launch returns an error. The installer uses the same function, so its start on the host and its `xdg-open` fallback are gone.
- The `steam://` start is off, so a game of a Steam library starts in the sandbox.
- With network isolation, the set-up ends inside the sandbox: pasta, the namespace and the egress policy. So every sandboxed start has a status channel, separate from the channel that loads the egress policy. The last step before the program writes `ready`. Before that step, a failure writes its reason. An end of file without `ready` is a set-up failure, for example an error of bwrap itself. This holds with isolation on and off.
- The launch returns success only after `ready`. A set-up failure never starts the Wine fallback.
- Every entry point shows the error in a dialog. Upstream only logs it.

Alternative: treat an early exit as a failure, as the reference does. Rejected: exit code 125 looks like a umu failure, and the user does not see the reason.

### D8. `hostile_fs` for folders that a sandboxed process can write

One module opens files below a folder with `openat2` and `RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS`, without following a final link and without blocking. It accepts regular files only and caps the size. A write creates a new file and renames it in the same directory descriptor. A mode change uses the open descriptor. A removal works relative to the directory descriptor. `open_path` and `read_path` are for files that the launcher only parses: they follow a link, and keep the limits.

The first task of this part is an inventory of every launcher access to game folders, prefixes, sandbox homes and folders of recompiled ports. Known users are the achievement readers, configuration and trophies of recompiled ports, ROM choice, registry files of a prefix, the executable bit of a game, and save restore.

The download engines work by path and cannot use this module. An engine holds the folder from before it opens the first file until its last file is closed, and no sandbox that can write there runs in that time: a download refuses to start beside such a program, the program refuses to start during the download, and seeds stop until the sandbox ends. A torrent has no known folder before its metadata arrives, so a second engine session without storage fetches the metadata, and the engine then asks for the hold.

The sweep that removes escaping links after an extraction is kept in addition, because 7-Zip and ROM tools write by path.

Alternative: `lstat`, then open. Rejected: a live process can swap the file between the two calls.

### D9. A helper process for native parsers

A second binary, `hydra-helper`, holds the parsers in C and C++ that read remote data: FFmpeg, dav1d, hatchzip with UnRAR, and the QuickJS engine that one download host needs. The launcher binary does not link them. The helper sees its own binary and its libraries read-only. FFmpeg is built with the formats of trailers, clips and sounds only.

- **Data goes one way.** The launcher downloads, parses playlists and writes the segments to the standard input of the helper. A local file is an open descriptor. The helper can ask for nothing.
- **Records come back** on the standard output: a header of fixed size and its bytes. The launcher compares size, length and time with limits that it chose before the start, and ends the helper at the first record outside them.
- **Seek and quality change** end the helper and start a new one at the right segment. Measured in the VM: the first frame after about 0.1 s.
- **Sound** has a process of its own, so a full picture queue never blocks it.
- **Decoding** is in software, because GPU access would expose the driver. Frames are scaled to the size on the screen before they leave the helper.
- **AVIF** uses one process for up to 64 pictures. Measured: 15 ms for the first, 1 ms for each other small one.
- **In-place extraction** gets the folder of the download read-write and nothing else. It is off when the download has no folder of its own.

When a helper cannot start, its feature is off: a trailer shows its poster, an AVIF image a placeholder, and 7-Zip extracts.

Alternatives: frames in shared memory, or a decoder that asks for byte ranges. Rejected: both add a channel that hostile code can use, and a pipe is fast enough. A seccomp filter on a thread. Rejected: a thread shares the address space.

### D10. Gates in one module

`hydra_core::fork` holds the constant `ACCOUNTLESS`, one constant per disabled feature, and the predicate `local_features()` for screens that upstream ties to the signed-in state. Gates sit at the entry function of a feature. The common redistributables need no constant: `process::command` cannot start their installer on Linux.

- `HydraApi` never loads a session and sends no `Authorization` header.
- `HydraApi` filters the answer of `/features` through an allowlist. Five of the six readers use it. The sixth, for leaderboard notifications, has its own client and is off. A flag that upstream adds later is off until a review allows it.

Alternative: delete the account code. Rejected: each upstream merge would conflict.

### D11. Local saves are a port of the reference's engine

New crate `hydra-local-save`: sync planner, local and rclone backends, ludusavi run, restore. Upstream's `hydra-cloud-save` stays compiled and gated. It keeps one snapshot per game, uses another format and follows links in its scan. It blocks the launch on a conflict, but the fork keeps both versions (`specs/local-saves/spec.md`).

- Ludusavi runs in the scan profile. It sees the save locations read-only, so a link to another place finds nothing. The launcher downloads the manifest of ludusavi and binds it.
- The restore worker, which is embedded Python in the reference, becomes Rust on `hostile_fs`.
- Classics run in an unsandboxed emulator, so their saves are on host paths. A restore of a classic writes only into the folder that the user chose for that game. The automatic backup runs at the start and the end of the emulator session.
- The planner tests of the reference are ported case by case.

### D12. Achievements keep upstream's detector

Upstream reads the unlock files that game emulation layers write, and matches them with definitions from the API. Signed out, it does not ask for definitions and keeps unlocks only in memory. The API serves definitions without an account, so the fork requests them with the public option. Unlocks go to the database key `gameAchievements`, in the format of the reference, and are loaded at start. Imported unlocks therefore appear without a conversion. All readers move to `hostile_fs`. RetroAchievements uses the user's own Web API key, as in the reference.

### D13. One-way migration

The owner chose a migration without return. Hydra 5 takes over the game data at the first start, and the Electron app is not used after it.

- The import copies the database, the device id, the ludusavi configuration and the backup location. The same device id keeps the sync history valid.
- Games, prefixes and sandbox homes stay where they are. The path guard accepts the four game folders inside the Electron user data: `sandbox-homes`, `wine-prefixes`, `wine-prefix` and `Downloads`. A game uses its sandbox home in the Electron user data when that folder exists, else one in the user data of this launcher. No sandboxed program can create a folder there.
- The import and every start check the single-instance lock of the Electron app and refuse while it is held. The import checks the lock again after the copy.
- Before the import, a dialog says that the change is permanent for saves and prefixes. The database of the Electron app stays as it was.
- Upstream imports without a question at every first start. The fork turns that off first, so that no test build imports a real profile. A completion marker is written last; without it the next start repeats the import.
- When the user declines, the launcher ends and changes nothing.
- Fork settings survive, because upstream writes single keys into the stored JSON object. Keys of the fork that upstream does not know get constants.

The single-instance socket moves from the abstract namespace to a file in `$XDG_RUNTIME_DIR` with mode 0600. A game without network isolation can connect to an abstract socket. A lock file decides which process owns the socket, so a stale socket is replaced. When the lock cannot be taken, the launcher does not start. For the X11 retry, the parent passes the open lock to its child.

Alternatives: separate copies of the game data, or shared data with a lock in both apps. Rejected by the owner.

### D14. Supply chain and updates

- A script downloads umu, 7-Zip and ludusavi at build time, at the versions and hashes that the reference pins. `binaries/` holds only these pinned files at build time, and the package has no program from a commit. CI builds the torrent library from the pinned vcpkg baseline.
- GPUI comes from upstream's patched copy, `hydralauncher/gpui-ce`, at the revision of the lock file. The fork needs no change in it, so it keeps no copy of its own.
- The updater uses upstream's existing feed of `latest-linux.yml` with an Ed25519 signature file. The feed is fixed to the releases of `CappyT/hydra`, the key is mandatory, and the environment variables are ignored. The API feed and the runtime umu updater are off.
- A GitHub Actions secret holds the signing key, by the owner's choice. The binary also trusts a second key, which the owner keeps offline, for a key change. The signature does not protect against a compromise of the repository or its CI.
- The signing job runs only for `release/**`, uses actions pinned by commit, and runs no code from a pull request.
- Release workflow runs from `hydra5` create drafts marked as pre-release. None is published before acceptance. Both lines use the file name `latest-linux.yml`, and the Electron updater ignores pre-releases. The first normal release moves Electron users to Hydra 5.

### D15. Build environment

`tools/dev/Containerfile` holds the Ubuntu 24.04 packages of upstream's CI, FFmpeg from its pinned source and Rust 1.100.1. `tools/dev/run.sh` runs a command in it. Nested user namespaces do not work in this container, so live tests of the sandbox run in a throwaway Fedora VM: `tools/dev/vm.sh`. QEMU runs as the user, without a bridge or an open port, and discards the disk changes of each run. The selftest refuses to run outside a VM unless `HYDRA_SELFTEST_ON_HOST=1` is set, because its negative controls can disturb a real network. The owner runs it on real hardware at acceptance.

### D16. The FuckingFast page in its own binary

One download host needs a browser engine, in the reference too. Upstream already runs it as a child of the launcher that talks JSON over its standard streams (`services/hoster_browser/linux.rs:19`). That code moves to the binary `hydra-webview` and starts in the webview profile. All other WebKit windows are account features. A cargo feature compiles them out, so the launcher does not link WebKitGTK. The host is off until this exists.

### D17. Local collections

Upstream keeps collections only on the server. Four operations use it: list (`services/collections.rs:33`), change (`services/collection_modals.rs:114-379`), order (`hydra-core/src/collection_order.rs:312`) and membership. The API client answers these requests from `local_account.rs`, which uses the keys of the reference in the database. The sign-in checks of these screens use `local_features()` from D10.

### D18. Behaviour that is ported unchanged

These parts follow the reference without a new decision: the 7-Zip sandbox with read-only volumes and listing limits, gamescope detection and sizing, trusted emulator install folders, the deep link rules, and the launch flags.

## Risks / Trade-offs

- [A new upstream release adds a process start or a listener] -> the lint of D4, the flag allowlist of D10, and the review of D1.
- [The reference and the Rust crate share a flaw] -> the probe tests the behaviour, not the code.
- [The host restricts unprivileged user namespaces] -> no game starts, because D7 fails closed. The host-dependency check at start names the cause.
- [A sandbox set-up is slow] -> it runs on the caller's thread, so other launches continue.
- [Software decode uses more CPU on the Steam Deck] -> the launcher asks for the smallest stream that fills the view. Task 9.3 measures it.
- [`openat2` is missing] -> Linux 5.11 or later is required, also for `close_range` in the spawner. Without it reads and starts fail closed.
- [The signing key leaks through CI] -> accepted by the owner. The offline key signs the release that replaces it.
- [The user starts the Electron app after the migration] -> its database is older than the saves. The dialog at the import says so.
- [Upstream deletes or rewrites `hydralauncher/gpui-ce`] -> accepted by the owner. The cargo cache of a developer machine or of CI still holds the revision, and a copy is made then.
- [Upstream changes files that the gates touch] -> gates are single lines at entry functions.

## Migration Plan

1. Work happens on `hydra5`. `main` can still release Electron versions.
2. Builds from `hydra5` are not published before the acceptance tasks (group 11 of tasks.md) pass.
3. Tests use a copy of an Electron profile. The owner's Steam Deck migrates only after acceptance.
4. After the owner's approval, `hydra5` moves to `main` and the Electron line moves to a branch `electron`.
5. To go back after the migration, the user restores saves from a backup. Backups use the same format in both apps.
