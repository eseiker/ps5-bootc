# shellcheck shell=bash
# Bazzite's deck images log into Game Mode by themselves, so plasma-setup
# never shows. The first user comes from initial-setup, which has to finish
# first: the autologin needs uid 1000.
if [ -e /usr/lib/systemd/system/bazzite-autologin.service ]; then
    # shellcheck disable=SC2034 # read by family-rpm.sh
    PLASMA_SETUP_HIDDEN=1
    mkdir -p /usr/lib/systemd/system/bazzite-autologin.service.d
    printf '[Unit]\nAfter=initial-setup.service\n' \
        > /usr/lib/systemd/system/bazzite-autologin.service.d/10-psboot-initial-setup.conf
fi
