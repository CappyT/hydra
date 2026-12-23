import crypto from "node:crypto";
import {
  spawn,
  spawnSync,
  type ChildProcess,
  type SpawnOptions,
} from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import type { Game, UserPreferences } from "@types";
import { Sandbox } from "@main/services/sandbox";
import {
  assertSandboxAvailable,
  SandboxUnavailableError,
} from "@main/services/sandbox-command-builder";
import {
  buildSeccompFilter,
  resolveSeccomp,
  type FilterMode,
  type ProtectionLevel,
  type SeccompResolution,
} from "@main/services/sandbox-seccomp";
import {
  DNS_FORWARD_ADDRESS,
  isNetworkIsolationAvailable,
  isNetworkIsolationEnabled,
  resolveHostResolver,
  resolvePastaPath,
  resolveSandboxResolvConfDest,
  type SandboxEgressOptions,
  type SandboxNetworkIsolationOptions,
} from "@main/services/sandbox-network";
import {
  buildEgressPolicy,
  parseHostAddresses,
  parseRouteSubnets,
} from "@main/services/sandbox-egress";
import { ensureFilteredPulseSocket } from "@main/services/sandbox-audio";
import { listSandboxCameraDevices } from "@main/services/sandbox-input";
import {
  resolveSandboxPermissions,
  type SandboxPermissions,
} from "@main/services/sandbox-permissions";
import { logger } from "@main/services/logger";
import {
  sandboxAudioPath,
  sandboxHomesPath,
  sandboxMachineIdsPath,
  sandboxResolvConfPath,
  sandboxSeccompFilterPath,
} from "@main/constants";
import { removePlantedLinks } from "./planted-links";
import { assertSafeSandboxPath } from "./sandbox-paths";
import { moveLaunchEnvIntoPayload } from "./sandbox-env";
import { resolveSystemBinary } from "./resolve-system-binary";
import {
  nsenterSupportsKeepCaps,
  serveEgressControl,
  type EgressLoad,
} from "./sandbox-egress-loader";
import {
  SANDBOX_SECCOMP_FD,
  buildSandboxStdio,
  type SandboxStdioEntry,
} from "./sandbox-stdio";
import type { ResolvedLaunchCommand } from "./resolve-launch-command";

/**
 * Extends a resolved launch command with what a sandboxed spawn must provide:
 * the seccomp filter (fd {@link SANDBOX_SECCOMP_FD}) and the egress ruleset the
 * launcher loads into the game's namespace (control socket). Each is absent when
 * it does not apply. Spawn through {@link spawnSandboxed}, which handles both.
 */
export interface SandboxedLaunchCommand extends ResolvedLaunchCommand {
  seccompFilterPath?: string;
  egressLoad?: EgressLoad;
}

type SandboxGame = Pick<
  Game,
  | "sandboxDisabled"
  | "sandboxExtraPaths"
  | "sandboxShareIpc"
  | "networkIsolationDisabled"
  | "seccompLevel"
  | "seccompAudit"
  | "allowLocalNetwork"
  | "allowMicrophone"
  | "allowCamera"
>;

export interface SandboxLaunchContext {
  userPreferences?: UserPreferences | null;
  game?: SandboxGame | null;
  /**
   * Stable per-game identity (e.g. `levelKeys.game(shop, objectId)`). When
   * provided, a persistent per-game sandbox home is created and bound so native
   * saves and shader caches survive across launches. Callers without a game
   * identity omit it and fall back to the ephemeral home.
   */
  gameKey?: string | null;
  /** Game directory, bound read-write. */
  gameDir: string;
  /** Wine/Proton prefix, bound read-write when present. */
  winePrefix?: string | null;
  /** Proton installation directory, bound read-only when present. */
  protonDir?: string | null;
  /**
   * Extra read-write paths required by this launch flavor (e.g. emulator
   * config/save dirs and the disc directory), on top of the user-configured
   * per-game extra paths.
   */
  additionalBinds?: string[];
  /**
   * Extra read-only paths required by this launch flavor (e.g. the bundled
   * umu-run zipapp under the AppImage mount, hidden by the /tmp tmpfs).
   */
  additionalRoBinds?: string[];
  /**
   * When true, the session X11 binds are omitted from the sandbox. Set by the
   * launch sites when gamescope wraps the launch on a Wayland session, so the
   * game only sees gamescope's private embedded Xwayland.
   */
  hideX11?: boolean;
}

const ensureWinePrefixDir = (winePrefix?: string | null) => {
  if (!winePrefix) return;

  try {
    fs.mkdirSync(winePrefix, { recursive: true });
  } catch (error) {
    logger.error("Failed to ensure wine prefix dir for sandbox", error);
    throw new SandboxUnavailableError(
      "Could not prepare the game prefix. Launch refused."
    );
  }
};

