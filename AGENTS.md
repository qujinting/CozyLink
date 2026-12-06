# AGENTS.md — CozyLink 开发交接

给任何接手本项目的 AI / 人。**改完代码就更新第 4 节和第 9 节，各一行，别写小作文。**
需求细节看 `docs/01-需求规格.md`，技术决策看 `docs/02-技术选型.md`；本文件只做快速索引与红线。

## 1. 一句话

局域网内多设备同步 + 直传工具（Win + Android）。**不是 IM，不常驻，不走公网。**

## 2. 硬约束（违反即方向错，先看这里再动手）

| # | 约束 | 原因 |
|---|---|---|
| 1 | 无服务端、无守护进程。Rust 核心是同进程 cdylib，关窗即退出 | 用户明确不要常驻服务 |
| 1a | **唯一例外（Android）**：切到后台且引擎仍在工作时，起前台服务 + 唤醒锁；回前台立刻释放；`START_NOT_STICKY`，被杀不自动重启 | 2026-12-02 用户要求"切后台不能中断下载"。范围限于"有活的期间"，不是常驻 |
| 2 | 纯局域网，不做公网中继 | 定位就是替代"平板↔手机"的本地互联 |
| 3 | **邀请码 = 群身份 + 群密钥**（`space_id=BLAKE3(code)`，`key=Argon2id(code)`） | 免密钥分发、免审批、离线可建群 |
| 4 | 同码自动合并，**按段整块拼接**，不按时间戳交错 | 否则会拼出没发生过的对话 |
| 5 | 附件只同步引用，下载**必须回源设备** | 单源可信，避免副本争议 |
| 6 | 图片缩略图例外：自动拉取（≤64KB） | 体验底线 |
| 7 | 新设备同步全量历史（不含附件实体） | 换机即完整 |
| 8 | 单空间 ≤100 人 | 已确认 |
| 9 | 许可证 Apache-2.0 | 已确认 |
| 10 | 1:1 私聊 = 双人空间（随机长码，不展示） | 复用一套协议 |

**界面约定（2026-12-06 起）**：颜色只从 `app/lib/theme.dart` 的 `CozyTokens` 取，禁止写死 `Color(0x…)`；
列表页一律 `reverse: true` 贴底；断点常量只有一个 `kBreakDesktop = 900`。

## 3. 技术栈（已定稿，别再选型）

Flutter 3.50 UI（dart:ffi，无 codegen）｜ Rust 1.100 核心（cdylib + 手写 C ABI/JSON）｜ tokio ｜ **TCP + TLS 1.3**（不是 QUIC，后端用 `ring` 非 aws-lc-rs）｜ mDNS（mdns-sd）｜ protobuf(prost) ｜ SQLite(rusqlite, WAL, FTS5 trigram) ｜ BLAKE3 ｜ XChaCha20-Poly1305 ｜ Ed25519

## 4. 现状（每轮更新）

**已完成（M0 协议层跑通）**
- `space` 邀请码派生（归一化 + Crockford 纠错 + Argon2id）
- `crypto` 设备身份、事件加解密（aad 绑定 space_id）
- `event` 规范化字节 → id → 签名 → 验签
- `store` 迁移内嵌、幂等写事件、段排序时间线、FTS（trigram）
- `framing` 长度前缀帧（上限 1MiB）
- `transport` TLS 1.3 + 双向证书指纹 pin
- `sync` 段摘要 + 区间拉取，幂等可重连
- `transfer` 单源分块传输：256 KiB/块、位图续传、BLAKE3 校验、可读错误码
- `discovery` mDNS 广播 + 浏览，`PeerPin::DeviceId` 按广播的 device_id pin 证书；多候选地址按序重试
- `live` 长连接实时阶段：双向推送、20s 心跳、75s 判定对端失联
- `app` 用例层：开库、加入空间、发文本、读时间线（FFI 与 CLI 共用）
- `cozylink-ffi` 7 个导出函数，JSON 请求/应答 + 事件回调，含 C 头文件
- 引擎网络：`engine.start` 绑定端口 + mDNS 广播 + 接受循环，每会话独立 Store 连接；
  `peer.sync` 直连同步，`sync.now` 遍历 mDNS 对端；入站实时事件转 `message.new`
