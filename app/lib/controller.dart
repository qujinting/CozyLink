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
    this.alias = '',
    this.online = true,
  });

  final String deviceId;
  final String name;
  final String addr;
  final List<String> spaces;

  /// 我在本机给这台设备起的名字。空表示没起过，界面用 [name]（对端广播的名字）。
  /// 只是本地标签：不产生事件、不同步给对端。
  final String alias;

  /// 此刻是否可达。来自"上次连过的地址"的记录为 false，但 [addr] 仍可用于回源
  final bool online;

  /// 界面上该显示什么。别名 > 广播名
  String get displayName => alias.isNotEmpty ? alias : name;

  bool shares(String spaceId) => spaces.contains(spaceId);

  Peer copyWith({
    bool? online,
    String? name,
    String? addr,
    List<String>? spaces,
    String? alias,
  }) =>
      Peer(
        deviceId: deviceId,
        name: name ?? this.name,
        addr: addr ?? this.addr,
        spaces: spaces ?? this.spaces,
        alias: alias ?? this.alias,
        online: online ?? this.online,
      );

  factory Peer.fromJson(Map<String, dynamic> j) => Peer(
        deviceId: j['device_id'] as String,
        name: j['name'] as String? ?? '未知设备',
        addr: j['addr'] as String? ?? '',
        spaces: (j['spaces'] as List?)?.cast<String>() ?? const [],
        alias: j['alias'] as String? ?? '',
        // 没有这个字段的老记录按在线处理（mDNS 事件就是"此刻在线"）
        online: j['online'] as bool? ?? true,
      );
}

/// 诊断页要的那一屏数字，全部来自 `diag.get`，不做本地推算
class Diagnostics {
  Diagnostics({
    required this.deviceId,
    required this.homeId,
    required this.name,
    required this.platform,
    required this.db,
    required this.addrs,
    required this.addrText,
    required this.started,
    required this.port,
    required this.spaces,
    required this.peers,
    required this.known,
    required this.sessions,
  });

  final String deviceId;
  final String homeId;
  final String name;
  final String platform;
  final String db;
  final List<String> addrs;
  final String addrText;
  final bool started;
  final int port;
  final int spaces;
  final int peers;
  final int known;
  final int sessions;

  String get shortDevice => _head(deviceId);
  String get shortHome => _head(homeId);

  static String _head(String hex) =>
      hex.length >= 8 ? hex.substring(0, 8).toUpperCase() : hex.toUpperCase();

  factory Diagnostics.fromJson(Map<String, dynamic> j) => Diagnostics(
        deviceId: j['device_id'] as String? ?? '',
        homeId: j['home_id'] as String? ?? '',
        name: j['name'] as String? ?? '',
        platform: j['platform'] as String? ?? '',
        db: j['db'] as String? ?? '',
        addrs: (j['addrs'] as List?)?.cast<String>() ?? const [],
        addrText: j['addr_text'] as String? ?? '未知',
        started: j['started'] == true,
        port: (j['port'] as num?)?.toInt() ?? 0,
        spaces: (j['spaces'] as num?)?.toInt() ?? 0,
        peers: (j['peers'] as num?)?.toInt() ?? 0,
        known: (j['known'] as num?)?.toInt() ?? 0,
        sessions: (j['sessions'] as num?)?.toInt() ?? 0,
      );
}

/// 内存环形缓冲里的一行日志（`diag.log`）
class LogLine {
  LogLine({
    required this.seq,
    required this.ms,
    required this.tag,
    required this.target,
    required this.msg,
  });

  final int seq;
  final int ms;
  final String tag;
  final String target;
  final String msg;

  /// `12.345s I cozylink_core::sync: ...`
  String get text =>
      '${(ms / 1000).toStringAsFixed(3)}s $tag $target: $msg';

