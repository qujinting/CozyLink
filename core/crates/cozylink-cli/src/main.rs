//! CozyLink 调试 CLI。
//!
//! 存在的理由：让协议能脱离 Flutter 单独验证——两个进程（或一个进程内的两端）
//! 在真实 TCP + TLS 上跑通握手与增量同步，不用起 UI。
//! 不随产品发布。

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use cozylink_core::crypto::DeviceIdentity;
use cozylink_core::discovery::{Announce, Discovery, Peer};
use cozylink_core::event::{build, EventDraft};
use cozylink_core::live::{self, EndReason, LiveHandle, LiveOptions};
use cozylink_core::proto::v1::EventType;
use cozylink_core::space::{self, DerivedSpace};
use cozylink_core::store::Store;
use cozylink_core::sync::{self, Ctx, Outcome};
use cozylink_core::transport::{self, PeerPin, TlsIdentity};
use std::path::{Path, PathBuf};
use std::time::Instant;

const DEFAULT_ADDR: &str = "127.0.0.1:47420";

#[derive(Parser)]
#[command(name = "cozylink", about = "CozyLink 小窝互联 · 开发调试工具")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 生成一个随机邀请码
    Gen {
        #[arg(short, long, default_value_t = space::DEFAULT_LEN)]
        len: usize,
    },
    /// 查看邀请码派生出的 space_id 与密钥指纹
    Space { code: String },
    /// 初始化数据库（建表）
    Init { db: PathBuf },
    /// 本地自检：派生 → 加密 → 落库 → 按段排序读出
    Selftest { db: PathBuf, code: String },
    /// 往空间里写一条文本（和 App 走同一个 Service 用例）
    Say {
        db: PathBuf,
        code: String,
        /// 正文，多个词用引号包起来
        text: String,
    },
    /// 往空间里发一个文件（桌面端能力，也用于附件链路测试）
    SendFile {
        db: PathBuf,
        code: String,
        path: PathBuf,
    },
    /// 从指定对端按哈希拉一个附件（用来验证"手机→电脑"这半边）
    FetchBlob {
        db: PathBuf,
        code: String,
        /// 对端地址，如 127.0.0.1:47430（模拟器需先 adb forward）
        addr: String,
        /// 附件内容哈希（hex）
        hash: String,
        /// 另存到这个路径，不给就留在库目录的 blobs/ 下
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 启动一端，等待对端连接并同步
    Serve {
        db: PathBuf,
        code: String,
        #[arg(long, default_value = DEFAULT_ADDR)]
        addr: String,
        /// 只信任这个对端证书指纹；不填则接受任意证书（仅限本机调试）
        #[arg(long)]
        expect: Option<String>,
        /// 启动时先往自己的段里写一条消息，用于观察双向同步
        #[arg(long)]
        say: Option<String>,
        /// 不广播 mDNS（只靠 --addr 手连）
        #[arg(long)]
        no_mdns: bool,
        /// 只信任这个 device_id（16 hex）；与 --expect 二选一
        #[arg(long)]
        expect_device: Option<String>,
        /// 同步完不断开，进入实时阶段（新消息即时推送）
        #[arg(long)]
        live: bool,
    },
    /// 广播自己的空间并列出 mDNS 上发现的同码设备
    Discover {
        code: String,
        /// 浏览多久（秒）
        #[arg(long, default_value_t = 5)]
        secs: u64,
        /// 本机身份库；不给则临时生成（不会广播，只浏览）
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// 自动发现同码设备并连过去同步（不用手填 IP）
    Find {
        db: PathBuf,
        code: String,
        /// 最多等多久（秒）
        #[arg(long, default_value_t = 8)]
        secs: u64,
        #[arg(long)]
        say: Option<String>,
        /// 同步完不断开，进入实时阶段
        #[arg(long)]
        live: bool,
        /// 实时阶段停留多久（秒），0 表示直到对端断开
        #[arg(long, default_value_t = 0)]
        watch: u64,
    },
    /// 连接另一端并同步
    Sync {
        db: PathBuf,
        code: String,
        #[arg(long, default_value = DEFAULT_ADDR)]
        addr: String,
        #[arg(long)]
        expect: Option<String>,
        #[arg(long)]
        say: Option<String>,
    },
    /// 一条命令跑通全链路：真实 TCP + TLS，两个独立数据库
    Demo {
        code: String,
        #[arg(long, default_value = DEFAULT_ADDR)]
        addr: String,
    },
}

fn main() -> Result<()> {
    // 默认不装日志：命令行自己的输出才是给用户看的。
    // 要看引擎内部：CZL_LOG=debug cargo run -p cozylink-cli -- demo ...
    cozylink_core::logging::init_from_env();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async { run(Cli::parse()).await })
}

async fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::Gen { len } => {
            let code = space::random_code(len);
            println!("{}", space::pretty(&code));
            println!("（{} 位，可粘贴给另一台设备）", code.len());
        }
        Cmd::Space { code } => {
            let t = Instant::now();
            let d = space::derive(&code)?;
            println!("归一化   {}", d.normalized);
            println!("space_id {}", d.space_id_hex());
            println!("密钥指纹 {}", d.key_fingerprint());
            println!("派生耗时 {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        Cmd::Init { db } => {
            let store = Store::open(&db)?;
            println!("已初始化 {}，表数量 {}", db.display(), store.table_count()?);
        }
        Cmd::Selftest { db, code } => selftest(&db, &code)?,
        Cmd::Serve {
            db,
            code,
            addr,
            expect,
            say,
            no_mdns,
            expect_device,
            live,
        } => {
            serve(
                &db,
                &code,
                &addr,
                expect.as_deref(),
                expect_device.as_deref(),
                say.as_deref(),
                !no_mdns,
                live,
            )
            .await?
        }
        Cmd::Sync {
            db,
            code,
            addr,
            expect,
            say,
        } => sync_cmd(&db, &code, &addr, expect.as_deref(), say.as_deref()).await?,
        Cmd::Discover { code, secs, db } => discover_cmd(&code, secs, db.as_deref()).await?,
        Cmd::Find {
            db,
            code,
            secs,
            say,
            live,
            watch,
        } => find_cmd(&db, &code, secs, say.as_deref(), live, watch).await?,
        Cmd::Say { db, code, text } => say_cmd(&db, &code, &text).await?,
        Cmd::SendFile { db, code, path } => send_file(&db, &code, &path).await?,
        Cmd::FetchBlob {
            db,
            code,
            addr,
            hash,
            out,
        } => fetch_blob_cmd(&db, &code, &addr, &hash, out.as_deref()).await?,
        Cmd::Demo { code, addr } => demo(&code, &addr).await?,
    }
    Ok(())
}

// ---------------------------------------------------------------- 身份

fn load_identity(store: &mut Store) -> Result<DeviceIdentity> {
    match store.get_setting("device_seed")? {
        Some(h) => {
            let bytes = hex::decode(h).context("device_seed 损坏")?;
            let seed: [u8; 32] = bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("device_seed 长度错误"))?;
            Ok(DeviceIdentity::from_seed(&seed))
        }
        None => {
            let id = DeviceIdentity::generate();
            store.put_setting("device_seed", &hex::encode(id.seed()))?;
            Ok(id)
        }
    }
}

fn load_home(store: &mut Store) -> Result<[u8; 8]> {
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

fn parse_pin(expect: Option<&str>, expect_device: Option<&str>) -> Result<PeerPin> {
    if let Some(hex_id) = expect_device {
        let bytes = hex::decode(hex_id).context("device_id 应为 hex")?;
        let id: [u8; 8] = bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("device_id 需 8 字节（16 hex）"))?;
        return Ok(PeerPin::DeviceId(id));
    }
    match expect {
        None => {
            eprintln!("⚠  未指定 --expect / --expect-device，将接受任意对端证书（仅限本机调试，勿用于真实数据）");
            Ok(PeerPin::InsecureAny)
        }
        Some(h) => {
            let full = if h.len() == 16 {
                format!("{h}0000000000000000")
            } else {
                h.to_string()
            };
            let bytes = hex::decode(full).context("指纹应为 hex")?;
            let fp: [u8; 32] = bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("指纹需 32 字节"))?;
            Ok(PeerPin::Fingerprint(fp))
        }
    }
}

