# CozyLink · 小窝互联

局域网内多设备同步与直传工具。不依赖互联网、不依赖服务器，消息与文件端到端加密。

**不是 IM**：不常驻、不推送。打开就对一次账，关掉就断。

## 状态

协议层已跑通：TLS 双重指纹认证、邀请码入群、段级增量同步、同码段合并。25 个测试通过。
文件传输与 Flutter 壳在开发中。

## 结构

| 目录 | 内容 |
|---|---|
| `core/` | Rust 引擎 + 调试 CLI |
| `protos/` | 协议定义 |
| `docs/` | 需求规格、技术选型 |
| `AGENTS.md` | 开发交接：红线约束、现状、已知坑 |

## 快速开始

```bash
cd core
cargo test
cargo run -p cozylink-cli -- demo K7M9-XD4B   # 单进程双端，真实 TCP + TLS
```

需要 Rust 1.75+；`protoc` 由构建依赖自带，无需另装。

## 许可证

Apache-2.0
