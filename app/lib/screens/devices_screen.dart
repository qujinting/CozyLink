import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';

/// 设备页：本机身份 + 见过的对端。
///
/// 这里只读。重命名 / 撤销授权属于需求里还没有的事件模型（权限变更按 Lamport 收敛），
/// 先不摆假按钮。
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
            for (final p in online) _peer(t, theme, p, online: true),
          if (offline.isNotEmpty) ...[
            const SizedBox(height: 18),
            _section(theme, t, '上次连过 ${offline.length}'),
            for (final p in offline) _peer(t, theme, p, online: false),
          ],
        ],
      ),
    );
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

  Widget _peer(CozyTokens t, ThemeData theme, Peer p, {required bool online}) {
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
                    state.labelForDevice(p.deviceId),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: theme.textTheme.bodyMedium?.copyWith(fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    online ? (p.addr.isEmpty ? '地址未知' : p.addr) : '上次连过，当前不可达',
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
          ],
        ),
      ),
    );
  }
}
