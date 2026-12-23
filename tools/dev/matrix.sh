#!/usr/bin/env bash
# Runs the live tests in the VM: every route that starts an untrusted program.
# Each test has its own folder and process, and they run at the same time.
#
#   tools/dev/matrix.sh [archive|launch|emulators ...]
set -euo pipefail
cd "$(dirname "$0")/../.."
crates=("$@")
[ $# -gt 0 ] || crates=(archive launch emulators)
packages=()
for crate in "${crates[@]}"; do packages+=(-p "hydra-$crate"); done
# one cargo run for all, so nothing is built twice
built=$(tools/dev/run.sh bash -c '
  cargo build -q -p hydra-sandbox --features selftest --bin hydra-sandbox-canary &&
  cargo test "$@" --test live --no-run --message-format json 2>/dev/null' build "${packages[@]}" |
  jq -r 'select(.executable != null and .target.name == "live") | "\(.package_id) \(.executable)"')
files=(target/debug/hydra-sandbox-canary binaries/7zzs)
for crate in "${crates[@]}"; do
  program=$(sed -n "s#.*hydra-$crate[^ ]* /src/##p" <<< "$built" | tail -1)
  [ -n "$program" ] || { echo "cannot build the live test of hydra-$crate" >&2; exit 1; }
  cp "$program" "target/debug/live-$crate"
  files+=("target/debug/live-$crate")
done
HYDRA_VM_LIMIT=${HYDRA_VM_LIMIT:-100} tools/dev/vm.sh run '
export HYDRA_LIVE_TEST=1
chmod +x ./* 2>/dev/null
count=0
for suite in live-*; do
  for test in $("./$suite" --list 2>/dev/null | sed -n "s/: test$//p"); do
    while [ "$(jobs -rp | wc -l)" -ge 8 ]; do wait -n; done
    count=$((count + 1))
    dir=run-$suite-$test
    mkdir -p "$dir"
    cp "$suite" hydra-sandbox-canary 7zzs "$dir"
    ( cd "$dir"
      # short: a socket path has at most 108 bytes
      export HYDRA_USER_DATA=$HOME/.config/data-$count HYDRA_ELECTRON_USER_DATA=$HOME/.config/none
      mkdir -p "$HYDRA_USER_DATA"
      run=("./$suite" --exact "$test" --nocapture)
      if [ "$test" = nothing_runs_without_bwrap ]; then
        export HYDRA_LIVE_NO_BWRAP=1
        run=(unshare --map-root-user --mount bash -c "mount --bind /dev/null /usr/bin/bwrap && exec ./$suite --exact $test --nocapture")
      fi
      "${run[@]}" > log 2>&1
      echo $? > code ) &
  done
done
wait
failed=0
for dir in run-*; do
  if [ "$(cat "$dir/code")" = 0 ] && ! grep -q "^skipped" "$dir/log"; then
    echo "ok   ${dir#run-live-}"
  else
    failed=1
    echo "FAIL ${dir#run-live-}"
    tail -n 25 "$dir/log"
  fi
done
if [ -e ~/xdg-opened ]; then
  echo "FAIL the desktop opened: $(cat ~/xdg-opened)"
  failed=1
fi
exit $failed
' "${files[@]}"
