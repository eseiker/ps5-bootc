#!/bin/bash
# Turns a bootc base image into one for PLATFORM (build/<platform>/platform.sh), changing as little as possible.
set -xeuo pipefail

FAMILY="$(/ctx/family.sh)"
PLATFORM="${PLATFORM:-ps5}"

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
        "$cmd" "$1" > "$unit.d/10-psboot.conf"
    systemctl enable systemd-homed.service systemd-homed-firstboot.service
    # Logging in as a homed user needs both.
    grep -qs pam_systemd_home /etc/pam.d/* ||
        { echo "no pam_systemd_home in /etc/pam.d" >&2; exit 1; }
    grep -qE '^passwd:.*[[:space:]]systemd' /etc/nsswitch.conf ||
        { echo "no nss-systemd for passwd in /etc/nsswitch.conf" >&2; exit 1; }
    getent group "$1" >/dev/null || { echo "no group $1" >&2; exit 1; }
}
# Some bases' dracut config adds VM display drivers the platform's kernel does not
# build (debian-bootc), and dracut fails on a missing add_drivers module.
keep_dracut_drivers_we_have() {
    local kver m drivers keep=''
    kver="$(kver)"
    mapfile -t drivers < <(sed -n 's/^[[:space:]]*add_drivers+=[[:space:]]*"\(.*\)"/\1/p' \
        /usr/lib/dracut/dracut.conf.d/*.conf /etc/dracut.conf.d/*.conf 2>/dev/null | grep -o '[^[:space:]]\+')
    for m in "${drivers[@]}"; do
        m="${m//-/_}"
        if find "/usr/lib/modules/$kver" -name "$m.ko*" -o -name "${m//_/-}.ko*" | grep -q . ||
            grep -qE "/(${m}|${m//_/-})\.ko\$" "/usr/lib/modules/$kver/modules.builtin" 2>/dev/null; then
            keep+=" $m"
        else
            echo "dracut: dropping add_drivers $m, not in $kver"
        fi
    done
    echo "add_drivers=\"$keep \"" > /usr/lib/dracut/dracut.conf.d/99-psboot-drivers.conf
}

kver() {
    kernel_files | sed -n 's#^/usr/lib/modules/\([^/]*\)/vmlinuz$#\1#p'
}

# Fixes for one base, each a no-op where what it fixes is missing: before
# the platform's layer or after it.
quirks() {
    local q
    for q in "/ctx/quirks/$1"/*.sh; do
        [ -e "$q" ] || continue
        # shellcheck source=/dev/null
        . "$q"
    done
}

# Families whose bases can lack podman override this.
install_podman() { :; }

# The family interface: install_kernel, kernel_files,
# install_systemd_boot, ensure_first_user_setup, clean_package_manager.
# shellcheck source=build/family-rpm.sh
. "/ctx/family-$FAMILY.sh"
# The platform's: PLATFORM_FAMILIES, the families its kernel is packaged for, and platform_setup, after the
# kernel, which sets DRACUT_ARGS and INITRAMFS_FILES (what the initramfs must have).
# shellcheck source=build/ps5/platform.sh
. "/ctx/$PLATFORM/platform.sh"
[[ " ${PLATFORM_FAMILIES[*]} " == *" $FAMILY "* ]] ||
    { echo "no $PLATFORM kernel packages for $FAMILY bases" >&2; exit 1; }

quirks before
# ostree needs exactly one kernel in /usr/lib/modules.
install_kernel
install_systemd_boot
ensure_first_user_setup
# Disk images come from this image's own `bootc install`, which runs podman.
command -v podman >/dev/null || install_podman
command -v podman >/dev/null || { echo "no podman: bootc install would fail" >&2; exit 1; }
KVER="$(kver)"
[ -n "$KVER" ] && [ -f "/usr/lib/modules/$KVER/vmlinuz" ]
for d in /usr/lib/modules/*; do
    [ "$(basename "$d")" = "$KVER" ] || rm -rf "$d"
done
[ "$(ls /usr/lib/modules)" = "$KVER" ]

platform_setup

# The ESP's mount point. ostree mounts the root's /boot over it;
# composefs images lose it with the rest of /boot and mount the ESP on /boot.
mkdir -p /boot/efi
for u in system/bootloader-update system/greenboot-healthcheck \
    system/greenboot-set-rollback-trigger user/grub-boot-success; do
    [ -f "/usr/lib/systemd/$u.service" ] || continue
    install -D -m 0644 /ctx/no-grub.conf "/usr/lib/systemd/$u.service.d/10-psboot.conf"
done

# dracut silently skips the dangling /root link (/var/roothome).
depmod -a "$KVER"
INITRAMFS="/usr/lib/modules/$KVER/initramfs.img"
made_roothome=
if [ -L /root ] && [ ! -e /root ]; then
    mkdir -p "$(readlink -f /root)"
    made_roothome="$(readlink -f /root)"
fi
# BlueBuild's bases lack ostree. bootc's own module mounts a composefs backend's root; it is opt-in.
bootc_module=
[ -d /usr/lib/dracut/modules.d/51bootc ] && bootc_module="--add bootc"
# shellcheck disable=SC2086 # empty or two words
DRACUT_NO_XATTR=1 dracut --no-hostonly --reproducible --force --add ostree $bootc_module \
    "${DRACUT_ARGS[@]}" --kver "$KVER" "$INITRAMFS"
[ -n "$made_roothome" ] && rmdir "$made_roothome"
lsinitrd "$INITRAMFS" > /tmp/initramfs.list
for f in usr/lib/systemd/systemd usr/lib/ostree/ostree-prepare-root "${INITRAMFS_FILES[@]}"; do
    grep -q " $f\$" /tmp/initramfs.list ||
        { echo "initramfs for $KVER lacks $f" >&2; exit 1; }
done
if [ -n "$bootc_module" ]; then
    grep -q ' usr/lib/bootc/initramfs-setup$' /tmp/initramfs.list ||
        { echo "initramfs for $KVER lacks bootc's initramfs-setup" >&2; exit 1; }
else
    echo "::warning::bootc has no dracut module here: the composefs backend cannot boot this image"
fi

quirks after

# Swapping the kernel must not take the boot stack with it.
for c in bootc ostree dracut; do
    command -v "$c" >/dev/null || { echo "$c was removed" >&2; exit 1; }
done
bootc --version
clean_package_manager
# What ldconfig's triggers left; bootc lint wants /var empty.
rm -f /var/cache/ldconfig/aux-cache