/// 广播/展示用的本机名
fn device_label() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "CozyLink".to_string())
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

// ---------------------------------------------------------------- 同步

fn make_ctx<'a>(
    store: &'a mut Store,
    space: &DerivedSpace,
    ident: &DeviceIdentity,
    home: [u8; 8],
    name: &str,
    platform: i32,
) -> Ctx<'a> {
    Ctx {
        store,
        spaces: vec![space.clone()],
        device_id: ident.device_id().to_vec(),
        home_id: home.to_vec(),
        device_name: name.to_string(),
        platform,
        blobs_root: None,
        wanted_blobs: Vec::new(),
    }
}

/// 往自己的段里写一条消息。段 id 用随机 16 字节，首次写入时生成并记住。
fn say(
    store: &mut Store,
    space: &DerivedSpace,
    ident: &DeviceIdentity,
    home: [u8; 8],
    text: &str,
) -> Result<()> {
    let seg = local_segment(store, space)?;

    let lamport = store.max_lamport(&space.space_id)? + 1;
    let ev = build(
        &space.space_key,
        ident,
        EventDraft {
            space_id: &space.space_id,
            segment_id: &seg,
            home_id: &home,
            lamport,
            ts_ms: cozylink_core::store::now_ms(),
            etype: EventType::EventMessage,
            payload: cozylink_core::event::text_payload(text, None),
            parents: vec![],
        },
    )?;
    store.insert_text_event(&ev, text)?;
    Ok(())
}

/// 本机在该空间里使用的段：首次写入时随机生成并记住。
/// 同一台设备的连续消息都落在同一段里，合并时才不会碎成多块。
fn local_segment(store: &mut Store, space: &DerivedSpace) -> Result<Vec<u8>> {
    use rand::RngCore;
    let key = format!("segment:{}", space.space_id_hex());
    let seg = match store.get_setting(&key)? {
        Some(h) => hex::decode(h)?,
        None => {
            let mut s = vec![0u8; 16];
            rand::thread_rng().fill_bytes(&mut s);
            store.put_setting(&key, &hex::encode(&s))?;
            s
        }
    };
    store.ensure_segment(
        &seg,
        &space.space_id,
        b"placeholder",
        cozylink_core::store::now_ms(),
    )?;
    Ok(seg)
}

/// 发一个文件：实体留在本机，事件里只带引用。
async fn send_file(db: &Path, code: &str, path: &Path) -> Result<()> {
    if !path.exists() {
        bail!("文件不存在：{}", path.display());
    }

    // 走和 App 同一条用例路径：否则 CLI 发出去的图片没有缩略图，
    // 两种入口的差异会一路漂到接收端（这正是 app 层存在的原因）
    let mut svc = cozylink_core::app::Service::open(db)?;
    let d = space::derive(code)?;
    if svc.space(&d.space_id).is_none() {
        svc.add_space(code, "调试空间")?;
    }

    let size = std::fs::metadata(path)?.len();
    let m = svc.send_media(&d.space_id, path, None, None).await?;

    println!("已发送 {}", path.display());
    println!("大小 {:.1} MiB · 类型 {}", size as f64 / 1024.0 / 1024.0, m.kind);
    println!("hash {}", m.blob_hash.as_ref().map(hex::encode).unwrap_or_default());
    if let Some(t) = &m.thumb_hash {
        println!("缩略图 {}", hex::encode(&t[..4.min(t.len())]));
    }
    println!("（实体只留在本机，对端按需回源拉取）");
    Ok(())
}

/// 写一条文本。和 App 同一条用例路径，方便造测试数据（搜索、同步都能用）
async fn say_cmd(db: &Path, code: &str, text: &str) -> Result<()> {
    let mut svc = cozylink_core::app::Service::open(db)?;
    let d = space::derive(code)?;
    if svc.space(&d.space_id).is_none() {
        svc.add_space(code, "调试空间")?;
    }
    let m = svc.send_text(&d.space_id, text)?;
    println!("已写入：{}", m.body);
    println!("事件 {}", hex::encode(&m.event_id));
    Ok(())
}

