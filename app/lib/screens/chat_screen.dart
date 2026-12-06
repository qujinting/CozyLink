import 'dart:async';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';

import '../blurhash.dart';
import '../controller.dart';
import '../theme.dart';
import '../timeline.dart';

/// 会话页：消息列表 + 输入框 + 手动同步。
///
/// 没有"对方正在输入"、没有已读回执 —— 对方可能根本不在线，
/// 这里的语义是"写进共享日志，见面时自动补齐"。
class ChatScreen extends StatefulWidget {
  const ChatScreen({super.key, required this.state, required this.space});

  final AppState state;
  final Space space;

  @override
  State<ChatScreen> createState() => _ChatScreenState();
}

class _ChatScreenState extends State<ChatScreen> {
  final TextEditingController _input = TextEditingController();
  final TextEditingController _find = TextEditingController();
  final ScrollController _scroll = ScrollController();
  bool _sending = false;
  int _lastCount = 0;

  /// 搜索模式：顶栏换成输入框，列表换成结果。
  /// 不做独立页面是因为"搜到了但看不到上下文"更难受，就地过滤最快。
  bool _searching = false;
  List<Message> _hits = const [];
  bool _searchingBusy = false;
  Timer? _debounce;

  @override
  void initState() {
    super.initState();
    _load();
    widget.state.addListener(_onStateChanged);
  }

  @override
  void dispose() {
    widget.state.removeListener(_onStateChanged);
    _debounce?.cancel();
    _input.dispose();
    _find.dispose();
    _scroll.dispose();
    super.dispose();
  }

  void _toggleSearch() {
    _debounce?.cancel();
    setState(() {
      _searching = !_searching;
      _hits = const [];
      if (!_searching) {
        _find.clear();
        _pinToBottom();
      }
    });
  }

