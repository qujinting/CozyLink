import 'package:material_ui/material_ui.dart';

/// 设计令牌 —— 与 `docs/ui/tokens.css` 一一对应。
///
/// 规则：**只在这里写颜色**。业务代码要么用 Material 语义角色
/// （`colorScheme.primary` / `surface`），要么用 [CozyTokens] 的语义色
/// （离线用 slate、待办用 amber、失败用 brick）。散落写死的 `Color(0x…)`
/// 会让"离线不用红"这条主张在某个页面失守。
@immutable
class CozyTokens extends ThemeExtension<CozyTokens> {
  const CozyTokens({
    required this.paper,
    required this.surface,
    required this.sunken,
    required this.ink,
    required this.ink2,
    required this.ink3,
    required this.ink4,
    required this.line,
    required this.line2,
    required this.moss,
    required this.mossDeep,
    required this.mossSoft,
    required this.mossInk,
    required this.amber,
    required this.amberSoft,
    required this.amberInk,
    required this.brick,
    required this.brickSoft,
    required this.slate,
    required this.slateSoft,
  });

  /// 画布（纸）
  final Color paper;

  /// 卡片、气泡、导航（面）
  final Color surface;

  /// 凹陷区：输入框底、码牌底
  final Color sunken;

  /// 正文四级
  final Color ink;
  final Color ink2;
  final Color ink3;
  final Color ink4;

  /// 描边：只做分隔，不做装饰
  final Color line;
  final Color line2;

  /// 主色：主操作、已同步
  final Color moss;
  final Color mossDeep;
  final Color mossSoft;
  final Color mossInk;

  /// 待办：进度、可续传
  final Color amber;
  final Color amberSoft;
  final Color amberInk;

  /// 阻断：确定失败、源文件缺失
  final Color brick;
  final Color brickSoft;

  /// 离线：中性灰蓝，故意不用红
  final Color slate;
  final Color slateSoft;

  static const CozyTokens light = CozyTokens(
    paper: Color(0xFFF4F1E9),
    surface: Color(0xFFFFFFFF),
    sunken: Color(0xFFFAF8F2),
    ink: Color(0xFF17211D),
    ink2: Color(0xFF3B4843),
    ink3: Color(0xFF56645D),
    ink4: Color(0xFF62706A),
    line: Color(0xFFE7E2D6),
    line2: Color(0xFFD3CCBC),
    moss: Color(0xFF2F5B4C),
    mossDeep: Color(0xFF254A3E),
    mossSoft: Color(0xFFE6EFE9),
    mossInk: Color(0xFF1C3B30),
    amber: Color(0xFFB0702C),
    amberSoft: Color(0xFFF9EBD8),
    amberInk: Color(0xFF7A4A16),
    brick: Color(0xFFA6483C),
    brickSoft: Color(0xFFF8E4E0),
    slate: Color(0xFF5E6C76),
    slateSoft: Color(0xFFEDF0F1),
  );

  static const CozyTokens dark = CozyTokens(
    paper: Color(0xFF0E1412),
    surface: Color(0xFF161E1B),
    sunken: Color(0xFF121917),
    ink: Color(0xFFEEF1EC),
    ink2: Color(0xFFC4CDC7),
    ink3: Color(0xFF93A09A),
    ink4: Color(0xFF76847E),
    line: Color(0xFF25312C),
    line2: Color(0xFF35443E),
    moss: Color(0xFF8CC7A9),
    mossDeep: Color(0xFFA7D6BD),
    mossSoft: Color(0xFF1D2E27),
    mossInk: Color(0xFFCDEBDC),
    amber: Color(0xFFDFA76B),
    amberSoft: Color(0xFF2C2419),
    amberInk: Color(0xFFF0C795),
    brick: Color(0xFFDA877C),
    brickSoft: Color(0xFF2B1C1A),
    slate: Color(0xFF8C9AA4),
    slateSoft: Color(0xFF1C252A),
  );

  /// 拿当前主题的令牌；没注册扩展时退回浅色，宁可颜色不对也不要崩
  static CozyTokens of(BuildContext ctx) =>
      Theme.of(ctx).extension<CozyTokens>() ?? light;

