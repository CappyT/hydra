import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import { Duplex } from "node:stream";
import { describe, it } from "node:test";

import { NETWORK_ISOLATION_WRAPPER } from "../services/sandbox-command-builder.ts";
import {
  parseEgressRequest,
  parseStatParent,
  selectNetnsPid,
  serveEgressControl,
  type EgressLoaderDeps,
  type ProcReader,
  type ToolResult,
} from "./sandbox-egress-loader.ts";
import { buildSandboxStdio } from "./sandbox-stdio.ts";

const procFrom = (
  table: Record<number, { netns: string; parent: number }>
): ProcReader => ({
  listPids: () => Object.keys(table).map(Number),
  netns: (pid) => table[pid]?.netns ?? null,
  parentOf: (pid) => table[pid]?.parent ?? null,
});

describe("parseEgressRequest", () => {
  it("accepts one exact request line", () => {
    assert.deepEqual(parseEgressRequest("netns net:[4026532123]\n"), {
      kind: "netns",
      identity: "net:[4026532123]",
    });
  });

  it("waits for the end of the line", () => {
    assert.deepEqual(parseEgressRequest("netns net:[40265"), {
      kind: "incomplete",
    });
  });

  it("rejects anything else", () => {
    for (const line of [
      "netns net:[]\n",
      "netns net:[12]x\n",
      "netns  net:[12]\n",
      "NETNS net:[12]\n",
      "netns net:[12]; id\n",
      "netns pid:[12]\n",
      "\n",
      `netns net:[${"1".repeat(21)}]\n`,
    ]) {
      assert.equal(parseEgressRequest(line).kind, "invalid", line);
    }
  });

  it("rejects a long line without a newline", () => {
    assert.equal(parseEgressRequest("x".repeat(200)).kind, "invalid");
  });
});

describe("parseStatParent", () => {
  it("reads the parent after the last parenthesis", () => {
    assert.equal(parseStatParent("42 (bash) S 7 42 42 0 -1"), 7);
    assert.equal(parseStatParent("42 (a) b (c) S 9 42 42 0 -1"), 9);
  });

  it("returns null for a malformed line", () => {
    assert.equal(parseStatParent(""), null);
    assert.equal(parseStatParent("42 (x) S"), null);
    assert.equal(parseStatParent("42 (x) S abc 1"), null);
    assert.equal(parseStatParent("42 (x) S 0 1"), null);
  });
});

describe("selectNetnsPid", () => {
  const identity = "net:[111]";

  it("picks the lowest pid of the namespace under the root", () => {
    const proc = procFrom({
      100: { netns: "net:[1]", parent: 1 },
      200: { netns: identity, parent: 150 },
      150: { netns: "net:[1]", parent: 100 },
      300: { netns: identity, parent: 200 },
    });
    assert.equal(selectNetnsPid(identity, 100, proc), 200);
  });

  it("ignores a process of the namespace outside the tree of the root", () => {
    const proc = procFrom({
      100: { netns: "net:[1]", parent: 1 },
      200: { netns: identity, parent: 999 },
      999: { netns: "net:[1]", parent: 1 },
    });
    assert.equal(selectNetnsPid(identity, 100, proc), null);
  });

  it("stops at a bounded depth", () => {
    const table: Record<number, { netns: string; parent: number }> = {
      100: { netns: "net:[1]", parent: 1 },
    };
    for (let pid = 101; pid <= 140; pid++)
      table[pid] = {
        netns: pid === 140 ? identity : "net:[1]",
        parent: pid - 1,
      };
    assert.equal(selectNetnsPid(identity, 100, procFrom(table)), null);
    table[139].parent = 100;
    assert.equal(selectNetnsPid(identity, 100, procFrom(table)), 140);
  });

  it("survives a parent loop and a vanished process", () => {
    const proc = procFrom({
      200: { netns: identity, parent: 300 },
      300: { netns: "net:[1]", parent: 200 },
    });
    assert.equal(selectNetnsPid(identity, 100, proc), null);
    assert.equal(selectNetnsPid(identity, 100, procFrom({})), null);
  });
});