  factory LogLine.fromJson(Map<String, dynamic> j) => LogLine(
        seq: (j['seq'] as num?)?.toInt() ?? 0,
        ms: (j['ms'] as num?)?.toInt() ?? 0,
        tag: j['tag'] as String? ?? 'I',
        target: j['target'] as String? ?? '',
        msg: j['msg'] as String? ?? '',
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
    this.thumbHash,
    this.thumbPath,
    this.blurhash = '',
    this.segmentId = '',
    this.segmentStartTs = 0,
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

  /// 图片缩略图哈希（非图片为 null）。缩略图随消息自动拉取
  final String? thumbHash;
  /// 缩略图已在本机时的路径
  final String? thumbPath;

  /// 所属段（hex）。同一段的消息是同一台设备在一次独立记录里写的，
  /// 界面靠它画分隔条，不靠时间戳猜。
  final String segmentId;

  /// 段起始时间（ms）
  final int segmentStartTs;

  /// 图片的模糊预览（blurhash）；缩略图没到手时先显示它
  final String blurhash;

  bool get isAttachment => blobHash != null && blobHash!.isNotEmpty;

  /// 图片消息才显示预览
  bool get isImage =>
      kind == 'image' || (mime.startsWith('image/') && !mime.contains('svg'));

  /// 便于界面直接显示的大小
  String get sizeText => sizeOf(blobSize ?? 0);

  /// 字节数 → 人话。列表页、传输页、气泡共用一处，别让同一个文件在三个地方
  /// 显示成三种精度。
  static String sizeOf(int n) {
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
        thumbHash: j['thumb_hash'] as String?,
        thumbPath: j['thumb_path'] as String?,
        blurhash: j['blurhash'] as String? ?? '',
        segmentId: j['segment_id'] as String? ?? '',
        segmentStartTs: j['segment_start_ts'] as int? ?? 0,
      );
}

/// 一条附件的传输进度（字节）。`total` 为 0 表示还没拿到 Offer。
class TransferProgress {
  const TransferProgress({required this.done, required this.total});

  final int done;
  final int total;

  double get fraction => total <= 0 ? 0 : (done / total).clamp(0.0, 1.0);

  String get label {
    if (total <= 0) return '连接中…';
    return '${(fraction * 100).floor()}%';
  }
}

/// 待下载清单里的一条：库里有引用、本机没有实体
class PendingBlob {
  const PendingBlob({
    required this.spaceId,
    required this.hash,
    required this.name,
    required this.origin,
    required this.size,
    required this.done,
    required this.total,
    required this.online,
    required this.state,
  });

  final String spaceId;
  final String hash;
  final String name;
  final String origin;
  final int size;
  final int done;
  final int total;
  /// 源设备此刻是否在线（不在线就下不了，这是产品的硬约束）
  final bool online;
  /// queued / active / paused
  final String state;

  /// 断点续传的中断点
  bool get resumable => state == 'paused' && done > 0 && done < total;

