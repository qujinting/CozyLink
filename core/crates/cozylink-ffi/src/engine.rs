//! 引擎：FFI 背后的单线程驱动。
//!
//! 线程模型（刻意选择，别改）：
//!   - `Store` 内含 `RefCell`（rusqlite 语句缓存），**不是 `Sync`**；
//!   - 所以全部状态跑在**一个** current-thread runtime + `LocalSet` 里，
//!     用 `Rc<RefCell<..>>` 而不是 `Arc<Mutex<..>>`；
//!   - 外部（Dart）只做两件事：把请求塞进 channel、接回调，
//!     永远不阻塞、也永远不直接碰状态。
//!
//! 会话模型：UI 用一条 `Store` 连接（在 `State.svc` 里），**每个网络会话另开一条**。
//! WAL 允许多连接并发，`busy_timeout` 负责排队；共用一条会让长会话的 `&mut Store`
//! 一直借住，UI 的请求全部卡死。
//!
//! 请求/应答是**异步**的：`czl_request` 立刻返回 id，结果通过事件回调送回。
//! 回调在引擎线程上同步执行，因此回调里**不能**再同步调用 `czl_request`。

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::{c_char, c_void, CStr, CString};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use cozylink_core::app::Service;
use cozylink_core::discovery::{Announce, Discovery, DiscoveryEvent, Peer};
use cozylink_core::event::open_payload;
use cozylink_core::live::{self, LiveHandle, LiveOptions};
use cozylink_core::logging;
use cozylink_core::space::DerivedSpace;
use cozylink_core::store::Store;
use cozylink_core::sync::{self, Ctx};
use cozylink_core::transport::{self, PeerPin, TlsIdentity};
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// 事件回调：`json` 指向 UTF-8 文本，`len` 为字节数。
///
/// 内存所有权：`json` 由 Rust 分配并**交给回调方释放**（`czl_string_free`）。
/// 原因是 Dart 的 `NativeCallable.listener` 是异步投递，回调真正执行时
/// Rust 早已返回，若由 Rust 及时释放，读到的是野指针。
pub type EventCallback = extern "C" fn(json: *const c_char, len: usize, user: *mut c_void);

pub(crate) enum Sink {
    None,
    Ffi {
        cb: EventCallback,
        user: usize,
    },
    #[cfg(test)]
    Test(mpsc::UnboundedSender<Value>),
}

impl Sink {
    fn emit(&self, v: &Value) {
        match self {
            Sink::None => {}
            Sink::Ffi { cb, user } => {
                let text = v.to_string();
                let Ok(c) = CString::new(text) else { return };
                let len = c.as_bytes().len();
                // 不能传 c.as_ptr() 就丢：Dart 的 NativeCallable.listener 是异步投递的，
                // 回调真正执行时这块内存已经释放，读到的是野指针。
                // 因此把所有权交出去，由接收方调用 czl_string_free。
                cb(c.into_raw(), len, *user as *mut c_void);
            }
            #[cfg(test)]
            Sink::Test(tx) => {
                let _ = tx.send(v.clone());
            }
        }
    }
}

type SinkRef = Rc<RefCell<Sink>>;
/// 当前所有活着的入站会话，`message.send` 后据此推送
type LiveReg = Rc<RefCell<HashMap<u64, LiveHandle>>>;

pub(crate) enum Inbound {
    Request { id: u64, raw: String },
    SetSink(Sink),
    Close,
}

pub struct Engine {
    tx: mpsc::UnboundedSender<Inbound>,
    next_id: AtomicU64,
    driver: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Engine {
    /// 打开引擎。`config` 需要 `{"db": "<路径>"}`，可选 `{"device_name": "..."}`。
    pub fn open(config: &Value) -> Result<Self, String> {
        Self::open_with_sink(config, Sink::None)
    }

    fn open_with_sink(config: &Value, sink: Sink) -> Result<Self, String> {
        let db = config
            .get("db")
            .and_then(Value::as_str)
            .ok_or_else(|| "config 缺少 db 路径".to_string())?
            .to_string();
        let name = config
            .get("device_name")
            .and_then(Value::as_str)
            .unwrap_or("本机")
            .to_string();

        let svc = Service::open(&db).map_err(|e| format!("打开数据库失败：{e}"))?;

        // 用户在设置页改过的名字存在库里，优先于宿主给的默认名（默认名是主机名，
        // 每次启动都会传进来；不这样处理，改名活不过一次重启）。
        let name = match svc.store().get_setting("device_name") {
            Ok(Some(saved)) if !saved.trim().is_empty() => saved,
            _ => name,
        };

        let (tx, rx) = mpsc::unbounded_channel();

        let driver = std::thread::Builder::new()
            .name("cozylink-engine".into())
            .spawn(move || driver(rx, svc, db, name, sink))
            .map_err(|e| format!("启动引擎线程失败：{e}"))?;

        Ok(Self {
            tx,
            next_id: AtomicU64::new(0),
            driver: Mutex::new(Some(driver)),
        })
    }

    /// 提交一个请求，立刻返回 id（0 表示被拒）。结果通过事件回调返回。
    pub fn request(&self, raw: String) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        if self.tx.send(Inbound::Request { id, raw }).is_err() {
            return 0;
        }
        id
    }

    pub fn set_callback(&self, cb: EventCallback, user: usize) -> bool {
        self.tx
            .send(Inbound::SetSink(Sink::Ffi { cb, user }))
            .is_ok()
    }

