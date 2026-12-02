/// 应用状态：把 FFI 的"请求/事件"翻译成界面能直接用的模型。
///
/// 只有这一层知道引擎的存在；页面只订阅 [AppState]。
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'keepalive.dart';
import 'native.dart';
import 'paths.dart';

class Space {
  Space({required this.id, required this.code, required this.name});

  final String id;
  final String code;
  final String name;

  factory Space.fromJson(Map<String, dynamic> j) => Space(
        id: j['space_id'] as String,
        code: j['code'] as String? ?? '',
        name: j['name'] as String? ?? '未命名空间',
      );
}

class Peer {
  Peer({
    required this.deviceId,
    required this.name,
    required this.addr,
    required this.spaces,
  });

  final String deviceId;
  final String name;
  final String addr;
  final List<String> spaces;

  bool shares(String spaceId) => spaces.contains(spaceId);

  factory Peer.fromJson(Map<String, dynamic> j) => Peer(
        deviceId: j['device_id'] as String,
        name: j['name'] as String? ?? '未知设备',
        addr: j['addr'] as String? ?? '',
        spaces: (j['spaces'] as List?)?.cast<String>() ?? const [],
      );
}

class Message {
  Message({
    required this.eventId,
    required this.tsMs,
    required this.kind,
    required this.body,
    required this.sender,
    this.blobHash,
    this.blobSize,
    this.fileName = '',
    this.mime = '',
    this.origin = '',
    this.localPath,
  });

  final String eventId;
  final int tsMs;
  final String kind;
  final String body;
  final String sender;

  /// 附件消息：内容哈希（hex）。文本消息为 null
  final String? blobHash;
  final int? blobSize;
  final String fileName;
  final String mime;
  /// 附件的唯一合法来源设备（hex）
  final String origin;
  /// 本机已持有实体时的路径
  final String? localPath;

  bool get isAttachment => blobHash != null && blobHash!.isNotEmpty;

  /// 便于界面直接显示的大小
  String get sizeText {
    final n = blobSize ?? 0;
    if (n < 1024) return '$n B';
    if (n < 1024 * 1024) return '${(n / 1024).toStringAsFixed(1)} KB';
    if (n < 1024 * 1024 * 1024) {
      return '${(n / 1024 / 1024).toStringAsFixed(1)} MB';
    }
    return '${(n / 1024 / 1024 / 1024).toStringAsFixed(2)} GB';
  }

  factory Message.fromJson(Map<String, dynamic> j) => Message(
        eventId: j['event_id'] as String,
        tsMs: j['ts_ms'] as int? ?? 0,
        kind: j['kind'] as String? ?? 'text',
        body: j['body'] as String? ?? '',
        sender: j['sender'] as String? ?? '',
        blobHash: j['blob_hash'] as String?,
        blobSize: j['blob_size'] as int?,
        fileName: j['file_name'] as String? ?? '',
        mime: j['mime'] as String? ?? '',
        origin: j['origin'] as String? ?? '',
        localPath: j['local_path'] as String?,
      );
}

class AppState extends ChangeNotifier {
  CozyEngine? _engine;
  StreamSubscription<EngineEvent>? _sub;

  bool opening = true;
  String? fatalError;

  bool started = false;
  int port = 0;
  String deviceId = '';
  String deviceName = '';
  String platform = '';

  List<Space> spaces = [];
  List<Peer> peers = [];

  /// 最近一次同步结果，界面上给个轻提示
  String lastSync = '';

  final Map<String, List<Message>> _messages = {};
  bool keepAliveEnabled = true;

  bool get ready => _engine != null && started;
  String get shortId =>
      deviceId.length >= 8 ? deviceId.substring(0, 8).toUpperCase() : deviceId;

  Future<void> init() async {
    try {
      final dir = await AppPaths.dataDir();
      final db = File('${dir.path}${Platform.pathSeparator}cozylink.db');

      final engine = CozyEngine.open(dbPath: db.path, deviceName: _hostName());
      _engine = engine;
      _sub = engine.events.listen(_onEvent);

      final id = await engine.call('identity.get') as Map<String, dynamic>;
      deviceId = id['device_id'] as String;
      deviceName = id['name'] as String? ?? '';
      platform = id['platform'] as String? ?? '';

      await _reloadSpaces();
      await startEngine();
    } on EngineError catch (e) {
      fatalError = e.toString();
    } catch (e) {
      fatalError = '$e';
    } finally {
      opening = false;
      notifyListeners();
    }
  }

  /// 绑定端口并开始广播；端口由系统分配，避免和别的实例冲突
  Future<void> startEngine() async {
    final engine = _engine;
    if (engine == null || started) return;
    final r = await engine.call('engine.start', {'port': 0}) as Map<String, dynamic>;
    started = r['started'] == true;
    port = (r['port'] as int?) ?? 0;
    await KeepAlive.multicast(true);
    notifyListeners();
  }

