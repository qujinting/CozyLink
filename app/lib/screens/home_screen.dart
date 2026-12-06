import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';
import 'chat_screen.dart';

/// 首页：本机身份 + 空间列表。没有账号、没有登录，"输码即进群"。
class HomeScreen extends StatelessWidget {
  const HomeScreen({super.key, required this.state});

  final AppState state;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('小窝互联'),
        actions: [
          IconButton(
            tooltip: '手填地址同步',
            onPressed: state.ready ? () => _syncByAddr(context, state) : null,
            icon: const Icon(Icons.link),
          ),
          IconButton(
            tooltip: '立即同步',
            onPressed: state.ready
                ? () async {
                    final msg = await state.syncNow();
                    if (context.mounted) {
                      ScaffoldMessenger.of(context)
                          .showSnackBar(SnackBar(content: Text(msg)));
                    }
                  }
                : null,
            icon: const Icon(Icons.sync),
          ),
        ],
      ),
      body: state.opening
          ? const Center(child: CircularProgressIndicator())
          : state.fatalError != null
              ? _Fatal(error: state.fatalError!, state: state)
              : _Body(state: state),
      floatingActionButton: state.ready
          ? FloatingActionButton.extended(
              onPressed: () => _joinSpace(context, state),
              icon: const Icon(Icons.add),
              label: const Text('输入邀请码'),
            )
          : null,
    );
  }

  /// mDNS 走不通时的兜底：直接填对方 IP:端口。
  /// 模拟器连宿主机用 10.0.2.2；真机填对方在局域网里的地址。
  Future<void> _syncByAddr(BuildContext context, AppState state) async {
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
          TextButton(
            onPressed: () => Navigator.pop(ctx),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, ctrl.text),
            child: const Text('连接'),
          ),
        ],
      ),
    );
    if (addr == null || addr.trim().isEmpty) return;

    final msg = await state.syncWith(addr);
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(msg)));
  }

  Future<void> _joinSpace(BuildContext context, AppState state) async {
    final codeCtrl = TextEditingController();
    final nameCtrl = TextEditingController();
    final form = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('加入共享空间'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: codeCtrl,
              autofocus: true,
              textCapitalization: TextCapitalization.characters,
              decoration: const InputDecoration(
                labelText: '邀请码',
                hintText: '例如 K7M9-XD4B',
                helperText: '邀请码就是空间本身：谁拿到谁能进，也能往里发消息',
              ),
            ),
            const SizedBox(height: 12),
            TextField(
              controller: nameCtrl,
              decoration: const InputDecoration(
                labelText: '名称（可留空）',
                hintText: '例如 家里',
              ),
            ),
          ],
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('取消'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: const Text('加入'),
          ),
        ],
      ),
    );

    if (form != true) return;
    final code = codeCtrl.text.trim();
    if (code.isEmpty) return;

    try {
      final space = await state.addSpace(code, nameCtrl.text.trim());
      if (!context.mounted) return;
      await Navigator.of(context).push(
        MaterialPageRoute(
          builder: (_) => ChatScreen(state: state, space: space),
        ),
      );
    } on Object catch (e) {
      if (!context.mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('加入失败：$e')));
    }
  }
}

class _Body extends StatelessWidget {
  const _Body({required this.state});

  final AppState state;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return ListView(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 96),
      children: [
        Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Icon(
                      state.started ? Icons.wifi_tethering : Icons.wifi_off,
                      color: state.started
                          ? theme.colorScheme.primary
                          : CozyTokens.of(context).slate,
                    ),
                    const SizedBox(width: 8),
                    Text(
                      state.started ? '正在局域网内广播' : '未启动',
                      style: theme.textTheme.titleMedium,
                    ),
                    const Spacer(),
                    if (state.started)
                      Text(
                        '端口 ${state.port}',
                        style: theme.textTheme.bodySmall,
                      ),
                  ],
                ),
                const SizedBox(height: 8),
                Text(
                  '${state.deviceName} · ${state.shortId} · ${state.platform}',
                  style: theme.textTheme.bodySmall,
                ),
                if (state.lastSync.isNotEmpty) ...[
                  const SizedBox(height: 4),
                  Text(state.lastSync, style: theme.textTheme.bodySmall),
                ],
              ],
            ),
          ),
        ),
        const SizedBox(height: 16),
        Text(
          '共享空间',
          style: label(color: theme.colorScheme.onSurfaceVariant),
        ),
        const SizedBox(height: 8),
        if (state.spaces.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 24),
            child: Text(
              '还没有加入任何空间。\n点右下角输入邀请码——输码即进群，不需要谁批准。',
              textAlign: TextAlign.center,
              style: theme.textTheme.bodyMedium
                  ?.copyWith(color: theme.colorScheme.outline),
            ),
          )
        else
          ...state.spaces.map(
            (s) => Card(
              child: ListTile(
                leading: CircleAvatar(
                  child: Text(
                    s.name.characters.first,
                    style: const TextStyle(fontSize: 14),
                  ),
                ),
                title: Text(s.name, style: serif(size: 16)),
                subtitle: Text.rich(
                  TextSpan(
                    children: [
                      // 邀请码是身份，等宽 + 字距，抄的时候不串行
                      TextSpan(
                        text: s.code,
                        style: mono(size: 11.5, letterSpacing: 0.8),
                      ),
                      TextSpan(text: ' · ${state.peerCountFor(s.id)} 台在线'),
                    ],
                  ),
                  style: theme.textTheme.bodySmall,
                ),
                trailing: const Icon(Icons.chevron_right),
                onTap: () => Navigator.of(context).push(
                  MaterialPageRoute(
                    builder: (_) => ChatScreen(state: state, space: s),
                  ),
                ),
              ),
            ),
          ),
      ],
    );
  }
}

class _Fatal extends StatelessWidget {
  const _Fatal({required this.error, required this.state});

  final String error;
  final AppState state;

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Padding(
        padding: const EdgeInsets.all(24),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            const Icon(Icons.error_outline, size: 40),
            const SizedBox(height: 12),
            Text('引擎启动失败', style: Theme.of(context).textTheme.titleMedium),
            const SizedBox(height: 8),
            SelectableText(
              error,
              textAlign: TextAlign.center,
              style: Theme.of(context).textTheme.bodySmall,
            ),
            const SizedBox(height: 16),
            FilledButton(
              onPressed: () {
                state.fatalError = null;
                state.init();
              },
              child: const Text('重试'),
            ),
          ],
        ),
      ),
    );
  }
}
