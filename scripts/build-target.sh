#!/usr/bin/env bash
# Reuse libkt's compiler images/settings. No runtime implementation lives here.
set -eo pipefail
source_root=/workspace
matrix_target=${MATRIX_TARGET:?}
rust_target=${MATRIX_RUST_TARGET:?}
export LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" ASFLAGS="${ASFLAGS:-}" LDFLAGS_="${LDFLAGS_:-}"
source /build_scripts/settings.sh "${MATRIX_BUILDER_TARGET:?}"
if [[ "$matrix_target" == windows ]]; then
  export CC="${CC_POSIX:-$CC}" CXX="${CXX_POSIX:-$CXX}" AR="${AR_POSIX:-$AR}"
fi
export CARGO_HOME=/Projects/tmp/cache/cargo RUSTUP_HOME=/Projects/toolchains/rust
export PATH="$CARGO_HOME/bin:$PATH"
export TMPDIR=/Projects/tmp/compile/tmp CARGO_TARGET_DIR=/Projects/tmp/compile/target
mkdir -p "$TMPDIR" "$CARGO_TARGET_DIR" "$CARGO_HOME" "$RUSTUP_HOME"
if ! command -v rustup >/dev/null; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --profile minimal --default-toolchain none
fi
export RUSTUP_TOOLCHAIN=1.90.0
rustup toolchain install 1.90.0 --profile minimal --no-self-update
rustup target add --toolchain 1.90.0 "$rust_target"
if [[ "$matrix_target" == android_* ]]; then
  case "$matrix_target" in
    android_arm) android_cc=armv7a-linux-androideabi28-clang; triplet=arm-linux-androideabi;;
    android_arm64) android_cc=aarch64-linux-android28-clang; triplet=aarch64-linux-android;;
    android_386) android_cc=i686-linux-android28-clang; triplet=i686-linux-android;;
    android_amd64) android_cc=x86_64-linux-android28-clang; triplet=x86_64-linux-android;;
  esac
  if command -v "$android_cc" >/dev/null; then export CC="$android_cc"; fi
  ndk_root=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-/usr/local/android-ndk-r21}}
  unwind="$ndk_root/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/$triplet/libunwind.a"
  fallback="$ndk_root/toolchains/llvm/prebuilt/linux-x86_64/lib/gcc/$triplet/4.9.x/libgcc.a"
  mkdir -p /Projects/tmp/compile/unwind
  if [[ -f "$unwind" ]]; then ln -sf "$unwind" /Projects/tmp/compile/unwind/libunwind.a
  elif [[ -f "$fallback" ]]; then ln -sf "$fallback" /Projects/tmp/compile/unwind/libunwind.a; fi
fi
upper=$(echo "$rust_target" | tr '[:lower:]-' '[:upper:]_')
export "CARGO_TARGET_${upper}_LINKER=$CC"
# cc-rs must not apply the target compiler to host build scripts.
export HOST_CC=gcc
native=${MATRIX_NATIVE_DIR:?}
flags=( -L "native=$native" --remap-path-prefix=/workspace=process-src --remap-path-prefix=/inputs=package-inputs )
IFS=: read -r -a native_paths <<< "${MATRIX_NATIVE_PATHS:?}"
for directory in "${native_paths[@]}"; do
 flags+=( -L "native=$directory" )
 case "$matrix_target" in apple_*|windows) ;; *) flags+=( -C "link-arg=-Wl,-rpath-link,$directory" );; esac
done
case "$matrix_target" in
 apple_*) flags+=( -C link-arg=-Wl,-needed-lkt );;
 windows) flags+=( -C link-arg=-lkt );;
 *) flags+=( -C link-arg=-Wl,--no-as-needed -C link-arg=-lkt -C link-arg=-Wl,--as-needed );;
esac
if [[ "$matrix_target" == android_* ]]; then flags+=( -L native=/Projects/tmp/compile/unwind ); fi
export CARGO_ENCODED_RUSTFLAGS=$(IFS=$'\x1f'; echo "${flags[*]}")
cd "$source_root"
# The Linux x64 compiler image also qualifies the actual source tests.
# Other targets remain explicitly cross-compiled, not claimed native-tested.
if [[ "$matrix_target" == linux_20 ]]; then
  LD_LIBRARY_PATH="${MATRIX_NATIVE_PATHS}:${LD_LIBRARY_PATH}" cargo test --locked --target "$rust_target"
fi
cargo build --release --locked --target "$rust_target"
exe="${MATRIX_BINARY:?}"
[[ "$matrix_target" != windows ]] || exe="$exe.exe"
mkdir -p /output/bin
cp "$CARGO_TARGET_DIR/$rust_target/release/$exe" "/output/bin/$exe"
chmod 0755 "/output/bin/$exe"
rustc --version > /output/rust-version.txt
"$CC" --version | head -n 1 > /output/linker-version.txt