    /// 停止驱动线程并等待退出
    pub fn close(&self) {
        let _ = self.tx.send(Inbound::Close);
        if let Some(h) = self.driver.lock().unwrap().take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
impl Engine {
    pub(crate) fn open_with_sink_for_test(
        config: &Value,
        tx: mpsc::UnboundedSender<Value>,
    ) -> Result<Self, String> {
        Self::open_with_sink(config, Sink::Test(tx))
    }
}

// ---------------------------------------------------------------- 驱动线程

struct State {
    svc: Service,
    db_path: String,
    name: String,
    started: bool,
    port: u16,
    peers: BTreeMap<[u8; 8], Peer>,
    /// 上次连成功的地址（device_id → addr）。mDNS 不可用或被隔离时，
    /// 这是唯一能找回附件的线索，重启后也要还在。
    known: BTreeMap<[u8; 8], String>,
    /// 用户给对端起的本地名字（device_id → 别名）。只影响本机显示，不进事件、不同步。
    alias: BTreeMap<[u8; 8], String>,
    disc_task: Option<tokio::task::JoinHandle<()>>,
    accept_task: Option<tokio::task::JoinHandle<()>>,
    /// 发现事件统一从这里回到驱动循环，避免跨 await 持锁
    disc_tx: mpsc::Sender<DiscoveryEvent>,
    /// 会话里产生的事件（新消息、同步结果）回到驱动循环后再交给 UI
    msg_tx: mpsc::UnboundedSender<Value>,
    live: LiveReg,
}

fn driver(
    mut inbound: mpsc::UnboundedReceiver<Inbound>,
    svc: Service,
    db_path: String,
    name: String,
    sink: Sink,
) {
    // Rc 只在驱动线程里造：Sink 本身是 Send，进了线程再用单线程共享
    let sink: SinkRef = Rc::new(RefCell::new(sink));

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => return,
    };
    let local = tokio::task::LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (disc_tx, mut disc_rx) = mpsc::channel::<DiscoveryEvent>(64);
        let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<Value>();

        let known = load_known(&svc.store());
        let alias = load_aliases(&svc.store());

        let mut state = State {
            svc,
            db_path,
            name,
            started: false,
            port: 0,
            peers: BTreeMap::new(),
            known,
            alias,
            disc_task: None,
            accept_task: None,
            disc_tx,
            msg_tx,
            live: Rc::new(RefCell::new(HashMap::new())),
        };

        loop {
            tokio::select! {
                msg = inbound.recv() => {
                    let Some(msg) = msg else { break };
                    match msg {
                        Inbound::Request { id, raw } => {
                            // 长任务（比如按哈希拉附件）不能在这里 await：
                            // 驱动循环是单线程的，一旦被占住，传输进度事件根本送不出去，
                            // 界面要等下载结束才一次全收到，等于没有进度。
                            match spawn_if_long(&mut state, id, &raw) {
                                Handled::Deferred => {}
                                Handled::Reject(e) => {
                                    sink.borrow().emit(&json!({
                                        "v":1,"type":"reply","id":id,"ok":false,
                                        "error": e.into_json()
                                    }));
                                }
                                Handled::Sync => {
                                    let (ok, payload) = dispatch(&mut state, &raw).await;
                                    let reply = match ok {
                                        true => json!({"v":1,"type":"reply","id":id,"ok":true,"result":payload}),
                                        false => json!({"v":1,"type":"reply","id":id,"ok":false,"error":payload}),
                                    };
                                    sink.borrow().emit(&reply);
                                }
                            }
                        }
                        Inbound::SetSink(s) => { *sink.borrow_mut() = s; }
                        Inbound::Close => break,
                    }
                }
                ev = disc_rx.recv(), if state.started => {
                    if let Some(ev) = ev {
                        if let Some(v) = apply_discovery(&mut state, ev) {
                            sink.borrow().emit(&v);
                        }
                    }
                }
                Some(v) = msg_rx.recv() => {
                    sink.borrow().emit(&v);
                }
            }
        }

        // 收尾：先停网络，再停发现
        if let Some(t) = state.accept_task.take() {
            t.abort();
        }
        if let Some(t) = state.disc_task.take() {
            t.abort();
        }
        state.live.borrow_mut().clear();
    }));
}

/// 从 setting 里恢复"上次连过的对端地址"
fn load_known(store: &Store) -> BTreeMap<[u8; 8], String> {
    let mut out = BTreeMap::new();
    let Ok(rows) = store.settings_with_prefix("peer_addr:") else {
        return out;
    };
    for (key, addr) in rows {
        let Some(hexid) = key.strip_prefix("peer_addr:") else {
            continue;
        };
        if let Ok(bytes) = hex::decode(hexid) {
            if let Ok(id) = <[u8; 8]>::try_from(bytes.as_slice()) {
                out.insert(id, addr);
            }
        }
    }
    out
}

/// 从 setting 里恢复"用户给对端起的本地名字"
fn load_aliases(store: &Store) -> BTreeMap<[u8; 8], String> {
    let mut out = BTreeMap::new();
    let Ok(rows) = store.settings_with_prefix("peer_name:") else {
        return out;
    };
    for (key, name) in rows {
        let Some(hexid) = key.strip_prefix("peer_name:") else {
            continue;
        };
        if let Ok(bytes) = hex::decode(hexid) {
            if let Ok(id) = <[u8; 8]>::try_from(bytes.as_slice()) {
                out.insert(id, name);
            }
        }
    }
    out
}

fn apply_discovery(state: &mut State, ev: DiscoveryEvent) -> Option<Value> {    match ev {
        DiscoveryEvent::PeerUp(p) => {
            log::info!(
                "发现设备 {}（{} / {}）@ {}:{}",
                hex::encode(&p.device_id[..4]),
                p.name,
                p.platform,
                p.addr_str(),
                p.port
            );
            // 广播里的地址比"上次连过的"更可信，顺手更新
            state.remember_peer(&p.device_id, &p.addr_str());
            state.peers.insert(p.device_id, p.clone());
            let alias = state.alias.get(&p.device_id).cloned();
            Some(json!({
                "v": 1, "type": "event", "kind": "peer.up",
                "data": peer_json(&p, alias.as_deref()),
            }))
        }
        DiscoveryEvent::PeerDown(id) => {
            log::info!("设备 {} 下线", hex::encode(&id[..4]));
            state.peers.remove(&id);
            // 地址留着：UI 需要知道"这台设备存在但不在线"，附件才谈得上"等它上线"
            Some(json!({
                "v": 1, "type": "event", "kind": "peer.down",
                "data": {
                    "device_id": hex::encode(id),
                    "known": state.known.contains_key(&id),
                    "addr": state.known.get(&id).cloned(),
                },
            }))
        }
        DiscoveryEvent::Ignored => None,
    }
}

