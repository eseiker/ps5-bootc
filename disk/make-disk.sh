#!/bin/bash
# Writes a bootable PS5 USB image from a ps5-bootc container image.
#
# Layout (same as ps5-linux-image, which the PS5 loader is known to boot):
#   p1  ext4  LABEL=ps5root  PARTLABEL=ps5root  bootc root, BOOT_MB..end
#   p2  vfat  LABEL=boot     PARTLABEL=ps5boot  1 MiB..BOOT_MB, ESP type
#
# p2 holds only what the PS5 loader reads: bzImage, the stage-1
# initramfs as initrd.img, cmdline.txt and vram.txt. These files do not
# change on updates. Stage-1 reads the BLS entries on p1 and kexecs.
#
# Usage: sudo disk/make-disk.sh <image> <out.img> [size-MB]
# Env:
#   TARGET_IMGREF  image that `bootc upgrade` follows (default: <image>)
#   BOOT_MB        end of the FAT partition in MiB (default: 500)
#   PODMAN         container engine (default: podman)
#   INSTALLER      image whose bootc runs the install (default: <image>).
#                  On an arm64 host, rosetta cannot run bootc ("Function
#                  not implemented (os error 38)"); set this to a native
#                  bootc image such as quay.io/fedora/fedora-bootc:44.
set -euo pipefail

IMAGE="$1"
OUT="$2"
SIZE_MB="${3:-16000}"
BOOT_MB="${BOOT_MB:-500}"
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

echo "=== partition $OUT (${SIZE_MB} MiB) ==="
rm -f "$OUT"
truncate -s "${SIZE_MB}M" "$OUT"
# 2048 sectors per MiB. p1 is listed first so it gets number 1.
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

echo "=== PS5 boot partition ==="
IMG_MNT="$("$PODMAN" image mount "$IMAGE")"
mount "${LOOP}p2" "$MNT/boot-fat"
cp "$IMG_MNT"/usr/lib/modules/*/vmlinuz "$MNT/boot-fat/bzImage"
cp "$IMG_MNT/usr/lib/ps5-boot/stage1.img" "$MNT/boot-fat/initrd.img"
cp "$HERE/vram.txt" "$MNT/boot-fat/vram.txt"
# Stage-1 only needs a console and the root. The deployment's own
# kernel arguments come from its BLS entry.
echo "console=ttyTitania0 console=tty0 ps5boot.root=LABEL=ps5root" > "$MNT/boot-fat/cmdline.txt"
ls -la "$MNT/boot-fat"

echo "=== done: $OUT ==="
