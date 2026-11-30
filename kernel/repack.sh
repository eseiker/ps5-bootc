#!/bin/bash
# Moves the kernel-builder staging tree into the layout a bootc image needs.
#
# Upstream installs PS5 helpers into /etc and /usr/local. On bootc,
# /usr/local is a symlink into /var and /etc is merged per machine, so
# image updates would never replace them. This script moves them under
# /usr. It works by directory, not by file name, so helpers that upstream
# adds later are picked up without changes here.
#
# Usage: repack.sh <staging> <out>
set -euo pipefail

S="$1"
O="$2"

# Helpers that must not run on bootc. Match by base name.
#   ps5-stage-gpu-firmware: rebuilds the initramfs and copies it to
#   /boot/efi/initrd.img. On bootc, that file is the stage-1 initramfs,
#   and the real initramfs is part of the image. Stage-1 hands the PS5
#   Pro GPU firmware to the deployment's initramfs instead (stage1/init).
EXCLUDE='ps5-stage-gpu-firmware'

KVER="$(ls "$S/lib/modules")"
[ "$(echo "$KVER" | wc -w)" -eq 1 ] || { echo "expected one kernel in $S/lib/modules" >&2; exit 1; }

M="$O/usr/lib/modules/$KVER"
mkdir -p "$O/usr/lib/modules"
cp -a "$S/lib/modules/$KVER" "$M"
install -m 0644 "$S/boot/bzImage" "$M/vmlinuz"
install -m 0644 "$S/System.map" "$M/System.map"
install -m 0644 "$S/.config" "$M/config"

excluded() {
    case "$(basename "$1")" in "$EXCLUDE"|"$EXCLUDE".*) return 0 ;; esac
    return 1
}

# /usr/local/{bin,sbin,libexec}/* -> /usr/libexec/ps5/*
for d in bin sbin libexec; do
    [ -d "$S/usr/local/$d" ] || continue
    for f in "$S/usr/local/$d"/*; do
        excluded "$f" && continue
        install -D -m 0755 "$f" "$O/usr/libexec/ps5/$(basename "$f")"
    done
done

# /etc/systemd/system/** -> /usr/lib/systemd/system/**
if [ -d "$S/etc/systemd/system" ]; then
    (cd "$S/etc/systemd/system" && find . \( -type f -o -type l \)) | while read -r f; do
        excluded "$f" && continue
        mkdir -p "$O/usr/lib/systemd/system/$(dirname "$f")"
        cp -a "$S/etc/systemd/system/$f" "$O/usr/lib/systemd/system/$f"
    done
fi

# /etc/modprobe.d -> /usr/lib/modprobe.d
# /etc/modules-load.d -> /usr/lib/modules-load.d. systemd reads only
# *.conf there; upstream names the file "moal", so add the suffix.
for f in "$S"/etc/modprobe.d/*; do
    [ -e "$f" ] && install -D -m 0644 "$f" "$O/usr/lib/modprobe.d/$(basename "$f")"
done
for f in "$S"/etc/modules-load.d/*; do
    [ -e "$f" ] || continue
    n="$(basename "$f" .conf).conf"
    install -D -m 0644 "$f" "$O/usr/lib/modules-load.d/$n"
done

# Anything else in /etc stays in /etc (for example ps5-bt-sync.conf,
# which users may edit).
(cd "$S/etc" && find . -maxdepth 1 -type f) | while read -r f; do
    excluded "$f" && continue
    install -D -m 0644 "$S/etc/$f" "$O/etc/$f"
done

# Point units and helpers at the new helper paths.
# Only directories that exist: grep exits 2 on a missing one, and pipefail
# would end the script (there is no /etc when upstream ships no config).
dirs=()
for d in "$O/usr/libexec" "$O/usr/lib/systemd" "$O/etc"; do
    [ -d "$d" ] && dirs+=("$d")
done
if [ "${#dirs[@]}" -gt 0 ]; then
    { grep -rlE '/usr/local/(s?bin|libexec)/' "${dirs[@]}" || true; } |
        xargs -r sed -i -E 's#/usr/local/(s?bin|libexec)/#/usr/libexec/ps5/#g'
fi

if left="$(grep -rl '/usr/local' "$O" --exclude-dir=modules 2>/dev/null)"; then
    echo "repack: /usr/local is still referenced in:" >&2
    echo "$left" >&2
    exit 1
fi
if find "$O" -xtype l | grep -q .; then
    echo "repack: dangling symlinks:" >&2
    find "$O" -xtype l >&2
    exit 1
fi

echo "repacked $KVER into $O"
