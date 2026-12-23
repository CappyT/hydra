import fs from "node:fs";
import path from "node:path";
import { listSandboxInputDevices } from "./sandbox-input.js";
import type { Game, UserPreferences } from "@types";
// Type-only (erased at runtime) so this pure, unit-testable module keeps no
// cross-module runtime dependency — the ts-node test runner cannot resolve
// tsconfig path aliases or extensionless sibling imports at load time.
import type { SandboxNetworkIsolationOptions } from "./sandbox-network";

export const BWRAP_PATH = "/usr/bin/bwrap";

/** Shell that runs the in-sandbox network-isolation wrapper. It lives under the
 *  read-only /usr bind, so it is always present inside the sandbox. */
export const WRAPPER_SHELL_PATH = "/usr/bin/bash";

/**
 * In-sandbox setup script for network isolation (podman-rootless style). It runs
 * inside bwrap's SINGLE user namespace, in the host network namespace, holding
 * CAP_NET_ADMIN + CAP_SYS_ADMIN (granted by bwrap `--cap-add`). It then:
 *   1. opens a fresh network namespace in that SAME userns (a placeholder
 *      `unshare --net -- sleep infinity`),
 *   2. hands the netns to pasta in ATTACH mode (`--netns`) for userspace NAT —
 *      pasta services the namespace and does NOT exec the game,
 *   3. applies the egress policy: nft rules are loaded by the launcher over the
 *      control socket (fd 4), `ip rule` commands run here (see below),
 *   4. runs the real game inside the netns with every capability dropped
 *      (`nsenter` + `setpriv`), so the game ends up at CapEff=CapPrm=0.
 *
 * Keeping ONE user namespace (never letting pasta create its own, which the old
 * outermost `pasta -- <game>` design did) is what lets the game's own nested
 * unprivileged user namespaces — gamescope's glycin bwrap, Proton's
 * pressure-vessel — still work. pasta's path, DNS targets and the egress mode arrive
 * via env (`HYDRA_PASTA_*`, `HYDRA_EGRESS_*`, set with bwrap `--setenv`) so nothing is interpolated into
 * this script; the game command + args arrive as the script's positional
 * parameters (`"$@"`). Setup failures refuse to execute the game. Every wait
 * is bounded and namespace identity is verified before pasta or the game starts.
 */
