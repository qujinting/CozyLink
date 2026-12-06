import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';
import 'chat_screen.dart';
import 'devices_screen.dart';
import 'join_screen.dart';
import 'settings_screen.dart';
import 'space_list.dart';
import 'transfer_screen.dart';

/// 断点：900 以上走桌面三栏。
///
/// 为什么不是 600（平板）：三栏（导轨 64 + 列表 292 + 会话 + 右栏 300）最少要
/// 900 才不挤；平板竖屏用手机单栈更顺手。
const double kBreakDesktop = 900;

/// 外壳：只负责"在宽屏和窄屏下分别怎么摆"，业务状态都在 AppState 里。
class CozyShell extends StatefulWidget {
  const CozyShell({super.key, required this.state});

  final AppState state;

  @override
  State<CozyShell> createState() => _CozyShellState();
}

class _CozyShellState extends State<CozyShell> {
  /// 0 空间 / 1 传输 / 2 设备 / 3 设置
  int _tab = 0;

  /// 桌面端当前打开的空间；手机端走 Navigator，不需要它
  Space? _selected;

  /// 桌面端实际展示的空间：没手动选就用第一个。
  /// 否则每次冷启动都是三分之二空白 + 一句"从左边选一个空间"。
  Space? get _active {
    if (_selected != null) return _selected;
    final list = widget.state.spaces;
    return list.isEmpty ? null : list.first;
  }

  @override
  void initState() {
    super.initState();
    widget.state.addListener(_onChanged);
  }

  @override
  void dispose() {
    widget.state.removeListener(_onChanged);
    super.dispose();
  }

  void _onChanged() {
    if (mounted) setState(() {});
  }

  /// 手机端：空间是"进入"，所以推路由；窄屏塞不下第二栏
  Future<void> _openMobile(Space s) async {
    await Navigator.of(context).push(
      MaterialPageRoute(builder: (_) => ChatScreen(state: widget.state, space: s)),
    );
    // 从会话页回来时刷新一次待收角标
    await widget.state.reloadTransfers();
  }