  Future<void> stopEngine() async {
    final engine = _engine;
    if (engine == null) return;
    await engine.call('engine.stop');
    started = false;
    port = 0;
    await KeepAlive.multicast(false);
    notifyListeners();
  }

  Future<void> _reloadSpaces() async {
    final engine = _engine;
    if (engine == null) return;
    final list = await engine.call('space.list') as List;
    spaces =
        list.cast<Map<String, dynamic>>().map(Space.fromJson).toList(growable: false);
    notifyListeners();
  }

  Future<Space> addSpace(String code, String name) async {
    final engine = _engine;
    if (engine == null) throw EngineError('not_ready', '引擎未就绪');
    final r = await engine.call('space.add', {'code': code, 'name': name})
        as Map<String, dynamic>;
    final space = Space.fromJson(r);
    await _reloadSpaces();
    return space;
  }

  /// 已缓存的消息（界面同步读取；未加载时返回空表）
  List<Message> cached(String spaceId) => _messages[spaceId] ?? const [];

  Future<List<Message>> messages(String spaceId, {bool force = false}) async {
    if (!force && _messages.containsKey(spaceId)) {
      return _messages[spaceId]!;
    }
    final engine = _engine;
    if (engine == null) return const [];
    final r = await engine.call('message.list', {
      'space': spaceId,
      'limit': 200,
    }) as List;
    final list = r.cast<Map<String, dynamic>>();
    final parsed = list.map(Message.fromJson).toList();
    _messages[spaceId] = parsed;
    return parsed;
  }

  Future<Message> send(String spaceId, String text) async {
    final engine = _engine;
    if (engine == null) throw EngineError('not_ready', '引擎未就绪');
    final r = await engine.call('message.send', {
      'space': spaceId,
      'text': text,
    }) as Map<String, dynamic>;
    final m = Message.fromJson(r);
    (_messages[spaceId] ??= []).add(m);
    notifyListeners();
    return m;
  }

  /// 立即同步：优先走 mDNS 发现的同码设备
  Future<String> syncNow() async {
    final engine = _engine;
    if (engine == null) return '引擎未就绪';
    try {
      final r = await engine.call('sync.now') as Map<String, dynamic>;
      final synced = r['synced'] ?? 0;
      if (synced == 0) {
        lastSync = '没发现同码设备';
      } else {
        lastSync = '已同步 $synced 台：拉取 ${r['pulled']}，推送 ${r['pushed']}';
      }
    } on EngineError catch (e) {
      lastSync = '同步失败：${e.message}';
    }
    notifyListeners();
    return lastSync;
  }

  /// 手填地址同步：mDNS 被 AP 隔离或跨网段时的兜底。
  /// 返回一句可直接显示的结果。
  Future<String> syncWith(String addr) async {
    final engine = _engine;
    if (engine == null) return '引擎未就绪';
    final a = addr.trim();
    if (a.isEmpty) return '地址不能为空';
    try {
      final r = await engine.call('peer.sync', {'addr': a}) as Map<String, dynamic>;
      final peerId = r['device_id'] as String?;
      if (peerId != null) _rememberPeer(peerId, a);
      lastSync = '已连 $a：拉取 ${r['pulled']}，推送 ${r['pushed']}';
      await _reloadSpaces();
    } on EngineError catch (e) {
      lastSync = '连接失败：${e.message}';
    }
    notifyListeners();
    return lastSync;
  }

  void _onEvent(EngineEvent ev) {
    switch (ev.kind) {
      case 'peer.up':
        _upsertPeer(Peer.fromJson(ev.data));
      case 'peer.down':
        peers = peers
            .where((p) => p.deviceId != ev.data['device_id'])
            .toList();
        notifyListeners();
      case 'message.new':
        final sid = ev.data['space_id'] as String?;
        if (sid == null) return;
        final m = Message.fromJson(ev.data);
        final list = _messages[sid];
        if (list == null) return; // 没打开过的会话，等进页面再拉
        if (list.any((x) => x.eventId == m.eventId)) return; // 幂等
        list.add(m);
        notifyListeners();
      case 'sync.done':
        lastSync = '同步完成：拉取 ${ev.data['pulled']}，推送 ${ev.data['pushed']}';
        notifyListeners();
      case 'session.error':
        lastSync = '会话错误（${ev.data['stage']}）：${ev.data['message']}';
        notifyListeners();
    }
  }

  void _upsertPeer(Peer p) {
    peers = [
      ...peers.where((x) => x.deviceId != p.deviceId),
      p,
    ];
    notifyListeners();
  }

