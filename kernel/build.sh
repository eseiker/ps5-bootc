#!/bin/bash
# Builds the PS5 kernel, packages it as RPMs (kernel-ps5.spec) and puts
# them in an OCI image that every variant installs from.
#
# The compile step reuses docker/kernel-builder from ps5-linux-image, so
# its out-of-tree wifi driver and PS5 helpers stay in step with upstream.
#
# With OGC_TAG, the PS5 patches are merged into that OGC kernel, the one
# Bazzite ships (kernel/ogc/merge.sh), and kernel/ogc/ogc.config is added.
#
# Usage: kernel/build.sh [workdir]
# Env:
#   UPSTREAM_REPO  ps5-linux-image git URL
#   UPSTREAM_REF   ps5-linux-image branch or tag (default: main)
#   PATCHES_REF    ps5-linux-patches ref (default: the one UPSTREAM_REF pins)
#   OGC_TAG        OGC linux tag to build on, for example v7.3.5-ogc3
#                  (default: none, plain ps5-linux-patches)
#   STAGING        skip the compile and repack this existing staging dir
#   KERNEL_IMAGE   output image name (default: localhost/ps5-kernel)
#   RPM_RELEASE    RPM release, no "-" (default: 0.local)
#   RPMBUILD_IMAGE image that runs rpmbuild (default: quay.io/fedora/fedora:45)
#   PODMAN         container engine (default: podman)
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
W="$(mkdir -p "${1:-$ROOT/work/kernel}" && cd "${1:-$ROOT/work/kernel}" && pwd)"

UPSTREAM_REPO="${UPSTREAM_REPO:-https://github.com/ps5-linux/ps5-linux-image.git}"
UPSTREAM_REF="${UPSTREAM_REF:-main}"
PATCHES_REPO="${PATCHES_REPO:-https://github.com/ps5-linux/ps5-linux-patches.git}"
LINUX_REPO="${LINUX_REPO:-https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git}"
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
    for p in "$W"/patches/*.patch; do
        echo "applying $(basename "$p")"
        git -C "$W/linux" apply --exclude=Makefile "$p"
    done
    fragments=("$HERE/bootc.config")
    if [ -n "${OGC_TAG:-}" ]; then
        echo "=== merge into $OGC_TAG ==="
        "$HERE/ogc/merge.sh" "$W/linux" "$OGC_TAG"
        # uname -r: 7.3.5-ogc3.ps5. One "-" only: the RPMs provide
        # kernel-uname-r = <uname -r>, and an RPM version takes no more.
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
    for f in "${fragments[@]}"; do
        "$HERE/check-config.sh" "$STAGING/.config" "$f"
    done
fi

echo "=== repack $STAGING ==="
rm -rf "$W/rootfs"
"$HERE/repack.sh" "$STAGING" "$W/rootfs"

KVER="$(ls "$W/rootfs/usr/lib/modules")"
echo "=== stage-1 and installer initramfs ==="
# The installer carries this kernel's network modules.
"$ROOT/stage1/build.sh" "$W/rootfs/usr/lib/ps5-boot/stage1.img" \
    "$W/rootfs/usr/lib/ps5-boot/installer.img" "$W/rootfs/usr/lib/modules/$KVER"

echo "=== rpms ==="
# rpmbuild from Fedora, whatever the build host is. The packages hold no
# compiled code, so the container runs natively and rpmbuild --target
# x86_64 just labels them.
rm -rf "$W/image"
mkdir -p "$W/image/rpm"
"$PODMAN" run --rm \
    -e RPM_RELEASE="${RPM_RELEASE:-0.local}" \
    -v "$HERE:/src:ro" -v "$W/rootfs:/rootfs:ro" -v "$W/image/rpm:/out" \
    "${RPMBUILD_IMAGE:-quay.io/fedora/fedora:45}" \
    bash -c 'dnf -y -q install rpm-build >/dev/null && bash /src/rpm.sh /rootfs /out'

echo "=== image $KERNEL_IMAGE:$KVER ==="
"$PODMAN" build --platform linux/amd64 \
    -t "$KERNEL_IMAGE:$KVER" -t "$KERNEL_IMAGE:latest" \
    --label "org.opencontainers.image.version=$KVER" \
    --label "dev.ps5-bootc.patches-ref=${PATCHES_REF:-unknown}" \
    ${OGC_TAG:+--label "dev.ps5-bootc.ogc-tag=$OGC_TAG"} \
    ${IMAGE_SOURCE:+--label "org.opencontainers.image.source=$IMAGE_SOURCE"} \
    -f "$HERE/Containerfile" "$W/image"
echo "$KVER" > "$W/VERSION"