export const NETWORK_ISOLATION_WRAPPER = `set -u
# No pathname expansion: the egress rule lines are split into words below.
set -f
_pasta="\${HYDRA_PASTA_BIN:-/usr/bin/pasta}"
_ph=""
_pasta_pid=""

# Never execute a payload after a setup failure.
_cleanup() {
  [ -n "$_pasta_pid" ] && kill "$_pasta_pid" 2>/dev/null
  [ -n "$_ph" ] && kill "$_ph" 2>/dev/null
  :
}
_fail_closed() {
  echo "[hydra-net] $1; refusing game launch" >&2
  exit 125
}
trap _cleanup EXIT
trap 'exit 125' HUP INT TERM

# A /proc namespace entry exists before unshare finishes. Compare identities.
_host_netns=$(/usr/bin/readlink /proc/self/ns/net) || _fail_closed "cannot inspect host netns"
/usr/bin/unshare --net -- /usr/bin/sleep infinity 4>&- &
_ph=$!
_netns="/proc/\${_ph}/ns/net"

_ready=0
for ((i = 0; i < 50; i++)); do
  kill -0 "$_ph" 2>/dev/null || break
  _identity=$(/usr/bin/readlink "$_netns" 2>/dev/null) || _identity=""
  if [ -n "$_identity" ] && [ "$_identity" != "$_host_netns" ]; then
    _ready=1
    break
  fi
  /usr/bin/sleep 0.1
done
[ "$_ready" = 1 ] || _fail_closed "unshare --net did not create an isolated namespace"

# 2) pasta services that netns in ATTACH mode (does NOT exec the game). Run it
# in the FOREGROUND (-f) so the captured pid is the real, long-lived pasta (by
# default pasta double-forks into the background and this pid would exit right
# after setup). Port forwarding is off both ways and the gateway-address remap
# is disabled, so no host loopback service is reachable; internet/LAN still
# route through the NAT.
"$_pasta" --config-net --quiet -f -t none -u none -T none -U none --no-map-gw \\
  \${HYDRA_PASTA_DNS_FORWARD:+--dns-forward "$HYDRA_PASTA_DNS_FORWARD"} \\
  \${HYDRA_PASTA_DNS_HOST:+--dns-host "$HYDRA_PASTA_DNS_HOST"} \\
  --netns "$_netns" 4>&- &
_pasta_pid=$!

# Require a configured non-loopback interface, not merely a live helper.
_ready=0
for ((i = 0; i < 50; i++)); do
  kill -0 "$_pasta_pid" 2>/dev/null || break
  kill -0 "$_ph" 2>/dev/null || break
  if /usr/bin/nsenter --net="$_netns" -- /usr/bin/cat /proc/net/dev 2>/dev/null \\
      | /usr/bin/grep -qvE '^(Inter-|[[:space:]]*face|[[:space:]]*lo:)'; then
    _ready=1
    break
  fi
  /usr/bin/sleep 0.1
done
[ "$_ready" = 1 ] || _fail_closed "pasta failed to configure the isolated network"
kill -0 "$_pasta_pid" 2>/dev/null || _fail_closed "pasta exited during setup"

# 3) Egress policy for the game's netns. With a control socket (fd 4) the
# launcher loads the nft ruleset from outside: seccomp denies NETLINK_NETFILTER in
# here, and the ruleset never enters the sandbox. Once nft is planned there is no
# fallback to ip rules: a socket bound to an interface bypasses them. Without the
# socket, the ip rules run here while this wrapper still holds CAP_NET_ADMIN. The
# game cannot change either: it has no capability over this namespace.
_request_nft_load() {
  local _identity _reply=""
  _identity=$(/usr/bin/readlink "$_netns") || return 1
  [ -n "$_identity" ] && [ "$_identity" != "$_host_netns" ] || return 1
  printf 'netns %s\n' "$_identity" >&4 || return 1
  read -r -t 20 -u 4 _reply || return 1
  [ "$_reply" = nft-ok ]
}
_apply_egress() {
  if [ -n "\${HYDRA_EGRESS_CONTROL_FD:-}" ]; then
    [ "$HYDRA_EGRESS_CONTROL_FD" = 4 ] || return 1
    _request_nft_load
    return
  fi
  [ -n "\${HYDRA_EGRESS_IP_BIN:-}" ] && [ -n "\${HYDRA_EGRESS_IP_RULES:-}" ] || return 1
  while IFS= read -r _rule; do
    [ -n "$_rule" ] || continue
    /usr/bin/nsenter --net="$_netns" -- "$HYDRA_EGRESS_IP_BIN" $_rule || return 1
  done <<< "$HYDRA_EGRESS_IP_RULES"
}
if [ "\${HYDRA_EGRESS:-}" = 1 ]; then
  _apply_egress || _fail_closed "cannot apply the egress policy"
fi
# Neither the game nor a helper inherits the control socket.
exec 4>&-
# The game does not need the setup variables; they list the host addresses.
unset HYDRA_PASTA_BIN HYDRA_PASTA_DNS_FORWARD HYDRA_PASTA_DNS_HOST HYDRA_EGRESS \\
  HYDRA_EGRESS_CONTROL_FD HYDRA_EGRESS_IP_BIN HYDRA_EGRESS_IP_RULES

# 4) Enter the netns (CAP_SYS_ADMIN), then drop ALL capabilities before the
# game: clearing the ambient+inheritable sets leaves CapEff=CapPrm=0, which the
# game's own nested bwrap (gamescope/pressure-vessel) requires.
/usr/bin/nsenter --net="$_netns" -- \\
  /usr/bin/setpriv --inh-caps=-all --ambient-caps=-all --no-new-privs -- "$@"
_rc=$?

kill "$_ph" 2>/dev/null
exit "$_rc"
`;

/**
 * Wraps the game so it launches through {@link NETWORK_ISOLATION_WRAPPER}:
 * `bash -c <script> hydra-net-wrapper <game> <args...>`. The game command and
 * its args are passed as positional parameters (argv), NOT interpolated into the
 * script, so game paths/args never need quoting or escaping. The
 * `hydra-net-wrapper` token becomes `$0` (a label in diagnostics); the game argv
 * becomes `"$@"`.
 */
