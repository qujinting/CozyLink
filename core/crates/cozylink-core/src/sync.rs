//! 一次会话内的增量同步。
//!
//! 为什么不用"交换全部 head id"：十万条事件时每次同步要传十万个 16 字节 id，
//! 纯浪费。改用**段摘要 + 区间拉取**：
//!
//! ```text
//! C -> SummaryRequest{space}
//! S -> Summary{space, [(segment, lamport_hi)]}
//! C    算出每段差多少 → RangeRequest{[(segment, from_lamport)]}
//! S -> Events{...}   （has_more 控制分批）
//! ```
//!
//! 严格回合制，不并发，也不设"谁先说话"的歧义：客户端驱动，服务端应答。

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

use crate::error::{Error, Result};
use crate::event::open_payload;
use crate::framing::{read_frame, write_frame};
use crate::proto::v1 as pb;
use crate::proto::v1::frame::Body;
use crate::space::DerivedSpace;
use crate::store::Store;

/// 每批最多多少条事件（控制帧上限 1 MiB，留足余量）
const BATCH: usize = 64;
/// 单次读超时。局域网内不该出现长阻塞，超时即判定对端异常。
const READ_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Ctx<'a> {
    pub store: &'a mut Store,
    pub spaces: Vec<DerivedSpace>,
    pub device_id: Vec<u8>,
    pub home_id: Vec<u8>,
    pub device_name: String,
    pub platform: i32,
    /// 附件落盘根目录；None 表示本次会话不传文件
    pub blobs_root: Option<std::path::PathBuf>,
    /// 客户端在同步完成后要回源拉取的附件（按顺序）
    pub wanted_blobs: Vec<Vec<u8>>,
}

#[derive(Debug, Default, Clone)]
pub struct Outcome {
    pub pushed: usize,
    pub pulled: usize,
    /// 本次会话只用于拉附件（`SessionMode::Blob`），调用方不要接着进实时阶段
    pub blob_only: bool,
    /// 对端 device_id；握手后就有，供上层记住"这个地址是谁"
    pub peer_id: Option<Vec<u8>>,
}

pub(crate) fn frame(body: Body) -> pb::Frame {
    pb::Frame {
        ver: 1,
        stream_id: 0,
        body: Some(body),
    }
}

async fn read_one<S>(s: &mut S) -> Result<pb::Frame>
where
    S: AsyncRead + Unpin,
{
    match tokio::time::timeout(READ_TIMEOUT, read_frame(s)).await {
        Err(_) => Err(Error::Codec("等待对端消息超时".into())),
        Ok(Ok(Some(f))) => Ok(f),
        Ok(Ok(None)) => Err(Error::Codec("对端提前关闭连接".into())),
        Ok(Err(e)) => Err(e),
    }
}

/// 两台设备都持有的空间，按 space_id 排序保证双方顺序一致
fn common_spaces(remote: &[pb::SpaceBrief], local: &[DerivedSpace]) -> Vec<DerivedSpace> {
    let mut out: Vec<DerivedSpace> = local
        .iter()
        .filter(|d| remote.iter().any(|r| r.space_id == d.space_id))
        .cloned()
        .collect();
    out.sort_by(|a, b| a.space_id.cmp(&b.space_id));
    out
}

fn space_brief(d: &DerivedSpace) -> pb::SpaceBrief {
    pb::SpaceBrief {
        space_id: d.space_id.to_vec(),
        name: String::new(),
    }
}

fn hello_with(ctx: &Ctx<'_>, mode: pb::SessionMode) -> pb::Hello {
    let mut h = hello(ctx);
    h.mode = mode as i32;
    h
}

fn hello(ctx: &Ctx<'_>) -> pb::Hello {
    pb::Hello {
        device_id: ctx.device_id.clone(),
        home_id: ctx.home_id.clone(),
        name: ctx.device_name.clone(),
        platform: ctx.platform,
        protocol_version: crate::PROTOCOL_VERSION.to_string(),
        features: vec!["segment-summary".into()],
        spaces: ctx.spaces.iter().map(space_brief).collect(),
        mode: pb::SessionMode::SessionSync as i32,
    }
}

