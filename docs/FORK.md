# Fork maintenance guide

## What this fork is

This is a personal, Linux-only fork of [hydralauncher/hydra](https://github.com/hydralauncher/hydra).
Upstream replaced the Electron app with Hydra 5, a native Rust/GPUI app, in v5.0. The fork
stays on Electron and maintains it from upstream's last Electron state. It layers
Linux-focused changes (sandboxing, local saves/achievements, de-accounting) on top. The
release policy is in AGENTS.md, section "Upstream status and releases".

## Divergence principles

To keep cherry-picks of upstream Electron fixes cheap, divergence follows a few rules:

- **New behavior lives in new files.** Prefer adding modules over editing existing ones.
- **Surgical edits at choke points.** When an existing file must change, touch the smallest
  possible span (a single import, a single call site) rather than refactoring around it.
- **Platform code stays in place.** `win32` / `darwin` branches are left untouched as dead
  code. Do not delete or reformat them — that only creates merge conflicts.
- **Account features are gated, not deleted.** Hydra-account-gated functionality is disabled
  behind a flag/guard; anonymous API calls stay. Deleting the code path would diverge harder
  than gating it.
- **Hard deletions are limited to CI workflows and binary blobs.** These are the only things
  removed outright, since they never merge cleanly and carry no runtime value for the fork
  (e.g. telemetry, upstream-only build/signing config).
- **No reformatting, no unrelated cleanup.** Keep diffs minimal so `git merge` can auto-resolve.

## Upstream fixes

Never merge `upstream/main` or a `v5.x` tag: Hydra 5 deletes `src/`. Never merge the
`release/v4.4.x` branches: they carry the neo-migration screen, which takes over the
launcher and installs Hydra 5. An upstream Electron fix comes in as a cherry-pick:

```bash
git fetch upstream
git log --oneline --no-merges main..upstream/release/v4.4.3
git cherry-pick -x <sha>
```

The `upstream` remote is `https://github.com/hydralauncher/hydra.git`. Add it once if missing:

```bash
git remote add upstream https://github.com/hydralauncher/hydra.git
```

### Expected conflict hotspots

- **`package.json`** — take upstream's dependency bumps, never its version; keep any fork-only
  script/dependency removals (e.g. removed telemetry packages). Re-run `yarn install`
  afterwards to regenerate `yarn.lock`.
- **`.github/workflows/*`** — keep the fork's CI. Upstream's signing/telemetry/publish steps
  are intentionally removed here; do not reintroduce them when resolving.
- **`electron-builder.yml`** — keep the fork's packaging config. The Linux target is
  **AppImage only** (deb/rpm dropped for build speed — the fork only ships AppImage); no
  upstream code signing / auto-update endpoints. No Legendary pack hooks: the fork does
  not ship Epic. No `electronFuses` block: electron-builder flips fuses after
  `afterPack`, on the path where `scripts/after-pack.cjs` leaves the Steam Deck sh
  launcher, so `after-pack.cjs` flips upstream's fuses on the real binary first.
- **`electron.vite.config.ts`** — `OBFUSCATE_BUNDLES` stays `false`. The fork ships
  readable main and preload bundles so the AppImage can be audited against the source,
  and `javascript-obfuscator` is never loaded.

### CI workflows

The fork's CI is kept lean for fast release turnaround:

- **`build.yml`** — a single build-smoke job on PRs and `main` pushes (the upstream
  second `build-production` job was removed; release artifacts come from `release.yml`).
- **`release.yml`** — triggered by pushing a `release/**` branch; builds the AppImage,
  embeds the standard AppImage update information (`gh-releases-zsync|CappyT|hydra|latest|…`
  written into the `.upd_info` ELF section via `scripts/embed-appimage-update-info.mjs`,
  which also recomputes `latest-linux.yml`'s sha512 for the patched file — this is what
  lets Gear Lever / AppImageUpdate discover updates) and a `.zsync` file, derives the tag
  `v<package.json version>`, and creates a **draft** release with the
  AppImage + `latest-linux.yml` + `.zsync` (all needed for auto-update). Publish the draft
  manually, or via `gh release edit v<version> --draft=false --latest`.

Both workflows build the native addon during `yarn install` (postinstall runs
`build:native`). The addon includes the torrent engine: a Rust wrapper around a C++
bridge that links libtorrent, Boost and OpenSSL statically. vcpkg builds them from
source at a pinned baseline (`native/torrent-bridge/vcpkg.json`), so the jobs install
`build-essential cmake ninja-build pkg-config autoconf automake libtool` first and
cache the vcpkg binary packages per runner image. For a local build on Fedora, install
`gcc-c++ cmake ninja-build autoconf automake libtool perl`.

To cut a release: `git push origin main:release/<version>` (fast-forward), let the workflow
build the draft, then publish it. To replace a bad release, delete the release + tag first
(`gh release delete v<version> --yes`; `git push origin :refs/tags/v<version>`).

### After a cherry-pick

```bash
yarn install     # only if dependencies changed
yarn typecheck
yarn lint
```

Resolve conflicts favoring **upstream for product code and dependencies**, and **the fork for
CI, packaging, and platform-gating**. Commit only once typecheck and lint are green.

## Hydra 5

A port of the fork to Hydra 5 is an open evaluation. The facts, measured on `v5.0.2`:

- **Code base.** A desktop app in Rust with GPUI (`crates/`) and a web app (`web/`). Upstream
  imported it as one commit, `d8f48f2e6`. `src/` does not exist there.
- **License.** Apache-2.0 with the Commons Clause, where the Electron code was MIT. The
  clause forbids selling the software or a service whose value comes from it.
- **Linux.** Games launch through umu-run (`crates/hydra-launch/src/umu.rs`). Upstream
  ships an AUR `PKGBUILD` (`packaging/aur/`).
- **No sandbox.** The crates have no bwrap, seccomp or namespace code. Every protection of
  the fork (bwrap, seccomp, pasta, egress policy, permissions, extraction sandbox) is new
  Rust code in a port.
- **Code inside the game process.** The overlay injector loads a hook library into the
  running game (`crates/hydra-launch/src/overlay/injector.rs`), and the achievement hook
  ships a Wine helper (`crates/hydra-achievement-hook`). A port must audit both against the
  sandbox, or keep them off.
- **Saves.** `crates/hydra-cloud-save` is Hydra Cloud and reads Ludusavi manifest rules. The
  fork's local save sync is new code in a port.
- **Size of the fork.** The fork adds ~27k lines in 333 files under `src/` over upstream's
  last Electron `main`.

A port starts as an OpenSpec change, not as a merge.

## Environment configuration

The fork commits a working `.env` (force-added past `.gitignore`) so `yarn dev`
and `yarn build` work out of the box. All values are **public endpoints, not
secrets**:

- `MAIN_VITE_API_URL=https://hydra-api-us-east-1.losbroxas.org` — the anonymous
  Hydra API (catalogue, download sources, achievements), used without any auth
  header in accountless mode.
- `MAIN_VITE_EXTERNAL_RESOURCES_URL` / `RENDERER_VITE_EXTERNAL_RESOURCES_URL=https://assets.hydralauncher.gg`
  — public CDN serving `game-executables.json` and the `steam-*.json`
  catalogue filter data. The remote `bundle.js` (support-chat widget) is NOT
  loaded by this fork.

Account/login-only vars (`MAIN_VITE_AUTH_URL`, `MAIN_VITE_WS_URL`,
`MAIN_VITE_CHECKOUT_URL`, `MAIN_VITE_LAUNCHER_SUBDOMAIN`) are unused in
accountless mode and left empty; their consumers are guarded to degrade
gracefully rather than crash. `MAIN_VITE_NIMBUS_API_URL` (VikingFile hoster
unlock) has no public endpoint wired here, so that single feature throws a clear
error if used; everything else works. Env reads that previously assumed a value
(`isStaging`, the cloud-iframe URL) are now null-safe, so a missing `.env` no
longer hard-crashes boot.

## Sandbox coverage

Game executables launched through `launchGame` — native, Wine/Proton via umu,
tray, deep link, Steam shortcuts — are always sandboxed; there is no bypass.

Recompiled ports run under the same sandbox
(`src/main/events/recompilation/recompilation-sandbox.ts`), because the Hydra
API picks the GitHub repository and release that the port binary comes from.
The port and its ROM installer tool get a per-port home
(`recompilation:<slug>`) and bind their install folder read-write. Each folder
that a Linux path template in `recompilation-meta.json` names (ROM copy
targets, configs, settings and online-name files, trophy files) binds
read-write at the same host path, so the launcher and the port see the same
files. `getPortPathTemplates` skips `win32`/`darwin` branches and
`<winAppData>` templates, expands `{titleId}` to each listed title id, and a
folder inside another bind collapses into the outer bind. The user's ROM binds
read-only: a game folder (or the folder of an `eboot.bin`) as a whole, else the
file itself plus the tracks that a `.cue`, `.gdi` or `.m3u` index lists in its
own folder (`.ccd`/`.mds` add their same-name sidecars). A listed name with a
folder part is ignored, and each ROM bind passes `assertSafeSandboxPath`, so a
downloaded index cannot expose other host files. Saves the port writes outside
these binds stay in its sandbox home, as for games. Closing a port sends
SIGTERM to the port's own processes inside the sandbox, then
`Sandbox.killSandboxTree` after the grace period; quitting Hydra kills a
running port (`--die-with-parent`). A release shipped as an AppImage unpacks
itself (`--appimage-extract`) in the port's sandbox (its home and spoofed
machine-id), with the staging folder writable and the downloaded AppImage
read-only. Writable binds pass `assertSafeSandboxPath` before the launcher
creates them, and a test over the real `recompilation-meta.json` fails when a
bind is not a port-specific folder inside the XDG config or data folder.

