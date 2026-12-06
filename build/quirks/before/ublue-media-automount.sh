# shellcheck shell=bash
# Universal Blue's automount would only find the M.2 root, and fails on an empty fstab.
if [ -f /usr/lib/systemd/system/ublue-os-media-automount.service ]; then
    systemctl disable ublue-os-media-automount.service
fi
