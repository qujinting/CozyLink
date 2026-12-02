/// 数据库存放位置。
///
/// 刻意不用 path_provider：它带 Windows 原生插件，会让 `flutter build windows`
/// 依赖"开发者模式"符号链接。这里用环境变量 + 一个 MethodChannel 就够，
/// 依赖越少，跨平台编译越不容易被环境卡住。
library;

import 'dart:io';

import 'package:flutter/services.dart';

class AppPaths {
  static const MethodChannel _ch = MethodChannel('cozylink/keepalive');

  /// 返回应用私有目录，不存在则创建
  static Future<Directory> dataDir() async {
    final path = await _resolve();
    final dir = Directory(path);
    if (!await dir.exists()) {
      await dir.create(recursive: true);
    }
    return dir;
  }

  static Future<String> _resolve() async {
    if (Platform.isAndroid || Platform.isIOS) {
      // Android 必须问系统要 filesDir，猜路径会被 Scoped Storage 挡住
      final p = await _ch.invokeMethod<String>('appDir');
      if (p == null || p.isEmpty) {
        throw StateError('拿不到应用目录');
      }
      return '$p${Platform.pathSeparator}cozylink';
    }

    final sep = Platform.pathSeparator;
    if (Platform.isWindows) {
      final appData = Platform.environment['APPDATA'];
      if (appData != null && appData.isNotEmpty) {
        return '$appData${sep}CozyLink';
      }
    }
    if (Platform.isMacOS) {
      final home = Platform.environment['HOME'] ?? '.';
      return '$home/Library/Application Support/CozyLink';
    }
    final home = Platform.environment['HOME'] ?? '.';
    final xdg = Platform.environment['XDG_DATA_HOME'];
    if (xdg != null && xdg.isNotEmpty) {
      return '$xdg${sep}cozylink';
    }
    return '$home/.local/share/cozylink';
  }
}
