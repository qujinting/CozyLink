import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';

/// 设置页：只放"看得懂、改得动"的东西。
///
/// 这里刻意没有通知、主题、缓存清理这些常见项 —— 这款应用没有推送、没有云端缓存，
/// 摆上去只会让人以为有。
class SettingsScreen extends StatelessWidget {
  const SettingsScreen({super.key, required this.state});

  final AppState state;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);

    return Scaffold(
      appBar: AppBar(title: Text('设置', style: theme.textTheme.titleMedium)),
      body: ListView(
        padding: const EdgeInsets.fromLTRB(12, 12, 12, 32),
        children: [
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
            _row(theme, t, '日志', '安卓上看：adb logcat -s CozyLink', monospaced: true),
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
  }) {
    return Padding(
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
        ],
      ),
    );
  }
}
