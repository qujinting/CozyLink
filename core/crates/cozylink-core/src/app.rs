//! 应用层用例：把"打开库 / 加入空间 / 发消息 / 读时间线"这些动作从 UI 与 CLI 里抽出来。
//!
//! 为什么单独一层：Flutter 通过 FFI 只能调到这里，CLI 也调这里，
//! 两条入口共用同一份语义，不会出现"CLI 能发、App 发出去的事件格式不一样"。

use crate::crypto::DeviceIdentity;
use crate::event::{build, text_payload, EventDraft};
use crate::proto::v1::EventType;
use crate::space::{self, DerivedSpace};
use crate::store::{now_ms, Store};

use crate::error::{Error, Result};

/// 本地身份：设备密钥 + Home（一个人的多台设备共享）
pub struct Identity {
    pub device: DeviceIdentity,
    pub home: [u8; 8],
}

/// 空间视图：给 UI 直接用的形态
#[derive(Debug, Clone)]
pub struct SpaceView {
    pub id: [u8; 8],
    pub code: String,
    pub name: String,
}

/// 消息视图
#[derive(Debug, Clone)]
pub struct MessageView {
    pub event_id: Vec<u8>,
    pub ts_ms: i64,
    pub kind: String,
    pub body: String,
    /// 发送方 device_id（hex）
    pub sender: String,
    // ---- 附件字段（文本消息为 None / 空串）----
    pub blob_hash: Option<Vec<u8>>,
    pub blob_size: Option<i64>,
    pub file_name: String,
    pub mime: String,
    /// 附件的唯一合法来源设备
    pub origin_device: Option<Vec<u8>>,
    /// 本机已持有实体时的本地路径
    pub local_path: Option<String>,
    /// 图片缩略图的哈希（非图片为空）；缩略图随消息自动拉取
    pub thumb_hash: Option<Vec<u8>>,
    /// 缩略图在本机时的路径
    pub thumb_path: Option<String>,
    /// 图片的模糊预览（blurhash）：缩略图还没到手时先显示这个
    pub blurhash: String,
    // ---- 段信息：界面靠它画"以下为 X 独立记录"的分隔条 ----
    /// 所属段（hex）
    pub segment_id: String,
    /// 段起始时间；同一段内的消息共享，分隔条用它显示"从哪天开始"
    pub segment_start_ts: i64,
}

pub struct Service {
    store: Store,
    /// 当前已加载的空间（码 → 派生结果）
    spaces: Vec<(DerivedSpace, String)>,
    pub identity: Identity,
    /// 附件实体落盘根目录（`<db 所在目录>/blobs`）
    blobs_root: std::path::PathBuf,
}

impl Service {
    /// 打开数据库并恢复身份与已加入的空间。
    pub fn open(db: impl AsRef<std::path::Path>) -> Result<Self> {
        let db = db.as_ref().to_path_buf();
        let blobs_root = db
            .parent()
            .map(|d| d.join("blobs"))
            .unwrap_or_else(|| std::path::PathBuf::from("blobs"));
        let store = Store::open(&db)?;
        let device = load_identity(&store)?;
        let home = load_home(&store)?;

        let mut spaces = Vec::new();
        for row in store.list_spaces()? {
            // 码存在库里，密钥由码派生，所以重启后无需再输码
            let d = space::derive_normalized(&row.code_norm);
            spaces.push((d, row.name));
        }

        Ok(Self {
            store,
            spaces,
            identity: Identity { device, home },
            blobs_root,
        })
    }

    /// 附件实体根目录（缩略图也写在这里的子目录）
    pub fn blobs_root(&self) -> &std::path::Path {
        &self.blobs_root
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }

    pub fn device_id(&self) -> [u8; 8] {
        self.identity.device.device_id()
    }

    pub fn home_id(&self) -> [u8; 8] {
        self.identity.home
    }

    pub fn spaces(&self) -> Vec<SpaceView> {
        self.spaces
            .iter()
            .map(|(d, name)| SpaceView {
                id: d.space_id,
                code: d.normalized.clone(),
                name: name.clone(),
            })
            .collect()
    }

