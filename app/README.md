# 小窝互联 · Flutter 壳

UI 只有三个页面：首页（本机身份 + 空间列表）、输码进群、会话。所有网络、加密、存储都在 `../core` 的 Rust 引擎里，这里通过 `dart:ffi` 调它。

## 跑起来

```bash
# 1. 先编引擎（DLL 要和 exe 放一起，CMake 会自动拷贝）
../scripts/build-native.ps1          # Windows PowerShell
../scripts/build-native.sh           # macOS / Linux

# 2. 起应用
flutter run -d windows

# 3. 不想开窗口，只想验证 FFI 通不通
dart run tool/ffi_smoke.dart
```

`dart run tool/ffi_smoke.dart` 需要能找到动态库：把 `core/target/debug` 加进 `PATH`，或设 `CZL_DLL` 指向具体文件。

## Android

```bash
export ANDROID_NDK_HOME=<你的 NDK 路径>
../scripts/build-native.sh android     # 需要 cargo-ndk
flutter build apk --debug
```

- mDNS 必须持有 `MulticastLock`，否则收不到组播包（`MainActivity` 里已处理）；
- 切到后台时启动前台服务 + partial WakeLock，回前台立即停止（`KeepAliveService`）；
- 被系统杀掉不会自动重启——这不是守护进程，重新打开应用即可，数据都在本地。

## 约定

- 页面只订阅 `AppState`（`lib/controller.dart`），不直接碰 FFI。
- 回调里的 JSON 字符串由 Rust 分配、**Dart 释放**（`czl_string_free`）。
  忘了 release 会内存泄漏，提前释放会读到野指针。
- 加新命令时先改 `core/crates/cozylink-ffi`（Rust 侧），再在 `native.dart` 加一个 `call('method')`。

更完整的架构、坑位与待办见仓库根目录 `AGENTS.md`。