/// 落库一条事件：解密 → 写 event → 写投影
pub(crate) fn apply_event(store: &mut Store, space: &DerivedSpace, ev: pb::Event) -> Result<bool> {
    if store.get_event(&ev.id)?.is_some() {
        return Ok(false); // 幂等
    }

    // 段不存在时先建占位行（对端自建的段，本地第一次见到）
    if store
        .summary(&space.space_id)?
        .iter()
        .all(|s| s.segment_id != ev.segment_id)
    {
        store.ensure_segment(&ev.segment_id, &space.space_id, &ev.id, ev.ts_ms)?;
    }

    // 只有持有 space_key 的人能造出可解密的事件。解不开就拒收：
    // 否则同一局域网里知道 space_id（mDNS 里就有）的任何设备都能往你的日志塞垃圾。
    let payload = open_payload(&space.space_key, &ev)
        .map_err(|_| Error::Codec("事件无法解密：不是该空间成员，或数据被篡改".into()))?;

    let inserted = store.insert_event(&ev)?;
    if !inserted {
        return Ok(false);
    }

    {
        match payload.body {
            Some(pb::msg_payload::Body::Text(t)) => {
                store.insert_message(&ev, "text", Some(&t.body))?;
            }
            Some(pb::msg_payload::Body::Media(m)) => {
                let kind = match m.kind {
                    1 => "image",
                    2 => "video",
                    3 => "audio",
                    _ => "file",
                };
                store.insert_media_message(
                    &ev,
                    kind,
                    &m.blob_hash,
                    &m.thumb_hash,
                    &m.blurhash,
                    m.size as i64,
                    &m.mime,
                    &m.name,
                    &m.origin_device,
                )?;
            }
            _ => {}
        }
    }
    Ok(true)
}

/// 按对端摘要算出需要拉取的区间
fn ranges_to_request(
    local: &[crate::store::SegmentSummary],
    remote: &pb::Summary,
) -> Vec<pb::SegmentRange> {
    let mut out = Vec::new();
    for rs in &remote.segments {
        let known = local
            .iter()
            .find(|s| s.segment_id == rs.segment_id)
            .map(|s| s.lamport_hi)
            .unwrap_or(0);
        if rs.lamport_hi > known {
            out.push(pb::SegmentRange {
                segment_id: rs.segment_id.clone(),
                from_lamport_exclusive: known,
                limit: 0,
            });
        }
    }
    out
}

fn summary_msg(space: &DerivedSpace, local: &[crate::store::SegmentSummary]) -> pb::Summary {
    pb::Summary {
        space_id: space.space_id.to_vec(),
        segments: local
            .iter()
            .map(|s| pb::SegmentSummary {
                segment_id: s.segment_id.clone(),
                lamport_hi: s.lamport_hi,
            })
            .collect(),
    }
}

/// 客户端：驱动一次完整同步，结束后关闭连接（一次性会话用这个）
pub async fn drive<S>(stream: &mut S, ctx: &mut Ctx<'_>) -> Result<Outcome>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let out = drive_session(stream, ctx).await?;
    // 主动 close_notify，避免 Windows 上对端读到 RST(10053)
    use tokio::io::AsyncWriteExt;
    let _ = stream.shutdown().await;
    Ok(out)
}

/// 客户端：建立一条附件专用连接（握手后即可发 `BlobFetch`）。
/// 返回对端 Hello，便于按 device_id 记账。
pub async fn open_blob_session<S>(stream: &mut S, ctx: &Ctx<'_>) -> Result<pb::Hello>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    write_frame(
        stream,
        &frame(Body::Hello(hello_with(ctx, pb::SessionMode::SessionBlob))),
    )
    .await?;
    expect_hello(read_one(stream).await?)
}

