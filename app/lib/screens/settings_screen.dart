import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';
import 'diagnostics_screen.dart';

/// 设置页：只放"看得懂、改得动"的东西。
///
/// 这里刻意没有通知、主题、缓存清理这些常见项 —— 这款应用没有推送、没有云端缓存，
/// 摆上去只会让人以为有。语言、头像同理：还没做 i18n，就不给假开关（需求 FR-11.2）。
class SettingsScreen extends StatelessWidget {
  const SettingsScreen({super.key, required this.state});

  final AppState state;

  /// 改本机名。名字会进 mDNS 广播，所以保存后正在广播会重启一次（约一瞬）。
  Future<void> _rename(BuildContext context) async {
    final ctrl = TextEditingController(text: state.deviceName);
    final name = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('本机名称'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            TextField(
              controller: ctrl,
              autofocus: true,
              maxLength: 32,
              decoration: const InputDecoration(hintText: '别人在局域网里看到的名字'),
              onSubmitted: (v) => Navigator.of(ctx).pop(v),
            ),
            Text(
              '同一局域网里的其他设备会用这个名字认出你。'
              '改名不会改变设备号，也不影响已经建立的连接。',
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
    if (name == null || name.trim().isEmpty || name.trim() == state.deviceName) return;
    try {
      await state.renameSelf(name.trim());
    } catch (e) {
      if (!context.mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('改名失败：$e')));
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);

    return Scaffold(
      appBar: AppBar(title: Text('设置', style: theme.textTheme.titleMedium)),
      body: ListView(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 32),
        children: [
          _section(theme, t, '本机'),
          _card(t, [
            _row(
              theme,
              t,
              '名称',
              state.deviceName,
              trailing: IconButton(
                tooltip: '重命名',
                onPressed: () => _rename(context),
                icon: Icon(Icons.edit_rounded, size: 15, color: t.ink3),
                constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
                padding: EdgeInsets.zero,
              ),
            ),
            _row(
              theme,
              t,
              '设备号',
              state.shortId,
              monospaced: true,
              trailing: IconButton(
                tooltip: '复制完整设备号',
                onPressed: () async {
                  await Clipboard.setData(ClipboardData(text: state.deviceId));
                  if (!context.mounted) return;
                  ScaffoldMessenger.of(context)
                      .showSnackBar(const SnackBar(content: Text('已复制设备号')));
                },
                icon: Icon(Icons.copy_rounded, size: 15, color: t.ink3),
                constraints: const BoxConstraints(minWidth: 30, minHeight: 30),
                padding: EdgeInsets.zero,
              ),
            ),
          ]),
          const SizedBox(height: 18),
          _section(theme, t, '运行'),
          _card(t, [
            _row(
              theme,
              t,
              '后台保活',
              '切到后台且引擎仍在工作时，用前台服务把传输撑住；回前台立刻释放。',
              trailing: Switch(
                value: state.keepAliveEnabled,
                onChanged: (v) => state.setKeepAlive(v),
              ),
            ),
            _row(theme, t, '监听端口', '${state.port}', enabled: state.started),
            _row(
              theme,
              t,
              '诊断',
              '本机地址、连接情况、最近的日志',
              onTap: () => Navigator.of(context).push(
                MaterialPageRoute<void>(
                  builder: (_) => DiagnosticsScreen(state: state),
                ),
              ),
            ),
          ]),
          const SizedBox(height: 18),
          _section(theme, t, '关于'),
          _card(t, [
            _row(theme, t, '版本', '1.0.0（开发中）'),
            _row(theme, t, '许可证', 'Apache-2.0'),
            _row(
              theme,
              t,
              '工作方式',
              '没有服务器、没有账号。数据留在你自己的设备上，'
              '同一邀请码的设备在局域网里相遇时互相补齐。',
            ),
          ]),
        ],
      ),
    );
  }

  Widget _section(ThemeData theme, CozyTokens t, String text) => Padding(
        padding: const EdgeInsets.only(bottom: 6, left: 2),
        child: Text(text, style: label(color: t.ink3)),
      );

  Widget _card(CozyTokens t, List<Widget> children) => Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 4),
        decoration: BoxDecoration(
          color: t.surface,
          borderRadius: BorderRadius.circular(CozyRadius.md),
          border: Border.all(color: t.line),
        ),
        child: Column(children: children),
      );

  Widget _row(
    ThemeData theme,
    CozyTokens t,
    String key,
    String value, {
    Widget? trailing,
    bool enabled = true,
    bool monospaced = false,
    VoidCallback? onTap,
  }) {
    final body = Padding(
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: 84,
            child: Text(
              key,
              style: theme.textTheme.bodyMedium?.copyWith(
                color: enabled ? t.ink : t.ink4,
              ),
            ),
          ),
          Expanded(
            child: Text(
              value,
              style: monospaced
                  ? mono(size: 11.5, weight: FontWeight.w400, color: t.ink3)
                  : theme.textTheme.bodySmall,
            ),
          ),
          ?trailing,
          if (onTap != null) Icon(Icons.chevron_right_rounded, size: 18, color: t.ink4),
        ],
      ),
    );
    if (onTap == null) return body;
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(CozyRadius.xs),
      child: body,
    );
  }
}
