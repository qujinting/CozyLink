import 'package:material_ui/material_ui.dart';

import 'controller.dart';
import 'screens/home_screen.dart';
import 'theme.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const CozyLinkApp());
}

class CozyLinkApp extends StatefulWidget {
  const CozyLinkApp({super.key});

  @override
  State<CozyLinkApp> createState() => _CozyLinkAppState();
}

class _CozyLinkAppState extends State<CozyLinkApp> {
  final AppState _state = AppState();

  @override
  void initState() {
    super.initState();
    _state.init();
    WidgetsBinding.instance.addObserver(_Lifecycle(_state));
  }

  @override
  void dispose() {
    _state.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: '小窝互联',
      debugShowCheckedModeBanner: false,
      theme: cozyLight(),
      darkTheme: cozyDark(),
      home: ListenableBuilder(
        listenable: _state,
        builder: (context, _) => HomeScreen(state: _state),
      ),
    );
  }
}

/// 前后台切换：进后台才开保活，回前台立刻关
class _Lifecycle extends WidgetsBindingObserver {
  _Lifecycle(this.state);

  final AppState state;

  @override
  void didChangeAppLifecycleState(AppLifecycleState s) {
    switch (s) {
      case AppLifecycleState.paused:
      case AppLifecycleState.detached:
        state.onBackground();
      case AppLifecycleState.resumed:
        state.onForeground();
      case AppLifecycleState.inactive:
      case AppLifecycleState.hidden:
        break;
    }
  }
}
