# shellcheck shell=bash

install_ps5_kernel() {
    # Bazzite version-locks its kernel. dnf5 deletes exact names only.
    local locked
    if [ -f /etc/dnf/versionlock.toml ]; then
        locked="$(sed -nE 's/^[[:space:]]*name[[:space:]]*=[[:space:]]*"(kernel[^"]*)".*/\1/p' \
            /etc/dnf/versionlock.toml | sort -u)"
        # shellcheck disable=SC2086 # one name per word
        [ -z "$locked" ] || dnf -y versionlock delete $locked
    else
        dnf -y versionlock delete 'kernel*' >/dev/null 2>&1 || true
    fi

    # Also drops what needs the stock kernel (akmods kmod-*).
    dnf -y --disablerepo='*' --setopt=protect_running_kernel=False \
        install --allowerasing /ctx-kernel/rpm/*.rpm

    local providers
    providers="$(rpm -q --whatprovides kernel-uname-r --qf '%{NAME}\n' | sort -u)"
    [ "$providers" = kernel-ps5-core ] ||
        { echo "kernel-uname-r is provided by: $providers" >&2; exit 1; }
}

# bootc's composefs backend installs systemd-boot, from the image, onto the ESP.
install_systemd_boot() {
    rpm -q systemd-boot-unsigned >/dev/null 2>&1 || dnf -y install systemd-boot-unsigned ||
        echo "::warning::no systemd-boot-unsigned: the composefs backend cannot install this image"
}

ensure_first_user_setup() {
    # `bootc install` makes no user. All the setups run `usermod -G wheel`,
    # which only reads /etc/group.
    if ! grep -q '^wheel:' /etc/group && grep -q '^wheel:' /usr/lib/group 2>/dev/null; then
        grep '^wheel:' /usr/lib/group >> /etc/group
        if [ -f /etc/gshadow ] && ! grep -q '^wheel:' /etc/gshadow; then
            echo 'wheel:!::' >> /etc/gshadow
        fi
    fi
    rpm -q gdm gnome-initial-setup sddm plasma-login-manager plasma-setup || true
    if rpm -q gdm gnome-initial-setup >/dev/null 2>&1; then
        echo "first user: GDM runs gnome-initial-setup"
        return
    fi
    # Bazzite deck images autologin into Game Mode: plasma-setup never shows.
    if rpm -q plasma-setup >/dev/null 2>&1 &&
        systemctl -q is-enabled plasma-setup.service 2>/dev/null &&
        [ ! -e /usr/lib/systemd/system/bazzite-autologin.service ]; then
        echo "first user: plasma-setup"
        return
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
    # bazzite-autologin needs uid 1000 to exist.
    if [ -e /usr/lib/systemd/system/bazzite-autologin.service ]; then
        mkdir -p /usr/lib/systemd/system/bazzite-autologin.service.d
        printf '[Unit]\nAfter=initial-setup.service\n' \
            > /usr/lib/systemd/system/bazzite-autologin.service.d/10-ps5-initial-setup.conf
    fi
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

ps5_kver() {
    rpm -ql kernel-ps5-core | sed -n 's#^/usr/lib/modules/\([^/]*\)/vmlinuz$#\1#p'
}

check_base_intact() {
    local p
    for p in bootc ostree dracut; do
        rpm -q --whatprovides "$p" >/dev/null || { echo "$p was removed" >&2; exit 1; }
    done
    rm -rf /var/cache/dnf /var/cache/libdnf5 /var/lib/dnf /var/log/dnf*.log /var/log/hawkey.log
}
