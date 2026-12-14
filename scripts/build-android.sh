#!/usr/bin/env bash
set -euo pipefail

# Build isolith for the ABIs uDroid packages. The same Bionic binary can be
# copied to Termux and to the app's per-ABI runtime directory.
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NDK="${ANDROID_NDK_HOME:-${ANDROID_HOME:-$HOME/Library/Android/sdk}/ndk/28.2.13676358}"
API="${API:-26}"
TOOLCHAIN="$NDK/toolchains/llvm/prebuilt/darwin-x86_64/bin"
OUT="$ROOT/dist"

if [[ ! -d "$TOOLCHAIN" ]]; then
    echo "Android NDK toolchain not found at $TOOLCHAIN" >&2
    echo "Set ANDROID_NDK_HOME to an NDK 26+ installation." >&2
    exit 1
fi

mkdir -p "$OUT"

build_abi() {
    local abi="$1"
    local target="$2"
    local compiler="$3"
    local cc="$TOOLCHAIN/${compiler}${API}-clang"
    local env_target="${target//-/_}"

    if [[ ! -x "$cc" ]]; then
        echo "Missing compiler $cc" >&2
        exit 1
    fi
    echo "== $abi ($target)"
    env \
        "CC_${env_target}=$cc" \
        "AR_${env_target}=$TOOLCHAIN/llvm-ar" \
        "RANLIB_${env_target}=$TOOLCHAIN/llvm-ranlib" \
        "CARGO_TARGET_$(echo "$target" | tr '[:lower:]' '[:upper:]' | tr '-' '_')_LINKER=$cc" \
        "CFLAGS_${env_target}=--target=${compiler}${API}" \
        cargo build --manifest-path "$ROOT/Cargo.toml" --release --locked --target "$target"
    cp "$ROOT/target/$target/release/isolith" "$OUT/isolith-$abi"
    shasum -a 256 "$OUT/isolith-$abi"
}

build_abi arm64-v8a aarch64-linux-android aarch64-linux-android
build_abi armeabi-v7a armv7-linux-androideabi armv7a-linux-androideabi
build_abi x86_64 x86_64-linux-android x86_64-linux-android