- CLI：`gen / space / init / selftest / serve / sync / discover / find / demo`
- `app/` Flutter 壳：首页（本机身份 + 空间列表 + 输码进群 + 手填地址）、会话页（消息流 + 发送 + 手动同步 + 附件卡片）
- CLI 新增 `send-file <db> <code> <path>` 与 `fetch-blob <db> <code> <addr> <hash>`：
  桌面端发文件 / 按哈希回源拉取，也是附件链路的测试工具
- 手机端可发文件：`message.sendMedia` + 系统文件选择器（MethodChannel `pickFile`）
- 手动同步会记住对端地址（`_rememberPeer`），同步完立刻能下载附件
- 传输可见：`transfer.progress`（200ms 限流）+ 卡片进度条 + 会话页「下载全部」按待下载计数打角标；
  中断的传输在清单里显示"可续传"，点「继续」接着传
- 界面外壳（UI-C）：`screens/shell.dart` 按 900 断点分叉 —— 桌面三栏（导轨 64 自绘 + 空间列表 292 +
  会话 + 右栏 300「概览/待收/设备」）/ 手机单栈（`NavigationBar` 62 + 四页签，图标 22 / 标签 10.5，
  选中态由 `WidgetStateProperty.resolveWith` 给色，会话页推路由、不显示导航）；
  `screens/transfer_screen.dart`（待收清单 + 续传 + 全部下载）、`join_screen.dart`（输码整页，
  替换原对话框）、`space_list.dart`（两端共用的空间列表 + 码牌 + 复制）
- 设备 / 设置 / 诊断三页（UI-D，需求 FR-11）：
  - 设备页可给对端起本地别名（`peer.alias` → `setting` 的 `peer_name:*`，重启仍在），标题优先显示别名、
    对端自称降为副标题；撤销授权仍未做（要签名事件 + 密钥轮换，M3）
  - 设置页可改本机名（`device.rename` → `setting.device_name`，开库时优先于宿主传的主机名；
    正在广播时自动 stop→start 换 mDNS 名）；没有语言/头像/主题这类假开关
  - 诊断页（`screens/diagnostics_screen.dart`）一屏给出地址/端口/指纹/库路径/坐标/最近日志，
    一个对端都没有时给 AP 隔离 / 防火墙 / 公用网络的排查清单；日志可一键复制
- 日志环形缓冲：`logging` 除了 logcat/stderr 还留最近 300 条在内存（`recent()` / `since(seq)`），
  `diag.log{since}` 增量取；**只在内存不落盘**，关应用即清空
- 本机地址探测：`netinfo::local_addrs()` 用 UDP `connect` 探默认路由拿源地址（不发包、不加 C 依赖），
  多网卡/VPN 环境下可能只给出正在用的那张——诊断页有对应说明
- 时间线模型：`app/lib/timeline.dart` 的 `sealed TimelineItem { MsgItem | SegmentItem }`；
  段分隔条按 segment_id 分组自动生成（第一段不出），文案带设备名/起始时间/条数，琥珀底。
  引擎 `message_json` 增补 `segment_id` + `segment_start_ts`（库里 segment 表已有，纯加字段）
- 界面令牌：`app/lib/theme.dart` 照 `docs/ui/tokens.css` 落 `CozyTokens`（ThemeExtension，浅/深各一套）+
  `cozyLight()/cozyDark()`；`mono()`/`serif()`/`label()` 三个文本助手。业务代码只准用语义色，
  别再写死 `Color(0x…)`。已对齐：纸底、对方白卡 1px 边、气泡单侧压平、状态色（已下载 moss /
  在传 amber / 离线 slate）、FAB 实心苔绿、SnackBar 胶囊深墨底
- 日志：`cozylink_core::logging` 统一装配（安卓进 logcat，tag `CozyLink`；桌面进 stderr）。
  引擎/同步/传输/发现关键路径都有埋点，`czl_open` 装 panic hook；级别可被 config 的 `log` 字段或
  `CZL_LOG` 环境变量（CLI）覆盖
