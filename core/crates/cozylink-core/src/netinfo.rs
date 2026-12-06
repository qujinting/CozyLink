//! 本机地址探测：诊断页要回答"别人该连我哪个 IP"。
//!
//! 为什么不用 `getifaddrs` / `if-addrs` 这类 crate：
//!   - Windows、Android、Linux 三套系统调用，加一个依赖就多三份 C 绑定；
//!   - 诊断页只需要"这张网卡能不能被同网段的人连上"，不需要全量网卡清单（含虚拟网卡、VPN、回环）。
//!
//! 做法：UDP `connect`（不发包，只让内核选路）到几个常见网关/公网地址，
//! 读 `local_addr` 拿内核实际会用的源地址。**结果可能不止一个**（多网卡各有一条路由），
//! 也可能一个都没有（完全没路由，比如飞行模式）。

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};

/// 探路用的目标。都是"不需要真的可达"的地址：UDP connect 只查路由表。
///
/// 私有段网关放在前面：局域网场景下它们命中的机率最高，返回顺序也更符合直觉。
const PROBES: &[&str] = &[
    "192.168.1.1",
    "192.168.0.1",
    "192.168.31.1",
    "10.0.0.1",
    "172.16.0.1",
    "223.5.5.5",
    "1.1.1.1",
];

const PROBE_PORT: u16 = 53;

/// 本机地址（去重、去掉回环，保持探测顺序）。
///
/// 空表示"当前没有任何可用路由"——界面据此提示网络没连上，而不是显示一堆无用地址。
pub fn local_addrs() -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    for host in PROBES {
        let Ok(target) = host.parse::<Ipv4Addr>() else {
            continue;
        };
        let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) else {
            continue;
        };
        if sock.connect(SocketAddr::from((target, PROBE_PORT))).is_err() {
            continue;
        }
        let Ok(local) = sock.local_addr() else {
            continue;
        };
        let ip = local.ip();
        if ip.is_loopback() || ip.is_unspecified() {
            continue;
        }
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

/// 给日志和界面用的短描述：`192.168.1.5` / `192.168.1.5 等 2 个` / `未知`
pub fn addrs_text(addrs: &[IpAddr]) -> String {
    match addrs {
        [] => "未知".into(),
        [one] => one.to_string(),
        [first, ..] => format!("{first} 等 {} 个", addrs.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_never_panics_and_filters_loopback() {
        // 环境不同结果不同：只验证"不炸、不回环、不重复"
        let addrs = local_addrs();
        assert!(addrs.iter().all(|ip| !ip.is_loopback()));
        let mut dedup = addrs.clone();
        dedup.dedup();
        assert_eq!(addrs, dedup, "不允许重复地址");
    }

    #[test]
    fn text_degrades_gracefully() {
        assert_eq!(addrs_text(&[]), "未知");
        let one: Vec<IpAddr> = vec!["192.168.1.5".parse().unwrap()];
        assert_eq!(addrs_text(&one), "192.168.1.5");
        let two: Vec<IpAddr> = vec![
            "192.168.1.5".parse().unwrap(),
            "10.0.0.7".parse().unwrap(),
        ];
        assert_eq!(addrs_text(&two), "192.168.1.5 等 2 个");
    }
}
