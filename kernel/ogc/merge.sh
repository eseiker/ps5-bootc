#!/bin/bash
# Moves a ps5-linux-patches tree onto an OGC kernel, the one Bazzite
# ships (https://github.com/OpenGamingCollective/linux).
#
# A three-way merge: the PS5 patches are the change from the linux tag
# they were made for to the patched tree, and the OGC tree is taken as a
# change from that same tag. Both touch amdgpu display code, and plain
# `patch` would apply some of those hunks with fuzz in the wrong place.
# The known conflicts are resolved by resolve.patch, a diff from the
# conflicted files to the resolved ones. When the conflicts change, it no
# longer applies and the build stops.
#
# Usage: merge.sh <linux> <ogc-tag>
#   <linux>    shallow clone of the linux tag, PS5 patches applied but not
#              committed (as build.sh leaves it)
#   <ogc-tag>  for example v7.3.5-ogc3
# Env:
#   OGC_REPO   OGC linux git URL
#
# To write a new resolve.patch after a failure: in <workdir>/linux, copy
# each conflicted file <f> to <f>.conflicted, fix <f>, then
#   for f in <files>; do
#       diff -u --label "a/$f" --label "b/$f" "$f.conflicted" "$f"
#   done > kernel/ogc/resolve.patch
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
L="$1"
TAG="$2"
OGC_REPO="${OGC_REPO:-https://github.com/OpenGamingCollective/linux.git}"

g() { git -C "$L" -c user.name=ps5-bootc -c user.email=ps5-bootc@localhost "$@"; }

base="$(g rev-parse HEAD)"
g add -A
g commit -q -m "ps5-linux-patches"
ps5="$(g rev-parse HEAD)"

g fetch -q --depth 1 "$OGC_REPO" "refs/tags/$TAG"
ogc="$(g commit-tree -p "$base" -m "$TAG" 'FETCH_HEAD^{tree}')"
g -c advice.detachedHead=false checkout -q "$ogc"

g branch -f ps5-linux-patches "$ps5"
if ! g -c merge.conflictStyle=merge merge -q --no-edit ps5-linux-patches; then
    left="$(g diff --name-only --diff-filter=U)"
    [ -n "$left" ] || exit 1
    if ! (cd "$L" && patch -p1 -F0 -s --no-backup-if-mismatch -r - < "$HERE/resolve.patch"); then
        echo "ogc: resolve.patch does not fit the conflicts in:" >&2
        echo "$left" >&2
        exit 1
    fi
    g add -A
    g commit -q --no-edit
fi
if g grep -qE '^(<<<<<<<|>>>>>>>) ' -- '*.c' '*.h'; then
    echo "ogc: conflict markers left in:" >&2
    g grep -lE '^(<<<<<<<|>>>>>>>) ' -- '*.c' '*.h' >&2
    exit 1
fi
echo "ogc: ps5-linux-patches merged into $TAG"
