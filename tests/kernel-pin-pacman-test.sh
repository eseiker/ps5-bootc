#!/bin/bash
# The linux-ps5 pacman package: the swap removes the stock kernel and keeps what
# needs "a kernel"; later the stock kernel and its headers are refused.
# Usage: sudo tests/kernel-pin-pacman-test.sh
# shellcheck disable=SC2329 # functions that check runs
set -euo pipefail
# shellcheck source=tests/lib.sh
. "$(dirname "$0")/lib.sh"
[ "${1:-}" = --inside ] || run_inside "${TEST_IMAGE:-docker.io/library/archlinux:base}"

workdir
STOCK=6.17.9-arch1-1

echo "=== fake kernel tree ==="
fake_kernel "$W"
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

cat > "$W/pacman.conf" <<CONF
[options]
Architecture = x86_64
SigLevel = Never
DisableSandbox
[fake]
Server = file://$W/repo
CONF
pm() { # <root> <pacman args...>
    local r="$1"
    shift
    pacman --root "$r" --dbpath "$r/db" --cachedir "$r/cache" --config "$W/pacman.conf" \
        --hookdir "$r/hooks" --logfile "$r/pacman.log" "$@"
}
newroot() { # a root holding the given stand-in packages
    local r
    r="$(mktemp -d -p "$W")"
    mkdir -p "$r/db" "$r/cache" "$r/hooks"
    pm "$r" -Sy >/dev/null
    [ "$#" = 0 ] || pm "$r" -S --noconfirm "$@" >/dev/null
    echo "$r"
}
installed() { pm "$1" -Qq | sort | tr '\n' ' '; }
qkk_clean() { pm "$1" -Qkk linux-ps5 >"$W/qkk.log" 2>&1 || { cat "$W/qkk.log" >&2; false; }; }
etc_backed_up() { pm "$1" -Qii linux-ps5 | grep -q 'etc/ps5-bt-sync.conf'; }

echo "=== build-time swap ==="
r="$(newroot linux needs-linux)"
# As in build/family-pacman.sh.
pm "$r" -U --noconfirm --ask 4 "$W"/ps5/*.pkg.tar.zst >/dev/null
got="$(installed "$r")"
echo "installed: $got"
check "swap leaves only the PS5 kernel and packages that need any kernel" [ "$got" = "linux-ps5 needs-linux " ]
check "files are in place" kernel_files_in_place "$r"
check "the stock kernel is gone" [ ! -e "$r/usr/lib/modules/$STOCK" ]
check "depmod output is not shipped" [ ! -e "$r/usr/lib/modules/$KVER/modules.dep" ]
check "pacman -Qkk is clean" qkk_clean "$r"
check "files in /etc are backed up" etc_backed_up "$r"
check "only linux-ps5 owns a kernel image" [ "$(pm "$r" -Qqo "$r"/usr/lib/modules/*/vmlinuz)" = linux-ps5 ]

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
check "needs-linux installs without the stock kernel" installs needs-linux
for p in linux linux-headers; do
    check "$p is refused" refused "$p"
done

exit "$fail"
