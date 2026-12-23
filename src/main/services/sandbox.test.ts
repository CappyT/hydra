import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, before, describe, it } from "node:test";
import ts from "typescript";

import * as commandBuilder from "./sandbox-command-builder.ts";
import {
  assertSandboxAvailable,
  buildSandboxArgs,
  isSandboxEnabled,
  NETWORK_ISOLATION_WRAPPER,
  WRAPPER_SHELL_PATH,
  SandboxUnavailableError,
} from "./sandbox-command-builder.ts";
import {
  DNS_FORWARD_ADDRESS,
  isNetworkIsolationEnabled,
  parseHostResolver,
} from "./sandbox-network.ts";

const BIND_FLAGS = new Set(["--bind", "--ro-bind", "--dev-bind"]);

const collectBindPairs = (args: string[]) => {
  const pairs: { flag: string; source: string; dest: string }[] = [];

  for (let index = 0; index < args.length; index += 1) {
    if (BIND_FLAGS.has(args[index])) {
      pairs.push({
        flag: args[index],
        source: args[index + 1],
        dest: args[index + 2],
      });
    }
  }

  return pairs;
};

const hasBind = (args: string[], flag: string, target: string) =>
  collectBindPairs(args).some(
    (pair) =>
      pair.flag === flag && pair.source === target && pair.dest === target
  );

