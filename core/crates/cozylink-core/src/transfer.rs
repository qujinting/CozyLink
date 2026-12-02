//! 附件传输：单源、分块、可续传。
//!
//! 三条硬规则（需求确认过）：
//!   1. 只有**源设备**能提供实体，其它设备不得代传
//!   2. 源设备不在线 → `SOURCE_OFFLINE`；源文件被删/移动 → `SOURCE_MISSING`
//!   3. 接收端必须重算 BLAKE3，不一致直接丢弃
//!
//! 当前 M0 版本跑在同一条 TLS 连接上（传输期间控制帧会被排队）。
//! 帧格式与连接无关，后续换成独立数据连接是传输层改动，协议不用动。

use std::path::{Path, PathBuf};

use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

use crate::error::{Error, Result};
use crate::framing::{read_frame, write_frame};
use crate::proto::v1 as pb;
use crate::proto::v1::frame::Body;
use crate::store::Store;

/// 256 KiB：单帧远低于 1 MiB 上限，留出 protobuf 开销余量
pub const CHUNK_SIZE: usize = 256 * 1024;

pub fn chunk_count(size: u64) -> u64 {
    size.div_ceil(CHUNK_SIZE as u64)
}

fn bitmap_len(size: u64) -> usize {
    ((chunk_count(size) + 7) / 8) as usize
}

fn get_bit(bm: &[u8], i: u64) -> bool {
    let byte = (i / 8) as usize;
    bm.get(byte).is_some_and(|b| b & (1 << (i % 8)) != 0)
}

fn set_bit(bm: &mut [u8], i: u64) {
    let byte = (i / 8) as usize;
    if let Some(b) = bm.get_mut(byte) {
        *b |= 1 << (i % 8);
    }
}

fn frame(body: Body) -> pb::Frame {
    pb::Frame {
        ver: 1,
        stream_id: 0,
        body: Some(body),
    }
}

async fn send<S>(s: &mut S, body: Body) -> Result<()>
where
    S: AsyncWrite + Unpin,
{
    write_frame(s, &frame(body)).await
}

async fn next<S>(s: &mut S) -> Result<pb::Frame>
where
    S: AsyncRead + Unpin,
{
    match read_frame(s).await? {
        Some(f) => Ok(f),
        None => Err(Error::Codec("传输中对端断开".into())),
    }
}

fn reject(code: pb::BlobErrorCode) -> Body {
    Body::BlobReject(pb::BlobReject {
        code: code as i32,
        detail: String::new(),
    })
}

/// 服务端：按请求把本地实体发出去，返回实际发出的字节数。
///
/// **前置条件**：`BlobFetch` 已被调用方从流里读走（由会话循环分发）。
/// 这里只负责 Offer → Accept → Ack → Chunk* → Done 这一段。
pub async fn serve_blob<S>(
    stream: &mut S,
    store: &Store,
    self_device: &[u8],
    req: &pb::BlobFetch,
) -> Result<u64>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(path) = store.local_blob_path(&req.blob_hash, self_device)? else {
        // 本机不是源设备，或者文件已被移走
        send(stream, reject(pb::BlobErrorCode::SourceMissing)).await?;
        return Ok(0);
    };

    let Ok(meta) = tokio::fs::metadata(&path).await else {
        send(stream, reject(pb::BlobErrorCode::SourceMissing)).await?;
        return Ok(0);
    };
    let size = meta.len();

    send(
        stream,
        Body::BlobOffer(pb::BlobOffer {
            blob_hash: req.blob_hash.clone(),
            size,
            chunk_size: CHUNK_SIZE as u32,
            conns: 1,
        }),
    )
    .await?;

    match next(stream).await?.body {
        Some(Body::BlobAccept(_)) => {}
        Some(Body::BlobReject(_)) | None => return Ok(0),
        Some(_) => return Err(Error::Codec("传输：期望 Accept".into())),
    }

    // 接收端随 Accept 一起给出已收到的块，用于续传
    let bitmap = match next(stream).await?.body {
        Some(Body::BlobAck(a)) => a.bitmap,
        Some(_) => Vec::new(),
        None => return Ok(0),
    };

    let mut file = File::open(&path).await?;
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut index = 0u64;
    let mut sent = 0u64;

    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        if !get_bit(&bitmap, index) {
            send(
                stream,
                Body::BlobChunk(pb::BlobChunk {
                    blob_hash: req.blob_hash.clone(),
                    index,
                    data: buf[..n].to_vec(),
                }),
            )
            .await?;
            sent += n as u64;
        }
        index += 1;
    }

    // verify_ok=false 表示"发完了"，真正的结论由接收端回
    send(
        stream,
        Body::BlobDone(pb::BlobDone {
            blob_hash: req.blob_hash.clone(),
            verify_ok: false,
        }),
    )
    .await?;

    // 接收端的结论：verify_ok=true 才算成功；收到拒绝或不认识的东西都算失败。
    // 对端已断开（Windows 上常见 RST/10053）时数据已发完，按成功处理。
    match next(stream).await {
        Ok(f) => match f.body {
            Some(Body::BlobDone(d)) if d.verify_ok => Ok(sent),
            Some(Body::BlobDone(_)) => Err(Error::Codec("接收端校验失败".into())),
            Some(Body::BlobReject(r)) => Err(map_reject(r)),
            _ => Err(Error::Codec("传输：没有收到接收端结论".into())),
        },
        Err(_) => Ok(sent),
    }
}

