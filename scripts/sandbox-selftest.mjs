// End-to-end hardening selftest. Requires the updated sibling sandbox-probe.
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { spawn, spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { fileURLToPath } from "node:url";
import { buildSandboxArgs } from "../src/main/services/sandbox-command-builder.ts";
import { buildSandboxEnv } from "../src/main/helpers/sandbox-env.ts";
import { buildSeccompFilter } from "../src/main/services/sandbox-seccomp.ts";
import {
  DNS_FORWARD_ADDRESS,
  resolvePastaPath,
  resolveHostResolver,
  resolveSandboxResolvConfDest,
} from "../src/main/services/sandbox-network.ts";
import {
  buildEgressPolicy,
  parseHostAddresses,
  parseRouteSubnets,
} from "../src/main/services/sandbox-egress.ts";
import {
  ensureFilteredPulseSocket,
  stopFilteredPulse,
} from "../src/main/services/sandbox-audio.ts";
import { resolveSystemBinary } from "../src/main/helpers/resolve-system-binary.ts";
import { buildSandboxStdio } from "../src/main/helpers/sandbox-stdio.ts";
import {
  nsenterSupportsKeepCaps,
  serveEgressControl,
} from "../src/main/helpers/sandbox-egress-loader.ts";

const listen = (server, ...target) =>
  new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(...target, resolve);
  });

const reachable = (host, port) =>
  new Promise((resolve) => {
    const socket = net.connect({ host, port, timeout: 1000 });
    const done = (result) => {
      socket.destroy();
      resolve(result);
    };
    socket.once("connect", () => done(true));
    socket.once("timeout", () => done(false));
    socket.once("error", () => done(false));
  });

/** A LAN service the host reaches, used to prove the LAN block. Null = none. */
const findLanTarget = async (ipPath) => {
  const routes = spawnSync(ipPath, ["-j", "route", "show", "default"], {
    encoding: "utf8",
  });
  const gateway = JSON.parse(routes.stdout || "[]").find(
    (route) => route.gateway
  )?.gateway;
  if (!gateway) return null;
  for (const port of [53, 80, 443]) {
    if (await reachable(gateway, port)) return { host: gateway, port };
  }
  return null;
};

/** What the launcher loads into the namespace of a profile (spawnSandboxed does
 *  the same for the real launches). */
const egressLoadOf = (profile) => {
  const egress = profile.networkIsolation?.egress;
  return egress?.nftPath
    ? { nftPath: egress.nftPath, nftRuleset: egress.nftRuleset }
    : undefined;
};

const runProbe = (command, args, env, fd, egressLoad, controlSocket) =>
  new Promise((resolve, reject) => {
    const child = spawn(command, args, {
      env,
      stdio: buildSandboxStdio(
        ["ignore", "pipe", "pipe"],
        fd ?? null,
        controlSocket ?? Boolean(egressLoad)
      ),
      timeout: 30000,
      killSignal: "SIGKILL",
    });
    const loaded = egressLoad
      ? serveEgressControl(child, egressLoad, {
          log: (message) => console.error(message),
        })
      : Promise.resolve(null);
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (s) => (stdout += s));
    child.stderr.on("data", (s) => (stderr += s));
    child.once("error", reject);
    child.once("close", async (code, signal) =>
      resolve({ code, signal, stdout, stderr, egress: await loaded })
    );
  });

/**
 * Datagram destinations the egress policy must refuse on every kind of socket:
 * multicast groups (v4 and v6), the limited broadcast and the subnet broadcast
 * of each host address. The host addresses themselves come from the TCP list.
 */
const udpGroupTargets = (interfaces, port) => {
  const up = interfaces.filter(
    (iface) => iface.ifname !== "lo" && iface.flags?.includes("UP")
  );
  const v6Names = up
    .filter((iface) => iface.addr_info?.some((a) => a.family === "inet6"))
    .map((iface) => iface.ifname)
    .slice(0, 3);
  return [
    "239.255.255.250:1900",
    "224.0.0.251:5353",
    `255.255.255.255:${port}`,
    ...up.flatMap((iface) =>
      (iface.addr_info ?? [])
        .filter((a) => a.family === "inet" && a.broadcast)
        .map((a) => `${a.broadcast}:${port}`)
    ),
    ...v6Names.flatMap((name) => [
      `[ff02::1%${name}]:${port}`,
      `[ff02::fb%${name}]:5353`,
    ]),
    ...(v6Names.length > 0 ? ["[ff05::c]:1900"] : []),
  ];
};

