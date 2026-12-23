# AGENTS.md

Context for coding agents on this branch. Operational detail is in [docs/FORK.md](docs/FORK.md), upstream's own notes are in [docs/development.md](docs/development.md).

## What this is

A personal, Linux-only fork of [hydralauncher/hydra](https://github.com/hydralauncher/hydra), a game launcher in Rust on the GPUI framework. This line starts at upstream tag `v5.0.3`. The Electron line of the fork is on branch `main` until the acceptance of the port (`openspec/changes/port-fork-to-hydra5`).

Goals, in priority order:

1. Every program that a download or a remote server controls runs in a bubblewrap sandbox. The owner treats each game binary as hostile.
2. Local save backups in place of Hydra Cloud, with rules like Steam Cloud between devices.
3. Achievements, collections and artwork without an account.
4. One AppImage for Linux. Windows and macOS code stays as dead code.
5. No account, no telemetry, no advertising. Anonymous API calls stay.

Target hardware: a Fedora desktop (AMD, Wayland, GNOME) and a Steam Deck in gaming mode.

## Rules

- Protections are on by default and the user can turn them off. Never turn one off to avoid a regression.
- Nothing bypasses the sandbox. An untrusted program starts through `hydra_sandbox::launch`, a trusted one through the typed functions of `hydra_core::process`. `clippy.toml` refuses any other start. `tools/lint/starts.txt` lists the reviewed exceptions. Emulator binaries are the one exemption.
- A failed protection refuses the launch. No fallback runs the program with less protection.
- Parsers in C or C++ for remote data run in `hydra-helper`, and the browser engine in `hydra-webview`. The launcher binary links neither. This covers FFmpeg, dav1d, UnRAR, QuickJS and WebKitGTK.
- Access to a folder that a sandboxed program can write goes through `hydra_sandbox::hostile_fs`.
- Gate, do not delete. `crates/hydra-core/src/fork.rs` holds one constant per disabled feature and the allowlist of remote flags. A gate is one check at the entry function of the feature.
- A new feature of upstream that needs an account stops the merge until the owner decides.
- Third-party binaries come from pinned official releases (`tools/fetch-binaries.sh`) or from source in CI. Never from a commit of upstream.
- Stay close to upstream: new behaviour in new files, small edits at entry functions, no formatting of upstream code.

## Work

- Build and test in the container: `tools/dev/run.sh cargo test -p <crate>`.
- Live tests of the sandbox run only in the VM of `tools/dev/vm.sh`, never on the host. Their negative controls disturb a real network. `tools/dev/matrix.sh` runs all routes.
- Checks before a push: `cargo fmt --all --check`, `tools/lint/starts.sh`, `cargo clippy --workspace --all-targets -- -D clippy::disallowed_methods`, `cargo test --workspace`, `tools/dev/matrix.sh`.
- Commits: conventional commits, all lowercase, subject line only, in English, atomic. Use `--no-verify`.
- The committed `.env` has public endpoints and no secrets.

## Merge of an upstream release

Merge release tags only, never upstream `main`: after `v5.0.3` it loads a closed library into the launcher. For each tag:

1. Read the diff for new process starts, listeners, sockets, libraries (`libloading`), native dependencies, contacted hosts, remote flags and `build.rs` downloads.
2. Keep `hydra-save-stats` and its library out.
3. Run the checks above. The lint names a new start. Add a case to the matrix for a new route.
4. Update "Attack surface" in docs/FORK.md. Each addition needs a reason there.