describe("Sandbox.wrapCommand", () => {
  let tmpRoot: string;
  let gameDir: string;
  let winePrefix: string;
  let protonDir: string;
  let extraExisting: string;
  let persistHome: string;
  const missingPath = "/nonexistent/path/does/not/exist";

  before(() => {
    tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "sbx-test-"));
    gameDir = path.join(tmpRoot, "game");
    winePrefix = path.join(tmpRoot, "prefix");
    protonDir = path.join(tmpRoot, "proton");
    extraExisting = path.join(tmpRoot, "extra");
    persistHome = path.join(tmpRoot, "home");
    for (const dir of [
      gameDir,
      winePrefix,
      protonDir,
      extraExisting,
      persistHome,
    ]) {
      fs.mkdirSync(dir, { recursive: true });
    }
  });

  after(() => {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  });

  const baseEnv = {
    HOME: "/home/tester",
    XDG_RUNTIME_DIR: "/run/user/1000",
  };

  it("wraps the target command behind the bwrap separator", () => {
    const { command, args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: ["--foo", "bar"],
      env: baseEnv,
      gameDir,
    });

    assert.equal(command, "/usr/bin/bwrap");
    const separatorIndex = args.indexOf("--");
    assert.ok(separatorIndex > 0);
    assert.deepEqual(args.slice(separatorIndex + 1), [
      "/usr/bin/game",
      "--foo",
      "bar",
    ]);
  });

  it("never disables networking", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });

    assert.ok(!args.includes("--unshare-net"));
  });

  it("emits --seccomp <fd> only when a seccomp fd is provided", () => {
    const without = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });
    assert.ok(!without.args.includes("--seccomp"));

    const withFd = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      seccompFd: 3,
    });
    const flagIndex = withFd.args.indexOf("--seccomp");
    assert.ok(flagIndex >= 0);
    assert.equal(withFd.args[flagIndex + 1], "3");
    // The flag lands before the "--" command separator (an early bwrap flag).
    assert.ok(flagIndex < withFd.args.indexOf("--"));
  });

  it("ties the sandbox lifetime to the launcher with --die-with-parent", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });

    assert.ok(args.includes("--die-with-parent"));
  });

  it("unshares the ipc namespace by default and shares it on request", () => {
    const isolated = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });
    assert.ok(isolated.args.includes("--unshare-ipc"));

    const shared = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      shareIpc: true,
    });
    assert.ok(!shared.args.includes("--unshare-ipc"));
  });

  it("binds the game dir read-write with a 1:1 path", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });

    assert.ok(hasBind(args, "--bind", gameDir));
  });

  it("binds prefix read-write and proton dir read-only when present", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      winePrefix,
      protonDir,
    });

    assert.ok(hasBind(args, "--bind", winePrefix));
    assert.ok(hasBind(args, "--ro-bind", protonDir));
  });

  it("masks the session d-bus socket with a dead placeholder", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });

    const pairs = collectBindPairs(args);
    const busBind = pairs.find((pair) => pair.dest === "/run/user/1000/bus");
    assert.ok(busBind);
    assert.equal(busBind.flag, "--ro-bind");
    assert.equal(busBind.source, "/dev/null");
  });

  it("binds extra read-only paths (bundled umu-run) and skips missing ones", () => {
    const umuBinary = path.join(tmpRoot, "umu-run");
    fs.writeFileSync(umuBinary, "");

    const { args } = buildSandboxArgs({
      command: "/usr/bin/python3",
      args: [umuBinary],
      env: baseEnv,
      gameDir,
      extraRoBinds: [umuBinary, missingPath],
    });

    assert.ok(hasBind(args, "--ro-bind", umuBinary));
    assert.ok(!hasBind(args, "--ro-bind", missingPath));
  });

  it("binds the wine prefix read-write when the dir exists", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      winePrefix,
    });

    assert.ok(hasBind(args, "--bind", winePrefix));
  });

  it("binds a persistent home over $HOME and drops the empty dir", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      homePersistDir: persistHome,
    });

    const bindPairs = collectBindPairs(args);
    assert.ok(
      bindPairs.some(
        (pair) =>
          pair.flag === "--bind" &&
          pair.source === persistHome &&
          pair.dest === baseEnv.HOME
      ),
      "expected persistent home bound over $HOME"
    );

    const homeDirIndex = args.indexOf(baseEnv.HOME);
    assert.ok(homeDirIndex === -1 || args[homeDirIndex - 1] !== "--dir");
  });

  it("re-creates an empty $HOME when no persistent home is provided", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });

    const homeDirIndex = args.indexOf(baseEnv.HOME);
    assert.ok(homeDirIndex > 0);
    assert.equal(args[homeDirIndex - 1], "--dir");
    assert.ok(
      !collectBindPairs(args).some((pair) => pair.dest === baseEnv.HOME)
    );
  });

  it("mounts the system after every bind that the game can move", () => {
    const home = fs.mkdtempSync(path.join(tmpRoot, "order-"));
    // a game folder outside /tmp and /run
    const outside = process.cwd();
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir: outside,
      protonDir: path.dirname(outside),
      homePersistDir: home,
      extraBinds: [extraExisting],
    });
    const place = (target: string) => {
      const found = args.lastIndexOf(target);
      assert.ok(found > 0, target);
      return found;
    };
    const system = place("/usr");
    for (const target of [baseEnv.HOME, outside, path.dirname(outside)])
      assert.ok(place(target) < system, target);
    for (const tree of ["/etc", "/proc", "/dev", "/tmp", "/run"])
      assert.ok(place(tree) > system, tree);
    // extraExisting is below /tmp, which is new and holds no link
    assert.ok(place(extraExisting) > Math.max(place("/tmp"), place("/run")));
  });

  it("ignores a persistent home dir that does not exist", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      homePersistDir: missingPath,
    });

    const homeDirIndex = args.indexOf(baseEnv.HOME);
    assert.equal(args[homeDirIndex - 1], "--dir");
  });

  it("skips binds for paths that do not exist", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      winePrefix: missingPath,
      protonDir: missingPath,
      extraBinds: [extraExisting, missingPath],
    });

    assert.ok(hasBind(args, "--bind", extraExisting));
    assert.ok(
      !collectBindPairs(args).some((pair) => pair.source === missingPath)
    );
  });

  it("re-creates $HOME and the runtime dir on tmpfs", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });

    const homeTmpfs = args.indexOf("/home");
    assert.equal(args[homeTmpfs - 1], "--tmpfs");
    assert.ok(args.includes("/home/tester"));
    assert.ok(args.includes("/run/user/1000"));
  });

  it("never exposes the entire input directory or virtual input injection", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });
    assert.ok(!hasBind(args, "--dev-bind", "/dev/input"));
    assert.ok(!hasBind(args, "--dev-bind", "/dev/uinput"));
  });

  it("re-exposes the gamescope compositor socket from the runtime dir", () => {
    const runtimeDir = fs.mkdtempSync(path.join(tmpRoot, "runtime-"));
    fs.writeFileSync(path.join(runtimeDir, "gamescope-0"), "");
    fs.writeFileSync(path.join(runtimeDir, "wayland-1"), "");

    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: { HOME: "/home/tester", XDG_RUNTIME_DIR: runtimeDir },
      gameDir,
    });

    assert.ok(hasBind(args, "--ro-bind", path.join(runtimeDir, "gamescope-0")));
    assert.ok(hasBind(args, "--ro-bind", path.join(runtimeDir, "wayland-1")));
  });

  it("re-exposes NetworkManager DNS after the /run tmpfs when present", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });

    // SteamOS and other NM-managed hosts symlink /etc/resolv.conf into
    // /run/NetworkManager; only assert the bind when the host has it.
    if (fs.existsSync("/run/NetworkManager")) {
      assert.ok(hasBind(args, "--ro-bind", "/run/NetworkManager"));
    }
  });

  it("keeps every filesystem bind 1:1 (same source and destination)", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      winePrefix,
      protonDir,
      extraBinds: [extraExisting],
    });

    for (const pair of collectBindPairs(args)) {
      // The dead session-bus placeholder is the single sanctioned path remap
      // besides the $HOME override (which uses --bind over --dir, not a pair
      // collected here).
      if (pair.dest === "/run/user/1000/bus") {
        assert.equal(pair.source, "/dev/null");
        continue;
      }

      assert.equal(
        pair.source,
        pair.dest,
        `expected 1:1 bind for ${pair.flag} ${pair.source} -> ${pair.dest}`
      );
    }
  });
});

