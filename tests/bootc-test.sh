#!/bin/bash
# ps5-install install on a loop disk, through the runtime from ghcr.io:
# ostree: btrfs on ostree. composefs: ext4 on composefs to an M.2 SSD's
# layout, whose entries go to init's ESP; the image needs systemd-boot.
# convert: an M.2 SSD's ext4 on ostree without the ESP to btrfs on composefs,
# back to ostree and to ext4, again, finished, to ostree on btrfs, back, and again.
# convert-usb: a USB drive's ext4 on ostree to composefs, back, again, and finished; the image needs
# /usr/lib/ps5boot, whose psboot goes back on the FAT.
# With PS5BOOT_TESTS=<ps5boot's test binary>, ostree also counts a boot on the installed disk.
# Usage: sudo env PS5_INSTALL_RUNTIME=<ref> tests/bootc-test.sh <ps5-install with test-hooks> ostree|composefs|convert|convert-usb <image>
set -euo pipefail
BIN="$(realpath "$1")"
BACKEND="$2"
IMAGE="$3"
W="$(mktemp -d)"
LOOP=
cleanup() {
    set +e
    mountpoint -q "$W/m" && umount "$W/m"
    [ -n "$LOOP" ] && losetup -d "$LOOP"
    rm -rf "$W"
}
trap cleanup EXIT

disk() {
    [ -n "$LOOP" ] && losetup -d "$LOOP"
    rm -f "$W/disk.img"
    truncate -s 40G "$W/disk.img"
    sfdisk --quiet "$W/disk.img" <<<"$1"
    LOOP="$(losetup -P --show -f "$W/disk.img")"
    udevadm settle 2>/dev/null || sleep 1
}

