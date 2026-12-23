# Tasks

Paths are relative to the repository root on branch `hydra5`. "Reference" is the Electron fork at `bbf5bba42`; read a file with `git show bbf5bba42:<path>`. "In the container" means through `tools/dev/run.sh`. The probe is the repository `hydra-sandbox-probe` beside the main checkout. "Verify" before a test, a fixture or a case means that it passes. "The matrix" is the route matrix of design D3. Before a group starts, its tasks get the list of files to change.

Do each group after the groups before it. Until group 4 is done, a build of this branch starts only the probe, the canary and test files, and only in the VM of `tools/dev/vm.sh`.

## 1. Build base

- [x] 1.1 Add `tools/dev/Containerfile` and `tools/dev/run.sh`, and remove the use of `hydra-save-stats`. Verify that `cargo check --workspace --all-targets --locked` passes in the container
- [x] 1.2 Turn off upstream's automatic import (`crates/hydra-gpui/src/main.rs:283`). Verify that a start with a generated Electron user data folder reads nothing from it
- [x] 1.3 Set the public endpoints of the reference in `.env`. Verify that a debug build opens Home on the host with `HYDRA_USER_DATA` and `HYDRA_ELECTRON_USER_DATA` set to empty folders
- [x] 1.4 Port the pinned downloads of the reference `scripts/postinstall.cjs` to `tools/fetch-binaries.sh` for umu, 7-Zip and ludusavi. Verify that a wrong hash fails and that development builds use these files
- [x] 1.5 Replace `.github/workflows` with one job for format, lint and tests on `hydra5` and pull requests. Verify with `actionlint`, a green run, and a red run with a broken test
- [x] 1.6 Write `AGENTS.md` and `docs/FORK.md` for this line: policies, build, checks, merge review. Verify that every path they name exists

## 2. Sandbox crate

- [x] 2.1 Write `crates/hydra-sandbox/tests/golden/generate.mjs`. It runs the modules of a reference checkout, given by path, with recorded host facts, and writes the fixtures of design D3. Verify that a run on the host and a run in the container give identical files
- [x] 2.2 Port `sandbox-seccomp.ts` to `seccomp`. Verify byte equality for all levels in normal and audit mode, and the syscall numbers against the kernel headers
- [x] 2.3 Port `sandbox-egress.ts` and `sandbox-network.ts`. Verify ruleset and ip-rule equality on the recorded inputs
- [x] 2.4 Port `sandbox-paths.ts`, `sandbox-env.ts`, `sandbox-game-dir.ts`, `sandbox-permissions.ts`, `sandbox-input.ts` and `resolve-system-binary.ts`. Verify the fixtures and the ported reference tests
- [x] 2.5 Port `sandbox-command-builder.ts` and `extraction-sandbox.ts` to `profile`, and add the helper, scan and webview profiles. Verify argument equality for the option matrix of the game and extraction profiles, with the seccomp filter of extraction as a named exception. Verify the other profiles against the policy table
- [x] 2.6 Write the spawner thread, the status channel, the registry and `launch::spawn`. Verify that a sandbox outlives the calling thread and ends with the process, that a panic in a request leaves running sandboxes alive, that the child has only the listed descriptors, and that a bwrap error returns its reason
- [x] 2.7 Port the network wrapper with the status channel as a named exception, and `sandbox-egress-loader.ts`. Verify the ported loader tests, and that a pasta that exits after its start returns an error with the reason, with nft and with ip rules
- [x] 2.8 Port `sandbox-audio.ts`. Verify in the VM that the endpoint plays, refuses to record and outlives the calling thread
- [x] 2.9 Port `sandbox-launch.ts`, `sandbox-stdio.ts`, `sandbox.ts` and `resolve-launch-command.ts` to `launch`: bind checks, homes, machine id, egress plan, audio choice, refusals. Verify the ported reference tests
- [x] 2.10 Write `hostile_fs`. Verify tests for link, parent link, FIFO, device, oversized file, a swap during a write, and a removal through a link
- [x] 2.11 Write the binary `hydra-sandbox-selftest`. Verify that its list of checks and negative controls equals the reference `scripts/sandbox-selftest.mjs`, that it prints every skipped check, and that it exits 0 in the VM with the unchanged probe and no skipped check
- [x] 2.12 Write the canary program and the matrix harness, and a CI job for it on the runner. Verify that a canary started outside the sandbox fails the job

