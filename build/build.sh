#!/bin/bash
# Turns a bootc base image into a PS5 image, changing as little as possible.
set -xeuo pipefail

. /etc/os-release
case " ${ID:-} ${ID_LIKE:-} " in
    *" fedora "*|*" rhel "*|*" centos "*) FAMILY=rpm ;;
    *" arch "*) FAMILY=pacman ;;
    *" debian "*) FAMILY=deb ;;
    *" altlinux "*) FAMILY=alt ;;
    *)
        echo "unsupported base image: ID=${ID:-} ID_LIKE=${ID_LIKE:-}" >&2
        echo "only Fedora, EL, Arch, Debian and ALT bootc images are supported so far" >&2
        exit 1
        ;;
esac
# For bases with no first-boot setup of their own: systemd-homed asks for the
# first user on the console, before getty and the display manager start.
# <admin-group>: the group sudo lets in.
use_homed_firstboot() {
    local unit=/usr/lib/systemd/system/systemd-homed-firstboot.service cmd
    [ -f "$unit" ] || { echo "no $unit" >&2; exit 1; }
    cmd="$(sed -n 's/^ExecStart=//p' "$unit")"
    [ -n "$cmd" ] || { echo "no ExecStart in $unit" >&2; exit 1; }
    # homectl skips once there is a regular user, so ask on every boot until
    # then: an image's first boot is not always detected as one.
    mkdir -p "$unit.d"
    printf '[Unit]\nConditionFirstBoot=\n\n[Service]\nExecStart=\nExecStart=%s --member-of=%s\n' \
        "$cmd" "$1" > "$unit.d/10-ps5.conf"
    systemctl enable systemd-homed.service systemd-homed-firstboot.service
    # Logging in as a homed user needs both.
    grep -qs pam_systemd_home /etc/pam.d/* ||
        { echo "no pam_systemd_home in /etc/pam.d" >&2; exit 1; }
    grep -qE '^passwd:.*[[:space:]]systemd' /etc/nsswitch.conf ||
        { echo "no nss-systemd for passwd in /etc/nsswitch.conf" >&2; exit 1; }
    getent group "$1" >/dev/null || { echo "no group $1" >&2; exit 1; }
}
# Some bases' dracut config adds VM display drivers the PS5 kernel does not
# build (debian-bootc), and dracut fails on a missing add_drivers module.
keep_dracut_drivers_we_have() {
    local kver m keep=
    kver="$(ps5_kver)"
    for m in $(cat /usr/lib/dracut/dracut.conf.d/*.conf /etc/dracut.conf.d/*.conf 2>/dev/null |
        sed -n 's/^[[:space:]]*add_drivers+=[[:space:]]*"\(.*\)"/\1/p'); do
        m="${m//-/_}"
        if find "/usr/lib/modules/$kver" -name "$m.ko*" -o -name "${m//_/-}.ko*" | grep -q . ||
            grep -qE "/(${m}|${m//_/-})\.ko\$" "/usr/lib/modules/$kver/modules.builtin" 2>/dev/null; then
            keep+=" $m"
        else
            echo "dracut: dropping add_drivers $m, not in $kver"
        fi
    done
    echo "add_drivers=\"$keep \"" > /usr/lib/dracut/dracut.conf.d/99-ps5-drivers.conf
}

# Families whose bases can lack podman override this.
install_podman() { :; }

# shellcheck source=build/family-rpm.sh
. "/ctx/family-$FAMILY.sh"

# ostree needs exactly one kernel in /usr/lib/modules.
install_ps5_kernel
install_systemd_boot
ensure_first_user_setup
# Disk images come from this image's own `bootc install`, which runs podman.
command -v podman >/dev/null || install_podman
command -v podman >/dev/null || { echo "no podman: bootc install would fail" >&2; exit 1; }
KVER="$(ps5_kver)"
[ -n "$KVER" ] && [ -f "/usr/lib/modules/$KVER/vmlinuz" ]
for d in /usr/lib/modules/*; do
    [ "$(basename "$d")" = "$KVER" ] || rm -rf "$d"
done
[ "$(ls /usr/lib/modules)" = "$KVER" ]

# The PS5 amdgpu patches write into the firmware buffer, read-only when
# decompressed from .xz or .zst (Arch). Blobs are linked, so decompress all,
# then swap.
if cd /usr/lib/firmware/amdgpu 2>/dev/null; then
    for f in cyan_skillfish*.xz cyan_skillfish*.zst; do
        [ -e "$f" ] || continue
        case "$f" in
            *.xz) xz -dc "$(readlink -f "$f")" > "${f%.*}.new" ;;
            *) zstd -q -dc "$(readlink -f "$f")" > "${f%.*}.new" ;;
        esac
    done
    for f in cyan_skillfish*.xz cyan_skillfish*.zst; do
        [ -e "${f%.*}.new" ] || continue
        rm -f "$f"
        mv "${f%.*}.new" "${f%.*}"
    done
    cd /
fi

[ -f /usr/lib/systemd/system/ps5-stage-firmware.service ] ||
    { echo "no ps5-stage-firmware.service" >&2; exit 1; }
[ -x /usr/libexec/ps5/ps5-bt-sync ] || { echo "no /usr/libexec/ps5/ps5-bt-sync" >&2; exit 1; }
for c in findmnt lsblk blkid sfdisk partx resize2fs; do
    command -v "$c" >/dev/null || { echo "ps5-grow-root needs $c" >&2; exit 1; }
done
cp -RP /ctx/rootfs/. /
# The ESP's mount point (ps5-boot-efi). ostree mounts the root's /boot over it;
# composefs images lose it with the rest of /boot and mount the ESP on /boot.
mkdir -p /boot/efi
for u in system/bootloader-update system/greenboot-healthcheck \
    system/greenboot-set-rollback-trigger user/grub-boot-success; do
    [ -f "/usr/lib/systemd/$u.service" ] || continue
    install -D -m 0644 /ctx/no-grub.conf "/usr/lib/systemd/$u.service.d/10-ps5.conf"
done
# Bazzite's automount would only find the M.2 root, and fails on an empty fstab.
if [ -f /usr/lib/systemd/system/ublue-os-media-automount.service ]; then
    systemctl disable ublue-os-media-automount.service
fi
# Bazzite asks rpm-ostree about the image in every terminal where /ostree is,
# which a composefs root has too; only ostree boots have /run/ostree-booted.
motd=/etc/profile.d/verify_motd.sh
if [ -f "$motd" ]; then
    sed -i 's|\[ -e "/ostree" \] && \[ -e "/sysroot" \]|[ -e /run/ostree-booted ]|' "$motd"
    grep -q /run/ostree-booted "$motd" ||
        echo "::warning::$motd changed: composefs terminals get rpm-ostree errors"
fi

[ -x /usr/libexec/ps5/ps5boot ] || { echo "no /usr/libexec/ps5/ps5boot" >&2; exit 1; }
command -v ps5-bootc-install >/dev/null || { echo "no ps5-bootc-install" >&2; exit 1; }
for c in e2fsck tune2fs resize2fs mount umount; do
    command -v "$c" >/dev/null || { echo "ps5-bootc-install needs $c" >&2; exit 1; }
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
# bootc's own module mounts a composefs backend's root; it is opt-in.
bootc_module=
[ -d /usr/lib/dracut/modules.d/51bootc ] && bootc_module="--add bootc"
# shellcheck disable=SC2086 # empty or two words
DRACUT_NO_XATTR=1 dracut --no-hostonly --reproducible --force --add ostree $bootc_module \
    --add-drivers amdgpu --kver "$KVER" "$INITRAMFS"
[ -n "$made_roothome" ] && rmdir "$made_roothome"
lsinitrd "$INITRAMFS" > /tmp/initramfs.list
for f in usr/lib/systemd/systemd usr/lib/ostree/ostree-prepare-root \
    "usr/lib/modules/$KVER/kernel/drivers/gpu/drm/amd/amdgpu/amdgpu.ko.*"; do
    grep -q " $f\$" /tmp/initramfs.list ||
        { echo "initramfs for $KVER lacks $f" >&2; exit 1; }
done
if [ -n "$bootc_module" ]; then
    grep -q ' usr/lib/bootc/initramfs-setup$' /tmp/initramfs.list ||
        { echo "initramfs for $KVER lacks bootc's initramfs-setup" >&2; exit 1; }
else
    echo "::warning::bootc has no dracut module here: the composefs backend cannot boot this image"
fi

# bootc install takes /etc/selinux/config to mean SELinux and then fails on a
# missing policy; ALT Atomic ships the config without one.
if [ -f /etc/selinux/config ] && ! compgen -G '/etc/selinux/*/policy/policy.*' >/dev/null; then
    rm /etc/selinux/config
fi

check_base_intact
# What ldconfig's triggers left; bootc lint wants /var empty.
rm -f /var/cache/ldconfig/aux-cache
