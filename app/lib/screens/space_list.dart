import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';

/// 空间列表面板。
///
/// 不做成 Scaffold：手机端由外壳套一层 AppBar + 底部导航，桌面端直接放在
/// 第二栏里。两端共用同一份列表，才不会出现"桌面有码牌、手机没有"的漂移。
class SpaceListPane extends StatelessWidget {
  const SpaceListPane({
    super.key,
    required this.state,
    required this.onOpen,
    this.selectedId,
    this.onJoin,
  });

  final AppState state;
  final void Function(Space space) onOpen;

  /// 桌面端用：高亮当前会话所在空间
  final String? selectedId;
  final VoidCallback? onJoin;

  @override
  Widget build(BuildContext context) {
    final t = CozyTokens.of(context);
    return ListView(
      padding: const EdgeInsets.fromLTRB(12, 12, 12, 96),
      children: [
        _identityCard(context),
        const SizedBox(height: 18),
        Row(
          children: [
            Text('共享空间', style: label(color: t.ink3)),
            const Spacer(),
            TextButton.icon(
              onPressed: onJoin,
              icon: const Icon(Icons.add, size: 16),
              label: const Text('输入邀请码'),
              style: TextButton.styleFrom(
                minimumSize: const Size(0, 28),
                padding: const EdgeInsets.symmetric(horizontal: 8),
              ),
            ),
          ],
        ),
        const SizedBox(height: 6),
        if (state.spaces.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 28),
            child: Text(
              '还没有加入任何空间。\n点上面的「输入邀请码」——输码即进群，不需要谁批准。',
              textAlign: TextAlign.center,
              style: Theme.of(context).textTheme.bodyMedium?.copyWith(color: t.ink3),
            ),
          )
        else
          for (final s in state.spaces) _spaceTile(context, s),
      ],
    );
  }

  /// 本机状态条：在线状态、端口、设备号。放在最上面是因为"为什么别人找不到我"
  /// 是这类工具最常见的疑问。
  Widget _identityCard(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);
    return Container(
      padding: const EdgeInsets.all(14),
      decoration: BoxDecoration(
        color: t.surface,
        borderRadius: BorderRadius.circular(CozyRadius.md),
        border: Border.all(color: t.line),
        boxShadow: CozyShadow.s1,
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Row(
            children: [
              Container(
                width: 7,
                height: 7,
                decoration: BoxDecoration(
                  color: state.started ? t.moss : t.slate,
                  shape: BoxShape.circle,
                ),
              ),
              const SizedBox(width: 8),
              Text(
                state.started ? '正在局域网内广播' : '未启动',
                style: theme.textTheme.titleSmall,
              ),
              const Spacer(),
              if (state.started)
                Text('端口 ${state.port}', style: mono(size: 11, weight: FontWeight.w500, color: t.ink3)),
            ],
          ),
          const SizedBox(height: 8),
          Text(
            '${state.deviceName} · ${state.platform}',
            style: theme.textTheme.bodySmall,
          ),
          const SizedBox(height: 2),
          Text(
            '设备 ${state.shortId}',
            style: mono(size: 11, weight: FontWeight.w400, color: t.ink3),
          ),
          if (state.lastSync.isNotEmpty) ...[
            const SizedBox(height: 6),
            Text(
              state.lastSync,
              style: theme.textTheme.labelSmall?.copyWith(color: t.ink4),
            ),
          ],
        ],
      ),
    );
  }

  Widget _spaceTile(BuildContext context, Space s) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);
    final selected = s.id == selectedId;
    final pending = state.pendingCountFor(s.id);
    final online = state.peerCountFor(s.id);

    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: Material(
        color: selected ? t.surface : t.surface,
        borderRadius: BorderRadius.circular(CozyRadius.md),
        child: InkWell(
          borderRadius: BorderRadius.circular(CozyRadius.md),
          onTap: () => onOpen(s),
          child: Container(
            padding: const EdgeInsets.fromLTRB(12, 10, 10, 10),
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(CozyRadius.md),
              border: Border.all(color: selected ? t.moss : t.line),
              boxShadow: selected ? CozyShadow.s1 : null,
            ),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        s.name,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: serif(size: 16),
                      ),
                    ),
                    if (pending > 0)
                      Container(
                        padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 1),
                        decoration: BoxDecoration(
                          color: t.amberSoft,
                          borderRadius: BorderRadius.circular(99),
                        ),
                        child: Text(
                          '$pending',
                          style: mono(size: 10.5, weight: FontWeight.w600, color: t.amberInk),
                        ),
                      ),
                  ],
                ),
                const SizedBox(height: 6),
                // 码牌独占一行：8 位码挤在状态文字旁边会被截成 K7M9X…，抄都抄不全
                Row(
                  children: [
                    Container(
                      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                      decoration: BoxDecoration(
                        color: t.sunken,
                        borderRadius: BorderRadius.circular(CozyRadius.xs),
                        border: Border.all(color: t.line2),
                      ),
                      child: Text(
                        s.code,
                        style: mono(size: 11.5, weight: FontWeight.w600, letterSpacing: 0.9),
                      ),
                    ),
                    const Spacer(),
                    IconButton(
                      tooltip: '复制邀请码',
                      onPressed: () {
                        Clipboard.setData(ClipboardData(text: s.code));
                        ScaffoldMessenger.of(context).showSnackBar(
                          const SnackBar(content: Text('邀请码已复制')),
                        );
                      },
                      icon: Icon(Icons.copy_rounded, size: 15, color: t.ink3),
                      constraints: const BoxConstraints(minWidth: 28, minHeight: 28),
                      padding: EdgeInsets.zero,
                      style: IconButton.styleFrom(
                        minimumSize: const Size(28, 28),
                        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 2),
                Text(
                  online > 0 ? '$online 台在线' : '无同码设备在线',
                  style: theme.textTheme.labelSmall?.copyWith(
                    color: online > 0 ? t.moss : t.slate,
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
