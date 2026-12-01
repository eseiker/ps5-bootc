#!/bin/bash
# ps5-bootc-install install on a loop disk, through the runtime from ghcr.io:
# ostree: btrfs on ostree. composefs (an image with systemd-boot): ext4 on
# composefs to an M.2 SSD's layout, whose entries go to init's ESP.
# Usage: sudo env PS5_BOOTC_INSTALL_RUNTIME=<ref> tests/bootc-test.sh <ps5-bootc-install> ostree|composefs <image>
set -euo pipefail
BIN="$(realpath "$1")"
BACKEND="$2"
IMAGE="$3"
W="$(mktemp -d)"
LOOP=
cleanup() {
    set +e
    mountpoint -q "$W/m" && umount "$W/m"
    [ -n "$LOOP" ] && losetup -d "$LOOP"
    rm -rf "$W"
}
trap cleanup EXIT

disk() {
    [ -n "$LOOP" ] && losetup -d "$LOOP"
    rm -f "$W/disk.img"
    truncate -s 40G "$W/disk.img"
    sfdisk --quiet "$W/disk.img" <<<"$1"
    LOOP="$(losetup -P --show -f "$W/disk.img")"
    udevadm settle 2>/dev/null || sleep 1
}

mkdir "$W/m"
if [ "$BACKEND" = ostree ]; then
    disk $'label: gpt\ntype=linux, name=ps5root-m2'
    PS5_BOOTC_INSTALL_PART="${LOOP}p1" PS5_BOOTC_INSTALL_EFI=none "$BIN" install --filesystem btrfs --label ps5btrfs --yes "$IMAGE"
    [ "$(blkid -o value -s TYPE "${LOOP}p1")" = btrfs ]
    [ "$(blkid -o value -s LABEL "${LOOP}p1")" = ps5btrfs ]
    mount "${LOOP}p1" "$W/m"
    entry="$(cat "$W"/m/boot/loader/entries/*.conf)"
    echo "$entry"
    grep -q '^options .*root=LABEL=ps5btrfs ' <<<"$entry"
    grep -q '^options .*rootflags=compress=zstd:1' <<<"$entry"
    [ -d "$W/m/boot/efi" ]
    deploy="$(echo "$W"/m/ostree/deploy/*/deploy/*.0)"
    ls "$deploy"/usr/lib/modules/*/vmlinuz "$deploy/usr/lib/ps5-boot/stage1.img"
    getfattr -n security.selinux "$deploy/usr/bin/bash" | grep -q system_u
    umount "$W/m"
    [ ! -e /run/ps5-install-runtime ]
    echo "=== bootc install to btrfs ok ==="
    exit 0
fi

# PS5 OS's first 32 MiB, then init's GPT at LBA 65537, which only the PS5
# kernel reads: addpart stands in for it, libblkid sees no partition table.
truncate -s 40G "$W/disk.img"
printf 'PS5 OS' | dd of="$W/disk.img" conv=notrunc status=none
LOOP="$(losetup -P --show -f "$W/disk.img")"
parts="$(PS5_BOOTC_INSTALL_DISK="$LOOP" "$BIN" init --yes)"
echo "$parts"
# udev re-reads the partitions of a disk a writer closed: before addpart.
udevadm settle 2>/dev/null || sleep 1
for n in 1 2; do
    read -r first last < <(sed -nE "s/.*partition $n: LBA ([0-9]+)\.\.([0-9]+) .*/\1 \2/p" <<<"$parts")
    addpart "$LOOP" "$n" "$first" "$((last - first + 1))"
done
udevadm settle 2>/dev/null || sleep 1
[ -z "$(blkid -p -o value -s PTTYPE "$LOOP")" ]
"$BIN" udev "$(basename "$LOOP")p2" | tee /dev/stderr | grep -qx 'ID_PART_ENTRY_TYPE=c12a7328-f81f-11d2-ba4b-00a0c93ec93b'
PS5_BOOTC_INSTALL_DISK="$LOOP" PS5_BOOTC_INSTALL_EFI=none "$BIN" install --backend composefs --label ps5cfs --yes "$IMAGE"
[ "$(blkid -o value -s TYPE "${LOOP}p1")" = ext4 ]
[ "$(blkid -o value -s LABEL "${LOOP}p1")" = ps5cfs ]
[ "$(blkid -o value -s TYPE "${LOOP}p2")" = vfat ]
dumpe2fs -h "${LOOP}p1" 2>/dev/null | grep -q '^Filesystem features:.* verity'
mount "${LOOP}p1" "$W/m"
ls "$W/m"
[ -d "$W/m/composefs" ] && [ -d "$W/m/state/deploy" ] && [ ! -e "$W/m/ostree/deploy" ]
umount "$W/m"
mount -o ro "${LOOP}p2" "$W/m"
find "$W/m" -type f | sort
entry="$(cat "$W"/m/loader/entries/*.conf)"
echo "$entry"
grep -q '^options .*root=LABEL=ps5cfs ' <<<"$entry"
grep -Eq '^options .*composefs(\.digest)?=' <<<"$entry"
ls "$W"/m/EFI/Linux/bootc_composefs-*/
umount "$W/m"
[ ! -e /run/ps5-install-runtime ]
echo "=== bootc install with the composefs backend ok ==="
