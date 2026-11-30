#!/bin/bash
# Tests build/m2/ps5-m2-install on files instead of an M.2 SSD.
# init: the GPT must be where and what the PS5 kernel's parser expects
# (checked by a Python copy of its rules), and a blank drive must be
# refused. install: a stand-in curl serves a disk image laid out like
# disk/make-disk.sh as a registry would, cutting the first download off;
# the root must end up on the partition with its own UUID and label,
# grown, with the BLS entry and cmdline.txt pointing at it; and without
# a FAT partition (PS5_M2_EFI=none), as stage-1's installer runs it.
# Usage: sudo tests/m2-test.sh   (needs e2fsprogs, fdisk, zstd, python3)
set -euo pipefail
[ "$(id -u)" -eq 0 ] || { echo "run as root" >&2; exit 1; }
HERE="$(cd "$(dirname "$0")/.." && pwd)"
M2="$HERE/build/m2/ps5-m2-install"
WORK="$(mktemp -d)"
trap 'mountpoint -q "$WORK/mnt" && umount "$WORK/mnt"; rm -rf "$WORK"' EXIT
cd "$WORK"

fails() { if "$@"; then echo "expected to fail: $*" >&2; exit 1; fi; }

echo "=== init refuses a drive PS5 OS never formatted ==="
truncate -s 8G blank.img
fails env PS5_M2_DISK=blank.img "$M2" init --yes

echo "=== init ==="
truncate -s 8G ssd.img
# Stand-ins for what PS5 OS keeps: its first 32 MiB and last 34224 sectors.
head -c 32M /dev/urandom > ps5-head.bin
head -c $((34224 * 512)) /dev/urandom > ps5-tail.bin
dd if=ps5-head.bin of=ssd.img conv=notrunc status=none
dd if=ps5-tail.bin of=ssd.img bs=512 seek=$((8 * 2097152 - 34224)) conv=notrunc status=none
PS5_M2_DISK=ssd.img "$M2" init --yes
cmp <(head -c 32M ssd.img) ps5-head.bin
cmp <(tail -c $((34224 * 512)) ssd.img) ps5-tail.bin

python3 - ssd.img > part.txt <<'EOF'
# The checks of block/partitions/efi.c with the PS5 patch, for nvme.
import struct, sys, zlib
f = open(sys.argv[1], "rb")
def lba(n, count=1):
    f.seek(n * 512)
    return f.read(512 * count)
f.seek(0, 2)
total = f.tell() // 512
last = total - 1 - 34224
mbr = lba(65536)
assert mbr[510:512] == b"\x55\xaa"
os_type, start = mbr[446 + 4], struct.unpack_from("<I", mbr, 446 + 8)[0]
assert os_type == 0xEE and start == 65537, (os_type, start)
def header(n):
    h = lba(n)
    sig, rev, size, crc = struct.unpack_from("<8sIII", h)
    assert sig == b"EFI PART" and size == 92
    assert zlib.crc32(h[:16] + b"\0" * 4 + h[20:92]) == crc, "header crc"
    my, alt, first, lastu = struct.unpack_from("<QQQQ", h, 24)
    elba, num, esize, ecrc = struct.unpack_from("<QIII", h, 72)
    assert my == n and esize == 128
    assert first <= last and lastu <= last and first <= lastu
    entries = lba(elba, num * esize // 512)
    assert zlib.crc32(entries) == ecrc, "entries crc"
    return alt, first, lastu, entries
alt, first, lastu, entries = header(65537)
assert alt == last
alt2, _, _, entries2 = header(last)
assert alt2 == 65537 and entries2 == entries
s, e = struct.unpack_from("<QQ", entries, 32)
name = entries[56:128].decode("utf-16-le").rstrip("\0")
assert entries[:16] == bytes.fromhex("af3dc60f838472478e793d69d8477de4")
assert name == "ps5root-m2", name
assert s % 2048 == 0 and (e + 1) % 2048 == 0 and first <= s < e <= lastu
assert entries[128:] == b"\0" * (len(entries) - 128)
print(s, e)
EOF
read -r start end < part.txt
echo "partition 1: $start..$end"

echo "=== install ==="
# A disk image like disk/make-disk.sh writes: p2 "ps5boot" 1..4 MiB,
# p1 "ps5root" from 4 MiB, an ext4 with a BLS entry.
truncate -s 69M disk.img
sfdisk --quiet disk.img <<END
label: gpt
start=8192, size=131072, type=linux, name=ps5root
start=2048, size=6144, type=uefi, name=ps5boot
END
truncate -s 64M root.ext4
mkfs.ext4 -q -L ps5root root.ext4
mkdir mnt
mount root.ext4 mnt
mkdir -p mnt/boot/loader.0/entries
ln -s loader.0 mnt/boot/loader
cat > mnt/boot/loader/entries/ostree-1.conf <<END
title Test
version 1
options root=LABEL=ps5root rw console=tty0 ostree=/ostree/boot.1/default/x/0
END
head -c 20M /dev/urandom > data.bin
cp data.bin mnt/data
umount mnt
dd if=root.ext4 of=disk.img bs=1M seek=4 conv=notrunc status=none
zstd -q -T0 disk.img -o blob
digest="sha256:$(sha256sum blob | cut -d' ' -f1)"
size="$(stat -c %s blob)"

# Stand-in curl: token, manifest, blob with Range. The first blob
# request stops half way, as the registry's blob host does.
mkdir bin
cat > bin/curl <<EOF
#!/bin/bash
out=/dev/stdout range=0 wfmt= url=
while [ \$# -gt 0 ]; do
    case "\$1" in
        -o) out="\$2"; shift ;;
        -r) range="\${2%-}"; shift ;;
        -w) wfmt="\$2"; shift ;;
        -H) shift ;;
        -*) ;;
        *) url="\$1" ;;
    esac
    shift
