/// 后台保活（仅 Android）。
///
/// 为什么要它：切到后台后系统随时可能回收进程，正在跑的传输会直接断。
/// 前台服务 + 常驻通知能让进程活下去，但**只在有活干的时候**开：
/// 应用回到前台就关掉，不让它变成常驻后台的守护进程。
///
/// 非 Android 平台全部是空实现，调用方不必判断平台。
library;

import 'dart:io';

import 'package:flutter/services.dart';

class KeepAlive {
  static const MethodChannel _ch = MethodChannel('cozylink/keepalive');

  static bool get supported => Platform.isAndroid;

  /// 启动前台服务（幂等，重复调用不会叠加通知）
  static Future<void> start(String text) async {
    if (!supported) return;
    try {
      await _ch.invokeMethod('start', {'text': text});
    } on PlatformException {
      // 没有通知权限等情况下失败：不致命，只是可能被系统回收
    } on MissingPluginException {
      // 桌面端没有这个通道
    }
  }

  static Future<void> stop() async {
    if (!supported) return;
    try {
      await _ch.invokeMethod('stop');
    } on PlatformException {
      // ignore
    } on MissingPluginException {
      // ignore
    }
  }

  /// mDNS 组播锁：Android 默认丢弃组播包，不拿锁就发现不了对端
  static Future<void> multicast(bool on) async {
    if (!supported) return;
    try {
      await _ch.invokeMethod(on ? 'multicastOn' : 'multicastOff');
    } on PlatformException {
      // ignore
    } on MissingPluginException {
      // ignore
    }
  }
}
