#!/bin/bash
# The linux-ps5 .deb with apt, offline, against stand-ins for the stock kernel.
# Usage: sudo tests/kernel-pin-deb-test.sh
# shellcheck disable=SC2329 # functions that check runs
set -euo pipefail
# shellcheck source=tests/lib.sh
. "$(dirname "$0")/lib.sh"
[ "${1:-}" = --inside ] || run_inside "${TEST_IMAGE:-docker.io/library/debian:trixie}"

export DEBIAN_FRONTEND=noninteractive
workdir
chmod 755 "$W" # apt fetches as _apt
STOCK=6.12.9-ia

echo "=== fake kernel tree ==="
fake_kernel "$W"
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

fakes() { dpkg-query -W -f '${db:Status-Abbrev} ${Package}\n' 2>/dev/null |
    awk '$1 == "ii" && $2 ~ /^(linux-|needs-)/ { print $2 }' | sort | tr '\n' ' '; }
conffiles() { dpkg-query -W -f '${Conffiles}' linux-ps5 | grep -q /etc/ps5-bt-sync.conf; }
apt_installs() { apt-get -qq install -y "$1" >/dev/null && [ "$(fakes)" = "$2" ]; }
apt_refused() { # <package> <installed after>: not installed, for linux-ps5's conflict, and nothing else changed
    ! apt-get -qq install -y "$1" >"$W/$1.log" 2>&1 &&
        grep -q 'linux-ps5.* Conflicts' "$W/$1.log" && [ "$(fakes)" = "$2" ]
}

echo "=== build-time swap ==="
apt-get -qq install -y linux-image-ia-x64v1 linux-modules-gpu needs-linux-image >/dev/null
# As in build/family-deb.sh.
apt-get -qq install -y "$W"/ps5/linux-ps5_*.deb >/dev/null
got="$(fakes)"
echo "installed: $got"
check "swap leaves only the PS5 kernel and packages that need any kernel" [ "$got" = "linux-ps5 needs-linux-image " ]
check "files are in place" kernel_files_in_place ""
check "the stock kernel is gone" [ ! -e "/usr/lib/modules/$STOCK" ]
check "depmod output is not shipped" [ ! -e "/usr/lib/modules/$KVER/modules.dep" ]
check "dpkg --verify is clean" dpkg --verify linux-ps5
check "files in /etc are conffiles" conffiles

echo "=== layering after the swap ==="
after="linux-ps5 needs-linux-image needs-linux-image2 "
check "needs-linux-image2 installs without a stock kernel" apt_installs needs-linux-image2 "$after"
for p in linux-image-amd64 linux-image-ia-x64v1; do
    check "$p is refused" apt_refused "$p" "$after"
done

exit "$fail"