    pub fn space(&self, id: &[u8]) -> Option<&DerivedSpace> {
        self.spaces
            .iter()
            .find(|(d, _)| d.space_id[..] == *id)
            .map(|(d, _)| d)
    }

    /// 输码即加入（码即身份，无需任何人放行）。重复加入只是改名字。
    pub fn add_space(&mut self, code: &str, name: &str) -> Result<SpaceView> {
        let d = space::derive(code)?;
        let name = if name.trim().is_empty() {
            "未命名空间".to_string()
        } else {
            name.trim().to_string()
        };
        self.store.ensure_space(&d, &name)?;

        match self
            .spaces
            .iter_mut()
            .find(|(s, _)| s.space_id == d.space_id)
        {
            Some(slot) => slot.1 = name.clone(),
            None => self.spaces.push((d.clone(), name.clone())),
        }

        // 只打 space_id 前缀：码就是密钥，进日志等于泄露
        log::info!(
            "加入空间 {}（共 {} 个）",
            hex::encode(&d.space_id[..4]),
            self.spaces.len()
        );

        Ok(SpaceView {
            id: d.space_id,
            code: d.normalized,
            name,
        })
    }

    /// 本机在该空间使用的段：首次写入时随机生成并记住，
    /// 保证同一台设备的连续消息落在同一段里（合并时才不会碎成多块）。
    fn local_segment(&mut self, d: &DerivedSpace) -> Result<Vec<u8>> {
        use rand::RngCore;
        let key = format!("segment:{}", d.space_id_hex());
        let seg = match self.store.get_setting(&key)? {
            Some(h) => hex::decode(h)?,
            None => {
                let mut s = vec![0u8; 16];
                rand::thread_rng().fill_bytes(&mut s);
                self.store.put_setting(&key, &hex::encode(&s))?;
                s
            }
        };
        self.store
            .ensure_segment(&seg, &d.space_id, b"placeholder", now_ms())?;
        Ok(seg)
    }

    /// 发一条文本。先落库再返回，网络推送由调用方决定（即时或下次相遇）。
    pub fn send_text(&mut self, space_id: &[u8], text: &str) -> Result<MessageView> {
        let d = self
            .space(space_id)
            .ok_or_else(|| Error::Codec("空间不存在，先加入空间".into()))?
            .clone();

        let seg = self.local_segment(&d)?;
        let lamport = self.store.max_lamport(&d.space_id)? + 1;
        let ev = build(
            &d.space_key,
            &self.identity.device,
            EventDraft {
                space_id: &d.space_id,
                segment_id: &seg,
                home_id: &self.identity.home,
                lamport,
                ts_ms: now_ms(),
                etype: EventType::EventMessage,
                payload: text_payload(text, None),
                parents: vec![],
            },
        )?;
        self.store.insert_text_event(&ev, text)?;

        Ok(MessageView {
            event_id: ev.id.clone(),
            ts_ms: ev.ts_ms,
            kind: "text".into(),
            body: text.to_string(),
            sender: hex::encode(self.device_id()),
            blob_hash: None,
            blob_size: None,
            file_name: String::new(),
            mime: String::new(),
            origin_device: None,
            local_path: None,
            thumb_hash: None,
            thumb_path: None,
            blurhash: String::new(),
            segment_id: hex::encode(&ev.segment_id),
            // 刚写入的段一定存在；查不到就退回本条时间，别让界面因为查库失败而空白
            segment_start_ts: self
                .store
                .segment_start_ts(&ev.segment_id)?
                .unwrap_or(ev.ts_ms),
        })
    }

    /// 发一个文件：实体留在本机，事件里只带引用。
    ///
    /// 必须异步：要边读边算 BLAKE3，不能把整个文件读进内存。
    pub async fn send_media(
        &mut self,
        space_id: &[u8],
        path: &std::path::Path,
        name: Option<&str>,
        mime: Option<&str>,
    ) -> Result<MessageView> {
        let d = self
            .space(space_id)
            .ok_or_else(|| Error::Codec("空间不存在，先加入空间".into()))?
            .clone();

        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err(Error::Codec("只能发送普通文件".into()));
        }
        let size = meta.len();

