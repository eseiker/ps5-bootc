#!/bin/sh
# Fetches the sources the reinstall payload builds with, at the versions
# it is tested with, into $1 (default: deps): zstd, Mbed TLS and the
# Mozilla CA list as certifi packages it.
set -eu
ZSTD_VERSION=v1.5.7
MBEDTLS_VERSION=v3.6.8
CERTIFI_VERSION=2026.11.20
CERTIFI_SHA256=bb92c6ac31c92f4f553bffd6bf093db02c858c23e111b0b4df9bafa3fdbe00d1

out="${1:-deps}"
mkdir -p "$out"
[ -d "$out/zstd" ] ||
  git -c advice.detachedHead=false clone -q --depth 1 --branch "$ZSTD_VERSION" https://github.com/facebook/zstd "$out/zstd"
[ -d "$out/mbedtls" ] ||
  git -c advice.detachedHead=false clone -q --depth 1 --branch "$MBEDTLS_VERSION" https://github.com/Mbed-TLS/mbedtls "$out/mbedtls"
if [ ! -f "$out/cacert.pem" ]; then
  curl -fsSL --retry 3 -o "$out/cacert.pem.part" \
    "https://raw.githubusercontent.com/certifi/python-certifi/$CERTIFI_VERSION/certifi/cacert.pem"
  echo "$CERTIFI_SHA256  $out/cacert.pem.part" | sha256sum -c --quiet
  mv "$out/cacert.pem.part" "$out/cacert.pem"
fi
