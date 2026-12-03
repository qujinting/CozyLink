// ignore_for_file: avoid_print
// FFI 冒烟：不开窗口，直接在 Dart VM 里跑一遍引擎。
//
//   dart run tool/ffi_smoke.dart
//
// 会依次：打开库 → 打开引擎 → 读身份 → 加入空间 → 发一条 → 起监听 → 查状态 → 关闭。
// 任何一步失败都会抛异常，CI 里可以直接当集成测试用。
//
// 最后一段 `_transferFlow` 起第二个引擎当"源设备"，跑一遍：
// 待下载清单 → 进度事件 → 下载完成，覆盖附件链路的 FFI 侧。
//
// 库路径优先取环境变量 CZL_DLL，其次按平台默认名。桌面上通常需要先把
// DLL 放到 PATH 里，或者用 CZL_DLL 指过去：
//   $env:CZL_DLL = "core\target\debug\cozylink_ffi.dll"

import 'dart:async';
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

    await _transferFlow(tmp, space['space_id'] as String);
    print('OK（附件链路）');
  } finally {
    engine.dispose();
    tmp.deleteSync(recursive: true);
  }
}

/// 两台引擎在同一进程里直连：A 发文件，B 拉回来。
///
/// 这段专测 FFI 边界——`transfer.list` 的清单、`transfer.progress` 事件
/// 是不是真能以 Dart 能解析的形状到达。
Future<void> _transferFlow(Directory tmp, String spaceId) async {
  final file = File('${tmp.path}${Platform.pathSeparator}payload.bin');
  file.writeAsBytesSync(List<int>.filled(2 * 1024 * 1024, 7));

  final src = CozyEngine.open(
    dbPath: '${tmp.path}${Platform.pathSeparator}src.db',
    deviceName: '源设备',
  );
  final dst = CozyEngine.open(
    dbPath: '${tmp.path}${Platform.pathSeparator}dst.db',
    deviceName: '接收端',
  );

  final progress = <double>[];
  final sub = dst.events.listen((ev) {
    if (ev.kind == 'transfer.progress') {
      final done = (ev.data['done'] as num?)?.toInt() ?? 0;
      final total = (ev.data['total'] as num?)?.toInt() ?? 0;
      if (total > 0) progress.add(done / total);
    }
  });

  try {
    await src.call('space.add', {'code': 'K7M9-XD4B', 'name': '附件测试'});
    final sent = await src.call('message.sendMedia', {
      'space': spaceId,
      'path': file.path,
      'name': 'payload.bin',
    }) as Map<String, dynamic>;
    final hash = sent['blob_hash'] as String;
    final port = (await src.call('engine.start', {'port': 0})
        as Map<String, dynamic>)['port'];

    await dst.call('space.add', {'code': 'K7M9-XD4B'});
    await dst.call('peer.sync', {'addr': '127.0.0.1:$port'});

    final before = await dst.call('transfer.list') as Map<String, dynamic>;
    if (before['pending'] != 1) {
      throw StateError('待下载清单应为 1 条，实际 ${before['pending']}：$before');
    }
    print('待下载 1 条（${before['items']}）');

    final got = await dst.call('blob.fetch', {
      'addr': '127.0.0.1:$port',
      'hash': hash,
    }) as Map<String, dynamic>;
    if ((got['bytes'] as num) != 2 * 1024 * 1024) {
      throw StateError('下载字节数不对：$got');
    }
    if (progress.isEmpty) {
      throw StateError('没有收到任何 transfer.progress 事件');
    }
    print('下载完成，进度事件 ${progress.length} 条，'
        '最后一次 ${(progress.last * 100).toStringAsFixed(0)}%');

    final after = await dst.call('transfer.list') as Map<String, dynamic>;
    if (after['pending'] != 0) {
      throw StateError('到手后清单应清空：$after');
    }
  } finally {
    await sub.cancel();
    src.dispose();
    dst.dispose();
  }
}
