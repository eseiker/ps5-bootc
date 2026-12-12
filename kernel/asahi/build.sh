#!/bin/bash
# The Apple Silicon kernel as RPMs in an OCI image: Asahi's kernel with Fedora Asahi Remix's 16K config. Runs on
# arm64. STAGING=<dir>: package that compiled tree instead of compiling.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
KDIR="$(dirname "$HERE")"
ROOT="$(dirname "$KDIR")"
W="$(mkdir -p "${1:-$ROOT/work/asahi-kernel}" && cd "${1:-$ROOT/work/asahi-kernel}" && pwd)"

read -r LINUX_TAG LINUX_COMMIT < "$HERE/linux.rev"
# fedora-asahi-7.3.4: the redhat/configs of Fedora Asahi Remix's kernel.
CONFIG_REF="${CONFIG_REF:-377f45eb19d66cbd74e9e56a6f0aee0294677d9a}"
LINUX_REPO="${LINUX_REPO:-https://github.com/AsahiLinux/linux.git}"
CONFIG_REPO="${CONFIG_REPO:-https://gitlab.com/fedora-asahi/kernel-asahi.git}"
KERNEL_IMAGE="${KERNEL_IMAGE:-localhost/asahi-kernel}"
FEDORA_IMAGE="${FEDORA_IMAGE:-quay.io/fedora/fedora:45}"
PODMAN="${PODMAN:-podman}"

if [ -z "${STAGING:-}" ]; then
    echo "=== linux $LINUX_TAG ==="
    rm -rf "$W/linux"
    git clone -q --depth 1 --branch "$LINUX_TAG" "$LINUX_REPO" "$W/linux"
    [ "$(git -C "$W/linux" rev-parse HEAD)" = "$LINUX_COMMIT" ] || { echo "$LINUX_REPO $LINUX_TAG is not $LINUX_COMMIT" >&2; exit 1; }

    echo "=== config from kernel-asahi $CONFIG_REF ==="
    rm -rf "$W/configs"
    git init -q "$W/configs"
    git -C "$W/configs" remote add origin "$CONFIG_REPO"
    git -C "$W/configs" sparse-checkout set redhat/configs
    git -C "$W/configs" fetch -q --depth 1 --filter=blob:none origin "$CONFIG_REF"
    git -C "$W/configs" -c advice.detachedHead=false checkout -q FETCH_HEAD
    (cd "$W/configs/redhat/configs" && RHJOBS="$(nproc)" ARCH_MACH=aarch64-16k bash build_configs.sh kernel fedora)
    cp "$W/configs/redhat/configs/kernel-aarch64-16k-fedora.config" "$W/linux/.config"
    # 7.3.8-1.asahi: one "-" only, as it becomes an RPM version.
    { cat "$HERE/asahi.config"; echo "CONFIG_LOCALVERSION=\"-${LINUX_TAG##*-}.asahi\""; } > "$W/asahi.config"

    echo "=== compile ==="
    mkdir -p "$W/ccache" "$W/staging"
    rm -rf "${W:?}/staging/"*
    "$PODMAN" run --rm \
        -v "$W/linux:/src" -v "$W/staging:/out" -v "$W/ccache:/ccache" -v "$W/asahi.config:/asahi.config:ro" \
        -v "$HERE/compile.sh:/compile.sh:ro" \
        "$FEDORA_IMAGE" bash /compile.sh
    STAGING="$W/staging"
fi

KVER="$(ls "$STAGING/usr/lib/modules")"
echo "=== rpms $KVER ==="
rm -rf "$W/image"
mkdir -p "$W/image/rpm"
"$PODMAN" run --rm \
    -e RPM_RELEASE="${RPM_RELEASE:-0.local}" -e SPEC=kernel-asahi.spec -e TARGET=aarch64 \
    -v "$KDIR:/src:ro" -v "$STAGING:/rootfs:ro" -v "$W/image/rpm:/out" \
    "$FEDORA_IMAGE" bash -c 'dnf -y -q install rpm-build >/dev/null && bash /src/rpm.sh /rootfs /out'

echo "=== image $KERNEL_IMAGE:$KVER ==="
"$PODMAN" build --platform linux/arm64 \
    -t "$KERNEL_IMAGE:$KVER" -t "$KERNEL_IMAGE:latest" \
    --label "org.opencontainers.image.version=$KVER" \
    --label "dev.psboot.images.linux-tag=$LINUX_TAG" \
    --label "dev.psboot.images.config-ref=$CONFIG_REF" \
    ${IMAGE_SOURCE:+--label "org.opencontainers.image.source=$IMAGE_SOURCE"} \
    -f "$KDIR/Containerfile" "$W/image"
echo "$KVER" > "$W/VERSION"
