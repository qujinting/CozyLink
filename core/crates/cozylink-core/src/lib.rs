//! CozyLink 核心引擎。
//!
//! 定位：一个与 UI 同进程的原生库（cdylib），随应用启停，**不是服务端**。
//! 分层：
//!   - [`space`]  邀请码 → space_id / space_key 的确定性派生
//!   - [`crypto`] 设备身份、事件加解密
//!   - [`event`]  事件构造、规范化编码
//!   - [`store`]  SQLite 持久化与段排序
//!   - [`logging`] 日志装配（安卓进 logcat，桌面进 stderr，另留内存环形缓冲）
//!   - [`netinfo`] 本机地址探测（诊断页）
//!   - [`proto`]  protobuf 生成代码

pub mod app;
pub mod crypto;
pub mod discovery;
pub mod error;
pub mod event;
pub mod framing;
pub mod live;
pub mod logging;
pub mod media;
pub mod netinfo;
pub mod proto;
pub mod space;
pub mod store;
pub mod sync;
pub mod transfer;
pub mod transport;

pub use error::{Error, Result};

/// 协议版本，握手时用于兼容性判断
pub const PROTOCOL_VERSION: &str = "1.0";

/// mDNS 服务类型
pub const MDNS_SERVICE: &str = "_cozylink._tcp.local.";