        let file_name = name
            .map(|s| s.to_string())
            .or_else(|| path.file_name().map(|s| s.to_string_lossy().to_string()))
            .unwrap_or_else(|| "file".into());
        // 没给 mime 就按扩展名猜：猜成二进制不会错，但图片就没有缩略图了
        let mime = mime
            .map(|s| s.to_string())
            .unwrap_or_else(|| crate::media::guess_mime(&file_name).to_string());

        let hash = crate::transfer::hash_file(path).await?;
        log::info!(
            "登记附件 {}（{}，{} 字节）",
            hex::encode(&hash[..4]),
            file_name,
            size
        );
        self.store
            .upsert_blob(&hash, size, &mime, &file_name, "original", 0, 0, "")?;
        self.store
            .register_blob_source(&hash, &self.device_id(), path, true)?;

        // 图片额外做一份缩略图：它随消息自动同步，对方不用点就能看到大致内容
        let (thumb_hash, thumb_w, thumb_h, blurhash) =
            self.build_thumb(path, &mime, &file_name).await?;
        // kind 决定接收端把它当图片还是普通文件（同步时按这个值落库）
        let (kind, blob_kind) = if crate::media::is_thumbable(&mime) {
            ("image", crate::proto::v1::BlobKind::BlobImage)
        } else if mime.starts_with("video/") {
            ("video", crate::proto::v1::BlobKind::BlobVideo)
        } else if mime.starts_with("audio/") {
            ("audio", crate::proto::v1::BlobKind::BlobAudio)
        } else {
            ("file", crate::proto::v1::BlobKind::BlobFile)
        };

        let seg = self.local_segment(&d)?;
        let payload = crate::proto::v1::MsgPayload {
            body: Some(crate::proto::v1::msg_payload::Body::Media(
                crate::proto::v1::MsgMedia {
                    blob_hash: hash.clone(),
                    size,
                    mime: mime.clone(),
                    name: file_name.clone(),
                    origin_device: self.device_id().to_vec(),
                    kind: blob_kind as i32,
                    thumb_hash: thumb_hash.clone(),
                    blurhash: blurhash.clone(),
                    width: thumb_w as u32,
                    height: thumb_h as u32,
                    reply_to: vec![],
                },
            )),
        };

        let lamport = self.store.max_lamport(&d.space_id)? + 1;
        let ev = crate::event::build(
            &d.space_key,
            &self.identity.device,
            crate::event::EventDraft {
                space_id: &d.space_id,
                segment_id: &seg,
                home_id: &self.identity.home,
                lamport,
                ts_ms: now_ms(),
                etype: crate::proto::v1::EventType::EventMessage,
                payload,
                parents: vec![],
            },
        )?;

        self.store.insert_event(&ev)?;
        self.store.insert_media_message(
            &ev,
            kind,
            &hash,
            &thumb_hash,
            &blurhash,
            size as i64,
            &mime,
            &file_name,
            &self.device_id(),
        )?;

        let thumb_path = if thumb_hash.is_empty() {
            None
        } else {
            self.store
                .local_path_any(&thumb_hash)
                .ok()
                .flatten()
                .map(|p| p.display().to_string())
        };

