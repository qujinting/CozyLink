//! 长连接实时阶段：一次同步之后继续待在同一条连接上，新事件立即推送。
//!
//! 与 [`crate::sync`] 的分工：
//!   - `sync` 负责"补齐历史"，严格回合制；
//!   - `live` 负责"补齐之后的新消息"，双向随时发，不排队等对方。
//!
//! 并发模型：读、写各一个任务，主循环只做 select。
//! 为什么读也要单独一个任务：`select!` 会取消未完成的分支，而帧是"4 字节长度 + 负载"，
//! 读到一半被取消就会永久错位。把读放进独立任务，主循环只等 mpsc，取消才安全。
//!
//! 心跳：每 `heartbeat` 发一次 `Ping`，`idle_timeout` 内一帧都没收到就判定对端已死。
//! 没有这个，"对方拔网线"会表现为永远安静地挂着。

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::error::{Error, Result};
use crate::framing::{read_frame, write_frame};
use crate::proto::v1 as pb;
use crate::proto::v1::frame::Body;
use crate::store::now_ms;
use crate::sync::{apply_event, frame, Ctx};

/// 发送队列长度：满了就阻塞推送，避免无限积压内存
const OUT_QUEUE: usize = 256;

#[derive(Debug, Clone, Copy)]
pub struct LiveOptions {
    /// 心跳间隔
    pub heartbeat: Duration,
    /// 收不到任何帧的容忍时间（应显著大于心跳）
    pub idle_timeout: Duration,
}

impl Default for LiveOptions {
    fn default() -> Self {
        Self {
            heartbeat: Duration::from_secs(20),
            idle_timeout: Duration::from_secs(75),
        }
    }
}

/// 本地向会话投递的指令
#[derive(Debug)]
pub enum LiveCommand {
    /// 已经把事件写进本地库，要求推给对端
    Event(Box<pb::Event>),
    /// 主动结束实时阶段（应用准备退出）
    Shutdown,
}

/// 交给 UI 层的手柄：本地写完事件后 `push` 一下即可
pub struct LiveHandle {
    tx: mpsc::UnboundedSender<LiveCommand>,
}

impl LiveHandle {
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<LiveCommand>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx }, rx)
    }

    /// 事件必须**先落本地库**再推：对端会回推同一事件，幂等靠 `event.id` 去重
    pub fn push(&self, ev: pb::Event) -> bool {
        self.tx.send(LiveCommand::Event(Box::new(ev))).is_ok()
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(LiveCommand::Shutdown);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// 对端关闭了连接
    PeerClosed,
    /// 本端调用 `LiveHandle::shutdown`
    LocalShutdown,
    /// 超时没有任何帧
    IdleTimeout,
}

#[derive(Debug, Default, Clone)]
pub struct LiveStats {
    pub pushed: usize,
    pub pulled: usize,
    pub pings: usize,
}

impl LiveStats {
    pub fn summary(&self) -> String {
        format!(
            "实时阶段：推送 {} 条，收到 {} 条，心跳 {} 次",
            self.pushed, self.pulled, self.pings
        )
    }
}

enum InEvent {
    Frame(pb::Frame),
    Closed,
    Failed(String),
}

