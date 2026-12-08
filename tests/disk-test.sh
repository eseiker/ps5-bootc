#!/bin/bash
# make-disk.sh with a stand-in podman, then ps5-grow-root on a bigger USB drive.
# Usage: sudo tests/disk-test.sh
set -euo pipefail

[ "$(id -u)" -eq 0 ] || { echo "run as root" >&2; exit 1; }
HERE="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d)"
LOOP=
cleanup() {
    set +e
    mountpoint -q "$WORK/sysroot" && umount "$WORK/sysroot"
    mountpoint -q "$WORK/fat" && umount "$WORK/fat"
    [ -n "$LOOP" ] && losetup -d "$LOOP"
    rm -rf "$WORK"
}
trap cleanup EXIT

mkdir -p "$WORK/image/usr/lib/modules/6.0.0-ps5/" "$WORK/image/usr/lib/ps5-boot"
echo kernel > "$WORK/image/usr/lib/modules/6.0.0-ps5/vmlinuz"
echo stage1 > "$WORK/image/usr/lib/ps5-boot/stage1.img"
# The image's installer makes the boot files; here it only puts its two arguments where they go.
mkdir -p "$WORK/image/usr/bin"
cat > "$WORK/image/usr/bin/ps5-bootc-install" <<'EOF'
#!/bin/bash
set -euo pipefail
[ "$1" = boot-files ] && [ $# -eq 4 ]
mkdir -p "$2/EFI/BOOT" "$2/psboot"
cp "$3" "$2/psboot/uboot-shim"
cp "$4" "$2/EFI/BOOT/BOOTX64.EFI"
EOF
chmod +x "$WORK/image/usr/bin/ps5-bootc-install"
cat > "$WORK/podman" <<EOF
#!/bin/bash
set -euo pipefail
case "\$1 \$2" in
    "image mount") echo "$WORK/image" ;;
    "image unmount") ;;
    run*)
        target="\$(printf '%s\n' "\$@" | sed -n 's/:\/target\$//p')"
        mkdir -p "\$target/boot/loader/entries"
        echo "title test" > "\$target/boot/loader/entries/ostree-1.conf"
        mkdir -p "\$target/ostree/repo"
        for i in 1 2 3; do head -c 100M /dev/urandom > "\$target/ostree/repo/obj\$i"; done
        # Space the install needs only while it runs.
        head -c 500M /dev/zero > "\$target/scratch"; sync; rm "\$target/scratch"
        # bootc install finalizes by remounting the target read-only.
        mount -o remount,ro "\$target"
        ;;
    *) echo "unexpected: \$*" >&2; exit 1 ;;
esac
EOF
chmod +x "$WORK/podman"

echo "=== make-disk.sh, fit to content ==="
PODMAN="$WORK/podman" MARGIN_MB=256 WORK_MB=4000 \
    bash "$HERE/disk/make-disk.sh" test-image "$WORK/disk.img"
size_mb=$(($(stat -c %s "$WORK/disk.img") / 1048576))
echo "image: $size_mb MiB"
# 500 MiB FAT, 300 MiB data plus what resize2fs -P adds, 256 MiB margin;
# well below the 4000 it started at.
[ "$size_mb" -gt 1000 ] && [ "$size_mb" -lt 2000 ]
sfdisk --verify "$WORK/disk.img"
sfdisk --dump "$WORK/disk.img" | grep -q "^label: gpt"
sfdisk --dump "$WORK/disk.img" | grep -qi 'type=4f68bce3-e8cd-4db1-96e7-fbcaf984b709, .*name="ps5root"'
sfdisk --dump "$WORK/disk.img"

echo "=== write it to a 3000 MiB USB drive and boot ==="
cp --sparse=always "$WORK/disk.img" "$WORK/usb.img"
truncate -s 3000M "$WORK/usb.img"
LOOP="$(losetup -P --show -f "$WORK/usb.img")"
udevadm settle 2>/dev/null || sleep 1
mkdir -p "$WORK/sysroot"
mount "${LOOP}p1" "$WORK/sysroot"
before="$(df -m --output=size "$WORK/sysroot" | tail -n 1)"
[ "$(cat "$WORK/sysroot/boot/loader/entries/ostree-1.conf")" = "title test" ]
[ -d "$WORK/sysroot/boot/efi" ]

SYSROOT="$WORK/sysroot" STAMP="$WORK/stamp" bash "$HERE/build/rootfs/usr/libexec/ps5/ps5-grow-root"
after="$(df -m --output=size "$WORK/sysroot" | tail -n 1)"
echo "root: $before MiB -> $after MiB"
[ -e "$WORK/stamp" ]
[ "$after" -gt 2300 ]
sfdisk --verify "$LOOP"
[ "$(blkid -o value -s LABEL "${LOOP}p2")" = boot ]
mkdir -p "$WORK/fat"
mount -o ro "${LOOP}p2" "$WORK/fat"
[ "$(cat "$WORK/fat/psboot/uboot-shim")" = kernel ] && [ "$(cat "$WORK/fat/EFI/BOOT/BOOTX64.EFI")" = stage1 ]
[ ! -e "$WORK/fat/initrd.img" ] && [ ! -e "$WORK/fat/cmdline.txt" ]
umount "$WORK/fat"

echo "=== second boot: nothing to do ==="
rm "$WORK/stamp"
SYSROOT="$WORK/sysroot" STAMP="$WORK/stamp" bash "$HERE/build/rootfs/usr/libexec/ps5/ps5-grow-root"
[ -e "$WORK/stamp" ]
[ "$(df -m --output=size "$WORK/sysroot" | tail -n 1)" = "$after" ]

umount "$WORK/sysroot"
e2fsck -f -n "${LOOP}p1"
echo "=== ok ==="
