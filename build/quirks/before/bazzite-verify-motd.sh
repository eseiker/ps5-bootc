# shellcheck shell=bash
# Bazzite asks rpm-ostree about the image in every terminal where /ostree is,
# which a composefs root has too; only ostree boots have /run/ostree-booted.
motd=/etc/profile.d/verify_motd.sh
if [ -f "$motd" ]; then
    sed -i 's|\[ -e "/ostree" \] && \[ -e "/sysroot" \]|[ -e /run/ostree-booted ]|' "$motd"
    grep -q /run/ostree-booted "$motd" ||
        echo "::warning::$motd changed: composefs terminals get rpm-ostree errors"
fi
