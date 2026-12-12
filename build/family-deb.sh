# shellcheck shell=bash
# Debian bootc images (DaemonCores' debian-bootc). Sourced by build.sh.

export DEBIAN_FRONTEND=noninteractive

install_kernel() {
    # apt removes the stock kernel, which linux-$PLATFORM conflicts with, in the
    # same transaction. No lists needed: linux-$PLATFORM depends on nothing.
    apt-get install -y "/ctx-kernel/deb/linux-${PLATFORM}_"*.deb

    local owners
    owners="$(dpkg-query -S /usr/lib/modules/*/vmlinuz 2>/dev/null | cut -d: -f1 | sort -u || true)"
    [ "$owners" = "linux-$PLATFORM" ] ||
        { echo "kernel images are owned by: $owners" >&2; exit 1; }
    keep_dracut_drivers_we_have
    start_apparmor
}

# Debian kernels start AppArmor; the platform kernel may list SELinux first, and only the first of the two starts.
start_apparmor() {
    local config m lsm=() major=
    config="/usr/lib/modules/$(kver)/config"
    grep -qx CONFIG_SECURITY_APPARMOR=y "$config" || return 0
    for m in $(sed -n 's/^CONFIG_LSM="\(.*\)"$/\1/p' "$config" | tr , ' '); do
        case "$m" in
            apparmor | selinux | smack)
                [ -z "$major" ] || continue
                [ "$m" != apparmor ] || return 0
                major=apparmor
                lsm+=(apparmor)
                ;;
            *) lsm+=("$m") ;;
        esac
    done
    [ -n "$major" ] || lsm+=(apparmor)
    mkdir -p /usr/lib/bootc/kargs.d
    printf 'kargs = ["lsm=%s"]\n' "$(IFS=,; echo "${lsm[*]}")" > /usr/lib/bootc/kargs.d/10-psboot-apparmor.toml
}

# debian-bootc wipes the apt lists after every dpkg run, and its own
# repository can be down.
apt_install() {
    apt-get update || echo "::warning::apt-get update failed; installing from what it fetched"
    apt-get install -y --no-install-recommends "$@"
}

install_systemd_boot() {
    dpkg -s systemd-boot-efi >/dev/null 2>&1 || apt_install systemd-boot-efi ||
        echo "::warning::no systemd-boot-efi: the composefs backend cannot install this image"
}

ensure_first_user_setup() {
    if dpkg -s gdm3 gnome-initial-setup >/dev/null 2>&1; then
        echo "first user: GDM runs gnome-initial-setup"
        return
    fi
    echo "first user: systemd-homed on the console"
    apt_install sudo systemd-homed libnss-systemd libpam-systemd
    # Debian's sudoers lets the sudo group in.
    use_homed_firstboot sudo
}

kernel_files() { dpkg-query -L "linux-$PLATFORM"; }

clean_package_manager() {
    apt-get clean
    rm -rf /var/lib/apt/lists/*
}
