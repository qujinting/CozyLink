import 'package:material_ui/material_ui.dart';

import '../controller.dart';
import '../theme.dart';

/// 输码页（整页，不再用对话框）。
///
/// 设计主张是"一个码就是全部"：没有"建群 / 入群"两套流程，输入框拿到的码
/// 既可能已经存在（入群），也可能没人用过（等于新建）。所以文案里不出现"创建"。
class JoinScreen extends StatefulWidget {
  const JoinScreen({super.key, required this.state});

  final AppState state;

  @override
  State<JoinScreen> createState() => _JoinScreenState();
}

class _JoinScreenState extends State<JoinScreen> {
  final TextEditingController _code = TextEditingController();
  final TextEditingController _name = TextEditingController();
  final FocusNode _focus = FocusNode();
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    // 进页就聚焦：这一页只干一件事
    WidgetsBinding.instance.addPostFrameCallback((_) => _focus.requestFocus());
  }

  @override
  void dispose() {
    _code.dispose();
    _name.dispose();
    _focus.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    final code = _code.text.trim().toUpperCase();
    if (code.isEmpty || _busy) return;
    setState(() => _busy = true);
    try {
      final space = await widget.state.addSpace(code, _name.text.trim());
      if (!mounted) return;
      Navigator.of(context).pop(space);
    } on Object catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context)
          .showSnackBar(SnackBar(content: Text('加入失败：$e')));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final t = CozyTokens.of(context);

    return Scaffold(
      appBar: AppBar(title: const Text('输入邀请码')),
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 460),
            child: ListView(
              padding: const EdgeInsets.fromLTRB(20, 28, 20, 24),
              children: [
                Text('一个码，就是全部', style: serif(size: 25)),
                const SizedBox(height: 8),
                Text(
                  '同一串码的人会自动汇到同一个空间，不需要谁批准，也不需要建群。\n'
                  '码同时也是密钥——拿到码的人就能读到里面的内容，所以别贴在公开的地方。',
                  style: theme.textTheme.bodyMedium?.copyWith(color: t.ink3),
                ),
                const SizedBox(height: 24),
                // 码牌：等宽 + 宽字距，抄的时候不串行
                Container(
                  padding: const EdgeInsets.fromLTRB(14, 12, 14, 12),
                  decoration: BoxDecoration(
                    color: t.sunken,
                    borderRadius: BorderRadius.circular(CozyRadius.sm),
                    border: Border.all(color: t.line2),
                  ),
                  child: TextField(
                    controller: _code,
                    focusNode: _focus,
                    textCapitalization: TextCapitalization.characters,
                    textInputAction: TextInputAction.done,
                    onSubmitted: (_) => _submit(),
                    style: mono(size: 18, weight: FontWeight.w600, letterSpacing: 2.2),
                    decoration: InputDecoration(
                      hintText: 'K7M9-XD4B',
                      hintStyle: mono(size: 18, weight: FontWeight.w500, color: t.ink4, letterSpacing: 2.2),
                      filled: false,
                      border: InputBorder.none,
                      enabledBorder: InputBorder.none,
                      focusedBorder: InputBorder.none,
                      isDense: true,
                      contentPadding: EdgeInsets.zero,
                    ),
                  ),
                ),
                const SizedBox(height: 14),
                TextField(
                  controller: _name,
                  decoration: const InputDecoration(
                    labelText: '给这个空间起个名（可留空）',
                    hintText: '例如 家里',
                  ),
                ),
                const SizedBox(height: 20),
                FilledButton(
                  onPressed: _busy ? null : _submit,
                  style: FilledButton.styleFrom(minimumSize: const Size.fromHeight(42)),
                  child: _busy
                      ? const SizedBox(
                          width: 18,
                          height: 18,
                          child: CircularProgressIndicator(strokeWidth: 2, color: Colors.white),
                        )
                      : const Text('进入'),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
