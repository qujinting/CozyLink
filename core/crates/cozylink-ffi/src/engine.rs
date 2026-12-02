//! 引擎：FFI 背后的单线程驱动。
//!
//! 线程模型（刻意选择，别改）：
//!   - `Store` 内含 `RefCell`（rusqlite 语句缓存），**不是 `Sync`**；
//!   - 所以全部状态跑在**一个** current-thread runtime + `LocalSet` 里，
//!     用 `Rc<RefCell<..>>` 而不是 `Arc<Mutex<..>>`；
//!   - 外部（Dart）只做两件事：把请求塞进 channel、接回调，
//!     永远不阻塞、也永远不直接碰状态。
//!
//! 请求/应答是**异步**的：`czl_request` 立刻返回 id，结果通过事件回调送回。
//! 这样 Dart 的 UI isolate 不需要为每次调用开线程，也不会卡住。
//!
//! 注意：回调是在驱动线程上同步调用的，因此 Dart 侧回调里**不能**再同步调用
//! `czl_request`（会自己等自己）。正确做法是转发到 isolate 端口再处理。

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use cozylink_core::app::Service;
use cozylink_core::discovery::{Discovery, DiscoveryEvent, Peer};
use serde_json::{json, Value};
use tokio::sync::mpsc;

/// 事件回调：`json` 指向 UTF-8 文本，`len` 为字节数，**仅在调用期间有效**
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
                if let Ok(c) = CString::new(text) {
                    cb(c.as_ptr(), c.as_bytes().len(), *user as *mut c_void);
                }
            }
            #[cfg(test)]
            Sink::Test(tx) => {
                let _ = tx.send(v.clone());
            }
        }
    }
}

type SinkRef = Rc<RefCell<Sink>>;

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
            .ok_or_else(|| "config 缺少 db 路径".to_string())?;
        let name = config
            .get("device_name")
            .and_then(Value::as_str)
            .unwrap_or("本机")
            .to_string();

        let svc = Service::open(db).map_err(|e| format!("打开数据库失败：{e}"))?;

        let (tx, rx) = mpsc::unbounded_channel();

        let driver = std::thread::Builder::new()
            .name("cozylink-engine".into())
            .spawn(move || driver(rx, svc, sink, name))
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
    name: String,
    started: bool,
    peers: BTreeMap<[u8; 8], Peer>,
    disc_task: Option<tokio::task::JoinHandle<()>>,
    /// 发现事件统一从这里回到驱动循环，避免跨 await 持锁
    disc_tx: mpsc::Sender<DiscoveryEvent>,
}

fn driver(mut inbound: mpsc::UnboundedReceiver<Inbound>, svc: Service, sink: Sink, name: String) {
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
        let mut state = State {
            svc,
            name,
            started: false,
            peers: BTreeMap::new(),
            disc_task: None,
            disc_tx,
        };

        loop {
            tokio::select! {
                msg = inbound.recv() => {
                    let Some(msg) = msg else { break };
                    match msg {
                        Inbound::Request { id, raw } => {
                            let (ok, payload) = dispatch(&mut state, &raw);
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
                    let Some(ev) = ev else { continue };
                    if let Some(v) = apply_discovery(&mut state, ev) {
                        sink.borrow().emit(&v);
                    }
                }
            }
        }

        if let Some(t) = state.disc_task.take() {
            t.abort();
        }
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

fn dispatch(state: &mut State, raw: &str) -> (bool, Value) {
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

    match call(state, method, &params) {
        Ok(v) => (true, v),
        Err(e) => (false, e.into_json()),
    }
}

fn call(state: &mut State, method: &str, p: &Value) -> ApiResult {
    match method {
        "engine.start" => {
            if state.started {
                return Ok(json!({ "started": true, "already": true }));
            }
            let id = state.svc.device_id();
            // 本版还没有监听端口，所以只浏览不广播（不监听却广播会让对端连到死端口）
            let disc = Discovery::browse_only(id)
                .map_err(|e| ApiError::new("discovery", format!("发现服务启动失败：{e}")))?;
            let tx = state.disc_tx.clone();
            // 交给独立任务持有：Discovery 的 next_event 需要 &mut，
            // 留在 State 里会被跨 await 的借用锁住，UI 的其他请求就全卡住了。
            let task = tokio::task::spawn_local(async move {
                let mut disc = disc;
                while let Some(ev) = disc.next_event().await {
                    if tx.send(ev).await.is_err() {
                        break;
                    }
                }
                disc.shutdown();
            });
            state.disc_task = Some(task);
            state.started = true;
            Ok(json!({ "started": true, "device_id": hex::encode(id) }))
        }

        "engine.stop" => {
            if let Some(t) = state.disc_task.take() {
                t.abort();
            }
            state.started = false;
            state.peers.clear();
            Ok(json!({ "started": false }))
        }

        "engine.status" => Ok(json!({
            "started": state.started,
            "device_id": hex::encode(state.svc.device_id()),
            "home_id": hex::encode(state.svc.home_id()),
            "name": state.name,
            "spaces": state.svc.spaces().len(),
            "peers": state.peers.len(),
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
            Ok(json!({
                "event_id": hex::encode(&m.event_id),
                "ts_ms": m.ts_ms,
                "kind": m.kind,
                "body": m.body,
                "sender": m.sender,
                "space_id": hex::encode(sid),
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
                        json!({
                            "event_id": hex::encode(&m.event_id),
                            "ts_ms": m.ts_ms,
                            "kind": m.kind,
                            "body": m.body,
                            "sender": m.sender,
                        })
                    })
                    .collect(),
            ))
        }

        "peer.list" => Ok(Value::Array(state.peers.values().map(peer_json).collect())),

        // 网络层下一步接：需要用独立的 Store 连接跑长会话，否则会在会话期间锁住 UI 的库
        "sync.now" | "blob.fetch" | "transfer.list" => Err(ApiError::new(
            "not_implemented",
            format!("{method} 尚未接入网络层，当前版本只能本地读写"),
        )),

        other => Err(ApiError::new(
            "unknown_method",
            format!("未知方法：{other}"),
        )),
    }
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