/// 一条消息的线上形态。`message.list` 与 `message.search` 必须完全一致，
/// 否则界面在两种列表里会显示出不同的字段（踩过一次：搜索结果没有 thumb_path）。
fn message_json(m: &cozylink_core::app::MessageView) -> Value {
    json!({
        "event_id": hex::encode(&m.event_id),
        "ts_ms": m.ts_ms,
        "kind": m.kind,
        "body": m.body,
        "sender": m.sender,
        // 附件字段：文本消息里都是 null / 空串
        "blob_hash": m.blob_hash.as_ref().map(hex::encode),
        "blob_size": m.blob_size,
        "file_name": m.file_name,
        "mime": m.mime,
        "origin": m.origin_device.as_ref().map(hex::encode),
        "local_path": m.local_path,
        // 图片才有：缩略图随消息自动拉，原图点了才拉
        "thumb_hash": m.thumb_hash.as_ref().map(hex::encode),
        "thumb_path": m.thumb_path,
        "blurhash": m.blurhash,
        // 段信息：界面拿它画"以下为 X 在 T 独立记录"的分隔条
        "segment_id": m.segment_id,
        "segment_start_ts": m.segment_start_ts,
    })
}

/// `alias` 是用户在本机起的名字。界面优先显示它，没有才用 mDNS 广播名。
fn peer_json(p: &Peer, alias: Option<&str>) -> Value {
    json!({
        "device_id": p.id_hex(),
        "name": p.name,
        "alias": alias,
        "platform": p.platform,
        "addr": p.addr_str(),
        "port": p.port,
        "spaces": p.spaces.iter().map(hex::encode).collect::<Vec<_>>(),
        "online": true,
    })
}

// ---------------------------------------------------------------- 网络

/// 跑长任务所需的一份"快照"：全部是 owned 值，任务里不再碰 `State`。
///
/// 之所以要这个：`State` 里有 `Service`（非 Sync，且带 `&mut` 语义），
/// 后台任务借不了它；而驱动循环又不能陪着等——两边只能靠这份拷贝解耦。
#[derive(Clone)]
struct NetEnv {
    db_path: String,
    seed: [u8; 32],
    device_id: Vec<u8>,
    home: [u8; 8],
    name: String,
    spaces: Vec<DerivedSpace>,
}

impl State {
    fn net_env(&self) -> NetEnv {
        NetEnv {
            db_path: self.db_path.clone(),
            seed: self.svc.identity.device.seed(),
            device_id: self.svc.device_id().to_vec(),
            home: self.svc.home_id(),
            name: self.name.clone(),
            spaces: self
                .svc
                .spaces()
                .iter()
                .filter_map(|v| self.svc.space(&v.id).cloned())
                .collect(),
        }
    }

    /// 记下"这台设备在这个地址上"，落库以便重启后还能回源拿附件。
    fn remember_peer(&mut self, id: &[u8; 8], addr: &str) {
        if self.known.get(id).is_some_and(|a| a == addr) {
            return; // 没变就别写库
        }
        self.known.insert(*id, addr.to_string());
        let key = format!("peer_addr:{}", hex::encode(id));
        if let Err(e) = self.svc.store().put_setting(&key, addr) {
            log::warn!("记对端地址失败：{e}");
        } else {
            log::info!("记住设备 {} @ {addr}", hex::encode(&id[..4]));
        }
    }
}

/// 请求是否已交给后台任务
enum Handled {
    /// 已在后台跑，应答稍后从事件通道回来
    Deferred,
    /// 不是长任务，走普通 dispatch
    Sync,
    /// 参数就不对，直接回错误（不必开连接）
    Reject(ApiError),
}

/// `blob.fetch` 是唯一的长任务入口（要联网、可能传几百 MB）。
///
/// 校验参数放在主线程做：非法请求立刻回错，用户不用等一个超时。
fn spawn_if_long(state: &mut State, id: u64, raw: &str) -> Handled {
    let Ok(req) = serde_json::from_str::<Value>(raw) else {
        return Handled::Sync; // 交给 dispatch 报"不是合法 JSON"
    };
    if req.get("method").and_then(Value::as_str) != Some("blob.fetch") {
        return Handled::Sync;
    }
    let p = req.get("params").cloned().unwrap_or(Value::Null);
    let parsed = parse_blob_fetch(&p);
    let (addr, pin, hash, role) = match parsed {
        Ok(v) => v,
        Err(e) => return Handled::Reject(e),
    };

    let env = state.net_env();
    let tx = state.msg_tx.clone();
    let hash_head = hex::encode(&hash[..4.min(hash.len())]);
    log::info!("拉取附件 {hash_head} ← {addr}");
    tokio::task::spawn_local(async move {
        let started = std::time::Instant::now();
        let (ok, payload) = match blob_fetch_net(&env, &addr, pin, hash, role, &tx).await {
            Ok(v) => {
                log::info!(
                    "附件 {hash_head} 完成（{}ms）",
                    started.elapsed().as_millis()
                );
                (true, v)
            }
            Err(e) => {
                log::warn!("附件 {hash_head} 失败：{}", e.message);
                (false, e.into_json())
            }
        };
        let _ = tx.send(match ok {
            true => json!({"v":1,"type":"reply","id":id,"ok":true,"result":payload}),
            false => json!({"v":1,"type":"reply","id":id,"ok":false,"error":payload}),
        });
    });
    Handled::Deferred
}

fn parse_blob_fetch(
    p: &Value,
) -> std::result::Result<(String, PeerPin, Vec<u8>, i32), ApiError> {
    let addr = str_param(p, "addr")?.to_string();
    let hash = hex::decode(str_param(p, "hash")?.trim())
        .map_err(|_| ApiError::new("bad_request", "hash 应为 hex"))?;
    // role 只影响落库归类，不影响传输
    let role = match p.get("role").and_then(Value::as_str) {
        Some("thumb") => cozylink_core::proto::v1::BlobRole::RoleThumb as i32,
        _ => cozylink_core::proto::v1::BlobRole::RoleOriginal as i32,
    };
    let pin = match p.get("device_id").and_then(Value::as_str) {
        Some(h) => {
            let bytes =
                hex::decode(h).map_err(|_| ApiError::new("bad_request", "device_id 应为 hex"))?;
            let id: [u8; 8] = bytes
                .try_into()
                .map_err(|_| ApiError::new("bad_request", "device_id 需 8 字节"))?;
            PeerPin::DeviceId(id)
        }
        // 手填地址时本来不知道指纹；内容靠 BLAKE3 校验，来源靠 space_key 才能解开
        None => PeerPin::InsecureAny,
    };
    Ok((addr, pin, hash, role))
}

