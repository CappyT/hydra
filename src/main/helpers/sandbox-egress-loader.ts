/**
 * Loads the egress ruleset of a sandboxed launch into the game's network
 * namespace from OUTSIDE the sandbox.
 *
 * The seccomp filter denies NETLINK_NETFILTER, and bwrap installs it before the
 * in-sandbox network wrapper runs, so nft cannot run in there. The wrapper
 * instead asks the launcher over a control socket (spawn stdio fd
 * `SANDBOX_CONTROL_FD`). The launcher finds the host pid of the
 * namespace, pins its user and network namespaces as open file descriptors,
 * joins them with nsenter and loads the ruleset. The ruleset never enters the
 * sandbox.
 *
 * Electron-free and relative-import only, so the sandbox selftest can load it.
 */
import {
  spawn,
  spawnSync,
  type ChildProcess,
  type ChildProcessByStdio,
} from "node:child_process";
import fs from "node:fs";
import type { Duplex, Readable, Writable } from "node:stream";
import { resolveSystemBinary } from "./resolve-system-binary.js";
import { SANDBOX_CONTROL_FD } from "./sandbox-stdio.js";

/** What a sandboxed spawn must load into the game's namespace. */
export interface EgressLoad {
  nftPath: string;
  nftRuleset: string;
}

export type EgressOutcome = { ok: true } | { ok: false; reason: string };

export const EGRESS_REQUEST_TIMEOUT_MS = 15_000;
const TOOL_TIMEOUT_MS = 10_000;
const MAX_REQUEST_BYTES = 128;
const MAX_PARENT_DEPTH = 32;
const REQUEST_PATTERN = /^netns (net:\[[0-9]{1,20}\])$/;
const EGRESS_TABLE = ["list", "table", "inet", "hydra_egress"];
/** Fd numbers of the pinned namespaces in the nsenter child (extra stdio). */
const CHILD_USER_NS_FD = 3;
const CHILD_NET_NS_FD = 4;

export type EgressRequest =
  | { kind: "incomplete" }
  | { kind: "invalid"; reason: string }
  | { kind: "netns"; identity: string };

/** Parses the first line of the wrapper request. Strict: one exact shape. */
export const parseEgressRequest = (data: string): EgressRequest => {
  const end = data.indexOf("\n");
  if (end === -1) {
    return data.length > MAX_REQUEST_BYTES
      ? { kind: "invalid", reason: "request line is too long" }
      : { kind: "incomplete" };
  }
  const match = REQUEST_PATTERN.exec(data.slice(0, end));
  return match
    ? { kind: "netns", identity: match[1] }
    : { kind: "invalid", reason: "malformed request line" };
};

/** Parent pid out of a /proc/<pid>/stat line. The command name may hold spaces
 *  and parentheses, so the fields start after the LAST ")". */
export const parseStatParent = (stat: string): number | null => {
  const rest = stat
    .slice(stat.lastIndexOf(")") + 1)
    .trim()
    .split(" ");
  const parent = Number(rest[1]);
  return rest.length >= 2 && Number.isInteger(parent) && parent > 0
    ? parent
    : null;
};

/** Read-only view of /proc, injected so the selection is unit-testable. */
export interface ProcReader {
  listPids(): number[];
  netns(pid: number): string | null;
  parentOf(pid: number): number | null;
}

export const systemProcReader: ProcReader = {
  listPids: () =>
    fs
      .readdirSync("/proc")
      .filter((name) => /^[0-9]+$/.test(name))
      .map(Number),
  netns: (pid) => {
    try {
      return fs.readlinkSync(`/proc/${pid}/ns/net`);
    } catch {
      return null;
    }
  },
  parentOf: (pid) => {
    try {
      return parseStatParent(fs.readFileSync(`/proc/${pid}/stat`, "utf8"));
    } catch {
      return null;
    }
  },
};

const descendsFrom = (pid: number, root: number, proc: ProcReader): boolean => {
  let current = pid;
  for (let depth = 0; depth < MAX_PARENT_DEPTH; depth++) {
    const parent = proc.parentOf(current);
    if (parent === null) return false;
    if (parent === root) return true;
    current = parent;
  }
  return false;
};

/** Lowest host pid in the namespace `identity` that descends from `rootPid`.
 *  The placeholder starts first, so it has the lowest pid. */
export const selectNetnsPid = (
  identity: string,
  rootPid: number,
  proc: ProcReader
): number | null => {
  const candidates = proc
    .listPids()
    .filter((pid) => pid !== rootPid)
    .sort((a, b) => a - b);
  for (const pid of candidates) {
    if (proc.netns(pid) === identity && descendsFrom(pid, rootPid, proc))
      return pid;
  }
  return null;
};