/// 客户端：只做一次同步，**不关闭连接**，留给 [`crate::live`] 继续用
pub async fn drive_session<S>(stream: &mut S, ctx: &mut Ctx<'_>) -> Result<Outcome>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    write_frame(stream, &frame(Body::Hello(hello(ctx)))).await?;
    let remote_hello = expect_hello(read_one(stream).await?)?;

    let common = common_spaces(&remote_hello.spaces, &ctx.spaces);
    let mut outcome = Outcome {
        peer_id: Some(remote_hello.device_id.clone()),
        ..Outcome::default()
    };
    log::info!(
        "同步开始 → {}（{}），共同空间 {} 个",
        hex::encode(&remote_hello.device_id[..4.min(remote_hello.device_id.len())]),
        remote_hello.name,
        common.len()
    );
    if common.is_empty() {
        log::warn!("没有共同空间：对端不在同一个邀请码下，同步不会有内容");
    }

    for space in &common {
        // ---------- 拉取 ----------
        write_frame(
            stream,
            &frame(Body::SummaryRequest(pb::SummaryRequest {
                space_id: space.space_id.to_vec(),
            })),
        )
        .await?;
        let remote = match read_one(stream).await?.body {
            Some(Body::Summary(s)) => s,
            other => return Err(unexpected("Summary", other)),
        };

        let local = ctx.store.summary(&space.space_id)?;
        let ranges = ranges_to_request(&local, &remote);
        let wants = !ranges.is_empty();
        // 空也要发：双方靠这一帧推进回合，不发就互相等
        write_frame(
            stream,
            &frame(Body::RangeRequest(pb::RangeRequest {
                space_id: space.space_id.to_vec(),
                ranges,
            })),
        )
        .await?;
        // 服务端必定回至少一帧，这里无条件读
        let _ = wants;
        loop {
            match read_one(stream).await?.body {
                Some(Body::Events(batch)) => {
                    let more = batch.has_more;
                    for ev in batch.events {
                        if apply_event(ctx.store, space, ev)? {
                            outcome.pulled += 1;
                        }
                    }
                    if !more {
                        break;
                    }
                }
                other => return Err(unexpected("Events", other)),
            }
        }

        // ---------- 推送 ----------
        let mine = ctx.store.summary(&space.space_id)?;
        write_frame(stream, &frame(Body::Summary(summary_msg(space, &mine)))).await?;
        let req = match read_one(stream).await?.body {
            Some(Body::RangeRequest(r)) => r,
            other => return Err(unexpected("RangeRequest", other)),
        };
        outcome.pushed += send_ranges(stream, ctx.store, space, &req).await?;

        // 本空间结束标记
        write_frame(
            stream,
            &frame(Body::SyncDone(pb::SyncDone {
                space_id: space.space_id.to_vec(),
                pushed: outcome.pushed as u32,
                pulled: outcome.pulled as u32,
            })),
        )
        .await?;
    }

    // ---------- 附件回源 ----------
    // 设计约束：只有源设备能提供实体，所以这里只向本次连接的对端要
    if let Some(root) = ctx.blobs_root.clone() {
        let peer = remote_hello.device_id.clone();
        let wanted = ctx.wanted_blobs.clone();
        for hash in wanted {
            let req = pb::BlobFetch {
                blob_hash: hash.clone(),
                role: pb::BlobRole::RoleOriginal as i32,
                space_id: Vec::new(),
            };
            match crate::transfer::fetch_blob(stream, ctx.store, &ctx.device_id, &peer, &root, &req)
                .await
            {
                Ok(_) => outcome.pulled += 1,
                Err(e) => {
                    // 单个附件失败不应中断会话
                    log::warn!(
                        "附件拉取失败 {}: {e}",
                        hex::encode(&hash[..4.min(hash.len())])
                    );
                }
            }
        }
    }

    log::info!(
        "同步结束 ← 拉取 {} 条，推送 {} 条",
        outcome.pulled,
        outcome.pushed
    );
    Ok(outcome)
}

