#!/usr/bin/env bash
# Runs a command in the build container: tools/dev/run.sh cargo test -p hydra-sandbox
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
image=localhost/hydra5-dev
podman image exists "$image" || podman build -t "$image" -f "$root/tools/dev/Containerfile" "$root"
exec podman run --rm --userns=keep-id --security-opt label=disable \
  --memory "${HYDRA_DEV_MEMORY:-20g}" --pids-limit 8192 \
  -v "$root:/src" -v hydra5-cargo-registry:/opt/cargo/registry:U -v hydra5-cargo-git:/opt/cargo/git:U \
  -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-14}" -e HOME=/tmp \
  "$image" "$@"
