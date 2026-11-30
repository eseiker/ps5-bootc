#!/bin/bash
# Moves upstream's helpers from /etc and /usr/local (which bootc updates
# never replace) under /usr, by directory so new helpers need no change.
# Usage: repack.sh <staging> <out>
set -euo pipefail

S="$1"
O="$2"

# It would overwrite stage-1 on the FAT; stage-1 does its job instead.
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

# modules-load.d needs *.conf; upstream's file is "moal".
for f in "$S"/etc/modprobe.d/*; do
    [ -e "$f" ] && install -D -m 0644 "$f" "$O/usr/lib/modprobe.d/$(basename "$f")"
done
for f in "$S"/etc/modules-load.d/*; do
    [ -e "$f" ] || continue
    n="$(basename "$f" .conf).conf"
    install -D -m 0644 "$f" "$O/usr/lib/modules-load.d/$n"
done

# The rest stays in /etc: users edit it.
(cd "$S/etc" && find . -maxdepth 1 -type f) | while read -r f; do
    excluded "$f" && continue
    install -D -m 0644 "$S/etc/$f" "$O/etc/$f"
done

# Existing dirs only: grep exits 2 on a missing one.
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
