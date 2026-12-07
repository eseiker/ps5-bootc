#!/bin/bash
# Usage: stage1/build.sh <out.img> [<installer.img> <modules dir>|none]
# Stage-1 from psboot-ps5, at the commit Cargo.lock pins, and the installer: stage-1 with
# installer/extend.sh's on top. Beside them: ps5boot, uboot-shim and psboot-stub.efi.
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
# owner/name: the installer looks for its runtime under this owner (Cargo.toml's otherwise).
# PS5_BOOTC_RUNTIME_DIGEST=sha256:<hex> of the runtime's manifest: the installer takes that one only.
EXTEND="$ROOT" EXTEND_SH=stage1/installer/extend.sh EXTEND_ENV="PS5_BOOTC_REPO PS5_BOOTC_RUNTIME_DIGEST" \
    bash "$P/stage1/build.sh" "$@"