#[derive(Debug)]
pub struct FetchResult {
    pub path: PathBuf,
    pub bytes: u64,
}

/// 客户端：向源设备拉取实体，落盘并校验
pub async fn fetch_blob<S>(
    stream: &mut S,
    store: &Store,
    self_device: &[u8],
    peer_device: &[u8],
    blobs_root: &Path,
    req: &pb::BlobFetch,
) -> Result<FetchResult>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    send(stream, Body::BlobFetch(req.clone())).await?;

    let (size, chunk_size) = match next(stream).await?.body {
        Some(Body::BlobOffer(o)) => (o.size, o.chunk_size as u64),
        Some(Body::BlobReject(r)) => return Err(map_reject(r)),
        Some(_) => return Err(Error::Codec("传输：期望 Offer".into())),
        None => return Err(Error::Codec("传输：对端断开".into())),
    };

    let mut bitmap = match store.get_transfer_bitmap(&req.blob_hash, peer_device, "in")? {
        Some(b) if b.len() == bitmap_len(size) => b,
        _ => vec![0u8; bitmap_len(size)],
    };

    tokio::fs::create_dir_all(blobs_root).await?;
    let tmp = blobs_root.join(format!(".part-{}", hex::encode(&req.blob_hash)));

    // 续传判定：半成品文件还在且大小对得上，才认位图；否则从零开始
    let resumable = tokio::fs::metadata(&tmp)
        .await
        .map(|m| m.len() == size)
        .unwrap_or(false);
    if !resumable {
        bitmap = vec![0u8; bitmap_len(size)];
    }

    send(stream, Body::BlobAccept(pb::BlobAccept {})).await?;
    send(
        stream,
        Body::BlobAck(pb::BlobAck {
            blob_hash: req.blob_hash.clone(),
            bitmap: bitmap.clone(),
            received_bytes: 0,
        }),
    )
    .await?;

    let mut file = if resumable {
        tokio::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&tmp)
            .await?
    } else {
        let f = File::create(&tmp).await?;
        f.set_len(size).await?;
        f
    };

    let mut received = 0u64;
    loop {
        match next(stream).await?.body {
            Some(Body::BlobChunk(c)) => {
                if get_bit(&bitmap, c.index) {
                    continue; // 续传：已收到的块直接跳过
                }
                file.seek(std::io::SeekFrom::Start(c.index * chunk_size))
                    .await?;
                file.write_all(&c.data).await?;
                set_bit(&mut bitmap, c.index);
                received += c.data.len() as u64;
            }
            Some(Body::BlobDone(_)) => break,
            Some(_) => return Err(Error::Codec("传输：期望数据块".into())),
            None => return Err(Error::Codec("传输：对端提前断开".into())),
        }
    }
    file.flush().await?;
    drop(file);

    // 校验：不一致就丢弃，不留半成品
    let actual = hash_file(&tmp).await?;
    if actual != req.blob_hash {
        let _ = tokio::fs::remove_file(&tmp).await;
        send(stream, reject(pb::BlobErrorCode::HashMismatch)).await?;
        return Err(Error::Crypto("接收文件校验失败".into()));
    }

    let final_path = blobs_root
        .join(hex::encode(&req.blob_hash[..1.min(req.blob_hash.len())]))
        .join(hex::encode(&req.blob_hash));
    if let Some(parent) = final_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::rename(&tmp, &final_path).await?;

    // blob 主记录由附件消息携带元数据；若尚未落库，先补一条最小记录
    let role = match pb::BlobRole::try_from(req.role) {
        Ok(pb::BlobRole::RoleThumb) => "thumb",
        _ => "original",
    };
    store.upsert_blob(&req.blob_hash, size, "", "", role, 0, 0, "")?;
    store.register_blob_source(&req.blob_hash, self_device, &final_path, true)?;
    store.clear_transfer(&req.blob_hash, peer_device, "in")?;

    send(
        stream,
        Body::BlobDone(pb::BlobDone {
            blob_hash: req.blob_hash.clone(),
            verify_ok: true,
        }),
    )
    .await?;

    Ok(FetchResult {
        path: final_path,
        bytes: received,
    })
}