describe("Sandbox X11 hardening (hideX11)", () => {
  let tmpRoot: string;
  let gameDir: string;
  let xauthority: string;
  let home: string;

  before(() => {
    tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "sbx-x11-"));
    gameDir = path.join(tmpRoot, "game");
    home = path.join(tmpRoot, "home");
    xauthority = path.join(tmpRoot, "xauthority");
    fs.mkdirSync(gameDir, { recursive: true });
    fs.mkdirSync(path.join(home, ".config", "MangoHud"), { recursive: true });
    fs.writeFileSync(path.join(home, ".Xauthority"), "");
    fs.writeFileSync(xauthority, "");
  });

  after(() => {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  });

  const env = () => ({
    HOME: home,
    XDG_RUNTIME_DIR: "/run/user/1000",
    XAUTHORITY: xauthority,
  });

  it("keeps the session X11 binds when hideX11 is absent", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: env(),
      gameDir,
    });

    assert.ok(hasBind(args, "--ro-bind", xauthority));
    assert.ok(hasBind(args, "--ro-bind", path.join(home, ".Xauthority")));
    // MangoHud config stays regardless of hideX11.
    assert.ok(
      hasBind(args, "--ro-bind", path.join(home, ".config", "MangoHud"))
    );
  });

  it("omits every session X11 bind when hideX11 is true", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: env(),
      gameDir,
      hideX11: true,
    });

    assert.ok(!hasBind(args, "--ro-bind", xauthority));
    assert.ok(!hasBind(args, "--ro-bind", path.join(home, ".Xauthority")));
    assert.ok(
      !collectBindPairs(args).some((pair) => pair.dest === "/tmp/.X11-unix")
    );
    // Non-X11 binds are untouched: MangoHud config is still exposed.
    assert.ok(
      hasBind(args, "--ro-bind", path.join(home, ".config", "MangoHud"))
    );
  });

  it("still re-exposes wayland/gamescope sockets when hideX11 is true", () => {
    const runtimeDir = fs.mkdtempSync(path.join(tmpRoot, "runtime-"));
    fs.writeFileSync(path.join(runtimeDir, "wayland-1"), "");
    fs.writeFileSync(path.join(runtimeDir, "gamescope-0"), "");

    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: { HOME: home, XDG_RUNTIME_DIR: runtimeDir, XAUTHORITY: xauthority },
      gameDir,
      hideX11: true,
    });

    assert.ok(hasBind(args, "--ro-bind", path.join(runtimeDir, "wayland-1")));
    assert.ok(hasBind(args, "--ro-bind", path.join(runtimeDir, "gamescope-0")));
    assert.ok(!hasBind(args, "--ro-bind", xauthority));
  });
});

