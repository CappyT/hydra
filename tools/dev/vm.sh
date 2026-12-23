#!/usr/bin/env bash
# Runs live sandbox tests in a throwaway Fedora VM, never on the host. The tests
# start sandboxes with defects on purpose, and on a real network these can
# disturb the machine.
#
#   tools/dev/vm.sh prepare [fedora-cloud.qcow2]   once: installs the host tools.
#                                                  Downloads the image if not given
#   tools/dev/vm.sh run <command> [file...]        copies the files to the VM and
#                                                  runs the command beside them
#
# QEMU runs as the user, without libvirt, bridge or open port. The guest has two
# interfaces on one segment, as a PC with two cables to one switch. Each run
# starts from the prepared disk and discards its changes.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
dir=$root/target/vm
disk=$dir/prepared.qcow2
# from the checksum file that the key of Fedora 45 signs
image_name=Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2
image_sha256=50bdc5e70f6a24f540932d15411c1c6ae9fcfa40fb990d876d83c5cc823b2ad0
mkdir -p "$dir"
work=$(mktemp -d "$dir/run.XXXXXX")
trap 'rm -rf "$work"' EXIT

boot() { # <disk> <seconds> <extra qemu arguments...>
  local image=$1 limit=$2
  shift 2
  timeout --foreground "$limit" qemu-system-x86_64 \
    -name hydra5-test -machine q35,accel=kvm -cpu host -smp 4 -m 4096 \
    -display none -monitor none -no-reboot -nodefaults \
    -drive "file=$image,if=virtio,format=qcow2" \
    -netdev user,id=net -netdev hubport,id=hub0,hubid=0,netdev=net \
    -netdev hubport,id=hub1,hubid=0 -device virtio-net-pci,netdev=hub1,mac=52:54:00:00:00:01 \
    -netdev hubport,id=hub2,hubid=0 -device virtio-net-pci,netdev=hub2,mac=52:54:00:00:00:02 \
    -device virtio-rng-pci \
    -serial "file:$work/console" -serial "file:$work/output" "$@" </dev/null
}

case ${1:-} in
  prepare)
    if [ $# -gt 1 ]; then
      base=$(realpath "$2")
    else
      base=$dir/$image_name
      if ! sha256sum --check --status <<< "$image_sha256  $base" 2>/dev/null; then
        # an old release moves to the archive
        for site in https://download.fedoraproject.org/pub/fedora https://archives.fedoraproject.org/pub/archive/fedora; do
          curl -fL --proto '=https' --proto-redir '=https' -sS -o "$base" \
            "$site/linux/releases/45/Cloud/x86_64/images/$image_name" && break
        done
        sha256sum --check <<< "$image_sha256  $base"
      fi
    fi
    cat > "$work/meta-data" <<< 'instance-id: hydra5-test'
    cat > "$work/user-data" <<'CONFIG'
#cloud-config
users:
  - name: tester
    uid: 1000
    lock_passwd: true
packages: [bubblewrap, passt, nftables, iproute, util-linux, pipewire-pulseaudio, wireplumber, pulseaudio-utils, webkit2gtk4.1, xorg-x11-server-Xvfb, mesa-vulkan-drivers, libxkbcommon-x11, alsa-lib, gtk3, dejavu-sans-fonts]
write_files:
  # Stand-ins for programs that a route starts by name: they run the canary of
  # the working folder. xdg-open only records its call.
  - path: /usr/bin/wine
    permissions: "0755"
    content: |
      #!/bin/bash
      [ -x ./canary ] && exec ./canary wine "$@"
      exit 127
  - path: /usr/bin/winetricks
    permissions: "0755"
    content: |
      #!/bin/bash
      exec ./canary winetricks "$@"
  - path: /usr/bin/xdg-open
    permissions: "0755"
    content: |
      #!/bin/bash
      echo "$@" >> /home/tester/xdg-opened
  - path: /usr/local/sbin/hydra-job
    permissions: "0755"
    content: |
      #!/bin/bash
      mkdir -p /mnt/job /home/tester/job
      mount -o ro /dev/disk/by-label/HYDRAJOB /mnt/job || exit 0
      cp -r /mnt/job/. /home/tester/job && chown -R tester: /home/tester && chmod -R u+rwx /home/tester/job
      for _ in $(seq 50); do [ -S /run/user/1000/pipewire-0 ] && break; sleep 0.2; done
      cd /home/tester/job
      runuser -u tester -- env HOME=/home/tester XDG_RUNTIME_DIR=/run/user/1000 LC_ALL=C.UTF-8 \
        bash ./job.sh > /dev/ttyS1 2>&1
      echo "vm-exit $?" > /dev/ttyS1
      systemctl poweroff
  - path: /etc/systemd/system/hydra-job.service
    content: |
      [Unit]
      After=network-online.target user@1000.service
      Wants=network-online.target
      [Service]
      Type=oneshot
      ExecStart=/usr/local/sbin/hydra-job
      [Install]
      WantedBy=multi-user.target
runcmd:
  - loginctl enable-linger tester
  - systemctl --global enable pipewire.socket pipewire-pulse.socket wireplumber.service
  - systemctl enable hydra-job.service
  - touch /etc/cloud/cloud-init.disabled
  - rpm -q bubblewrap passt nftables pipewire-pulseaudio wireplumber > /dev/ttyS1 2>&1 && echo prepared > /dev/ttyS1
power_state: {mode: poweroff}
CONFIG
    xorriso -as mkisofs -quiet -V cidata -J -r -o "$work/seed.iso" "$work/user-data" "$work/meta-data"
    qemu-img create -q -f qcow2 -F qcow2 -b "$base" "$work/new.qcow2" 12G
    boot "$work/new.qcow2" 600 -drive "file=$work/seed.iso,if=virtio,format=raw,readonly=on"
    cat "$work/output"
    grep -q '^prepared' "$work/output" || { tail -40 "$work/console" >&2; exit 1; }
    mv "$work/new.qcow2" "$disk"
    ;;
  run)
    [ -f "$disk" ] || { echo "run 'tools/dev/vm.sh prepare' first" >&2; exit 1; }
    mkdir "$work/job"
    printf '%s\n' "$2" > "$work/job/job.sh"
    shift 2
    [ $# -eq 0 ] || cp -r "$@" "$work/job/"
    xorriso -as mkisofs -quiet -V HYDRAJOB -r -o "$work/job.iso" "$work/job"
    boot "$disk" "${HYDRA_VM_LIMIT:-90}" -snapshot \
      -drive "file=$work/job.iso,if=virtio,format=raw,readonly=on" || true
    sed 's/\r$//' "$work/output"
    code=$(sed -n 's/^vm-exit \([0-9]*\).*/\1/p' "$work/output" | tail -1)
    [ -n "$code" ] || { echo "the VM ended without a result" >&2; tail -20 "$work/console" >&2; exit 124; }
    exit "$code"
    ;;
  *)
    sed -n '2,15p' "$0"
    exit 2
    ;;
esac
