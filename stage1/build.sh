#!/bin/bash
# Usage: stage1/build.sh <out.img> [<installer.img> <modules dir>|none]
# Stage-1 and the installer from psboot-ps5, at the commit Cargo.lock pins. Beside them: ps5boot, ps5-install,
# uboot-shim and psboot-stub.efi.
# STAGE1_CACHE=<dir>, UBOOT_SHIM=<file>, PSBOOT_STUB=<file>: as psboot-ps5's stage1/build.sh takes them.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
pinned() { # <repo name>: its URL and commit in Cargo.lock
    sed -n "s/^source = \"git+\(https:[^#?]*\/$1\)\(?[^#]*\)\{0,1\}#\([0-9a-f]*\)\"$/\1 \3/p" "$ROOT/Cargo.lock" | head -1 | grep . ||
        { echo "no $1 in Cargo.lock" >&2; exit 1; }
}
read -r url rev < <(pinned psboot-ps5)
read -r _ psboot < <(pinned psboot)
[ -n "${rev:-}" ] && [ -n "${psboot:-}" ] || exit 1
P="$(mktemp -d)"
trap 'rm -rf "$P"' EXIT
git init -q "$P" && git -C "$P" fetch -q --depth 1 "$url" "$rev" && git -C "$P" checkout -q FETCH_HEAD
grep -q "psboot#$psboot\"" "$P/Cargo.lock" || { echo "psboot-ps5 $rev is not at psboot $psboot" >&2; exit 1; }
# The installer's runtime (runtime/): ghcr.io/<owner>/ps5-install-runtime, the owner from
# PS5_BOOTC_REPO=<owner>/<name> or Cargo.toml's repository; by PS5_BOOTC_RUNTIME_DIGEST=sha256:<hex>, its
# manifest's, when given, else :latest.
repo="${PS5_BOOTC_REPO:-$(sed -n 's|^repository = "https://github.com/\(.*\)"$|\1|p' "$ROOT/Cargo.toml")}"
runtime="ghcr.io/$(tr '[:upper:]' '[:lower:]' <<<"${repo%%/*}")/ps5-install-runtime"
if [ -n "${PS5_BOOTC_RUNTIME_DIGEST:-}" ]; then runtime+="@$PS5_BOOTC_RUNTIME_DIGEST"; else runtime+=":latest"; fi
PS5_INSTALL_RUNTIME="$runtime" bash "$P/stage1/build.sh" "$@"
