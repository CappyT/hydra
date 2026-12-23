// Writes the parity fixtures from the TypeScript of the Electron fork, the
// reference for the containment of this crate. It takes the reference from git,
// so it needs only Node 22.18 or later:
//
//   node crates/hydra-sandbox/tests/golden/generate.mjs
//
// The host facts are recorded input, so the result is the same on every machine.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { registerHooks } from "node:module";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const REFERENCE = "bbf5bba423cdf54ea0ef6212b52f905ee348a203";
const out = path.dirname(fileURLToPath(import.meta.url));
const reference = fs.mkdtempSync(path.join(os.tmpdir(), "hydra-reference-"));
process.on("exit", () => fs.rmSync(reference, { recursive: true, force: true }));
const git = (...args) =>
  execFileSync("git", ["-C", out, ...args], { maxBuffer: 1 << 28 });
const top = git("rev-parse", "--show-toplevel").toString().trim();
execFileSync("tar", ["-x", "-C", reference], {
  input: git("-C", top, "archive", REFERENCE, "src/main"),
});
// The reference imports its own files with ".js" or without an extension.
registerHooks({
  resolve: (specifier, context, next) =>
    next(
      specifier.startsWith(".")
        ? specifier.replace(/(\.js|\.ts)?$/, ".ts")
        : specifier,
      context
    ),
});

const load = (file) =>
  import(pathToFileURL(path.join(reference, "src/main", file)).href);
const seccomp = await load("services/sandbox-seccomp.ts");
const egress = await load("services/sandbox-egress.ts");
const network = await load("services/sandbox-network.ts");
const builder = await load("services/sandbox-command-builder.ts");
const extraction = await load("services/extraction-sandbox.ts");
const envs = await load("helpers/sandbox-env.ts");
const paths = await load("helpers/sandbox-paths.ts");
const gameDir = await load("helpers/sandbox-game-dir.ts");

const { existsSync, readdirSync, statSync, readFileSync } = fs;
const real = { ...fs };
const write = (name, value) =>
  real.writeFileSync(
    path.join(out, `${name}.json`),
    JSON.stringify(value, null, 1) + "\n"
  );

// ---------------------------------------------------------------- seccomp
write(
  "seccomp",
  ["low", "medium", "high"].flatMap((level) =>
    ["enforce", "audit"].map((mode) => ({
      level,
      mode,
      filter: Buffer.from(seccomp.buildSeccompFilter(level, mode)).toString(
        "hex"
      ),
    }))
  )
);

// ----------------------------------------------------------------- egress
const address = (local, prefixlen, extra = {}) => ({
  family: local.includes(":") ? "inet6" : "inet",
  local,
  prefixlen,
  scope: "global",
  ...extra,
});
const ADDRESSES = {
  desktop: [
    { ifname: "lo", addr_info: [address("127.0.0.1", 8, { scope: "host" }), address("::1", 128, { scope: "host" })] },
    { ifname: "enp5s0", addr_info: [address("192.168.5.22", 24), address("2001:db8:8f0a:1::22", 64), address("fe80::1c2d:3e4f:5a6b:7c8d", 64, { scope: "link" })] },
    { ifname: "virbr0", operstate: "DOWN", addr_info: [address("192.168.122.1", 24)] },
    { ifname: "tailscale0", addr_info: [address("100.101.102.103", 32), address("fd7a:115c:a1e0::1", 128)] },
    { ifname: "wg0", addr_info: [address("10.8.0.2", 30)] },
  ],
  odd: [
    { ifname: "a", addr_info: [address("8.8.4.4", 4), address("203.0.113.9", 8), address("2001:db8::", 12), address("::ffff:192.0.2.1", 96), address("10.0.0.1", 0)] },
    { ifname: "b", addr_info: [address("nonsense", 24), address("10.1.1.1", 33), { local: 5, prefixlen: 24 }, { local: "10.2.2.2" }] },
    { ifname: "c" },
    { ifname: "d", addr_info: [address("172.20.1.1", 23), address("172.20.1.1", 23)] },
  ],
  empty: [],
};
const ROUTES = {
  desktop4: [
    { dst: "default", gateway: "192.168.5.1", dev: "enp5s0" },
    { dst: "192.168.5.0/24", dev: "enp5s0" },
    { dst: "203.0.113.0/24", gateway: "10.8.0.1", dev: "wg0" },
    { dst: "198.51.100.7", dev: "wg0" },
    { type: "blackhole", dst: "10.99.0.0/16", dev: "lo" },
    { type: "unicast", dst: "10.50.0.0/16", dev: "wg0" },
    { type: "multicast", dst: "224.0.0.0/4", dev: "wg0" },
  ],
  desktop6: [
    { dst: "2001:db8:8f0a:1::/64", dev: "enp5s0" },
    { dst: "2001:db8:5::/48", dev: "wg0" },
    { dst: "fe80::/64", dev: "enp5s0" },
    { dst: "::1", dev: "lo" },
    { dst: "default", dev: "enp5s0" },
  ],
  odd: [{ dst: "1.0.0.0/7", dev: "x" }, { dst: "bad/24", dev: "x" }, { dst: "10.0.0.0/x", dev: "x" }, {}, { dst: 5 }],
  empty: [],
};
const BAD = ["", "x", "{}", "null", "5", '"a"'];
const egressCases = [];
for (const [addresses, routes] of [
  ["desktop", ["desktop4", "desktop6"]],
  ["odd", ["odd"]],
  ["empty", ["empty"]],
  ["desktop", ["odd", "desktop6"]],
])
  for (const allowLocalNetwork of [false, true])
    for (const dnsForwardAddress of [undefined, "169.254.1.1", "fe80::1"]) {
      const addressJson = JSON.stringify(ADDRESSES[addresses]);
      const routeJson = routes.map((name) => JSON.stringify(ROUTES[name]));
      egressCases.push({
        addresses: addressJson,
        routes: routeJson,
        allowLocalNetwork,
        dnsForwardAddress: dnsForwardAddress ?? null,
        policy: egress.buildEgressPolicy({
          hostAddresses: egress.parseHostAddresses(addressJson),
          routedSubnets: routeJson.flatMap(egress.parseRouteSubnets),
          allowLocalNetwork,
          dnsForwardAddress,
        }),
      });
    }