## 3. Routes

Each task that changes a route adds its case to the matrix.

- [x] 3.1 Add `hydra_core::fork` and turn off at their entry functions: overlay, achievement hook, Wine helper, UniverseLAN, Uplay and EA setup, Epic, Steam start, Decky, umu updater, common redistributables, pkexec. Verify with a unit test that every constant is off
- [x] 3.2 Turn off video, clips, storyboards, AVIF, theme sounds, in-place extraction and the web page of FuckingFast until group 9. Verify that a trailer shows its poster and an AVIF image its placeholder
- [x] 3.3 Add the typed functions of design D4, the clippy rule, the exception list and its check. Verify that a sample of each sink and a sample `allow(clippy::all)` fail CI
- [x] 3.4 Add one error dialog for a refused or failed launch, on desktop and Big Picture. Verify that it shows the reason that `launch::spawn` returns
- [x] 3.5 Route native, umu and Wine launches through `launch::spawn` with the settings of the game record. Verify the matrix cases, that a umu failure starts Wine with the same sandbox profile, that a failure of both never executes the `.exe`, that a set-up failure does not start Wine, and the off switches per game and globally
- [x] 3.6 Route prefix creation and winetricks. Verify the matrix cases
- [x] 3.7 Route installers and remove their starts on the host. Verify the matrix case and that no desktop handler starts
- [x] 3.8 Point the tray at the library launch, and limit deep links to it. Verify the matrix cases, that a deep link with a path or options is refused, and that a `file://` link opens nothing
- [x] 3.9 Port gamescope detection, sizing and the session check. Verify the ported tests
- [x] 3.10 Ask the registry first in `watcher.rs` for every shop, leave out processes of other pid namespaces, stop storing the executable and prefix seen in a process, and use the registry in `close_game`. Verify that a sandboxed process with the name of another library game changes no record and marks no game as running, and that an installer adds no playtime
- [x] 3.11 Port the emulator rules of `emulator-install-root.ts`. Verify that a planted `rpcs3` in a download folder is neither run nor listed
- [x] 3.12 Move the single-instance socket and lock to the runtime folder. Verify the hand-over of arguments, that a stale socket is replaced, that a refused lock stops the start, and the X11 retry

## 4. Extraction and recompiled ports

- [x] 4.1 Run every 7-Zip call through `hydra-archive/src/seven_zip.rs` in the extraction profile, with listing limits and the link sweep. Verify that a nested archive with escaping links writes nothing outside the destination, that an endless listing stops, and that a missing bwrap fails the extraction
- [x] 4.2 Start recompiled ports, ROM tools and the AppImage unpack in the sandbox with a home per port and the binds of the port metadata, and port their close behaviour. Verify the matrix cases and the ported reference tests over the real metadata file
- [x] 4.3 Write the inventory of launcher access to sandbox-writable folders in `docs/FORK.md` and move each entry to `hostile_fs`, except accesses of code that groups 6 and 7 replace. Verify that each entry names its function and test, and that a fresh reviewer finds no missing access
- [x] 4.4 Move the ROM choice to the database, replace the hard link by a copy with reflink, and refuse writes while a sandbox holds the folder of the port. Verify the ported reference tests
- [x] 4.5 Make `command`, `shipped` and `system` give a command that cannot start on Linux, and limit `open_path` to folders. Verify with a unit test for each

## 5. Accountless mode

- [x] 5.1 Force the signed-out state in `HydraApi`, stored user details and subscription checks. Verify that an imported session sends no token
- [x] 5.2 Filter `/features` in `HydraApi`. Verify that, with every known flag served as on, only the allowlisted flags are on
- [x] 5.3 Turn off analytics, update health reports, Recap, support chat and account web windows, and put WebKitGTK behind a cargo feature. Verify that `ldd` shows no WebKitGTK, and that a start with the analytics variables set contacts only hosts listed in `docs/FORK.md`
- [x] 5.4 Hide account elements on desktop screens. Verify that a screenshot of each screen, in English and Italian, shows no element that the accountless-mode spec forbids
- [x] 5.5 Hide account elements on Big Picture screens. Verify as in 5.4
- [x] 5.6 Add the local branch of collections (design D17), and make pins, favourites, download sources and SteamGridDB work signed out. Verify that the first four survive a restart and that an artwork search returns images

## 6. Achievements