interface FakeSocket extends Duplex {
  written: string[];
}

const fakeSocket = (): FakeSocket => {
  const written: string[] = [];
  const socket = new Duplex({
    read: () => undefined,
    write(chunk, _encoding, callback) {
      written.push(String(chunk));
      callback();
    },
  }) as FakeSocket;
  socket.written = written;
  return socket;
};

const fakeChild = (socket: Duplex | null, pid = 100): ChildProcess =>
  ({ pid, stdio: [null, null, null, null, socket] }) as unknown as ChildProcess;

const load = {
  nftPath: "/usr/bin/nft",
  nftRuleset: "table inet hydra_egress {}\n",
};
const identity = "net:[111]";
const okProc = procFrom({
  100: { netns: "net:[1]", parent: 1 },
  200: { netns: identity, parent: 100 },
});

const deps = (
  overrides: Partial<EgressLoaderDeps> = {},
  results: ToolResult[] = []
) => {
  const calls: { file: string; args: string[]; input: string | null }[] = [];
  const logs: string[] = [];
  const queue = [...results];
  const value: Partial<EgressLoaderDeps> = {
    proc: okProc,
    nsenterPath: "/usr/bin/nsenter",
    requestTimeoutMs: 1000,
    log: (message) => logs.push(message),
    run: async (file, args, input) => {
      calls.push({ file, args, input });
      return (
        queue.shift() ?? {
          code: 0,
          stdout: "table inet hydra_egress",
          stderr: "",
        }
      );
    },
    ...overrides,
  };
  return { value, calls, logs };
};

describe("serveEgressControl", () => {
  it("loads, verifies and answers nft-ok", async () => {
    const socket = fakeSocket();
    const { value, calls, logs } = deps();
    const served = serveEgressControl(fakeChild(socket), load, value);
    socket.push(`netns ${identity}\n`);
    const outcome = await served;

    assert.deepEqual(outcome, { ok: true });
    assert.deepEqual(socket.written, ["nft-ok\n"]);
    assert.equal(socket.destroyed, true);
    assert.deepEqual(logs, []);
    assert.equal(calls.length, 2);
    assert.equal(calls[0].file, "/usr/bin/nsenter");
    assert.deepEqual(calls[0].args, [
      "--target",
      "200",
      "--user",
      "--net",
      "--preserve-credentials",
      "--keep-caps",
      "--",
      "/usr/bin/nft",
      "-f",
      "-",
    ]);
    assert.equal(calls[0].input, load.nftRuleset);
    assert.deepEqual(calls[1].args.slice(-4), [
      "list",
      "table",
      "inet",
      "hydra_egress",
    ]);
  });

  it("answers fail and logs when the load fails", async () => {
    const socket = fakeSocket();
    const { value, logs } = deps({}, [
      { code: 1, stdout: "", stderr: "denied" },
    ]);
    const served = serveEgressControl(fakeChild(socket), load, value);
    socket.push(`netns ${identity}\n`);
    const outcome = await served;

    assert.equal(outcome.ok, false);
    assert.deepEqual(socket.written, ["fail\n"]);
    assert.equal(socket.destroyed, true);
    assert.match(logs[0], /nft load failed: denied/);
  });

  it("fails when the verification does not show the table", async () => {
    const socket = fakeSocket();
    const { value } = deps({}, [
      { code: 0, stdout: "", stderr: "" },
      { code: 0, stdout: "", stderr: "" },
    ]);
    const served = serveEgressControl(fakeChild(socket), load, value);
    socket.push(`netns ${identity}\n`);
    assert.equal((await served).ok, false);
    assert.deepEqual(socket.written, ["fail\n"]);
  });

  it("fails when the namespace of the pid changes after the load", async () => {
    const table: Record<number, { netns: string; parent: number }> = {
      100: { netns: "net:[1]", parent: 1 },
      200: { netns: identity, parent: 100 },
    };
    const socket = fakeSocket();
    const { value } = deps({
      proc: procFrom(table),
      run: async () => {
        table[200] = { netns: "net:[2]", parent: 100 };
        return { code: 0, stdout: "", stderr: "" };
      },
    });
    const served = serveEgressControl(fakeChild(socket), load, value);
    socket.push(`netns ${identity}\n`);
    const outcome = await served;
    assert.equal(outcome.ok, false);
    assert.deepEqual(socket.written, ["fail\n"]);
  });

  it("fails without a matching process, a trusted nsenter or a valid request", async () => {
    for (const [request, overrides] of [
      ["netns net:[999]\n", {}],
      [`netns ${identity}\n`, { nsenterPath: null }],
      ["netns nope\n", {}],
    ] as const) {
      const socket = fakeSocket();
      const { value, calls } = deps(overrides);
      const served = serveEgressControl(fakeChild(socket), load, value);
      socket.push(request);
      assert.equal((await served).ok, false, request);
      assert.deepEqual(socket.written, ["fail\n"]);
      assert.equal(calls.length, 0);
    }
  });

  it("fails on a request that never comes and on an early close", async () => {
    const silent = fakeSocket();
    const timedOut = await serveEgressControl(
      fakeChild(silent),
      load,
      deps({ requestTimeoutMs: 20 }).value
    );
    assert.equal(timedOut.ok, false);
    assert.equal(silent.destroyed, true);

    const closing = fakeSocket();
    const served = serveEgressControl(fakeChild(closing), load, deps().value);
    closing.destroy();
    assert.equal((await served).ok, false);
  });

  it("fails when the spawn has no control socket", async () => {
    const outcome = await serveEgressControl(
      fakeChild(null),
      load,
      deps().value
    );
    assert.equal(outcome.ok, false);
  });
});