describe("Sandbox machine-id spoofing", () => {
  let tmpRoot: string;
  let gameDir: string;
  let machineIdFile: string;
  const missingPath = "/nonexistent/path/does/not/exist";

  const baseEnv = {
    HOME: "/home/tester",
    XDG_RUNTIME_DIR: "/run/user/1000",
  };

  before(() => {
    tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "sbx-mid-"));
    gameDir = path.join(tmpRoot, "game");
    machineIdFile = path.join(tmpRoot, "machine-id");
    fs.mkdirSync(gameDir, { recursive: true });
    // 32 lowercase hex chars + newline, the /etc/machine-id format.
    fs.writeFileSync(machineIdFile, `${"a".repeat(32)}\n`);
  });

  after(() => {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  });

  it("ro-binds the fake machine-id over /etc/machine-id when present", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      machineIdFile,
    });

    const busBind = collectBindPairs(args).find(
      (pair) => pair.dest === "/etc/machine-id"
    );
    assert.ok(busBind, "expected a bind over /etc/machine-id");
    assert.equal(busBind.flag, "--ro-bind");
    assert.equal(busBind.source, machineIdFile);
  });

  it("omits the machine-id bind when no file is provided", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    });

    assert.ok(
      !collectBindPairs(args).some((pair) => pair.dest === "/etc/machine-id")
    );
  });

  it("omits the machine-id bind when the file does not exist", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      machineIdFile: missingPath,
    });

    assert.ok(
      !collectBindPairs(args).some((pair) => pair.dest === "/etc/machine-id")
    );
  });

  it("remaps only /etc/machine-id and keeps every other bind 1:1", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      machineIdFile,
    });

    for (const pair of collectBindPairs(args)) {
      // The two sanctioned path remaps: the dead session-bus placeholder and
      // the per-game machine-id spoof.
      if (pair.dest === "/run/user/1000/bus") {
        assert.equal(pair.source, "/dev/null");
        continue;
      }
      if (pair.dest === "/etc/machine-id") {
        assert.equal(pair.source, machineIdFile);
        continue;
      }

      assert.equal(
        pair.source,
        pair.dest,
        `expected 1:1 bind for ${pair.flag} ${pair.source} -> ${pair.dest}`
      );
    }
  });
});

describe("Sandbox.isEnabled", () => {
  const originalPlatform = process.platform;

  before(() => {
    Object.defineProperty(process, "platform", { value: "linux" });
  });

  after(() => {
    Object.defineProperty(process, "platform", { value: originalPlatform });
  });

  it("defaults to enabled when nothing is configured", () => {
    assert.equal(isSandboxEnabled(null, null), true);
  });

  it("respects the global disable preference", () => {
    assert.equal(isSandboxEnabled({ disableSandbox: true }, null), false);
  });

  it("lets a per-game override win over the global preference", () => {
    assert.equal(
      isSandboxEnabled({ disableSandbox: true }, { sandboxDisabled: false }),
      true
    );
    assert.equal(
      isSandboxEnabled({ disableSandbox: false }, { sandboxDisabled: true }),
      false
    );
  });
});

// Regression guard for the security-critical fail-closed behavior that backs
// wrapWithSandbox in sandbox-launch.ts: the sandbox must never be silently
// skipped. wrapWithSandbox calls assertSandboxAvailable(enabled, available)
// as its throw site, so testing the pure helper here covers that exact path
// without pulling electron into the test runner.
describe("assertSandboxAvailable", () => {
  it("throws SandboxUnavailableError when enabled but bwrap is unavailable", () => {
    assert.throws(
      () => assertSandboxAvailable(true, false),
      SandboxUnavailableError
    );
  });

  it("does not throw when enabled and bwrap is available", () => {
    assert.doesNotThrow(() => assertSandboxAvailable(true, true));
  });

  it("does not throw when the sandbox is disabled", () => {
    assert.doesNotThrow(() => assertSandboxAvailable(false, false));
    assert.doesNotThrow(() => assertSandboxAvailable(false, true));
  });
});

