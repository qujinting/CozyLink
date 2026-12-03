//! 日志装配：安卓写 logcat，桌面写 stderr。
//!
//! 为什么不用 `android_logger` / `env_logger`：
//!   - 安卓只用得上 liblog 的一个函数（`__android_log_write`），NDK 自带；
//!   - 桌面只是"打几行字"，不值得为它多拉一个 crate。
//!   两边共用一个 `log::Log` 实现，业务代码只写 `log::info!` 这类宏。
//!
//! **安全底线（写日志前先想一眼）**：
//!   - 永不打印邀请码、`space_key`、消息正文。码即密钥，进 logcat 等于泄露。
//!   - 设备/空间一律打 8 位 hex 前缀：够定位，不够复原。
//!   - 文件路径可以打（诊断需要），但不打文件内容。

use std::sync::OnceLock;
use std::time::Instant;

use log::{Level, LevelFilter, Log, Metadata, Record};

/// logcat 里的统一 tag：`adb logcat -s CozyLink` 一网打尽
#[cfg(target_os = "android")]
const TAG: &str = "CozyLink";

static INSTALLED: OnceLock<LevelFilter> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

/// 第三方模块的单独上限。
///
/// mDNS 的 debug 一秒几十条（每收到一个包都打），`adb logcat -s CozyLink` 一开
/// 全是它，我们自己的日志反而被埋掉。rustls 的握手细节同理。
const QUIET: &[(&str, LevelFilter)] = &[
    ("mdns_sd", LevelFilter::Warn),
    ("rustls", LevelFilter::Warn),
    ("tokio_rustls", LevelFilter::Warn),
    ("hyper", LevelFilter::Warn),
];

/// 某个 target 实际允许打到什么级别
fn cap_for(target: &str) -> LevelFilter {
    QUIET
        .iter()
        .find(|(name, _)| target == *name || target.starts_with(&format!("{name}::")))
        .map(|(_, cap)| *cap)
        .unwrap_or(LevelFilter::Trace)
}

struct Sink;

impl Log for Sink {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= cap_for(metadata.target()) && metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let msg = format!("{}", record.args());
        emit(record.level(), record.target(), &msg);
    }

    fn flush(&self) {}
}

/// 装一次日志。重复调用只返回第一次的级别，不会重复注册。
pub fn init(level: LevelFilter) -> LevelFilter {
    if let Some(prev) = INSTALLED.get() {
        return *prev;
    }
    let _ = START.set(Instant::now());
    // 已经有人注册过（比如宿主也装了 logger）就退回用它的，不报错
    let _ = log::set_logger(&Sink);
    log::set_max_level(level);
    let _ = INSTALLED.set(level);
    level
}

/// 从 `CZL_LOG` 读级别；没设置就完全关掉。
///
/// CLI 默认走这个：命令行自己的输出才是给用户看的，引擎日志得用户主动要。
pub fn init_from_env() -> LevelFilter {
    let raw = std::env::var("CZL_LOG").unwrap_or_default();
    if raw.trim().is_empty() {
        return init(LevelFilter::Off);
    }
    init(parse_level(&raw))
}

/// 解析级别字符串，认不出来就当 info（宁可多打，不要让人以为日志坏了）
pub fn parse_level(s: &str) -> LevelFilter {
    match s.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => LevelFilter::Off,
        "error" => LevelFilter::Error,
        "warn" | "warning" => LevelFilter::Warn,
        "debug" => LevelFilter::Debug,
        "trace" => LevelFilter::Trace,
        _ => LevelFilter::Info,
    }
}

/// 默认级别：开发期要能查到问题，发布期别把 logcat 刷爆
pub fn default_level(debug_build: bool) -> LevelFilter {
    if debug_build {
        LevelFilter::Debug
    } else {
        LevelFilter::Info
    }
}

#[cfg(target_os = "android")]
fn emit(level: Level, target: &str, msg: &str) {
    use std::ffi::CString;

    // 与 <android/log.h> 的 android_LogPriority 对齐
    let prio: i32 = match level {
        Level::Error => 6,
        Level::Warn => 5,
        Level::Info => 4,
        Level::Debug => 3,
        Level::Trace => 2,
    };

    // logcat 的长度限制在 C 层，超长会被截断，这里先自己截一刀免得出现半行
    let mut line = format!("{target}: {msg}");
    if line.len() > 3000 {
        line.truncate(3000);
        line.push('…');
    }
    // CString 不能有内嵌 NUL
    let line = line.replace('\0', "");

    let (Ok(tag), Ok(text)) = (CString::new(TAG), CString::new(line)) else {
        return;
    };
    unsafe {
        __android_log_write(prio, tag.as_ptr(), text.as_ptr());
    }
}

#[cfg(target_os = "android")]
#[link(name = "log")]
extern "C" {
    fn __android_log_write(
        prio: i32,
        tag: *const std::os::raw::c_char,
        text: *const std::os::raw::c_char,
    ) -> i32;
}

/// 桌面/其它平台：stderr。带相对启动时间的毫秒数，方便对时序。
#[cfg(not(target_os = "android"))]
fn emit(level: Level, target: &str, msg: &str) {
    let ms = START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0);
    let tag = match level {
        Level::Error => "E",
        Level::Warn => "W",
        Level::Info => "I",
        Level::Debug => "D",
        Level::Trace => "T",
    };
    eprintln!("[{ms:>7}ms] {tag} {target}: {msg}");
}

/// 把 panic 也变成日志。
///
/// 安卓上 panic 现在完全无声（stderr 不进 logcat），出问题只能靠猜；
/// 装了 hook 至少能看到"在哪个文件哪一行炸的"。
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "未知位置".into());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "（无信息）".into());
        emit(Level::Error, "panic", &format!("{loc} — {payload}"));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_parsing_falls_back_to_info() {
        assert_eq!(parse_level("debug"), LevelFilter::Debug);
        assert_eq!(parse_level(" OFF "), LevelFilter::Off);
        assert_eq!(parse_level("warning"), LevelFilter::Warn);
        assert_eq!(parse_level("胡说"), LevelFilter::Info);
    }

    #[test]
    fn init_is_idempotent() {
        let first = init(LevelFilter::Info);
        let second = init(LevelFilter::Trace);
        assert_eq!(first, second, "第二次调用不能把级别改掉");
    }

    #[test]
    fn noisy_modules_are_capped() {
        assert_eq!(cap_for("mdns_sd::service_daemon"), LevelFilter::Warn);
        assert_eq!(cap_for("mdns_sd"), LevelFilter::Warn);
        assert_eq!(cap_for("cozylink_core::sync"), LevelFilter::Trace);
        // 名字相近的不能被误伤
        assert_eq!(cap_for("mdns_sd_extra"), LevelFilter::Trace);
    }
}