/// 服务端：严格按客户端的顺序应答，并继续响应附件请求直到对端关闭（一次性会话用这个）
pub async fn serve<S>(stream: &mut S, ctx: &mut Ctx<'_>) -> Result<Outcome>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let out = serve_session(stream, ctx).await?;

    // ---------- 响应附件请求 ----------
    loop {
        match read_frame(stream).await {
            Ok(Some(f)) => match f.body {
                Some(Body::BlobFetch(req)) => {
                    crate::transfer::serve_blob(stream, ctx.store, &ctx.device_id, &req).await?;
                }
                Some(Body::Error(_)) | None => break,
                Some(_) => break,
            },
            _ => break, // 对端关闭或读错误，会话正常结束
        }
    }

    Ok(out)
}

/// 服务端：只应答一次同步，**不关闭连接**，留给 [`crate::live`] 继续用
pub async fn serve_session<S>(stream: &mut S, ctx: &mut Ctx<'_>) -> Result<Outcome>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let remote_hello = expect_hello(read_one(stream).await?)?;
    write_frame(stream, &frame(Body::Hello(hello(ctx)))).await?;

    // 附件专用会话：不做同步、不进实时，只按对方请求发文件
    if remote_hello.mode == pb::SessionMode::SessionBlob as i32 {
        let mut out = Outcome {
            blob_only: true,
            ..Outcome::default()
        };
        loop {
            match read_frame(stream).await {
                Ok(Some(f)) => match f.body {
                    Some(Body::BlobFetch(req)) => {
                        crate::transfer::serve_blob(stream, ctx.store, &ctx.device_id, &req)
                            .await?;
                        out.pushed += 1;
                    }
                    Some(_) | None => break,
                },
                _ => break,
            }
        }
        return Ok(out);
    }

    let common = common_spaces(&remote_hello.spaces, &ctx.spaces);
    let mut outcome = Outcome {
        peer_id: Some(remote_hello.device_id.clone()),
        ..Outcome::default()
    };

    for space in &common {
        // ---------- 应答拉取 ----------
        match read_one(stream).await?.body {
            Some(Body::SummaryRequest(_)) => {
                let local = ctx.store.summary(&space.space_id)?;
                write_frame(stream, &frame(Body::Summary(summary_msg(space, &local)))).await?;
            }
            other => return Err(unexpected("SummaryRequest", other)),
        }

        match read_one(stream).await?.body {
            Some(Body::RangeRequest(req)) => {
                outcome.pushed += send_ranges(stream, ctx.store, space, &req).await?;
            }
            other => return Err(unexpected("RangeRequest", other)),
        }

        // ---------- 接收推送 ----------
        let remote = match read_one(stream).await?.body {
            Some(Body::Summary(s)) => s,
            other => return Err(unexpected("Summary", other)),
        };
        let local = ctx.store.summary(&space.space_id)?;
        let ranges = ranges_to_request(&local, &remote);
        let wants = !ranges.is_empty();
        write_frame(
            stream,
            &frame(Body::RangeRequest(pb::RangeRequest {
                space_id: space.space_id.to_vec(),
                ranges,
            })),
        )
        .await?;
        // 服务端必定回至少一帧，这里无条件读
        let _ = wants;
        loop {
            match read_one(stream).await?.body {
                Some(Body::Events(batch)) => {
                    let more = batch.has_more;
                    for ev in batch.events {
                        if apply_event(ctx.store, space, ev)? {
                            outcome.pulled += 1;
                        }
                    }
                    if !more {
                        break;
                    }
                }
                other => return Err(unexpected("Events", other)),
            }
        }

        match read_one(stream).await?.body {
            Some(Body::SyncDone(_)) => {}
            other => return Err(unexpected("SyncDone", other)),
        }
    }

    Ok(outcome)
}