- 图片缩略图（FR-4.5）：`media::make_thumb` 最长边 512 / ≤64KB / JPEG q75（需求原写 WebP，
  改 JPEG 是因为有损 WebP 要 libwebp 这个 C 依赖）；发送时生成并登记为 `role=thumb` 的独立 blob，
  事件带 `thumb_hash` + `blurhash`；接收端 `_autoThumbs` 自动拉（`blob.fetch{role:"thumb"}`），
  原图仍要用户点。图片消息 `kind=image`（`BlobKind` 按 mime 归类），UI 直接显示缩略图
- blurhash 占位：发送端 `blurhash` crate 算 4×3 分量存 `message.blurhash`，缩略图没到手
  （通常源离线）时 Dart 侧 `BlurHash.decode` 自解码成 32×24 模糊图。解码器是手写的（约 90 行），
  `tool/ffi_smoke.dart` 里有一条往返自检（纯色图 → Rust 编码 → Dart 解码 → 颜色对齐）
- 对端地址持久化：同步成功或 mDNS 发现时把 `device_id → addr` 写进 `setting` 的 `peer_addr:*`，
  重启后 `peer_list` 带回（标记 `known`/`online:false`），附件与缩略图仍能回源
- `app/lib/native.dart` dart:ffi 绑定：请求返回 Future、事件走 Stream；`tool/ffi_smoke.dart` 无窗口跑通全链路
- Android 侧：`MainActivity`（MulticastLock / 应用目录 / 保活开关）+ `KeepAliveService`（前台服务 + partial WakeLock）
- 首页「手填地址同步」：mDNS 不通时直接连 `IP:端口`（`peer.sync`），已用它跑通 **安卓 ↔ Windows 真实跨平台同步**
- **安卓已编译并实测通过**（APK 装进 API 37 模拟器）：身份生成、端口绑定 34343、`MulticastLock`、
  输码进群（Argon2id）、发消息与时间线渲染、切后台起前台服务 + `PARTIAL_WAKE_LOCK`、回前台自动释放
- 界面设计：`docs/ui/` 两套高保真原型（桌面三栏 / 手机四屏）+ 设计令牌 + 规范页，纯静态无依赖；要点见 `docs/ui/README.md`

**未做**
- 附件：收发双向可用，进度可见。`blob.fetch{addr,hash,device_id?}` 走 `SessionMode::Blob` 专用连接；
  传输中按 200ms 限流发 `transfer.progress`，卡片显示百分比进度条；
  `transfer.list` 给出"有引用但本机没实体"的清单（含断点续传位置与源设备是否在线），
  会话页可一键「下载全部」（串行，只下源在线的）
- 主动长连接（`peer.sync` 是一次性的；实时推送只发生在对端连入时）
- 实时阶段传附件（现在实时阶段只跑事件帧，附件要另起会话）
- 真机 mDNS 联调（模拟器在 NAT 后测不了；已用「手填地址」跑通跨平台同步作为替代验证）
- 全文搜索（FR-4.9）：`message.search{space,query,limit}` → `Service::search` → `store::search_messages`；
  正文走 FTS5 trigram（≥3 字），任一 token 少于 3 字整条退化成 LIKE（"火锅"这种查得出），
  文件名也参与匹配（附件正文为空）；结果按时间倒序。会话页顶栏搜索 → 就地结果列表 + 关键词高亮，
  点一条弹「当时的上下文」（前后各 2 条）
- 二维码、托盘、安装包
- 安卓 APK 未随本轮 Rust 改动重编（`.so` 是构建产物，不跟着提交）

**测试**：71 passing（Rust），`cargo build` 与 `flutter analyze` 均零 warning；
`dart run tool/ffi_smoke.dart` 含一段两台引擎直连的附件链路冒烟（清单 → 进度事件 → 清空）。

## 5. 怎么跑