done
case "\$url" in
    */token*) echo '{"token":"t0k3n"}' ;;
    */manifests/latest)
        echo '{"schemaVersion":2,"layers":[{"mediaType":"application/zstd","digest":"$digest","size":$size}]}' ;;
    */blobs/$digest)
        n=\$(($size - range))
        if [ ! -e "$WORK/cut" ]; then touch "$WORK/cut"; n=\$((n / 2)); fi
        tail -c +\$((range + 1)) "$WORK/blob" | head -c "\$n" > "\$out"
        [ -n "\$wfmt" ] && printf '%s %s' "\$([ "\$range" -gt 0 ] && echo 206 || echo 200)" "\$n"
        [ "\$n" -eq \$(($size - range)) ] || exit 18 ;;
    *) echo "unexpected url \$url" >&2; exit 22 ;;
esac
EOF
chmod +x bin/curl

truncate -s 200M part.img
mkdir -p efi modules
echo old-kernel > efi/bzImage
echo old-stage1 > efi/initrd.img
printf 'root=LABEL=ps5root rw ps5boot.root=LABEL=other console=tty0\r\n' > efi/cmdline.txt
echo new-kernel > modules/vmlinuz
echo CONFIG_BLK_DEV_NVME=y > modules/config
echo new-stage1 > stage1.img
run() {
    PATH="$WORK/bin:$PATH" PS5_M2_PART=part.img PS5_M2_EFI=efi PS5_M2_MODULES=modules \
        PS5_M2_STAGE1=stage1.img "$M2" "$@"
}

echo CONFIG_BLK_DEV_NVME=m > modules/config
fails run install ghcr.io/test/ps5-test:latest --yes
echo CONFIG_BLK_DEV_NVME=y > modules/config

run install ghcr.io/test/ps5-test:latest --yes
[ -e cut ]
[ "$(blkid -o value -s LABEL part.img)" = ps5root-m2 ]
[ "$(blkid -o value -s UUID part.img)" != "$(blkid -o value -s UUID root.ext4)" ]
blocks="$(dumpe2fs -h part.img 2>/dev/null | awk -F: '/^Block count/ {print $2 + 0}')"
bsize="$(dumpe2fs -h part.img 2>/dev/null | awk -F: '/^Block size/ {print $2 + 0}')"
[ $((blocks * bsize)) -eq $((200 << 20)) ]
mount -o ro part.img mnt
grep -qx 'options root=LABEL=ps5root-m2 rw console=tty0 ostree=/ostree/boot.1/default/x/0' \
    mnt/boot/loader/entries/ostree-1.conf
cmp mnt/data data.bin
umount mnt
[ "$(cat efi/bzImage)" = new-kernel ] && [ "$(cat efi/initrd.img)" = new-stage1 ]
[ "$(cat efi/cmdline.txt)" = "root=LABEL=ps5root rw console=tty0 ps5boot.root=LABEL=ps5root-m2" ]

echo "=== install for stage-1's installer: no FAT partition ==="
truncate -s 0 part.img && truncate -s 200M part.img
cp -a efi efi.before
rm -f cut
PATH="$WORK/bin:$PATH" PS5_M2_PART=part.img PS5_M2_EFI=none PS5_M2_MODULES=/nonexistent \
    "$M2" install ghcr.io/test/ps5-test:latest --yes
[ "$(blkid -o value -s LABEL part.img)" = ps5root-m2 ]
diff -r efi efi.before

echo "=== install refuses an image that does not fit ==="
truncate -s 32M small.img
fails env PATH="$WORK/bin:$PATH" PS5_M2_PART=small.img PS5_M2_EFI=efi PS5_M2_MODULES=modules \
    PS5_M2_STAGE1=stage1.img "$M2" install ghcr.io/test/ps5-test:latest --yes

echo "=== all m2 tests passed ==="
