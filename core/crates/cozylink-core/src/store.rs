//! SQLite 持久化。
//!
//! 关键约定：`event` 是唯一事实来源，`message` 是解密后的投影。
//! 展示顺序由 `segment` 决定：段间按 `start_ts`，段内按 `ts_ms` / `lamport`。
//! 这样同码合并时是"整段拼接"，不会把两段无关对话交错。

use rusqlite::{params, Connection};
use std::path::Path;

use crate::error::Result;
use crate::proto::v1::Event;
use crate::space::DerivedSpace;

const MIGRATION: &str = include_str!("../../../migrations/0001_init.sql");

pub struct Store {
    conn: Connection,
}

#[derive(Debug, Clone)]
pub struct TimelineRow {
    /// 事件 id，UI 用作列表 key
    pub event_id: Vec<u8>,
    pub segment_id: Vec<u8>,
    pub segment_start_ts: i64,
    pub ts_ms: i64,
    pub kind: String,
    pub body: String,
    pub sender_device: String,
    /// 附件消息才有：内容哈希（本地是否持有要另查 `blob_source`）
    pub blob_hash: Option<Vec<u8>>,
    /// 图片缩略图哈希（随消息自动拉取的那份）
    pub thumb_hash: Option<Vec<u8>>,
    /// 模糊预览（blurhash）。缩略图没到手时靠它占位
    pub blurhash: String,
    pub blob_size: Option<i64>,
    pub file_name: String,
    pub mime: String,
    /// 附件的唯一合法来源设备；为空表示不是附件消息
    pub origin_device: Option<Vec<u8>>,
}

/// 空间行
#[derive(Debug, Clone)]
pub struct SpaceRow {
    pub id: Vec<u8>,
    pub code_norm: String,
    pub name: String,
    pub created_at: i64,
}

/// 段水位：同步时用来算差异
#[derive(Debug, Clone)]
pub struct SegmentSummary {
    pub segment_id: Vec<u8>,
    pub lamport_hi: u64,
}

/// 附件元数据（不含实体）
#[derive(Debug, Clone)]
pub struct BlobMeta {
    pub size: u64,
    pub mime: String,
    pub name: String,
    pub role: String,
}

/// 消息里的附件引用
#[derive(Debug, Clone)]
pub struct MediaRef {
    pub blob_hash: Vec<u8>,
    pub origin_device: Vec<u8>,
    pub file_name: String,
    pub size: u64,
}

/// 传输记录：同一 blob + 对端 + 方向只有一条，中断了就靠它续传
#[derive(Debug, Clone)]
pub struct TransferRow {
    pub blob_hash: Vec<u8>,
    pub peer_device: Vec<u8>,
    pub direction: String,
    pub total: u64,
    pub done: u64,
    pub state: String,
    pub updated_at: i64,
}

