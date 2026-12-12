# shellcheck shell=bash
# Shared by rpm.sh, deb.sh and pacman.sh.

# package_kver <rootfs>: its one kernel's version.
package_kver() {
    local kver
    kver="$(ls "$1/usr/lib/modules")"
    [ "$(echo "$kver" | wc -w)" -eq 1 ] || { echo "expected one kernel in $1/usr/lib/modules" >&2; exit 1; }
    [ -f "$1/usr/lib/modules/$kver/vmlinuz" ] || { echo "no vmlinuz for $kver" >&2; exit 1; }
    echo "$kver"
}

# depmod writes these in the image build, so no package ships them.
# shellcheck disable=SC2034 # read by the scripts that source this
DEPMOD_FILES=(modules.alias modules.alias.bin modules.builtin.alias.bin modules.builtin.bin
    modules.dep modules.dep.bin modules.devname modules.softdep
    modules.symbols modules.symbols.bin modules.weakdep)
