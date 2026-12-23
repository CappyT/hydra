#!/bin/sh
# rclone for the unit tests: remotes are folders, exit codes as documented.
command=$1 path=$3
[ "$2" = -- ] || exit 2
case $path in offline*) echo "no network" >&2; exit 1 ;; esac
case $command in
lsjson)
  [ -d "$path" ] || { echo "directory not found" >&2; exit 3; }
  separator='['
  for file in "$path"/*; do
    [ -e "$file" ] || continue
    [ -d "$file" ] && is_dir=true || is_dir=false
    printf '%s{"Path":"%s","Name":"%s","Size":1,"IsDir":%s}' \
      "$separator" "${file##*/}" "${file##*/}" "$is_dir"
    separator=,
  done
  [ "$separator" = , ] || printf '['
  printf ']'
  ;;
cat)
  [ -e "${path%.json}.fail" ] && { echo "connection reset" >&2; exit 1; }
  [ -e "${path%.json}.gone" ] && exit 3
  [ -f "$path" ] || exit 3
  cat "$path"
  ;;
copyto)
  [ -f "$path" ] || exit 3
  mkdir -p "$(dirname "$4")" && cp "$path" "$4"
  ;;
deletefile)
  [ -f "$path" ] || exit 4
  rm "$path"
  ;;
lsd) [ -d "$path" ] || exit 3 ;;
*) exit 2 ;;
esac
