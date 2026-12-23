#!/usr/bin/env bash
# Screenshots of the debug launcher in a container, without a display of the host
# and with a sample profile (sample-profile.json) in empty data folders.
#
#   tools/dev/screens.sh [options] ROUTE...
#     --big-picture     the Big Picture window
#     --locale LOCALE   language of the interface (default en)
#     --size WxH        window size (default 1600x1000, Big Picture 1920x1080)
#     --wait MS         time for a page to load before its shot (default 4000)
#     --out FOLDER      default .cache/screens
#     --empty           no sample profile
#     --no-build        use target/debug as it is
#     --script TEXT     commands of HYDRA_MAIN_SCRIPT or HYDRA_BP_SCRIPT in place of
#                       routes; the shots go to /out
#     --env NAME=VALUE  a variable for the launcher (repeatable)
#
#   tools/dev/screens.sh --locale it / /library '/game/steam/220?title=Half-Life+2'
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
image=localhost/hydra5-screens:2
mode=desktop locale=en size= wait=4000 out=$root/.cache/screens profile=sample build=1 script=
routes=() variables=()
while [ $# -gt 0 ]; do
  case $1 in
    --big-picture) mode=big-picture ;;
    --locale) locale=$2; shift ;;
    --size) size=$2; shift ;;
    --wait) wait=$2; shift ;;
    --out) out=$2; shift ;;
    --empty) profile=empty ;;
    --no-build) build= ;;
    --script) script=$2; shift ;;
    --env) variables+=(-e "$2"); shift ;;
    /*) routes+=("$1") ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
[ -n "$script" ] || [ ${#routes[@]} -gt 0 ] || { sed -n '2,18s/^# \{0,1\}//p' "$0"; exit 2; }
if [ $mode = desktop ]; then size=${size:-1600x1000}; else size=${size:-1920x1080}; fi
mkdir -p "$out"

if [ -z "$script" ]; then
  # the toast that names the missing tools is gone by then
  script="wait 14000"
  for route in "${routes[@]}"; do
    name=$(sed 's/^[^a-zA-Z0-9]*//; s/[^a-zA-Z0-9]\+/-/g; s/-$//' <<< "${route%%\?title=*}")
    script+="; nav $route; wait $wait; shot /out/$mode-$locale-${name:-home}.png"
  done
fi
script+="; quit"

[ -z "$build" ] || "$root/tools/dev/run.sh" \
  cargo build -q --locked -p hydra-gpui -p hydra-db --bin hydra --example sample_profile
podman image exists "$image" ||
  podman build -t "$image" -f "$root/tools/dev/Containerfile.screens" "$root/tools/dev"

fixed=(-e HYDRA_BP_ONSCREEN=1 -e HYDRA_TEST_MODE=1)
if [ $mode = desktop ]; then
  fixed+=(-e "HYDRA_MAIN_TEST=$size" -e "HYDRA_MAIN_SCRIPT=$script")
  flags=(--hidden)
else
  fixed+=(-e "HYDRA_BP_SIZE=$size" -e "HYDRA_BP_SCRIPT=$script" -e HYDRA_BP_FREEZE=1)
  flags=(--hidden --big-picture)
fi
exec podman run --rm --init --userns=keep-id --security-opt label=disable \
  --cpus "${HYDRA_DEV_CPUS:-10}" --memory "${HYDRA_DEV_MEMORY:-20g}" --pids-limit 8192 \
  -v "$root:/src:ro" -v "$out:/out" -e HOME=/tmp/home "${fixed[@]}" "${variables[@]}" \
  "$image" bash -c '
set -euo pipefail
size=$1 profile=$2; shift 2
export HYDRA_USER_DATA=/tmp/data HYDRA_ELECTRON_USER_DATA=/tmp/electron XDG_RUNTIME_DIR=/tmp/runtime
mkdir -p "$HOME" "$HYDRA_USER_DATA" "$HYDRA_ELECTRON_USER_DATA"
mkdir -m 700 -p "$XDG_RUNTIME_DIR"
if [ "$profile" = sample ]; then
  target/debug/examples/sample_profile "$HYDRA_USER_DATA" tools/dev/sample-profile.json
fi
timeout "${SCREENS_TIMEOUT:-900}" xvfb-run -a -s "-screen 0 ${size}x24" \
  target/debug/hydra "$@"
' screens "$size" "$profile" "${flags[@]}" --locale "$locale"
