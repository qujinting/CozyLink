import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';

/// 诊断页（需求 FR-11.3 / FR-7.4）。
///
/// 只回答一个问题：**为什么连不上**。所以这里没有图表、没有仪表盘，
/// 只有"我在哪、我听见了谁、刚才发生了什么事"三块，加上一份能复制的日志。
///
/// 数据全部来自 `diag.get` / `diag.log`，页面自己不做任何推算——
/// 推出来的数字和引擎里的对不上时，排查会变成猜谜。
class DiagnosticsScreen extends StatefulWidget {
  const DiagnosticsScreen({super.key, required this.state});

  final AppState state;

  @override
  State<DiagnosticsScreen> createState() => _DiagnosticsScreenState();
}

class _DiagnosticsScreenState extends State<DiagnosticsScreen> {
  Diagnostics? _diag;
  List<LogLine> _lines = const [];
  String? _error;
  bool _busy = true;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() => _busy = true);
    try {
      final diag = await widget.state.diagnostics();
      final lines = await widget.state.logs();
      if (!mounted) return;
      setState(() {
        _diag = diag;
        _lines = lines;
        _error = null;
        _busy = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _busy = false;
      });
    }
  }

  /// 复制一份"能直接贴给人看"的文本：前面是结论，后面是日志
  Future<void> _copyAll() async {
    final d = _diag;
    final b = StringBuffer();
    if (d != null) {
      b
        ..writeln('小窝互联 · 诊断')
        ..writeln('设备名  ${d.name}')
        ..writeln('设备号  ${d.deviceId}')
        ..writeln('身份    ${d.homeId}')
        ..writeln('平台    ${d.platform}')
        ..writeln('监听    ${d.started ? '${d.port}' : '未启动'}')
        ..writeln('本机地址 ${d.addrs.join(' ')}'.trimRight())
        ..writeln('坐标    空间 ${d.spaces} / 在线 ${d.peers} / 已知 ${d.known} / 会话 ${d.sessions}')
        ..writeln('数据库  ${d.db}')
        ..writeln('---');
    }
    for (final l in _lines) {
      b.writeln(l.text);
    }
    await Clipboard.setData(ClipboardData(text: b.toString()));
    if (!mounted) return;
    ScaffoldMessenger.of(context)
        .showSnackBar(SnackBar(content: Text('已复制 ${_lines.length} 行日志')));
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);
    final d = _diag;

    return Scaffold(
      appBar: AppBar(
        title: Text('诊断', style: theme.textTheme.titleMedium),
        actions: [
          IconButton(
            tooltip: '复制全部',
            onPressed: d == null ? null : _copyAll,
            icon: const Icon(Icons.copy_all_rounded, size: 18),
          ),
          IconButton(
            tooltip: '刷新',
            onPressed: _busy ? null : _load,
            icon: const Icon(Icons.refresh_rounded, size: 18),
          ),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: _load,
        child: ListView(
          padding: const EdgeInsets.fromLTRB(12, 12, 12, 32),
          children: [
            if (_error != null) ...[
              _banner(t, theme, '诊断信息读取失败', _error!),
              const SizedBox(height: 14),
            ],
            if (_busy && d == null)
              const Padding(
                padding: EdgeInsets.symmetric(vertical: 40),
                child: Center(child: CircularProgressIndicator()),
              )
            else if (d != null) ...[
              _section(theme, t, '本机'),
              _card(t, [
                _kv(theme, t, '名称', d.name),
                _kv(theme, t, '设备号', d.shortDevice, monoValue: true, copy: d.deviceId),
                _kv(theme, t, '身份指纹', d.shortHome, monoValue: true, copy: d.homeId),
                _kv(theme, t, '平台', d.platform, monoValue: true),
                _kv(
                  theme,
                  t,
                  '监听',
                  d.started ? '${d.port}' : '未启动',
                  monoValue: true,
                  note: d.started ? null : '未监听时别人发现不到你',
                ),
              ]),
              const SizedBox(height: 18),
              _section(theme, t, '网络'),
              _card(t, [
                _kv(
                  theme,
                  t,
                  '本机地址',
                  d.addrs.isEmpty ? '未知' : d.addrs.join('\n'),
                  monoValue: true,
                  copy: d.addrs.isEmpty ? null : d.addrs.join(' '),
                  note: d.addrs.isEmpty ? '当前没有任何可用路由' : null,
                ),
                const SizedBox(height: 6),
                Text(
                  '取的是默认路由上的地址：装了虚拟网卡 / VPN 时可能显示成那张网卡的地址。'
                  '对方连不上，先确认两边在同一网段。',
                  style: theme.textTheme.bodySmall,
                ),
              ]),
              if (d.peers == 0) ...[
                const SizedBox(height: 10),
                _banner(
                  t,
                  theme,
                  '一个设备都没发现',
                  '按顺序排查：① 路由器是否开了「AP 隔离 / 访客网络」'
                      '② Windows 防火墙是否放行了本应用'
                      '③ 网络类型是否为「公用」（公用网络默认不放行入站）',
                ),
              ],
              const SizedBox(height: 18),
              _section(theme, t, '数据'),
              _card(t, [
                _kv(theme, t, '数据库', d.db, monoValue: true, copy: d.db),
                _kv(
                  theme,
                  t,
                  '坐标',
                  '空间 ${d.spaces} · 在线 ${d.peers} · 已知 ${d.known} · 会话 ${d.sessions}',
                ),
              ]),
              const SizedBox(height: 18),
              _section(theme, t, '最近日志 ${_lines.length}'),
              _card(t, [
                if (_lines.isEmpty)
                  Padding(
                    padding: const EdgeInsets.symmetric(vertical: 14),
                    child: Text(
                      '还没有日志。发布版只记 info，开发版才有 debug。',
                      style: theme.textTheme.bodySmall,
                    ),
                  )
                else
                  Container(
                    constraints: const BoxConstraints(maxHeight: 280),
                    child: Scrollbar(
                      child: SingleChildScrollView(
                        // 新日志在最下面：贴底看，跟终端一个习惯
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            for (final l in _lines.reversed.take(120))
                              Padding(
                                padding: const EdgeInsets.only(bottom: 2),
                                child: SelectableText(
                                  l.text,
                                  style: mono(
                                    size: 10.5,
                                    weight: FontWeight.w400,
                                    color: l.tag == 'E' || l.tag == 'W'
                                        ? t.brick
                                        : t.ink3,
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ),
                    ),
                  ),
                const SizedBox(height: 6),
                Text(
                  '日志只在内存里，最多留最近 300 条，关掉应用即清空。',
                  style: theme.textTheme.bodySmall,
                ),
              ]),
            ],
          ],
        ),
      ),
    );
  }

  Widget _section(ThemeData theme, CozyTokens t, String text) => Padding(
        padding: const EdgeInsets.only(bottom: 6, left: 2),
        child: Text(text, style: label(color: t.ink3)),
      );

  Widget _card(CozyTokens t, List<Widget> children) => Container(
        padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
        decoration: BoxDecoration(
          color: t.surface,
          borderRadius: BorderRadius.circular(CozyRadius.md),
          border: Border.all(color: t.line),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: children,
        ),
      );

  /// 阻断提示：用琥珀（"要你动手"），不用砖红（"确定失败"）
  Widget _banner(CozyTokens t, ThemeData theme, String title, String body) {
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
      decoration: BoxDecoration(
        color: t.amberSoft,
        borderRadius: BorderRadius.circular(CozyRadius.md),
        border: Border.all(color: t.amber.withValues(alpha: 0.35)),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            title,
            style: theme.textTheme.titleSmall?.copyWith(color: t.amberInk),
          ),
          const SizedBox(height: 4),
          Text(
            body,
            style: theme.textTheme.bodySmall?.copyWith(color: t.amberInk),
          ),
        ],
      ),
    );
  }

  Widget _kv(
    ThemeData theme,
    CozyTokens t,
    String k,
    String v, {
    bool monoValue = false,
    String? copy,
    String? note,
  }) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 5),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          SizedBox(
            width: 76,
            child: Text(k, style: theme.textTheme.labelMedium),
          ),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                SelectableText(
                  v,
                  style: monoValue
                      ? mono(size: 11.5, weight: FontWeight.w500, color: t.ink)
                      : theme.textTheme.bodyMedium,
                ),
                if (note != null) ...[
                  const SizedBox(height: 2),
                  Text(note, style: theme.textTheme.labelSmall),
                ],
              ],
            ),
          ),
          if (copy != null)
            IconButton(
              tooltip: '复制',
              onPressed: () async {
                await Clipboard.setData(ClipboardData(text: copy));
                if (!mounted) return;
                ScaffoldMessenger.of(context)
                    .showSnackBar(const SnackBar(content: Text('已复制')));
              },
              icon: Icon(Icons.copy_rounded, size: 14, color: t.ink3),
              constraints: const BoxConstraints(minWidth: 26, minHeight: 26),
              padding: EdgeInsets.zero,
            ),
        ],
      ),
    );
  }
}