/// 从对端拉附件：附件专用会话（Hello.mode = BLOB），不做历史同步。
async fn fetch_blob_cmd(
    db: &Path,
    code: &str,
    addr: &str,
    hash_hex: &str,
    out: Option<&Path>,
) -> Result<()> {
    let mut store = Store::open(db)?;
    let ident = load_identity(&mut store)?;
    let home = load_home(&mut store)?;
    let space = space::derive(code)?;
    store.ensure_space(&space, "调试空间")?;

    let hash = hex::decode(hash_hex.trim()).context("hash 应为 hex")?;

    let tls = TlsIdentity::from_seed(&ident.seed())?;
    let cfg = tls.client_config(PeerPin::InsecureAny)?;
    let mut stream = transport::connect(addr, cfg)
        .await
        .with_context(|| format!("连接 {addr} 失败"))?;

    let blobs_root = db
        .parent()
        .map(|d| d.join("blobs"))
        .unwrap_or_else(|| PathBuf::from("blobs"));

    let ctx = sync::Ctx {
        store: &mut store,
        spaces: vec![space.clone()],
        device_id: ident.device_id().to_vec(),
        home_id: home.to_vec(),
        device_name: "cli".into(),
        platform: 1,
        blobs_root: Some(blobs_root.clone()),
        wanted_blobs: Vec::new(),
    };

    let peer = sync::open_blob_session(&mut stream, &ctx).await?;
    println!("对端 device_id {}", hex::encode(&peer.device_id));

    let req = cozylink_core::proto::v1::BlobFetch {
        blob_hash: hash,
        role: cozylink_core::proto::v1::BlobRole::RoleOriginal as i32,
        space_id: space.space_id.to_vec(),
    };
    let res = cozylink_core::transfer::fetch_blob(
        &mut stream,
        ctx.store,
        &ctx.device_id,
        &peer.device_id,
        &blobs_root,
        &req,
    )
    .await?;

    println!("已拉取 {} 字节", res.bytes);
    println!("落盘 {}", res.path.display());
    if let Some(dest) = out {
        std::fs::copy(&res.path, dest)
            .with_context(|| format!("另存到 {} 失败", dest.display()))?;
        println!("另存 {}", dest.display());
    }
    Ok(())
}

/// 写一条附件消息（事件里只带引用，实体留在本机）
///
/// **只给 `demo` 用**（协议自测，要能精确控制两端时序）。正常发文件走
/// `Service::send_media`：那边还会按 mime 归类、生成缩略图，别在这里加功能。
fn say_media(
    store: &mut Store,
    space: &DerivedSpace,
    ident: &DeviceIdentity,
    home: [u8; 8],
    file: &Path,
    hash: &[u8],
) -> Result<()> {
    let size = std::fs::metadata(file)?.len();
    let name = file
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let mime = "application/octet-stream";

    store.upsert_blob(hash, size, mime, &name, "original", 0, 0, "")?;
    store.register_blob_source(hash, &ident.device_id(), file, true)?;

    let seg = local_segment(store, space)?;

    let payload = cozylink_core::proto::v1::MsgPayload {
        body: Some(cozylink_core::proto::v1::msg_payload::Body::Media(
            cozylink_core::proto::v1::MsgMedia {
                blob_hash: hash.to_vec(),
                size,
                mime: mime.into(),
                name: name.clone(),
                origin_device: ident.device_id().to_vec(),
                kind: cozylink_core::proto::v1::BlobKind::BlobFile as i32,
                thumb_hash: vec![],
                blurhash: String::new(),
                width: 0,
                height: 0,
                reply_to: vec![],
            },
        )),
    };

    let lamport = store.max_lamport(&space.space_id)? + 1;
    let ev = build(
        &space.space_key,
        ident,
        EventDraft {
            space_id: &space.space_id,
            segment_id: &seg,
            home_id: &home,
            lamport,
            ts_ms: cozylink_core::store::now_ms(),
            etype: EventType::EventMessage,
            payload,
            parents: vec![],
        },
    )?;
    store.insert_event(&ev)?;
    store.insert_media_message(
        &ev,
        "file",
        hash,
        &[],
        "",
        size as i64,
        mime,
        &name,
        &ident.device_id(),
    )?;
    Ok(())
}

