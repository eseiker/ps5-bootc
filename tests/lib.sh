# shellcheck shell=bash
# Sourced by tests/kernel-pin-*.sh, which test the kernel packages without a
# kernel build or a bootc image: built from a fake kernel tree, swapped in for
# stand-ins of the stock kernel, in a throwaway container.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PODMAN="${PODMAN:-podman}"
KVER=7.3.3-ps5
fail=0

# <image> [setup command]: runs this script with --inside in <image>, this tree on /src.
run_inside() {
    exec "$PODMAN" run --rm --platform linux/amd64 -v "$ROOT:/src:ro" "$1" \
        bash -c "${2:+$2 && }bash /src/tests/${0##*/} --inside"
}

workdir() {
    W="$(mktemp -d)"
    trap 'rm -rf "$W"' EXIT
}

check() { # <description> <command...>
    # shellcheck disable=SC2034 # read by the tests
    if "${@:2}"; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi
}

# installs and refused <package> take the test's layer <package>, which
# installs it in a copy of a swapped root: 0 installed, 99 installed with the
# stock kernel, else refused; its output in $W/layer-<package>.log.
installs() {
    [ "$(layer "$1")" = 0 ] || { sed 's/^/    /' "$W/layer-$1.log"; false; }
}
refused() {
    local rc
    rc="$(layer "$1")"
    if [ "$rc" = 0 ] || [ "$rc" = 99 ] || ! grep -q conflict "$W/layer-$1.log"; then
        sed 's/^/    /' "$W/layer-$1.log"
        return 1
    fi
}

kernel_files_in_place() { # <root>
    [ -f "$1/usr/lib/modules/$KVER/vmlinuz" ] &&
        [ -f "$1/usr/lib/modules/$KVER/extra/ps5-iw620/moal.ko" ] &&
        [ -f "$1/usr/lib/ps5-boot/stage1.img" ] &&
        [ -x "$1/usr/libexec/ps5/ps5-bt-quiet" ]
}

# <workdir>: a kernel-builder staging tree as ps5-linux-image lays it out,
# repacked by kernel/repack.sh into <workdir>/rootfs, with a stand-in stage-1.
fake_kernel() {
    local S="$1/staging" M="$1/staging/lib/modules/$KVER" f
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
    echo 'boot_directory = /boot/efi' > "$S/etc/ps5-bt-sync.conf"
    bash "$ROOT/kernel/repack.sh" "$S" "$1/rootfs"
    mkdir -p "$1/rootfs/usr/lib/ps5-boot"
    echo stage1 > "$1/rootfs/usr/lib/ps5-boot/stage1.img"
}

# <workdir> <name> <version> <release> [preamble lines...]: a stand-in rpm in
# <workdir>/repo, holding one file. xz: ALT's rpm reads no zstd payloads.
fake_rpm() {
    local w="$1" n="$2" v="$3" r="$4" l
    shift 4
    {
        printf 'Name: %s\nVersion: %s\nRelease: %s\nSummary: %s\nLicense: MIT\nAutoReqProv: no\n' "$n" "$v" "$r" "$n"
        for l in "$@"; do echo "$l"; done
        printf '%%description\n%s\n%%install\nmkdir -p %%{buildroot}/usr/share/%s\n' "$n" "$n"
        printf 'echo %s > %%{buildroot}/usr/share/%s/%s\n%%files\n/usr/share/%s\n' "$n" "$n" "$n" "$n"
    } > "$w/$n.spec"
    rpmbuild -bb --quiet --target x86_64 --define "_topdir $w/fake" --define "_rpmdir $w/repo" \
        --define '_build_id_links none' --define '_binary_payload w9.xzdio' "$w/$n.spec" >/dev/null 2>&1
}
