#!/bin/bash
# Fails if `make olddefconfig` dropped an option from the fragment, for
# example because a dependency is off in the PS5 config.
# Usage: check-config.sh <.config> <fragment>
set -euo pipefail

bad=0
while IFS= read -r line; do
    case "$line" in CONFIG_*=*) ;; *) continue ;; esac
    if ! grep -qxF "$line" "$1"; then
        echo "missing in $1: $line" >&2
        bad=1
    fi
done < "$2"
exit "$bad"
