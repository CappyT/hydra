#!/usr/bin/env bash
# Runs the real launcher in the VM: a deep link starts a game, the game is in the
# sandbox, its save is backed up and a newer backup is restored. It also prints
# the listeners, libraries, child programs and contacted hosts of the launcher.
#   tools/dev/e2e.sh [--run-only]
set -euo pipefail
cd "$(dirname "$0")/../.."
if [ "${1:-}" != --run-only ]; then
  tools/dev/run.sh bash -c '
    cargo build -q -p hydra-sandbox --features selftest --bin hydra-sandbox-canary &&
    cargo build -q -p hydra-gpui -p hydra-helper -p hydra-webview &&
    cargo build -q -p hydra-db --example sample_profile &&
    strip -o target/debug/e2e-hydra target/debug/hydra'
fi
work=$(mktemp -d target/e2e.XXXXXX)
trap 'rm -rf "$work"' EXIT
cp target/debug/e2e-hydra "$work/hydra"
cp target/debug/{hydra-helper,hydra-webview,hydra-sandbox-canary,examples/sample_profile} "$work/"
cp binaries/7zzs binaries/ludusavi/ludusavi binaries/umu/umu-run tools/dev/e2e/job.py "$work/"
cp crates/hydra-torrent/bridge/build/x64-linux/lib/libhydra_torrent_bridge.so "$work/"
HYDRA_VM_LIMIT=${HYDRA_VM_LIMIT:-240} tools/dev/vm.sh run 'chmod +x ./*; ldd ./hydra | grep "not found"; python3 -I job.py' "$work"/*
