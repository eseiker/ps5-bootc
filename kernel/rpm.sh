#!/bin/bash
# Builds the kernel-ps5 RPMs (see kernel-ps5.spec) from the repack.sh
# output. Needs rpmbuild; build.sh runs it in a Fedora container.
#
# Usage: rpm.sh <rootfs> <out-dir>
# Env:
#   RPM_RELEASE  package release (default: 0.local)
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
R="$(cd "$1" && pwd)"
OUT="$(mkdir -p "$2" && cd "$2" && pwd)"

KVER="$(ls "$R/usr/lib/modules")"
[ "$(echo "$KVER" | wc -w)" -eq 1 ] || { echo "expected one kernel in $R/usr/lib/modules" >&2; exit 1; }
KVERSION="${KVER%%-*}"
KRELEASE="${RPM_RELEASE:-0.local}"
case "$KRELEASE" in *-*) echo "RPM_RELEASE must not contain '-'" >&2; exit 1 ;; esac

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
M="/usr/lib/modules/$KVER"

# Files depmod writes. The image build runs depmod again, so the packages
# own them as %ghost and do not ship them.
is_depmod_output() {
    case "$(basename "$1")" in
        modules.alias|modules.alias.bin|modules.builtin.alias.bin|modules.builtin.bin|\
        modules.dep|modules.dep.bin|modules.devname|modules.softdep|\
        modules.symbols|modules.symbols.bin|modules.weakdep) return 0 ;;
    esac
    return 1
}

# kernel-ps5-core: the image and what describes it.
{
    echo "%dir $M"
    for f in vmlinuz System.map config modules.builtin modules.builtin.modinfo modules.builtin.ranges; do
        [ -e "$R$M/$f" ] && echo "$M/$f"
    done
    echo "%ghost $M/initramfs.img"
} > "$T/core.list"
grep -q "^$M/vmlinuz\$" "$T/core.list" || { echo "no $M/vmlinuz" >&2; exit 1; }

# kernel-ps5-modules: everything else under the module directory.
(cd "$R" && find ".$M" -mindepth 1 \( -type f -o -type l \) | sed 's#^\.##' | sort) |
    while read -r f; do
        grep -qxF "$f" "$T/core.list" && continue
        if is_depmod_output "$f"; then echo "%ghost $f"; else echo "$f"; fi
    done > "$T/modules.list"
(cd "$R" && find ".$M" -mindepth 1 -type d | sed 's#^\.##' | sort) |
    sed 's#^#%dir #' >> "$T/modules.list"

# ps5-platform: everything outside /usr/lib/modules. Directories that only
# PS5 files live in are owned too; shared ones such as
# /usr/lib/systemd/system belong to their usual packages.
(cd "$R" && find . \( -type f -o -type l \) -not -path "./usr/lib/modules/*" | sed 's#^\.##' | sort) |
    while read -r f; do
        case "$f" in
            /etc/*) echo "%config(noreplace) $f" ;;
            *) echo "$f" ;;
        esac
    done > "$T/platform.list"
for d in /usr/libexec/ps5 /usr/lib/ps5-boot; do
    [ -d "$R$d" ] && echo "%dir $d" >> "$T/platform.list"
done

# rpm file lists treat these as glob or macro characters.
bad="$(sed -E 's/^(%dir|%ghost|%config\(noreplace\)) //' "$T"/*.list | grep '[][*?%{}]' || true)"
[ -z "$bad" ] || { echo "file names with glob or macro characters:" >&2; echo "$bad" >&2; exit 1; }

rpmbuild -bb --target x86_64 \
    --define "_topdir $T/rpmbuild" \
    --define "rootfs $R" \
    --define "kver $KVER" \
    --define "kversion $KVERSION" \
    --define "krelease $KRELEASE" \
    --define "core_list $T/core.list" \
    --define "modules_list $T/modules.list" \
    --define "platform_list $T/platform.list" \
    "$HERE/kernel-ps5.spec"

find "$T/rpmbuild/RPMS" -name '*.rpm' -exec cp {} "$OUT/" \;
ls -l "$OUT"
