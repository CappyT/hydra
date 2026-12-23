#!/usr/bin/env bash
# Runs the live tests in the VM: every route that starts an untrusted program.
# Each test has its own folder and process, and they run at the same time.
#
#   tools/dev/matrix.sh [--run-only|--build-only] [archive|launch|emulators|media|downloads|local-save|torrent ...]
#
# Several suites run in one VM each, at the same time. --run-only takes the
# programs of the last build, for a run beside another cargo process: two cargo
# processes in one target folder wait for each other.
set -euo pipefail
cd "$(dirname "$0")/../.."
run_only= build_only=
case ${1:-} in
  --run-only) run_only=1; shift ;;
  --build-only) build_only=1; shift ;;
esac
crates=("$@")
[ $# -gt 0 ] || crates=(archive launch emulators media downloads local-save torrent)
if [ -z "$run_only" ]; then
packages=(-p hydra-sandbox)
for crate in "${crates[@]}"; do packages+=(-p "hydra-$crate"); done
# one cargo run for all, so nothing is built twice
built=$(tools/dev/run.sh bash -c '
  cargo build -q -p hydra-sandbox --features selftest --bin hydra-sandbox-canary &&
  cargo build -q -p hydra-helper -p hydra-webview && rm -rf target/debug/helper-lib && mkdir target/debug/helper-lib &&
  ldd target/debug/hydra-helper | sed -nE "s/.*=> (.*(hydra-ffmpeg|dav1d).*) \(.*/\1/p" | xargs cp -Lt target/debug/helper-lib &&
  cargo test "$@" --features hydra-sandbox/selftest --test live --no-run --message-format json 2>/dev/null' build "${packages[@]}" |
  jq -r 'select(.executable != null and .target.name == "live") | "\(.package_id) \(.executable)"')
rm -rf target/debug/live-lib && cp -r target/debug/helper-lib target/debug/live-lib
for crate in "${crates[@]}"; do
  program=$(sed -n "s#.*hydra-$crate[^ ]* /src/##p" <<< "$built" | tail -1)
  [ -n "$program" ] || { echo "cannot build the live test of hydra-$crate" >&2; exit 1; }
  cp "$program" "target/debug/live-$crate"
done
fi
[ -z "$build_only" ] || exit 0

if [ ${#crates[@]} -gt 1 ]; then
  logs=$(mktemp -d target/matrix.XXXXXX)
  trap 'rm -rf "$logs"' EXIT
  failed=0
  pids=()
  for crate in "${crates[@]}"; do
    "$0" --run-only "$crate" > "$logs/$crate" 2>&1 &
    pids+=($!)
    # at most two VMs: each has 4 CPUs and 4 GiB
    [ ${#pids[@]} -lt 2 ] || { wait "${pids[0]}" || failed=1; pids=("${pids[@]:1}"); }
  done
  for pid in "${pids[@]}"; do wait "$pid" || failed=1; done
  cat "$logs"/*
  exit $failed
fi
files=(target/debug/hydra-sandbox-canary binaries/7zzs binaries/ludusavi/ludusavi target/debug/hydra-helper target/debug/hydra-webview
  target/debug/live-lib crates/hydra-media/tests/data "target/debug/live-${crates[0]}")
bridge=crates/hydra-torrent/bridge/build/x64-linux
[ "${crates[0]}" != torrent ] || files+=("$bridge/lib/libhydra_torrent_bridge.so" "$bridge/torrent_bridge_test")
HYDRA_VM_LIMIT=${HYDRA_VM_LIMIT:-100} tools/dev/vm.sh run '
export HYDRA_LIVE_TEST=1
# a display for the web page
if [ -f live-downloads ]; then Xvfb :5 -screen 0 800x600x24 > /dev/null 2>&1 & export DISPLAY=:5; fi
chmod +x ./* 2>/dev/null
count=0
for suite in live-archive live-launch live-emulators live-media live-downloads live-local-save live-torrent; do
  [ -f "$suite" ] || continue
  for test in $("./$suite" --list 2>/dev/null | sed -n "s/: test$//p"); do
    while [ "$(jobs -rp | wc -l)" -ge 9 ]; do wait -n; done
    count=$((count + 1))
    dir=run-$suite-$test
    mkdir -p "$dir"
    cp "$suite" hydra-sandbox-canary 7zzs ludusavi hydra-helper hydra-webview data/* "$dir"
    cp -r live-lib "$dir/lib"
    ( cd "$dir"
      # short: a socket path has at most 108 bytes
      export HYDRA_USER_DATA=$HOME/.config/data-$count HYDRA_ELECTRON_USER_DATA=$HOME/.config/none
      mkdir -p "$HYDRA_USER_DATA"
      run=("./$suite" --exact "$test" --nocapture)
      if [ "$test" = nothing_runs_without_bwrap ]; then
        export HYDRA_LIVE_NO_BWRAP=1
        run=(unshare --map-root-user --mount bash -c "mount --bind /dev/null /usr/bin/bwrap && exec ./$suite --exact $test --nocapture")
      fi
      if [ "$suite" = live-torrent ]; then
        # without a network: the engine knows public trackers
        export HYDRA_TORRENT_PEER=$OLDPWD/torrent_bridge_test LD_LIBRARY_PATH=$OLDPWD
        run=(unshare --map-root-user --net bash -c "ip link set lo up && exec ./$suite --exact $test --nocapture")
      fi
      # a test that hangs fails with its name, before the VM ends
      timeout -k 2 40 "${run[@]}" > log 2>&1
      code=$?
      if [ $code = 0 ] && ! grep -q "^skipped" log; then
        echo "ok   ${dir#run-live-}"
        grep "^measure:" log
      else
        touch failed
        { echo "FAIL ${dir#run-live-} (exit $code)"; tail -n 25 log; } > shown
        cat shown
      fi ) &
  done
done
[ ! -f live-downloads ] || { while [ "$(jobs -rp | wc -l)" -gt 1 ]; do wait -n; done; kill %1; }
wait
failed=0
! ls run-*/failed > /dev/null 2>&1 || failed=1
if [ -e ~/xdg-opened ]; then
  echo "FAIL the desktop opened: $(cat ~/xdg-opened)"
  failed=1
fi
exit $failed
' "${files[@]}"
