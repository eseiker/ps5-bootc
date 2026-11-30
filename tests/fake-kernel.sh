# Sourced by the kernel package tests. fake_kernel <workdir> <kver> writes
# a fake kernel-builder staging tree, the way ps5-linux-image lays it out,
# and repacks it with kernel/repack.sh into <workdir>/rootfs, plus a
# stand-in stage-1. Needs ROOT, the repository.
fake_kernel() {
    local W="$1" KVER="$2" S M
    S="$W/staging"
    M="$S/lib/modules/$KVER"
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
    bash "$ROOT/kernel/repack.sh" "$S" "$W/rootfs"
    mkdir -p "$W/rootfs/usr/lib/ps5-boot"
    echo stage1 > "$W/rootfs/usr/lib/ps5-boot/stage1.img"
}
