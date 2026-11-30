#!/bin/bash
# Fails if olddefconfig dropped an option of the fragment.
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