export const buildNetworkIsolationPayload = (
  command: string,
  args: string[]
): { command: string; args: string[] } => ({
  command: WRAPPER_SHELL_PATH,
  args: [
    "-c",
    NETWORK_ISOLATION_WRAPPER,
    "hydra-net-wrapper",
    command,
    ...args,
  ],
});

export class SandboxUnavailableError extends Error {
  code = "SANDBOX_UNAVAILABLE" as const;

  constructor(message?: string) {
    super(
      message ??
        "bubblewrap (bwrap) is not available, but the sandbox is enabled. " +
          "Install bubblewrap or disable the sandbox to launch this game."
    );
  }
}

/**
 * Fail-closed guard for the sandbox. When the sandbox is enabled but bwrap is
 * unavailable, this throws SandboxUnavailableError so that no launch can ever
 * escape the sandbox. Kept in this electron/logger-free module so the
 * security-critical invariant is unit-testable in isolation.
 */
export const assertSandboxAvailable = (
  enabled: boolean,
  available: boolean
): void => {
  if (enabled && !available) {
    throw new SandboxUnavailableError();
  }
};

export interface SandboxWrapOptions {
  command: string;
  args: string[];
  /**
   * The environment that will be passed to the spawned process. Used only to
   * read HOME / XDG_RUNTIME_DIR / display related values while building the
   * bwrap profile. bwrap inherits the environment from the spawn call, so no
   * value is mutated here.
   */
  env: Record<string, string | undefined>;
  /** Game directory, bound read-write (1:1). */
  gameDir: string;
  /** Wine/Proton prefix, bound read-write (1:1) when present. */
  winePrefix?: string | null;
  /** Proton installation directory, bound read-only (1:1) when present. */
  protonDir?: string | null;
  /** User-configured extra paths, bound read-write (1:1) when present. */
  extraBinds?: string[];
  /**
   * Extra read-only paths required by this launch flavor (e.g. the bundled
   * umu-run zipapp, which lives under the AppImage mount in /tmp and would
   * otherwise be hidden by the /tmp tmpfs).
   */
  extraRoBinds?: string[];
  /**
   * Persistent per-game home directory. When set and existing, it is bound
   * over the sandbox $HOME (an intentional path remap of $HOME only) instead of
   * a fresh empty dir, so native saves and shader caches survive across
   * launches. The real host home stays hidden behind the /home tmpfs.
   */
  homePersistDir?: string | null;
  /** When false (default) the IPC namespace is unshared. */
  shareIpc?: boolean;
  /**
   * When true, the session X11 binds (`/tmp/.X11-unix`, XAUTHORITY and
   * `~/.Xauthority`) are omitted. Used when gamescope wraps the launch: the
   * game talks only to gamescope's private embedded Xwayland, whose socket
   * lives in the sandbox's own /tmp tmpfs, so it never needs the outer
   * session's X server. All other binds (wayland/gamescope/pipewire/pulse
   * sockets, MangoHud config, the dead d-bus placeholder) are unaffected.
   */
  hideX11?: boolean;
  /**
   * Path to a per-game fake `/etc/machine-id` file. When set and existing, it
   * is `--ro-bind`-ed over `/etc/machine-id` (an intentional path remap) so the
   * game reads a stable-per-game, different-across-games id instead of the
   * host's real, globally unique machine fingerprint. `/var/lib/dbus/machine-id`
   * needs no separate spoof: `/var` is never mounted into the sandbox, so that
   * fallback path does not exist and apps read `/etc/machine-id`.
   */
  machineIdFile?: string;
  /**
   * When set (>= 0), append `--seccomp <fd>` so bwrap installs the compiled
   * seccomp cBPF filter it reads from the given inherited file descriptor. The
   * caller is responsible for opening the filter file and placing its fd at
   * exactly this stdio index in the spawn call, so the number here and the
   * spawn's `stdio[fd]` agree. Omitted when seccomp is disabled (globally via
   * the `disableSeccomp` preference, or because the sandbox itself is off).
   */
  seccompFd?: number;
  /**
   * When set, the game is network-isolated in podman-rootless style, inside
   * bwrap's SINGLE user namespace. bwrap keeps the host network namespace but
   * (1) is granted CAP_NET_ADMIN + CAP_SYS_ADMIN, (2) binds `/dev/net/tun` and a
   * generated resolv.conf, (3) is handed pasta's path + DNS targets via
   * `--setenv HYDRA_PASTA_*`, and (4) runs {@link NETWORK_ISOLATION_WRAPPER} as
   * its payload. That wrapper opens a fresh netns in the SAME userns, services
   * it with pasta in attach mode, and runs the game inside it with all
   * capabilities dropped. bwrap is deliberately NOT given `--unshare-net`. Unlike
   * the old outermost-`pasta` design, no second user namespace is ever created,
   * so the game's own nested unprivileged userns (gamescope/pressure-vessel)
   * keeps working. Omitted only on explicit opt-out; the launch resolver rejects
   * unavailable pasta when isolation is requested. With an nft egress policy
   * the wrapper also needs the control socket at spawn stdio index 4
   * (HYDRA_EGRESS_CONTROL_FD); spawnSandboxed places it.
   */
  networkIsolation?: SandboxNetworkIsolationOptions;
  /**
   * Audio sockets given to the game. Absent = none.
   * `hostSockets`: session sockets, 1:1. `"pulse"` is the PulseAudio socket:
   * record, load modules, control the audio session. `"all"` adds the PipeWire
   * socket, which also carries the webcams and screen-share streams of the
   * session.
   * `pulseSocket`: a launcher-owned PulseAudio socket, bound at the standard
   * `$XDG_RUNTIME_DIR/pulse/native` path (see sandbox-audio.ts).
   */
  audio?: { hostSockets: "pulse" | "all" } | { pulseSocket: string };
  /** V4L2 capture nodes given to the game. Absent = no camera. */
  cameraDevices?: string[];
}