```bash
cd core
export PATH="$HOME/.cargo/bin:$PATH"        # rustup 默认落点；不确定就先探测
cargo test
cargo run -p cozylink-cli -- demo K7M9-XD4B # 单进程双端，真实 TCP+TLS

# 双进程（db 路径用临时目录占位，别照抄）
cargo run -p cozylink-cli -- serve <tmp>/a.db K7M9-XD4B --addr 127.0.0.1:47421
cargo run -p cozylink-cli -- sync  <tmp>/b.db K7M9-XD4B --addr 127.0.0.1:47421
```

```bash
# Flutter 壳（先编引擎，否则运行时报找不到库）
scripts/build-native.ps1            # 或 ./scripts/build-native.sh
cd app && flutter run -d windows
cd app && dart run tool/ffi_smoke.dart   # 无窗口跑一遍 FFI
```

```bash
# 安卓（需要 ANDROID_HOME / ANDROID_NDK_HOME / JAVA_HOME；JDK 25 可用）
export ANDROID_HOME=<sdk> ANDROID_NDK_HOME=<sdk>/ndk/28.2.13676358
bash scripts/build-native.sh android      # 三 ABI 的 .so → app/android/app/src/main/jniLibs（产物不进库，clone 后必跑）
cd app && flutter build apk --debug
# 离线/免 wrapper：GRADLE_BIN=<gradle 安装目录>/bin bash scripts/build-apk.sh debug
adb install -r app/build/app/outputs/flutter-apk/app-debug.apk
```

**工具链：只记怎么找，不记在哪**

- `command -v cargo`（PowerShell 用 `Get-Command cargo`）；找不到再试 `~/.cargo/bin`
- 同上探测 `flutter` / `dart`；**查不到就问用户，不要猜盘符**
- `protoc` 不用装，`protoc-bin-vendored` 已内置
- 新开的终端可能继承旧 PATH，`command -v` 找不到而用户说已装时，用 `Get-Command` / 注册表 USER PATH 再确认一次

## 6. 已知坑（踩过，别重复）

1. **Ed25519 OID 是 5 字节**（`06 03 2b 65 70`），不是 4。手写 DER 解析已废弃，统一用 `x509-parser`。
2. **TLS 1.3 客户端证书拒绝是延迟的**：客户端可能先认为握手成功。服务端必须先读一次才触发；测试要断言"能否完成一次往返"。
3. **空区间也要发 `RangeRequest`**，否则双方互等（曾 20s 超时才暴露）。
4. **未知 `segment_id` 要先建占位段行**，否则外键挡住写入；`start_ts` 取首条事件时间。
5. **FTS5 的 `unicode61` 不切中文**，整句被当一个 token。必须用 `trigram`；1~2 字查询走 `LIKE '%x%'`。
6. **`max(lamport)` 空表返回 NULL**，用 `coalesce(max(...),0)`。
7. **回调字符串所有权在接收方**。Dart 的 `NativeCallable.listener` 是**异步**投递，Rust 传 `c.as_ptr()` 后立刻释放，Dart 读到的是野指针（表现为 JSON 从中间截断、解析失败）。现在 Rust `into_raw` 交所有权，Dart 读完调 `czl_string_free`。
8. **不要用 path_provider**。它带 Windows 原生插件，`flutter build windows` 会要求"开发者模式"符号链接。改为环境变量 + 一个 MethodChannel（`appDir`）。
9. **Flutter 3.50 把 material 拆到了 `material_ui`**，`package:flutter/material.dart` 会报 deprecated；新代码用 `package:material_ui/material_ui.dart`。
10. **CMake 是多配置生成器**：`CMAKE_BUILD_TYPE` 在 configure 阶段是空的，用 `install(... CONFIGURATIONS Debug)` 或 `CMAKE_INSTALL_CONFIG_NAME`，否则永远走 else 分支。
11. **Argon2 在 debug 下 1.1s**，已给依赖单独开 `opt-level=3`，降到 66ms。
12. **`aws-lc-rs` 交叉编译到安卓要 CMake**（`aws-lc-sys`）。改用 `ring`：rustls 与 tokio-rustls 都设
    `default-features = false, features = ["ring", ...]`，`transport.rs` 里 `crypto::ring::default_provider()`。
