#!/bin/bash
# Tests the linux-ps5 pacman package without a kernel build or a bootc
# image, as kernel-pin-test.sh does for the RPMs.
#
# Builds the package from a fake kernel tree with kernel/repack.sh and
# kernel/pacman.sh, plus empty stand-ins for Arch's stock kernel and for
# packages that depend on it. Then checks with pacman, in throwaway
# install roots, that:
#   - the build-time swap (as in build/family-pacman.sh) removes the stock
#     kernel but keeps packages that only need "a kernel";
#   - afterwards, a package that needs "a kernel" installs from a repo
#     without the stock kernel, and the stock kernel and its headers are
#     refused.
#
# Runs in an Arch container, offline; inside it, the same script runs
# with --inside.
# Usage: sudo tests/kernel-pin-pacman-test.sh
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"

if [ "${1:-}" != --inside ]; then
    PODMAN="${PODMAN:-podman}"
    exec "$PODMAN" run --rm --platform linux/amd64 -v "$ROOT:/src:ro" \
        "${TEST_IMAGE:-docker.io/library/archlinux:base}" \
        bash /src/tests/kernel-pin-pacman-test.sh --inside
fi

W="$(mktemp -d)"
trap 'rm -rf "$W"' EXIT
STOCK=6.17.9-arch1-1
KVER=7.3.3-ps5

echo "=== fake kernel tree ==="
# shellcheck source=tests/fake-kernel.sh
. "$HERE/fake-kernel.sh"
fake_kernel "$W" "$KVER"
RELEASE=1.test bash "$ROOT/kernel/pacman.sh" "$W/rootfs" "$W/ps5" >/dev/null

echo "=== stand-in packages ==="
mkdir -p "$W/repo"
fake() { # <name> <version> [.PKGINFO lines...]; a file for each name
    local n="$1" v="$2" d="$W/fake-$1" l
    shift 2
    mkdir -p "$d/usr/share/$n"
    echo "$n" > "$d/usr/share/$n/$n"
    {
        printf 'pkgname = %s\npkgbase = %s\npkgver = %s\narch = x86_64\nsize = 1\n' "$n" "$n" "$v"
        for l in "$@"; do echo "$l"; done
    } > "$d/.PKGINFO"
    (cd "$d" && LANG=C bsdtar -czf .MTREE --format=mtree \
        --options='!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link' .PKGINFO usr &&
        LANG=C bsdtar -cf - .PKGINFO .MTREE usr | zstd -q -c > "$W/repo/$n-$v-x86_64.pkg.tar.zst")
}
# The stock kernel ships its image, for the swap to take away.
mkdir -p "$W/fake-linux/usr/lib/modules/$STOCK"
echo vmlinuz > "$W/fake-linux/usr/lib/modules/$STOCK/vmlinuz"
fake linux 6.17.9.arch1-1
fake linux-headers 6.17.9.arch1-1 "depend = linux"
fake needs-linux 1-1 "depend = linux"
repo-add -q "$W/repo/fake.db.tar.gz" "$W"/repo/*.pkg.tar.zst

cat > "$W/pacman.conf" <<EOF
[options]
Architecture = x86_64
SigLevel = Never
DisableSandbox
[fake]
Server = file://$W/repo
EOF
newroot() { # a root holding the given stand-in packages
    local r
    r="$(mktemp -d -p "$W")"
    mkdir -p "$r/db" "$r/cache" "$r/hooks"
    pm "$r" -Sy >/dev/null
    [ "$#" = 0 ] || pm "$r" -S --noconfirm "$@" >/dev/null
    echo "$r"
}
pm() { # <root> <pacman args...>
    local r="$1"
    shift
    pacman --root "$r" --dbpath "$r/db" --cachedir "$r/cache" --config "$W/pacman.conf" \
        --hookdir "$r/hooks" --logfile "$r/pacman.log" "$@"
}
installed() { pm "$1" -Qq | sort | tr '\n' ' '; }
fail=0
check() { # <description> <condition result>
    if [ "$2" = 0 ]; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi
}

echo "=== build-time swap ==="
r="$(newroot linux needs-linux)"
# As in build/family-pacman.sh.
pm "$r" -U --noconfirm --ask 4 "$W"/ps5/*.pkg.tar.zst >/dev/null
got="$(installed "$r")"
echo "installed: $got"
check "swap leaves only the PS5 kernel and packages that need any kernel" \
    "$([ "$got" = "linux-ps5 needs-linux " ]; echo $?)"
check "files are in place" "$([ -f "$r/usr/lib/modules/$KVER/vmlinuz" ] &&
    [ -f "$r/usr/lib/modules/$KVER/extra/ps5-iw620/moal.ko" ] &&
    [ -f "$r/usr/lib/ps5-boot/stage1.img" ] &&
    [ -x "$r/usr/libexec/ps5/ps5-bt-quiet" ] &&
    [ ! -e "$r/usr/lib/modules/$STOCK" ]; echo $?)"
check "depmod output is not shipped" "$([ ! -e "$r/usr/lib/modules/$KVER/modules.dep" ]; echo $?)"
check "pacman -Qkk is clean" "$(pm "$r" -Qkk linux-ps5 >"$W/qkk.log" 2>&1 ||
    { cat "$W/qkk.log" >&2; false; }; echo $?)"
check "files in /etc are backed up" "$(pm "$r" -Qii linux-ps5 | grep -q 'etc/ps5-bt-sync.conf'; echo $?)"
check "only linux-ps5 owns a kernel image" \
    "$([ "$(pm "$r" -Qqo "$r"/usr/lib/modules/*/vmlinuz)" = linux-ps5 ]; echo $?)"

echo "=== layering after the swap ==="
base="$(newroot)"
pm "$base" -U --noconfirm "$W"/ps5/*.pkg.tar.zst >/dev/null
layer() { # <package>: 0 installed, 99 installed with the stock kernel, else refused
    local r="$W/layer-$1" rc=0
    cp -a "$base" "$r"
    pm "$r" -S --noconfirm "$1" >"$W/layer-$1.log" 2>&1 || rc=$?
    # Not -Q linux: that also finds linux-ps5, which provides it.
    if [ "$rc" = 0 ] && pm "$r" -Qq | grep -qx linux; then rc=99; fi
    echo "$rc"
}
rc="$(layer needs-linux)"
check "needs-linux installs without the stock kernel" "$rc"
[ "$rc" = 0 ] || sed "s/^/    /" "$W/layer-needs-linux.log"
for p in linux linux-headers; do
    rc="$(layer "$p")"
    check "$p is refused" "$([ "$rc" != 0 ] && [ "$rc" != 99 ] && grep -q conflict "$W/layer-$p.log"; echo $?)"
    [ "$rc" = 0 ] || [ "$rc" = 99 ] && sed 's/^/    /' "$W/layer-$p.log"
done

exit $fail