fn print_timeline(store: &Store, space: &DerivedSpace) {
    println!();
    println!("时间线（{}）", space.space_id_hex());
    let rows = store.timeline(&space.space_id).unwrap_or_default();
    let mut last: Option<Vec<u8>> = None;
    for r in &rows {
        if last.as_deref() != Some(&r.segment_id[..]) {
            if last.is_some() {
                println!("  ── 以下为另一台设备独立记录 ──");
            }
            last = Some(r.segment_id.clone());
        }
        let who = &r.sender_device[..6.min(r.sender_device.len())];
        let text = if r.body.is_empty() {
            format!("[{}]", r.kind)
        } else {
            r.body.clone()
        };
        println!("  [{:>6}] {:<6} {}", r.ts_ms % 100000, who, text);
    }
}

async fn serve(
    db: &Path,
    code: &str,
    addr: &str,
    expect: Option<&str>,
    expect_device: Option<&str>,
    say_text: Option<&str>,
    mdns: bool,
    live_mode: bool,
) -> Result<()> {
    let mut store = Store::open(db)?;
    let ident = load_identity(&mut store)?;
    let home = load_home(&mut store)?;
    let space = space::derive(code)?;
    store.ensure_space(&space, "调试空间")?;

    let tls = TlsIdentity::from_seed(&ident.seed())?;
    println!(
        "本端 device_id {} 指纹 {}",
        hex::encode(ident.device_id()),
        tls.fingerprint_hex()
    );

    if let Some(t) = say_text {
        say(&mut store, &space, &ident, home, t)?;
        println!("已写入本端消息：{t}");
    }

    let cfg = tls.server_config(parse_pin(expect, expect_device)?)?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let port = listener.local_addr()?.port();
    println!("监听 {}:{}", listener.local_addr()?.ip(), port);

    // 广播要在真正绑定端口之后，否则对端会拿到错的端口
    let _disc = if mdns {
        let d = Discovery::start(Announce {
            device_id: ident.device_id(),
            name: device_label(),
            platform: platform_tag().to_string(),
            port,
            spaces: vec![space.space_id],
        })?;
        println!(
            "已广播 {}，对端可用 find 自动发现",
            cozylink_core::MDNS_SERVICE
        );
        Some(d)
    } else {
        println!("未广播 mDNS（--no-mdns）");
        None
    };

    loop {
        println!("等待对端…（Ctrl-C 结束）");
        let mut stream = transport::accept(&listener, cfg.clone()).await?;
        println!("TLS 握手完成，开始同步");

        let mut ctx = make_ctx(&mut store, &space, &ident, home, "server", 1);
        if live_mode {
            // 实时阶段：同步一次后不断开，等本端 UI 通过 LiveHandle 推新事件
            let synced = match sync::serve_session(&mut stream, &mut ctx).await {
                Ok(out) => out,
                Err(e) => {
                    eprintln!("本次同步失败：{e}");
                    continue;
                }
            };
            report(&synced);

            let (handle, rx) = LiveHandle::channel();
            println!("进入实时阶段（Ctrl-C 结束）");
            match live::run(stream, &mut ctx, rx, LiveOptions::default(), None).await {
                Ok((stats, reason)) => println!("{}（{}）", stats.summary(), reason_cn(reason)),
                Err(e) => eprintln!("实时阶段结束：{e}"),
            }
            let _ = handle;
            print_timeline(&store, &space);
        } else {
            match sync::serve(&mut stream, &mut ctx).await {
                Ok(out) => {
                    report(&out);
                    print_timeline(&store, &space);
                }
                Err(e) => {
                    // 单次会话失败不该让监听退出
                    eprintln!("本次会话失败：{e}");
                }
            }
        }
    }
}

fn reason_cn(r: EndReason) -> &'static str {
    match r {
        EndReason::PeerClosed => "对端断开",
        EndReason::LocalShutdown => "本端结束",
        EndReason::IdleTimeout => "心跳超时",
    }
}