/** Namespace file access, injected so the pinning checks are unit-testable. */
export interface NamespaceSystem {
  open(path: string): number;
  close(fd: number): void;
  inodeOfFd(fd: number): bigint;
  inodeOfPath(path: string): bigint | null;
}

export const systemNamespaces: NamespaceSystem = {
  open: (path) => fs.openSync(path, fs.constants.O_RDONLY),
  close: (fd) => {
    try {
      fs.closeSync(fd);
    } catch {
      // Already closed: nothing left to release.
    }
  },
  inodeOfFd: (fd) => fs.fstatSync(fd, { bigint: true }).ino,
  inodeOfPath: (path) => {
    try {
      return fs.statSync(path, { bigint: true }).ino;
    } catch {
      return null;
    }
  },
};

export interface NamespaceFds {
  userFd: number;
  netFd: number;
}

/** Inode of a `net:[N]` identity. */
export const identityInode = (identity: string): bigint =>
  BigInt(/^net:\[([0-9]+)\]$/.exec(identity)?.[1] ?? "-1");

/**
 * Opens the user and network namespace files of `pid` and proves that both
 * belong to the process that owned the network namespace `inode`. A pid can
 * be reused between two opens, so: the network fd must show `inode`, and the
 * pid must still show `inode` after the user namespace is open. The caller
 * passes the fds to nsenter, so a later pid reuse changes nothing. Closes both
 * fds on every failure.
 */
export const openNamespaceFds = (
  pid: number,
  inode: bigint,
  sys: NamespaceSystem
): NamespaceFds => {
  const netPath = `/proc/${pid}/ns/net`;
  let netFd = -1;
  let userFd = -1;
  try {
    netFd = sys.open(netPath);
    if (sys.inodeOfFd(netFd) !== inode)
      throw new Error("the process is not in the requested namespace");
    userFd = sys.open(`/proc/${pid}/ns/user`);
    if (sys.inodeOfPath(netPath) !== inode)
      throw new Error("the pid changed while its namespaces were opened");
    return { userFd, netFd };
  } catch (error) {
    for (const fd of [netFd, userFd]) if (fd >= 0) sys.close(fd);
    throw error;
  }
};

/** True when `nsenter --help` lists `--keep-caps` (util-linux 2.40 or newer). */
export const helpListsKeepCaps = (help: string): boolean =>
  /^\s+--keep-caps\b/m.test(help);

let keepCapsSupport: boolean | undefined;

/** Whether the system nsenter has `--keep-caps`. Measured once per process. */
export const nsenterSupportsKeepCaps = (): boolean => {
  if (keepCapsSupport !== undefined) return keepCapsSupport;
  const nsenterPath = resolveSystemBinary(["nsenter"]);
  const result = nsenterPath
    ? spawnSync(nsenterPath, ["--help"], {
        encoding: "utf8",
        timeout: TOOL_TIMEOUT_MS,
        env: { PATH: "/usr/bin:/bin" },
      })
    : null;
  keepCapsSupport = result !== null && helpListsKeepCaps(result.stdout ?? "");
  return keepCapsSupport;
};

export interface ToolResult {
  code: number | null;
  stdout: string;
  stderr: string;
}

export const runTool = (
  file: string,
  args: string[],
  input: string | null,
  extraFds: number[] = []
): Promise<ToolResult> =>
  new Promise((resolve, reject) => {
    // The extra stdio entries widen the type; the first three stay pipes.
    const child = spawn(file, args, {
      env: { PATH: "/usr/bin:/bin" },
      stdio: ["pipe", "pipe", "pipe", ...extraFds],
      timeout: TOOL_TIMEOUT_MS,
      killSignal: "SIGKILL",
      shell: false,
    }) as ChildProcessByStdio<Writable, Readable, Readable>;
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => (stdout += chunk));
    child.stderr.on("data", (chunk) => (stderr += chunk));
    child.stdin.on("error", () => {});
    child.once("error", reject);
    child.once("close", (code) => resolve({ code, stdout, stderr }));
    child.stdin.end(input ?? "");
  });

export interface EgressLoaderDeps {
  proc: ProcReader;
  namespaces: NamespaceSystem;
  nsenterPath: string | null;
  run: typeof runTool;
  log: (message: string) => void;
  requestTimeoutMs: number;
  /** Network namespace of the launcher itself. */
  ownNetns: string | null;
}

const defaultDeps = (): EgressLoaderDeps => ({
  proc: systemProcReader,
  namespaces: systemNamespaces,
  nsenterPath: resolveSystemBinary(["nsenter"]),
  run: runTool,
  log: () => {},
  requestTimeoutMs: EGRESS_REQUEST_TIMEOUT_MS,
  ownNetns: systemProcReader.netns(process.pid),
});

