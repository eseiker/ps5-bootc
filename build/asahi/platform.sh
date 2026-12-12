# shellcheck shell=bash
# Apple Silicon Macs: what Fedora Asahi Remix adds for the hardware, from the base's repositories (EL: EPEL and
# CentOS Hyperscale's Asahi repository). No update-m1n1 (asahi-platform conflicts with it): the ESP has psboot's.

# shellcheck disable=SC2034 # read by build.sh
PLATFORM_FAMILIES=(rpm)

# CentOS Hyperscale SIG's Asahi packages for EL (CentOS Stream, AlmaLinux), for the build only.
el_asahi_repo() {
    cat > /etc/yum.repos.d/hyperscale-asahi.repo <<EOF
[hyperscale-asahi]
name=CentOS Hyperscale Asahi
baseurl=https://mirror.stream.centos.org/SIGs/${VERSION_ID%%.*}-stream/hyperscale/\$basearch/packages-asahi/
gpgcheck=1
gpgkey=https://www.centos.org/keys/RPM-GPG-KEY-CentOS-SIG-HyperScale
includepkgs=asahi-scripts dracut-asahi linux-firmware-vendor asahi-battery
EOF
    rpm -q epel-release >/dev/null 2>&1 || dnf -y install epel-release
}

platform_setup() {
    local p
    . /etc/os-release
    [ "${ID:-}" = fedora ] || el_asahi_repo
    # dracut-asahi: the ESP's firmware (Wi-Fi, Bluetooth, trackpad; the Asahi installer put it there) in the
    # initramfs. speakersafetyd: the kernel keeps the speakers quiet without it.
    dnf -y install dracut-asahi speakersafetyd
    # Audio DSP profiles, Touch Bar, charge limit.
    for p in asahi-audio tiny-dfr asahi-battery; do
        dnf -y install "$p" || echo "::warning::$p does not install on ${ID:-} ${VERSION_ID:-}"
    done
    rm -f /etc/yum.repos.d/hyperscale-asahi.repo
    ! rpm -q update-m1n1 || { echo "update-m1n1 would overwrite psboot's m1n1 and U-Boot" >&2; exit 1; }
    systemctl enable speakersafetyd.service
    # dracut-asahi mounts the firmware here.
    mkdir -p /usr/lib/firmware/vendor
    compgen -G '/usr/lib64/dri/asahi_dri.so' >/dev/null ||
        echo "::warning::no Asahi GPU driver in Mesa: software rendering"

    # shellcheck disable=SC2034 # read by build.sh
    DRACUT_ARGS=()
    # shellcheck disable=SC2034
    INITRAMFS_FILES=("usr/lib/modules/$KVER/kernel/drivers/nvme/host/nvme-apple.ko.*" usr/share/asahi-scripts/functions.sh)
}
