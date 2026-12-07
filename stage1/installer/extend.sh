# Sourced by psboot-ps5's stage1/mkinitramfs.sh after stage-1 is packed: the installer is stage-1's root ($R)
# with ps5-bootc-install, e2fsprogs and its modules. $2: the installer image, $3: the modules root or none.
build ps5-bootc-install /ext/Cargo.toml
apk add --no-cache e2fsprogs e2fsprogs-extra >/dev/null
for b in e2fsck tune2fs resize2fs; do
    p="$(command -v "$b")" || { echo "no $b" >&2; exit 1; }
    copy_bin "$R" "$p"
done
mkdir -p "$R/usr/bin"
for d in "$R/usr/bin" "$(dirname "$2")"; do
    install -m 0755 "$T/ps5-bootc-install" "$d/"
done
add_modules /ext/stage1/installer/modules installer.list "$3"
