[ -e /proc/self/fd/0 ] || { echo 'the sandbox has no /proc' >&2; exit 1; }
for fd in /proc/self/fd/*; do
  case ${fd##*/} in
    0 | 1 | 2 | 5) ;;
    # the glob saw its own descriptor, which is closed now
    *) [ ! -e "$fd" ] || { echo "descriptor ${fd##*/} is open in the sandbox" >&2; exit 1; } ;;
  esac
done
printf 'ready\n' >&2; exec 2>&5 5>&-; exec -- "$@"
