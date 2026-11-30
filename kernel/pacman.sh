#!/bin/bash
# Builds the linux-ps5 pacman package from the repack.sh output, for the
# Arch Linux variants (build/family-pacman.sh). Packed by hand with bsdtar
# the way makepkg does it, as ps5-linux-image's kernel-builder-arch does:
# makepkg will not run as root, and there is nothing to build.
#
# One package holds what the RPMs split into kernel-ps5-core, -modules and
# ps5-platform. It provides "linux" and conflicts with it, so pacman swaps
# the stock kernel out and will not pull it back in.
#
# Needs bsdtar and zstd; build.sh runs it in an Arch container.
# Usage: pacman.sh <rootfs> <out-dir>
# Env:
#   RELEASE  release, as for the RPMs; pkgrel is the part before the
#            first "." (default: 0.local)
set -euo pipefail

R="$(cd "$1" && pwd)"
OUT="$(mkdir -p "$2" && cd "$2" && pwd)"

KVER="$(ls "$R/usr/lib/modules")"
[ "$(echo "$KVER" | wc -w)" -eq 1 ] || { echo "expected one kernel in $R/usr/lib/modules" >&2; exit 1; }
[ -f "$R/usr/lib/modules/$KVER/vmlinuz" ] || { echo "no vmlinuz for $KVER" >&2; exit 1; }
# pkgver takes no "-": 7.3.5-ogc3.ps5 -> 7.3.5_ogc3.ps5, as Arch's own
# kernels do (6.17.9.arch1).
PKGVER="${KVER//-/_}"
PKGREL="${RELEASE:-0.local}"
PKGREL="${PKGREL%%.*}"
case "$PKGREL" in ''|*[!0-9]*) echo "pkgrel must be a number, got '$PKGREL'" >&2; exit 1 ;; esac

# depmod writes these in the image build (kmod's pacman hook would too),
# so the package does not ship them. Same list as rpm.sh.
excludes=()
for f in modules.alias modules.alias.bin modules.builtin.alias.bin modules.builtin.bin \
    modules.dep modules.dep.bin modules.devname modules.softdep \
    modules.symbols modules.symbols.bin modules.weakdep; do
    excludes+=(--exclude "usr/lib/modules/$KVER/$f")
done

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
{
    echo "pkgname = linux-ps5"
    echo "pkgbase = linux-ps5"
    echo "pkgver = $PKGVER-$PKGREL"
    echo "pkgdesc = Linux kernel $KVER with the PlayStation 5 patches, helpers and stage-1"
    echo "url = https://github.com/ps5-linux/ps5-linux-patches"
    echo "builddate = ${SOURCE_DATE_EPOCH:-$(date -u +%s)}"
    echo "packager = ps5-bootc"
    echo "size = $(du -sb "$R" | cut -f1)"
    echo "arch = x86_64"
    # See kernel-ps5.spec for the ps5-platform licenses.
    echo "license = GPL-2.0-only"
    echo "license = MIT"
    echo "license = Apache-2.0"
    echo "license = LicenseRef-Not-Stated"
    echo "provides = linux=${KVER%%-*}"
    # Every Arch kernel, and headers that would make dkms build modules
    # for another kernel. Drop linux-headers once there is a
    # linux-ps5-headers.
    for c in linux linux-lts linux-zen linux-hardened linux-rt linux-rt-lts linux-headers; do
        echo "conflict = $c"
    done
    # Files users may edit, as %config(noreplace) for the RPMs.
    if [ -d "$R/etc" ]; then
        (cd "$R" && find etc -type f | sort) | sed 's/^/backup = /'
    fi
} > "$T/.PKGINFO"

cd "$R"
entries=(*)
# Owned by root whoever runs this; makepkg runs under fakeroot for that.
own=(--uid 0 --gid 0 --uname root --gname root)
LANG=C bsdtar -czf "$T/.MTREE" --format=mtree "${own[@]}" "${excludes[@]}" \
    --options='!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link' \
    -C "$T" .PKGINFO -C "$R" "${entries[@]}"
PKG="$OUT/linux-ps5-$PKGVER-$PKGREL-x86_64.pkg.tar.zst"
LANG=C bsdtar -cf - "${own[@]}" "${excludes[@]}" \
    -C "$T" .PKGINFO .MTREE -C "$R" "${entries[@]}" | zstd -q -c -T0 > "$PKG"
ls -l "$PKG"