const RESOLVERS = [
  "nameserver 127.0.0.53\noptions edns0\n",
  "# x\nsearch lan\n  nameserver\t192.168.5.1\nnameserver 1.1.1.1\n",
  "nameserver fe80::1%eth0\nnameserver 2001:db8::1\n",
  "nameserver nope\nnameserver 999.1.1.1\n",
  "",
];
write("egress", {
  cases: egressCases,
  malformed: BAD.map((text) => ({
    text,
    addresses: egress.parseHostAddresses(text) === null,
    routes: egress.parseRouteSubnets(text) === null,
  })),
  resolvers: RESOLVERS.map((text) => ({
    text,
    resolver: network.parseHostResolver(text),
  })),
});

// ---------------------------------------------------------- bwrap arguments
const HOME = "/home/user";
const RUNTIME = "/run/user/1000";
const FULL_HOST = {
  exists: [
    "/dev/dri", "/dev/net/tun", "/sys", "/run/systemd/resolve", "/run/NetworkManager",
    "/data/homes/g", "/data/ids/g", "/data/resolv.conf", "/games/g", "/data/prefix",
    "/opt/proton", "/opt/umu-run", "/extra/one", "/usr/bin/pasta", "/usr/sbin/ip",
    `${HOME}/.Xauthority`, `${HOME}/.config/MangoHud`, "/tmp/.X11-unix", "/xauth",
    `${RUNTIME}/wayland-0`, `${RUNTIME}/wayland-1`, `${RUNTIME}/gamescope-0`,
    `${RUNTIME}/pulse/native`, `${RUNTIME}/pipewire-0`,
  ],
  lists: {
    "/dev": ["null", "nvidia0", "nvidiactl", "video0"],
    [RUNTIME]: ["wayland-1", "wayland-0", "wayland-0.lock", "bus", "gamescope-0"],
  },
  controllers: ["/dev/input/event7", "/dev/input/js0", "/dev/hidraw3"],
};
const BARE_HOST = { exists: ["/games/g"], lists: {}, controllers: [] };