        Ok(MessageView {
            event_id: ev.id.clone(),
            ts_ms: ev.ts_ms,
            kind: kind.into(),
            body: String::new(),
            sender: hex::encode(self.device_id()),
            blob_hash: Some(hash),
            blob_size: Some(size as i64),
            file_name,
            mime,
            origin_device: Some(self.device_id().to_vec()),
            local_path: Some(path.display().to_string()),
            thumb_hash: if thumb_hash.is_empty() {
                None
            } else {
                Some(thumb_hash)
            },
            thumb_path,
            blurhash,
            segment_id: hex::encode(&ev.segment_id),
            segment_start_ts: self
                .store
                .segment_start_ts(&ev.segment_id)?
                .unwrap_or(ev.ts_ms),
        })
    }

    /// 生成缩略图并落盘登记，返回 `(hash, 原图宽, 原图高, blurhash)`。
    ///
    /// 不是图片、解不开都返回空值——按普通附件处理，不能让一张坏图阻断发送。
    async fn build_thumb(
        &self,
        path: &std::path::Path,
        mime: &str,
        file_name: &str,
    ) -> Result<(Vec<u8>, u64, u64, String)> {
        if !crate::media::is_thumbable(mime) {
            return Ok((Vec::new(), 0, 0, String::new()));
        }

        let src = path.to_path_buf();
        // 解码 + 缩放是纯 CPU 活，别占住引擎线程
        let made = tokio::task::spawn_blocking(move || crate::media::make_thumb(&src))
            .await
            .map_err(|e| Error::Codec(format!("缩略图任务失败：{e}")))?;

        let Some(t) = made? else {
            return Ok((Vec::new(), 0, 0, String::new()));
        };

        let hash = blake3::hash(&t.data).as_bytes().to_vec();
        let dir = self.blobs_root.join("thumbs");
        tokio::fs::create_dir_all(&dir).await?;
        let out = dir.join(format!("{}.jpg", hex::encode(&hash)));
        tokio::fs::write(&out, &t.data).await?;

        self.store.upsert_blob(
            &hash,
            t.data.len() as u64,
            crate::media::THUMB_MIME,
            &format!("{file_name}.thumb"),
            "thumb",
            t.width,
            t.height,
            &t.blurhash,
        )?;
        self.store
            .register_blob_source(&hash, &self.device_id(), &out, true)?;
        log::info!(
            "缩略图 {}：{} 字节（原图 {}×{}，blurhash {}）",
            hex::encode(&hash[..4]),
            t.data.len(),
            t.width,
            t.height,
            t.blurhash
        );
        Ok((hash, t.width as u64, t.height as u64, t.blurhash))
    }

    /// 本机是否已持有该实体（任意登记设备名下）
    pub fn local_path_any(&self, hash: &[u8]) -> Result<Option<std::path::PathBuf>> {
        self.store.local_path_any(hash)
    }

    /// 最近 `limit` 条消息（按时间线顺序返回，即"段整块 + 段内顺序"）
    pub fn messages(&self, space_id: &[u8], limit: usize) -> Result<Vec<MessageView>> {
        let rows = self.store.timeline(space_id)?;
        let skip = rows.len().saturating_sub(limit);
        let mut out: Vec<MessageView> = rows
            .into_iter()
            .skip(skip)
            .map(|r| MessageView {
                event_id: r.event_id,
                ts_ms: r.ts_ms,
                kind: r.kind,
                body: r.body,
                sender: r.sender_device,
                blob_hash: r.blob_hash,
                blob_size: r.blob_size,
                file_name: r.file_name,
                mime: r.mime,
                origin_device: r.origin_device,
                local_path: None,
                thumb_hash: r.thumb_hash,
                thumb_path: None,
                blurhash: r.blurhash,
                segment_id: hex::encode(&r.segment_id),
                segment_start_ts: r.segment_start_ts,
            })
            .collect::<Vec<_>>();

        // 附件是否已在本地，逐条补上（列表通常几十条，查一次的开销可接受）
        for m in &mut out {
            if let Some(h) = &m.blob_hash {
                if let Ok(Some(p)) = self.store.local_path_any(h) {
                    m.local_path = Some(p.display().to_string());
                }
            }
            if let Some(h) = &m.thumb_hash {
                if let Ok(Some(p)) = self.store.local_path_any(h) {
                    m.thumb_path = Some(p.display().to_string());
                }
            }
        }
        Ok(out)
    }

    /// 全空间搜索（正文 + 文件名），按时间倒序返回。
    pub fn search(
        &self,
        space_id: &[u8],
        query: &str,
        limit: usize,
    ) -> Result<Vec<MessageView>> {
        let rows = self.store.search_messages(space_id, query, limit)?;
        let mut out: Vec<MessageView> = rows
            .into_iter()
            .map(|r| MessageView {
                event_id: r.event_id,
                ts_ms: r.ts_ms,
                kind: r.kind,
                body: r.body,
                sender: r.sender_device,
                blob_hash: r.blob_hash,
                blob_size: r.blob_size,
                file_name: r.file_name,
                mime: r.mime,
                origin_device: r.origin_device,
                local_path: None,
                thumb_hash: r.thumb_hash,
                thumb_path: None,
                blurhash: r.blurhash,
                segment_id: hex::encode(&r.segment_id),
                segment_start_ts: r.segment_start_ts,
            })
            .collect();
        // 附件是否在手：界面上要区分"能直接打开"和"还得回源"
        for m in &mut out {
            if let Some(h) = &m.blob_hash {
                if let Ok(Some(p)) = self.store.local_path_any(h) {
                    m.local_path = Some(p.display().to_string());
                }
            }
            if let Some(h) = &m.thumb_hash {
                if let Ok(Some(p)) = self.store.local_path_any(h) {
                    m.thumb_path = Some(p.display().to_string());
                }
            }
        }
        Ok(out)
    }

    /// 一条事件（用于发送后推送）
    pub fn event(&self, id: &[u8]) -> Result<Option<crate::proto::v1::Event>> {
        self.store.get_event(id)
    }
}