// The wrapper side of the protocol, run for real: bash runs the request
// function of the wrapper and the launcher side answers on the socket.
describe("wrapper control protocol", () => {
  const requestFunction = /_request_nft_load\(\) \{[\s\S]*?\n\}\n/.exec(
    NETWORK_ISOLATION_WRAPPER
  )![0];
  const ownNetns = fs.readlinkSync("/proc/self/ns/net");

  const runWrapper = async (
    results: ToolResult[],
    procFor: (pid: number) => ProcReader
  ) => {
    const script = `_netns=/proc/self/ns/net; _host_netns="net:[1]"\n${requestFunction}\n_request_nft_load`;
    const child = spawn("/usr/bin/bash", ["-c", script], {
      stdio: buildSandboxStdio(["ignore", "ignore", "ignore"], null, true),
    });
    const exited = new Promise<number | null>((resolve) =>
      child.once("close", (code) => resolve(code))
    );
    const { value, calls } = deps({ proc: procFor(child.pid!) }, results);
    const outcome = await serveEgressControl(child, load, value);
    return { code: await exited, outcome, calls };
  };

  const procFor = (rootPid: number) =>
    procFrom({ [rootPid + 100000]: { netns: ownNetns, parent: rootPid } });

  it(
    "exits 0 once the launcher loaded the ruleset",
    {
      skip: process.platform !== "linux",
    },
    async () => {
      const { code, outcome, calls } = await runWrapper([], procFor);
      assert.equal(code, 0);
      assert.deepEqual(outcome, { ok: true });
      assert.equal(calls[0].input, load.nftRuleset);
    }
  );

  it(
    "exits 1 when the launcher answers fail",
    {
      skip: process.platform !== "linux",
    },
    async () => {
      const { code, outcome } = await runWrapper(
        [{ code: 1, stdout: "", stderr: "no" }],
        procFor
      );
      assert.equal(code, 1);
      assert.equal(outcome.ok, false);
    }
  );

  it(
    "exits 1 when the launcher finds no process",
    {
      skip: process.platform !== "linux",
    },
    async () => {
      const { code } = await runWrapper([], () => procFrom({}));
      assert.equal(code, 1);
    }
  );
});