const isExistingPath = (
  candidate: string | null | undefined
): candidate is string =>
  Boolean(candidate) && fs.existsSync(candidate as string);

const listNvidiaDevices = (): string[] => {
  try {
    return fs.readdirSync("/dev").filter((entry) => entry.startsWith("nvidia"));
  } catch {
    return [];
  }
};

/** Display sockets only. Audio is a separate, permission-driven bind. */
const listRuntimeSockets = (
  runtimeDir: string,
  env: SandboxWrapOptions["env"]
): string[] => {
  try {
    const entries = fs.readdirSync(runtimeDir).sort();
    const activeWayland =
      env.WAYLAND_DISPLAY || entries.find((name) => /^wayland-\d+$/.test(name));
    const activeGamescope = env.GAMESCOPE_WAYLAND_DISPLAY || "gamescope-0";
    return [activeWayland, activeGamescope].filter(
      (name): name is string => Boolean(name) && /^[a-zA-Z0-9_-]+$/.test(name!)
    );
  } catch {
    return [];
  }
};

/**
 * Decides whether the sandbox should wrap a launch. The sandbox is ON by
 * default; a per-game override takes precedence over the global preference.
 */
export const isSandboxEnabled = (
  userPreferences: UserPreferences | null | undefined,
  game: Pick<Game, "sandboxDisabled"> | null | undefined
): boolean => {
  if (process.platform !== "linux") {
    return false;
  }

  if (game?.sandboxDisabled === true) {
    return false;
  }

  if (game?.sandboxDisabled === false) {
    return true;
  }

  return userPreferences?.disableSandbox !== true;
};

/**
 * Builds a bwrap command that wraps the given command/args inside an isolated
 * filesystem/pid/ipc sandbox. When `networkIsolation` is set the game is also
 * given its own network namespace via pasta (host loopback becomes unreachable,
 * internet/LAN still work); otherwise the host network namespace is shared. The
 * returned environment is still supplied by the caller's spawn call and
 * inherited by everything inside the sandbox.
 */
/** Where a set-up tool is inside the sandbox. */
export const toolPlace = (tool: string): string =>
  /^\/(usr|bin|sbin)\//.test(tool)
    ? tool
    : path.join("/dev/hydra", path.basename(tool));

