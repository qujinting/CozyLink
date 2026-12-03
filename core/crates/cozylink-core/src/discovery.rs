//! mDNS 自动发现：`_cozylink._tcp.local.`。
//!
//! 边界很清楚：
//!   - 广播里**只放 space_id，不放邀请码**。space_id 是 BLAKE3(码) 的前 8 字节，
//!     不可逆推出码；扫到只能说明"这台设备跟你有共同空间"，不代表能解密。
//!   - 广播内容只是**提示**，不是可信数据。真正的身份由 TLS 证书决定：
//!     连接时用 `device_id` pin 证书，对端拿不到私钥就冒充不了。
//!   - 没有任何跨网段能力。mDNS 是链路本地组播，路由器拦了就发现不了，
//!     这时仍可手填 IP。

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use mdns_sd::{Receiver, ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::error::{Error, Result};
use crate::MDNS_SERVICE;

/// TXT 里最多列出多少个空间。
///
/// 一条 TXT 字符串上限 255 字节，`sp` 每个空间占 17 字节（16 hex + 逗号）。
/// 超出的空间不在广播里出现，只影响"能不能自动发现"，不影响能否同步。
pub const MAX_ADVERTISED_SPACES: usize = 8;

/// 自己广播出去的内容
#[derive(Clone, Debug)]
pub struct Announce {
    pub device_id: [u8; 8],
    pub name: String,
    pub platform: String,
    pub port: u16,
    /// 本机持有的空间；超过 [`MAX_ADVERTISED_SPACES`] 时只取前几个
    pub spaces: Vec<[u8; 8]>,
}

/// 发现到的对端
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub device_id: [u8; 8],
    pub name: String,
    pub platform: String,
    /// 候选地址，已排序：可路由 IPv4 → IPv6 → 回环。
    /// 对端可能同时有多个网卡（含虚拟网卡），连不上就换下一个。
    pub addrs: Vec<IpAddr>,
    pub port: u16,
    pub spaces: Vec<[u8; 8]>,
    pub fullname: String,
}

impl Peer {
    /// 首选地址（展示用）
    pub fn addr_str(&self) -> String {
        match self.addrs.first() {
            Some(a) => Self::fmt_addr(*a, self.port),
            None => String::new(),
        }
    }

    pub fn fmt_addr(addr: IpAddr, port: u16) -> String {
        match addr {
            IpAddr::V6(v6) => format!("[{v6}]:{port}"),
            IpAddr::V4(v4) => format!("{v4}:{port}"),
        }
    }

    /// 按候选顺序尝试连接，返回第一个连上的地址
    pub async fn connect_first(
        &self,
        cfg: std::sync::Arc<rustls::ClientConfig>,
    ) -> crate::Result<tokio_rustls::client::TlsStream<tokio::net::TcpStream>> {
        let mut last: Option<crate::Error> = None;
        for addr in &self.addrs {
            match crate::transport::connect(&Self::fmt_addr(*addr, self.port), cfg.clone()).await {
                Ok(s) => return Ok(s),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| crate::Error::Codec("对端没有可用地址".into())))
    }

    pub fn has_space(&self, space_id: &[u8; 8]) -> bool {
        self.spaces.iter().any(|s| s == space_id)
    }

    pub fn id_hex(&self) -> String {
        hex::encode(self.device_id)
    }
}

// ---------------------------------------------------------------- TXT 编解码

/// 广播用的 TXT 键值。
///
/// | key | 含义 |
/// |---|---|
/// | `v`  | 协议版本，不匹配的连接层会拒绝 |
/// | `did`| 设备 id（16 hex），用于 pin 证书 |
/// | `nm` | 展示名 |
/// | `pf` | 平台：win / android / mac / linux |
/// | `sp` | 空格分隔的 space_id（16 hex each） |
pub fn txt_map(a: &Announce) -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert("v".to_string(), crate::PROTOCOL_VERSION.to_string());
    m.insert("did".to_string(), hex::encode(a.device_id));
    m.insert("nm".to_string(), clamp_name(&a.name));
    m.insert("pf".to_string(), a.platform.clone());
    m.insert("sp".to_string(), encode_spaces(&a.spaces));
    m
}

