# Fedora and EL bootc images. Sourced by build.sh.

install_ps5_kernel() {
    # Bazzite version-locks its kernel. Not every image has the plugin.
    dnf -y versionlock delete 'kernel*' >/dev/null 2>&1 || true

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