describe("Sandbox network isolation (buildSandboxArgs)", () => {
  let tmpRoot: string;
  let gameDir: string;
  let resolvConf: string;
  const resolvConfDest = "/run/systemd/resolve/stub-resolv.conf";

  const baseEnv = {
    HOME: "/home/tester",
    XDG_RUNTIME_DIR: "/run/user/1000",
  };

  before(() => {
    tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "sbx-net-"));
    gameDir = path.join(tmpRoot, "game");
    resolvConf = path.join(tmpRoot, "resolv.conf");
    fs.mkdirSync(gameDir, { recursive: true });
    fs.writeFileSync(resolvConf, `nameserver ${DNS_FORWARD_ADDRESS}\n`);
  });

  after(() => {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  });

  // Built lazily: `resolvConf` is only assigned in before(), so referencing it
  // at describe-body eval time would be "used before assigned".
  const isolation = () => ({
    pastaPath: "/usr/bin/pasta",
    dnsForwardAddress: DNS_FORWARD_ADDRESS,
    hostResolver: "127.0.0.53",
    resolvConfSource: resolvConf,
    resolvConfDest,
  });

  const commandAfterSeparator = (args: string[]) =>
    args.slice(args.indexOf("--") + 1);

  // Collects the `--setenv NAME VALUE` triples bwrap emits.
  const collectSetenv = (args: string[]) => {
    const env: Record<string, string> = {};
    for (let index = 0; index < args.length; index += 1) {
      if (args[index] === "--setenv") {
        env[args[index + 1]] = args[index + 2];
      }
    }
    return env;
  };

  it("does not isolate and never unshares net without isolation", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: ["--foo"],
      env: baseEnv,
      gameDir,
    });

    assert.ok(!args.includes("--unshare-net"));
    // The bwrap payload is the raw game, unchanged from the non-isolated path.
    assert.deepEqual(commandAfterSeparator(args), ["/usr/bin/game", "--foo"]);
    // None of the isolation-only additions are present.
    assert.ok(!args.includes("--cap-add"));
    assert.ok(!args.includes("--setenv"));
    assert.ok(
      !collectBindPairs(args).some((pair) => pair.dest === "/dev/net/tun")
    );
    assert.ok(
      !collectBindPairs(args).some((pair) => pair.dest === resolvConfDest)
    );
  });

  it("grants the setup caps and never unshares net when isolating", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: ["--foo"],
      env: baseEnv,
      gameDir,
      networkIsolation: isolation(),
    });

    // bwrap keeps the host netns; the wrapper creates the isolated one inside.
    assert.ok(!args.includes("--unshare-net"));

    // Exactly the two setup capabilities are added (CapEff 0x201000 in-sandbox);
    // the wrapper drops all caps before the game runs.
    const capAdds = args
      .map((arg, index) => (arg === "--cap-add" ? args[index + 1] : null))
      .filter((value): value is string => value !== null);
    assert.deepEqual(capAdds.sort(), ["CAP_NET_ADMIN", "CAP_SYS_ADMIN"]);
  });

  it("makes the capability-holding wrapper pid 1 only when isolating", () => {
    // bwrap's own reaper would stay in the host netns without capabilities,
    // and a game with ptrace access could drive it. --as-pid-1 removes it.
    const isolated = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      networkIsolation: isolation(),
    }).args;
    const plain = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
    }).args;

    const separator = isolated.indexOf("--");
    const asPid1 = isolated.indexOf("--as-pid-1");
    assert.ok(asPid1 !== -1 && asPid1 < separator);
    // bwrap refuses --as-pid-1 without its own pid namespace.
    assert.ok(isolated.indexOf("--unshare-pid") < separator);
    assert.equal(isolated.filter((arg) => arg === "--as-pid-1").length, 1);
    assert.ok(!plain.includes("--as-pid-1"));
  });

  it("runs the isolation wrapper as the payload, passing the game as argv", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: ["--foo"],
      env: baseEnv,
      gameDir,
      networkIsolation: isolation(),
    });

    // The bwrap payload is `bash -c <wrapper> hydra-net-wrapper <game> <args>`;
    // the game command + args are positional argv, never interpolated.
    assert.deepEqual(commandAfterSeparator(args), [
      WRAPPER_SHELL_PATH,
      "-c",
      NETWORK_ISOLATION_WRAPPER,
      "hydra-net-wrapper",
      "/usr/bin/game",
      "--foo",
    ]);

    // The wrapper text carries the exact pasta attach-mode flags (DNS arrives
    // via env, not baked into the script).
    for (const flag of [
      "--config-net",
      "-t none",
      "-u none",
      "-T none",
      "-U none",
      "--no-map-gw",
      "--netns",
    ]) {
      assert.ok(
        NETWORK_ISOLATION_WRAPPER.includes(flag),
        `expected wrapper to contain ${flag}`
      );
    }
  });

  it("passes pasta path and DNS targets to the wrapper via --setenv", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      networkIsolation: isolation(),
    });

    const setenv = collectSetenv(args);
    assert.equal(setenv.HYDRA_PASTA_BIN, "/usr/bin/pasta");
    assert.equal(setenv.HYDRA_PASTA_DNS_FORWARD, DNS_FORWARD_ADDRESS);
    assert.equal(setenv.HYDRA_PASTA_DNS_HOST, "127.0.0.53");
  });

  it("binds the generated resolv.conf over the host resolver path", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      networkIsolation: isolation(),
    });

    const bind = collectBindPairs(args).find(
      (pair) => pair.dest === resolvConfDest
    );
    assert.ok(bind, "expected the resolv.conf override bind");
    assert.equal(bind.flag, "--ro-bind");
    assert.equal(bind.source, resolvConf);
  });

  it("binds /dev/net/tun when the host provides it", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      networkIsolation: isolation(),
    });

    // Tolerate the node being absent (mirrors how nvidia devices are handled).
    if (fs.existsSync("/dev/net/tun")) {
      assert.ok(hasBind(args, "--dev-bind", "/dev/net/tun"));
    }
  });

  const nftEgress = {
    nftPath: "/usr/bin/nft",
    nftRuleset: "table inet hydra_egress {}\n",
    ipPath: "/usr/bin/ip",
    ipCommands: [["rule", "add", "to", "10.0.0.0/8", "prohibit"]],
  };

  it("asks for the control socket and keeps the nft ruleset out of the sandbox", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      networkIsolation: { ...isolation(), egress: nftEgress },
    });

    const setenv = collectSetenv(args);
    assert.equal(setenv.HYDRA_EGRESS, "1");
    assert.equal(setenv.HYDRA_EGRESS_CONTROL_FD, "4");
    assert.ok(!("HYDRA_EGRESS_NFT_BIN" in setenv));
    assert.ok(!("HYDRA_EGRESS_NFT_RULES" in setenv));
    assert.ok(!("HYDRA_EGRESS_IP_BIN" in setenv));
    assert.ok(!("HYDRA_EGRESS_IP_RULES" in setenv));
    assert.ok(!args.some((arg) => arg.includes("hydra_egress")));
    // nft never runs in the sandbox, so its binary is not bound in.
    assert.ok(
      !collectBindPairs(args).some((pair) => pair.dest === "/usr/bin/nft")
    );
  });

  it("uses the ip rules without the control socket when nft is not installed", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      networkIsolation: {
        ...isolation(),
        egress: { ...nftEgress, nftPath: undefined },
      },
    });

    const setenv = collectSetenv(args);
    assert.equal(setenv.HYDRA_EGRESS, "1");
    assert.ok(!("HYDRA_EGRESS_CONTROL_FD" in setenv));
    assert.equal(setenv.HYDRA_EGRESS_IP_BIN, "/usr/bin/ip");
    assert.equal(
      setenv.HYDRA_EGRESS_IP_RULES,
      "rule add to 10.0.0.0/8 prohibit"
    );
  });

  it("closes the control socket in every background helper and before the game", () => {
    const lines = NETWORK_ISOLATION_WRAPPER.split("\n");
    const line = (pattern: string) =>
      lines.findIndex((entry) => entry.includes(pattern));

    assert.match(lines[line("/usr/bin/sleep infinity")], /4>&- &$/);
    assert.match(lines[line('--netns "$_netns"')], /4>&- &$/);
    const closeBeforeGame = line("exec 4>&-");
    assert.ok(closeBeforeGame > line("_apply_egress ||"));
    assert.ok(closeBeforeGame < line("/usr/bin/setpriv"));
    assert.match(
      NETWORK_ISOLATION_WRAPPER,
      /unset [^\n]*\\\n[^\n]*HYDRA_EGRESS_CONTROL_FD/
    );
  });

  it("never falls back to ip rules after the nft request and never runs nft", () => {
    const apply = /_apply_egress\(\) \{[\s\S]*?\n\}\n/.exec(
      NETWORK_ISOLATION_WRAPPER
    )![0];

    // The control branch returns the result of the request: no fall-through.
    assert.match(apply, /_request_nft_load\n\s+return\n/);
    assert.ok(!NETWORK_ISOLATION_WRAPPER.includes("HYDRA_EGRESS_NFT"));
    assert.ok(!/\bnft\b -f/.test(NETWORK_ISOLATION_WRAPPER));
    assert.match(NETWORK_ISOLATION_WRAPPER, /nft-ok/);
  });

  it("omits the DNS setenv/resolv bind when no host resolver is known", () => {
    const { args } = buildSandboxArgs({
      command: "/usr/bin/game",
      args: [],
      env: baseEnv,
      gameDir,
      networkIsolation: { pastaPath: "/usr/bin/pasta" },
    });

    // Still isolates (wrapper payload + pasta path), just without DNS forwarding.
    assert.deepEqual(commandAfterSeparator(args)[0], WRAPPER_SHELL_PATH);
    const setenv = collectSetenv(args);
    assert.equal(setenv.HYDRA_PASTA_BIN, "/usr/bin/pasta");
    assert.ok(!("HYDRA_PASTA_DNS_FORWARD" in setenv));
    assert.ok(!("HYDRA_PASTA_DNS_HOST" in setenv));
    assert.ok(
      !collectBindPairs(args).some((pair) => pair.dest === resolvConfDest)
    );
  });
});

