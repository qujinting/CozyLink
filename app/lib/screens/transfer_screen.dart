import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';

/// 传输页：所有"还没拿到手"的附件集中在一处。
///
/// 附件实体只存在源设备上（单源引用），所以等待是常态。这页的第一职责是
/// 让用户看清**卡在哪**：源设备离线？传了一半？还是正在传。
class TransferScreen extends StatelessWidget {
  const TransferScreen({super.key, required this.state});

  final AppState state;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);
    final rows = state.pending;
    final total = rows.fold<int>(0, (a, b) => a + b.size);

    return Scaffold(
      appBar: AppBar(
        title: Text('传输', style: theme.textTheme.titleMedium),
        actions: [
          if (rows.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(right: 8),
              child: TextButton.icon(
                onPressed: () => _downloadAll(context),
                icon: const Icon(Icons.download_for_offline_outlined, size: 17),
                label: const Text('全部下载'),
              ),
            ),
        ],
      ),
      body: rows.isEmpty
          ? _empty(theme, t)
          : Column(
              children: [
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 12, 16, 6),
                  child: Row(
                    children: [
                      Text(
                        '待收 ${rows.length} 项',
                        style: theme.textTheme.bodyMedium,
                      ),
                      const SizedBox(width: 8),
                      Text(
                        '共 ${Message.sizeOf(total)}',
                        style: theme.textTheme.labelSmall,
                      ),
                      const Spacer(),
                      Text(
                        '${rows.where((r) => r.online).length} 个源在线',
                        style: theme.textTheme.labelSmall?.copyWith(
                          color: rows.any((r) => r.online) ? t.moss : t.slate,
                        ),
                      ),
                    ],
                  ),
                ),
                Expanded(
                  child: ListView.separated(
                    padding: const EdgeInsets.fromLTRB(12, 4, 12, 24),
                    itemCount: rows.length,
                    separatorBuilder: (_, _) => const SizedBox(height: 8),
                    itemBuilder: (context, i) => _row(context, rows[i]),
                  ),
                ),
              ],
            ),
    );
  }

  Widget _empty(ThemeData theme, CozyTokens t) => Center(
        child: Padding(
          padding: const EdgeInsets.all(28),
          child: Text(
            '没有待收的东西。\n\n'
            '附件实体只在源设备上：对方发来的文件，'
            '要等这台设备能连上对方时才下得了。',
            textAlign: TextAlign.center,
            style: theme.textTheme.bodyMedium?.copyWith(color: t.ink3),
          ),
        ),
      );

  Widget _row(BuildContext context, PendingBlob p) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);
    final busy = state.downloading[p.hash] != null;
    final canFetch = p.online && !busy;

    final String status;
    if (busy) {
      final prog = state.downloading[p.hash]!;
      status = prog.total > 0
          ? '${(prog.done / prog.total * 100).floor()}% · ${Message.sizeOf(prog.done)} / ${Message.sizeOf(prog.total)}'
          : '连接中…';
    } else if (p.resumable) {
      status = '已传 ${(p.done / (p.total == 0 ? 1 : p.total) * 100).floor()}%，可续传';
    } else if (!p.online) {
      status = '源设备不在线';
    } else {
      status = '等待下载';
    }

    final Color statusColor = busy || p.resumable
        ? t.amber
        : p.online
            ? t.ink3
            : t.slate;

    return Container(
      padding: const EdgeInsets.fromLTRB(12, 10, 10, 10),
      decoration: BoxDecoration(
        color: t.surface,
        borderRadius: BorderRadius.circular(CozyRadius.md),
        border: Border.all(color: t.line),
      ),
      child: Column(
        children: [
          Row(
            children: [
              Container(
                width: 36,
                height: 36,
                decoration: BoxDecoration(
                  color: t.slateSoft,
                  borderRadius: BorderRadius.circular(10),
                ),
                child: Icon(Icons.insert_drive_file_outlined, size: 18, color: t.slate),
              ),
              const SizedBox(width: 10),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      p.name.isEmpty ? '未命名文件' : p.name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: theme.textTheme.bodyMedium?.copyWith(fontWeight: FontWeight.w600),
                    ),
                    const SizedBox(height: 2),
                    Text(
                      '来自 ${state.labelForDevice(p.origin)} · ${Message.sizeOf(p.size)}',
                      style: theme.textTheme.labelSmall,
                    ),
                  ],
                ),
              ),
              const SizedBox(width: 8),
              if (busy)
                const SizedBox(
                  width: 16,
                  height: 16,
                  child: CircularProgressIndicator(strokeWidth: 2),
                )
              else
                TextButton(
                  onPressed: canFetch
                      ? () async {
                          final msg = await state.fetchByHash(
                            p.spaceId,
                            p.hash,
                            p.origin,
                            p.name,
                          );
                          if (!context.mounted) return;
                          ScaffoldMessenger.of(context)
                              .showSnackBar(SnackBar(content: Text(msg)));
                        }
                      : null,
                  child: Text(p.resumable ? '继续' : '下载'),
                ),
            ],
          ),
          if (busy || p.resumable) ...[
            const SizedBox(height: 8),
            ClipRRect(
              borderRadius: BorderRadius.circular(99),
              child: LinearProgressIndicator(
                value: busy
                    ? (state.downloading[p.hash]?.fraction ?? 0)
                    : (p.total == 0 ? 0 : p.done / p.total),
                minHeight: 3,
                backgroundColor: t.line,
              ),
            ),
          ],
          const SizedBox(height: 4),
          Align(
            alignment: Alignment.centerLeft,
            child: Text(
              status,
              style: theme.textTheme.labelSmall?.copyWith(color: statusColor),
            ),
          ),
        ],
      ),
    );
  }

  Future<void> _downloadAll(BuildContext context) async {
    final msg = await state.downloadAllPending();
    if (!context.mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(msg)));
  }
}