  @override
  CozyTokens copyWith({
    Color? paper,
    Color? surface,
    Color? sunken,
    Color? ink,
    Color? ink2,
    Color? ink3,
    Color? ink4,
    Color? line,
    Color? line2,
    Color? moss,
    Color? mossDeep,
    Color? mossSoft,
    Color? mossInk,
    Color? amber,
    Color? amberSoft,
    Color? amberInk,
    Color? brick,
    Color? brickSoft,
    Color? slate,
    Color? slateSoft,
  }) {
    return CozyTokens(
      paper: paper ?? this.paper,
      surface: surface ?? this.surface,
      sunken: sunken ?? this.sunken,
      ink: ink ?? this.ink,
      ink2: ink2 ?? this.ink2,
      ink3: ink3 ?? this.ink3,
      ink4: ink4 ?? this.ink4,
      line: line ?? this.line,
      line2: line2 ?? this.line2,
      moss: moss ?? this.moss,
      mossDeep: mossDeep ?? this.mossDeep,
      mossSoft: mossSoft ?? this.mossSoft,
      mossInk: mossInk ?? this.mossInk,
      amber: amber ?? this.amber,
      amberSoft: amberSoft ?? this.amberSoft,
      amberInk: amberInk ?? this.amberInk,
      brick: brick ?? this.brick,
      brickSoft: brickSoft ?? this.brickSoft,
      slate: slate ?? this.slate,
      slateSoft: slateSoft ?? this.slateSoft,
    );
  }

  @override
  CozyTokens lerp(ThemeExtension<CozyTokens>? other, double t) {
    if (other is! CozyTokens) return this;
    Color mix(Color a, Color b) => Color.lerp(a, b, t)!;
    return CozyTokens(
      paper: mix(paper, other.paper),
      surface: mix(surface, other.surface),
      sunken: mix(sunken, other.sunken),
      ink: mix(ink, other.ink),
      ink2: mix(ink2, other.ink2),
      ink3: mix(ink3, other.ink3),
      ink4: mix(ink4, other.ink4),
      line: mix(line, other.line),
      line2: mix(line2, other.line2),
      moss: mix(moss, other.moss),
      mossDeep: mix(mossDeep, other.mossDeep),
      mossSoft: mix(mossSoft, other.mossSoft),
      mossInk: mix(mossInk, other.mossInk),
      amber: mix(amber, other.amber),
      amberSoft: mix(amberSoft, other.amberSoft),
      amberInk: mix(amberInk, other.amberInk),
      brick: mix(brick, other.brick),
      brickSoft: mix(brickSoft, other.brickSoft),
      slate: mix(slate, other.slate),
      slateSoft: mix(slateSoft, other.slateSoft),
    );
  }
}

/// 待办角标：给图标挂一个"还有几件事没做"的数字。
///
/// 为什么不用裸 `Badge`：Material 默认把标签压在子组件右上角、字号 12、底色红。
/// 底部导航的图标本来就小，这么挂会把图标盖掉半个，而且红在我们这套语义里是
/// "确定失败"，待办该用琥珀。这里统一：底琥珀、字用纸色（深浅两套都够对比）、
/// 数字缩到 9 号、整体往上抬一点，超过 999 显示 `999+`。
class PendingBadge extends StatelessWidget {
  const PendingBadge({
    super.key,
    required this.count,
    required this.child,
    this.offset = const Offset(4, -5),
  });

  final int count;
  final Widget child;
  final Offset offset;

  @override
  Widget build(BuildContext context) {
    final t = CozyTokens.of(context);
    return Badge.count(
      isLabelVisible: count > 0,
      count: count,
      backgroundColor: t.amber,
      textColor: t.paper,
      textStyle: const TextStyle(
        fontSize: 9,
        fontWeight: FontWeight.w700,
        height: 1.15,
        letterSpacing: 0,
      ),
      padding: const EdgeInsets.symmetric(horizontal: 3.5, vertical: 1),
      offset: offset,
      child: child,
    );
  }
}

/// 无衬线：优先系统中文字体，避免 Android 上落到日文字形
const List<String> _sansFallback = <String>[
  'PingFang SC',
  'Microsoft YaHei UI',
  'Microsoft YaHei',
  'Noto Sans CJK SC',
];

/// 衬线：只给空间名、输码页标题用
const List<String> _serifFallback = <String>[
  'Songti SC',
  'Source Han Serif SC',
  'Noto Serif CJK SC',
  'STSong',
  'SimSun',
];

/// 等宽：邀请码、时间、大小、哈希一律用这个，并开表格数字（宽度一致才对得齐）
const List<String> _monoFallback = <String>[
  'Cascadia Mono',
  'JetBrains Mono',
  'SF Mono',
  'Consolas',
  'Menlo',
];