13. **`cargo ndk` 必须在 workspace 目录里跑**，传 `--manifest-path` 会报 `Failed to load Cargo.toml`。
14. **Gradle 不读 `http_proxy` 环境变量**（JVM 自有代理设置）。现象是"表面在跑、最后超时"，
    报 `SocketException: 读取超时`；要传 `-Dhttps.proxyHost/-Dhttps.proxyPort`（`GRADLE_OPTS`）或用 TUN 模式。
15. **代理切断 TLS 握手会被 Gradle 误报成协议问题**（"server may not support TLSv1.2/v1.3"）。
    真实原因是连接被断，重跑即可，别去改 TLS 配置。
16. **wrapper 只认 zip，不认解压后的目录**。想离线构建：把 zip 放进
    `~/.gradle/wrapper/dists/<dist>/<url的MD5-base36>/`，gradlew 会直接解压不再下载。
17. **debug APK 166 MB 是正常的**（debug 引擎 + Vulkan 校验层 + 三 ABI）。`-all` 与 `-bin` 的 Gradle 差 100 MB，用 `-bin`。
18. **`file_picker` 这类带原生代码的插件会让 `flutter build windows` 要求开发者模式（符号链接）**。
    改成 MethodChannel + 系统 `ACTION_OPEN_DOCUMENT`，零插件。
19. **`registerForActivityResult` 需要 androidx.activity 依赖**；FlutterActivity 没带。
    用 `startActivityForResult` + `onActivityResult` 即可，别为此加依赖。
20. **Git Bash 会把 `adb shell` 的参数当本地路径改写**（`/sdcard/...` 变成 `D:/.../sdcard/...`）。
    现象是 `adb push` 报成功但设备上没文件。加 `MSYS_NO_PATHCONV=1`。
21. **业务拒绝不能复用 `Error::Codec`**。`Codec` 的 Display 前缀是"数据格式错误"，直接透给用户会变成
    "下载失败：数据格式错误：源文件已不存在："。已加 `Error::Rejected`（Display 就是原话）。
22. **安卓上 `eprintln!` 不进 logcat**（stderr 没人接）。要写日志一律用 `log::info!` 这类宏，
    由 `cozylink_core::logging` 装配：安卓走 liblog 的 `__android_log_write`，桌面走 stderr。
    不要去引 `android_logger`：NDK 自带 liblog，`#[link(name = "log")]` 一行就够，
    少一层依赖也少一次版本对齐。
23. **驱动循环不能被 `await` 占住**。引擎是单线程 + `LocalSet`，`dispatch` 里直接 await 一个长任务（比如
    传 200MB 附件）时，`msg_tx` 里堆着的进度事件一个都发不出去，界面要等传完才一次全收到。长任务一律
    `spawn_local`，用一份 owned 快照（`NetEnv`）脱离 `State`，应答也从 `msg_tx` 回。现在 `blob.fetch` 这么走，
    新增网络长任务照抄。
24. **`.ps1` 里的中文必须带 BOM**。Windows PowerShell 5.1 把无 BOM 的 UTF-8 当 ANSI 读，`'debug'` 都能解析成
    乱码然后报"字符串缺少终止符"。另外原生命令（cargo）往 stderr 写进度，配合 `$ErrorActionPreference='Stop'`
    会被当成异常，要临时放开并只认 `$LASTEXITCODE`。
25. **断点续传必须中途落位图**。只在成功时写 `transfer` 表等于没有续传：断线那条路径根本走不到落库。
    现在每 16 块落一次 `active`，出错落 `paused`，成功才 `clear_transfer`。
26. **对端地址必须落库**。只放在内存里的话，App 一重启 `addrFor(origin)` 就返回 null，"点下载"直接
    报"源设备不在线"——用户看到的是附件永远下不了。现在写 `setting` 的 `peer_addr:<hex>`，
    启动时 `load_known` 恢复；`peer.down` 只标离线不删记录。
27. **图片消息的 `kind` 由发送端的 `BlobKind` 决定**，不是接收端猜 mime。发送时 `send_media` 按 mime
    填 `BlobImage/BlobVideo/BlobAudio/BlobFile`，接收端 `apply_event` 原样映射；漏填就会在对面显示成
    普通文件（缩略图有、但不按图片渲染）。