fn encode_spaces(ids: &[[u8; 8]]) -> String {
    ids.iter()
        .take(MAX_ADVERTISED_SPACES)
        .map(hex::encode)
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_spaces(raw: &str) -> Vec<[u8; 8]> {
    raw.split_whitespace()
        .filter_map(|s| {
            let bytes = hex::decode(s).ok()?;
            <[u8; 8]>::try_from(bytes.as_slice()).ok()
        })
        .collect()
}

/// instance 名要能被 DNS 接受：≤63 字节，去掉点与反斜杠
fn clamp_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '.' | '\\' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim();
    let cleaned = if cleaned.is_empty() {
        "CozyLink"
    } else {
        cleaned
    };
    // 按字节截断（DNS 标签上限 63 字节，中文一个字 3 字节），且不能切断字符
    let mut out = String::new();
    for c in cleaned.chars() {
        if out.len() + c.len_utf8() > 40 {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        "CozyLink".to_string()
    } else {
        out
    }
}

/// 实例名带上 device_id 后缀，避免两台同名设备互相覆盖
fn instance_name(a: &Announce) -> String {
    format!("{}-{}", clamp_name(&a.name), hex::encode(&a.device_id[..3]))
}

// ---------------------------------------------------------------- 发现

#[derive(Debug, Clone)]
pub enum DiscoveryEvent {
    /// 新增或刷新了一个对端
    PeerUp(Peer),
    /// 对端下线（mDNS 主动注销或 TTL 过期）
    PeerDown([u8; 8]),
    /// 与本机无关的事件（自身广播、无关键值等），已过滤掉内容
    Ignored,
}

pub struct Discovery {
    daemon: ServiceDaemon,
    rx: Receiver<ServiceEvent>,
    announce: Announce,
    fullname: String,
    registered: bool,
    peers: HashMap<[u8; 8], Peer>,
    by_fullname: HashMap<String, [u8; 8]>,
}

impl Discovery {
    /// 注册自身并开始浏览。一个 daemon 同时干两件事，不用起两个。
    pub fn start(announce: Announce) -> Result<Self> {
        let id = announce.device_id;
        Self::spawn(Some(announce), id)
    }

    /// 只浏览不广播：用于"我只想找对端连过去"的一方。
    ///
    /// 不广播是有意的——一个不监听端口的进程不该出现在别人的候选列表里。
    pub fn browse_only(local_id: [u8; 8]) -> Result<Self> {
        Self::spawn(None, local_id)
    }

    fn spawn(maybe: Option<Announce>, local_id: [u8; 8]) -> Result<Self> {
        let daemon =
            ServiceDaemon::new().map_err(|e| Error::Discovery(format!("mDNS 启动失败：{e}")))?;

        let (announce, fullname, registered) = match maybe {
            Some(a) => {
                let props = txt_map(&a);
                let host = format!("cozylink-{}.local.", hex::encode(a.device_id));
                let svc = ServiceInfo::new(
                    MDNS_SERVICE,
                    &instance_name(&a),
                    &host,
                    "", // 地址交给 enable_addr_auto 探测，避免在多网卡机器上写死
                    a.port,
                    props,
                )
                .map_err(|e| Error::Discovery(format!("构造广播失败：{e}")))?
                .enable_addr_auto();

                let fullname = svc.get_fullname().to_string();
                daemon
                    .register(svc)
                    .map_err(|e| Error::Discovery(format!("注册服务失败：{e}")))?;
                (a, fullname, true)
            }
            None => (
                Announce {
                    device_id: local_id,
                    name: String::new(),
                    platform: String::new(),
                    port: 0,
                    spaces: Vec::new(),
                },
                String::new(),
                false,
            ),
        };

        let rx = daemon
            .browse(MDNS_SERVICE)
            .map_err(|e| Error::Discovery(format!("浏览服务失败：{e}")))?;

        if registered {
            log::info!(
                "mDNS 已广播 {}:{}（空间 {} 个）",
                fullname,
                announce.port,
                announce.spaces.len()
            );
        } else {
            log::info!("mDNS 只浏览不广播（device {}）", hex::encode(local_id));
        }

        Ok(Self {
            daemon,
            rx,
            announce,
            fullname,
            registered,
            peers: HashMap::new(),
            by_fullname: HashMap::new(),
        })
    }

    pub fn announce(&self) -> &Announce {
        &self.announce
    }

    pub fn local_id(&self) -> [u8; 8] {
        self.announce.device_id
    }

    /// 已知对端（快照，按 device_id 排序保证输出稳定）
    pub fn peers(&self) -> Vec<Peer> {
        let mut v: Vec<Peer> = self.peers.values().cloned().collect();
        v.sort_by_key(|p| p.device_id);
        v
    }

    pub fn peers_for_space(&self, space_id: &[u8; 8]) -> Vec<Peer> {
        self.peers()
            .into_iter()
            .filter(|p| p.has_space(space_id))
            .collect()
    }

    /// 等下一个事件；`None` 表示浏览通道已关闭
    pub async fn next_event(&mut self) -> Option<DiscoveryEvent> {
        loop {
            let ev = self.rx.recv_async().await.ok()?;
            if let Some(out) = self.apply(ev) {
                if !matches!(out, DiscoveryEvent::Ignored) {
                    return Some(out);
                }
            }
        }
    }

    fn apply(&mut self, ev: ServiceEvent) -> Option<DiscoveryEvent> {
        match ev {
            ServiceEvent::ServiceResolved(info) => {
                let did = hex::decode(info.get_property_val_str("did")?).ok()?;
                let device_id = <[u8; 8]>::try_from(did.as_slice()).ok()?;

                // 自己的广播：注册后自己也会收到，直接跳过
                if device_id == self.announce.device_id {
                    return Some(DiscoveryEvent::Ignored);
                }

                let addrs = collect_addrs(&info);
                if addrs.is_empty() {
                    return Some(DiscoveryEvent::Ignored);
                }
                let peer = Peer {
                    device_id,
                    name: info
                        .get_property_val_str("nm")
                        .unwrap_or("未知设备")
                        .to_string(),
                    platform: info.get_property_val_str("pf").unwrap_or("?").to_string(),
                    addrs,
                    port: info.get_port(),
                    spaces: parse_spaces(info.get_property_val_str("sp").unwrap_or("")),
                    fullname: info.get_fullname().to_string(),
                };

                self.by_fullname.insert(peer.fullname.clone(), device_id);
                let changed = self.peers.get(&device_id) != Some(&peer);
                self.peers.insert(device_id, peer.clone());

                // 地址没变就不重复上报，避免 UI 被刷
                if changed {
                    Some(DiscoveryEvent::PeerUp(peer))
                } else {
                    Some(DiscoveryEvent::Ignored)
                }
            }
            ServiceEvent::ServiceRemoved(_ty, fullname) => {
                let did = self.by_fullname.remove(&fullname)?;
                self.peers.remove(&did)?;
                Some(DiscoveryEvent::PeerDown(did))
            }
            _ => Some(DiscoveryEvent::Ignored),
        }
    }

    /// 等到一个持有指定空间的对端。超时返回 `None`。
    pub async fn wait_for_peer(&mut self, space_id: &[u8; 8], timeout: Duration) -> Option<Peer> {
        if let Some(p) = self.peers_for_space(space_id).into_iter().next() {
            return Some(p);
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            match tokio::time::timeout(left, self.next_event()).await {
                Ok(Some(DiscoveryEvent::PeerUp(p))) if p.has_space(space_id) => return Some(p),
                Ok(Some(_)) => continue,
                Ok(None) => return None,
                Err(_) => return None,
            }
        }
    }

    /// 浏览一段时间，返回期间看到的所有对端
    pub async fn collect(&mut self, dur: Duration) -> Vec<Peer> {
        let deadline = tokio::time::Instant::now() + dur;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            if tokio::time::timeout(left, self.next_event()).await.is_err() {
                break;
            }
        }
        self.peers()
    }

    pub fn shutdown(&self) {
        let _ = self.daemon.stop_browse(MDNS_SERVICE);
        if self.registered {
            let _ = self.daemon.unregister(&self.fullname);
        }
        let _ = self.daemon.shutdown();
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        // 应用退出时进程本来就没了，这里只是让对象生命周期结束时不留后台线程
        self.shutdown();
    }
}