  /// 每输入一个字都查库太浪费：等 220ms 静默再查。
  void _onQueryChanged(String q) {
    _debounce?.cancel();
    if (q.trim().isEmpty) {
      setState(() => _hits = const []);
      return;
    }
    _debounce = Timer(const Duration(milliseconds: 220), () async {
      if (!mounted) return;
      setState(() => _searchingBusy = true);
      try {
        final hits = await widget.state.search(widget.space.id, q);
        // 期间用户可能又改了输入：只认最后一次
        if (!mounted || _find.text.trim() != q.trim()) return;
        setState(() => _hits = hits);
      } on Object catch (e) {
        if (!mounted) return;
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text('搜索失败：$e')));
      } finally {
        if (mounted) setState(() => _searchingBusy = false);
      }
    });
  }

  /// 点结果：把该条和前后各两条摆出来，避免"搜到了却不知道当时在聊什么"。
  void _showContext(Message hit) {
    final all = widget.state.cached(widget.space.id);
    final i = widget.state.indexOfEvent(widget.space.id, hit.eventId);
    final slice = (i == null)
        ? <Message>[hit]
        : all.sublist(
            (i - 2).clamp(0, all.length),
            (i + 3).clamp(0, all.length),
          );

    showDialog<void>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('当时的上下文'),
        contentPadding: const EdgeInsets.fromLTRB(16, 16, 16, 0),
        content: SizedBox(
          width: 420,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              for (final m in slice)
                Container(
                  margin: const EdgeInsets.only(bottom: 6),
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 8,
                  ),
                  decoration: BoxDecoration(
                    color: m.eventId == hit.eventId
                        ? Theme.of(ctx).colorScheme.primaryContainer
                        : Theme.of(ctx).colorScheme.surfaceContainerHighest,
                    borderRadius: BorderRadius.circular(8),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '${m.sender == widget.state.deviceId ? "我" : _short(m.sender)} · ${_clock(m.tsMs)}',
                        style: Theme.of(ctx).textTheme.labelSmall,
                      ),
                      const SizedBox(height: 2),
                      Text(
                        m.isAttachment
                            ? '📎 ${m.fileName}'
                            : (m.body.isEmpty ? '（空）' : m.body),
                        maxLines: 4,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ],
                  ),
                ),
            ],
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(),
            child: const Text('知道了'),
          ),
        ],
      ),
    );
  }

  Future<void> _load() async {
    try {
      await widget.state.messages(widget.space.id, force: true);
      if (mounted) setState(() {});
      _pinToBottom();
    } on Object catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('读取失败：$e')));
    }
  }

  void _onStateChanged() {
    if (!mounted) return;
    final count = widget.state.cached(widget.space.id).length;
    if (count != _lastCount) {
      _lastCount = count;
      _pinToBottom();
    }
    setState(() {});
  }

  /// 贴底。列表是 `reverse: true` 的，offset 0 就是最新那条，
  /// 所以这里只跳 0 —— 图片异步解码把列表撑高也不会把用户顶跑。
  void _pinToBottom() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!_scroll.hasClients) return;
      _scroll.jumpTo(0);
    });
  }

  /// 选文件 → 发出去。文件实体留在本机，对端按需回源。
  Future<void> _pickAndSend() async {
    if (_sending) return;
    setState(() => _sending = true);
    try {
      final msg = await widget.state.sendFile(widget.space.id);
      if (!mounted || msg.isEmpty) return; // 空串 = 用户取消
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text(msg)));
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  Future<void> _send() async {
    final text = _input.text.trim();
    if (text.isEmpty || _sending) return;
    setState(() => _sending = true);
    try {
      await widget.state.send(widget.space.id, text);
      _input.clear();
    } on Object catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('发送失败：$e')));
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final msgs = widget.state.cached(widget.space.id);
    final items = buildTimeline(msgs, me: widget.state.deviceId);
    final peers = widget.state.peerCountFor(widget.space.id);

    return Scaffold(
      appBar: _searching ? _searchBar(theme) : _normalBar(theme, peers),
      body: Column(
        children: [
          Expanded(
            child: _searching
                ? _resultList(theme)
                : (items.isEmpty ? _empty(theme) : _timeline(items)),
          ),
          // 搜索时不显示输入区：这时候用户是在找，不是在写
          if (!_searching) _composer(),
        ],
      ),
    );
  }

  PreferredSizeWidget _normalBar(ThemeData theme, int peers) => AppBar(
        title: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(widget.space.name),
            Text(
              peers > 0 ? '$peers 台设备在线' : '暂无同码设备在线',
              style: theme.textTheme.bodySmall,
            ),
          ],
        ),
        actions: [
          IconButton(
            tooltip: '搜索消息',
            onPressed: _toggleSearch,
            icon: const Icon(Icons.search),
          ),
          IconButton(
            tooltip: '下载全部待收附件',
            onPressed: () async {
              final msg = await widget.state.downloadAll(widget.space.id);
              await _load();
              if (!mounted) return;
              ScaffoldMessenger.of(context)
                  .showSnackBar(SnackBar(content: Text(msg)));
            },
            icon: Badge(
              isLabelVisible: widget.state.pendingCountFor(widget.space.id) > 0,
              label: Text('${widget.state.pendingCountFor(widget.space.id)}'),
              child: const Icon(Icons.download_for_offline_outlined),
            ),
          ),
          IconButton(
            tooltip: '同步',
            onPressed: () async {
              final msg = await widget.state.syncNow();
              await _load();
              if (!mounted) return;
              ScaffoldMessenger.of(context)
                  .showSnackBar(SnackBar(content: Text(msg)));
            },
            icon: const Icon(Icons.sync),
          ),
        ],
      );

  /// 搜索态的顶栏：返回箭头退出，输入框就地替换标题。
  PreferredSizeWidget _searchBar(ThemeData theme) => AppBar(
        leading: IconButton(
          tooltip: '退出搜索',
          onPressed: _toggleSearch,
          icon: const Icon(Icons.arrow_back),
        ),
        title: TextField(
          controller: _find,
          autofocus: true,
          textInputAction: TextInputAction.search,
          onChanged: _onQueryChanged,
          decoration: const InputDecoration(
            hintText: '搜正文或文件名…',
            border: InputBorder.none,
          ),
          style: theme.textTheme.titleMedium,
        ),
        actions: [
          if (_find.text.isNotEmpty)
            IconButton(
              tooltip: '清空',
              onPressed: () {
                _find.clear();
                _onQueryChanged('');
              },
              icon: const Icon(Icons.close),
            ),
        ],
      );

  Widget _empty(ThemeData theme) => Center(
        child: Text(
          '这里还没有消息。\n对方不在线也可以先写，见面时会自动补齐。',
          textAlign: TextAlign.center,
          style: theme.textTheme.bodyMedium
              ?.copyWith(color: theme.colorScheme.outline),
        ),
      );

  Widget _timeline(List<TimelineItem> items) => ListView.builder(
        controller: _scroll,
        // 从底部往上排：offset 0 永远是"最新"，附件卡/缩略图后加载撑高不会让视图跑偏
        reverse: true,
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        itemCount: items.length,
        itemBuilder: (context, i) {
          // reverse 是从末尾开始要元素，这里换算回时间线顺序
          final it = items[items.length - 1 - i];
          return switch (it) {
            SegmentItem() => _segmentRow(Theme.of(context), it),
            MsgItem() => _Bubble(
                message: it.message,
                mine: it.mine,
                state: widget.state,
                spaceId: widget.space.id,
              ),
          };
        },
      );

  /// 段分隔条：两段独立记录之间的接缝。
  /// 琥珀色是有意的——它表示"这里不是发生过的对话，是两段记录被拼起来"。
  Widget _segmentRow(ThemeData theme, SegmentItem seg) {
    final t = CozyTokens.of(context);
    final who = widget.state.labelForDevice(seg.device);
    final at = DateTime.fromMillisecondsSinceEpoch(seg.startAt);
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 14),
      child: Row(
        children: [
          const Expanded(child: Divider()),
          Container(
            margin: const EdgeInsets.symmetric(horizontal: 8),
            padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
            decoration: BoxDecoration(
              color: t.amberSoft,
              borderRadius: BorderRadius.circular(CozyRadius.xs),
            ),
            child: Text(
              '以下为「$who」在 ${at.month}-${at.day} ${_two(at.hour)}:${_two(at.minute)} 独立记录 · ${seg.count} 条',
              style: theme.textTheme.labelSmall?.copyWith(color: t.amberInk),
            ),
          ),
          const Expanded(child: Divider()),
        ],
      ),
    );
  }

  Widget _resultList(ThemeData theme) {
    if (_find.text.trim().isEmpty) {
      return Center(
        child: Text(
          '输入关键词，搜这个空间里的所有消息。\n中文两个字也能搜（如"火锅"）。',
          textAlign: TextAlign.center,
          style: theme.textTheme.bodyMedium
              ?.copyWith(color: theme.colorScheme.outline),
        ),
      );
    }
    if (_hits.isEmpty) {
      return Center(
        child: _searchingBusy
            ? const SizedBox(
                width: 22,
                height: 22,
                child: CircularProgressIndicator(strokeWidth: 2),
              )
            : Text(
                '没有匹配的消息',
                style: theme.textTheme.bodyMedium
                    ?.copyWith(color: theme.colorScheme.outline),
              ),
      );
    }

    final q = _find.text.trim();
    return Column(
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(16, 8, 16, 4),
          child: Align(
            alignment: Alignment.centerLeft,
            child: Text(
              '${_hits.length} 条结果（点一条看上下文）',
              style: theme.textTheme.labelSmall
                  ?.copyWith(color: theme.colorScheme.outline),
            ),
          ),
        ),
        Expanded(
          child: ListView.separated(
            padding: const EdgeInsets.symmetric(horizontal: 12),
            itemCount: _hits.length,
            separatorBuilder: (_, _) => const Divider(height: 1),
            itemBuilder: (context, i) {
              final m = _hits[i];
              final who = m.sender == widget.state.deviceId
                  ? '我'
                  : _short(m.sender);
              final text = m.isAttachment
                  ? (m.fileName.isEmpty ? '（附件）' : m.fileName)
                  : m.body;
              return ListTile(
                dense: true,
                title: Text.rich(
                  _highlight(
                    text.isEmpty ? '（空消息）' : text,
                    q,
                    theme.textTheme.bodyMedium,
                    theme.colorScheme.primary,
                  ),
                  maxLines: 3,
                  overflow: TextOverflow.ellipsis,
                ),
                subtitle: Text(
                  '$who · ${_stamp(m.tsMs)}${m.isAttachment ? " · 附件" : ""}',
                  style: theme.textTheme.labelSmall,
                ),
                onTap: () => _showContext(m),
              );
            },
          ),
        ),
      ],
    );
  }

  Widget _composer() => SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 4, 12, 8),
          child: Row(
            children: [
              IconButton(
                tooltip: '发送文件',
                onPressed: _sending ? null : _pickAndSend,
                icon: const Icon(Icons.attach_file),
              ),
              Expanded(
                child: TextField(
                  controller: _input,
                  textInputAction: TextInputAction.send,
                  onSubmitted: (_) => _send(),
                  decoration: InputDecoration(
                    hintText: '说点什么…',
                    isDense: true,
                    border: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(24),
                    ),
                    contentPadding: const EdgeInsets.symmetric(
                      horizontal: 16,
                      vertical: 12,
                    ),
                  ),
                ),
              ),
              const SizedBox(width: 8),
              IconButton.filled(
                onPressed: _sending ? null : _send,
                icon: _sending
                    ? const SizedBox(
                        width: 18,
                        height: 18,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : const Icon(Icons.send),
              ),
            ],
          ),
        ),
      );
}