28. **给已存在的表加列不能用 `CREATE TABLE IF NOT EXISTS`**：老库直接跳过，等于没加。SQLite 也没有
    `ADD COLUMN IF NOT EXISTS`，要查 `pragma_table_info` 再 ALTER（见 `store::ensure_column`）。
    漏了这条的表现是"升级后一开 App 就报打不开数据库"。
29. **`blurhash` crate 不要开 `image` feature**。它会把 `image` 的默认特性一起打开（连带 rav1e / tiff /
    av-scenechange 等一堆解码器）。用 `encode(w, h, width, height, &rgba)` 这个纯字节接口就够。
30. **FTS5 trigram 对 1~2 个字的查询永远返回空**，不是 bug 是分词原理（造不出三元组）。所以搜索必须
    先判断：任一 token 少于 3 字就整条走 `LIKE '%x%'`。另外用户输入里的 `%` `_` 要转义（`ESCAPE '\'`），
    否则搜一个 `%` 会把整个空间捞出来。
31. **会话列表要用 `reverse: true`，别靠 jumpTo(maxScrollExtent) 贴底**。缩略图异步解码会改变
    列表高度，跳一次会被顶回去（补跳 120/400/900ms 也只是赌布局稳定）。反过来从底部排：
    offset 0 永远是最新，图片怎么撑都不跑偏，`_pinToBottom()` 只需 `jumpTo(0)`。
32. **`fontFamilyFallback` 里写不存在的字体不会报错，只会静默退化**。设计稿标题是衬线（宋体系），
    但安卓模拟器上 `fc-list | grep serif` 是 0 条 —— 空间名最终仍是黑体。要真上衬线得自带字体文件
    （多几 MB），当前决定：桌面走系统宋体、安卓退化黑体，不为标题体积买单。
33. **验证新页面别靠模拟鼠标点窗口**。截图用 GDI `PrintWindow(flag=2)` 能抓到后台窗口，但点击
    （`PostMessage` 或 `mouse_event`）在窗口不是前台时一律无效——`SetForegroundWindow` 会被前台
    锁挡住（全屏游戏占了前台就必然失败）。省事的办法：临时改 `shell.dart` 的 `_tab` 初始值
    （或把该页签的组件换掉）→ 构建 → 截图 → 还原，`git status` 确认没留下改动。

## 7. 协议速查（改协议前必看）

- 端口 47420（TCP），TLS 1.3，ALPN `cozylink/1`，证书自签、指纹即身份
- 帧：`[4B 大端长度][protobuf Frame]`，单帧 ≤1MiB，文件块切成多帧
- 事件 id = `BLAKE3(canonical)`，canonical 含密文与 nonce，改编码规则必须改 `CANON_TAG`
- 同步四步：`SummaryRequest → Summary → RangeRequest → Events*`，客户端驱动、服务端应答
- 展示顺序：段间按 `start_ts`，段内按 `lamport`/`ts_ms`；协议层不管排序
- 发现：`_cozylink._tcp.local.`，TXT `did/nm/pf/sp`，**不含码**；连接用 `did` pin 证书（`PeerPin::DeviceId`），spaces 最多 8 个
- 实时：`sync::*_session` 之后接 `live::run`；读必须独立任务（select 取消会截断帧）；`Ping` 20s / 空闲 75s 判死
- 引擎方法：`engine.start{port}` / `engine.stop` / `engine.status` / `space.*` / `message.*` /
  `peer.list` / `peer.sync{addr,device_id?}` / `sync.now` / `blob.fetch{addr,hash,device_id?}` /
  `transfer.list`；事件 `peer.up|down`、`sync.done`、`message.new`、`session.error`、
  `transfer.progress{hash,done,total,state}`
- 每个网络会话**另开一条 Store 连接**（WAL + busy_timeout），共用会锁死 UI 请求
- 日志：`log::info!` 等宏；`cozylink_core::logging::init` 在 `czl_open` 里装配一次。
  **永不打印邀请码 / space_key / 消息正文**，设备与空间只打 4~8 位 hex 前缀。
  看安卓日志：`adb logcat -s CozyLink`；看桌面/CLI：`CZL_LOG=debug`
