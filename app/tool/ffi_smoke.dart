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
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:cozylink/blurhash.dart';
import 'package:cozylink/native.dart';

Future<void> main() async {
  final tmp = Directory.systemTemp.createTempSync('czl-smoke-');
  final db = '${tmp.path}${Platform.pathSeparator}smoke.db';
  print('库   ${libraryName()}');
  print('库路径 ${Platform.environment['CZL_DLL'] ?? '(按默认名搜索)'}');
  print('数据库 $db');

  final engine = CozyEngine.open(dbPath: db, deviceName: '冒烟测试');
  try {    final id = await engine.call('identity.get') as Map<String, dynamic>;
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

    await _blurFlow(tmp);
    print('OK（blurhash）');
  } finally {
    engine.dispose();
    tmp.deleteSync(recursive: true);
  }
}

/// blurhash 往返：Rust 编码 → Dart 解码，颜色要对得上。
///
/// 解码器是手写的（不想为一个占位图引三方包），所以必须有这条回归线：
/// 用纯色图算出来的 blurhash 解回去应当还是那个颜色。
Future<void> _blurFlow(Directory tmp) async {
  const red = 220, green = 60, blue = 40;
  final png = File('${tmp.path}${Platform.pathSeparator}solid.png');
  png.writeAsBytesSync(_solidPng(200, 150, red, green, blue));

  final src = CozyEngine.open(
    dbPath: '${tmp.path}${Platform.pathSeparator}blur-src.db',
    deviceName: '源头',
  );
  final dst = CozyEngine.open(
    dbPath: '${tmp.path}${Platform.pathSeparator}blur-dst.db',
    deviceName: '接收',
  );

  try {
    final space = await src.call('space.add', {
      'code': 'K7M9-XD4B',
      'name': 'blur',
    }) as Map<String, dynamic>;
    final sid = space['space_id'] as String;

    final sent = await src.call('message.sendMedia', {
      'space': sid,
      'path': png.path,
    }) as Map<String, dynamic>;
    if ((sent['kind'] as String?) != 'image') {
      throw StateError('纯色 PNG 应归类为 image：$sent');
    }

    final port = (await src.call('engine.start', {'port': 0})
        as Map<String, dynamic>)['port'];
    await dst.call('space.add', {'code': 'K7M9-XD4B'});
    await dst.call('peer.sync', {'addr': '127.0.0.1:$port'});

    final list = await dst.call('message.list', {
      'space': sid,
      'limit': 10,
    }) as List;
    final blur = (list.first as Map)['blurhash'] as String? ?? '';
    if (blur.isEmpty) {
      throw StateError('接收端没拿到 blurhash：$list');
    }

    // 解 8×8 就够判断颜色；纯色图的四角与中心都应该接近原色
    final rgba = BlurHash.decode(blur, width: 8, height: 8);
    for (final (x, y) in [(0, 0), (3, 4), (7, 7)]) {
      final o = 4 * (x + y * 8);
      final d = (rgba[o] - red).abs() + (rgba[o + 1] - green).abs() +
          (rgba[o + 2] - blue).abs();
      // 模糊图经过量化 + 余弦重建，允许一点偏差，但不能偏成另一个颜色
      if (d > 40) {
        throw StateError(
          'blurhash 解码偏色太多 ($x,$y)：'
          '得到 ${rgba[o]},${rgba[o + 1]},${rgba[o + 2]}，期望 $red,$green,$blue'
          '（hash=$blur）',
        );
      }
    }
    print('blurhash $blur → 解码颜色与原图一致');
  } finally {
    src.dispose();
    dst.dispose();
  }
}

/// 手写一张纯色 PNG：只为造测试输入，不想为此引图片编码库
Uint8List _solidPng(int w, int h, int r, int g, int b) {
  final raw = BytesBuilder();
  for (var y = 0; y < h; y++) {
    raw.addByte(0); // 每行前缀：filter = none
    for (var x = 0; x < w; x++) {
      raw
        ..addByte(r)
        ..addByte(g)
        ..addByte(b);
    }
  }

  final out = BytesBuilder();
  out.add(const [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);

  void chunk(String type, List<int> data) {
    final tag = ascii.encode(type);
    out.add((ByteData(4)..setUint32(0, data.length)).buffer.asUint8List());
    out
      ..add(tag)
      ..add(data);
    final crc = _crc32([...tag, ...data]);
    out.add((ByteData(4)..setUint32(0, crc)).buffer.asUint8List());
  }

  final ihdr = BytesBuilder()
    ..add((ByteData(4)..setUint32(0, w)).buffer.asUint8List())
    ..add((ByteData(4)..setUint32(0, h)).buffer.asUint8List())
    ..add([8, 2, 0, 0, 0]); // 8bit / truecolor / 无压缩 / 无滤波 / 非隔行
  chunk('IHDR', ihdr.takeBytes());
  chunk('IDAT', ZLibCodec(level: 6).encode(raw.takeBytes()));
  chunk('IEND', const []);
  return out.takeBytes();
}

int _crc32(List<int> data) {
  var crc = 0xFFFFFFFF;
  for (final b in data) {
    crc ^= b;
    for (var i = 0; i < 8; i++) {
      crc = (crc & 1) != 0 ? (crc >> 1) ^ 0xEDB88320 : crc >> 1;
    }
  }
  return crc ^ 0xFFFFFFFF;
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
