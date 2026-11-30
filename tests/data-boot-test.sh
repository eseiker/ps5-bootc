#!/bin/bash
# Tests how the data-boot payload (payload/data-boot) takes the boot
# files out of a disk image, on the host: a small image laid out like
# disk/make-disk.sh (GPT, FAT32 "ps5boot" from 1 MiB, the root after
# it), compressed like the disk workflow. It must find the files with
# long and short names, stop well before the root, and report a FAT
# without them or an image without the partition.
# Needs gcc, libzstd-dev, zstd, fdisk, dosfstools and mtools.
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
SRC="$HERE/payload/data-boot"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"

gcc -O2 -Wall -Wextra -Werror -o host "$SRC/host.c" "$SRC/bootfiles.c" -lzstd
fails() { if "$@"; then echo "expected to fail: $*" >&2; exit 1; fi; }

# p2 "ps5boot" 1..100 MiB, p1 "ps5root" 100..300 MiB of random data.
image() { # <out.img.zst> <files...>
    rm -f disk.img
    truncate -s 301M disk.img
    sfdisk --quiet disk.img <<END
label: gpt
start=204800, size=409600, type=linux, name=ps5root
start=2048, size=202752, type=uefi, name=ps5boot
END
    mkfs.vfat -F 32 -n boot -C fat.img $((202752 / 2)) > /dev/null 2>&1
    local out="$1"
    shift
    [ $# -eq 0 ] || mcopy -i fat.img "$@" ::/
    dd if=fat.img of=disk.img bs=1M seek=1 conv=notrunc status=none
    rm fat.img
    head -c 200M /dev/urandom | dd of=disk.img bs=1M seek=100 conv=notrunc status=none
    zstd -q -T0 -10 disk.img -o "$out" -f
}

mkdir in
# A mixed-case name: a long name entry plus the short name BZIMAGE.
printf 'xx%.0s' {1..256} > in/bzImage
head -c 9M /dev/urandom >> in/bzImage
head -c 3M /dev/urandom > in/initrd.img
head -c 7M /dev/urandom > in/install.img
echo "root=LABEL=ps5root rw console=tty0" > in/cmdline.txt
printf '0x20\n' > in/vram.txt
head -c 5M /dev/urandom > in/notes-with-a-long-name.bin

echo "=== all files ==="
image disk.zst in/notes-with-a-long-name.bin in/bzImage in/initrd.img in/install.img in/cmdline.txt in/vram.txt
mkdir out
./host disk.zst out | tee log
for f in bzImage initrd.img install.img cmdline.txt vram.txt; do cmp "in/$f" "out/$f"; done
fed="$(sed -n 's/^ok: \([0-9]*\) bytes fed$/\1/p' log)"
total="$(stat -c %s disk.zst)"
echo "needed $fed of $total compressed bytes"
[ "$fed" -lt $((total / 2)) ]

echo "=== optional files missing ==="
image disk2.zst in/bzImage in/initrd.img
mkdir out2
./host disk2.zst out2
cmp in/bzImage out2/bzImage && cmp in/initrd.img out2/initrd.img
[ ! -e out2/install.img ] && [ ! -e out2/vram.txt ]

echo "=== a cut-off download ==="
head -c 200000 disk.zst > cut.zst
fails ./host cut.zst out

echo "=== no ps5boot partition ==="
truncate -s 10M nogpt.img
sfdisk --quiet nogpt.img <<END
label: gpt
start=2048, type=linux, name=ps5root
END
zstd -q nogpt.img -o nogpt.zst
fails ./host nogpt.zst out

echo "=== all data-boot tests passed ==="