/**
 * Sanitizes a per-game key (e.g. `levelKeys.game(shop, objectId)`) into a
 * filesystem-safe directory name. Shared so the sandbox home and any code that
 * needs to locate that home derive the same path.
 */
export const sanitizeSandboxGameKey = (gameKey: string): string =>
  gameKey.replace(/[^a-zA-Z0-9._-]/g, "_");

/**
 * Resolves (and creates) the persistent per-game sandbox home directory. Real
 * home stays hidden; the game sees this directory bound over $HOME.
 */
const ensureSandboxHome = (gameKey?: string | null): string | undefined => {
  if (!gameKey) return undefined;

  const sanitized = sanitizeSandboxGameKey(gameKey);
  const homePersistDir = path.join(sandboxHomesPath, sanitized);

  try {
    fs.mkdirSync(homePersistDir, { recursive: true });
    return homePersistDir;
  } catch (error) {
    logger.error("Failed to ensure sandbox home dir", error);
    throw new SandboxUnavailableError(
      "Could not prepare the game sandbox home. Launch refused."
    );
  }
};

/**
 * Writes (and returns the path to) a per-game fake `/etc/machine-id`. The value
 * is a deterministic hash of the game key rendered as 32 lowercase hex chars +
 * newline (the machine-id format): stable per game so the game is not confused
 * by an id changing under it, yet different across games so two titles cannot
 * correlate to a single host fingerprint. Storage failures refuse launch rather than expose the host identity.
 */
const ensureSandboxMachineId = (
  gameKey?: string | null
): string | undefined => {
  if (!gameKey) return undefined;

  const sanitized = sanitizeSandboxGameKey(gameKey);
  const machineIdFile = path.join(sandboxMachineIdsPath, sanitized);

  try {
    const fakeMachineId =
      crypto.createHash("sha256").update(gameKey).digest("hex").slice(0, 32) +
      "\n";

    fs.mkdirSync(sandboxMachineIdsPath, { recursive: true });
    fs.writeFileSync(machineIdFile, fakeMachineId);
    return machineIdFile;
  } catch (error) {
    logger.error("Failed to write sandbox machine-id", error);
    throw new SandboxUnavailableError(
      "Could not prepare the game sandbox identity. Launch refused."
    );
  }
};

/** Per-variant seccomp filter path: `sandbox-seccomp-<level>-<mode>.bpf` next to
 *  the legacy single-file location. Each (level, mode) combination gets its own
 *  precompiled file so switching levels/modes never rewrites a shared file. */
const seccompFilterVariantPath = (
  level: ProtectionLevel,
  mode: FilterMode
): string =>
  path.join(
    path.dirname(sandboxSeccompFilterPath),
    `sandbox-seccomp-${level}-${mode}.bpf`
  );

// Memoized per (level, mode) variant: each is written once per process (so an
// app update always refreshes it) then reused.
const cachedSeccompFilterPaths = new Map<string, string>();

/** Writes and caches an enforcing/audit filter. Storage errors refuse launch. */
const ensureSeccompFilterFile = (
  level: ProtectionLevel,
  mode: FilterMode
): string => {
  const variantKey = `${level}-${mode}`;
  const cached = cachedSeccompFilterPaths.get(variantKey);
  if (cached) return cached;

  try {
    const filterPath = seccompFilterVariantPath(level, mode);
    fs.mkdirSync(path.dirname(filterPath), { recursive: true });
    fs.writeFileSync(filterPath, buildSeccompFilter(level, mode));
    cachedSeccompFilterPaths.set(variantKey, filterPath);
    return filterPath;
  } catch (error) {
    logger.error("Failed to write required seccomp filter", error);
    throw new SandboxUnavailableError(
      "Could not prepare the required seccomp filter. Game launch refused."
    );
  }
};

let cachedResolvConfPath: string | null = null;

/**
 * Writes (once per process) the generated resolv.conf bound into isolated
 * sandboxes and returns its path, or undefined on failure. The single
 * `nameserver` is pasta's DNS-forward address; pasta relays those queries to
 * the real host resolver. On failure the caller drops the resolv.conf override
 * (and the DNS-forward), so pasta falls back to its own DNS handling.
 */
