#!/usr/bin/env bash
# Writes latest-linux.yml and its signature latest-linux.yml.sig beside an
# AppImage. The private key (PEM) comes from HYDRA_UPDATE_PRIVATE_KEY and must
# belong to a public key in the env file, else no launcher accepts the release.
# Usage: tools/release/sign-release.sh <AppImage> <version> [env file]
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
appimage=${1:?usage: sign-release.sh <AppImage> <version> [env file]}
version=${2:?usage: sign-release.sh <AppImage> <version> [env file]}
env_file=${3:-$root/.env}
: "${HYDRA_UPDATE_PRIVATE_KEY:?is not set}"
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "$version is not a full release version" >&2; exit 1; }

umask 077
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf '%s\n' "$HYDRA_UPDATE_PRIVATE_KEY" > "$work/key.pem"
unset HYDRA_UPDATE_PRIVATE_KEY
public=$(python3 -I "$root/tools/release/manifest.py" public-key --key "$work/key.pem")
grep -qxF -e "HYDRA_UPDATE_PUBLIC_KEY=$public" -e "HYDRA_UPDATE_SPARE_PUBLIC_KEY=$public" "$env_file" || {
  echo "the private key belongs to no public key in $env_file" >&2
  exit 1
}

name=$(basename "$appimage")
manifest=$(dirname "$appimage")/latest-linux.yml
sha512=$(openssl dgst -sha512 -binary "$appimage" | base64 -w0)
# path and sha512 at the top level are for the updater of the Electron app.
cat > "$manifest" <<YAML
version: $version
files:
  - url: $name
    sha512: $sha512
    size: $(stat -c %s "$appimage")
path: $name
sha512: $sha512
releaseDate: '$(date -u +%Y-%m-%dT%H:%M:%S.000Z)'
YAML
python3 -I "$root/tools/release/manifest.py" sign "$manifest" --key "$work/key.pem"
chmod 644 "$manifest" "$manifest.sig"
