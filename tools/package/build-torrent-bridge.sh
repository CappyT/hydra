#!/usr/bin/env bash
# Builds the libtorrent bridge of hydra-torrent for Linux from source, at the
# vcpkg baseline that bridge/vcpkg.json pins. The result is
# crates/hydra-torrent/bridge/build/x64-linux: hydra-torrent's build script
# links it and package-linux.sh ships it. The steps are those of upstream's
# bridge/prebuilt.ps1, which needs PowerShell and writes to bridge/prebuilt.
#
# A second run does nothing until an input changes. vcpkg and its compiled
# packages stay in HYDRA_NATIVE_CACHE (default: ~/.cache/hydra).
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
bridge=$root/crates/hydra-torrent/bridge
triplet=x64-linux
out=$bridge/build/$triplet
cache=${HYDRA_NATIVE_CACHE:-$HOME/.cache/hydra}
[ "$(uname -sm)" = "Linux x86_64" ] || { echo "this script builds on linux x86_64 only" >&2; exit 1; }
for tool in git cmake ctest c++ ninja pkg-config python3 curl zip unzip tar flock; do
  command -v "$tool" >/dev/null || { echo "$tool is missing" >&2; exit 1; }
done

inputs=$(cd "$root" && { c++ --version; sha256sum tools/package/build-torrent-bridge.sh \
  crates/hydra-torrent/bridge/{bridge.cpp,bridge.h,bridge_test.cpp,CMakeLists.txt,vcpkg.json}; } | sha256sum | cut -d' ' -f1)
if [ -f "$out/lib/libhydra_torrent_bridge.so" ] && [ "$(cat "$out/inputs.sha256" 2>/dev/null)" = "$inputs" ]; then
  echo "torrent bridge: up to date"
  exit 0
fi

baseline=$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["builtin-baseline"])' "$bridge/vcpkg.json")
[[ $baseline =~ ^[0-9a-f]{40}$ ]] || { echo "vcpkg.json has no commit as baseline" >&2; exit 1; }
vcpkg=$cache/vcpkg-${baseline:0:8}
mkdir -p "$cache/archives" "$vcpkg"
# Worktrees share the cache, and vcpkg builds inside its own folder.
exec 9>"$cache/lock"
flock 9
export VCPKG_ROOT=$vcpkg VCPKG_DEFAULT_BINARY_CACHE=$cache/archives VCPKG_DISABLE_METRICS=1
if [ "$(git -C "$vcpkg" rev-parse --verify --quiet HEAD || true)" != "$baseline" ] || [ ! -d "$vcpkg/.git" ]; then
  git init --quiet "$vcpkg"
  git -C "$vcpkg" fetch --quiet --depth=1 https://github.com/microsoft/vcpkg.git "$baseline"
  git -C "$vcpkg" checkout --quiet --detach "$baseline"
fi
# bootstrap checks the vcpkg program against the hash in the pinned commit
[ -x "$vcpkg/vcpkg" ] || "$vcpkg/bootstrap-vcpkg.sh" -disableMetrics

work=$bridge/build/work
rm -rf "$work" "$out"
cmake -G Ninja -S "$bridge" -B "$work" \
  -DCMAKE_TOOLCHAIN_FILE="$vcpkg/scripts/buildsystems/vcpkg.cmake" \
  -DVCPKG_INSTALLED_DIR="$work/installed" -DVCPKG_TARGET_TRIPLET=$triplet \
  -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$out"
cmake --build "$work" --parallel
ctest --test-dir "$work" --output-on-failure
cmake --install "$work" --strip
cp "$work/torrent_bridge_test" "$out/"

# One section per license text, with the ports that share it.
python3 -I - "$work/installed/$triplet/share" "$triplet" > "$out/THIRD_PARTY_NOTICES.txt" <<'PY'
import pathlib, sys

ports = {}
for path in sorted(pathlib.Path(sys.argv[1]).glob("*/copyright")):
    if not path.parent.name.startswith("vcpkg-"):
        text = path.read_text(encoding="utf-8", errors="replace").strip()
        ports.setdefault(text, []).append(path.parent.name)
rule = "=" * 72
print(f"Third-party notices for the libtorrent bridge ({sys.argv[2]}).")
for text, names in ports.items():
    print(f"\n{rule}\n{', '.join(names)}\n{rule}\n\n{text}")
PY
echo "$inputs" > "$out/inputs.sha256"
rm -rf "$work"
echo "torrent bridge: built in $out"
