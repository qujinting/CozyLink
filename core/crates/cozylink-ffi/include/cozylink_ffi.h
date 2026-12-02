/*
 * CozyLink C ABI v1
 *
 * 用法（Dart dart:ffi 或任意 C 宿主）：
 *   1. czl_open(config)         -> 句柄；失败返回 NULL，用 czl_last_error 取原因
 *   2. czl_set_event_cb(e, cb)  -> 注册回调（在引擎线程调用）
 *   3. czl_request(e, json)     -> 立刻返回请求 id；结果通过回调返回
 *   4. czl_close(e)             -> 停线程并释放
 *
 * 内存约定：
 *   - 回调收到的 json 由 Rust 分配，**调用方负责 czl_string_free**；
 *     这是为了配合 Dart 的异步回调（NativeCallable.listener）。
 *   - czl_last_error 返回的字符串需要 czl_string_free 释放。
 *   - czl_version 返回静态字符串，**不要**释放。
 *
 * 线程约定：
 *   - czl_request / czl_close 可从任意线程调用，不阻塞。
 *   - 回调在引擎线程上执行；不要在回调里同步调用 czl_request。
 */

#ifndef COZYLINK_FFI_H
#define COZYLINK_FFI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct CzlEngine CzlEngine;

/* 回调：json 为 UTF-8，len 为字节数（不含结尾 NUL），user 为注册时传入的指针 */
typedef void (*CzlEventCallback)(const char *json, size_t len, void *user);

/* 版本串，静态存储，勿释放 */
const char *czl_version(void);

/* config 形如 {"db":"<路径>","device_name":"本机"}；失败返回 NULL */
CzlEngine *czl_open(const char *config_json);

/* 注册事件回调；0 成功，-1 失败 */
int32_t czl_set_event_cb(CzlEngine *engine, CzlEventCallback cb, void *user);

/* 投递请求，返回请求 id（0 表示未受理） */
uint64_t czl_request(CzlEngine *engine, const char *json);

/* 最近一次本线程的错误描述；调用方负责 czl_string_free */
char *czl_last_error(void);

void czl_string_free(char *p);

void czl_close(CzlEngine *engine);

#ifdef __cplusplus
}
#endif

#endif /* COZYLINK_FFI_H */