/// 圆角：6 / 8 / 12 / 16 / 22
abstract final class CozyRadius {
  static const double xs = 6;
  static const double sm = 8;
  static const double md = 12;
  static const double lg = 16;
  static const double xl = 22;
}

/// 三级阴影：纸很薄，越到窗口才越深
abstract final class CozyShadow {
  static const List<BoxShadow> s1 = [
    BoxShadow(color: Color(0x0F17211D), blurRadius: 2, offset: Offset(0, 1)),
    BoxShadow(color: Color(0x0A17211D), blurRadius: 1, offset: Offset(0, 1)),
  ];
  static const List<BoxShadow> s2 = [
    BoxShadow(color: Color(0x3817211D), blurRadius: 28, spreadRadius: -10, offset: Offset(0, 10)),
    BoxShadow(color: Color(0x0D17211D), blurRadius: 6, offset: Offset(0, 2)),
  ];
}

/// 等宽数字样式。`mono(size: 12)` 就够用，别再各处写 TextStyle。
TextStyle mono({
  double size = 12,
  FontWeight weight = FontWeight.w600,
  Color? color,
  double letterSpacing = 0,
}) {
  return TextStyle(
    fontFamilyFallback: _monoFallback,
    fontSize: size,
    fontWeight: weight,
    color: color,
    letterSpacing: letterSpacing,
    fontFeatures: const [FontFeature.tabularFigures()],
  );
}

/// 小节标题：小字、加粗、宽字距、全大写感 —— 设计里用来分隔区块，不抢内容
TextStyle label({Color? color, double size = 10.5}) {
  return TextStyle(
    fontFamilyFallback: _sansFallback,
    fontSize: size,
    fontWeight: FontWeight.w700,
    letterSpacing: 1.4,
    color: color,
  );
}

/// 衬线标题（空间名、输码页大标题）
TextStyle serif({double size = 16, FontWeight weight = FontWeight.w600, Color? color}) {
  return TextStyle(
    fontFamilyFallback: _serifFallback,
    fontSize: size,
    fontWeight: weight,
    color: color,
    letterSpacing: 0.01 * size,
  );
}

ThemeData cozyLight() => _build(CozyTokens.light, Brightness.light);
ThemeData cozyDark() => _build(CozyTokens.dark, Brightness.dark);

