# Fedora and EL bootc images. Sourced by build.sh.

remove_stock_kernel() {
    # Bazzite version-locks its kernel. Not every image has the plugin.
    dnf -y versionlock delete 'kernel*' >/dev/null 2>&1 || true

    local pkgs
    pkgs="$(rpm -qa --qf '%{NAME}\n' | grep -E '^kernel(-core|-modules.*|-devel.*|-uki.*)?$' | sort -u || true)"
    [ -n "$pkgs" ] || return 0

    # dnf also removes what depends on the stock kernel, such as akmods
    # kmod-* packages. Those are built for that kernel's version and
    # cannot load into the PS5 kernel anyway.
    # shellcheck disable=SC2086
    dnf -y --setopt=protect_running_kernel=False remove $pkgs
}

check_base_intact() {
    # Removing the kernel must not take the boot stack with it.
    local p
    for p in bootc ostree dracut; do
        rpm -q --whatprovides "$p" >/dev/null || { echo "$p was removed" >&2; exit 1; }
    done
    dnf clean all
}