/// 进入实时阶段。调用前应已完成一次 [`crate::sync::drive_session`] / [`crate::sync::serve_session`]。
///
/// `notify` 收到的是**刚落库的对端事件**，供 UI 直接展示；不需要就传 `None`。
pub async fn run<S>(
    stream: S,
    ctx: &mut Ctx<'_>,
    commands: mpsc::UnboundedReceiver<LiveCommand>,
    opts: LiveOptions,
    notify: Option<mpsc::UnboundedSender<pb::Event>>,
) -> Result<(LiveStats, EndReason)>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(stream);

    // 写任务：所有出站帧都从这里走，保证一帧不被另一帧插断
    let (out_tx, mut out_rx) = mpsc::channel::<pb::Frame>(OUT_QUEUE);
    let writer = tokio::spawn(async move {
        while let Some(f) = out_rx.recv().await {
            write_frame(&mut wr, &f).await?;
        }
        use tokio::io::AsyncWriteExt;
        let _ = wr.shutdown().await;
        Ok::<(), Error>(())
    });

    // 读任务：独占读半边，主循环只等 mpsc（见模块注释）
    let (in_tx, mut in_rx) = mpsc::channel::<InEvent>(OUT_QUEUE);
    let reader = tokio::spawn(async move {
        loop {
            match read_frame(&mut rd).await {
                Ok(Some(f)) => {
                    if in_tx.send(InEvent::Frame(f)).await.is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = in_tx.send(InEvent::Closed).await;
                    break;
                }
                // 对端直接消失（RST/10054）算正常下线，不当协议错误
                Err(Error::Io(_)) => {
                    let _ = in_tx.send(InEvent::Closed).await;
                    break;
                }
                Err(e) => {
                    let _ = in_tx.send(InEvent::Failed(e.to_string())).await;
                    break;
                }
            }
        }
    });

    let mut stats = LiveStats::default();
    let mut commands = commands;
    let mut ticker = tokio::time::interval(opts.heartbeat);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await; // 第一次立即到期，先吃掉

    let mut last_rx = tokio::time::Instant::now();
    let mut pending_error: Option<Error> = None;
    let reason;

    loop {
        tokio::select! {
            biased;

            cmd = commands.recv() => match cmd {
                Some(LiveCommand::Event(ev)) => {
                    let space_id = ev.space_id.clone();
                    let f = frame(Body::Events(pb::Events {
                        space_id,
                        events: vec![*ev],
                        has_more: false,
                    }));
                    if out_tx.send(f).await.is_err() {
                        reason = EndReason::PeerClosed;
                        break;
                    }
                    stats.pushed += 1;
                }
                Some(LiveCommand::Shutdown) | None => {
                    reason = EndReason::LocalShutdown;
                    break;
                }
            },

            incoming = in_rx.recv() => match incoming {
                Some(InEvent::Frame(f)) => {
                    last_rx = tokio::time::Instant::now();
                    match handle(ctx, f, &out_tx, notify.as_ref()).await {
                        Ok(Outcome::Applied) => stats.pulled += 1,
                        Ok(Outcome::Pong | Outcome::Ignore) => {}
                        Err(e) => {
                            pending_error = Some(e);
                            reason = EndReason::LocalShutdown;
                            break;
                        }
                    }
                }
                Some(InEvent::Closed) | None => {
                    reason = EndReason::PeerClosed;
                    break;
                }
                Some(InEvent::Failed(msg)) => {
                    pending_error = Some(Error::Codec(format!("读取失败：{msg}")));
                    reason = EndReason::PeerClosed;
                    break;
                }
            },

            _ = ticker.tick() => {
                if last_rx.elapsed() > opts.idle_timeout {
                    reason = EndReason::IdleTimeout;
                    break;
                }
                stats.pings += 1;
                let f = frame(Body::Ping(pb::Ping { ts_ms: now_ms() }));
                if out_tx.send(f).await.is_err() {
                    reason = EndReason::PeerClosed;
                    break;
                }
            }
        }
    }

    // 收尾：先关写端，再让两个任务退出。abort 是必要的——
    // 对端异常时读写任务可能还阻塞在 socket 上。
    drop(out_tx);
    writer.abort();
    reader.abort();

    if let Some(e) = pending_error {
        return Err(e);
    }
    Ok((stats, reason))
}

enum Outcome {
    Applied,
    Pong,
    Ignore,
}