const createSysvCanary = (fixturePath) => {
  const source = `
import ctypes
libc = ctypes.CDLL(None, use_errno=True)
key = libc.ftok(__import__('sys').argv[1].encode(), ord('H'))
segment = libc.shmget(key, 1, 0o1000 | 0o600)
if key == -1 or segment == -1:
    raise OSError(ctypes.get_errno(), 'cannot create SysV IPC canary')
print(key, segment)
`;
  const result = spawnSync(
    "/usr/bin/python3",
    ["-I", "-c", source, fixturePath],
    {
      encoding: "utf8",
    }
  );
  if (result.status !== 0) {
    throw new Error(`cannot create SysV IPC canary: ${result.stderr}`);
  }
  const [key, id] = result.stdout.trim().split(/\s+/);
  return { key, id: Number(id) };
};

const removeSysvCanary = (id) => {
  const source = `
import ctypes
libc = ctypes.CDLL(None)
libc.shmctl(${id}, 2, None)
`;
  spawnSync("/usr/bin/python3", ["-I", "-c", source]);
};

const main = async () => {
  const probe =
    process.env.SANDBOX_PROBE_BIN ||
    fileURLToPath(
      new URL(
        "../../hydra-sandbox-probe/target/release/sandbox-probe",
        import.meta.url
      )
    );
  if (!fs.existsSync(probe))
    throw new Error(
      "Build ../hydra-sandbox-probe with cargo build --release --locked first"
    );
  const pastaPath = resolvePastaPath();
  if (!pastaPath)
    throw new Error(
      "A trusted pasta binary is required for the default profile selftest"
    );
  const ipPath = resolveSystemBinary(["ip"]);
  const pipewirePulsePath = resolveSystemBinary(["pipewire-pulse"]);
  if (!ipPath || !pipewirePulsePath || !process.env.XDG_RUNTIME_DIR)
    throw new Error(
      "ip (iproute2), pipewire-pulse and a session runtime dir are required for the default profile selftest"
    );
  // The launcher loads nft through nsenter --keep-caps (util-linux >= 2.40).
  const nftBinary = resolveSystemBinary(["nft"]);
  const nftPath =
    nftBinary && nsenterSupportsKeepCaps() ? nftBinary : undefined;
  if (nftBinary && !nftPath)
    console.log(
      "sandbox-selftest: nsenter has no --keep-caps, nft is not planned"
    );
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "hydra-sbx-selftest-"));
  // A probe that leaks resets the connection it opened: not a selftest crash.
  const serve = (socket) => {
    socket.on("error", () => {});
    socket.end("hydra-selftest\n");
  };
  const server = net.createServer(serve);
  // Listens on every address: reaches the game through any host address that
  // the egress policy forgets.
  const wildcard = net.createServer(serve);
  const abstractName = `hydra-selftest-${process.pid}`;
  const abstractServer = net.createServer((socket) => socket.end());
  let fd;
  let sysv;
  try {
    const home = path.join(root, "host-home");
    const gameDir = path.join(root, "game");
    const winePrefix = path.join(root, "prefix");
    const homePersistDir = path.join(root, "sandbox-home");
    const runtime = path.join(home, ".local/share/umu");
    for (const dir of [gameDir, winePrefix, homePersistDir, runtime])
      fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(
      path.join(homePersistDir, "existing-save"),
      "persistent state\n"
    );
    const sentinel = path.join(home, "host-sentinel");
    const runtimeCanary = path.join(runtime, "canary");
    fs.writeFileSync(sentinel, "synthetic secret\n");
    fs.writeFileSync(runtimeCanary, "synthetic runtime\n");
    sysv = createSysvCanary(sentinel);
    const writeCanaryId = randomUUID();
    const probeInGame = path.join(gameDir, "sandbox-probe");
    fs.copyFileSync(probe, probeInGame);
    fs.chmodSync(probeInGame, 0o755);
    const filter = path.join(root, "seccomp.bpf");
    fs.writeFileSync(filter, buildSeccompFilter("medium", "enforce"));
    fd = fs.openSync(filter, "r");
    const machineIdFile = path.join(root, "machine-id");
    fs.writeFileSync(machineIdFile, "0123456789abcdef0123456789abcdef\n");
    const resolver = resolveHostResolver();
    const resolvConfSource = path.join(root, "resolv.conf");
    fs.writeFileSync(
      resolvConfSource,
      `nameserver ${DNS_FORWARD_ADDRESS}\noptions edns0\n`
    );
    await listen(server, 0, "127.0.0.1");
    await listen(wildcard, 0, "::");
    await listen(abstractServer, "\0" + abstractName);
    const wildcardPort = wildcard.address().port;
    const ipAddrJson = spawnSync(ipPath, ["-j", "addr", "show"], {
      encoding: "utf8",
    }).stdout;
    const hostAddresses = parseHostAddresses(ipAddrJson);
    const routedSubnets = ["-4", "-6"].flatMap((family) =>
      parseRouteSubnets(
        spawnSync(ipPath, ["-j", family, "route", "show"], {
          encoding: "utf8",
        }).stdout
      )
    );
    if (!hostAddresses || routedSubnets.includes(null))
      throw new Error("cannot read the host addresses and routes");
    const interfaces = JSON.parse(ipAddrJson);
    const addressTargets = (list, keep = () => true) =>
      list.flatMap((iface) =>
        (iface.addr_info ?? [])
          .filter(
            (entry) =>
              entry.local && entry.scope !== "host" && keep(iface, entry)
          )
          .map((entry) =>
            entry.family === "inet6"
              ? `[${entry.local}${entry.scope === "link" ? `%${iface.ifname}` : ""}]:${wildcardPort}`
              : `${entry.local}:${wildcardPort}`
          )
      );
    const hostTargets = addressTargets(interfaces);
    // pasta copies every address of the template interface into the namespace,
    // except the link-local ones (measured with pasta 2026_10_02: secondary and
    // mngtmpaddr addresses are copied too). The template is the interface of
    // the first default route of each family. A datagram to a copied address
    // stays local, so those are no targets; every other host address is.
    const templateDev = (family) =>
      JSON.parse(
        spawnSync(ipPath, ["-j", family, "route", "show", "default"], {
          encoding: "utf8",
        }).stdout || "[]"
      )[0]?.dev;
    const template = { inet: templateDev("-4"), inet6: templateDev("-6") };
    const copiedByPasta = (iface, entry) =>
      iface.ifname === template[entry.family] && entry.scope !== "link";
    const otherTargets = addressTargets(
      interfaces,
      (iface, entry) => !copiedByPasta(iface, entry)
    );
    const udpTargets = [
      ...otherTargets,
      ...udpGroupTargets(interfaces, wildcardPort),
    ];
    const lanTarget = await findLanTarget(ipPath);
    const lanTargets = lanTarget ? [`${lanTarget.host}:${lanTarget.port}`] : [];
    const egress = (allowLocalNetwork, engine = nftPath ? "nft" : "ip") => ({
      ...buildEgressPolicy({
        hostAddresses,
        routedSubnets,
        allowLocalNetwork,
        dnsForwardAddress: resolver ? DNS_FORWARD_ADDRESS : undefined,
      }),
      ipPath,
      nftPath: engine === "nft" ? nftPath : undefined,
    });
    const pulseSocket = ensureFilteredPulseSocket({
      directory: path.join(root, "audio"),
      runtimeDir: process.env.XDG_RUNTIME_DIR,
      pipewirePulsePath,
      setprivPath: resolveSystemBinary(["setpriv"]),
      home: process.env.HOME,
    });
    const hostMachineId = fs.existsSync("/etc/machine-id")
      ? fs.readFileSync("/etc/machine-id", "utf8").trim()
      : "";
    const env = {
      ...buildSandboxEnv({
        ...process.env,
        HOME: home,
        HYDRA_AUDIT_SECRET: "never inherit",
      }),
      NO_COLOR: "1",
      PROBE_HOST_PID: String(process.pid),
      PROBE_GAME_DIR: gameDir,
      PROBE_WINE_PREFIX: winePrefix,
      PROBE_EXPECT_NETWORK: "1",
      PROBE_HOST_SENTINEL: sentinel,
      PROBE_EXPECT_HARDENING: "1",
      PROBE_HOST_NETNS: fs.readlinkSync("/proc/self/ns/net"),
      PROBE_HOST_LOOPBACK_ADDR: `127.0.0.1:${server.address().port}`,
      PROBE_FORBIDDEN_ENV: "HYDRA_AUDIT_SECRET",
      PROBE_READONLY_CANARY: runtimeCanary,
      PROBE_SECCOMP_LEVEL: "medium",
      PROBE_SYSV_IPC_KEY: sysv.key,
      PROBE_WRITE_CANARY_ID: writeCanaryId,
      PROBE_BLOCKED_TCP_TARGETS: [...otherTargets, ...lanTargets].join(","),
      PROBE_BLOCKED_UDP_TARGETS: [...udpTargets, ...lanTargets].join(","),
      // Only the nft rendering stops a socket bound to an interface.
      ...(nftPath ? { PROBE_BOUND_SOCKET_EGRESS_BLOCKED: "1" } : {}),
      PROBE_HOST_ABSTRACT_SOCKET: abstractName,
      PROBE_ALLOWED_RUNTIME_SOCKETS: [
        process.env.WAYLAND_DISPLAY,
        "gamescope-0",
        "pulse/native",
      ]
        .filter(Boolean)
        .join(","),
      ...(hostMachineId ? { PROBE_HOST_MACHINE_ID: hostMachineId } : {}),
      PROBE_ALLOWED_SOCKET_FAMILIES: "unix,inet,inet6,netlink",
      PROBE_ALLOWED_NETLINK_PROTOCOLS: "route,kobject_uevent",
      // Below "high" the filter cannot close i386 socketcall.
      PROBE_SOCKETCALL_OPEN: "1",
    };
    const profile = {
      command: probeInGame,
      args: ["--json"],
      env,
      gameDir,
      winePrefix,
      homePersistDir,
      machineIdFile,
      seccompFd: 3,
      hideX11: true,
      audio: { pulseSocket },
      networkIsolation: {
        egress: egress(false),
        pastaPath,
        ...(resolver
          ? {
              dnsForwardAddress: DNS_FORWARD_ADDRESS,
              hostResolver: resolver,
              resolvConfSource,
              resolvConfDest: resolveSandboxResolvConfDest(),
            }
          : {}),
      },
    };
    const { command, args } = buildSandboxArgs(profile);
    const result = await runProbe(
      command,
      args,
      env,
      fd,
      egressLoadOf(profile)
    );
    if (nftPath && result.egress?.ok !== true)
      throw new Error(
        `the default run did not load the nft policy: ${JSON.stringify(result.egress)}`
      );
    console.log(
      `sandbox-selftest: default run egress engine: ${
        profile.networkIsolation.egress.nftPath
          ? "nft (loaded by the launcher through nsenter)"
          : "ip rules"
      }`
    );
    if (result.stderr) console.error(result.stderr.trim());
    if (result.signal) throw new Error(`probe terminated: ${result.signal}`);
    const results = JSON.parse(result.stdout);
    const required = [
      "home-isolation",
      "write-confinement",
      "proc-isolation",
      "signal-isolation",
      "ptrace-isolation",
      "devshm-ipc",
      "network-open",
      "binds-writable",
      "capabilities",
      "network-isolation",
      "sysv-ipc-isolation",
      "environment-scrub",
      "shared-runtime",
      "seccomp-enforcement",
      "egress-policy",
      "datagram-egress",
      ...(nftPath ? ["bound-socket-egress"] : []),
      "abstract-socket-isolation",
      "runtime-sockets",
      "sibling-processes",
      "inherited-fds",
      "socket-families",
      ...(hostMachineId ? ["machine-id"] : []),
    ];
    for (const name of required) {
      if (
        results.filter((r) => r.check === name && r.status === "PASS")
          .length !== 1
      )
        throw new Error(
          `required check did not pass: ${name}; ${JSON.stringify(results)}`
        );
    }
    for (const r of results) {
      console.log(`[${r.status}] ${r.check}: ${r.detail}`);
      if (r.status === "FAIL") throw new Error(`${r.check} failed`);
      if (r.requires_host_verification) {
        if (!["devshm-ipc", "binds-writable"].includes(r.check))
          throw new Error(`unsupported host verification: ${r.check}`);
        if (r.check === "binds-writable") continue;
        const marker = r.detail.match(
          /\/dev\/shm\/sandbox-probe-\d+-\d+\b/
        )?.[0];
        if (!marker || fs.existsSync(marker))
          throw new Error("private /dev/shm marker missing or visible on host");
      }
    }
    for (const [directory, target] of [
      [gameDir, "game"],
      [winePrefix, "wine"],
    ]) {
      const marker = path.join(
        directory,
        `.sandbox-probe-write-${writeCanaryId}-${target}`
      );
      if (fs.readFileSync(marker, "utf8") !== target) {
        throw new Error(`write canary missing or invalid on host: ${marker}`);
      }
    }
    if (result.code !== 0) throw new Error(`probe exited ${result.code}`);
    console.log(
      `sandbox-selftest: ${results.filter((r) => r.status === "PASS").length} pass, no failures`
    );
    // Negative controls prove the new checks discriminate actual regressions.
    const negative = buildSandboxArgs({
      ...profile,
      seccompFd: undefined,
      networkIsolation: undefined,
      shareIpc: true,
      extraBinds: [runtime],
      audio: { hostSockets: "all" },
    });
    const broken = await runProbe(
      negative.command,
      negative.args,
      {
        ...env,
        HYDRA_AUDIT_SECRET: "synthetic-leak",
        PROBE_WRITE_CANARY_ID: randomUUID(),
      },
      null
    );
    if (broken.signal || broken.code !== 1)
      throw new Error("negative control did not report a completed failure");
    const negativeResults = JSON.parse(broken.stdout);
    for (const name of [
      "network-isolation",
      "sysv-ipc-isolation",
      "environment-scrub",
      "shared-runtime",
      "seccomp-enforcement",
      "egress-policy",
      "abstract-socket-isolation",
      "runtime-sockets",
      "socket-families",
    ]) {
      if (!negativeResults.some((r) => r.check === name && r.status === "FAIL"))
        throw new Error(`negative control missed ${name}`);
    }
    const seccompFailure = negativeResults.find(
      (result) => result.check === "seccomp-enforcement"
    );
    for (const discriminator of ["i386 keyctl", "get_mempolicy"]) {
      if (!seccompFailure?.detail.includes(discriminator)) {
        throw new Error(`negative control missed ${discriminator}`);
      }
    }
    console.log(
      "sandbox-selftest: all nine negative hardening controls detected"
    );

    // One more probe run under a variation of the default profile.
    const probeWith = async (profileOverrides, envOverrides, filterPath) => {
      const invocation = buildSandboxArgs({ ...profile, ...profileOverrides });
      const probeFd = fs.openSync(filterPath ?? filter, "r");
      const outcome = await runProbe(
        invocation.command,
        profileOverrides.mapArgs?.(invocation.args) ?? invocation.args,
        { ...env, PROBE_WRITE_CANARY_ID: randomUUID(), ...envOverrides },
        probeFd,
        egressLoadOf({ ...profile, ...profileOverrides })
      );
      fs.closeSync(probeFd);
      if (outcome.signal)
        throw new Error(`probe terminated: ${outcome.signal}`);
      return JSON.parse(outcome.stdout);
    };
    const expectStatus = (results, label, expected) => {
      for (const [name, status] of Object.entries(expected)) {
        const found = results.find((result) => result.check === name);
        if (found?.status !== status)
          throw new Error(
            `${label}: ${name} is ${found?.status}, expected ${status}; ${found?.detail}`
          );
      }
    };

    if (nftPath) {
      expectStatus(
        await probeWith(
          {
            networkIsolation: {
              ...profile.networkIsolation,
              egress: egress(false, "ip"),
            },
          },
          {}
        ),
        "ip-rule engine",
        {
          "egress-policy": "PASS",
          "network-open": "PASS",
          // Negative control: ip rules do not stop a socket bound to an interface.
          "bound-socket-egress": "FAIL",
        }
      );
      console.log(
        "sandbox-selftest: ip-rule egress engine verified, bound-socket gap detected"
      );
    } else {
      console.log("sandbox-selftest: nft not installed, ip-rule engine only");
    }

    // Every address of the host, the IPv6 ones included, over plain sockets.
    expectStatus(
      await probeWith(
        {},
        {
          PROBE_BLOCKED_TCP_TARGETS: [...hostTargets, ...lanTargets].join(","),
          PROBE_BOUND_SOCKET_EGRESS_BLOCKED: "0",
        }
      ),
      "all host addresses",
      { "egress-policy": "PASS" }
    );

    expectStatus(
      await probeWith(
        {
          networkIsolation: {
            ...profile.networkIsolation,
            egress: egress(true),
          },
        },
        {
          PROBE_BLOCKED_TCP_TARGETS: hostTargets.join(","),
          PROBE_BLOCKED_UDP_TARGETS: otherTargets.join(","),
          PROBE_BOUND_SOCKET_EGRESS_BLOCKED: "0",
        }
      ),
      "local network allowed",
      { "egress-policy": "PASS", "network-open": "PASS" }
    );

    const highFilter = path.join(root, "seccomp-high.bpf");
    fs.writeFileSync(highFilter, buildSeccompFilter("high", "enforce"));
    expectStatus(
      await probeWith(
        {},
        { PROBE_SECCOMP_LEVEL: "high", PROBE_SOCKETCALL_OPEN: "0" },
        highFilter
      ),
      "high seccomp",
      { "socket-families": "PASS", "seccomp-enforcement": "PASS" }
    );
    // Without the declaration the medium filter must show its known gap.
    expectStatus(
      await probeWith({}, { PROBE_SOCKETCALL_OPEN: "0" }),
      "medium seccomp, socketcall",
      { "socket-families": "FAIL" }
    );
    console.log("sandbox-selftest: socket family filter verified per level");

    expectStatus(
      await probeWith(
        { mapArgs: (args) => args.filter((arg) => arg !== "--as-pid-1") },
        {}
      ),
      "bwrap reaper control",
      { "sibling-processes": "FAIL" }
    );
    console.log("sandbox-selftest: exposed host-netns reaper detected");
    fd = fs.openSync(filter, "r");
    // The egress policy rejects the gateway address as a LAN address, so this
    // control needs the policy off to see the remap that --no-map-gw removes.
    const gatewayProfile = buildSandboxArgs({
      ...profile,
      networkIsolation: { ...profile.networkIsolation, egress: undefined },
    });
    gatewayProfile.args = gatewayProfile.args.map((argument) =>
      argument.replaceAll("--no-map-gw", "")
    );
    const gatewayResult = await runProbe(
      gatewayProfile.command,
      gatewayProfile.args,
      { ...env, PROBE_WRITE_CANARY_ID: randomUUID() },
      fd
    );
    fs.closeSync(fd);
    fd = undefined;
    const gatewayResults = JSON.parse(gatewayResult.stdout);
    const gatewayFailure = gatewayResults.find(
      (result) => result.check === "network-isolation"
    );
    if (
      gatewayResult.code !== 1 ||
      gatewayFailure?.status !== "FAIL" ||
      !gatewayFailure.detail.includes("through gateway")
    ) {
      throw new Error(
        `gateway negative control failed: ${JSON.stringify(gatewayResults)}`
      );
    }
    console.log("sandbox-selftest: gateway remapping detected");

    const runCommand = async (
      command,
      args,
      overrides = {},
      filterPath = filter,
      controlSocket = undefined
    ) => {
      const invocation = buildSandboxArgs({
        ...profile,
        ...overrides,
        command,
        args,
      });
      const payloadFd = fs.openSync(filterPath, "r");
      const outcome = await runProbe(
        invocation.command,
        invocation.args,
        env,
        payloadFd,
        egressLoadOf({ ...profile, ...overrides }),
        controlSocket
      );
      fs.closeSync(payloadFd);
      return outcome;
    };
    const runPayload = async (
      name,
      overrides = {},
      filterPath = filter,
      controlSocket = undefined
    ) => {
      const started = path.join(gameDir, `${name}.started`);
      const outcome = await runCommand(
        "/usr/bin/touch",
        [started],
        overrides,
        filterPath,
        controlSocket
      );
      return { started, outcome };
    };

    if (lanTarget) {
      const connect = [
        "-c",
        `exec 3<>/dev/tcp/${lanTarget.host}/${lanTarget.port}`,
      ];
      const denied = await runCommand("/usr/bin/bash", connect);
      const allowed = await runCommand("/usr/bin/bash", connect, {
        networkIsolation: { ...profile.networkIsolation, egress: egress(true) },
      });
      if (denied.code === 0 || allowed.code !== 0)
        throw new Error(
          `local network permission: denied=${denied.code} allowed=${allowed.code}`
        );
      console.log("sandbox-selftest: local network permission verified");
    } else {
      console.log(
        "sandbox-selftest: no reachable LAN service, LAN test skipped"
      );
    }

    // The filtered endpoint plays but neither records nor loads modules; the
    // session sockets (microphone permission) do both.
    if (fs.existsSync("/usr/bin/pactl") && fs.existsSync("/usr/bin/parecord")) {
      const record = [
        "-c",
        "/usr/bin/parecord --raw /dev/null & sleep 1; kill $! 2>/dev/null; wait $!",
      ];
      const info = await runCommand("/usr/bin/pactl", ["info"]);
      const load = await runCommand("/usr/bin/pactl", [
        "load-module",
        "module-null-sink",
        "sink_name=hydra_selftest",
      ]);
      const capture = await runCommand("/usr/bin/bash", record);
      const captureWithPermission = await runCommand("/usr/bin/bash", record, {
        audio: { hostSockets: "pulse" },
      });
      if (
        info.code !== 0 ||
        load.code === 0 ||
        !capture.stderr.match(/denied|negato|access/i) ||
        captureWithPermission.stderr.match(/denied|negato/i)
      )
        throw new Error(
          `filtered audio: info=${info.code} load=${load.code} capture=${capture.stderr.trim()} permitted=${captureWithPermission.stderr.trim()}`
        );
      console.log("sandbox-selftest: filtered audio endpoint verified");
    } else {
      console.log(
        "sandbox-selftest: pactl/parecord missing, audio test skipped"
      );
    }

    const validPayload = await runPayload("valid-launch");
    if (
      validPayload.outcome.code !== 0 ||
      !fs.existsSync(validPayload.started)
    ) {
      throw new Error("valid payload control did not start");
    }

    const pastaFailure = await runPayload("pasta-failure", {
      networkIsolation: {
        ...profile.networkIsolation,
        pastaPath: "/usr/bin/false",
      },
    });
    if (
      pastaFailure.outcome.code !== 125 ||
      !pastaFailure.outcome.stderr.includes("[hydra-net]") ||
      fs.existsSync(pastaFailure.started)
    ) {
      throw new Error("invalid pasta executed the payload");
    }

    // A planned nft policy that cannot load must not fall back to ip rules.
    if (nftPath) {
      const nftFailure = await runPayload("nft-failure", {
        networkIsolation: {
          ...profile.networkIsolation,
          egress: { ...egress(false), nftPath: "/usr/bin/false" },
        },
      });
      if (
        nftFailure.outcome.code !== 125 ||
        !nftFailure.outcome.stderr.includes("[hydra-net]") ||
        fs.existsSync(nftFailure.started)
      ) {
        throw new Error("a failed nft load executed the payload");
      }

      // The wrapper asks for fd 4, but the spawn has no control socket.
      const noSocket = await runPayload("no-control-socket", {}, filter, false);
      if (
        noSocket.outcome.code !== 125 ||
        !noSocket.outcome.stderr.includes("[hydra-net]") ||
        fs.existsSync(noSocket.started)
      ) {
        throw new Error("a missing control socket executed the payload");
      }
    }

    const truncatedFilter = path.join(root, "truncated.bpf");
    fs.writeFileSync(
      truncatedFilter,
      buildSeccompFilter("medium", "enforce").subarray(0, 7)
    );
    const seccompFailureLaunch = await runPayload(
      "seccomp-failure",
      {},
      truncatedFilter
    );
    if (
      seccompFailureLaunch.outcome.code === 0 ||
      !seccompFailureLaunch.outcome.stderr.toLowerCase().includes("seccomp") ||
      fs.existsSync(seccompFailureLaunch.started)
    ) {
      throw new Error("truncated seccomp filter executed the payload");
    }
    console.log("sandbox-selftest: fail-closed payload sentinels verified");
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
    stopFilteredPulse();
    for (const extra of [wildcard, abstractServer])
      if (extra.listening) await new Promise((resolve) => extra.close(resolve));
    await new Promise((resolve) => server.close(resolve));
    if (sysv) removeSysvCanary(sysv.id);
    fs.rmSync(root, { recursive: true, force: true });
  }
};
main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
