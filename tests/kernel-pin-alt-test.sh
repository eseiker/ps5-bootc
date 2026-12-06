#!/bin/bash
# kernel-pin-test.sh for ALT's kernel-image-ps5: built in Fedora with
# stand-ins for the stock kernel, installed offline in ALT by
# build/family-alt.sh.
# Usage: sudo tests/kernel-pin-alt-test.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
STOCK=6.18.1
KVER=7.3.3-ps5

case "${1:-}" in
'')
    PODMAN="${PODMAN:-podman}"
    W="$(mktemp -d)"
    trap 'rm -rf "$W"' EXIT
    "$PODMAN" run --rm -v "$ROOT:/src:ro" -v "$W:/w" "${BUILD_IMAGE:-quay.io/fedora/fedora:45}" \
        bash -c 'dnf -y -q install rpm-build >/dev/null && bash /src/tests/kernel-pin-alt-test.sh --build /w'
    exec "$PODMAN" run --rm --platform linux/amd64 -v "$ROOT:/src:ro" -v "$W:/w:ro" \
        "${TEST_IMAGE:-docker.io/library/alt:sisyphus}" bash /src/tests/kernel-pin-alt-test.sh --inside /w
    ;;
--build)
    W="$2"
    echo "=== fake kernel tree ==="
    # shellcheck source=tests/fake-kernel.sh
    . "$HERE/fake-kernel.sh"
    fake_kernel "$W" "$KVER"
    SPEC=kernel-image-ps5.spec RPM_RELEASE=1.test bash "$ROOT/kernel/rpm.sh" "$W/rootfs" "$W/ps5" \
        >/dev/null 2>"$W/rpmbuild.log" || { cat "$W/rpmbuild.log" >&2; exit 1; }

    echo "=== stand-in packages ==="
    fake() { # <name> [preamble lines...]
        local n="$1" l
        shift
        {
            printf 'Name: %s\nVersion: %s\nRelease: alt1\nSummary: %s\nLicense: MIT\nAutoReqProv: no\n' "$n" "$STOCK" "$n"
            for l in "$@"; do echo "$l"; done
            printf '%%description\n%s\n%%install\nmkdir -p %%{buildroot}/usr/share/%s\n' "$n" "$n"
            printf 'echo %s > %%{buildroot}/usr/share/%s/%s\n%%files\n/usr/share/%s\n' "$n" "$n" "$n" "$n"
        } > "$W/$n.spec"
        rpmbuild -bb --quiet --target x86_64 --define "_topdir $W/fake" --define "_rpmdir $W/repo" \
            --define '_build_id_links none' --define '_binary_payload w9.xzdio' "$W/$n.spec" >/dev/null 2>&1
    }
    # As ALT's kernel-image-<flavour> and its module packages.
    fake kernel-image-6.18 "Provides: kernel = $STOCK" "Provides: kernel-latest = $STOCK"
    fake kernel-modules-drm-6.18 "Requires: kernel-image-6.18 = $STOCK-alt1"
    fake needs-kernel "Requires: kernel"
    exit 0
    ;;
--inside) W="$2" ;;
*) echo "usage: $0" >&2; exit 2 ;;
esac

fail=0
check() { # <description> <condition result>
    if [ "$2" = 0 ]; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi
}
installed() { rpm -qa --qf '%{NAME}\n' | grep -E '^(kernel-|needs-)' | sort | tr '\n' ' '; }

echo "=== build-time swap ==="
rpm -i "$W"/repo/x86_64/*.rpm
mkdir -p /ctx-kernel/alt
cp "$W"/ps5/*.rpm /ctx-kernel/alt/
keep_dracut_drivers_we_have() { :; }
# shellcheck source=build/family-alt.sh
. "$ROOT/build/family-alt.sh"
install_ps5_kernel >/dev/null
got="$(installed)"
echo "installed: $got"
check "swap leaves only the PS5 kernel and packages that need any kernel" \
    "$([ "$got" = "kernel-image-ps5 needs-kernel " ]; echo $?)"
check "files are in place" "$([ -f "/usr/lib/modules/$KVER/vmlinuz" ] &&
    [ -f "/usr/lib/modules/$KVER/extra/ps5-iw620/moal.ko" ] &&
    [ -f /usr/lib/ps5-boot/stage1.img ] &&
    [ -x /usr/libexec/ps5/ps5-bt-quiet ]; echo $?)"
check "depmod output is not shipped" "$([ ! -e "/usr/lib/modules/$KVER/modules.dep" ]; echo $?)"
check "rpm -V is clean" "$(rpm -V kernel-image-ps5 >&2; echo $?)"
check "files in /etc are config files" "$(rpm -qc kernel-image-ps5 | grep -qx /etc/ps5-bt-sync.conf; echo $?)"
check "ps5_kernel_files" "$(ps5_kernel_files | grep -qx "/usr/lib/modules/$KVER/vmlinuz"; echo $?)"

echo "=== after the swap ==="
check "the stock kernel is refused" "$(! apt-get install -y "$W"/repo/x86_64/kernel-image-6.18-*.rpm >"$W.log" 2>&1 &&
    grep -q 'essential packages will be removed' "$W.log" && [ "$(installed)" = "kernel-image-ps5 needs-kernel " ]; echo $?)"
check "kernel-image-ps5 is not removed" "$(! apt-get remove -y kernel-image-ps5 >/dev/null 2>&1 &&
    rpm -q kernel-image-ps5 >/dev/null; echo $?)"
check "rpm alone refuses the stock kernel" "$(! rpm -i "$W"/repo/x86_64/kernel-image-6.18-*.rpm 2>/dev/null; echo $?)"

exit $fail
