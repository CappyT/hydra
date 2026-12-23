#!/usr/bin/env bash
# Runs a command in the build container: tools/dev/run.sh cargo test -p hydra-sandbox
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
# Raise the tag when the Containerfile changes: an existing image is not rebuilt.
image=localhost/hydra5-dev:3
podman image exists "$image" || podman build -t "$image" -f "$root/tools/dev/Containerfile" "$root"
exec podman run --rm --userns=keep-id --security-opt label=disable \
  --cpus "${HYDRA_DEV_CPUS:-10}" --memory "${HYDRA_DEV_MEMORY:-20g}" --pids-limit 8192 \
  -v "$root:/src" -v hydra5-cargo-registry:/opt/cargo/registry:U -v hydra5-cargo-git:/opt/cargo/git:U \
  -v hydra5-native-cache:/opt/native-cache:U -e HYDRA_NATIVE_CACHE=/opt/native-cache \
  -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}" -e HOME=/tmp -e HYDRA_USER_DATA=/tmp/state \
  "$image" "$@"