  /// 正在下载的 blob（hex → 进度文案），供卡片显示"下载中"
  final Map<String, String> downloading = {};

  static const MethodChannel _platform = MethodChannel('cozylink/keepalive');

  /// 选一个文件并发出去。返回给界面显示的文案；用户取消时返回空串。
  ///
  /// 选择器由平台侧实现（系统 GetContent），不引第三方插件：
  /// 带原生代码的插件会让 `flutter build windows` 要求开启开发者模式符号链接。
  Future<String> sendFile(String spaceId) async {
    final engine = _engine;
    if (engine == null) return '引擎未就绪';

    Map<String, dynamic>? picked;
    try {
      picked = await _platform.invokeMapMethod<String, dynamic>('pickFile');
    } on MissingPluginException {
      return '这个平台还不支持选择文件';
    } on PlatformException catch (e) {
      return '选择文件失败：${e.message ?? e.code}';
    }
    if (picked == null) return '';

    final path = picked['path'] as String?;
    if (path == null || path.isEmpty) return '拿不到文件路径';
    final name = picked['name'] as String?;

    try {
      final r = await engine.call('message.sendMedia', {
        'space': spaceId,
        'path': path,
        if (name != null && name.isNotEmpty) 'name': name,
      }) as Map<String, dynamic>;
      await messages(spaceId, force: true);
      notifyListeners();
      final shown = r['file_name'] as String? ?? '文件';
      return '已发送 $shown（实体留在本机，对方按需回源）';
    } on EngineError catch (e) {
      return '发送失败：${e.message}';
    }
  }

  /// 手动同步过的对端也要记住地址，否则刚同步完就拉不了附件。
  /// mDNS 之后若发现同一台设备，会用带名字的那条覆盖。
  void _rememberPeer(String deviceId, String addr) {
    final known = peers.any((p) => p.deviceId == deviceId);
    if (known) {
      peers = [
        ...peers.where((p) => p.deviceId != deviceId),
        Peer(
          deviceId: deviceId,
          name: peers.firstWhere((p) => p.deviceId == deviceId).name,
          addr: addr,
          spaces: peers.firstWhere((p) => p.deviceId == deviceId).spaces,
        ),
      ];
    } else {
      peers = [
        ...peers,
        Peer(
          deviceId: deviceId,
          name: '手动连接 ${deviceId.substring(0, 4)}',
          addr: addr,
          // 刚同步过同一空间，至少共享这一份
          spaces: spaces.map((s) => s.id).toList(),
        ),
      ];
    }
    notifyListeners();
  }

  /// 按 device_id 找当前可达地址；找不到说明源设备不在线
  String? addrFor(String deviceHex) {
    for (final p in peers) {
      if (p.deviceId == deviceHex) return p.addr;
    }
    return null;
  }

  /// 从源设备拉一个附件。返回给界面显示的结果文案。
  Future<String> fetchBlob(String spaceId, Message m) async {
    final engine = _engine;
    if (engine == null) return '引擎未就绪';
    final hash = m.blobHash;
    if (hash == null) return '不是附件';

    final addr = addrFor(m.origin);
    if (addr == null) {
      return '源设备不在线：文件只在 ${m.origin.substring(0, 6)}… 上，等它上线再试';
    }

    downloading[hash] = '连接中…';
    notifyListeners();
    try {
      final r = await engine.call('blob.fetch', {
        'addr': addr,
        'hash': hash,
        'device_id': m.origin,
      }) as Map<String, dynamic>;
      final bytes = (r['bytes'] as num?)?.toInt() ?? 0;
      await messages(spaceId, force: true);
      return '已下载 ${(bytes / 1024 / 1024).toStringAsFixed(1)} MB';
    } on EngineError catch (e) {
      return '下载失败：${e.message}';
    } finally {
      downloading.remove(hash);
      notifyListeners();
    }
  }

  int peerCountFor(String spaceId) =>
      peers.where((p) => p.shares(spaceId)).length;

  /// 切到后台时决定要不要保活：只有"引擎在跑 + 用户没关"才起前台服务
  Future<void> onBackground() async {
    if (!started || !keepAliveEnabled) {
      await KeepAlive.stop();
      return;
    }
    await KeepAlive.start('小窝互联正在后台保持连接');
  }

  Future<void> onForeground() => KeepAlive.stop();

  String _hostName() {
    if (Platform.isAndroid) return '安卓设备';
    if (Platform.isWindows) {
      final name = Platform.environment['COMPUTERNAME'];
      if (name != null && name.isNotEmpty) return name;
    }
    return '本机';
  }

  @override
  void dispose() {
    _sub?.cancel();
    _engine?.dispose();
    super.dispose();
  }
}