async fn sync_cmd(
    db: &Path,
    code: &str,
    addr: &str,
    expect: Option<&str>,
    say_text: Option<&str>,
) -> Result<()> {
    let mut store = Store::open(db)?;
    let ident = load_identity(&mut store)?;
    let home = load_home(&mut store)?;
    let space = space::derive(code)?;
    store.ensure_space(&space, "调试空间")?;

    let tls = TlsIdentity::from_seed(&ident.seed())?;
    println!(
        "本端 device_id {} 指纹 {}",
        hex::encode(ident.device_id()),
        tls.fingerprint_hex()
    );

    if let Some(t) = say_text {
        say(&mut store, &space, &ident, home, t)?;
        println!("已写入本端消息：{t}");
    }

    let cfg = tls.client_config(parse_pin(expect, None)?)?;
    let mut stream = transport::connect(addr, cfg).await?;
    println!("TLS 握手完成，开始同步");

    let mut ctx = make_ctx(&mut store, &space, &ident, home, "client", 2);
    let out = sync::drive(&mut stream, &mut ctx).await?;
    report(&out);
    print_timeline(&store, &space);
    Ok(())
}

/// 只浏览，不广播：确认 mDNS 到底能不能看见人
async fn discover_cmd(code: &str, secs: u64, db: Option<&Path>) -> Result<()> {
    let space = space::derive(code)?;
    let local = match db {
        Some(p) => {
            let mut s = Store::open(p)?;
            load_identity(&mut s)?.device_id()
        }
        None => DeviceIdentity::generate().device_id(),
    };

    let mut disc = Discovery::browse_only(local)?;
    println!(
        "浏览 {}（{}s），本码 space_id {}",
        cozylink_core::MDNS_SERVICE,
        secs,
        space.space_id_hex()
    );
    let peers = disc.collect(std::time::Duration::from_secs(secs)).await;
    disc.shutdown();

    if peers.is_empty() {
        println!("没有发现任何 CozyLink 设备。");
        println!("排查顺序：是否同一网段 → 路由器是否隔离 AP → Windows 防火墙是否放行 → 对方是否已打开应用");
        return Ok(());
    }

    println!();
    println!(
        "{:<17} {:<24} {:<8} {:<10} {}",
        "device_id", "地址", "平台", "名称", "同码"
    );
    for p in peers {
        println!(
            "{:<17} {:<24} {:<8} {:<10} {}",
            p.id_hex(),
            p.addr_str(),
            p.platform,
            p.name,
            if p.has_space(&space.space_id) {
                "是"
            } else {
                "否"
            }
        );
    }
    Ok(())
}

/// 发现 → 连过去 → 同步。替代 `sync --addr`，不用手填 IP。
async fn find_cmd(
    db: &Path,
    code: &str,
    secs: u64,
    say_text: Option<&str>,
    live_mode: bool,
    watch: u64,
) -> Result<()> {
    let mut store = Store::open(db)?;
    let ident = load_identity(&mut store)?;
    let home = load_home(&mut store)?;
    let space = space::derive(code)?;
    store.ensure_space(&space, "调试空间")?;

    if let Some(t) = say_text {
        say(&mut store, &space, &ident, home, t)?;
        println!("已写入本端消息：{t}");
    }

    let mut disc = Discovery::browse_only(ident.device_id())?;
    println!("搜索持有该空间的对端，最多 {secs}s…");
    let peer: Peer = disc
        .wait_for_peer(&space.space_id, std::time::Duration::from_secs(secs))
        .await
        .with_context(|| {
            format!("{secs} 秒内没找到同码设备：确认双方在同一局域网、对方已运行 serve")
        })?;
    println!("发现 {}（{}）{}", peer.name, peer.id_hex(), peer.addr_str());

    // 按广播里的 device_id pin 证书：广播可能被伪造，证书伪造不了
    let tls = TlsIdentity::from_seed(&ident.seed())?;
    let cfg = tls.client_config(PeerPin::DeviceId(peer.device_id))?;
    // 对端可能有多个网卡地址，逐个试
    let mut stream = peer.connect_first(cfg).await?;
    println!("TLS 握手完成（已按 device_id 校验），开始同步");

    let mut ctx = make_ctx(&mut store, &space, &ident, home, "client", 2);
    {
        if !live_mode {
            let out = sync::drive(&mut stream, &mut ctx).await?;
            report(&out);
            print_timeline(&store, &space);
            disc.shutdown();
            return Ok(());
        }

        // 实时阶段：同步完保留连接
        let out = sync::drive_session(&mut stream, &mut ctx).await?;
        report(&out);
        let (handle, rx) = LiveHandle::channel();
        println!(
            "进入实时阶段{}",
            if watch > 0 {
                format!("（{watch} 秒后自动退出）")
            } else {
                "（Ctrl-C 结束）".to_string()
            }
        );

        let running = live::run(stream, &mut ctx, rx, LiveOptions::default(), None);
        tokio::pin!(running);
        let idle = tokio::time::sleep(std::time::Duration::from_secs(watch));
        tokio::pin!(idle);
        if watch > 0 {
            tokio::select! {
                res = &mut running => match res {
                    Ok((stats, reason)) => println!("{}（{}）", stats.summary(), reason_cn(reason)),
                    Err(e) => eprintln!("实时阶段结束：{e}"),
                },
                _ = &mut idle => {
                    handle.shutdown();
                    if let Ok((stats, reason)) = running.await {
                        println!("{}（{}）", stats.summary(), reason_cn(reason));
                    }
                }
            }
        } else {
            match running.await {
                Ok((stats, reason)) => println!("{}（{}）", stats.summary(), reason_cn(reason)),
                Err(e) => eprintln!("实时阶段结束：{e}"),
            }
        }
    }
    print_timeline(&store, &space);
    disc.shutdown();
    Ok(())
}