mkdir "$W/m"
if [ "$BACKEND" = ostree ]; then
    disk $'label: gpt\ntype=linux, name=ps5root-m2'
    PS5_INSTALL_PART="${LOOP}p1" PS5_INSTALL_EFI=none "$BIN" install --filesystem btrfs --label ps5btrfs --yes "$IMAGE"
    [ "$(blkid -o value -s TYPE "${LOOP}p1")" = btrfs ]
    [ "$(blkid -o value -s LABEL "${LOOP}p1")" = ps5btrfs ]
    mount "${LOOP}p1" "$W/m"
    entry="$(cat "$W"/m/boot/loader/entries/*.conf)"
    echo "$entry"
    grep -q '^options .*root=LABEL=ps5btrfs ' <<<"$entry"
    grep -q '^options .*rootflags=compress=zstd:1' <<<"$entry"
    [ -d "$W/m/boot/efi" ]
    deploy="$(echo "$W"/m/ostree/deploy/*/deploy/*.0)"
    ls "$deploy"/usr/lib/modules/*/vmlinuz
    getfattr -n security.selinux "$deploy/usr/bin/bash" | grep -q system_u
    if [ -n "${PS5BOOT_TESTS:-}" ]; then
        # Boot counting on it, mounted as ostree mounts /sysroot and, from 2026.1, /boot: read-only, on a
        # file system that is not. `ps5boot load` gives the entry its tries; the image's own ostree still
        # reads the deployment; psboot counts a boot, and `ps5boot bless` takes the counter off.
        mount -o remount,bind,ro "$W/m"
        # bless mounts the file system by its UUID's link.
        [ -e "/dev/disk/by-uuid/$(blkid -o value -s UUID "${LOOP}p1")" ] || udevadm trigger --settle "${LOOP}p1"
        export PS5BOOT_INSTALLED="$W/m" PS5BOOT_INSTALLED_DEV="${LOOP}p1"
        "$PS5BOOT_TESTS" --exact count::tests::installed_load
        ls "$W"/m/boot/loader/entries/*+3.conf
        mount --bind "$W/m" "$deploy/sysroot"
        # ostree reads the boot id.
        mount -t proc proc "$deploy/proc"
        status="$(chroot "$deploy" ostree admin --sysroot=/sysroot status)" || status=
        umount "$deploy/proc" "$deploy/sysroot"
        echo "$status"
        grep -q " ${deploy##*/}\$" <<<"$status"
        "$PS5BOOT_TESTS" --exact count::tests::installed_bless
        if ls "$W"/m/boot/loader/entries/*+*.conf 2>/dev/null; then exit 1; fi
    fi
    umount "$W/m"
    [ ! -e /run/ps5-install-runtime ]
    echo "=== bootc install to btrfs ok ==="
    exit 0
fi

if [ "$BACKEND" = convert-usb ]; then
    disk $'label: gpt\nstart=2048, size=1022MiB, type=uefi, name=ps5boot\ntype=linux, name=ps5root'
    mkfs.vfat -F 32 -n boot "${LOOP}p1" >/dev/null
    mount "${LOOP}p1" "$W/m"
    mkdir "$W/m/psboot"
    echo 'root=LABEL=ps5root' >"$W/m/cmdline.txt"
    umount "$W/m"
    mkfs.ext4 -q -L ps5root "${LOOP}p2"
    mount "${LOOP}p2" "$W/m"
    podman run --rm --privileged --pid=host -v /dev:/dev -v /var/lib/containers:/var/lib/containers \
        --security-opt label=type:unconfined_t -v "$W/m":/target "$IMAGE" \
        bootc install to-filesystem --bootloader=none --skip-fetch-check --root-mount-spec=LABEL=ps5root /target
    mount -o remount,rw "$W/m"
    deploy="$(echo "$W"/m/ostree/deploy/default/deploy/*.0)"
    mkdir -p "$W/m/ostree/deploy/default/var/home/ps5test"
    echo kept >"$W/m/ostree/deploy/default/var/home/ps5test/file"
    echo 'ps5test:x:1500:1500::/var/home/ps5test:/bin/bash' >>"$deploy/etc/passwd"
    umount "$W/m"

    check() {
        [ "$(blkid -p -o value -s TYPE "${LOOP}p2")" = ext4 ]
        mount "${LOOP}p2" "$W/m"
        ls "$W/m"
        [ -d "$W/m/composefs" ] && [ -d "$W/m/ps5-ostree/ostree/deploy" ] && [ ! -e "$W/m/ostree/deploy" ]
        [ "$(cat "$W/m/state/os/default/var/home/ps5test/file")" = kept ]
        grep -q '^ps5test:' "$(echo "$W"/m/state/deploy/*/etc)/passwd"
        umount "$W/m"
        mount -o ro "${LOOP}p1" "$W/m"
        ls -R "$W/m"
        entry="$(cat "$W"/m/loader/entries/*.conf)"
        echo "$entry"
        grep -q '^options .*root=LABEL=ps5root ' <<<"$entry"
        grep -Eq '^options .*composefs(\.digest)?=' <<<"$entry"
        # psboot, not systemd-boot, and the drive's own files.
        [ -s "$W/m/psboot/uboot-shim" ] && [ -f "$W/m/cmdline.txt" ]
        # A UKI with a kernel in it, not systemd-boot.
        [ "$(stat -c %s "$W/m/EFI/BOOT/BOOTX64.EFI")" -gt 4000000 ]
        umount "$W/m"
    }
    "$BIN" method convert --target usb --backend composefs --yes
    check
    "$BIN" method convert --target usb --rollback --yes
    mount "${LOOP}p2" "$W/m"
    [ -d "$W/m/ostree/deploy/default/var/home/ps5test" ] && [ ! -e "$W/m/state" ] && [ ! -e "$W/m/ps5-ostree" ]
    umount "$W/m"
    mount -o ro "${LOOP}p1" "$W/m"
    if grep -qs composefs "$W"/m/loader/entries/*.conf; then exit 1; fi
    umount "$W/m"
    "$BIN" method convert --target usb --backend composefs --yes
    check
    "$BIN" method convert --target usb --finish --yes
    mount "${LOOP}p2" "$W/m"
    [ ! -e "$W/m/ps5-ostree" ] && [ "$(cat "$W/m/state/os/default/var/home/ps5test/file")" = kept ]
    umount "$W/m"
    [ ! -e /run/ps5-install-runtime ]
    echo "=== USB drive conversion ok ==="
    exit 0
fi

# PS5 OS's first 32 MiB, then init's GPT at LBA 65537, which only the PS5
# kernel reads: addpart stands in for it, libblkid sees no partition table.
truncate -s 40G "$W/disk.img"
printf 'PS5 OS' | dd of="$W/disk.img" conv=notrunc status=none
LOOP="$(losetup -P --show -f "$W/disk.img")"
export PS5_INSTALL_DISK="$LOOP"
lba() { sed -nE "s/.*partition $1: LBA ([0-9]+)\.\.([0-9]+) .*/\1 \2/p" <<<"$parts"; }

