#!/usr/bin/env bash
# 构建安卓 APK。先编 Rust 引擎（三 ABI），再交给 Flutter。
#
#   ANDROID_HOME=<sdk> ANDROID_NDK_HOME=<ndk> ./scripts/build-apk.sh [debug|release]
#
# 关于代理：Gradle 跑在 JVM 里，默认**不读** http_proxy / https_proxy 环境变量。
# 只设环境变量的话，它表面在跑，实际直连等待超时（报 SocketException: 读取超时）。
# 所以这里把环境里的代理翻译成 -D 参数交给 JVM；没有代理就原样跳过。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MODE="${1:-debug}"

: "${ANDROID_HOME:?请设置 ANDROID_HOME 指向 SDK 目录（含 platforms/ 与 build-tools/）}"
: "${ANDROID_NDK_HOME:?请设置 ANDROID_NDK_HOME 指向 NDK 目录（版本需与 flutter.ndkVersion 一致）}"

# JDK：优先用 JAVA_HOME；没有就在 Android Studio 的 jbr 里找
if [ -z "${JAVA_HOME:-}" ]; then
  for c in "/c/Program Files/Android/Android Studio/jbr" "$HOME/AppData/Local/Programs/Android Studio/jbr"/*/jbr; do
    [ -x "$c/bin/java" ] && JAVA_HOME="$c" && break
  done
fi
: "${JAVA_HOME:?未找到 JDK，请设置 JAVA_HOME（Android Studio 自带的 jbr 即可）}"

# 代理：从环境变量推导，端口随代理软件变化，不写死
PROXY_URL="${https_proxy:-${HTTPS_PROXY:-${http_proxy:-}}}"
GRADLE_OPTS_EXTRA=""
if [ -n "$PROXY_URL" ]; then
  hp="${PROXY_URL#*://}"
  hp="${hp%%/*}"
  host="${hp%%:*}"
  port="${hp##*:}"
  if [ -n "$host" ] && [ -n "$port" ] && [ "$host" != "$port" ]; then
    GRADLE_OPTS_EXTRA="-Dhttp.proxyHost=$host -Dhttp.proxyPort=$port -Dhttps.proxyHost=$host -Dhttps.proxyPort=$port"
    echo "Gradle 走代理 $host:$port"
  fi
fi

export ANDROID_HOME ANDROID_NDK_HOME JAVA_HOME
export PATH="$JAVA_HOME/bin:/d/apps/flutter/bin:$PATH"

echo "== 1/2 交叉编译引擎 =="
export ANDROID_NDK_HOME
bash "$ROOT/scripts/build-native.sh" android

echo "== 2/2 构建 APK（$MODE）=="
# shellcheck disable=SC2086
export GRADLE_OPTS="$GRADLE_OPTS_EXTRA ${GRADLE_OPTS:-}"

# 两种构建方式：
#   GRADLE_BIN=<自带 gradle 的 bin 目录>  绕过 wrapper，直接用本机 Gradle（离线可用）
#   不设                                  走 gradlew，wrapper 会按 distributionUrl 下载
if [ -n "${GRADLE_BIN:-}" ]; then
  TASK="assembleDebug"
  [ "$MODE" = "release" ] && TASK="assembleRelease"
  echo "使用 $GRADLE_BIN 直接构建（不经 wrapper）"
  cd "$ROOT/app/android"
  "$GRADLE_BIN/gradle" --no-daemon "$TASK"
else
  cd "$ROOT/app"
  flutter build apk "--$MODE"
fi
