#!/usr/bin/env bash
# Builds one integration test and copies its program to target/debug/<name>, for
# the VM: tools/dev/test-binary.sh <crate> <test> <name>
set -euo pipefail
cd "$(dirname "$0")/../.."
found=$(tools/dev/run.sh cargo test -p "$1" --test "$2" --no-run --message-format json 2>/dev/null |
  jq -r --arg name "$2" 'select(.executable != null and .target.name == $name) | .executable' | tail -1)
[ -n "$found" ] || { echo "cannot build $1 $2" >&2; exit 1; }
cp "${found#/src/}" "target/debug/$3"
