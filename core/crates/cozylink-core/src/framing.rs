//! 帧编解码：TCP 之上的唯一传输格式。
//!
//! 线上格式：`[4B 大端长度][protobuf Frame]`，单帧上限 1 MiB。
//! 控制消息与文件块共用这套编码；区别只在 `stream_id`：
//!   0 = 控制流，其余 = 某个文件传输的数据流。
//!
//! 大文件不进单帧，而是切成多帧发送，避免一次分配几十 MB。

use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::{Error, Result};
use crate::proto::v1::Frame;

/// 单帧上限。1 MiB 足够放下事件批次与文件块，又能挡住恶意超大长度。
pub const MAX_FRAME: usize = 1024 * 1024;

/// 默认文件块大小（与帧上限解耦：块会再切成多帧）
pub const CHUNK_SIZE: usize = 1024 * 1024;

/// 编码成可直接写入 socket 的字节
pub fn encode(frame: &Frame) -> Result<Vec<u8>> {
    let body = frame.encode_to_vec();
    if body.len() > MAX_FRAME {
        return Err(Error::Codec(format!(
            "帧过大：{} 字节，上限 {}",
            body.len(),
            MAX_FRAME
        )));
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

pub async fn write_frame<W>(w: &mut W, frame: &Frame) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    let buf = encode(frame)?;
    w.write_all(&buf).await?;
    w.flush().await?;
    Ok(())
}

/// 读一帧。对端正常关闭返回 `Ok(None)`，半包/畸形长度返回错误。
pub async fn read_frame<R>(r: &mut R) -> Result<Option<Frame>>
where
    R: AsyncRead + Unpin,
{
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(Error::Io(e)),
    }

    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 {
        return Err(Error::Codec("收到空帧".into()));
    }
    if len > MAX_FRAME {
        return Err(Error::Codec(format!("帧长度越界：{len}")));
    }

    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;

    let frame =
        Frame::decode(&body[..]).map_err(|e| Error::Codec(format!("protobuf 解析失败：{e}")))?;
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::v1::{frame, Hello, Platform, SessionMode};

    fn hello_frame(name: &str) -> Frame {
        Frame {
            ver: 1,
            stream_id: 0,
            body: Some(frame::Body::Hello(Hello {
                device_id: vec![1, 2, 3, 4],
                home_id: vec![9, 9],
                name: name.to_string(),
                platform: Platform::Windows as i32,
                protocol_version: "1.0".into(),
                features: vec!["segment".into()],
                spaces: vec![],
                mode: SessionMode::SessionSync as i32,
            })),
        }
    }

    #[tokio::test]
    async fn roundtrip_over_duplex() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let sent = hello_frame("电脑 A");
        tokio::spawn(async move {
            write_frame(&mut a, &sent).await.unwrap();
        });

        let got = read_frame(&mut b).await.unwrap().expect("应有帧");
        match got.body.unwrap() {
            frame::Body::Hello(h) => assert_eq!(h.name, "电脑 A"),
            _ => panic!("类型不对"),
        }
    }

    #[tokio::test]
    async fn eof_returns_none() {
        let (a, mut b) = tokio::io::duplex(64);
        drop(a);
        assert!(read_frame(&mut b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn oversized_length_rejected() {
        // 手工构造一个声明 2 MiB 的帧头，必须被拒绝而不是尝试分配
        let (mut a, mut b) = tokio::io::duplex(64);
        tokio::spawn(async move {
            let _ = a.write_all(&(2 * 1024 * 1024u32).to_be_bytes()).await;
            let _ = a.flush().await;
        });
        let err = read_frame(&mut b).await;
        assert!(err.is_err());
    }

    #[test]
    fn encode_rejects_oversized() {
        let mut f = hello_frame("x");
        if let Some(frame::Body::Hello(h)) = &mut f.body {
            h.name = "a".repeat(MAX_FRAME + 10);
        }
        assert!(encode(&f).is_err());
    }
}