ThemeData _build(CozyTokens t, Brightness brightness) {
  final base = ColorScheme.fromSeed(seedColor: t.moss, brightness: brightness);

  final scheme = base.copyWith(
    primary: t.moss,
    onPrimary: brightness == Brightness.light ? Colors.white : t.paper,
    primaryContainer: t.mossSoft,
    onPrimaryContainer: t.mossInk,
    secondary: t.amber,
    onSecondary: brightness == Brightness.light ? Colors.white : t.paper,
    secondaryContainer: t.amberSoft,
    onSecondaryContainer: t.amberInk,
    tertiary: t.brick,
    error: t.brick,
    surface: t.surface,
    onSurface: t.ink,
    onSurfaceVariant: t.ink3,
    surfaceContainerHighest: t.slateSoft,
    outline: t.ink4,
    outlineVariant: t.line,
  );

  final body = TextStyle(
    fontFamilyFallback: _sansFallback,
    color: t.ink,
    height: 1.55,
  );

  final text = TextTheme(
    // 标题走衬线：纸与墨的味道几乎全在这几行上
    titleLarge: serif(size: 21, color: t.ink),
    titleMedium: serif(size: 16, color: t.ink),
    titleSmall: body.copyWith(fontSize: 14, fontWeight: FontWeight.w600),
    bodyLarge: body.copyWith(fontSize: 15),
    bodyMedium: body.copyWith(fontSize: 14),
    bodySmall: body.copyWith(fontSize: 12.5, color: t.ink3),
    labelLarge: body.copyWith(fontSize: 13, fontWeight: FontWeight.w600),
    labelMedium: body.copyWith(fontSize: 12, color: t.ink3),
    // 元信息（时间、大小、来源设备）：等宽 + 表格数字，宽度一致才对得齐
    labelSmall: mono(size: 11, weight: FontWeight.w500, color: t.ink3),
  );

  return ThemeData(
    useMaterial3: true,
    brightness: brightness,
    colorScheme: scheme,
    scaffoldBackgroundColor: t.paper,
    canvasColor: t.paper,
    dividerColor: t.line,
    // 设计里没有水波纹：纸不会因为点一下就泛起涟漪
    splashFactory: NoSplash.splashFactory,
    highlightColor: Colors.transparent,
    textTheme: text,
    extensions: <ThemeExtension<dynamic>>[t],
    appBarTheme: AppBarTheme(
      backgroundColor: t.surface,
      foregroundColor: t.ink,
      surfaceTintColor: Colors.transparent,
      elevation: 0,
      scrolledUnderElevation: 0,
      centerTitle: false,
      titleTextStyle: text.titleMedium,
      iconTheme: IconThemeData(color: t.ink3, size: 20),
      shape: Border(bottom: BorderSide(color: t.line)),
    ),
    dividerTheme: DividerThemeData(color: t.line, thickness: 1, space: 1),
    cardTheme: CardThemeData(
      color: t.surface,
      surfaceTintColor: Colors.transparent,
      elevation: 0,
      margin: EdgeInsets.zero,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(CozyRadius.md),
        side: BorderSide(color: t.line),
      ),
    ),
    dialogTheme: DialogThemeData(
      backgroundColor: t.surface,
      surfaceTintColor: Colors.transparent,
      elevation: 0,
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(CozyRadius.lg)),
      titleTextStyle: text.titleMedium,
      contentTextStyle: text.bodyMedium,
    ),
    // Toast：深墨底、胶囊、贴底 —— 不用 Material 默认的方角
    snackBarTheme: SnackBarThemeData(
      behavior: SnackBarBehavior.floating,
      backgroundColor: t.ink,
      actionTextColor: t.mossSoft,
      elevation: 0,
      insetPadding: const EdgeInsets.fromLTRB(16, 0, 16, 20),
      contentTextStyle: TextStyle(
        fontFamilyFallback: _sansFallback,
        color: t.paper,
        fontSize: 12.5,
        fontWeight: FontWeight.w500,
      ),
      shape: const StadiumBorder(),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        backgroundColor: t.moss,
        foregroundColor: scheme.onPrimary,
        minimumSize: const Size(0, 34),
        padding: const EdgeInsets.symmetric(horizontal: 12),
        textStyle: text.labelLarge,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(CozyRadius.sm)),
      ),
    ),
    outlinedButtonTheme: OutlinedButtonThemeData(
      style: OutlinedButton.styleFrom(
        foregroundColor: t.ink2,
        backgroundColor: t.surface,
        minimumSize: const Size(0, 34),
        padding: const EdgeInsets.symmetric(horizontal: 12),
        side: BorderSide(color: t.line2),
        textStyle: text.labelLarge,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(CozyRadius.sm)),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(
        foregroundColor: t.moss,
        minimumSize: const Size(0, 32),
        padding: const EdgeInsets.symmetric(horizontal: 10),
        textStyle: text.labelLarge,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(CozyRadius.xs)),
      ),
    ),
    iconButtonTheme: IconButtonThemeData(
      style: IconButton.styleFrom(foregroundColor: t.ink3),
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: t.sunken,
      isDense: true,
      hintStyle: TextStyle(fontFamilyFallback: _sansFallback, color: t.ink4, fontSize: 14),
      contentPadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
      border: OutlineInputBorder(
        borderRadius: BorderRadius.circular(CozyRadius.sm),
        borderSide: BorderSide(color: t.line),
      ),
      enabledBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(CozyRadius.sm),
        borderSide: BorderSide(color: t.line),
      ),
      focusedBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(CozyRadius.sm),
        borderSide: BorderSide(color: t.moss, width: 1.5),
      ),
    ),
    // 主操作按钮就是苔绿实心：Material 默认给 primaryContainer 的浅底，太软
    floatingActionButtonTheme: FloatingActionButtonThemeData(
      backgroundColor: t.moss,
      foregroundColor: scheme.onPrimary,
      elevation: 0,
      focusElevation: 0,
      hoverElevation: 0,
      highlightElevation: 0,
      extendedTextStyle: text.labelLarge?.copyWith(color: scheme.onPrimary),
      shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(CozyRadius.sm)),
    ),
    progressIndicatorTheme: ProgressIndicatorThemeData(
      color: t.amber,
      linearMinHeight: 3,
      linearTrackColor: t.line,
    ),
    listTileTheme: ListTileThemeData(
      iconColor: t.ink3,
      textColor: t.ink,
      subtitleTextStyle: text.labelSmall,
    ),
  );
}