/// 连到持有实体的对端，按哈希拉一个附件到本地 `blobs/`，边传边报进度。
async fn blob_fetch_net(
    env: &NetEnv,
    addr: &str,
    pin: PeerPin,
    hash: Vec<u8>,
    role: i32,
    tx: &mpsc::UnboundedSender<Value>,
) -> std::result::Result<Value, ApiError> {
    let tls =
        TlsIdentity::from_seed(&env.seed).map_err(|e| ApiError::new("crypto", format!("{e}")))?;
    let cfg = tls
        .client_config(pin)
        .map_err(|e| ApiError::new("crypto", format!("{e}")))?;

    let mut stream = transport::connect(addr, cfg)
        .await
        .map_err(|e| ApiError::new("net", format!("连接 {addr} 失败：{e}")))?;

    // 独立连接：附件传输可能很久，不能借用 UI 的库连接
    let mut store =
        Store::open(&env.db_path).map_err(|e| ApiError::new("db", format!("{e}")))?;
    let blobs_root = std::path::Path::new(&env.db_path)
        .parent()
        .map(|d| d.join("blobs"))
        .unwrap_or_else(|| std::path::PathBuf::from("blobs"));

    let ctx = Ctx {
        store: &mut store,
        spaces: env.spaces.clone(),
        device_id: env.device_id.clone(),
        home_id: env.home.to_vec(),
        device_name: env.name.clone(),
        platform: 1,
        blobs_root: Some(blobs_root.clone()),
        wanted_blobs: Vec::new(),
    };

    let peer = sync::open_blob_session(&mut stream, &ctx)
        .await
        .map_err(|e| ApiError::new("protocol", format!("附件会话握手失败：{e}")))?;

    let req = cozylink_core::proto::v1::BlobFetch {
        blob_hash: hash,
        role,
        space_id: Vec::new(),
    };

    // 进度限流：每 200ms 最多一条事件。256KiB 一块在局域网里几十毫秒就到，
    // 不限流会把事件通道打满，UI 反而卡
    let hash_hex = hex::encode(&req.blob_hash);
    let mut last_emit = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or_else(std::time::Instant::now);
    let tx2 = tx.clone();
    let mut on_progress = move |done: u64, total: u64| {
        let now = std::time::Instant::now();
        if done < total && now.duration_since(last_emit).as_millis() < 200 {
            return;
        }
        last_emit = now;
        let _ = tx2.send(json!({
            "v":1,"type":"event","kind":"transfer.progress",
            "data":{"hash":hash_hex,"done":done,"total":total,"state":"active"}
        }));
    };

    let res = cozylink_core::transfer::fetch_blob_with(
        &mut stream,
        ctx.store,
        &ctx.device_id,
        &peer.device_id,
        &blobs_root,
        &req,
        &mut on_progress,
    )
    .await;

    let res = match res {
        Ok(r) => r,
        Err(e) => {
            let _ = tx.send(json!({
                "v":1,"type":"event","kind":"transfer.progress",
                "data":{"hash":hex::encode(&req.blob_hash),"done":0,"total":0,
                        "state":"failed","message":format!("{e}")}
            }));
            return Err(ApiError::new("transfer", format!("{e}")));
        }
    };

    Ok(json!({
        "path": res.path.display().to_string(),
        "bytes": res.bytes,
        "from": hex::encode(&peer.device_id),
    }))
}

/// 入站会话：TLS 握手 → 补齐历史 → 转实时。
///
/// 每个会话自己开一条 `Store` 连接，UI 的连接不受影响。
#[allow(clippy::too_many_arguments)]
async fn serve_conn(
    sock: tokio::net::TcpStream,
    cfg: cozylink_core::transport::ServerCfg,
    db: String,
    spaces: Vec<DerivedSpace>,
    device_id: Vec<u8>,
    home: [u8; 8],
    device_name: String,
    live: LiveReg,
    msg_tx: mpsc::UnboundedSender<Value>,
    session_id: u64,
) {
    let mut stream = match transport::accept_stream(sock, cfg).await {
        Ok(s) => s,
        Err(e) => {
            log::error!("入站连接 TLS 握手失败（会话 {session_id}）：{e}");
            let _ = msg_tx.send(json!({
                "v":1,"type":"event","kind":"session.error",
                "data":{"stage":"tls","message":format!("{e}")}
            }));
            return;
        }
    };

    let mut store = match Store::open(&db) {
        Ok(s) => s,
        Err(e) => {
            log::error!("会话打开数据库失败：{e}");
            let _ = msg_tx.send(json!({
                "v":1,"type":"event","kind":"session.error",
                "data":{"stage":"db","message":format!("{e}")}
            }));
            return;
        }
    };

    let (handle, rx) = LiveHandle::channel();
    live.borrow_mut().insert(session_id, handle);

    // 实时阶段收到的新事件：解密后直接变 UI 事件
    let (ntx, mut nrx) = mpsc::unbounded_channel();
    let keys: Vec<DerivedSpace> = spaces.clone();
    let tx = msg_tx.clone();
    tokio::task::spawn_local(async move {
        while let Some(ev) = nrx.recv().await {
            let _ = tx.send(message_new(&keys, &ev));
        }
    });

    let mut ctx = Ctx {
        store: &mut store,
        spaces,
        device_id,
        home_id: home.to_vec(),
        device_name,
        platform: 1,
        blobs_root: None,
        wanted_blobs: Vec::new(),
    };

    let result: cozylink_core::Result<()> = async {
        let out = sync::serve_session(&mut stream, &mut ctx).await?;
        if out.blob_only {
            // 对端只是来取附件的，服务完就断开，不进实时阶段
            log::info!("会话 {session_id}：对端只取附件，已结束");
            return Ok(());
        }
        let _ = msg_tx.send(json!({
            "v":1,"type":"event","kind":"sync.done",
            "data":{"pulled":out.pulled,"pushed":out.pushed,"direction":"in"}
        }));
        log::info!("会话 {session_id}：进入实时阶段");
        live::run(stream, &mut ctx, rx, LiveOptions::default(), Some(ntx)).await?;
        Ok(())
    }
    .await;

    live.borrow_mut().remove(&session_id);

    if let Err(e) = result {
        log::warn!("会话 {session_id} 结束：{e}");
        let _ = msg_tx.send(json!({
            "v":1,"type":"event","kind":"session.error",
            "data":{"stage":"session","message":format!("{e}")}
        }));
    } else {
        log::info!("会话 {session_id} 正常结束");
    }
}