export const buildSandboxArgs = (
  options: SandboxWrapOptions
): { command: string; args: string[] } => {
  const {
    command,
    args,
    env,
    gameDir,
    winePrefix,
    protonDir,
    extraBinds = [],
    extraRoBinds = [],
    homePersistDir,
    shareIpc = false,
    hideX11 = false,
    machineIdFile,
    seccompFd,
    networkIsolation,
    audio,
    cameraDevices = [],
  } = options;

  const home = env.HOME || "";
  const runtimeDir = env.XDG_RUNTIME_DIR || "";

  const bwrapArgs: string[] = [
    "--unshare-pid",
    "--unshare-uts",
    "--unshare-cgroup",
    // Kill the whole sandbox tree if the process that spawned bwrap (the
    // Electron main process) dies, instead of orphaning the game. Lifetime is
    // tied to the Electron main, NOT to the Hydra window: closing the window
    // only hides the app (window-all-closed keeps the main process alive), so
    // in-progress games survive a window close. The main process — and thus the
    // game — only dies on a real app quit (tray "Quit", or the
    // preferQuitInsteadOfHiding preference turning a window close into a quit),
    // which is the intended "quit takes the games with it" behavior.
    "--die-with-parent",
  ];

  if (!shareIpc) {
    bwrapArgs.push("--unshare-ipc");
  }

  // bwrap never gets --unshare-net, even when isolating: the isolated netns is
  // created INSIDE the sandbox by the wrapper (see NETWORK_ISOLATION_WRAPPER),
  // in bwrap's own single user namespace, and pasta attaches to it there. bwrap
  // keeps the host netns for its setup. Without isolation the game simply keeps
  // full host network access (previous behavior).
  bwrapArgs.push("--new-session");

  // Network isolation setup phase (podman-rootless style, single userns). Grant
  // only the two capabilities the in-sandbox wrapper needs: CAP_SYS_ADMIN to
  // create/join the placeholder netns (unshare --net / nsenter) and
  // CAP_NET_ADMIN for pasta to configure the tap. The wrapper drops ALL caps
  // (setpriv) before the game runs, so the game itself ends up with none. Both
  // are retained within bwrap's SINGLE user namespace; pasta runs in attach mode
  // and never spawns its own userns, which keeps nested unprivileged userns
  // (gamescope/pressure-vessel) working. The HYDRA_PASTA_* env carries pasta's
  // path and DNS targets to the wrapper (avoids interpolating them into the
  // script text).
  if (networkIsolation) {
    // The wrapper must be pid 1. bwrap's own reaper would stay in the host
    // netns without capabilities, and the game could ptrace it to run
    // syscalls in the host netns. The wrapper keeps the setup capabilities, so
    // the capability-less game cannot ptrace it.
    bwrapArgs.push("--as-pid-1");
    bwrapArgs.push("--cap-add", "CAP_NET_ADMIN", "--cap-add", "CAP_SYS_ADMIN");
    bwrapArgs.push(
      "--setenv",
      "HYDRA_PASTA_BIN",
      toolPlace(networkIsolation.pastaPath)
    );
    if (networkIsolation.dnsForwardAddress) {
      bwrapArgs.push(
        "--setenv",
        "HYDRA_PASTA_DNS_FORWARD",
        networkIsolation.dnsForwardAddress
      );
    }
    if (networkIsolation.hostResolver) {
      bwrapArgs.push(
        "--setenv",
        "HYDRA_PASTA_DNS_HOST",
        networkIsolation.hostResolver
      );
    }
    const egress = networkIsolation.egress;
    if (egress) {
      bwrapArgs.push("--setenv", "HYDRA_EGRESS", "1");
      // The launcher loads the nft ruleset through the control socket; the
      // caller places it at this stdio index (see sandbox-stdio.ts). A planned
      // nft policy never falls back to ip rules, so they stay out of the sandbox.
      if (egress.nftPath) {
        bwrapArgs.push("--setenv", "HYDRA_EGRESS_CONTROL_FD", "4");
      } else if (egress.ipPath) {
        bwrapArgs.push(
          "--setenv",
          "HYDRA_EGRESS_IP_BIN",
          toolPlace(egress.ipPath),
          "--setenv",
          "HYDRA_EGRESS_IP_RULES",
          egress.ipCommands.map((command) => command.join(" ")).join("\n")
        );
      }
    }
  }

  // Install the compiled seccomp cBPF filter, read from the inherited fd the
  // caller places at this stdio index. Blocks a small Tier-A set of kernel-LPE /
  // escape syscalls (ENOSYS); everything else is allowed. Placed among the early
  // flags; it applies to the final exec regardless of position.
  if (typeof seccompFd === "number" && seccompFd >= 0) {
    bwrapArgs.push("--seccomp", String(seccompFd));
  }

  // What the game names or can write comes before the system. bwrap follows a
  // link that the game left in its home, so such a bind can land on any path of
  // the sandbox; every system mount comes later and covers it. When a persistent
  // per-game home is provided, bind it over $HOME so saves and shader caches
  // survive; otherwise create an empty $HOME on the tmpfs.
  bwrapArgs.push("--tmpfs", "/home");
  if (home) {
    if (isExistingPath(homePersistDir)) {
      bwrapArgs.push("--bind", homePersistDir, home);
    } else {
      bwrapArgs.push("--dir", home);
    }
  }

  const gameBinds = [
    ...[gameDir, winePrefix, ...extraBinds].map(
      (target) => ["--bind", target] as const
    ),
    ...[
      protonDir,
      ...extraRoBinds,
      ...(hideX11
        ? []
        : [env.XAUTHORITY, home ? path.join(home, ".Xauthority") : null]),
      home ? path.join(home, ".config", "MangoHud") : null,
    ].map((target) => ["--ro-bind", target] as const),
  ].filter((bind): bind is readonly ["--bind" | "--ro-bind", string] =>
    isExistingPath(bind[1])
  );
  // /tmp and /run are new, after the system: they hold no link of the game.
  const isLate = (target: string) => /^\/(tmp|run)\//.test(target);
  const lateBinds = gameBinds.filter(([, target]) => isLate(target));
  for (const [kind, target] of gameBinds) {
    if (!isLate(target)) bwrapArgs.push(kind, target, target);
  }

  // Read-only system tree.
  bwrapArgs.push(
    "--ro-bind",
    "/usr",
    "/usr",
    "--symlink",
    "usr/bin",
    "/bin",
    "--symlink",
    "usr/sbin",
    "/sbin",
    "--symlink",
    "usr/lib",
    "/lib",
    "--symlink",
    "usr/lib64",
    "/lib64",
    "--ro-bind",
    "/etc",
    "/etc",
    "--proc",
    "/proc",
    "--dev",
    "/dev",
    "--tmpfs",
    "/tmp",
    // --dev already provides a small /dev/shm; give games a full-sized tmpfs.
    "--tmpfs",
    "/dev/shm"
  );

  // Spoof /etc/machine-id with a per-game fake. Must come AFTER the whole-/etc
  // ro-bind above so it overlays that file (later binds win in bwrap). The real
  // /etc/machine-id is a stable, globally unique hardware fingerprint; a fake,
  // deterministic-per-game value stops games from fingerprinting the host or
  // correlating across titles. No /var/lib/dbus/machine-id bind is needed: /var
  // is never mounted into the sandbox, so that fallback path is simply absent.
  if (isExistingPath(machineIdFile)) {
    bwrapArgs.push("--ro-bind", machineIdFile, "/etc/machine-id");
  }

  // GPU access.
  if (isExistingPath("/dev/dri")) {
    bwrapArgs.push("--dev-bind", "/dev/dri", "/dev/dri");
  }

  for (const deviceName of listNvidiaDevices()) {
    const devicePath = path.join("/dev", deviceName);
    bwrapArgs.push("--dev-bind", devicePath, devicePath);
  }

  // Expose only udev-classified controllers. Keyboard/mouse nodes stay hidden.
  for (const devicePath of listSandboxInputDevices()) {
    bwrapArgs.push("--dev-bind", devicePath, devicePath);
  }

  for (const devicePath of cameraDevices) {
    bwrapArgs.push("--dev-bind", devicePath, devicePath);
  }

  // pasta creates its userspace tap through /dev/net/tun, which the minimal
  // --dev /dev does not provide. Bind it only when isolating.
  if (networkIsolation && isExistingPath("/dev/net/tun")) {
    bwrapArgs.push("--dev-bind", "/dev/net/tun", "/dev/net/tun");
  }

  // /sys is required for GPU / device discovery. A whole-tree ro bind is
  // acceptable here.
  if (isExistingPath("/sys")) {
    bwrapArgs.push("--ro-bind", "/sys", "/sys");
  }

  bwrapArgs.push("--tmpfs", "/run");
  for (const [kind, target] of lateBinds) {
    bwrapArgs.push(kind, target, target);
  }
  if (runtimeDir) {
    bwrapArgs.push("--dir", runtimeDir);
  }

  // /etc/resolv.conf is a symlink into /run/systemd/resolve on systemd hosts;
  // re-expose it after the /run tmpfs so DNS keeps working.
  if (isExistingPath("/run/systemd/resolve")) {
    bwrapArgs.push("--ro-bind", "/run/systemd/resolve", "/run/systemd/resolve");
  }

  // On NetworkManager-managed hosts (SteamOS included) /etc/resolv.conf is a
  // symlink into /run/NetworkManager; re-expose it after the /run tmpfs too.
  if (isExistingPath("/run/NetworkManager")) {
    bwrapArgs.push("--ro-bind", "/run/NetworkManager", "/run/NetworkManager");
  }

  // When isolating, the host resolver (usually 127.0.0.53) is unreachable from
  // the game's fresh netns, so overlay a generated resolv.conf pointing at
  // pasta's DNS-forward address. Bound at the resolved /etc/resolv.conf symlink
  // target and LAST, so it wins over the re-exposed host resolver files above.
  if (
    networkIsolation?.resolvConfSource &&
    networkIsolation.resolvConfDest &&
    isExistingPath(networkIsolation.resolvConfSource)
  ) {
    bwrapArgs.push(
      "--ro-bind",
      networkIsolation.resolvConfSource,
      networkIsolation.resolvConfDest
    );
  }

  // Proton's Steam Linux Runtime (pressure-vessel) binds the session D-Bus
  // socket advertised by DBUS_SESSION_BUS_ADDRESS without checking that it
  // exists, and its nested bwrap aborts when the source is missing. The real
  // session bus is deliberately NOT shared with games (it would be a sandbox
  // escape via e.g. systemd-run), so satisfy the bind with a dead placeholder.
  if (runtimeDir) {
    bwrapArgs.push("--ro-bind", "/dev/null", path.join(runtimeDir, "bus"));
  }

  // Set-up tools outside /usr go below bwrap's own /dev: their folder can be in
  // the home, which the game can write.
  for (const tool of [
    networkIsolation?.pastaPath,
    networkIsolation?.egress?.ipPath,
  ]) {
    if (tool && isExistingPath(tool) && toolPlace(tool) !== tool) {
      bwrapArgs.push("--ro-bind", tool, toolPlace(tool));
    }
  }

  // The session X11 sockets/cookies are dropped when hideX11 is set (gamescope
  // hosts a private Xwayland inside the sandbox).
  const sockets: string[] = hideX11 ? [] : ["/tmp/.X11-unix"];

  if (runtimeDir) {
    for (const socketName of listRuntimeSockets(runtimeDir, env)) {
      sockets.push(path.join(runtimeDir, socketName));
    }
    if (audio && "hostSockets" in audio) {
      sockets.push(path.join(runtimeDir, "pulse", "native"));
      if (audio.hostSockets === "all") {
        sockets.push(path.join(runtimeDir, "pipewire-0"));
      }
    }
  }

  for (const target of sockets) {
    if (isExistingPath(target)) {
      bwrapArgs.push("--ro-bind", target, target);
    }
  }

  if (runtimeDir && audio && "pulseSocket" in audio) {
    bwrapArgs.push(
      "--ro-bind",
      audio.pulseSocket,
      path.join(runtimeDir, "pulse", "native")
    );
  }

  // When isolating, the bwrap payload is the network-isolation wrapper (it sets
  // up the netns + pasta in bwrap's own userns, then runs the game inside it
  // with caps dropped); otherwise the game runs directly.
  const payload = networkIsolation
    ? buildNetworkIsolationPayload(command, args)
    : { command, args };

  bwrapArgs.push("--", payload.command, ...payload.args);

  return { command: BWRAP_PATH, args: bwrapArgs };
};
