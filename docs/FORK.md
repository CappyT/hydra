# Fork guide

How this fork contains untrusted programs and how to work on it. The rules are in [AGENTS.md](../AGENTS.md). Build, release and layout are in [development.md](development.md). The decisions and their reasons are in `openspec/changes/port-fork-to-hydra5/design.md`.

## Sandbox

`crates/hydra-sandbox` builds every sandbox. One function starts an untrusted program: `launch::spawn` for a program with a display, `launch::spawn_closed` for one that only works on files.

| Profile | Used by | Writable | Network | Session |
| --- | --- | --- | --- | --- |
| game | games, installers, Wine, winetricks, prefix creation, recompiled ports and their tools | own home, game folder, prefix, added paths | private, Internet only | display, GPU, controllers, playback audio |
| closed | 7-Zip, ludusavi, `hydra-helper` | the folder of the job, or nothing | none | none |
| web view | `hydra-webview` | own home | private, Internet only | display |

Each profile has no capabilities, private pid, IPC and mount namespaces, an environment allowlist and a seccomp filter. The game profile uses level medium, the closed one level high.

How a start works:

1. `hydra_launch::contain::Contained` reads the settings of the game (`hydra_sandbox::settings`) and its folders.
2. `paths::open_writable` opens each writable folder, and refuses one that would expose the home, secrets, runtime sockets or launcher state. bwrap binds the open descriptors, so a later change of a name has no effect. Every descriptor has exactly one bind (`check_descriptors`), and `start.sh` ends the start when any other descriptor is open: a game could reach the host through it.
3. `network::plan` reads the addresses and routes of the host and builds the egress policy.
4. A permanent thread starts bwrap. bwrap ends with the thread that started it, and launch threads are short.
5. Inside, `net_wrapper.sh` opens the network namespace, starts pasta and asks the launcher for the nft policy. `egress_loader` loads it from outside.
6. The last script writes `ready` on the status channel and becomes the program. Without `ready` the launch returns an error with the reason, and nothing else is tried.

The order of the mounts is a protection. A game can put links in its own home, and bwrap follows them for the place of a mount. So everything that a program names or can write is mounted first, and `/usr`, `/etc`, `/proc`, `/dev`, `/sys`, a new `/tmp` and a new `/run` come later and cover it. A folder below `/run/media` or `/tmp` is mounted after those two, which hold no link. A set-up tool outside `/usr` goes to `/dev/hydra`.

A link in a folder that a game can write must stay in that folder, for every start and also when that game does not run (`hydra_core::game_folders`, `paths::hostile`). The launcher state holds every folder that a sandbox ever got (`sandbox/granted-folders`, `grants.rs`): the records of a game change, a link that it left does not. The list only grows. Every step of the launcher that works by path on such a folder starts with `grants::enter`: it keeps the sandboxes out and refuses a planted link on the way or in the last part. `grants::reach` is for a removal, where the last part can be a link that is not followed. `grants::check` has no hold, for a folder that the user chooses. The closed sandboxes of 7-Zip and the decoders refuse such a link by themselves. A hold is always on the real path that the check judged, and the check runs again after the hold: a running game can swap a folder with a link in between. A staging folder with a fixed name is made with `create_dir`, which fails when a game left one there. What a download writes is in the same list, so no emulator, emulator core or link to a program starts from there (`process::check_emulator`, also behind GameMode or MangoHud), and RetroArch goes to `<state>/emulators` like the others. The names of a torrent come from a second engine session without storage (`finder`), so a lookup writes nothing. A torrent with links is refused: libtorrent makes a link through another one, and the two together lead outside. No sandbox and no download gets a folder that holds the AppImage or the running program of Hydra: a game could replace it. An update keeps the file name, and no download gets the name of another version beside it. No sandbox gets the desktop folder itself, because the shortcuts there start without a sandbox. A download or a port does not write into a folder or file that is there already and not from Hydra (`grants::claim`), and a removal deletes only what is from Hydra (`grants::is_ours`, list `sandbox/made-folders`). A write probe always makes a new file (`hydra_core::write_probe`).

A folder that the user moves with another program is not in the list until the next start from there, so a link inside it that leaves the folder is trusted at that first start.

The rule includes a link that the user made, for example from `drive_c` or from the default prefix folder to another disk: the start is refused and the message names the link. Set the prefix or the game folder to the real path instead.

A program that is directly in a folder with other downloads, or above them or above a game without the sandbox, does not start (`game_folders::conflict`). The same goes for a prefix that a game without the sandbox uses: it would get all of them. It needs a folder of its own.

bwrap 0.12 or later is required, because older versions follow such a link out of the sandbox. SteamOS has it since 3.8. On an older system a newer `bwrap` in `~/.local/bin` is used.

