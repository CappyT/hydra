#!/usr/bin/env bash
# Compares the exceptions from the lint on program starts with the reviewed list
# tools/lint/starts.txt, and rejects an exception for a whole lint group.
#   tools/lint/starts.sh            check
#   tools/lint/starts.sh --update   write the list, for a review in the diff
set -euo pipefail
cd "$(dirname "$0")/../.."
list=tools/lint/starts.txt

groups=$(grep -rnE '(allow|expect)\([^)]*(clippy::(all|style|restriction|disallowed_types)|\bwarnings\b)' \
  crates --include='*.rs' || true)
if [ -n "$groups" ]; then
  echo "an exception for a whole lint group can hide a start:" >&2
  echo "$groups" >&2
  exit 1
fi

# clippy reads settings only from the root here, and it does not see libc
if [ -n "$(find crates -name clippy.toml -o -name .clippy.toml)" ] ||
  grep -nE '^\[lints' crates/*/Cargo.toml; then
  echo "a crate must not have lint settings of its own" >&2
  exit 1
fi
if grep -rnE 'libc::(exec|posix_spawn|system\(|popen|fork\(|vfork)|SYS_(execve|clone|fork)' crates --include='*.rs'; then
  echo "a start through libc is not visible to the lint" >&2
  exit 1
fi

# "<file>  <function or type>" for each exception
found=$(grep -rl 'disallowed_methods' crates --include='*.rs' | grep -v '^crates/hydra-lint-samples/' | sort |
  while read -r file; do
    awk -v file="$file" '
      /disallowed_methods/ { waiting = 1 }
      waiting && match($0, /(fn|impl|mod) [A-Za-z_][A-Za-z0-9_]*/) {
        print file "  " substr($0, RSTART, RLENGTH); waiting = 0
      }' "$file"
  done)
if [ "${1:-}" = --update ]; then
  printf '%s\n' "$found" > "$list"
elif ! diff <(printf '%s\n' "$found") "$list"; then
  echo "the exceptions differ from $list: review them, then run $0 --update" >&2
  exit 1
fi
