#!/bin/bash
# Runs what the installer calls inside the installer initramfs.
# Usage: sudo tests/installer-test.sh <installer.img> [<image>]   (needs network)
set -euo pipefail
PODMAN="${PODMAN:-podman}"
IMG="$(realpath "$1")"
# The image to look up: by default the owner in Cargo.toml's bazzite.
repo="$(sed -n 's|^repository = "https://github.com/\(.*\)"|\1|p' "$(dirname "$0")/../Cargo.toml")"
LOOKUP="${2:-ghcr.io/$(echo "${repo%%/*}" | tr '[:upper:]' '[:lower:]')/ps5-bazzite:latest}"
W="$(mktemp -d)"
IMAGE="localhost/ps5-bootc-installer-test:$$"
trap 'rm -rf "$W"; "$PODMAN" rmi -f "$IMAGE" > /dev/null 2>&1' EXIT
mkdir "$W/r"
(cd "$W/r" && zstd -dc "$IMG" | cpio -id --quiet)
for f in init modules/installer.list usr/bin/ps5-bootc-install; do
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
    ps5-bootc-install --help | head -1
    ps5-bootc-install install "$LOOKUP" --dry-run
    # The installer itself, as far as a container goes: its settings,
    # ghcr.io and its log on port 8085.
    printf "image=%s\\ndryrun=1\\n" "$LOOKUP" > /ps5-bootc-install.conf
    PS5_BOOTC_INSTALL_NET=eth0 ps5-bootc-install auto LABEL=ps5root-m2
    for _ in 1 2 3 4 5; do wget -q -O /tmp/page http://127.0.0.1:8085/ && break; sleep 1; done
    grep "dryrun: ghcr.io work" /tmp/page
'
# As a container's root file system, for its /dev, /proc and DNS.
tar -C "$W/r" -c . | "$PODMAN" import -q - "$IMAGE" > /dev/null
"$PODMAN" run --rm -e LOOKUP="$LOOKUP" "$IMAGE" /bin/busybox sh -euc "$check"
echo "=== installer initramfs ok ==="