const ensureSandboxResolvConf = (): string | undefined => {
  if (cachedResolvConfPath) return cachedResolvConfPath;

  try {
    fs.mkdirSync(path.dirname(sandboxResolvConfPath), { recursive: true });
    fs.writeFileSync(
      sandboxResolvConfPath,
      `nameserver ${DNS_FORWARD_ADDRESS}\noptions edns0\n`
    );
    cachedResolvConfPath = sandboxResolvConfPath;
    return cachedResolvConfPath;
  } catch (error) {
    logger.warn("Failed to write sandbox resolv.conf", error);
    return undefined;
  }
};

let keepCapsWarned = false;

/**
 * Builds the egress policy of the isolated namespace: the host's own addresses
 * are always rejected, the local networks unless the game holds the permission.
 * `ip` lists the host addresses (node omits interfaces that are down, and their
 * addresses still reach the host) and is the fallback engine; nft is preferred.
 * The launcher loads nft through `nsenter --keep-caps` (util-linux 2.40 or
 * newer): without that option nft is not planned and the ip rules apply.
 */
const resolveEgress = (
  allowLocalNetwork: boolean,
  dnsForwardAddress: string | undefined
): SandboxEgressOptions => {
  const ipPath = resolveSystemBinary(["ip"]);
  const ip = (args: string[]): string | null => {
    if (!ipPath) return null;
    const result = spawnSync(ipPath, ["-j", ...args], {
      encoding: "utf8",
      timeout: 3000,
      env: { PATH: "/usr/bin:/bin" },
    });
    return result.status === 0 ? result.stdout : null;
  };
  const read = <T>(output: string | null, parse: (json: string) => T | null) =>
    output === null ? null : parse(output);

  const hostAddresses = read(ip(["addr", "show"]), parseHostAddresses);
  const routes4 = read(ip(["-4", "route", "show"]), parseRouteSubnets);
  const routes6 = read(ip(["-6", "route", "show"]), parseRouteSubnets);
  if (!ipPath || !hostAddresses || !routes4 || !routes6) {
    throw new SandboxUnavailableError(
      "Network isolation needs the ip tool (iproute2) to read the host addresses and routes. Install iproute2 or explicitly disable network isolation for this game."
    );
  }

  const policy = buildEgressPolicy({
    hostAddresses,
    routedSubnets: [...routes4, ...routes6],
    allowLocalNetwork,
    dnsForwardAddress,
  });
  const nft = resolveSystemBinary(["nft"]);
  const nftPath = nft && nsenterSupportsKeepCaps() ? nft : undefined;
  if (nft && !nftPath && !keepCapsWarned) {
    keepCapsWarned = true;
    logger.warn(
      "nsenter has no --keep-caps (util-linux >= 2.40 needed): the sandbox egress policy uses ip rules, which do not stop a socket bound to an interface."
    );
  }

  return { ...policy, nftPath, ipPath };
};

/**
 * Audio sockets of the launch. Without the microphone permission the game gets
 * the filtered, playback-only endpoint; a filtered endpoint that cannot start
 * refuses the launch. The permission gives the session PulseAudio socket. The
 * session PipeWire socket also carries webcams and screen-share streams, so it
 * needs the camera permission as well.
 */
const resolveAudio = (
  permissions: SandboxPermissions
): { hostSockets: "pulse" | "all" } | { pulseSocket: string } => {
  if (permissions.allowMicrophone) {
    return { hostSockets: permissions.allowCamera ? "all" : "pulse" };
  }

  const pipewirePulsePath = resolveSystemBinary(["pipewire-pulse"]);
  const runtimeDir = process.env.XDG_RUNTIME_DIR;
  try {
    if (!pipewirePulsePath || !runtimeDir) {
      throw new Error("pipewire-pulse or XDG_RUNTIME_DIR is missing");
    }
    return {
      pulseSocket: ensureFilteredPulseSocket({
        directory: sandboxAudioPath,
        runtimeDir,
        pipewirePulsePath,
        setprivPath: resolveSystemBinary(["setpriv"]),
        home: process.env.HOME,
      }),
    };
  } catch (error) {
    logger.error("Failed to start the filtered audio endpoint", error);
    throw new SandboxUnavailableError(
      "Could not start the filtered audio endpoint. It needs pipewire-pulse and a running PipeWire session: install pipewire-pulse. The microphone permission of the game bypasses the filter."
    );
  }
};