`registry` holds what runs. The watcher asks it for playtime and close events. A process in another pid namespace is never evidence, because a hostile game chooses its own name.

Hosts without nft, or with util-linux before 2.40, use `ip rule` in place of nft. That does not stop a socket that is bound to an interface.

### Settings

Everything is on by default. A value of the game wins over the global one.

| Key | Where | Meaning |
| --- | --- | --- |
| `disableSandbox`, `sandboxDisabled` | global, game | off switch |
| `disableSeccomp`, `seccompLevel`, `seccompAudit` | global, both, game | filter off, level, log only |
| `disableNetworkIsolation`, `networkIsolationDisabled` | global, game | share the network of the host |
| `allowLocalNetwork`, `allowMicrophone`, `allowCamera` | both | permissions |
| `sandboxExtraPaths`, `sandboxShareIpc`, `useGamescope` | game | added folders, shared IPC, gamescope |

To find the call that a filter blocks, turn on the audit mode of the game and read `journalctl -k --grep=SECCOMP`.

## Isolated parsers

`hydra-helper` holds FFmpeg, dav1d, hatchzip with UnRAR, and QuickJS. It gets data on its standard input and answers on its output. The launcher downloads, parses playlists and compares every record with limits that it chose before (`hydra_media::isolated`). In-place extraction gets the folder of the download, and only when the download has a folder of its own.

`hydra-webview` holds WebKitGTK for the page of one download host.

Cost, measured on the desktop with 10 s of 1080p30 H.264: 4.6 s of CPU time in the helper with its pipe, 3.4 s when the frames are scaled to 720p, against 3.5 s for FFmpeg that decodes and converts in one process. The launcher asks for the size on the screen. The first AVIF of a session takes 30 ms, each other one about 2 ms.

FFmpeg is built with the formats of trailers, clips and sounds only (`tools/package/build-ffmpeg-linux.sh`). A new format there is a new parser for hostile data.

## Files that a sandboxed program can write

The launcher reads and writes them through `hydra_sandbox::hostile_fs`: `Root` for files below a folder, `open_path` and `read_path` for data that is only parsed, `remove_inside` for a removal. `links::remove_escaping` runs before and after each extraction step. `links::sanitize` runs before the launcher writes in the folder of a recompiled port, and `registry::quiet` keeps the port from starting meanwhile.

Each place where the launcher touches such a folder. A new one needs a row here.

| Access | Function | Protection | Test |
| --- | --- | --- | --- |
| Start: game folder, prefix, added paths | `launch::spawn_with` | `paths::open_writable`, `game_dir::resolve` | `tests/parity.rs`, `paths`, `game_dir`, live suite `launch` |
| Execute bit of a game | `Contained::make_executable` | `Root::add_execute` | `hostile_fs` |
| Extraction | `hydra_archive::contained` | sandbox, `registry::quiet`, `links::remove_escaping` | live suite `archive` |
| Download into an existing folder, seeding | `folder_hold.rs`, `hydra-torrent` | an engine takes a hold on the folder (`grants::enter`), removes the links in it and a link in the place of `.<info hash>.parts`, and keeps the hold until its files are closed; extraction, removal, a game move, PS4 packages and the install, update, removal and ROM copies of a port take the same hold; a start stops the seeds and is refused during a download | `folder_hold`, live suite `torrent` |
| Move of a game | `game_transfer::run`, `transfer::Mover` | certain folder only, `registry::quiet`, links are copied as links | `transfer::fork_tests` |
| Removal of a game | `removal.rs` | links are removed, not followed | none |
| Search after an installer | `installer::search_and_bind_installed_executable` | only folders that are really in the prefix | none |
| Achievement files | `achievement_formats::read`, `read_silksong_log` | `open_path`, size limit | `hostile_fs` |
| Achievement metadata and icons | `achievement_metadata::write_inside` | `Root` | `hostile_fs` |
| Reset of achievements | `option_actions.rs` | `hostile_fs::remove_inside` | `hostile_fs` |
| Recompiled ports | `recompilation_port::Port` | `Root`, `registry::quiet`, `links::sanitize`; names and icons come from the database, not from the marker of the port | `recompilation_port`, live suite `emulators` |
| Save scan and restore | `hydra-local-save` | ludusavi in the closed profile, `Root` | unit tests, live suite `local-save` |
| Pictures and icons | `images::open_path`, `file_icon::load` | `read_path` with a limit | `hostile_fs` |

Known limits: the egress policy is made at the start of a program, so a network that the host joins later is not in it. The output of a program goes to a log of the launcher without a size limit. The program can fill the disk through its own folder too.

## Names from a server

The Hydra API, a download host or a torrent gives ids and file names. None of them may be used as a path as it is.