/// 把一条事件变成 UI 可直接显示的 `message.new`
fn message_new(spaces: &[DerivedSpace], ev: &cozylink_core::proto::v1::Event) -> Value {
    let space = spaces.iter().find(|d| d.space_id[..] == ev.space_id[..]);
    let payload = space.and_then(|d| open_payload(&d.space_key, ev).ok());
    let body = payload
        .as_ref()
        .and_then(|p| match &p.body {
            Some(cozylink_core::proto::v1::msg_payload::Body::Text(t)) => Some(t.body.clone()),
            Some(cozylink_core::proto::v1::msg_payload::Body::Media(m)) => Some(m.name.clone()),
            _ => None,
        })
        .unwrap_or_default();

    json!({
        "v":1,"type":"event","kind":"message.new",
        "data":{
            "space_id": hex::encode(&ev.space_id),
            "event_id": hex::encode(&ev.id),
            "ts_ms": ev.ts_ms,
            "body": body,
            "sender": hex::encode(&ev.author_device),
        }
    })
}

// ---------------------------------------------------------------- 命令分发

struct ApiError {
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn into_json(self) -> Value {
        json!({ "code": self.code, "message": self.message })
    }
}

type ApiResult = std::result::Result<Value, ApiError>;

async fn dispatch(state: &mut State, raw: &str) -> (bool, Value) {
    let req: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            return (
                false,
                ApiError::new("bad_request", format!("不是合法 JSON：{e}")).into_json(),
            )
        }
    };
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    let started = std::time::Instant::now();
    let r = call(state, method, &params).await;
    let ms = started.elapsed().as_millis();
    // 只记方法名和耗时：参数里有邀请码，日志里不能留
    match &r {
        Ok(_) => log::debug!("{method} ok（{ms}ms）"),
        Err(e) => log::warn!("{method} 失败（{ms}ms）：{}", e.message),
    }
    match r {
        Ok(v) => (true, v),
        Err(e) => (false, e.into_json()),
    }
}