async fn handle(
    ctx: &mut Ctx<'_>,
    f: pb::Frame,
    out: &mpsc::Sender<pb::Frame>,
    notify: Option<&mpsc::UnboundedSender<pb::Event>>,
) -> Result<Outcome> {
    match f.body {
        Some(Body::Events(batch)) => {
            let Some(space) = ctx
                .spaces
                .iter()
                .find(|s| s.space_id[..] == batch.space_id[..])
                .cloned()
            else {
                // 对端推来一个本地没有的空间：忽略，不要因为它断开
                return Ok(Outcome::Ignore);
            };
            let mut applied = false;
            for ev in batch.events {
                let clone = ev.clone();
                if apply_event(ctx.store, &space, ev)? {
                    applied = true;
                    if let Some(tx) = notify {
                        let _ = tx.send(clone);
                    }
                }
            }
            Ok(if applied {
                Outcome::Applied
            } else {
                Outcome::Ignore
            })
        }
        Some(Body::Ping(p)) => {
            let _ = out
                .send(frame(Body::Pong(pb::Pong { ts_ms: p.ts_ms })))
                .await;
            Ok(Outcome::Pong)
        }
        Some(Body::Pong(_)) => Ok(Outcome::Pong),
        Some(Body::Error(e)) => Err(Error::Codec(format!(
            "对端报错 code={} {}",
            e.code, e.message
        ))),
        // 实时阶段不承担历史补齐与附件传输，遇到其它帧直接忽略
        _ => Ok(Outcome::Ignore),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DeviceIdentity;
    use crate::event::{build, text_payload, EventDraft};
    use crate::live;
    use crate::proto::v1::EventType;
    use crate::space::{derive, DerivedSpace};
    use crate::store::Store;
    use crate::sync;
    use std::path::PathBuf;

    fn tmp_db(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("czl-live-{tag}-{}.db", std::process::id()));
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", p.display(), suffix));
        }
        p
    }

    fn fast() -> LiveOptions {
        LiveOptions {
            heartbeat: Duration::from_millis(100),
            idle_timeout: Duration::from_secs(3),
        }
    }

    /// 造一条已落库的文本事件
    fn make_text(
        store: &mut Store,
        space: &DerivedSpace,
        seg: &[u8],
        ident: &DeviceIdentity,
        body: &str,
    ) -> pb::Event {
        store
            .ensure_segment(seg, &space.space_id, b"g", now_ms())
            .unwrap();
        let lamport = store.max_lamport(&space.space_id).unwrap() + 1;
        let ev = make_at(space, seg, ident, body, lamport);
        store.insert_text_event(&ev, body).unwrap();
        ev
    }

    /// 只构造不落库：用于"会话开始后再推"的场景
    fn make_at(
        space: &DerivedSpace,
        seg: &[u8],
        ident: &DeviceIdentity,
        body: &str,
        lamport: u64,
    ) -> pb::Event {
        build(
            &space.space_key,
            ident,
            EventDraft {
                space_id: &space.space_id,
                segment_id: seg,
                home_id: &[7u8; 8],
                lamport,
                ts_ms: now_ms(),
                etype: EventType::EventMessage,
                payload: text_payload(body, None),
                parents: vec![],
            },
        )
        .unwrap()
    }

    fn bodies(store: &Store, space: &DerivedSpace) -> Vec<String> {
        store
            .timeline(&space.space_id)
            .unwrap()
            .into_iter()
            .map(|r| r.body)
            .collect()
    }

    fn ctx_args<'a>(
        store: &'a mut Store,
        space: &DerivedSpace,
        id: &DeviceIdentity,
        home: [u8; 8],
        name: &str,
    ) -> Ctx<'a> {
        Ctx {
            store,
            spaces: vec![space.clone()],
            device_id: id.device_id().to_vec(),
            home_id: home.to_vec(),
            device_name: name.to_string(),
            platform: 1,
            blobs_root: None,
            wanted_blobs: Vec::new(),
        }
    }

    /// 真实链路：TLS/帧都没换，只是同步完之后不关连接。
    /// 这里用 duplex 代替 socket，读写语义一致。
    #[tokio::test]
    async fn push_arrives_without_reconnect() {
        let space = derive("K7M9-XD4B").unwrap();
        let db_a = tmp_db("a");
        let db_b = tmp_db("b");

        let mut store_a = Store::open(&db_a).unwrap();
        let mut store_b = Store::open(&db_b).unwrap();
        let id_a = DeviceIdentity::generate();
        let id_b = DeviceIdentity::generate();
        store_a.ensure_space(&space, "家").unwrap();
        store_b.ensure_space(&space, "家").unwrap();

        // A 的既有历史（会在初始同步里过去）
        let _ = make_text(&mut store_a, &space, b"seg-a", &id_a, "A0");
        store_b
            .ensure_segment(b"seg-b", &space.space_id, b"g", now_ms())
            .unwrap();

        // 会话开始后才推的两条：先构造，不落库，靠 LiveHandle 送出
        let ev_a1 = make_at(&space, b"seg-a", &id_a, "A1", 2);
        let ev_b1 = make_at(&space, b"seg-b", &id_b, "B1", 1);

        let (h_a, rx_a) = LiveHandle::channel();
        let (h_b, rx_b) = LiveHandle::channel();
        let (srv, cli) = tokio::io::duplex(1 << 20);

        // 用独立任务驱动推送，模拟 UI 在同步完成后写消息
        let pusher = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            h_a.push(ev_a1);
            tokio::time::sleep(Duration::from_millis(200)).await;
            h_b.push(ev_b1);
            tokio::time::sleep(Duration::from_millis(300)).await;
            h_a.shutdown();
            h_b.shutdown();
        });

        let a_fut = async {
            let mut ctx = ctx_args(&mut store_a, &space, &id_a, [1u8; 8], "A");
            let mut s = srv;
            let synced = sync::serve_session(&mut s, &mut ctx).await.unwrap();
            let (stats, reason) = live::run(s, &mut ctx, rx_a, fast(), None).await.unwrap();
            (synced, stats, reason)
        };
        let b_fut = async {
            let mut ctx = ctx_args(&mut store_b, &space, &id_b, [2u8; 8], "B");
            let mut c = cli;
            let synced = sync::drive_session(&mut c, &mut ctx).await.unwrap();
            let (stats, reason) = live::run(c, &mut ctx, rx_b, fast(), None).await.unwrap();
            (synced, stats, reason)
        };

        // 两个 Store 都不是 Sync，不能 spawn；同任务并发即可
        let ((sa, la, ra), (sb, lb, rb)) = tokio::join!(a_fut, b_fut);
        pusher.await.unwrap();

        assert_eq!(sa.pulled, 0);
        assert_eq!(sb.pulled, 1, "B 应在初始同步里拿到 A0");

        // 关键断言：没有重新连接，A1 也到了 B，B1 也到了 A
        assert_eq!(bodies(&store_b, &space), vec!["A0", "A1"]);
        assert_eq!(bodies(&store_a, &space), vec!["A0", "B1"]);

        assert_eq!(la.pushed, 1);
        assert_eq!(lb.pulled, 1);
        assert_eq!(ra, EndReason::LocalShutdown);
        assert_eq!(rb, EndReason::LocalShutdown);
        assert!(la.pings >= 1, "心跳要真的发出去");
    }

    #[tokio::test]
    async fn silent_peer_hits_idle_timeout() {
        let space = derive("K7M9-XD4B").unwrap();
        let db = tmp_db("idle");
        let mut store = Store::open(&db).unwrap();
        store.ensure_space(&space, "家").unwrap();

        let (mine, mut theirs) = tokio::io::duplex(4096);
        let (_h, rx) = LiveHandle::channel();

        let opts = LiveOptions {
            heartbeat: Duration::from_millis(50),
            idle_timeout: Duration::from_millis(300),
        };
        let mut ctx = ctx_args(
            &mut store,
            &space,
            &DeviceIdentity::generate(),
            [2u8; 8],
            "A",
        );

        let running = live::run(mine, &mut ctx, rx, opts, None);
        let keep_open = async {
            // 只读不写：模拟对端卡死
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 1024];
            for _ in 0..20 {
                let _ =
                    tokio::time::timeout(Duration::from_millis(100), theirs.read(&mut buf)).await;
            }
        };
        let (res, _) = tokio::join!(running, keep_open);
        let (_, reason) = res.unwrap();
        assert_eq!(reason, EndReason::IdleTimeout);
    }
}
