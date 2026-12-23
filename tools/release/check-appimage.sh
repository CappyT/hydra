#!/usr/bin/env bash
# Checks what a release holds before it is signed.
# Usage: tools/release/check-appimage.sh <AppImage> <its AppDir>
set -euo pipefail
# readelf translates its labels
export LC_ALL=C
appimage=${1:?usage: check-appimage.sh <AppImage> <AppDir>}
appdir=${2:?usage: check-appimage.sh <AppImage> <AppDir>}
root=$(cd "$(dirname "$0")/../.." && pwd -P)
bridge=$root/crates/hydra-torrent/bridge
fail() { echo "check-appimage: $1" >&2; exit 1; }

grep -qF 'gh-releases-zsync|CappyT|hydra|latest|hydralauncher-*.AppImage.zsync' \
  <<< "$(readelf -p .upd_info "$appimage")" || fail "no update information of the fork"
[ -s "$appimage.zsync" ] || fail "no zsync file"

# linuxdeploy rewrites the rpath, so the file differs but keeps its build id.
build_id() { readelf -n "$1" | sed -n 's/^ *Build ID: //p'; }
id=$(build_id "$bridge/build/x64-linux/lib/libhydra_torrent_bridge.so")
[ -n "$id" ] && [ "$(build_id "$appdir/usr/lib/libhydra_torrent_bridge.so")" = "$id" ] ||
  fail "the torrent library is not the one of this build"
for file in 7zzs umu/umu-run ludusavi/ludusavi; do
  cmp "$root/binaries/$file" "$appdir/usr/bin/${file#umu/}" || fail "$file is not the pinned file"
done
shipped=$(find "$appdir" -type f -exec sha256sum {} + | cut -d' ' -f1)
while IFS= read -r file; do
  hash=$(sha256sum "$file" | cut -d' ' -f1)
  if grep -qxF "$hash" <<< "$shipped"; then fail "holds $file"; fi
done < <(find "$bridge/prebuilt" -type f)

# what parses remote data in C is outside the launcher
for file in hydra-helper hydra-webview; do
  [ -x "$appdir/usr/bin/helper/$file" ] || fail "$file is missing"
done
needed=$(readelf -d "$appdir/usr/bin/hydra" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p')
if grep -E '^lib(av|sw|dav1d|webkit|javascriptcore)' <<< "$needed"; then
  fail "the launcher links a library that belongs in the sandbox"
fi
found=$(find "$appdir" \( -iname '*overlay_vulkan*' -o -iname '*legendary*' -o -iname '*wine-helper*' \
  -o -iname '*prerequisite-runner*' \) -print)
[ -z "$found" ] || fail "holds a feature that the fork turns off: $found"

grep -qaF 'https://github.com/CappyT/hydra/releases/latest/download' "$appdir/usr/bin/hydra" ||
  fail "the launcher has no feed of the fork"
if grep -qaF 'neo/releases' "$appdir/usr/bin/hydra"; then fail "the launcher holds upstream's release feed"; fi
echo "check-appimage: OK"