const withHost = (host, run) => {
  const denied = () => {
    throw Object.assign(new Error("ENOENT"), { code: "ENOENT" });
  };
  fs.existsSync = (file) => host.exists.includes(file);
  fs.readdirSync = (dir) => {
    const devices = host.controllers
      .filter((file) => path.dirname(file) === dir)
      .map((file) => path.basename(file));
    const names = [...(host.lists[dir] ?? []), ...devices];
    return names.length > 0 ? names : denied();
  };
  fs.statSync = (file) => {
    const index = host.controllers.indexOf(file);
    if (index < 0) denied();
    return { isCharacterDevice: () => true, rdev: BigInt((13 << 8) | index) };
  };
  fs.readFileSync = (file) =>
    /^\/run\/udev\/data\/c13:\d+$/.test(file) ? "E:ID_INPUT_JOYSTICK=1\n" : denied();
  try {
    return run();
  } finally {
    Object.assign(fs, { existsSync, readdirSync, statSync, readFileSync });
  }
};

const HOST_ENV = {
  HOME, XDG_RUNTIME_DIR: RUNTIME, XAUTHORITY: "/xauth", WAYLAND_DISPLAY: "wayland-1",
};
const ISOLATED = {
  pastaPath: "/usr/bin/pasta",
  dnsForwardAddress: "169.254.1.1",
  hostResolver: "127.0.0.53",
  resolvConfSource: "/data/resolv.conf",
  resolvConfDest: "/run/systemd/resolve/stub-resolv.conf",
  egress: {
    nftPath: "/usr/sbin/nft", nftRuleset: "table", ipPath: "/usr/sbin/ip",
    ipCommands: [["rule", "add", "a"], ["-6", "rule", "add", "b"]],
  },
};
const IP_ONLY = { ...ISOLATED, egress: { ...ISOLATED.egress, nftPath: undefined } };
const NO_DNS = { pastaPath: "/usr/bin/pasta", egress: ISOLATED.egress };
const BASE = {
  command: "/games/g/run", args: ["-a", "b c"], env: HOST_ENV, gameDir: "/games/g",
  winePrefix: "/data/prefix", protonDir: "/opt/proton",
  extraBinds: ["/extra/one", "/extra/missing"], extraRoBinds: ["/opt/umu-run"],
  homePersistDir: "/data/homes/g", machineIdFile: "/data/ids/g", seccompFd: 3,
  networkIsolation: ISOLATED, audio: { pulseSocket: "/data/audio/native" },
};
const VARIANTS = {
  default: {},
  "ip rules": { networkIsolation: IP_ONLY },
  "no dns": { networkIsolation: NO_DNS },
  "host network": { networkIsolation: undefined },
  "no seccomp": { seccompFd: undefined },
  "shared ipc": { shareIpc: true },
  "hidden x11": { hideX11: true },
  microphone: { audio: { hostSockets: "pulse" } },
  "microphone and camera": { audio: { hostSockets: "all" }, cameraDevices: ["/dev/video0"] },
  camera: { cameraDevices: ["/dev/video0", "/dev/video2"] },
  "no audio": { audio: undefined },
  "no prefix": { winePrefix: undefined, protonDir: undefined, extraBinds: [], extraRoBinds: [] },
  "no home": { homePersistDir: undefined, machineIdFile: undefined },
  "missing home": { homePersistDir: "/data/homes/missing", machineIdFile: "/data/ids/missing" },
  "found wayland": { env: { ...HOST_ENV, WAYLAND_DISPLAY: undefined } },
  "bad wayland": { env: { ...HOST_ENV, WAYLAND_DISPLAY: "../bus" } },
  "gamescope display": { env: { ...HOST_ENV, GAMESCOPE_WAYLAND_DISPLAY: "gamescope-0" } },
  "no runtime": { env: { HOME } },
};
const profiles = [];
for (const [hostName, host] of [["full", FULL_HOST], ["bare", BARE_HOST]])
  for (const [name, change] of Object.entries(VARIANTS)) {
    const options = { ...BASE, ...change };
    const { args } = withHost(host, () => builder.buildSandboxArgs(options));
    profiles.push({ name: `${name}, ${hostName} host`, host, options, args });
  }
const EXTRACTIONS = [
  { binds: [{ path: "/dl/a.7z", writable: false }, { path: "/dl/out", writable: true }], chdir: "/dl/out" },
  { binds: [{ path: "/dl", writable: true }, { path: "/dl/a.7z", writable: false }, { path: "/b/c/d", writable: true }, { path: "/b", writable: false }], chdir: "/dl" },
  { binds: [{ path: "/dl/a.rar", writable: false }], chdir: "/dl" },
];
write("profile", {
  wrapper: builder.NETWORK_ISOLATION_WRAPPER,
  interactive: profiles,
  closed: EXTRACTIONS.map((options) => ({
    ...options,
    args: extraction.buildExtractionSandboxArgs("/opt/7zzs", ["x", "a b"], options).args,
  })),
});

