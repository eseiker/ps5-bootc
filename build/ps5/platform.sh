# shellcheck shell=bash
# The PS5's layer: psboot-ps5's helpers come with ps5-platform; ps5/rootfs has the units that use them.

# shellcheck disable=SC2034 # read by build.sh
PLATFORM_FAMILIES=(rpm deb pacman alt)

platform_setup() {
    # Stage-1 puts the Pro's GPU firmware in the initramfs, which needs amdgpu.
    # shellcheck disable=SC2034 # read by build.sh
    DRACUT_ARGS=(--add-drivers amdgpu)
    # shellcheck disable=SC2034
    INITRAMFS_FILES=("usr/lib/modules/$KVER/kernel/drivers/gpu/drm/amd/amdgpu/amdgpu.ko.*")

    # The PS5 amdgpu patches write into the firmware buffer, read-only when
    # decompressed from .xz or .zst (Arch). Blobs are linked, so decompress all,
    # then swap.
    if cd /usr/lib/firmware/amdgpu 2>/dev/null; then
        for f in cyan_skillfish*.xz cyan_skillfish*.zst; do
            [ -e "$f" ] || continue
            case "$f" in
                *.xz) xz -dc "$(readlink -f "$f")" > "${f%.*}.new" ;;
                *) zstd -q -dc "$(readlink -f "$f")" > "${f%.*}.new" ;;
            esac
        done
        for f in cyan_skillfish*.xz cyan_skillfish*.zst; do
            [ -e "${f%.*}.new" ] || continue
            rm -f "$f"
            mv "${f%.*}.new" "${f%.*}"
        done
        cd /
    fi

    [ -f /usr/lib/systemd/system/ps5-stage-firmware.service ] ||
        { echo "no ps5-stage-firmware.service" >&2; exit 1; }
    [ -x /usr/libexec/ps5/ps5-bt-sync ] || { echo "no /usr/libexec/ps5/ps5-bt-sync" >&2; exit 1; }
    for c in findmnt lsblk blkid sfdisk partx resize2fs; do
        command -v "$c" >/dev/null || { echo "ps5-grow-root needs $c" >&2; exit 1; }
    done
    cp -RP /ctx/ps5/rootfs/. /
    [ -x /usr/libexec/ps5/ps5boot ] || { echo "no /usr/libexec/ps5/ps5boot" >&2; exit 1; }
    command -v ps5-install >/dev/null || { echo "no ps5-install" >&2; exit 1; }
    # psboot-ps5's psboot, which psboot-update.service keeps on the boot partition.
    for f in /usr/lib/ps5boot/psboot.efi /usr/lib/ps5boot/uboot-shim /usr/bin/psbootctl /usr/lib/ps5-install/runtime; do
        [ -s "$f" ] || { echo "no $f" >&2; exit 1; }
    done
    for c in e2fsck tune2fs resize2fs mount umount; do
        command -v "$c" >/dev/null || { echo "ps5-install needs $c" >&2; exit 1; }
    done
}