- FFI：`czl_open(config)` → `czl_set_event_cb` → `czl_request(json)` 返回 id → 回调拿
  `{"type":"reply","id":N,"ok":..}`；事件 `{"type":"event","kind":..}`；头文件在 `core/crates/cozylink-ffi/include/`
- **回调里的字符串由接收方释放**（`czl_string_free`）；Rust 只负责分配
- **Store 不是 Sync**（rusqlite 语句缓存是 RefCell）：引擎用 current-thread runtime + LocalSet，
  状态只能单线程持有。将来给引擎加监听端口时，**每个会话要另开一个 Store 连接**（WAL 允许），
  否则长会话会锁死 UI 的请求

## 8. 待办（优先级）

界面设计在 `docs/ui/`（`index.html` 是规范，`mobile.html` / `desktop.html` 是原型，`tokens.css` 是令牌）。
它建议的顺序「先主题 → 再时间线语义 → 最后断点分叉」成立，按下面位置插队：

1. **P0 真机联调**：安卓已跑通模拟器，缺真机验证 mDNS（模拟器在 NAT 后测不了）
2. **UI-A 主题基线**（半天，现在做，M1 尾巴）：照 `tokens.css` 建 `app/lib/theme.dart`
   （纸/面/墨/苔绿/琥珀/石灰/砖红 + 等宽数字 + 圆角 6/10/14 + `NoSplash`），替掉 `main.dart` 的
   seed，顺手统一 SnackBar/按钮/状态标签。**不动布局**，风险最低
3. **UI-B 时间线模型**（1 天，紧跟 UI-A）：`sealed class TimelineItem { MsgItem | SegmentItem }`，
   段分隔是列表 item，不在 bubble 里判断。前置只需让 `message_json` 增补 `segment_id` /
   `segment_start_ts`（库里 `segment` 表已有，纯加字段）；段分隔的设备名取段首条消息的 sender
4. **P1 传输独立数据连接**：附件与控制帧共用一条 TLS 连接，大文件期间消息会排队
5. **UI-C 断点分叉 + 传输页**（2~3 天，M2 开头）：900 断点 → 桌面三栏 / 手机单栈 + 底部导航；
   新增传输页复用 `transfer.list` 与 `pending`，输码从对话框提成整页。**必须在 UI-B 之后**，
   否则两套列表模型并存，返工两次
6. P1 二维码邀请、实时阶段内传附件
7. P2 离线包导出导入、托盘驻留

**UI-D（不排期）**：设计稿有「设备 / 设置 / 诊断」入口，但 `docs/01` 还没有对应 FR（重命名、
撤销授权、端口与防火墙说明）。先补需求再动手，别照着原型直接写界面。

**为什么 UI-A/B 现在做、UI-C 放到 M2**：A 只是换令牌，能立刻把现有两页拉到终稿水准且不碰逻辑；
B 是语义层改动，搜索/上下文/未读都要按它索引，越晚越贵；C 依赖 B 的 item 模型，而它要用的
`transfer.list`、`transfer.progress`、`peer_addr` 已经齐了，放到 M2 开头正好接得上。

## 9. 变更日志（只追加，一行一条）