fn map_reject(r: pb::BlobReject) -> Error {
    let code = pb::BlobErrorCode::try_from(r.code).unwrap_or(pb::BlobErrorCode::BlobOk);
    let msg = match code {
        pb::BlobErrorCode::SourceOffline => "源设备不在线",
        pb::BlobErrorCode::SourceMissing => "源文件已不存在",
        pb::BlobErrorCode::HashMismatch => "源文件已改动",
        pb::BlobErrorCode::NotAuthorized => "无权访问该附件",
        pb::BlobErrorCode::Busy => "源设备忙",
        _ => "传输被拒绝",
    };
    let detail = r.detail.trim();
    if detail.is_empty() {
        Error::Rejected(msg.to_string())
    } else {
        Error::Rejected(format!("{msg}（{detail}）"))
    }
}

/// 流式计算文件 BLAKE3，避免整文件读入内存
pub async fn hash_file(path: &Path) -> Result<Vec<u8>> {
    let mut f = File::open(path).await?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::v1::BlobRole;

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("czl-t-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_pattern(path: &Path, size: usize) {
        let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        std::fs::write(path, data).unwrap();
    }

    /// 模拟会话循环：先读走 BlobFetch，再交给 serve_blob
    async fn serve_after_fetch<S>(
        stream: &mut S,
        store: &Store,
        device: &[u8],
        req: &pb::BlobFetch,
    ) -> Result<u64>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let f = next(stream).await?;
        assert!(
            matches!(f.body, Some(Body::BlobFetch(_))),
            "首帧应为 BlobFetch"
        );
        serve_blob(stream, store, device, req).await
    }

    fn fetch_req(hash: Vec<u8>) -> pb::BlobFetch {
        pb::BlobFetch {
            blob_hash: hash,
            role: BlobRole::RoleOriginal as i32,
            space_id: vec![],
        }
    }

    #[tokio::test]
    async fn roundtrip_verifies_hash() {
        let dir = tmpdir("rt");
        let size = 3 * 1024 * 1024 + 123; // 非整块，覆盖尾块
        let src = dir.join("src.bin");
        write_pattern(&src, size);
        let hash = hash_file(&src).await.unwrap();

        let store_a = Store::open_memory().unwrap();
        let dev_a = [1u8; 8];
        store_a
            .upsert_blob(
                &hash,
                size as u64,
                "application/octet-stream",
                "src.bin",
                "original",
                0,
                0,
                "",
            )
            .unwrap();
        store_a
            .register_blob_source(&hash, &dev_a, &src, true)
            .unwrap();

        let store_b = Store::open_memory().unwrap();
        let dev_b = [2u8; 8];
        let dst_root = dir.join("blobs");

        let (mut sa, mut sb) = tokio::io::duplex(1 << 22);
        let req = fetch_req(hash.clone());
        let (srv, cli) = tokio::join!(
            serve_after_fetch(&mut sa, &store_a, &dev_a, &req),
            fetch_blob(&mut sb, &store_b, &dev_b, &dev_a, &dst_root, &req)
        );

        let sent = srv.unwrap();
        let got = cli.unwrap();
        assert_eq!(sent, size as u64);
        assert_eq!(got.bytes, size as u64);
        assert_eq!(std::fs::metadata(&got.path).unwrap().len(), size as u64);
        assert_eq!(hash_file(&got.path).await.unwrap(), hash);
    }

    #[tokio::test]
    async fn resume_skips_received_chunks() {
        let dir = tmpdir("resume");
        let size = 4 * CHUNK_SIZE;
        let src = dir.join("src.bin");
        write_pattern(&src, size);
        let hash = hash_file(&src).await.unwrap();

        let store_a = Store::open_memory().unwrap();
        let dev_a = [1u8; 8];
        store_a
            .upsert_blob(&hash, size as u64, "x", "src.bin", "original", 0, 0, "")
            .unwrap();
        store_a
            .register_blob_source(&hash, &dev_a, &src, true)
            .unwrap();

        // 接收端先声明：除最后一块外都已收到
        let store_b = Store::open_memory().unwrap();
        let mut bm = vec![0u8; bitmap_len(size as u64)];
        for i in 0..chunk_count(size as u64) - 1 {
            set_bit(&mut bm, i);
        }
        store_b
            .put_transfer_state(&hash, &dev_a, "in", size as u64, 0, &bm, "paused")
            .unwrap();

        let dev_b = [2u8; 8];
        let dst_root = dir.join("blobs");
        // 续传的前提：半成品文件还在磁盘上，且前 3 块内容正确
        std::fs::create_dir_all(&dst_root).unwrap();
        std::fs::copy(&src, dst_root.join(format!(".part-{}", hex::encode(&hash)))).unwrap();
        let (mut sa, mut sb) = tokio::io::duplex(1 << 22);
        let req = fetch_req(hash.clone());
        let (srv, cli) = tokio::join!(
            serve_after_fetch(&mut sa, &store_a, &dev_a, &req),
            fetch_blob(&mut sb, &store_b, &dev_b, &dev_a, &dst_root, &req)
        );

        // 只应发出最后一块
        assert_eq!(srv.unwrap(), CHUNK_SIZE as u64);
        assert_eq!(cli.unwrap().bytes, CHUNK_SIZE as u64);
    }

    #[tokio::test]
    async fn corrupted_source_is_rejected() {
        let dir = tmpdir("bad");
        let size = CHUNK_SIZE * 2;
        let src = dir.join("src.bin");
        write_pattern(&src, size);
        let hash = hash_file(&src).await.unwrap();

        // 登记后把文件改坏，模拟"源文件已变动"
        let mut data = std::fs::read(&src).unwrap();
        data[10] ^= 0xFF;
        std::fs::write(&src, &data).unwrap();

        let store_a = Store::open_memory().unwrap();
        let dev_a = [1u8; 8];
        store_a
            .upsert_blob(&hash, size as u64, "x", "src.bin", "original", 0, 0, "")
            .unwrap();
        store_a
            .register_blob_source(&hash, &dev_a, &src, true)
            .unwrap();

        let store_b = Store::open_memory().unwrap();
        let dst_root = dir.join("blobs");
        let (mut sa, mut sb) = tokio::io::duplex(1 << 22);
        let req = fetch_req(hash);
        let (srv, cli) = tokio::join!(
            serve_after_fetch(&mut sa, &store_a, &dev_a, &req),
            fetch_blob(&mut sb, &store_b, &[2u8; 8], &dev_a, &dst_root, &req)
        );

        assert!(cli.is_err(), "接收端必须拒绝被改动的文件");
        assert!(srv.is_err(), "发送端应收到校验失败");
    }

    #[tokio::test]
    async fn missing_source_reports_error() {
        let dir = tmpdir("missing");
        let hash = vec![9u8; 32];
        let store = Store::open_memory().unwrap();
        let dst_root = dir.join("blobs");
        let (mut sa, mut sb) = tokio::io::duplex(4096);
        let req = fetch_req(hash);

        let (srv, cli) = tokio::join!(
            serve_after_fetch(&mut sa, &store, &[1u8; 8], &req),
            fetch_blob(&mut sb, &store, &[2u8; 8], &[1u8; 8], &dst_root, &req)
        );
        assert_eq!(srv.unwrap(), 0);
        let msg = format!("{}", cli.unwrap_err());
        assert!(msg.contains("源文件已不存在"), "错误信息应可读：{msg}");
    }
}
