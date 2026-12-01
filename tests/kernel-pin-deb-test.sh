#!/bin/bash
# kernel-pin-test.sh for the linux-ps5 .deb: in a throwaway Debian
# container, offline, with stand-ins for the stock kernel from a local repo.
# Usage: sudo tests/kernel-pin-deb-test.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"

if [ "${1:-}" != --inside ]; then
    PODMAN="${PODMAN:-podman}"
    exec "$PODMAN" run --rm --platform linux/amd64 -v "$ROOT:/src:ro" \
        "${TEST_IMAGE:-docker.io/library/debian:trixie}" \
        bash /src/tests/kernel-pin-deb-test.sh --inside
fi

export DEBIAN_FRONTEND=noninteractive
W="$(mktemp -d)"
chmod 755 "$W" # apt fetches as _apt
trap 'rm -rf "$W"' EXIT
STOCK=6.12.9-ia
KVER=7.3.3-ps5

echo "=== fake kernel tree ==="
# shellcheck source=tests/fake-kernel.sh
. "$HERE/fake-kernel.sh"
fake_kernel "$W" "$KVER"
RELEASE=1 bash "$ROOT/kernel/deb.sh" "$W/rootfs" "$W/ps5" >/dev/null

echo "=== stand-in packages ==="
mkdir -p "$W/repo"
fake() { # <name> [control lines...]
    local n="$1" d="$W/fake-$1" l
    shift
    mkdir -p "$d/DEBIAN" "$d/usr/share/$n"
    echo "$n" > "$d/usr/share/$n/$n"
    {
        printf 'Package: %s\nVersion: 1\nArchitecture: amd64\nMaintainer: test\nDescription: %s\n' "$n" "$n"
        for l in "$@"; do echo "$l"; done
    } > "$d/DEBIAN/control"
    dpkg-deb --root-owner-group -b "$d" "$W/repo/$n.deb" >/dev/null
}
# DaemonCores' kernel, with its image, for the swap to take away.
mkdir -p "$W/fake-linux-image-ia-x64v1/usr/lib/modules/$STOCK"
echo vmlinuz > "$W/fake-linux-image-ia-x64v1/usr/lib/modules/$STOCK/vmlinuz"
fake linux-image-ia-x64v1 "Provides: daemoncores-kernel, linux-image, linux-image-$STOCK" "Conflicts: daemoncores-kernel"
fake linux-modules-gpu "Depends: linux-image-$STOCK"
fake linux-image-amd64
fake needs-linux-image "Depends: linux-image"
fake needs-linux-image2 "Depends: linux-image"
(cd "$W/repo" && for f in *.deb; do
    dpkg-deb -f "$f"
    printf 'Filename: ./%s\nSize: %s\nSHA256: %s\n\n' "$f" "$(stat -c %s "$f")" "$(sha256sum "$f" | cut -d' ' -f1)"
done) > "$W/repo/Packages"
rm -f /etc/apt/sources.list.d/* /etc/apt/sources.list
echo "deb [trusted=yes] file:$W/repo ./" > /etc/apt/sources.list.d/fake.list
apt-get -qq update 2>/dev/null # warns about the missing compressed indexes

fail=0
check() { # <description> <condition result>
    if [ "$2" = 0 ]; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi
}
fakes() { dpkg-query -W -f '${db:Status-Abbrev} ${Package}\n' 2>/dev/null |
    awk '$1 == "ii" && $2 ~ /^(linux-|needs-)/ { print $2 }' | sort | tr '\n' ' '; }

echo "=== build-time swap ==="
apt-get -qq install -y linux-image-ia-x64v1 linux-modules-gpu needs-linux-image >/dev/null
# As in build/family-deb.sh.
apt-get -qq install -y "$W"/ps5/linux-ps5_*.deb >/dev/null
got="$(fakes)"
echo "installed: $got"
check "swap leaves only the PS5 kernel and packages that need any kernel" \
    "$([ "$got" = "linux-ps5 needs-linux-image " ]; echo $?)"
check "files are in place" "$([ -f "/usr/lib/modules/$KVER/vmlinuz" ] &&
    [ -f "/usr/lib/modules/$KVER/extra/ps5-iw620/moal.ko" ] &&
    [ -f /usr/lib/ps5-boot/stage1.img ] &&
    [ -x /usr/libexec/ps5/ps5-bt-quiet ] &&
    [ ! -e "/usr/lib/modules/$STOCK" ]; echo $?)"
check "depmod output is not shipped" "$([ ! -e "/usr/lib/modules/$KVER/modules.dep" ]; echo $?)"
check "dpkg --verify is clean" "$(dpkg --verify linux-ps5; echo $?)"
check "files in /etc are conffiles" "$(dpkg-query -W -f '${Conffiles}' linux-ps5 | grep -q /etc/ps5-bt-sync.conf; echo $?)"

echo "=== layering after the swap ==="
check "needs-linux-image2 installs without a stock kernel" \
    "$(apt-get -qq install -y needs-linux-image2 >/dev/null && [ "$(fakes)" = "linux-ps5 needs-linux-image needs-linux-image2 " ]; echo $?)"
for p in linux-image-amd64 linux-image-ia-x64v1; do
    check "$p is refused" "$(! apt-get -qq install -y "$p" >"$W/$p.log" 2>&1 &&
        grep -q 'linux-ps5.* Conflicts' "$W/$p.log" && [ "$(fakes)" = "linux-ps5 needs-linux-image needs-linux-image2 " ]; echo $?)"
done

exit $fail