/** Only an explicit opt-out may select the host network. Missing tools fail closed. */
const resolveNetworkIsolation = (
  userPreferences: UserPreferences | null | undefined,
  game: SandboxGame | null | undefined,
  permissions: SandboxPermissions
): SandboxNetworkIsolationOptions | undefined => {
  if (!isNetworkIsolationEnabled(userPreferences, game)) return undefined;

  const pastaPath = resolvePastaPath();
  if (!pastaPath || !isNetworkIsolationAvailable()) {
    throw new SandboxUnavailableError(
      "Network isolation is enabled but a trusted pasta (passt) binary is unavailable. Install passt or explicitly disable network isolation for this game."
    );
  }

  // Determine the host resolver up front (before the sandbox overlays its own
  // resolv.conf). When known, forward DNS through pasta; otherwise fall back to
  // pasta's default DNS handling with no override.
  const hostResolver = resolveHostResolver();
  const resolvConfSource = hostResolver ? ensureSandboxResolvConf() : undefined;
  const forwardsDns = Boolean(hostResolver && resolvConfSource);

  return {
    pastaPath,
    ...(hostResolver && resolvConfSource
      ? {
          dnsForwardAddress: DNS_FORWARD_ADDRESS,
          hostResolver,
          resolvConfSource,
          resolvConfDest: resolveSandboxResolvConfDest(),
        }
      : {}),
    egress: resolveEgress(
      permissions.allowLocalNetwork,
      forwardsDns ? DNS_FORWARD_ADDRESS : undefined
    ),
  };
};

/**
 * Logs one concise line each for the two hardening layers at every sandboxed
 * launch (into the app's existing launch log): the effective seccomp state
 * (level + mode + whether it came from the per-game override or the global
 * preference, or "disabled") and the network-isolation state (isolated via
 * pasta / disabled / pasta missing). Read-only — never affects the launch.
 */
const logSandboxHardeningState = (
  seccomp: SeccompResolution,
  userPreferences: UserPreferences | null | undefined,
  game: SandboxGame | null | undefined,
  networkIsolation: SandboxNetworkIsolationOptions | undefined,
  permissions: SandboxPermissions
): void => {
  logger.info(
    seccomp.enabled
      ? `Sandbox seccomp: ${seccomp.level}/${seccomp.mode} (from ${seccomp.source})`
      : `Sandbox seccomp: disabled (from ${seccomp.source})`
  );

  const networkState = networkIsolation
    ? "isolated (pasta)"
    : isNetworkIsolationEnabled(userPreferences, game)
      ? "disabled (pasta unavailable)"
      : "disabled";
  logger.info(`Sandbox network isolation: ${networkState}`);
  const granted = Object.entries(permissions)
    .filter(([, allowed]) => allowed)
    .map(([name]) => name);
  logger.info(
    `Sandbox permissions: ${granted.length > 0 ? granted.join(", ") : "none"}`
  );
};

/** Opens the compiled seccomp filter of a launch. Null when it has none. */
const openSeccompFd = (
  launch: Pick<SandboxedLaunchCommand, "seccompFilterPath">
): number | null => {
  if (!launch.seccompFilterPath) return null;

  try {
    return fs.openSync(launch.seccompFilterPath, "r");
  } catch (error) {
    // Never spawn a command whose required filter could not be opened.
    logger.error("Failed to open required seccomp filter fd", error);
    throw new SandboxUnavailableError(
      "Could not open the required seccomp filter. Game launch refused."
    );
  }
};

/**
 * Spawns a launch returned by {@link wrapWithSandbox}. Every sandboxed spawn
 * goes through here: it opens the seccomp filter at fd 3, adds the egress
 * control socket at fd 4 and serves the wrapper's egress request when the launch
 * carries a ruleset. A caller that spawns on its own would leave the wrapper
 * without the channel, and the wrapper refuses to start the game.
 */
export const spawnSandboxed = (
  launch: Pick<
    SandboxedLaunchCommand,
    "command" | "args" | "seccompFilterPath" | "egressLoad"
  >,
  stdio: [SandboxStdioEntry, SandboxStdioEntry, SandboxStdioEntry],
  options: Omit<SpawnOptions, "stdio" | "shell">
): ChildProcess => {
  const seccompFd = openSeccompFd(launch);
  try {
    const child = spawn(launch.command, launch.args, {
      ...options,
      shell: false,
      stdio: buildSandboxStdio(stdio, seccompFd, Boolean(launch.egressLoad)),
    });
    if (launch.egressLoad) {
      void serveEgressControl(child, launch.egressLoad, {
        log: (message) => logger.warn(message),
      });
    }
    return child;
  } finally {
    // The child inherited its own dup at fd 3; closing this copy is safe.
    if (seccompFd !== null) {
      try {
        fs.closeSync(seccompFd);
      } catch {
        // Already closed.
      }
    }
  }
};

/**
 * Wraps an already-resolved launch command inside the bubblewrap sandbox when
 * the sandbox is enabled (globally by default, unless disabled). Throws
 * SandboxUnavailableError when the sandbox is enabled but bwrap is missing, so
 * that no launch silently escapes the sandbox. When the sandbox is enabled and
 * seccomp is not disabled, the result also carries `seccompFilterPath`; with
 * an nft egress policy it carries `egressLoad`. The caller spawns the result
 * with {@link spawnSandboxed}.
 */
