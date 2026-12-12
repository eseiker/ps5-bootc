#!/bin/bash
# In a Fedora container (build.sh): /src with .config, /asahi.config on top, the installed tree to /out.
set -euo pipefail

dnf -y -q install gcc make bison flex bc perl openssl openssl-devel elfutils-libelf-devel dwarves \
    rust rust-src bindgen-cli clang-libs ccache python3 zstd xz gzip kmod findutils diffutils hostname >/dev/null

# LOCALVERSION set (empty): no "+" for a tree that is not a release tag.
export LOCALVERSION='' PATH="/usr/lib64/ccache:$PATH" CCACHE_DIR=/ccache CCACHE_BASEDIR=/src CCACHE_NOHASHDIR=1 CCACHE_MAXSIZE=4G
cd /src
make -s rustavailable
scripts/kconfig/merge_config.sh -m .config /asahi.config
make -s olddefconfig
# olddefconfig drops options whose dependencies are missing (no Rust: no GPU driver).
missing="$(grep '^CONFIG_.*=' /asahi.config | grep -vxFf .config || true)"
[ -z "$missing" ] || { echo "dropped by olddefconfig:" >&2; echo "$missing" >&2; exit 1; }

ccache -z
make -j"$(nproc)" vmlinuz.efi modules dtbs
ccache -s

KVER="$(make -s kernelrelease)"
M="/out/usr/lib/modules/$KVER"
make -s modules_install INSTALL_MOD_PATH=/out/usr INSTALL_MOD_STRIP=1 DEPMOD=true
rm -f "$M/build" "$M/source"
make -s dtbs_install INSTALL_DTBS_PATH="$M/dtb"
install -m 0644 arch/arm64/boot/vmlinuz.efi "$M/vmlinuz"
install -m 0644 System.map "$M/System.map"
install -m 0644 .config "$M/config"
