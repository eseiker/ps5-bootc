# shellcheck shell=bash
# Debian bootc images (DaemonCores' debian-bootc). Sourced by build.sh.

export DEBIAN_FRONTEND=noninteractive

install_ps5_kernel() {
    # apt removes the stock kernel, which linux-ps5 conflicts with, in the
    # same transaction. No lists needed: linux-ps5 depends on nothing.
    apt-get install -y /ctx-kernel/deb/linux-ps5_*.deb

    local owners
    owners="$(dpkg-query -S /usr/lib/modules/*/vmlinuz 2>/dev/null | cut -d: -f1 | sort -u || true)"
    [ "$owners" = linux-ps5 ] ||
        { echo "kernel images are owned by: $owners" >&2; exit 1; }
    keep_dracut_drivers_we_have
}

install_systemd_boot() {
    # debian-bootc wipes the apt lists, and its own repository can be down.
    apt-get update || echo "::warning::apt-get update failed; installing from what it fetched"
    dpkg -s systemd-boot-efi >/dev/null 2>&1 || apt-get install -y --no-install-recommends systemd-boot-efi ||
        echo "::warning::no systemd-boot-efi: the composefs backend cannot install this image"
}

ensure_first_user_setup() {
    if dpkg -s gdm3 gnome-initial-setup >/dev/null 2>&1; then
        echo "first user: GDM runs gnome-initial-setup"
        return
    fi
    echo "first user: ps5-first-user on the console"
    # Debian's sudoers lets the sudo group in.
    dpkg -s sudo >/dev/null 2>&1 || apt-get install -y --no-install-recommends sudo
    install_first_user_prompt
}

ps5_kver() {
    dpkg-query -L linux-ps5 | sed -n 's#^/usr/lib/modules/\([^/]*\)/vmlinuz$#\1#p'
}

check_base_intact() {
    local c
    for c in bootc ostree dracut; do
        command -v "$c" >/dev/null || { echo "$c was removed" >&2; exit 1; }
    done
    apt-get clean
    rm -rf /var/lib/apt/lists/*
}