async fn call(state: &mut State, method: &str, p: &Value) -> ApiResult {
    match method {
        "engine.start" => start_engine(state, p).await,
        "engine.stop" => {
            if let Some(t) = state.accept_task.take() {
                t.abort();
            }
            if let Some(t) = state.disc_task.take() {
                t.abort();
            }
            state.started = false;
            state.port = 0;
            state.peers.clear();
            state.live.borrow_mut().clear();
            log::info!("引擎停止监听");
            Ok(json!({ "started": false }))
        }

        "engine.status" => Ok(json!({
            "started": state.started,
            "port": state.port,
            "device_id": hex::encode(state.svc.device_id()),
            "home_id": hex::encode(state.svc.home_id()),
            "name": state.name,
            "spaces": state.svc.spaces().len(),
            "peers": state.peers.len(),
            "sessions": state.live.borrow().len(),
        })),

        "identity.get" => Ok(json!({
            "device_id": hex::encode(state.svc.device_id()),
            "home_id": hex::encode(state.svc.home_id()),
            "name": state.name,
            "platform": platform_tag(),
        })),

        "space.derive" => {
            let code = str_param(p, "code")?;
            let d = cozylink_core::space::derive(code)
                .map_err(|e| ApiError::new("invalid_code", format!("{e}")))?;
            Ok(json!({
                "code": d.normalized,
                "space_id": d.space_id_hex(),
                "key_fingerprint": d.key_fingerprint(),
            }))
        }

        "space.add" => {
            let code = str_param(p, "code")?;
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let v = state
                .svc
                .add_space(code, name)
                .map_err(|e| ApiError::new("invalid_code", format!("{e}")))?;
            Ok(space_json(&v))
        }

        "space.list" => Ok(Value::Array(
            state.svc.spaces().iter().map(space_json).collect(),
        )),

        "message.send" => {
            let sid = space_param(p)?;
            let text = str_param(p, "text")?;
            if text.trim().is_empty() {
                return Err(ApiError::new("bad_request", "text 不能为空"));
            }
            let m = state
                .svc
                .send_text(&sid, text)
                .map_err(|e| ApiError::new("send_failed", format!("{e}")))?;

            // 推给所有在线会话；不在线的自然等下次相遇
            let mut pushed = 0;
            if let Ok(Some(ev)) = state.svc.event(&m.event_id) {
                for h in state.live.borrow().values() {
                    if h.push(ev.clone()) {
                        pushed += 1;
                    }
                }
            }

            Ok(json!({
                "event_id": hex::encode(&m.event_id),
                "ts_ms": m.ts_ms,
                "kind": m.kind,
                "body": m.body,
                "sender": m.sender,
                "space_id": hex::encode(sid),
                "pushed_to": pushed,
            }))
        }

        // 发文件：读文件算 BLAKE3 可能久一点，但只算一次哈希，不做传输
        "message.sendMedia" => {
            let sid = space_param(p)?;
            let path = str_param(p, "path")?.to_string();
            let name = p.get("name").and_then(Value::as_str);
            let mime = p.get("mime").and_then(Value::as_str);
            let m = state
                .svc
                .send_media(&sid, std::path::Path::new(&path), name, mime)
                .await
                .map_err(|e| ApiError::new("send_failed", format!("{e}")))?;

            let mut pushed = 0;
            if let Ok(Some(ev)) = state.svc.event(&m.event_id) {
                for h in state.live.borrow().values() {
                    if h.push(ev.clone()) {
                        pushed += 1;
                    }
                }
            }
            Ok(json!({
                "event_id": hex::encode(&m.event_id),
                "ts_ms": m.ts_ms,
                "kind": m.kind,
                "file_name": m.file_name,
                "blob_size": m.blob_size,
                "blob_hash": m.blob_hash.as_ref().map(hex::encode),
                "local_path": m.local_path,
                "space_id": hex::encode(sid),
                "pushed_to": pushed,
            }))
        }

        "message.list" => {
            let sid = space_param(p)?;
            let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            let rows = state
                .svc
                .messages(&sid, limit)
                .map_err(|e| ApiError::new("db", format!("{e}")))?;
            Ok(Value::Array(rows.iter().map(message_json).collect()))
        }

        // 全文搜索：正文走 FTS，文件名走 LIKE；按时间倒序
        "message.search" => {
            let sid = space_param(p)?;
            let query = str_param(p, "query")?;
            let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            let rows = state
                .svc
                .search(&sid, query, limit)
                .map_err(|e| ApiError::new("db", format!("{e}")))?;
            Ok(Value::Array(rows.iter().map(message_json).collect()))
        }

        // 列表 = 此刻 mDNS 看到的 + 上次连过的（后者标 known，地址仍可用）
        "peer.list" => {
            let mut out: Vec<Value> = state
                .peers
                .values()
                .map(|p| peer_json(p, state.alias.get(&p.device_id).map(String::as_str)))
                .collect();
            for (id, addr) in &state.known {
                if !state.peers.contains_key(id) {
                    out.push(json!({
                        "device_id": hex::encode(id),
                        "name": format!("上次连接 {}", hex::encode(&id[..2])),
                        "alias": state.alias.get(id).cloned(),
                        "platform": "",
                        "addr": addr,
                        "port": 0,
                        "spaces": [],
                        "known": true,
                        "online": false,
                    }));
                }
            }
            Ok(Value::Array(out))
        }

        // 给对端起个本机看得懂的名字。只写本地 setting，不产生事件、不通知对端：
        // 对端叫什么由对端自己决定，我们只在本地贴标签。
        "peer.alias" => {
            let id = device_param(p)?;
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let key = format!("peer_name:{}", hex::encode(id));
            if name.is_empty() {
                state
                    .svc
                    .store()
                    .delete_setting(&key)
                    .map_err(|e| ApiError::new("db", format!("{e}")))?;
                state.alias.remove(&id);
                log::info!("清除设备 {} 的本地别名", hex::encode(&id[..4]));
            } else {
                if name.chars().count() > 32 {
                    return Err(ApiError::new("bad_request", "别名最多 32 个字"));
                }
                state
                    .svc
                    .store()
                    .put_setting(&key, &name)
                    .map_err(|e| ApiError::new("db", format!("{e}")))?;
                state.alias.insert(id, name.clone());
                log::info!("设备 {} 改叫「{name}」（仅本机）", hex::encode(&id[..4]));
            }
            Ok(json!({
                "device_id": hex::encode(id),
                "alias": state.alias.get(&id).cloned(),
            }))
        }

        // 改本机名：写库（下次启动仍然生效），若正在广播则需要重启广播才换名
        "device.rename" => {
            let name = str_param(p, "name")?.trim().to_string();
            if name.is_empty() {
                return Err(ApiError::new("bad_request", "名称不能为空"));
            }
            if name.chars().count() > 32 {
                return Err(ApiError::new("bad_request", "名称最多 32 个字"));
            }
            state
                .svc
                .store()
                .put_setting("device_name", &name)
                .map_err(|e| ApiError::new("db", format!("{e}")))?;
            state.name = name.clone();
            log::info!("本机名称改为「{name}」");
            Ok(json!({ "name": name, "restart_required": state.started }))
        }

        // 诊断页：一次拿全"现在是什么状态"。不联网、不写库，纯读。
        "diag.get" => {
            let addrs = cozylink_core::netinfo::local_addrs();
            Ok(json!({
                "device_id": hex::encode(state.svc.device_id()),
                "home_id": hex::encode(state.svc.home_id()),
                "name": state.name,
                "platform": platform_tag(),
                "started": state.started,
                "port": state.port,
                "db": state.db_path,
                "addrs": addrs.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
                "addr_text": cozylink_core::netinfo::addrs_text(&addrs),
                "spaces": state.svc.spaces().len(),
                "peers": state.peers.len(),
                "known": state.known.len(),
                "sessions": state.live.borrow().len(),
            }))
        }

        // 内存里的最近日志（不落盘）。`since` 传上一批的最后一个 seq 即可增量拿。
        "diag.log" => {
            let since = p.get("since").and_then(Value::as_u64).unwrap_or(0);
            let lines = if since > 0 {
                logging::since(since)
            } else {
                logging::recent(0)
            };
            Ok(json!({
                "since": lines.last().map(|l| l.seq).unwrap_or(since),
                "lines": lines.iter().map(log_line_json).collect::<Vec<_>>(),
            }))
        }

        // 直连某个地址同步一次：手填 IP 的入口，也是 mDNS 失效时的兜底
        "peer.sync" => {
            let addr = str_param(p, "addr")?.to_string();
            let pin = match p.get("device_id").and_then(Value::as_str) {
                Some(h) => {
                    let bytes = hex::decode(h)
                        .map_err(|_| ApiError::new("bad_request", "device_id 应为 hex"))?;
                    let id: [u8; 8] = bytes
                        .try_into()
                        .map_err(|_| ApiError::new("bad_request", "device_id 需 8 字节"))?;
                    PeerPin::DeviceId(id)
                }
                // 手填 IP 时本来不可能预先知道指纹；事件要靠 space_key 才解得开，
                // 所以这里接受任意证书，但**不代表**对端可信
                None => PeerPin::InsecureAny,
            };
            let out = sync_peer(state, &addr, pin).await?;
            Ok(json!({
                "pulled": out.pulled,
                "pushed": out.pushed,
                // 让 UI 记住"这个地址上是谁"，之后下载附件不用再问一遍地址
                "device_id": out.peer_id.as_ref().map(hex::encode),
            }))
        }

        "sync.now" => {
            let targets: Vec<(String, [u8; 8])> = state
                .peers
                .values()
                .filter(|p| state.svc.spaces().iter().any(|s| p.has_space(&s.id)))
                .map(|p| (p.addr_str(), p.device_id))
                .collect();

            if targets.is_empty() {
                return Ok(json!({ "synced": 0, "reason": "no_peer" }));
            }

            let mut done = 0;
            let mut pulled = 0;
            let mut pushed = 0;
            let mut seen: Vec<Value> = Vec::new();
            for (addr, id) in targets {
                if let Ok(o) = sync_peer(state, &addr, PeerPin::DeviceId(id)).await {
                    done += 1;
                    pulled += o.pulled;
                    pushed += o.pushed;
                    seen.push(json!({ "device_id": hex::encode(id), "addr": addr }));
                }
            }
            Ok(json!({
                "synced": done, "pulled": pulled, "pushed": pushed,
                "peers": seen,
            }))
        }

        // blob.fetch 不在这里：它是长任务，由 `spawn_if_long` 交给后台跑

        // 传输队列：库里所有"有引用但本机没有实体"的附件 + 中断过的续传点。
        // 界面上这就是"待下载"清单，按来源设备在不在线决定能不能点。
        "transfer.list" => {
            let mut resumed: HashMap<Vec<u8>, (u64, u64, String)> = HashMap::new();
            for t in state
                .svc
                .store()
                .list_transfers()
                .map_err(|e| ApiError::new("db", format!("{e}")))?
            {
                if t.direction == "in" {
                    resumed.insert(t.blob_hash, (t.done, t.total, t.state));
                }
            }

            let mut seen: Vec<Vec<u8>> = Vec::new();
            let mut items: Vec<Value> = Vec::new();
            for sp in state.svc.spaces() {
                let refs = state
                    .svc
                    .store()
                    .media_messages(&sp.id)
                    .map_err(|e| ApiError::new("db", format!("{e}")))?;
                for m in refs {
                    if seen.iter().any(|h| h[..] == m.blob_hash[..]) {
                        continue;
                    }
                    if state
                        .svc
                        .local_path_any(&m.blob_hash)
                        .ok()
                        .flatten()
                        .is_some()
                    {
                        continue; // 已经在本机
                    }
                    seen.push(m.blob_hash.clone());

                    let (done, total, st) = resumed
                        .get(&m.blob_hash)
                        .cloned()
                        .unwrap_or((0, m.size, "queued".to_string()));
                    // 源设备在线 = 现在点就能下
                    let online = <[u8; 8]>::try_from(m.origin_device.as_slice())
                        .ok()
                        .is_some_and(|id| state.peers.contains_key(&id));

                    items.push(json!({
                        "space_id": hex::encode(&sp.id),
                        "hash": hex::encode(&m.blob_hash),
                        "name": m.file_name,
                        "size": m.size,
                        "origin": hex::encode(&m.origin_device),
                        "online": online,
                        "done": done,
                        "total": total,
                        "state": st,
                    }));
                }
            }
            Ok(json!({ "items": items, "pending": items.len() }))
        }

        other => Err(ApiError::new(
            "unknown_method",
            format!("未知方法：{other}"),
        )),
    }
}

