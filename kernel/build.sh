#!/bin/bash
# The PS5 kernel as RPMs (Fedora and ALT), a pacman package and a .deb in an OCI image. OGC_TAG: on
# Bazzite's OGC kernel.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
W="$(mkdir -p "${1:-$ROOT/work/kernel}" && cd "${1:-$ROOT/work/kernel}" && pwd)"

UPSTREAM_REPO="${UPSTREAM_REPO:-https://github.com/ps5-linux/ps5-linux-image.git}"
# A commit, bumped by hand: the kernel-builder and, from its build_image.sh, PATCHES_REF.
# kernel.yml reads it from this line.
UPSTREAM_REF="${UPSTREAM_REF:-b2c8533273b28a340125376575710fbd3a95e120}"
PATCHES_REPO="${PATCHES_REPO:-https://github.com/ps5-linux/ps5-linux-patches.git}"
LINUX_REPO="${LINUX_REPO:-https://github.com/gregkh/linux.git}"
KERNEL_IMAGE="${KERNEL_IMAGE:-localhost/ps5-kernel}"
PODMAN="${PODMAN:-podman}"

fetch() { # <url> <ref> <dir>
    rm -rf "$3"
    git init -q "$3"
    git -C "$3" fetch -q --depth 1 "$1" "$2"
    git -C "$3" -c advice.detachedHead=false checkout -q FETCH_HEAD
}

