//! CozyLink 的 C ABI 边界。
//!
//! 设计目标是**薄**：这里只做三件事——把 JSON 送进引擎、把 JSON 事件送出去、
//! 管住指针生命周期。所有业务语义在 `cozylink-core::app`。
//!
//! Dart 侧约定：
//!   1. `czl_open({"db": "..."})` 拿到句柄；
//!   2. `czl_set_event_cb` 注册回调（在引擎线程上调用，回调里不要反向同步调用 `czl_request`）；
//!   3. `czl_request` 只投递，返回 id；结果与事件都从回调里来；
//!   4. 退出时 `czl_close`。
//!
//! 帧格式（回调与请求共用）：
//!   - 应答 `{"v":1,"type":"reply","id":N,"ok":true,"result":{...}}`
//!   - 失败 `{"v":1,"type":"reply","id":N,"ok":false,"error":{"code":"..","message":".."}}`
//!   - 事件 `{"v":1,"type":"event","kind":"peer.up","data":{...}}`

mod engine;

pub use engine::{czl_close, czl_last_error, czl_open, czl_request, czl_set_event_cb};
pub use engine::{czl_string_free, czl_version, Engine, EventCallback};

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::sync::mpsc as std_mpsc;
    use std::sync::Mutex;
    use std::time::Duration;

    fn tmp_db(tag: &str) -> String {
        let p = std::env::temp_dir().join(format!("czl-ffi-{tag}-{}.db", std::process::id()));
        for s in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", p.display(), s));
        }
        p.to_string_lossy().to_string()
    }

    #[test]
    fn reply_carries_result_and_id() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cfg = serde_json::json!({ "db": tmp_db("reply") });
        let engine = Engine::open_with_sink_for_test(&cfg, tx).unwrap();

        let id = engine
            .request(r#"{"method":"space.add","params":{"code":"K7M9-XD4B","name":"家"}}"#.into());
        assert!(id > 0);

        let reply = rx.blocking_recv().expect("应有应答");
        assert_eq!(reply["type"], "reply");
        assert_eq!(reply["id"], id);
        assert_eq!(reply["ok"], true);
        let sid = reply["result"]["space_id"].as_str().unwrap().to_string();
        assert_eq!(
            sid,
            cozylink_core::space::derive("K7M9-XD4B")
                .unwrap()
                .space_id_hex()
        );

        // 发一条再读回来
        let send =
            format!(r#"{{"method":"message.send","params":{{"space":"{sid}","text":"你好"}}}}"#);
        engine.request(send);
        let r = rx.blocking_recv().unwrap();
        assert_eq!(r["ok"], true, "{r}");

        let list =
            format!(r#"{{"method":"message.list","params":{{"space":"{sid}","limit":10}}}}"#);
        engine.request(list);
        let r = rx.blocking_recv().unwrap();
        assert_eq!(r["result"][0]["body"], "你好");

        engine.close();
    }

    #[test]
    fn errors_are_structured() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cfg = serde_json::json!({ "db": tmp_db("err") });
        let engine = Engine::open_with_sink_for_test(&cfg, tx).unwrap();

        engine.request(r#"{"method":"space.derive","params":{"code":"ab"}}"#.into());
        let r = rx.blocking_recv().unwrap();
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "invalid_code");
        assert!(!r["error"]["message"].as_str().unwrap().is_empty());

        // sync.now 已实现：没发现任何对端时如实返回 no_peer
        engine.request(r#"{"method":"sync.now","params":{}}"#.into());
        let r = rx.blocking_recv().unwrap();
        assert_eq!(r["ok"], true);
        assert_eq!(r["result"]["reason"], "no_peer");

        // blob.fetch 已接入：缺参数时报 bad_request，不再是 not_implemented
        engine.request(r#"{"method":"blob.fetch","params":{}}"#.into());
        let r = rx.blocking_recv().unwrap();
        assert_eq!(r["error"]["code"], "bad_request");

        // transfer.list 已接入：空库里就是空清单
        engine.request(r#"{"method":"transfer.list","params":{}}"#.into());
        let r = rx.blocking_recv().unwrap();
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["result"]["pending"], 0);

        engine.request("{ not json".into());
        let r = rx.blocking_recv().unwrap();
        assert_eq!(r["error"]["code"], "bad_request");

        engine.close();
    }

    // ---------- 两台引擎真实互通 ----------

    /// 发请求并等到对应 id 的应答（事件会被跳过）
    fn call(
        engine: &Engine,
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
        req: serde_json::Value,
    ) -> serde_json::Value {
        let id = engine.request(req.to_string());
        assert!(id > 0, "请求未被受理：{req}");
        loop {
            let v = rx.blocking_recv().expect("引擎线程已退出");
            if v["type"] == "reply" && v["id"] == id {
                return v;
            }
        }
    }

    #[test]
    fn two_engines_sync_over_loopback() {
        let (txa, mut rxa) = tokio::sync::mpsc::unbounded_channel();
        let (txb, mut rxb) = tokio::sync::mpsc::unbounded_channel();
        let a = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("net-a") }), txa)
            .unwrap();
        let b = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("net-b") }), txb)
            .unwrap();

        // A：加入空间 → 发一条 → 起监听（端口交给系统分配）
        let space = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B","name":"家"}}),
        );
        let sid = space["result"]["space_id"].as_str().unwrap().to_string();
        assert_eq!(
            call(
                &a,
                &mut rxa,
                serde_json::json!({"method":"message.send","params":{"space":sid,"text":"来自A"}})
            )["ok"],
            true
        );
        let started = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"engine.start","params":{"port":0}}),
        );
        let port = started["result"]["port"].as_u64().unwrap();
        assert!(port > 0);

        // B：同一邀请码 → 直连 A 同步
        call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B"}}),
        );
        let sync = call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"peer.sync","params":{"addr":format!("127.0.0.1:{port}")}}),
        );
        assert_eq!(sync["ok"], true, "同步失败：{sync}");
        assert_eq!(sync["result"]["pulled"], 1, "{sync}");

        // B 本地时间线应出现 A 的消息
        let list = call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"message.list","params":{"space":sid,"limit":10}}),
        );
        assert_eq!(list["result"][0]["body"], "来自A", "{list}");

        // A 侧会话应已结束（一次性同步）
        let status = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"engine.status","params":{}}),
        );
        assert_eq!(status["result"]["started"], true);
        assert_eq!(status["result"]["port"], port);

        a.close();
        b.close();
    }

    /// 附件链路走引擎：待下载清单 → 进度事件 → 拉完清单清空
    #[test]
    fn transfer_list_and_progress() {
        let (txa, mut rxa) = tokio::sync::mpsc::unbounded_channel();
        let (txb, mut rxb) = tokio::sync::mpsc::unbounded_channel();
        let a = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("blob-a") }), txa)
            .unwrap();
        let b = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("blob-b") }), txb)
            .unwrap();

        // A：建群、备一个 2MiB 的文件发出去、起监听
        let sid = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B","name":"家"}}),
        )["result"]["space_id"]
            .as_str()
            .unwrap()
            .to_string();

        let dir = std::env::temp_dir().join(format!("czl-blob-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("payload.bin");
        std::fs::write(&file, vec![7u8; 2 * 1024 * 1024]).unwrap();

        let sent = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"message.sendMedia","params":{
                "space":sid, "path":file.display().to_string(), "name":"payload.bin"
            }}),
        );
        assert_eq!(sent["ok"], true, "{sent}");
        let hash = sent["result"]["blob_hash"].as_str().unwrap().to_string();

        let port = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"engine.start","params":{"port":0}}),
        )["result"]["port"]
            .as_u64()
            .unwrap();

        // B：同码进群 → 同步拿引用
        call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B"}}),
        );
        let sync = call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"peer.sync","params":{"addr":format!("127.0.0.1:{port}")}}),
        );
        assert_eq!(sync["ok"], true, "{sync}");

        // 清单里应有 1 条，且因为测试环境没有 mDNS，源设备显示为不在线
        let list = call(&b, &mut rxb, serde_json::json!({"method":"transfer.list","params":{}}));
        assert_eq!(list["result"]["pending"], 1, "{list}");
        let item = &list["result"]["items"][0];
        assert_eq!(item["hash"], hash.as_str());
        assert_eq!(item["name"], "payload.bin");
        assert_eq!(item["online"], false);

        // 拉附件：期间必须收到进度事件
        let id = b.request(
            serde_json::json!({"method":"blob.fetch","params":{
                "addr":format!("127.0.0.1:{port}"), "hash":hash
            }})
            .to_string(),
        );
        let mut progress = 0;
        let reply = loop {
            let v = rxb.blocking_recv().expect("引擎线程退出");
            if v["type"] == "event" && v["kind"] == "transfer.progress" {
                progress += 1;
            }
            if v["type"] == "reply" && v["id"] == id {
                break v;
            }
        };
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["result"]["bytes"], 2 * 1024 * 1024);
        assert!(progress > 0, "下载过程中必须有 transfer.progress");

        // 到手后清单应清空
        let list = call(&b, &mut rxb, serde_json::json!({"method":"transfer.list","params":{}}));
        assert_eq!(list["result"]["pending"], 0, "{list}");

        a.close();
        b.close();
    }

    /// 图片消息：发送端生成缩略图，接收端只自动拉缩略图、原图仍按需
    #[test]
    fn image_message_has_thumb() {
        let (txa, mut rxa) = tokio::sync::mpsc::unbounded_channel();
        let (txb, mut rxb) = tokio::sync::mpsc::unbounded_channel();
        let a = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("img-a") }), txa)
            .unwrap();
        let b = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("img-b") }), txb)
            .unwrap();

        let sid = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B","name":"图"}}),
        )["result"]["space_id"]
            .as_str()
            .unwrap()
            .to_string();

        // 造一张 1600×1200 的渐变图：够大，缩略图必然要缩
        let dir = std::env::temp_dir().join(format!("czl-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("photo.png");
        let mut buf = image::RgbImage::new(1600, 1200);
        for (x, y, px) in buf.enumerate_pixels_mut() {
            *px = image::Rgb([(x % 256) as u8, (y % 256) as u8, 128]);
        }
        image::DynamicImage::ImageRgb8(buf).save(&png).unwrap();
        let original_size = std::fs::metadata(&png).unwrap().len();

        let sent = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"message.sendMedia","params":{
                "space":sid, "path":png.display().to_string()
            }}),
        );
        assert_eq!(sent["ok"], true, "{sent}");
        assert_eq!(sent["result"]["kind"], "image", "图片要按 image 归类");
        assert_eq!(sent["result"]["blob_size"], original_size as i64);

        let port = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"engine.start","params":{"port":0}}),
        )["result"]["port"]
            .as_u64()
            .unwrap();

        call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B"}}),
        );
        call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"peer.sync","params":{"addr":format!("127.0.0.1:{port}")}}),
        );

        let list = call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"message.list","params":{"space":sid,"limit":10}}),
        );
        let m = &list["result"][0];
        assert_eq!(m["kind"], "image", "{list}");
        let thumb = m["thumb_hash"].as_str().unwrap_or_default().to_string();
        assert!(!thumb.is_empty(), "图片消息必须带缩略图哈希：{list}");
        assert!(m["thumb_path"].is_null(), "缩略图还没拉，不该有本地路径");
        assert!(m["local_path"].is_null(), "原图绝不该自动下载");

        // 只拉缩略图
        let got = call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"blob.fetch","params":{
                "addr":format!("127.0.0.1:{port}"), "hash":thumb, "role":"thumb"
            }}),
        );
        assert_eq!(got["ok"], true, "{got}");
        let bytes = got["result"]["bytes"].as_u64().unwrap();
        assert!(bytes > 0 && bytes <= 64 * 1024, "缩略图体积应在 64KB 内：{bytes}");

        // 缩略图到手后：thumb_path 有值，原图依旧没下
        let list = call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"message.list","params":{"space":sid,"limit":10}}),
        );
        let m = &list["result"][0];
        assert!(m["thumb_path"].as_str().is_some_and(|p| !p.is_empty()), "{list}");
        assert!(m["local_path"].is_null(), "原图仍然要用户点了才下：{list}");

        // 待下载清单里只算原图，不算缩略图
        let pending = call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"transfer.list","params":{}}),
        );
        assert_eq!(pending["result"]["pending"], 1, "{pending}");

        a.close();
        b.close();
    }

    /// 搜索走引擎：发几条 → 搜 3 字以上（FTS）与 2 字（LIKE 兜底）都要能中
    #[test]
    fn message_search_end_to_end() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let e = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("search") }), tx)
            .unwrap();

        let sid = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B","name":"搜"}}),
        )["result"]["space_id"]
            .as_str()
            .unwrap()
            .to_string();

        for text in ["周末去吃火锅", "火锅底料记得买", "别忘了带伞"] {
            let r = call(
                &e,
                &mut rx,
                serde_json::json!({"method":"message.send","params":{"space":sid,"text":text}}),
            );
            assert_eq!(r["ok"], true, "{r}");
        }

        // 2 字：走 LIKE 兜底（trigram 造不出 2 字查询）
        let hits = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"message.search","params":{"space":sid,"query":"火锅"}}),
        );
        assert_eq!(hits["ok"], true, "{hits}");
        assert_eq!(hits["result"].as_array().unwrap().len(), 2, "{hits}");
        // 倒序：最近的在最前
        assert_eq!(hits["result"][0]["body"], "火锅底料记得买", "{hits}");

        // 3 字以上：走 FTS
        let hits = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"message.search","params":{"space":sid,"query":"火锅底料"}}),
        );
        assert_eq!(hits["result"].as_array().unwrap().len(), 1, "{hits}");

        // 搜不着的返回空数组，不是报错
        let hits = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"message.search","params":{"space":sid,"query":"宇宙飞船"}}),
        );
        assert_eq!(hits["ok"], true, "{hits}");
        assert_eq!(hits["result"].as_array().unwrap().len(), 0, "{hits}");

        e.close();
    }

    /// 时间线要能告诉界面"这里有两条独立记录"：seg_id 不同、各自的 start_ts 有值
    #[test]
    fn timeline_exposes_segment_boundaries() {
        let (txa, mut rxa) = tokio::sync::mpsc::unbounded_channel();
        let (txb, mut rxb) = tokio::sync::mpsc::unbounded_channel();
        let a = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("seg-a") }), txa)
            .unwrap();
        let b = Engine::open_with_sink_for_test(&serde_json::json!({ "db": tmp_db("seg-b") }), txb)
            .unwrap();

        let sid = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B","name":"段"}}),
        )["result"]["space_id"]
            .as_str()
            .unwrap()
            .to_string();

        call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"message.send","params":{"space":sid,"text":"A 写的"}}),
        );
        let port = call(
            &a,
            &mut rxa,
            serde_json::json!({"method":"engine.start","params":{"port":0}}),
        )["result"]["port"]
            .as_u64()
            .unwrap();

        call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"space.add","params":{"code":"K7M9-XD4B"}}),
        );
        // B 先在自己的段里写一条，再去同步：两台设备各自独立记录 → 两条段
        call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"message.send","params":{"space":sid,"text":"B 写的"}}),
        );
        call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"peer.sync","params":{"addr":format!("127.0.0.1:{port}")}}),
        );

        let list = call(
            &b,
            &mut rxb,
            serde_json::json!({"method":"message.list","params":{"space":sid,"limit":20}}),
        );
        let rows = list["result"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{list}");

        let mut segs: Vec<String> = Vec::new();
        for r in rows {
            let seg = r["segment_id"].as_str().unwrap_or_default();
            assert!(!seg.is_empty(), "每条消息都要带 segment_id：{r}");
            assert!(
                r["segment_start_ts"].as_i64().unwrap_or(0) > 0,
                "段起始时间必须有值：{r}"
            );
            if !segs.contains(&seg.to_string()) {
                segs.push(seg.to_string());
            }
        }
        assert_eq!(segs.len(), 2, "两台设备各自成段，界面才能画出分隔条：{list}");

        a.close();
        b.close();
    }

    /// 诊断页与设备页的数据源：diag.get / diag.log / device.rename / peer.alias
    #[test]
    fn diagnostics_and_alias_roundtrip() {
        let db = tmp_db("diag");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let e = Engine::open_with_sink_for_test(
            &serde_json::json!({ "db": db, "device_name": "宿主机名" }),
            tx,
        )
        .unwrap();

        let diag = call(&e, &mut rx, serde_json::json!({"method":"diag.get","params":{}}));
        assert_eq!(diag["ok"], true, "{diag}");
        let r = &diag["result"];
        assert_eq!(r["device_id"].as_str().unwrap().len(), 16);
        assert_eq!(r["name"], "宿主机名");
        assert_eq!(r["started"], false);
        assert_eq!(r["port"], 0);
        assert!(r["db"].as_str().is_some_and(|p| p.ends_with(".db")), "{diag}");
        assert!(r["addrs"].is_array(), "地址列表即使是空的也要是数组：{diag}");
        assert!(!r["addr_text"].as_str().unwrap_or_default().is_empty());

        let log = call(&e, &mut rx, serde_json::json!({"method":"diag.log","params":{}}));
        assert_eq!(log["ok"], true, "{log}");
        assert!(log["result"]["lines"].is_array());

        // 改名：写库、立刻改掉 identity 里的名字
        let renamed = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"device.rename","params":{"name":" 书房电脑 "}}),
        );
        assert_eq!(renamed["ok"], true, "{renamed}");
        assert_eq!(renamed["result"]["name"], "书房电脑", "首尾空格要去掉");
        assert_eq!(renamed["result"]["restart_required"], false, "没在广播就不用重启");

        let me = call(&e, &mut rx, serde_json::json!({"method":"identity.get","params":{}}));
        assert_eq!(me["result"]["name"], "书房电脑");

        // 空名要明确拒绝，不能把广播名改没了
        let bad = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"device.rename","params":{"name":"   "}}),
        );
        assert_eq!(bad["error"]["code"], "bad_request");

        // 对端别名：写、读回、清除
        let id = "aabbccddeeff0011";
        let set = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"peer.alias","params":{"device_id":id,"name":"客厅平板"}}),
        );
        assert_eq!(set["ok"], true, "{set}");
        assert_eq!(set["result"]["alias"], "客厅平板");

        let cleared = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"peer.alias","params":{"device_id":id,"name":""}}),
        );
        assert!(cleared["result"]["alias"].is_null(), "{cleared}");

        // 非 8 字节的 id 要拒绝
        let bad = call(
            &e,
            &mut rx,
            serde_json::json!({"method":"peer.alias","params":{"device_id":"zz","name":"x"}}),
        );
        assert_eq!(bad["error"]["code"], "bad_request");
        e.close();

        // 重开：改名要活过重启（宿主仍然传主机名，库里存的优先）
        let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel();
        let again = Engine::open_with_sink_for_test(
            &serde_json::json!({ "db": db, "device_name": "宿主机名" }),
            tx2,
        )
        .unwrap();
        let me = call(&again, &mut rx2, serde_json::json!({"method":"identity.get","params":{}}));
        assert_eq!(me["result"]["name"], "书房电脑", "改名必须持久化");
        again.close();
    }

    // ---------- 真实 C ABI 冒烟：模拟 Dart 那边的调用方式 ----------
    static COLLECTED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static WAKE: Mutex<Option<std_mpsc::Sender<String>>> = Mutex::new(None);

    extern "C" fn on_event(
        json: *const std::ffi::c_char,
        len: usize,
        _user: *mut std::ffi::c_void,
    ) {
        let bytes = unsafe { std::slice::from_raw_parts(json as *const u8, len) };
        let text = String::from_utf8_lossy(bytes).to_string();
        COLLECTED.lock().unwrap().push(text.clone());
        if let Some(tx) = WAKE.lock().unwrap().as_ref() {
            let _ = tx.send(text);
        }
    }

    #[test]
    fn c_abi_smoke() {
        let (tx, rx) = std_mpsc::channel::<String>();
        *WAKE.lock().unwrap() = Some(tx);

        // 路径含反斜杠，必须由 serde 负责转义
        let cfg = CString::new(serde_json::json!({ "db": tmp_db("abi") }).to_string()).unwrap();
        let e = czl_open(cfg.as_ptr());
        assert!(!e.is_null(), "czl_open 失败");

        assert_eq!(czl_set_event_cb(e, Some(on_event), std::ptr::null_mut()), 0);

        let req = CString::new(r#"{"method":"identity.get","params":{}}"#).unwrap();
        let id = czl_request(e, req.as_ptr());
        assert!(id > 0);

        let got = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("回调应被调用");
        let v: serde_json::Value = serde_json::from_str(&got).unwrap();
        assert_eq!(v["id"], id);
        assert_eq!(v["ok"], true);
        assert_eq!(v["result"]["device_id"].as_str().unwrap().len(), 16);

        czl_close(e);
        *WAKE.lock().unwrap() = None;
    }
}