- [x] 6.1 Load definitions signed out, store unlocks under `gameAchievements`, and read game files through `hostile_fs`. Verify that an unlock shows after a restart, that a reset removes it and leaves a linked folder intact, and that a FIFO as achievement file does not stop the watcher
- [x] 6.2 Enable RetroAchievements with the user's key in desktop and Big Picture settings. Verify with recorded API answers

## 7. Local saves

- [x] 7.1 Port planner, artifact checks, retention and both backends to `hydra-local-save`. Verify all reference tests of these modules
- [x] 7.2 Run ludusavi in the scan profile and port the restore on `hostile_fs`, with the folder rule for classics. Verify the reference restore tests, that the target of a link outside the save folder is not in the backup, and that each app restores a backup of the other
- [x] 7.3 Connect restore-before-launch and backup-after-close to the registry. Verify each scenario of the local-saves spec with the canary as the game, also for a custom game
- [x] 7.4 Add backup screens and settings to desktop and Big Picture. Verify that each setting of the reference is visible and changes its stored value

## 8. Settings and migration

- [x] 8.1 Add the controls of the sandbox, seccomp, network, permissions, gamescope, shared IPC and extra paths, with the texts of the reference, on desktop and Big Picture. Verify that each control changes the built sandbox profile
- [x] 8.2 Show the import dialog before the database opens, and check the Electron lock at the import, after the copy and at every start. Verify that nothing is written before the confirmation or after a refusal, and that a held lock stops the start
- [x] 8.3 Import database, device id, ludusavi configuration and backup location, find the existing sandbox home of each game at its start, and write the completion marker last. Verify on a generated Electron profile that every fork setting applies, that a native save is found, that the first launch creates no conflict, and that an interrupted import repeats
- [x] 8.4 Add `--no-tray`, the Steam shortcut target, the host-dependency check and the gaming-mode wrapper of the reference. Verify the flags, that the shortcut starts its game, and that the check names a missing tool

## 9. Isolated helpers

- [x] 9.1 Add the record channel. Verify that the launcher side survives one million random and mutated messages, and refuses an oversized frame
- [x] 9.2 Move AVIF, theme sounds and app sounds to `hydra-helper`. Verify equal output, and record the start cost per page of images in `docs/FORK.md`
- [x] 9.3 Move video, clips, strips and storyboards to `hydra-helper`, with playlist parsing in the launcher. Verify play, seek and quality change, and that `ldd` of the launcher shows neither FFmpeg nor dav1d. Record the CPU use at 1080p beside the value of upstream's software decoder
- [x] 9.4 Move in-place extraction to `hydra-helper` and allow it again. Verify the archives of 4.1
- [x] 9.5 Move the FuckingFast page to `hydra-webview`. Verify the matrix case and that it resolves a link
- [x] 9.6 Verify that no entry of `tools/lint/starts.txt` can start a program on Linux, except the reviewed places of `hydra_core::process`, `hydra-sandbox` and rclone

## 10. Release

- [x] 10.1 Build the torrent library in CI from the pinned vcpkg baseline, and make `hydra-torrent/build.rs` use it. Verify that the package has no file from `binaries/` or `bridge/prebuilt/`
- [x] 10.2 Limit the updater to the feed of the fork with a main key and a spare key. Verify, with test keys, refusal of a missing signature, an unknown key, a changed manifest, a build without a key and a feed from an environment variable, and acceptance with each trusted key
- [x] 10.3 Write the release workflow for `release/**` with signing, AppImage update information and pre-release drafts. Verify that a draft holds the AppImage, the manifest and a signature that the updater accepts. Needs the owner: create the key pairs and the secret

## 11. Acceptance

- [x] 11.1 Run the full matrix in CI. Verify that every route of design D3 has a case
- [ ] 11.2 Run the selftest on the host and on the owner's Steam Deck. Verify exit code 0 and that each skipped check has a named reason. Needs the owner
- [x] 11.3 Compare listeners, contacted hosts, linked libraries and child processes of the final build with the reference. Verify that each addition has an entry in `docs/FORK.md`
- [x] 11.4 Give the final diff to reviewers who wrote none of it, with the task to pass a limit of the policy table. Verify that no such way stays open

## Workflow follow-up

- Run spec-review in drift mode, then `openspec archive port-fork-to-hydra5`.
- After the owner approves, move the current `main` to branch `electron`, then move `hydra5` to `main`.
