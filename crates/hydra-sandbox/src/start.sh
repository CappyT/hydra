printf 'ready\n' >&2; exec 2>&5 5>&-; exec -- "$@"