The port can write every folder it binds, and the launcher writes there later
(update extraction, ROM copy, config edits, trophy resets). So the ROM choice
lives in the `recompilationRomChoices` sublevel, never in the port folder; the
ROM copy is a reflink copy, never a hard link to the user's file (on ext4 that
is a full copy). The install marker and the trophy files go through `portFs`
(`recompilation-port-fs.ts`): no final symlink, no blocking open, regular files
only, reads capped at 64 MiB. `removeEscapingSymlinks` deletes every link that
does not resolve inside the folder or under `/usr` or `/etc`, every dangling
link and every FIFO, socket or device. It runs on the install folder and the
binds at the start of each install, launch, ROM preparation and trophy reset,
after the ROM tool runs, and on each extracted release before the launcher
unpacks nested archives and copies it. A running process can swap a folder
for a link during that walk, so `recompilation-sandbox-locks.ts` tracks the
writable folders of every live sandboxed process: a sanitize or a trophy reset
on them fails with `RecompilationSandboxBusyError` (a launch reports the port
as running), and no sandbox starts on folders the launcher is working in. The
pending trophy reset file is also port-writable: anything but the expected
shape is dropped, and its file path counts only when it is one of the port's
own trophy files.

The game bind is the game's install dir (`<downloadPath>/<folderName>`) when the
executable lives inside it, so an exe in `Binaries/Win64/` still sees its assets.
Other executables bind their own directory
(`src/main/helpers/sandbox-game-dir.ts`).

