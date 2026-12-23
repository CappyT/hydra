#!/usr/bin/env bash
# Downloads the third-party programs that Hydra ships, from their official
# releases, into binaries/. The archive and the installed file are both checked
# against the hashes below. A mismatch stops the script.
set -euo pipefail
root=${HYDRA_BINARIES_DIR:-$(cd "$(dirname "$0")/.." && pwd -P)/binaries}
[ "$(uname -sm)" = "Linux x86_64" ] || { echo "only linux x86_64 has pinned files" >&2; exit 1; }

matches() { [ -f "$1" ] && printf '%s  %s\n' "$2" "$1" | sha256sum --check --status; }

# fetch <installed file> <its sha256> <url> <archive sha256> <member>
fetch() {
  local target=$root/$1 installed=$2 url=$3 archive=$4 member=$5 work
  if matches "$target" "$installed"; then
    echo "$1: verified"
    return
  fi
  work=$(mktemp -d "$root/.fetch.XXXXXX")
  # shellcheck disable=SC2064
  trap "rm -rf '$work'" EXIT
  curl -fsSL --proto '=https' --proto-redir '=https' -o "$work/archive" "$url"
  matches "$work/archive" "$archive" || { echo "$1: the archive has the wrong sha256" >&2; exit 1; }
  tar -xf "$work/archive" -C "$work" "$member"
  matches "$work/$member" "$installed" || { echo "$1: the file has the wrong sha256" >&2; exit 1; }
  mkdir -p "$(dirname "$target")"
  install -m 0755 "$work/$member" "$target"
  rm -rf "$work"
  trap - EXIT
  echo "$1: installed"
}

mkdir -p "$root"
fetch umu/umu-run d0005a58602041229cc467dab03dc0c0b9e8cce09a8145b16b7683244cf17804 \
  https://github.com/Open-Wine-Components/umu-launcher/releases/download/1.4.4/umu-launcher-1.4.4-zipapp.tar \
  eb590691841f7fad3fc3ad8fd5db4ccb87849fe7948e62b28ece7a4ee48cc851 umu/umu-run
fetch ludusavi/ludusavi 875607ed064a41bc3bd4c1be75f6d1b3724fbf39c2b0b3cac079857c24a723b0 \
  https://github.com/mtkennerly/ludusavi/releases/download/v0.29.0/ludusavi-v0.29.0-linux.tar.gz \
  f113843929d50a0c26cb2bb09eef83f9b66b0d9a6675331d667cf28e988258c3 ludusavi
fetch 7zzs 20df89e993594c1bb7686f125dabe1acc56c109fb1d9b40435ea5fcbc1ca3453 \
  https://github.com/ip7z/7zip/releases/download/26.02/7z2602-linux-x64.tar.xz \
  41aaba7b1235304ab5aa0624530c67ae829496cd29e875925271efdccc28c03e 7zzs