  factory PendingBlob.fromJson(Map<String, dynamic> j) => PendingBlob(
        spaceId: j['space_id'] as String? ?? '',
        hash: j['hash'] as String? ?? '',
        name: j['name'] as String? ?? '',
        origin: j['origin'] as String? ?? '',
        size: (j['size'] as num?)?.toInt() ?? 0,
        done: (j['done'] as num?)?.toInt() ?? 0,
        total: (j['total'] as num?)?.toInt() ?? 0,
        online: j['online'] == true,
        state: j['state'] as String? ?? 'queued',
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
  /// 设备 id → 人话。知道名字用名字，不知道就用前 6 位 hex（段分隔条要用）。
  ///
  /// "上次连接 xxxx" 是引擎给"连过但当前不在线"的对端起的占位名，
  /// 当名字用会读成"以下为「上次连接 73e3」独立记录"，所以这里当没有名字。
  String labelForDevice(String hex) {
    for (final p in peers) {
      if (p.deviceId != hex) continue;
      if (p.alias.isNotEmpty) return p.alias;
      if (p.name.isNotEmpty && !p.name.startsWith('上次连接')) return p.name;
    }
    if (hex == deviceId) return deviceName.isEmpty ? '我' : deviceName;
    return hex.length <= 6 ? hex : '${hex.substring(0, 6)}…';
  }

  String deviceName = '';
  String platform = '';

  List<Space> spaces = [];
  List<Peer> peers = [];

  /// 最近一次同步结果，界面上给个轻提示
  String lastSync = '';

  final Map<String, List<Message>> _messages = {};
  bool keepAliveEnabled = true;

  /// 设置页的开关。关掉后切后台不再起前台服务（当前正在进行的传输会被系统掐掉）
  void setKeepAlive(bool v) {
    keepAliveEnabled = v;
    notifyListeners();
  }

  bool get ready => _engine != null && started;
  String get shortId =>
      deviceId.length >= 8 ? deviceId.substring(0, 8).toUpperCase() : deviceId;

  Future<void> init() async {
    try {
      final dir = await AppPaths.dataDir();
      final db = File('${dir.path}${Platform.pathSeparator}cozylink.db');

      final engine = CozyEngine.open(
        dbPath: db.path,
        deviceName: _hostName(),
        // 开发期要多看几行；发布期 info 就够，别把 logcat 刷爆
        logLevel: kDebugMode ? 'debug' : 'info',
      );
      _engine = engine;
      _sub = engine.events.listen(_onEvent);

      final id = await engine.call('identity.get') as Map<String, dynamic>;
      deviceId = id['device_id'] as String;
      deviceName = id['name'] as String? ?? '';
      platform = id['platform'] as String? ?? '';

      await _reloadSpaces();
      await startEngine();
      await _reloadPeers();
      await reloadTransfers();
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

  /// 改本机名字。
  ///
  /// 广播名是 `engine.start` 时读进 mDNS 的，所以正在广播时要重新起一次才能生效；
  /// 名字本身已经落库，重启 App 也不会丢。
  Future<void> renameSelf(String name) async {
    final engine = _engine;
    if (engine == null) throw EngineError('not_ready', '引擎未就绪');
    final r = await engine.call('device.rename', {'name': name}) as Map<String, dynamic>;
    deviceName = r['name'] as String? ?? name;
    notifyListeners();
    if (r['restart_required'] == true) {
      await stopEngine();
      await startEngine();
      await _reloadPeers();
    }
  }

  /// 给对端起个本机看得懂的名字；传空串等于清除。
  ///
  /// 只影响本机显示——改名不会通知对端，也不会产生事件（需求 FR-11.1）。
  Future<void> aliasPeer(String deviceId, String name) async {
    final engine = _engine;
    if (engine == null) throw EngineError('not_ready', '引擎未就绪');
    final r = await engine.call('peer.alias', {
      'device_id': deviceId,
      'name': name.trim(),
    }) as Map<String, dynamic>;
    final alias = r['alias'] as String? ?? '';
    peers = peers
        .map((p) => p.deviceId == deviceId ? p.copyWith(alias: alias) : p)
        .toList();
    notifyListeners();
  }

  /// 诊断页的一屏数字
  Future<Diagnostics> diagnostics() async {
    final engine = _engine;
    if (engine == null) throw EngineError('not_ready', '引擎未就绪');
    final r = await engine.call('diag.get') as Map<String, dynamic>;
    return Diagnostics.fromJson(r);
  }

  /// 应用内日志（内存环形缓冲，最多 300 条）。`since` 传上一批的最后一个 seq 做增量。
  Future<List<LogLine>> logs({int since = 0}) async {
    final engine = _engine;
    if (engine == null) return const [];
    final r = await engine.call('diag.log', {'since': since}) as Map<String, dynamic>;
    final lines = (r['lines'] as List?) ?? const [];
    return lines
        .cast<Map<String, dynamic>>()
        .map(LogLine.fromJson)
        .toList();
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
    unawaited(_autoThumbs(spaceId));
    return parsed;
  }

  /// 全空间搜索（正文 + 文件名），结果按时间倒序。
  ///
  /// 不走缓存：搜索是随打随查的，缓存反而要处理失效。
  /// 查询长度 <1 直接返回空，别拿空串去扫库。
  Future<List<Message>> search(String spaceId, String query) async {
    final engine = _engine;
    final q = query.trim();
    if (engine == null || q.isEmpty) return const [];
    final r = await engine.call('message.search', {
      'space': spaceId,
      'query': q,
      'limit': 80,
    }) as List;
    return r.cast<Map<String, dynamic>>().map(Message.fromJson).toList();
  }

  /// 按 event_id 找已缓存的消息下标（搜索结果要回到上下文用）
  int? indexOfEvent(String spaceId, String eventId) {
    final list = _messages[spaceId];
    if (list == null) return null;
    for (var i = 0; i < list.length; i++) {
      if (list[i].eventId == eventId) return i;
    }
    return null;
  }

  /// 图片缩略图自动拉取（需求 FR-5.1：唯一的例外，原图仍按需）。
  ///
  /// 串行、失败记一笔不再重试——缩略图是"锦上添花"，为它反复重连不值当。
  /// 源设备不在线的直接跳过，等它上线（`peer.up`）时会再来一轮。
  Future<void> _autoThumbs(String spaceId) async {
    final engine = _engine;
    if (engine == null || _thumbRunning) return;
    _thumbRunning = true;
    try {
      final list = List<Message>.of(_messages[spaceId] ?? const []);
      var got = 0;
      for (final m in list) {
        final thumb = m.thumbHash;
        if (thumb == null || thumb.isEmpty) continue;
        if (!m.isImage || m.thumbPath != null) continue;
        if (_thumbTried.contains(thumb)) continue;
        final addr = addrFor(m.origin);
        if (addr == null) continue; // 源不在线，不试
        _thumbTried.add(thumb);
        try {
          await engine.call('blob.fetch', {
            'addr': addr,
            'hash': thumb,
            'role': 'thumb',
            if (m.origin.isNotEmpty) 'device_id': m.origin,
          });
          got++;
        } on EngineError {
          // 拉不到就是占位图，不打扰用户
        }
      }
      if (got > 0) {
        await messages(spaceId, force: true);
      }
    } finally {
      _thumbRunning = false;
    }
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

  /// 拉一次对端列表：mDNS 看到的 + 上次连过的（后者带着地址，标记离线）
  Future<void> _reloadPeers() async {
    final engine = _engine;
    if (engine == null) return;
    try {
      final r = await engine.call('peer.list') as List;
      peers = r.cast<Map<String, dynamic>>().map(Peer.fromJson).toList();
      notifyListeners();
    } on EngineError {
      // 只是辅助信息
    }
  }

  void _onEvent(EngineEvent ev) {
    switch (ev.kind) {
      case 'peer.up':
        _upsertPeer(Peer.fromJson(ev.data));
      case 'peer.down':
        // 只标离线、不删：地址还在，附件照样能"等它上线"
        peers = peers
            .map((p) => p.deviceId == ev.data['device_id']
                ? p.copyWith(online: false)
                : p)
            .toList();
        notifyListeners();
        reloadTransfers();
      case 'message.new':
        final sid = ev.data['space_id'] as String?;
        if (sid == null) return;
        final m = Message.fromJson(ev.data);
        final list = _messages[sid];
        if (list == null) return; // 没打开过的会话，等进页面再拉
        if (list.any((x) => x.eventId == m.eventId)) return; // 幂等
        list.add(m);
        notifyListeners();
        if (m.isImage) unawaited(_autoThumbs(sid));
      case 'sync.done':
        lastSync = '同步完成：拉取 ${ev.data['pulled']}，推送 ${ev.data['pushed']}';
        notifyListeners();
        // 同步后可能带进来新的附件引用，清单要跟着变
        reloadTransfers();
        for (final sid in _messages.keys.toList()) {
          unawaited(_autoThumbs(sid));
        }
      case 'transfer.progress':
        final hash = ev.data['hash'] as String?;
        if (hash == null) return;
        if (ev.data['state'] == 'failed') {
          downloading.remove(hash);
        } else {
          downloading[hash] = TransferProgress(
            done: (ev.data['done'] as num?)?.toInt() ?? 0,
            total: (ev.data['total'] as num?)?.toInt() ?? 0,
          );
        }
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
    // 对端上线会改变"附件能不能下"，清单里的 online 要跟着刷新；
    // 也顺手补一轮缩略图——需求要求"源上线后自动补图"
    reloadTransfers();
    for (final sid in _messages.keys.toList()) {
      unawaited(_autoThumbs(sid));
    }
  }

  /// 正在下载的 blob（hex → 进度），供卡片画进度条
  final Map<String, TransferProgress> downloading = {};

  /// 待下载清单（引擎按库里的引用反推，每次同步后刷新）
  List<PendingBlob> pending = [];

  /// 缩略图拉取失败的哈希：不反复试，省得每轮同步都重连一遍
  final Set<String> _thumbTried = {};
  bool _thumbRunning = false;

  int pendingCountFor(String spaceId) =>
      pending.where((p) => p.spaceId == spaceId).length;

  Future<void> reloadTransfers() async {
    final engine = _engine;
    if (engine == null) return;
    try {
      final r = await engine.call('transfer.list') as Map<String, dynamic>;
      pending = (r['items'] as List? ?? const [])
          .cast<Map<String, dynamic>>()
          .map(PendingBlob.fromJson)
          .toList();
      notifyListeners();
    } on EngineError {
      // 只是辅助信息，拿不到就别打扰用户
    }
  }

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
    reloadTransfers();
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
    final hash = m.blobHash;
    if (hash == null) return '不是附件';
    return fetchByHash(spaceId, hash, m.origin, m.fileName);
  }

  /// 按哈希下载（卡片、待下载清单共用一条路径）
  Future<String> fetchByHash(
    String spaceId,
    String hash,
    String origin,
    String name,
  ) async {
    final engine = _engine;
    if (engine == null) return '引擎未就绪';

    final addr = addrFor(origin);
    if (addr == null) {
      final who = origin.length >= 6 ? origin.substring(0, 6) : origin;
      return '源设备不在线：文件只在 $who… 上，等它上线再试';
    }

    downloading[hash] = const TransferProgress(done: 0, total: 0);
    notifyListeners();
    try {
      final r = await engine.call('blob.fetch', {
        'addr': addr,
        'hash': hash,
        'device_id': origin,
      }) as Map<String, dynamic>;
      final bytes = (r['bytes'] as num?)?.toInt() ?? 0;
      await messages(spaceId, force: true);
      lastSync = '已下载 ${_mb(bytes)}';
      return lastSync;
    } on EngineError catch (e) {
      return '下载失败：${e.message}';
    } finally {
      downloading.remove(hash);
      notifyListeners();
      reloadTransfers();
    }
  }

  /// 本空间里源设备在线的附件，一次全下。串行，避免把源设备打满。
  Future<String> downloadAll(String spaceId) async {
    final mine = pending.where((p) => p.spaceId == spaceId).toList();
    return _runDownloads(
      mine.where((p) => p.online).toList(),
      offline: mine.where((p) => !p.online).length,
    );
  }

  /// 传输页用：不分空间，把当前在线的源都跑一遍。
  Future<String> downloadAllPending() => _runDownloads(
        pending.where((p) => p.online).toList(),
        offline: pending.where((p) => !p.online).length,
      );

  Future<String> _runDownloads(
    List<PendingBlob> targets, {
    required int offline,
  }) async {
    if (targets.isEmpty) {
      return offline > 0 ? '源设备都不在线，$offline 个附件下不了' : '没有待下载的附件';
    }

    var ok = 0;
    String? firstError;
    for (final t in targets) {
      final msg = await fetchByHash(t.spaceId, t.hash, t.origin, t.name);
      if (msg.startsWith('已下载')) {
        ok++;
      } else {
        firstError ??= '${t.name.isEmpty ? '附件' : t.name}：$msg';
      }
    }
    if (ok == targets.length) return '已下载 $ok 个附件';
    return '完成 $ok/${targets.length}，$firstError';
  }

  String _mb(int bytes) => bytes < 1024 * 1024
      ? '${(bytes / 1024).toStringAsFixed(0)} KB'
      : '${(bytes / 1024 / 1024).toStringAsFixed(1)} MB';

  int peerCountFor(String spaceId) =>
      peers.where((p) => p.online && p.shares(spaceId)).length;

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
