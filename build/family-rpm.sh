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