fn report(out: &Outcome) {
    println!("本次同步：拉取 {} 条，推送 {} 条", out.pulled, out.pushed);
}

/// 一个进程内起两端，走真实 TCP + TLS，互相 pin 指纹。
/// 覆盖：事件同步 + 附件引用 + 回源拉取（含校验与落盘）。
async fn demo(code: &str, addr: &str) -> Result<()> {
    let space = space::derive(code)?;
    let tmp = std::env::temp_dir();
    let pid = std::process::id();
    let db_a = tmp.join(format!("cozylink-demo-a-{pid}.db"));
    let db_b = tmp.join(format!("cozylink-demo-b-{pid}.db"));
    let blobs_b = tmp.join(format!("cozylink-demo-blobs-{pid}"));
    let media = tmp.join(format!("cozylink-demo-media-{pid}.bin"));
    let _ = std::fs::remove_dir_all(&blobs_b);
    for p in [&db_a, &db_b] {
        let _ = std::fs::remove_file(p);
    }

    let mut store_a = Store::open(&db_a)?;
    let mut store_b = Store::open(&db_b)?;
    let ident_a = load_identity(&mut store_a)?;
    let ident_b = load_identity(&mut store_b)?;
    let home_a = load_home(&mut store_a)?;
    let home_b = load_home(&mut store_b)?;
    store_a.ensure_space(&space, "A")?;
    store_b.ensure_space(&space, "B")?;

    say(&mut store_a, &space, &ident_a, home_a, "A：今晚吃火锅")?;
    say(&mut store_a, &space, &ident_a, home_a, "A：我买菜")?;
    say(&mut store_b, &space, &ident_b, home_b, "B：我加班，晚点到")?;

    // 附件：8 MiB 文件，只在 A 的磁盘上
    let size = 8 * 1024 * 1024;
    let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
    std::fs::write(&media, &data)?;
    drop(data);
    let hash = cozylink_core::transfer::hash_file(&media).await?;
    say_media(&mut store_a, &space, &ident_a, home_a, &media, &hash)?;

    let tls_a = TlsIdentity::from_seed(&ident_a.seed())?;
    let tls_b = TlsIdentity::from_seed(&ident_b.seed())?;
    println!(
        "A device_id {} 指纹 {}",
        hex::encode(ident_a.device_id()),
        tls_a.fingerprint_hex()
    );
    println!(
        "B device_id {} 指纹 {}",
        hex::encode(ident_b.device_id()),
        tls_b.fingerprint_hex()
    );

    let server_cfg = tls_a.server_config(PeerPin::Fingerprint(tls_b.fingerprint()))?;
    let client_cfg = tls_b.client_config(PeerPin::Fingerprint(tls_a.fingerprint()))?;

    let listener = tokio::net::TcpListener::bind(addr).await?;
    let real_addr = listener.local_addr()?.to_string();
    println!("监听 {real_addr}");

    let mut ctx_a = make_ctx(&mut store_a, &space, &ident_a, home_a, "A", 1);
    let mut ctx_b = make_ctx(&mut store_b, &space, &ident_b, home_b, "B", 2);
    ctx_b.blobs_root = Some(blobs_b.clone());
    ctx_b.wanted_blobs = vec![hash.clone()];

    let started = Instant::now();
    let srv = async {
        let mut s = transport::accept(&listener, server_cfg).await?;
        sync::serve(&mut s, &mut ctx_a).await
    };
    let cli = async {
        let mut s = transport::connect(&real_addr, client_cfg).await?;
        sync::drive(&mut s, &mut ctx_b).await
    };
    let (r1, r2) = tokio::join!(srv, cli);
    let elapsed = started.elapsed();
    let (r1, r2) = (r1?, r2?);
    println!();
    println!("服务端 A：拉取 {} 推送 {}", r1.pulled, r1.pushed);
    println!("客户端 B：拉取 {} 推送 {}", r2.pulled, r2.pushed);

    print_timeline(&store_b, &space);

    // 附件是否真的落到 B 的磁盘并校验通过
    let local = store_b.local_blob_path(&hash, &ident_b.device_id())?;
    let landed = local
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    println!();
    println!(
        "附件：{:.1} MiB，落盘 {} 字节，耗时 {:.2}s（{:.1} MiB/s）",
        size as f64 / 1024.0 / 1024.0,
        landed,
        elapsed.as_secs_f64(),
        size as f64 / 1024.0 / 1024.0 / elapsed.as_secs_f64()
    );

    for (name, st) in [("A", &store_a), ("B", &store_b)] {
        let n = st.timeline(&space.space_id)?.len();
        let segs = st.segment_count(&space.space_id)?;
        println!("{name}：消息 {n} 条，段 {segs} 个");
        if n != 4 || segs != 2 {
            anyhow::bail!("{name} 同步结果不符：消息 {n}，段 {segs}");
        }
    }
    if landed != size as u64 {
        anyhow::bail!("附件未正确落地：{landed} != {size}");
    }
    Ok(())
}

