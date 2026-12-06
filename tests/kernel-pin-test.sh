#!/bin/bash
# The kernel-ps5 RPMs with dnf: the swap drops the stock kernel and its kmods,
# keeps what needs "a kernel", and later refuses anything that needs the stock one.
# Usage: sudo tests/kernel-pin-test.sh
# shellcheck disable=SC2329 # functions that check runs
set -euo pipefail
# shellcheck source=tests/lib.sh
. "$(dirname "$0")/lib.sh"
[ "${1:-}" = --inside ] ||
    run_inside "${TEST_IMAGE:-quay.io/fedora/fedora:45}" 'dnf -y -q install rpm-build createrepo_c >/dev/null'

workdir
STOCK=6.17.9-300.fc44.x86_64

echo "=== fake kernel tree ==="
fake_kernel "$W"
RPM_RELEASE=1.test bash "$ROOT/kernel/rpm.sh" "$W/rootfs" "$W/ps5" >/dev/null 2>"$W/rpmbuild.log" ||
    { cat "$W/rpmbuild.log" >&2; exit 1; }

echo "=== stand-in packages ==="
fake() { fake_rpm "$W" "$@"; }
fake kernel-core 6.17.9 300.fc44 "Provides: kernel = 6.17.9-300.fc44" \
    "Provides: kernel-uname-r = $STOCK" "Provides: kernel-core-uname-r = $STOCK"
fake kernel-modules-core 6.17.9 300.fc44 "Requires: kernel-core-uname-r = $STOCK" \
    "Provides: kernel-modules-core-uname-r = $STOCK"
fake kernel-modules 6.17.9 300.fc44 "Requires: kernel-modules-core-uname-r = $STOCK" \
    "Provides: kernel-modules-uname-r = $STOCK"
fake kernel 6.17.9 300.fc44 "Requires: kernel-core-uname-r = $STOCK" "Requires: kernel-modules-uname-r = $STOCK"
fake kernel-devel 6.17.9 300.fc44 "Provides: kernel-devel-uname-r = $STOCK"
fake kernel-devel-matched 6.17.9 300.fc44 "Requires: kernel-core = 6.17.9-300.fc44" \
    "Requires: kernel-devel = 6.17.9-300.fc44"
fake kmod-v4l2loopback 0.13 1.fc44 "Requires: kernel-uname-r = $STOCK"
fake akmods 0.6 1.fc44 "Requires: kernel-devel-matched"
fake needs-kernel 1 1 "Requires: kernel"
fake needs-kernel-modules 1 1 "Requires: kernel-modules"
createrepo_c -q "$W/repo"

DNF=(dnf -y -q --releasever 45 --setopt=reposdir=/dev/null --setopt=protect_running_kernel=False
     --repofrompath "fake,file://$W/repo" --nogpgcheck)
newroot() { # a root holding the given stand-in packages
    local r
    r="$(mktemp -d -p "$W")"
    mkdir -p "$r/etc"
    rpm --root "$r" -i --nodigest --nosignature "$@" >/dev/null
    echo "$r"
}
installed() { rpm --root "$1" -qa --qf '%{NAME}\n' | sort | tr '\n' ' '; }

echo "=== build-time swap ==="
cd "$W/repo/x86_64"
r="$(newroot kernel-6*.rpm kernel-core-*.rpm kernel-modules-6*.rpm kernel-modules-core-*.rpm \
    kmod-v4l2loopback-*.rpm needs-kernel-1*.rpm needs-kernel-modules-*.rpm)"
cd /
"${DNF[@]}" --installroot "$r" --disablerepo='*' install --allowerasing "$W"/ps5/*.rpm >/dev/null
got="$(installed "$r")"
echo "installed: $got"
check "swap leaves only the PS5 kernel and packages that need any kernel" \
    [ "$got" = "kernel-ps5 kernel-ps5-core kernel-ps5-modules needs-kernel needs-kernel-modules ps5-platform " ]
check "files are in place" kernel_files_in_place "$r"
check "depmod output is not shipped" [ ! -e "$r/usr/lib/modules/$KVER/modules.dep" ]
check "rpm -V is clean" rpm --root "$r" -V kernel-ps5 kernel-ps5-core kernel-ps5-modules ps5-platform
check "ps5-platform is protected" grep -qx ps5-platform "$r/etc/dnf/protected.d/ps5-platform.conf"

echo "=== layering after the swap ==="
base="$(newroot "$W"/ps5/*.rpm)"
layer() { # <package>: 0 installed, 99 installed with the stock kernel, else refused
    local r="$W/layer-$1" rc=0
    cp -a "$base" "$r"
    "${DNF[@]}" --installroot "$r" --repo fake install "$1" >"$W/layer-$1.log" 2>&1 || rc=$?
    if [ "$rc" = 0 ] && rpm --root "$r" -q kernel-core >/dev/null 2>&1; then rc=99; fi
    echo "$rc"
}
for p in needs-kernel needs-kernel-modules; do
    check "$p installs without the stock kernel" installs "$p"
done
for p in kmod-v4l2loopback akmods kernel kernel-core; do
    check "$p is refused" refused "$p"
done

exit "$fail"