if [ "$BACKEND" = convert ]; then
    # init as it was before the ESP: the root to the end.
    parts="$(PS5_INSTALL_ESP=0 "$BIN" init --yes)"
    echo "$parts"
    udevadm settle 2>/dev/null || sleep 1
    read -r first _ < <(lba 1)
    read -r _ last < <(lba 2)
    addpart "$LOOP" 1 "$first" "$((last - first + 1))"
    udevadm settle 2>/dev/null || sleep 1
    mkfs.ext4 -q -L ps5root-m2 "${LOOP}p1"
    mount "${LOOP}p1" "$W/m"
    podman run --rm --privileged --pid=host -v /dev:/dev -v /var/lib/containers:/var/lib/containers \
        --security-opt label=type:unconfined_t -v "$W/m":/target "$IMAGE" \
        bootc install to-filesystem --bootloader=none --skip-fetch-check --root-mount-spec=LABEL=ps5root-m2 /target
    # bootc leaves it read-only. What the old install has of its own: a home, a user, a file added, one deleted.
    mount -o remount,rw "$W/m"
    deploy="$(echo "$W"/m/ostree/deploy/default/deploy/*.0)"
    mkdir -p "$W/m/ostree/deploy/default/var/home/ps5test"
    echo kept >"$W/m/ostree/deploy/default/var/home/ps5test/file"
    echo 'ps5test:x:1500:1500::/var/home/ps5test:/bin/bash' >>"$deploy/etc/passwd"
    echo added >"$deploy/etc/ps5-convert-added"
    [ -e "$deploy/usr/etc/shells" ] && rm "$deploy/etc/shells"
    umount "$W/m"

    check() {
        [ "$(blkid -p -o value -s TYPE "${LOOP}p1")" = btrfs ]
        [ "$(blkid -p -o value -s LABEL "${LOOP}p1")" = ps5root-m2 ]
        [ "$(blkid -p -o value -s TYPE "${LOOP}p2")" = vfat ]
        mount "${LOOP}p1" "$W/m"
        ls "$W/m"
        [ -d "$W/m/composefs" ] && [ -d "$W/m/ps5-ostree/ostree/deploy" ] && [ ! -e "$W/m/ostree/deploy" ]
        [ "$(cat "$W/m/state/os/default/var/home/ps5test/file")" = kept ]
        etc="$(echo "$W"/m/state/deploy/*/etc)"
        grep -q '^ps5test:' "$etc/passwd"
        grep -q added "$etc/ps5-convert-added"
        [ ! -e "$etc/shells" ]
        umount "$W/m"
        mount -o ro "${LOOP}p2" "$W/m"
        entry="$(cat "$W"/m/loader/entries/*.conf)"
        echo "$entry"
        grep -q '^options .*root=LABEL=ps5root-m2 ' <<<"$entry"
        grep -Eq '^options .*composefs(\.digest)?=' <<<"$entry"
        umount "$W/m"
    }
    "$BIN" method convert --target m2 --filesystem btrfs --backend composefs --yes
    check
    "$BIN" method convert --target m2 --rollback --yes
    mount "${LOOP}p1" "$W/m"
    [ -d "$W/m/ostree/deploy/default/var/home/ps5test" ] && [ ! -e "$W/m/state" ] && [ ! -e "$W/m/ps5-ostree" ]
    umount "$W/m"
    mount -o ro "${LOOP}p2" "$W/m"
    if grep -qs composefs "$W"/m/loader/entries/*.conf; then exit 1; fi
    umount "$W/m"
    "$BIN" method convert --target m2 --filesystem ext4 --yes
    [ "$(blkid -p -o value -s TYPE "${LOOP}p1")" = ext4 ]
    mount "${LOOP}p1" "$W/m"
    [ "$(cat "$W/m/ostree/deploy/default/var/home/ps5test/file")" = kept ] && [ ! -e "$W/m/ext2_saved" ]
    umount "$W/m"
    "$BIN" method convert --target m2 --filesystem btrfs --backend composefs --yes
    check
    "$BIN" method convert --target m2 --finish --yes
    mount "${LOOP}p1" "$W/m"
    [ ! -e "$W/m/ps5-ostree" ] && [ ! -e "$W/m/ext2_saved" ]
    [ "$(cat "$W/m/state/os/default/var/home/ps5test/file")" = kept ]
    cat "$W"/m/state/deploy/*/*.origin
    umount "$W/m"
    # No ext4 to go back to now; composefs to ostree is.
    if "$BIN" method convert --target m2 --filesystem ext4 --yes; then exit 1; fi
    on_ostree() {
        mount "${LOOP}p1" "$W/m"
        [ -d "$W/m/ps5-composefs/composefs" ] && [ ! -e "$W/m/composefs" ]
        [ "$(cat "$W/m/ostree/deploy/default/var/home/ps5test/file")" = kept ]
        grep -q '^ps5test:' "$W"/m/ostree/deploy/default/deploy/*.0/etc/passwd
        umount "$W/m"
    }
    "$BIN" method convert --target m2 --backend ostree --yes
    on_ostree
    # ostree's deployments are immutable: rollback has to unlock them.
    "$BIN" method convert --target m2 --rollback --yes
    mount "${LOOP}p1" "$W/m"
    [ -d "$W/m/composefs" ] && [ ! -e "$W/m/ostree" ] && [ ! -e "$W/m/ps5-composefs" ]
    [ "$(cat "$W/m/state/os/default/var/home/ps5test/file")" = kept ]
    umount "$W/m"
    mount -o ro "${LOOP}p2" "$W/m"
    grep -Eq '^options .*composefs(\.digest)?=' "$W"/m/loader/entries/*.conf
    umount "$W/m"
    "$BIN" method convert --target m2 --backend ostree --yes
    on_ostree
    "$BIN" method convert --target m2 --finish --yes
    mount "${LOOP}p1" "$W/m"
    [ ! -e "$W/m/ps5-composefs" ]
    umount "$W/m"
    mount -o ro "${LOOP}p2" "$W/m"
    if grep -qs composefs "$W"/m/loader/entries/*.conf; then exit 1; fi
    umount "$W/m"
    [ ! -e /run/ps5-install-runtime ]
    echo "=== conversions ok ==="
    exit 0
fi

parts="$("$BIN" init --yes)"
echo "$parts"
# udev re-reads the partitions of a disk a writer closed: before addpart.
udevadm settle 2>/dev/null || sleep 1
for n in 1 2; do
    read -r first last < <(lba $n)
    addpart "$LOOP" "$n" "$first" "$((last - first + 1))"
done
udevadm settle 2>/dev/null || sleep 1
[ -z "$(blkid -p -o value -s PTTYPE "$LOOP")" ]
"$BIN" udev "$(basename "$LOOP")p2" | tee /dev/stderr | grep -qx 'ID_PART_ENTRY_TYPE=c12a7328-f81f-11d2-ba4b-00a0c93ec93b'
PS5_INSTALL_EFI=none "$BIN" install --backend composefs --label ps5cfs --yes "$IMAGE"
[ "$(blkid -o value -s TYPE "${LOOP}p1")" = ext4 ]
[ "$(blkid -o value -s LABEL "${LOOP}p1")" = ps5cfs ]
[ "$(blkid -o value -s TYPE "${LOOP}p2")" = vfat ]
dumpe2fs -h "${LOOP}p1" 2>/dev/null | grep -q '^Filesystem features:.* verity'
mount "${LOOP}p1" "$W/m"
ls "$W/m"
[ -d "$W/m/composefs" ] && [ -d "$W/m/state/deploy" ] && [ ! -e "$W/m/ostree/deploy" ]
umount "$W/m"
mount -o ro "${LOOP}p2" "$W/m"
find "$W/m" -type f | sort
entry="$(cat "$W"/m/loader/entries/*.conf)"
echo "$entry"
grep -q '^options .*root=LABEL=ps5cfs ' <<<"$entry"
grep -Eq '^options .*composefs(\.digest)?=' <<<"$entry"
ls "$W"/m/EFI/Linux/bootc_composefs-*/
umount "$W/m"
[ ! -e /run/ps5-install-runtime ]
echo "=== bootc install with the composefs backend ok ==="
