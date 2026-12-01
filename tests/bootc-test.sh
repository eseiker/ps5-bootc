#!/bin/bash
# ps5-bootc-install install --filesystem btrfs on a loop disk: the runtime from
# ghcr.io, bootc install, the --label once done.
# Usage: sudo env PS5_BOOTC_INSTALL_RUNTIME=<ref> tests/bootc-test.sh <ps5-bootc-install> <image>
set -euo pipefail
BIN="$(realpath "$1")"
IMAGE="$2"
W="$(mktemp -d)"
LOOP=
cleanup() {
    set +e
    mountpoint -q "$W/m" && umount "$W/m"
    [ -n "$LOOP" ] && losetup -d "$LOOP"
    rm -rf "$W"
}
trap cleanup EXIT

truncate -s 40G "$W/disk.img"
printf 'label: gpt\ntype=linux, name=ps5root-m2\n' | sfdisk --quiet "$W/disk.img"
LOOP="$(losetup -P --show -f "$W/disk.img")"
udevadm settle 2>/dev/null || sleep 1

PS5_BOOTC_INSTALL_PART="${LOOP}p1" PS5_BOOTC_INSTALL_EFI=none "$BIN" install --filesystem btrfs --label ps5btrfs --yes "$IMAGE"
[ "$(blkid -o value -s TYPE "${LOOP}p1")" = btrfs ]
[ "$(blkid -o value -s LABEL "${LOOP}p1")" = ps5btrfs ]
mkdir "$W/m"
mount "${LOOP}p1" "$W/m"
entry="$(cat "$W"/m/boot/loader/entries/*.conf)"
echo "$entry"
grep -q '^options .*root=LABEL=ps5btrfs ' <<<"$entry"
grep -q '^options .*rootflags=compress=zstd:1' <<<"$entry"
[ -d "$W/m/boot/efi" ]
deploy="$(echo "$W"/m/ostree/deploy/*/deploy/*.0)"
ls "$deploy"/usr/lib/modules/*/vmlinuz "$deploy/usr/lib/ps5-boot/stage1.img"
getfattr -n security.selinux "$deploy/usr/bin/bash" | grep -q system_u
[ ! -e /run/ps5-install-runtime ]
echo "=== bootc install to btrfs ok ==="
