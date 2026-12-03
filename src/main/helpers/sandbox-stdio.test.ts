import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  SANDBOX_CONTROL_FD,
  SANDBOX_SECCOMP_FD,
  buildSandboxStdio,
} from "./sandbox-stdio.ts";
import { NETWORK_ISOLATION_WRAPPER } from "../services/sandbox-command-builder.ts";

const base: ["ignore", "pipe", "pipe"] = ["ignore", "pipe", "pipe"];

describe("buildSandboxStdio", () => {
  it("keeps the triple when there is neither a filter nor a control socket", () => {
    assert.deepEqual(buildSandboxStdio(base, null, false), base);
  });

  it("adds the filter at fd 3", () => {
    const stdio = buildSandboxStdio(base, 17, false);
    assert.deepEqual(stdio, [...base, 17]);
    assert.equal(stdio[SANDBOX_SECCOMP_FD], 17);
  });

  it("adds the control socket at fd 4 after the filter", () => {
    const stdio = buildSandboxStdio(base, 17, true);
    assert.deepEqual(stdio, [...base, 17, "pipe"]);
    assert.equal(stdio[SANDBOX_CONTROL_FD], "pipe");
  });

  it("ignores fd 3 so the control socket keeps fd 4 without a filter", () => {
    const stdio = buildSandboxStdio(base, null, true);
    assert.deepEqual(stdio, [...base, "ignore", "pipe"]);
    assert.equal(stdio[SANDBOX_CONTROL_FD], "pipe");
  });

  it("matches the fd the wrapper reads", () => {
    assert.ok(
      NETWORK_ISOLATION_WRAPPER.includes(
        `"$HYDRA_EGRESS_CONTROL_FD" = ${SANDBOX_CONTROL_FD}`
      )
    );
    assert.ok(NETWORK_ISOLATION_WRAPPER.includes(`>&${SANDBOX_CONTROL_FD}`));
    assert.ok(NETWORK_ISOLATION_WRAPPER.includes(`-u ${SANDBOX_CONTROL_FD}`));
  });
});