Variables from launch options (`NAME=value %command%`) never enter the
environment of bwrap, the network wrapper or pasta. `wrapWithSandbox` moves
them into the payload argv as `/usr/bin/env NAME=value ... <command>`, so they
apply only at the final exec inside the sandbox. A game-supplied `LD_PRELOAD`
or `LD_LIBRARY_PATH` therefore cannot load into a host-side process. The bind
profile reads the host environment only, so launch variables cannot select
which host files or runtime sockets are bound.

`assertSafeSandboxPath` (`src/main/helpers/sandbox-paths.ts`) checks every
writable bind after symlink resolution. It refuses `/`, any ancestor of the
real home, the launcher state roots, `/tmp` and `/run`, anything inside `/proc`,
`/dev`, `/sys`, `$XDG_RUNTIME_DIR` or `/run` (except removable media under
`/run/media`), and credential/tool dirs in the home (`~/bin` included). It also
refuses every path under a hidden top-level entry of the home (`~/.config/...`,
`~/.bashrc.d`, `~/.var/app/...`): those hold shell, session and tool
configuration, and a list of forbidden names cannot be complete. The
exceptions are the places where games and prefixes live: the launcher's own
`sandbox-homes`, `wine-prefixes`, `wine-prefix` and `Downloads`, `~/.wine`, the
`steamapps` folder of a native or Flatpak Steam, `~/.local/share/lutris`
(without `runners` and `runtime`) and `~/.local/share/bottles/bottles`. Visible
folders (`~/Games`) stay the user's choice. A refusal is a
`SandboxUnavailableError`, which the library, deep link and tray launches show
in a dialog.

It also refuses the folder that holds the AppImage, because a game could replace
it, and the desktop folder itself, because the shortcuts there start without the
sandbox. Subfolders are allowed.

A game can leave a link in its persistent home, and bwrap follows it when it
mounts a bind below `$HOME`. So the binds that a game names or can write are
mounted first, and `/usr`, `/etc`, `/proc`, `/dev`, `/tmp` and `/run` come later
and cover them. A bind below `/tmp` or `/run` comes after these two, and a
set-up tool outside `/usr` goes to `/dev/hydra`. `planted-links.ts` also removes
such a link before the start, because bwrap before 0.12 follows it out of the
sandbox.

The process watcher learns the executable of a game that the user started
outside Hydra from the running processes. It ignores every process outside the
launcher's pid namespace (`/proc/<pid>/ns/pid`), and it never takes a Wine
prefix from a process environment: a sandboxed game controls its own name,
working directory and environment, and would otherwise point another game at
its binary and at a host folder of its choice.

## Archive extraction

A downloaded archive is hostile before any game runs. Two rules apply to every
extraction (`src/main/services/extraction-hardening.ts`):

- 7-Zip runs in bwrap (`extraction-sandbox.ts`): no network, read-only `/usr`,
  the archive and the other volumes of its set bound read-only one file each,
  and only the destination writable. Listing an archive and reading an entry to
  stdout use the same profile with nothing writable. 7-Zip writes through a
  symlink that already exists in the destination, and it parses many formats
  whatever the file extension says; inside the sandbox neither reaches the
  host. Without bwrap, extraction fails.
- `removeEscapingSymlinks` (`extraction-symlinks.ts`) deletes every symlink
  with an absolute target or a target outside the destination. It runs before
  every 7-Zip run, between password attempts, after the final result, and
  after every hatchzip (in-place) run. hatchzip creates archive links without
  checking where they point.

`createZip` runs in the same sandbox with the source read-only, so a link in a
save folder that points outside it is not followed into the archive.

## Launcher trust rules

`src/main/services/navigation-guard.ts` protects the windows that carry the
preload bridge. Game descriptions and other remote HTML render inside them.

- A window that shows the app page refuses to navigate to another document; a
  blocked web link opens in the browser. Routes live in the URL hash, so the
  app itself never navigates.
- A window that shows the app page opens no child window (a child would inherit
  the preload); the link opens in the browser.
- `registerEvent` serves a call only when the sender is the top frame of the
  app page: the packaged `renderer/index.html`, or the dev server origin in an
  unpackaged build. Another local HTML file does not count.

**Emulator launches are intentionally exempt** (owner decision): classics discs
(`src/main/helpers/launch-classics-game.ts`) and RetroArch ROMs
(`src/main/helpers/launch-retroarch-game.ts`) spawn the emulator directly and
unsandboxed, like upstream, because emulator binaries have verifiable
provenance and are mostly open source — they are not treated as hostile the way
a downloaded game binary is. The only fork addition on those paths is the
gamescope wrapper. Consequently the per-game sandbox / seccomp /
network-isolation controls are hidden for `launchbox` games in both the desktop
game options modal and the Big Picture compatibility tab.

## Sandbox selftest

