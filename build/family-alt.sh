# shellcheck shell=bash
# ALT Atomic images: rpm packages, managed by apm (on ALT's libapt); the
# images ship no apt-get. Sourced by build.sh.

install_ps5_kernel() {
    # The stock kernel, its module packages and whatever needs those by name.
    # What needs any kernel keeps it: kernel-image-ps5 provides "kernel".
    local stock=() next
    next="$(rpm -q --whatprovides kernel --qf '%{NAME}\n' 2>/dev/null | sort -u || true)"
    while [ -n "$next" ]; do
        # shellcheck disable=SC2206 # package names
        stock+=($next)
        # shellcheck disable=SC2086
        next="$(rpm -q --whatrequires $next --qf '%{NAME}\n' 2>/dev/null | grep -v ' ' | sort -u |
            grep -vxF -f <(printf '%s\n' "${stock[@]}") || true)"
    done
    echo "removing: ${stock[*]:-nothing}"
    # --nodeps for what needs "kernel"; checked again below.
    [ ${#stock[@]} -eq 0 ] || rpm -e --nodeps "${stock[@]}"
    rpm -i /ctx-kernel/alt/kernel-image-ps5-*.rpm
    local needs
    needs="$(rpm -q --whatrequires kernel --qf '%{NAME}\n' 2>/dev/null | grep -v ' ' || true)"
    # shellcheck disable=SC2086 # package names
    [ -z "$needs" ] || rpm -V --nofiles --nodigest --nosignature --noscripts $needs

    local providers
    providers="$(rpm -q --whatprovides kernel --qf '%{NAME}\n' | sort -u)"
    [ "$providers" = kernel-image-ps5 ] ||
        { echo "kernel is provided by: $providers" >&2; exit 1; }
    # Essential to apt: it will not remove it for another kernel without
    # --force-yes.
    grep -q '^Important:' /etc/apt/pkgpriorities ||
        { echo "no Important: in /etc/apt/pkgpriorities" >&2; exit 1; }
    sed -i '/^Important:/a\  kernel-image-ps5' /etc/apt/pkgpriorities
    keep_dracut_drivers_we_have
}

alt_install() {
    # ftp.altlinux.org, which serves the dated repository, times out at times.
    local try
    for try in 1 2 3; do
        if command -v apt-get >/dev/null; then
            apt-get install -y "$@" && return
        else
            apm system install -f json "$@" && return
        fi
        [ "$try" = 3 ] || { echo "::warning::installing $* failed, retrying"; sleep $((try * 60)); }
    done
    return 1
}

install_podman() {
    alt_install podman
}

install_systemd_boot() {
    [ -f /usr/lib/systemd/boot/efi/systemd-bootx64.efi ] ||
        alt_install systemd-boot-efi ||
        echo "::warning::no systemd-boot: the composefs backend cannot install this image"
}

ensure_first_user_setup() {
    rpm -q gdm gnome-initial-setup || true
    if rpm -q gdm gnome-initial-setup >/dev/null 2>&1; then
        echo "first user: GDM runs gnome-initial-setup"
        return
    fi
    # Onyx has GDM but no gnome-initial-setup; homed asks before GDM starts.
    echo "first user: systemd-homed on the console"
    rpm -q sudo >/dev/null 2>&1 || alt_install sudo
    command -v homectl >/dev/null || alt_install systemd-homed
    # ALT's sudo lets nobody in until this is on.
    control sudowheel enabled
    use_homed_firstboot wheel
}

ps5_kver() {
    rpm -ql kernel-image-ps5 | sed -n 's#^/usr/lib/modules/\([^/]*\)/vmlinuz$#\1#p'
}

check_base_intact() {
    local c
    for c in bootc ostree dracut; do
        command -v "$c" >/dev/null || { echo "$c was removed" >&2; exit 1; }
    done
    if command -v apt-get >/dev/null; then apt-get clean; fi
    rm -f /var/log/rpmpkgs
}
