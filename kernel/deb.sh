#!/bin/bash
# The linux-ps5 .deb from the repack.sh output, for the Debian variants
# (build/family-deb.sh): the same files as linux-ps5 for pacman. Protected,
# and in conflict with Debian's and DaemonCores' kernels, so apt swaps the
# stock kernel out and will not take ours away for one.
# Usage: deb.sh <rootfs> <out-dir>   Env: RELEASE (default: 0.local)
set -euo pipefail

R="$(cd "$1" && pwd)"
OUT="$(mkdir -p "$2" && cd "$2" && pwd)"

KVER="$(ls "$R/usr/lib/modules")"
[ "$(echo "$KVER" | wc -w)" -eq 1 ] || { echo "expected one kernel in $R/usr/lib/modules" >&2; exit 1; }
[ -f "$R/usr/lib/modules/$KVER/vmlinuz" ] || { echo "no vmlinuz for $KVER" >&2; exit 1; }
# "-" separates the Debian revision: 7.3.5-ogc3.ps5 -> 7.3.5+ogc3.ps5-1.
VERSION="${KVER//-/+}-${RELEASE:-0.local}"

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
cp -a "$R/." "$T/"
# depmod writes these in the image build. Same list as rpm.sh.
rm -f "$T/usr/lib/modules/$KVER"/modules.{alias,alias.bin,builtin.alias.bin,builtin.bin,dep,dep.bin,devname,softdep,symbols,symbols.bin,weakdep}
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
Description: Linux $KVER with the PlayStation 5 patches, helpers and stage-1
EOF
dpkg-deb --root-owner-group -Zxz -b "$T" "$OUT/linux-ps5_${VERSION}_amd64.deb"
