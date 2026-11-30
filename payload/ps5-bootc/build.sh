#!/bin/bash
# Builds ps5-bootc.elf with neokuze/ps5-rust (std on the PS5 payload SDK).
# Env: PS5_PAYLOAD_SDK
set -euo pipefail
cd "$(dirname "$0")"
./deps.sh
export PS5_PAYLOAD_SDK="${PS5_PAYLOAD_SDK:-/opt/ps5-payload-sdk}"
T=x86_64-sie-ps5-std
env CARGO_TARGET_X86_64_SIE_PS5_STD_LINKER="$PS5_PAYLOAD_SDK/bin/prospero-clang" \
    "CC_$T=$PS5_PAYLOAD_SDK/bin/prospero-clang" "AR_$T=$PS5_PAYLOAD_SDK/bin/prospero-ar" \
    cargo build --release --locked --target "deps/ps5-rust/targets/$T.json" \
    -Zbuild-std=std,panic_abort -Zjson-target-spec
"$PS5_PAYLOAD_SDK/bin/prospero-strip" -o ps5-bootc.elf "target/$T/release/ps5-bootc"
ls -l ps5-bootc.elf
