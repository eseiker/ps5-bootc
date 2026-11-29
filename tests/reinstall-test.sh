#!/bin/bash
# Tests the writer of the reinstall payload (payload/reinstall) on the
# host: a small disk image laid out like disk/make-disk.sh, compressed
# like the disk workflow, goes onto a bigger "root partition". Then a
# cut-off download and a wrong digest must leave the partition's first
# MiB (the old superblock) as it was, and an image that does not fit
# must not write at all. Last, the ext4 reader must find the image that
# the newest deployment follows.
# Needs gcc, libzstd-dev, zstd, fdisk and e2fsprogs.
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
SRC="$HERE/payload/reinstall"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"

gcc -O2 -Wall -Wextra -Werror -o host "$SRC/host.c" "$SRC/writer.c" "$SRC/sha256.c" \
    "$SRC/ext4.c" -lzstd

# p2 "ps5boot" 1..4 MiB, p1 "ps5root" 4..40 MiB, backup GPT behind it.
truncate -s 41M disk.img
sfdisk --quiet disk.img <<END
label: gpt
start=8192, size=73728, type=linux, name=ps5root
start=2048, size=6144, type=uefi, name=ps5boot
END
head -c 3M /dev/urandom | dd of=disk.img bs=1M seek=1 conv=notrunc status=none
head -c 36M /dev/urandom > root.bin
dd if=root.bin of=disk.img bs=1M seek=4 conv=notrunc status=none
zstd -q -T0 -10 disk.img -o disk.img.zst
digest="sha256:$(sha256sum disk.img.zst | cut -d' ' -f1)"

# `! cmd` would not stop the script under set -e.
fails() { if "$@"; then echo "expected to fail: $*" >&2; exit 1; fi; }
old() { head -c 64M /dev/urandom > target.bin; cp target.bin target.orig; }
same_head() { cmp -s <(head -c 1M target.bin) <(head -c 1M target.orig); }

echo "=== a whole image ==="
old
./host disk.img.zst target.bin "$digest"
cmp <(head -c 36M target.bin) root.bin
cmp <(tail -c +$((36 * 1048576 + 1)) target.bin) <(tail -c +$((36 * 1048576 + 1)) target.orig)

echo "=== a compressible image, in the network's 256 KiB reads and in small ones ==="
# Mostly zeros, like a real root: here the last frame ends with a full
# output buffer, which the payload once took for an unfinished stream.
{ head -c 4M /dev/urandom; head -c 32M /dev/zero; } > root2.bin
cp disk.img disk2.img
dd if=root2.bin of=disk2.img bs=1M seek=4 conv=notrunc status=none
zstd -q -T0 -10 disk2.img -o disk2.img.zst
digest2="sha256:$(sha256sum disk2.img.zst | cut -d' ' -f1)"
for chunk in 262144 1000; do
  old
  CHUNK=$chunk ./host disk2.img.zst target.bin "$digest2"
  cmp <(head -c 36M target.bin) root2.bin
done

echo "=== a cut-off download ==="
old
head -c $(($(stat -c %s disk.img.zst) / 2)) disk.img.zst > cut.zst
fails ./host cut.zst target.bin "$digest"
same_head

echo "=== a wrong digest ==="
old
fails ./host disk.img.zst target.bin "sha256:$(printf '0%.0s' {1..64})"
same_head

echo "=== an image that does not fit ==="
truncate -s 20M target.bin; cp target.bin target.orig
fails ./host disk.img.zst target.bin "$digest"
cmp target.bin target.orig

echo "=== the image of the newest deployment ==="
# As bootc leaves it after a `bootc switch`, with enough entries that
# the deploy directory spans several blocks (and gets an htree).
d=root/ostree/deploy/default/deploy
mkdir -p "$d" root/ostree/repo
for i in $(seq 300); do mkdir "$d/$(printf '%064d' "$i").0"; done
printf '[origin]\ncontainer-image-reference=ostree-unverified-registry:ghcr.io/eseiker/ps5-aurora:latest\n' \
    > "$d/aaaa.0.origin"
printf '[origin]\ncontainer-image-reference=ostree-image-signed:docker://ghcr.io/eseiker/ps5-bazzite:latest\n' \
    > "$d/bbbb.0.origin"
touch -d '2026-01-01' "$d/aaaa.0.origin"
touch -d '2026-02-01' "$d/bbbb.0.origin"
mke2fs -q -F -t ext4 -L ps5root -d root fs.img 64M
[ "$(./host --ref fs.img)" = ghcr.io/eseiker/ps5-bazzite:latest ]
touch -d '2026-03-01' "$d/aaaa.0.origin"
rm fs.img && mke2fs -q -F -t ext4 -L ps5root -d root fs.img 64M
[ "$(./host --ref fs.img)" = ghcr.io/eseiker/ps5-aurora:latest ]
rm -rf root/ostree/deploy fs.img && mke2fs -q -F -t ext4 -d root fs.img 64M
fails ./host --ref fs.img > out.txt
grep -q 'no /ostree/deploy' out.txt

echo "=== done ==="