const failure = (reason: string): EgressOutcome => ({ ok: false, reason });
const detail = (result: ToolResult) =>
  (result.stderr.trim() || `exit ${result.code}`).slice(0, 300);

/** Loads and verifies the ruleset in the namespace `identity` of `rootPid`'s tree. */
export const loadEgressRuleset = async (
  rootPid: number,
  identity: string,
  load: EgressLoad,
  deps: EgressLoaderDeps
): Promise<EgressOutcome> => {
  const { proc, nsenterPath, run } = deps;
  if (!nsenterPath) return failure("a trusted nsenter binary is missing");
  if (identity === deps.ownNetns)
    return failure(`${identity} is the launcher's own network namespace`);

  const target = selectNetnsPid(identity, rootPid, proc);
  if (target === null) return failure(`no process found in ${identity}`);

  let fds: NamespaceFds;
  try {
    fds = openNamespaceFds(target, identityInode(identity), deps.namespaces);
  } catch (error) {
    return failure(`cannot pin the namespaces of pid ${target}: ${error}`);
  }
  const enter = (command: string[]) => [
    `--user=/proc/self/fd/${CHILD_USER_NS_FD}`,
    `--net=/proc/self/fd/${CHILD_NET_NS_FD}`,
    "--preserve-credentials",
    "--keep-caps",
    "--",
    load.nftPath,
    ...command,
  ];
  const pinned = [fds.userFd, fds.netFd];

  try {
    const loaded = await run(
      nsenterPath,
      enter(["-f", "-"]),
      load.nftRuleset,
      pinned
    );
    if (loaded.code !== 0) return failure(`nft load failed: ${detail(loaded)}`);

    const listed = await run(nsenterPath, enter(EGRESS_TABLE), null, pinned);
    if (listed.code !== 0 || !listed.stdout.includes("hydra_egress"))
      return failure(`nft verification failed: ${detail(listed)}`);
  } catch (error) {
    return failure(`nsenter could not run: ${String(error)}`);
  } finally {
    deps.namespaces.close(fds.userFd);
    deps.namespaces.close(fds.netFd);
  }
  return { ok: true };
};

const readRequest = (
  socket: Duplex,
  timeoutMs: number
): Promise<{ identity: string } | { reason: string }> =>
  new Promise((resolve) => {
    let data = "";
    const finish = (value: { identity: string } | { reason: string }) => {
      clearTimeout(timer);
      socket.off("data", onData);
      socket.off("close", onClose);
      socket.off("error", onClose);
      resolve(value);
    };
    const onData = (chunk: Buffer | string) => {
      data += chunk.toString("latin1");
      const request = parseEgressRequest(data);
      if (request.kind === "netns") finish({ identity: request.identity });
      else if (request.kind === "invalid") finish({ reason: request.reason });
    };
    const onClose = () => finish({ reason: "control socket closed early" });
    const timer = setTimeout(
      () => finish({ reason: "no request in time" }),
      timeoutMs
    );
    socket.on("data", onData);
    socket.once("close", onClose);
    socket.once("error", onClose);
  });

const reply = (socket: Duplex, text: string): Promise<void> =>
  new Promise((resolve) => {
    if (socket.destroyed) return resolve();
    socket.once("error", () => resolve());
    socket.write(text, () => resolve());
  });

/**
 * Serves the wrapper's egress request on the control socket of `child`: reads
 * one request, loads the ruleset, answers `nft-ok` or `fail`. The wrapper
 * refuses to start the game on anything but `nft-ok`. The socket is always
 * destroyed at the end, so an unref()ed child does not keep the event loop up.
 */
export const serveEgressControl = async (
  child: ChildProcess,
  load: EgressLoad,
  overrides: Partial<EgressLoaderDeps> = {}
): Promise<EgressOutcome> => {
  const deps = { ...defaultDeps(), ...overrides };
  const socket = child.stdio[SANDBOX_CONTROL_FD] as Duplex | null | undefined;
  if (!socket || typeof socket.write !== "function")
    return failure("the spawn has no control socket");

  // A wrapper that dies mid-exchange resets the socket: not an unhandled error.
  socket.on("error", () => {});

  const settle = async (outcome: EgressOutcome): Promise<EgressOutcome> => {
    if (!outcome.ok)
      deps.log(`Sandbox egress policy not loaded: ${outcome.reason}`);
    await reply(socket, outcome.ok ? "nft-ok\n" : "fail\n");
    return outcome;
  };

  try {
    const request = await readRequest(socket, deps.requestTimeoutMs);
    if ("reason" in request) return await settle(failure(request.reason));
    if (child.pid === undefined)
      return await settle(failure("the child has no pid"));
    return await settle(
      await loadEgressRuleset(child.pid, request.identity, load, deps)
    );
  } catch (error) {
    return await settle(failure(String(error)));
  } finally {
    socket.destroy();
  }
};
