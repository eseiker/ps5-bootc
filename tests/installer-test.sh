#!/bin/bash
# Runs what the installer calls inside the installer initramfs.
# Usage: sudo tests/installer-test.sh <installer.img>   (needs network)
set -euo pipefail
PODMAN="${PODMAN:-podman}"
IMG="$(realpath "$1")"
W="$(mktemp -d)"
trap 'rm -rf "$W"' EXIT
mkdir "$W/r"
(cd "$W/r" && zstd -dc "$IMG" | cpio -id --quiet)
for f in init installer/modules.list usr/bin/ps5-m2-install; do
    [ -e "$W/r/$f" ] || { echo "missing /$f" >&2; exit 1; }
done
check='
    /bin/busybox mkdir -p /usr/bin /usr/sbin /sbin
    /bin/busybox --install -s
    export PATH=/bin:/sbin:/usr/bin:/usr/sbin
    e2fsck -V 2>&1 | head -1
    tune2fs 2>&1 | head -1 || true
    resize2fs 2>&1 | head -1 || true
    wpa_supplicant -v | head -1
    ps5-m2-install --help | head -1
    ps5-m2-install install ghcr.io/eseiker/ps5-bazzite:latest --dry-run
    # The installer itself, as far as a container goes: its settings,
    # ghcr.io and its log on port 80.
    printf "image=ghcr.io/eseiker/ps5-bazzite:latest\\ndryrun=1\\n" > /ps5-install.conf
    PS5_M2_NET=eth0 ps5-m2-install auto LABEL=ps5root-m2
    for _ in 1 2 3 4 5; do wget -q -O /tmp/page http://127.0.0.1/ && break; sleep 1; done
    grep "dryrun: ghcr.io work" /tmp/page
'
# The container's DNS and /dev/null, for the chroot.
# shellcheck disable=SC2016 # $CHECK expands in the container
"$PODMAN" run --rm --platform linux/amd64 -v "$W/r:/r" -e CHECK="$check" docker.io/library/alpine:3.24 \
    sh -c 'cp /etc/resolv.conf /r/etc/resolv.conf && cp -a /dev/null /dev/urandom /r/dev/ &&
        exec chroot /r /bin/busybox sh -euc "$CHECK"'
echo "=== installer initramfs ok ==="
