#!/bin/sh
# Prints the package family of the system it runs in: rpm, pacman, deb or alt.
. /etc/os-release
case " ${ID:-} ${ID_LIKE:-} " in
    *" fedora "* | *" rhel "* | *" centos "*) echo rpm ;;
    *" arch "*) echo pacman ;;
    *" debian "*) echo deb ;;
    *" altlinux "*) echo alt ;;
    *)
        echo "unsupported base image: ID=${ID:-} ID_LIKE=${ID_LIKE:-} (Fedora, EL, Arch, Debian and ALT are)" >&2
        exit 1
        ;;
esac
