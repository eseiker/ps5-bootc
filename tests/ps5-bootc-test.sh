#!/bin/bash
# The ps5-bootc payload built for the host, with a stand-in registry (that
# redirects the disk blob and cuts its first download off) and a stand-in
# PS5 file system: the stick's image from its ext4, a reinstall and what must
# not write, the boot files into /data from ps5-boot and from the stick,
# updating them, and the installer settings when Linux starts.
# Needs cargo, python3, curl, jq, cpio, zstd, fdisk, e2fsprogs, dosfstools,
# mtools.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
W="$(mktemp -d)"
trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$W"' EXIT
[ -z "${KEEP:-}" ] || trap "kill \$(jobs -p) 2>/dev/null" EXIT
cd "$W"

"$ROOT/payload/ps5-bootc/deps.sh"
printf '\177ELF stand-in' > loader.elf
(cd "$ROOT/payload/ps5-bootc" && PS5_BOOTC_LOADER="$W/loader.elf" cargo build --release --locked -q)
BIN="$ROOT/payload/ps5-bootc/target/release/ps5-bootc"
fails() { if "$@"; then echo "expected to fail: $*" >&2; exit 1; fi; }

# The disk image: p2 "ps5boot" FAT32 1..100 MiB, p1 "ps5root" 100..200 MiB.
mkdir in
printf 'xx%.0s' {1..256} > in/bzImage
printf 'HdrS' | dd of=in/bzImage bs=1 seek=$((0x202)) conv=notrunc status=none
head -c 9M /dev/urandom >> in/bzImage
head -c 3M /dev/urandom > in/initrd.img
head -c 7M /dev/urandom | zstd -q -c > in/install.img
echo "root=LABEL=ps5root rw console=tty0" > in/cmdline.txt
printf '0x20\n' > in/vram.txt
head -c 5M /dev/urandom > in/notes-with-a-long-name.bin
truncate -s 201M disk.img
sfdisk --quiet disk.img <<END
label: gpt
start=204800, size=204800, type=linux, name=ps5root
start=2048, size=202752, type=uefi, name=ps5boot
END
mkfs.vfat -F 32 -n boot -C fat.img $((202752 / 2)) > /dev/null
mcopy -i fat.img in/notes-with-a-long-name.bin in/bzImage in/initrd.img in/install.img in/cmdline.txt in/vram.txt ::/
dd if=fat.img of=disk.img bs=1M seek=1 conv=notrunc status=none
# The image's root: another image, and incompressible bulk.
o=tree2/ostree/deploy/default/deploy
mkdir -p "$o"
printf '[origin]\ncontainer-image-reference=ostree-unverified-registry:ghcr.io/eseiker/ps5-aurora:latest\n' > "$o/cccc.0.origin"
head -c 60M /dev/urandom > tree2/bulk
mke2fs -q -F -t ext4 -L ps5root -d tree2 root.bin 100M
dd if=root.bin of=disk.img bs=1M seek=100 conv=notrunc status=none
# Two zstd frames.
{ head -c 150M disk.img | zstd -q -T0 -c; tail -c +$((150 * 1048576 + 1)) disk.img | zstd -q -T0 -c; } > blob
DIGEST="sha256:$(sha256sum blob | cut -d' ' -f1)"
echo "$DIGEST" > digest

# The stick's root as bootc leaves it after a `bootc switch`, with enough
# entries that the deploy directory spans several blocks.
d=tree/ostree/deploy/default/deploy
mkdir -p "$d"
for i in $(seq 300); do mkdir "$d/$(printf '%064d' "$i").0"; done
printf '[origin]\ncontainer-image-reference=ostree-unverified-registry:ghcr.io/eseiker/ps5-aurora:latest\n' > "$d/aaaa.0.origin"
printf '[origin]\ncontainer-image-reference=ostree-image-signed:docker://ghcr.io/eseiker/ps5-bazzite:latest\n' > "$d/bbbb.0.origin"
touch -d 2026-01-01 "$d/aaaa.0.origin"
touch -d 2026-02-01 "$d/bbbb.0.origin"
mke2fs -q -F -t ext4 -L ps5root -d tree root.orig 128M
mkdir -p fs/dev fs/mnt/usb0
stick() { cp "$1" fs/dev/da0p1; }
stick root.orig
cp in/bzImage fs/mnt/usb0/