// ------------------------------------------------------------- environment
const NAMES = [
  "HOME", "PATH", "PWD", "OLDPWD", "LANG", "LANGUAGE", "LC_ALL", "WINEPREFIX", "WINEDEBUG",
  "PROTONPATH", "PROTON_LOG", "STEAM_COMPAT_DATA_PATH", "SteamAppId", "UMU_ID", "GAMEID",
  "DXVK_HUD", "VKD3D_CONFIG", "MANGOHUD", "GAMESCOPE_WAYLAND_DISPLAY", "SDL_VIDEODRIVER",
  "PULSE_SERVER", "PIPEWIRE_REMOTE", "VK_ICD_FILENAMES", "VULKAN_SDK", "MESA_LOADER", "DRI_PRIME",
  "LIBGL_DEBUG", "__GL_SYNC", "__NV_PRIME", "__VK_LAYER", "NV_X", "NVIDIA_X", "RADV_PERFTEST",
  "AMD_VULKAN_ICD", "ACO_DEBUG", "GALLIUM_HUD", "WAYLAND_DISPLAY", "GDK_BACKEND", "QT_QPA_PLATFORM",
  "FREETYPE_PROPERTIES", "FONTCONFIG_FILE", "ENABLE_VKBASALT", "DISABLE_X", "HYDRA_UMU_X",
  "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR", "XDG_SESSION_TYPE", "XAUTHORITY", "TERM", "SHELL",
  "AWS_SECRET_ACCESS_KEY", "GITHUB_TOKEN", "SSH_AUTH_SOCK", "SSH_CLIENT", "BASH_ENV", "ENV",
  "BASH_FUNC_x%%", "LD_PRELOAD", "LD_LIBRARY_PATH", "PYTHONPATH", "HYDRA_ANYTHING", "APPIMAGE", "home", "",
];
const kept = envs.buildSandboxEnv(Object.fromEntries(NAMES.map((name) => [name, "v"])));
const PAYLOADS = [
  { env: {}, command: "/g/a=b", args: ["x"] },
  { env: { LD_PRELOAD: "/a b.so", X: "1=2" }, command: "/g/run", args: ["x", "y z"] },
  { env: { X: "1" }, command: "/g/a=b", args: [] },
  { env: { "1X": "1" }, command: "/g/run", args: [] },
  { env: { "A-B": "1" }, command: "/g/run", args: [] },
  { env: { "": "1" }, command: "/g/run", args: [] },
];
write("env", {
  names: NAMES.map((name) => ({ name, kept: name in kept })),
  payloads: PAYLOADS.map((input) => {
    try {
      const { command, args } = envs.moveLaunchEnvIntoPayload(input);
      return { ...input, env: Object.entries(input.env), argv: [command, ...args] };
    } catch {
      return { ...input, env: Object.entries(input.env), argv: null };
    }
  }),
});