async fn start_engine(state: &mut State, p: &Value) -> ApiResult {
    if state.started {
        return Ok(json!({ "started": true, "port": state.port, "already": true }));
    }

    let want_port = p.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", want_port))
        .await
        .map_err(|e| ApiError::new("net", format!("端口 {want_port} 绑定失败：{e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| ApiError::new("net", format!("取端口失败：{e}")))?
        .port();

    let tls = TlsIdentity::from_seed(&state.svc.identity.device.seed())
        .map_err(|e| ApiError::new("crypto", format!("{e}")))?;
    let cfg = tls
        .server_config(PeerPin::InsecureAny)
        .map_err(|e| ApiError::new("crypto", format!("{e}")))?;

    let spaces: Vec<DerivedSpace> = state
        .svc
        .spaces()
        .iter()
        .filter_map(|v| state.svc.space(&v.id).cloned())
        .collect();
    let space_ids: Vec<[u8; 8]> = spaces.iter().map(|d| d.space_id).collect();

    // 监听已就绪才广播，否则对端会连到死端口
    let disc = Discovery::start(Announce {
        device_id: state.svc.device_id(),
        name: state.name.clone(),
        platform: platform_tag().to_string(),
        port,
        spaces: space_ids.clone(),
    })
    .map_err(|e| ApiError::new("discovery", format!("发现服务启动失败：{e}")))?;

    let tx = state.disc_tx.clone();
    state.disc_task = Some(tokio::task::spawn_local(async move {
        let mut disc = disc;
        while let Some(ev) = disc.next_event().await {
            if tx.send(ev).await.is_err() {
                break;
            }
        }
        disc.shutdown();
    }));

    // 接受循环：每个连接一个任务，各自一条 Store 连接
    let db = state.db_path.clone();
    let device_id = state.svc.device_id().to_vec();
    let home = state.svc.home_id();
    let device_name = state.name.clone();
    let live = state.live.clone();
    let msg_tx = state.msg_tx.clone();
    state.accept_task = Some(tokio::task::spawn_local(async move {
        let mut session_id = 0u64;
        loop {
            let Ok((sock, _addr)) = listener.accept().await else {
                break;
            };
            session_id += 1;
            let cfg = cfg.clone();
            let db = db.clone();
            let spaces = spaces.clone();
            let device_id = device_id.clone();
            let live = live.clone();
            let msg_tx = msg_tx.clone();
            let name = device_name.clone();
            tokio::task::spawn_local(async move {
                serve_conn(
                    sock, cfg, db, spaces, device_id, home, name, live, msg_tx, session_id,
                )
                .await;
            });
        }
    }));

    state.started = true;
    state.port = port;
    log::info!(
        "引擎开始监听 {}:{}，设备 {}，空间 {} 个",
        "0.0.0.0",
        port,
        hex::encode(&state.svc.device_id()[..4]),
        space_ids.len()
    );

    Ok(json!({
        "started": true,
        "port": port,
        "device_id": hex::encode(state.svc.device_id()),
        "spaces": space_ids.len(),
    }))
}

async fn sync_peer(
    state: &mut State,
    addr: &str,
    pin: PeerPin,
) -> std::result::Result<sync::Outcome, ApiError> {
    let tls = TlsIdentity::from_seed(&state.svc.identity.device.seed())
        .map_err(|e| ApiError::new("crypto", format!("{e}")))?;
    let cfg = tls
        .client_config(pin)
        .map_err(|e| ApiError::new("crypto", format!("{e}")))?;

    let spaces: Vec<DerivedSpace> = state
        .svc
        .spaces()
        .iter()
        .filter_map(|v| state.svc.space(&v.id).cloned())
        .collect();

    let mut stream = transport::connect(addr, cfg)
        .await
        .map_err(|e| ApiError::new("net", format!("连接 {addr} 失败：{e}")))?;

    // 独立连接，避免长会话借用锁住 UI 的库
    let mut store = Store::open(&state.db_path).map_err(|e| ApiError::new("db", format!("{e}")))?;
    let mut ctx = Ctx {
        store: &mut store,
        spaces,
        device_id: state.svc.device_id().to_vec(),
        home_id: state.svc.home_id().to_vec(),
        device_name: state.name.clone(),
        platform: 1,
        blobs_root: None,
        wanted_blobs: Vec::new(),
    };

    let out = sync::drive(&mut stream, &mut ctx)
        .await
        .map_err(|e| ApiError::new("sync", format!("{e}")))?;

    // 记住地址：下次 mDNS 被隔离、或 App 重启后，附件还能回源
    if let Some(id) = &out.peer_id {
        if let Ok(a) = <[u8; 8]>::try_from(id.as_slice()) {
            state.remember_peer(&a, addr);
        }
    }

    let _ = state.msg_tx.send(json!({
        "v":1,"type":"event","kind":"sync.done",
        "data":{"pulled":out.pulled,"pushed":out.pushed,"direction":"out","addr":addr}
    }));
    Ok(out)
}

fn space_json(v: &cozylink_core::app::SpaceView) -> Value {
    json!({
        "space_id": hex::encode(v.id),
        "code": v.code,
        "name": v.name,
    })
}

fn str_param<'a>(p: &'a Value, key: &str) -> std::result::Result<&'a str, ApiError> {
    p.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new("bad_request", format!("缺少参数 {key}")))
}

