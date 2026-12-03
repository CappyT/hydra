/**
 * Spawn stdio layout of a sandboxed launch. Pure, so the selftest and the unit
 * tests share it with the launcher.
 *   fd 3: the seccomp filter, read by bwrap (`--seccomp 3`).
 *   fd 4: the egress control socket of the network wrapper
 *         (`HYDRA_EGRESS_CONTROL_FD=4`, see sandbox-command-builder.ts).
 */

/** Seccomp filter fd. Must match the bwrap `--seccomp` argument. */
export const SANDBOX_SECCOMP_FD = 3;

/** Egress control socket fd. Must match HYDRA_EGRESS_CONTROL_FD in the wrapper. */
export const SANDBOX_CONTROL_FD = 4;

/** Anything a sandboxed spawn's stdio array may hold at index 0..4. */
export type SandboxStdioEntry = "ignore" | "inherit" | "pipe" | number | null;

/**
 * Appends the sandbox fds to the leading stdio triple. The control socket is a
 * "pipe" entry: libuv makes it a bidirectional socketpair. Fd 3 stays "ignore"
 * when there is no filter but a control socket, so the control socket keeps
 * index 4.
 */
export const buildSandboxStdio = (
  base: [SandboxStdioEntry, SandboxStdioEntry, SandboxStdioEntry],
  seccompFd: number | null,
  controlSocket: boolean
): SandboxStdioEntry[] =>
  seccompFd === null && !controlSocket
    ? base
    : [
        ...base,
        seccompFd ?? "ignore",
        ...(controlSocket ? (["pipe"] as const) : []),
      ];
