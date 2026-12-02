-- CozyLink 本地库 schema v1
-- SQLite 3.35+ / WAL / SQLCipher（生产环境整库加密）
-- 原则：event 是唯一事实来源，其余表都是可重建的投影。

PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

-- ---------------------------------------------------------------- 身份

CREATE TABLE IF NOT EXISTS home (
  id            BLOB PRIMARY KEY,          -- BLAKE3(master_pubkey)[0..8]
  name          TEXT NOT NULL,
  created_at    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS device (
  id            BLOB PRIMARY KEY,          -- BLAKE3(device_pubkey)[0..8]
  home_id       BLOB NOT NULL REFERENCES home(id),
  name          TEXT NOT NULL,
  platform      TEXT NOT NULL,             -- windows / android / ...
  cert_der      BLOB,                      -- 自签证书，供 TLS 指纹校验
  is_self       INTEGER NOT NULL DEFAULT 0,
  last_sync_at  INTEGER
);

-- 信任的人（非本 home），首次连接需 SAS 确认
CREATE TABLE IF NOT EXISTS peer (
  device_id     BLOB PRIMARY KEY REFERENCES device(id),
  alias         TEXT,
  blocked       INTEGER NOT NULL DEFAULT 0,
  trusted_at    INTEGER
);

-- ---------------------------------------------------------------- 空间

CREATE TABLE IF NOT EXISTS space (
  id            BLOB PRIMARY KEY,          -- BLAKE3("czl/space/v1" || norm)[0..8]
  code_norm     TEXT NOT NULL,             -- 归一化后的码；加密存储
  name          TEXT NOT NULL,
  avatar_hash   BLOB,
  created_at    INTEGER NOT NULL,
  last_read_at  INTEGER,
  muted         INTEGER NOT NULL DEFAULT 0
);

-- 段：一次"从零开始"的连续事件序列。
-- 展示顺序 = 按 start_ts 升序排列各段，段内按 lamport 排。
CREATE TABLE IF NOT EXISTS segment (
  id            BLOB PRIMARY KEY,          -- 段内首事件的 id
  space_id      BLOB NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  genesis_event BLOB NOT NULL,
  start_ts      INTEGER NOT NULL,
  end_ts        INTEGER,                   -- NULL = 仍活跃
  event_count   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_segment_space ON segment(space_id, start_ts);

-- 成员是软状态：谁在本空间出现过，没有权威成员表
CREATE TABLE IF NOT EXISTS member_view (
  space_id      BLOB NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  device_id     BLOB NOT NULL REFERENCES device(id),
  first_seen    INTEGER NOT NULL,
  last_seen     INTEGER NOT NULL,
  PRIMARY KEY (space_id, device_id)
);

-- ---------------------------------------------------------------- 事件

CREATE TABLE IF NOT EXISTS event (
  id            BLOB PRIMARY KEY,
  space_id      BLOB NOT NULL REFERENCES space(id) ON DELETE CASCADE,
  segment_id    BLOB NOT NULL REFERENCES segment(id),
  author_device BLOB NOT NULL,
  author_home   BLOB NOT NULL,
  lamport       INTEGER NOT NULL,
  parents       BLOB,                      -- 逗号拼接的 event_id，便于简单查询
  type          INTEGER NOT NULL,
  payload       BLOB NOT NULL,             -- 密文原样保存，解密在读取时做
  nonce         BLOB NOT NULL,
  sig           BLOB NOT NULL,
  ts_ms         INTEGER NOT NULL,
  received_at   INTEGER NOT NULL,
  UNIQUE (id)
);
CREATE INDEX IF NOT EXISTS idx_event_space_seg ON event(space_id, segment_id, lamport);
CREATE INDEX IF NOT EXISTS idx_event_space_ts  ON event(space_id, ts_ms);

-- 消息投影（从 event 解密后填充，删表可重建）
CREATE TABLE IF NOT EXISTS message (
  event_id      BLOB PRIMARY KEY REFERENCES event(id) ON DELETE CASCADE,
  space_id      BLOB NOT NULL,
  segment_id    BLOB NOT NULL,
  sender_home   BLOB NOT NULL,
  sender_device BLOB NOT NULL,
  kind          TEXT NOT NULL,             -- text / image / video / audio / file / system
  body          TEXT,                      -- 文本内容
  blob_hash     BLOB,                      -- 附件原图/原件
  thumb_hash    BLOB,
  blob_size     INTEGER,
  mime          TEXT,
  file_name     TEXT,
  origin_device BLOB,                      -- 附件唯一合法源
  reply_to      BLOB,
  ts_ms         INTEGER NOT NULL,
  recalled      INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_message_space ON message(space_id, segment_id, ts_ms);

-- 全文搜索（外部内容表 + 触发器维护）
-- 用 trigram 而不是 unicode61：中文没有空格，unicode61 会把整句当成一个词。
-- 约束：MATCH 需要 >=3 个字符；1~2 字（如"火锅"）改用 LIKE '%x%' 扫描，
-- 单空间 10 万条以内耗时可忽略。
CREATE VIRTUAL TABLE IF NOT EXISTS message_fts USING fts5(
  body,
  content='message',
  content_rowid='rowid',
  tokenize='trigram'
);

CREATE TRIGGER IF NOT EXISTS message_ai AFTER INSERT ON message BEGIN
  INSERT INTO message_fts(rowid, body) VALUES (new.rowid, new.body);
END;

CREATE TRIGGER IF NOT EXISTS message_ad AFTER DELETE ON message BEGIN
  INSERT INTO message_fts(message_fts, rowid, body) VALUES ('delete', old.rowid, old.body);
END;

CREATE TRIGGER IF NOT EXISTS message_au AFTER UPDATE ON message BEGIN
  INSERT INTO message_fts(message_fts, rowid, body) VALUES ('delete', old.rowid, old.body);
  INSERT INTO message_fts(rowid, body) VALUES (new.rowid, new.body);
END;

-- ---------------------------------------------------------------- 附件

-- 全局元数据，不含实体；实体只在源设备磁盘上
CREATE TABLE IF NOT EXISTS blob (
  hash          BLOB PRIMARY KEY,
  size          INTEGER NOT NULL,
  mime          TEXT,
  name          TEXT,
  role          TEXT NOT NULL DEFAULT 'original',   -- original | thumb
  width         INTEGER,
  height        INTEGER,
  blurhash      TEXT
);

-- 本机实际持有实体时才有行；present=0 表示曾被删除
CREATE TABLE IF NOT EXISTS blob_source (
  blob_hash     BLOB NOT NULL REFERENCES blob(hash) ON DELETE CASCADE,
  device_id     BLOB NOT NULL,
  local_path    TEXT,
  present       INTEGER NOT NULL DEFAULT 1,
  checked_at    INTEGER,
  PRIMARY KEY (blob_hash, device_id)
);
CREATE INDEX IF NOT EXISTS idx_source_device ON blob_source(device_id, present);

CREATE TABLE IF NOT EXISTS transfer (
  id            TEXT PRIMARY KEY,          -- uuid
  blob_hash     BLOB NOT NULL,
  peer_device   BLOB NOT NULL,
  direction     TEXT NOT NULL,             -- in | out
  total_bytes   INTEGER NOT NULL,
  done_bytes    INTEGER NOT NULL DEFAULT 0,
  state         TEXT NOT NULL,             -- queued / active / paused / failed / done
  bitmap        BLOB,                      -- 已完成块位图，跨会话续传
  error_code    TEXT,                      -- SOURCE_OFFLINE / SOURCE_MISSING / HASH_MISMATCH
  updated_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_transfer_state ON transfer(state, updated_at);
-- 同一 blob 在同一对端同一方向上只应有一条记录，便于续传时定位
CREATE UNIQUE INDEX IF NOT EXISTS idx_transfer_key
  ON transfer(blob_hash, peer_device, direction);

-- ---------------------------------------------------------------- 同步与杂项

CREATE TABLE IF NOT EXISTS sync_state (
  space_id      BLOB NOT NULL,
  peer_device   BLOB NOT NULL,
  last_heads    BLOB,                      -- 上次同步到的叶节点集合
  last_sync_at  INTEGER,
  PRIMARY KEY (space_id, peer_device)
);

-- 尚未发出的本地事件（对端不在线时堆积）
CREATE TABLE IF NOT EXISTS outbox (
  event_id      BLOB PRIMARY KEY,
  target_device BLOB,                      -- NULL = 广播给所有对端
  created_at    INTEGER NOT NULL,
  attempts      INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS setting (
  key           TEXT PRIMARY KEY,
  value         TEXT NOT NULL
);
