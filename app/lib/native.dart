/// CozyLink 原生库的直接映射（1:1 对应 `core/crates/cozylink-ffi`）。
///
/// 这一层只做三件事：加载动态库、把 Dart 字符串变成 C 字符串、把回调变成 Dart 流。
/// 语义、错误码、请求格式全在 Rust 侧定义，这里不重复实现。
library;

import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';

/// 事件回调：`(json, len, user)`，JSON 指针只在回调期间有效
typedef EventCbNative = Void Function(Pointer<Utf8>, IntPtr, Pointer<Void>);

typedef _OpenNative = Pointer<Void> Function(Pointer<Utf8>);
typedef _OpenDart = Pointer<Void> Function(Pointer<Utf8>);

typedef _SetCbNative = Int32 Function(
  Pointer<Void>,
  Pointer<NativeFunction<EventCbNative>>,
  Pointer<Void>,
);
typedef _SetCbDart = int Function(
  Pointer<Void>,
  Pointer<NativeFunction<EventCbNative>>,
  Pointer<Void>,
);

typedef _RequestNative = Uint64 Function(Pointer<Void>, Pointer<Utf8>);
typedef _RequestDart = int Function(Pointer<Void>, Pointer<Utf8>);

typedef _CloseNative = Void Function(Pointer<Void>);
typedef _CloseDart = void Function(Pointer<Void>);

typedef _LastErrorNative = Pointer<Utf8> Function();
typedef _LastErrorDart = Pointer<Utf8> Function();

typedef _FreeNative = Void Function(Pointer<Utf8>);
typedef _FreeDart = void Function(Pointer<Utf8>);

/// 动态库路径：Windows 是 .dll，Android 从 jniLibs 加载，其它平台按惯例
String libraryName() {
  if (Platform.isWindows) return 'cozylink_ffi.dll';
  if (Platform.isAndroid) return 'libcozylink_ffi.so';
  if (Platform.isMacOS || Platform.isIOS) return 'libcozylink_ffi.dylib';
  return 'libcozylink_ffi.so';
}

/// 打开动态库：`CZL_DLL` 存在就用它（开发时指到 `core/target/<mode>` 下的产物，
/// 免去把 DLL 拷来拷去），否则按平台默认名搜索。
DynamicLibrary _openLib() {
  final override = Platform.environment['CZL_DLL'];
  if (override != null && override.trim().isNotEmpty) {
    return DynamicLibrary.open(override.trim());
  }
  return DynamicLibrary.open(libraryName());
}

final class NativeApi {
  NativeApi._(this._lib);

  static NativeApi? _instance;
  static NativeApi get instance => _instance ??= NativeApi._(_openLib());

  final DynamicLibrary _lib;

  late final _OpenDart _openFn = _lib
      .lookupFunction<_OpenNative, _OpenDart>('czl_open');
  late final _SetCbDart _setCb = _lib
      .lookupFunction<_SetCbNative, _SetCbDart>('czl_set_event_cb');
  late final _RequestDart _request = _lib
      .lookupFunction<_RequestNative, _RequestDart>('czl_request');
  late final _CloseDart _close = _lib
      .lookupFunction<_CloseNative, _CloseDart>('czl_close');
  late final _LastErrorDart _lastError = _lib
      .lookupFunction<_LastErrorNative, _LastErrorDart>('czl_last_error');
  late final _FreeDart _free = _lib
      .lookupFunction<_FreeNative, _FreeDart>('czl_string_free');

  Pointer<Void> open(String configJson) {
    final cfg = configJson.toNativeUtf8();
    try {
      return _openFn(cfg);
    } finally {
      malloc.free(cfg);
    }
  }

  int setEventCallback(
    Pointer<Void> handle,
    Pointer<NativeFunction<EventCbNative>> cb,
  ) =>
      _setCb(handle, cb, nullptr);

  int request(Pointer<Void> handle, String json) {
    final raw = json.toNativeUtf8();
    try {
      return _request(handle, raw);
    } finally {
      malloc.free(raw);
    }
  }

  void close(Pointer<Void> handle) => _close(handle);

  /// 释放 Rust 分配、所有权转移给调用方的字符串（回调里的事件就是这种）
  void freeString(Pointer<Utf8> p) => _free(p);

  String lastError() {
    final p = _lastError();
    if (p == nullptr) return '';
    try {
      return p.toDartString();
    } finally {
      _free(p);
    }
  }
}

/// 引擎抛出的错误，`code` 与 Rust 侧一致（bad_request / invalid_code / net ...）
class EngineError implements Exception {
  EngineError(this.code, this.message);

  final String code;
  final String message;