class _Bubble extends StatelessWidget {
  const _Bubble({
    required this.message,
    required this.mine,
    required this.state,
    required this.spaceId,
  });

  final Message message;
  final bool mine;
  final AppState state;
  final String spaceId;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);
    // 对方的白纸卡 + 1px 边，自己的苔绿软底无边：靠底色区分说话人，比头像省地方
    final bg = mine ? t.mossSoft : t.surface;
    final fg = mine ? t.mossInk : t.ink;

    return Align(
      alignment: mine ? Alignment.centerRight : Alignment.centerLeft,
      child: Container(
        margin: const EdgeInsets.symmetric(vertical: 3),
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        constraints: const BoxConstraints(maxWidth: 460),
        decoration: BoxDecoration(
          color: bg,
          // 靠人那一侧压平：一眼看出谁说的，比对齐更省事
          borderRadius: BorderRadius.only(
            topLeft: Radius.circular(mine ? 14 : 4),
            topRight: Radius.circular(mine ? 4 : 14),
            bottomLeft: const Radius.circular(14),
            bottomRight: const Radius.circular(14),
          ),
          border: mine ? null : Border.all(color: t.line),
          boxShadow: mine ? null : CozyShadow.s1,
        ),
        child: Column(
          crossAxisAlignment:
              mine ? CrossAxisAlignment.end : CrossAxisAlignment.start,
          children: [
            if (message.isAttachment)
              _attachment(context, theme, fg)
            else
              SelectableText(
                message.body.isNotEmpty ? message.body : '[${message.kind}]',
                style: TextStyle(color: fg, fontSize: 14.5, height: 1.45),
              ),
            const SizedBox(height: 2),
            Text(
              _time(message.tsMs),
              style: theme.textTheme.labelSmall?.copyWith(
                color: mine ? t.moss.withValues(alpha: 0.75) : t.ink4,
              ),
            ),
          ],
        ),
      ),
    );
  }

  /// 附件卡片。
  ///
  /// 设计约束：附件实体不随消息同步，只在源设备上。所以这里必须老实显示
  /// "源设备不在线" —— 用户看到一条文件消息却打不开时，得知道为什么。
  Widget _attachment(BuildContext context, ThemeData theme, Color fg) {
    final hash = message.blobHash!;
    final progress = state.downloading[hash];
    final have = message.localPath != null;
    final pending = progress != null;
    // 断点续传的起点来自待下载清单（transfer.list），卡片本身不查库
    PendingBlob? resume;
    for (final p in state.pending) {
      if (p.hash == hash) {
        resume = p;
        break;
      }
    }

    final String status;
    if (have) {
      status = '已下载';
    } else if (pending) {
      status = progress.label;
    } else if (resume != null && resume.resumable) {
      status = '已传 ${(resume.done / (resume.total == 0 ? 1 : resume.total) * 100).floor()}%，可续传';
    } else {
      status = mine ? '在你本机' : '仅存于源设备';
    }

    // 状态色照设计的语义：拿到用苔绿、在传用琥珀、离线用石灰（离线不是错误，绝不用红）
    final tokens = CozyTokens.of(context);
    final Color statusColor = mine
        ? fg.withValues(alpha: 0.75)
        : have
            ? tokens.moss
            : (pending || (resume?.resumable ?? false))
                ? tokens.amber
                : tokens.slate;

    // 图片先给缩略图：它是随消息自动拉的那一份，见没见到图不该由用户点
    final thumb = message.thumbPath;
    if (message.isImage) {
      // 三种状态：缩略图已到手 → 直接显示；只有 blurhash → 模糊占位；
      // 连 blurhash 都没有（老消息 / 非本版本发的）→ 退化成文件行
      final Widget preview = (thumb != null && thumb.isNotEmpty)
          ? ClipRRect(
              borderRadius: BorderRadius.circular(10),
              child: Image.file(
                File(thumb),
                width: 220,
                fit: BoxFit.cover,
                // 缩略图可能被系统清理掉，别让整页崩
                errorBuilder: (_, _, _) => _BlurOrRow(blurhash: message.blurhash),
              ),
            )
          : _BlurOrRow(blurhash: message.blurhash);

      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          preview,
          const SizedBox(height: 4),
          Text(
            '${message.fileName} · ${message.sizeText} · $status',
            style: theme.textTheme.labelSmall?.copyWith(color: statusColor),
          ),
          if (!have) _downloadRow(context, fg, pending, resume),
        ],
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        _fileRow(theme, fg, status, statusColor),
        // 要能看到"真的在动"，否则大文件传输期间界面和卡死没区别
        if (pending && progress.total > 0)
          Padding(
            padding: const EdgeInsets.only(top: 6),
            child: SizedBox(
              width: 220,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(3),
                child: LinearProgressIndicator(
                  value: progress.fraction,
                  minHeight: 4,
                  backgroundColor: fg.withValues(alpha: 0.15),
                ),
              ),
            ),
          ),
        if (!have && !mine) _downloadRow(context, fg, pending, resume),
      ],
    );
  }

  /// 文件/图片共用的那一行：图标 + 文件名 + 状态
  Widget _fileRow(ThemeData theme, Color fg, String status, Color statusColor) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(
          _iconFor(message.mime, message.fileName),
          color: fg,
          size: 30,
        ),
        const SizedBox(width: 10),
        Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              message.fileName.isEmpty ? '未命名文件' : message.fileName,
              style: TextStyle(
                color: fg,
                fontSize: 15,
                fontWeight: FontWeight.w600,
              ),
            ),
            const SizedBox(height: 2),
            Text(
              '${message.sizeText} · $status',
              style: theme.textTheme.labelSmall?.copyWith(color: statusColor),
            ),
          ],
        ),
      ],
    );
  }

  Widget _downloadRow(
    BuildContext context,
    Color fg,
    bool pending,
    PendingBlob? resume,
  ) {
    return Padding(
      padding: const EdgeInsets.only(top: 4),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          TextButton(
            onPressed: pending
                ? null
                : () async {
                    final msg = await state.fetchBlob(spaceId, message);
                    if (!context.mounted) return;
                    ScaffoldMessenger.of(context)
                        .showSnackBar(SnackBar(content: Text(msg)));
                  },
            style: TextButton.styleFrom(
              padding: const EdgeInsets.symmetric(horizontal: 8),
              minimumSize: const Size(0, 32),
              tapTargetSize: MaterialTapTargetSize.shrinkWrap,
            ),
            child: Text(
              resume != null && resume.resumable
                  ? '继续'
                  : (message.isImage ? '下载原图' : '下载'),
            ),
          ),
          if (pending)
            const SizedBox(
              width: 14,
              height: 14,
              child: CircularProgressIndicator(strokeWidth: 2),
            ),
        ],
      ),
    );
  }

  IconData _iconFor(String mime, String name) {
    final n = name.toLowerCase();
    if (mime.startsWith('image/') ||
        n.endsWith('.png') ||
        n.endsWith('.jpg') ||
        n.endsWith('.jpeg')) {
      return Icons.image_outlined;
    }
    if (mime.startsWith('video/')) return Icons.movie_outlined;
    if (mime.startsWith('audio/')) return Icons.audiotrack_outlined;
    if (n.endsWith('.pdf')) return Icons.picture_as_pdf_outlined;
    if (n.endsWith('.zip') || n.endsWith('.7z') || n.endsWith('.rar')) {
      return Icons.folder_zip_outlined;
    }
    return Icons.insert_drive_file_outlined;
  }

  String _time(int ms) => _clock(ms);
}