  Future<void> _join() async {
    final space = await Navigator.of(context).push<Space>(
      MaterialPageRoute(builder: (_) => JoinScreen(state: widget.state)),
    );
    if (space == null || !mounted) return;
    setState(() {
      _tab = 0;
      _selected = space;
    });
    // 手机端刚进的群直接打开，省一次点击
    if (MediaQuery.sizeOf(context).width < kBreakDesktop) {
      await _openMobile(space);
    }
  }

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, c) {
        return c.maxWidth >= kBreakDesktop ? _desktop(context) : _mobile(context);
      },
    );
  }

  // ------------------------------------------------------------ 手机单栈

  Widget _mobile(BuildContext context) {
    final t = CozyTokens.of(context);
    return Scaffold(
      // 只在空间页显示顶栏：传输/设备/设置 各自有页头，别叠两层
      appBar: _tab == 0 ? _homeBar(context) : null,
      body: switch (_tab) {
        0 => SpaceListPane(
            state: widget.state,
            onOpen: _openMobile,
            onJoin: _join,
          ),
        1 => TransferScreen(state: widget.state),
        2 => DevicesScreen(state: widget.state),
        _ => SettingsScreen(state: widget.state),
      },
      bottomNavigationBar: NavigationBarTheme(
        data: NavigationBarThemeData(
          height: 62,
          backgroundColor: t.surface,
          indicatorColor: t.mossSoft,
          labelBehavior: NavigationDestinationLabelBehavior.alwaysShow,
          // 选中态必须自己给色：`WidgetStatePropertyAll` 会把选中图标也刷成 ink3
          labelTextStyle: WidgetStateProperty.resolveWith(
            (states) => TextStyle(
              fontSize: 10.5,
              fontWeight: states.contains(WidgetState.selected)
                  ? FontWeight.w700
                  : FontWeight.w600,
              color: states.contains(WidgetState.selected) ? t.mossInk : t.ink3,
            ),
          ),
          iconTheme: WidgetStateProperty.resolveWith(
            (states) => IconThemeData(
              size: 22,
              color: states.contains(WidgetState.selected) ? t.moss : t.ink3,
            ),
          ),
        ),
        child: NavigationBar(
          selectedIndex: _tab,
          onDestinationSelected: (i) => setState(() => _tab = i),
          destinations: [
            const NavigationDestination(
              icon: Icon(Icons.forum_outlined),
              selectedIcon: Icon(Icons.forum),
              label: '空间',
            ),
            NavigationDestination(
              icon: PendingBadge(
                count: widget.state.pending.length,
                child: const Icon(Icons.swap_vert),
              ),
              label: '传输',
            ),
            const NavigationDestination(
              icon: Icon(Icons.devices_outlined),
              selectedIcon: Icon(Icons.devices),
              label: '设备',
            ),
            const NavigationDestination(
              icon: Icon(Icons.settings_outlined),
              selectedIcon: Icon(Icons.settings),
              label: '设置',
            ),
          ],
        ),
      ),
    );
  }

  AppBar _homeBar(BuildContext context) {
    final theme = Theme.of(context);
    return AppBar(
      title: Text('小窝互联', style: theme.textTheme.titleMedium),
      actions: [
        IconButton(
          tooltip: '手填地址同步',
          onPressed: widget.state.ready
              ? () => syncByAddrDialog(context, widget.state)
              : null,
          icon: const Icon(Icons.link),
        ),
        IconButton(
          tooltip: '立即同步',
          onPressed: widget.state.ready
              ? () async {
                  final msg = await widget.state.syncNow();
                  if (!context.mounted) return;
                  _toast(context, msg);
                }
              : null,
          icon: const Icon(Icons.sync),
        ),
      ],
    );
  }

  // ------------------------------------------------------------ 桌面三栏

  Widget _desktop(BuildContext context) {
    final t = CozyTokens.of(context);
    return Scaffold(
      body: Row(
        children: [
          _rail(context),
          VerticalDivider(width: 1, color: t.line),
          if (_tab == 0) ...[
            SizedBox(
              width: 292,
              child: Column(
                children: [
                  _spaceColumnHeader(context),
                  const Divider(height: 1),
                  Expanded(
                    child: SpaceListPane(
                      state: widget.state,
                      selectedId: _active?.id,
                      onOpen: (s) => setState(() => _selected = s),
                      onJoin: _join,
                    ),
                  ),
                ],
              ),
            ),
            VerticalDivider(width: 1, color: t.line),
            Expanded(
              child: _active == null
                  ? _noSelection(t)
                  : ChatScreen(state: widget.state, space: _active!),
            ),
            if (_active != null) ...[
              VerticalDivider(width: 1, color: t.line),
              SizedBox(width: 300, child: _rightPanel(context, _active!)),
            ],
          ] else
            Expanded(
              child: switch (_tab) {
                1 => TransferScreen(state: widget.state),
                2 => DevicesScreen(state: widget.state),
                _ => SettingsScreen(state: widget.state),
              },
            ),
        ],
      ),
    );
  }

  Widget _noSelection(CozyTokens t) => Center(
        child: Padding(
          padding: const EdgeInsets.all(32),
          child: Text(
            '从左边选一个空间。\n\n这个应用没有账号：一个邀请码就是入口。',
            textAlign: TextAlign.center,
            style: TextStyle(color: t.ink3, height: 1.6),
          ),
        ),
      );

  /// 左侧导轨：64px 自绘（Material 的 NavigationRail 最小 80，摆出来会挤）
  Widget _rail(BuildContext context) {
    final t = CozyTokens.of(context);
    final items = <(IconData, String)>[
      (Icons.forum_outlined, '空间'),
      (Icons.swap_vert, '传输'),
      (Icons.devices_outlined, '设备'),
      (Icons.settings_outlined, '设置'),
    ];

    return Container(
      width: 64,
      color: t.sunken,
      child: Column(
        children: [
          const SizedBox(height: 14),
          Container(
            width: 30,
            height: 30,
            decoration: BoxDecoration(
              color: t.moss,
              borderRadius: BorderRadius.circular(9),
            ),
            alignment: Alignment.center,
            child: const Icon(Icons.home_work_outlined, size: 17, color: Colors.white),
          ),
          const SizedBox(height: 18),
          for (var i = 0; i < items.length; i++)
            Padding(
              padding: const EdgeInsets.only(bottom: 6),
              child: InkWell(
                borderRadius: BorderRadius.circular(10),
                onTap: () => setState(() => _tab = i),
                child: Container(
                  width: 52,
                  padding: const EdgeInsets.symmetric(vertical: 7),
                  decoration: BoxDecoration(
                    color: _tab == i ? t.surface : Colors.transparent,
                    borderRadius: BorderRadius.circular(10),
                    border: _tab == i ? Border.all(color: t.line) : null,
                  ),
                  child: Column(
                    children: [
                      PendingBadge(
                        count: i == 1 ? widget.state.pending.length : 0,
                        offset: const Offset(6, -6),
                        child: Icon(
                          items[i].$1,
                          size: 20,
                          color: _tab == i ? t.moss : t.ink3,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        items[i].$2,
                        style: TextStyle(
                          fontSize: 9.5,
                          fontWeight: FontWeight.w600,
                          color: _tab == i ? t.ink : t.ink3,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          const Spacer(),
          // 本机标识：一眼知道"我是哪台"
          Tooltip(
            message: '${widget.state.deviceName} · ${widget.state.shortId}',
            child: Container(
              width: 30,
              height: 30,
              margin: const EdgeInsets.only(bottom: 16),
              decoration: BoxDecoration(
                color: t.mossSoft,
                shape: BoxShape.circle,
                border: Border.all(color: t.line),
              ),
              alignment: Alignment.center,
              child: Text(
                widget.state.deviceName.characters.first,
                style: TextStyle(fontSize: 12, fontWeight: FontWeight.w600, color: t.mossInk),
              ),
            ),
          ),
        ],
      ),
    );
  }

  Widget _spaceColumnHeader(BuildContext context) {
    final t = CozyTokens.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 12, 6, 10),
      child: Row(
        children: [
          Expanded(
            child: Text('小窝互联', style: serif(size: 17)),
          ),
          IconButton(
            tooltip: '手填地址同步',
            onPressed: widget.state.ready
                ? () => syncByAddrDialog(context, widget.state)
                : null,
            icon: Icon(Icons.link, size: 18, color: t.ink3),
            constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
            padding: EdgeInsets.zero,
          ),
          IconButton(
            tooltip: '立即同步',
            onPressed: widget.state.ready
                ? () async {
                    final msg = await widget.state.syncNow();
                    if (!context.mounted) return;
                    _toast(context, msg);
                  }
                : null,
            icon: Icon(Icons.sync, size: 18, color: t.ink3),
            constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
            padding: EdgeInsets.zero,
          ),
          const SizedBox(width: 4),
        ],
      ),
    );
  }

  /// 右栏：概览 / 待收 / 设备。桌面宽屏才有的"旁边一眼可见"。
  Widget _rightPanel(BuildContext context, Space space) {
    return _RightPanel(state: widget.state, space: space);
  }

  void _toast(BuildContext context, String msg) {
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(msg)));
  }
}

/// mDNS 走不通时的兜底：直接填对方 IP:端口。模拟器连宿主机用 10.0.2.2。
Future<void> syncByAddrDialog(BuildContext context, AppState state) async {
  final ctrl = TextEditingController(text: '10.0.2.2:47421');
  final addr = await showDialog<String>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: const Text('手填地址同步'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          TextField(
            controller: ctrl,
            autofocus: true,
            keyboardType: TextInputType.url,
            decoration: const InputDecoration(
              labelText: '地址',
              hintText: '192.168.1.20:47421',
              helperText: '仅当自动发现失败时使用：同一局域网内直接连对方',
            ),
          ),
        ],
      ),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx), child: const Text('取消')),
        FilledButton(onPressed: () => Navigator.pop(ctx, ctrl.text), child: const Text('连接')),
      ],
    ),
  );
  if (addr == null || addr.trim().isEmpty) return;
  final msg = await state.syncWith(addr);
  if (!context.mounted) return;
  ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(msg)));
}

