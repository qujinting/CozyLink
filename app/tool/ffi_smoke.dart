// ignore_for_file: avoid_print
// FFI 冒烟：不开窗口，直接在 Dart VM 里跑一遍引擎。
//
//   dart run tool/ffi_smoke.dart
//
// 会依次：打开库 → 打开引擎 → 读身份 → 加入空间 → 发一条 → 起监听 → 查状态 → 关闭。
// 任何一步失败都会抛异常，CI 里可以直接当集成测试用。
//
// 库路径优先取环境变量 CZL_DLL，其次按平台默认名。桌面上通常需要先把
// DLL 放到 PATH 里，或者用 CZL_DLL 指过去：
//   $env:CZL_DLL = "core\target\debug\cozylink_ffi.dll"

import 'dart:io';

import 'package:cozylink/native.dart';

Future<void> main() async {
  final tmp = Directory.systemTemp.createTempSync('czl-smoke-');
  final db = '${tmp.path}${Platform.pathSeparator}smoke.db';
  print('库   ${libraryName()}');
  print('库路径 ${Platform.environment['CZL_DLL'] ?? '(按默认名搜索)'}');
  print('数据库 $db');

  final engine = CozyEngine.open(dbPath: db, deviceName: '冒烟测试');
  try {
    final id = await engine.call('identity.get') as Map<String, dynamic>;
    print('设备 ${id['device_id']}  平台 ${id['platform']}');

    final space = await engine.call('space.add', {
      'code': 'K7M9-XD4B',
      'name': '冒烟空间',
    }) as Map<String, dynamic>;
    print('空间 ${space['space_id']}  码 ${space['code']}');

    final sent = await engine.call('message.send', {
      'space': space['space_id'],
      'text': '来自 Dart 的问候',
    }) as Map<String, dynamic>;
    print('已发送 ${sent['event_id']}  推送 ${sent['pushed_to']} 个会话');

    final started = await engine.call('engine.start', {'port': 0})
        as Map<String, dynamic>;
    print('监听 ${started['port']}');

    final list = await engine.call('message.list', {
      'space': space['space_id'],
      'limit': 10,
    }) as List;
    if (list.length != 1) {
      throw StateError('期望 1 条消息，实际 ${list.length}');
    }
    print('回读 ${(list.first as Map)['body']}');

    final status = await engine.call('engine.status') as Map<String, dynamic>;
    print('状态 started=${status['started']} port=${status['port']} '
        'spaces=${status['spaces']}');

    print('OK');
  } finally {
    engine.dispose();
    tmp.deleteSync(recursive: true);
  }
}
