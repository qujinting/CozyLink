# jniLibs —— 由构建脚本生成，不要提交

这里放 `scripts/build-native.sh android` 产出的三份 `libcozylink_ffi.so`
（arm64-v8a / armeabi-v7a / x86_64）。加起来约 20MB，属于构建产物，已从版本库移除。

新环境克隆后、打 APK 之前，先跑一次：

```bash
export ANDROID_NDK_HOME=<探测到的 ndk 目录>
bash scripts/build-native.sh android
cd app && flutter build apk --debug
```

漏了这一步的表现是：APK 能装上，但一进首页就报“打开引擎失败 / 找不到
libcozylink_ffi.so”。日志里搜 `CozyLink` 能确认是库没打进去。
