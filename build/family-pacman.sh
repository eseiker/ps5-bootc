# Arch Linux bootc images (bootcrew's arch-bootc and images built on it).
# Sourced by build.sh.

install_ps5_kernel() {
    # One transaction swaps the kernels. linux-ps5 conflicts with every
    # Arch kernel, and --ask 4 answers pacman's "remove the conflicting
    # package?" with yes, the way ps5-linux-image installs it. It provides
    # "linux", so packages that only need a kernel stay.
    pacman -U --noconfirm --ask 4 /ctx-kernel/pacman/*.pkg.tar.zst

    # Exactly one package owns a kernel image now, and it is ours.
    local owners
    owners="$(pacman -Qqo /usr/lib/modules/*/vmlinuz 2>/dev/null | sort -u || true)"
    [ "$owners" = linux-ps5 ] ||
        { echo "kernel images are owned by: $owners" >&2; exit 1; }
}

install_kexec_tools() {
    # For the warm reboot (build/warm-reboot). The sync databases in the
    # image are as old as the image, and Arch does not support partial
    # upgrades, so new packages come with a full upgrade, as in
    # bootcrew's own build. The keyring first, for packagers newer than
    # the image.
    pacman -Sy --noconfirm --needed archlinux-keyring
    pacman -Su --noconfirm --needed kexec-tools
    relink_bootc
}

relink_bootc() {
    # bootcrew builds bootc from source, so no package owns it, and the
    # upgrade can drop a library it links: OpenSSL 4 took libssl.so.3
    # away. Install what has each missing library now (openssl-3).
    local bins=() f so missing pkg
    for f in /usr/bin/bootc /usr/bin/system-reinstall-bootc /usr/lib/bootc/initramfs-setup; do
        if [ -x "$f" ]; then bins+=("$f"); fi
    done
    missing="$(ldd "${bins[@]}" | sed -n 's/^[[:space:]]*\([^[:space:]]*\) => not found$/\1/p' | sort -u)"
    [ -n "$missing" ] || return 0
    echo "bootc lacks: $missing"
    pacman -Fy --noconfirm
    for so in $missing; do
        pkg="$(pacman -Fq "usr/lib/$so" | head -n 1 || true)"
        [ -n "$pkg" ] || { echo "no package has $so" >&2; exit 1; }
        pacman -S --noconfirm --needed "$pkg"
    done
    rm -f "$(pacman-conf DBPath)"/sync/*.files
    if ldd "${bins[@]}" | grep 'not found'; then
        echo "bootc still lacks libraries" >&2
        exit 1
    fi
}

ensure_first_user_setup() {
    # Disk images come from `bootc install`, which writes no user, and
    # arch-bootc has no installer that would. A desktop with its own
    # first-boot setup asks for one; elsewhere ps5-first-user does, on
    # the console. Same choice as in family-rpm.sh.
    pacman -Q gdm gnome-initial-setup plasma-setup 2>/dev/null || true
    if pacman -Q gdm gnome-initial-setup >/dev/null 2>&1; then
        echo "first user: GDM runs gnome-initial-setup"
        return
    fi
    if pacman -Q plasma-setup >/dev/null 2>&1 &&
        systemctl -q is-enabled plasma-setup.service 2>/dev/null; then
        echo "first user: plasma-setup"
        return
    fi
    echo "first user: ps5-first-user on the console"
    # The first user is an admin through wheel, and Arch's base has no
    # sudo.
    pacman -S --noconfirm --needed sudo
    echo '%wheel ALL=(ALL:ALL) ALL' > /etc/sudoers.d/10-ps5-wheel
    chmod 0440 /etc/sudoers.d/10-ps5-wheel
    visudo -cf /etc/sudoers.d/10-ps5-wheel
    install -D -m 0755 /ctx/first-user/ps5-first-user /usr/libexec/ps5/ps5-first-user
    install -D -m 0644 /ctx/first-user/ps5-first-user.service \
        /usr/lib/systemd/system/ps5-first-user.service
    mkdir -p /usr/lib/systemd/system/multi-user.target.wants
    ln -sf ../ps5-first-user.service \
        /usr/lib/systemd/system/multi-user.target.wants/ps5-first-user.service
}

ps5_kver() {
    pacman -Qlq linux-ps5 | sed -n 's#^/usr/lib/modules/\([^/]*\)/vmlinuz$#\1#p'
}

check_base_intact() {
    # Swapping the kernel must not take the boot stack with it. bootcrew
    # builds bootc from source, so it is no package.
    local p
    for p in ostree dracut; do
        pacman -Q "$p" >/dev/null || { echo "$p was removed" >&2; exit 1; }
    done
    bootc --version || { echo "bootc does not run" >&2; exit 1; }
    # bootcrew's image keeps neither the package cache nor the log.
    local d
    for d in $(pacman-conf CacheDir); do
        find "$d" -mindepth 1 -delete
    done
    rm -f "$(pacman-conf LogFile)"
}