if [ -z "${STAGING:-}" ]; then
    echo "=== ps5-linux-image $UPSTREAM_REF ==="
    fetch "$UPSTREAM_REPO" "$UPSTREAM_REF" "$W/ps5-linux-image"
    if [ -z "${PATCHES_REF:-}" ]; then
        PATCHES_REF="$(sed -nE 's/^PATCHES_REF="([^"]+)".*/\1/p' \
            "$W/ps5-linux-image/build_image.sh")"
    fi
    [ -n "$PATCHES_REF" ] || { echo "no PATCHES_REF" >&2; exit 1; }

    echo "=== ps5-linux-patches $PATCHES_REF ==="
    fetch "$PATCHES_REPO" "$PATCHES_REF" "$W/patches"
    LINUX_TAG="v$(sed -nE 's/^# Linux\/[^ ]+ ([0-9]+\.[0-9]+(\.[0-9]+)?) .*/\1/p' \
        "$W/patches/.config" | head -1)"

    echo "=== linux $LINUX_TAG ==="
    rm -rf "$W/linux"
    git clone -q --depth 1 --branch "$LINUX_TAG" "$LINUX_REPO" "$W/linux"
    for p in "$W"/patches/*.patch "$HERE"/patches/*.patch; do
        echo "applying $(basename "$p")"
        git -C "$W/linux" apply --exclude=Makefile "$p"
    done
    fragments=("$HERE/bootc.config")
    if [ -n "${OGC_TAG:-}" ]; then
        echo "=== merge into $OGC_TAG ==="
        "$HERE/ogc/merge.sh" "$W/linux" "$OGC_TAG"
        # 7.3.5-ogc3.ps5: one "-" only, as it becomes an RPM version.
        { cat "$HERE/ogc/ogc.config"
          echo "CONFIG_LOCALVERSION=\"-${OGC_TAG##*-}.ps5\""; } > "$W/ogc.config"
        fragments+=("$W/ogc.config")
    fi
    cp "$W/patches/.config" "$W/linux/.config"
    (cd "$W/linux" && scripts/kconfig/merge_config.sh -m .config "${fragments[@]}")

    echo "=== compile ==="
    "$PODMAN" build -t localhost/ps5-kernel-builder \
        -f "$W/ps5-linux-image/docker/kernel-builder/Dockerfile" "$W/ps5-linux-image"
    mkdir -p "$W/out" "$W/ccache"
    "$PODMAN" run --rm \
        -v "$W/linux:/src" -v "$W/out:/out" -v "$W/ccache:/ccache" \
        -v "$W/patches:/ps5-linux-patches" \
        localhost/ps5-kernel-builder
    STAGING="$W/out/staging"
    # olddefconfig drops options whose dependencies are missing.
    missing="$(cat "${fragments[@]}" | grep '^CONFIG_.*=' | grep -vxFf "$STAGING/.config" || true)"
    [ -z "$missing" ] || { echo "dropped by olddefconfig:" >&2; echo "$missing" >&2; exit 1; }
fi

echo "=== repack $STAGING ==="
rm -rf "$W/rootfs"
"$HERE/repack.sh" "$STAGING" "$W/rootfs"

KVER="$(ls "$W/rootfs/usr/lib/modules")"
echo "=== stage-1 and installer initramfs ==="
"$ROOT/stage1/build.sh" "$W/rootfs/usr/lib/ps5-boot/stage1.img" \
    "$W/rootfs/usr/lib/ps5-boot/installer.img" "$W/rootfs/usr/lib/modules/$KVER"
install -D -m 0755 "$W/rootfs/usr/lib/ps5-boot/ps5-bootc-install" "$W/rootfs/usr/bin/ps5-bootc-install"
# For `ps5boot load` before a reboot.
install -D -m 0755 "$W/rootfs/usr/lib/ps5-boot/ps5boot" "$W/rootfs/usr/libexec/ps5/ps5boot"
rm "$W/rootfs/usr/lib/ps5-boot/ps5-bootc-install" "$W/rootfs/usr/lib/ps5-boot/ps5boot"

echo "=== rpms ==="
rm -rf "$W/image"
mkdir -p "$W/image/rpm" "$W/image/alt"
"$PODMAN" run --rm \
    -e RPM_RELEASE="${RPM_RELEASE:-0.local}" \
    -v "$HERE:/src:ro" -v "$W/rootfs:/rootfs:ro" -v "$W/image/rpm:/out" -v "$W/image/alt:/alt" \
    "${RPMBUILD_IMAGE:-quay.io/fedora/fedora:45}" \
    bash -c 'dnf -y -q install rpm-build >/dev/null && bash /src/rpm.sh /rootfs /out &&
        SPEC=kernel-image-ps5.spec bash /src/rpm.sh /rootfs /alt'

echo "=== pacman package ==="
# Arch has amd64 images only; the package holds no compiled code either.
mkdir -p "$W/image/pacman"
"$PODMAN" run --rm --platform linux/amd64 \
    -e RELEASE="${RPM_RELEASE:-0.local}" \
    -v "$HERE:/src:ro" -v "$W/rootfs:/rootfs:ro" -v "$W/image/pacman:/out" \
    "${PACMAN_IMAGE:-docker.io/library/archlinux:base}" \
    bash /src/pacman.sh /rootfs /out

echo "=== deb ==="
mkdir -p "$W/image/deb"
"$PODMAN" run --rm --platform linux/amd64 \
    -e RELEASE="${RPM_RELEASE:-0.local}" \
    -v "$HERE:/src:ro" -v "$W/rootfs:/rootfs:ro" -v "$W/image/deb:/out" \
    "${DEB_IMAGE:-docker.io/library/debian:trixie}" \
    bash /src/deb.sh /rootfs /out

echo "=== image $KERNEL_IMAGE:$KVER ==="
"$PODMAN" build --platform linux/amd64 \
    -t "$KERNEL_IMAGE:$KVER" -t "$KERNEL_IMAGE:latest" \
    --label "org.opencontainers.image.version=$KVER" \
    --label "dev.ps5-bootc.patches-ref=${PATCHES_REF:-unknown}" \
    ${OGC_TAG:+--label "dev.ps5-bootc.ogc-tag=$OGC_TAG"} \
    ${IMAGE_SOURCE:+--label "org.opencontainers.image.source=$IMAGE_SOURCE"} \
    -f "$HERE/Containerfile" "$W/image"
echo "$KVER" > "$W/VERSION"
