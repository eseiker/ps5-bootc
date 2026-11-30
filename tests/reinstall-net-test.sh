#!/bin/bash
# Tests the HTTPS client of the reinstall payload (payload/reinstall/
# http.c, Mbed TLS) on the host against the real ghcr.io: a registry
# token, a disk image's manifest, and the start of its blob through the
# redirect to GitHub's blob storage, which must be the image's GPT, and
# the same bytes again from an offset, as a resumed download asks.
# Then the data-boot payload's download (payload/data-boot: registry.c
# and bootfiles.c) must read the kernel out of the image's FAT partition
# without the rest of the blob. Last, a build that trusts no CA of the
# server must refuse it.
# Needs gcc, git, curl, jq and zstd; network.
#   DEPS     where payload/reinstall/deps.sh puts the sources (fetched
#            if missing)
#   IMAGE    disk image to read (default ghcr.io/<owner>/ps5-bazzite-disk:latest)
#   CA_BUNDLE  CA list to trust instead of the pinned one, e.g. behind a
#            TLS-intercepting proxy (with HTTPS_PROXY)
set -euo pipefail
HERE="$(cd "$(dirname "$0")/.." && pwd)"
SRC="$HERE/payload/reinstall"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
DEPS="$(realpath -m "${DEPS:-$WORK/deps}")"
"$SRC/deps.sh" "$DEPS"
CA_BUNDLE="$(realpath "${CA_BUNDLE:-$DEPS/cacert.pem}")"
owner="${GITHUB_REPOSITORY_OWNER:-eseiker}"
IMAGE="${IMAGE:-ghcr.io/${owner,,}/ps5-bazzite-disk:latest}"
repo="${IMAGE#ghcr.io/}"; tag="${repo##*:}"; repo="${repo%:*}"
cd "$WORK"

flags=(-O2 -I"$DEPS/mbedtls/include" -I"$SRC" "-DMBEDTLS_USER_CONFIG_FILE=\"tls-config.h\"")
mkdir obj
printf '%s\n' "$DEPS"/mbedtls/library/*.c |
  xargs -P "$(nproc)" -I{} sh -c 'gcc "$@" -c "$0" -o "obj/$(basename "$0" .c).o"' {} "${flags[@]}"
ar rcs libmbedtls.a obj/*.o
build() { # <output> <CA bundle>
  gcc -Wall -Wextra -Werror "${flags[@]}" "-DCA_BUNDLE=\"$2\"" -o "$1" \
    "$SRC/host-get.c" "$SRC/http.c" libmbedtls.a
}
build get "$CA_BUNDLE"
gcc -Wall -Wextra -Werror "${flags[@]}" -I"$HERE/payload/data-boot" \
  "-DCA_BUNDLE=\"$CA_BUNDLE\"" -o get-boot "$HERE/payload/data-boot/host-net.c" \
  "$HERE/payload/data-boot/bootfiles.c" "$SRC/http.c" "$SRC/registry.c" libmbedtls.a -lzstd

echo "=== token, manifest and blob of $repo:$tag ==="
token="$(./get "https://ghcr.io/token?scope=repository:$repo:pull&service=ghcr.io" | jq -r .token)"
[ -n "$token" ] && [ "$token" != null ]
./get "https://ghcr.io/v2/$repo/manifests/$tag" "Bearer $token" \
  application/vnd.oci.image.manifest.v1+json > manifest.json
digest="$(jq -r '.layers[0].digest' manifest.json)"
echo "layer $digest, $(jq -r '.layers[0].size' manifest.json) bytes"
# The first 4 MiB of the zstd stream hold the image's first MiB.
./get "https://ghcr.io/v2/$repo/blobs/$digest" "Bearer $token" "" $((4 << 20)) > start.zst
{ zstd -dc start.zst 2>/dev/null || true; } | head -c 1M > start.img
[ "$(dd if=start.img bs=1 skip=512 count=8 status=none)" = "EFI PART" ]
echo "GPT found"

echo "=== resuming the blob from 1 MiB (Range) ==="
./get "https://ghcr.io/v2/$repo/blobs/$digest" "Bearer $token" "" $((1 << 20)) $((1 << 20)) |
  head -c 1M > resumed.zst
cmp resumed.zst <(tail -c +$((1048576 + 1)) start.zst | head -c 1M)
echo "same bytes"

echo "=== the boot files of ghcr.io/$repo:$tag (data-boot) ==="
./get-boot "ghcr.io/$repo:$tag" | tee boot.txt
grep -q '^bzImage [0-9]* HdrS$' boot.txt
grep -q '^initrd.img ' boot.txt
size="$(jq -r '.layers[0].size' manifest.json)"
fed="$(sed -n 's/^downloaded \([0-9]*\) bytes$/\1/p' boot.txt)"
[ "$fed" -lt $((size / 10)) ]

echo "=== a server no trusted CA signed ==="
openssl req -x509 -newkey rsa:2048 -nodes -subj /CN=nobody -days 1 \
  -keyout key.pem -out other-ca.pem 2>/dev/null
build get-untrusted "$WORK/other-ca.pem"
if ./get-untrusted "https://ghcr.io/token" 2>err.txt >/dev/null; then
  echo "expected a certificate error" >&2; exit 1
fi
cat err.txt
grep -q certificate err.txt
