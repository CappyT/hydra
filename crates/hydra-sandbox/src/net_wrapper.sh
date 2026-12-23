set -u
# No pathname expansion: the egress rule lines are split into words below.
set -f
_pasta="${HYDRA_PASTA_BIN:-/usr/bin/pasta}"
_ph=""
_pasta_pid=""

# Never execute a payload after a setup failure.
_cleanup() {
  [ -n "$_pasta_pid" ] && kill "$_pasta_pid" 2>/dev/null
  [ -n "$_ph" ] && kill "$_ph" 2>/dev/null
  :
}
_fail_closed() {
  echo "$1" >&2
  exit 125
}
trap _cleanup EXIT
trap 'exit 125' HUP INT TERM

# A /proc namespace entry exists before unshare finishes. Compare identities.
_host_netns=$(/usr/bin/readlink /proc/self/ns/net) || _fail_closed "cannot inspect host netns"
/usr/bin/unshare --net -- /usr/bin/sleep infinity 2>&5 4>&- 5>&- &
_ph=$!
_netns="/proc/${_ph}/ns/net"

_ready=0
for ((i = 0; i < 50; i++)); do
  kill -0 "$_ph" 2>/dev/null || break
  _identity=$(/usr/bin/readlink "$_netns" 2>/dev/null) || _identity=""
  if [ -n "$_identity" ] && [ "$_identity" != "$_host_netns" ]; then
    _ready=1
    break
  fi
  /usr/bin/sleep 0.1
done
[ "$_ready" = 1 ] || _fail_closed "unshare --net did not create an isolated namespace"

# pasta services that netns in attach mode, in the foreground so that the pid is
# the real one. Port forwarding is off both ways and the gateway remap is
# disabled, so no loopback service of the host is reachable.
"$_pasta" --config-net --quiet -f -t none -u none -T none -U none --no-map-gw \
  ${HYDRA_PASTA_DNS_FORWARD:+--dns-forward "$HYDRA_PASTA_DNS_FORWARD"} \
  ${HYDRA_PASTA_DNS_HOST:+--dns-host "$HYDRA_PASTA_DNS_HOST"} \
  --netns "$_netns" 2>&5 4>&- 5>&- &
_pasta_pid=$!

# Require a configured non-loopback interface, not merely a live helper.
_ready=0
for ((i = 0; i < 50; i++)); do
  kill -0 "$_pasta_pid" 2>/dev/null || break
  kill -0 "$_ph" 2>/dev/null || break
  if /usr/bin/nsenter --net="$_netns" -- /usr/bin/cat /proc/net/dev 2>/dev/null \
      | /usr/bin/grep -qvE '^(Inter-|[[:space:]]*face|[[:space:]]*lo:)'; then
    _ready=1
    break
  fi
  /usr/bin/sleep 0.1
done
[ "$_ready" = 1 ] || _fail_closed "pasta failed to configure the isolated network"
kill -0 "$_pasta_pid" 2>/dev/null || _fail_closed "pasta exited during setup"

# The interface exists before its route, and a program that starts between the
# two has no network. The policy below does not depend on the route, so a route
# that never comes is no reason to refuse.
_default_route='^[^[:space:]]+[[:space:]]+00000000[[:space:]]+([^[:space:]]+[[:space:]]+){5}00000000[[:space:]]'
_routes=/proc/net/route
if ! /usr/bin/grep -qE "$_default_route" "$_routes"; then
  # an IPv6-only host; the kernel has a default entry on lo that is no route
  _default_route='^0{32} 00 0{32} 00 .*[[:space:]]([^l[:space:]]|l[^o[:space:]]|lo[^[:space:]])[^[:space:]]*[[:space:]]*$'
  _routes=/proc/net/ipv6_route
fi
if /usr/bin/grep -qE "$_default_route" "$_routes" 2>/dev/null; then
  for ((i = 0; i < 100; i++)); do
    kill -0 "$_pasta_pid" 2>/dev/null || _fail_closed "pasta exited during setup"
    /usr/bin/nsenter --net="$_netns" -- /usr/bin/cat "$_routes" 2>/dev/null \
      | /usr/bin/grep -qE "$_default_route" && break
    /usr/bin/sleep 0.05
  done
fi

# With a control socket (fd 4) the launcher loads the nft ruleset from outside:
# seccomp denies NETLINK_NETFILTER in here. A planned nft policy has no fallback
# to ip rules, because a socket bound to an interface bypasses them.
_request_nft_load() {
  local _identity _reply=""
  _identity=$(/usr/bin/readlink "$_netns") || return 1
  [ -n "$_identity" ] && [ "$_identity" != "$_host_netns" ] || return 1
  printf 'netns %s\n' "$_identity" >&4 || return 1
  read -r -t 20 -u 4 _reply || return 1
  [ "$_reply" = nft-ok ]
}
_apply_egress() {
  if [ -n "${HYDRA_EGRESS_CONTROL_FD:-}" ]; then
    [ "$HYDRA_EGRESS_CONTROL_FD" = 4 ] || return 1
    _request_nft_load
    return
  fi
  [ -n "${HYDRA_EGRESS_IP_BIN:-}" ] && [ -n "${HYDRA_EGRESS_IP_RULES:-}" ] || return 1
  while IFS= read -r _rule; do
    [ -n "$_rule" ] || continue
    /usr/bin/nsenter --net="$_netns" -- "$HYDRA_EGRESS_IP_BIN" $_rule || return 1
  done <<< "$HYDRA_EGRESS_IP_RULES"
}
[ "${HYDRA_EGRESS:-}" = 1 ] || _fail_closed "no egress policy was planned"
_apply_egress || _fail_closed "cannot apply the egress policy"
# Neither the game nor a helper inherits the control socket.
exec 4>&-
# The game does not need the setup variables; they list the host addresses.
unset HYDRA_PASTA_BIN HYDRA_PASTA_DNS_FORWARD HYDRA_PASTA_DNS_HOST HYDRA_EGRESS \
  HYDRA_EGRESS_CONTROL_FD HYDRA_EGRESS_IP_BIN HYDRA_EGRESS_IP_RULES

# Enter the netns, then drop every capability before the game: the nested bwrap
# of gamescope and pressure-vessel needs CapEff=CapPrm=0.
/usr/bin/nsenter --net="$_netns" -- \
  /usr/bin/setpriv --inh-caps=-all --ambient-caps=-all --no-new-privs -- "$@"
_rc=$?

kill "$_ph" 2>/dev/null
exit "$_rc"
