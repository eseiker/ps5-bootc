#!/bin/bash
# Turns a bootc base image into a PS5 image, changing as little as possible.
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

# ostree needs exactly one kernel in /usr/lib/modules.
install_ps5_kernel
install_kexec_tools
ensure_first_user_setup
KVER="$(ps5_kver)"
[ -n "$KVER" ] && [ -f "/usr/lib/modules/$KVER/vmlinuz" ]
for d in /usr/lib/modules/*; do
    [ "$(basename "$d")" = "$KVER" ] || rm -rf "$d"
done
[ "$(ls /usr/lib/modules)" = "$KVER" ]

# The PS5 amdgpu patches write into the firmware buffer, read-only when
# decompressed from .xz. Blobs are linked, so decompress all, then swap.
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

install -D -m 0644 /ctx/kargs.toml /usr/lib/bootc/kargs.d/10-ps5.toml
install -D -m 0644 /ctx/boot-efi.mount /usr/lib/systemd/system/boot-efi.mount
install -D -m 0644 /ctx/boot-efi-device.conf \
    '/usr/lib/systemd/system/dev-disk-by\x2dpartlabel-ps5boot.device.d/10-ps5.conf'
install -D -m 0644 /ctx/boot-efi.rules /usr/lib/udev/rules.d/70-ps5-boot-efi.rules
install -D -m 0644 /ctx/bluetooth/70-ps5-bluetooth.rules \
    /usr/lib/udev/rules.d/70-ps5-bluetooth.rules
[ -f /usr/lib/systemd/system/ps5-stage-firmware.service ] ||
    { echo "no ps5-stage-firmware.service" >&2; exit 1; }
install -D -m 0644 /ctx/wifi/10-ps5-bootc.conf \
    /usr/lib/systemd/system/ps5-stage-firmware.service.d/10-ps5-bootc.conf
[ -x /usr/libexec/ps5/ps5-bt-sync ] || { echo "no /usr/libexec/ps5/ps5-bt-sync" >&2; exit 1; }
install -D -m 0755 /ctx/bluetooth/ps5-bt-sync-stage1 /usr/libexec/ps5/ps5-bt-sync-stage1
install -D -m 0644 /ctx/bluetooth/ps5-bt-sync-stage1.service \
    /usr/lib/systemd/system/ps5-bt-sync-stage1.service
mkdir -p /usr/lib/systemd/system/bluetooth.service.wants
ln -sf ../ps5-bt-sync-stage1.service \
    /usr/lib/systemd/system/bluetooth.service.wants/ps5-bt-sync-stage1.service
mkdir -p /usr/lib/systemd/system/local-fs.target.wants
ln -sf ../boot-efi.mount /usr/lib/systemd/system/local-fs.target.wants/boot-efi.mount
for u in system/bootloader-update system/greenboot-healthcheck \
    system/greenboot-set-rollback-trigger user/grub-boot-success; do
    [ -f "/usr/lib/systemd/$u.service" ] || continue
    install -D -m 0644 /ctx/no-grub.conf "/usr/lib/systemd/$u.service.d/10-ps5.conf"
done
# Bazzite's automount would only find the M.2 root, and fails on an empty fstab.
if [ -f /usr/lib/systemd/system/ublue-os-media-automount.service ]; then
    systemctl disable ublue-os-media-automount.service
fi
install -D -m 0755 /ctx/warm-reboot/ps5-warm-reboot-load /usr/libexec/ps5/ps5-warm-reboot-load
install -D -m 0644 /ctx/warm-reboot/ps5-warm-reboot.service \
    /usr/lib/systemd/system/ps5-warm-reboot.service
install -D -m 0644 /ctx/warm-reboot/10-ps5-kexec.conf \
    /usr/lib/systemd/system/systemd-reboot.service.d/10-ps5-kexec.conf
mkdir -p /usr/lib/systemd/system/multi-user.target.wants
ln -sf ../ps5-warm-reboot.service \
    /usr/lib/systemd/system/multi-user.target.wants/ps5-warm-reboot.service

for c in findmnt lsblk blkid sfdisk partx resize2fs; do
    command -v "$c" >/dev/null || { echo "ps5-grow-root needs $c" >&2; exit 1; }
done
install -D -m 0755 /ctx/grow-root/ps5-grow-root /usr/libexec/ps5/ps5-grow-root
install -D -m 0644 /ctx/grow-root/ps5-grow-root.service \
    /usr/lib/systemd/system/ps5-grow-root.service
ln -sf ../ps5-grow-root.service \
    /usr/lib/systemd/system/multi-user.target.wants/ps5-grow-root.service

# Pull requests build on the published kernel, which may predate it.
command -v ps5-m2-install >/dev/null || echo "warning: this kernel has no ps5-m2-install" >&2
for c in e2fsck tune2fs resize2fs mount umount; do
    command -v "$c" >/dev/null || { echo "ps5-m2-install needs $c" >&2; exit 1; }
done

# dracut silently skips the dangling /root link (/var/roothome).
depmod -a "$KVER"
INITRAMFS="/usr/lib/modules/$KVER/initramfs.img"
made_roothome=
if [ -L /root ] && [ ! -e /root ]; then
    mkdir -p "$(readlink -f /root)"
    made_roothome="$(readlink -f /root)"
fi
# BlueBuild's bases lack ostree. Stage-1 puts the Pro's GPU firmware in here.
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