describe("isNetworkIsolationEnabled", () => {
  it("defaults to ENABLED (opt-out) when nothing is configured", () => {
    // Paranoia-first: isolation is on by default (subject to the caller also
    // requiring the sandbox enabled and pasta available).
    assert.equal(isNetworkIsolationEnabled(null, null), true);
    assert.equal(isNetworkIsolationEnabled({}, null), true);
    assert.equal(isNetworkIsolationEnabled({}, {}), true);
  });

  it("respects the global disable preference", () => {
    assert.equal(
      isNetworkIsolationEnabled({ disableNetworkIsolation: true }, null),
      false
    );
  });

  it("lets a per-game override win over the global preference", () => {
    assert.equal(
      isNetworkIsolationEnabled(
        { disableNetworkIsolation: true },
        { networkIsolationDisabled: false }
      ),
      true
    );
    assert.equal(
      isNetworkIsolationEnabled(
        { disableNetworkIsolation: false },
        { networkIsolationDisabled: true }
      ),
      false
    );
  });
});

describe("parseHostResolver", () => {
  it("skips scoped and unparseable nameservers and takes the first valid one", () => {
    assert.equal(
      parseHostResolver(
        [
          "# comment",
          "nameserver fe80::1%wlp3s0",
          "nameserver not-an-address",
          "nameserver 1.1.1.1#53",
          "nameserver 2606:4700:4700::1111",
          "nameserver 9.9.9.9",
        ].join("\n")
      ),
      "2606:4700:4700::1111"
    );
    assert.equal(
      parseHostResolver("search lan\n  nameserver   127.0.0.53\n"),
      "127.0.0.53"
    );
  });

  it("returns null when no nameserver is usable", () => {
    assert.equal(parseHostResolver(""), null);
    assert.equal(parseHostResolver("nameserver fe80::1%eth0\n"), null);
    assert.equal(parseHostResolver("options edns0\n"), null);
  });
});

