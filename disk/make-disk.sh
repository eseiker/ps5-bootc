#!/bin/bash
# Writes a bootable PS5 USB image from a ps5-bootc container image.
#
# Layout (same as ps5-linux-image, which the PS5 loader is known to boot):
#   p1  ext4  LABEL=ps5root  PARTLABEL=ps5root  bootc root, BOOT_MB..end
#   p2  vfat  LABEL=boot     PARTLABEL=ps5boot  1 MiB..BOOT_MB, ESP type
#
# p2 holds what the PS5 loader reads: bzImage, the stage-1 initramfs as
# initrd.img, cmdline.txt and vram.txt, and install.img for the
# data-boot payload. These files do not change on updates. Stage-1
# reads the BLS entries on p1 and kexecs.
#
# Usage: sudo disk/make-disk.sh <image> <out.img> [size-MB]
# Without a size, the image is only as big as its content plus MARGIN_MB,
# and ps5-grow-root grows p1 to the whole stick on first boot.
# Env:
#   TARGET_IMGREF  image that `bootc upgrade` follows (default: <image>)
#   BOOT_MB        end of the FAT partition in MiB (default: 500)
#   MARGIN_MB      free space left on p1 when fitting (default: 2048)
#   WORK_MB        size to install into before fitting (default: 100000;
#                  sparse, so it only takes the space the install uses)
#   PODMAN         container engine (default: podman)
#   INSTALLER      image whose bootc runs the install (default: <image>).
#                  On an arm64 host, rosetta cannot run bootc ("Function
#                  not implemented (os error 38)"); set this to a native
#                  bootc image such as quay.io/fedora/fedora-bootc:45.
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
# Mount point for boot-efi.mount. /boot is read-only on the booted system,
# so systemd cannot create it there, and with --bootloader=none bootc
# does not either. /boot is shared by all deployments, so once is enough.
# bootc leaves the filesystem remounted read-only when it finishes.
mount -o remount,rw "$MNT/root"
mkdir "$MNT/root/boot/efi"

echo "=== PS5 boot partition ==="
IMG_MNT="$("$PODMAN" image mount "$IMAGE")"
mount "${LOOP}p2" "$MNT/boot-fat"
cp "$IMG_MNT"/usr/lib/modules/*/vmlinuz "$MNT/boot-fat/bzImage"
cp "$IMG_MNT/usr/lib/ps5-boot/stage1.img" "$MNT/boot-fat/initrd.img"
# Not for the loader: the ps5-bootc-data-boot payload takes it from here
# (an 8.3 name, which it can find without long file names) for an
# install on the M.2 SSD with nothing but the PS5.
if [ -f "$IMG_MNT/usr/lib/ps5-boot/installer.img" ]; then
    cp "$IMG_MNT/usr/lib/ps5-boot/installer.img" "$MNT/boot-fat/install.img"
fi
cp "$HERE/vram.txt" "$MNT/boot-fat/vram.txt"
# ps5-linux-image's boot/cmdline.txt with our root label. Stage-1 ignores
# root= (its root is ps5boot.root=, default LABEL=ps5root) and adds the
# rest to the BLS entry's options where the entry lacks them; the
# deployment's own kernel arguments stay in its BLS entry
# (build/kargs.toml).
echo "root=LABEL=ps5root rw rootwait console=ttyTitania0 console=tty0 video=DP-1:1920x1080@60 mitigations=off idle=halt preempt=full" \
    > "$MNT/boot-fat/cmdline.txt"
ls -la "$MNT/boot-fat"
umount "$MNT/boot-fat"

if [ -z "$SIZE_MB" ]; then
    echo "=== fit to content ==="
    # Hand blocks freed during the install back to the sparse file, so
    # they read as zeros and compress to nothing.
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
    # Cut the image behind p1 and write the partition table again, same
    # UUIDs, with p1 up to the new end and the backup GPT behind it.
    # The old table points past the end of the file, so sfdisk would not
    # read it any more.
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
