#!/bin/bash
# The linux-ps5 .deb from repack.sh's output: the same files as the pacman package.
# Usage: deb.sh <rootfs> <out-dir>   Env: RELEASE (default: 0.local)
set -euo pipefail

# shellcheck source=kernel/package.sh
. "$(dirname "$0")/package.sh"
R="$(cd "$1" && pwd)"
OUT="$(mkdir -p "$2" && cd "$2" && pwd)"

KVER="$(package_kver "$R")"
# "-" separates the Debian revision: 7.3.5-ogc3.ps5 -> 7.3.5+ogc3.ps5-1.
VERSION="${KVER//-/+}-${RELEASE:-0.local}"

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
cp -a "$R/." "$T/"
rm -f "${DEPMOD_FILES[@]/#/$T/usr/lib/modules/$KVER/}"
mkdir "$T/DEBIAN"
if [ -d "$T/etc" ]; then
    (cd "$T" && find etc -type f | sort | sed 's#^#/#') > "$T/DEBIAN/conffiles"
fi
cat > "$T/DEBIAN/control" <<EOF
Package: linux-ps5
Version: $VERSION
Architecture: amd64
Maintainer: ps5-bootc
Section: kernel
Priority: optional
Protected: yes
Installed-Size: $(du -sk --exclude=DEBIAN "$T" | cut -f1)
Provides: linux-image, linux-image-$KVER
Conflicts: daemoncores-kernel, linux-image-amd64, linux-image-cloud-amd64, linux-image-rt-amd64, linux-headers-amd64
Description: Linux $KVER with the PlayStation 5 patches, helpers and psboot
EOF
dpkg-deb --root-owner-group -Zxz -b "$T" "$OUT/linux-ps5_${VERSION}_amd64.deb"
