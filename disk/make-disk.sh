#!/bin/bash
# Usage: sudo disk/make-disk.sh <image> <out.img> [size-MB]
#   p1 ext4 ps5root  bootc root
#   p2 vfat ps5boot  bzImage, initrd.img (stage-1), cmdline.txt, vram.txt,
#                    install.img (for the payload)
# Without a size: content + MARGIN_MB; ps5-grow-root grows it on first boot.
# Env: TARGET_IMGREF, BOOT_MB, MARGIN_MB, WORK_MB, PODMAN, INSTALLER (a
# native bootc image where the host cannot run <image>'s bootc).
set -euo pipefail

IMAGE="$1"
OUT="$2"
SIZE_MB="${3:-}"
BOOT_MB="${BOOT_MB:-500}"
MARGIN_MB="${MARGIN_MB:-2048}"
WORK_MB="${WORK_MB:-100000}"
TARGET_IMGREF="${TARGET_IMGREF:-$IMAGE}"
PODMAN="${PODMAN:-podman}"
INSTALLER="${INSTALLER:-}"
HERE="$(cd "$(dirname "$0")" && pwd)"

[ "$(id -u)" -eq 0 ] || { echo "run as root" >&2; exit 1; }

LOOP=
MNT="$(mktemp -d)"
IMG_MNT=
cleanup() {
    set +e
    mountpoint -q "$MNT/boot-fat" && umount "$MNT/boot-fat"
    mountpoint -q "$MNT/root" && umount "$MNT/root"
    [ -n "$IMG_MNT" ] && "$PODMAN" image unmount "$IMAGE" >/dev/null
    [ -n "$LOOP" ] && losetup -d "$LOOP"
    rm -rf "$MNT"
}
trap cleanup EXIT

echo "=== partition $OUT (${SIZE_MB:-fit to content, from $WORK_MB} MiB) ==="
rm -f "$OUT"
truncate -s "${SIZE_MB:-$WORK_MB}M" "$OUT"
# p1 first so it gets number 1.
sfdisk --quiet "$OUT" <<EOF
label: gpt
start=$((BOOT_MB * 2048)), type=linux, name=ps5root
start=2048, size=$(((BOOT_MB - 1) * 2048)), type=uefi, name=ps5boot
EOF

LOOP="$(losetup -P --show -f "$OUT")"
udevadm settle 2>/dev/null || sleep 1
mkfs.ext4 -q -L ps5root -m 1 "${LOOP}p1"
mkfs.vfat -F 32 -n boot "${LOOP}p2" >/dev/null

echo "=== bootc install $IMAGE ==="
mkdir -p "$MNT/root" "$MNT/boot-fat"
mount "${LOOP}p1" "$MNT/root"
source_args=()
if [ -n "$INSTALLER" ]; then
    source_args=(--source-imgref "containers-storage:$IMAGE")
fi
"$PODMAN" run --rm --privileged --pid=host \
    --security-opt label=type:unconfined_t \
    -v /var/lib/containers:/var/lib/containers \
    -v /dev:/dev \
    -v "$MNT/root:/target" \
    "${INSTALLER:-$IMAGE}" \
    bootc install to-filesystem \
        "${source_args[@]}" \
        --bootloader=none \
        --root-mount-spec=LABEL=ps5root \
        --target-imgref "$TARGET_IMGREF" \
        --skip-fetch-check \
        /target
ls "$MNT/root/boot/loader/entries/"
# boot-efi.mount's mount point: /boot is read-only once booted.
mount -o remount,rw "$MNT/root"
mkdir "$MNT/root/boot/efi"

echo "=== PS5 boot partition ==="
IMG_MNT="$("$PODMAN" image mount "$IMAGE")"
mount "${LOOP}p2" "$MNT/boot-fat"
cp "$IMG_MNT"/usr/lib/modules/*/vmlinuz "$MNT/boot-fat/bzImage"
cp "$IMG_MNT/usr/lib/ps5-boot/stage1.img" "$MNT/boot-fat/initrd.img"
# For the payload; an 8.3 name, as it reads the FAT without long names.
if [ -f "$IMG_MNT/usr/lib/ps5-boot/installer.img" ]; then
    cp "$IMG_MNT/usr/lib/ps5-boot/installer.img" "$MNT/boot-fat/install.img"
fi
cp "$HERE/vram.txt" "$MNT/boot-fat/vram.txt"
# ps5-linux-image's cmdline.txt. Stage-1 drops root= and adds the rest.
echo "root=LABEL=ps5root rw rootwait console=ttyTitania0 console=tty0 video=DP-1:1920x1080@60 mitigations=off idle=halt preempt=full" \
    > "$MNT/boot-fat/cmdline.txt"
ls -la "$MNT/boot-fat"
umount "$MNT/boot-fat"

if [ -z "$SIZE_MB" ]; then
    echo "=== fit to content ==="
    fstrim "$MNT/root" || true
    df -h "$MNT/root"
    umount "$MNT/root"
    e2fsck -f -y "${LOOP}p1" || [ $? -le 1 ]
    block="$(dumpe2fs -h "${LOOP}p1" 2>/dev/null | awk -F: '/^Block size/ {print $2 + 0}')"
    min="$(resize2fs -P "${LOOP}p1" 2>/dev/null | awk -F: '/minimum size/ {print $2 + 0}')"
    root_mb=$(((min * block + 1048575) / 1048576 + MARGIN_MB))
    resize2fs "${LOOP}p1" "${root_mb}M"
    losetup -d "$LOOP"
    LOOP=
    # Same table, p1 up to the new end.
    table="$(sfdisk --dump "$OUT" | grep -v -e '^device:' -e '^first-lba:' -e '^last-lba:' |
        sed -E "/start= *$((BOOT_MB * 2048)),/ s/ size= *[0-9]+,//")"
    truncate -s "$((BOOT_MB + root_mb + 1))M" "$OUT"
    sfdisk --quiet --wipe never --wipe-partitions never "$OUT" <<<"$table"
    sfdisk --dump "$OUT"
    [ "$(sfdisk --dump "$OUT" | sed -nE "s/.*start= *$((BOOT_MB * 2048)), size= *([0-9]+),.*/\1/p")" \
        -ge "$((root_mb * 2048))" ] || { echo "p1 is smaller than its filesystem" >&2; exit 1; }
fi
ls -lh "$OUT"

echo "=== done: $OUT ==="