See [the security audit](SECURITY-AUDIT-2026-09-10.md) and
[the subsequent hardening](SECURITY-HARDENING.md) for the threat model and limits.
The selftest consumes the updated sibling
[`hydra-sandbox-probe`](https://github.com/CappyT/hydra-sandbox-probe) and the
app's unmodified `buildSandboxArgs`, with medium seccomp, pasta/DNS, the egress
policy, the filtered audio endpoint, machine-id and the production environment
scrubber. It requires all hardening checks, including SysV IPC isolation and
native/i386/NUMA seccomp probes, and verifies host-side that game and Wine
writes land in the intended directories. The exposure checks require that:

- no address of the host and no LAN service accepts a connection (a listener on
  every host address and the default gateway are the canaries);
- a host abstract unix socket is unreachable;
- only the Wayland socket and the filtered PulseAudio socket accept a
  connection, and no bus, container or manager socket does;
- no helper with capabilities, and no process in another network namespace, is
  readable or traceable from the game;
- nothing but stdio is inherited, and `/etc/machine-id` is not the host's;
- only the unix, inet, inet6 and netlink (route, uevent) socket families open,
  also as root of a nested user namespace and through the i386 `socket` call.

Negative controls cover missing seccomp and network isolation, shared SysV IPC,
an exposed runtime, an injected fake secret, the session audio sockets, gateway
loopback remapping and a bwrap reaper left in the host network namespace. More
runs prove that the `ip rule` egress engine leaves a socket bound to an
interface open (the documented gap), the local-network permission in both
states, the socket filter at `high` and its known `socketcall` gap at `medium`,
and that the filtered audio endpoint plays but neither records nor loads
modules. Payload sentinels also prove that invalid pasta, a truncated
seccomp filter and an nft load that fails refuse execution. The default run
must load the nft ruleset through the control socket, and its `datagram-egress`
and `bound-socket-egress` checks send datagrams to multicast groups, the
broadcast addresses and the host addresses of the non-uplink interfaces, also
on sockets bound to an interface or an address. pasta copies the addresses of
the uplink interface into the namespace, so those stay out of the datagram
targets. The selftest needs `ip`, `pipewire-pulse` and
a session runtime dir; the LAN and audio runs skip themselves, with a message,
when the gateway offers no open port or `pactl`/`parecord` are missing.

```bash
# 1. build the probe once (sibling checkout, next to this repo)
cd ../hydra-sandbox-probe && cargo build --release && cd -

# 2. run the selftest against the real profile
yarn sandbox:selftest
```

Every check must report `PASS` and the runner must exit 0. Point
`SANDBOX_PROBE_BIN` at a prebuilt binary to skip the local cargo build. This is
a manual, Linux-only check and is intentionally kept out of CI.

## Seccomp syscall filter

On top of the bwrap sandbox, sandboxed launches install a seccomp classic-BPF
filter (`--seccomp <fd>`) built in pure Node by `src/main/services/sandbox-seccomp.ts`
(no native addon, deterministic, unit-decodable). It is a **blocklist with a
default-ALLOW**: only a small set of kernel-LPE / sandbox-escape syscalls are
turned into an errno (`ENOSYS` so a probing game degrades, or `EPERM` where a
permission-denied is the honest failure); everything else — including the
namespace/mount/prctl/seccomp calls the nested pressure-vessel and wine need —
is allowed automatically. Required filter write/open failures refuse launch.
Unsupported ABIs and x32 syscall encodings are rejected even in audit mode.

### Protection levels (cumulative, low ⊂ medium ⊂ high)

Set globally in **Settings → Compatibility** (default **medium**) and overridable
per game in the game options modal (`follow global / off / low / medium / high`).
A per-game level wins over the global level **and** over the global kill-switch;
per-game `off` disables the filter for that game only.

- **low** — Tier-A kernel-LPE / escape primitives only, all `ENOSYS`:
  `add_key` `request_key` `keyctl`, `bpf`, `kexec_load` `kexec_file_load`,
  `init_module` `finit_module` `delete_module`, `iopl` `ioperm`,
  `swapon` `swapoff`, `acct`, `quotactl`, `reboot`, `syslog`,
  `settimeofday` `clock_settime` `clock_adjtime` `adjtimex`,
  `open_by_handle_at`, the new mount API (`open_tree` `move_mount` `fsopen`
  `fsconfig` `fsmount` `fspick` `mount_setattr` `open_tree_attr`),
  `quotactl_fd`, and legacy admin calls (`uselib` `ustat` `nfsservctl`
  `_sysctl`).
- **medium** (default) — low **plus** the NUMA memory-policy family
  (`mbind` `set_mempolicy` `get_mempolicy` `migrate_pages` `move_pages`, `EPERM`),
  `userfaultfd` (`EPERM`), `perf_event_open` (`EPERM`) and the io_uring trio
  (`io_uring_setup` `io_uring_enter` `io_uring_register`, `ENOSYS`). Mirrors
  flatpak's base filter applied to Steam. It also filters the arguments of
  `socket` and `socketpair`: only `AF_UNIX`, `AF_INET`, `AF_INET6` and
  `AF_NETLINK` pass (`EAFNOSUPPORT` otherwise), and netlink only with
  `NETLINK_ROUTE` or `NETLINK_KOBJECT_UEVENT` (`EPROTONOSUPPORT` otherwise).
  This removes `AF_ALG`, `AF_VSOCK`, `AF_PACKET`, `AF_KCM`, netfilter and xfrm
  netlink and the other families behind most recent kernel privilege
  escalations. **Known gap:** i386 `socketcall` takes the family behind a
  pointer that seccomp cannot read, and 32-bit glibc creates every socket
  through it, so that route stays open here. Generic exploits use the native
  calls; code written for this sandbox can use `int 0x80`.
- **high** — medium **plus** calls that may genuinely break some titles:
  `ptrace`, `name_to_handle_at`, `pidfd_getfd`, `process_madvise`,
  `set_mempolicy_home_node` (`EPERM`), `clone3` and `memfd_secret` (`ENOSYS`),
  plus an argument-filtered `personality` (only `PER_LINUX` /
  `ADDR_NO_RANDOMIZE` / the read-only query pass; other personas → `EPERM`),
  and the `SYS_SOCKET` call of i386 `socketcall` (`EAFNOSUPPORT`). That closes
  the gap of the socket filter and leaves 32-bit programs without sockets.

### Audit / diagnosis flow

A game may break with the filter on. To find the culprit without turning
protection off, enable the **per-game diagnostic** checkbox ("Log blocked
syscalls instead of blocking them"). It rebuilds the filter at the same
effective level but in **audit mode**: every would-be block becomes
`SECCOMP_RET_LOG` (`0x7ffc0000`) — the syscall is **allowed** and logged by the
kernel instead of erroring. Enforcement is suspended for that game while it is
on.

Read the kernel log to see what fired:

```bash
sudo journalctl -k --grep=SECCOMP
```

Each line carries the audit **arch** token (`0xc000003e` = x86_64,
`0x40000003` = i386), the **syscall nr**, and `code=0x7ffc0000` (the RET_LOG
action). Map the nr back to a name with the level tables above (or
`ausyscall <arch> <nr>`), then either drop to a lower level or leave audit off
once the offending call is identified.

## Network isolation (pasta)

When the sandbox is enabled and trusted `pasta` (the `passt` package) is installed,
sandboxed games run in their own network namespace instead of the host's.
Global toggle in **Settings → Compatibility** (default **on**), per-game
tri-state override in the game options modal (a per-game choice wins over the
global default). If isolation is wanted but `pasta` is missing, the game
launch is refused. Failed or incomplete setup also refuses to execute the game;
only an explicit opt-out can select the host network.

**Architecture — a single user namespace (podman-rootless style).** The obvious
design (`bwrap --unshare-net` + pasta attaching from the init user namespace)
does NOT work unprivileged: pasta gets EPERM joining bwrap's netns. Running pasta
as the *outermost* command inside bwrap also fails in practice — it creates a
SECOND user namespace (mapping uid 1000→0), and stacking two user namespaces
breaks the *nested* unprivileged user namespaces that gamescope's GTK/glycin
image loaders and Proton's pressure-vessel need (games crash with `code=139`).

The working design keeps ONE user namespace (bwrap's). bwrap is NOT given
`--unshare-net`; it is granted `CAP_NET_ADMIN` + `CAP_SYS_ADMIN` for the setup
phase and its payload is an in-sandbox wrapper
(`NETWORK_ISOLATION_WRAPPER` in `src/main/services/sandbox-command-builder.ts`)
that: (1) opens a fresh netns in bwrap's own userns via an `unshare --net`
placeholder and verifies a distinct namespace identity, (2) services it with `pasta --config-net --netns <ns>` in ATTACH
mode (pasta does not exec the game), and (3) runs the game inside that netns with
ALL capabilities dropped (`nsenter` + `setpriv --inh-caps=-all
--ambient-caps=-all`), so the game ends up at `CapEff=0`. All port forwarding is
disabled both ways (`-t/-u/-T/-U none`) and **`--no-map-gw`** is passed so host
loopback services stay unreachable via the gateway IP; internet works through
pasta's NAT, and the egress policy below decides the rest. DNS is forwarded to the host resolver
(`--dns-forward` / `--dns-host`, the first plain IP `nameserver`; scoped
`fe80::1%iface` entries are skipped) via a generated `resolv.conf` bound into the
sandbox. bwrap starts the wrapper with `--as-pid-1`: the wrapper, which keeps
the setup capabilities, is pid 1 of the sandbox pid namespace. No
capability-less process stays in the host netns, so the game cannot ptrace one
to run syscalls there. pasta/placeholder die with the sandbox pid namespace (no
orphans), and killing pid 1 tears the namespace down. The game itself runs with
zero capabilities, so nested user namespaces work and the posture matches the
pre-isolation sandbox. See
`src/main/services/sandbox-network.ts` and the `HYDRA_PASTA_*` env the builder
sets.

### Egress policy

pasta forwards each connection of the game from the host network namespace. A
destination that is local to the host therefore reaches the host services that
listen on a wildcard address: the address of a container bridge (also when the
bridge is down), a VPN interface, the IPv6 link-local address. Every LAN device
is one hop away. Before the game starts, a policy is in place inside the
game's namespace, where the game holds no capability:

- always: reject every address of the host (`ip -j addr show`; node's
  `os.networkInterfaces()` omits interfaces that are down);
- without the local-network permission: also reject the private, CGNAT,
  link-local and multicast ranges, the subnets the host is attached to and
  every network it routes apart from the default route (`ip -j route show`).
  That covers a LAN with global IPv6 addresses, a prefix that DHCPv6 announces
  only as a route, and networks behind a VPN;
- the DNS forward address stays reachable on port 53, and IPv6 neighbour
  discovery is accepted.

`src/main/services/sandbox-egress.ts` renders the policy twice. With a trusted
`nft`, the launcher loads the nftables ruleset (output hook, rejects multicast
and broadcast too) from outside the sandbox. seccomp denies `NETLINK_NETFILTER`
and bwrap installs the filter before the wrapper runs, so nft cannot run in
there, and the ruleset never enters the sandbox. The wrapper asks over a control
socket, spawn stdio fd 4 (`HYDRA_EGRESS_CONTROL_FD=4`, set only when the
launcher plans nft): it sends `netns <identity of the game namespace>`. The
launcher (`src/main/helpers/sandbox-egress-loader.ts`) finds the host pid in
that namespace under the pid of bwrap and pins the namespace by file
descriptor. It opens `/proc/<pid>/ns/net`, checks that the inode matches the
request, opens `/proc/<pid>/ns/user`, and checks the net inode of the pid again,
so a reused pid is refused. It passes both fds to
`nsenter --user=/proc/self/fd/3 --net=/proc/self/fd/4 --preserve-credentials
--keep-caps`, loads the ruleset from stdin, and checks
`nft list table inet hydra_egress` through the same fds. It answers `nft-ok` or
`fail`. The wrapper refuses to start the game on anything but `nft-ok`, on EOF
and after 20 seconds: a planned nft policy never falls back to ip rules, and
the ip rules do not reach the sandbox environment then. The wrapper closes
fd 4 in the placeholder and in pasta, and before the game starts. Every
sandboxed spawn goes through `spawnSandboxed`
(`src/main/helpers/sandbox-launch.ts`), which places the seccomp filter at fd 3
and the control socket at fd 4. `--keep-caps` needs util-linux 2.40 or newer.
The launcher reads `nsenter --help` once per process: without the option nft is
not planned, the ip rules apply and the log has one warning.

For each blocked network, the nft ruleset rejects TCP with a reset before the
plain reject. A socket bound to the uplink does not see the ICMP error of a
plain reject (it arrives on `lo`), so its connect would stay pending.

Without `nft` (or without `nsenter --keep-caps`), the wrapper runs the `ip rule ... prohibit` rendering
(iproute2). That fallback rejects unicast traffic the same way, but a socket
bound to an interface (`SO_BINDTODEVICE`, `IP_MULTICAST_IF`, `IP_PKTINFO`) still
reaches the LAN with multicast and the host addresses with UDP, so LAN
discovery (mDNS) is not stopped. If neither tool is available, or the host
addresses and routes cannot be read, the game does not start. `ip` is required
for isolated launches. The policy is a
snapshot: an address or route the host gets after the launch (a rotated IPv6
temporary address, a VPN that comes up, a new container network) is covered
only by the ranges until the next launch. Other IPv6 prefixes of the site
(other VLANs) and NAT64 prefixes are not known to the host and stay reachable.

### Launch logging

Every sandboxed launch logs one concise line each for the hardening layers
(via the app's `main` logger, `logs.txt`/`info.txt`): the effective seccomp
state — `level/mode (from game|global)` or `disabled` — the network state —
`isolated (pasta)` or explicitly `disabled` — and the granted permissions.
Missing required tools fail before launch.

## Sandbox permissions

Three resources are denied by default and granted per game, like site
permissions in a browser. Each has a global default in **Settings →
Compatibility** (off) and a per-game tri-state in the game options (default,
allow, block); the per-game value wins in both directions
(`src/main/services/sandbox-permissions.ts`).

- **Local network** (`allowLocalNetwork`). Denied: the egress policy rejects
  the local networks. Allowed: they are reachable (LAN multiplayer, local
  servers). The addresses of the host stay rejected in both states. It has no
  effect while network isolation is off for the game.
- **Microphone** (`allowMicrophone`). Denied: the game gets one audio socket,
  served by a second `pipewire-pulse` instance that the launcher starts
  (`src/main/services/sandbox-audio.ts`). It is a plain client of the session
  PipeWire with `pulse.allow-module-loading = false` and the
  `block-record-stream` quirk on every client, so it plays but cannot record
  the microphone or a sink monitor, load modules or change device volumes. The
  session `pipewire-0` socket is not bound. The endpoint is still a full
  PulseAudio view of the session: the game lists the other audio clients (their
  properties include the real machine id) and can switch the default device,
  mute a sink, change a card profile or stop another program's stream.
  Restricting that needs a PipeWire access policy in WirePlumber, outside the
  launcher. Allowed: the game gets the session PulseAudio socket, unfiltered
  (record, load modules, control the session). The session `pipewire-0` socket
  also carries the webcams that WirePlumber exports and the streams of a
  running screen share, so it is bound only when the camera permission is
  granted too. If the filtered instance cannot start, the launch is refused;
  `pipewire-pulse` is required unless the permission is granted. A native game
  that speaks only ALSA or only native PipeWire has audio only with both the
  microphone and the camera permission; Wine/Proton and SDL use PulseAudio.
- **Camera** (`allowCamera`). Denied: no video device. Allowed: the V4L2
  capture nodes (`/dev/video*` with udev `ID_V4L_CAPABILITIES` containing
  `capture`) are bound. With the microphone permission as well, the game
  also gets the session PipeWire socket.

The filtered instance lives in `<userData>/sandbox-audio`, dies with the
launcher (`setpriv --pdeathsig`) and is stopped on quit.

## Gamescope integration

When a trusted `gamescope` is found (system bin dirs, then `~/.local/bin`) it
wraps launched games (per-game `useGamescope` tri-state, effectively on when the
binary is detected). A sandboxed launch binds that exact binary read-only, so a
`~/.local/bin` gamescope stays reachable behind the `/home` tmpfs. gamescope in
nested mode defaults its internal render size to 1280×720 and upscales, so without explicit
dimensions every game runs at 720p — and at the wrong aspect ratio on a
non-16:9 monitor. `src/main/helpers/resolve-gamescope-wrapper.ts` sizes it to the
CURRENT display on every launch: `-W/-H` (output) and `-w/-h` (internal render)
are both set to the display's physical resolution (`display.size ×
scaleFactor` from Electron's `screen` API) and `-r` to the refresh rate.

Refresh detection is layered because Electron's `displayFrequency` reports 0 on
GNOME/KDE Wayland: it tries Electron first (correct on X11), then falls back to
parsing `xrandr --current` (the `*`-marked mode, correct on X11 and
XWayland-backed Wayland), then omits `-r` (gamescope's 60 Hz default) as a last
resort. All four gamescope call sites (native, wine, classics, umu) use the
shared `buildGamescopeWrapper()`. Note: some engines self-cap (e.g. Hollow
Knight/Unity is locked to 60 fps regardless of what gamescope advertises).

Inside a gamescope session (SteamOS gaming mode / Steam Deck,
`XDG_CURRENT_DESKTOP=gamescope`) the wrapper is forced OFF, even when the
per-game toggle is explicitly on: the session compositor already owns the
display, and a nested gamescope cannot bring up its embedded Xwayland inside
the sandbox (host `/tmp/.X11-unix` fails its ownership check), leaving a doomed
process that pops the gamescope WSI dialog and segfaults when dismissed. Games
present directly to the session compositor instead
(`isGamescopeSessionActive()` in `src/main/helpers/is-gamescope-available.ts`).

## Save synchronization (Steam-Cloud-like)

Backups use the local artifact store (`src/main/services/backup/`, local
directory or rclone backend); each backup is a `.tar` + `.json` sidecar with a
random `id`, `createdAt`, `hostname`, and a stable per-install `deviceId`.
Enabled per game via `automaticCloudSync`.

- **Sync-in before launch, back up on exit.** `CloudSync.syncOnLaunch` is
  awaited at the start of `launchGame` BEFORE the game spawns; the close-backup
  runs in `process-watcher` on exit. A backup on open would overwrite a newer
  cross-device backup. With automatic sync on, `launchGame` prepares the Wine
  prefix before the sync-in, so the restore finds a `user.reg` to resolve.
- **Marker-based, data-safe decisions** (pure logic in
  `src/main/services/backup/sync-planner.ts`, `decideLaunchSync`). `Game.lastSyncedBackupAt`
  is the createdAt of the backup this machine is in sync with. On launch: no
  backups → nothing; marker unset **and this device has NO local save files** →
  restore the latest (true Steam-Cloud first run on a fresh device — nothing to
  clobber); marker unset with local saves present (or existence undetermined) →
  adopt the latest as baseline WITHOUT restoring (migration safety — never
  overwrite possibly-newer local saves on first run); latest newer than the
  marker → restore; otherwise skip (protects a crashed session's local progress
  from being overwritten). Local-save existence is detected only on the marker-
  unset path via a ludusavi backup *preview* (`CloudSync.detectHasLocalSaves`,
  the same read-only scan the real backup uses). A preview that lists the game
  with zero save files means no local saves. A preview that omits the game
  (`totalGames` 0) means no local saves only for Wine (`.exe`) games. For native
  and LaunchBox games it is inconclusive, and the launch adopts the baseline.
  **Fail-safe (non-negotiable):** a restore happens ONLY on a POSITIVE
  zero-files determination; any error/timeout/ambiguity is treated as "saves
  exist" → adopt-baseline, never a restore.
- **Save locations.** Wine (`.exe`) games back up and restore through the
  game's Wine prefix. Native Linux games use the per-game sandbox home
  (`<userData>/sandbox-homes/`): ludusavi runs with `HOME` set to it and the XDG
  base-dir variables removed, and a restore writes only into that home. A native
  game with the sandbox off is refused before bundling, because its saves live
  in the real home, which a restore never targets. LaunchBox games back up the
  host home and restore without a prefix.
- **Backup rules.** ludusavi writes a backup into
  `<backupsPath>/.backup-tmp/<shop>-<objectId>-<random>`. The directory is
  always removed. It never shares the local backend's game folder
  `<backupsPath>/<shop>-<objectId>`: the local backend skips dot-folders, which
  are reserved for scratch and cache. A backup with no save files is rejected
  (`NoLocalSavesError`), because it has no `mapping.yaml` and takes a retention
  slot. The bundle tar is always removed after the upload. A manual backup is
  refused while the game runs, because it would clear `unsyncedSince` in the
  middle of a session.
- **Retention.** After each close-backup, prune to N (`Game.backupsToKeep` ??
  `UserPreferences.defaultBackupsToKeep` ?? 10), keeping the newest N non-frozen
  plus ALL frozen artifacts. The backups list (game options → Backup) is sorted
  newest-first and shows each backup's `hostname` with a "This PC" badge for this
  device's own backups; restore any of them manually to roll back.
- **Cross-device conflict detection.** `Game.unsyncedSince` is set when the
  process watcher first sees the game running (not before the spawn) and
  cleared on a clean close-backup, so it stays set only after a crash (local
  divergence). Only the process watcher and a failed launch sync-in set it; a refused or failed spawn alone never does. If, on launch, a newer backup exists
  from ANOTHER device AND this device has local divergence, that is a true conflict. It is
  resolved **keep-both** (no blocking prompt, zero data loss): this device's
  interrupted saves are backed up FIRST as a **frozen** artifact (retention never
  auto-deletes it), then the newer remote is restored and the user is warned via
  a toast. The sync marker is then the later of the remote backup date and the
  safety backup date, so the next launch does not restore the safety backup. If
  that safety backup fails, the remote is NOT restored — local saves
  are kept intact and the conflict is retried next launch.
- **Close-side supersede check.** On close, before pruning, `finalizeBackup`
  lists the backups. A backup from another device that is newer than the
  pre-session marker is frozen and reported as kept-both. If the freeze fails,
  pruning is skipped. A listing failure skips only this check.
- **Sync-in failure.** A failed launch sync-in shows a desktop notification and
  sets `unsyncedSince`, so the next launch treats a newer remote as a conflict.
  The launch goes on. A thrown rclone listing goes to this failure path and
  never reaches the planner.
- **Backend integrity.** Sidecar JSON writes are atomic (`<file>.tmp` + rename,
  `atomic-write.ts`). Both backends delete the sidecar before the tar, so an
  interrupted delete never leaves a listed backup without its tar. The artifact
  validator checks ids, shop, `objectId` and paths, and the emulation save store
  checks save ids and platforms. The rclone backend's `list()` returns an empty
  list only on exit code 3 (directory not found) and throws on every other
  error. It adds a `/` to the remote base path only when the remote ends with
  neither `:` nor `/`. It downloads a restore tar into its own temporary
  directory and removes it through the `release` hook after the restore.

## Tray launches

The system-tray recent-games menu (`src/main/services/window-manager.ts`) routes
clicks through `launchGame` — the same path as the library Play button and the
deep link — so Proton/umu wrapping, the bwrap sandbox, gamescope and save sync
all apply. It must never `shell.openPath` the raw executable, which would hand
the `.exe` to the desktop handler and bypass the sandbox entirely.

## Steam games

Upstream launches games from a Steam library through `steam://rungameid/<id>`
(`resolveSteamProtocolLaunch`). That hands the launch to the Steam client and
bypasses bwrap, seccomp and pasta, so the fork does not call it: `launchGame`
runs Steam-library executables through the same sandboxed path as every other
game. Steam account integration (OAuth, library import, playtime sync) needs a
Hydra account and stays hidden under `ACCOUNTLESS`.

## Account-only remote features

Upstream keys several features on remote flags from the anonymous
`GET /features` endpoint, so a flag the API serves as on shows the feature
after a merge. `filterAccountlessFeatures`
(`src/shared/accountless-features.ts`) drops the account-only flags at every
reader (renderer and Big Picture `useFeature`, main-process flag checks).
Leaderboards, screenshot comments and chat images stay off this way. When an
upstream release adds an account-only flag, add it to `ACCOUNT_ONLY_FEATURES`.

Screenshots stay local: capture, the screenshots folder and the local viewer
work. Upload, the upload fields (visibility, quality, caption), the community
feed and tab, and screenshot telemetry are off under `ACCOUNTLESS`.

## Emulator detection

Emulator launches and detection run the emulator binary unsandboxed, so
detection trusts only roots that downloads cannot occupy. Hydra installs
emulators (PCSX2, DuckStation, RPCS3, PPSSPP, Dolphin, RetroArch) under the
launcher-owned `<userData>/emulators/<Emulator name>`
(`src/main/services/emulators/emulator-install-root.ts`). Detection searches
that root, `PATH`, the standard install dirs (`/usr/bin`, `/usr/local/bin`,
`~/.local/bin`, `~/Applications`, `/opt`), AppImages in `~`, `~/Desktop` and
`~/AppImages`, and flatpak. It never searches a downloads dir or `~/Downloads`:
any download can create a root folder with an emulator name. An
emulator installed under a downloads dir works only through the executable
path already stored in its emulator config.

## Big Picture launch flag

`--big-picture` (alias `--bigpicture`) boots the launcher straight into the
fullscreen, gamepad-friendly Big Picture window instead of the desktop window.
It is a per-launch override: it forces big-picture mode without modifying the
persisted `launchInBigPicture` preference. The flag is detected in
`src/main/index.ts` (scanning `process.argv`, matching the existing `--hidden`
handling and working the same in a packaged AppImage) and threaded into
`WindowManager.createMainWindow(forceBigPicture)` in
`src/main/services/window-manager.ts`. It wins over `--hidden` autostart, and a
second launch carrying the flag focuses the Big Picture window on the already
running instance.

Intended use on a Steam Deck / HTPC: add the AppImage to Steam as a non-Steam
game and set its launch options to boot into Big Picture:

```
--big-picture
```

### `--no-tray`

`--no-tray` (alias `--notray`) disables the system tray for this launch and makes
closing the window actually **quit** the app. Without it, closing the window on
Steam Deck gaming mode does not terminate Hydra: the close is swallowed by the
hide-to-tray behavior and the process lingers headless (gaming mode has no tray
area to reach it), so Steam keeps showing the app as running.

Like `--big-picture`, it is detected in `src/main/index.ts` (scanning
`process.argv`, so it works from source and a packaged AppImage) and is a
per-launch override that never touches any persisted preference. It does two
things: (1) `WindowManager.createSystemTray` is skipped, and (2) the flag is
stored on `WindowManager.noTray`, which routes the main-window `close` handler
and the Big Picture `closed` handler (both in
`src/main/services/window-manager.ts`) to `app.quit()` — the normal
`before-quit` cleanup path (downloads, sandboxed-game teardown, playtime flush).
In a `--big-picture` launch the desktop window is a hidden opacity-0 placeholder
under the Big Picture window; with `--no-tray`, closing the Big Picture window
quits the whole app instead of restoring that hidden placeholder (which would
otherwise keep the process alive headless).

**Quitting the launcher tears down any running sandboxed game** (the bwrap
sandbox uses `--die-with-parent` tied to the Electron main process). This is
accepted for this flag: on the Deck you close Hydra when you are done playing.

Recommended Steam Deck gaming-mode launch options (add the AppImage as a
non-Steam game):

```
--big-picture --no-tray
```

### gamescope WSI dialog mitigation

Under Steam's gamescope session (gaming mode), Chromium's GPU process would
otherwise create a Vulkan swapchain outside gamescope's hooked path, tripping
its WSI layer's modal *"CreateSwapchainKHR: Creating swapchain for non-Gamescope
swapchain. Hooking has failed somewhere!"* dialog — and dismissing it can crash
the session. `src/main/index.ts` disables Chromium's Vulkan usage with
`app.commandLine.appendSwitch("disable-features", "Vulkan,VulkanFromANGLE,DefaultANGLEVulkan")`
before app ready, so no swapchain is ever created and the dialog can't appear
(the launcher UI falls back to GL, which is fine). It is gated on the gamescope
session only (`XDG_CURRENT_DESKTOP === "gamescope"`; Deck desktop mode reports
`KDE` and keeps its normal GPU path). This is a **process-local** Chromium
switch, deliberately not an `ENABLE_GAMESCOPE_WSI=0` environment variable —
the launcher's env leaks to the games it spawns, and those must keep gamescope's
WSI.

## Startup dependency check

At startup the main process checks for trusted `bwrap`, `pasta` and `gamescope`
binaries (`src/main/helpers/host-dependencies.ts`) and, if any are missing,
shows one non-blocking warning toast naming what each absence disables (bwrap →
sandbox can't run; pasta → isolated launches blocked; gamescope → wrapper
unavailable). Linux-only; silent when all three are present.

Security-sensitive path, input and restore policies are described in
[the hardening implementation](SECURITY-HARDENING.md).
