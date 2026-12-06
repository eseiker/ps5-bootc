# shellcheck shell=bash
# A version-locked kernel (Bazzite's) cannot be swapped. dnf5 deletes exact names only.
if [ -f /etc/dnf/versionlock.toml ]; then
    locked="$(sed -nE 's/^[[:space:]]*name[[:space:]]*=[[:space:]]*"(kernel[^"]*)".*/\1/p' \
        /etc/dnf/versionlock.toml | sort -u)"
    # shellcheck disable=SC2086 # one name per word
    [ -z "$locked" ] || dnf -y versionlock delete $locked
elif [ -f /etc/dnf/plugins/versionlock.list ]; then
    dnf -y versionlock delete 'kernel*' >/dev/null 2>&1 || true
fi