/// 按请求区间把本地事件分批发出去。
/// 约定：无论有没有事件，至少回一帧（`has_more=false`），否则对端会一直等。
async fn send_ranges<S>(
    stream: &mut S,
    store: &Store,
    space: &DerivedSpace,
    req: &pb::RangeRequest,
) -> Result<usize>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut total = 0;
    let ranges = &req.ranges;

    for (i, range) in ranges.iter().enumerate() {
        let is_last_range = i + 1 == ranges.len();
        let mut from = range.from_lamport_exclusive;

        // 预读一批，用来判断"还有没有下一帧"
        let mut batch = store.events_since(&space.space_id, &range.segment_id, from, BATCH)?;

        loop {
            let last_lamport = batch.last().map(|e| e.lamport).unwrap_or(from);
            let next = if batch.len() == BATCH {
                store.events_since(&space.space_id, &range.segment_id, last_lamport, BATCH)?
            } else {
                Vec::new()
            };
            let has_more = !next.is_empty() || !is_last_range;

            total += batch.len();
            write_frame(
                stream,
                &frame(Body::Events(pb::Events {
                    space_id: space.space_id.to_vec(),
                    events: batch,
                    has_more,
                })),
            )
            .await?;

            if !has_more {
                return Ok(total);
            }
            from = last_lamport;
            batch = next;
            if batch.is_empty() && !is_last_range {
                // 本段没有更多，转到下一段
                break;
            }
        }
    }

    // 所有区间都为空：仍然回一帧终止
    write_frame(
        stream,
        &frame(Body::Events(pb::Events {
            space_id: space.space_id.to_vec(),
            events: vec![],
            has_more: false,
        })),
    )
    .await?;
    Ok(total)
}

fn expect_hello(f: pb::Frame) -> Result<pb::Hello> {
    match f.body {
        Some(Body::Hello(h)) => Ok(h),
        other => Err(unexpected("Hello", other)),
    }
}