/// 右栏三页签
class _RightPanel extends StatefulWidget {
  const _RightPanel({required this.state, required this.space});

  final AppState state;
  final Space space;

  @override
  State<_RightPanel> createState() => _RightPanelState();
}

class _RightPanelState extends State<_RightPanel> {
  int _tab = 0;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);
    final pending = widget.state.pending.where((p) => p.spaceId == widget.space.id).toList();
    final peers = widget.state.peers.where((p) => p.shares(widget.space.id)).toList();

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(14, 14, 14, 6),
          child: Text(widget.space.name, style: serif(size: 17)),
        ),
        Padding(
          padding: const EdgeInsets.fromLTRB(14, 0, 14, 10),
          child: Text(
            peers.where((p) => p.online).isEmpty
                ? '暂无同码设备在线'
                : '${peers.where((p) => p.online).length} 台在线 · 共 ${peers.length} 台见过',
            style: theme.textTheme.labelSmall,
          ),
        ),
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12),
          child: Row(
            children: [
              _seg(t, '概览', 0),
              const SizedBox(width: 6),
              _seg(t, '待收 ${pending.length}', 1),
              const SizedBox(width: 6),
              _seg(t, '设备 ${peers.length}', 2),
            ],
          ),
        ),
        const SizedBox(height: 10),
        Expanded(
          child: switch (_tab) {
            0 => _overview(theme, t, peers),
            1 => _pendingList(theme, t, pending),
            _ => _peerList(theme, t, peers),
          },
        ),
      ],
    );
  }

  Widget _seg(CozyTokens t, String text, int index) {
    final on = _tab == index;
    return Expanded(
      child: InkWell(
        borderRadius: BorderRadius.circular(CozyRadius.xs),
        onTap: () => setState(() => _tab = index),
        child: Container(
          padding: const EdgeInsets.symmetric(vertical: 6),
          alignment: Alignment.center,
          decoration: BoxDecoration(
            color: on ? t.mossSoft : Colors.transparent,
            borderRadius: BorderRadius.circular(CozyRadius.xs),
          ),
          child: Text(
            text,
            style: TextStyle(
              fontSize: 11.5,
              fontWeight: FontWeight.w600,
              color: on ? t.mossInk : t.ink3,
            ),
          ),
        ),
      ),
    );
  }

  Widget _overview(ThemeData theme, CozyTokens t, List<Peer> peers) {
    return ListView(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 16),
      children: [
        Container(
          padding: const EdgeInsets.fromLTRB(10, 9, 6, 9),
          decoration: BoxDecoration(
            color: t.sunken,
            borderRadius: BorderRadius.circular(CozyRadius.sm),
            border: Border.all(color: t.line2),
          ),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  widget.space.code,
                  style: mono(size: 14, weight: FontWeight.w600, letterSpacing: 1.4),
                ),
              ),
              IconButton(
                tooltip: '复制邀请码',
                onPressed: () {
                  Clipboard.setData(ClipboardData(text: widget.space.code));
                  ScaffoldMessenger.of(context)
                      .showSnackBar(const SnackBar(content: Text('邀请码已复制')));
                },
                icon: Icon(Icons.copy_rounded, size: 14, color: t.ink3),
                constraints: const BoxConstraints(minWidth: 26, minHeight: 26),
                padding: EdgeInsets.zero,
              ),
            ],
          ),
        ),
        const SizedBox(height: 10),
        Text(
          '这个码就是空间本身：谁拿到谁能进，也意味着谁能读里面的内容。',
          style: theme.textTheme.labelSmall?.copyWith(color: t.ink3, height: 1.6),
        ),
        const SizedBox(height: 14),
        if (widget.state.lastSync.isNotEmpty)
          Text(widget.state.lastSync, style: theme.textTheme.labelSmall),
        const SizedBox(height: 10),
        FilledButton(
          onPressed: () async {
            final msg = await widget.state.syncNow();
            if (!mounted) return;
            ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(msg)));
          },
          child: const Text('立即同步'),
        ),
      ],
    );
  }

  Widget _pendingList(ThemeData theme, CozyTokens t, List<PendingBlob> pending) {
    if (pending.isEmpty) {
      return Padding(
        padding: const EdgeInsets.all(16),
        child: Text(
          '这个空间里没有待收附件。',
          style: theme.textTheme.bodySmall?.copyWith(color: t.ink3),
        ),
      );
    }
    return ListView.builder(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 16),
      itemCount: pending.length,
      itemBuilder: (context, i) {
        final p = pending[i];
        return Padding(
          padding: const EdgeInsets.only(bottom: 6),
          child: Container(
            padding: const EdgeInsets.fromLTRB(9, 7, 5, 7),
            decoration: BoxDecoration(
              color: t.surface,
              borderRadius: BorderRadius.circular(CozyRadius.sm),
              border: Border.all(color: t.line),
            ),
            child: Row(
              children: [
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        p.name.isEmpty ? '未命名文件' : p.name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: theme.textTheme.bodySmall?.copyWith(
                          color: t.ink,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      Text(
                        '${Message.sizeOf(p.size)} · ${p.online ? "源在线" : "源离线"}',
                        style: theme.textTheme.labelSmall?.copyWith(
                          color: p.online ? t.ink4 : t.slate,
                        ),
                      ),
                    ],
                  ),
                ),
                TextButton(
                  onPressed: p.online
                      ? () async {
                          final msg = await widget.state
                              .fetchByHash(p.spaceId, p.hash, p.origin, p.name);
                          if (!context.mounted) return;
                          ScaffoldMessenger.of(context)
                              .showSnackBar(SnackBar(content: Text(msg)));
                        }
                      : null,
                  style: TextButton.styleFrom(
                    minimumSize: const Size(0, 28),
                    padding: const EdgeInsets.symmetric(horizontal: 8),
                  ),
                  child: Text(p.resumable ? '继续' : '下载'),
                ),
              ],
            ),
          ),
        );
      },
    );
  }

  Widget _peerList(ThemeData theme, CozyTokens t, List<Peer> peers) {
    if (peers.isEmpty) {
      return Padding(
        padding: const EdgeInsets.all(16),
        child: Text(
          '还没见过同码设备。',
          style: theme.textTheme.bodySmall?.copyWith(color: t.ink3),
        ),
      );
    }
    return ListView.builder(
      padding: const EdgeInsets.fromLTRB(12, 0, 12, 16),
      itemCount: peers.length,
      itemBuilder: (context, i) {
        final p = peers[i];
        return Padding(
          padding: const EdgeInsets.only(bottom: 8),
          child: Row(
            children: [
              Container(
                width: 6,
                height: 6,
                decoration: BoxDecoration(
                  color: p.online ? t.moss : t.slate,
                  shape: BoxShape.circle,
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  widget.state.labelForDevice(p.deviceId),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: theme.textTheme.bodySmall?.copyWith(color: t.ink),
                ),
              ),
              Text(
                p.online ? '在线' : '离线',
                style: theme.textTheme.labelSmall?.copyWith(
                  color: p.online ? t.moss : t.slate,
                ),
              ),
            ],
          ),
        );
      },
    );
  }
}
