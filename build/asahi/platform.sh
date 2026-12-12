# shellcheck shell=bash
# Apple Silicon Macs: what Fedora Asahi Remix adds for the hardware, from the base's repositories (EL: EPEL and
# CentOS Hyperscale's Asahi repository). update-m1n1 makes the ESP's m1n1/boot.bin of psboot-asahi's m1n1 and
# U-Boot and this image's device trees.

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
includepkgs=asahi-scripts dracut-asahi linux-firmware-vendor asahi-battery update-m1n1 m1n1
EOF
    rpm -q epel-release >/dev/null 2>&1 || dnf -y install epel-release
}

# psboot_asahi_boot <dir>: psboot-asahi's update-m1n1/ files at psboot-asahi.rev's commit there (ghcr.io/<owner>/asahiboot,
# each checked against its digest), and update-m1n1 set to take them.
psboot_asahi_boot() {
    local url rev owner repo token manifest f digest conf
    read -r url rev < /ctx/asahi/psboot-asahi.rev
    owner="${url#https://github.com/}"
    owner="${owner%%/*}"
    repo="${owner,,}/asahiboot"
    token="$(curl -fsSL "https://ghcr.io/token?scope=repository:$repo:pull" | sed -n 's/.*"token":"\([^"]*\)".*/\1/p')"
    manifest="$(curl -fsSL -H "Authorization: Bearer $token" -H 'Accept: application/vnd.oci.image.manifest.v1+json' \
        "https://ghcr.io/v2/$repo/manifests/${rev::12}")"
    mkdir -p "$1"
    for f in m1n1.bin u-boot-nodtb.bin; do
        # Each layer's digest comes before its title.
        digest="$(sed 's/"digest":/\n/g' <<<"$manifest" | grep -F "\"org.opencontainers.image.title\":\"$f\"" |
            grep -o '^"sha256:[0-9a-f]\{64\}"' | tr -d '"')" || { echo "no $f in $repo:${rev::12}" >&2; exit 1; }
        curl -fsSL -H "Authorization: Bearer $token" -o "$1/$f" "https://ghcr.io/v2/$repo/blobs/$digest"
        echo "${digest#sha256:}  $1/$f" | sha256sum -c --quiet
    done
    # The distribution's update-m1n1 names its settings file (Fedora: /etc/sysconfig).
    conf="$(grep -o '/etc/[a-z]*/update-m1n1' "$(command -v update-m1n1)" | sort -u)"
    # update-m1n1 before asahi-scripts 20261205 stores U-Boot's mtime, and gzip fails on /usr's mtime of 0.
    cat > "$conf" <<EOF
M1N1=$1/m1n1.bin
U_BOOT=$1/u-boot-nodtb.bin
DTBS="/usr/lib/modules/*/dtb/apple/t6*.dtb /usr/lib/modules/*/dtb/apple/t81*.dtb"
export GZIP=-n
EOF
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
    if dnf -y install update-m1n1; then
        psboot_asahi_boot /usr/lib/psboot-asahi
    else
        echo "::warning::update-m1n1 does not install on ${ID:-} ${VERSION_ID:-}"
    fi
    rm -f /etc/yum.repos.d/hyperscale-asahi.repo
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