fn selftest(db: &Path, code: &str) -> Result<()> {
    let d = space::derive(code)?;
    println!("邀请码   {}", space::pretty(&d.normalized));
    println!("space_id {}", d.space_id_hex());

    let mut store = Store::open(db)?;
    store.ensure_space(&d, "自检空间")?;

    let ident = load_identity(&mut store)?;
    let home = load_home(&mut store)?;

    let seg_a = b"segment-A".to_vec();
    store.ensure_segment(&seg_a, &d.space_id, b"genesis-A", 1_000)?;
    for (i, text) in ["今晚吃火锅", "我买菜", "八点开饭"].iter().enumerate() {
        let lamport = store.max_lamport(&d.space_id)? + 1;
        let ev = build(
            &d.space_key,
            &ident,
            EventDraft {
                space_id: &d.space_id,
                segment_id: &seg_a,
                home_id: &home,
                lamport,
                ts_ms: 1_000 + i as i64 * 60_000,
                etype: EventType::EventMessage,
                payload: cozylink_core::event::text_payload(text, None),
                parents: vec![],
            },
        )?;
        store.insert_text_event(&ev, text)?;
    }

    let seg_b = b"segment-B".to_vec();
    store.ensure_segment(&seg_b, &d.space_id, b"genesis-B", 30_000)?;
    let ev = build(
        &d.space_key,
        &ident,
        EventDraft {
            space_id: &d.space_id,
            segment_id: &seg_b,
            home_id: &home,
            lamport: 1,
            ts_ms: 30_000,
            etype: EventType::EventMessage,
            payload: cozylink_core::event::text_payload("我在外面吃过了", None),
            parents: vec![],
        },
    )?;
    store.insert_text_event(&ev, "我在外面吃过了")?;

    print_timeline(&store, &d);
    println!();
    println!("段数量 {}，校验通过", store.segment_count(&d.space_id)?);
    Ok(())
}