fn load_identity(store: &Store) -> Result<DeviceIdentity> {
    if let Some(h) = store.get_setting("device_seed")? {
        let bytes = hex::decode(h).map_err(|e| Error::Codec(format!("device_seed 损坏：{e}")))?;
        let seed: [u8; 32] = bytes
            .try_into()
            .map_err(|_| Error::Codec("device_seed 长度错误".into()))?;
        return Ok(DeviceIdentity::from_seed(&seed));
    }
    let id = DeviceIdentity::generate();
    store.put_setting("device_seed", &hex::encode(id.seed()))?;
    Ok(id)
}

fn load_home(store: &Store) -> Result<[u8; 8]> {
    if let Some(h) = store.get_setting("home_id")? {
        let bytes = hex::decode(h)?;
        if let Ok(v) = <[u8; 8]>::try_from(bytes.as_slice()) {
            return Ok(v);
        }
    }
    use rand::RngCore;
    let mut home = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut home);
    store.put_setting("home_id", &hex::encode(home))?;
    Ok(home)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("czl-app-{tag}-{}.db", std::process::id()));
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", p.display(), s));
        }
        p
    }

    #[test]
    fn identity_survives_reopen() {
        let db = tmp("id");
        let a = Service::open(&db).unwrap();
        let id1 = a.device_id();
        let home1 = a.home_id();
        drop(a);

        let b = Service::open(&db).unwrap();
        assert_eq!(b.device_id(), id1, "设备身份不能每次启动都变");
        assert_eq!(b.home_id(), home1);
    }

    #[test]
    fn add_space_can_be_reopened_by_code() {
        let db = tmp("space");
        let mut s = Service::open(&db).unwrap();
        let v = s.add_space("K7M9-XD4B", "家").unwrap();
        drop(s);

        // 重启后不需要再输码：库里存了归一化码
        let s = Service::open(&db).unwrap();
        let list = s.spaces();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, v.id);
        assert_eq!(list[0].name, "家");
        assert!(s.space(&v.id).is_some(), "重启后应能直接用它发消息");
    }

    #[test]
    fn send_text_appends_in_order() {
        let db = tmp("send");
        let mut s = Service::open(&db).unwrap();
        let v = s.add_space("K7M9-XD4B", "家").unwrap();
        s.send_text(&v.id, "第一条").unwrap();
        s.send_text(&v.id, "第二条").unwrap();

        let msgs = s.messages(&v.id, 10).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].body, "第二条");
        assert_eq!(msgs[1].sender, hex::encode(s.device_id()));

        // limit 取最近 N 条
        let last = s.messages(&v.id, 1).unwrap();
        assert_eq!(last[0].body, "第二条");
    }

    #[test]
    fn send_to_unknown_space_fails() {
        let db = tmp("unknown");
        let mut s = Service::open(&db).unwrap();
        let err = s.send_text(&[9u8; 8], "hi").unwrap_err();
        assert!(format!("{err}").contains("先加入空间"));
    }
}
