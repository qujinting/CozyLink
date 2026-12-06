//! 日志装配：安卓写 logcat，桌面写 stderr。
//!
//! 为什么不用 `android_logger` / `env_logger`：
//!   - 安卓只用得上 liblog 的一个函数（`__android_log_write`），NDK 自带；
//!   - 桌面只是"打几行字"，不值得为它多拉一个 crate。
//!   两边共用一个 `log::Log` 实现，业务代码只写 `log::info!` 这类宏。
//!
//! 另外始终留一份最近 [`RING_CAP`] 条在内存环形缓冲里：诊断页据此在应用内看日志，
//! 安卓用户不用接 adb。**只在内存**，不落盘、不上报。
//!
//! **安全底线（写日志前先想一眼）**：
//!   - 永不打印邀请码、`space_key`、消息正文。码即密钥，进 logcat 等于泄露。
//!   - 设备/空间一律打 8 位 hex 前缀：够定位，不够复原。
//!   - 文件路径可以打（诊断需要），但不打文件内容。

use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use log::{Level, LevelFilter, Log, Metadata, Record};

/// logcat 里的统一 tag：`adb logcat -s CozyLink` 一网打尽
#[cfg(target_os = "android")]
const TAG: &str = "CozyLink";

static INSTALLED: OnceLock<LevelFilter> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

/// 环里最多留多少条。诊断页一次最多展示这么多，够看清"最后发生了什么"。
const RING_CAP: usize = 300;
/// 单条留多少字节。日志是给人看的，不是给机器解析的，截断比爆内存好。
const LINE_CAP: usize = 600;

/// 环形缓冲里的一行。`seq` 单调递增，UI 靠它做增量拉取。
#[derive(Clone, Debug)]
pub struct Line {
    pub seq: u64,
    pub ms: u128,
    pub level: Level,
    pub target: String,
    pub msg: String,
}

impl Line {
    /// `E` / `W` / `I` / `D` / `T`，与桌面 stderr 的单字母对齐
    pub fn tag(&self) -> &'static str {
        match self.level {
            Level::Error => "E",
            Level::Warn => "W",
            Level::Info => "I",
            Level::Debug => "D",
            Level::Trace => "T",
        }
    }
}

struct Ring {
    seq: u64,
    items: std::collections::VecDeque<Line>,
}

static RING: OnceLock<Mutex<Ring>> = OnceLock::new();

fn ring() -> &'static Mutex<Ring> {
    RING.get_or_init(|| {
        Mutex::new(Ring {
            seq: 0,
            items: std::collections::VecDeque::with_capacity(RING_CAP),
        })
    })
}

/// 记一行到环形缓冲。诊断页的数据源，**不落盘**（FR-8.4 零遥测）。
fn keep(level: Level, target: &str, msg: &str) {
    let mut r = match ring().lock() {
        Ok(g) => g,
        // 环形缓冲是可丢的：真中毒了也不能因为日志让业务线程 panic
        Err(e) => e.into_inner(),
    };
    r.seq += 1;
    let seq_now = r.seq;
    let mut msg = msg.to_string();
    if msg.len() > LINE_CAP {
        // 按字符边界裁，避免切出半个 UTF-8
        let cut = msg.char_indices().take_while(|(i, _)| *i <= LINE_CAP).last();
        msg.truncate(cut.map(|(i, c)| i + c.len_utf8()).unwrap_or(0));
        msg.push('…');
    }
    r.items.push_back(Line {
        seq: seq_now,
        ms: START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0),
        level,
        target: target.to_string(),
        msg,
    });
    while r.items.len() > RING_CAP {
        r.items.pop_front();
    }
}

/// 最近 `limit` 条（时间升序）。`limit` 为 0 或超过容量时给全部。
pub fn recent(limit: usize) -> Vec<Line> {
    let r = match ring().lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    let n = if limit == 0 || limit >= r.items.len() {
        r.items.len()
    } else {
        limit
    };
    r.items.iter().skip(r.items.len() - n).cloned().collect()
}

/// `seq` 之后的新行，给"边看边刷"的界面用。
pub fn since(seq: u64) -> Vec<Line> {
    let r = match ring().lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    r.items.iter().filter(|l| l.seq > seq).cloned().collect()
}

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

    keep(level, target, msg);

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
    keep(level, target, msg);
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

    #[test]
    fn ring_keeps_newest_and_trims() {
        // 环形缓冲是全局的，测试里只验"最近这么多条"的自洽性，不假设起点为空
        for i in 0..(RING_CAP + 40) {
            keep(Level::Info, "test::ring", &format!("行 {i}"));
        }
        let all = recent(0);
        assert_eq!(all.len(), RING_CAP, "超出容量应当从前淘汰");
        assert_eq!(all.last().unwrap().msg, format!("行 {}", RING_CAP + 39));
        // seq 单调递增
        assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
    }

    #[test]
    fn since_returns_only_newer_lines() {
        keep(Level::Warn, "test::since", "甲");
        let tail = recent(1);
        let mark = tail[0].seq;
        keep(Level::Warn, "test::since", "乙");
        let fresh = since(mark);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].msg, "乙");
        assert_eq!(fresh[0].tag(), "W");
    }

    #[test]
    fn long_lines_are_truncated_on_char_boundary() {
        // 中文占 3 字节，截断必须落在字符边界上，否则是乱码
        keep(Level::Info, "test::long", &"测".repeat(LINE_CAP));
        let last = recent(1).pop().unwrap();
        assert!(last.msg.ends_with('…'));
        assert!(last.msg.len() <= LINE_CAP + 8, "留下的是 {} 字节", last.msg.len());
    }
}