describe("Sandbox.isAvailable", () => {
  // Loads sandbox.ts with a fake filesystem and bwrap probe.
  const loadSandbox = (state: { installed: boolean; probes: number }) => {
    const { outputText } = ts.transpileModule(
      fs.readFileSync(new URL("./sandbox.ts", import.meta.url), "utf8"),
      {
        compilerOptions: {
          module: ts.ModuleKind.CommonJS,
          target: ts.ScriptTarget.ESNext,
          esModuleInterop: true,
        },
      }
    );
    const modules: Record<string, unknown> = {
      "node:fs": { existsSync: () => state.installed },
      "node:child_process": {
        spawnSync: () => {
          state.probes += 1;
          return { status: state.installed ? 0 : 1 };
        },
      },
      "./logger": { logger: { info: () => {}, warn: () => {} } },
      "./sandbox-command-builder": commandBuilder,
    };
    const exports: {
      Sandbox?: { isAvailable: () => boolean };
    } = {};
    new Function("exports", "require", "process", outputText)(
      exports,
      (name: string) => modules[name] ?? assert.fail(`unexpected ${name}`),
      { platform: "linux", env: {} }
    );
    return exports.Sandbox!;
  };

  it("re-probes after a negative result and caches a positive one", () => {
    const state = { installed: false, probes: 0 };
    const sandbox = loadSandbox(state);

    assert.equal(sandbox.isAvailable(), false);
    // bubblewrap installed while the launcher runs.
    state.installed = true;
    assert.equal(sandbox.isAvailable(), true);
    assert.equal(sandbox.isAvailable(), true);
    assert.equal(state.probes, 1);
  });
});
