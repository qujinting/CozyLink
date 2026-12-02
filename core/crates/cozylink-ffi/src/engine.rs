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

        let mut state = State {
            svc,
            db_path,
            name,
            started: false,
            port: 0,
            peers: BTreeMap::new(),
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
                            let (ok, payload) = dispatch(&mut state, &raw).await;
                            let reply = match ok {
                                true => json!({"v":1,"type":"reply","id":id,"ok":true,"result":payload}),
                                false => json!({"v":1,"type":"reply","id":id,"ok":false,"error":payload}),
                            };
                            sink.borrow().emit(&reply);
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

fn apply_discovery(state: &mut State, ev: DiscoveryEvent) -> Option<Value> {
    match ev {
        DiscoveryEvent::PeerUp(p) => {
            state.peers.insert(p.device_id, p.clone());
            Some(json!({
                "v": 1, "type": "event", "kind": "peer.up",
                "data": peer_json(&p),
            }))
        }
        DiscoveryEvent::PeerDown(id) => {
            state.peers.remove(&id);
            Some(json!({
                "v": 1, "type": "event", "kind": "peer.down",
                "data": { "device_id": hex::encode(id) },
            }))
        }
        DiscoveryEvent::Ignored => None,
    }
}

fn peer_json(p: &Peer) -> Value {
    json!({
        "device_id": p.id_hex(),
        "name": p.name,
        "platform": p.platform,
        "addr": p.addr_str(),
        "port": p.port,
        "spaces": p.spaces.iter().map(hex::encode).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------- 网络

/// 连到持有实体的对端，按哈希拉一个附件到本地 `blobs/`。
async fn blob_fetch_peer(
    state: &mut State,
    addr: &str,
    pin: PeerPin,
    hash: Vec<u8>,
) -> std::result::Result<Value, ApiError> {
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

    // 独立连接：附件传输可能很久，不能借用 UI 的库连接
    let mut store = Store::open(&state.db_path).map_err(|e| ApiError::new("db", format!("{e}")))?;
    let blobs_root = std::path::Path::new(&state.db_path)
        .parent()
        .map(|d| d.join("blobs"))
        .unwrap_or_else(|| std::path::PathBuf::from("blobs"));

    let ctx = Ctx {
        store: &mut store,
        spaces,
        device_id: state.svc.device_id().to_vec(),
        home_id: state.svc.home_id().to_vec(),
        device_name: state.name.clone(),
        platform: 1,
        blobs_root: Some(blobs_root.clone()),
        wanted_blobs: Vec::new(),
    };

    let peer = sync::open_blob_session(&mut stream, &ctx)
        .await
        .map_err(|e| ApiError::new("protocol", format!("附件会话握手失败：{e}")))?;

    let req = cozylink_core::proto::v1::BlobFetch {
        blob_hash: hash,
        role: cozylink_core::proto::v1::BlobRole::RoleOriginal as i32,
        space_id: Vec::new(),
    };

    let res = cozylink_core::transfer::fetch_blob(
        &mut stream,
        ctx.store,
        &ctx.device_id,
        &peer.device_id,
        &blobs_root,
        &req,
    )
    .await
    .map_err(|e| ApiError::new("transfer", format!("{e}")))?;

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
            return Ok(());
        }
        let _ = msg_tx.send(json!({
            "v":1,"type":"event","kind":"sync.done",
            "data":{"pulled":out.pulled,"pushed":out.pushed,"direction":"in"}
        }));
        live::run(stream, &mut ctx, rx, LiveOptions::default(), Some(ntx)).await?;
        Ok(())
    }
    .await;

    live.borrow_mut().remove(&session_id);

    if let Err(e) = result {
        let _ = msg_tx.send(json!({
            "v":1,"type":"event","kind":"session.error",
            "data":{"stage":"session","message":format!("{e}")}
        }));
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

    match call(state, method, &params).await {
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
            Ok(Value::Array(
                rows.iter()
                    .map(|m| {
                        let have = match &m.blob_hash {
                            Some(h) => state
                                .svc
                                .local_path_any(h)
                                .ok()
                                .flatten()
                                .map(|p| p.display().to_string()),
                            None => None,
                        };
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
                            "local_path": have,
                        })
                    })
                    .collect(),
            ))
        }

        "peer.list" => Ok(Value::Array(state.peers.values().map(peer_json).collect())),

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

        // 从指定对端按内容哈希拉一个附件。必须连到"持有实体"的设备，
        // 这是产品的硬约束：附件不复制、只回源。
        "blob.fetch" => {
            let addr = str_param(p, "addr")?.to_string();
            let hash_hex = str_param(p, "hash")?;
            let hash = hex::decode(hash_hex.trim())
                .map_err(|_| ApiError::new("bad_request", "hash 应为 hex"))?;
            let pin = match p.get("device_id").and_then(Value::as_str) {
                Some(h) => {
                    let bytes = hex::decode(h)
                        .map_err(|_| ApiError::new("bad_request", "device_id 应为 hex"))?;
                    let id: [u8; 8] = bytes
                        .try_into()
                        .map_err(|_| ApiError::new("bad_request", "device_id 需 8 字节"))?;
                    PeerPin::DeviceId(id)
                }
                None => PeerPin::InsecureAny,
            };
            blob_fetch_peer(state, &addr, pin, hash).await
        }

        "transfer.list" => Err(ApiError::new(
            "not_implemented",
            format!("{method} 尚未接入引擎"),
        )),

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
    match Engine::open(&cfg) {
        Ok(e) => Box::into_raw(Box::new(e)),
        Err(e) => {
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