fn unexpected(expect: &str, got: Option<Body>) -> Error {
    let name = match got {
        Some(Body::Hello(_)) => "Hello",
        Some(Body::SummaryRequest(_)) => "SummaryRequest",
        Some(Body::Summary(_)) => "Summary",
        Some(Body::RangeRequest(_)) => "RangeRequest",
        Some(Body::Events(_)) => "Events",
        Some(Body::SyncDone(_)) => "SyncDone",
        Some(Body::Error(_)) => "Error",
        Some(_) => "其它帧",
        None => "空帧",
    };
    Error::Codec(format!("期望 {expect}，收到 {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DeviceIdentity;
    use crate::event::{build, text_payload, EventDraft};
    use crate::proto::v1::EventType;
    use crate::space::derive;

    fn add_text(store: &mut Store, space: &DerivedSpace, seg: &[u8], body: &str, ts: i64) {
        let ident = DeviceIdentity::generate();
        let home = [0xABu8; 8];
        let lamport = store.max_lamport(&space.space_id).unwrap() + 1;
        let ev = build(
            &space.space_key,
            &ident,
            EventDraft {
                space_id: &space.space_id,
                segment_id: seg,
                home_id: &home,
                lamport,
                ts_ms: ts,
                etype: EventType::EventMessage,
                payload: text_payload(body, None),
                parents: vec![],
            },
        )
        .unwrap();
        store.insert_text_event(&ev, body).unwrap();
    }

    /// 在同一个任务里并发跑 serve / drive（借用各自的 store，避免 'static 约束）
    async fn run_pair(a: &mut Store, b: &mut Store, space: &DerivedSpace) -> (Outcome, Outcome) {
        let (mut ca, mut cb) = tokio::io::duplex(1 << 20);

        let mut ctx_a = Ctx {
            store: a,
            spaces: vec![space.clone()],
            device_id: vec![1; 8],
            home_id: vec![9; 8],
            device_name: "A".into(),
            platform: 1,
            blobs_root: None,
            wanted_blobs: Vec::new(),
        };
        let mut ctx_b = Ctx {
            store: b,
            spaces: vec![space.clone()],
            device_id: vec![2; 8],
            home_id: vec![8; 8],
            device_name: "B".into(),
            platform: 2,
            blobs_root: None,
            wanted_blobs: Vec::new(),
        };

        let (srv, cli) = tokio::join!(serve(&mut ca, &mut ctx_a), drive(&mut cb, &mut ctx_b));
        (srv.unwrap(), cli.unwrap())
    }

    #[tokio::test]
    async fn two_stores_converge() {
        let space = derive("K7M9-XD4B").unwrap();

        let mut a = Store::open_memory().unwrap();
        let mut b = Store::open_memory().unwrap();
        a.ensure_space(&space, "家").unwrap();
        b.ensure_space(&space, "家").unwrap();

        // A 有自己的段，B 也有自己的段（模拟两人各自建过）
        a.ensure_segment(b"A-seg", &space.space_id, b"gA", 1_000)
            .unwrap();
        b.ensure_segment(b"B-seg", &space.space_id, b"gB", 5_000)
            .unwrap();

        add_text(&mut a, &space, b"A-seg", "A1", 1_000);
        add_text(&mut a, &space, b"A-seg", "A2", 2_000);
        add_text(&mut b, &space, b"B-seg", "B1", 5_000);

        let (srv, cli) = run_pair(&mut a, &mut b, &space).await;

        assert_eq!(cli.pulled, 2, "B 应从 A 拉到 2 条");
        assert_eq!(cli.pushed, 1, "B 应推给 A 1 条");
        assert_eq!(srv.pushed, 2);
        assert_eq!(srv.pulled, 1);

        for st in [&b, &a] {
            let tl = st.timeline(&space.space_id).unwrap();
            assert_eq!(tl.len(), 3);
            assert_eq!(st.segment_count(&space.space_id).unwrap(), 2);
        }
    }

    #[tokio::test]
    async fn resync_is_idempotent() {
        let space = derive("K7M9-XD4B").unwrap();
        let mut a = Store::open_memory().unwrap();
        let mut b = Store::open_memory().unwrap();
        a.ensure_space(&space, "家").unwrap();
        b.ensure_space(&space, "家").unwrap();
        a.ensure_segment(b"A-seg", &space.space_id, b"gA", 1_000)
            .unwrap();
        add_text(&mut a, &space, b"A-seg", "A1", 1_000);

        for round in 0..3 {
            let _ = run_pair(&mut a, &mut b, &space).await;
            let tl = b.timeline(&space.space_id).unwrap();
            assert_eq!(tl.len(), 1, "第 {} 轮不应产生重复消息", round + 1);
        }
    }

    /// 只知道 space_id（mDNS 里就有）但没有码的设备，造不出能解密的事件。
    /// 这类事件必须拒收，否则同网段任何人都能往你的日志里塞垃圾。
    #[test]
    fn rejects_event_it_cannot_decrypt() {
        let space = derive("K7M9-XD4B").unwrap();
        let other = derive("ZZZZ-ZZZZ").unwrap();
        let mut store = Store::open_memory().unwrap();
        store.ensure_space(&space, "家").unwrap();
        store
            .ensure_segment(b"seg", &space.space_id, b"g", 1)
            .unwrap();

        let ident = DeviceIdentity::generate();
        // 用别的空间的密钥加密，却声称属于当前空间
        let ev = build(
            &other.space_key,
            &ident,
            EventDraft {
                space_id: &space.space_id,
                segment_id: b"seg",
                home_id: &[0u8; 8],
                lamport: 1,
                ts_ms: 1,
                etype: EventType::EventMessage,
                payload: text_payload("偷偷塞的", None),
                parents: vec![],
            },
        )
        .unwrap();

        let err = apply_event(&mut store, &space, ev).unwrap_err();
        assert!(format!("{err}").contains("无法解密"), "{err}");
        assert_eq!(
            store.timeline(&space.space_id).unwrap().len(),
            0,
            "拒收的事件不能落库"
        );
    }

    /// 附件专用会话：Hello(mode=Blob) 之后直接送 BlobFetch，服务端不分片同步
    #[tokio::test]
    async fn blob_session_serves_without_sync() {
        let space = derive("K7M9-XD4B").unwrap();
        let dir = std::env::temp_dir().join(format!("czl-blob-sess-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src = dir.join("photo.bin");
        let data: Vec<u8> = (0..(300 * 1024)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        let hash = crate::transfer::hash_file(&src).await.unwrap();

        let mut a = Store::open_memory().unwrap();
        a.ensure_space(&space, "家").unwrap();
        let dev_a = [7u8; 8];
        a.upsert_blob(
            &hash,
            data.len() as u64,
            "image/jpeg",
            "photo.bin",
            "original",
            0,
            0,
            "",
        )
        .unwrap();
        a.register_blob_source(&hash, &dev_a, &src, true).unwrap();

        let mut b = Store::open_memory().unwrap();
        b.ensure_space(&space, "家").unwrap();
        let dst_root = dir.join("blobs");

        let (mut sa, mut sb) = tokio::io::duplex(1 << 20);

        let mut ctx_a = Ctx {
            store: &mut a,
            spaces: vec![space.clone()],
            device_id: dev_a.to_vec(),
            home_id: vec![1; 8],
            device_name: "A".into(),
            platform: 1,
            blobs_root: None,
            wanted_blobs: Vec::new(),
        };
        let ctx_b = Ctx {
            store: &mut b,
            spaces: vec![space.clone()],
            device_id: vec![8; 8],
            home_id: vec![2; 8],
            device_name: "B".into(),
            platform: 1,
            blobs_root: Some(dst_root.clone()),
            wanted_blobs: Vec::new(),
        };

        let srv = async {
            let out = serve_session(&mut sa, &mut ctx_a).await.unwrap();
            assert!(out.blob_only, "应识别为附件专用会话");
            assert_eq!(out.pushed, 1);
        };
        let cli = async {
            let peer = open_blob_session(&mut sb, &ctx_b).await.unwrap();
            assert_eq!(peer.device_id, dev_a.to_vec());
            let req = crate::proto::v1::BlobFetch {
                blob_hash: hash.clone(),
                role: crate::proto::v1::BlobRole::RoleOriginal as i32,
                space_id: Vec::new(),
            };
            let res = crate::transfer::fetch_blob(
                &mut sb,
                ctx_b.store,
                &ctx_b.device_id,
                &peer.device_id,
                &dst_root,
                &req,
            )
            .await
            .unwrap();
            assert_eq!(res.bytes, data.len() as u64);
            assert_eq!(std::fs::read(&res.path).unwrap(), data);
            // 客户端任务结束前要关掉写端：sb 只是被借用，块退出不会释放，
            // 服务端会一直等下一帧（这个坑在真实实现里由连接断开解决）。
            use tokio::io::AsyncWriteExt;
            let _ = sb.shutdown().await;
        };

        tokio::join!(srv, cli);
    }

    #[tokio::test]
    async fn segment_merge_keeps_blocks() {
        let space = derive("K7M9-XD4B").unwrap();
        let mut a = Store::open_memory().unwrap();
        let mut b = Store::open_memory().unwrap();
        a.ensure_space(&space, "家").unwrap();
        b.ensure_space(&space, "家").unwrap();

        // A 段 10:00 起两条；B 段 10:10 起一条（绝对时间夹在 A 中间）
        a.ensure_segment(b"A-seg", &space.space_id, b"gA", 1_000)
            .unwrap();
        b.ensure_segment(b"B-seg", &space.space_id, b"gB", 1_600)
            .unwrap();
        add_text(&mut a, &space, b"A-seg", "A-10:00", 1_000);
        add_text(&mut a, &space, b"A-seg", "A-10:30", 2_800);
        add_text(&mut b, &space, b"B-seg", "B-10:10", 1_600);

        let _ = run_pair(&mut a, &mut b, &space).await;

        let tl = b.timeline(&space.space_id).unwrap();
        let bodies: Vec<_> = tl.iter().map(|r| r.body.as_str()).collect();
        assert_eq!(bodies, vec!["A-10:00", "A-10:30", "B-10:10"]);
    }
}