/// 图片的占位：有 blurhash 就画模糊预览，没有就是一块灰。
///
/// 为什么值得做：换新设备同步历史、或者源设备关机时，用户至少能看出
/// "这是张什么颜色的图"，而不是对着一排文件图标猜。
class _BlurOrRow extends StatefulWidget {
  const _BlurOrRow({required this.blurhash});

  final String blurhash;

  @override
  State<_BlurOrRow> createState() => _BlurOrRowState();
}

class _BlurOrRowState extends State<_BlurOrRow> {
  // 反正是模糊图，32×24 足够；再大只是浪费解码时间
  static const int _w = 32;
  static const int _h = 24;

  ui.Image? _image;

  @override
  void initState() {
    super.initState();
    _decode();
  }

  @override
  void didUpdateWidget(covariant _BlurOrRow old) {
    super.didUpdateWidget(old);
    if (old.blurhash != widget.blurhash) {
      _image?.dispose();
      _image = null;
      _decode();
    }
  }

  @override
  void dispose() {
    _image?.dispose();
    super.dispose();
  }

  void _decode() {
    final hash = widget.blurhash;
    if (hash.isEmpty) return;
    final Uint8List pixels;
    try {
      pixels = BlurHash.decode(hash, width: _w, height: _h);
    } on Object {
      return; // 解不开就当没有，别让一条坏数据毁掉整页
    }
    ui.decodeImageFromPixels(pixels, _w, _h, ui.PixelFormat.rgba8888, (img) {
      if (!mounted) {
        img.dispose();
        return;
      }
      setState(() => _image = img);
    });
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final image = _image;
    return ClipRRect(
      borderRadius: BorderRadius.circular(10),
      child: SizedBox(
        width: 220,
        height: 165,
        child: image == null
            ? ColoredBox(color: theme.colorScheme.surfaceContainerHighest)
            : RawImage(
                image: image,
                fit: BoxFit.cover,
                // 低质量插值本来就该糊，正好符合"模糊预览"的意图
                filterQuality: FilterQuality.low,
              ),
      ),
    );
  }
}