fn space_param(p: &Value) -> std::result::Result<[u8; 8], ApiError> {
    let raw = str_param(p, "space")?;
    let bytes = hex::decode(raw).map_err(|_| ApiError::new("bad_request", "space 应为 hex"))?;
    <[u8; 8]>::try_from(bytes.as_slice())
        .map_err(|_| ApiError::new("bad_request", "space 需 8 字节"))
}

fn device_param(p: &Value) -> std::result::Result<[u8; 8], ApiError> {
    let raw = str_param(p, "device_id")?;
    let bytes = hex::decode(raw).map_err(|_| ApiError::new("bad_request", "device_id 应为 hex"))?;
    <[u8; 8]>::try_from(bytes.as_slice())
        .map_err(|_| ApiError::new("bad_request", "device_id 需 8 字节"))
}

fn log_line_json(l: &logging::Line) -> Value {
    json!({
        "seq": l.seq,
        "ms": l.ms,
        "tag": l.tag(),
        "target": l.target,
        "msg": l.msg,
    })
}


fn platform_tag() -> &'static str {
    if cfg!(target_os = "windows") {
        "win"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "linux"
    }
}

// ---------------------------------------------------------------- C 入口

#[no_mangle]
pub extern "C" fn czl_version() -> *const c_char {
    // 静态字符串，不需要释放
    b"cozylink-ffi/1\0".as_ptr() as *const c_char
}

#[no_mangle]
pub extern "C" fn czl_open(config_json: *const c_char) -> *mut Engine {
    let Some(cfg) = (unsafe { cstr(config_json) }) else {
        set_last_error("config 为空或不是 UTF-8");
        return std::ptr::null_mut();
    };
    let cfg: Value = match serde_json::from_str(&cfg) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(format!("config 不是合法 JSON：{e}"));
            return std::ptr::null_mut();
        }
    };

    // 日志在这里装配：安卓进 logcat，桌面进 stderr。
    // 级别可用 config 里的 "log" 覆盖（off/error/warn/info/debug/trace），
    // 不传就按构建类型走：debug 构建给 debug，release 给 info。
    let level = cfg
        .get("log")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(cozylink_core::logging::parse_level)
        .unwrap_or_else(|| cozylink_core::logging::default_level(cfg!(debug_assertions)));
    cozylink_core::logging::init(level);
    cozylink_core::logging::install_panic_hook();
    log::info!(
        "引擎打开：{} / {}，日志级别 {level}",
        platform_tag(),
        cfg.get("db").and_then(Value::as_str).unwrap_or("<无 db>")
    );

    match Engine::open(&cfg) {
        Ok(e) => Box::into_raw(Box::new(e)),
        Err(e) => {
            log::error!("引擎打开失败：{e}");
            set_last_error(e);
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "C" fn czl_set_event_cb(
    engine: *mut Engine,
    cb: Option<EventCallback>,
    user: *mut c_void,
) -> i32 {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return -1;
    };
    let Some(cb) = cb else { return -1 };
    if e.set_callback(cb, user as usize) {
        0
    } else {
        -1
    }
}

/// 提交请求，返回请求 id（0 表示未受理）。结果通过事件回调返回。
#[no_mangle]
pub extern "C" fn czl_request(engine: *mut Engine, json: *const c_char) -> u64 {
    let Some(e) = (unsafe { engine.as_ref() }) else {
        return 0;
    };
    let Some(raw) = (unsafe { cstr(json) }) else {
        return 0;
    };
    e.request(raw)
}

#[no_mangle]
pub extern "C" fn czl_last_error() -> *mut c_char {
    LAST_ERROR.with(|e| match e.borrow().as_ref() {
        Some(s) => CString::new(s.as_str())
            .map(|c| c.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    })
}

#[no_mangle]
pub extern "C" fn czl_string_free(p: *mut c_char) {
    if !p.is_null() {
        drop(unsafe { CString::from_raw(p) });
    }
}

#[no_mangle]
pub extern "C" fn czl_close(engine: *mut Engine) {
    if engine.is_null() {
        return;
    }
    let e = unsafe { Box::from_raw(engine) };
    e.close();
}

thread_local! {
    static LAST_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn set_last_error(msg: impl Into<String>) {
    LAST_ERROR.with(|e| *e.borrow_mut() = Some(msg.into()));
}

/// 只读借用传入的 C 字符串；指针为空直接返回 None
unsafe fn cstr<'a>(p: *const c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    Some(CStr::from_ptr(p).to_str().ok()?.to_string())
}
