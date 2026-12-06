# shellcheck shell=bash
# wheel only in /usr/lib/group (nss-altfiles): the first-user setups run
# `usermod -G wheel`, which only reads /etc/group.
if ! grep -q '^wheel:' /etc/group && grep -q '^wheel:' /usr/lib/group 2>/dev/null; then
    grep '^wheel:' /usr/lib/group >> /etc/group
    if [ -f /etc/gshadow ] && ! grep -q '^wheel:' /etc/gshadow; then
        echo 'wheel:!::' >> /etc/gshadow
    fi
fi