fn row_to_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<Event> {
    let parents_csv: String = r.get(6)?;
    let parents = if parents_csv.is_empty() {
        Vec::new()
    } else {
        parents_csv
            .split(',')
            .filter_map(|s| hex::decode(s).ok())
            .collect()
    };
    Ok(Event {
        id: r.get(0)?,
        space_id: r.get(1)?,
        segment_id: r.get(2)?,
        author_device: r.get(3)?,
        author_home: r.get(4)?,
        lamport: r.get::<_, i64>(5)? as u64,
        parents,
        r#type: r.get(7)?,
        payload: r.get(8)?,
        nonce: r.get(9)?,
        sig: r.get(10)?,
        ts_ms: r.get(11)?,
    })
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::prepare(conn)
    }

    pub fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::prepare(conn)
    }

    fn prepare(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        conn.pragma_update(None, "synchronous", "NORMAL").ok();
        // 同一进程会有多个连接（UI 一个、每个网络会话一个），写冲突靠它排队而不是报 BUSY
        conn.busy_timeout(std::time::Duration::from_secs(5)).ok();
        conn.execute_batch(MIGRATION)?;
        // 0001 之后新增的列：`CREATE TABLE IF NOT EXISTS` 对老库不起作用，得单独补
        ensure_column(&conn, "message", "blurhash", "TEXT")?;
        Ok(Self { conn })
    }

    pub fn table_count(&self) -> Result<i64> {
        let n = self.conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table'",
            [],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// 本地已加入的空间。`code_norm` 存的是归一化码，用于重建 `space_key`。
    pub fn list_spaces(&self) -> Result<Vec<SpaceRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, code_norm, name, created_at FROM space ORDER BY created_at ASC")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(SpaceRow {
                    id: r.get(0)?,
                    code_norm: r.get(1)?,
                    name: r.get(2)?,
                    created_at: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 写入（或补齐）一个空间
    pub fn ensure_space(&self, d: &DerivedSpace, name: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO space(id, code_norm, name, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO NOTHING",
            params![&d.space_id[..], d.normalized, name, now_ms(),],
        )?;
        Ok(())
    }

    pub fn ensure_segment(
        &self,
        segment_id: &[u8],
        space_id: &[u8],
        genesis_event: &[u8],
        start_ts: i64,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO segment(id, space_id, genesis_event, start_ts, event_count)
             VALUES (?1, ?2, ?3, ?4, 0)
             ON CONFLICT(id) DO NOTHING",
            params![segment_id, space_id, genesis_event, start_ts],
        )?;
        Ok(())
    }

    /// 幂等写入事件。返回 false 表示已存在（同步时重复收到）
    pub fn insert_event(&mut self, ev: &Event) -> Result<bool> {
        let parents = ev
            .parents
            .iter()
            .map(hex::encode)
            .collect::<Vec<_>>()
            .join(",");

        let n = self.conn.execute(
            "INSERT INTO event(id, space_id, segment_id, author_device, author_home,
                               lamport, parents, type, payload, nonce, sig, ts_ms, received_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
             ON CONFLICT(id) DO NOTHING",
            params![
                &ev.id,
                &ev.space_id,
                &ev.segment_id,
                &ev.author_device,
                &ev.author_home,
                ev.lamport as i64,
                parents,
                ev.r#type,
                &ev.payload,
                &ev.nonce,
                &ev.sig,
                ev.ts_ms,
                now_ms(),
            ],
        )?;

        if n > 0 {
            self.conn.execute(
                "UPDATE segment SET event_count = event_count + 1,
                                   end_ts = max(coalesce(end_ts, 0), ?2)
                 WHERE id = ?1",
                params![&ev.segment_id, ev.ts_ms],
            )?;
        }
        Ok(n > 0)
    }

    /// 消息投影。文本类事件才有 body。
    pub fn insert_message(&self, ev: &Event, kind: &str, body: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO message(event_id, space_id, segment_id, sender_home, sender_device,
                                 kind, body, ts_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(event_id) DO NOTHING",
            params![
                &ev.id,
                &ev.space_id,
                &ev.segment_id,
                &ev.author_home,
                &ev.author_device,
                kind,
                body,
                ev.ts_ms,
            ],
        )?;
        Ok(())
    }

    /// 带附件引用的消息投影
    #[allow(clippy::too_many_arguments)]
    pub fn insert_media_message(
        &self,
        ev: &Event,
        kind: &str,
        blob_hash: &[u8],
        thumb_hash: &[u8],
        blurhash: &str,
        size: i64,
        mime: &str,
        file_name: &str,
        origin_device: &[u8],
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO message(event_id, space_id, segment_id, sender_home, sender_device,
                                 kind, blob_hash, thumb_hash, blurhash, blob_size, mime, file_name,
                                 origin_device, ts_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(event_id) DO NOTHING",
            params![
                &ev.id,
                &ev.space_id,
                &ev.segment_id,
                &ev.author_home,
                &ev.author_device,
                kind,
                blob_hash,
                thumb_hash,
                blurhash,
                size,
                mime,
                file_name,
                origin_device,
                ev.ts_ms,
            ],
        )?;
        Ok(())
    }

    /// 按"段间整块、段内顺序"返回时间线
    pub fn timeline(&self, space_id: &[u8]) -> Result<Vec<TimelineRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT m.event_id, m.segment_id, s.start_ts, m.ts_ms, m.kind,
                    coalesce(m.body, ''), lower(hex(m.sender_device)),
                    m.blob_hash, m.thumb_hash, coalesce(m.blurhash, ''), m.blob_size,
                    coalesce(m.file_name, ''), coalesce(m.mime, ''), m.origin_device
             FROM message m
             JOIN segment s ON s.id = m.segment_id
             WHERE m.space_id = ?1
             ORDER BY s.start_ts ASC, m.ts_ms ASC, m.rowid ASC",
        )?;

        let rows = stmt
            .query_map(params![space_id], |r| {
                Ok(TimelineRow {
                    event_id: r.get(0)?,
                    segment_id: r.get(1)?,
                    segment_start_ts: r.get(2)?,
                    ts_ms: r.get(3)?,
                    kind: r.get(4)?,
                    body: r.get(5)?,
                    sender_device: r.get(6)?,
                    // 附件消息才有下面几列；文本消息是 NULL
                    blob_hash: r.get(7)?,
                    thumb_hash: r.get(8)?,
                    blurhash: r.get(9)?,
                    blob_size: r.get(10)?,
                    file_name: r.get(11)?,
                    mime: r.get(12)?,
                    origin_device: r.get(13)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 全文搜索：正文走 FTS，文件名走 LIKE（FTS 只索引 `body`）。
    ///
    /// 分词器是 trigram，`MATCH` 至少要 3 个字符，因此：
    /// - 查询里**任一**词少于 3 字（"火锅"、"8MB"）就整条退化成 LIKE 扫描——
    ///   trigram 对 2 字串产生不了三元组，硬走 FTS 会静默返回空
    /// - 有 `_` / `%` 时 LIKE 要转义，否则用户搜 "%" 会把整库捞出来
    ///
    /// 结果按时间**倒序**：搜历史时最近的那条通常就是想要的。
    pub fn search_messages(
        &self,
        space_id: &[u8],
        query: &str,
        limit: usize,
    ) -> Result<Vec<TimelineRow>> {
        let q = query.trim();
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let tokens: Vec<&str> = q.split_whitespace().collect();
        let use_fts = tokens.iter().all(|t| t.chars().count() >= 3);
        // FTS 的查询串要自己加引号：用户输入里的 - " * 都是 FTS 语法符号
        let match_expr = tokens
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" ");
        let like = format!("%{}%", escape_like(q));

        let sql = format!(
            "SELECT m.event_id, m.segment_id, s.start_ts, m.ts_ms, m.kind,
                    coalesce(m.body, ''), lower(hex(m.sender_device)),
                    m.blob_hash, m.thumb_hash, coalesce(m.blurhash, ''), m.blob_size,
                    coalesce(m.file_name, ''), coalesce(m.mime, ''), m.origin_device
             FROM message m
             JOIN segment s ON s.id = m.segment_id
             WHERE m.space_id = ?1
               AND ({body_hit} OR m.file_name LIKE ?3 ESCAPE '\\')
             ORDER BY s.start_ts DESC, m.ts_ms DESC, m.rowid DESC
             LIMIT ?4",
            body_hit = if use_fts {
                "m.rowid IN (SELECT rowid FROM message_fts WHERE message_fts MATCH ?2)"
            } else {
                "m.body LIKE ?3 ESCAPE '\\'"
            }
        );

        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt
            .query_map(params![space_id, match_expr, like, limit as i64], |r| {
                Ok(TimelineRow {
                    event_id: r.get(0)?,
                    segment_id: r.get(1)?,
                    segment_start_ts: r.get(2)?,
                    ts_ms: r.get(3)?,
                    kind: r.get(4)?,
                    body: r.get(5)?,
                    sender_device: r.get(6)?,
                    blob_hash: r.get(7)?,
                    thumb_hash: r.get(8)?,
                    blurhash: r.get(9)?,
                    blob_size: r.get(10)?,
                    file_name: r.get(11)?,
                    mime: r.get(12)?,
                    origin_device: r.get(13)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 段的起始时间（界面用它画"以下为 X 在 T 独立记录"）。段不存在时返回 None。
    pub fn segment_start_ts(&self, segment_id: &[u8]) -> Result<Option<i64>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT start_ts FROM segment WHERE id = ?1")?;
        let mut rows = stmt.query(params![segment_id])?;
        Ok(match rows.next()? {
            Some(r) => Some(r.get(0)?),
            None => None,
        })
    }

    pub fn segment_count(&self, space_id: &[u8]) -> Result<i64> {
        let n = self.conn.query_row(
            "SELECT count(*) FROM segment WHERE space_id = ?1",
            params![space_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// 只保留本地最近一次 lamport，用于新事件递增
    pub fn max_lamport(&self, space_id: &[u8]) -> Result<u64> {
        // coalesce 保证空表也返回 0，避免 NULL 触发 InvalidColumnType
        let v: i64 = self.conn.query_row(
            "SELECT coalesce(max(lamport), 0) FROM event WHERE space_id = ?1",
            params![space_id],
            |r| r.get(0),
        )?;
        Ok(v as u64)
    }

    pub fn insert_text_event(&mut self, ev: &Event, body: &str) -> Result<()> {
        if self.insert_event(ev)? {
            self.insert_message(ev, "text", Some(body))?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ 增量同步

    /// 每个段当前的水位（最高 lamport）。同步时只交换这个，不交换事件 id。
    pub fn summary(&self, space_id: &[u8]) -> Result<Vec<SegmentSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, coalesce(max(e.lamport), 0)
             FROM segment s
             LEFT JOIN event e ON e.segment_id = s.id
             WHERE s.space_id = ?1
             GROUP BY s.id
             ORDER BY s.start_ts ASC",
        )?;
        let rows = stmt
            .query_map(params![space_id], |r| {
                Ok(SegmentSummary {
                    segment_id: r.get(0)?,
                    lamport_hi: r.get::<_, i64>(1)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 取某段中 lamport 大于水位的事件，按 lamport 升序
    pub fn events_since(
        &self,
        space_id: &[u8],
        segment_id: &[u8],
        from_lamport_exclusive: u64,
        limit: usize,
    ) -> Result<Vec<Event>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, space_id, segment_id, author_device, author_home,
                    lamport, parents, type, payload, nonce, sig, ts_ms
             FROM event
             WHERE space_id = ?1 AND segment_id = ?2 AND lamport > ?3
             ORDER BY lamport ASC
             LIMIT ?4",
        )?;
        let rows = stmt
            .query_map(
                params![
                    space_id,
                    segment_id,
                    from_lamport_exclusive as i64,
                    limit as i64
                ],
                row_to_event,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get_event(&self, id: &[u8]) -> Result<Option<Event>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, space_id, segment_id, author_device, author_home,
                    lamport, parents, type, payload, nonce, sig, ts_ms
             FROM event WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map(params![id], row_to_event)?;
        match rows.next() {
            Some(Ok(ev)) => Ok(Some(ev)),
            Some(Err(e)) => Err(e.into()),
            None => Ok(None),
        }
    }

    // ------------------------------------------------------------ 附件

    pub fn upsert_blob(
        &self,
        hash: &[u8],
        size: u64,
        mime: &str,
        name: &str,
        role: &str,
        width: u32,
        height: u32,
        blurhash: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO blob(hash, size, mime, name, role, width, height, blurhash)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(hash) DO NOTHING",
            params![
                hash,
                size as i64,
                mime,
                name,
                role,
                width as i64,
                height as i64,
                blurhash
            ],
        )?;
        Ok(())
    }

    pub fn register_blob_source(
        &self,
        hash: &[u8],
        device_id: &[u8],
        path: &std::path::Path,
        present: bool,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO blob_source(blob_hash, device_id, local_path, present, checked_at)
             VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(blob_hash, device_id) DO UPDATE SET
               local_path = excluded.local_path,
               present = excluded.present,
               checked_at = excluded.checked_at",
            params![
                hash,
                device_id,
                path.to_string_lossy(),
                present as i32,
                now_ms()
            ],
        )?;
        Ok(())
    }

    /// 本机可提供的实体路径（present=1 且是本设备）
    pub fn local_blob_path(
        &self,
        hash: &[u8],
        self_device: &[u8],
    ) -> Result<Option<std::path::PathBuf>> {
        let mut stmt = self.conn.prepare(
            "SELECT local_path FROM blob_source
             WHERE blob_hash = ?1 AND device_id = ?2 AND present = 1 AND local_path IS NOT NULL",
        )?;
        let mut rows = stmt.query_map(params![hash, self_device], |r| r.get::<_, String>(0))?;
        match rows.next() {
            Some(Ok(p)) => Ok(Some(std::path::PathBuf::from(p))),
            Some(Err(e)) => Err(e.into()),
            None => Ok(None),
        }
    }

    /// 本机是否已持有该实体的任意一份（不区分登记在哪个 device_id 名下）。
    /// UI 用它决定显示"下载"还是"打开"。
    pub fn local_path_any(&self, hash: &[u8]) -> Result<Option<std::path::PathBuf>> {
        let mut stmt = self.conn.prepare(
            "SELECT local_path FROM blob_source
             WHERE blob_hash = ?1 AND present = 1 AND local_path IS NOT NULL
             LIMIT 1",
        )?;
        let mut rows = stmt.query_map(params![hash], |r| r.get::<_, String>(0))?;
        match rows.next() {
            Some(Ok(p)) => {
                let path = std::path::PathBuf::from(&p);
                // 记录存在但文件被手工删了，也算没有
                Ok(if path.exists() { Some(path) } else { None })
            }
            Some(Err(e)) => Err(e.into()),
            None => Ok(None),
        }
    }

    pub fn blob_meta(&self, hash: &[u8]) -> Result<Option<BlobMeta>> {
        let mut stmt = self
            .conn
            .prepare("SELECT size, mime, name, role FROM blob WHERE hash = ?1")?;
        let mut rows = stmt.query_map(params![hash], |r| {
            Ok(BlobMeta {
                size: r.get::<_, i64>(0)? as u64,
                mime: r.get(1)?,
                name: r.get(2)?,
                role: r.get(3)?,
            })
        })?;
        match rows.next() {
            Some(Ok(m)) => Ok(Some(m)),
            Some(Err(e)) => Err(e.into()),
            None => Ok(None),
        }
    }

    /// 本空间内的媒体消息（附件引用），用于"哪些还没下载"
    pub fn media_messages(&self, space_id: &[u8]) -> Result<Vec<MediaRef>> {
        let mut stmt = self.conn.prepare(
            "SELECT blob_hash, origin_device, file_name, blob_size
             FROM message
             WHERE space_id = ?1 AND blob_hash IS NOT NULL",
        )?;
        let rows = stmt
            .query_map(params![space_id], |r| {
                Ok(MediaRef {
                    blob_hash: r.get(0)?,
                    origin_device: r.get(1)?,
                    file_name: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    size: r.get::<_, Option<i64>>(3)?.unwrap_or(0) as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    // ------------------------------------------------------------ 传输状态

    pub fn get_transfer_bitmap(
        &self,
        hash: &[u8],
        peer: &[u8],
        direction: &str,
    ) -> Result<Option<Vec<u8>>> {
        let mut stmt = self.conn.prepare(
            "SELECT bitmap FROM transfer
             WHERE blob_hash = ?1 AND peer_device = ?2 AND direction = ?3",
        )?;
        let mut rows = stmt.query_map(params![hash, peer, direction], |r| {
            r.get::<_, Option<Vec<u8>>>(0)
        })?;
        match rows.next() {
            Some(Ok(v)) => Ok(v),
            Some(Err(e)) => Err(e.into()),
            None => Ok(None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_transfer_state(
        &self,
        hash: &[u8],
        peer: &[u8],
        direction: &str,
        total: u64,
        done: u64,
        bitmap: &[u8],
        state: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO transfer(id, blob_hash, peer_device, direction, total_bytes,
                                  done_bytes, state, bitmap, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(blob_hash, peer_device, direction) DO UPDATE SET
               done_bytes = excluded.done_bytes,
               state = excluded.state,
               bitmap = excluded.bitmap,
               updated_at = excluded.updated_at",
            params![
                format!("{}-{}-{}", hex::encode(hash), hex::encode(peer), direction),
                hash,
                peer,
                direction,
                total as i64,
                done as i64,
                state,
                bitmap,
                now_ms()
            ],
        )?;
        Ok(())
    }

    pub fn clear_transfer(&self, hash: &[u8], peer: &[u8], direction: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM transfer WHERE blob_hash = ?1 AND peer_device = ?2 AND direction = ?3",
            params![hash, peer, direction],
        )?;
        Ok(())
    }

    /// 最近有动静的传输记录（含已中断的，用来在界面上提供"继续"）
    pub fn list_transfers(&self) -> Result<Vec<TransferRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT blob_hash, peer_device, direction, total_bytes, done_bytes, state, updated_at
             FROM transfer ORDER BY updated_at DESC LIMIT 200",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(TransferRow {
                    blob_hash: r.get(0)?,
                    peer_device: r.get(1)?,
                    direction: r.get(2)?,
                    total: r.get::<_, i64>(3)? as u64,
                    done: r.get::<_, i64>(4)? as u64,
                    state: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    // ------------------------------------------------------------ 设置

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT value FROM setting WHERE key = ?1")?;
        let mut rows = stmt.query_map(params![key], |r| r.get::<_, String>(0))?;
        match rows.next() {
            Some(Ok(v)) => Ok(Some(v)),
            Some(Err(e)) => Err(e.into()),
            None => Ok(None),
        }
    }

    pub fn put_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO setting(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// 按前缀列设置项。用于"上次连过的对端地址"这类平铺的键值。
    pub fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM setting WHERE key LIKE ?1 || '%'")?;
        let rows = stmt
            .query_map(params![prefix], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM setting WHERE key = ?1", params![key])?;
        Ok(())
    }
}

/// 给已存在的表补列。SQLite 没有 `ADD COLUMN IF NOT EXISTS`，只能先查 `pragma_table_info`。
fn ensure_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<()> {
    let exists: i64 = conn.query_row(
        "SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2",
        params![table, column],
        |r| r.get(0),
    )?;
    if exists == 0 {
        conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
        log::info!("迁移：{table} 补列 {column} {decl}");
    }
    Ok(())
}

/// 转义 LIKE 的通配符（配合 `ESCAPE '\'`）。不转义的话搜一个 `%` 会把整库捞出来。
fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DeviceIdentity;
    use crate::event::{build, text_payload, EventDraft};
    use crate::proto::v1::EventType;
    use crate::space::derive;

    #[test]
    fn migration_applies() {
        let s = Store::open_memory().unwrap();
        let n = s.table_count().unwrap();
        assert!(n > 15, "表数量异常：{n}");
    }

    /// 老版本建的库没有 `message.blurhash`：升级后必须能打开并自动补列，
    /// 否则用户一升级就"打不开数据库"。
    #[test]
    fn old_db_gets_blurhash_column() {
        let path = std::env::temp_dir().join(format!("czl-old-{}.db", std::process::id()));
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", path.display(), s));
        }
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE message (
                   event_id BLOB PRIMARY KEY, space_id BLOB NOT NULL, segment_id BLOB NOT NULL,
                   sender_home BLOB NOT NULL, sender_device BLOB NOT NULL, kind TEXT NOT NULL,
                   body TEXT, blob_hash BLOB, thumb_hash BLOB, blob_size INTEGER, mime TEXT,
                   file_name TEXT, origin_device BLOB, reply_to BLOB, ts_ms INTEGER NOT NULL,
                   recalled INTEGER NOT NULL DEFAULT 0);",
            )
            .unwrap();
        }

        // 打开即迁移：不能报错
        let s = Store::open(&path).unwrap();
        let n: i64 = s
            .conn
            .query_row(
                "SELECT count(*) FROM pragma_table_info('message') WHERE name = 'blurhash'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "blurhash 列没补上");
    }

    #[test]
    fn segment_merge_orders_blocks_not_interleaved() {
        let st = derive("K7M9XD4B").unwrap();
        let ident = DeviceIdentity::generate();
        let home = [1u8; 8];

        let mut store = Store::open_memory().unwrap();
        store.ensure_space(&st, "家").unwrap();

        // 段 A：10:00 起，两条
        store
            .ensure_segment(b"segA", &st.space_id, b"eA0", 1000)
            .unwrap();
        // 段 B：10:10 起（绝对时间与 A 重叠），一条
        store
            .ensure_segment(b"segB", &st.space_id, b"eB0", 1600)
            .unwrap();

        let mk = |seg: &'static [u8], body: &str, ts: i64, lamport: u64| EventDraft {
            space_id: &st.space_id,
            segment_id: seg,
            home_id: &home,
            lamport,
            ts_ms: ts,
            etype: EventType::EventMessage,
            payload: text_payload(body, None),
            parents: vec![],
        };

        for (seg, body, ts) in [
            (b"segA" as &[u8], "A-10:00", 1000i64),
            (b"segA", "A-10:30", 2800),
            (b"segB", "B-10:10", 1600),
        ] {
            let mut d = mk(seg, body, ts, ts as u64);
            d.ts_ms = ts;
            let ev = build(&st.space_key, &ident, d).unwrap();
            store.insert_text_event(&ev, body).unwrap();
        }

        let tl = store.timeline(&st.space_id).unwrap();
        let bodies: Vec<_> = tl.iter().map(|r| r.body.as_str()).collect();

        // 段间整块拼接：B 虽然 10:10 早于 A 的 10:30，但整段排在 A 之后
        assert_eq!(bodies, vec!["A-10:00", "A-10:30", "B-10:10"]);
        assert_eq!(store.segment_count(&st.space_id).unwrap(), 2);
    }

    #[test]
    fn insert_event_is_idempotent() {
        let st = derive("K7M9XD4B").unwrap();
        let ident = DeviceIdentity::generate();
        let home = [2u8; 8];
        let mut store = Store::open_memory().unwrap();
        store.ensure_space(&st, "家").unwrap();
        store.ensure_segment(b"seg", &st.space_id, b"g", 1).unwrap();

        let ev = build(
            &st.space_key,
            &ident,
            EventDraft {
                space_id: &st.space_id,
                segment_id: b"seg",
                home_id: &home,
                lamport: 1,
                ts_ms: 10,
                etype: EventType::EventMessage,
                payload: text_payload("hi", None),
                parents: vec![],
            },
        )
        .unwrap();

        assert!(store.insert_event(&ev).unwrap(), "首次写入应为 true");
        assert!(!store.insert_event(&ev).unwrap(), "重复写入应为 false");
    }

    // ---------------------------------------------------------- 全文搜索

    /// 造一个装了若干条文本消息的库（时间递增）
    fn seeded_store(bodies: &[&str]) -> (Store, crate::space::DerivedSpace, DeviceIdentity, [u8; 8]) {
        let st = derive("K7M9XD4B").unwrap();
        let ident = DeviceIdentity::generate();
        let home = [2u8; 8];
        let mut store = Store::open_memory().unwrap();
        store.ensure_space(&st, "家").unwrap();
        store.ensure_segment(b"seg", &st.space_id, b"g", 1).unwrap();
        for (i, body) in bodies.iter().enumerate() {
            let ts = 1000 + i as i64 * 10;
            let ev = build(
                &st.space_key,
                &ident,
                EventDraft {
                    space_id: &st.space_id,
                    segment_id: b"seg",
                    home_id: &home,
                    lamport: i as u64 + 1,
                    ts_ms: ts,
                    etype: EventType::EventMessage,
                    payload: text_payload(body, None),
                    parents: vec![],
                },
            )
            .unwrap();
            store.insert_text_event(&ev, body).unwrap();
        }
        (store, st, ident, home)
    }

    #[test]
    fn search_hits_body_substring() {
        let (store, st, _, _) = seeded_store(&[
            "今天吃火锅吧",
            "火锅底料买了吗",
            "明天再说",
        ]);

        // 3 字以上走 FTS（trigram）
        let hits = store.search_messages(&st.space_id, "火锅底料", 10).unwrap();
        assert_eq!(hits.len(), 1, "应只命中一条");
        assert_eq!(hits[0].body, "火锅底料买了吗");

        // 中文子串也要能搜到（trigram 天然支持中间匹配）
        let hits = store.search_messages(&st.space_id, "锅底", 10).unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn search_short_query_falls_back_to_like() {
        let (store, st, _, _) = seeded_store(&["今天吃火锅", "喝水", "火锅"]);

        // 2 个字：“火锅” 造不出 trigram，必须走 LIKE 兜底
        let hits = store.search_messages(&st.space_id, "火锅", 10).unwrap();
        assert_eq!(hits.len(), 2, "2 字查询应命中两条：{:?}", hits.iter().map(|r| &r.body).collect::<Vec<_>>());
        // 倒序：后写的排前面
        assert_eq!(hits[0].body, "火锅");
    }

    #[test]
    fn search_escapes_like_wildcards() {
        let (store, st, _, _) = seeded_store(&["进度 50%", "进度 50 个", "随便说说"]);

        // 不转义的话 % 会变成通配符，把三条全捞出来
        let hits = store.search_messages(&st.space_id, "50%", 10).unwrap();
        assert_eq!(hits.len(), 1, "`%` 应按字面匹配：{:?}", hits.iter().map(|r| &r.body).collect::<Vec<_>>());
        assert_eq!(hits[0].body, "进度 50%");
    }

    #[test]
    fn search_matches_file_name_and_respects_limit() {
        let (mut store, st, ident, home) = seeded_store(&["无关的话"]);
        // 附件消息：正文为空，只能靠文件名命中
        let ev = build(
            &st.space_key,
            &ident,
            EventDraft {
                space_id: &st.space_id,
                segment_id: b"seg",
                home_id: &home,
                lamport: 9,
                ts_ms: 9000,
                etype: EventType::EventMessage,
                payload: text_payload("", None),
                parents: vec![],
            },
        )
        .unwrap();
        store.insert_event(&ev).unwrap();
        store
            .insert_media_message(
                &ev,
                "file",
                &[7u8; 32][..],
                &[],
                "",
                1024,
                "application/pdf",
                "家庭聚会照片.pdf",
                &[3u8; 8],
            )
            .unwrap();

        let hits = store.search_messages(&st.space_id, "家庭聚会", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].file_name, "家庭聚会照片.pdf");

        // limit 生效
        let hits = store.search_messages(&st.space_id, "无关的话", 1).unwrap();
        assert_eq!(hits.len(), 1);
        // 空查询不该返回整库
        assert!(store.search_messages(&st.space_id, "   ", 10).unwrap().is_empty());
    }
}
