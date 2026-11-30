#!/bin/bash
# Checks that the installer initramfs (stage1/build.sh, second image)
# holds what stage1/installer/run and ps5-m2-install call, and that it
# runs there: bash, curl with its CA list against ghcr.io, zstd,
# e2fsprogs, lsblk, findmnt, wpa_supplicant, on stage-1's busybox.
# Usage: sudo tests/installer-test.sh <installer.img>   (needs network)
set -euo pipefail
PODMAN="${PODMAN:-podman}"
IMG="$(realpath "$1")"
W="$(mktemp -d)"
trap 'rm -rf "$W"' EXIT
mkdir "$W/r"
(cd "$W/r" && zstd -dc "$IMG" | cpio -id --quiet)
for f in init installer/run installer/udhcpc installer/modules.list usr/bin/ps5-m2-install \
    etc/ssl/certs/ca-certificates.crt; do
    [ -e "$W/r/$f" ] || { echo "missing /$f" >&2; exit 1; }
done
# shellcheck disable=SC2016 # runs in the chroot
check='
    /bin/busybox mkdir -p /usr/bin /usr/sbin /sbin
    /bin/busybox --install -s
    export PATH=/bin:/sbin:/usr/bin:/usr/sbin
    bash -c "echo bash \$BASH_VERSION"
    curl --version | head -1
    zstd --version
    e2fsck -V 2>&1 | head -1
    lsblk --version
    findmnt --version
    tune2fs 2>&1 | head -1 || true
    resize2fs 2>&1 | head -1 || true
    wpa_supplicant -v | head -1
    bash /usr/bin/ps5-m2-install --help | head -2 || true
    curl -fsS -o /dev/null -w "ghcr.io token: HTTP %{http_code}\n" \
        "https://ghcr.io/token?scope=repository:eseiker/ps5-bazzite-disk:pull&service=ghcr.io"
'
# The container's DNS, for the chroot.
# shellcheck disable=SC2016 # $CHECK expands in the container
"$PODMAN" run --rm --platform linux/amd64 -v "$W/r:/r" -e CHECK="$check" docker.io/library/alpine:3.24 \
    sh -c 'cp /etc/resolv.conf /r/etc/resolv.conf && exec chroot /r /bin/busybox sh -euc "$CHECK"'
echo "=== installer initramfs ok ==="
