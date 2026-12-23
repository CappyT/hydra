#!/usr/bin/env bash
# Makes an Ed25519 key pair for signed updates. Writes the private key (PEM) to
# a new file and prints the public key as the updater reads it.
# Usage: tools/release/new-keys.sh <new file outside the repository>
set -euo pipefail
file=${1:?usage: new-keys.sh <new file outside the repository>}
root=$(cd "$(dirname "$0")/../.." && pwd -P)
dir=$(cd "$(dirname "$file")" && pwd -P)
case "$dir/" in "$root"/*) echo "the private key must not be in the repository" >&2; exit 1 ;; esac
umask 077
set -o noclobber
openssl genpkey -algorithm ed25519 > "$file"
echo "private key: $file"
echo "public key: $(python3 -I "$root/tools/release/manifest.py" public-key --key "$file")"
