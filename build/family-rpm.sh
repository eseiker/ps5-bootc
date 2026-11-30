# Fedora and EL bootc images. Sourced by build.sh.

install_ps5_kernel() {
    # Bazzite version-locks its kernel; drop those locks, they pin a kernel
    # that is about to go. dnf5 keeps them in versionlock.toml and deletes
    # only exact names. dnf4 takes a glob, and not every image has it.
    local locked
    if [ -f /etc/dnf/versionlock.toml ]; then
        locked="$(sed -nE 's/^[[:space:]]*name[[:space:]]*=[[:space:]]*"(kernel[^"]*)".*/\1/p' \
            /etc/dnf/versionlock.toml | sort -u)"
        # shellcheck disable=SC2086 # one name per word
        [ -z "$locked" ] || dnf -y versionlock delete $locked
    else
        dnf -y versionlock delete 'kernel*' >/dev/null 2>&1 || true
    fi

    # One transaction swaps the kernels. ps5-platform conflicts with every
    # other kernel, so --allowerasing removes the stock kernel and what
    # needs that exact kernel, such as akmods kmod-* packages (they cannot
    # load into the PS5 kernel anyway). Packages that only need "a kernel"
    # stay: kernel-ps5 provides the generic names. No repos: everything
    # comes from the kernel image.
    dnf -y --disablerepo='*' --setopt=protect_running_kernel=False \
        install --allowerasing /ctx-kernel/rpm/*.rpm

    # Exactly one package provides a kernel now, and it is ours.
    local providers
    providers="$(rpm -q --whatprovides kernel-uname-r --qf '%{NAME}\n' | sort -u)"
    [ "$providers" = kernel-ps5-core ] ||
        { echo "kernel-uname-r is provided by: $providers" >&2; exit 1; }
}

install_kexec_tools() {
    # For the warm reboot (build/warm-reboot). Not every base image has it.
    rpm -q kexec-tools >/dev/null || dnf -y install kexec-tools
}

ensure_first_user_setup() {
    # Disk images come from `bootc install`, which writes no user; the
    # base images expect their installer to make one. Where the desktop
    # has its own first-boot setup that runs when there is no user, leave
    # it to that. Elsewhere add Anaconda's initial-setup, which runs
    # before the display manager and disables itself when done.
    #
    # All of them make the first user an admin with `usermod -G wheel`,
    # which reads only /etc/group. Fedora Atomic and EL bootc images keep
    # wheel in /usr/lib/group (nss-altfiles), so copy it over.
    if ! grep -q '^wheel:' /etc/group && grep -q '^wheel:' /usr/lib/group 2>/dev/null; then
        grep '^wheel:' /usr/lib/group >> /etc/group
        if [ -f /etc/gshadow ] && ! grep -q '^wheel:' /etc/gshadow; then
            echo 'wheel:!::' >> /etc/gshadow
        fi
    fi
    # For the build log: what the choice below is made from.
    rpm -q gdm gnome-initial-setup sddm plasma-login-manager plasma-setup || true
    if rpm -q gdm gnome-initial-setup >/dev/null 2>&1; then
        echo "first user: GDM runs gnome-initial-setup"
        return
    fi
    # Only plasma-setup itself is checked: Fedora 44's KDE replaced SDDM
    # with Plasma Login Manager. Bazzite's deck images autologin into Game Mode and remove
    # plasma-setup's autologin, so plasma-setup never shows there.
    if rpm -q plasma-setup >/dev/null 2>&1 &&
        systemctl -q is-enabled plasma-setup.service 2>/dev/null &&
        [ ! -e /usr/lib/systemd/system/bazzite-autologin.service ]; then
        echo "first user: plasma-setup"
        return
    fi
    # initial-setup shows its GUI (in a Weston kiosk) only when
    # /etc/systemd/system/default.target links to graphical.target, so
    # set that link on images with a display manager. Fedora's systemd
    # makes graphical.target the default even without one (fedora-base).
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
    # Enabled in /etc, so that it can disable itself after the first run.
    systemctl enable initial-setup.service
    # Bazzite's deck images write SDDM's autologin user (uid 1000) before
    # the display manager starts. On the first boot that ran before
    # initial-setup made the user, so autologin only worked after a reboot.
    if [ -e /usr/lib/systemd/system/bazzite-autologin.service ]; then
        mkdir -p /usr/lib/systemd/system/bazzite-autologin.service.d
        printf '[Unit]\nAfter=initial-setup.service\n' \
            > /usr/lib/systemd/system/bazzite-autologin.service.d/10-ps5-initial-setup.conf
    fi
}

install_initial_setup_text_fallback() {
    # Run ps5-run-initial-setup in place of initial-setup's script, the
    # rest of ExecStart (kmscon on tty7) kept as the package has it.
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
    # Removing the kernel must not take the boot stack with it.
    local p
    for p in bootc ostree dracut; do
        rpm -q --whatprovides "$p" >/dev/null || { echo "$p was removed" >&2; exit 1; }
    done
    dnf clean all
}
