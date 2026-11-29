#!/bin/bash
# Tests the kernel-ps5 RPMs without a kernel build or a bootc image.
#
# Builds the RPMs from a fake kernel tree with kernel/repack.sh and
# kernel/rpm.sh, plus empty stand-ins for the stock Fedora kernel and for
# packages that depend on it. Then checks with dnf, in throwaway install
# roots, that:
#   - the build-time swap (as in build/family-rpm.sh) removes the stock
#     kernel and its kmods but keeps packages that only need "a kernel";
#   - afterwards, a package that needs "a kernel" installs without the
#     stock kernel, and anything that needs the stock kernel is refused.
#
# Runs in a Fedora container; inside it, the same script runs with --inside.
# Usage: sudo tests/kernel-pin-test.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"

if [ "${1:-}" != --inside ]; then
    PODMAN="${PODMAN:-podman}"
    exec "$PODMAN" run --rm -v "$ROOT:/src:ro" \
        "${TEST_IMAGE:-quay.io/fedora/fedora:45}" \
        bash -c 'dnf -y -q install rpm-build createrepo_c >/dev/null && bash /src/tests/kernel-pin-test.sh --inside'
fi

W="$(mktemp -d)"
trap 'rm -rf "$W"' EXIT
STOCK=6.17.9-300.fc44.x86_64
KVER=7.3.3-ps5

echo "=== fake kernel tree ==="
S="$W/staging"
M="$S/lib/modules/$KVER"
mkdir -p "$M/kernel/drivers/gpu" "$M/extra/ps5-iw620" "$S/boot" "$S/usr/local/sbin" \
    "$S/etc/systemd/system/multi-user.target.wants" "$S/etc/modprobe.d" "$S/etc/modules-load.d"
echo ko > "$M/kernel/drivers/gpu/amdgpu.ko.xz"
echo ko > "$M/extra/ps5-iw620/moal.ko"
for f in modules.order modules.builtin modules.builtin.modinfo modules.dep modules.dep.bin modules.alias; do
    echo x > "$M/$f"
done
echo bzImage > "$S/boot/bzImage"
echo map > "$S/System.map"
echo config > "$S/.config"
printf '#!/bin/sh\n' > "$S/usr/local/sbin/ps5-bt-quiet"
chmod +x "$S/usr/local/sbin/ps5-bt-quiet"
printf '[Service]\nExecStart=/usr/local/sbin/ps5-bt-quiet\n' > "$S/etc/systemd/system/ps5-bt-quiet.service"
ln -s ../ps5-bt-quiet.service "$S/etc/systemd/system/multi-user.target.wants/ps5-bt-quiet.service"
echo 'options moal x' > "$S/etc/modprobe.d/moal.conf"
echo moal > "$S/etc/modules-load.d/moal"
bash "$ROOT/kernel/repack.sh" "$S" "$W/rootfs"
mkdir -p "$W/rootfs/usr/lib/ps5-boot"
echo stage1 > "$W/rootfs/usr/lib/ps5-boot/stage1.img"
RPM_RELEASE=1.test bash "$ROOT/kernel/rpm.sh" "$W/rootfs" "$W/ps5" >/dev/null 2>"$W/rpmbuild.log" ||
    { cat "$W/rpmbuild.log" >&2; exit 1; }

echo "=== stand-in packages ==="
fake() { # <name> <version> <release> [preamble lines...]
    local n="$1" v="$2" r="$3" l
    shift 3
    {
        printf 'Name: %s\nVersion: %s\nRelease: %s\nSummary: %s\nLicense: MIT\nAutoReqProv: no\n' "$n" "$v" "$r" "$n"
        for l in "$@"; do echo "$l"; done
        printf '%%description\n%s\n%%files\n' "$n"
    } > "$W/$n.spec"
    rpmbuild -bb --quiet --target x86_64 --define "_topdir $W/fake" --define "_rpmdir $W/repo" \
        --define '_build_id_links none' "$W/$n.spec" >/dev/null 2>&1
}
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
fail=0
check() { # <description> <condition result>
    if [ "$2" = 0 ]; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi
}

echo "=== build-time swap ==="
cd "$W/repo/x86_64"
r="$(newroot kernel-6*.rpm kernel-core-*.rpm kernel-modules-6*.rpm kernel-modules-core-*.rpm \
    kmod-v4l2loopback-*.rpm needs-kernel-1*.rpm needs-kernel-modules-*.rpm)"
cd /
"${DNF[@]}" --installroot "$r" --disablerepo='*' install --allowerasing "$W"/ps5/*.rpm >/dev/null
got="$(installed "$r")"
echo "installed: $got"
want="kernel-ps5 kernel-ps5-core kernel-ps5-modules needs-kernel needs-kernel-modules ps5-platform "
check "swap leaves only the PS5 kernel and packages that need any kernel" "$([ "$got" = "$want" ]; echo $?)"
check "files are in place" "$([ -f "$r/usr/lib/modules/$KVER/vmlinuz" ] &&
    [ -f "$r/usr/lib/modules/$KVER/extra/ps5-iw620/moal.ko" ] &&
    [ -f "$r/usr/lib/ps5-boot/stage1.img" ] &&
    [ -x "$r/usr/libexec/ps5/ps5-bt-quiet" ]; echo $?)"
check "depmod output is not shipped" "$([ ! -e "$r/usr/lib/modules/$KVER/modules.dep" ]; echo $?)"
check "rpm -V is clean" "$(rpm --root "$r" -V kernel-ps5 kernel-ps5-core kernel-ps5-modules ps5-platform >&2; echo $?)"
check "ps5-platform is protected" "$(grep -qx ps5-platform "$r/etc/dnf/protected.d/ps5-platform.conf"; echo $?)"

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
    check "$p installs without the stock kernel" "$(layer "$p")"
done
for p in kmod-v4l2loopback akmods kernel kernel-core; do
    rc="$(layer "$p")"
    check "$p is refused" "$([ "$rc" != 0 ] && [ "$rc" != 99 ] && grep -q conflict "$W/layer-$p.log"; echo $?)"
    [ "$rc" = 0 ] || [ "$rc" = 99 ] && sed 's/^/    /' "$W/layer-$p.log"
done

exit $fail