# The boot files (ps5-boot), one layer each.
mkdir boot
cp in/bzImage in/initrd.img in/install.img in/cmdline.txt in/vram.txt boot/

cat > registry.py <<'EOF'
import hashlib, http.server, json, os, sys, time
blob = open("blob", "rb").read()
cut = [True]
def boot():
    return {"sha256:" + hashlib.sha256(open("boot/" + n, "rb").read()).hexdigest(): n for n in sorted(os.listdir("boot"))}
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def send(self, code, body, extra=()):
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        p = self.path
        if p.startswith("/token"):
            return self.send(200, b'{"token":"t"}')
        if self.headers.get("Authorization") != "Bearer t" and not p.startswith("/storage"):
            return self.send(401, b"{}")
        if "/ps5-boot/manifests/" in p:
            open("manifests.log", "a").write(p + "\n")
            m = {"layers": [{"digest": d, "size": os.path.getsize("boot/" + n),
                             "annotations": {"org.opencontainers.image.title": n}} for d, n in boot().items()]}
            return self.send(200, json.dumps(m).encode())
        if "/ps5-boot/blobs/" in p:
            return self.send(200, open("boot/" + boot()[p.rsplit("/", 1)[1]], "rb").read())
        if "/manifests/" in p:
            m = {"layers": [{"digest": open("digest").read().strip(), "size": len(blob),
                             "annotations": {"org.opencontainers.image.title": "test.img.zst"}}]}
            return self.send(200, json.dumps(m).encode())
        if "/blobs/" in p:
            return self.send(307, b"", [("Location", "/storage/blob")])
        if p == "/storage/blob":
            start = int(self.headers.get("Range", "bytes=0-")[6:].rstrip("-"))
            body = blob[start:]
            self.send_response(206 if start else 200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if cut[0]:
                cut[0] = False
                self.wfile.write(body[: len(body) // 3])
                self.close_connection = True
                return
            if os.path.exists("slow"):
                for i in range(0, len(body), 1 << 20):
                    self.wfile.write(body[i : i + (1 << 20)])
                    time.sleep(0.05)
                return
            self.wfile.write(body)
            return
        self.send(404, b"{}")
    def log_message(self, *a):
        pass
http.server.ThreadingHTTPServer(("127.0.0.1", 18080), H).serve_forever()
EOF
python3 registry.py 2> registry.log &
for _ in $(seq 50); do curl -fs 127.0.0.1:18080/token > /dev/null && break; sleep 0.2; done
serve() {
  "$BIN" > log 2>&1 &
  for _ in $(seq 50); do curl -fs localhost:8085/api/status > /dev/null && break; sleep 0.2; done
}
PS5_BOOTC_FS="$W/fs" PS5_BOOTC_REGISTRY=http://127.0.0.1:18080 serve

api() { curl -m 20 -fsS -H "Content-Type: application/json" "localhost:8085/api/$1" "${@:2}"; }
job() { # <name> [json]: runs it, fails if it failed
  local n body='{}'
  [ $# -lt 2 ] || body="$2"
  n="$(grep -cE "^$1: (done|FAILED)" log || true)"
  api "$1" -XPOST -d "$body" > /dev/null
  for _ in $(seq 600); do
    [ "$(grep -cE "^$1: (done|FAILED)" log || true)" -gt "$n" ] && break
    sleep 0.1
  done
  grep -E "^$1: (done|FAILED)" log | tail -1 | grep -q done
}
same_head() { cmp -s <(head -c 1M fs/dev/da0p1) <(head -c 1M root.orig); }

echo "=== the image the stick follows ==="
api status | tee status.json; echo
[ "$(jq -r .stick.image status.json)" = ghcr.io/eseiker/ps5-bazzite:latest ]

echo "=== only the UI's own requests ==="
code() { curl -s -o /dev/null -w '%{http_code}' "${@:2}" "localhost:8085/api/$1"; }
[ "$(code status)" = 200 ]
[ "$(code status -H 'Host: ps5.example.com:8085')" = 403 ]
[ "$(code cancel -XPOST -d '{}')" = 403 ]
[ "$(code cancel -XPOST -d '{}' -H 'Content-Type: text/plain')" = 403 ]
json=(-XPOST -d '{}' -H 'Content-Type: application/json')
[ "$(code cancel "${json[@]}" -H 'Origin: http://example.com')" = 403 ]
[ "$(code cancel "${json[@]}" -H 'Origin: http://localhost:8085')" = 200 ]

echo "=== reinstall ==="
job reinstall
cmp <(head -c 100M fs/dev/da0p1) root.bin
cmp <(tail -c +$((100 * 1048576 + 1)) fs/dev/da0p1) <(tail -c +$((100 * 1048576 + 1)) root.orig)
grep -q '^ghcr.io/eseiker/ps5-bazzite:latest$' fs/mnt/usb0/ps5-reinstall.last
grep -qE "[1-9] resumes" log
[ "$(api status | jq -r .stick.image)" = ghcr.io/eseiker/ps5-aurora:latest ]

echo "=== a wrong digest writes everything but the first MiB ==="
stick root.orig
echo "sha256:$(printf '0%.0s' {1..64})" > digest
fails job reinstall '{"image":"ghcr.io/x/y:t"}'
grep -q "FAILED: digest" log
same_head
echo "$DIGEST" > digest

echo "=== cancelled ==="
stick root.orig
touch slow
n="$(grep -c "^reinstall: FAILED" log || true)"
api reinstall -XPOST -d '{}' > /dev/null
for _ in $(seq 100); do api log | jq -e '.progress.done > 10000000' > /dev/null && break; sleep 0.1; done
api cancel -XPOST > /dev/null
for _ in $(seq 100); do [ "$(grep -c "^reinstall: FAILED" log || true)" -gt "$n" ] && break; sleep 0.1; done
grep "^reinstall: FAILED" log | tail -1 | grep -q cancelled
same_head
rm slow

echo "=== an image that does not fit writes nothing ==="
mke2fs -q -F -t ext4 -L ps5root small.img 64M
stick small.img
fails job reinstall
grep -q "does not fit" log
cmp fs/dev/da0p1 small.img

echo "=== boot files from the stick ==="
cp in/initrd.img in/vram.txt fs/mnt/usb0/
echo "root=x" > fs/mnt/usb0/cmdline.txt
fails job data-boot
api file?name=stick/cmdline.txt -XPOST -d '{"text":"ps5boot.root=LABEL=ps5root-m2 quiet"}'
job data-boot
for f in bzImage initrd.img vram.txt; do cmp "in/$f" "fs/data/ps5-linux/$f"; done
grep -qx "ps5boot.root=LABEL=ps5root-m2 quiet" fs/data/ps5-linux/cmdline.txt

echo "=== boot files and the installer from ps5-boot ==="
rm -rf fs/mnt/usb0 fs/data
fails job data-boot
api file?name=data/ps5-install.txt -XPOST -d '{"text":"# ps5-install\nimage=ghcr.io/x/y:t\nwifi_ssid=net\nwifi_psk=secret"}'
job data-boot
cmp in/bzImage fs/data/ps5-linux/bzImage
cmp in/vram.txt fs/data/ps5-linux/vram.txt
cmp <(tail -c "$(stat -c %s in/install.img)" fs/data/ps5-linux/initrd.img) in/install.img
head -c "$(($(stat -c %s fs/data/ps5-linux/initrd.img) - $(stat -c %s in/install.img)))" fs/data/ps5-linux/initrd.img |
  cpio -i --quiet --to-stdout ps5-install.conf > conf
cat conf
grep -qx "image=ghcr.io/x/y:t" conf && grep -qx "wifi_psk=secret" conf && grep -q "^time=[0-9]" conf
grep -qx "root=LABEL=ps5root rw console=tty0 ps5boot.root=LABEL=ps5root-m2" fs/data/ps5-linux/cmdline.txt
grep -q '/ps5-boot/manifests/latest$' manifests.log

echo "=== kept: cmdline.txt with a root, vram.txt ==="
echo "ps5boot.root=LABEL=other mine" > fs/data/ps5-linux/cmdline.txt
echo 0x10 > fs/data/ps5-linux/vram.txt
job data-boot
grep -qx "ps5boot.root=LABEL=other mine" fs/data/ps5-linux/cmdline.txt
grep -qx 0x10 fs/data/ps5-linux/vram.txt

echo "=== Start Linux: the settings from ps5-install.txt as it is now ==="
api file?name=data/ps5-install.txt -XPOST -d '{"text":"image=ghcr.io/x/y:t\ndryrun=1\nboot=pr-7"}'
fails job linux
grep -q "installer settings from ps5-install.txt" log
settings() {
  head -c "$(($(stat -c %s fs/data/ps5-linux/initrd.img) - $(stat -c %s boot/install.img)))" fs/data/ps5-linux/initrd.img |
    cpio -i --quiet --to-stdout ps5-install.conf
}
cmp <(tail -c "$(stat -c %s boot/install.img)" fs/data/ps5-linux/initrd.img) boot/install.img
settings | grep -qx dryrun=1
[ "$(settings | grep -c '^time=')" = 1 ]

echo "=== updating the boot files: the stick and /data ==="
cp in/bzImage boot/bzImage && head -c 1M /dev/urandom >> boot/bzImage
head -c 5M /dev/urandom | zstd -q -c > boot/install.img
head -c 2M /dev/urandom > boot/initrd.img
mkdir -p fs/mnt/usb0 && cp in/bzImage in/initrd.img in/cmdline.txt fs/mnt/usb0/
job boot-files '{"ref":"pr-7"}'
grep -q '/ps5-boot/manifests/pr-7$' manifests.log
for f in bzImage initrd.img install.img; do cmp "boot/$f" "fs/mnt/usb0/$f"; done
cmp in/cmdline.txt fs/mnt/usb0/cmdline.txt
cmp boot/bzImage fs/data/ps5-linux/bzImage
cmp <(tail -c "$(stat -c %s boot/install.img)" fs/data/ps5-linux/initrd.img) boot/install.img
settings | grep -qx dryrun=1
# /data copied from the stick: stage-1 alone.
cp in/initrd.img fs/data/ps5-linux/initrd.img
job boot-files '{"ref":"ghcr.io/eseiker/ps5-boot:pr-8"}'
grep -q '/ps5-boot/manifests/pr-8$' manifests.log
cmp boot/initrd.img fs/data/ps5-linux/initrd.img
rm -rf fs/mnt/usb0

echo "=== saving /data's cmdline.txt without a root adds the M.2's ==="
api file?name=data/cmdline.txt -XPOST -d '{"text":"quiet"}'
grep -qx "quiet ps5boot.root=LABEL=ps5root-m2" fs/data/ps5-linux/cmdline.txt
api file?name=data/cmdline.txt -XPOST -d '{"text":""}'
grep -qx "ps5boot.root=LABEL=ps5root-m2" fs/data/ps5-linux/cmdline.txt

cat log

if [ -n "${GHCR_BOOT:-}" ]; then
  echo "=== the boot files $GHCR_BOOT from ghcr.io ==="
  kill %2 && wait %2 || true
  rm -rf fs/data
  PS5_BOOTC_FS="$W/fs" serve
  api file?name=data/ps5-install.txt -XPOST -d "{\"text\":\"image=ghcr.io/x/y\nboot=$GHCR_BOOT\"}"
  job data-boot || { cat log; exit 1; }
  cat log
  [ "$(dd if=fs/data/ps5-linux/bzImage bs=1 skip=$((0x202)) count=4 status=none)" = HdrS ]
fi
echo "ps5-bootc: ok"
