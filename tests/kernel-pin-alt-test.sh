#!/bin/bash
# ALT's kernel-image-ps5: built in Fedora with stand-ins for the stock kernel,
# installed offline in ALT by build/family-alt.sh.
# Usage: sudo tests/kernel-pin-alt-test.sh
# shellcheck disable=SC2329 # functions that check runs
set -euo pipefail
# shellcheck source=tests/lib.sh
. "$(dirname "$0")/lib.sh"
STOCK=6.18.1

case "${1:-}" in
'')
    workdir
    "$PODMAN" run --rm -v "$ROOT:/src:ro" -v "$W:/w" "${BUILD_IMAGE:-quay.io/fedora/fedora:45}" \
        bash -c 'dnf -y -q install rpm-build >/dev/null && bash /src/tests/kernel-pin-alt-test.sh --build /w'
    exec "$PODMAN" run --rm --platform linux/amd64 -v "$ROOT:/src:ro" -v "$W:/w:ro" \
        "${TEST_IMAGE:-docker.io/library/alt:sisyphus}" bash /src/tests/kernel-pin-alt-test.sh --inside /w
    ;;
--build)
    W="$2"
    echo "=== fake kernel tree ==="
    fake_kernel "$W"
    SPEC=kernel-image-ps5.spec RPM_RELEASE=1.test bash "$ROOT/kernel/rpm.sh" "$W/rootfs" "$W/ps5" \
        >/dev/null 2>"$W/rpmbuild.log" || { cat "$W/rpmbuild.log" >&2; exit 1; }

    echo "=== stand-in packages ==="
    # As ALT's kernel-image-<flavour> and its module packages.
    fake_rpm "$W" kernel-image-6.18 "$STOCK" alt1 "Provides: kernel = $STOCK" "Provides: kernel-latest = $STOCK"
    fake_rpm "$W" kernel-modules-drm-6.18 "$STOCK" alt1 "Requires: kernel-image-6.18 = $STOCK-alt1"
    fake_rpm "$W" needs-kernel "$STOCK" alt1 "Requires: kernel"
    exit 0
    ;;
--inside) W="$2" ;;
*) echo "usage: $0" >&2; exit 2 ;;
esac

installed() { rpm -qa --qf '%{NAME}\n' | grep -E '^(kernel-|needs-)' | sort | tr '\n' ' '; }
stock_refused() {
    ! apt-get install -y "$W"/repo/x86_64/kernel-image-6.18-*.rpm >"$W.log" 2>&1 &&
        grep -q 'essential packages will be removed' "$W.log" &&
        [ "$(installed)" = "kernel-image-ps5 needs-kernel " ]
}
rpm_refuses_stock() { ! rpm -i "$W"/repo/x86_64/kernel-image-6.18-*.rpm 2>/dev/null; }
not_removed() { ! apt-get remove -y kernel-image-ps5 >/dev/null 2>&1 && rpm -q kernel-image-ps5 >/dev/null; }

echo "=== build-time swap ==="
rpm -i "$W"/repo/x86_64/*.rpm
mkdir -p /ctx-kernel/alt
cp "$W"/ps5/*.rpm /ctx-kernel/alt/
keep_dracut_drivers_we_have() { :; }
PLATFORM=ps5
# shellcheck source=build/family-alt.sh
. "$ROOT/build/family-alt.sh"
install_kernel >/dev/null
got="$(installed)"
echo "installed: $got"
check "swap leaves only the PS5 kernel and packages that need any kernel" [ "$got" = "kernel-image-ps5 needs-kernel " ]
check "files are in place" kernel_files_in_place ""
check "depmod output is not shipped" [ ! -e "/usr/lib/modules/$KVER/modules.dep" ]
check "rpm -V is clean" rpm -V kernel-image-ps5
check "files in /etc are config files" grep -qx /etc/ps5-bt-sync.conf <(rpm -qc kernel-image-ps5)
check "kernel_files lists the kernel" grep -qx "/usr/lib/modules/$KVER/vmlinuz" <(kernel_files)

echo "=== after the swap ==="
check "the stock kernel is refused" stock_refused
check "kernel-image-ps5 is not removed" not_removed
check "rpm alone refuses the stock kernel" rpm_refuses_stock

exit "$fail"