- 2026-11-29 需求 v0.1→v0.4；选型定稿（Flutter + Rust，TCP 优先，无守护进程）
- 2026-11-29 邀请码模型定稿（v0.5）；产出 `protos/cozylink.proto`、`core/migrations/0001_init.sql`
- 2026-12-02 M0 协议层跑通：framing / TLS pin / 段摘要同步 / CLI 七命令，25 tests
- 2026-12-02 新建本文件，确立"改完即更新"规则
- 2026-12-02 附件端到端：CLI 发 8MB → 安卓卡片 → 下载 → 字节与 sha256 一致；错误分支文案修正- 2026-12-02 附件回源接进引擎：`SessionMode.Blob` 专用连接 + `blob.fetch`，47 tests
- 2026-12-02 跨平台同步跑通：安卓手填地址 → 宿主机 CLI，双向各 1 条，段分隔正常
- 2026-12-02 安卓打通：rustls 换 ring 后端、三 ABI .so、APK 装进 API 37 模拟器验证进群/发消息/保活
- 2026-12-02 Flutter 壳：dart:ffi 绑定 + 首页/会话页 + 输码进群；Android 前台服务保活（MulticastLock/WakeLock）；Windows 可构建
- 2026-12-02 引擎接网络：监听 + 内嵌广播 + 会话/实时，`peer.sync`/`sync.now` 可用；拒收不可解密事件，46 tests
- 2026-12-02 FFI 边界定稿：`app` 用例层 + `cozylink-ffi`（7 个 C 函数、JSON 信封），44 tests
- 2026-12-02 实时阶段跑通：`live` 模块双向推送 + 心跳，`serve/find --live`，37 tests
- 2026-12-02 mDNS 发现跑通：广播 + 浏览 + `--addr` 免填，`discover`/`find` 两命令，35 tests
- 2026-12-02 附件传输跑通：单源 256KiB 分块 + 位图续传 + 校验，demo 8MiB 92MiB/s，29 tests
- 2026-12-02 建仓推送 `main`：README / LICENSE(Apache-2.0) / .gitignore / .gitattributes；`target/`、`*.db`、`.workbuddy/` 已忽略
- 2026-12-03 传输可见：`transfer.list` 待下载清单 + `transfer.progress` 进度事件 + 卡片进度条；长任务后台化；断点续传真的落位图，50 tests
- 2026-12-06 图片缩略图（512px/≤64KB/JPEG，自动拉取）+ 对端地址持久化；CLI send-file 改走 Service；58 tests
- 2026-12-06 界面设计：`docs/ui/` 桌面端三栏 + 手机端四屏原型、设计令牌与规范页（纯静态）
- 2026-12-06 blurhash 占位：源离线时显示模糊预览（4×3 分量，Dart 手写解码器 + 冒烟往返自检）；老库自动补列；59 tests
- 2026-12-06 全文搜索（FTS trigram + LIKE 兜底，含文件名）+ 会话页搜索态与上下文弹窗；CLI 新增 `say`；修"打开会话不贴底"；64 tests
- 2026-12-06 界面设计 v1 入库（`docs/ui/`）：落地顺序定为 UI-A 主题 → UI-B 时间线模型（M1）→ UI-C 断点分叉（M2）；设备/设置页先补需求
- 2026-12-06 UI-C 断点分叉：桌面三栏 / 手机单栈 + 传输页 + 设备页 + 设置页 + 输码整页；桌面默认选中首个空间
- 2026-12-06 UI-B 时间线模型：段分隔成为列表项（`TimelineItem`），引擎补 segment 字段；会话列表改 reverse 贴底；65 tests
- 2026-12-06 UI-A 主题基线：`theme.dart` 令牌 + 深浅两套；气泡/状态色/FAB/SnackBar 对齐设计，模拟器深浅各验一遍
- 2026-12-06 需求 v0.7（FR-11 三页契约）；设备页可起本地别名、设置页可改本机名、新增诊断页 + 内存日志环形缓冲（`diag.get`/`diag.log`），Windows 逐页截图核对；71 tests
- 2026-12-06 待收角标统一为 `PendingBadge`（琥珀底 + 上抬偏移 + 9 号字，99+ 收口）；手机底部导航图标 19→22、标签 9.5→10.5、栏高 58→62，选中态改按 state 给色；模拟器截图核对

## 10. 维护规则

1. 改代码 → 更新第 4 节现状 + 第 9 节日志（各一行）。
2. 新增硬约束 → 写进第 2 节，并说明原因；删除约束要在日志里写"为什么撤销"。
3. 踩到新坑 → 第 6 节加一条，含现象与修法。**不写排查过程。**
4. **文档不写死绝对路径**（盘符、用户名、安装目录）。一律写"怎么探测"或相对路径；例外只有 `127.0.0.1:端口` 这类固定标识。