export const wrapWithSandbox = (
  resolved: ResolvedLaunchCommand,
  context: SandboxLaunchContext
): SandboxedLaunchCommand => {
  const {
    userPreferences,
    game,
    gameKey,
    gameDir,
    winePrefix,
    protonDir,
    additionalBinds = [],
    additionalRoBinds = [],
    hideX11 = false,
  } = context;

  const sandboxEnabled = Sandbox.isEnabled(userPreferences, game);
  if (!sandboxEnabled) {
    return resolved;
  }

  for (const target of [
    gameDir,
    winePrefix,
    ...additionalBinds,
    ...(game?.sandboxExtraPaths ?? []),
  ]) {
    if (target)
      assertSafeSandboxPath(
        target,
        process.env.HOME || "/home",
        path.dirname(sandboxHomesPath)
      );
  }

  // Fail closed: never let a launch escape the sandbox when bwrap is missing.
  assertSandboxAvailable(sandboxEnabled, Sandbox.isAvailable());

  // On a first launch the wine prefix dir does not exist yet; create it before
  // binding so Proton writes the prefix (saves, achievements) to the host and
  // not into the sandbox tmpfs.
  ensureWinePrefixDir(winePrefix);

  const homePersistDir = ensureSandboxHome(gameKey);
  const home = process.env.HOME;
  if (homePersistDir && home)
    removePlantedLinks(homePersistDir, home, [
      gameDir,
      winePrefix,
      protonDir,
      ...additionalBinds,
      ...additionalRoBinds,
      ...(game?.sandboxExtraPaths ?? []),
      path.join(home, ".Xauthority"),
      path.join(home, ".config", "MangoHud"),
    ]);
  const machineIdFile = ensureSandboxMachineId(gameKey);

  // Resolve the effective seccomp state (per-game override wins over the global
  // preference; per-game "off" or the global kill-switch disables it) and build
  // the matching filter variant first, so the `--seccomp` flag is only emitted
  // when the fd will actually be available at spawn time (args and fd stay in
  // agreement).
  const seccomp = resolveSeccomp(userPreferences, game);
  const seccompFilterPath = seccomp.enabled
    ? ensureSeccompFilterFile(seccomp.level, seccomp.mode)
    : undefined;

  const permissions = resolveSandboxPermissions(userPreferences, game);
  const networkIsolation = resolveNetworkIsolation(
    userPreferences,
    game,
    permissions
  );
  const audio = resolveAudio(permissions);

  logSandboxHardeningState(
    seccomp,
    userPreferences,
    game,
    networkIsolation,
    permissions
  );

  // A gamescope from ~/.local/bin (SteamOS) is hidden by the /home tmpfs, so
  // expose the exact trusted binary the launch runs, as for pasta.
  const gamescopePath = resolveSystemBinary(["gamescope"]);
  const wrapperRoBinds =
    gamescopePath &&
    [resolved.command, ...resolved.args].includes(gamescopePath)
      ? [gamescopePath]
      : [];

  // Launch variables reach only the game, never bwrap, the wrapper or pasta.
  // They also must not steer the host-side binds (XAUTHORITY, XDG_RUNTIME_DIR,
  // GAMESCOPE_WAYLAND_DISPLAY), so the profile reads the host env only.
  const payload = moveLaunchEnvIntoPayload(resolved);

  const { command, args } = Sandbox.wrapCommand({
    command: payload.command,
    args: payload.args,
    env: process.env,
    gameDir,
    winePrefix,
    protonDir,
    extraBinds: [
      ...additionalBinds,
      ...(game?.sandboxExtraPaths?.filter(Boolean) ?? []),
    ],
    extraRoBinds: [...additionalRoBinds, ...wrapperRoBinds],
    homePersistDir,
    shareIpc: game?.sandboxShareIpc === true,
    hideX11,
    machineIdFile,
    seccompFd: seccompFilterPath ? SANDBOX_SECCOMP_FD : undefined,
    networkIsolation,
    audio,
    cameraDevices: permissions.allowCamera ? listSandboxCameraDevices() : [],
  });

  return {
    command,
    args,
    env: payload.env,
    seccompFilterPath,
    egressLoad: networkIsolation?.egress?.nftPath
      ? {
          nftPath: networkIsolation.egress.nftPath,
          nftRuleset: networkIsolation.egress.nftRuleset,
        }
      : undefined,
  };
};
