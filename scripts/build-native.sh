#!/usr/bin/env bash
# 编译 Rust 引擎并把产物放到各平台需要的位置。
#
#   ./scripts/build-native.sh              # 桌面（当前系统）release
#   ./scripts/build-native.sh debug        # 桌面 debug（开发时快很多）
#   ./scripts/build-native.sh android      # 需要 cargo-ndk + Android NDK
#
# 不写死任何绝对路径：工具链用 command -v 探测，缺了就说清楚怎么装。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CORE="$ROOT/core"
MODE="${1:-release}"

need() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "缺少 $1。$2" >&2
    exit 1
  fi
}

need cargo "先装 Rust 工具链（rustup），并确认 ~/.cargo/bin 在 PATH 里。"

case "$MODE" in
  debug)
    cargo build --manifest-path "$CORE/Cargo.toml" -p cozylink-ffi
    echo "已生成 debug 版：$CORE/target/debug"
    ;;
  release)
    cargo build --release --manifest-path "$CORE/Cargo.toml" -p cozylink-ffi
    echo "已生成 release 版：$CORE/target/release"
    ;;
  android)
    need cargo-ndk "执行：cargo install cargo-ndk"
    : "${ANDROID_NDK_HOME:?请设置 ANDROID_NDK_HOME 指向 NDK 目录}"
    OUT="$ROOT/app/android/app/src/main/jniLibs"
    mkdir -p "$OUT"
    # cargo-ndk 会替我们调 cargo，但它自己要求当前目录在 workspace 内，
    # 传 --manifest-path 不生效（报 Failed to load Cargo.toml），所以必须 cd。
    # arm64 覆盖绝大多数真机，armeabi-v7a 留老设备，x86_64 给模拟器
    ( cd "$CORE" && cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 \
        -o "$OUT" \
        build --release -p cozylink-ffi )
    echo "已写入 $OUT"
    ;;
  *)
    echo "用法：$0 [release|debug|android]" >&2
    exit 2
    ;;
esac
