/**
 * Loads the egress ruleset of a sandboxed launch into the game's network
 * namespace from OUTSIDE the sandbox.
 *
 * The seccomp filter denies NETLINK_NETFILTER, and bwrap installs it before the
 * in-sandbox network wrapper runs, so nft cannot run in there. The wrapper
 * instead asks the launcher over a control socket (spawn stdio fd
 * `SANDBOX_CONTROL_FD`). The launcher finds the host pid of the
 * namespace, joins its user and network namespaces with nsenter and loads the
 * ruleset. The ruleset never enters the sandbox.
 *
 * Electron-free and relative-import only, so the sandbox selftest can load it.
 */
import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import type { Duplex } from "node:stream";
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

export interface ToolResult {
  code: number | null;
  stdout: string;
  stderr: string;
}

export const runTool = (
  file: string,
  args: string[],
  input: string | null
): Promise<ToolResult> =>
  new Promise((resolve, reject) => {
    const child = spawn(file, args, {
      env: { PATH: "/usr/bin:/bin" },
      stdio: ["pipe", "pipe", "pipe"],
      timeout: TOOL_TIMEOUT_MS,
      killSignal: "SIGKILL",
      shell: false,
    });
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
  nsenterPath: string | null;
  run: typeof runTool;
  log: (message: string) => void;
  requestTimeoutMs: number;
}

const defaultDeps = (): EgressLoaderDeps => ({
  proc: systemProcReader,
  nsenterPath: resolveSystemBinary(["nsenter"]),
  run: runTool,
  log: () => {},
  requestTimeoutMs: EGRESS_REQUEST_TIMEOUT_MS,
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

  const target = selectNetnsPid(identity, rootPid, proc);
  if (target === null) return failure(`no process found in ${identity}`);
  const enter = (command: string[]) => [
    "--target",
    String(target),
    "--user",
    "--net",
    "--preserve-credentials",
    "--keep-caps",
    "--",
    load.nftPath,
    ...command,
  ];
  const stillThere = () => proc.netns(target) === identity;

  try {
    const loaded = await run(nsenterPath, enter(["-f", "-"]), load.nftRuleset);
    if (loaded.code !== 0) return failure(`nft load failed: ${detail(loaded)}`);
    if (!stillThere()) return failure("the namespace changed during the load");

    const listed = await run(nsenterPath, enter(EGRESS_TABLE), null);
    if (listed.code !== 0 || !listed.stdout.includes("hydra_egress"))
      return failure(`nft verification failed: ${detail(listed)}`);
    if (!stillThere()) return failure("the namespace changed during the check");
  } catch (error) {
    return failure(`nsenter could not run: ${String(error)}`);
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
