# shellcheck shell=bash

install_kernel() {
    # Also drops what needs the stock kernel (akmods kmod-*). EL10 aarch64's
    # devicetree kernel-install plugin fails without /boot/dtb on erase.
    mkdir -p /etc/kernel/install.d
    ln -sf /dev/null /etc/kernel/install.d/10-devicetree.install
    dnf -y --disablerepo='*' --setopt=protect_running_kernel=False \
        install --allowerasing /ctx-kernel/rpm/*.rpm
    rm /etc/kernel/install.d/10-devicetree.install

    local providers
    providers="$(rpm -q --whatprovides kernel-uname-r --qf '%{NAME}\n' | sort -u)"
    [ "$providers" = "kernel-$PLATFORM-core" ] ||
        { echo "kernel-uname-r is provided by: $providers" >&2; exit 1; }
}

# bootc's composefs backend installs systemd-boot, from the image, onto the ESP.
install_systemd_boot() {
    rpm -q systemd-boot-unsigned >/dev/null 2>&1 || dnf -y install systemd-boot-unsigned ||
        echo "::warning::no systemd-boot-unsigned: the composefs backend cannot install this image"
}

# `bootc install` makes no user.
ensure_first_user_setup() {
    rpm -q gdm gnome-initial-setup sddm plasma-login-manager plasma-setup || true
    if rpm -q gdm gnome-initial-setup >/dev/null 2>&1; then
        echo "first user: GDM runs gnome-initial-setup"
        return
    fi
    if rpm -q plasma-setup >/dev/null 2>&1 &&
        systemctl -q is-enabled plasma-setup.service 2>/dev/null &&
        [ -z "${PLASMA_SETUP_HIDDEN:-}" ]; then
        echo "first user: plasma-setup"
        return
    fi
    # EL10's initial-setup is in EPEL.
    if ! rpm -q initial-setup >/dev/null 2>&1 && ! rpm -q epel-release >/dev/null 2>&1 &&
        ! dnf -q repoquery --available initial-setup | grep -q .; then
        dnf -y install epel-release
    fi
    # initial-setup's GUI needs the default.target link in /etc.
    if [ "$(systemctl get-default)" = graphical.target ] &&
        [ -e /etc/systemd/system/display-manager.service ]; then
        echo "first user: Anaconda initial-setup, GUI first"
        dnf -y install initial-setup-gui-wayland-generic
        systemctl set-default graphical.target
        install_initial_setup_text_fallback
    else
        echo "first user: Anaconda initial-setup, text mode"
        rpm -q initial-setup >/dev/null 2>&1 || dnf -y install initial-setup
    fi
    # In /etc, so it can disable itself.
    systemctl enable initial-setup.service
}

install_initial_setup_text_fallback() {
    local unit=/usr/lib/systemd/system/initial-setup.service cmd
    cmd="$(sed -n 's#^ExecStart=\(.*\)/usr/libexec/initial-setup/run-initial-setup$#\1/usr/libexec/ps5/ps5-run-initial-setup#p' "$unit")"
    if [ -z "$cmd" ]; then
        echo "initial-setup.service: no ExecStart running run-initial-setup" >&2
        return 1
    fi
    install -D -m 0755 /ctx/initial-setup/ps5-run-initial-setup \
        /usr/libexec/ps5/ps5-run-initial-setup
    mkdir -p /usr/lib/systemd/system/initial-setup.service.d
    printf '[Service]\nExecStart=\nExecStart=%s\n' "$cmd" \
        > /usr/lib/systemd/system/initial-setup.service.d/10-ps5-text-fallback.conf
}

kernel_files() { rpm -ql "kernel-$PLATFORM-core"; }

clean_package_manager() {
    rm -rf /var/cache/dnf /var/cache/libdnf5 /var/lib/dnf /var/log/dnf*.log /var/log/hawkey.log
}
