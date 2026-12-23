#!/bin/sh
# Checks packaging/linux/AppRun: the preload of Steam's overlay goes, other
# preloads and the arguments stay, and the Electron updater does not wait.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/my app/usr/bin"
cp "$here/../../packaging/linux/AppRun" "$dir/my app/AppRun"
cat > "$dir/my app/usr/bin/hydra" <<'SH'
#!/bin/sh
printf '%s|' "${LD_PRELOAD-unset}" "$@"
SH
chmod +x "$dir/my app/usr/bin/hydra"
check() { # preload, expected
  # the loader reports the libraries that do not exist on stderr
  got=$(LD_PRELOAD=$1 "$dir/my app/AppRun" --big-picture 'a b' 2>/dev/null)
  [ "$got" = "$2|--big-picture|a b|" ] || { echo "LD_PRELOAD='$1' gave '$got'" >&2; exit 1; }
}
check '/s/ubuntu12_32/gameoverlayrenderer.so:/s/ubuntu12_64/gameoverlayrenderer.so' unset
check ':/s/gameoverlayrenderer.so /x/libmangohud.so' /x/libmangohud.so
check '/x/a.so:/s/gameoverlayrenderer.so:/x/b.so' '/x/a.so /x/b.so'
got=$(unset LD_PRELOAD; "$dir/my app/AppRun")
[ "$got" = "unset|" ] || { echo "no LD_PRELOAD gave '$got'" >&2; exit 1; }
got=$(APPIMAGE_EXIT_AFTER_INSTALL=true "$dir/my app/AppRun")
[ -z "$got" ] || { echo "the Electron updater would wait for '$got'" >&2; exit 1; }
echo "AppRun: ok"