// ------------------------------------------------------------------- paths
// "@" is the root of a tree that both sides create in a temporary folder.
const DIRS = [
  "home/.ssh", "home/.config/autostart", "home/.config/rclone", "home/.config/data/Downloads/g",
  "home/.config/data/sandbox-homes/g", "home/.config/data/wine-prefixes/g", "home/.config/data/wine-prefix",
  "home/.config/data/db", "home/.config/other", "home/.local/share/Steam/steamapps/common/g",
  "home/.local/share/Steam/ubuntu12_32", "home/.local/share/lutris/runners/w", "home/.local/share/lutris/g",
  "home/.local/share/umu", "home/.local/bin", "home/.wine/drive_c", "home/.steam", "home/bin",
  "home/Games/g/bin", "home/.hidden/g", "run/pulse", "mnt/disk/g", "outside",
];
const LINKS = {
  "home/Games/ssh": "@/home/.ssh",
  "home/Games/autostart": "@/home/.config/autostart",
  "home/Games/home": "@/home",
  "home/Games/disk": "@/mnt/disk",
  "home/Games/loop": "@/home/Games/loop",
  "home/Games/runtime": "@/run",
  "home/.steam/steam": "@/home/.local/share/Steam",
  "home/.steam/root": "@/home/.local/share/Steam",
};
const TARGETS = [
  "/", "relative", "", "/proc", "/proc/sys/kernel", "/sys/fs", "/dev", "/dev/shm/x", "/run", "/run/user/1/x",
  "/run/media/u/d/g", "/run/media", "/tmp", "/tmp/g", "/usr", "/home", "/etc/x", "@", "@/home", "@/run",
  "@/run/pulse", "@/mnt/disk/g", "@/mnt/new/deep/g", "@/outside",
  "@/home/Games", "@/home/Games/g", "@/home/Games/g/bin", "@/home/Games/new",
  "@/home/Games/ssh", "@/home/Games/ssh/x", "@/home/Games/autostart", "@/home/Games/home",
  "@/home/Games/home/.ssh", "@/home/Games/disk/g", "@/home/Games/loop", "@/home/Games/runtime/pulse",
  "@/home/.ssh", "@/home/.gnupg/x", "@/home/.bashrc", "@/home/bin", "@/home/bin/x", "@/home/.local", "@/home/.local/bin",
  "@/home/.config", "@/home/.config/autostart/x", "@/home/.config/other", "@/home/.config/rclone",
  "@/home/.config/data", "@/home/.config/data/db", "@/home/.config/data/Downloads", "@/home/.config/data/Downloads/g",
  "@/home/.config/data/sandbox-homes", "@/home/.config/data/sandbox-homes/g", "@/home/.config/data/wine-prefixes",
  "@/home/.config/data/wine-prefixes/new", "@/home/.config/data/wine-prefix", "@/home/.config/data/wine-prefix/x",
  "@/home/.hidden", "@/home/.hidden/g", "@/home/.newhidden/g", "@/home/.wine", "@/home/.wine/drive_c",
  "@/home/.local/share", "@/home/.local/share/Steam", "@/home/.local/share/Steam/ubuntu12_32",
  "@/home/.local/share/Steam/steamapps", "@/home/.local/share/Steam/steamapps/common/g",
  "@/home/.steam/steam/steamapps/common/g", "@/home/.steam", "@/home/.steam/root",
  "@/home/.local/share/lutris", "@/home/.local/share/lutris/g", "@/home/.local/share/lutris/runners/w",
  "@/home/.local/share/umu/x", "@/home/.local/share/bottles/bottles/b", "@/home/Games//g/./bin/",
  "@/home/Games/g/../../.hidden",
];
const root = real.realpathSync(real.mkdtempSync(path.join(os.tmpdir(), "hydra-golden-")));
const at = (value) => value.replace(/^@/, root);
try {
  for (const dir of DIRS) real.mkdirSync(path.join(root, dir), { recursive: true });
  for (const [link, target] of Object.entries(LINKS))
    real.symlinkSync(at(target), path.join(root, link));
  const verdict = (target) => {
    try {
      paths.assertSafeSandboxPath(at(target), at("@/home"), at("@/home/.config/data"), at("@/run"));
      return null;
    } catch (error) {
      if (error.code !== "SANDBOX_UNAVAILABLE") throw error;
      return error.message.replaceAll(root, "@");
    }
  };
  real.writeFileSync(path.join(root, "home/Games/g/bin/game"), "");
  const GAME_DIRS = [
    ["@/home/Games/g/bin/game", "@/home/Games", "g"],
    ["@/home/Games/g/bin/game", "@/home/Games/", "./g"],
    ["@/home/Games/g/bin/game", "@/home/Games", "../Games"],
    ["@/home/Games/g/bin/game", "@/home/Games", "."],
    ["@/home/Games/g/bin/game", "@/home/Games", "other"],
    ["@/home/Games/g/bin/game", "@/home/Games", "home"],
    ["@/home/Games/g/bin/game", "@/home", "Games/g"],
    ["@/home/Games/g/bin/missing", "@/home/Games", "g"],
    ["@/home/Games/g/bin/game", null, "g"],
    ["@/home/Games/g/bin/game", "@/home/Games", null],
    ["@/home/Games/g/bin/game", "", "g"],
  ];
  write("paths", {
    dirs: DIRS,
    links: LINKS,
    targets: TARGETS.map((target) => ({ target, refusal: verdict(target) })),
    file: "home/Games/g/bin/game",
    gameDirs: GAME_DIRS.map(([executable, downloadPath, folderName]) => ({
      executable,
      downloadPath,
      folderName,
      dir: gameDir
        .resolveSandboxGameDir(at(executable), {
          downloadPath: downloadPath && at(downloadPath),
          folderName,
        })
        .replace(root, "@"),
    })),
  });
} finally {
  real.rmSync(root, { recursive: true });
}
