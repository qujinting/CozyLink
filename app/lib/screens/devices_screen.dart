import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';

/// 设备页：本机身份 + 见过的对端。
///
/// 能做的只有两件：给对端起个本地名字、复制设备号。撤销授权 / 设为中转需要
/// 签名事件与密钥轮换（需求 FR-1.5 / FR-1.7，M3 才做），所以这里不摆那些按钮。
class DevicesScreen extends StatelessWidget {
  const DevicesScreen({super.key, required this.state});

  final AppState state;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);
    final online = state.peers.where((p) => p.online).toList();
    final offline = state.peers.where((p) => !p.online).toList();

    return Scaffold(
      appBar: AppBar(title: Text('设备', style: theme.textTheme.titleMedium)),
      body: ListView(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 32),
        children: [
          _section(theme, t, '本机'),
          _card(
            t,
            Row(
              children: [
                Container(
                  width: 8,
                  height: 8,
                  decoration: BoxDecoration(
                    color: state.started ? t.moss : t.slate,
                    shape: BoxShape.circle,
                  ),
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    state.deviceName,
                    style: theme.textTheme.titleSmall,
                  ),
                ),
                Text(
                  state.started ? '广播中' : '未启动',
                  style: theme.textTheme.labelSmall?.copyWith(
                    color: state.started ? t.moss : t.slate,
                  ),
                ),
              ],
            ),
            extra: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                const SizedBox(height: 8),
                _kv(t, theme, '设备号', state.shortId, copyable: state.deviceId),
                _kv(t, theme, '平台', state.platform),
                if (state.started) _kv(t, theme, '监听端口', '${state.port}'),
              ],
            ),
          ),
          const SizedBox(height: 18),
          _section(theme, t, '可达设备 ${online.length}'),
          if (online.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 18),
              child: Text(
                '当前没有可达设备。\n同一局域网、同一邀请码的设备会出现在这里。',
                textAlign: TextAlign.center,
                style: theme.textTheme.bodyMedium?.copyWith(color: t.ink3),
              ),
            )
          else
            for (final p in online) _peer(context, t, theme, p, online: true),
          if (offline.isNotEmpty) ...[
            const SizedBox(height: 18),
            _section(theme, t, '上次连过 ${offline.length}'),
            for (final p in offline) _peer(context, t, theme, p, online: false),
          ],
          if (state.peers.isNotEmpty) ...[
            const SizedBox(height: 22),
            Text(
              '给设备起的名字只存这台机器上，不会告诉对方，也不影响同步。',
              style: theme.textTheme.bodySmall,
            ),
          ],
        ],
      ),
    );
  }

  /// 改名对话框：别名只在本机生效，所以提示语必须把这点说清楚
  Future<void> _rename(BuildContext context, Peer p) async {
    final ctrl = TextEditingController(text: p.displayName);
    final name = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('重命名设备'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            TextField(
              controller: ctrl,
              autofocus: true,
              maxLength: 32,
              decoration: const InputDecoration(hintText: '例如：客厅平板'),
              onSubmitted: (v) => Navigator.of(ctx).pop(v),
            ),
            Text(
              '只改这台机器上看到的名字。对方仍叫'
              '${p.name.isEmpty ? '原名' : '「${p.name}」'}，消息里显示的来源也会用这个新名字。',
              style: Theme.of(ctx).textTheme.bodySmall,
            ),
          ],
        ),
        actions: [
          TextButton(onPressed: () => Navigator.of(ctx).pop(), child: const Text('取消')),
          FilledButton(
            onPressed: () => Navigator.of(ctx).pop(ctrl.text),
            child: const Text('保存'),
          ),
        ],
      ),
    );
    ctrl.dispose();
    if (name == null) return;
    try {
      await state.aliasPeer(p.deviceId, name);
    } catch (e) {
      if (!context.mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('改名失败：$e')));
    }
  }

  Future<void> _clearAlias(BuildContext context, Peer p) async {
    try {
      await state.aliasPeer(p.deviceId, '');
    } catch (e) {
      if (!context.mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('清除失败：$e')));
    }
  }

  Widget _section(ThemeData theme, CozyTokens t, String text) => Padding(
        padding: const EdgeInsets.only(bottom: 6, left: 2),
        child: Text(text, style: label(color: t.ink3)),
      );

  Widget _card(CozyTokens t, Widget child, {Widget? extra}) => Container(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
        decoration: BoxDecoration(
          color: t.surface,
          borderRadius: BorderRadius.circular(CozyRadius.md),
          border: Border.all(color: t.line),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [child, ?extra],
        ),
      );

  Widget _kv(
    CozyTokens t,
    ThemeData theme,
    String k,
    String v, {
    String? copyable,
  }) {
    return Padding(
      padding: const EdgeInsets.only(top: 4),
      child: Row(
        children: [
          SizedBox(
            width: 72,
            child: Text(k, style: theme.textTheme.labelSmall),
          ),
          Expanded(
            child: Text(v, style: mono(size: 11.5, weight: FontWeight.w500)),
          ),
          if (copyable != null)
            IconButton(
              tooltip: '复制',
              onPressed: () => Clipboard.setData(ClipboardData(text: copyable)),
              icon: Icon(Icons.copy_rounded, size: 14, color: t.ink3),
              constraints: const BoxConstraints(minWidth: 26, minHeight: 26),
              padding: EdgeInsets.zero,
            ),
        ],
      ),
    );
  }

  Widget _peer(
    BuildContext context,
    CozyTokens t,
    ThemeData theme,
    Peer p, {
    required bool online,
  }) {
    // 起过名就把对端自称降级成副标题：一眼看到的是"客厅平板"，而不是一串型号
    final sub = [
      if (p.alias.isNotEmpty && p.name.isNotEmpty) p.name,
      online ? (p.addr.isEmpty ? '地址未知' : p.addr) : '上次连过，当前不可达',
    ].join(' · ');

    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: _card(
        t,
        Row(
          children: [
            Container(
              width: 32,
              height: 32,
              decoration: BoxDecoration(
                color: online ? t.mossSoft : t.slateSoft,
                borderRadius: BorderRadius.circular(9),
              ),
              alignment: Alignment.center,
              child: Icon(
                Icons.devices_other,
                size: 17,
                color: online ? t.moss : t.slate,
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    p.displayName,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.bodyMedium?.copyWith(fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    sub,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.labelSmall,
                  ),
                ],
              ),
            ),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
              decoration: BoxDecoration(
                color: online ? t.mossSoft : t.slateSoft,
                borderRadius: BorderRadius.circular(99),
              ),
              child: Text(
                online ? '在线' : '离线',
                style: theme.textTheme.labelSmall?.copyWith(
                  color: online ? t.mossInk : t.slate,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
            PopupMenuButton<String>(
              tooltip: '更多',
              padding: EdgeInsets.zero,
              icon: Icon(Icons.more_horiz_rounded, size: 18, color: t.ink3),
              onSelected: (v) {
                if (v == 'rename') _rename(context, p);
                if (v == 'clear') _clearAlias(context, p);
                if (v == 'copy') {
                  Clipboard.setData(ClipboardData(text: p.deviceId));
                  ScaffoldMessenger.of(context)
                      .showSnackBar(const SnackBar(content: Text('已复制设备号')));
                }
              },
              itemBuilder: (_) => [
                const PopupMenuItem(value: 'rename', child: Text('重命名（仅本机）')),
                if (p.alias.isNotEmpty)
                  const PopupMenuItem(value: 'clear', child: Text('清除别名')),
                const PopupMenuItem(value: 'copy', child: Text('复制设备号')),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
