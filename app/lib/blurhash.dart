/// blurhash 解码（纯 Dart，约 80 行）。
///
/// 为什么不引三方包：只在"图片缩略图还没拉到时"占位用一次，
/// 为它多一个依赖、多一处版本风险不划算。算法是公开且固定的：
/// https://github.com/woltapp/blurhash
///
/// 输出是 `width × height` 的 RGBA 字节，交给 `ui.decodeImageFromPixels` 用。
library;

import 'dart:math' as math;
import 'dart:typed_data';

class BlurHash {
  const BlurHash._();

  static const _alphabet =
      '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz'
      r'#$%*+,-.:;=?@[]^_{|}~';

  static int _decode83(String s) {
    var value = 0;
    for (var i = 0; i < s.length; i++) {
      final idx = _alphabet.indexOf(s[i]);
      if (idx < 0) throw FormatException('非法 blurhash 字符：${s[i]}');
      value = value * 83 + idx;
    }
    return value;
  }

  static double _srgbToLinear(int v) {
    final x = v / 255.0;
    return x <= 0.04045 ? x / 12.92 : math.pow((x + 0.055) / 1.055, 2.4).toDouble();
  }

  static int _linearToSrgb(double v) {
    final x = v.clamp(0.0, 1.0);
    final s =
        x <= 0.0031308 ? x * 12.92 : 1.055 * math.pow(x, 1 / 2.4) - 0.055;
    return (s * 255).round().clamp(0, 255);
  }

  /// 有符号平方：blurhash 用 ±1 内的值量化 AC 分量
  static double _signPow(double v, double exp) {
    return (v < 0 ? -1 : 1) * math.pow(v.abs(), exp).toDouble();
  }

  static List<double> _decodeDc(int value) => [
        _srgbToLinear((value >> 16) & 255),
        _srgbToLinear((value >> 8) & 255),
        _srgbToLinear(value & 255),
      ];

  static List<double> _decodeAc(int value, double maxValue) {
    final quantR = value ~/ (19 * 19);
    final quantG = (value ~/ 19) % 19;
    final quantB = value % 19;
    return [
      _signPow((quantR - 9) / 9.0, 2) * maxValue,
      _signPow((quantG - 9) / 9.0, 2) * maxValue,
      _signPow((quantB - 9) / 9.0, 2) * maxValue,
    ];
  }

  /// 解成 RGBA。hash 不合法时抛 [FormatException]，调用方自己兜底放开。
  static Uint8List decode(
    String hash, {
    int width = 32,
    int height = 24,
    double punch = 1.0,
  }) {
    if (hash.length < 6) {
      throw FormatException('blurhash 太短：${hash.length}');
    }

    final sizeFlag = _decode83(hash.substring(0, 1));
    final numY = sizeFlag ~/ 9 + 1;
    final numX = sizeFlag % 9 + 1;

    final quantisedMax = _decode83(hash.substring(1, 2));
    final maxValue = (quantisedMax + 1) / 166.0 * punch;

    // 需要的长度：DC 4 字符 + 每个 AC 2 字符
    final need = 4 + (numX * numY - 1) * 2;
    if (hash.length < need) {
      throw FormatException('blurhash 长度不足：需 $need，实为 ${hash.length}');
    }

    final colors = <List<double>>[];
    colors.add(_decodeDc(_decode83(hash.substring(2, 6))));
    for (var i = 1; i < numX * numY; i++) {
      colors.add(_decodeAc(
        _decode83(hash.substring(4 + i * 2, 6 + i * 2)),
        maxValue,
      ));
    }

    final out = Uint8List(width * height * 4);
    for (var y = 0; y < height; y++) {
      for (var x = 0; x < width; x++) {
        var r = 0.0, g = 0.0, b = 0.0;
        for (var j = 0; j < numY; j++) {
          for (var i = 0; i < numX; i++) {
            final basis = math.cos(math.pi * x * i / width) *
                math.cos(math.pi * y * j / height);
            final c = colors[i + j * numX];
            r += c[0] * basis;
            g += c[1] * basis;
            b += c[2] * basis;
          }
        }
        final o = 4 * (x + y * width);
        out[o] = _linearToSrgb(r);
        out[o + 1] = _linearToSrgb(g);
        out[o + 2] = _linearToSrgb(b);
        out[o + 3] = 255;
      }
    }
    return out;
  }
}
