import 'package:cozylink/native.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('按平台给出动态库名', () {
    final name = libraryName();
    expect(name.isNotEmpty, true);
    // 桌面与安卓的命名约定不同，这里只钉住"必须带平台前缀/后缀"
    expect(name.contains('cozylink_ffi'), true);
  });
}