// ---------------------------------------------------------------- 小工具

String _two(int v) => v.toString().padLeft(2, '0');

/// 气泡右下角的时间：`时:分`
String _clock(int ms) {
  final t = DateTime.fromMillisecondsSinceEpoch(ms);
  return '${_two(t.hour)}:${_two(t.minute)}';
}

/// 搜索结果里的时间：带上月日，否则跨天的结果分不清先后
String _stamp(int ms) {
  final t = DateTime.fromMillisecondsSinceEpoch(ms);
  return '${t.month}-${t.day} ${_clock(ms)}';
}

/// 设备号缩写：`a668e9cf` → `a668e9…`（全长太吵，太短认不出）
String _short(String id) => id.length <= 6 ? id : '${id.substring(0, 6)}…';

/// 关键词高亮：大小写不敏感，命中段用主色 + 加粗
TextSpan _highlight(String text, String query, TextStyle? base, Color hit) {
  final q = query.trim().toLowerCase();
  if (q.isEmpty) return TextSpan(text: text, style: base);

  final lower = text.toLowerCase();
  final spans = <TextSpan>[];
  var from = 0;
  while (true) {
    final at = lower.indexOf(q, from);
    if (at < 0) {
      if (from < text.length) spans.add(TextSpan(text: text.substring(from)));
      break;
    }
    if (at > from) spans.add(TextSpan(text: text.substring(from, at)));
    spans.add(TextSpan(
      text: text.substring(at, at + q.length),
      style: TextStyle(color: hit, fontWeight: FontWeight.w700),
    ));
    from = at + q.length;
  }
  return TextSpan(style: base, children: spans);
}