  @override
  String toString() => '[$code] $message';
}

/// 一次事件（`type == "event"`）
class EngineEvent {
  EngineEvent(this.kind, this.data);

  final String kind;
  final Map<String, dynamic> data;

  @override
  String toString() => 'EngineEvent($kind, $data)';
}

/// 引擎句柄：请求带 id，应答走事件流。
///
/// 为什么不用同步返回：`czl_request` 只投递，结果在引擎线程上异步产生。
/// 这样 UI isolate 既不需要为每次调用开线程，也不会卡住。
class CozyEngine {
  CozyEngine._(this._handle, this._api);

  final Pointer<Void> _handle;
  final NativeApi _api;

  final Map<int, Completer<Map<String, dynamic>>> _pending = {};
  final StreamController<EngineEvent> _events =
      StreamController<EngineEvent>.broadcast();
  final StreamController<Map<String, dynamic>> _replies =
      StreamController<Map<String, dynamic>>.broadcast();

  NativeCallable<EventCbNative>? _callable;

  /// 打开引擎。失败时抛 [EngineError]（消息来自 `czl_last_error`）。
  ///
  /// [logLevel] 交给 Rust 装配日志：安卓进 logcat（tag `CozyLink`），
  /// 桌面进 stderr。debug 构建默认 debug，release 默认 info。
  static CozyEngine open({
    required String dbPath,
    String deviceName = '本机',
    String? logLevel,
  }) {
    final api = NativeApi.instance;
    final cfg = jsonEncode({
      'db': dbPath,
      'device_name': deviceName,
      'log': ?logLevel,
    });
    final handle = api.open(cfg);
    if (handle == nullptr) {
      throw EngineError('open_failed', api.lastError());
    }
    final engine = CozyEngine._(handle, api);
    engine._installCallback();
    return engine;
  }

  void _installCallback() {
    // listener 而不是 blocking：回调会被投递回创建它的 isolate，
    // 因此这里可以安全地完成 Future，也不会阻塞引擎线程。
    final callable = NativeCallable<EventCbNative>.listener(_onJson);
    _callable = callable;
    final rc = _api.setEventCallback(_handle, callable.nativeFunction);
    if (rc != 0) {
      throw EngineError('callback_failed', '注册事件回调失败');
    }
  }

  void _onJson(Pointer<Utf8> ptr, int len, Pointer<Void> _) {
    if (ptr == nullptr || len == 0) {
      // 空指针也要还：Rust 可能只传了空字符串
      if (ptr != nullptr) _api.freeString(ptr);
      return;
    }
    // 内存所有权在接收方（见 Rust 侧注释）：读完必须 free，否则每条事件都漏
    final Map<String, dynamic> msg;
    try {
      msg = jsonDecode(utf8.decode(ptr.cast<Uint8>().asTypedList(len)))
          as Map<String, dynamic>;
    } catch (_) {
      return; // 非法 JSON 直接丢弃，不能让 UI 崩
    } finally {
      _api.freeString(ptr);
    }

    switch (msg['type']) {
      case 'reply':
        final id = msg['id'] as int;
        _replies.add(msg);
        final completer = _pending.remove(id);
        if (completer == null) return; // 迟到或已超时的应答，丢掉
        if (!completer.isCompleted) completer.complete(msg);
      case 'event':
        _events.add(
          EngineEvent(
            msg['kind'] as String? ?? 'unknown',
            (msg['data'] as Map?)?.cast<String, dynamic>() ?? const {},
          ),
        );
    }
  }

  /// 发起请求并等待应答；返回 `result`（可能是对象也可能是数组）；失败抛 [EngineError]
  Future<dynamic> call(
    String method, [
    Map<String, dynamic>? params,
  ]) async {
    final id = _api.request(
      _handle,
      jsonEncode({'method': method, 'params': params ?? const {}}),
    );
    if (id == 0) {
      throw EngineError('rejected', '引擎已停止');
    }

    final completer = Completer<Map<String, dynamic>>();
    _pending[id] = completer;
    final reply = await completer.future;

    if (reply['ok'] == true) {
      return reply['result'];
    }
    final err = (reply['error'] as Map).cast<String, dynamic>();
    throw EngineError(
      err['code'] as String? ?? 'unknown',
      err['message'] as String? ?? '',
    );
  }

  Stream<EngineEvent> get events => _events.stream;

  /// 原始应答流（调试用：能看到每次请求的完整 JSON）
  Stream<Map<String, dynamic>> get replies => _replies.stream;

  void dispose() {
    _callable?.close();
    _callable = null;
    _api.close(_handle);
    _pending.clear();
    _events.close();
    _replies.close();
  }
}