/// 候选地址排序：可路由 IPv4 → IPv6 → 回环。
///
/// 回环放最后是因为跨设备连接时它必然失败；但同机调试时它又能用，所以不能直接丢。
/// mdns-sd 每次解析拿到的记录集可能不同（A/AAAA 分两次到），因此必须保留全部候选。
fn collect_addrs(info: &mdns_sd::ResolvedService) -> Vec<IpAddr> {
    let mut all: Vec<IpAddr> = info
        .get_addresses()
        .iter()
        .map(|s| s.to_ip_addr())
        .collect();
    all.sort();
    all.dedup();

    let mut out: Vec<IpAddr> = Vec::with_capacity(all.len());
    out.extend(all.iter().filter(|ip| ip.is_ipv4() && !ip.is_loopback()));
    out.extend(all.iter().filter(|ip| ip.is_ipv6() && !ip.is_loopback()));
    out.extend(all.iter().filter(|ip| ip.is_loopback()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announce(spaces: Vec<[u8; 8]>) -> Announce {
        Announce {
            device_id: [0xAB; 8],
            name: "书房的电脑".into(),
            platform: "win".into(),
            port: 47420,
            spaces,
        }
    }

    #[test]
    fn txt_roundtrip() {
        let spaces = vec![[1u8; 8], [2u8; 8]];
        let a = announce(spaces.clone());
        let m = txt_map(&a);

        assert_eq!(m.get("did").unwrap(), "abababababababab");
        assert_eq!(m.get("nm").unwrap(), "书房的电脑");
        assert_eq!(m.get("pf").unwrap(), "win");
        assert_eq!(parse_spaces(m.get("sp").unwrap()), spaces);
    }

    #[test]
    fn spaces_are_capped() {
        let spaces: Vec<[u8; 8]> = (0..20u8).map(|i| [i; 8]).collect();
        let m = txt_map(&announce(spaces.clone()));
        let got = parse_spaces(m.get("sp").unwrap());
        assert_eq!(got.len(), MAX_ADVERTISED_SPACES, "TXT 有 255 字节上限");
        assert_eq!(got[0], spaces[0]);
    }

    #[test]
    fn bad_txt_is_skipped_not_fatal() {
        assert!(parse_spaces("").is_empty());
        assert!(parse_spaces("zzzz").is_empty());
        assert!(parse_spaces("0011223344556677 坏数据 8899aabbccddeeff").len() == 2);
    }

    #[test]
    fn instance_name_sanitized() {
        let mut a = announce(vec![]);
        a.name = "a.b\\c".into();
        assert_eq!(instance_name(&a), "a_b_c-ababab");

        a.name = "   ".into();
        assert_eq!(instance_name(&a), "CozyLink-ababab");

        a.name = "超长的设备名字".repeat(20);
        assert!(instance_name(&a).len() <= 63, "DNS 实例名不得超过 63 字节");
    }

    #[test]
    fn peer_space_matching() {
        let p = Peer {
            device_id: [1; 8],
            name: "手机".into(),
            platform: "android".into(),
            addrs: vec!["192.168.1.5".parse().unwrap()],
            port: 47420,
            spaces: vec![[7; 8]],
            fullname: "x".into(),
        };
        assert!(p.has_space(&[7; 8]));
        assert!(!p.has_space(&[8; 8]));
        assert_eq!(p.addr_str(), "192.168.1.5:47420");
    }
}