- `hydra_db` refuses a library record whose id is not one part of a path (`keys::is_safe_id`). Prefixes, icons and shortcuts are named after the id.
- `filename::sanitize_filename` never returns a name that starts with a dot, so `...zip` cannot become `..`.
- `removal::inside` joins a name to the download folder. Every use of `folderName` goes through it.
- `write_shortcut` refuses a control character: the desktop runs that file later, outside every sandbox.
- An SVG gets `images::svg_options()`, because usvg reads the files that an SVG names.

## Without an account

- `HydraApi` never loads a session and sends no `Authorization` header.
- `crates/hydra-core/src/local_account.rs` answers the requests for collections, pins and hidden games from the database.
- Unlocked achievements are in the database key `gameAchievements`. Definitions come from the API without an account.
- SteamGridDB and RetroAchievements use the user's own keys.
- `fork::feature_allowed` filters the remote flags. A new flag is off until it is in the list.

## Save backups

`crates/hydra-local-save` has the format of the Electron fork, so both lines read each other's backups. Before a start with automatic backups the launcher looks for a newer backup. After the end of the game it makes one.

- A first restore happens only when a finished scan found no save.
- With unsynced play here and a newer backup elsewhere, the local saves go into a protected backup first. When that fails, nothing is restored.
- A classic has no known save folder. The user chooses it.

## Takeover of an Electron profile

The first start asks before it writes anything. The import copies the database, the device id and the ludusavi configuration. Games, prefixes, sandbox homes and backups stay in the folder of the Electron profile and are used there. `electron-import.done` names that folder. The launcher does not start while the Electron app runs on it. `--accept-electron-import` answers the question on a system without a dialog tool.

## Tests

| Command | What it proves |
| --- | --- |
| `tools/dev/run.sh cargo test --workspace` | logic, and byte parity of the sandbox with the Electron fork |
| `node crates/hydra-sandbox/tests/golden/generate.mjs` | writes the parity fixtures from commit `bbf5bba42` |
| `tools/dev/matrix.sh` | each route starts a canary, which must be inside the sandbox |
| `tools/dev/e2e.sh` | the real launcher: a deep link starts a game in the sandbox, its save is backed up and restored, and nothing outlives the launcher |
| `hydra-sandbox-selftest` | the protections against [hydra-sandbox-probe](https://github.com/CappyT/hydra-sandbox-probe), and that each broken protection is noticed |
| `tools/lint/starts.sh` and clippy | no program starts outside the reviewed places |

Prepare the VM once with `tools/dev/vm.sh prepare <Fedora cloud image>`. `tools/dev/selftest.sh` builds the pinned probe and runs the selftest there.

On real hardware set `HYDRA_SELFTEST_ON_HOST=1`. Do not do this on a host with two interfaces on one network.

## Emulator saves and screenshots

The memory cards of PS1 and PS2 and the saves of PSP, GameCube and Wii have manual backups on the local disk (`hydra-emulators/src/local_store.rs`), in `<backup folder>/emulation-saves/<platform>/`. The layout is the one of 4.4.4, so older backups stay usable. They do not go to rclone.

Screenshots stay in `<Pictures>/Hydra`. `fork::feature_is_local` turns the feature on without a remote flag. The upload, the community tab, the comments and the counters are off. The capture finds a sandboxed game by the process tree of its window. `tools/dev/e2e.sh` takes a real one.

## Attack surface

What this line has and the Electron fork at 4.4.4 does not. Each entry needs a reason.

| Addition | Reason |
| --- | --- |
| `hydra-helper`, `hydra-webview` | the parsers and the browser engine were in Electron's own processes, without this sandbox |
| QuickJS for GoFile | the host needs its script to run; it runs in `hydra-helper` without network and files |
| Screenshot input in the launcher | reads the keyboard and the controller while a game runs, to see the shortcut; the Electron line has it in its native add-on |
| In-place extraction | saves disk space on the Steam Deck; the extractor is contained |
| Update signature keys | the Electron line trusted the GitHub account alone |

The same as in the Electron fork, and the largest remaining risk: the torrent library is C++ and runs in the launcher process, where peers reach it. The Electron fork loads its torrent add-on in the main process too.

Contacted hosts in normal use: the Hydra API and its CDN (catalogue, artwork, list of save locations), Steam (artwork, store pages, news), steam250, GitHub (updates of the fork, releases of emulators and ports), Flathub, archive.org, RetroAchievements and SteamGridDB with the user's key, and the download hosts that the user picks. GoFile is contacted at the start, as in the Electron fork.

Turned off, and in the code only for later merges: in-game overlay, achievement hook, Wine helper, UniverseLAN, Uplay and EA emulator setup, Epic, `steam://` starts, the Decky plugin, runtime umu updates, elevation with pkexec, analytics, update health reports, Recap. The Decky plugin needs a Hydra account for every function (login, playtime, Hydra Cloud saves), and its update at startup runs unsigned remote code as root.
