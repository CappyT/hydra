#!/bin/bash
# Runs the sandbox selftest with the pinned hydra-sandbox-probe in a throwaway VM.
set -euo pipefail
cd "$(dirname "$0")/../.."

commit=95fa5810f2728ae08a6d4a09778f20aed8adc19c
probe=target/probe-$commit
if [ ! -x "$probe/target/release/sandbox-probe" ]; then
  [ -d "$probe" ] || git clone -q https://github.com/CappyT/hydra-sandbox-probe "$probe"
  git -C "$probe" checkout -q "$commit"
  tools/dev/run.sh cargo build -q --release --manifest-path "$probe/Cargo.toml" --target-dir "$probe/target"
fi
tools/dev/run.sh cargo build -q -p hydra-sandbox --features selftest
HYDRA_VM_LIMIT=${HYDRA_VM_LIMIT:-240} tools/dev/vm.sh run \
  'HYDRA_SELFTEST_LAN=10.0.2.3:53 ./hydra-sandbox-selftest ./sandbox-probe' \
  target/debug/hydra-sandbox-selftest target/debug/hydra-sandbox-canary \
  "$probe/target/release/sandbox-probe"
