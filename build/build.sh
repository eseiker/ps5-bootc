#!/bin/bash
# Turns a bootc base image into a PS5 image. Runs inside the image build.
#   /ctx         this directory
#   /ctx-kernel  the ps5-kernel image: /rpm/*.rpm (see kernel/)
#
# Rule for this file: change as little of the base image as possible.
# Anything that only some variants need belongs in a separate script.
set -xeuo pipefail

. /etc/os-release
case " ${ID:-} ${ID_LIKE:-} " in
    *" fedora "*|*" rhel "*|*" centos "*) FAMILY=rpm ;;
    *)
        echo "unsupported base image: ID=${ID:-} ID_LIKE=${ID_LIKE:-}" >&2
        echo "only Fedora and EL bootc images are supported so far" >&2
        exit 1
        ;;
esac
# shellcheck source=build/family-rpm.sh
. "/ctx/family-$FAMILY.sh"

# 1. Replace the kernel. The stock kernel cannot boot a PS5, and ostree
#    needs exactly one kernel in /usr/lib/modules. The PS5 kernel comes
#    as packages, so the package database knows it and layering a package
#    later does not pull the stock kernel back in.
install_ps5_kernel
install_kexec_tools
ensure_first_user_setup
KVER="$(ps5_kver)"
[ -n "$KVER" ] && [ -f "/usr/lib/modules/$KVER/vmlinuz" ]
# Leftovers of the stock kernel that no package owned, such as its
# initramfs.
for d in /usr/lib/modules/*; do
    [ "$(basename "$d")" = "$KVER" ] || rm -rf "$d"
done
[ "$(ls /usr/lib/modules)" = "$KVER" ]

# 2. The PS5 amdgpu patches write into the firmware buffer. Firmware
#    decompressed from .xz lands in read-only pages, and amdgpu oopses in
#    gfx_v10_0_early_init. Store the Oberon firmware uncompressed.
#    linux-firmware dedupes blobs as symlinks, and bootc images hardlink
#    identical files, so `xz -d` in place fails. Decompress everything
#    first, then swap, so no symlink loses its target midway.
if cd /usr/lib/firmware/amdgpu 2>/dev/null; then
    for f in cyan_skillfish*.xz; do
        [ -e "$f" ] && xz -dc "$(readlink -f "$f")" > "${f%.xz}.new"
    done
    for f in cyan_skillfish*.xz; do
        [ -e "${f%.xz}.new" ] || continue
        rm -f "$f"
        mv "${f%.xz}.new" "${f%.xz}"
    done
    cd /
fi

# 3. Boot configuration.
install -D -m 0644 /ctx/kargs.toml /usr/lib/bootc/kargs.d/10-ps5.toml
install -D -m 0644 /ctx/boot-efi.mount /usr/lib/systemd/system/boot-efi.mount
install -D -m 0644 /ctx/boot-efi-device.conf \
    '/usr/lib/systemd/system/dev-disk-by\x2dpartlabel-ps5boot.device.d/10-ps5.conf'
install -D -m 0644 /ctx/boot-efi.rules /usr/lib/udev/rules.d/70-ps5-boot-efi.rules
install -D -m 0644 /ctx/bluetooth/70-ps5-bluetooth.rules \
    /usr/lib/udev/rules.d/70-ps5-bluetooth.rules
# The IW620 Wi-Fi firmware that stage-1 keeps when there is no stick.
[ -f /usr/lib/systemd/system/ps5-stage-firmware.service ] ||
    { echo "no ps5-stage-firmware.service" >&2; exit 1; }
install -D -m 0644 /ctx/wifi/10-ps5-bootc.conf \
    /usr/lib/systemd/system/ps5-stage-firmware.service.d/10-ps5-bootc.conf
# PS5 OS pairings that stage-1 passes on when there is no stick.
[ -x /usr/libexec/ps5/ps5-bt-sync ] || { echo "no /usr/libexec/ps5/ps5-bt-sync" >&2; exit 1; }
install -D -m 0755 /ctx/bluetooth/ps5-bt-sync-stage1 /usr/libexec/ps5/ps5-bt-sync-stage1
install -D -m 0644 /ctx/bluetooth/ps5-bt-sync-stage1.service \
    /usr/lib/systemd/system/ps5-bt-sync-stage1.service
mkdir -p /usr/lib/systemd/system/bluetooth.service.wants
ln -sf ../ps5-bt-sync-stage1.service \
    /usr/lib/systemd/system/bluetooth.service.wants/ps5-bt-sync-stage1.service
mkdir -p /usr/lib/systemd/system/local-fs.target.wants
ln -sf ../boot-efi.mount /usr/lib/systemd/system/local-fs.target.wants/boot-efi.mount
for u in bootloader-update greenboot-healthcheck greenboot-set-rollback-trigger; do
    [ -f "/usr/lib/systemd/system/$u.service" ] || continue
    install -D -m 0644 /ctx/no-grub.conf "/usr/lib/systemd/system/$u.service.d/10-ps5.conf"
done
# Warm reboot: a firmware reboot leaves a PS5 at "no signal", so every
# reboot kexecs into stage-1 instead. Bazzite's first-boot hardware setup
# and `bootc upgrade` both end in a reboot.
install -D -m 0755 /ctx/warm-reboot/ps5-warm-reboot-load /usr/libexec/ps5/ps5-warm-reboot-load
install -D -m 0644 /ctx/warm-reboot/ps5-warm-reboot.service \
    /usr/lib/systemd/system/ps5-warm-reboot.service
install -D -m 0644 /ctx/warm-reboot/10-ps5-kexec.conf \
    /usr/lib/systemd/system/systemd-reboot.service.d/10-ps5-kexec.conf
mkdir -p /usr/lib/systemd/system/multi-user.target.wants
ln -sf ../ps5-warm-reboot.service \
    /usr/lib/systemd/system/multi-user.target.wants/ps5-warm-reboot.service

# Disk images are only as big as their content; grow the root to the
# whole USB stick on first boot. It needs util-linux and e2fsprogs, which
# every bootc base has.
for c in findmnt lsblk blkid sfdisk partx resize2fs; do
    command -v "$c" >/dev/null || { echo "ps5-grow-root needs $c" >&2; exit 1; }
done
install -D -m 0755 /ctx/grow-root/ps5-grow-root /usr/libexec/ps5/ps5-grow-root
install -D -m 0644 /ctx/grow-root/ps5-grow-root.service \
    /usr/lib/systemd/system/ps5-grow-root.service
ln -sf ../ps5-grow-root.service \
    /usr/lib/systemd/system/multi-user.target.wants/ps5-grow-root.service

# Installer for the M.2 SSD, run by hand on a PS5 (build/m2).
for c in curl zstd gzip sha256sum e2fsck tune2fs resize2fs blockdev lsblk findmnt; do
    command -v "$c" >/dev/null || { echo "ps5-m2-install needs $c" >&2; exit 1; }
done
install -D -m 0755 /ctx/m2/ps5-m2-install /usr/bin/ps5-m2-install

# 4. Module index and initramfs for the new kernel.
#    /root links to /var/roothome, which only exists on a booted system.
#    dracut fails to copy the dangling link but still exits 0, so create
#    the target for the run and check the result.
depmod -a "$KVER"
INITRAMFS="/usr/lib/modules/$KVER/initramfs.img"
made_roothome=
if [ -L /root ] && [ ! -e /root ]; then
    mkdir -p "$(readlink -f /root)"
    made_roothome="$(readlink -f /root)"
fi
# --add ostree: fedora-bootc turns the module on in its dracut.conf.d,
# BlueBuild's base images do not; ublue's own builds pass it too.
# amdgpu loads from the initramfs on every variant, not only on those with
# plymouth: stage-1 puts the PS5 Pro GPU firmware there (stage1/init).
DRACUT_NO_XATTR=1 dracut --no-hostonly --reproducible --force --add ostree \
    --add-drivers amdgpu --kver "$KVER" "$INITRAMFS"
[ -n "$made_roothome" ] && rmdir "$made_roothome"
lsinitrd "$INITRAMFS" > /tmp/initramfs.list
for f in usr/lib/systemd/systemd usr/lib/ostree/ostree-prepare-root \
    "usr/lib/modules/$KVER/kernel/drivers/gpu/drm/amd/amdgpu/amdgpu.ko.*"; do
    grep -q " $f\$" /tmp/initramfs.list ||
        { echo "initramfs for $KVER lacks $f" >&2; exit 1; }
done

check_base_intact
